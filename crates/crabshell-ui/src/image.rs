//! The bindings of [`Image`](crate::Image) and [`Icon`](crate::Icon), an
//! image's transition to a new source, and what the platform asks of an
//! image: a repaint of one GIF's box when its next frame is due.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use crabshell_reactive::{Owner, Signal, untrack};

use crate::animation::{self, Busy, Transition};
use crate::tree::{Change, ImageNode, NodeId, NodeKind, Tree, borrow, replace};
use crate::widgets::{
  Fit, IconProps, IconSource, ImageFilters, ImageProps, dither_levels, filter_value,
};
use crate::window::Window;

/// Numbers every image mounted, in every window, so the renderer's
/// playback of one GIF and the platform's repaint of it can't mix two up.
static NEXT_IMAGE: AtomicU64 = AtomicU64::new(0);

/// The most dropped images kept for the renderer to hear of; a shell
/// without one stops counting there.
const MAX_DROPPED: usize = 4096;

thread_local! {
  /// The ids of images dropped since [`dropped_images`] last ran.
  static DROPPED: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
  /// Images whose transition's new source the renderer couldn't load,
  /// with that source, until the transition's next tick.
  static FAILED: RefCell<Vec<(u64, IconSource)>> = const { RefCell::new(Vec::new()) };
  /// Images whose transition's new source the renderer is decoding, with
  /// that source, until the picture comes in.
  static DECODING: RefCell<Vec<(u64, IconSource)>> = const { RefCell::new(Vec::new()) };
  /// Image transitions taken off the animation clock while their new
  /// picture decodes, resumed once it arrives or fails.
  static PARKED: RefCell<Vec<ParkedTransition>> = const { RefCell::new(Vec::new()) };
  /// The images with a `status` signal: their id, the signal and the
  /// source they show.
  static WATCHED: RefCell<Vec<(u64, Signal<ImageStatus>, IconSource)>> =
    const { RefCell::new(Vec::new()) };
  /// A report changed a status signal since [`image_status_changed`]
  /// last ran.
  static STATUS_CHANGED: Cell<bool> = const { Cell::new(false) };
  /// A watched image went back to Loading, or a preload image has a
  /// picture to load, since [`image_sources_changed`] last ran.
  static SOURCES_CHANGED: Cell<bool> = const { Cell::new(false) };
  /// The ids of the images with `preload` on.
  static PRELOADING: RefCell<HashSet<u64>> = RefCell::new(HashSet::new());
}

/// Where an [`Image`](crate::Image)'s picture is, as Qt's `Image.status`,
/// written to the signal [`Image::status`](crate::Image::status) takes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ImageStatus {
  /// The source is an empty path or icon name, or none, so nothing is
  /// shown. The default.
  #[default]
  Empty,
  /// The source is new and its picture hasn't loaded yet: it is read in
  /// the loop turn that set it, or decoded off the loop's thread.
  Loading,
  /// The source's picture loaded, whether it was drawn or not.
  Ready,
  /// The source can't be read or decoded, or is past the size limits.
  Failed,
}

/// Writes `status` to image `id`'s status signal while it shows
/// `source`, if that changes it. A renderer calls it as it loads a
/// picture, with [`ImageStatus::Ready`] when the image's source loaded and
/// [`ImageStatus::Failed`] when it can't be, whether the image is drawn or
/// not (see [`WindowView::loading_images`](crate::WindowView::loading_images)). A report
/// about another source, an empty one, or an image without a `status`
/// signal changes nothing. The platform then asks
/// [`image_status_changed`] and runs the reactive flush.
pub fn image_status(id: u64, source: &IconSource, status: ImageStatus) {
  if is_empty(source) {
    return;
  }
  let _ = WATCHED.try_with(|watched| {
    for (_, signal, _) in watched
      .borrow()
      .iter()
      .filter(|(at, _, shown)| *at == id && shown == source)
    {
      if write_status(*signal, status) {
        STATUS_CHANGED.with(|changed| changed.set(true));
      }
    }
  });
}

/// Whether a report since the last call changed an image's status
/// signal, so the platform runs the reactive flush for what reads it.
pub fn image_status_changed() -> bool {
  STATUS_CHANGED.with(|changed| changed.replace(false))
}

