//! The clock: the time, truncated to a whole second, minute or day.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::sync::Once;
use std::time::{Duration, Instant};

use calloop::RegistrationToken;
use calloop::timer::TimeoutAction;
use crabshell_reactive::{Owner, ReadSignal, Signal, untrack};
use crabshell_ui::Cx;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp, Zoned};

use crate::Shared;

#[cfg(test)]
mod tests;
#[cfg(feature = "dbus")]
mod watch;

/// How often a clock changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Precision {
  /// On every whole second.
  Second,
  /// On every whole minute.
  Minute,
  /// At every midnight in the system time zone, for a date: once a day,
  /// 23 or 25 hours apart on a day the clocks change.
  Day,
}

/// How long after the first clock the system bus is reached, so its
/// connection stays off a first frame's path. A suspend before the
/// watcher listens goes unannounced, so it resyncs once it does.
#[cfg(feature = "dbus")]
const WATCH_AFTER: Duration = if cfg!(test) {
  Duration::from_millis(200)
} else {
  Duration::from_secs(1)
};

/// How early a timer may fire and still count as on its boundary.
const EARLY: SignedDuration = SignedDuration::from_millis(50);

/// The clocks of one shell: one per precision, each started on first use
/// and stopped when the last context that asked for it goes.
pub(crate) struct Clocks {
  shared: Rc<Shared>,
  started: RefCell<Vec<Clock>>,
  /// Whether the system bus watcher was started, once per shell.
  #[cfg(feature = "dbus")]
  watching: Cell<bool>,
}

struct Clock {
  precision: Precision,
  /// Holds `signal`, under the root, disposed with the last user.
  owner: Owner,
  signal: Signal<Zoned>,
  /// The contexts that asked for it and are still there.
  users: usize,
  /// Those of them with a window on the screen, or outside a scope that
  /// counts its windows. It ticks only while there is one.
  watchers: usize,
  /// Its timer in the event loop, set for the next boundary while it
  /// ticks.
  timer: Option<RegistrationToken>,
}

/// `cx.clock(precision)`.
pub(crate) fn clock(cx: &Cx, precision: Precision) -> ReadSignal<Zoned> {
  if let Some(clocks) = cx.service::<Clocks>() {
    let watching = Rc::new(Cell::new(false));
    // Made first, so a disposed context panics before anything is counted.
    cx.owner().signal(Release {
      clocks: Rc::clone(&clocks),
      precision,
      watching: Rc::clone(&watching),
    });
    let signal = clocks.get(precision);
    // Paused while none of the windows this context's scope counts is on
    // the screen: the effect follows their `shown`, so it needs no timer.
    let on_screen = cx.on_screen();
    // Weak, as only the user's `Release` holds the clocks.
    let clocks = Rc::downgrade(&clocks);
    let follow = move || {
      let on = on_screen.get();
      if watching.replace(on) != on
        && let Some(clocks) = clocks.upgrade()
      {
        clocks.watch(precision, on);
      }
    };
    untrack(follow.clone());
    cx.effect(follow);
    return signal;
  }
  static LOGGED: Once = Once::new();
  LOGGED.call_once(|| {
    tracing::warn!("cx.clock() needs the services the shell provides; this clock stands still");
  });
  let zone = TimeZone::system();
  let (shown, _) = boundaries(Timestamp::now(), precision, &zone);
  cx.signal(shown.to_zoned(zone)).read_only()
}

impl Clocks {
  pub(crate) fn new(shared: Rc<Shared>) -> Clocks {
    Clocks {
      shared,
      started: RefCell::new(Vec::new()),
      #[cfg(feature = "dbus")]
      watching: Cell::new(false),
    }
  }

  /// The clock for `precision`, started if nobody holds it, with one more
  /// user counted.
  fn get(self: &Rc<Self>, precision: Precision) -> ReadSignal<Zoned> {
    let mut started = self.started.borrow_mut();
    if let Some(clock) = started
      .iter_mut()
      .find(|clock| clock.precision == precision)
    {
      clock.users += 1;
      return clock.signal.read_only();
    }
    drop(started);
    #[cfg(feature = "dbus")]
    if !self.watching.replace(true)
      && let Some(bus) = self.shared.config.system_bus.clone()
      && let Some(event_loop) = self.shared.event_loop()
    {
      let clocks = Rc::clone(self);
      let mut bus = Some(bus);
      let later = Box::new(move || {
        if let Some(bus) = bus.take() {
          clocks.shared.spawn(watch::watch(Rc::clone(&clocks), bus));
        }
        TimeoutAction::Drop
      });
      event_loop.insert_timer(Instant::now() + WATCH_AFTER, later);
    }
    let (shown, _) = current(precision, &self.zone());
    let owner = self.shared.root.child();
    let signal = owner.signal(shown);
    self.started.borrow_mut().push(Clock {
      precision,
      owner,
      signal,
      users: 1,
      watchers: 0,
      timer: None,
    });
    signal.read_only()
  }

  /// Counts one user of the `precision` clock come on the screen, or gone
  /// off it. The first to come shows the time at once and starts the
  /// timer; the last to go stops it.
  fn watch(self: &Rc<Self>, precision: Precision, on: bool) {
    let mut started = self.started.borrow_mut();
    let Some(clock) = started
      .iter_mut()
      .find(|clock| clock.precision == precision)
    else {
      return;
    };
    if on {
      clock.watchers += 1;
      if clock.watchers == 1 {
        let (shown, deadline) = current(precision, &self.zone());
        // A set notifies even with the same value.
        if clock.signal.try_with(|old| *old != shown) == Some(true) {
          clock.signal.try_set(shown);
        }
        clock.timer = self.timer(precision, deadline);
      }
      return;
    }
    clock.watchers = clock.watchers.saturating_sub(1);
    let timer = match clock.watchers {
      0 => clock.timer.take(),
      _ => None,
    };
    // Released first: removing the timer drops its hold on the clocks.
    drop(started);
    if let Some(timer) = timer
      && let Some(event_loop) = self.shared.event_loop()
    {
      event_loop.remove(timer);
    }
  }

