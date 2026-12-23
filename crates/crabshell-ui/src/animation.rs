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
use crate::prop::{IntoProp, Prop, PropKind};
use crate::style::Color;

/// How an animation moves from its start to its end: what fraction of
/// the way it has gone at each fraction of its time.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
pub enum Easing {
  /// The same speed all the way.
  Linear,
  /// Starts slow.
  InQuad,
  /// Ends slow.
  OutQuad,
  /// Starts and ends slow.
  InOutQuad,
  /// Starts slower.
  InCubic,
  /// Ends slower. The default: it settles gently, as most interface
  /// motion should.
  #[default]
  OutCubic,
  /// Starts and ends slower.
  InOutCubic,
  /// Starts slow, along a quarter sine wave.
  InSine,
  /// Ends slow, along a quarter sine wave.
  OutSine,
  /// Starts and ends slow, along half a sine wave.
  InOutSine,
  /// Starts slower than a cubic.
  InQuart,
  /// Ends slower than a cubic.
  OutQuart,
  /// Starts and ends slower than a cubic.
  InOutQuart,
  /// Starts slower still.
  InQuint,
  /// Ends slower still.
  OutQuint,
  /// Starts and ends slower still.
  InOutQuint,
  /// Barely moves, then rushes in: each tenth of the time doubles it.
  InExpo,
  /// Rushes out, then barely moves.
  OutExpo,
  /// Barely moves at both ends.
  InOutExpo,
  /// Starts slow along a quarter circle.
  InCirc,
  /// Ends slow along a quarter circle.
  OutCirc,
  /// Starts and ends slow along quarter circles.
  InOutCirc,
  /// Pulls back about 10% behind the start, then goes.
  InBack,
  /// Runs about 10% past the end, then settles back.
  OutBack,
  /// Pulls back at the start and runs past the end.
  InOutBack,
  /// Pulls back with a damped oscillation before launching forward.
  InElastic,
  /// Springs past the end and settles with a damped oscillation.
  OutElastic,
  /// Oscillates at both ends.
  InOutElastic,
  /// Bounces a few times before climbing to the end.
  InBounce,
  /// Lands at the end and bounces back into place.
  OutBounce,
  /// Bounces at both the start and the end.
  InOutBounce,
  /// A cubic Bézier from (0, 0) to (1, 1) through the control points
  /// `(x1, y1)` and `(x2, y2)`, as CSS's `cubic-bezier`. The x values are
  /// kept within 0 to 1.
  Bezier(f32, f32, f32, f32),
  /// Cubic Bézier segments joined end to end, as Qt's
  /// `Easing.BezierSpline`. Each is `[c1x, c1y, c2x, c2y, end_x, end_y]`:
  /// two control points and an end, starting from the previous end, the
  /// first from (0, 0). The last must end at (1, 1), and the ends' x
  /// values must never go back. A spline that breaks either rule, is
  /// empty, or holds a number that isn't finite moves linearly instead.
  /// A control point's x is kept within its segment.
  ///
  /// Material 3's emphasized curve:
  ///
  /// ```
  /// use crabshell_ui::{Easing, Transition};
  ///
  /// const EMPHASIZED: Easing = Easing::Spline(&[
  ///     [0.05, 0.0, 0.133333, 0.06, 0.166666, 0.4],
  ///     [0.208333, 0.82, 0.25, 1.0, 1.0, 1.0],
  /// ]);
  /// const ENTER: Transition = Transition::new(500).easing(EMPHASIZED);
  /// ```
  Spline(&'static [[f32; 6]]),
  /// Holds still, then jumps a `1/n` of the way at each `1/n` of the
  /// time, as CSS's `steps(n)`, for pixel art and blinks: 4 steps show 0,
  /// 0.25, 0.5 and 0.75, and 1 once the time is up. 0 counts as 1. The
  /// clock sleeps between jumps instead of waking each frame.
  Steps(u32),
}

impl Easing {
  /// How far along the animation is, from 0 to 1 (Back, a Bézier or a
  /// spline may overshoot either end), when `t` of its time has passed.
  /// `t` is kept within 0 to 1.
  pub fn value_at(self, t: f32) -> f32 {
    use std::f32::consts::PI;
    // Back's overshoot, the usual constant: about 10%.
    const C1: f32 = 1.70158;
    const C2: f32 = C1 * 1.525;
    let t = if t.is_nan() { 1.0 } else { t.clamp(0.0, 1.0) };
    // Some formulas, and a Bézier's search, miss their ends by a hair.
    if t == 0.0 || t == 1.0 {
      return t;
    }
    match self {
      Easing::Linear => t,
      Easing::InQuad => t * t,
      Easing::OutQuad => 1.0 - (1.0 - t) * (1.0 - t),
      Easing::InOutQuad if t < 0.5 => 2.0 * t * t,
      Easing::InOutQuad => 1.0 - (-2.0 * t + 2.0).powi(2) / 2.0,
      Easing::InCubic => t * t * t,
      Easing::OutCubic => 1.0 - (1.0 - t).powi(3),
      Easing::InOutCubic if t < 0.5 => 4.0 * t * t * t,
      Easing::InOutCubic => 1.0 - (-2.0 * t + 2.0).powi(3) / 2.0,
      Easing::InSine => 1.0 - (t * PI / 2.0).cos(),
      Easing::OutSine => (t * PI / 2.0).sin(),
      Easing::InOutSine => (1.0 - (PI * t).cos()) / 2.0,
      Easing::InQuart => t.powi(4),
      Easing::OutQuart => 1.0 - (1.0 - t).powi(4),
      Easing::InOutQuart if t < 0.5 => 8.0 * t.powi(4),
      Easing::InOutQuart => 1.0 - (-2.0 * t + 2.0).powi(4) / 2.0,
      Easing::InQuint => t.powi(5),
      Easing::OutQuint => 1.0 - (1.0 - t).powi(5),
      Easing::InOutQuint if t < 0.5 => 16.0 * t.powi(5),
      Easing::InOutQuint => 1.0 - (-2.0 * t + 2.0).powi(5) / 2.0,
      Easing::InExpo => 2_f32.powf(10.0 * t - 10.0),
      Easing::OutExpo => 1.0 - 2_f32.powf(-10.0 * t),
      Easing::InOutExpo if t < 0.5 => 2_f32.powf(20.0 * t - 10.0) / 2.0,
      Easing::InOutExpo => (2.0 - 2_f32.powf(-20.0 * t + 10.0)) / 2.0,
      Easing::InCirc => 1.0 - (1.0 - t * t).sqrt(),
      Easing::OutCirc => (1.0 - (t - 1.0).powi(2)).sqrt(),
      Easing::InOutCirc if t < 0.5 => (1.0 - (1.0 - (2.0 * t).powi(2)).sqrt()) / 2.0,
      Easing::InOutCirc => ((1.0 - (-2.0 * t + 2.0).powi(2)).sqrt() + 1.0) / 2.0,
      Easing::InBack => (C1 + 1.0) * t.powi(3) - C1 * t * t,
      Easing::OutBack => 1.0 + (C1 + 1.0) * (t - 1.0).powi(3) + C1 * (t - 1.0).powi(2),
      Easing::InOutBack if t < 0.5 => (2.0 * t).powi(2) * ((C2 + 1.0) * 2.0 * t - C2) / 2.0,
      Easing::InOutBack => {
        ((2.0 * t - 2.0).powi(2) * ((C2 + 1.0) * (2.0 * t - 2.0) + C2) + 2.0) / 2.0
      }
      Easing::InElastic => {
        let c4 = 2.0 * PI / 3.0;
        -2_f32.powf(10.0 * t - 10.0) * ((t * 10.0 - 10.75) * c4).sin()
      }
      Easing::OutElastic => {
        let c4 = 2.0 * PI / 3.0;
        2_f32.powf(-10.0 * t) * ((t * 10.0 - 0.75) * c4).sin() + 1.0
      }
      Easing::InOutElastic if t < 0.5 => {
        let c5 = 2.0 * PI / 4.5;
        -(2_f32.powf(20.0 * t - 10.0) * ((20.0 * t - 11.125) * c5).sin()) / 2.0
      }
      Easing::InOutElastic => {
        let c5 = 2.0 * PI / 4.5;
        (2_f32.powf(-20.0 * t + 10.0) * ((20.0 * t - 11.125) * c5).sin()) / 2.0 + 1.0
      }
      Easing::InBounce => 1.0 - out_bounce(1.0 - t),
      Easing::OutBounce => out_bounce(t),
      Easing::InOutBounce if t < 0.5 => (1.0 - out_bounce(1.0 - 2.0 * t)) / 2.0,
      Easing::InOutBounce => (1.0 + out_bounce(2.0 * t - 1.0)) / 2.0,
      Easing::Bezier(x1, y1, x2, y2) => bezier(t, (0.0, 0.0), [x1, y1, x2, y2, 1.0, 1.0]),
      Easing::Spline(segments) => spline(t, segments),
      Easing::Steps(n) => {
        let n = n.max(1) as f32;
        (t * n).floor() / n
      }
    }
  }