/// Whether image `id` has [`Image::preload`](crate::Image::preload) on,
/// so a renderer keeps the picture it loaded for it cached.
pub fn image_preloads(id: u64) -> bool {
  PRELOADING
    .try_with(|preloading| preloading.borrow().contains(&id))
    .unwrap_or(false)
}

/// Asks the platform to load `image`'s picture if it preloads one.
fn ask_to_preload(image: &ImageNode) {
  if image.preload
    && image
      .source
      .as_ref()
      .is_some_and(|source| !is_empty(source))
  {
    SOURCES_CHANGED.with(|changed| changed.set(true));
  }
}

/// Whether an image with a `status` signal, or a preload image, got a new
/// source since the last call, so its picture waits to load. The platform then has the
/// renderer load each window's waiting images, drawn or not, as
/// `Renderer::load_images` does, since a hidden image may be shown only
/// once it is Ready.
pub fn image_sources_changed() -> bool {
  SOURCES_CHANGED.with(|changed| changed.replace(false))
}

/// Writes `status` to `signal` if that changes it, and says whether it
/// did.
fn write_status(signal: Signal<ImageStatus>, status: ImageStatus) -> bool {
  untrack(|| signal.try_get()) != Some(status) && signal.try_set(status)
}

/// Watches image `id`'s status with `signal`, from its source's binding.
fn watch(id: u64, signal: Signal<ImageStatus>) {
  WATCHED.with(|watched| watched.borrow_mut().push((id, signal, empty_source())));
}

/// Image `id` shows `source` now: its status goes back to Loading, or to
/// Empty for an empty path or name.
fn watch_source(id: u64, source: &IconSource) {
  WATCHED.with(|watched| {
    for (_, signal, shown) in watched.borrow_mut().iter_mut().filter(|(at, ..)| *at == id) {
      source.clone_into(shown);
      let status = match is_empty(source) {
        true => ImageStatus::Empty,
        false => ImageStatus::Loading,
      };
      write_status(*signal, status);
      if status == ImageStatus::Loading {
        SOURCES_CHANGED.with(|changed| changed.set(true));
      }
    }
  });
}

/// The source an image shows nothing for: an empty path.
pub(crate) fn empty_source() -> IconSource {
  IconSource::File(PathBuf::new())
}

/// Whether `source` is an empty path or icon name, which shows nothing.
fn is_empty(source: &IconSource) -> bool {
  match source {
    IconSource::File(path) => path.as_os_str().is_empty(),
    IconSource::Name(name) => name.is_empty(),
    IconSource::Pixels(_) | IconSource::Bytes(_) => false,
  }
}

/// Whether image `id` has a `status` signal that still says Loading.
pub(crate) fn awaits_status(id: u64) -> bool {
  WATCHED
    .try_with(|watched| {
      watched.borrow().iter().any(|(at, signal, _)| {
        *at == id && untrack(|| signal.try_get()) == Some(ImageStatus::Loading)
      })
    })
    .unwrap_or(false)
}

/// How many images have a status watched, for tests.
#[cfg(test)]
pub(crate) fn watched_images() -> usize {
  WATCHED.with(|watched| watched.borrow().len())
}

/// The ids of images removed, or in windows dropped, since the last call,
/// so a renderer can let go of what it kept for them, such as the picture
/// a transition was leaving.
pub fn dropped_images() -> Vec<u64> {
  DROPPED.with(|dropped| std::mem::take(&mut *dropped.borrow_mut()))
}

/// An image transition parked off the animation clock while its new
/// picture decodes, resumed once the picture comes in or fails.
struct ParkedTransition {
  image_id: u64,
  tree: Weak<RefCell<Tree>>,
  node: NodeId,
  owner: Owner,
  play: Rc<Cell<u64>>,
  generation: u64,
  transition: Transition,
  label: Rc<str>,
  busy: Option<Busy>,
}

