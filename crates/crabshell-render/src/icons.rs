//! Icons: SVG and PNG files or bytes and raw tray pixels, rasterized at
//! the size they are drawn at and cached.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use crabshell_ui::{Color, Fit, IconSource, ImageFilters, ImageStatus, ImageTransition, ImageView};
use tiny_skia::IntRect;

use crate::animation::Frames;
use crate::images::{Encoded, Static};
use crate::picture::Ready;
use crate::theme::{IconLookup, Lookup, Themes};
use crate::worker::Worker;

mod key;
mod load;
mod moving;
mod raster;

use key::{FilterKey, Key, Shared, address};
use load::Leaving;
#[cfg(feature = "gif")]
pub(crate) use raster::premultiplied;
#[cfg(test)]
pub(crate) use raster::read_limited;
pub(crate) use raster::{check, halve, rasterize, read_capped};
use raster::{fit, from_argb, whole_cells};

/// How many rasterized icons stay cached. Past that, icons no draw used
/// within the last [`RECENT`] draws are dropped.
const CAPACITY: usize = 128;

/// How many draws an icon stays cached after its last use once the cache is
/// past [`CAPACITY`]. Several windows draw in turn, so this spans a few
/// frames of each.
const RECENT: u64 = 16;

/// How many bytes of pixels stay cached. Past that, as past [`CAPACITY`],
/// what no recent draw used is dropped: a slideshow's pictures add up.
const MAX_CACHED_BYTES: usize = 32 * 1024 * 1024;

/// The smallest cached picture evicted when the shell goes idle or when its
/// `Image` widget drops: a 512 by 512 picture, 1 MiB. Small icons and
/// picker card thumbnails stay warm, while full-screen wallpapers don't keep
/// a duplicate copy beside their `wl_shm` buffer.
pub(crate) const IDLE_IMAGE_BYTES: usize = 1024 * 1024;

/// The largest SVG file read, in bytes.
const MAX_SVG_BYTES: u64 = 1024 * 1024;

/// The largest PNG file read, in bytes.
const MAX_PNG_BYTES: u64 = 4 * 1024 * 1024;

/// The widest and tallest PNG decoded, in pixels.
const MAX_PNG_SIDE: u32 = 1024;

/// The widest and tallest raw tray pixmap drawn.
const MAX_PIXELS_SIDE: u32 = 512;

/// The largest image file decoded on the loop's thread once decoding has
/// a worker, with [`SMALL_PIXELS`]: an avatar or a small icon shows in the
/// first frame, and decodes in well under a millisecond.
const SMALL_FILE: u64 = 64 * 1024;

/// The most pixels such an image is drawn at, 256 by 256.
const SMALL_PIXELS: u64 = 256 * 256;

/// The theme icon names are looked up in when the config doesn't set one.
pub const DEFAULT_THEME: &str = "hicolor";

/// Rasterized icons, by source and size in physical pixels.
pub(crate) struct Icons {
  lookup: IconLookup,
  cache: HashMap<Key, Entry>,
  /// Counts draws, to tell which icons the latest one used.
  frame: u64,
  /// Sources that failed, so each is logged once.
  failed: HashSet<Key>,
  /// Mask images that failed, so each path is logged once, whatever the
  /// size its box takes.
  failed_masks: HashSet<PathBuf>,
  /// How many icons were rasterized, for tests.
  rasterized: usize,
  /// How many times an image's file was looked up, for tests.
  lookups: usize,
  /// Each screencopy view's frame, scaled to its box: one a view, replaced
  /// when its frame or box changes.
  captures: HashMap<u64, Capture>,
  /// Each animated image's place in its GIF, by image id.
  playbacks: HashMap<u64, Playback>,
  /// What each image with a transition shows, by image id.
  transitions: HashMap<u64, Shown>,
  /// Each image file's modification time and length, looked at once a
  /// draw rather than once a tile.
  modified: HashMap<PathBuf, (Option<std::time::SystemTime>, u64)>,
  /// The picture each image last drew as its own, and when.
  shows: HashMap<u64, (Key, u64)>,
  /// The picture each texture of a shader last sampled, by the shader and
  /// the texture's number, and when, to sample while its next one is decoded.
  samples: HashMap<(Waiter, usize), (Key, u64)>,
  /// The damage history of the window being drawn.
  window: u64,
  /// The tile being drawn, by row and column.
  tile: (u32, u32),
  /// The pictures masks used, and in which draw, so a transition that
  /// stops leaving one doesn't drop it.
  masked: HashMap<Key, u64>,
  /// Decodes large image files off the loop's thread; `None` decodes
  /// each as it is first drawn.
  worker: Option<Worker>,
  /// The pictures the worker decodes: each one's job, and the images and
  /// shaders waiting for it with the source each shows.
  pending: HashMap<Key, (u64, Vec<(Waiter, IconSource)>)>,
  /// Images whose picture came in, to repaint.
  ready: Vec<u64>,
  /// How many jobs the worker did, for tests.
  decoded_off_thread: usize,
  /// Whether the draw drew an image whose picture is being decoded.
  waited: bool,
  /// Whether the draw had to skip drawing a decoding image with no fallback
  /// picture (such as after an idle eviction).
  blank_wait: bool,
  /// What the last still image drawn showed, so its other tiles in the
  /// same draw skip the lookups.
  memo: Option<Memo>,
  /// The images this draw skipped and loaded already.
  skipped: HashSet<u64>,
  /// The paths of the widgets this draw looked through, and whether
  /// captures were marked used there.
  looked: HashMap<String, bool>,
  /// Whether the window drawn has images to look for.
  images: bool,
  /// The picture each preload image loaded, kept cached while it
  /// preloads.
  preloads: HashMap<u64, Key>,
  /// The cache home filtered pictures are kept under, or `None` to keep
  /// none on disk.
  home: Option<PathBuf>,
}

