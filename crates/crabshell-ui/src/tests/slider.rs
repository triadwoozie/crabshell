//! The slider: dragging, the wheel, the keys, steps, the range and how
//! the handle and fill follow the value.

use std::time::{Duration, Instant};

use crabshell_reactive::Signal;

use super::{Counter, Harness, capture_logs, pixels, rect_at, wheel};
use crate::animation::next_wake;
use crate::{
  Align, Column, Easing, Key, KeyEvent, Modifiers, Point, PointerButton, Rect, Row, Slider, Spring,
  Stack, Style, Transition, Window, advance_animations, animating, fire_timers,
};

/// The body, holding the track and the handle's layer, under the slider's
/// button and its cell.
const BODY: [usize; 5] = [0, 0, 0, 0, 0];

fn at(path: &[usize]) -> Vec<usize> {
  BODY.iter().chain(path).copied().collect()
}

/// A 200 by 40 window with `slider` at its top left.
fn window(h: &mut Harness, slider: Slider) -> Window {
  let row = Row::new().align(Align::Start).child(slider);
  h.window(h.panel().child(row), 200.0, 40.0)
}

/// A default-sized slider over 0 to 104: the handle's 16 pixels leave
/// 104 to travel, so the value is the handle's left edge.
fn pixels_slider(value: Signal<f32>) -> Slider {
  Slider::new(value).range(0.0, 104.0)
}

fn handle(window: &Window) -> Rect {
  rect_at(window, &at(&[1, 1]))
}

fn fill(window: &Window) -> Rect {
  rect_at(window, &at(&[0, 0]))
}

fn press(window: &Window, x: f32, y: f32) {
  window.pointer_motion(Point::new(x, y));
  window.pointer_button_at(PointerButton::Left, true, 0);
}

fn release(window: &Window) {
  window.pointer_button_at(PointerButton::Left, false, 100);
}

fn key(key: Key) -> KeyEvent {
  KeyEvent {
    key,
    text: None,
    modifiers: Modifiers::default(),
    repeat: false,
  }
}

#[test]
fn the_handle_and_fill_follow_the_value_and_a_bad_value_shows_at_an_end() {
  let mut h = Harness::new();
  let value = h.cx.signal(52.0);
  let window = window(&mut h, pixels_slider(value));
  // The track is 120 by 4, centered in the handle's 16.
  assert_eq!(rect_at(&window, &at(&[0])), Rect::new(0.0, 6.0, 120.0, 4.0));
  assert_eq!(handle(&window), Rect::new(52.0, 0.0, 16.0, 16.0));
  // The fill reaches the handle's middle.
  assert_eq!(fill(&window).width, 60.0);
  for (set, x) in [(500.0, 104.0), (-3.0, 0.0), (f32::NAN, 0.0)] {
    value.set(set);
    h.frame(&window);
    assert_eq!(handle(&window).x, x, "{set}");
  }
  assert!(value.get().is_nan(), "showing it writes nothing");
}

#[test]
fn a_press_moves_the_value_there_and_a_drag_follows_within_the_range() {
  let mut h = Harness::new();
  let value = h.cx.signal(0.0);
  let dragging = h.cx.signal(false);
  let window = window(&mut h, pixels_slider(value).dragging(dragging));
  // The handle's middle goes under the pointer.
  press(&window, 60.0, 8.0);
  assert_eq!(value.get(), 52.0);
  assert!(dragging.get());
  window.pointer_motion(Point::new(30.0, 30.0));
  assert_eq!(value.get(), 22.0);
  window.pointer_motion(Point::new(300.0, 8.0));
  assert_eq!(value.get(), 104.0);
  window.pointer_motion(Point::new(-50.0, 8.0));
  assert_eq!(value.get(), 0.0);
  release(&window);
  assert!(!dragging.get());
  h.frame(&window);
  assert_eq!(handle(&window).x, 0.0);
}