  /// For [`Easing::Steps`], how much more of the time, as a fraction, the
  /// value at `t` holds before its next jump, going forward or back; for
  /// any other easing, `None`, as its value changes all the time.
  pub(crate) fn hold(self, t: f32, forward: bool) -> Option<f32> {
    let Easing::Steps(n) = self else {
      return None;
    };
    let n = n.max(1) as f32;
    let step = (t.clamp(0.0, 1.0) * n).floor();
    Some(if forward {
      ((step + 1.0) / n - t).max(0.0)
    } else {
      (t - step / n).max(0.0)
    })
  }
}

/// Robert Penner's easeOutBounce, landing cleanly at 0 and 1.
fn out_bounce(t: f32) -> f32 {
  const N1: f32 = 7.5625;
  const D1: f32 = 2.75;
  if t < 1.0 / D1 {
    N1 * t * t
  } else if t < 2.0 / D1 {
    let x = t - 1.5 / D1;
    N1 * x * x + 0.75
  } else if t < 2.5 / D1 {
    let x = t - 2.25 / D1;
    N1 * x * x + 0.9375
  } else {
    let x = t - 2.625 / D1;
    N1 * x * x + 0.984_375
  }
}

/// A spline's y where its x is `x`, or `x` itself for a spline that
/// breaks the rules [`Easing::Spline`] gives.
fn spline(x: f32, segments: &[[f32; 6]]) -> f32 {
  let mut end = 0.0;
  let valid = segments.iter().all(|segment| {
    let forward = segment[4] >= end;
    end = segment[4];
    forward && segment.iter().all(|n| n.is_finite())
  }) && segments
    .last()
    .is_some_and(|last| last[4] == 1.0 && last[5] == 1.0);
  if !valid {
    return x;
  }
  let mut start = (0.0, 0.0);
  for segment in segments {
    if x <= segment[4] {
      return bezier(x, start, *segment);
    }
    start = (segment[4], segment[5]);
  }
  1.0
}

/// The y of a cubic Bézier from `start` through the control points and
/// to the end in `segment` (laid out as in [`Easing::Spline`]) at the
/// point whose x is `x`, found by bisection: x grows with the curve's
/// parameter once both control x values are kept between the ends.
fn bezier(x: f32, (x0, y0): (f32, f32), segment: [f32; 6]) -> f32 {
  let [x1, y1, x2, y2, x3, y3] = segment;
  let (x1, x2) = (x1.clamp(x0, x3), x2.clamp(x0, x3));
  let at = |p0: f32, p1: f32, p2: f32, p3: f32, s: f32| {
    let r = 1.0 - s;
    r * r * r * p0 + 3.0 * r * r * s * p1 + 3.0 * r * s * s * p2 + s * s * s * p3
  };
  let (mut low, mut high) = (0.0_f32, 1.0_f32);
  for _ in 0..32 {
    let middle = (low + high) / 2.0;
    if at(x0, x1, x2, x3, middle) < x {
      low = middle;
    } else {
      high = middle;
    }
  }
  at(y0, y1, y2, y3, (low + high) / 2.0)
}

/// How long an animation takes, how it moves, and how long it waits
/// first. Copy it into styles and constants like a color.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct Transition {
  /// The time it takes, in milliseconds. 0 with no delay jumps straight
  /// to the end in the flush that sets the new target, so the same turn's
  /// layout and draw already show it and the clock never runs.
  pub ms: u32,
  /// How it moves.
  pub easing: Easing,
  /// How long it waits before it moves, in milliseconds.
  pub delay: u32,
  /// Whether a [`Cx::cycle`] comes back each round instead of starting
  /// over. Nothing else reads it.
  pub alternate: bool,
  /// The most frames a second it shows, or 0, the default, for one each
  /// frame the display draws. See [`max_fps`](Self::max_fps).
  pub max_fps: u32,
  /// The spring it moves on instead of `ms` and `easing`, if any. See
  /// [`Transition::spring`].
  pub spring: Option<Spring>,
}