/// An image or a shader that draws a picture, which the platform repaints
/// by its `id` when the picture comes in.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Waiter {
  id: u64,
  /// The damage history of a shader's window: shaders in two windows can
  /// have one id, an image's is its own.
  window: Option<u64>,
}

impl Waiter {
  fn image(id: u64) -> Waiter {
    Waiter { id, window: None }
  }
}

/// The pictures an image showed in a draw: its own and the one its
/// transition leaves, as [`Icons::leaving`] gives it. A still picture
/// shown again in the same draw from the same view, at the same size, has
/// no more to record.
struct Memo {
  /// The draw, the image's id, its size in pixels and its scale's bits.
  at: (u64, u64, (u32, u32), u32),
  /// What else of the view picks the pictures: its source, the source
  /// its transition leaves, its fit, filters and transition.
  source: IconSource,
  leaving: Option<IconSource>,
  fit: Fit,
  filters: FilterKey,
  transition: ImageTransition,
  to: Key,
  from: Option<Option<Key>>,
}

impl Memo {
  fn new(at: (u64, u64, (u32, u32), u32), image: &ImageView<'_>, scale: f32, to: Key) -> Memo {
    Memo {
      at,
      source: image.source.clone(),
      leaving: image.leaving.map(|(source, _)| source.clone()),
      fit: image.fit,
      filters: FilterKey::new(&image.filters, scale),
      transition: image.transition,
      to,
      from: None,
    }
  }

  /// Whether `image`, drawn at `at` and `scale`, shows what this did.
  fn matches(&self, at: (u64, u64, (u32, u32), u32), image: &ImageView<'_>, scale: f32) -> bool {
    self.at == at
      && &self.source == image.source
      && self.leaving.as_ref() == image.leaving.map(|(source, _)| source)
      && self.fit == image.fit
      && self.filters == FilterKey::new(&image.filters, scale)
      && self.transition == image.transition
  }
}

/// Whether `source` is an empty path or icon name, which shows nothing.
fn is_empty(source: &IconSource) -> bool {
  match source {
    IconSource::File(path) => path.as_os_str().is_empty(),
    IconSource::Name(name) => name.is_empty(),
    _ => false,
  }
}

/// What an image with a transition shows.
#[derive(Default)]
struct Shown {
  /// The last source that loaded, which one that can't falls back to.
  good: Option<IconSource>,
  /// While a transition runs: the source it leaves, as the view names it,
  /// and the one it draws, the last good one when that can't be loaded.
  leaving: Option<(IconSource, Option<IconSource>)>,
  /// The picture it left at its last draw, held only while drawn.
  left: Option<Key>,
  used: u64,
  /// The damage history of the window that last drew it.
  window: u64,
}

/// What an image draws: its picture, or two in a transition.
pub(crate) enum Drawn<'a> {
  One(&'a Ready),
  /// The picture left, if any loaded, and the one coming in, `t` of the
  /// way, eased.
  Two {
    from: Option<&'a Ready>,
    to: &'a Ready,
    t: f32,
  },
}

/// Where an animated image is in its GIF.
struct Playback {
  /// The entry it plays.
  key: Key,
  frame: usize,
  /// How many times it has played through.
  played: u32,
  /// When the frame shown was due, so a late draw doesn't slow the GIF.
  since: Option<Instant>,
  /// When the next frame is due: set once a frame is drawn, cleared when
  /// it is due, so a GIF not drawn again waits for nothing.
  due: Option<Instant>,
  /// Whether a draw showed it since the last schedule.
  drawn: bool,
  playing: bool,
  /// Whether it stopped on its last frame.
  finished: bool,
  used: u64,
  /// The damage history of the window that last drew it, and the tiles
  /// it was drawn in then.
  window: u64,
  tiles: Vec<(u32, u32)>,
}

impl Playback {
  fn new(key: Key) -> Playback {
    Playback {
      key,
      frame: 0,
      played: 0,
      since: None,
      due: None,
      drawn: false,
      playing: true,
      finished: false,
      used: 0,
      window: 0,
      tiles: Vec::new(),
    }
  }
}

struct Capture {
  /// The frame scaled, by its shared allocation.
  frame: Shared,
  source_size: (u32, u32),
  width: u32,
  height: u32,
  fit: Fit,
  crop: Option<IntRect>,
  filters: FilterKey,
  /// `None` if the frame couldn't be scaled; drawn as nothing.
  pixmap: Option<Ready>,
  used: u64,
}

