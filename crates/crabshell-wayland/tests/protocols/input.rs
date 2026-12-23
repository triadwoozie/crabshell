//! Fingers, touchpad gestures, shortcuts and inhibited shortcuts.

use super::*;

/// An effect on a shortcut's signal runs for each press and release, even
/// if the shell was busy and reads them all in one turn.
#[test]
fn a_shortcut_tapped_twice_in_one_turn_shows_both_presses() {
  let (fake, mut event_loop) = connect(Globals {
    global_shortcuts: true,
    ..Globals::default()
  });
  let cx = Cx::new(Runtime::current().new_owner());
  let held = cx.signal(false);
  let seen = Rc::new(RefCell::new(Vec::new()));
  let log = Rc::clone(&seen);
  cx.effect(move || log.borrow_mut().push(held.get()));
  let platform = event_loop.platform();
  let watch = platform.watch_shortcut("crabshell", "launcher", "", move |now| held.set(now));
  assert!(watch.is_some());
  wait(&mut event_loop, "the shortcut", |_| {
    fake.log() == ["shortcut launcher"]
  });
  fake.run(|state| state.tap_shortcut(2));
  // All in the turn that brings the first: the next may be minutes away.
  wait(&mut event_loop, "the taps", |_| seen.borrow().len() > 1);
  assert_eq!(*seen.borrow(), [false, true, false, true, false]);
  cx.owner().dispose();
}

/// A window that takes the compositor's shortcuts takes every seat's,
/// one that comes later too, and its signal is true while any seat's do.
#[test]
fn a_window_inhibits_the_shortcuts_of_every_seat() {
  let (fake, mut event_loop) = connect(Globals {
    shortcuts_inhibit: true,
    ..Globals::default()
  });
  let has = |line: &str| fake.log().iter().any(|logged| logged == line);
  let cx = Cx::new(Runtime::current().new_owner());
  let (wanted, inhibited) = (cx.signal(true), cx.signal(false));
  let bar = PanelWindow::new(&Output::new("FAKE-1"))
    .anchors(Edge::Top | Edge::Left | Edge::Right)
    .height(30)
    .inhibit_shortcuts(move || wanted.get())
    .shortcuts_inhibited(inhibited);
  event_loop.platform().add_window(Window::new(&cx, bar));
  wait(&mut event_loop, "the first seat's", |_| has("inhibit 0"));
  fake.run(|state| state.add_seat());
  wait(&mut event_loop, "the second seat's", |_| has("inhibit 1"));

  let mut says = |index: usize, active: bool| {
    fake.run(move |state| state.set_inhibited(index, active));
    run_for(&mut event_loop, Duration::from_millis(50));
    inhibited.get_untracked()
  };
  assert!(says(0, true));
  assert!(says(1, true));
  assert!(says(0, false), "the second seat's still go to the window");
  assert!(!says(1, false));

  // The seat that goes takes its inhibitor and its `active` with it.
  assert!(says(0, true));
  fake.run(|state| state.remove_seat(0));
  wait(&mut event_loop, "the first seat to go", |_| {
    has("uninhibit 0")
  });
  assert!(!inhibited.get_untracked());
  assert!(!has("uninhibit 1"));
  wanted.set(false);
  wait(&mut event_loop, "the last to go", |_| has("uninhibit 1"));
  let made = fake
    .log()
    .iter()
    .filter(|l| l.starts_with("inhibit"))
    .count();
  assert_eq!(made, 2, "one for each seat");
  cx.owner().dispose();
}

#[test]
fn a_finger_tapping_a_button_clicks_it_once() {
  let (fake, mut event_loop, clicks, cx) = tapped();
  fake.run(|state| state.tap((10.0, 10.0), 2.0, false));
  wait(&mut event_loop, "the click", |_| clicks.get() == 1);
  run_for(&mut event_loop, Duration::from_millis(50));
  assert_eq!(clicks.get(), 1);
  cx.owner().dispose();
}

#[test]
fn a_cancelled_touch_doesnt_click() {
  let (fake, mut event_loop, clicks, cx) = tapped();
  fake.run(|state| state.tap((10.0, 10.0), 2.0, true));
  // A tap after it is told after it, so once that clicks, the cancel
  // was handled.
  fake.run(|state| state.tap((20.0, 10.0), 0.0, false));
  wait(&mut event_loop, "the second tap's click", |_| {
    clicks.get() > 0
  });
  run_for(&mut event_loop, Duration::from_millis(50));
  assert_eq!(clicks.get(), 1, "only the tap that lifted");
  cx.owner().dispose();
}

