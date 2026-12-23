//! Captures of windows and screens: which window, its size and what a
//! compositor without the protocols does.

use super::*;

#[test]
fn a_capture_identifier_selects_the_exact_window_even_when_titles_match() {
  use crabshell_ui::CaptureSource;

  let (fake, mut event_loop) = connect(Globals {
    capture_toplevels: true,
    ..Globals::default()
  });
  let cx = Cx::new(Runtime::current().new_owner());
  assert!(event_loop.platform().capture_capabilities().window_capture);
  cx.capture(CaptureSource::ToplevelIdentifier("b".into()));
  cx.capture(CaptureSource::ToplevelIdentifier("missing".into()));
  wait(&mut event_loop, "the named capture", |_| {
    fake.log().iter().any(|line| line.starts_with("capture "))
  });
  assert_eq!(fake.log(), ["capture b"]);
}

/// The ids of two windows, both named `editor`, the first opened first.
fn two_editors(fake: &Fake, event_loop: &mut EventLoop) -> [u64; 2] {
  let ids = Rc::new(RefCell::new(Vec::new()));
  let log = Rc::clone(&ids);
  event_loop.platform().watch_toplevels(move |list, _| {
    *log.borrow_mut() = list.iter().map(|toplevel| toplevel.id).collect();
  });
  wait(event_loop, "the first editor", |_| ids.borrow().len() == 1);
  fake.run(|state| state.open_toplevel("editor"));
  wait(event_loop, "the second editor", |_| ids.borrow().len() == 2);
  let ids = ids.borrow();
  [ids[0], ids[1]]
}

/// Hyprland's addresses tell two windows of the same app id and title
/// apart, though its two lists give them in another order. Elsewhere only
/// the order is left to go by.
#[test]
fn a_capture_takes_its_own_window_of_two_with_the_same_names_on_hyprland() {
  use crabshell_ui::CaptureSource;

  for (toplevel_mapping, want) in [(true, "capture b"), (false, "capture a")] {
    let (fake, mut event_loop) = connect(Globals {
      capture_toplevels: true,
      toplevels: true,
      toplevel_mapping,
      ..Globals::default()
    });
    let cx = Cx::new(Runtime::current().new_owner());
    let [first, _] = two_editors(&fake, &mut event_loop);
    let capture = cx.capture(CaptureSource::Toplevel(first));
    wait(&mut event_loop, "the capture", |_| {
      capture.frame().is_some()
    });
    let log = fake.log();
    let captures: Vec<_> = log.iter().filter(|l| l.starts_with("capture")).collect();
    assert_eq!(captures, [want], "mapping {toplevel_mapping}");
    cx.owner().dispose();
  }
}

/// Hyprland and niri draw a captured window at the scale of the output it
/// is on; wlroots draws it in logical pixels on every output.
#[test]
fn a_captured_windows_logical_size_follows_its_own_output() {
  use crabshell_ui::CaptureSource;

  // The environment tells niri, and is the whole process's, so each case
  // runs in one of its own.
  const CASE: &str = "CRABSHELL_TEST_NIRI";
  let Some(niri) = std::env::var_os(CASE).map(|niri| niri == "1") else {
    for (case, socket) in [("0", ""), ("1", "/nonexistent/niri.sock")] {
      let ran = Command::new(std::env::current_exe().expect("this test"))
        .args([
          "captures::a_captured_windows_logical_size_follows_its_own_output",
          "--exact",
        ])
        .env(CASE, case)
        .env("NIRI_SOCKET", socket)
        .output()
        .expect("the test runs");
      let said = String::from_utf8_lossy(&ran.stdout);
      assert!(
        ran.status.success() && said.contains("1 passed"),
        "niri {case}: {said}"
      );
    }
    return;
  };

  let (whole, half) = ((300, 200), (150, 100));
  // The window is on FAKE-1 at scale 1 first, then on FAKE-2 at 2.
  for (toplevel_mapping, wants) in [
    (true, [whole, half]),
    (false, [whole, if niri { half } else { whole }]),
  ] {
    // Each on its own, as either pairs the window for the other.
    for by_name in [false, true] {
      let (fake, mut event_loop) = connect(Globals {
        capture_toplevels: true,
        toplevels: true,
        toplevel_mapping,
        late_output: true,
        late_scale: 2,
        ..Globals::default()
      });
      let cx = Cx::new(Runtime::current().new_owner());
      wait(&mut event_loop, "both outputs", |event_loop| {
        event_loop.platform().outputs().count() == 2
      });
      let [first, _] = two_editors(&fake, &mut event_loop);
      fake.run(|state| state.enter_output("editor", 0));
      run_for(&mut event_loop, Duration::from_millis(50));
      let capture = cx.capture(match by_name {
        // Without the mapping, windows of one name pair in order.
        true if niri && !toplevel_mapping => CaptureSource::ToplevelIdentifier("a".into()),
        true => CaptureSource::ToplevelIdentifier("b".into()),
        false => CaptureSource::Toplevel(first),
      });
      for (index, want) in wants.into_iter().enumerate() {
        if index == 1 {
          fake.run(|state| {
            state.leave_output("editor", 0);
            state.enter_output("editor", 1);
          });
          run_for(&mut event_loop, Duration::from_millis(50));
          capture.refresh();
        }
        wait(&mut event_loop, "the capture", |_| {
          capture.ready().get_untracked()
        });
        let frame = capture.frame().expect("a frame");
        assert_eq!((frame.width, frame.height), whole);
        assert_eq!(
          (frame.logical_width, frame.logical_height),
          want,
          "mapping {toplevel_mapping}, by name {by_name}, output {index}"
        );
      }
      cx.owner().dispose();
    }
  }
}

#[test]
fn missing_capture_protocols_finish_without_a_timeout() {
  use crabshell_ui::{CaptureSource, CaptureStatus};
  let (_fake, mut event_loop) = connect(Globals::default());
  let cx = Cx::new(Runtime::current().new_owner());
  let caps = event_loop.platform().capture_capabilities();
  assert!(!caps.window_capture && !caps.output_capture);
  let cap = cx.capture(CaptureSource::ToplevelIdentifier("missing".into()));
  wait(&mut event_loop, "unsupported capture", |_| {
    cap.status().get() == CaptureStatus::Unsupported
  });
  assert_eq!(event_loop.platform().capture_sessions(), 0);
  cx.owner().dispose();
}

#[test]
fn an_unsupported_capture_paints_its_status_before_sleep() {
  use crabshell_ui::{CaptureSource, CaptureStatus};
  let (_fake, mut event_loop) = connect(Globals::default());
  let cx = Cx::new(Runtime::current().new_owner());
  let (tint, id) = full_window(&cx, &mut event_loop);
  run_for(&mut event_loop, Duration::from_millis(100));
  let commits = |e: &mut EventLoop| e.platform().window_info(id).unwrap().commits;
  let start = commits(&mut event_loop);
  let cap = cx.capture(CaptureSource::ToplevelIdentifier("missing".into()));
  cx.effect(move || {
    if cap.status().get() == CaptureStatus::Unsupported {
      tint.set(200);
    }
  });
  event_loop.dispatch(Some(Duration::ZERO)).unwrap();
  assert_eq!(tint.get(), 200);
  assert!(commits(&mut event_loop) > start);
  cx.owner().dispose();
}