struct Entry {
  /// `None` if the icon couldn't be loaded; drawn as nothing.
  frames: Option<Frames>,
  used: u64,
}

impl Icons {
  /// Icons whose names are looked up in the environment's base
  /// directories.
  pub(crate) fn new() -> Icons {
    Icons::with_themes(Themes::from_env())
  }

  pub(crate) fn with_themes(themes: Themes) -> Icons {
    Icons {
      lookup: IconLookup::new(themes),
      cache: HashMap::new(),
      frame: 0,
      failed: HashSet::new(),
      failed_masks: HashSet::new(),
      rasterized: 0,
      lookups: 0,
      captures: HashMap::new(),
      playbacks: HashMap::new(),
      transitions: HashMap::new(),
      modified: HashMap::new(),
      shows: HashMap::new(),
      samples: HashMap::new(),
      window: 0,
      tile: (0, 0),
      masked: HashMap::new(),
      worker: None,
      pending: HashMap::new(),
      ready: Vec::new(),
      decoded_off_thread: 0,
      waited: false,
      blank_wait: false,
      memo: None,
      skipped: HashSet::new(),
      looked: HashMap::new(),
      images: false,
      preloads: HashMap::new(),
      home: None,
    }
  }

  /// Whether the last draw drew an image whose picture is being decoded.
  pub(crate) fn waited(&self) -> bool {
    self.waited
  }

  /// Whether the last draw had a decoding image with no fallback picture
  /// to draw in its place.
  pub(crate) fn blank_wait(&self) -> bool {
    self.blank_wait
  }

  /// How many jobs the worker did, and whether it runs, for tests.
  #[cfg(test)]
  pub(crate) fn worker_work(&self) -> (usize, bool) {
    let running = self.worker.as_ref().is_some_and(Worker::running);
    (self.decoded_off_thread, running)
  }

  /// The worker, for tests to hold.
  #[cfg(test)]
  pub(crate) fn worker(&mut self) -> &mut Worker {
    self.worker.as_mut().expect("it decodes off the thread")
  }

  /// Decodes image files past [`SMALL_FILE`] or [`SMALL_PIXELS`], or
  /// blurred, on a worker thread from now on.
  pub(crate) fn decode_off_thread(&mut self) {
    self.worker.get_or_insert_with(Worker::default);
  }

  /// Keeps filtered pictures under `home` from now on, or none on disk.
  pub(crate) fn set_cache_home(&mut self, home: Option<PathBuf>) {
    self.home = home;
  }

  /// Whether pictures are being decoded for images drawn, or came in and
  /// weren't taken yet.
  pub(crate) fn decoding(&self) -> bool {
    !self.pending.is_empty() || !self.ready.is_empty()
  }

  /// Calls `wake` once, from the worker, when a picture is decoded, or at
  /// once if one waits to be taken.
  pub(crate) fn wake_when_decoded(&mut self, wake: Box<dyn FnOnce() + Send>) {
    match &mut self.worker {
      Some(worker) if self.ready.is_empty() => worker.wake_when_done(wake),
      _ => wake(),
    }
  }

  /// Caches the pictures decoded since the last call, logging a failure
  /// once, and returns the ids of the images that wait for them.
  pub(crate) fn take_decoded(&mut self) -> Vec<u64> {
    let mut ready = std::mem::take(&mut self.ready);
    let done = self.worker.as_mut().map(Worker::take).unwrap_or_default();
    for (job, frames) in done {
      self.decoded_off_thread += 1;
      // A job taken over by a draw that needed its picture at once.
      let Some(key) = self
        .pending
        .iter()
        .find(|(_, (number, _))| *number == job)
        .map(|(key, _)| key.clone())
      else {
        continue;
      };
      let images = self
        .pending
        .remove(&key)
        .map(|(_, images)| images)
        .unwrap_or_default();
      ready.extend(images.iter().map(|(waiter, _)| waiter.id));
      let what = match (&key, images.first()) {
        (Key::Image { path, .. }, _) => format!("image {path}"),
        (_, Some((_, source))) => describe(source),
        _ => String::new(),
      };
      let mut frames = frames;
      // Each job had the room left when it was sent, so GIFs decoded
      // together could keep more than the cache holds.
      if let Ok(gif) = &mut frames
        && gif.frames.len() > 1
      {
        let bytes: usize = gif
          .frames
          .iter()
          .map(|frame| frame.pixmap.data().len())
          .sum();
        if bytes > MAX_CACHED_BYTES.saturating_sub(self.bytes_in_use()) {
          tracing::warn!(
            source = %what,
            "keeping a GIF's frames is past what the picture cache has left, so it shows its first"
          );
          gif.frames.truncate(1);
          gif.repeats = Some(0);
        }
      }
      let status = match &frames {
        Ok(_) => ImageStatus::Ready,
        Err(_) => ImageStatus::Failed,
      };
      self.store(key.clone(), frames, || what);
      // Told now, as an image that isn't drawn would never tell it. A
      // shader has no status.
      for (waiter, source) in images.iter().filter(|(waiter, _)| waiter.window.is_none()) {
        crabshell_ui::image_status(waiter.id, source, status);
        if status == ImageStatus::Ready {
          self.unshown(waiter.id, &key);
        }
      }
    }
    ready.sort_unstable();
    ready.dedup();
    ready
  }

