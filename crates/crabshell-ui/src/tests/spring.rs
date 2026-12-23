//! Springs as transitions: true physics, velocity kept through a new
//! target, and a clock that stops the frame one settles.

use std::time::{Duration, Instant};

use super::{Harness, capture_logs};
use crate::animation::{SpringMotion, next_wake};
use crate::{
  Animate, Color, Point, Spring, Step, Transition, advance_animations, animating, fire_timers,
};

const BOUNCY: Spring = Spring::new(200.0, 0.4);

fn tick(start: Instant, ms: u64) -> bool {
  let at = start + Duration::from_millis(ms);
  fire_timers(at);
  advance_animations(at)
}

/// Where a value on `spring` is, and how fast it goes, `seconds` after it
/// was at `x` going `v` toward `goal`: m x'' = -k (x - goal) - c x', with
/// c = 2 damping √k, stepped finely with Runge-Kutta, apart from the
/// closed form the toolkit uses.
pub(super) fn physics(spring: Spring, x: f64, v: f64, goal: f64, seconds: f64) -> (f64, f64) {
  let k = f64::from(spring.stiffness);
  let c = 2.0 * f64::from(spring.damping) * k.sqrt();
  let m = f64::from(spring.mass);
  let accel = |x: f64, v: f64| (-k * (x - goal) - c * v) / m;
  let steps = (seconds * 100_000.0).ceil().max(1.0) as u64;
  let dt = seconds / steps as f64;
  let (mut x, mut v) = (x, v);
  for _ in 0..steps {
    let (k1x, k1v) = (v, accel(x, v));
    let (k2x, k2v) = (
      v + k1v * dt / 2.0,
      accel(x + k1x * dt / 2.0, v + k1v * dt / 2.0),
    );
    let (k3x, k3v) = (
      v + k2v * dt / 2.0,
      accel(x + k2x * dt / 2.0, v + k2v * dt / 2.0),
    );
    let (k4x, k4v) = (v + k3v * dt, accel(x + k3x * dt, v + k3v * dt));
    x += dt / 6.0 * (k1x + 2.0 * k2x + 2.0 * k3x + k4x);
    v += dt / 6.0 * (k1v + 2.0 * k2v + 2.0 * k3v + k4v);
  }
  (x, v)
}

fn near(got: f32, want: f64) -> bool {
  (f64::from(got) - want).abs() < 0.01
}

#[test]
fn a_spring_moves_as_the_physics_says() {
  let h = Harness::new();
  let target = h.cx.signal(0.0_f32);
  let x = h.cx.spring(move || target.get(), BOUNCY).value();
  let y = h
    .cx
    .animate(move || target.get(), Transition::spring(BOUNCY));
  h.runtime.flush();
  target.set(100.0);
  h.runtime.flush();
  let start = Instant::now();
  tick(start, 0);
  for ms in [16, 100, 250, 600] {
    tick(start, ms);
    let (want, _) = physics(BOUNCY, 0.0, 0.0, 100.0, ms as f64 / 1000.0);
    assert!(near(x.get(), want), "{} at {ms} ms, not {want}", x.get());
    assert!(near(y.get(), want), "a transition: {} at {ms} ms", y.get());
  }
}

#[test]
fn an_interrupted_spring_keeps_its_exact_velocity() {
  let h = Harness::new();
  let target = h.cx.signal(Point::new(0.0, 0.0));
  let p = h
    .cx
    .animation(move || target.get(), Transition::spring(BOUNCY))
    .value();
  h.runtime.flush();
  target.set(Point::new(100.0, 0.0));
  h.runtime.flush();
  let start = Instant::now();
  tick(start, 0);
  tick(start, 120);
  // Sent elsewhere at 120 ms, x carries its speed into the new pull.
  target.set(Point::new(0.0, 100.0));
  h.runtime.flush();
  let (x, v) = physics(BOUNCY, 0.0, 0.0, 100.0, 0.12);
  assert!(v > 100.0, "it was moving fast: {v}");
  tick(start, 136);
  tick(start, 300);
  let (want_x, _) = physics(BOUNCY, x, v, 0.0, 0.18);
  let (want_y, _) = physics(BOUNCY, 0.0, 0.0, 100.0, 0.18);
  let got = p.get();
  assert!(near(got.x, want_x), "x {} not {want_x}", got.x);
  assert!(near(got.y, want_y), "y {} not {want_y}", got.y);
}

