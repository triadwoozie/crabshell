//! Decoding image files, and scaling raw pixels, off the loop's thread. One
//! worker thread takes the jobs in turn; it starts with the first job and
//! ends once none is left, so a shell decoding nothing has no thread waiting
//! and nothing to wake.

use std::collections::VecDeque;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex, MutexGuard};

use crabshell_ui::{Fit, ImageFilters};

use crate::animation::Frames;

/// What a job makes its picture from.
pub(crate) enum Input {
  /// A file or bytes, as [`crate::animation::frames`] draws it.
  Encoded(crate::images::Encoded),
  /// Raw pixels, copied since the thread can't share an `Rc`, and whether
  /// they are pixel art, as [`crate::images::of_pixels`] draws them.
  Pixels(tiny_skia::Pixmap, bool),
}

/// What to decode or scale.
pub(crate) struct Job {
  pub(crate) input: Input,
  /// Its size in bytes, used to decode smaller files ahead of large ones.
  pub(crate) bytes: u64,
  pub(crate) size: (u32, u32),
  pub(crate) fit: Fit,
  pub(crate) filters: ImageFilters,
  pub(crate) scale: f32,
  /// The bytes of frames a GIF may keep.
  pub(crate) room: usize,
  /// Where a filtered picture is kept on disk, if anywhere.
  pub(crate) home: Option<std::path::PathBuf>,
}

/// A job done: its number and what decoding gave.
pub(crate) type Done = (u64, Result<Frames, String>);

/// Called once from the worker when a job is done.
type Wake = Box<dyn FnOnce() + Send>;

/// The jobs waiting and done, shared with the worker.
#[derive(Default)]
struct Queue {
  waiting: VecDeque<(u64, Job)>,
  done: Vec<Done>,
  /// Whether a worker thread is running; it takes every job waiting.
  running: bool,
  wake: Option<Wake>,
}

/// Hands jobs to the worker thread and takes what it decoded.
#[derive(Default)]
pub(crate) struct Worker {
  // `Arc` and `Mutex`: the worker thread and the loop's both hold it.
  queue: Arc<Mutex<Queue>>,
  next: u64,
}

impl Worker {
  /// Queues `job`, starting the worker if none runs, and returns its
  /// number.
  pub(crate) fn send(&mut self, job: Job) -> u64 {
    self.next += 1;
    let number = self.next;
    let start = {
      let mut queue = lock(&self.queue);
      queue.waiting.push_back((number, job));
      !std::mem::replace(&mut queue.running, true)
    };
    if start {
      let queue = Arc::clone(&self.queue);
      let spawned = std::thread::Builder::new()
        .name(String::from("decode"))
        .spawn(move || work(&queue));
      if let Err(error) = spawned {
        // Decoded here instead: slow, but the picture still shows.
        tracing::warn!(%error, "couldn't start the image decoding thread");
        work(&self.queue);
      }
    }
    number
  }

  /// Takes job `number` back if the worker hasn't started it, and returns
  /// whether it did.
  pub(crate) fn cancel(&mut self, number: u64) -> bool {
    let mut queue = lock(&self.queue);
    let before = queue.waiting.len();
    queue.waiting.retain(|(waiting, _)| *waiting != number);
    queue.waiting.len() < before
  }

  /// Whether the worker thread runs, for tests.
  #[cfg(test)]
  pub(crate) fn running(&self) -> bool {
    lock(&self.queue).running
  }

  /// Leaves every job sent from now on waiting until [`release`](Self::release),
  /// for tests.
  #[cfg(test)]
  pub(crate) fn hold(&mut self) {
    // A worker that just woke the loop still looks for one more job.
    while std::mem::replace(&mut lock(&self.queue).running, true) {
      std::thread::yield_now();
    }
  }

  /// Starts the jobs [`hold`](Self::hold) left waiting, for tests.
  #[cfg(test)]
  pub(crate) fn release(&mut self) {
    let queue = Arc::clone(&self.queue);
    std::thread::spawn(move || work(&queue));
  }

  /// The jobs done since the last call.
  pub(crate) fn take(&mut self) -> Vec<Done> {
    std::mem::take(&mut lock(&self.queue).done)
  }

  /// Calls `wake` once a job is done, from the worker, or at once if one
  /// is done already. It replaces a `wake` given before.
  pub(crate) fn wake_when_done(&mut self, wake: Wake) {
    let now = {
      let mut queue = lock(&self.queue);
      if queue.done.is_empty() {
        queue.wake = Some(wake);
        None
      } else {
        Some(wake)
      }
    };
    if let Some(wake) = now {
      wake();
    }
  }
}

/// Decodes every job waiting, smallest file first so thumbnails don't stall
/// behind large wallpapers, and returns once none is left.
fn work(queue: &Mutex<Queue>) {
  loop {
    let Some((number, job)) = ({
      let mut queue = lock(queue);
      let pick = queue
        .waiting
        .iter()
        .enumerate()
        .min_by_key(|(_, (num, job))| {
          (
            job.bytes,
            u64::from(job.size.0) * u64::from(job.size.1),
            *num,
          )
        })
        .map(|(index, _)| index);
      let next = pick.and_then(|index| queue.waiting.remove(index));
      if next.is_none() {
        queue.running = false;
      }
      next
    }) else {
      return;
    };
    let Job {
      input,
      bytes: _,
      size,
      fit,
      filters,
      scale,
      room,
      home,
    } = job;
    // A decoder's bug ends this job, not the thread or the shell.
    let frames = std::panic::catch_unwind(AssertUnwindSafe(|| match input {
      Input::Encoded(path) => {
        crate::animation::frames(&path, size, fit, &filters, scale, room, home.as_deref())
      }
      Input::Pixels(pixmap, pixel_art) => {
        crate::images::of_pixels(pixmap, pixel_art, size, fit, &filters, scale).map(Frames::still)
      }
    }))
    .unwrap_or_else(|_| Err(String::from("the decoder panicked")));
    let wake = {
      let mut queue = lock(queue);
      queue.done.push((number, frames));
      queue.wake.take()
    };
    if let Some(wake) = wake {
      wake();
    }
  }
}

/// The queue, locked. Nothing panics while holding it, but a poisoned lock
/// still holds good data.
fn lock(queue: &Mutex<Queue>) -> MutexGuard<'_, Queue> {
  queue
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
}
