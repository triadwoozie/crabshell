//! Tests for SwipeView, PathView, and TableView (with TableColumn).

use std::time::{Duration, Instant};

use super::{Counter, Harness, capture_logs, node_at, wheel};
use crate::{
  Align, Button, Color, Easing, Path, PathView, Point, PointerButton, Style, SwipeView,
  TableColumn, TableView, Text, Transition, advance_animations, animating,
};

#[test]
fn swipe_view_swipes_by_signal_drag_and_wheel_and_sleeps_when_settled() {
  let mut h = Harness::new();
  let start_nodes = h.runtime.node_count();
  let page = h.cx.signal(0_usize);
  let inner_clicks = Counter::default();
  let clicked = inner_clicks.clone();

  let swipe = SwipeView::new()
    .current(page)
    .transition(Transition::new(100).easing(Easing::Linear))
    .style(Style::new().width(200.0).height(100.0))
    .page(
      Button::new(Text::new("page 0"))
        .style(Style::new().width(60.0).height(30.0))
        .on_click(move |_| clicked.hit()),
    )
    .page(Text::new("page 1"))
    .page(Text::new("page 2"));

  let window = h.window(h.panel().child(swipe), 200.0, 100.0);
  // First layout populates outer size; flush + layout settles page sizes.
  h.frame(&window);
  assert!(!animating(), "idle after initial layout");

  // Buttons inside pages remain clickable.
  window.pointer_motion(Point::new(10.0, 10.0));
  window.pointer_button(PointerButton::Left, true);
  window.pointer_button(PointerButton::Left, false);
  assert_eq!(inner_clicks.get(), 1);

  // Dragging left across the page advances to page 1.
  window.pointer_motion(Point::new(180.0, 80.0));
  window.pointer_button(PointerButton::Left, true);
  window.pointer_motion(Point::new(80.0, 80.0));
  h.frame(&window);
  window.pointer_button(PointerButton::Left, false);
  h.frame(&window);
  assert_eq!(page.get(), 1);

  let t0 = Instant::now();
  assert!(advance_animations(t0));
  assert!(!advance_animations(t0 + Duration::from_millis(120)));
  h.frame(&window);
  assert!(!animating(), "sleeps once slide finishes");

  // Wheel notch down advances to page 2.
  window.pointer_motion(Point::new(180.0, 80.0));
  window.pointer_scroll(wheel(120));
  h.frame(&window);
  assert_eq!(page.get(), 2);

  // Drain animation and verify owner disposal frees all reactive nodes.
  let t1 = t0 + Duration::from_millis(300);
  advance_animations(t1);
  advance_animations(t1 + Duration::from_millis(120));
  assert!(!animating());

  drop(window);
  page.try_get(); // still owned by h.cx
  let expected = start_nodes + 1; // only `page` signal remains
  assert_eq!(h.runtime.node_count(), expected);
}

#[test]
fn path_view_virtualizes_positions_along_path_and_handles_wheel() {
  let mut h = Harness::new();
  let current = h.cx.signal(0_usize);
  let built = Counter::default();
  let built_count = built.clone();
  let arc = Path::new()
    .move_to(Point::new(0.0, 50.0))
    .line_to(Point::new(200.0, 50.0));

  let pv = PathView::new(
    arc,
    || (0..100_usize).collect::<Vec<_>>(),
    |&i| i,
    move |_cx, item| {
      built_count.hit();
      Text::new(move || format!("item {}", item.get()))
    },
  )
  .current(current)
  .visible_count(5)
  .transition(Transition::new(0))
  .style(Style::new().width(200.0).height(100.0));

  let window = h.window(h.panel().child(pv), 200.0, 100.0);
  h.frame(&window);
  // Only 5 items are built out of 100.
  assert_eq!(built.get(), 5);
  assert!(!animating());

  // Focused item (0) is centered at t=0.5 -> (100, 50).
  let view = window.view();
  let layer = node_at(view.root(), &[0, 0, 0]);
  let transforms: Vec<_> = layer
    .children()
    .filter_map(|child| child.transform())
    .collect();
  assert_eq!(transforms.len(), 5);
  assert!(
    transforms
      .iter()
      .any(|t| (t.tx - 100.0).abs() < 1.0 && (t.ty - 50.0).abs() < 1.0),
    "center item sits at midpoint of path: {transforms:?}"
  );
  drop(view);

  // Scrolling down steps current forward; scrolling up wraps around from 0 -> 99.
  window.pointer_motion(Point::new(10.0, 10.0));
  window.pointer_scroll(wheel(120));
  h.frame(&window);
  assert_eq!(current.get(), 1);
  window.pointer_scroll(wheel(-240));
  h.frame(&window);
  assert_eq!(current.get(), 99);

  drop(window);
}