impl Transition {
  /// A transition of `ms` milliseconds, easing out, with no delay.
  pub const fn new(ms: u32) -> Transition {
    Transition {
      ms,
      easing: Easing::OutCubic,
      delay: 0,
      alternate: false,
      max_fps: 0,
      spring: None,
    }
  }

  /// A transition on `spring`, as Qt's `SpringAnimation`: it moves by the
  /// spring's physics, not over a set time, and ends when the spring comes
  /// to rest. [`Cx::animate`], [`Cx::animation`], [`Cx::spring`], style
  /// fades and [`displaced`](crate::Row::displaced) slides keep their
  /// speed through a new target, so a value chasing a moving target never
  /// stops dead. Everything else that takes a transition moves from rest
  /// each time, over the time a still value takes to settle on a target 1
  /// away, as a sequence's steps, a cycle's rounds and image fades do.
  /// [`delay`](Self::delay) and [`max_fps`](Self::max_fps) apply; `ms` and
  /// `easing` don't. A spring that isn't valid (see [`Spring`]) jumps.
  ///
  /// ```
  /// use crabshell_ui::{Spring, Transition};
  ///
  /// const BOUNCE: Transition = Transition::spring(Spring::new(380.0, 0.8));
  /// ```
  pub const fn spring(spring: Spring) -> Transition {
    Transition {
      spring: Some(spring),
      ..Transition::new(0)
    }
  }

  /// How long it moves, its delay not counted: `ms`, or the time its
  /// spring takes to settle from rest on a target 1 away, which is what
  /// everything that moves by progress gives it, a popover's exit
  /// included. 0 for a spring that isn't valid.
  ///
  /// ```
  /// use std::time::Duration;
  ///
  /// use crabshell_ui::{Spring, Transition};
  ///
  /// assert_eq!(Transition::new(200).duration(), Duration::from_millis(200));
  /// assert!(Transition::spring(Spring::default()).duration() > Duration::ZERO);
  /// ```
  pub fn duration(self) -> Duration {
    match self.spring {
      Some(spring) => spring.settle_time(),
      None => Duration::from_millis(self.ms.into()),
    }
  }

  /// How far along it is `t` of the way through its time: eased, or where
  /// its spring has taken a still value toward a target 1 away.
  pub(crate) fn ease(self, t: f32) -> f32 {
    match self.spring {
      Some(spring) => spring.step(self.duration().as_secs_f64() * f64::from(t)) as f32,
      None => self.easing.value_at(t),
    }
  }

  /// The same transition moving as `easing` says.
  pub const fn easing(self, easing: Easing) -> Transition {
    Transition { easing, ..self }
  }

  /// The same transition waiting `ms` milliseconds before it moves.
  pub const fn delay(self, ms: u32) -> Transition {
    Transition { delay: ms, ..self }
  }

  /// The same transition coming back after each round of a
  /// [`Cx::cycle`], so it goes 0 to 1 to 0, each way taking `ms`.
  pub const fn alternate(self) -> Transition {
    Transition {
      alternate: true,
      ..self
    }
  }

  /// The same transition showing at most `fps` frames a second: between
  /// them its animation sleeps, so a slow fade on a 144 Hz display wakes
  /// the shell and repaints `fps` times a second, not 144. 0 takes the
  /// cap off. It counts real time, whatever
  /// [`Cx::set_animation_speed`] says.
  pub const fn max_fps(self, fps: u32) -> Transition {
    Transition {
      max_fps: fps,
      ..self
    }
  }

  /// Whether it takes no time at all, so the new value shows at once.
  pub(crate) fn is_instant(self) -> bool {
    self.duration().is_zero() && self.delay == 0
  }