/// Tells image `id`'s transition that the renderer can't load its new
/// `source`, so at its next tick it ends at once, leaving the old picture
/// shown and its box still. The reverse of [`dropped_images`]: a renderer
/// calls it while drawing. A report for an image with no transition
/// running, or one to another source, changes nothing.
pub fn image_source_failed(id: u64, source: &IconSource) {
  let was_decoding = DECODING.with(|decoding| {
    let mut decoding = decoding.borrow_mut();
    let before = decoding.len();
    decoding.retain(|(at, path)| !(*at == id && path == source));
    decoding.len() != before
  });
  FAILED.with(|failed| {
    let mut failed = failed.borrow_mut();
    if failed.len() < MAX_DROPPED && !failed.iter().any(|(at, path)| *at == id && path == source) {
      failed.push((id, source.clone()));
    }
  });
  if was_decoding {
    wake_parked(id);
  }
}

/// Tells image `id`'s transition that the renderer is still decoding its
/// new `source`, so its clock waits at the start, the old picture shown,
/// until [`Window::repaint_image`] says the picture came in. A renderer
/// calls it while drawing. A report for another source holds nothing.
pub fn image_source_decoding(id: u64, source: &IconSource) {
  DECODING.with(|decoding| {
    let mut decoding = decoding.borrow_mut();
    if decoding.len() < MAX_DROPPED
      && !decoding
        .iter()
        .any(|(at, path)| *at == id && path == source)
    {
      decoding.push((id, source.clone()));
    }
  });
}

/// Whether the renderer said it is decoding `source` for image `id`.
fn source_decoding(id: u64, source: Option<&IconSource>) -> bool {
  DECODING.with(|decoding| {
    decoding
      .borrow()
      .iter()
      .any(|(at, path)| *at == id && Some(path) == source)
  })
}

/// Removes and returns the parked transition for image `id`, if any.
fn take_parked(id: u64) -> Option<ParkedTransition> {
  PARKED
    .try_with(|list| {
      let mut list = list.borrow_mut();
      let index = list.iter().position(|entry| entry.image_id == id)?;
      Some(list.swap_remove(index))
    })
    .ok()
    .flatten()
}

/// Parks `parked` off the animation clock, replacing any older parked
/// transition for the same image.
fn park_transition(parked: ParkedTransition) {
  let replaced = take_parked(parked.image_id);
  PARKED.with(|list| list.borrow_mut().push(parked));
  drop(replaced);
}

/// Drops any parked transition for image `id` without resuming it.
fn drop_parked(id: u64) {
  drop(take_parked(id));
}

/// Moves any parked transition for image `id` back onto the animation
/// clock, starting fresh at its next tick.
fn wake_parked(id: u64) {
  if let Some(parked) = take_parked(id) {
    run_image_transition(parked, None);
  }
}

/// Forgets what the renderer said it decodes for image `id` and resumes
/// any transition waiting on it.
fn decoded(id: u64) {
  let _ = DECODING.try_with(|decoding| decoding.borrow_mut().retain(|(at, _)| *at != id));
  wake_parked(id);
}

/// How many decoding reports are held, for tests.
#[cfg(test)]
pub(crate) fn decoding_reports() -> usize {
  DECODING.with(|decoding| decoding.borrow().len())
}

/// How many image transitions are parked waiting for decode, for tests.
#[cfg(test)]
pub(crate) fn parked_transitions() -> usize {
  PARKED.with(|list| list.borrow().len())
}

/// How many reports wait for a transition's tick, for tests.
#[cfg(test)]
pub(crate) fn failed_reports() -> usize {
  FAILED.with(|failed| failed.borrow().len())
}

/// Whether the renderer said image `id` can't load `source`, using up
/// every report about `id`.
fn source_failed(id: u64, source: Option<&IconSource>) -> bool {
  FAILED.with(|failed| {
    let mut found = false;
    failed.borrow_mut().retain(|(at, path)| {
      let mine = *at == id;
      found |= mine && Some(path) == source;
      !mine
    });
    found
  })
}

impl Drop for ImageNode {
  fn drop(&mut self) {
    // At thread exit the list may be gone already; nobody is left to ask.
    let _ = DROPPED.try_with(|dropped| {
      let mut dropped = dropped.borrow_mut();
      if dropped.len() < MAX_DROPPED {
        dropped.push(self.id);
      }
    });
    // A report about it would wait for a tick that never comes.
    let _ = FAILED.try_with(|failed| failed.borrow_mut().retain(|(id, _)| *id != self.id));
    let _ = DECODING.try_with(|decoding| decoding.borrow_mut().retain(|(at, _)| *at != self.id));
    drop_parked(self.id);
    if let Some(play) = self.play.take() {
      play.set(play.get().wrapping_add(1));
      animation::sweep_cancelled();
    }
    let _ = WATCHED.try_with(|watched| watched.borrow_mut().retain(|(id, ..)| *id != self.id));
    let _ = PRELOADING.try_with(|preloading| preloading.borrow_mut().remove(&self.id));
  }
}