#[test]
fn a_step_snaps_and_only_a_change_is_written() {
  let mut h = Harness::new();
  let value = h.cx.signal(0.0);
  let writes = Counter::default();
  let w = writes.clone();
  h.cx.effect(move || {
    value.get();
    w.hit();
  });
  let window = window(&mut h, Slider::new(value).range(0.0, 100.0).step(10.0));
  assert_eq!(writes.get(), 1);
  // 47% of the way is closer to 50 than 40.
  press(&window, 8.0 + 0.47 * 104.0, 8.0);
  h.frame(&window);
  assert_eq!(value.get(), 50.0);
  assert_eq!(writes.get(), 2);
  window.pointer_motion(Point::new(8.0 + 0.52 * 104.0, 8.0));
  h.frame(&window);
  assert_eq!(writes.get(), 2, "still 50");
  release(&window);
}

#[test]
fn the_wheel_and_touchpad_move_a_step_or_a_twentieth() {
  let mut h = Harness::new();
  let stepped = h.cx.signal(50.0);
  let free = h.cx.signal(0.5);
  let row = Row::new()
    .align(Align::Start)
    .child(Slider::new(stepped).range(0.0, 100.0).step(5.0))
    .child(Slider::new(free));
  let window = h.window(h.panel().child(row), 300.0, 40.0);
  window.pointer_motion(Point::new(60.0, 8.0));
  // A notch up moves it up a step, and down moves it back.
  window.pointer_scroll(wheel(-120));
  assert_eq!(stepped.get(), 55.0);
  window.pointer_scroll(wheel(120));
  assert_eq!(stepped.get(), 50.0);
  // A touchpad's pixels add up to steps, 15 a step.
  window.pointer_scroll(pixels(-10.0));
  assert_eq!(stepped.get(), 50.0);
  window.pointer_scroll(pixels(-10.0));
  assert_eq!(stepped.get(), 55.0);
  window.pointer_motion(Point::new(180.0, 8.0));
  window.pointer_scroll(wheel(-120));
  assert!((free.get() - 0.55).abs() < 1e-6, "{}", free.get());
  window.pointer_scroll(pixels(-7.5));
  assert!((free.get() - 0.575).abs() < 1e-6, "{}", free.get());
}

#[test]
fn the_arrow_keys_move_it_while_it_has_the_focus() {
  let mut h = Harness::new();
  let value = h.cx.signal(1.0);
  let window = window(&mut h, Slider::new(value).range(0.0, 3.0).step(1.0));
  window.keyboard_enter();
  window.key(&key(Key::Tab));
  window.key(&key(Key::Right));
  assert_eq!(value.get(), 2.0);
  window.key(&key(Key::Up));
  window.key(&key(Key::Up));
  assert_eq!(value.get(), 3.0, "kept to the range");
  window.key(&key(Key::Left));
  window.key(&key(Key::Down));
  assert_eq!(value.get(), 1.0);
}

#[test]
fn a_vertical_slider_runs_from_the_bottom_up() {
  let mut h = Harness::new();
  let value = h.cx.signal(26.0);
  let vertical = h.cx.signal(false);
  let slider = pixels_slider(value).vertical(move || vertical.get());
  let row = Row::new().align(Align::Start).child(slider);
  let window = h.window(h.panel().child(row), 200.0, 200.0);
  vertical.set(true);
  h.frame(&window);
  assert_eq!(rect_at(&window, &at(&[0])).height, 120.0);
  assert_eq!(handle(&window), Rect::new(0.0, 78.0, 16.0, 16.0));
  press(&window, 8.0, 112.0);
  assert_eq!(value.get(), 0.0);
  window.pointer_motion(Point::new(8.0, 8.0));
  assert_eq!(value.get(), 104.0);
  release(&window);
}

#[test]
fn only_the_shown_body_is_built_and_turning_frees_the_other() {
  let mut h = Harness::new();
  let value = h.cx.signal(26.0);
  let vertical = h.cx.signal(false);
  let styled = Counter::default();
  let counted = styled.clone();
  let slider = pixels_slider(value)
    .vertical(move || vertical.get())
    .fill_style(move || {
      counted.hit();
      Style::new()
    });
  let window = window(&mut h, slider);
  assert_eq!(styled.get(), 1, "one body reads the fill's style");
  let nodes = h.runtime.node_count();
  for turned in [true, false] {
    vertical.set(turned);
    h.frame(&window);
    assert_eq!(h.runtime.node_count(), nodes, "the other body is freed");
  }
  assert_eq!(styled.get(), 3);
}