  /// Whether an animation that started at `start` is still waiting out
  /// its delay at `now`, so nothing it moves has changed yet.
  pub(crate) fn waiting(self, start: Instant, now: Instant) -> bool {
    now.saturating_duration_since(start) < Duration::from_millis(self.delay.into())
  }

  /// When an animation that started at `start` next needs a tick, if that
  /// may be after the next frame: the end of its delay, or see
  /// [`rest_for`](Self::rest_for).
  pub(crate) fn rest_until(self, start: Instant, now: Instant) -> Option<Instant> {
    let moves = start + Duration::from_millis(self.delay.into());
    if now < moves {
      return Some(moves);
    }
    let length = self.duration().max(Duration::from_millis(1));
    let t = now.saturating_duration_since(moves).as_secs_f32() / length.as_secs_f32();
    self.rest_for(t, true).map(|rest| now + rest)
  }

  /// How long an animation `t` of the way through its time, going forward
  /// or back, can go without a tick: to its next jump for
  /// [`Easing::Steps`], or the next frame [`max_fps`](Self::max_fps)
  /// allows, whichever is later. `None` ticks it next frame.
  pub(crate) fn rest_for(self, t: f32, forward: bool) -> Option<Duration> {
    // A hundred-thousandth of the time past the jump, so the tick lands
    // after it whatever f32 rounding does, and is still never seen.
    let jump = self
      .easing
      .hold(t, forward)
      .filter(|_| self.spring.is_none())
      .map(|hold| Duration::from_secs_f64((f64::from(hold) + 1e-5) * f64::from(self.ms) / 1000.0));
    // A frame is real time, so on the clock it lasts as long as the speed.
    let speed = SPEED.get().0;
    let frame = (self.max_fps > 0).then(|| (Duration::from_secs(1) / self.max_fps).mul_f64(speed));
    jump.max(frame)
  }

  /// How far along an animation that started at `start` is at `now`,
  /// eased, and whether it has ended. It stays at 0 through the delay.
  pub(crate) fn progress(self, start: Instant, now: Instant) -> (f32, bool) {
    let Some(past) = now
      .saturating_duration_since(start)
      .checked_sub(Duration::from_millis(self.delay.into()))
    else {
      return (0.0, false);
    };
    let length = self.duration();
    if length.is_zero() {
      return (1.0, true);
    }
    let t = past.as_secs_f32() / length.as_secs_f32();
    if t >= 1.0 {
      (1.0, true)
    } else {
      (self.ease(t), false)
    }
  }
}

/// A spring, as Qt's `SpringAnimation`, for a [`Transition::spring`]: the
/// value runs true physics toward its target, so a new target while it
/// moves keeps its speed. Time is in seconds and distance in the value's
/// own numbers (see [`Animate::numbers`]). The target pulls with
/// `stiffness` times the distance, Qt's `spring`; friction slows it as
/// `damping` says, as a ratio: 1 comes to rest as fast as it can without
/// passing the target, less overshoots and bounces, more creeps in; and
/// `mass` takes the pull and the friction both, so a heavier value moves
/// slower and bounces more. It is at rest when every number is within
/// `epsilon` of its target and moving slower than ten `epsilon`s a second;
/// it then lands on the target, and its clock stops that frame. The
/// default, 700 and 0.9, is Material 3's default spatial spring; its
/// expressive one is 380 and 0.8.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct Spring {
  /// How hard the target pulls, per second squared: higher is faster.
  pub stiffness: f32,
  /// The damping ratio, above 0: 1 never passes the target, less bounces.
  pub damping: f32,
  /// How heavy the value is: 1, the default, leaves the rest as they say.
  pub mass: f32,
  /// How close counts as there, in the value's numbers: 0.001, the
  /// default, is too close to see for pixels, colors and scales alike. Qt
  /// suggests 0.25 for pixel positions, which settles sooner.
  pub epsilon: f32,
}

impl Spring {
  /// A spring of `stiffness` and `damping` ratio, of mass 1, at rest
  /// within 0.001.
  pub const fn new(stiffness: f32, damping: f32) -> Spring {
    Spring {
      stiffness,
      damping,
      mass: 1.0,
      epsilon: 0.001,
    }
  }

  /// The same spring moving a value `mass` heavy.
  pub const fn mass(self, mass: f32) -> Spring {
    Spring { mass, ..self }
  }

  /// The same spring at rest within `epsilon` of its target.
  pub const fn epsilon(self, epsilon: f32) -> Spring {
    Spring { epsilon, ..self }
  }

  /// Whether it can move anything and come to rest: every setting finite
  /// and above 0.
  fn is_valid(self) -> bool {
    [self.stiffness, self.damping, self.mass, self.epsilon]
      .iter()
      .all(|n| n.is_finite() && *n > 0.0)
  }

  /// How a value `x` from its target, going `v`, moves in `seconds`: the
  /// coefficients `[a, b, c, d]` that make the new distance `a x + b v`
  /// and the new speed `c x + d v`, solved exactly.
  fn motion(self, seconds: f64) -> [f64; 4] {
    let t = seconds;
    let k = f64::from(self.stiffness);
    let m = f64::from(self.mass);
    let w = (k / m).sqrt();
    // The friction 2 damping √k, as a ratio for this mass.
    let z = f64::from(self.damping) / m.sqrt();
    if (z - 1.0).abs() < 1e-4 {
      let e = (-w * t).exp();
      [e * (1.0 + w * t), e * t, -e * w * w * t, e * (1.0 - w * t)]
    } else if z < 1.0 {
      let (a, wd) = (z * w, w * (1.0 - z * z).sqrt());
      let (e, (sin, cos)) = ((-a * t).exp(), (wd * t).sin_cos());
      [
        e * (cos + a / wd * sin),
        e * sin / wd,
        -e * w * w / wd * sin,
        e * (cos - a / wd * sin),
      ]
    } else {
      let s = (z * z - 1.0).sqrt();
      let (r1, r2) = (-w * (z - s), -w * (z + s));
      let (e1, e2, span) = ((r1 * t).exp(), (r2 * t).exp(), r1 - r2);
      [
        (r1 * e2 - r2 * e1) / span,
        (e1 - e2) / span,
        r1 * r2 * (e2 - e1) / span,
        (r1 * e1 - r2 * e2) / span,
      ]
    }
  }