  /// Starts a draw of the window whose damage history is `window`, which
  /// has `images` or not.
  pub(crate) fn start_frame(&mut self, window: u64, images: bool) {
    self.window = window;
    self.images = images;
    self.waited = false;
    self.blank_wait = false;
  }

  /// Starts drawing the tile at `row` and `column`.
  pub(crate) fn start_tile(&mut self, tile: (u32, u32)) {
    self.tile = tile;
  }

  /// Stops each GIF this window drew whose tiles, `repainted` by this
  /// draw, all went without it: hidden, under opacity 0, scrolled or
  /// clipped away. It waits for nothing until drawn again. One drawn in
  /// another window, or whose tiles weren't all repainted, keeps
  /// waiting. `repainted` is sorted.
  pub(crate) fn repainted(&mut self, repainted: &[(u32, u32)]) {
    let (window, frame) = (self.window, self.frame);
    for playback in self.playbacks.values_mut() {
      if playback.window == window
        && playback.used < frame
        && playback
          .tiles
          .iter()
          .all(|tile| repainted.binary_search(tile).is_ok())
      {
        playback.due = None;
        playback.drawn = false;
      }
    }
  }

  pub(crate) fn set_theme(&mut self, theme: String) {
    self.lookup.set_theme(theme);
  }

  pub(crate) fn lookup(&self) -> IconLookup {
    self.lookup.clone()
  }

  /// The number of rasterized icons held, for tests.
  #[cfg(test)]
  pub(crate) fn cached(&self) -> usize {
    self.cache.len()
  }

  /// The number of frames held over every cached picture, for tests.
  #[cfg(test)]
  pub(crate) fn frames_cached(&self) -> usize {
    self
      .cache
      .values()
      .filter_map(|entry| entry.frames.as_ref())
      .map(|frames| frames.frames.len())
      .sum()
  }

  /// Drops every cached picture and nothing else, for tests.
  #[cfg(test)]
  pub(crate) fn clear_cache(&mut self) {
    self.cache.clear();
  }

  /// How many times an image's file was looked up, for tests.
  #[cfg(test)]
  pub(crate) fn lookups(&self) -> usize {
    self.lookups
  }

  /// The number of times an icon was rasterized, for tests.
  #[cfg(test)]
  pub(crate) fn rasterized(&self) -> usize {
    self.rasterized
  }

  /// The number of screencopy frames scaled and kept, for tests.
  #[cfg(test)]
  pub(crate) fn captures(&self) -> usize {
    self.captures.len()
  }

  /// The icon `source` as a `side` by `side` pixmap painted in `tint`,
  /// rasterized on first use. A name is looked up for `size` logical
  /// pixels at `scale`, a whole number. `None` if it can't be loaded; that
  /// is logged once.
  pub(crate) fn get(
    &mut self,
    source: &IconSource,
    (side, size, scale): (u32, u32, u32),
    tint: Option<Color>,
  ) -> Option<&Ready> {
    let key = match source {
      IconSource::Name(name) => Key::Name {
        theme: self.lookup.borrow().theme.clone(),
        name: name.clone(),
        size,
        scale,
        side,
        tint,
      },
      IconSource::File(path) => Key::File {
        path: Encoded::File(path.clone()),
        side,
        tint,
      },
      IconSource::Bytes(data) => Key::File {
        path: Encoded::Bytes(Static(data)),
        side,
        tint,
      },
      IconSource::Pixels(pixels) => Key::Pixels {
        data: Shared(Rc::clone(&pixels.data)),
        width: pixels.width,
        height: pixels.height,
        pixel_art: pixels.pixel_art,
        side,
        tint,
      },
      _ => return None,
    };
    if !self.cache.contains_key(&key) {
      let rasterized = match (&key, source) {
        (Key::File { path, .. }, _) => rasterize(path, side),
        (_, IconSource::Name(name)) => {
          let mut lookup = self.lookup.borrow();
          let Lookup { theme, themes, .. } = &mut *lookup;
          match themes.find(theme, name, size, scale) {
            Some(path) => rasterize(&Encoded::File(path), side),
            None => Err(format!("no icon named {name:?} in theme {theme:?}")),
          }
        }
        (_, IconSource::Pixels(pixels)) if pixels.pixel_art => {
          from_argb(pixels).and_then(|image| whole_cells(&image, side))
        }
        (_, IconSource::Pixels(pixels)) => from_argb(pixels).and_then(|image| fit(&image, side)),
        (_, source) => Err(format!("no icon {}", describe(source))),
      };
      let tinted = rasterized.map(|mut pixmap| {
        if let Some(tint) = tint {
          crate::filters::tint(pixmap.data_mut(), tint);
        }
        pixmap
      });
      self.store(key.clone(), tinted.map(Frames::still), || describe(source));
    }
    self.used(&key)
  }