#[test]
fn a_spring_stops_waking_the_loop_the_frame_it_settles() {
  let h = Harness::new();
  let target = h.cx.signal(0.0_f32);
  let spring = Spring::default();
  let slide = h.cx.spring(move || target.get(), spring);
  h.runtime.flush();
  target.set(100.0);
  h.runtime.flush();
  let start = Instant::now();
  let (near, slow) = (f64::from(spring.epsilon), f64::from(spring.epsilon) * 10.0);
  for frame in 0..200_u64 {
    let still = tick(start, frame * 16);
    let (x, v) = physics(spring, 0.0, 0.0, 100.0, frame as f64 * 0.016);
    let settled = (x - 100.0).abs() < near && v.abs() < slow;
    if settled {
      assert_eq!(slide.value().get(), 100.0, "it lands on the target");
      assert!(!still && !animating(), "and the clock stops that frame");
      assert_eq!(next_wake(), None, "with nothing asleep");
      assert!(!slide.running().get());
      assert!(frame > 10, "it took a while: {frame}");
      return;
    }
    assert!(still, "still moving at frame {frame}");
    assert_ne!(slide.value().get(), 100.0, "not landed at frame {frame}");
  }
  panic!("it never settled");
}

#[test]
fn mass_slows_a_spring_and_lets_it_bounce_more() {
  let h = Harness::new();
  let target = h.cx.signal(0.0_f32);
  let light = Spring::new(200.0, 0.8);
  let heavy = light.mass(4.0);
  let a = h.cx.spring(move || target.get(), light).value();
  let b = h.cx.spring(move || target.get(), heavy).value();
  h.runtime.flush();
  target.set(100.0);
  h.runtime.flush();
  let start = Instant::now();
  let (mut peak_light, mut peak_heavy) = (0.0_f32, 0.0_f32);
  for frame in 0..120_u64 {
    tick(start, frame * 16);
    if frame == 6 {
      assert!(
        b.get() < a.get(),
        "heavier is slower: {} {}",
        b.get(),
        a.get()
      );
      let (want, _) = physics(heavy, 0.0, 0.0, 100.0, 0.096);
      assert!(near(b.get(), want), "{} not {want}", b.get());
    }
    peak_light = peak_light.max(a.get());
    peak_heavy = peak_heavy.max(b.get());
  }
  // Damping 0.8 over √4 behaves as 0.4: about 25% over, not 1.5%.
  assert!(peak_light < 102.0, "{peak_light}");
  assert!(peak_heavy > 120.0, "{peak_heavy}");
}

#[test]
fn a_larger_epsilon_lands_sooner_and_closer_than_it() {
  let h = Harness::new();
  let target = h.cx.signal(0.0_f32);
  let fine = h.cx.spring(move || target.get(), Spring::default());
  let loose = h
    .cx
    .spring(move || target.get(), Spring::default().epsilon(0.25));
  h.runtime.flush();
  target.set(400.0);
  h.runtime.flush();
  let start = Instant::now();
  let (mut fine_at, mut loose_at) = (None, None);
  let mut before = 0.0_f32;
  for frame in 0..200_u64 {
    tick(start, frame * 16);
    if loose_at.is_none() && !loose.running().get() {
      loose_at = Some(frame);
      assert!((400.0 - before).abs() < 0.25, "jumped from {before}");
    }
    if fine_at.is_none() && !fine.running().get() {
      fine_at = Some(frame);
    }
    before = loose.value().get();
  }
  let (fine_at, loose_at) = (fine_at.unwrap(), loose_at.unwrap());
  assert!(loose_at + 4 < fine_at, "{loose_at} vs {fine_at}");
}

#[test]
fn a_spring_that_cant_settle_jumps() {
  let h = Harness::new();
  let target = h.cx.signal(0.0_f32);
  let values: Vec<_> = [
    Spring::new(200.0, 0.0),
    Spring::new(200.0, 0.5).mass(0.0),
    Spring::new(200.0, 0.5).epsilon(0.0),
    Spring::new(f32::NAN, 0.5),
  ]
  .into_iter()
  .map(|spring| h.cx.spring(move || target.get(), spring).value())
  .collect();
  h.runtime.flush();
  target.set(10.0);
  h.runtime.flush();
  for value in values {
    assert_eq!(value.get(), 10.0);
  }
  assert!(!animating());
}

#[test]
fn a_spring_step_moves_from_rest_and_lasts_until_it_settles() {
  let h = Harness::new();
  let go = h.cx.signal(0_u32);
  let seq = h.cx.sequence(
    0.0_f32,
    move || go.get(),
    [Step::to(100.0, Transition::spring(BOUNCY))],
  );
  h.runtime.flush();
  go.set(1);
  h.runtime.flush();
  let start = Instant::now();
  tick(start, 0);
  tick(start, 100);
  let (want, _) = physics(BOUNCY, 0.0, 0.0, 1.0, 0.1);
  assert!(
    near(seq.value().get(), want * 100.0),
    "{}",
    seq.value().get()
  );
  let mut frame = 7;
  while tick(start, frame * 16) {
    frame += 1;
    assert!(frame < 500, "it ends");
  }
  assert_eq!(seq.value().get(), 100.0);
  // Settled within a thousandth of the way, at rest.
  let (x, v) = physics(BOUNCY, 0.0, 0.0, 1.0, (frame * 16) as f64 / 1000.0);
  assert!((1.0 - x).abs() < 0.001 && v.abs() < 0.01, "{x} {v}");
  let (x, _) = physics(BOUNCY, 0.0, 0.0, 1.0, ((frame - 2) * 16) as f64 / 1000.0);
  assert!((1.0 - x).abs() > 0.0005, "not long after: {x}");
}