  /// Moves the value `x`, with speed `v`, toward `goal` over `seconds`.
  pub(crate) fn advance(self, x: &mut f64, v: &mut f64, goal: f64, seconds: f64) {
    let [a, b, c, d] = self.motion(seconds);
    let off = *x - goal;
    (*x, *v) = (goal + a * off + b * *v, c * off + d * *v);
  }

  /// Whether a number `off` from its target, going `speed`, is at rest.
  fn settled(self, off: f64, speed: f64) -> bool {
    let near = f64::from(self.epsilon);
    off.abs() < near && speed.abs() < near * 10.0
  }

  /// How far a still value has gone toward a target 1 away, `seconds`
  /// after it began.
  fn step(self, seconds: f64) -> f64 {
    1.0 - self.motion(seconds)[0]
  }

  /// How long a still value takes to come to rest on a target 1 away:
  /// the time each [`Transition`] that moves by progress gives a spring.
  /// An invalid spring takes none.
  fn settle_time(self) -> Duration {
    if !self.is_valid() {
      return Duration::ZERO;
    }
    thread_local! {
      /// The last spring asked about, as each tick of one asks again.
      static LAST: Cell<Option<(Spring, Duration)>> = const { Cell::new(None) };
    }
    if let Some((spring, time)) = LAST.get()
      && spring == self
    {
      return time;
    }
    let rests = |t: f64| {
      let [a, _, c, _] = self.motion(t);
      self.settled(a, c)
    };
    // Before the first moment it rests, both being small at once would
    // mean its energy, which only falls, was already spent; so the first
    // frame-sized step that rests brackets that moment.
    let frame = 0.016;
    let mut high = frame;
    while !rests(high) && high < 3600.0 {
      high += frame;
    }
    let mut low = high - frame;
    for _ in 0..30 {
      let middle = (low + high) / 2.0;
      if rests(middle) {
        high = middle;
      } else {
        low = middle;
      }
    }
    let time = Duration::from_secs_f64(high);
    LAST.set(Some((self, time)));
    time
  }
}

impl Default for Spring {
  fn default() -> Spring {
    Spring::new(700.0, 0.9)
  }
}

/// Numbers moving on a spring toward `goal`, each with its own speed: a
/// value on a [`Transition::spring`] that keeps its speed through a new
/// target. Time is the animation clock's, in seconds.
pub(crate) struct SpringMotion {
  spring: Spring,
  goal: Vec<f64>,
  delay: Duration,
  /// When it was started: the clock's last tick, or while the clock is
  /// still, its first tick after, so it is unset until then.
  begun: Option<Instant>,
  start: Start,
}

/// Where a [`SpringMotion`]'s numbers are when its pull begins, a delay after it
/// was started.
enum Start {
  /// Still, here.
  Still(Vec<f64>),
  /// Moved by the motion it interrupted, read when the pull begins.
  After(Box<SpringMotion>),
  /// Here, at these speeds, once the pull has begun.
  At(Vec<f64>, Vec<f64>),
}

impl SpringMotion {
  /// Numbers at `from` heading for `goal` on `spring` after `delay`, still
  /// until then, or carried on by `before`, the motion this one
  /// interrupts, when it moves as many numbers.
  pub(crate) fn new(
    spring: Spring,
    from: &[f32],
    goal: &[f32],
    delay: Duration,
    before: Option<SpringMotion>,
  ) -> SpringMotion {
    // Counted from the clock's last tick while it runs, as other
    // animations are, so the interrupted motion hands over at that time.
    let begun = start_time();
    let start = match before {
      // Set again before the clock moved, `before` hasn't pulled yet and
      // won't before this one does. Its start is this one's, so changes on
      // a window that isn't drawn don't pile up.
      Some(before)
        if before.goal.len() == goal.len() && before.begun == begun && before.delay >= delay =>
      {
        before.start
      }
      Some(before) if before.goal.len() == goal.len() => Start::After(Box::new(before)),
      _ => Start::Still(from.iter().map(|&n| f64::from(n)).collect()),
    };
    SpringMotion {
      spring,
      goal: goal.iter().map(|&n| f64::from(n)).collect(),
      delay,
      begun,
      start,
    }
  }

  /// When the pull begins, once the motion has begun.
  pub(crate) fn pull(&self) -> Option<Instant> {
    self.begun.map(|begun| begun + self.delay)
  }

  /// Whether nothing moves until the pull begins.
  pub(crate) fn still_until_pull(&self) -> bool {
    matches!(self.start, Start::Still(_))
  }

