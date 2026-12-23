//! Animations: values that move toward a target over a [`Transition`],
//! and the clock the platform advances only while one is running, so a
//! shell where nothing moves wakes for nothing.

use std::cell::{Cell, RefCell};
use std::panic::{self, AssertUnwindSafe};
use std::rc::Rc;
use std::time::{Duration, Instant};

use crabshell_reactive::{Memo, Owner, ReadSignal, Signal, untrack};

use crate::canvas::{Path, SampledPath};
use crate::cx::Cx;
use crate::geometry::Point;
use crate::input::panic_message;
use crate::prop::IntoProp;
use crate::style::Color;

mod clock;
mod sequence;
mod transition;

#[cfg(test)]
pub(crate) use clock::asleep;
use clock::cancel_play;
pub(crate) use clock::{
  Activity, Busy, next_wake, preserve_last_tick, rest, set_speed, start, start_tagged, start_time,
  sweep_cancelled, wake, watch,
};
pub use clock::{advance_animations, animating};
pub use sequence::Step;
pub(crate) use transition::SpringMotion;
pub use transition::{Easing, Spring, Transition};

/// A value an animation can move between two of: `lerp` gives the value
/// `t` of the way from `self` to `to`, where `t` may stray a little past 0
/// or 1 for an easing that overshoots.
///
/// A [`Transition::spring`] moves the value's numbers instead, each on its
/// own spring with its own speed: `numbers` writes them out and
/// `with_numbers` reads them back in. A config's own type lists its
/// fields' numbers in a fixed order:
///
/// ```
/// use crabshell_ui::{Animate, Point};
///
/// #[derive(Clone, PartialEq)]
/// struct Bubble {
///     at: Point,
///     size: f32,
/// }
///
/// impl Animate for Bubble {
///     fn lerp(&self, to: &Bubble, t: f32) -> Bubble {
///         Bubble { at: self.at.lerp(&to.at, t), size: self.size.lerp(&to.size, t) }
///     }
///
///     fn numbers(&self, out: &mut Vec<f32>) {
///         self.at.numbers(out);
///         self.size.numbers(out);
///     }
///
///     fn with_numbers(&self, numbers: &mut std::slice::Iter<'_, f32>) -> Bubble {
///         Bubble { at: self.at.with_numbers(numbers), size: self.size.with_numbers(numbers) }
///     }
/// }
/// ```
pub trait Animate: Clone + PartialEq + 'static {
  /// The value `t` of the way from `self` to `to`.
  fn lerp(&self, to: &Self, t: f32) -> Self;

  /// Writes the numbers this value is made of to `out`, always the same
  /// count in the same order, on a scale where 0.001 is too small to see:
  /// pixels as they are, a color's channels from 0 to 1.
  fn numbers(&self, out: &mut Vec<f32>);

  /// This value with its numbers taken in turn from `numbers`, in the
  /// order [`numbers`](Animate::numbers) writes them; one that runs out
  /// keeps this value's own.
  fn with_numbers(&self, numbers: &mut std::slice::Iter<'_, f32>) -> Self;
}

impl Animate for f32 {
  fn lerp(&self, to: &f32, t: f32) -> f32 {
    self + (to - self) * t
  }

  fn numbers(&self, out: &mut Vec<f32>) {
    out.push(*self);
  }

  fn with_numbers(&self, numbers: &mut std::slice::Iter<'_, f32>) -> f32 {
    numbers.next().copied().unwrap_or(*self)
  }
}

impl Animate for Point {
  fn lerp(&self, to: &Point, t: f32) -> Point {
    Point::new(self.x.lerp(&to.x, t), self.y.lerp(&to.y, t))
  }

  fn numbers(&self, out: &mut Vec<f32>) {
    out.extend([self.x, self.y]);
  }

  fn with_numbers(&self, numbers: &mut std::slice::Iter<'_, f32>) -> Point {
    Point::new(self.x.with_numbers(numbers), self.y.with_numbers(numbers))
  }
}

impl Animate for Color {
  fn lerp(&self, to: &Color, t: f32) -> Color {
    let channel = |a: u8, b: u8| {
      f32::from(a)
        .lerp(&f32::from(b), t)
        .round()
        .clamp(0.0, 255.0) as u8
    };
    Color::rgba(
      channel(self.r, to.r),
      channel(self.g, to.g),
      channel(self.b, to.b),
      channel(self.a, to.a),
    )
  }