#[test]
fn table_view_renders_headers_virtualizes_rows_and_stripes_alternates() {
  let mut h = Harness::new();
  let start_nodes = h.runtime.node_count();
  let built_rows = Counter::default();
  let counted = built_rows.clone();

  let columns = vec![
    TableColumn::new("ID").width(40.0).align(Align::End),
    TableColumn::new("Name").grow(2.0),
    TableColumn::new("State").width(80.0).align(Align::Center),
  ];

  let alt = Style::new().background(Color::rgb(20, 20, 30));
  let table = TableView::new(
    columns,
    || {
      (0..500_usize)
        .map(|i| (i, format!("proc-{i}")))
        .collect::<Vec<_>>()
    },
    |row| row.0,
    move |_cx, row, col| {
      if col == 0 {
        counted.hit();
      }
      Text::new(move || match col {
        0 => row.get().0.to_string(),
        1 => row.get().1,
        _ => String::from("ok"),
      })
    },
  )
  .row_height(20)
  .height(100)
  .alternate_row_style(alt)
  .style(Style::new().width(300.0));

  let window = h.window(h.panel().child(table), 300.0, 140.0);
  h.frame(&window);

  // 100px viewport / 20px rows = 5 visible + buffer; far below 500 total.
  assert!(
    built_rows.get() < 20 && built_rows.get() >= 5,
    "expected virtualized row count, got {}",
    built_rows.get()
  );
  assert!(!animating());

  // Header row has 3 column boxes with matching widths (40, 180, 80).
  let view = window.view();
  let header = node_at(view.root(), &[0, 0, 0]);
  let widths: Vec<f32> = header.children().map(|c| c.rect().width).collect();
  assert_eq!(widths, vec![40.0, 180.0, 80.0]);
  drop(view);

  drop(window);
  assert_eq!(h.runtime.node_count(), start_nodes);
}

#[test]
fn path_view_panicking_path_closure_is_logged_and_contained() {
  let mut h = Harness::new();
  let pv = PathView::new(
    || -> Path { panic!("path view boom") },
    || vec![1_usize, 2],
    |&i| i,
    |_cx, item| Text::new(move || item.get().to_string()),
  )
  .style(Style::new().width(100.0).height(100.0));

  let logs = capture_logs(|| {
    let window = h.window(h.panel().child(pv), 100.0, 100.0);
    h.frame(&window);
    drop(window);
  });
  assert!(logs.contains("path view boom"), "{logs}");
}

#[test]
fn a_wrapping_path_view_moves_the_short_way_round() {
  let mut h = Harness::new();
  let current = h.cx.signal(0_usize);
  let line = Path::new()
    .move_to(Point::new(0.0, 50.0))
    .line_to(Point::new(200.0, 50.0));
  let view = PathView::new(
    line,
    || (0..10_usize).collect::<Vec<_>>(),
    |&i| i,
    |_cx, item| Text::new(move || item.get().to_string()),
  )
  .current(current)
  .visible_count(5)
  .transition(Transition::new(100).easing(Easing::Linear))
  .style(Style::new().width(200.0).height(100.0));
  let window = h.window(h.panel().child(view), 200.0, 100.0);
  h.frame(&window);
  // Where the item at `current`, the middle of the five, is along x.
  let middle = |window: &crate::Window| {
    let view = window.view();
    let layer = node_at(view.root(), &[0, 0, 0]);
    let middle = layer.children().nth(2).expect("five items");
    middle.transform().expect("placed").tx
  };
  let mut start = Instant::now();
  // Item 9 comes from one place before the middle, 40 pixels a place, and
  // going on from 9 to 0 comes from one place after it.
  for (to, halfway) in [(9, 80.0), (0, 120.0), (1, 120.0), (9, 60.0)] {
    current.set(to);
    h.frame(&window);
    advance_animations(start);
    advance_animations(start + Duration::from_millis(50));
    h.frame(&window);
    let at = middle(&window);
    assert!((at - halfway).abs() < 0.5, "to {to}: {at}, not {halfway}");
    advance_animations(start + Duration::from_millis(100));
    h.frame(&window);
    assert!((middle(&window) - 100.0).abs() < 0.5, "to {to}");
    assert!(!animating());
    start += Duration::from_millis(200);
  }
}