#[test]
fn every_animatable_type_rebuilds_from_its_numbers() {
  fn round_trip<T: Animate + std::fmt::Debug>(value: T, count: usize) {
    let mut numbers = Vec::new();
    value.numbers(&mut numbers);
    assert_eq!(numbers.len(), count, "{value:?}");
    assert_eq!(value.with_numbers(&mut numbers.iter()), value);
  }
  round_trip(3.5_f32, 1);
  round_trip(Point::new(1.0, -2.0), 2);
  round_trip(Color::rgba(10, 20, 30, 40), 4);
  let mut numbers = Vec::new();
  Color::rgba(255, 0, 51, 255).numbers(&mut numbers);
  assert_eq!(numbers, [1.0, 0.0, 0.2, 1.0], "colors count from 0 to 1");
  assert_eq!(
    Color::rgb(0, 0, 0).with_numbers(&mut [1.5, -0.5, 0.5, 1.0].iter()),
    Color::rgba(255, 0, 128, 255),
    "kept in range"
  );
}

#[derive(Clone, Debug, PartialEq)]
struct Brittle(f32);

impl Animate for Brittle {
  fn lerp(&self, to: &Brittle, t: f32) -> Brittle {
    Brittle(self.0.lerp(&to.0, t))
  }

  fn numbers(&self, out: &mut Vec<f32>) {
    assert!(self.0 < 50.0, "numbers failure");
    out.push(self.0);
  }

  fn with_numbers(&self, numbers: &mut std::slice::Iter<'_, f32>) -> Brittle {
    let x = self.0.with_numbers(numbers);
    assert!(x < 5.0, "with_numbers failure");
    Brittle(x)
  }
}

#[test]
fn a_config_types_panicking_numbers_are_logged_and_stop_its_spring() {
  let h = Harness::new();
  let target = h.cx.signal(Brittle(0.0));
  let other = h.cx.signal(0.0_f32);
  let brittle = h
    .cx
    .animation(move || target.get(), Transition::spring(BOUNCY));
  let fine = h
    .cx
    .animate(move || other.get(), Transition::spring(BOUNCY));
  h.runtime.flush();
  target.set(Brittle(10.0));
  other.set(10.0);
  h.runtime.flush();
  let start = Instant::now();
  tick(start, 0);
  let logs = capture_logs(|| {
    tick(start, 100);
  });
  assert!(logs.contains("animation cx.animation at "), "{logs}");
  assert!(logs.contains("tests/spring.rs"), "{logs}");
  assert!(logs.contains("with_numbers failure"), "{logs}");
  assert!(!brittle.running().get());
  assert!(fine.get() > 0.0 && animating(), "the rest keeps moving");

  let logs = capture_logs(|| {
    target.set(Brittle(60.0));
    h.runtime.flush();
  });
  assert!(logs.contains("animation cx.animation at "), "{logs}");
  assert!(logs.contains("numbers failure"), "{logs}");
  assert!(!brittle.running().get());
  target.set(Brittle(3.0));
  h.runtime.flush();
  assert!(brittle.running().get(), "the next target moves again");
}

#[test]
fn springs_started_before_the_clock_moves_dont_pile_up() {
  let spring = BOUNCY;
  for (before, delay) in [(0, 0), (50, 50), (80, 50)] {
    let motion = |from: f32, goal: f32, delay, before| {
      SpringMotion::new(
        spring,
        &[from],
        &[goal],
        Duration::from_millis(delay),
        before,
      )
    };
    // As a value set each second on a window that isn't drawn.
    let mut last = motion(0.0, 1.0, before, None);
    for goal in 0..100 {
      last = motion(0.0, goal as f32, before, Some(last));
    }
    last = motion(0.0, 5.0, delay, Some(last));
    assert!(last.still_until_pull(), "holds the ones it interrupted");

    // It moves as if none of them had been.
    let mut fresh = motion(0.0, 5.0, delay, None);
    let start = Instant::now();
    for ms in [0, 20, 50, 60, 200] {
      let now = start + Duration::from_millis(ms);
      assert_eq!(last.at(now), fresh.at(now), "{ms} ms in");
    }
  }
}