  fn numbers(&self, out: &mut Vec<f32>) {
    out.extend([self.r, self.g, self.b, self.a].map(|c| f32::from(c) / 255.0));
  }

  fn with_numbers(&self, numbers: &mut std::slice::Iter<'_, f32>) -> Color {
    let mut channel = |own: u8| {
      let n = f32::from(own) / 255.0;
      (n.with_numbers(numbers) * 255.0).round().clamp(0.0, 255.0) as u8
    };
    Color::rgba(
      channel(self.r),
      channel(self.g),
      channel(self.b),
      channel(self.a),
    )
  }
}

/// Runs `f`, a config's closure for the animation `label`, and logs a
/// panic as that animation's, giving `None`.
fn guarded<R>(label: &str, f: impl FnOnce() -> R) -> Option<R> {
  match panic::catch_unwind(AssertUnwindSafe(f)) {
    Ok(value) => Some(value),
    Err(payload) => {
      tracing::error!(
        "animation {label} panicked and stops: {}",
        panic_message(payload.as_ref())
      );
      None
    }
  }
}

/// Sets `signal` to `value` only when that changes it, since a set always
/// tells its readers.
fn set_changed<T: PartialEq + 'static>(signal: Signal<T>, value: T) {
  if untrack(|| signal.try_with(|old| *old != value)) == Some(true) {
    signal.try_set(value);
  }
}

/// A value moving toward its target, from [`Cx::animation`] or
/// [`Cx::spring`]: a `Copy`
/// handle to its value and to whether it moves.
pub struct Animation<T: 'static> {
  value: ReadSignal<T>,
  running: ReadSignal<bool>,
  /// Bumped by [`jump`](Animation::jump); the animation's effect reads it.
  jumps: Signal<u64>,
}

impl<T> Clone for Animation<T> {
  fn clone(&self) -> Self {
    *self
  }
}

impl<T> Copy for Animation<T> {}

impl<T> Animation<T> {
  /// The value, as [`Cx::animate`] gives it.
  pub fn value(&self) -> ReadSignal<T> {
    self.value
  }

  /// `true` from the moment a new target starts it, through its delay,
  /// until it settles there. It turns `false` once per animation, so an
  /// effect on it is the place for what follows; one that takes no time,
  /// a 0 ms target or a sequence of only 0 ms steps, never turns it true,
  /// so read its trigger too if what follows must run after it.
  pub fn running(&self) -> ReadSignal<bool> {
    self.running
  }

  /// Lands the value on its target in the next flush instead of moving
  /// there, and stops the animation under way: a value that follows a
  /// target with [`Cx::animation`] or [`Cx::spring`] takes the target's
  /// value then, so call it next to the change that should snap, before
  /// or after; a sequence lands on its last step's target, and a
  /// [`Cx::sequence_loop`] that still runs starts its next round from
  /// there. `running()` turns false. A jump after the owner is gone does
  /// nothing.
  ///
  /// ```
  /// use crabshell_ui::{Cx, Transition};
  ///
  /// fn indicator(cx: &Cx) {
  ///     let index = cx.signal(0_usize);
  ///     let x = cx.animation(move || index.get() as f32 * 40.0, Transition::new(200));
  ///     // A click glides, and a jump from the keyboard snaps:
  ///     index.set(3);
  ///     x.jump();
  /// }
  /// ```
  pub fn jump(&self) {
    self.jumps.try_update(|jumps| *jumps += 1);
  }
}

/// A point moving along a [`Path`], from [`Cx::path_animation`]: a `Copy`
/// handle to the current point, tangent angle in degrees, progress, and
/// whether it is moving.
#[derive(Clone, Copy)]
pub struct PathAnimation {
  point: Memo<Point>,
  angle: Memo<f32>,
  progress: ReadSignal<f32>,
  running: ReadSignal<bool>,
}

impl PathAnimation {
  /// The current point along the path, in logical pixels.
  pub fn point(&self) -> Memo<Point> {
    self.point
  }

  /// The path's tangent angle at [`point`](Self::point), in degrees
  /// clockwise from 3 o'clock (matching [`Style::rotate`](crate::Style::rotate)).
  pub fn angle(&self) -> Memo<f32> {
    self.angle
  }

  /// The animated fraction along the path, from 0 to 1.
  pub fn progress(&self) -> ReadSignal<f32> {
    self.progress
  }

