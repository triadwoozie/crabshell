//! Where animated values start and how they snap: `cx.animate_from` and
//! `Animation::jump`.

use std::time::{Duration, Instant};

use super::{Harness, capture_logs};
use crate::{Easing, Spring, Step, Transition, advance_animations, animating, fire_timers};

const LINEAR: Transition = Transition::new(100).easing(Easing::Linear);

fn tick(start: Instant, ms: u64) -> bool {
  let at = start + Duration::from_millis(ms);
  fire_timers(at);
  advance_animations(at)
}

#[test]
fn animate_from_moves_from_its_start_to_the_first_target() {
  let h = Harness::new();
  let shown = h.cx.signal(true);
  let y = h
    .cx
    .animate_from(60.0, move || if shown.get() { 0.0 } else { 60.0 }, LINEAR);
  h.runtime.flush();
  assert_eq!(y.get(), 60.0, "it starts at `from`");
  assert!(animating());
  let start = Instant::now();
  tick(start, 0);
  tick(start, 50);
  assert!((y.get() - 30.0).abs() < 0.5, "{}", y.get());
  assert!(!tick(start, 100));
  assert_eq!(y.get(), 0.0);

  shown.set(false);
  h.runtime.flush();
  assert!(animating(), "then it follows as cx.animate does");
}

#[test]
fn animate_from_its_own_target_or_animate_wakes_nothing_at_mount() {
  let h = Harness::new();
  let same = h.cx.animate_from(5.0, || 5.0, LINEAR);
  let plain = h.cx.animate(|| 9.0, LINEAR);
  h.runtime.flush();
  assert_eq!((same.get(), plain.get()), (5.0, 9.0));
  assert!(!animating());
}

#[test]
fn a_jump_lands_on_the_new_target_in_the_flush_before_or_after_the_change() {
  let h = Harness::new();
  let index = h.cx.signal(0.0_f32);
  let x = h.cx.animation(move || index.get() * 40.0, LINEAR);
  h.runtime.flush();

  index.set(3.0);
  x.jump();
  h.runtime.flush();
  assert_eq!(x.value().get(), 120.0);
  assert!(!animating() && !x.running().get());

  x.jump();
  index.set(1.0);
  h.runtime.flush();
  assert_eq!(x.value().get(), 40.0, "the order doesn't matter");
  assert!(!animating());

  index.set(2.0);
  h.runtime.flush();
  assert!(animating(), "a later change glides again");
  assert_eq!(x.value().get(), 40.0);
}

#[test]
fn a_jump_mid_move_lands_on_the_target_and_stops_the_clock() {
  let h = Harness::new();
  let target = h.cx.signal(0.0_f32);
  let x = h.cx.animation(move || target.get(), LINEAR);
  h.runtime.flush();
  target.set(100.0);
  h.runtime.flush();
  let start = Instant::now();
  tick(start, 0);
  tick(start, 50);
  assert!(x.running().get());
  x.jump();
  h.runtime.flush();
  assert_eq!(x.value().get(), 100.0);
  assert!(!x.running().get());
  assert!(!animating(), "cancel_play drops the step immediately");
  assert!(!tick(start, 60), "the replaced move leaves the clock");
  assert_eq!(x.value().get(), 100.0);
}

#[test]
fn a_spring_jump_lands_and_its_next_target_springs_again() {
  let h = Harness::new();
  let target = h.cx.signal(0.0_f32);
  let x = h.cx.spring(move || target.get(), Spring::default());
  h.runtime.flush();
  target.set(100.0);
  h.runtime.flush();
  let start = Instant::now();
  tick(start, 0);
  tick(start, 16);
  x.jump();
  h.runtime.flush();
  assert_eq!(x.value().get(), 100.0);
  assert!(!x.running().get());
  assert!(!tick(start, 32), "the old step stops");
  assert_eq!(x.value().get(), 100.0);

  target.set(0.0);
  h.runtime.flush();
  assert!(x.running().get());
  tick(start, 48);
  tick(start, 64);
  let moving = x.value().get();
  assert!(moving < 100.0 && moving > 0.0, "{moving}");
}