impl ImageNode {
  pub(crate) fn new() -> ImageNode {
    ImageNode {
      id: NEXT_IMAGE.fetch_add(1, Ordering::Relaxed),
      source: None,
      width: crate::Image::DEFAULT_SIZE,
      height: crate::Image::DEFAULT_SIZE,
      fit: Fit::default(),
      filters: ImageFilters::default(),
      filter_overrides: 0,
      playing: true,
      transition: ImageTransition::None,
      leaving: None,
      play: None,
      preload: false,
    }
  }
}

/// How an [`Image`](crate::Image) shows a new source: at once, or coming
/// in over the old picture over a [`Transition`], which gives its time,
/// curve and delay. Both pictures are drawn at the image's size, fit and
/// filters.
///
/// ```
/// use crabshell_ui::{Easing, ImageTransition, Transition};
///
/// const WALLPAPER: ImageTransition =
///     ImageTransition::wipe(Transition::new(800).easing(Easing::InOutCubic), 90.0);
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
pub enum ImageTransition {
  /// The new picture replaces the old at once. The default.
  #[default]
  None,
  /// The new picture fades in as the old one fades out.
  Crossfade(Transition),
  /// An edge sweeps across the box in the direction of the angle, in
  /// degrees as CSS's gradient angle: 0 toward the top, 90 toward the
  /// right. The new picture is behind it. An angle that isn't finite
  /// counts as 90.
  Wipe(Transition, f32),
  /// A circle grows from the middle until it covers the box, the new
  /// picture inside it.
  Circle(Transition),
  /// The old picture breaks into growing blocks and the new one sharpens
  /// out of them.
  Pixelate(Transition),
}

impl ImageTransition {
  /// No transition: a new source shows at once.
  pub const fn none() -> ImageTransition {
    ImageTransition::None
  }

  /// A crossfade over `transition`.
  pub const fn crossfade(transition: Transition) -> ImageTransition {
    ImageTransition::Crossfade(transition)
  }

  /// A wipe toward `angle` degrees over `transition`.
  pub const fn wipe(transition: Transition, angle: f32) -> ImageTransition {
    ImageTransition::Wipe(transition, angle)
  }

  /// A circle reveal over `transition`.
  pub const fn circle(transition: Transition) -> ImageTransition {
    ImageTransition::Circle(transition)
  }

  /// A pixelation over `transition`.
  pub const fn pixelate(transition: Transition) -> ImageTransition {
    ImageTransition::Pixelate(transition)
  }

  /// Its time and curve, `None` for none.
  pub const fn transition(self) -> Option<Transition> {
    match self {
      ImageTransition::None => None,
      ImageTransition::Crossfade(transition)
      | ImageTransition::Wipe(transition, _)
      | ImageTransition::Circle(transition)
      | ImageTransition::Pixelate(transition) => Some(transition),
    }
  }
}

/// The picture a running transition leaves.
pub(crate) struct Leaving {
  pub(crate) source: IconSource,
  /// How far along the transition is, eased.
  pub(crate) t: f32,
  /// Which transition of the image it is, so one replaced stops.
  generation: u64,
}

/// Bitmask of individual filter props set on `props`, matching
/// [`ImageFilters::keeping`].
fn filter_overrides(props: &ImageProps) -> u16 {
  let set = [
    props.tint.is_some(),
    props.brightness.is_some(),
    props.contrast.is_some(),
    props.saturation.is_some(),
    props.blur.is_some(),
    props.pixelate.is_some(),
    props.halftone.is_some(),
    props.min_dot.is_some(),
    props.dither.is_some(),
    props.dither_mode.is_some(),
    props.decode_size.is_some(),
    props.wash.is_some(),
    props.thumbnail.is_some(),
  ];
  let mut mask = 0_u16;
  for (bit, present) in set.into_iter().enumerate() {
    if present {
      mask |= 1 << bit;
    }
  }
  mask
}

