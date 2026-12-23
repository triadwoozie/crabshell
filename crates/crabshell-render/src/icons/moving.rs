//! Animations' frames and captures: the pictures that change while shown.

use std::rc::Rc;
use std::time::Instant;

use crabshell_ui::{CaptureView, ImageFilters, ImageView};
use tiny_skia::{IntRect, PixmapRef};

use super::key::{FilterKey, Key, Shared};
use super::{Capture, Icons, Playback};
use crate::picture::Ready;

impl Icons {
  /// Marks `image`, an animation of `count` frames in entry `key`, drawn,
  /// and returns the frame it is on. Another file starts it over.
  pub(super) fn play(&mut self, image: &ImageView<'_>, key: &Key, count: usize) -> usize {
    let playback = self
      .playbacks
      .entry(image.id)
      .or_insert_with(|| Playback::new(key.clone()));
    if !playback.key.same_file(key) {
      *playback = Playback::new(key.clone());
    }
    playback.key = key.clone();
    playback.frame = playback.frame.min(count - 1);
    playback.drawn = true;
    playback.playing = image.playing;
    if playback.used != self.frame || playback.window != self.window {
      playback.tiles.clear();
    }
    if !playback.tiles.contains(&self.tile) {
      playback.tiles.push(self.tile);
    }
    playback.window = self.window;
    playback.used = self.frame;
    if !image.playing {
      playback.due = None;
    }
    playback.frame
  }

  /// Whether image `id` is an animation that was drawn.
  pub(crate) fn animates(&self, id: u64) -> bool {
    self.playbacks.contains_key(&id)
  }

  /// When the next frame of an animation is due. One drawn since the last
  /// call is due its frame's delay after the frame was, or after `now` if
  /// that has passed. `None` while none plays.
  pub(crate) fn next_frame(&mut self, now: Instant) -> Option<Instant> {
    let Icons {
      playbacks, cache, ..
    } = self;
    for playback in playbacks.values_mut() {
      if !std::mem::take(&mut playback.drawn)
        || !playback.playing
        || playback.finished
        || playback.due.is_some()
      {
        continue;
      }
      let delay = cache
        .get(&playback.key)
        .and_then(|entry| entry.frames.as_ref())
        .and_then(|frames| frames.frames.get(playback.frame))
        .map(|frame| frame.delay);
      if let Some(delay) = delay {
        playback.due = Some(match playback.since {
          Some(since) if since + delay > now => since + delay,
          _ => now + delay,
        });
      }
    }
    playbacks.values().filter_map(|playback| playback.due).min()
  }

  /// Moves each animation whose frame is due by `now` on a frame, looping
  /// as its GIF says, and returns their image ids to repaint.
  pub(crate) fn advance(&mut self, now: Instant) -> Vec<u64> {
    let mut moved = Vec::new();
    for (&id, playback) in &mut self.playbacks {
      let Some(due) = playback.due.filter(|due| *due <= now) else {
        continue;
      };
      playback.due = None;
      playback.since = Some(due);
      let Some(frames) = self
        .cache
        .get(&playback.key)
        .and_then(|entry| entry.frames.as_ref())
      else {
        continue;
      };
      if playback.frame + 1 < frames.frames.len() {
        playback.frame += 1;
      } else if frames
        .repeats
        .is_none_or(|repeats| playback.played < repeats)
      {
        playback.played += 1;
        playback.frame = 0;
      } else {
        playback.finished = true;
        continue;
      }
      moved.push(id);
    }
    moved
  }