#[test]
fn a_disabled_slider_moves_for_nothing() {
  let mut h = Harness::new();
  let value = h.cx.signal(0.0);
  let window = window(&mut h, pixels_slider(value).enabled(false));
  press(&window, 60.0, 8.0);
  window.pointer_scroll(wheel(-120));
  release(&window);
  assert_eq!(value.get(), 0.0);
}

#[test]
fn a_panicking_range_is_logged_with_its_path_and_the_window_runs_on() {
  let mut h = Harness::new();
  let value = h.cx.signal(0.0);
  let broken = Slider::new(value).range(|| -> f32 { panic!("range failure") }, 1.0);
  let other = h.cx.signal(0.0);
  let logs = capture_logs(|| {
    let row = Row::new()
      .align(Align::Start)
      .child(broken)
      .child(pixels_slider(other));
    let window = h.window(h.panel().child(row), 300.0, 40.0);
    press(&window, 60.0, 8.0);
    release(&window);
    press(&window, 180.0, 8.0);
    release(&window);
    h.frame(&window);
  });
  assert!(logs.contains("PanelWindow[DP-1]/Row/Slider[0]"), "{logs}");
  assert!(logs.contains("range failure"), "{logs}");
  assert_eq!(other.get(), 52.0, "the other slider still works");
}

#[test]
fn dropping_a_slider_frees_everything_it_made() {
  let mut h = Harness::new();
  let before = h.runtime.node_count();
  let value = h.cx.signal(0.0);
  let vertical = h.cx.signal(false);
  let window = window(
    &mut h,
    pixels_slider(value)
      .step(4.0)
      .vertical(move || vertical.get())
      .transition(Transition::new(100)),
  );
  press(&window, 60.0, 8.0);
  window.pointer_scroll(wheel(-120));
  vertical.set(true);
  h.frame(&window);
  drop(window);
  // The two signals the test made outlive the window.
  assert_eq!(h.runtime.node_count(), before + 2);
}

#[test]
fn a_slider_removed_mid_drag_writes_dragging_false() {
  let mut h = Harness::new();
  let value = h.cx.signal(0.0);
  let dragging = h.cx.signal(false);
  let shown = h.cx.signal(true);
  let writes = Counter::default();
  let w = writes.clone();
  h.cx.effect(move || {
    dragging.get();
    w.hit();
  });
  let row = Row::new().align(Align::Start).children_keyed(
    move || if shown.get() { vec![()] } else { Vec::new() },
    |_| (),
    move |_, _| pixels_slider(value).dragging(dragging),
  );
  let window = h.window(h.panel().child(row), 200.0, 40.0);
  press(&window, 60.0, 8.0);
  h.frame(&window);
  assert!(dragging.get());
  shown.set(false);
  h.frame(&window);
  assert!(!dragging.get(), "it went while held");
  assert_eq!(writes.get(), 3);
  // A slider that goes while not held writes nothing.
  shown.set(true);
  h.frame(&window);
  shown.set(false);
  h.frame(&window);
  assert_eq!(writes.get(), 3);
}

#[test]
fn a_step_can_be_bound() {
  let mut h = Harness::new();
  let value = h.cx.signal(0.0);
  let step = h.cx.signal(10.0);
  let window = window(
    &mut h,
    Slider::new(value)
      .range(0.0, 100.0)
      .step(move || step.get()),
  );
  press(&window, 8.0 + 0.47 * 104.0, 8.0);
  assert_eq!(value.get(), 50.0);
  step.set(25.0);
  h.frame(&window);
  window.pointer_motion(Point::new(8.0 + 0.62 * 104.0, 8.0));
  assert_eq!(value.get(), 50.0, "62 is nearer 50 than 75");
  window.pointer_motion(Point::new(8.0 + 0.64 * 104.0, 8.0));
  assert_eq!(value.get(), 75.0);
  release(&window);
}