  /// Whether the point is currently moving toward its target.
  pub fn running(&self) -> ReadSignal<bool> {
    self.running
  }
}

/// Internal state of an [`AnimationController`], stored inside a reactive
/// `Signal` under the creating `Cx`'s owner so the handle stays `Copy` and
/// frees with its owner.
struct ControllerState {
  label: Rc<str>,
  transition: Transition,
  owner: Owner,
  activity: Option<Rc<Activity>>,
  generation: Rc<Cell<u64>>,
  forward: bool,
}

/// A manually controlled timeline from 0 to 1 over a [`Transition`], from
/// [`Cx::animation_controller`]: play, reverse, pause, resume, stop and seek.
///
/// The handle is `Copy` and frees with its context. While paused or stopped,
/// nothing stays on the animation clock, so the shell sleeps.
#[derive(Clone, Copy)]
pub struct AnimationController {
  state: Signal<ControllerState>,
  progress: Signal<f32>,
  value: Signal<f32>,
  running: Signal<bool>,
}

impl AnimationController {
  /// Starts playing forward toward 1.0. If already at 1.0, restarts from 0.0.
  pub fn play(&self) {
    let at = untrack(|| self.progress.try_get()).unwrap_or(0.0);
    let from = if at >= 1.0 { 0.0 } else { at };
    self.start_motion(true, from, true);
  }

  /// Starts playing backward toward 0.0. If already at 0.0, restarts from 1.0.
  pub fn reverse(&self) {
    let at = untrack(|| self.progress.try_get()).unwrap_or(0.0);
    let from = if at <= 0.0 { 1.0 } else { at };
    self.start_motion(false, from, true);
  }

  /// Pauses where it is and takes it off the animation clock immediately.
  pub fn pause(&self) {
    untrack(|| {
      self.state.try_with(|s| {
        cancel_play(&s.generation);
      });
    });
    set_changed(self.running, false);
  }

  /// Continues in the last direction from the current progress if paused.
  pub fn resume(&self) {
    let Some((forward, running, at)) = untrack(|| {
      let forward = self.state.try_with(|s| s.forward)?;
      let running = self.running.try_get()?;
      let at = self.progress.try_get()?;
      Some((forward, running, at))
    }) else {
      return;
    };
    if running || (forward && at >= 1.0) || (!forward && at <= 0.0) {
      return;
    }
    self.start_motion(forward, at, false);
  }

  /// Stops immediately and resets progress and value to 0.0.
  pub fn stop(&self) {
    untrack(|| {
      self.state.try_update(|s| {
        cancel_play(&s.generation);
        s.forward = true;
      });
    });
    set_changed(self.progress, 0.0);
    set_changed(self.value, 0.0);
    set_changed(self.running, false);
  }

  /// Jumps directly to `progress` (clamped to `0.0..=1.0`). If playing,
  /// continues from the new spot; if paused or stopped, wakes nothing.
  pub fn seek(&self, progress: f32) {
    let t = if progress.is_nan() {
      0.0
    } else {
      progress.clamp(0.0, 1.0)
    };
    let Some((transition, forward, was_running)) = untrack(|| {
      let (transition, forward) = self.state.try_with(|s| (s.transition, s.forward))?;
      let running = self.running.try_get()?;
      Some((transition, forward, running))
    }) else {
      return;
    };
    set_changed(self.progress, t);
    set_changed(self.value, transition.ease(t));
    if was_running {
      if (forward && t >= 1.0) || (!forward && t <= 0.0) {
        self.pause();
      } else {
        self.start_motion(forward, t, false);
      }
    }
  }

  /// Linear progress from 0.0 to 1.0.
  pub fn progress(&self) -> ReadSignal<f32> {
    self.progress.read_only()
  }

  /// Eased value from the transition's [`Easing`].
  pub fn value(&self) -> ReadSignal<f32> {
    self.value.read_only()
  }

  /// Whether the controller is currently advancing on the animation clock.
  pub fn running(&self) -> ReadSignal<bool> {
    self.running.read_only()
  }

  /// Interpolates between `from` and `to` using the current eased
  /// [`value`](Self::value), subscribing any reactive reader to it.
  pub fn at<T: Animate>(&self, from: T, to: T) -> T {
    from.lerp(&to, self.value.get())
  }

