//! `child_when`: a child built in its own context only while a condition
//! holds, as Qt's `Loader { active }`.

use std::rc::Rc;
use std::time::Duration;

use super::{Counter, Harness, capture_logs, node_at};
use crate::{Content, Row, Text, Window, next_timer};

/// The texts the window's row shows.
fn texts(window: &Window) -> Vec<String> {
  let view = window.view();
  node_at(view.root(), &[0])
    .children()
    .filter_map(|child| match child.content() {
      Content::Text(text) => Some(text.content().to_owned()),
      _ => None,
    })
    .collect()
}

#[test]
fn the_child_is_built_while_active_and_freed_with_its_timers_when_not() {
  let mut h = Harness::new();
  let active = h.cx.signal(false);
  let builds = Counter::default();
  let counted = builds.clone();
  let row = Row::new()
    .child(Text::new("before"))
    .child_when(
      move || active.get(),
      move |cx| {
        counted.hit();
        let ticks = cx.signal(0);
        cx.interval(Duration::from_secs(60), move || ticks.update(|n| *n += 1));
        Text::new(move || format!("ticks {}", ticks.get()))
      },
    )
    .child(Text::new("after"));
  let window = h.window(h.panel().child(row), 400.0, 30.0);
  let empty = h.runtime.node_count();
  assert_eq!(texts(&window), ["before", "after"]);
  assert_eq!(builds.get(), 0, "nothing is built while inactive");
  assert_eq!(next_timer(), None);

  active.set(true);
  h.frame(&window);
  assert_eq!(texts(&window), ["before", "ticks 0", "after"]);
  assert!(h.runtime.node_count() > empty);
  assert!(next_timer().is_some(), "the interval runs while shown");

  active.set(false);
  h.frame(&window);
  assert_eq!(texts(&window), ["before", "after"]);
  assert_eq!(h.runtime.node_count(), empty, "everything it made is freed");
  assert_eq!(next_timer(), None, "and nothing is left to wake");

  active.set(true);
  h.frame(&window);
  assert_eq!(builds.get(), 2, "built afresh");
  assert_eq!(texts(&window), ["before", "ticks 0", "after"]);
}

#[test]
fn a_plain_value_builds_once_and_an_exit_keeps_it_while_it_leaves() {
  let mut h = Harness::new();
  let active = h.cx.signal(true);
  let row = Row::new()
    .child_when(true, |_| Text::new("always"))
    .child_when(move || active.get(), |_| Text::new("leaving"))
    .exit(Duration::from_millis(200));
  let window = h.window(h.panel().child(row), 400.0, 30.0);
  assert_eq!(texts(&window), ["always", "leaving"]);
  active.set(false);
  h.frame(&window);
  assert_eq!(
    texts(&window),
    ["always", "leaving"],
    "it stays for its exit"
  );
}

#[test]
fn a_child_always_shown_is_built_once_and_costs_only_its_own_nodes() {
  let mut h = Harness::new();
  let before = h.runtime.node_count();
  let nested = Row::new().child(Row::new().child(Text::new("in")));
  let nested = h.window(h.panel().child(nested), 400.0, 30.0);
  let plain = h.runtime.node_count() - before;

  let (read, builds) = (h.cx.signal(0), Counter::default());
  let (counted, held) = (builds.clone(), Rc::new(()));
  let kept = Rc::downgrade(&held);
  let before = h.runtime.node_count();
  let row = Row::new().child_when(true, move |_| {
    counted.hit();
    read.get();
    let _ = &held;
    Row::new().child(Text::new("in"))
  });
  let window = h.window(h.panel().child(row), 400.0, 30.0);
  assert_eq!(
    h.runtime.node_count() - before,
    plain + 1,
    "only the effect that builds it is more"
  );
  read.set(1);
  h.frame(&window);
  assert_eq!(builds.get(), 1, "what the view reads isn't tracked");
  assert!(kept.upgrade().is_some(), "what the view holds stays");
  drop((window, nested));
  assert!(kept.upgrade().is_none(), "until its container goes");
  assert_eq!(h.runtime.node_count(), before - plain);
}

#[test]
fn a_panicking_view_or_condition_is_logged_with_its_path_and_the_window_runs_on() {
  let mut h = Harness::new();
  let active = h.cx.signal(false);
  let shown = h.cx.signal(false);
  let mut window = None;
  let logs = capture_logs(|| {
    let row = Row::new()
      .child_when(true, |_| -> Text { panic!("constant failure") })
      .child_when(move || active.get(), |_| -> Text { panic!("view failure") })
      .child_when(
        move || {
          assert!(!shown.get(), "condition failure");
          false
        },
        |_| Text::new("never"),
      )
      .child_when(true, |_| Text::new("fine"));
    let built = h.window(h.panel().child(row), 400.0, 30.0);
    active.set(true);
    shown.set(true);
    h.frame(&built);
    window = Some(built);
  });
  let window = window.expect("the window was built");
  let line = |needle: &str| {
    logs
      .lines()
      .find(|line| line.contains(needle))
      .unwrap_or_default()
  };
  assert!(
    line("constant failure").contains("PanelWindow[DP-1]/Row.children: building an item"),
    "{logs}"
  );
  assert!(
    line("view failure").contains("PanelWindow[DP-1]/Row.children"),
    "{logs}"
  );
  assert!(
    line("condition failure").contains("PanelWindow[DP-1]/Row.children"),
    "{logs}"
  );
  assert_eq!(texts(&window), ["fine"]);
}