#[test]
fn a_sequence_jump_lands_on_its_last_step_and_a_loop_plays_on_from_there() {
  let h = Harness::new();
  let wrong = h.cx.signal(0_u32);
  let shake = h.cx.sequence(
    0.0_f32,
    move || wrong.get(),
    [Step::to(-10.0, LINEAR), Step::to(5.0, LINEAR)],
  );
  let loading = h.cx.signal(true);
  let pulse = h.cx.sequence_loop(
    1.0_f32,
    move || loading.get(),
    [Step::to(0.0, LINEAR), Step::to(0.5, LINEAR)],
  );
  h.runtime.flush();
  wrong.set(1);
  h.runtime.flush();
  let start = Instant::now();
  tick(start, 0);
  tick(start, 50);
  shake.jump();
  pulse.jump();
  h.runtime.flush();
  assert_eq!(shake.value().get(), 5.0);
  assert!(!shake.running().get());
  assert_eq!(
    pulse.value().get(),
    0.5,
    "the loop lands on its round's end"
  );
  assert!(pulse.running().get(), "and plays on");
  // A new play counts from the clock's last tick, at 50 ms.
  tick(start, 60);
  tick(start, 110);
  assert!(
    (pulse.value().get() - 0.2).abs() < 0.01,
    "{}",
    pulse.value().get()
  );
  loading.set(false);
  h.runtime.flush();
}

#[test]
fn a_jump_after_the_owner_is_gone_does_nothing() {
  let h = Harness::new();
  let cx = h.cx.child();
  let x = cx.animation(|| 1.0_f32, LINEAR);
  let start_nodes = h.runtime.node_count();
  cx.owner().dispose();
  x.jump();
  h.runtime.flush();
  assert!(h.runtime.node_count() < start_nodes);
}

#[test]
fn a_panicking_steps_closure_in_a_jump_is_logged_and_the_rest_runs() {
  let h = Harness::new();
  let calls = h.cx.signal(0_u32);
  let shake = h.cx.sequence_now(0.0_f32, move || -> Vec<Step<f32>> {
    if calls.get_untracked() > 0 {
      panic!("no steps today");
    }
    calls.set(1);
    vec![Step::to(4.0, LINEAR)]
  });
  let other = h.cx.animation(|| 2.0_f32, LINEAR);
  h.runtime.flush();
  let logs = capture_logs(|| {
    shake.jump();
    h.runtime.flush();
  });
  assert!(logs.contains("no steps today"), "{logs}");
  assert!(logs.contains("cx.sequence_now at"), "{logs}");
  assert!(!shake.running().get());
  other.jump();
  h.runtime.flush();
  assert_eq!(other.value().get(), 2.0, "the shell runs on");
}

#[test]
fn a_target_that_comes_back_before_the_value_moved_wakes_nothing() {
  let h = Harness::new();
  let target = h.cx.signal(0.0_f32);
  let x = h.cx.animation(move || target.get(), LINEAR);
  h.runtime.flush();
  target.set(1.0);
  h.runtime.flush();
  target.set(0.0);
  h.runtime.flush();
  assert!(!x.running().get(), "the value is already there");
  assert!(!animating(), "cancel_play stops the clock immediately");
  assert!(!advance_animations(Instant::now()));
}

#[test]
fn a_sequence_stop_drops_its_step_immediately() {
  let h = Harness::new();
  let trigger = h.cx.signal(0_u32);
  let seq = h.cx.sequence(
    0.0_f32,
    move || {
      let n = trigger.get();
      assert_ne!(n, 2, "trigger failure");
      n
    },
    [Step::to(10.0, LINEAR)],
  );
  h.runtime.flush();
  trigger.set(1);
  h.runtime.flush();
  assert!(animating());

  // Jumping stops the sequence immediately without waiting for a tick.
  seq.jump();
  h.runtime.flush();
  assert!(!seq.running().get());
  assert!(!animating());

  // A panicking trigger also drops the running play immediately.
  trigger.set(3);
  h.runtime.flush();
  assert!(animating());
  let logs = capture_logs(|| {
    trigger.set(2);
    h.runtime.flush();
  });
  assert!(logs.contains("trigger failure"), "{logs}");
  assert!(!seq.running().get());
  assert!(!animating());
}