  fn start_motion(&self, forward: bool, from: f32, use_delay: bool) {
    let Some((label, transition, owner, activity, generation, current)) = untrack(|| {
      let mut info = None;
      self.state.try_update(|s| {
        if s.owner.is_disposed() {
          return;
        }
        s.forward = forward;
        let current = cancel_play(&s.generation);
        info = Some((
          Rc::clone(&s.label),
          s.transition,
          s.owner,
          s.activity.clone(),
          Rc::clone(&s.generation),
          current,
        ));
      });
      info
    }) else {
      return;
    };

    let target = if forward { 1.0_f32 } else { 0.0_f32 };
    let delay_ms = if use_delay { transition.delay } else { 0 };
    set_changed(self.progress, from);
    set_changed(self.value, transition.ease(from));

    if transition.duration().is_zero() && delay_ms == 0 {
      set_changed(self.progress, target);
      set_changed(self.value, transition.ease(target));
      set_changed(self.running, false);
      return;
    }

    let remaining = (target - from).abs();
    if remaining <= 0.0 && delay_ms == 0 {
      set_changed(self.running, false);
      return;
    }

    set_changed(self.running, true);
    let progress = self.progress;
    let value = self.value;
    let running = self.running;
    let duration_ms = transition.duration().as_secs_f64() * 1000.0 * f64::from(remaining);
    let mut started = start_time();
    let tag = (Rc::clone(&generation), current);
    start_tagged(
      label,
      activity.as_ref().map(Busy::new),
      Some(tag),
      Box::new(move |now| {
        if generation.get() != current || owner.is_disposed() {
          return false;
        }
        let begun = *started.get_or_insert(now);
        let delay = Duration::from_millis(u64::from(delay_ms));
        let Some(past) = now.saturating_duration_since(begun).checked_sub(delay) else {
          let play = Some((Rc::clone(&generation), current));
          rest(Some(begun + delay), now, Some(owner), play);
          return true;
        };
        let (t, ended) = if duration_ms <= 0.0 {
          (target, true)
        } else {
          let frac = (past.as_secs_f64() * 1000.0 / duration_ms).clamp(0.0, 1.0) as f32;
          if frac >= 1.0 {
            (target, true)
          } else if forward {
            (from + (1.0 - from) * frac, false)
          } else {
            (from - from * frac, false)
          }
        };
        let eased = transition.ease(t);
        set_changed(progress, t);
        set_changed(value, eased);
        if ended {
          set_changed(running, false);
        } else {
          let play = Some((Rc::clone(&generation), current));
          rest(
            transition.rest_for(t, forward).map(|rest| now + rest),
            now,
            Some(owner),
            play,
          );
        }
        !ended
      }),
    );
  }
}

impl Cx {
  /// A value that follows `target`, moving to each new one over
  /// `transition` instead of jumping. It starts at `target`'s first value.
  /// A new target while it moves starts a new animation from where it is.
  /// A 0 ms transition with no delay lands in the flush that changes the
  /// target, so the same turn's layout and draw already show it; a
  /// [`Transition::delay`] takes it off the animation clock so the loop
  /// sleeps until the delay ends instead of waking every frame.
  /// The animation goes when this context's owner does. It is
  /// [`Cx::animation`]'s value.
  ///
  /// ```
  /// use crabshell_ui::{Cx, Transition};
  ///
  /// fn slide(cx: &Cx) {
  ///     let open = cx.signal(false);
  ///     let offset = cx.animate(move || if open.get() { 0.0 } else { -200.0 }, Transition::new(200));
  ///     // Read `offset.get()` in a binding, such as a style's width.
  /// }
  /// ```
  #[track_caller]
  pub fn animate<T: Animate>(
    &self,
    target: impl FnMut() -> T + 'static,
    transition: impl IntoProp<Transition>,
  ) -> ReadSignal<T> {
    self.follow("cx.animate", None, target, transition).value
  }

  /// A value that starts at `from` and moves to `target`'s first value
  /// over `transition` from the first tick, then follows `target` as
  /// [`Cx::animate`]'s does: an entrance, such as a toast sliding in or a
  /// panel rising from 0. [`Cx::animate`] starts at the first value
  /// instead, so nothing moves when a widget is built.
  ///
  /// ```
  /// use crabshell_ui::{Cx, Transition};
  ///
  /// fn toast(cx: &Cx) {
  ///     let leaving = cx.leaving();
  ///     let x = cx.animate_from(320.0, move || if leaving.get() { 320.0 } else { 0.0 }, Transition::new(250));
  ///     // Read `x.get()` in a binding, such as a translate.
  /// }
  /// ```
  #[track_caller]
  pub fn animate_from<T: Animate>(
    &self,
    from: T,
    target: impl FnMut() -> T + 'static,
    transition: impl IntoProp<Transition>,
  ) -> ReadSignal<T> {
    self
      .follow("cx.animate_from", Some(from), target, transition)
      .value
  }

