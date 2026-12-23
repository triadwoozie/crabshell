//! The animation clock: the steps running and asleep on it, and the
//! watches that wait for a leaving item to stop.

use std::cell::{Cell, RefCell};
use std::panic::{self, AssertUnwindSafe};
use std::rc::Rc;
use std::time::Instant;

use crabshell_reactive::Owner;

use crate::input::panic_message;

/// One running animation: advanced to a time, it says whether it still
/// runs.
type Tick = Box<dyn FnMut(Instant) -> bool>;

/// A step on the clock, named for log lines, counted in its item, and
/// optionally tagged by a play generation so `cancel_play` can drop it
/// immediately without waiting for the next tick.
type Running = (Rc<str>, Option<Busy>, Option<(Rc<Cell<u64>>, u64)>, Tick);

/// How many animations run inside one item of a list with an exit, and
/// the item around it, so a leaving item knows when everything in it has
/// stopped.
pub(crate) struct Activity {
  running: Cell<usize>,
  outer: Option<Rc<Activity>>,
}

impl Activity {
  pub(crate) fn new(outer: Option<Rc<Activity>>) -> Rc<Activity> {
    Rc::new(Activity {
      running: Cell::new(0),
      outer,
    })
  }

  /// Adds `by` to this item's count and every item's around it.
  fn add(&self, by: isize) {
    let mut at = Some(self);
    while let Some(activity) = at {
      activity
        .running
        .set(activity.running.get().wrapping_add_signed(by));
      at = activity.outer.as_deref();
    }
  }
}

/// One animation counted as running in its item until it is dropped.
pub(crate) struct Busy(Rc<Activity>);

impl Busy {
  pub(crate) fn new(activity: &Rc<Activity>) -> Busy {
    activity.add(1);
    Busy(Rc::clone(activity))
  }
}

impl Drop for Busy {
  fn drop(&mut self) {
    self.0.add(-1);
  }
}

/// A leaving item waiting for everything in it to stop: `done` runs at
/// the first tick that finds nothing running there, unless `owner`, its
/// exit's, went first.
struct Watch {
  owner: Owner,
  activity: Rc<Activity>,
  done: Box<dyn FnOnce()>,
}

thread_local! {
  /// Everything is on one thread, so the clock is too. Each animation is
  /// named for log lines.
  static RUNNING: RefCell<Vec<Running>> = const { RefCell::new(Vec::new()) };
  static WATCHES: RefCell<Vec<Watch>> = const { RefCell::new(Vec::new()) };
  /// Steps taken off the clock through a pause. The timers wake them.
  static ASLEEP: RefCell<Vec<Sleeper>> = const { RefCell::new(Vec::new()) };
  /// What the step now running asked with [`sleep_until`].
  static SLEEP: Cell<Option<Nap>> = const { Cell::new(None) };
  /// When the clock last ticked.
  static LAST_TICK: Cell<Option<Instant>> = const { Cell::new(None) };
  /// How fast the clock runs against real time, and the real time and
  /// clock time when it last changed speed; no change keeps real time.
  pub(super) static SPEED: Cell<(f64, Option<(Instant, Instant)>)> = const { Cell::new((1.0, None)) };
}

/// The animation clock's time at the real time `real`. Every animation
/// counts on this clock, so a speed scales them all at once.
fn clock(real: Instant) -> Instant {
  let (speed, Some((at, clock_at))) = SPEED.get() else {
    return real;
  };
  if real >= at {
    clock_at + (real - at).mul_f64(speed)
  } else {
    clock_at
      .checked_sub((at - real).mul_f64(speed))
      .unwrap_or(clock_at)
  }
}

/// The real time when the animation clock reads `time`.
fn real(time: Instant) -> Instant {
  let (speed, Some((at, clock_at))) = SPEED.get() else {
    return time;
  };
  if time >= clock_at {
    at + (time - clock_at).div_f64(speed)
  } else {
    at.checked_sub((clock_at - time).div_f64(speed))
      .unwrap_or(at)
  }
}

/// Runs the animation clock at `speed` times real time from the real time
/// `now`; one that isn't finite and above 0 is logged and ignored.
pub(crate) fn set_speed(speed: f32, now: Instant) {
  if !(speed.is_finite() && speed > 0.0) {
    tracing::warn!("animation speed {speed} isn't finite and above 0, so it's ignored");
    return;
  }
  SPEED.set((f64::from(speed), Some((now, clock(now)))));
}

/// Starts `step`, named `label` for log lines and counted in `busy`'s
/// item, at the next [`advance_animations`].
pub(crate) fn start(label: Rc<str>, busy: Option<Busy>, step: Tick) {
  start_tagged(label, busy, None, step);
}

/// Starts `step` with an optional `(generation, id)` tag so [`cancel_play`]
/// or [`sweep_cancelled`] can remove it from the clock immediately.
pub(crate) fn start_tagged(
  label: Rc<str>,
  busy: Option<Busy>,
  play: Option<(Rc<Cell<u64>>, u64)>,
  step: Tick,
) {
  RUNNING.with(|running| running.borrow_mut().push((label, busy, play, step)));
}