  /// The drawable part of a capture, scaled to the box in pixels. Each
  /// view keeps one copy, scaled and filtered again when its frame, box or
  /// `filters` change.
  /// A screencopy view can snap a crop to its box to avoid resampling.
  pub(crate) fn capture(
    &mut self,
    capture: &CaptureView<'_>,
    (width, height): (u32, u32),
    (filters, scale): (&ImageFilters, f32),
    snap_crop: bool,
  ) -> Option<&Ready> {
    let view = capture.id;
    let frame = capture.frame;
    let fit = capture.fit;
    if frame.width > crate::images::MAX_SIDE
      || frame.height > crate::images::MAX_SIDE
      || u64::from(frame.width) * u64::from(frame.height) > crate::images::MAX_PIXELS
    {
      tracing::warn!(
        width = frame.width,
        height = frame.height,
        "capture exceeds size limits"
      );
      return None;
    }
    if let Err(error) = crate::images::check(width, height) {
      tracing::warn!(width, height, %error, "capture destination exceeds size limits");
      return None;
    }
    // The same crop test that `shown` uses for a screencopy view.
    let Some([left, top, part_width, part_height]) = frame.drawn_part(capture.crop) else {
      if frame.drawn_part(None).is_none() {
        tracing::warn!(
          width = frame.width,
          height = frame.height,
          bytes = frame.rgba.len(),
          "invalid capture pixels"
        );
      }
      return None;
    };
    let crop = if capture.crop.is_some() {
      let crop = IntRect::from_xywh(left as i32, top as i32, part_width, part_height)?;
      Some(if snap_crop {
        box_sized(crop, (width, height), (frame.width, frame.height))
      } else {
        crop
      })
    } else {
      None
    };
    let shared = Shared(Rc::clone(&frame.rgba));
    let source_size = (frame.width, frame.height);
    let key = FilterKey::new(filters, scale);
    let kept = self.captures.get(&view).is_some_and(|kept| {
      kept.frame == shared
        && kept.source_size == source_size
        && (kept.width, kept.height, kept.fit, kept.crop) == (width, height, fit, crop)
        && kept.filters == key
    });
    if !kept {
      let scaled = PixmapRef::from_bytes(&frame.rgba, frame.width, frame.height)
        .ok_or_else(|| {
          format!(
            "{} bytes for {}x{}",
            frame.rgba.len(),
            frame.width,
            frame.height
          )
        })
        .and_then(|source| {
          // The crop is cut to the frame, so the part is never empty.
          let part = crop
            .map(|crop| {
              source
                .clone_rect(crop)
                .ok_or_else(|| format!("a crop of {crop:?} outside the frame"))
            })
            .transpose()?;
          if *filters != ImageFilters::new() {
            // A whole frame is copied here, since `finish` takes a pixmap.
            let picture = crate::images::Picture::Pixels(part.unwrap_or_else(|| source.to_owned()));
            return crate::images::finish(&picture, (width, height), fit, filters, scale);
          }
          match part {
            // Already the box's size, as `scale` would copy it.
            Some(part) if (part.width(), part.height()) == (width, height) => Ok(part),
            Some(part) => crate::images::scale(part.as_ref(), width, height, fit),
            None => crate::images::scale(source, width, height, fit),
          }
        });
      if let Err(error) = &scaled {
        tracing::warn!(%error, "couldn't draw a captured frame");
      }
      self.captures.insert(
        view,
        Capture {
          frame: shared,
          source_size,
          width,
          height,
          fit,
          crop,
          filters: key,
          pixmap: scaled.ok().map(Ready::from),
          used: self.frame,
        },
      );
    }
    let kept = self.captures.get_mut(&view)?;
    kept.used = self.frame;
    kept.pixmap.as_ref()
  }
}

/// `crop` cut at the box's size when it is at most a pixel off, as
/// rounding leaves a crop at the frame's own scale, so it is copied as it
/// is instead of the whole part scaled for that pixel. Kept in the frame.
fn box_sized(crop: IntRect, (width, height): (u32, u32), frame: (u32, u32)) -> IntRect {
  if crop.width().abs_diff(width) > 1 || crop.height().abs_diff(height) > 1 {
    return crop;
  }
  let (width, height) = (width.min(frame.0), height.min(frame.1));
  let x = (crop.x().max(0) as u32).min(frame.0 - width);
  let y = (crop.y().max(0) as u32).min(frame.1 - height);
  // Within the frame, at most 8192 pixels a side, so `as` keeps them.
  IntRect::from_xywh(x as i32, y as i32, width, height).unwrap_or(crop)
}
