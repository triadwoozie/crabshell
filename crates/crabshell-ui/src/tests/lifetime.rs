//! A panel's `visible` and `exit`: whether it wants a surface, and its
//! keys and clicks while it moves out.

use std::time::Duration;

use super::{Harness, capture_logs};
use crate::{KeyboardFocus, Output, PanelWindow, Region, Text, Window, fire_timers, next_timer};

fn panel() -> PanelWindow {
  PanelWindow::new(&Output::new("DP-1"))
    .height(30)
    .keyboard_focus(KeyboardFocus::OnDemand)
    .child(Text::new("toast"))
}

#[test]
fn a_panel_without_visible_always_wants_a_surface() {
  let mut h = Harness::new();
  let window = h.window(panel(), 400.0, 30.0);
  assert!(window.wants_surface());
  assert_eq!(window.surface().mask, None);
}

#[test]
fn a_hidden_panel_wants_no_surface_and_takes_nothing() {
  let mut h = Harness::new();
  let visible = h.cx.signal(false);
  let window = h.window(panel().visible(move || visible.get()), 400.0, 30.0);
  assert!(!window.wants_surface());
  assert_eq!(window.surface().keyboard_focus, KeyboardFocus::None);
  assert_eq!(window.surface().mask, Some(Region::empty()));
  visible.set(true);
  h.frame(&window);
  assert!(window.wants_surface());
  assert!(window.take_surface_changed());
  assert_eq!(window.surface().keyboard_focus, KeyboardFocus::OnDemand);
  assert_eq!(window.surface().mask, None);
  visible.set(false);
  h.frame(&window);
  assert!(!window.wants_surface(), "no exit hides it at once");
  assert_eq!(next_timer(), None);
}

#[test]
fn an_exit_keeps_the_surface_until_it_ends_and_frees_its_timer() {
  let mut h = Harness::new();
  let visible = h.cx.signal(true);
  let exit = h.cx.signal(Duration::from_millis(300));
  let window = h.window(
    panel()
      .visible(move || visible.get())
      .exit(move || exit.get()),
    400.0,
    30.0,
  );
  let nodes = h.runtime.node_count();
  visible.set(false);
  h.frame(&window);
  assert!(window.wants_surface(), "moving out");
  assert_eq!(window.surface().keyboard_focus, KeyboardFocus::None);
  assert_eq!(window.surface().mask, Some(Region::empty()));
  fire_timers(next_timer().expect("the exit is armed"));
  h.frame(&window);
  assert!(!window.wants_surface());
  assert_eq!(next_timer(), None, "nothing is left to wake");
  assert_eq!(h.runtime.node_count(), nodes, "the wait is freed");

  // Shown again while moving out, it stays.
  visible.set(true);
  h.frame(&window);
  visible.set(false);
  h.frame(&window);
  let due = next_timer().expect("armed");
  visible.set(true);
  h.frame(&window);
  assert_eq!(next_timer(), None, "showing again stops the wait");
  fire_timers(due);
  h.frame(&window);
  assert!(window.wants_surface());
  assert_eq!(window.surface().keyboard_focus, KeyboardFocus::OnDemand);
  // The next close, with no exit, hides it at once.
  exit.set(Duration::ZERO);
  visible.set(false);
  h.frame(&window);
  assert!(!window.wants_surface());
}

#[test]
fn a_panicking_visible_or_exit_is_logged_with_its_path_and_the_panel_shows() {
  let mut h = Harness::new();
  let visible = h.cx.signal(true);
  let logs = capture_logs(|| {
    let window: Window = h.window(
      panel().visible(|| -> bool { panic!("visible failure") }),
      400.0,
      30.0,
    );
    assert!(window.wants_surface());
    // An exit that can't say is 0.
    let window = h.window(
      panel()
        .visible(move || visible.get())
        .exit(|| -> Duration { panic!("exit failure") }),
      400.0,
      30.0,
    );
    visible.set(false);
    h.frame(&window);
    assert!(!window.wants_surface());
  });
  for name in ["visible", "exit"] {
    assert!(
      logs.contains(&format!(
        "memo PanelWindow[DP-1].{name} panicked and is disabled"
      )),
      "{logs}"
    );
  }
}

#[test]
fn focused_follows_the_keyboard_and_turns_false_when_hidden_or_dropped() {
  let mut h = Harness::new();
  let focused = h.cx.signal(false);
  let window = h.window(panel().focused(focused), 400.0, 30.0);
  assert!(!focused.get_untracked());
  window.keyboard_enter();
  assert!(focused.get_untracked(), "the keyboard came in");
  window.keyboard_leave();
  assert!(!focused.get_untracked(), "the keyboard went elsewhere");
  // Written only on a change: a second leave leaves a value set from
  // outside alone.
  focused.set(true);
  window.keyboard_leave();
  assert!(focused.get_untracked());
  focused.set(false);
  // The platform drops a hidden panel's surface, and the compositor tells
  // no leave for it.
  window.keyboard_enter();
  window.unmapped();
  assert!(!focused.get_untracked(), "hidden, it has no keyboard");
  window.keyboard_enter();
  drop(window);
  assert!(!focused.get_untracked(), "dropped, it has no keyboard");
}

/// Every widget holds a `Node`, so a large field that few of them use goes
/// in a box.
#[test]
fn a_node_stays_small() {
  let size = size_of::<crate::tree::Node>();
  assert!(size <= 2560, "a node takes {size} bytes");
}