/// Immediately drops any running or sleeping steps whose play tag no longer
/// matches, so pausing, replacing, or stopping an animation leaves
/// `animating()` and `next_timer()` quiet right away with no extra wakeup.
pub(crate) fn sweep_cancelled() {
  let dropped: Vec<Running> = RUNNING
    .try_with(|running| {
      let mut running = running.borrow_mut();
      if !running
        .iter()
        .any(|(_, _, play, _)| play.as_ref().is_some_and(|(cell, id)| cell.get() != *id))
      {
        return Vec::new();
      }
      let (gone, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut *running)
        .into_iter()
        .partition(|(_, _, play, _)| play.as_ref().is_some_and(|(cell, id)| cell.get() != *id));
      *running = kept;
      gone
    })
    .unwrap_or_default();
  for (label, busy, _, step) in dropped {
    drop(busy);
    drop_isolated(&label, step);
  }
  sweep_asleep();
  sweep_watches();
  if !is_animating() {
    let _ = LAST_TICK.try_with(|last| last.set(None));
  }
}

/// Bumps `generation` and immediately drops any running or sleeping steps
/// tagged with it, so pausing or stopping an animation leaves `animating()`
/// false right away with no extra frame wakeup.
pub(super) fn cancel_play(generation: &Rc<Cell<u64>>) -> u64 {
  let next = generation.get().wrapping_add(1);
  generation.set(next);
  sweep_cancelled();
  next
}

/// A pause a step asked for: until when, the owner whose going frees it,
/// and the play it belongs to, as its generation cell and the number it
/// started at, so a play replaced while asleep is freed too. A step
/// without them is freed at its deadline, by its own next tick.
pub(crate) struct Nap {
  pub(crate) deadline: Instant,
  pub(crate) owner: Option<Owner>,
  pub(crate) play: Option<(Rc<Cell<u64>>, u64)>,
}

/// A step asleep through its pause.
struct Sleeper {
  nap: Nap,
  running: Running,
}

impl Nap {
  /// Whether nothing waits for it any more.
  fn stale(&self) -> bool {
    self.owner.is_some_and(|owner| owner.is_disposed())
      || self
        .play
        .as_ref()
        .is_some_and(|(generation, id)| generation.get() != *id)
  }
}

/// Takes the step now running off the clock once it returns `true`, until
/// the nap's deadline, so a pause wakes the loop once instead of every
/// frame. It stays counted in its item, and is freed unwoken once stale.
pub(crate) fn sleep_until(nap: Nap) {
  SLEEP.with(|sleep| sleep.set(Some(nap)));
}

/// Takes the step now running off the clock until `until`, when its
/// animation next needs a tick, if that is after the next frame at `now`.
pub(crate) fn rest(
  until: Option<Instant>,
  now: Instant,
  owner: Option<Owner>,
  play: Option<(Rc<Cell<u64>>, u64)>,
) {
  if let Some(deadline) = until.filter(|&until| until > now) {
    sleep_until(Nap {
      deadline,
      owner,
      play,
    });
  }
}

/// Frees the sleeping steps whose owner is gone or whose play was
/// replaced, dropping them with the table released.
fn sweep_asleep() {
  let stale = ASLEEP
    .try_with(|asleep| asleep.borrow().iter().any(|sleeper| sleeper.nap.stale()))
    .unwrap_or(false);
  if !stale {
    return;
  }
  let gone = ASLEEP
    .try_with(|asleep| {
      let mut asleep = asleep.borrow_mut();
      let (gone, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut *asleep)
        .into_iter()
        .partition(|sleeper| sleeper.nap.stale());
      *asleep = kept;
      gone
    })
    .unwrap_or_default();
  for Sleeper {
    running: (label, busy, _, step),
    ..
  } in gone
  {
    drop(busy);
    drop_isolated(&label, step);
  }
}

/// Drops watches whose exit owner has already been disposed, releasing the
/// table borrow before dropping them.
fn sweep_watches() {
  let disposed = WATCHES
    .try_with(|watches| {
      watches
        .borrow()
        .iter()
        .any(|watch| watch.owner.is_disposed())
    })
    .unwrap_or(false);
  if !disposed {
    return;
  }
  let gone: Vec<Watch> = WATCHES
    .try_with(|watches| {
      let mut watches = watches.borrow_mut();
      let (gone, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut *watches)
        .into_iter()
        .partition(|watch| watch.owner.is_disposed());
      *watches = kept;
      gone
    })
    .unwrap_or_default();
  drop(gone);
}

/// When the first sleeping step wakes, having freed the stale ones.
pub(crate) fn next_wake() -> Option<Instant> {
  sweep_asleep();
  let deadline = ASLEEP.with(|asleep| {
    let asleep = asleep.borrow();
    asleep.iter().map(|sleeper| sleeper.nap.deadline).min()
  });
  deadline.map(real)
}