  /// The numbers at `now` and their speeds, beginning the motion there if
  /// it hasn't.
  fn state(&mut self, now: Instant) -> (Vec<f64>, Vec<f64>) {
    let pull = *self.begun.get_or_insert(now) + self.delay;
    if now < pull {
      return match &mut self.start {
        Start::Still(at) => (at.clone(), vec![0.0; at.len()]),
        Start::After(before) => before.state(now),
        Start::At(at, speed) => (at.clone(), speed.clone()),
      };
    }
    if let Start::Still(at) = &self.start {
      self.start = Start::At(at.clone(), vec![0.0; at.len()]);
    } else if let Start::After(before) = &mut self.start {
      let (at, speed) = before.state(pull);
      self.start = Start::At(at, speed);
    }
    let Start::At(at, speed) = &self.start else {
      unreachable!("the pull has begun, so the start is known");
    };
    let [a, b, c, d] = self.spring.motion((now - pull).as_secs_f64());
    at.iter()
      .zip(speed)
      .zip(&self.goal)
      .map(|((&x, &v), &goal)| (goal + a * (x - goal) + b * v, c * (x - goal) + d * v))
      .unzip()
  }

  /// The numbers at `now`, or `None` once every one is at rest on its
  /// goal, past the pull.
  pub(crate) fn at(&mut self, now: Instant) -> Option<Vec<f32>> {
    let (at, speed) = self.state(now);
    let pulled = self.pull().is_some_and(|pull| now >= pull);
    let rests = at
      .iter()
      .zip(&speed)
      .zip(&self.goal)
      .all(|((&x, &v), &goal)| self.spring.settled(x - goal, v));
    if pulled && rests {
      return None;
    }
    Some(at.iter().map(|&n| n as f32).collect())
  }
}

/// One step of a [`Cx::sequence`]: a move to a value over a
/// [`Transition`], or a hold that keeps the value for a while. Steps are
/// built in `const`s, so a config keeps a whole sequence in a `const`
/// array.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Step<T> {
  to: Option<T>,
  transition: Transition,
}

impl<T> Step<T> {
  /// A move from wherever the value is to `value`, over `transition`,
  /// after its delay.
  pub const fn to(value: T, transition: Transition) -> Step<T> {
    Step {
      to: Some(value),
      transition,
    }
  }

  /// A pause of `ms` milliseconds that keeps the value where it is, as
  /// Qt's `PauseAnimation`.
  pub const fn hold(ms: u32) -> Step<T> {
    Step {
      to: None,
      transition: Transition::new(0).delay(ms),
    }
  }

  /// When it starts to move and when it ends, in microseconds after it
  /// begins. A hold never moves, so both are its end.
  fn times(&self) -> (u64, u64) {
    let moves = u64::from(self.transition.delay) * 1000;
    let length = u64::try_from(self.transition.duration().as_micros()).unwrap_or(u64::MAX);
    (moves, moves.saturating_add(length))
  }
}

impl<T: Animate> IntoProp<Vec<Step<T>>> for Vec<Step<T>> {
  fn into_prop(self) -> Prop<Vec<Step<T>>> {
    Prop(PropKind::Value(self))
  }
}

/// A fixed array of steps, such as a `const` sequence.
impl<T: Animate, const N: usize> IntoProp<Vec<Step<T>>> for [Step<T>; N] {
  fn into_prop(self) -> Prop<Vec<Step<T>>> {
    Prop(PropKind::Value(self.into()))
  }
}

/// Where a play of a sequence is at a time.
enum Spot<T> {
  /// Moving, here, needing no tick until the time given, in microseconds,
  /// when it holds a step of [`Easing::Steps`] or caps its frames.
  Moving(T, Option<u64>),
  /// Holding here until the time given, in microseconds, when the value
  /// next changes.
  Holding(T, u64),
  /// Past its last step, here.
  Ended(T),
}