/// Sets `slot` to `value`: a change repaints, never lays out.
fn repaint<T: PartialEq>(slot: &mut T, value: T) -> Change {
  match replace(slot, value) {
    Change::None => Change::None,
    _ => Change::Paint,
  }
}

impl Tree {
  pub(crate) fn bind_image(&mut self, id: NodeId, props: ImageProps) {
    let overrides = if props.filters.is_some() {
      filter_overrides(&props)
    } else {
      0
    };
    self.images.push(id);
    if let (Some(signal), Some(NodeKind::Image(image))) =
      (props.status, self.node(id).map(|node| &node.kind))
    {
      watch(image.id, signal);
    }
    self.bind(id, props.source, "image", |tree, id, value| {
      let started_at = animation::start_time();
      let mut cancelled = false;
      let mut started = None;
      // A new picture of the same size only needs a repaint.
      tree.update(id, |node| {
        let drawn = node.rect.is_some();
        let NodeKind::Image(image) = &mut node.kind else {
          return Change::None;
        };
        if image.source.as_ref() == Some(&value) {
          return Change::None;
        }
        drop_parked(image.id);
        let _ = DECODING.try_with(|decoding| {
          decoding
            .borrow_mut()
            .retain(|(at, path)| !(*at == image.id && path != &value));
        });
        if let Some(play) = &image.play {
          play.set(play.get().wrapping_add(1));
          cancelled = true;
        }
        watch_source(image.id, &value);
        let old = image.source.replace(value);
        ask_to_preload(image);
        let transition = image
          .transition
          .transition()
          .filter(|transition| !transition.is_instant());
        // Mid-transition, it leaves the picture most of the box shows.
        let old = match image.leaving.take() {
          Some(leaving) if leaving.t < 0.5 => Some(leaving.source),
          _ => old,
        };
        // One not drawn yet has nothing to leave, and one going back to
        // what it shows needs no transition.
        let old = old.filter(|old| image.source.as_ref() != Some(old));
        if let (Some(old), Some(transition), true) = (old, transition, drawn) {
          let play = Rc::clone(image.play.get_or_insert_with(|| Rc::new(Cell::new(0))));
          let generation = play.get();
          image.leaving = Some(Leaving {
            source: old,
            t: 0.0,
            generation,
          });
          started = Some((image.id, play, generation, transition));
        }
        Change::Paint
      });
      if cancelled {
        animation::sweep_cancelled();
      }
      if let Some((image_id, play, generation, transition)) = started {
        animation::preserve_last_tick(started_at);
        tree.start_image_transition(id, image_id, play, generation, transition, started_at);
      }
    });
    // A preload image's new size is a new picture to load.
    self.bind_opt(id, props.width, "width", |tree, id, value| {
      tree.update_image(id, |image| {
        let change = replace(&mut image.width, value);
        ask_to_preload(image);
        change
      });
    });
    self.bind_opt(id, props.height, "height", |tree, id, value| {
      tree.update_image(id, |image| {
        let change = replace(&mut image.height, value);
        ask_to_preload(image);
        change
      });
    });
    self.bind_opt(id, props.preload, "preload", |tree, id, value| {
      tree.update_image(id, |image| {
        let change = replace(&mut image.preload, value);
        PRELOADING.with(|preloading| match value {
          true => preloading.borrow_mut().insert(image.id),
          false => preloading.borrow_mut().remove(&image.id),
        });
        ask_to_preload(image);
        change
      });
    });
    self.bind_opt(id, props.fit, "fit", |tree, id, value| {
      tree.update_image(id, |image| repaint(&mut image.fit, value));
    });
    if overrides != 0 {
      self.update_image(id, |image| {
        image.filter_overrides = overrides;
        Change::None
      });
    }
    self.bind_opt(id, props.filters, "filters", |tree, id, value| {
      let value = value.sanitized();
      tree.update_image(id, |image| {
        let next = value.keeping(image.filters, image.filter_overrides);
        repaint(&mut image.filters, next)
      });
    });
    self.bind_opt(id, props.tint, "tint", |tree, id, value| {
      tree.update_image(id, |image| repaint(&mut image.filters.tint, value));
    });
    self.bind_opt(id, props.brightness, "brightness", |tree, id, value| {
      let value = filter_value(value, 1.0);
      tree.update_image(id, |image| repaint(&mut image.filters.brightness, value));
    });
    self.bind_opt(id, props.contrast, "contrast", |tree, id, value| {
      let value = filter_value(value, 1.0);
      tree.update_image(id, |image| repaint(&mut image.filters.contrast, value));
    });
    self.bind_opt(id, props.saturation, "saturation", |tree, id, value| {
      let value = filter_value(value, 1.0);
      tree.update_image(id, |image| repaint(&mut image.filters.saturation, value));
    });
    self.bind_opt(id, props.blur, "blur", |tree, id, value| {
      let value = filter_value(value, 0.0);
      tree.update_image(id, |image| repaint(&mut image.filters.blur, value));
    });
    self.bind_opt(id, props.pixelate, "pixelate", |tree, id, value| {
      let value = filter_value(value, 0.0);
      tree.update_image(id, |image| repaint(&mut image.filters.pixelate, value));
    });
    self.bind_opt(id, props.halftone, "halftone", |tree, id, value| {
      let value = filter_value(value, 0.0);
      tree.update_image(id, |image| repaint(&mut image.filters.halftone, value));
    });
    self.bind_opt(id, props.min_dot, "min_dot", |tree, id, value| {
      let value = filter_value(value, 0.0);
      tree.update_image(id, |image| repaint(&mut image.filters.min_dot, value));
    });
    self.bind_opt(id, props.dither, "dither", |tree, id, value| {
      let value = dither_levels(value);
      tree.update_image(id, |image| repaint(&mut image.filters.dither, value));
    });
    self.bind_opt(id, props.dither_mode, "dither_mode", |tree, id, value| {
      tree.update_image(id, |image| repaint(&mut image.filters.dither_mode, value));
    });
    self.bind_opt(id, props.decode_size, "decode_size", |tree, id, value| {
      tree.update_image(id, |image| repaint(&mut image.filters.decode_size, value));
    });
    self.bind_opt(id, props.wash, "wash", |tree, id, value| {
      tree.update_image(id, |image| repaint(&mut image.filters.wash, value));
    });
    self.bind_opt(id, props.thumbnail, "thumbnail", |tree, id, value| {
      tree.update_image(id, |image| repaint(&mut image.filters.thumbnail, value));
    });
    self.bind_opt(id, props.playing, "playing", |tree, id, value| {
      tree.update_image(id, |image| repaint(&mut image.playing, value));
    });
    self.bind_opt(id, props.transition, "transition", |tree, id, value| {
      tree.update_image(id, |image| repaint(&mut image.transition, value));
    });
  }