#[test]
fn a_limit_caps_a_drag_the_wheel_and_the_keys_and_the_track_keeps_the_range() {
  let mut h = Harness::new();
  let value = h.cx.signal(0.0);
  let limit = h.cx.signal(Some(50.0));
  let window = window(
    &mut h,
    pixels_slider(value).step(1.0).limit(move || limit.get()),
  );
  press(&window, 60.0, 8.0);
  assert_eq!(value.get(), 50.0, "52 is past the cap");
  window.pointer_motion(Point::new(300.0, 8.0));
  assert_eq!(value.get(), 50.0);
  h.frame(&window);
  assert_eq!(handle(&window).x, 50.0, "drawn along the whole range");
  window.pointer_scroll(wheel(-120));
  assert_eq!(value.get(), 50.0);
  window.pointer_motion(Point::new(30.0, 8.0));
  assert_eq!(value.get(), 22.0);
  release(&window);
  window.keyboard_enter();
  window.key(&key(Key::Tab));
  // A cap lowered under the value moves nothing until the value moves.
  limit.set(Some(10.0));
  h.frame(&window);
  assert_eq!(value.get(), 22.0);
  window.key(&key(Key::Right));
  assert_eq!(value.get(), 10.0, "a move lands at or under the cap");
  // None, NaN or a cap past the end is the end.
  for cap in [None, Some(f32::NAN), Some(500.0)] {
    limit.set(cap);
    h.frame(&window);
    press(&window, 119.0, 8.0);
    assert_eq!(value.get(), 104.0, "{cap:?}");
    release(&window);
    value.set(0.0);
  }
}

#[test]
fn a_value_set_from_outside_past_the_limit_shows_where_it_is() {
  let mut h = Harness::new();
  let value = h.cx.signal(80.0);
  let window = window(&mut h, pixels_slider(value).limit(Some(50.0)));
  assert_eq!(handle(&window).x, 80.0);
  assert_eq!(value.get(), 80.0, "showing it writes nothing");
}

#[test]
fn a_wheel_step_moves_the_wheel_and_keys_while_a_drag_keeps_the_step() {
  let mut h = Harness::new();
  let value = h.cx.signal(50.0);
  let window = window(
    &mut h,
    Slider::new(value)
      .range(0.0, 100.0)
      .step(1.0)
      .wheel_step(5.0),
  );
  window.pointer_motion(Point::new(60.0, 8.0));
  window.pointer_scroll(wheel(-120));
  assert_eq!(value.get(), 55.0);
  // A touchpad adds up to whole wheel steps.
  window.pointer_scroll(pixels(-10.0));
  assert_eq!(value.get(), 55.0);
  window.pointer_scroll(pixels(-10.0));
  assert_eq!(value.get(), 60.0);
  window.keyboard_enter();
  window.key(&key(Key::Tab));
  window.key(&key(Key::Left));
  assert_eq!(value.get(), 55.0);
  press(&window, 8.0 + 0.473 * 104.0, 8.0);
  assert_eq!(value.get(), 47.0, "a drag snaps to the step");
  release(&window);
  // A wheel step that isn't a number above 0 falls back to the step.
  let bad = h.cx.signal(5.0);
  let window = self::window(
    &mut h,
    Slider::new(bad).range(0.0, 10.0).step(1.0).wheel_step(-2.0),
  );
  window.pointer_motion(Point::new(60.0, 8.0));
  window.pointer_scroll(wheel(-120));
  assert_eq!(bad.get(), 6.0);
}

#[test]
fn a_wheel_step_with_a_step_moves_whole_steps_and_at_least_one() {
  let mut h = Harness::new();
  let (small, between) = (h.cx.signal(0.0), h.cx.signal(0.0));
  let row = Row::new()
    .align(Align::Start)
    .child(
      Slider::new(small)
        .range(0.0, 100.0)
        .step(10.0)
        .wheel_step(4.0),
    )
    .child(
      Slider::new(between)
        .range(0.0, 100.0)
        .step(10.0)
        .wheel_step(25.0),
    );
  let window = h.window(h.panel().child(row), 300.0, 40.0);
  window.pointer_motion(Point::new(60.0, 8.0));
  window.pointer_scroll(wheel(-120));
  assert_eq!(small.get(), 10.0, "under half a step still moves one");
  window.pointer_scroll(wheel(-120));
  assert_eq!(small.get(), 20.0);
  window.pointer_motion(Point::new(180.0, 8.0));
  window.pointer_scroll(wheel(-120));
  assert_eq!(between.get(), 30.0, "two and a half steps round to three");
  window.pointer_scroll(wheel(120));
  assert_eq!(between.get(), 0.0);
}