  /// Plays every animation at `speed` times its pace from now on, to
  /// watch motion in slow motion: at 0.25 a 200 ms transition takes
  /// 800 ms. It holds for the whole shell, every window, until set again,
  /// and scales transitions and their delays, springs, cycles, sequences,
  /// [`Cx::frames`], style fades, slides, kinetic scrolls and image
  /// transitions, one already moving included. Timers, GIFs and
  /// [`Transition::max_fps`] keep real time. A speed that isn't finite
  /// and above 0 is logged and ignored; 1 is the default.
  ///
  /// ```
  /// use crabshell_ui::Cx;
  ///
  /// fn debug(cx: &Cx) {
  ///     if std::env::var_os("SLOW_MOTION").is_some() {
  ///         cx.set_animation_speed(0.2);
  ///     }
  /// }
  /// ```
  pub fn set_animation_speed(&self, speed: f32) {
    set_speed(speed, Instant::now());
  }

  /// A value that follows `target` as [`Cx::animate`]'s does, and whether
  /// it moves. A panic in `target` is logged with this call's place, and
  /// the value stays where it was.
  ///
  /// ```
  /// use crabshell_ui::{Cx, Transition};
  ///
  /// fn slide_in_then_focus(cx: &Cx) {
  ///     let open = cx.signal(false);
  ///     let ready = cx.signal(false);
  ///     let slide = cx.animation(move || if open.get() { 0.0 } else { -200.0 }, Transition::new(200));
  ///     cx.effect(move || {
  ///         if open.get() && !slide.running().get() {
  ///             ready.set(true);
  ///         }
  ///     });
  /// }
  /// ```
  #[track_caller]
  pub fn animation<T: Animate>(
    &self,
    target: impl FnMut() -> T + 'static,
    transition: impl IntoProp<Transition>,
  ) -> Animation<T> {
    self.follow("cx.animation", None, target, transition)
  }