  /// Moves image `id`'s transition number `generation` with the animation
  /// clock, repainting its box each tick, until it ends, when the old
  /// picture is let go, or another replaces it.
  fn start_image_transition(
    &self,
    node: NodeId,
    image_id: u64,
    play: Rc<Cell<u64>>,
    generation: u64,
    transition: Transition,
    started: Option<Instant>,
  ) {
    let Some(image_node) = self.node(node) else {
      return;
    };
    let label: Rc<str> = format!("{}.transition", image_node.path).into();
    let owner = image_node.cx.owner();
    let busy = image_node.cx.busy();
    run_image_transition(
      ParkedTransition {
        image_id,
        tree: self.this.clone(),
        node,
        owner,
        play,
        generation,
        transition,
        label,
        busy,
      },
      started,
    );
  }

  pub(crate) fn bind_icon(&mut self, id: NodeId, props: IconProps) {
    self.bind(id, props.source, "icon", |tree, id, value| {
      // A new picture of the same size only needs a repaint.
      tree.update_icon(id, |icon| repaint(&mut icon.source, Some(value)));
    });
    self.bind_opt(id, props.fallback, "fallback", |tree, id, value| {
      tree.update_icon(id, |icon| repaint(&mut icon.fallback, Some(value)));
    });
    self.bind_opt(id, props.size, "size", |tree, id, value| {
      tree.update_icon(id, |icon| replace(&mut icon.size, value));
    });
    self.bind_opt(id, props.tint, "tint", |tree, id, value| {
      tree.update_icon(id, |icon| repaint(&mut icon.tint, value));
    });
  }
}