/// Where a play of `steps`, begun with the value at `from`, is `at`
/// microseconds in.
fn spot<T: Animate>(steps: &[Step<T>], from: &T, at: u64) -> Spot<T> {
  let mut from = from.clone();
  let mut begins = 0;
  for (i, step) in steps.iter().enumerate() {
    let (moves, ends) = step.times();
    if at < begins + moves {
      // A pause goes on through the holds and delays right after it.
      let mut until = begins + moves;
      if step.to.is_none() {
        for next in &steps[i + 1..] {
          until += next.times().0;
          if next.to.is_some() {
            break;
          }
        }
      }
      return Spot::Holding(from, until);
    }
    if let Some(to) = &step.to {
      if at < begins + ends {
        let t = (at - begins - moves) as f32 / (ends - moves) as f32;
        let value = from.lerp(to, step.transition.ease(t));
        let rest = step.transition.rest_for(t, true);
        let until = rest.map(|rest| at + u64::try_from(rest.as_micros()).unwrap_or(u64::MAX));
        return Spot::Moving(value, until);
      }
      from = to.clone();
    }
    begins += ends;
  }
  Spot::Ended(from)
}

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
  static SPEED: Cell<(f64, Option<(Instant, Instant)>)> = const { Cell::new((1.0, None)) };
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
fn cancel_play(generation: &Rc<Cell<u64>>) -> u64 {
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

  /// A value that plays `steps` one after another each time `trigger`'s
  /// value changes, as Qt's `SequentialAnimation`: a shake on a wrong
  /// password, bumped by a counter, or a pause and then a slide. It starts
  /// at `initial`, and `trigger`'s first value plays nothing. Each step
  /// moves from wherever the value is, so a new trigger mid-play starts
  /// over from there, and once played the value rests at the last step's
  /// target. `steps` is a value or a closure, read untracked as each play
  /// starts; an empty list plays nothing. The steps at the start that take
  /// no time, 0 ms with no delay, land in the flush where `trigger`
  /// changes, so the same turn's layout and draw already show the value
  /// they leave and the next step moves from there; a play of no time at
  /// all ends in that flush, and the clock never runs.
  ///
  /// The [`Animation`]'s `running()` is true from the trigger until the
  /// last step ends, holds included, so an effect on it runs what comes
  /// after. A hold, or a delay, takes the value off the animation clock:
  /// the loop sleeps until it ends instead of waking each frame. A panic in
  /// `trigger` is logged with this call's place and stops the sequence
  /// where it is for good; one in `steps` or a config's own `lerp`,
  /// `clone` or `PartialEq` stops that play.
  ///
  /// ```
  /// use crabshell_ui::{Cx, Easing, Step, Transition};
  ///
  /// const SHAKE: [Step<f32>; 3] = [
  ///     Step::to(-14.0, Transition::new(70).easing(Easing::OutQuad)),
  ///     Step::to(12.0, Transition::new(90).easing(Easing::InOutQuad)),
  ///     Step::to(0.0, Transition::new(95).easing(Easing::OutQuad)),
  /// ];
  ///
  /// fn pill(cx: &Cx) {
  ///     let wrong = cx.signal(0_u32); // bumped on each wrong password
  ///     let shake = cx.sequence(0.0, move || wrong.get(), SHAKE);
  ///     // Read `shake.value().get()` in a binding, such as a translate.
  /// }
  /// ```
  #[track_caller]
  pub fn sequence<T: Animate, K: PartialEq + 'static>(
    &self,
    initial: T,
    mut trigger: impl FnMut() -> K + 'static,
    steps: impl IntoProp<Vec<Step<T>>>,
  ) -> Animation<T> {
    let player = self.player("cx.sequence", initial, steps, false);
    let mut last = None;
    let mut broken = false;
    let animation = player.animation();
    self.effect(move || {
      if broken {
        return;
      }
      let Some(now) = guarded(&player.label, &mut trigger) else {
        broken = true;
        player.stop();
        return;
      };
      if last.as_ref().is_some_and(|last| *last != now) {
        player.play(false);
      }
      last = Some(now);
    });
    animation
  }

  /// A value that plays `steps` once, starting as soon as it is made: an
  /// entrance that plays each time its widget is built, such as a card
  /// that waits its turn with a [`Step::hold`] and then fades in. It
  /// starts at `initial`, and once played it rests at the last step's
  /// target. `steps` is a value or a closure, read untracked once, now; an
  /// empty list plays nothing. Steps at the start that take no time land
  /// at once, as in [`Cx::sequence`]. Holds sleep off the clock as in
  /// [`Cx::sequence`], and the [`Animation`]'s `running()` is true until
  /// the last step ends. To play again on a change, use
  /// [`Cx::sequence`]. A panic in `steps` or a config's own `lerp` is
  /// logged with this call's place and stops the play.
  ///
  /// ```
  /// use crabshell_ui::{Cx, Easing, Step, Transition};
  ///
  /// const FADE: Transition = Transition::new(200).easing(Easing::OutCubic);
  ///
  /// fn card(cx: &Cx, index: u32) {
  ///     let opacity = cx.sequence_now(0.0, [Step::hold(index * 40), Step::to(1.0, FADE)]);
  ///     // Read `opacity.value().get()` in a binding.
  /// }
  /// ```
  #[track_caller]
  pub fn sequence_now<T: Animate>(
    &self,
    initial: T,
    steps: impl IntoProp<Vec<Step<T>>>,
  ) -> Animation<T> {
    let player = self.player("cx.sequence_now", initial, steps, false);
    player.play(false);
    player.animation()
  }

  /// A value that plays `steps` over and over while `running` gives
  /// `true`, each round with its holds, as a `SequentialAnimation` with
  /// infinite loops: a pulse while something loads. It starts at
  /// `initial`; round 0 moves from where the value is, and each later
  /// round from the last step's target. When `running` turns `false`, the
  /// round it is in runs to its end and the value rests at the last step's
  /// target; `true` again before then keeps it going, and after it starts
  /// again at round 0. Round 0's steps at the start that take no time land
  /// in the flush where `running` turns `true`, as in [`Cx::sequence`]; a
  /// later round's land at its first tick. A round of no time plays once,
  /// in that flush. Holds sleep off the clock as in [`Cx::sequence`]. A
  /// panic in `running` is logged with
  /// this call's place and ends it after its round.
  ///
  /// ```
  /// use crabshell_ui::{Cx, Easing, Step, Transition};
  ///
  /// const SINE: Transition = Transition::new(1100).easing(Easing::InOutSine);
  ///
  /// fn tile(cx: &Cx, index: u32) {
  ///     let loading = cx.signal(true);
  ///     let steps = [Step::hold(index * 140), Step::to(0.4, SINE), Step::to(1.0, SINE)];
  ///     let opacity = cx.sequence_loop(1.0, move || loading.get(), steps);
  /// }
  /// ```
  #[track_caller]
  pub fn sequence_loop<T: Animate>(
    &self,
    initial: T,
    mut running: impl FnMut() -> bool + 'static,
    steps: impl IntoProp<Vec<Step<T>>>,
  ) -> Animation<T> {
    let player = self.player("cx.sequence_loop", initial, steps, true);
    let mut broken = false;
    let animation = player.animation();
    self.effect(move || {
      let on = !broken
        && guarded(&player.label, &mut running).unwrap_or_else(|| {
          broken = true;
          false
        });
      player.wanted.set(on);
      if on && untrack(|| player.running.try_get()) == Some(false) {
        player.play(true);
      }
    });
    animation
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

  /// The state [`Cx::sequence`], [`Cx::sequence_now`] and
  /// [`Cx::sequence_loop`] share, logged as
  /// `what` at the caller's place.
  #[track_caller]
  fn player<T: Animate>(
    &self,
    what: &str,
    initial: T,
    steps: impl IntoProp<Vec<Step<T>>>,
    looping: bool,
  ) -> Rc<Player<T>> {
    let player = Rc::new(Player {
      label: format!("{what} at {}", std::panic::Location::caller()).into(),
      steps: steps.into_prop().shared(),
      value: self.signal(initial),
      running: self.signal(false),
      jumps: self.signal(0),
      generation: Rc::new(Cell::new(0)),
      wanted: Rc::new(Cell::new(false)),
      owner: self.owner(),
      activity: self.activity.clone(),
    });
    let jumper = Rc::clone(&player);
    let mut seen = 0;
    self.effect(move || {
      let jumped = jumper.jumps.get();
      if std::mem::replace(&mut seen, jumped) != jumped {
        jumper.land(looping);
      }
    });
    player
  }
}