  /// [`Cx::animation`], logged as `what` at the caller's place.
  #[track_caller]
  fn follow<T: Animate>(
    &self,
    what: &str,
    from: Option<T>,
    mut target: impl FnMut() -> T + 'static,
    transition: impl IntoProp<Transition>,
  ) -> Animation<T> {
    let label: Rc<str> = format!("{what} at {}", std::panic::Location::caller()).into();
    let transition = transition.into_prop().shared();
    let owner = self.owner();
    let activity = self.activity.clone();
    // `from` starts it elsewhere, so the effect's first run moves it.
    let first = from.unwrap_or_else(|| untrack(&mut target));
    let value = self.signal(first.clone());
    let running = self.signal(false);
    let jumps = self.signal(0_u64);
    let mut seen = 0;
    let mut last = first;
    // Bumped by each new target, so the animation it replaces stops.
    let generation = Rc::new(Cell::new(0_u64));
    // The spring under way, so a new target carries its speed on.
    let motion: Rc<RefCell<Option<SpringMotion>>> = Rc::default();
    let mut broken = false;
    self.effect(move || {
      if broken {
        return;
      }
      let Some(to) = guarded(&label, &mut target) else {
        broken = true;
        cancel_play(&generation);
        set_changed(running, false);
        return;
      };
      let jumped = jumps.get();
      let jumping = jumped != seen;
      seen = jumped;
      if to == last && !jumping {
        return;
      }
      // Read as each move starts, so a binding can pick its curve.
      let transition = if jumping {
        Transition::new(0)
      } else {
        let Some(transition) = guarded(&label, || untrack(&*transition)) else {
          broken = true;
          cancel_play(&generation);
          set_changed(running, false);
          return;
        };
        transition
      };
      last = to.clone();
      let Some(from) = untrack(|| value.try_get()) else {
        return;
      };
      // Capture before `cancel_play` clears `LAST_TICK`, so a replacement
      // move still counts from the clock's last tick.
      let started = start_time();
      let current = cancel_play(&generation);
      let before = motion.borrow_mut().take();
      let moving = before.is_some() && transition.spring.is_some();
      // No time to take, or nowhere to go: the new value shows in this flush.
      if transition.is_instant() || (from == to && !moving) {
        set_changed(value, to);
        set_changed(running, false);
        return;
      }
      if let Some(spring) = transition.spring {
        // `numbers` may be a config's own.
        let Some((at, goal)) = guarded(&label, || {
          let (mut at, mut goal) = (Vec::new(), Vec::new());
          from.numbers(&mut at);
          to.numbers(&mut goal);
          (at, goal)
        }) else {
          set_changed(running, false);
          return;
        };
        if !at.iter().chain(&goal).all(|n| n.is_finite()) {
          // Nowhere a spring can go from or to: it lands at once.
          set_changed(value, to);
          set_changed(running, false);
          return;
        }
        // A value whose numbers don't match moves from rest, by progress.
        if at.len() == goal.len() {
          let delay = Duration::from_millis(transition.delay.into());
          let mut next_motion = SpringMotion::new(spring, &at, &goal, delay, before);
          if next_motion.begun.is_none() {
            next_motion.begun = started;
          }
          *motion.borrow_mut() = Some(next_motion);
          set_changed(running, true);
          preserve_last_tick(started);
          let (motion, generation) = (Rc::clone(&motion), Rc::clone(&generation));
          let step_label = Rc::clone(&label);
          let tag = (Rc::clone(&generation), current);
          start_tagged(
            Rc::clone(&label),
            activity.as_ref().map(Busy::new),
            Some(tag),
            Box::new(move |now| {
              if generation.get() != current || untrack(|| value.try_with(|_| ())).is_none() {
                return false;
              }
              let Some((at, pull, still)) = motion.borrow_mut().as_mut().map(|motion| {
                let at = motion.at(now);
                (at, motion.pull(), motion.still_until_pull())
              }) else {
                return false;
              };
              // `clone` and `with_numbers` may be a config's own; a panic ends
              // the animation with `running` false.
              let next = guarded(&step_label, || match &at {
                Some(at) => to.with_numbers(&mut at.iter()),
                None => to.clone(),
              });
              let next = match next {
                Some(next) if at.is_some() => next,
                next => {
                  // At rest, or broken: the clock stops this frame.
                  motion.borrow_mut().take();
                  if let Some(next) = next {
                    value.try_set(next);
                  }
                  running.try_set(false);
                  return false;
                }
              };
              let kept = value.try_set(next);
              // Still through its delay, it sleeps until the pull begins.
              let until = match pull {
                Some(pull) if now < pull && still => Some(pull),
                _ => transition.rest_for(0.0, true).map(|rest| now + rest),
              };
              rest(
                until,
                now,
                Some(owner),
                Some((Rc::clone(&generation), current)),
              );
              kept
            }),
          );
          return;
        }
      }
      set_changed(running, true);
      preserve_last_tick(started);
      let generation = Rc::clone(&generation);
      let mut started = started;
      let step_label = Rc::clone(&label);
      let tag = (Rc::clone(&generation), current);
      start_tagged(
        Rc::clone(&label),
        activity.as_ref().map(Busy::new),
        Some(tag),
        Box::new(move |now| {
          if generation.get() != current {
            return false;
          }
          // A value whose owner is gone stops its animation before it sleeps.
          if untrack(|| value.try_with(|_| ())).is_none() {
            return false;
          }
          let begun = *started.get_or_insert(now);
          if transition.waiting(begun, now) {
            // The value is still `from`; sleep off the clock until the delay
            // ends so the loop wakes once instead of every frame.
            let deadline = begun + Duration::from_millis(transition.delay.into());
            rest(
              Some(deadline),
              now,
              Some(owner),
              Some((Rc::clone(&generation), current)),
            );
            return true;
          }
          let (t, ended) = transition.progress(begun, now);
          // `lerp` and `clone` may be a config's own; a panic ends the
          // animation with `running` false, so whatever waits on it runs.
          let Some(next) = guarded(&step_label, || {
            if ended { to.clone() } else { from.lerp(&to, t) }
          }) else {
            running.try_set(false);
            return false;
          };
          // A value whose owner is gone stops its animation.
          let kept = value.try_set(next);
          if ended {
            running.try_set(false);
          } else {
            let play = Some((Rc::clone(&generation), current));
            rest(transition.rest_until(begun, now), now, Some(owner), play);
          }
          kept && !ended
        }),
      );
    });
    Animation {
      value: value.read_only(),
      running: running.read_only(),
      jumps,
    }
  }