  /// `image`'s file scaled to `size` in pixels as its fit says and run
  /// through its filters at `scale`, decoded on first use: for an
  /// animated GIF, the frame its playback is on, every frame decoded at
  /// once. While a transition runs, the picture it leaves too, at its
  /// first frame. With a transition other than none, a source that can't
  /// be loaded draws the last one that could, and a transition to it is
  /// told to end, through [`crabshell_ui::image_source_failed`]. Its
  /// status is told Ready or Failed, through
  /// [`crabshell_ui::image_status`], once it isn't decoded off the thread.
  /// The picture a transition
  /// leaves is held only while a draw uses it, and dropped as soon as the
  /// transition ends. `None` if nothing can be loaded; a failure is
  /// logged once.
  pub(crate) fn image(
    &mut self,
    image: &ImageView<'_>,
    size: (u32, u32),
    scale: f32,
  ) -> Option<Drawn<'_>> {
    let at = (self.frame, image.id, size, scale.to_bits());
    // A picture gone from the cache is looked up and decoded again below.
    let hit = self.memo.as_ref().is_some_and(|memo| {
      memo.matches(at, image, scale) && frame(&self.cache, &memo.to, 0).is_some()
    });
    if hit {
      let memo = self.memo.as_ref()?;
      let to = frame(&self.cache, &memo.to, 0)?;
      return Some(match (&memo.from, image.leaving) {
        (Some(from), Some((_, t))) => Drawn::Two {
          from: from.as_ref().and_then(|from| frame(&self.cache, from, 0)),
          to,
          t,
        },
        _ => Drawn::One(to),
      });
    }
    let key = self.load(
      image.source,
      image,
      size,
      scale,
      true,
      Some(Waiter::image(image.id)),
    );
    if self.pending.contains_key(&key) {
      return self.waiting(image, &key, size, scale);
    }
    // A failure is marked used too, so it isn't read and logged again.
    let entry = self.cache.get_mut(&key)?;
    entry.used = self.frame;
    let count = entry
      .frames
      .as_ref()
      .map_or(0, |frames| frames.frames.len());
    let status = match count {
      0 => ImageStatus::Failed,
      _ => ImageStatus::Ready,
    };
    crabshell_ui::image_status(image.id, image.source, status);
    let index = if count > 1 {
      self.play(image, &key, count)
    } else {
      self.playbacks.remove(&image.id);
      0
    };
    if image.transition == ImageTransition::None {
      if let Some(left) = self
        .transitions
        .remove(&image.id)
        .and_then(|shown| shown.left)
      {
        self.forget(left, image.id, Some(&key));
      }
      self.show(image.id, &key);
      if count == 1 {
        self.memo = Some(Memo::new(at, image, scale, key.clone()));
      }
      return frame(&self.cache, &key, index).map(Drawn::One);
    }
    let from = match self.leaving(image, &key, size, scale) {
      Leaving::Pending => {
        self.waited = true;
        self.blank_wait = true;
        if image.leaving.is_some() {
          crabshell_ui::image_source_decoding(image.id, image.source);
        }
        return None;
      }
      Leaving::None => None,
      Leaving::Empty => Some(None),
      Leaving::Ready(left) => Some(Some(left)),
    };
    let shown = self.transitions.entry(image.id).or_default();
    shown.used = self.frame;
    shown.window = self.window;
    if count == 0 && is_empty(image.source) {
      // Nothing comes in, so the transition plays backward on the picture
      // it leaves.
      shown.good = None;
      let (Some(Some(left)), Some((_, t))) = (from, image.leaving) else {
        return None;
      };
      return frame(&self.cache, &left, 0).map(|to| Drawn::Two {
        from: None,
        to,
        t: 1.0 - t,
      });
    }
    if count == 0 {
      // Keeps the old picture, and ends the transition coming in.
      if image.leaving.is_some() {
        crabshell_ui::image_source_failed(image.id, image.source);
      }
      let good = shown.good.clone()?;
      let key = self.load(
        &good,
        image,
        size,
        scale,
        true,
        Some(Waiter::image(image.id)),
      );
      self.show(image.id, &key);
      return frame(&self.cache, &key, 0).map(Drawn::One);
    }
    shown.good = Some(image.source.clone());
    self.show(image.id, &key);
    if count == 1 {
      self.memo = Some(Memo {
        from: from.clone(),
        ..Memo::new(at, image, scale, key.clone())
      });
    }
    let to = frame(&self.cache, &key, index)?;
    Some(match (from, image.leaving) {
      (Some(from), Some((_, t))) => Drawn::Two {
        from: from.and_then(|from| frame(&self.cache, &from, 0)),
        to,
        t,
      },
      _ => Drawn::One(to),
    })
  }

  /// Loads each of `images`, whose status waits or that preloads, at its
  /// box's size at `scale` or one pixel, as [`unseen`](Self::unseen)
  /// does. A hidden or transparent image would never load otherwise, and
  /// a config may show it only once it is Ready. A preload image's
  /// picture stays cached while it preloads.
  pub(crate) fn load_unseen(&mut self, images: &[ImageView<'_>], scale: f32) {
    for image in images {
      // `as` saturates, and NaN is 0.
      let pixels = |length: f32| ((length * scale).round() as u32).max(1);
      let size = (pixels(image.rect.width), pixels(image.rect.height));
      if image.preload {
        let (key, _) = self.key(image.source, image, size, scale);
        self.preloads.insert(image.id, key);
      }
      self.unseen(image, size, scale);
    }
  }

  /// Whether a draw that skips the widget at `path` should look through
  /// it for images: once a draw, and never in a window without any.
  pub(crate) fn look_through(&mut self, path: &str) -> bool {
    if !self.images || self.looked.contains_key(path) {
      return false;
    }
    self.looked.insert(path.to_owned(), false);
    true
  }

  /// Whether a draw that blends a kept layer for `path` should look
  /// through it to keep cached pictures and captures alive: once a draw.
  pub(crate) fn keep_through(&mut self, path: &str) -> bool {
    if !(self.images || !self.captures.is_empty()) || self.looked.get(path) == Some(&true) {
      return false;
    }
    self.looked.insert(path.to_owned(), true);
    true
  }

  /// Marks `view`'s scaled capture used by this draw, so a kept layer
  /// around it doesn't let it fall out of the cache.
  pub(crate) fn keep_capture(&mut self, view: u64) {
    if let Some(kept) = self.captures.get_mut(&view) {
      kept.used = self.frame;
    }
  }

  /// Loads `image`, which this draw skips at opacity 0 or cut out by its
  /// mask region, at `size`, the size a draw would give it, once a frame,
  /// so showing it draws it from the cache.
  pub(crate) fn skipped(&mut self, image: &ImageView<'_>, size: (u32, u32), scale: f32) {
    if self.skipped.insert(image.id) {
      self.unseen(image, size, scale);
    }
  }

  /// Loads `image`, not drawn, at `size`, marked used by this draw, and
  /// tells its status: Ready or Failed at once, or when the worker is
  /// done. One the worker already decodes from its current source waits
  /// for that job; one mid-decode on an earlier source doesn't hold it
  /// back: that job's report is dropped, as the image shows another
  /// source now.
  fn unseen(&mut self, image: &ImageView<'_>, size: (u32, u32), scale: f32) {
    // A draw already sent this source to the worker for it, maybe at a
    // transform's scale; loading it here too would cancel that job.
    let sent = self.pending.values().any(|(_, waiting)| {
      waiting
        .iter()
        .any(|(waiter, source)| *waiter == Waiter::image(image.id) && source == image.source)
    });
    if sent {
      return;
    }
    let key = self.load(
      image.source,
      image,
      size,
      scale,
      true,
      Some(Waiter::image(image.id)),
    );
    if let Some(entry) = self.cache.get(&key) {
      let status = match entry.frames {
        Some(_) => ImageStatus::Ready,
        None => ImageStatus::Failed,
      };
      crabshell_ui::image_status(image.id, image.source, status);
      if status == ImageStatus::Ready {
        self.unshown(image.id, &key);
      }
    }
  }

  /// The file at `path` scaled to `size` to mask with, unfiltered and
  /// paused on its first frame, so a GIF never wakes the loop. A failure
  /// is logged once per path, so a box that changes size logs once.
  pub(crate) fn mask(&mut self, path: &Path, size: (u32, u32), scale: f32) -> Option<&Ready> {
    let source = IconSource::File(path.to_owned());
    let image = still(&source);
    let log = !self.failed_masks.contains(path);
    let key = self.load(&source, &image, size, scale, log, None);
    self.masked.insert(key.clone(), self.frame);
    if self
      .cache
      .get(&key)
      .is_none_or(|entry| entry.frames.is_none())
    {
      if self.failed_masks.len() > CAPACITY {
        self.failed_masks.clear();
      }
      self.failed_masks.insert(path.to_owned());
      return None;
    }
    frame(&self.cache, &key, 0)
  }

  /// What `shader`, by its id, samples as `source` in its texture number
  /// `texture`: an icon theme's icon, or any picture an `Image` shows,
  /// stretched to the shader's box of `size`. While the worker decodes it,
  /// another size of it, or else what the texture last sampled, or else
  /// nothing, which [`blank_wait`](Self::blank_wait) tells.
  #[cfg(feature = "gpu")]
  pub(crate) fn shader_input(
    &mut self,
    (shader, texture): (u64, usize),
    source: &IconSource,
    size: (u32, u32),
    scale: f32,
  ) -> Option<&Ready> {
    if let IconSource::Name(_) = source {
      let side = size.0.max(size.1);
      let logical = (side as f32 / scale).round().max(1.0) as u32;
      return self.get(source, (side, logical, scale.ceil().max(1.0) as u32), None);
    }
    let waiter = Waiter {
      id: shader,
      window: Some(self.window),
    };
    let at = (waiter, texture);
    let mut key = self.load(source, &still(source), size, scale, true, Some(waiter));
    if self.pending.contains_key(&key) {
      self.waited = true;
      let before = self
        .cached_other_size(&key)
        .or_else(|| self.samples.get(&at).map(|(before, _)| before.clone()))
        .filter(|before| self.cache.contains_key(before));
      let Some(before) = before else {
        self.blank_wait = true;
        return None;
      };
      key = before;
    }
    self.cache.get_mut(&key)?.used = self.frame;
    // A shader's end isn't told, and a key of raw pixels would keep them.
    if key.pixels().is_none() && frame(&self.cache, &key, 0).is_some() {
      self.samples.insert(at, (key.clone(), self.frame));
    }
    frame(&self.cache, &key, 0)
  }

  /// What [`image`](Self::image) draws as itself, or coming in, for
  /// tests.
  #[cfg(test)]
  pub(crate) fn picture(
    &mut self,
    image: &ImageView<'_>,
    size: (u32, u32),
    scale: f32,
  ) -> Option<&Ready> {
    match self.image(image, size, scale)? {
      Drawn::One(pixmap) | Drawn::Two { to: pixmap, .. } => Some(pixmap),
    }
  }

  /// The bytes of every cached picture, for tests.
  #[cfg(test)]
  pub(crate) fn cached_bytes(&self) -> usize {
    self
      .cache
      .iter()
      .map(|(key, entry)| bytes(key, entry))
      .sum()
  }

  /// Caches what rasterizing `key` gave. A failure is cached as nothing
  /// and logged once, with `what` it was, unless `key` names nothing.
  fn store(&mut self, key: Key, rasterized: Result<Frames, String>, what: impl FnOnce() -> String) {
    self.rasterized += 1;
    let frames = match rasterized {
      Ok(frames) => Some(frames),
      Err(error) => {
        if self.failed.len() > CAPACITY {
          self.failed.clear();
        }
        if !names_nothing(&key) && self.failed.insert(key.clone()) {
          tracing::warn!(source = %what(), %error, "couldn't draw an icon or image");
        }
        None
      }
    };
    let used = self.frame;
    self.cache.insert(key, Entry { frames, used });
  }

  /// The cached pixmap for `key`, marked used by this draw.
  fn used(&mut self, key: &Key) -> Option<&Ready> {
    let entry = self.cache.get_mut(key)?;
    entry.used = self.frame;
    Some(&entry.frames.as_ref()?.frames.first()?.pixmap)
  }

  /// The bytes of the pictures [`end_frame`](Self::end_frame) would keep:
  /// those a recent draw used and a waiting animation's frames.
  fn bytes_in_use(&self) -> usize {
    let recent = self.frame.saturating_sub(RECENT - 1);
    let waiting: HashSet<&Key> = self
      .playbacks
      .values()
      .filter(|playback| playback.due.is_some())
      .map(|playback| &playback.key)
      .collect();
    self
      .cache
      .iter()
      .filter(|(key, entry)| entry.used >= recent || waiting.contains(key))
      .map(|(key, entry)| bytes(key, entry))
      .sum()
  }

  /// Drops each picture and failure keyed by raw pixels that only this
  /// cache still holds: nothing can show those pixels again, and the key
  /// would keep the config's buffer alive.
  fn drop_unreachable_pixels(&mut self) {
    let mut held: HashMap<usize, usize> = HashMap::new();
    for key in self.cache.keys().chain(&self.failed) {
      if let Some(data) = key.pixels() {
        *held.entry(address(data)).or_default() += 1;
      }
    }
    if held.is_empty() {
      return;
    }
    let gone = |key: &Key| {
      key
        .pixels()
        .is_some_and(|data| Rc::strong_count(data) <= held[&address(data)])
    };
    self.cache.retain(|key, _| !gone(key));
    self.failed.retain(|key| !gone(key));
  }

  /// Drops what views `gone` kept.
  pub(crate) fn forget_captures(&mut self, gone: &[u64]) {
    self.captures.retain(|view, _| !gone.contains(view));
  }

  /// Lets go of what images dropped since the last draw kept, and of the
  /// picture a transition left that its own window just drew around
  /// without drawing it: hidden, under opacity 0 or removed. Another
  /// window's draw leaves it, since frames count every window's draws.
  fn let_go_of_left_pictures(&mut self) {
    let mut gone = Vec::new();
    for id in crabshell_ui::dropped_images() {
      if let Some((shown, _)) = self.shows.remove(&id)
        && self
          .cache
          .get(&shown)
          .is_some_and(|entry| frame_bytes(entry) >= IDLE_IMAGE_BYTES)
      {
        gone.push((id, shown));
      }
      self.playbacks.remove(&id);
      if let Some(left) = self.transitions.remove(&id).and_then(|shown| shown.left) {
        gone.push((id, left));
      }
    }
    let (window, frame) = (self.window, self.frame);
    for (&id, shown) in &mut self.transitions {
      if shown.window == window && shown.used < frame {
        shown.leaving = None;
        if let Some(left) = shown.left.take() {
          gone.push((id, left));
        }
      }
    }
    for (id, left) in gone {
      let current = self.shows.get(&id).map(|(key, _)| key.clone());
      self.forget(left, id, current.as_ref());
    }
  }

  /// Ends a draw: past [`CAPACITY`], icons no draw used within the last
  /// [`RECENT`] are dropped, but never the frames of an animation waiting
  /// for its next. Captured frames go after as many draws whatever their
  /// number, since each is as large as its view.
  pub(crate) fn end_frame(&mut self) {
    self.modified.clear();
    // It matches only within a draw, and would keep a gone image's pixels.
    self.memo = None;
    self.skipped.clear();
    self.looked.clear();
    self.let_go_of_left_pictures();
    self.drop_unreachable_pixels();
    let recent = self.frame.saturating_sub(RECENT - 1);
    self.captures.retain(|_, kept| kept.used >= recent);
    self
      .preloads
      .retain(|id, _| crabshell_ui::image_preloads(*id));
    for key in self.preloads.values() {
      if let Some(entry) = self.cache.get_mut(key) {
        entry.used = self.frame;
      }
    }
    for playback in self.playbacks.values() {
      if playback.due.is_some()
        && let Some(entry) = self.cache.get_mut(&playback.key)
      {
        entry.used = self.frame;
      }
    }
    if self.playbacks.len() > CAPACITY {
      self
        .playbacks
        .retain(|_, playback| playback.due.is_some() || playback.used >= recent);
    }
    if self.transitions.len() > CAPACITY {
      self.transitions.retain(|_, shown| shown.used >= recent);
    }
    if self.shows.len() > CAPACITY {
      self.shows.retain(|_, (_, when)| *when >= recent);
    }
    if self.samples.len() > CAPACITY {
      self.samples.retain(|_, (_, when)| *when >= recent);
    }
    self.masked.retain(|_, when| *when >= recent);
    let bytes: usize = self
      .cache
      .iter()
      .map(|(key, entry)| bytes(key, entry))
      .sum();
    if self.cache.len() > CAPACITY || bytes > MAX_CACHED_BYTES {
      let oldest = self.frame.saturating_sub(RECENT - 1);
      self.cache.retain(|_, entry| entry.used >= oldest);
    }
    self.frame += 1;
  }

  /// Evicts cached pictures of at least [`IDLE_IMAGE_BYTES`] when the shell
  /// is idle, keeping preloaded pictures, playing animations and failure
  /// markers. Already-drawn windows keep their pixels in their `wl_shm`
  /// buffers, so dropping the duplicate `Pixmap` frees the RAM until a draw
  /// needs the picture again.
  pub(crate) fn trim_idle_images(&mut self) -> bool {
    let before = self.cache.len();
    self.let_go_of_left_pictures();
    self.drop_unreachable_pixels();
    self
      .preloads
      .retain(|id, _| crabshell_ui::image_preloads(*id));
    let protected: HashSet<Key> = self
      .preloads
      .values()
      .chain(
        self
          .playbacks
          .values()
          .filter(|playback| playback.due.is_some())
          .map(|playback| &playback.key),
      )
      .cloned()
      .collect();
    self.cache.retain(|key, entry| {
      entry.frames.is_none() || frame_bytes(entry) < IDLE_IMAGE_BYTES || protected.contains(key)
    });
    let evicted = self.cache.len() < before;
    if evicted {
      self.memo = None;
    }
    evicted
  }
}