#[test]
fn a_finger_drags_a_view_whose_mouse_drag_is_off() {
  let (fake, mut event_loop) = connect(Globals {
    touch: true,
    ..Globals::default()
  });
  let cx = Cx::new(Runtime::current().new_owner());
  let offset = cx.signal(0.0_f32);
  let view = ScrollView::new(Stack::new().style(Style::new().width(400.0).height(30.0)))
    .horizontal(true)
    .mouse_drag(false)
    .offset(offset)
    .style(Style::new().width(100.0).height(30.0));
  let bar = PanelWindow::new(&Output::new("FAKE-1"))
    .anchors(Edge::Top | Edge::Left | Edge::Right)
    .height(30)
    .child(Row::new().child(view));
  let bar = event_loop.platform().add_window(Window::new(&cx, bar));
  frames(&mut event_loop, bar, 1);
  // 30 pixels left, past the threshold: the content follows the finger.
  fake.run(|state| state.tap((50.0, 10.0), -30.0, false));
  wait(&mut event_loop, "the drag", |_| offset.get() == 30.0);
  cx.owner().dispose();
}

#[test]
fn a_finger_drag_selection_is_offered_as_the_primary_selection_at_once() {
  let (fake, mut event_loop) = connect(Globals {
    touch: true,
    ..Globals::default()
  });
  let cx = Cx::new(Runtime::current().new_owner());
  let text = cx.signal(String::from("abcdef"));
  let field = TextInput::new(text).style(Style::new().width(100.0));
  let bar = PanelWindow::new(&Output::new("FAKE-1"))
    .anchors(Edge::Top | Edge::Left | Edge::Right)
    .height(30)
    .child(Row::new().child(field));
  let bar = event_loop.platform().add_window(Window::new(&cx, bar));
  frames(&mut event_loop, bar, 1);
  let logs = Logs::default();
  let writer = logs.clone();
  let subscriber = tracing_subscriber::fmt()
    .with_writer(move || writer.clone())
    .finish();
  let guard = tracing::subscriber::set_default(subscriber);
  // The fake has no primary selection, so offering it is logged.
  fake.run(|state| state.tap((2.0, 10.0), 90.0, false));
  wait(&mut event_loop, "the offer", |_| {
    logs.text().contains("lacks the primary selection")
  });
  drop(guard);
  let window = event_loop.platform().windows().find(|(id, _)| *id == bar);
  let (_, window) = window.expect("the bar");
  assert_eq!(
    window.take_primary(),
    None,
    "nothing left for a later event"
  );
  cx.owner().dispose();
}

#[test]
fn pointer_gestures_deliver_pinch_events_to_buttons() {
  use crabshell_ui::{Pinch, PinchPhase};

  let (fake, mut event_loop) = connect(Globals {
    pointer: true,
    pointer_gestures: true,
    ..Globals::default()
  });
  let cx = Cx::new(Runtime::current().new_owner());
  let seen = Rc::new(RefCell::new(Vec::<Pinch>::new()));
  let record = Rc::clone(&seen);
  let bar = PanelWindow::new(&Output::new("FAKE-1"))
    .anchors(Edge::Top | Edge::Left | Edge::Right)
    .height(40)
    .child(
      Button::new(Stack::new().style(Style::new().width(100.0).height(40.0)))
        .on_pinch(move |_, pinch| record.borrow_mut().push(pinch)),
    );
  let id = event_loop.platform().add_window(Window::new(&cx, bar));
  frames(&mut event_loop, id, 1);

  fake.run(|state| state.pinch((20.0, 20.0), (5.0, -3.0, 1.75, 18.0), false));
  wait(&mut event_loop, "pinch end", |_| seen.borrow().len() == 3);
  {
    let events = seen.borrow();
    assert_eq!(events[0].phase, PinchPhase::Begin);
    assert_eq!(events[0].fingers, 2);
    assert_eq!(events[0].scale, 1.0);
    assert_eq!(events[1].phase, PinchPhase::Update);
    assert!((events[1].scale - 1.75).abs() < 0.02);
    assert!((events[1].rotation - 18.0).abs() < 0.02);
    assert!((events[1].delta.x - 5.0).abs() < 0.05);
    assert!((events[1].delta.y + 3.0).abs() < 0.05);
    assert_eq!(events[2].phase, PinchPhase::End);
    assert!((events[2].scale - 1.75).abs() < 0.02);
  }

  seen.borrow_mut().clear();
  fake.run(|state| state.pinch((20.0, 20.0), (0.0, 0.0, 0.8, -10.0), true));
  wait(&mut event_loop, "pinch cancel", |_| {
    seen.borrow().len() == 3
  });
  assert_eq!(seen.borrow()[2].phase, PinchPhase::Cancel);

  cx.owner().dispose();
}