/// Puts the sleeping steps due at `now` back on the clock, having freed
/// the stale ones.
pub(crate) fn wake(now: Instant) {
  let now = clock(now);
  sweep_asleep();
  let due: Vec<Running> = ASLEEP.with(|asleep| {
    let mut asleep = asleep.borrow_mut();
    let (due, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut *asleep)
      .into_iter()
      .partition(|sleeper| sleeper.nap.deadline <= now);
    *asleep = kept;
    due.into_iter().map(|sleeper| sleeper.running).collect()
  });
  RUNNING.with(|running| running.borrow_mut().extend(due));
}

/// How many steps sleep, for tests.
#[cfg(test)]
pub(crate) fn asleep() -> usize {
  ASLEEP.with(|asleep| asleep.borrow().len())
}

/// Runs `done` at the first tick that finds nothing running in
/// `activity`'s item, while `owner` lasts. The clock ticks for it, so an
/// item with nothing moving is judged at once.
pub(crate) fn watch(owner: Owner, activity: Rc<Activity>, done: impl FnOnce() + 'static) {
  WATCHES.with(|watches| {
    watches.borrow_mut().push(Watch {
      owner,
      activity,
      done: Box::new(done),
    });
  });
}

/// Runs the watches whose items have stopped. Judged before the steps
/// move, so an animation started in the flush after the last tick, as
/// one that follows another's end, still counts.
fn judge_watches() {
  let watches = WATCHES.with(|watches| std::mem::take(&mut *watches.borrow_mut()));
  let mut kept = Vec::with_capacity(watches.len());
  for watch in watches {
    if watch.owner.is_disposed() {
      continue;
    }
    if watch.activity.running.get() == 0 {
      (watch.done)();
    } else {
      kept.push(watch);
    }
  }
  WATCHES.with(|watches| {
    let mut watches = watches.borrow_mut();
    kept.append(&mut watches);
    *watches = kept;
  });
}

/// Whether any step is actively on the clock or a live watch is ready to
/// finish on the next tick. A live watch whose item still has a sleeping or
/// parked animation (`running > 0`) stays quiet until that animation wakes
/// or finishes.
fn is_animating() -> bool {
  RUNNING
    .try_with(|running| !running.borrow().is_empty())
    .unwrap_or(false)
    || WATCHES
      .try_with(|watches| {
        watches
          .borrow()
          .iter()
          .any(|watch| !watch.owner.is_disposed() && watch.activity.running.get() == 0)
      })
      .unwrap_or(false)
}

/// Restores `LAST_TICK` to `started` when a replacement animation starts
/// immediately after `cancel_play` emptied the clock in the same turn.
pub(crate) fn preserve_last_tick(started: Option<Instant>) {
  if let Some(tick) = started {
    LAST_TICK.with(|last| {
      if last.get().is_none() {
        last.set(Some(tick));
      }
    });
  }
}

/// When an animation starting now should count from: the clock's last
/// tick while it runs, so one that replaces another moves at the very
/// next tick, or `None` when it is still, so the first tick is time 0.
pub(crate) fn start_time() -> Option<Instant> {
  if is_animating() {
    LAST_TICK.with(Cell::get)
  } else {
    None
  }
}

/// Whether an animation is running, so the platform should advance the
/// clock soon. `false` means nothing moves and nothing needs waking.
pub fn animating() -> bool {
  sweep_asleep();
  sweep_watches();
  is_animating()
}

/// Advances every running animation to `now`, writing their values, and
/// returns whether any still runs. Each one starts at the first call after
/// it began, so `now` there is its time 0. One that panics is logged and
/// dropped.
pub fn advance_animations(now: Instant) -> bool {
  let now = clock(now);
  LAST_TICK.with(|last| last.set(Some(now)));
  judge_watches();
  let steps = RUNNING.with(|running| std::mem::take(&mut *running.borrow_mut()));
  let mut kept = Vec::with_capacity(steps.len());
  for (label, busy, play, mut step) in steps {
    let ran = panic::catch_unwind(AssertUnwindSafe(|| step(now)));
    let sleep = SLEEP.with(Cell::take);
    match ran {
      Ok(true) => match sleep {
        Some(nap) => {
          let running = (label, busy, play, step);
          ASLEEP.with(|asleep| asleep.borrow_mut().push(Sleeper { nap, running }));
        }
        None => kept.push((label, busy, play, step)),
      },
      Ok(false) => drop_isolated(&label, step),
      Err(payload) => {
        tracing::error!(
          "animation {label} panicked and stops: {}",
          panic_message(payload.as_ref())
        );
        drop_isolated(&label, step);
      }
    }
  }
  RUNNING.with(|running| {
    // Animations started while these ran go after them.
    let mut running = running.borrow_mut();
    kept.append(&mut running);
    *running = kept;
  });
  let still = animating();
  if !still {
    // The clock stops, so the next animation counts from its own first
    // tick, not this one.
    LAST_TICK.with(|last| last.set(None));
  }
  still
}

/// Drops a finished step, and the user's values it holds, isolated.
fn drop_isolated(label: &str, step: Tick) {
  if let Err(payload) = panic::catch_unwind(AssertUnwindSafe(move || drop(step))) {
    tracing::error!(
      "dropping animation {label} panicked: {}",
      panic_message(payload.as_ref())
    );
  }
}
