//! `cx.on_screen()`: whether a window of a scope that counts its windows
//! is shown, which services read to pause feeds nothing shows.

use std::cell::Cell;
use std::rc::Rc;

use super::{Counter, Harness};
use crate::{FloatingWindow, Output, PanelWindow, Window};

fn panel() -> PanelWindow {
  PanelWindow::new(&Output::new("DP-1"))
}

#[test]
fn outside_a_counting_scope_it_is_always_on_screen() {
  let h = Harness::new();
  assert!(h.cx.on_screen().get());
  let child = h.cx.child();
  let _window = Window::new(&child, panel());
  assert!(child.on_screen().get());
}

#[test]
fn a_scope_is_on_screen_while_one_of_its_panels_is_shown() {
  let h = Harness::new();
  let scope = h.cx.counting_windows();
  let first = Window::new(&scope, panel());
  let second = Window::new(&scope, panel());
  let (Some(first_shown), Some(second_shown)) = (first.shown_signal(), second.shown_signal())
  else {
    panic!("every panel gets a shown signal");
  };
  assert!(!scope.on_screen().get(), "nothing is shown before a frame");
  first_shown.set(true);
  assert!(scope.on_screen().get());
  second_shown.set(true);
  first_shown.set(false);
  assert!(scope.on_screen().get());
  second_shown.set(false);
  assert!(!scope.on_screen().get());
  // A child scope shares the windows.
  assert!(!scope.child().on_screen().get());
}

#[test]
fn a_panel_given_a_shown_signal_counts_through_it() {
  let h = Harness::new();
  let scope = h.cx.counting_windows();
  let shown = h.cx.signal(false);
  let window = Window::new(&scope, panel().shown(shown));
  assert_eq!(window.shown_signal(), Some(shown));
  shown.set(true);
  assert!(scope.on_screen().get());
}

#[test]
fn a_disposed_window_stops_counting() {
  let h = Harness::new();
  let scope = h.cx.counting_windows();
  let inner = scope.child();
  let window = Window::new(&inner, panel());
  let shown = window.shown_signal().expect("a shown signal");
  shown.set(true);
  assert!(scope.on_screen().get());
  inner.owner().dispose();
  assert!(!scope.on_screen().get(), "a gone window shows nothing");
  for _ in 0..3 {
    let inner = scope.child();
    let _window = Window::new(&inner, panel());
    inner.owner().dispose();
  }
  let _window = Window::new(&scope, panel());
  assert_eq!(scope.on_screen().windows(), 1, "the gone ones are dropped");
}

#[test]
fn a_floating_window_counts_through_its_shown_signal() {
  let h = Harness::new();
  let scope = h.cx.counting_windows();
  let window = Window::floating(&scope, FloatingWindow::new());
  let shown = window
    .shown_signal()
    .expect("a floating window gets a shown signal");
  assert!(!scope.on_screen().get(), "not shown before a frame");
  shown.set(true);
  assert!(scope.on_screen().get());
  shown.set(false);
  assert!(!scope.on_screen().get());
}

#[test]
fn an_effect_reading_it_follows_the_panels() {
  let h = Harness::new();
  let scope = h.cx.counting_windows();
  let window = Window::new(&scope, panel());
  let shown = window.shown_signal().expect("a shown signal");
  let runs = Counter(Rc::new(Cell::new(0)));
  let counted = Counter(Rc::clone(&runs.0));
  let seen = Rc::new(Cell::new(false));
  let last = Rc::clone(&seen);
  let on_screen = scope.on_screen();
  scope.effect(move || {
    last.set(on_screen.get());
    counted.hit();
  });
  h.runtime.flush();
  assert_eq!((runs.get(), seen.get()), (1, false));
  shown.set(true);
  h.runtime.flush();
  assert_eq!((runs.get(), seen.get()), (2, true));
  shown.set(false);
  h.runtime.flush();
  assert_eq!((runs.get(), seen.get()), (3, false));
  // A window built after the effect ran counts too.
  let later = Window::new(&scope, panel());
  h.runtime.flush();
  later.shown_signal().expect("a shown signal").set(true);
  h.runtime.flush();
  assert!(seen.get(), "a later window shows");
}
