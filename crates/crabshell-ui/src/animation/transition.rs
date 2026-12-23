//! How a value moves: [`Easing`] curves, [`Transition`]s and [`Spring`]s.

use std::cell::Cell;
use std::time::{Duration, Instant};

use super::clock::{SPEED, start_time};
#[cfg(doc)]
use crate::{Animate, Cx};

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
  pub(super) begun: Option<Instant>,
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