  /// Progress from 0 to 1, eased, repeating every `transition.ms` (or a
  /// [`Transition::spring`]'s time to settle) while
  /// `running` gives `true`, for spinners and pulses. With
  /// [`Transition::alternate`] it comes back, 0 to 1 to 0, each way taking
  /// `ms`. It waits out the delay once, at the start. When `running` turns
  /// `false`, the round it is in runs to its end, then it rests at 0 and
  /// the clock stops; `true` again before then keeps it going, and after
  /// it begins at 0. A 0 ms cycle never moves. A panic in `running` is
  /// logged with this call's place and ends the cycle after its round.
  ///
  /// ```
  /// use crabshell_ui::{Cx, Easing, Transition};
  ///
  /// const SPIN: Transition = Transition::new(1000).easing(Easing::Linear);
  /// const PULSE: Transition = Transition::new(600).easing(Easing::InOutSine).alternate();
  ///
  /// fn busy(cx: &Cx) {
  ///     let loading = cx.signal(true);
  ///     let turn = cx.cycle(move || loading.get(), SPIN); // turns: turn.get() * 360.0
  ///     let glow = cx.cycle(move || loading.get(), PULSE); // an opacity: 0.5 + glow.get() / 2.0
  /// }
  /// ```
  #[track_caller]
  pub fn cycle(
    &self,
    mut running: impl FnMut() -> bool + 'static,
    transition: Transition,
  ) -> ReadSignal<f32> {
    let label: Rc<str> = format!("cx.cycle at {}", std::panic::Location::caller()).into();
    let activity = self.activity.clone();
    let owner = self.owner();
    let value = self.signal(0.0_f32);
    // What `running` last gave, and whether a round is on the clock.
    let wanted = Rc::new(Cell::new(false));
    let ticking = Rc::new(Cell::new(false));
    let mut broken = false;
    self.effect(move || {
      let on = !broken
        && guarded(&label, &mut running).unwrap_or_else(|| {
          broken = true;
          false
        });
      wanted.set(on);
      if !on || ticking.get() || transition.duration().is_zero() {
        return;
      }
      ticking.set(true);
      let (wanted, ticking) = (Rc::clone(&wanted), Rc::clone(&ticking));
      let leg = transition.duration().as_secs_f64() * 1000.0;
      let period = if transition.alternate { 2.0 * leg } else { leg };
      let mut started = start_time();
      // Round 0 is the delay, then 1, 2 and on.
      let mut round = 0_u64;
      start(
        Rc::clone(&label),
        activity.as_ref().map(Busy::new),
        Box::new(move |now| {
          let begun = *started.get_or_insert(now);
          let elapsed = now.saturating_duration_since(begun).as_secs_f64() * 1000.0
            - f64::from(transition.delay);
          let now_round = if elapsed < 0.0 {
            0
          } else {
            (elapsed / period) as u64 + 1
          };
          let ended = !wanted.get() && (now_round == 0 || now_round > round);
          round = now_round;
          if ended {
            ticking.set(false);
            value.try_set(0.0);
            return false;
          }
          let phase = elapsed.max(0.0) % period / leg;
          let t = if phase <= 1.0 { phase } else { 2.0 - phase };
          let kept = value.try_set(transition.ease(t as f32));
          let until = if elapsed < 0.0 {
            Some(begun + Duration::from_millis(transition.delay.into()))
          } else {
            let rest = transition.rest_for(t as f32, phase <= 1.0);
            rest.map(|rest| now + rest)
          };
          rest(until, now, Some(owner), None);
          kept
        }),
      );
    });
    value.read_only()
  }

