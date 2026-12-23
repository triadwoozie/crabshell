//! `cx.scale()`: each window's own scale, which the platform writes.

use std::cell::RefCell;
use std::rc::Rc;

use crabshell_reactive::{ReadSignal, Runtime};

use super::Harness;
use crate::{Button, Cx, FloatingWindow, Output, PanelWindow, PopupWindow, Row, Text, Window};

/// A row whose one item's context's scale goes into `seen`, and a click on
/// which opens a popup with such a row too.
fn probe(seen: &Rc<RefCell<Vec<ReadSignal<f64>>>>) -> Row {
  let seen = Rc::clone(seen);
  Row::new().children_keyed(
    || vec![()],
    |_| (),
    move |cx: &Cx, _| {
      seen.borrow_mut().push(cx.scale());
      Text::new("item")
    },
  )
}

#[test]
fn each_window_has_its_own_scale_and_outside_one_it_is_1() {
  let h = Harness::new();
  let nodes = Runtime::current().node_count();
  let seen = Rc::default();
  let panel = Window::new(
    &h.cx,
    PanelWindow::new(&Output::new("DP-1")).child(probe(&seen)),
  );
  let floating = Window::floating(&h.cx, FloatingWindow::new().child(probe(&seen)));
  Runtime::current().flush();
  let scales = || {
    let seen = seen.borrow();
    seen
      .iter()
      .map(|scale| scale.get_untracked())
      .collect::<Vec<_>>()
  };
  assert_eq!(scales(), [1.0, 1.0], "before a surface");

  panel.set_scale(1.5);
  floating.set_scale(2.0);
  assert_eq!(scales(), [1.5, 2.0]);
  assert_eq!(h.cx.scale().get_untracked(), 1.0, "outside a window");

  let counted = h.cx.child();
  let runs = counted.signal(0);
  let scale = seen.borrow()[0];
  counted.effect(move || {
    scale.get();
    runs.update(|runs| *runs += 1);
  });
  Runtime::current().flush();
  panel.set_scale(1.5);
  Runtime::current().flush();
  assert_eq!(runs.get_untracked(), 1, "the same scale runs nothing");
  panel.set_scale(1.25);
  Runtime::current().flush();
  assert_eq!(runs.get_untracked(), 2);

  counted.owner().dispose();
  drop((panel, floating));
  assert_eq!(
    Runtime::current().node_count(),
    nodes,
    "each goes with its window"
  );
}

#[test]
fn a_popup_starts_with_its_openers_scale_and_then_has_its_own() {
  let h = Harness::new();
  let seen = Rc::default();
  let opener: Rc<RefCell<Option<Cx>>> = Rc::default();
  let held = Rc::clone(&opener);
  let button = Row::new().children_keyed(
    || vec![()],
    |_| (),
    move |cx: &Cx, _| {
      *held.borrow_mut() = Some(cx.clone());
      Button::new(Text::new("open"))
    },
  );
  let window = Window::new(&h.cx, PanelWindow::new(&Output::new("DP-1")).child(button));
  Runtime::current().flush();
  window.set_scale(1.75);
  let inside = Rc::clone(&seen);
  let cx = opener.borrow().clone().expect("the item was built");
  cx.open_popup(move |cx| {
    assert_eq!(cx.scale().get_untracked(), 1.75, "as it is built");
    PopupWindow::new().child(probe(&inside))
  });
  Runtime::current().flush();
  let popup = window.take_popups().pop().expect("a popup");
  popup.set_scale(2.0);
  assert_eq!(seen.borrow()[0].get_untracked(), 2.0);
  assert_eq!(cx.scale().get_untracked(), 1.75, "the opener keeps its own");
}