  /// Counts one user of the `precision` clock gone, and stops the clock
  /// with the last: its timer leaves the loop and its signal is disposed.
  fn release(&self, precision: Precision) {
    let mut started = self.started.borrow_mut();
    let Some(at) = started
      .iter()
      .position(|clock| clock.precision == precision)
    else {
      return;
    };
    started[at].users -= 1;
    if started[at].users > 0 {
      return;
    }
    let clock = started.remove(at);
    // Released first: removing the timer drops its hold on the clocks.
    drop(started);
    if let Some(timer) = clock.timer
      && let Some(event_loop) = self.shared.event_loop()
    {
      event_loop.remove(timer);
    }
    clock.owner.dispose();
  }

  /// Shows the right time at once and sets every running timer afresh
  /// from the wall clock. Timers count monotonic time, which stops in a
  /// suspend.
  #[cfg(feature = "dbus")]
  fn resync(self: &Rc<Self>) {
    let zone = self.zone();
    let Some(event_loop) = self.shared.event_loop() else {
      return;
    };
    for clock in self.started.borrow_mut().iter_mut() {
      let (shown, deadline) = current(clock.precision, &zone);
      clock.signal.try_set(shown);
      if let Some(old) = clock.timer.take() {
        event_loop.remove(old);
        clock.timer = self.timer(clock.precision, deadline);
      }
    }
  }

  /// A timer that ticks the `precision` clock at `deadline`, and then at
  /// every boundary after it.
  fn timer(self: &Rc<Self>, precision: Precision, deadline: Instant) -> Option<RegistrationToken> {
    let clocks = Rc::clone(self);
    self
      .shared
      .event_loop()?
      .insert_timer(deadline, Box::new(move || clocks.tick(precision)))
  }

  /// Shows the boundary just passed on the `precision` clock and says
  /// when to tick next. Stops if the clock is gone, as when the root goes.
  fn tick(&self, precision: Precision) -> TimeoutAction {
    let (shown, deadline) = current(precision, &self.zone());
    let started = self.started.borrow();
    let clock = started.iter().find(|clock| clock.precision == precision);
    match clock {
      Some(clock) if clock.signal.try_set(shown) => TimeoutAction::ToInstant(deadline),
      _ => TimeoutAction::Drop,
    }
  }

  /// Read on every tick, since `/etc/localtime` can change with no
  /// timedated to say so, as under OpenRC.
  fn zone(&self) -> TimeZone {
    system_zone(self.shared.config.localtime.as_deref())
  }
}

/// One user of a clock, kept in the context that asked, and whether it
/// is counted watching. Dropped as that context goes, it counts the user
/// gone.
struct Release {
  clocks: Rc<Clocks>,
  precision: Precision,
  watching: Rc<Cell<bool>>,
}

impl Drop for Release {
  fn drop(&mut self) {
    if self.watching.replace(false) {
      self.clocks.watch(self.precision, false);
    }
    self.clocks.release(self.precision);
  }
}

/// What a `precision` clock shows now in `zone`, and the instant its timer
/// should fire next.
fn current(precision: Precision, zone: &TimeZone) -> (Zoned, Instant) {
  let now = Timestamp::now();
  let (shown, next) = boundaries(now, precision, zone);
  let wait = Duration::try_from(next.duration_since(now)).unwrap_or_default();
  // Read after the wall clock, so the deadline errs late, never early.
  (shown.to_zoned(zone.clone()), Instant::now() + wait)
}

/// The boundary `now` has just passed, and the one after it: a day's in
/// `zone`. A `now` up to [`EARLY`] before a boundary counts as on it, so a
/// timer that fires a hair early shows the new value instead of waking
/// again ms later.
fn boundaries(now: Timestamp, precision: Precision, zone: &TimeZone) -> (Timestamp, Timestamp) {
  const RANGE: &str = "the system clock is within jiff's years -9999 to 9999";
  let step = match precision {
    Precision::Second => 1,
    Precision::Minute => 60,
    Precision::Day => {
      let today = (now + EARLY).to_zoned(zone.clone());
      let midnight = |day: &Zoned| day.start_of_day().expect(RANGE).timestamp();
      return (midnight(&today), midnight(&today.tomorrow().expect(RANGE)));
    }
  };
  let shown = (now + EARLY).as_second().div_euclid(step) * step;
  let at = |second| Timestamp::from_second(second).expect(RANGE);
  (at(shown), at(shown + step))
}

/// The system time zone, read afresh each call. jiff's
/// `TimeZone::system()` keeps its answer for 5 minutes, so the
/// `/etc/localtime` link that timedated rewrites is read here. A copied
/// file, or `TZ` (`localtime` is `None`), is left to jiff.
fn system_zone(localtime: Option<&Path>) -> TimeZone {
  let target = localtime.and_then(|path| std::fs::read_link(path).ok());
  let name = target
    .as_deref()
    .and_then(Path::to_str)
    .and_then(|target| target.rsplit_once("zoneinfo/"))
    .map(|(_, name)| name);
  match name.map(|name| jiff::tz::db().get(name)) {
    Some(Ok(zone)) => zone,
    _ => TimeZone::system(),
  }
}