#[test]
fn a_plain_number_is_a_limit() {
  let mut h = Harness::new();
  let value = h.cx.signal(0.0);
  let window = window(&mut h, pixels_slider(value).limit(50.0));
  press(&window, 119.0, 8.0);
  release(&window);
  assert_eq!(value.get(), 50.0);
}

#[test]
fn a_limit_between_steps_stops_at_the_step_under_it() {
  let mut h = Harness::new();
  let value = h.cx.signal(0.0);
  let window = window(&mut h, pixels_slider(value).step(5.0).limit(47.0));
  press(&window, 119.0, 8.0);
  release(&window);
  assert_eq!(value.get(), 45.0);
}

#[test]
fn a_panicking_limit_or_wheel_step_is_logged_with_its_path_and_the_window_runs_on() {
  let mut h = Harness::new();
  let (capped, stepped, other) = (h.cx.signal(0.0), h.cx.signal(0.0), h.cx.signal(0.0));
  let logs = capture_logs(|| {
    let row = Row::new()
      .align(Align::Start)
      .child(pixels_slider(capped).limit(|| -> Option<f32> { panic!("limit failure") }))
      .child(pixels_slider(stepped).wheel_step(|| -> f32 { panic!("wheel step failure") }))
      .child(pixels_slider(other));
    let window = h.window(h.panel().child(row), 400.0, 40.0);
    press(&window, 119.0, 8.0);
    release(&window);
    window.pointer_motion(Point::new(130.0, 8.0));
    window.pointer_scroll(wheel(-120));
    press(&window, 300.0, 8.0);
    release(&window);
    h.frame(&window);
  });
  assert!(logs.contains("PanelWindow[DP-1]/Row/Slider[0]"), "{logs}");
  assert!(logs.contains("limit failure"), "{logs}");
  assert!(logs.contains("PanelWindow[DP-1]/Row/Slider[1]"), "{logs}");
  assert!(logs.contains("wheel step failure"), "{logs}");
  assert_eq!(capped.get(), 104.0, "a broken limit is the end");
  assert!(
    (stepped.get() - 5.2).abs() < 1e-4,
    "a twentieth: {}",
    stepped.get()
  );
  assert_eq!(other.get(), 52.0, "the other slider still works");
}

/// The rectangle of the first widget built inside the part layer at
/// `layer`, a path from the body.
fn part(window: &Window, layer: &[usize]) -> Rect {
  let mut path = at(layer);
  path.extend([0]);
  rect_at(window, &path)
}

#[test]
fn parts_lie_over_the_track_the_fill_and_the_handle_of_the_shown_body() {
  let mut h = Harness::new();
  let value = h.cx.signal(52.0);
  let vertical = h.cx.signal(false);
  let builds = Counter::default();
  let counted = builds.clone();
  let slider = pixels_slider(value)
    .vertical(move || vertical.get())
    .track(move |_| {
      counted.hit();
      Stack::new()
    })
    .fill(|_| Stack::new())
    .handle(|_| Stack::new().style(Style::new().width(4.0).height(4.0)));
  let row = Row::new().align(Align::Start).child(slider);
  let window = h.window(h.panel().child(row), 200.0, 200.0);
  // The track's layer goes before the fill and the rest, so the fill is
  // the second child; the others are the fill's and the handle's only
  // children.
  let fill = |window: &Window| rect_at(window, &at(&[0, 1]));
  assert_eq!(part(&window, &[0, 0]), rect_at(&window, &at(&[0])));
  assert_eq!(part(&window, &[0, 1, 0]), fill(&window));
  assert_eq!(rect_at(&window, &at(&[1, 1, 0, 0])).width, 4.0);
  assert_eq!(builds.get(), 1, "only the shown body builds its parts");
  // A part doesn't size what it lies over.
  value.set(0.0);
  h.frame(&window);
  assert_eq!(fill(&window).width, 8.0);
  assert_eq!(part(&window, &[0, 1, 0]).width, 8.0);

  vertical.set(true);
  h.frame(&window);
  assert_eq!(builds.get(), 2, "turned, the other body builds its own");
  vertical.set(false);
  h.frame(&window);
  assert_eq!(builds.get(), 3);
}

