//! Loading pictures into the cache, on the worker or at once, and dropping
//! what a transition leaves.

use std::collections::hash_map;
use std::rc::Rc;

use crabshell_ui::{IconSource, ImageTransition, ImageView};

use super::key::{FilterKey, Key, Shared};
use super::raster::from_argb;
use super::{
  Drawn, Icons, MAX_CACHED_BYTES, RECENT, SMALL_FILE, SMALL_PIXELS, Waiter, describe, frame,
  is_empty,
};
use crate::animation::Frames;
use crate::images::{Encoded, Static};
use crate::theme::Lookup;
use crate::worker::{Input, Job};

impl Icons {
  /// The key of the picture `image`'s transition leaves, `Leaving::Empty` for
  /// nothing that loads, `Leaving::Pending` while it is still decoding on
  /// the worker, and `Leaving::None` while none runs or it leaves `key`
  /// itself. The file it leaves is looked at once a transition, falling
  /// back to the last good one, so every tile draws the same. A picture a
  /// transition stops leaving, as it ends or another replaces it, is
  /// dropped from the cache at once.
  pub(super) fn leaving(
    &mut self,
    image: &ImageView<'_>,
    key: &Key,
    size: (u32, u32),
    scale: f32,
  ) -> Leaving {
    let shown = self.transitions.entry(image.id).or_default();
    let Some((named, _)) = image.leaving else {
      shown.leaving = None;
      if let Some(left) = shown.left.take() {
        self.forget(left, image.id, Some(key));
      }
      return Leaving::None;
    };
    let drawn = match &shown.leaving {
      Some((before, drawn)) if before == named => drawn.clone(),
      _ => {
        let good = shown.good.clone();
        let left = self.load(
          named,
          image,
          size,
          scale,
          true,
          Some(Waiter::image(image.id)),
        );
        if self.pending.contains_key(&left) {
          // Looked at again once it is decoded.
          return Leaving::Pending;
        }
        let loads = self
          .cache
          .get(&left)
          .is_some_and(|entry| entry.frames.is_some());
        let drawn = if loads { Some(named.clone()) } else { good };
        let shown = self.transitions.entry(image.id).or_default();
        shown.leaving = Some((named.clone(), drawn.clone()));
        drawn
      }
    };
    let nothing = drawn.is_none();
    let left = match drawn {
      Some(drawn) => {
        let left = self.load(
          &drawn,
          image,
          size,
          scale,
          true,
          Some(Waiter::image(image.id)),
        );
        if self.pending.contains_key(&left) {
          return Leaving::Pending;
        }
        Some(left).filter(|left| left != key)
      }
      None => None,
    };
    let shown = self.transitions.entry(image.id).or_default();
    if shown.left != left {
      let replaced = std::mem::replace(&mut shown.left, left.clone());
      if let Some(replaced) = replaced {
        self.forget(replaced, image.id, Some(key));
      }
    }
    match left {
      Some(left) => Leaving::Ready(left),
      None if nothing => Leaving::Empty,
      None => Leaving::None,
    }
  }

  /// The largest already-cached size of the same image file, fit and filters
  /// as `key`, so a slot taking a picture cached at another size draws that
  /// picture stretched instead of the previous source's pixels.
  pub(super) fn cached_other_size(&self, key: &Key) -> Option<Key> {
    let Key::Image {
      path,
      modified,
      fit,
      filters,
      ..
    } = key
    else {
      return None;
    };
    self
      .cache
      .iter()
      .filter_map(|(other, entry)| {
        let frames = entry.frames.as_ref()?;
        if frames.frames.is_empty() {
          return None;
        }
        match other {
          Key::Image {
            path: other_path,
            modified: other_modified,
            width,
            height,
            fit: other_fit,
            filters: other_filters,
          } if (other_path, other_modified, other_fit, other_filters)
            == (path, modified, fit, filters) =>
          {
            Some((u64::from(*width) * u64::from(*height), other))
          }
          _ => None,
        }
      })
      .max_by_key(|(pixels, _)| *pixels)
      .map(|(_, other)| other.clone())
  }