impl Window {
  /// Repaints the box of image `id`, as when the renderer says a GIF's
  /// next frame is due or a picture it decoded came in, which also ends
  /// its transition's wait for it, and returns whether it did. `id` can
  /// also be a [`ShaderEffect`](crate::ShaderEffect)'s
  /// [`ShaderView::id`](crate::ShaderView::id), whose `image` or `image2`
  /// came in. An image or a shader in
  /// another window, removed, hidden, not laid out yet, or at opacity 0 or
  /// under a widget at opacity 0 repaints nothing: the renderer skips it.
  pub fn repaint_image(&self, id: u64) -> bool {
    let mut tree = borrow(&self.tree);
    let found = tree.images.iter().copied().find(|&node| {
      matches!(tree.node(node), Some(node) if node.rect.is_some()
        && matches!(&node.kind, NodeKind::Image(image) if image.id == id))
    });
    // A shader's id is its node's, past 32 bits, where no image's gets; the
    // tree would take a smaller one for the node in that slot.
    let shader = NodeId::from(id);
    let found = found.or_else(|| {
      let node = tree.node(shader).filter(|_| id > u64::from(u32::MAX))?;
      (node.rect.is_some() && matches!(node.kind, NodeKind::Shader(_))).then_some(shader)
    });
    // A picture that came in ends any wait for it.
    decoded(id);
    let Some(node) = found.filter(|&node| !tree.transparent(node)) else {
      return false;
    };
    tree.invalidate(node, Change::Paint);
    true
  }
}

/// Puts `parked` on the animation clock, counting from `started`. If its
/// source is still decoding on a tick, it parks off the clock instead of
/// spinning every frame until `repaint_image` or `image_source_failed`
/// resumes it.
fn run_image_transition(parked: ParkedTransition, mut started: Option<Instant>) {
  let ParkedTransition {
    image_id,
    tree,
    node: id,
    owner,
    play,
    generation,
    transition,
    label,
    busy,
  } = parked;
  let step_label = Rc::clone(&label);
  let tag = (Rc::clone(&play), generation);
  animation::start_tagged(
    label,
    busy,
    Some(tag),
    Box::new(move |now| {
      if play.get() != generation || owner.is_disposed() {
        return false;
      }
      let Some(tree_rc) = tree.upgrade() else {
        return false;
      };
      let Ok(mut tree) = tree_rc.try_borrow_mut() else {
        return true;
      };
      // While its new picture is decoded, park off the animation clock so
      // nothing spins at 60-144 Hz until decode finishes or fails.
      let held = tree.node(id).and_then(|node| match &node.kind {
        NodeKind::Image(image)
          if image
            .leaving
            .as_ref()
            .is_some_and(|leaving| leaving.generation == generation)
            && source_decoding(image.id, image.source.as_ref()) =>
        {
          Some(node.cx.busy())
        }
        _ => None,
      });
      if let Some(busy) = held {
        park_transition(ParkedTransition {
          image_id,
          tree: Rc::downgrade(&tree_rc),
          node: id,
          owner,
          play: Rc::clone(&play),
          generation,
          transition,
          label: Rc::clone(&step_label),
          busy,
        });
        return false;
      }
      let begun = *started.get_or_insert(now);
      let waiting = transition.waiting(begun, now);
      let (t, mut ended) = transition.progress(begun, now);
      let mut mine = false;
      tree.update_image(id, |image| {
        let Some(leaving) = image
          .leaving
          .as_mut()
          .filter(|leaving| leaving.generation == generation)
        else {
          return Change::None;
        };
        let failed = source_failed(image.id, image.source.as_ref());
        mine = true;
        ended |= failed;
        if ended {
          image.leaving = None;
        } else if waiting {
          // Nothing on screen changes until the delay is over.
          return Change::None;
        } else {
          leaving.t = t;
        }
        Change::Paint
      });
      if mine && !ended {
        animation::rest(
          transition.rest_until(begun, now),
          now,
          Some(owner),
          Some((Rc::clone(&play), generation)),
        );
      }
      mine && !ended
    }),
  );
}