#[test]
fn a_panicking_part_is_logged_with_its_path_and_the_slider_still_moves() {
  let mut h = Harness::new();
  let value = h.cx.signal(0.0);
  let logs = capture_logs(|| {
    let slider = pixels_slider(value).handle(|_| -> Stack { panic!("knob failure") });
    let window = window(&mut h, slider);
    press(&window, 60.0, 8.0);
    release(&window);
  });
  assert!(
    logs.contains("PanelWindow[DP-1]/Row/Slider[0]/") && logs.contains("knob failure"),
    "{logs}"
  );
  assert_eq!(value.get(), 52.0);
}

#[test]
fn a_growing_slider_takes_its_rows_free_space_and_the_track_follows() {
  let mut h = Harness::new();
  let value = h.cx.signal(1.0);
  let row = Row::new()
    .align(Align::Start)
    .child(Slider::new(value).style(Style::new().grow(1.0)))
    .child(Stack::new().style(Style::new().width(40.0).height(16.0)));
  let window = h.window(h.panel().child(row), 200.0, 40.0);
  assert_eq!(rect_at(&window, &[0, 0]), Rect::new(0.0, 0.0, 160.0, 16.0));
  assert_eq!(rect_at(&window, &at(&[0])), Rect::new(0.0, 6.0, 160.0, 4.0));
  assert_eq!(handle(&window).x, 144.0);
  press(&window, 80.0, 8.0);
  assert_eq!(value.get(), 0.5);
  release(&window);
}

#[test]
fn a_growing_vertical_slider_takes_its_columns_free_space() {
  let mut h = Harness::new();
  let value = h.cx.signal(0.0);
  let column = Column::new()
    .align(Align::Start)
    .child(
      Slider::new(value)
        .vertical(true)
        .style(Style::new().width(6.0).grow(1.0)),
    )
    .child(Stack::new().style(Style::new().width(16.0).height(40.0)));
  let window = h.window(h.panel().child(column), 40.0, 200.0);
  assert_eq!(rect_at(&window, &[0, 0]), Rect::new(0.0, 0.0, 16.0, 160.0));
  // The vertical body shows alone, so its track is the first body's.
  assert_eq!(rect_at(&window, &at(&[0])), Rect::new(5.0, 0.0, 6.0, 160.0));
  assert_eq!(rect_at(&window, &at(&[1, 1])).y, 144.0);
}

#[test]
fn a_set_width_sizes_the_slider_and_its_track() {
  let mut h = Harness::new();
  let value = h.cx.signal(1.0);
  let window = window(&mut h, Slider::new(value).style(Style::new().width(180.0)));
  assert_eq!(rect_at(&window, &[0, 0]).width, 180.0);
  assert_eq!(rect_at(&window, &at(&[0])), Rect::new(0.0, 6.0, 180.0, 4.0));
  assert_eq!(handle(&window).x, 164.0);
}

#[test]
fn a_slider_in_a_narrow_row_shrinks_with_its_track() {
  let mut h = Harness::new();
  let value = h.cx.signal(1.0);
  let row = Row::new()
    .align(Align::Start)
    .child(Slider::new(value))
    .child(Stack::new().style(Style::new().width(40.0).height(16.0).shrink(0.0)));
  let window = h.window(h.panel().child(row), 100.0, 40.0);
  assert_eq!(rect_at(&window, &[0, 0]).width, 60.0);
  assert_eq!(rect_at(&window, &at(&[0])).width, 60.0);
  assert_eq!(handle(&window).x, 44.0);
}