  /// What `image` draws while `key`, its picture, is decoded: the
  /// picture its transition leaves, or else another cached size of `key`,
  /// or else the one it drew before, stretched to the box when its size
  /// changed; nothing if none is cached.
  pub(super) fn waiting(
    &mut self,
    image: &ImageView<'_>,
    key: &Key,
    size: (u32, u32),
    scale: f32,
  ) -> Option<Drawn<'_>> {
    self.waited = true;
    if image.leaving.is_some() {
      // Its transition waits at the start until the picture comes in.
      crabshell_ui::image_source_decoding(image.id, image.source);
    }
    let left = if image.transition == ImageTransition::None {
      None
    } else {
      let shown = self.transitions.entry(image.id).or_default();
      shown.used = self.frame;
      shown.window = self.window;
      match self.leaving(image, key, size, scale) {
        Leaving::Ready(key) => Some(key),
        Leaving::Pending => {
          self.blank_wait = true;
          return None;
        }
        Leaving::None | Leaving::Empty => None,
      }
    };
    let Some(before) = left
      .or_else(|| self.cached_other_size(key))
      .or_else(|| self.shows.get(&image.id).map(|(shown, _)| shown.clone()))
    else {
      // Brand-new image widget with nothing shown before: don't hold
      // redraws of an already-committed window (e.g. scrolling cards or
      // launcher rows); first-frame hold still covers `commits == 0`.
      return None;
    };
    let Some(entry) = self.cache.get_mut(&before) else {
      self.blank_wait = true;
      return None;
    };
    entry.used = self.frame;
    match frame(&self.cache, &before, 0) {
      Some(pixmap) => Some(Drawn::One(pixmap)),
      None => {
        self.blank_wait = true;
        None
      }
    }
  }

  /// Drops the picture cached under `key`, which image `id`'s transition
  /// no longer leaves, unless `id` now shows it as `current`, another
  /// image, a mask or a shader used it within the last [`RECENT`] draws, or
  /// another transition still leaves it. The image's own earlier showing
  /// doesn't count: that is the picture it left.
  pub(super) fn forget(&mut self, key: Key, id: u64, current: Option<&Key>) {
    let recent = self.frame.saturating_sub(RECENT - 1);
    let kept = current == Some(&key)
      || self.preloads.values().any(|preloaded| *preloaded == key)
      || self.masked.get(&key).is_some_and(|&when| when >= recent)
      || self
        .samples
        .values()
        .any(|(sampled, when)| *sampled == key && *when >= recent)
      || self
        .shows
        .iter()
        .any(|(&other, (shown, when))| other != id && *shown == key && *when >= recent)
      || self
        .transitions
        .iter()
        .any(|(&other, shown)| other != id && shown.left.as_ref() == Some(&key));
    if !kept {
      self.cache.remove(&key);
      self.memo = None;
    }
  }

  /// Takes `key`, loaded for image `id` without being drawn, as what it
  /// shows if it shows nothing yet, so a reveal at another size, as after
  /// a new scale, draws this while that one decodes.
  pub(super) fn unshown(&mut self, id: u64, key: &Key) {
    let frame = self.frame;
    self.shows.entry(id).or_insert_with(|| (key.clone(), frame));
  }

  /// Records that image `id` drew the picture under `key` as its own.
  pub(super) fn show(&mut self, id: u64, key: &Key) {
    match self.shows.get_mut(&id) {
      Some((shown, when)) if shown == key => *when = self.frame,
      _ => {
        self.shows.insert(id, (key.clone(), self.frame));
      }
    }
  }

  /// The cache key of `source` drawn as `image` is at `size`, and a
  /// file's length. A name is looked up in the theme as an icon is, at
  /// the box's larger side and the scale rounded up, and drawn as the file
  /// found.
  pub(super) fn key(
    &mut self,
    source: &IconSource,
    image: &ImageView<'_>,
    (width, height): (u32, u32),
    scale: f32,
  ) -> (Key, u64) {
    self.lookups += 1;
    let filters = FilterKey::new(&image.filters, scale);
    let path = match source {
      IconSource::File(path) => path.clone(),
      IconSource::Bytes(data) => {
        let key = Key::Image {
          path: Encoded::Bytes(Static(data)),
          modified: None,
          width,
          height,
          fit: image.fit,
          filters,
        };
        return (key, data.len() as u64);
      }
      IconSource::Pixels(pixels) => {
        let key = Key::Picture {
          data: Shared(Rc::clone(&pixels.data)),
          pixels: (pixels.width, pixels.height),
          pixel_art: pixels.pixel_art,
          size: (width, height),
          fit: image.fit,
          filters,
        };
        return (key, pixels.data.len() as u64);
      }
      IconSource::Name(name) => {
        let mut lookup = self.lookup.borrow();
        let Lookup { theme, themes, .. } = &mut *lookup;
        // `as` saturates, and NaN is 0.
        let side = (width.max(height) as f32 / scale).round() as u32;
        match themes.find(theme, name, side, scale.ceil().max(1.0) as u32) {
          Some(path) => path,
          None => {
            let (theme, name) = (theme.clone(), name.clone());
            return (Key::Missing { theme, name }, 0);
          }
        }
      }
      _ => {
        return (
          Key::Missing {
            theme: String::new(),
            name: String::new(),
          },
          0,
        );
      }
    };
    let (modified, length) = match self.modified.get(&path) {
      Some(file) => *file,
      None => {
        let metadata = std::fs::metadata(&path).ok();
        let file = (
          metadata
            .as_ref()
            .and_then(|metadata| metadata.modified().ok()),
          metadata.map_or(0, |metadata| metadata.len()),
        );
        self.modified.insert(path.clone(), file);
        file
      }
    };
    let key = Key::Image {
      path: Encoded::File(path),
      modified,
      width,
      height,
      fit: image.fit,
      filters,
    };
    (key, length)
  }

  /// The key of `source` drawn as `image` is, decoded into the cache on
  /// first use, marked used by this draw. A failure is logged only with
  /// `log`. For a `waiter`, the image or shader that draws it, a large file
  /// goes to the worker, if there is one, as do raw pixels drawn large or
  /// blurred, and stays out of the cache until it comes back; without, it is
  /// decoded at once, taking over a job the worker hasn't started.
  pub(super) fn load(
    &mut self,
    source: &IconSource,
    image: &ImageView<'_>,
    size: (u32, u32),
    scale: f32,
    log: bool,
    waiter: Option<Waiter>,
  ) -> Key {
    let (key, length) = self.key(source, image, size, scale);
    if !self.cache.contains_key(&key) {
      // An empty source is the image's Empty status, not a failure.
      if !log || is_empty(source) {
        // Counted as logged already.
        self.failed.insert(key.clone());
      }
      if let Err(error) = crate::images::check(size.0, size.1) {
        let what = match &key {
          Key::Image { path, .. } => format!("image {path}"),
          _ => describe(source),
        };
        self.store(key.clone(), Err(error), || what);
        if let Some(entry) = self.cache.get_mut(&key) {
          entry.used = self.frame;
        }
        return key;
      }
      let room = MAX_CACHED_BYTES.saturating_sub(self.bytes_in_use());
      // Raw pixels have nothing to decode, whatever their length.
      let small = (length <= SMALL_FILE || matches!(key, Key::Picture { .. }))
        && image.filters.blur == 0.0
        && u64::from(size.0) * u64::from(size.1) <= SMALL_PIXELS;
      if let (Some(worker), Some(id), false) = (&mut self.worker, waiter, small) {
        if let hash_map::Entry::Vacant(slot) = self.pending.entry(key.clone()) {
          let input = match (&key, source) {
            (Key::Image { path, .. }, _) => Some(Input::Encoded(path.clone())),
            // Bad pixels fail below.
            (_, IconSource::Pixels(pixels)) => from_argb(pixels)
              .ok()
              .map(|pixmap| Input::Pixels(pixmap, pixels.pixel_art)),
            _ => None,
          };
          if let Some(input) = input {
            let job = Job {
              input,
              bytes: length,
              size,
              fit: image.fit,
              filters: image.filters,
              scale,
              room,
              home: self.home.clone(),
            };
            slot.insert((worker.send(job), Vec::new()));
          }
        }
        if let Some((_, images)) = self.pending.get_mut(&key) {
          if !images
            .iter()
            .any(|(waiting, shown)| *waiting == id && shown == source)
          {
            images.push((id, source.clone()));
            self.leave_other_jobs(id, &key);
          }
          return key;
        }
      }
      if let Some((job, images)) = self.pending.remove(&key) {
        if let Some(worker) = &mut self.worker {
          worker.cancel(job);
        }
        self
          .ready
          .extend(images.iter().map(|(waiter, _)| waiter.id));
      }
      let rasterized = match (&key, source) {
        (Key::Image { path, .. }, _) => {
          let home = self.home.as_deref();
          crate::animation::frames(path, size, image.fit, &image.filters, scale, room, home)
        }
        (_, IconSource::Pixels(pixels)) => from_argb(pixels)
          .and_then(|pixmap| {
            let art = pixels.pixel_art;
            crate::images::of_pixels(pixmap, art, size, image.fit, &image.filters, scale)
          })
          .map(Frames::still),
        (_, source) => Err(format!("no icon {} in the theme", describe(source))),
      };
      let what = match &key {
        Key::Image { path, .. } => format!("image {path}"),
        _ => describe(source),
      };
      self.store(key.clone(), rasterized, || what);
    }
    if let Some(entry) = self.cache.get_mut(&key) {
      entry.used = self.frame;
    }
    key
  }

  /// Takes `id` off the jobs for its source other than `key`'s, such
  /// as the sizes a box went through while it waited, and cancels each
  /// left with no image waiting, so the last one comes in sooner.
  fn leave_other_jobs(&mut self, id: Waiter, key: &Key) {
    let mut abandoned = Vec::new();
    for (other, (job, images)) in &mut self.pending {
      if other != key && other.same_source(key) {
        images.retain(|(waiting, _)| *waiting != id);
        if images.is_empty() {
          abandoned.push((other.clone(), *job));
        }
      }
    }
    for (other, job) in abandoned {
      self.pending.remove(&other);
      // One already started still finishes, and its picture is dropped.
      if let Some(worker) = &mut self.worker {
        worker.cancel(job);
      }
    }
  }
}

/// What [`Icons::leaving`] found for a transition's outgoing picture.
pub(super) enum Leaving {
  None,
  Empty,
  Ready(Key),
  Pending,
}