  /// The time since `running` turned `true`, updated at each tick of the
  /// animation clock while it stays true, as Qt's `FrameAnimation` gives.
  /// Nothing ticks while it is false, and the time stays where it was
  /// until the next run starts again from 0. A panic in `running` is
  /// logged with this call's place and stops it.
  ///
  /// ```
  /// use crabshell_ui::Cx;
  ///
  /// fn wave(cx: &Cx) {
  ///     let shown = cx.signal(true);
  ///     let time = cx.frames(move || shown.get());
  ///     // A bar's height: 10.0 + 5.0 * (time.get().as_secs_f32() * 6.0).sin()
  /// }
  /// ```
  #[track_caller]
  pub fn frames(&self, mut running: impl FnMut() -> bool + 'static) -> ReadSignal<Duration> {
    let label: Rc<str> = format!("cx.frames at {}", std::panic::Location::caller()).into();
    let activity = self.activity.clone();
    let value = self.signal(Duration::ZERO);
    let wanted = Rc::new(Cell::new(false));
    let ticking = Rc::new(Cell::new(false));
    let mut broken = false;
    self.effect(move || {
      let on = !broken
        && guarded(&label, &mut running).unwrap_or_else(|| {
          broken = true;
          false
        });
      wanted.set(on);
      if !on || ticking.get() {
        return;
      }
      ticking.set(true);
      let (wanted, ticking) = (Rc::clone(&wanted), Rc::clone(&ticking));
      let mut started = start_time();
      start(
        Rc::clone(&label),
        activity.as_ref().map(Busy::new),
        Box::new(move |now| {
          if !wanted.get() {
            ticking.set(false);
            return false;
          }
          let begun = *started.get_or_insert(now);
          value.try_set(now.saturating_duration_since(begun))
        }),
      );
    });
    value.read_only()
  }

  /// A value that follows `target` on `spring`: [`Cx::animation`] with
  /// [`Transition::spring`], which keeps its speed through a new target
  /// and comes to rest exactly on it, when the clock stops. A target that
  /// isn't finite, or a spring that isn't valid (see [`Spring`]), jumps
  /// there at once. A panic in `target` is logged with this call's place,
  /// and the value stops where it is.
  ///
  /// ```
  /// use crabshell_ui::{Cx, Spring};
  ///
  /// fn indicator(cx: &Cx) {
  ///     let hovered = cx.signal(0_usize);
  ///     let x = cx.spring(move || hovered.get() as f32 * 40.0, Spring::new(380.0, 0.8));
  ///     // Read `x.value().get()` in a binding, such as a style's padding.
  /// }
  /// ```
  #[track_caller]
  pub fn spring<T: Animate>(
    &self,
    target: impl FnMut() -> T + 'static,
    spring: Spring,
  ) -> Animation<T> {
    self.follow("cx.spring", None, target, Transition::spring(spring))
  }

  /// A manually controlled animation from 0 to 1 over `transition`: call
  /// [`play`](AnimationController::play), [`reverse`](AnimationController::reverse),
  /// [`pause`](AnimationController::pause), [`resume`](AnimationController::resume),
  /// [`stop`](AnimationController::stop) or [`seek`](AnimationController::seek).
  ///
  /// Starts paused at 0.0 and wakes nothing until played.
  #[track_caller]
  pub fn animation_controller(&self, transition: Transition) -> AnimationController {
    let label: Rc<str> = format!(
      "cx.animation_controller at {}",
      std::panic::Location::caller()
    )
    .into();
    let state = self.signal(ControllerState {
      label,
      transition,
      owner: self.owner(),
      activity: self.activity.clone(),
      generation: Rc::new(Cell::new(0)),
      forward: true,
    });
    AnimationController {
      state,
      progress: self.signal(0.0_f32),
      value: self.signal(0.0_f32),
      running: self.signal(false),
    }
  }

  /// Follows `target` (0.0 to 1.0) along `path` over `transition`, exposing
  /// the interpolated [`Point`] and tangent angle in degrees.
  ///
  /// `path` takes a [`Path`] value or a closure returning one. A panic in
  /// `path` or `target` is logged with this call's place and leaves the
  /// position safe.
  #[track_caller]
  pub fn path_animation(
    &self,
    path: impl IntoProp<Path>,
    mut target: impl FnMut() -> f32 + 'static,
    transition: impl IntoProp<Transition>,
  ) -> PathAnimation {
    let label: Rc<str> = format!("cx.path_animation at {}", std::panic::Location::caller()).into();
    let first = guarded(&label, || untrack(&mut target)).unwrap_or(0.0);
    let anim = self.follow("cx.path_animation", Some(first), target, transition);
    let path = path.into_prop().shared();
    let sampled = self.memo(move || {
      guarded(&label, &*path)
        .map(|p| p.sampled())
        .unwrap_or_else(SampledPath::default)
    });
    let progress = anim.value();
    let sample = self.memo(move || {
      let t = progress.get();
      sampled
        .with(|p| p.sample(t))
        .unwrap_or((Point::default(), 0.0))
    });
    PathAnimation {
      point: self.memo(move || sample.get().0),
      angle: self.memo(move || sample.get().1),
      progress,
      running: anim.running(),
    }
  }
}