#[test]
fn a_panicking_style_or_vertical_is_logged_with_its_path_and_the_window_runs_on() {
  let mut h = Harness::new();
  let (a, b, other) = (h.cx.signal(0.0), h.cx.signal(0.0), h.cx.signal(0.0));
  let logs = capture_logs(|| {
    let row = Row::new()
      .align(Align::Start)
      .child(Slider::new(a).style(|| -> Style { panic!("style failure") }))
      .child(Slider::new(b).vertical(|| -> bool { panic!("vertical failure") }))
      .child(pixels_slider(other));
    let window = h.window(h.panel().child(row), 400.0, 140.0);
    h.frame(&window);
    let handle = rect_at(&window, &[0, 1, 0, 0, 0, 1, 1]);
    assert_eq!(handle.width, 16.0, "one that can't say lies flat");
    let last = rect_at(&window, &[0, 2]);
    press(&window, last.x + 60.0, last.y + 8.0);
    release(&window);
  });
  assert!(
    logs.contains("PanelWindow[DP-1]/Row/Slider[0].style") && logs.contains("style failure"),
    "{logs}"
  );
  assert!(
    logs.contains("PanelWindow[DP-1]/Row/Slider[1]") && logs.contains("vertical failure"),
    "{logs}"
  );
  assert_eq!(other.get(), 52.0, "the other slider still works");
}

fn tick(start: Instant, ms: u64) -> bool {
  let at = start + Duration::from_millis(ms);
  fire_timers(at);
  advance_animations(at)
}

#[test]
fn a_transition_glides_a_value_set_from_outside_and_a_held_slider_follows_at_once() {
  let mut h = Harness::new();
  let value = h.cx.signal(0.0);
  let glide = Transition::new(100).easing(Easing::Linear);
  let window = window(&mut h, pixels_slider(value).transition(glide));
  value.set(52.0);
  h.frame(&window);
  assert_eq!(handle(&window).x, 0.0, "it doesn't jump");
  let start = Instant::now();
  tick(start, 0);
  tick(start, 50);
  h.frame(&window);
  let x = handle(&window).x;
  assert!(x > 0.0 && x < 52.0, "it glides: {x}");
  assert_eq!(fill(&window).width, x + 8.0, "and the fill with it");
  tick(start, 100);
  h.frame(&window);
  assert_eq!(handle(&window).x, 52.0);

  // Held, the handle stays under the pointer.
  press(&window, 30.0, 8.0);
  h.frame(&window);
  assert_eq!(value.get(), 22.0);
  assert_eq!(handle(&window).x, 22.0);
  window.pointer_motion(Point::new(90.0, 8.0));
  h.frame(&window);
  assert_eq!(handle(&window).x, 82.0);
  release(&window);

  // Let go, the wheel glides again.
  window.pointer_scroll(wheel(120));
  h.frame(&window);
  assert!(value.get() < 82.0);
  assert_eq!(handle(&window).x, 82.0, "the wheel glides");
}

#[test]
fn a_springing_slider_stops_waking_the_loop_the_frame_it_settles() {
  let mut h = Harness::new();
  let value = h.cx.signal(0.0);
  let spring = Transition::spring(Spring::new(300.0, 0.8));
  let window = window(&mut h, pixels_slider(value).transition(spring));
  value.set(104.0);
  h.frame(&window);
  let start = Instant::now();
  let mut between = false;
  for frame in 0..200_u64 {
    let still = tick(start, frame * 16);
    h.frame(&window);
    let x = handle(&window).x;
    between |= x > 0.0 && x < 104.0;
    if !still {
      assert!(between, "it moved through the middle");
      assert_eq!(x, 104.0, "it lands");
      assert!(!animating(), "and the clock stops that frame");
      assert_eq!(next_wake(), None, "with nothing asleep");
      assert!(frame > 10, "it took a while: {frame}");
      return;
    }
  }
  panic!("it never settled");
}

#[test]
fn a_panicking_transition_is_logged_with_its_path_and_the_value_jumps() {
  let mut h = Harness::new();
  let value = h.cx.signal(0.0);
  let broken = pixels_slider(value).transition(|| -> Transition { panic!("transition failure") });
  let logs = capture_logs(|| {
    let window = window(&mut h, broken);
    value.set(52.0);
    h.frame(&window);
    assert_eq!(handle(&window).x, 52.0);
    press(&window, 30.0, 8.0);
    assert_eq!(value.get(), 22.0, "it still moves");
  });
  assert!(logs.contains("PanelWindow[DP-1]/Row/Slider[0]"), "{logs}");
  assert!(logs.contains("transition failure"), "{logs}");
}