/// A sequence's value, its steps, and the play on the clock.
struct Player<T: 'static> {
  label: Rc<str>,
  steps: Rc<dyn Fn() -> Vec<Step<T>>>,
  value: Signal<T>,
  running: Signal<bool>,
  /// Bumped by [`Animation::jump`].
  jumps: Signal<u64>,
  /// Bumped by each new play, so the one it replaces stops.
  generation: Rc<Cell<u64>>,
  /// What a loop's `running` last gave.
  wanted: Rc<Cell<bool>>,
  owner: Owner,
  activity: Option<Rc<Activity>>,
}

impl<T: Animate> Player<T> {
  fn animation(&self) -> Animation<T> {
    Animation {
      value: self.value.read_only(),
      running: self.running.read_only(),
      jumps: self.jumps,
    }
  }

  /// Stops the play on the clock where it is.
  fn stop(&self) {
    cancel_play(&self.generation);
    set_changed(self.running, false);
  }

  /// Stops the play and lands on the last step's target; a loop still
  /// wanted plays on from there.
  fn land(&self, looping: bool) {
    let started = start_time();
    self.stop();
    // The steps and the clone are a config's own.
    guarded(&self.label, || {
      let last = untrack(&*self.steps)
        .into_iter()
        .rev()
        .find_map(|step| step.to);
      if let Some(last) = last {
        set_changed(self.value, last);
      }
    });
    if looping && self.wanted.get() {
      self.play_from(true, started);
    }
  }

  /// Starts a play of the steps from where the value is, looping while
  /// `wanted` if `looping`.
  fn play(&self, looping: bool) {
    self.play_from(looping, start_time());
  }

  /// Starts a play counting from `started`, captured before canceling any
  /// previous play so a replacement still moves on the next tick.
  fn play_from(&self, looping: bool, mut started: Option<Instant>) {
    self.stop();
    let label = Rc::clone(&self.label);
    // Read as each play starts, so a binding can pick the steps; the
    // clones are a config's own.
    let Some((steps, origin, last)) = guarded(&label, || {
      let steps = untrack(&*self.steps);
      let origin = untrack(|| self.value.try_get())?;
      let last = steps.iter().rev().find_map(|step| step.to.clone());
      let last = last.unwrap_or_else(|| origin.clone());
      // The steps that take no time land in this flush, so a layout or
      // draw in this turn already sees them; the clock's first tick, a
      // frame later, would show the old value once.
      let leading = steps
        .iter()
        .take_while(|step| step.transition.is_instant())
        .filter_map(|step| step.to.clone())
        .last();
      if let Some(leading) = leading {
        set_changed(self.value, leading);
      }
      Some((steps, origin, last))
    })
    .flatten() else {
      return;
    };
    let length: u64 = steps.iter().map(|step| step.times().1).sum();
    // A play of no time has ended already, with nothing for the clock.
    if length == 0 {
      return;
    }
    set_changed(self.running, true);
    preserve_last_tick(started);
    let current = self.generation.get();
    let (generation, wanted) = (Rc::clone(&self.generation), Rc::clone(&self.wanted));
    let (value, running, owner) = (self.value, self.running, self.owner);
    let step_label = Rc::clone(&label);
    let mut round = 0;
    let tag = (Rc::clone(&generation), current);
    start_tagged(
      label,
      self.activity.as_ref().map(Busy::new),
      Some(tag),
      Box::new(move |now| {
        if generation.get() != current {
          return false;
        }
        let begun = *started.get_or_insert(now);
        let at = now.saturating_duration_since(begun).as_micros();
        let at = u64::try_from(at).unwrap_or(u64::MAX);
        let (now_round, within) = if looping {
          (at / length, at % length)
        } else {
          (0, at)
        };
        let ended = now_round > round && !wanted.get();
        round = now_round;
        let spot = guarded(&step_label, || {
          if ended {
            return Spot::Ended(last.clone());
          }
          spot(&steps, if round == 0 { &origin } else { &last }, within)
        });
        let (next, sleep) = match spot {
          Some(Spot::Moving(next, until)) => (next, until.map(|until| round * length + until)),
          Some(Spot::Holding(next, until)) => (next, Some(round * length + until)),
          Some(Spot::Ended(next)) => {
            // A config's own `PartialEq` runs in the write.
            guarded(&step_label, || set_changed(value, next));
            running.try_set(false);
            return false;
          }
          // A panicking `lerp` ends the play with `running` false, so
          // whatever waits on it runs.
          None => {
            running.try_set(false);
            return false;
          }
        };
        // A value whose owner is gone stops its sequence.
        if untrack(|| value.try_with(|_| ())).is_none() {
          return false;
        }
        if guarded(&step_label, || set_changed(value, next)).is_none() {
          running.try_set(false);
          return false;
        }
        let play = Some((Rc::clone(&generation), current));
        let until = sleep.map(|until| begun + Duration::from_micros(until));
        rest(until, now, Some(owner), play);
        true
      }),
    );
  }
}