/// The bytes held by `entry`'s decoded frames.
fn frame_bytes(entry: &Entry) -> usize {
  entry
    .frames
    .iter()
    .flat_map(|frames| &frames.frames)
    .map(|frame| frame.pixmap.data().len())
    .sum()
}

/// The bytes the picture cached under `key` keeps: its frames, and the
/// raw pixels of an image's picture.
fn bytes(key: &Key, entry: &Entry) -> usize {
  let frames = frame_bytes(entry);
  match key {
    Key::Picture { data, .. } => frames + data.0.len(),
    _ => frames,
  }
}

/// Frame `index` of the picture cached under `key`.
fn frame<'a>(cache: &'a HashMap<Key, Entry>, key: &Key, index: usize) -> Option<&'a Ready> {
  Some(&cache.get(key)?.frames.as_ref()?.frames.get(index)?.pixmap)
}

/// Whether `key` is for an empty name or path, as a config gives while it
/// has no picture to show.
fn names_nothing(key: &Key) -> bool {
  match key {
    Key::Name { name, .. } => name.is_empty(),
    Key::File { path, .. } | Key::Image { path, .. } => {
      matches!(path, Encoded::File(path) if path.as_os_str().is_empty())
    }
    _ => false,
  }
}

/// A short description of `source` for log lines; raw pixels aren't
/// printed.
fn describe(source: &IconSource) -> String {
  match source {
    IconSource::Name(name) => format!("name {name:?}"),
    IconSource::File(path) => format!("file {}", path.display()),
    IconSource::Pixels(pixels) => format!("{}x{} pixels", pixels.width, pixels.height),
    IconSource::Bytes(data) => format!("{} bytes", data.len()),
    _ => String::from("icon"),
  }
}

/// `source` stretched to its box, unfiltered and paused on its first frame.
fn still(source: &IconSource) -> ImageView<'_> {
  ImageView {
    id: u64::MAX,
    source,
    rect: crabshell_ui::Rect::default(),
    fit: Fit::Fill,
    filters: ImageFilters::default(),
    playing: false,
    transition: ImageTransition::None,
    leaving: None,
    preload: false,
  }
}
