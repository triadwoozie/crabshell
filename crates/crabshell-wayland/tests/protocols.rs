//! The platform against a fake compositor, for protocols no compositor
//! here offers or lets a test drive: blur behind windows, touch,
//! workspace requests Sway and labwc refuse, and what an activation
//! token is asked with. They run by default.

mod fake;

use std::cell::{Cell, RefCell};
use std::io;
use std::process::Command;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crabshell_reactive::Runtime;
use crabshell_ui::{
  Button, Color, Cx, DragContent, DragPhase, Edge, Icon, Image, ImageStatus, KeyboardFocus, Lock,
  Output, PanelWindow, PopupWindow, Rect, Region, Row, ScrollView, SessionLock, Stack, Style, Text,
  TextInput, Window,
};
use crabshell_wayland::{Event, EventLoop, OutputInfo, RenderBackend, WindowId, Windowset};
use fake::{Fake, Globals, State};
use smithay_client_toolkit::reexports::client::Connection;
use wayland_protocols::ext::workspace::v1::server::ext_workspace_handle_v1::WorkspaceCapabilities as Can;

/// A loop connected to a new fake with `globals`.
fn connect(globals: Globals) -> (Fake, EventLoop) {
  let (fake, stream) = Fake::start(globals);
  let connection = Connection::from_socket(stream).expect("a connection");
  let event_loop = EventLoop::with_connection(connection).expect("the platform starts");
  (fake, event_loop)
}

/// Dispatches until `done`, for at most 5 s.
fn wait(event_loop: &mut EventLoop, what: &str, mut done: impl FnMut(&mut EventLoop) -> bool) {
  let deadline = Instant::now() + Duration::from_secs(5);
  while !done(event_loop) {
    assert!(Instant::now() < deadline, "timed out waiting for {what}");
    event_loop
      .dispatch(Some(Duration::from_millis(5)))
      .expect("the connection works");
  }
}

/// Dispatches for `time`, whatever comes.
fn run_for(event_loop: &mut EventLoop, time: Duration) {
  let until = Instant::now() + time;
  while Instant::now() < until {
    event_loop
      .dispatch(Some(Duration::from_millis(5)))
      .expect("the connection works");
  }
}

/// Dispatches until window `id` has committed `n` more frames than now.
fn frames(event_loop: &mut EventLoop, id: WindowId, n: u64) {
  let commits = |event_loop: &mut EventLoop| {
    let info = event_loop.platform().window_info(id);
    info.map_or(0, |info| info.commits)
  };
  let start = commits(event_loop);
  wait(event_loop, "the window's frames", |event_loop| {
    commits(event_loop) >= start + n
  });
}

/// The region the bars blur.
fn bar() -> Region {
  Region::rect(10, 0, 100, 30)
}

/// A bar along the top of `FAKE-1`, 30 high, blurred behind `region`,
/// whose color and mask `tint` changes, so each change sends its surface
/// settings again.
fn blurred_bar(
  cx: &Cx,
  region: crabshell_reactive::Signal<Option<Region>>,
  tint: crabshell_reactive::Signal<u8>,
) -> Window {
  let bar = PanelWindow::new(&Output::new("FAKE-1"))
    .anchors(Edge::Top | Edge::Left | Edge::Right)
    .height(30)
    .blur(move || region.get())
    .mask(move || Some(Region::rect(0, 0, 640 - u32::from(tint.get()), 30)))
    .style(move || Style::new().background(Color::rgb(tint.get(), 0, 0)));
  Window::new(cx, bar)
}

/// Shared memory this process has in RAM, in KiB: window buffers.
fn shared_kib() -> u64 {
  let status = std::fs::read_to_string("/proc/self/status").expect("/proc/self/status");
  status
    .lines()
    .find_map(|line| line.strip_prefix("RssShmem:"))
    .and_then(|rest| rest.trim().strip_suffix("kB")?.trim().parse().ok())
    .expect("an RssShmem line")
}

/// A window over the whole 640x480 output at scale 2, 4.7 MiB a buffer,
/// whose background `tint` sets, and how many buffers hold memory.
fn full_window(cx: &Cx, event_loop: &mut EventLoop) -> (crabshell_reactive::Signal<u8>, WindowId) {
  let tint = cx.signal(0_u8);
  let window = PanelWindow::new(&Output::new("FAKE-1"))
    .anchors(Edge::Top | Edge::Bottom | Edge::Left | Edge::Right)
    .style(move || Style::new().background(Color::rgb(tint.get(), 0, 0)));
  let window = event_loop.platform().add_window(Window::new(cx, window));
  frames(event_loop, window, 1);
  (tint, window)
}

/// How many of window `id`'s buffers hold memory.
fn buffers(event_loop: &mut EventLoop, id: WindowId) -> usize {
  let info = event_loop.platform().window_info(id);
  info.expect("the window").buffers
}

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
          "a_captured_windows_logical_size_follows_its_own_output",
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

/// At 60 Hz each frame of an animation is drawn when the compositor's
/// frame callback comes, at the time it came: a clock of its own would
/// drift across the vblanks, drawing some times a frame late and showing
/// one frame twice where it crosses one.
#[test]
fn an_animation_draws_each_vblank_at_the_time_its_callback_came() {
  let vblank = Duration::from_micros(16_667);
  let globals = Globals {
    vblank: Some(vblank),
    ..Globals::default()
  };
  let (fake, mut event_loop) = connect(globals);
  let cx = Cx::new(Runtime::current().new_owner());
  let running = cx.signal(false);
  let time = cx.frames(move || running.get());
  // When the style read each time: after its callback came, before the
  // frame was painted.
  let read = Rc::new(RefCell::new(Vec::new()));
  let reads = Rc::clone(&read);
  let panel = PanelWindow::new(&Output::new("FAKE-1"))
    .anchors(Edge::Top | Edge::Left)
    .width(200)
    .height(20)
    .child(Row::new().style(move || {
      reads.borrow_mut().push((time.get(), Instant::now()));
      let ms = time.get_untracked().as_secs_f32() * 1000.0;
      Style::new()
        .width(1.0 + ms % 199.0)
        .height(20.0)
        .background(Color::rgb(200, 0, 0))
    }));
  let id = event_loop.platform().add_window(Window::new(&cx, panel));
  frames(&mut event_loop, id, 1);
  let commits = |event_loop: &mut EventLoop| {
    let info = event_loop.platform().window_info(id);
    info.expect("the panel").commits
  };
  running.set(true);
  // Each frame: when the test saw it committed, which is after the
  // callback it drew from came, and the time it showed.
  let mut drawn: Vec<(Instant, Duration)> = Vec::new();
  let mut last = commits(&mut event_loop);
  let give_up = Instant::now() + Duration::from_secs(60);
  // Past the first frames, which start the clock, until 100 frames were
  // committed before the next vblank; on an idle machine, about 2 s.
  let (steady, vblanks) = loop {
    let until = Instant::now() + Duration::from_secs(2);
    while Instant::now() < until {
      event_loop
        .dispatch(Some(Duration::from_millis(5)))
        .expect("the connection works");
      let now = commits(&mut event_loop);
      if now != last {
        assert_eq!(now, last + 1, "two frames in one dispatch");
        drawn.push((Instant::now(), time.get_untracked()));
        last = now;
      }
    }
    // The vblank each frame drew from, as the fake heard its commits.
    let froms: Vec<usize> = fake
      .log()
      .iter()
      .filter_map(|line| line.strip_prefix("frame "))
      .map(|from| from.parse().unwrap_or(usize::MAX))
      .collect();
    let vblanks = fake.vblanks();
    // The frames' commits are numbered from 1, as is the log's first.
    let first = usize::try_from(last).expect("a count") - drawn.len();
    let steady: Vec<(Instant, Duration, usize)> = drawn
      .iter()
      .zip(&froms[first..])
      .skip(3)
      .map(|(&(seen, shown), &from)| (seen, shown, from))
      .collect();
    let on_time = steady
      .iter()
      .filter(|(seen, _, from)| vblanks.get(from + 1).is_some_and(|next| seen < next))
      .count();
    if on_time >= 100 {
      break (steady, vblanks);
    }
    assert!(
      Instant::now() < give_up,
      "{on_time} of {} frames committed before the next vblank",
      steady.len()
    );
  };
  running.set(false);
  // Each vblank shows a frame drawn from its own callback: a frame
  // committed before the next vblank is shown there.
  for pair in steady.windows(2) {
    let ((seen, _, from), (_, _, next)) = (pair[0], pair[1]);
    assert!(next > from, "two frames from vblank {from}");
    if vblanks.get(from + 1).is_some_and(|vblank| seen < *vblank) {
      assert_eq!(next, from + 1, "a frame ready in time missed its vblank");
    }
  }
  // Each frame shows the time its callback came: after its vblank's turn
  // began, and before the style read it. One start fits them all.
  let read = read.borrow();
  let first_read = |shown: Duration| {
    let found = read.iter().find(|(time, _)| *time == shown);
    found.expect("the style read each time shown").1
  };
  let latest_start = steady
    .iter()
    .map(|&(_, shown, from)| vblanks[from] - shown)
    .max()
    .expect("frames");
  let earliest_start = steady
    .iter()
    .map(|&(_, shown, _)| first_read(shown) - shown)
    .min()
    .expect("frames");
  let off = latest_start.saturating_duration_since(earliest_start);
  assert!(off.is_zero(), "frames off their callbacks by {off:?}");
}

/// The fake reads a buffer until the next commit, as compositors that
/// keep shm buffers do, so each new frame lands in the buffer it read
/// before. The spare is never emptied there, or every frame would be
/// repainted whole.
#[test]
fn a_compositor_that_holds_the_buffer_shown_leaves_the_spare() {
  let (_fake, mut event_loop) = connect(Globals {
    scale: 2,
    ..Globals::default()
  });
  let cx = Cx::new(Runtime::current().new_owner());
  let (tint, window) = full_window(&cx, &mut event_loop);
  for value in 1..=3 {
    tint.set(value);
    frames(&mut event_loop, window, 1);
    run_for(&mut event_loop, Duration::from_millis(50));
    assert_eq!(buffers(&mut event_loop, window), 2, "after frame {value}");
  }
  cx.owner().dispose();
}

/// Once the compositor releases the buffer shown too, as one that copies
/// buffers does, the memory of the spare is given back, keeping the
/// buffer shown, and nothing wakes the loop for it.
#[test]
fn a_spare_is_given_back_once_the_buffer_shown_is_released() {
  let (fake, mut event_loop) = connect(Globals {
    scale: 2,
    ..Globals::default()
  });
  let cx = Cx::new(Runtime::current().new_owner());
  let (tint, window) = full_window(&cx, &mut event_loop);
  tint.set(1);
  frames(&mut event_loop, window, 1);
  assert_eq!(
    buffers(&mut event_loop, window),
    2,
    "a frame while the last is read"
  );
  let both = shared_kib();
  fake.run(fake::State::copy_buffers);
  wait(&mut event_loop, "the spare given back", |event_loop| {
    buffers(event_loop, window) == 1
  });
  // Waits, since the count is the process's, and other tests hold buffers.
  wait(&mut event_loop, "less shared memory", |_| {
    shared_kib() + 4096 <= both
  });
  // Copied, each frame goes back into the one buffer.
  for value in 2..=4 {
    tint.set(value);
    frames(&mut event_loop, window, 1);
    run_for(&mut event_loop, Duration::from_millis(20));
    assert_eq!(buffers(&mut event_loop, window), 1, "after frame {value}");
  }
  let wakeups = event_loop.platform().stats().wayland_wakeups;
  run_for(&mut event_loop, Duration::from_millis(200));
  assert_eq!(event_loop.platform().stats().wayland_wakeups, wakeups);
  cx.owner().dispose();
}

/// `cx.scale()` in a window is what its buffer is drawn at, by the first
/// frame.
#[test]
fn a_window_knows_its_scale_by_its_first_frame() {
  for scale in [1, 2] {
    let (_fake, mut event_loop) = connect(Globals {
      scale,
      ..Globals::default()
    });
    let cx = Cx::new(Runtime::current().new_owner());
    let seen: Rc<Cell<Option<f64>>> = Rc::default();
    let told = Rc::clone(&seen);
    let row = Row::new().children_keyed(
      || vec![()],
      |_| (),
      move |cx: &Cx, _| {
        let (scale, told) = (cx.scale(), Rc::clone(&told));
        Text::new(move || {
          told.set(Some(scale.get()));
          format!("{}x", scale.get())
        })
      },
    );
    let panel = PanelWindow::new(&Output::new("FAKE-1"))
      .anchors(Edge::Top | Edge::Left | Edge::Right)
      .height(30)
      .child(row);
    let bar = event_loop.platform().add_window(Window::new(&cx, panel));
    frames(&mut event_loop, bar, 1);
    assert_eq!(seen.get(), Some(f64::from(scale)));
    cx.owner().dispose();
  }
}

#[test]
fn blur_goes_out_in_surface_pixels_once_and_clears_at_scales_1_and_2() {
  for scale in [1, 2] {
    let (fake, mut event_loop) = connect(Globals {
      scale,
      effects: Some(true),
      ..Globals::default()
    });
    let cx = Cx::new(Runtime::current().new_owner());
    let region = cx.signal(Some(bar()));
    let tint = cx.signal(0_u8);
    let bar = event_loop
      .platform()
      .add_window(blurred_bar(&cx, region, tint));
    wait(&mut event_loop, "the blur", |_| !fake.log().is_empty());
    assert_eq!(fake.log(), ["blur 10,0,100,30"], "at scale {scale}");
    let info = event_loop.platform().window_info(bar).expect("the bar");
    let side = |logical: u32| logical * scale as u32;
    assert_eq!(info.buffer_size, Some((side(640), side(30))));

    // New settings with the same region send it no more.
    tint.set(1);
    frames(&mut event_loop, bar, 1);
    tint.set(2);
    frames(&mut event_loop, bar, 1);
    assert_eq!(fake.log(), ["blur 10,0,100,30"], "at scale {scale}");

    region.set(Some(
      Region::rect(0, 0, 50, 30).union(Region::rect(600, 0, 100, 30)),
    ));
    wait(&mut event_loop, "the new region", |_| fake.log().len() == 2);
    // Cut to the bar's 640 logical pixels.
    assert_eq!(fake.log()[1], "blur 0,0,50,30 600,0,40,30");
    region.set(None);
    wait(&mut event_loop, "the cleared blur", |_| {
      fake.log().len() == 3
    });
    assert_eq!(fake.log()[2], "blur none");
    cx.owner().dispose();
  }
}

#[test]
fn blur_the_compositor_turns_on_late_is_sent_then() {
  let (fake, mut event_loop) = connect(Globals {
    effects: Some(false),
    ..Globals::default()
  });
  let cx = Cx::new(Runtime::current().new_owner());
  let tint = cx.signal(0_u8);
  let bar = blurred_bar(&cx, cx.signal(Some(bar())), tint);
  let bar = event_loop.platform().add_window(bar);
  frames(&mut event_loop, bar, 1);
  run_for(&mut event_loop, Duration::from_millis(50));
  assert!(fake.log().is_empty(), "{:?}", fake.log());

  fake.run(|state| state.blur_on());
  // The next frame carries it.
  wait(&mut event_loop, "the late blur", |event_loop| {
    tint.update(|tint| *tint = tint.wrapping_add(1));
    event_loop
      .dispatch(Some(Duration::from_millis(5)))
      .expect("the connection works");
    !fake.log().is_empty()
  });
  assert_eq!(fake.log(), ["blur 10,0,100,30"]);
  cx.owner().dispose();
}

/// A bar with one button, 100 by 30 at its left, that counts its clicks.
fn tapped() -> (Fake, EventLoop, crabshell_reactive::Signal<u32>, Cx) {
  let (fake, mut event_loop) = connect(Globals {
    touch: true,
    pointer: true,
    activation: true,
    ..Globals::default()
  });
  let cx = Cx::new(Runtime::current().new_owner());
  let clicks = cx.signal(0_u32);
  let bar = PanelWindow::new(&Output::new("FAKE-1"))
    .anchors(Edge::Top | Edge::Left | Edge::Right)
    .height(30)
    .child(
      Button::new(Text::new("tap"))
        .style(Style::new().width(100.0).height(30.0))
        .on_click(move |_| clicks.update(|n| *n += 1)),
    );
  let bar = event_loop.platform().add_window(Window::new(&cx, bar));
  frames(&mut event_loop, bar, 1);
  (fake, event_loop, clicks, cx)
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

/// Asks for an activation token for `app_id`, and dispatches until it
/// comes.
fn token(event_loop: &mut EventLoop, app_id: Option<&str>) -> String {
  let got: Rc<RefCell<Option<String>>> = Rc::default();
  let into = Rc::clone(&got);
  let asked = event_loop
    .platform()
    .request_activation_token(app_id, move |token| *into.borrow_mut() = Some(token));
  assert!(asked, "the compositor hands out tokens");
  wait(event_loop, "the token", |_| got.borrow().is_some());
  got.take().expect("the token")
}

#[test]
fn an_activation_token_names_the_last_tap_and_its_window() {
  let (fake, mut event_loop, clicks, cx) = tapped();
  assert!(event_loop.platform().offers_activation());
  // Before any input, there is no serial or surface to give.
  assert_eq!(token(&mut event_loop, Some("org.example.App")), "token-1");
  wait(&mut event_loop, "the token's end", |_| {
    fake.log().len() == 2
  });
  assert_eq!(
    fake.log(),
    [
      "token org.example.App serial none on none",
      "token destroyed"
    ]
  );

  fake.clear();
  fake.run(|state| state.tap((10.0, 10.0), 0.0, false));
  wait(&mut event_loop, "the click", |_| clicks.get() == 1);
  assert_eq!(token(&mut event_loop, None), "token-2");
  wait(&mut event_loop, "the token's end", |_| {
    fake.log().len() == 3
  });
  let down = fake.log()[0].clone();
  let serial = down.strip_prefix("down ").expect("the tap's serial");
  assert_eq!(
    fake.log()[1..],
    [
      format!("token none serial {serial} on panel"),
      String::from("token destroyed")
    ]
  );
  cx.owner().dispose();
}

#[test]
fn an_activation_token_names_the_last_clicks_press_and_its_window() {
  let (fake, mut event_loop, clicks, cx) = tapped();
  fake.run(|state| state.click((10.0, 10.0)));
  wait(&mut event_loop, "the click", |_| clicks.get() == 1);
  assert_eq!(token(&mut event_loop, Some("org.example.App")), "token-1");
  wait(&mut event_loop, "the token's end", |_| {
    fake.log().len() == 3
  });
  let press = fake.log()[0].clone();
  let serial = press.strip_prefix("press ").expect("the press's serial");
  assert_eq!(
    fake.log()[1..],
    [
      format!("token org.example.App serial {serial} on panel"),
      String::from("token destroyed")
    ]
  );
  cx.owner().dispose();
}

#[test]
fn a_panic_over_an_activation_token_is_logged_and_the_shell_goes_on() {
  let (_fake, mut event_loop, _, cx) = tapped();
  let logs = capture_logs(|| {
    let platform = event_loop.platform();
    // An app id the protocol can't carry is left out.
    assert!(platform.request_activation_token(Some("a\0b"), |_| panic!("launching")));
    assert_eq!(token(&mut event_loop, None), "token-2");
  });
  let line = "what an activation token was asked for panicked: launching";
  assert_eq!(logs.matches(line).count(), 1, "{logs}");
  cx.owner().dispose();
}

/// The bindings panic on a NUL byte, and a message over 4096 bytes ends
/// the connection.
#[test]
fn a_clipboard_type_the_protocol_cant_carry_is_left_out() {
  let (fake, mut event_loop, cx) = dnd_bars(|_| {
    let button = || Button::new(Text::new("copy"));
    (button(), button())
  });
  fake.run(|state| state.tap((10.0, 10.0), 0.0, false));
  wait(&mut event_loop, "the tap", |_| !fake.log().is_empty());
  run_for(&mut event_loop, Duration::from_millis(50));
  let long = "x".repeat(5000);
  let platform = event_loop.platform();
  platform.set_clipboard(&["a\0b", &long], b"none".to_vec());
  platform.set_clipboard(&["a\0b", &long, "text/plain"], b"one".to_vec());
  let ticket = platform.sync();
  wait(&mut event_loop, "the compositor", |event_loop| {
    event_loop.platform().synced(ticket)
  });
  cx.owner().dispose();
}

#[test]
fn without_xdg_activation_no_token_is_asked_for() {
  let (_fake, mut event_loop) = connect(Globals::default());
  let platform = event_loop.platform();
  assert!(!platform.offers_activation());
  assert!(
    !platform.request_activation_token(Some("org.example.App"), |_| { panic!("no token comes") })
  );
}

#[test]
fn without_ext_session_lock_a_lock_is_refused_until_locked_turns_false() {
  let (_fake, mut event_loop) = connect(Globals::default());
  let runtime = Runtime::current();
  let cx = Cx::new(runtime.new_owner());
  let (on, refused) = (cx.signal(true), cx.signal(false));
  let lock = Lock::new(
    &cx,
    SessionLock::new().locked(move || on.get()).refused(refused),
  );
  let locked = lock.locked();
  event_loop.platform().add_session_lock(lock);
  wait(&mut event_loop, "the refusal", |_| refused.get_untracked());
  assert!(!locked.get_untracked());
  on.set(false);
  wait(&mut event_loop, "it to clear", |_| !refused.get_untracked());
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
fn deactivate_and_remove_go_out_with_a_commit_only_where_the_compositor_takes_them() {
  let (fake, mut event_loop) = connect(Globals {
    workspaces: Some(vec![
      ("one", Can::Activate | Can::Deactivate | Can::Remove),
      ("two", Can::Activate),
    ]),
    ..Globals::default()
  });
  let heard: Rc<RefCell<Vec<Windowset>>> = Rc::default();
  let log = Rc::clone(&heard);
  event_loop
    .platform()
    .watch_windowsets(move |sets, _| *log.borrow_mut() = sets.to_vec());
  wait(&mut event_loop, "the workspaces", |_| {
    heard.borrow().len() == 2
  });
  let (one, two) = {
    let heard = heard.borrow();
    assert!(heard[0].can_deactivate && heard[0].can_remove);
    assert!(!heard[1].can_deactivate && !heard[1].can_remove);
    (heard[0].id, heard[1].id)
  };

  let platform = event_loop.platform();
  platform.deactivate_windowset(one);
  platform.remove_windowset(one);
  platform.deactivate_windowset(two);
  platform.remove_windowset(two);
  wait(&mut event_loop, "the requests", |_| {
    fake.log().last().map(String::as_str) == Some("commit")
  });
  assert_eq!(fake.log(), ["deactivate one", "remove one", "commit"]);

  // Neither request goes out for a windowset that refuses both, and
  // each is logged.
  fake.clear();
  let logs = Logs::default();
  let writer = logs.clone();
  let subscriber = tracing_subscriber::fmt()
    .with_max_level(tracing::Level::DEBUG)
    .with_writer(move || writer.clone())
    .finish();
  let guard = tracing::subscriber::set_default(subscriber);
  let platform = event_loop.platform();
  platform.deactivate_windowset(two);
  platform.remove_windowset(two);
  drop(guard);
  let logged = logs.text();
  for what in ["deactivate", "remove"] {
    let line =
      format!("the compositor doesn't take {what} for this windowset, so it isn't sent id={two}");
    assert!(logged.contains(&line), "{logged}");
  }
  let platform = event_loop.platform();
  platform.activate_windowset(two);
  wait(&mut event_loop, "the activation", |_| {
    fake.log().last().map(String::as_str) == Some("commit")
  });
  assert_eq!(fake.log(), ["activate two", "commit"]);
}

/// A loop on a fake listing one other window, `editor`, with a panel
/// that holds the keyboard exclusively while `open`, and the editor's id.
fn switcher() -> (
  Fake,
  EventLoop,
  crabshell_reactive::Signal<bool>,
  WindowId,
  u64,
) {
  let (fake, mut event_loop) = connect(Globals {
    toplevels: true,
    pointer: true,
    ..Globals::default()
  });
  let heard: Rc<RefCell<Vec<u64>>> = Rc::default();
  let log = Rc::clone(&heard);
  event_loop.platform().watch_toplevels(move |list, _| {
    *log.borrow_mut() = list.iter().map(|toplevel| toplevel.id).collect();
  });
  let cx = Cx::new(Runtime::current().new_owner());
  let open = cx.signal(true);
  let panel = PanelWindow::new(&Output::new("FAKE-1"))
    .anchors(Edge::Top | Edge::Left | Edge::Right)
    .height(30)
    .keyboard_focus(move || match open.get() {
      true => KeyboardFocus::Exclusive,
      false => KeyboardFocus::None,
    });
  let panel = event_loop.platform().add_window(Window::new(&cx, panel));
  frames(&mut event_loop, panel, 1);
  wait(&mut event_loop, "the editor", |_| heard.borrow().len() == 1);
  let editor = heard.borrow()[0];
  (fake, event_loop, open, panel, editor)
}

/// The lines about the panel letting go of the keyboard and the editor's
/// activation, in the order they came.
fn letting_go(fake: &Fake) -> Vec<String> {
  let log = fake.log();
  let from = log
    .iter()
    .position(|line| line.contains("None") || line == "layer destroyed");
  let mut lines: Vec<String> = log[from.unwrap_or(log.len())..].to_vec();
  // The commit that applies the keyboard change, and no later frame's.
  if let Some(commit) = lines.iter().position(|line| line == "layer commit") {
    let rest = lines.split_off(commit + 1);
    lines.extend(rest.into_iter().filter(|line| line != "layer commit"));
  }
  lines
}

/// Hyprland refuses to focus a window while a layer surface holds the
/// keyboard exclusively, and gives the focus back to the window that had
/// it once the surface lets go. So a switcher that
/// lets go and activates its pick in one turn has the activation sent
/// after the commit that lets go.
#[test]
fn an_activation_goes_after_the_commit_that_lets_go_of_the_keyboard() {
  let (fake, mut event_loop, open, _, editor) = switcher();
  fake.clear();
  event_loop.platform().activate_toplevel(editor);
  open.set(false);
  wait(&mut event_loop, "the activation", |_| {
    let log = fake.log();
    log.iter().any(|line| line == "activate editor") && log.iter().any(|line| line.contains("None"))
  });
  assert_eq!(
    letting_go(&fake),
    ["keyboard Value(None)", "layer commit", "activate editor"]
  );
}

/// A window that holds the keyboard exclusively and is dropped a turn
/// later, as a `per_output` window is once its context goes, holds the
/// activation until it is destroyed; without such a window it goes at
/// once.
#[test]
fn an_activation_waits_while_a_window_holds_the_keyboard_exclusively() {
  let (fake, mut event_loop, _, panel, editor) = switcher();
  fake.clear();
  event_loop.platform().activate_toplevel(editor);
  run_for(&mut event_loop, Duration::from_millis(100));
  assert!(
    !fake.log().iter().any(|line| line == "activate editor"),
    "sent while held: {:?}",
    fake.log()
  );
  event_loop.platform().remove_window(panel);
  wait(&mut event_loop, "the activation", |_| {
    fake.log().iter().any(|line| line == "activate editor")
  });
  assert_eq!(letting_go(&fake), ["layer destroyed", "activate editor"]);

  fake.clear();
  event_loop.platform().activate_toplevel(editor);
  wait(&mut event_loop, "the activation", |_| {
    fake.log() == ["activate editor"]
  });
}

/// What a toplevel watch last heard: each window's title and Hyprland
/// address, and the titles of those focused since, the last one first.
type Windows = Rc<RefCell<(Vec<(String, Option<String>)>, Vec<String>)>>;

fn watch_windows(event_loop: &mut EventLoop) -> Windows {
  let heard = Windows::default();
  let log = Rc::clone(&heard);
  event_loop.platform().watch_toplevels(move |list, recent| {
    let title = |id: &u64| {
      let toplevel = list.iter().find(|toplevel| toplevel.id == *id);
      toplevel.map_or_else(String::new, |toplevel| toplevel.title.clone())
    };
    let windows = list
      .iter()
      .map(|toplevel| (toplevel.title.clone(), toplevel.hyprland_address.clone()));
    *log.borrow_mut() = (windows.collect(), recent.iter().map(title).collect());
  });
  heard
}

/// The windows activated since the watch started come first, the last
/// one first; a window that closed leaves the list.
#[test]
fn recent_toplevels_put_the_last_focused_first_and_drop_closed_ones() {
  let (fake, mut event_loop) = connect(Globals {
    toplevels: true,
    ..Globals::default()
  });
  let heard = watch_windows(&mut event_loop);
  wait(&mut event_loop, "the editor", |_| {
    heard.borrow().0.len() == 1
  });
  fake.run(|state| {
    state.open_toplevel("files");
    state.open_toplevel("term");
  });
  wait(&mut event_loop, "three windows", |_| {
    heard.borrow().0.len() == 3
  });
  assert!(heard.borrow().1.is_empty(), "none focused yet");
  let mut focus = |name: &'static str, want: &[&str]| {
    fake.run(move |state| state.focus_toplevel(name));
    wait(&mut event_loop, name, |_| heard.borrow().1 == want);
  };
  focus("files", &["files"]);
  focus("term", &["term", "files"]);
  focus("files", &["files", "term"]);
  fake.run(|state| state.close_toplevel("files"));
  wait(&mut event_loop, "the close", |_| {
    heard.borrow().0.len() == 2
  });
  assert_eq!(heard.borrow().1, ["term"]);
}

/// Hyprland's mapping gives each window its address, as its IPC writes
/// it; one it fails to map has none.
#[test]
fn hyprland_addresses_come_from_the_toplevel_mapping() {
  let (fake, mut event_loop) = connect(Globals {
    toplevels: true,
    toplevel_mapping: true,
    ..Globals::default()
  });
  let heard = watch_windows(&mut event_loop);
  wait(&mut event_loop, "the editor", |_| {
    heard.borrow().0.len() == 1
  });
  fake.run(|state| {
    state.open_toplevel("unmapped");
    state.open_toplevel("files");
  });
  // Hyprland answers in order, so the failure came before the last.
  wait(&mut event_loop, "the addresses", |_| {
    heard
      .borrow()
      .0
      .last()
      .is_some_and(|(_, address)| address.is_some())
  });
  assert_eq!(
    heard.borrow().0,
    [
      ("editor".into(), Some("0x55550000a000".into())),
      ("unmapped".into(), None),
      ("files".into(), Some("0x55550000a002".into())),
    ]
  );
}

/// What a test logs, as text.
#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl Logs {
  fn text(&self) -> String {
    String::from_utf8_lossy(&self.0.lock().expect("the logs")).into_owned()
  }
}

impl io::Write for Logs {
  fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
    self.0.lock().expect("the logs").extend_from_slice(bytes);
    Ok(bytes.len())
  }

  fn flush(&mut self) -> io::Result<()> {
    Ok(())
  }
}

/// An output described a read after the first is listed by the time a
/// sync sent after the first is done: Wayland sends the answer after
/// every event before it.
#[test]
fn a_sync_is_done_after_every_event_sent_before_it() {
  let (_fake, mut event_loop) = connect(Globals {
    late_output: true,
    ..Globals::default()
  });
  let names = |event_loop: &mut EventLoop| -> Vec<String> {
    let outputs = event_loop.platform().outputs();
    outputs.map(|output| output.name.clone()).collect()
  };
  wait(&mut event_loop, "the first output", |event_loop| {
    !names(event_loop).is_empty()
  });
  assert_eq!(names(&mut event_loop), ["FAKE-1"], "FAKE-2 comes later");
  let ticket = event_loop.platform().sync();
  assert!(!event_loop.platform().synced(ticket));
  wait(&mut event_loop, "the sync", |event_loop| {
    event_loop.platform().synced(ticket)
  });
  assert_eq!(names(&mut event_loop), ["FAKE-1", "FAKE-2"]);
  assert!(event_loop.platform().synced(ticket - 1), "an older ticket");
}

/// Two bars on `FAKE-1`, along the top and the bottom, 30 high, each
/// holding a 100 by 30 button `build` makes.
fn dnd_bars(build: impl FnOnce(&Cx) -> (Button, Button)) -> (Fake, EventLoop, Cx) {
  let (fake, mut event_loop) = connect(Globals {
    pointer: true,
    touch: true,
    data_device: true,
    ..Globals::default()
  });
  let cx = Cx::new(Runtime::current().new_owner());
  let (top, bottom) = build(&cx);
  let size = Style::new().width(100.0).height(30.0);
  for (edge, button) in [(Edge::Top, top), (Edge::Bottom, bottom)] {
    let bar = PanelWindow::new(&Output::new("FAKE-1"))
      .anchors(edge | Edge::Left | Edge::Right)
      .height(30)
      .child(Row::new().child(button.style(size)));
    let bar = event_loop.platform().add_window(Window::new(&cx, bar));
    frames(&mut event_loop, bar, 1);
  }
  (fake, event_loop, cx)
}

/// Waits for the fake to log `line`.
fn logged(fake: &Fake, event_loop: &mut EventLoop, line: &str) {
  wait(event_loop, line, |_| fake.log().iter().any(|l| l == line));
}

/// The serial the fake's last `press_out` pressed with, once it has.
fn press_serial(fake: &Fake, event_loop: &mut EventLoop) -> String {
  let press = || {
    let log = fake.log();
    let press = log
      .iter()
      .rev()
      .find_map(|line| line.strip_prefix("press "));
    press.map(String::from)
  };
  wait(event_loop, "the press", |_| press().is_some());
  press().expect("a press")
}

/// After a drag, once its frames are drawn, nothing wakes the loop: no
/// timer, pipe or callback is left in it.
fn asleep_after(event_loop: &mut EventLoop) {
  run_for(event_loop, Duration::from_millis(50));
  let (start, iterations) = (Instant::now(), event_loop.platform().stats().iterations);
  event_loop
    .dispatch(Some(Duration::from_millis(300)))
    .expect("the connection works");
  assert!(start.elapsed() >= Duration::from_millis(300), "woken early");
  assert_eq!(event_loop.platform().stats().iterations, iterations + 1);
}

type Dropped = Rc<RefCell<Vec<DragContent>>>;

fn content_target(dropped: &Dropped, hovered: crabshell_reactive::Signal<bool>) -> Button {
  let dropped = Rc::clone(dropped);
  Button::new(Text::new("in"))
    .on_drop_content(move |_, content| dropped.borrow_mut().push(content))
    .drop_hovered(hovered)
}

#[test]
fn another_programs_drag_lights_a_button_and_drops_its_uris_there() {
  let dropped = Dropped::default();
  let mut hovered = None;
  let (fake, mut event_loop, cx) = dnd_bars(|cx| {
    let lit = cx.signal(false);
    hovered = Some(lit);
    (
      content_target(&dropped, lit),
      Button::new(Text::new("other")),
    )
  });
  let hovered = hovered.expect("built");
  let list = b"# a comment\r\nfile:///a\r\n\r\nfile:///b c\r\n".to_vec();
  fake.run(move |state| {
    let types: &[&str] = &["text/plain", "text/uri-list"];
    state.drag_enter(0, (150.0, 10.0), Some((types, list)));
  });
  run_for(&mut event_loop, Duration::from_millis(30));
  assert!(!hovered.get(), "beside the button");
  fake.run(|state| state.drag_motion((50.0, 10.0)));
  logged(&fake, &mut event_loop, "accept text/uri-list");
  assert!(hovered.get());
  fake.run(|state| state.drag_drop());
  wait(&mut event_loop, "the drop", |_| {
    !dropped.borrow().is_empty()
  });
  let uris = vec![String::from("file:///a"), String::from("file:///b c")];
  assert_eq!(*dropped.borrow(), [DragContent::Uris(uris)]);
  assert!(!hovered.get());
  logged(&fake, &mut event_loop, "finish");
  let log = fake.log();
  assert!(
    log.contains(&String::from("receive text/uri-list")),
    "{log:?}"
  );
  asleep_after(&mut event_loop);
  cx.owner().dispose();
}

#[test]
fn a_drop_past_its_cap_drops_nothing_and_text_drops_as_text() {
  let dropped = Dropped::default();
  let (fake, mut event_loop, cx) = dnd_bars(|cx| {
    let target = content_target(&dropped, cx.signal(false));
    (target, Button::new(Text::new("other")))
  });
  let mut list = b"file:///".to_vec();
  list.resize(1024 * 1024 + 1, b'a');
  fake.run(move |state| {
    let types: &[&str] = &["text/uri-list"];
    state.drag_enter(0, (50.0, 10.0), Some((types, list)));
  });
  logged(&fake, &mut event_loop, "accept text/uri-list");
  fake.run(|state| state.drag_drop());
  logged(&fake, &mut event_loop, "finish");
  run_for(&mut event_loop, Duration::from_millis(30));
  assert!(dropped.borrow().is_empty(), "over 1 MiB of URIs");

  fake.clear();
  fake.run(|state| {
    let types: &[&str] = &["text/plain;charset=utf-8"];
    state.drag_enter(
      0,
      (50.0, 10.0),
      Some((types, vec![b'a'; 4 * 1024 * 1024 + 1])),
    );
  });
  logged(&fake, &mut event_loop, "accept text/plain;charset=utf-8");
  fake.run(|state| state.drag_drop());
  logged(&fake, &mut event_loop, "finish");
  run_for(&mut event_loop, Duration::from_millis(30));
  assert!(dropped.borrow().is_empty(), "over 4 MiB of text");

  fake.clear();
  fake.run(|state| {
    let types: &[&str] = &["UTF8_STRING"];
    state.drag_enter(0, (50.0, 10.0), Some((types, b"hi".to_vec())));
  });
  logged(&fake, &mut event_loop, "accept UTF8_STRING");
  fake.run(|state| state.drag_drop());
  wait(&mut event_loop, "the text", |_| {
    !dropped.borrow().is_empty()
  });
  assert_eq!(*dropped.borrow(), [DragContent::Text(String::from("hi"))]);
  assert!(fake.log().contains(&String::from("receive UTF8_STRING")));
  cx.owner().dispose();
}

/// Reads everything `stream` gets while the loop runs, until it closes.
fn read_all(event_loop: &mut EventLoop, mut stream: std::os::unix::net::UnixStream) -> Vec<u8> {
  use std::io::Read;
  stream.set_nonblocking(true).expect("non-blocking");
  let (mut bytes, mut chunk) = (Vec::new(), [0; 64 * 1024]);
  wait(event_loop, "the bytes", |_| match stream.read(&mut chunk) {
    Ok(0) => true,
    Ok(n) => {
      bytes.extend_from_slice(&chunk[..n]);
      false
    }
    Err(error) if error.kind() == io::ErrorKind::WouldBlock => false,
    Err(error) => panic!("{error}"),
  });
  bytes
}

/// Asks the drag the shell started for `kind`, as another program would.
fn read_started(fake: &Fake, event_loop: &mut EventLoop, kind: &'static str) -> Vec<u8> {
  read_all(event_loop, ask_started(fake, kind))
}

/// As [`read_started`], leaving the reading to the test.
fn ask_started(fake: &Fake, kind: &'static str) -> std::os::unix::net::UnixStream {
  let (sent, received) = std::sync::mpsc::channel();
  fake.run(move |state| sent.send(state.read_started(kind)).expect("the test waits"));
  received.recv().expect("a stream")
}

/// A drag of `text` gone out of its window, for other programs to read.
fn dragged_out(text: &str) -> (Fake, EventLoop, Cx) {
  let (fake, mut event_loop, cx) = dnd_bars(|_| {
    let content = DragContent::Text(text.to_owned());
    let source = Button::new(Text::new("drag")).drag_content(Some(content));
    (source, Button::new(Text::new("other")))
  });
  fake.run(|state| state.press_out(0, (10.0, 10.0), (10.0, -20.0)));
  wait(&mut event_loop, "the drag", |_| {
    fake.log().iter().any(|line| line.starts_with("start_drag"))
  });
  (fake, event_loop, cx)
}

/// More than a pipe or a socket holds, and no two parts of it alike.
fn long_text() -> String {
  (0..200_000).map(|n| format!("{n},")).collect()
}

#[test]
fn a_program_that_stops_reading_never_blocks_the_shell_and_later_gets_the_rest() {
  let text = long_text();
  let (fake, mut event_loop, cx) = dragged_out(&text);
  let stream = ask_started(&fake, "UTF8_STRING");
  // Lets go of the stream in the end, so a shell that blocks fails the
  // test instead of hanging it.
  let spare = stream.try_clone().expect("a second handle");
  let (finished, rescue) = std::sync::mpsc::channel::<()>();
  let rescuer = std::thread::spawn(move || {
    if rescue.recv_timeout(Duration::from_secs(3)).is_err() {
      let _ = spare.shutdown(std::net::Shutdown::Both);
    }
  });
  let start = Instant::now();
  run_for(&mut event_loop, Duration::from_millis(100));
  assert!(
    start.elapsed() < Duration::from_secs(2),
    "the shell blocked"
  );
  asleep_after(&mut event_loop);
  let read = read_all(&mut event_loop, stream);
  assert!(read == text.as_bytes(), "read {} bytes", read.len());
  asleep_after(&mut event_loop);
  drop(finished);
  let _ = rescuer.join();
  cx.owner().dispose();
}

#[test]
fn a_program_reading_into_a_regular_file_gets_everything_and_a_full_disk_is_logged() {
  let text = long_text();
  let (fake, mut event_loop, cx) = dragged_out(&text);
  let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
    .join(format!("read-into-{}.txt", std::process::id()));
  let file = std::fs::File::create(&path).expect("a file");
  fake.run(move |state| state.read_started_into("UTF8_STRING", file));
  wait(&mut event_loop, "the file", |_| {
    std::fs::metadata(&path).is_ok_and(|file| file.len() == text.len() as u64)
  });
  let written = std::fs::read(&path).expect("the file");
  let _ = std::fs::remove_file(&path);
  assert!(written == text.as_bytes());

  // Every write to `/dev/full` fails, as on a full disk.
  let full = std::fs::File::options().write(true).open("/dev/full");
  let full = full.expect("/dev/full");
  let logs = capture_logs(|| {
    fake.run(move |state| state.read_started_into("UTF8_STRING", full));
    run_for(&mut event_loop, Duration::from_millis(100));
  });
  assert!(logs.contains("No space left on device"), "{logs}");
  cx.owner().dispose();
}

#[test]
fn past_64_unfinished_reads_the_oldest_is_dropped_and_finished_ones_dont_count() {
  let text = long_text();
  let (fake, mut event_loop, cx) = dragged_out(&text);
  let oldest = ask_started(&fake, "UTF8_STRING");
  let second = ask_started(&fake, "UTF8_STRING");
  for _ in 0..64 {
    let read = read_started(&fake, &mut event_loop, "UTF8_STRING");
    assert_eq!(read.len(), text.len());
  }
  let logs = capture_logs(|| {
    let _stuck: Vec<_> = (0..63).map(|_| ask_started(&fake, "UTF8_STRING")).collect();
    run_for(&mut event_loop, Duration::from_millis(100));
    let cut = read_all(&mut event_loop, oldest);
    assert!(cut.len() < text.len(), "the oldest was let go");
    let whole = read_all(&mut event_loop, second);
    assert_eq!(whole.len(), text.len(), "the next oldest was kept");
  });
  assert_eq!(
    logs.matches("unfinished clipboard reads").count(),
    1,
    "{logs}"
  );
  run_for(&mut event_loop, Duration::from_millis(30));
  asleep_after(&mut event_loop);
  cx.owner().dispose();
}

#[test]
fn a_drag_leaving_its_window_offers_its_text_and_ends_when_taken() {
  let ends: Rc<RefCell<Vec<bool>>> = Rc::default();
  let (fake, mut event_loop, cx) = dnd_bars(|_| {
    let ends = Rc::clone(&ends);
    let source = Button::new(Text::new("drag"))
      .drag_content(Some(DragContent::Text(String::from("hello"))))
      .on_drag(move |_, drag| {
        if drag.phase == DragPhase::End {
          ends.borrow_mut().push(drag.dropped);
        }
      });
    (source, Button::new(Text::new("other")))
  });
  fake.run(|state| state.press_out(0, (10.0, 10.0), (10.0, -20.0)));
  let started = format!(
    "start_drag {} text/plain;charset=utf-8,UTF8_STRING,application/x-crabshell-drag",
    press_serial(&fake, &mut event_loop)
  );
  logged(&fake, &mut event_loop, &started);
  fake.run(|state| state.pointer_leave(0));
  run_for(&mut event_loop, Duration::from_millis(30));
  assert!(ends.borrow().is_empty(), "the leave doesn't end it");

  assert_eq!(
    read_started(&fake, &mut event_loop, "UTF8_STRING"),
    b"hello"
  );
  let private = read_started(&fake, &mut event_loop, "application/x-crabshell-drag");
  assert!(private.is_empty(), "the private type sends nothing");
  fake.run(|state| state.take_started());
  wait(&mut event_loop, "the end", |_| !ends.borrow().is_empty());
  assert_eq!(*ends.borrow(), [true]);
  logged(&fake, &mut event_loop, "source destroyed");
  cx.owner().dispose();
}

#[test]
fn a_typed_drag_crosses_from_one_window_to_a_button_in_another() {
  typed_drag_across(false);
}

/// The source's `dnd_drop_performed` may come before the target's drop.
#[test]
fn a_typed_drag_crosses_whichever_drop_event_comes_first() {
  typed_drag_across(true);
}

fn typed_drag_across(source_first: bool) {
  let ends: Rc<RefCell<Vec<bool>>> = Rc::default();
  let drops: Rc<RefCell<Vec<u32>>> = Rc::default();
  let mut hovered = None;
  let (fake, mut event_loop, cx) = dnd_bars(|cx| {
    let (ends, drops) = (Rc::clone(&ends), Rc::clone(&drops));
    let lit = cx.signal(false);
    hovered = Some(lit);
    let source = Button::new(Text::new("drag"))
      .drag_data(Some(7_u32))
      .on_drag(move |_, drag| {
        if drag.phase == DragPhase::End {
          ends.borrow_mut().push(drag.dropped);
        }
      });
    let target = Button::new(Text::new("in"))
      .on_drop(move |_, value: u32| drops.borrow_mut().push(value))
      .drop_hovered(lit);
    (source, target)
  });
  let hovered = hovered.expect("built");
  fake.run(|state| state.press_out(0, (10.0, 10.0), (10.0, 40.0)));
  let started = format!(
    "start_drag {} application/x-crabshell-drag",
    press_serial(&fake, &mut event_loop)
  );
  logged(&fake, &mut event_loop, &started);
  fake.run(|state| {
    state.pointer_leave(0);
    state.drag_enter(1, (50.0, 10.0), None);
  });
  logged(
    &fake,
    &mut event_loop,
    "accept application/x-crabshell-drag",
  );
  assert!(hovered.get());
  fake.run(move |state| match source_first {
    true => state.drag_drop_source_first(),
    false => state.drag_drop(),
  });
  wait(&mut event_loop, "the drop", |_| !drops.borrow().is_empty());
  assert_eq!(*drops.borrow(), [7]);
  assert_eq!(*ends.borrow(), [true]);
  assert!(!hovered.get());
  logged(&fake, &mut event_loop, "finish");
  asleep_after(&mut event_loop);
  cx.owner().dispose();
}

/// A source removed mid-drag cancels the drag, and the finger the
/// compositor's drag took is let go, so the next tap clicks.
#[test]
fn a_source_removed_mid_drag_cancels_the_drag() {
  let mut knobs = None;
  let (fake, mut event_loop, cx) = dnd_bars(|cx| {
    let (on, clicks) = (cx.signal(true), cx.signal(0_u32));
    knobs = Some((on, clicks));
    let source = Button::new(Text::new("drag"))
      .drag_data(Some(7_u32))
      .on_click(move |_| clicks.update(|n| *n += 1))
      .visible(move || on.get());
    (source, Button::new(Text::new("other")))
  });
  let (shown, clicks) = knobs.expect("built");
  for touch in [false, true] {
    fake.clear();
    shown.set(true);
    frames_any(&mut event_loop);
    fake.run(move |state| match touch {
      true => state.touch_out(0, (10.0, 10.0), (10.0, 40.0)),
      false => state.press_out(0, (10.0, 10.0), (10.0, 40.0)),
    });
    let started = format!(
      "start_drag {} application/x-crabshell-drag",
      press_serial(&fake, &mut event_loop)
    );
    logged(&fake, &mut event_loop, &started);
    shown.set(false);
    logged(&fake, &mut event_loop, "source destroyed");
  }
  shown.set(true);
  frames_any(&mut event_loop);
  fake.run(|state| state.tap((10.0, 10.0), 0.0, false));
  wait(&mut event_loop, "the tap's click", |_| clicks.get() == 1);
  cx.owner().dispose();
}

/// Lets a change reach the windows.
fn frames_any(event_loop: &mut EventLoop) {
  run_for(event_loop, Duration::from_millis(30));
}

#[test]
fn a_drag_back_over_its_own_window_still_moves_its_button() {
  let moves: Rc<RefCell<Vec<(DragPhase, f32)>>> = Rc::default();
  let (fake, mut event_loop, cx) = dnd_bars(|_| {
    let moves = Rc::clone(&moves);
    let source = Button::new(Text::new("drag"))
      .drag_data(Some(7_u32))
      .on_drag(move |_, drag| moves.borrow_mut().push((drag.phase, drag.position.x)));
    (source, Button::new(Text::new("other")))
  });
  fake.run(|state| state.press_out(0, (10.0, 10.0), (10.0, 40.0)));
  let started = format!(
    "start_drag {} application/x-crabshell-drag",
    press_serial(&fake, &mut event_loop)
  );
  logged(&fake, &mut event_loop, &started);
  moves.borrow_mut().clear();
  fake.run(|state| {
    state.pointer_leave(0);
    state.drag_enter(0, (60.0, 10.0), None);
    state.drag_motion((80.0, 10.0));
  });
  wait(&mut event_loop, "the moves back", |_| {
    moves.borrow().len() == 2
  });
  assert_eq!(
    *moves.borrow(),
    [(DragPhase::Move, 60.0), (DragPhase::Move, 80.0)]
  );
  fake.run(|state| state.drag_drop());
  logged(&fake, &mut event_loop, "cancel");
  wait(&mut event_loop, "the end", |_| moves.borrow().len() == 3);
  assert_eq!(moves.borrow()[2], (DragPhase::End, 80.0));
  cx.owner().dispose();
}

#[test]
fn a_drop_from_a_program_that_never_closes_its_pipe_goes_at_the_next_drop() {
  let dropped = Dropped::default();
  let (fake, mut event_loop, cx) = dnd_bars(|cx| {
    let target = content_target(&dropped, cx.signal(false));
    (target, Button::new(Text::new("other")))
  });
  fake.run(|state| state.stuck_drag_enter(0, (50.0, 10.0), "UTF8_STRING", b"stuck".to_vec()));
  logged(&fake, &mut event_loop, "accept UTF8_STRING");
  fake.run(|state| state.drag_drop());
  logged(&fake, &mut event_loop, "receive UTF8_STRING");
  run_for(&mut event_loop, Duration::from_millis(30));
  assert!(dropped.borrow().is_empty(), "the pipe never ended");

  fake.clear();
  fake.run(|state| {
    let types: &[&str] = &["UTF8_STRING"];
    state.drag_enter(0, (50.0, 10.0), Some((types, b"hi".to_vec())));
  });
  logged(&fake, &mut event_loop, "accept UTF8_STRING");
  fake.run(|state| state.drag_drop());
  wait(&mut event_loop, "the text", |_| {
    !dropped.borrow().is_empty()
  });
  assert_eq!(*dropped.borrow(), [DragContent::Text(String::from("hi"))]);
  let (sent, received) = std::sync::mpsc::channel();
  fake.run(move |state| {
    sent
      .send(state.stuck_pipe_closed())
      .expect("the test waits")
  });
  assert!(
    received.recv().expect("an answer"),
    "the stuck read was let go"
  );
  cx.owner().dispose();
}

#[test]
fn a_target_hidden_under_a_still_drag_withdraws_the_accept() {
  let dropped = Dropped::default();
  let mut knobs = None;
  let (fake, mut event_loop, cx) = dnd_bars(|cx| {
    let (on, lit) = (cx.signal(true), cx.signal(false));
    knobs = Some((on, lit));
    let target = content_target(&dropped, lit).visible(move || on.get());
    (target, Button::new(Text::new("other")))
  });
  let (shown, hovered) = knobs.expect("built");
  fake.run(|state| {
    let types: &[&str] = &["text/uri-list"];
    state.drag_enter(0, (50.0, 10.0), Some((types, b"file:///a".to_vec())));
  });
  logged(&fake, &mut event_loop, "accept text/uri-list");
  assert!(hovered.get());
  shown.set(false);
  logged(&fake, &mut event_loop, "accept none");
  assert!(!hovered.get());
  fake.run(|state| state.drag_drop());
  logged(&fake, &mut event_loop, "cancel");
  run_for(&mut event_loop, Duration::from_millis(30));
  assert!(dropped.borrow().is_empty());
  cx.owner().dispose();
}

/// A drag of the shell's dropped on a program that never finishes
/// doesn't make the next drag offering the private type count as its own.
#[test]
fn a_private_type_drag_after_a_drop_never_finished_is_another_programs() {
  let dropped = Dropped::default();
  let (fake, mut event_loop, cx) = dnd_bars(|cx| {
    let source = Button::new(Text::new("drag")).drag_data(Some(7_u32));
    (source, content_target(&dropped, cx.signal(false)))
  });
  fake.run(|state| state.press_out(0, (10.0, 10.0), (10.0, 40.0)));
  let started = format!(
    "start_drag {} application/x-crabshell-drag",
    press_serial(&fake, &mut event_loop)
  );
  logged(&fake, &mut event_loop, &started);
  fake.run(|state| {
    state.pointer_leave(0);
    state.drop_started();
    let types: &[&str] = &["application/x-crabshell-drag", "UTF8_STRING"];
    state.drag_enter(1, (50.0, 10.0), Some((types, b"other".to_vec())));
  });
  logged(&fake, &mut event_loop, "accept UTF8_STRING");
  fake.run(|state| state.drag_drop());
  wait(&mut event_loop, "the text", |_| {
    !dropped.borrow().is_empty()
  });
  assert_eq!(
    *dropped.borrow(),
    [DragContent::Text(String::from("other"))]
  );
  cx.owner().dispose();
}

#[test]
fn a_content_sized_panel_configures_and_resizes_without_a_geometry_signal() {
  let (_fake, mut event_loop) = connect(Globals::default());
  let cx = Cx::new(Runtime::current().new_owner());
  let big = cx.signal(false);
  let pill = PanelWindow::new(&Output::new("FAKE-1"))
    .anchors(Edge::Bottom)
    .fit_content(true)
    .child(
      Row::new()
        .padding(6, 10)
        .child(Icon::new("x").size(move || if big.get() { 40 } else { 20 })),
    );
  let bar = PanelWindow::new(&Output::new("FAKE-1"))
    .anchors(Edge::Top | Edge::Left | Edge::Right)
    .fit_content(true)
    .child(
      Row::new()
        .padding(4, 8)
        .child(Icon::new("x").size(move || if big.get() { 36 } else { 22 })),
    );
  let pill_id = event_loop.platform().add_window(Window::new(&cx, pill));
  let bar_id = event_loop.platform().add_window(Window::new(&cx, bar));
  wait(&mut event_loop, "both panels' first frame", |event_loop| {
    [pill_id, bar_id].into_iter().all(|id| {
      event_loop
        .platform()
        .window_info(id)
        .is_some_and(|info| info.commits >= 1)
    })
  });
  assert_eq!(
    event_loop
      .platform()
      .window_info(pill_id)
      .expect("pill")
      .size,
    Some((40, 32)),
    "first frame already sized to content"
  );
  assert_eq!(
    event_loop.platform().window_info(bar_id).expect("bar").size,
    Some((640, 30)),
    "compositor width, content height"
  );

  let (pill_before, bar_before) = (
    event_loop
      .platform()
      .window_info(pill_id)
      .expect("pill")
      .commits,
    event_loop
      .platform()
      .window_info(bar_id)
      .expect("bar")
      .commits,
  );
  big.set(true);
  wait(&mut event_loop, "both panels resized", |event_loop| {
    event_loop
      .platform()
      .window_info(pill_id)
      .is_some_and(|info| info.commits > pill_before)
      && event_loop
        .platform()
        .window_info(bar_id)
        .is_some_and(|info| info.commits > bar_before)
  });
  assert_eq!(
    event_loop
      .platform()
      .window_info(pill_id)
      .expect("pill")
      .size,
    Some((60, 52)),
    "grew atomically when content did"
  );
  assert_eq!(
    event_loop.platform().window_info(bar_id).expect("bar").size,
    Some((640, 44))
  );
  cx.owner().dispose();
}

#[test]
fn an_unconfigured_popup_waits_for_configure_before_loading_its_image() {
  let fixtures =
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../crabshell-render/tests/fixtures");
  let (fake, mut event_loop) = connect(Globals::default());
  let cx = Cx::new(Runtime::current().new_owner());
  let other_status = cx.signal(ImageStatus::Empty);
  let other_src = cx.signal(std::path::PathBuf::new());
  let popup_status = cx.signal(ImageStatus::Empty);
  let stripes = fixtures.join("stripes.png");
  let bands = fixtures.join("bands.png");
  let popup_pic = bands.clone();
  let panel = PanelWindow::new(&Output::new("FAKE-1"))
    .anchors(Edge::Top | Edge::Left)
    .width(100)
    .height(30)
    .child(
      Row::new()
        .child(
          Image::new(move || other_src.get())
            .width(20)
            .height(20)
            .visible(false)
            .status(other_status),
        )
        .child(Button::new(Text::new("go")).on_click(move |cx| {
          let pic = popup_pic.clone();
          cx.open_popup(move |_| {
            PopupWindow::new().child(
              Image::new(pic)
                .width(20)
                .height(20)
                .visible(false)
                .status(popup_status),
            )
          });
        })),
    );
  let btn_id = event_loop.platform().add_window(Window::new(&cx, panel));
  frames(&mut event_loop, btn_id, 1);
  // Click the button to open the popup and change `other_src` in the same turn.
  {
    let win = event_loop
      .platform()
      .windows()
      .find(|(id, _)| *id == btn_id)
      .expect("btn")
      .1;
    win.pointer_motion(crabshell_ui::Point::new(10.0, 10.0));
    win.pointer_button(crabshell_ui::PointerButton::Left, true);
    win.pointer_button(crabshell_ui::PointerButton::Left, false);
  }
  other_src.set(stripes);
  event_loop
    .dispatch(Some(Duration::from_millis(0)))
    .expect("dispatched");
  assert_eq!(
    other_status.get_untracked(),
    ImageStatus::Ready,
    "the configured window's hidden image still loaded"
  );
  assert_eq!(
    popup_status.get_untracked(),
    ImageStatus::Loading,
    "the unconfigured popup didn't waste a 1x1 decode before configure"
  );

  // Once the compositor receives and configures the popup, its hidden image loads.
  logged(&fake, &mut event_loop, "popup");
  assert_eq!(
    popup_status.get_untracked(),
    ImageStatus::Loading,
    "still Loading until configure arrives"
  );
  fake.run(|state| state.configure_popups());
  wait(&mut event_loop, "popup image ready after configure", |_| {
    popup_status.get_untracked() == ImageStatus::Ready
  });
  cx.owner().dispose();
}

#[test]
fn a_status_told_on_the_last_pass_draws_affected_windows_in_the_same_turn() {
  let fixtures =
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../crabshell-render/tests/fixtures");
  let (_fake, mut event_loop) = connect(Globals::default());
  let cx = Cx::new(Runtime::current().new_owner());
  let step = cx.signal(0_u32);
  let rect_a = cx.signal(Rect::default());
  let status = cx.signal(ImageStatus::Empty);
  let stripes = fixtures.join("stripes.png");
  // Drive `PASSES` (4) passes in a single iteration by chaining geometry
  // updates across two panels so the watched image source changes on the
  // final pass, then check that a third window reading `status` draws in
  // the exact same dispatch without waiting for another wakeup.
  let trigger = cx.signal(false);
  let box_b = cx.signal(Rect::default());
  let box_c = cx.signal(Rect::default());
  let box_d = cx.signal(Rect::default());
  let src = cx.signal(std::path::PathBuf::new());
  // Add windows in reverse dependency order (`watcher`, `loader`, `d`, `c`,
  // `b`, `a`) so each `geometry` feedback takes one full pass: `a` on pass
  // 0, `b` on pass 1, `c` on pass 2, and `d` on pass 3 (the last pass of
  // `PASSES`), setting `src` right before `load_waiting_images` at the end
  // of the turn.
  cx.effect(move || {
    if trigger.get() && rect_a.get().width > 20.0 && step.get_untracked() == 0 {
      step.set(1);
    }
  });
  cx.effect(move || {
    if step.get() == 1 && box_b.get().width > 20.0 {
      step.set(2);
    }
  });
  cx.effect(move || {
    if step.get() == 2 && box_c.get().width > 20.0 {
      step.set(3);
    }
  });
  cx.effect(move || {
    if step.get() == 3 && box_d.get().width > 20.0 {
      step.set(4);
      src.set(stripes.clone());
    }
  });
  let mk = |w_fn: Box<dyn Fn() -> f32>, geo: crabshell_reactive::Signal<Rect>| {
    PanelWindow::new(&Output::new("FAKE-1"))
      .anchors(Edge::Top | Edge::Left)
      .width(100)
      .height(30)
      .child(
        Row::new().child(
          Row::new()
            .geometry(geo)
            .style(move || Style::new().width(w_fn()).height(20.0)),
        ),
      )
  };
  let watcher = event_loop.platform().add_window(Window::new(
    &cx,
    PanelWindow::new(&Output::new("FAKE-1"))
      .anchors(Edge::Top | Edge::Left)
      .width(40)
      .height(40)
      .style(move || {
        let color = if status.get() == ImageStatus::Ready {
          Color::rgb(0, 200, 0)
        } else {
          Color::rgb(200, 0, 0)
        };
        Style::new().background(color)
      }),
  ));
  let loader = event_loop.platform().add_window(Window::new(
    &cx,
    PanelWindow::new(&Output::new("FAKE-1"))
      .anchors(Edge::Top | Edge::Left)
      .width(40)
      .height(40)
      .child(
        Image::new(move || src.get())
          .width(20)
          .height(20)
          .status(status),
      ),
  ));
  let d = event_loop.platform().add_window(Window::new(
    &cx,
    mk(
      Box::new(move || if step.get() >= 3 { 40.0 } else { 10.0 }),
      box_d,
    ),
  ));
  let c = event_loop.platform().add_window(Window::new(
    &cx,
    mk(
      Box::new(move || if step.get() >= 2 { 40.0 } else { 10.0 }),
      box_c,
    ),
  ));
  let b = event_loop.platform().add_window(Window::new(
    &cx,
    mk(
      Box::new(move || if step.get() >= 1 { 40.0 } else { 10.0 }),
      box_b,
    ),
  ));
  let a = event_loop.platform().add_window(Window::new(
    &cx,
    mk(
      Box::new(move || if trigger.get() { 40.0 } else { 10.0 }),
      rect_a,
    ),
  ));
  wait(&mut event_loop, "all panels' first frames", |event_loop| {
    [a, b, c, d, loader, watcher].into_iter().all(|id| {
      event_loop
        .platform()
        .window_info(id)
        .is_some_and(|info| info.commits >= 1)
    })
  });
  // Ensure every frame callback is back so `watcher` is free to draw.
  run_for(&mut event_loop, Duration::from_millis(20));
  let before = event_loop
    .platform()
    .window_info(watcher)
    .expect("watcher")
    .commits;
  trigger.set(true);
  event_loop
    .dispatch(Some(Duration::from_millis(0)))
    .expect("one turn");
  assert_eq!(status.get_untracked(), ImageStatus::Ready);
  let after = event_loop
    .platform()
    .window_info(watcher)
    .expect("watcher")
    .commits;
  assert!(
    after > before,
    "watcher drew in the same turn (commits {before} -> {after})"
  );
  cx.owner().dispose();
}

/// A 200 by 30 bar on the fake output, at the top-left, drawn with
/// `renderer` when given.
fn drawn_bar(
  cx: &Cx,
  renderer: Option<Box<dyn Fn() -> RenderBackend>>,
  visible: Option<crabshell_reactive::Signal<bool>>,
) -> Window {
  let mut bar = PanelWindow::new(&Output::new("FAKE-1"))
    .anchors(Edge::Top | Edge::Left)
    .width(200)
    .height(30)
    .style(Style::new().background(Color::rgb(30, 80, 180)));
  if let Some(renderer) = renderer {
    bar = bar.renderer(renderer);
  }
  if let Some(visible) = visible {
    bar = bar.visible(move || visible.get());
  }
  Window::new(cx, bar)
}

/// Dispatches until windows `ids` have each committed a frame.
fn drawn(event_loop: &mut EventLoop, ids: &[WindowId]) {
  wait(event_loop, "the first frames", |event_loop| {
    ids.iter().all(|&id| drawn_with(event_loop, id).1 > 0)
  });
}

/// What window `id` asked to be drawn with, and the frames it committed.
fn drawn_with(event_loop: &mut EventLoop, id: WindowId) -> (Option<RenderBackend>, u64) {
  let info = event_loop.platform().window_info(id).expect("the window");
  (info.renderer, info.commits)
}

/// What window `id` drew with at its last pass.
fn backend(event_loop: &mut EventLoop, id: WindowId) -> Option<RenderBackend> {
  let info = event_loop.platform().window_info(id).expect("the window");
  info.backend
}

/// Asserts window `id`'s last frame repainted the whole 200 by 30 bar.
fn repainted_whole(event_loop: &mut EventLoop, id: WindowId) {
  let info = event_loop.platform().window_info(id).expect("the window");
  let whole: Vec<(u32, u32)> = info
    .last_damage
    .iter()
    .map(|rect| (rect.width, rect.height))
    .collect();
  assert_eq!(whole, [(200, 30)], "the whole bar");
}

/// Dispatches until no helper thread opens the GPU device, which takes
/// seconds on a busy machine.
fn settled(event_loop: &mut EventLoop) {
  let deadline = Instant::now() + Duration::from_secs(30);
  while event_loop.platform().gpu_opening() {
    assert!(Instant::now() < deadline, "the GPU device never opened");
    event_loop
      .dispatch(Some(Duration::from_millis(5)))
      .expect("the connection works");
  }
}

/// Once the GPU device is open, dispatches until window `id` draws on it
/// and asserts that frame repainted the whole bar. Without one, asserts
/// it stays on the CPU.
fn on_the_gpu(event_loop: &mut EventLoop, id: WindowId) {
  // The pass that sees the window ask for the GPU starts opening it.
  wait(event_loop, "the window to ask for the GPU", |event_loop| {
    drawn_with(event_loop, id).0 == Some(RenderBackend::Gpu)
  });
  settled(event_loop);
  if !event_loop.platform().gpu_open() {
    run_for(event_loop, Duration::from_millis(30));
    assert_eq!(backend(event_loop, id), Some(RenderBackend::Cpu));
    return;
  }
  wait(event_loop, "the GPU frame", |event_loop| {
    backend(event_loop, id) == Some(RenderBackend::Gpu)
  });
  repainted_whole(event_loop, id);
}

#[test]
fn a_windows_own_renderer_beats_the_default_and_a_change_repaints_only_it() {
  let (_fake, mut event_loop) = connect(Globals::default());
  let cx = Cx::new(Runtime::current().new_owner());
  let gpu = cx.signal(false);
  let pick = move || {
    if gpu.get() {
      RenderBackend::Gpu
    } else {
      RenderBackend::Cpu
    }
  };
  let picker = drawn_bar(&cx, Some(Box::new(pick)), None);
  let picker = event_loop.platform().add_window(picker);
  let bar = event_loop.platform().add_window(drawn_bar(&cx, None, None));
  drawn(&mut event_loop, &[picker, bar]);
  run_for(&mut event_loop, Duration::from_millis(20));
  assert_eq!(drawn_with(&mut event_loop, bar).0, Some(RenderBackend::Cpu));

  gpu.set(true);
  let (_, bar_commits) = drawn_with(&mut event_loop, bar);
  on_the_gpu(&mut event_loop, picker);
  run_for(&mut event_loop, Duration::from_millis(30));
  assert_eq!(
    drawn_with(&mut event_loop, picker).0,
    Some(RenderBackend::Gpu)
  );
  assert_eq!(
    drawn_with(&mut event_loop, bar),
    (Some(RenderBackend::Cpu), bar_commits),
    "the bar keeps the default and draws nothing"
  );

  // The default moves only the windows without their own.
  event_loop.platform().set_renderer(RenderBackend::Gpu);
  let (_, picker_commits) = drawn_with(&mut event_loop, picker);
  on_the_gpu(&mut event_loop, bar);
  run_for(&mut event_loop, Duration::from_millis(30));
  assert_eq!(drawn_with(&mut event_loop, bar).0, Some(RenderBackend::Gpu));
  assert_eq!(
    drawn_with(&mut event_loop, picker).1,
    picker_commits,
    "the picker asked for the GPU already"
  );

  // The default it has already changes nothing.
  event_loop.platform().set_renderer(RenderBackend::Gpu);
  let before = (
    drawn_with(&mut event_loop, bar),
    drawn_with(&mut event_loop, picker),
  );
  run_for(&mut event_loop, Duration::from_millis(30));
  assert_eq!(
    (
      drawn_with(&mut event_loop, bar),
      drawn_with(&mut event_loop, picker),
    ),
    before
  );
  cx.owner().dispose();
}

#[test]
fn a_forced_renderer_beats_every_windows_own() {
  let (_fake, mut event_loop) = connect(Globals::default());
  let cx = Cx::new(Runtime::current().new_owner());
  let picker = drawn_bar(&cx, Some(Box::new(|| RenderBackend::Gpu)), None);
  let picker = event_loop.platform().add_window(picker);
  event_loop
    .platform()
    .force_renderer(Some(RenderBackend::Cpu));
  frames(&mut event_loop, picker, 1);
  assert_eq!(
    drawn_with(&mut event_loop, picker).0,
    Some(RenderBackend::Cpu)
  );
  assert!(!event_loop.platform().gpu_wanted());

  event_loop.platform().force_renderer(None);
  on_the_gpu(&mut event_loop, picker);
  assert_eq!(
    drawn_with(&mut event_loop, picker).0,
    Some(RenderBackend::Gpu)
  );
  cx.owner().dispose();
}

#[test]
fn the_gpu_device_closes_once_no_shown_window_draws_on_it() {
  let (_fake, mut event_loop) = connect(Globals::default());
  let cx = Cx::new(Runtime::current().new_owner());
  let open = cx.signal(true);
  let picker = drawn_bar(&cx, Some(Box::new(|| RenderBackend::Gpu)), Some(open));
  let picker = event_loop.platform().add_window(picker);
  let bar = event_loop.platform().add_window(drawn_bar(&cx, None, None));
  drawn(&mut event_loop, &[picker, bar]);
  assert!(event_loop.platform().gpu_wanted());
  settled(&mut event_loop);
  // With the `gpu` feature and an adapter, the device is open now.
  let usable = event_loop.platform().gpu_open();
  assert!(cfg!(feature = "gpu") || !usable);

  open.set(false);
  wait(&mut event_loop, "the picker to hide", |event_loop| {
    !event_loop
      .platform()
      .window_info(picker)
      .expect("the picker")
      .shown
  });
  assert!(
    !event_loop.platform().gpu_wanted(),
    "the bar draws on the CPU"
  );
  assert!(!event_loop.platform().gpu_open(), "no device is held");

  // Shown again, it opens a new one.
  open.set(true);
  frames(&mut event_loop, picker, 1);
  assert!(event_loop.platform().gpu_wanted());
  on_the_gpu(&mut event_loop, picker);
  assert_eq!(event_loop.platform().gpu_open(), usable);
  cx.owner().dispose();
}

#[test]
fn a_gpu_window_draws_on_the_cpu_until_the_device_opens_then_repaints_whole_once() {
  let (_fake, mut event_loop) = connect(Globals::default());
  let cx = Cx::new(Runtime::current().new_owner());
  let picker = drawn_bar(&cx, Some(Box::new(|| RenderBackend::Gpu)), None);
  let picker = event_loop.platform().add_window(picker);
  let bar = event_loop.platform().add_window(drawn_bar(&cx, None, None));
  drawn(&mut event_loop, &[picker, bar]);
  assert_eq!(
    backend(&mut event_loop, picker),
    Some(RenderBackend::Cpu),
    "its first frame waits for nothing"
  );
  assert_eq!(event_loop.platform().gpu_opening(), cfg!(feature = "gpu"));
  run_for(&mut event_loop, Duration::from_millis(5));
  let (picker_commits, bar_commits) = (
    drawn_with(&mut event_loop, picker).1,
    drawn_with(&mut event_loop, bar).1,
  );

  // Only the helper wakes the loop, once it is done.
  let started = Instant::now();
  while event_loop.platform().gpu_opening() && started.elapsed() < Duration::from_secs(30) {
    event_loop
      .dispatch(Some(Duration::from_secs(30)))
      .expect("the connection works");
  }
  assert!(
    started.elapsed() < Duration::from_secs(30),
    "the helper never woke the loop"
  );
  if event_loop.platform().gpu_open() {
    wait(&mut event_loop, "the GPU frame", |event_loop| {
      backend(event_loop, picker) == Some(RenderBackend::Gpu)
    });
    assert_eq!(
      drawn_with(&mut event_loop, picker).1,
      picker_commits + 1,
      "one frame on the GPU"
    );
    repainted_whole(&mut event_loop, picker);
  }
  asleep_after(&mut event_loop);
  assert_eq!(
    drawn_with(&mut event_loop, bar),
    (Some(RenderBackend::Cpu), bar_commits),
    "the bar draws nothing"
  );
  cx.owner().dispose();
}

#[test]
fn a_device_given_up_while_opening_leaves_nothing_to_wake_the_loop() {
  let (_fake, mut event_loop) = connect(Globals::default());
  let cx = Cx::new(Runtime::current().new_owner());
  let open = cx.signal(true);
  let picker = drawn_bar(&cx, Some(Box::new(|| RenderBackend::Gpu)), Some(open));
  let picker = event_loop.platform().add_window(picker);
  drawn(&mut event_loop, &[picker]);
  open.set(false);
  wait(&mut event_loop, "the picker to hide", |event_loop| {
    !event_loop
      .platform()
      .window_info(picker)
      .expect("the picker")
      .shown
  });
  assert!(!event_loop.platform().gpu_opening());
  assert!(!event_loop.platform().gpu_open());
  // Longer than an open takes: its helper finishes in this time, unheard.
  run_for(&mut event_loop, Duration::from_millis(50));
  let (start, iterations) = (Instant::now(), event_loop.platform().stats().iterations);
  event_loop
    .dispatch(Some(Duration::from_secs(3)))
    .expect("the connection works");
  assert!(start.elapsed() >= Duration::from_secs(3), "woken early");
  assert_eq!(event_loop.platform().stats().iterations, iterations + 1);
  assert!(!event_loop.platform().gpu_open(), "no device is held");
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

/// `mask_content` sends the region the content draws before the commit
/// of the frame that draws it, and again as the content moves.
#[test]
fn a_content_mask_goes_out_with_the_frame_that_draws_it() {
  let (fake, mut event_loop) = connect(Globals {
    toplevels: true,
    ..Globals::default()
  });
  let cx = Cx::new(Runtime::current().new_owner());
  let x = cx.signal(10_i32);
  let body = Stack::new().style(move || {
    Style::new()
      .left(x.get() as f32)
      .top(10.0)
      .width(100.0)
      .height(40.0)
      .background(Color::rgb(0x20, 0x20, 0x20))
  });
  let panel = PanelWindow::new(&Output::new("FAKE-1"))
    .anchors(Edge::Top)
    .width(400)
    .height(100)
    .mask_content(true)
    .child(Stack::new().style(Style::new().grow(1.0)).child(body));
  let id = event_loop.platform().add_window(Window::new(&cx, panel));
  let input = |at: i32| format!("input [[{at}, 10, 100, 40]]");
  // The fake logs what it has handled, so wait for the commit after it.
  let sent_then_committed = |fake: &Fake, at: i32| {
    let log = fake.log();
    let sent = log.iter().position(|line| *line == input(at));
    sent.is_some_and(|sent| log[sent..].iter().any(|line| line == "layer commit"))
  };
  frames(&mut event_loop, id, 1);
  wait(&mut event_loop, "the first mask", |_| {
    sent_then_committed(&fake, 10)
  });
  for at in [60, 200] {
    fake.clear();
    x.set(at);
    wait(&mut event_loop, "the moved mask", |_| {
      sent_then_committed(&fake, at)
    });
    let log = fake.log();
    let commits = log.iter().filter(|line| *line == "layer commit").count();
    assert_eq!(commits, 1, "the frame's own commit carries it: {log:?}");
  }
}

/// A 200 by 100 panel on `FAKE-1` shown while `visible`, writing `shown`.
fn hidden_panel(
  cx: &Cx,
  event_loop: &mut EventLoop,
  visible: crabshell_reactive::Signal<bool>,
  shown: crabshell_reactive::Signal<bool>,
) -> WindowId {
  let panel = PanelWindow::new(&Output::new("FAKE-1"))
    .anchors(Edge::Top)
    .width(200)
    .height(100)
    .visible(move || visible.get())
    .exit(Duration::from_millis(50))
    .shown(shown)
    .style(Style::new().background(Color::rgb(0x20, 0x20, 0x20)));
  event_loop.platform().add_window(Window::new(cx, panel))
}

/// `visible` takes the layer surface away once the exit passed, keeping
/// the window, and gives it a new one; `shown` turns true once the
/// compositor shows a frame and false only after it handled the destroy.
#[test]
fn a_hidden_panel_has_no_layer_surface_and_shown_follows_the_compositor() {
  let (fake, mut event_loop) = connect(Globals {
    toplevels: true,
    ..Globals::default()
  });
  let cx = Cx::new(Runtime::current().new_owner());
  let visible = cx.signal(false);
  let shown = cx.signal(false);
  let id = hidden_panel(&cx, &mut event_loop, visible, shown);
  run_for(&mut event_loop, Duration::from_millis(50));
  assert!(
    fake.log().is_empty(),
    "no surface while hidden: {:?}",
    fake.log()
  );

  visible.set(true);
  wait(&mut event_loop, "the first frame shown", |_| {
    shown.get_untracked()
  });
  fake.clear();
  visible.set(false);
  let hidden = Instant::now();
  wait(&mut event_loop, "the destroy", |_| {
    fake.log().iter().any(|line| line == "layer destroyed")
  });
  assert!(
    hidden.elapsed() >= Duration::from_millis(40),
    "after the exit"
  );
  wait(&mut event_loop, "shown to turn false", |_| {
    !shown.get_untracked()
  });
  assert_eq!(
    event_loop.platform().windows().count(),
    1,
    "the window stays"
  );
  let info = event_loop.platform().window_info(id).expect("held");
  assert!(!info.shown);

  visible.set(true);
  wait(&mut event_loop, "shown again", |_| shown.get_untracked());
  assert!(fake.log().iter().any(|line| line == "layer commit"));

  // Dropping the window counts as leaving the screen too.
  event_loop.platform().remove_window(id);
  wait(&mut event_loop, "shown to turn false", |_| {
    !shown.get_untracked()
  });
}

/// A loop on a fake with gamma control, refusing it if `refuse`, and a
/// second output described later, once `FAKE-1` is listed.
fn gamma_fake(refuse: bool) -> (Fake, EventLoop) {
  let (fake, mut event_loop) = connect(Globals {
    gamma: Some(refuse),
    late_output: true,
    ..Globals::default()
  });
  wait(&mut event_loop, "FAKE-1", |event_loop| {
    event_loop.platform().outputs().count() >= 1
  });
  (fake, event_loop)
}

/// The fake's gamma lines.
fn gamma_log(fake: &Fake) -> Vec<String> {
  let log = fake.log().into_iter();
  log.filter(|line| line.starts_with("gamma")).collect()
}

#[test]
fn night_light_tints_each_output_once_and_gives_its_gamma_back_when_off() {
  let (fake, mut event_loop) = gamma_fake(false);
  run_for(&mut event_loop, Duration::from_millis(50));
  assert_eq!(
    gamma_log(&fake),
    Vec::<String>::new(),
    "nothing until asked"
  );
  event_loop.platform().set_night_light(Some(4500));
  wait(&mut event_loop, "both outputs tinted", |event_loop| {
    event_loop.platform().night_light_outputs() == 2
  });
  run_for(&mut event_loop, Duration::from_millis(200));
  let log = gamma_log(&fake);
  assert_eq!(
    log.len(),
    4,
    "a control and one set each, then nothing: {log:?}"
  );
  assert!(log.contains(&String::from("gamma control FAKE-1")));
  assert!(
    log.contains(&String::from("gamma control FAKE-2")),
    "the later output too"
  );
  let set: Vec<&String> = log.iter().filter(|line| line.contains("set")).collect();
  for line in &set {
    let rgb: Vec<u16> = line
      .split(' ')
      .skip(3)
      .map(|n| n.parse().expect("a number"))
      .collect();
    assert_eq!(rgb[0], 65535, "red stays: {line}");
    assert!(
      rgb[2] < rgb[1] && rgb[1] < 65535,
      "less blue than green: {line}"
    );
  }
  fake.clear();
  event_loop.platform().set_night_light(Some(4500));
  run_for(&mut event_loop, Duration::from_millis(50));
  assert_eq!(
    gamma_log(&fake),
    Vec::<String>::new(),
    "the same temperature sends nothing"
  );
  event_loop.platform().set_night_light(None);
  run_for(&mut event_loop, Duration::from_millis(50));
  let mut log = gamma_log(&fake);
  log.sort();
  assert_eq!(log, ["gamma destroyed FAKE-1", "gamma destroyed FAKE-2"]);
  assert_eq!(event_loop.platform().night_light_outputs(), 0);
}

#[test]
fn a_refused_gamma_control_is_logged_and_not_asked_for_again_until_turned_on_again() {
  let (fake, mut event_loop) = gamma_fake(true);
  wait(&mut event_loop, "FAKE-2", |event_loop| {
    event_loop.platform().outputs().count() == 2
  });
  let logs = capture_logs(|| {
    event_loop.platform().set_night_light(Some(4000));
    run_for(&mut event_loop, Duration::from_millis(100));
    event_loop.platform().set_night_light(Some(3000));
    run_for(&mut event_loop, Duration::from_millis(100));
  });
  assert!(
    logs.contains("the compositor refused FAKE-1's gamma"),
    "{logs}"
  );
  let controls = gamma_log(&fake)
    .into_iter()
    .filter(|line| line.contains("control"));
  assert_eq!(controls.count(), 2, "one ask per output");
  assert_eq!(event_loop.platform().night_light_outputs(), 0);
  event_loop.platform().set_night_light(None);
  event_loop.platform().set_night_light(Some(3000));
  run_for(&mut event_loop, Duration::from_millis(100));
  let controls = gamma_log(&fake)
    .into_iter()
    .filter(|line| line.contains("control"));
  assert_eq!(controls.count(), 4, "off and on asks again");
}

#[test]
fn without_gamma_control_night_light_is_logged_once() {
  let (_fake, mut event_loop) = connect(Globals::default());
  let logs = capture_logs(|| {
    event_loop.platform().set_night_light(Some(4000));
    event_loop.platform().set_night_light(None);
    event_loop.platform().set_night_light(Some(4000));
  });
  assert_eq!(logs.matches("lacks wlr-gamma-control").count(), 1, "{logs}");
}

/// Runs `f` and returns what it logged.
fn capture_logs(f: impl FnOnce()) -> String {
  let logs = Logs::default();
  let writer = logs.clone();
  let subscriber = tracing_subscriber::fmt()
    .with_writer(move || writer.clone())
    .finish();
  tracing::subscriber::with_default(subscriber, f);
  logs.text()
}

#[test]
fn night_light_waits_until_the_shell_runs_alone() {
  let (fake, mut event_loop) = gamma_fake(false);
  event_loop.platform().set_alone(false);
  event_loop.platform().set_night_light(Some(5000));
  run_for(&mut event_loop, Duration::from_millis(100));
  assert_eq!(
    gamma_log(&fake),
    Vec::<String>::new(),
    "the old shell may hold it"
  );
  event_loop.platform().set_alone(true);
  wait(&mut event_loop, "the outputs tinted", |event_loop| {
    event_loop.platform().night_light_outputs() == 2
  });
}

/// Each output's work area while a watch is on, `None` otherwise, by name.
fn work_areas(event_loop: &mut EventLoop) -> Vec<(String, Option<(u32, u32)>)> {
  let outputs = event_loop.platform().outputs();
  outputs.map(|o| (o.name.clone(), o.work_area)).collect()
}

#[test]
fn a_work_area_watch_probes_each_output_and_ends_with_its_probes() {
  let (fake, mut event_loop) = connect(Globals {
    toplevels: true,
    late_output: true,
    ..Globals::default()
  });
  let changed: Rc<RefCell<Vec<OutputInfo>>> = Rc::default();
  let heard = Rc::clone(&changed);
  event_loop.platform().on_event(move |_, event| {
    if let Event::OutputChanged(info) = event {
      heard.borrow_mut().push(info.clone());
    }
  });
  assert_eq!(event_loop.platform().work_area_probes(), 0, "none unasked");
  let watch = event_loop.platform().watch_work_areas();
  // FAKE-2 is announced after the watch began.
  let full = Some((640, 480));
  wait(&mut event_loop, "both work areas", |event_loop| {
    work_areas(event_loop)
      == [
        (String::from("FAKE-1"), full),
        (String::from("FAKE-2"), full),
      ]
  });
  assert_eq!(event_loop.platform().work_area_probes(), 2);
  // Another layer takes 30 at the top: the compositor configures again.
  fake.run(|state| state.configure_layer(0, 640, 450));
  wait(&mut event_loop, "the smaller work area", |event_loop| {
    work_areas(event_loop)[0].1 == Some((640, 450))
  });
  let told = changed.borrow().last().cloned().expect("told");
  assert_eq!(
    (told.name.as_str(), told.work_area),
    ("FAKE-1", Some((640, 450)))
  );
  // wl_output doesn't say the work area, so describing it again keeps it.
  fake.run(State::describe_again);
  run_for(&mut event_loop, Duration::from_millis(50));
  assert_eq!(work_areas(&mut event_loop)[0].1, Some((640, 450)));
  // A side of 0 can't be a work area.
  fake.run(|state| state.configure_layer(0, 0, 0));
  wait(&mut event_loop, "an unknown work area", |event_loop| {
    work_areas(event_loop)[0].1.is_none()
  });
  // A probe only asks for its first configure: nothing is drawn.
  let lines = fake.log();
  let commits = lines.iter().filter(|line| *line == "layer commit");
  assert_eq!(commits.count(), 2, "{lines:?}");
  event_loop.platform().unwatch_work_areas(watch);
  wait(&mut event_loop, "the probes destroyed", |_| {
    let lines = fake.log();
    lines
      .iter()
      .filter(|line| *line == "layer destroyed")
      .count()
      == 2
  });
  assert_eq!(event_loop.platform().work_area_probes(), 0);
  assert!(
    work_areas(&mut event_loop)
      .iter()
      .all(|(_, area)| area.is_none())
  );
}

#[test]
fn work_area_watches_share_the_probes_until_the_last_ends() {
  let (_fake, mut event_loop) = connect(Globals::default());
  wait(&mut event_loop, "FAKE-1", |event_loop| {
    event_loop.platform().outputs().count() == 1
  });
  // Watched after the output was announced.
  let first = event_loop.platform().watch_work_areas();
  let second = event_loop.platform().watch_work_areas();
  wait(&mut event_loop, "the work area", |event_loop| {
    work_areas(event_loop) == [(String::from("FAKE-1"), Some((640, 480)))]
  });
  assert_eq!(event_loop.platform().work_area_probes(), 1);
  event_loop.platform().unwatch_work_areas(first);
  run_for(&mut event_loop, Duration::from_millis(50));
  assert_eq!(event_loop.platform().work_area_probes(), 1);
  assert_eq!(work_areas(&mut event_loop)[0].1, Some((640, 480)));
  event_loop.platform().unwatch_work_areas(second);
  assert_eq!(event_loop.platform().work_area_probes(), 0);
}

/// A panel on `output` in `layer` with a solid background.
fn layer_panel(cx: &Cx, output: &str, layer: crabshell_ui::Layer, height: u32) -> Window {
  let panel = PanelWindow::new(&Output::new(output))
    .anchors(Edge::Top | Edge::Left | Edge::Right)
    .layer(layer)
    .height(height)
    .style(Style::new().background(Color::rgb(0x20, 0x20, 0x20)));
  Window::new(cx, panel)
}

#[test]
fn after_frame_waits_for_the_next_vblank_after_a_panel_destroy() {
  let (fake, mut event_loop) = connect(Globals {
    toplevels: true,
    vblank: Some(Duration::from_millis(80)),
    ..Globals::default()
  });
  let cx = Cx::new(Runtime::current().new_owner());
  let bar =
    event_loop
      .platform()
      .add_window(layer_panel(&cx, "FAKE-1", crabshell_ui::Layer::Top, 30));
  let panel = event_loop.platform().add_window(layer_panel(
    &cx,
    "FAKE-1",
    crabshell_ui::Layer::Overlay,
    100,
  ));
  wait(&mut event_loop, "both panels committed", |event_loop| {
    let mut commits = |id| {
      event_loop
        .platform()
        .window_info(id)
        .map_or(0, |info| info.commits)
    };
    commits(bar) >= 1 && commits(panel) >= 1
  });
  // Wait for the initial frame callbacks so both panels are idle.
  let idle_vblanks = fake.vblanks().len() + 2;
  wait(&mut event_loop, "initial vblanks", |_| {
    fake.vblanks().len() >= idle_vblanks
  });
  fake.clear();

  let ran = Rc::new(Cell::new(false));
  let done = Rc::clone(&ran);
  let vblanks_before = fake.vblanks().len();
  event_loop.platform().remove_window(panel);
  event_loop.platform().after_frame(move || done.set(true));
  let sync = event_loop.platform().sync();

  // `wl_display.sync` finishes as soon as the destroy is processed, before
  // the next vblank; `after_frame` must still be waiting for the frame.
  wait(&mut event_loop, "the destroy synced", |event_loop| {
    event_loop.platform().synced(sync) && fake.log().iter().any(|line| line == "layer destroyed")
  });
  assert!(
    !ran.get(),
    "must wait for the staying bar's frame callback, not just wl_display.sync"
  );

  wait(&mut event_loop, "after_frame to run", |_| ran.get());
  assert!(
    fake.vblanks().len() > vblanks_before,
    "ran only after a vblank presented the frame"
  );
  assert_eq!(event_loop.platform().after_frame_waits(), 0);
  let log = fake.log();
  let destroyed = log
    .iter()
    .position(|line| line == "layer destroyed")
    .expect("destroy logged");
  let probed = log
    .iter()
    .position(|line| line == "layer commit")
    .expect("staying surface probed");
  assert!(
    destroyed < probed,
    "the destroy goes before the staying surface's frame probe: {log:?}"
  );

  // Idle afterwards: no more commits.
  fake.clear();
  run_for(&mut event_loop, Duration::from_millis(120));
  assert!(
    fake.log().is_empty(),
    "stays idle after firing: {:?}",
    fake.log()
  );
  cx.owner().dispose();
}

#[test]
fn after_frame_falls_back_to_sync_without_a_staying_surface_or_if_it_goes() {
  let (fake, mut event_loop) = connect(Globals {
    toplevels: true,
    vblank: Some(Duration::from_millis(200)),
    ..Globals::default()
  });
  let cx = Cx::new(Runtime::current().new_owner());
  let solo =
    event_loop
      .platform()
      .add_window(layer_panel(&cx, "FAKE-1", crabshell_ui::Layer::Top, 40));
  wait(&mut event_loop, "solo panel committed", |event_loop| {
    event_loop
      .platform()
      .window_info(solo)
      .is_some_and(|info| info.commits >= 1)
  });
  fake.clear();

  let ran = Rc::new(Cell::new(false));
  let done = Rc::clone(&ran);
  event_loop.platform().remove_window(solo);
  event_loop.platform().after_frame(move || done.set(true));
  wait(&mut event_loop, "sync fallback to run", |_| ran.get());
  assert!(
    fake.log().iter().any(|line| line == "layer destroyed"),
    "destroy arrived before callback: {:?}",
    fake.log()
  );
  assert_eq!(event_loop.platform().after_frame_waits(), 0);

  // Now a staying bar is probed, then removed before the vblank arrives.
  let bar =
    event_loop
      .platform()
      .add_window(layer_panel(&cx, "FAKE-1", crabshell_ui::Layer::Top, 30));
  let panel = event_loop.platform().add_window(layer_panel(
    &cx,
    "FAKE-1",
    crabshell_ui::Layer::Overlay,
    100,
  ));
  wait(&mut event_loop, "both committed", |event_loop| {
    let mut commits = |id| {
      event_loop
        .platform()
        .window_info(id)
        .map_or(0, |info| info.commits)
    };
    commits(bar) >= 1 && commits(panel) >= 1
  });
  let ran2 = Rc::new(Cell::new(false));
  let done2 = Rc::clone(&ran2);
  event_loop.platform().remove_window(panel);
  event_loop.platform().after_frame(move || done2.set(true));
  // Arm the probe on `bar`.
  event_loop
    .dispatch(Some(Duration::from_millis(5)))
    .expect("dispatch");
  assert_eq!(event_loop.platform().after_frame_waits(), 1);
  // Drop `bar` before its vblank fires: must fall back to sync, never hang.
  event_loop.platform().remove_window(bar);
  wait(
    &mut event_loop,
    "fallback after probed surface went",
    |_| ran2.get(),
  );
  assert_eq!(event_loop.platform().after_frame_waits(), 0);
  cx.owner().dispose();
}

#[test]
fn after_frame_waits_for_a_pending_in_place_repaint_before_probing() {
  let (fake, mut event_loop) = connect(Globals {
    toplevels: true,
    vblank: Some(Duration::from_millis(60)),
    ..Globals::default()
  });
  let cx = Cx::new(Runtime::current().new_owner());
  let step = cx.signal(0_u8);
  let overlay = PanelWindow::new(&Output::new("FAKE-1"))
    .anchors(Edge::Top | Edge::Left | Edge::Right)
    .height(80)
    .style(move || {
      let shade = step.get() * 40;
      Style::new().background(Color::rgb(shade, shade, shade))
    });
  let id = event_loop.platform().add_window(Window::new(&cx, overlay));
  wait(&mut event_loop, "initial commit", |event_loop| {
    event_loop
      .platform()
      .window_info(id)
      .is_some_and(|info| info.commits >= 1)
  });
  // Let the first frame callback finish so step=1 commits immediately and
  // leaves the window mid-frame waiting on its next vblank.
  let after_first = fake.vblanks().len() + 2;
  wait(&mut event_loop, "first frame done", |_| {
    fake.vblanks().len() >= after_first
  });
  step.set(1);
  wait(&mut event_loop, "step 1 committed", |event_loop| {
    event_loop
      .platform()
      .window_info(id)
      .is_some_and(|info| info.commits >= 2)
  });
  // While commit 2's frame callback is still in flight, paint the final
  // hidden state (step=2) and ask `after_frame`.
  step.set(2);
  let ran = Rc::new(Cell::new(false));
  let done = Rc::clone(&ran);
  event_loop.platform().after_frame(move || done.set(true));

  // Commit 3 must land before `after_frame` fires, and `after_frame` must
  // still wait for a vblank after commit 3.
  wait(&mut event_loop, "step 2 committed", |event_loop| {
    event_loop
      .platform()
      .window_info(id)
      .is_some_and(|info| info.commits >= 3)
  });
  assert!(!ran.get(), "must wait for the vblank after commit 3");
  let vblanks_at_commit3 = fake.vblanks().len();

  wait(&mut event_loop, "after_frame after commit 3", |_| ran.get());
  assert!(fake.vblanks().len() > vblanks_at_commit3);
  assert_eq!(event_loop.platform().after_frame_waits(), 0);
  cx.owner().dispose();
}

#[test]
fn after_frame_cancellation_and_panic_isolation() {
  let (_fake, mut event_loop) = connect(Globals {
    vblank: Some(Duration::from_millis(60)),
    ..Globals::default()
  });
  let cx = Cx::new(Runtime::current().new_owner());
  let bar =
    event_loop
      .platform()
      .add_window(layer_panel(&cx, "FAKE-1", crabshell_ui::Layer::Top, 30));
  wait(&mut event_loop, "bar committed", |event_loop| {
    event_loop
      .platform()
      .window_info(bar)
      .is_some_and(|info| info.commits >= 1)
  });

  let ran1 = Rc::new(Cell::new(false));
  let ran3 = Rc::new(Cell::new(false));
  let d1 = Rc::clone(&ran1);
  let d3 = Rc::clone(&ran3);
  let w1 = event_loop.platform().after_frame(move || d1.set(true));
  event_loop.platform().after_frame(|| panic!("frame boom"));
  event_loop.platform().after_frame(move || d3.set(true));
  event_loop.platform().cancel_after_frame(w1);
  assert_eq!(event_loop.platform().after_frame_waits(), 2);

  let logs = capture_logs(|| {
    wait(&mut event_loop, "remaining waiter to run", |_| ran3.get());
  });
  assert!(!ran1.get(), "cancelled waiter never runs");
  assert!(ran3.get(), "later waiter runs after a panic");
  assert!(logs.contains("frame boom"), "{logs}");
  assert_eq!(event_loop.platform().after_frame_waits(), 0);
  cx.owner().dispose();
}

#[test]
fn after_frame_probes_each_output_with_a_staying_surface() {
  let (fake, mut event_loop) = connect(Globals {
    toplevels: true,
    late_output: true,
    vblank: Some(Duration::from_millis(60)),
    ..Globals::default()
  });
  wait(&mut event_loop, "both outputs", |event_loop| {
    event_loop.platform().outputs().count() == 2
  });
  let cx = Cx::new(Runtime::current().new_owner());
  let b1 =
    event_loop
      .platform()
      .add_window(layer_panel(&cx, "FAKE-1", crabshell_ui::Layer::Top, 30));
  let b2 =
    event_loop
      .platform()
      .add_window(layer_panel(&cx, "FAKE-2", crabshell_ui::Layer::Top, 30));
  wait(&mut event_loop, "both bars committed", |event_loop| {
    let mut commits = |id| {
      event_loop
        .platform()
        .window_info(id)
        .map_or(0, |info| info.commits)
    };
    commits(b1) >= 1 && commits(b2) >= 1
  });
  let settled = fake.vblanks().len() + 2;
  wait(&mut event_loop, "settled", |_| {
    fake.vblanks().len() >= settled
  });
  fake.clear();

  let ran = Rc::new(Cell::new(false));
  let done = Rc::clone(&ran);
  event_loop.platform().after_frame(move || done.set(true));
  wait(&mut event_loop, "multi-output after_frame", |_| ran.get());
  let commits = fake
    .log()
    .iter()
    .filter(|line| *line == "layer commit")
    .count();
  assert_eq!(
    commits,
    2,
    "probed one staying surface per output: {:?}",
    fake.log()
  );
  cx.owner().dispose();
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

#[test]
fn a_lock_surface_acks_a_configure_only_with_a_frame_of_its_size() {
  // One vblank at the start and then none, so the test answers the frame
  // callbacks itself.
  let (fake, mut event_loop) = connect(Globals {
    session_lock: true,
    vblank: Some(Duration::from_secs(3600)),
    ..Globals::default()
  });
  let has = |line: &str| fake.log().iter().any(|logged| logged == line);
  let cx = Cx::new(Runtime::current().new_owner());
  let on = cx.signal(true);
  let lock = Lock::new(&cx, SessionLock::new().locked(move || on.get()));
  event_loop.platform().add_session_lock(lock);
  wait(&mut event_loop, "the first commit", |_| {
    has("lock commit 640x480")
  });

  // The first frame's callback is out, so nothing can draw at 800x600 yet.
  // 0x0 can't be drawn at all.
  for (width, height) in [(800, 600), (0, 0)] {
    fake.run(move |state| state.configure_lock_surface(width, height));
    // The second sync follows whatever the configure made the client send.
    for _ in 0..2 {
      let ticket = event_loop.platform().sync();
      wait(&mut event_loop, "the configure", |event_loop| {
        event_loop.platform().synced(ticket)
      });
    }
  }
  assert!(!has("lock ack 2") && !has("lock ack 3"), "{:?}", fake.log());

  fake.run(|state| state.answer_frames());
  wait(&mut event_loop, "the resized commit", |_| {
    has("lock commit 800x600")
  });
  let log: Vec<String> = fake.log();
  let log: Vec<&str> = log
    .iter()
    .map(String::as_str)
    .filter(|line| line.starts_with("lock ack") || line.starts_with("lock commit"))
    .collect();
  assert_eq!(
    log,
    [
      "lock ack 1",
      "lock commit 640x480",
      "lock ack 2",
      "lock commit 800x600"
    ]
  );
  cx.owner().dispose();
}

#[test]
fn a_stale_unlock_sync_does_not_clear_a_relocked_session() {
  let (fake, mut event_loop) = connect(Globals {
    session_lock: true,
    ..Globals::default()
  });
  let cx = Cx::new(Runtime::current().new_owner());
  let on = cx.signal(true);
  let lock = Lock::new(&cx, SessionLock::new().locked(move || on.get()));
  let locked = lock.locked();
  event_loop.platform().add_session_lock(lock);
  wait(&mut event_loop, "first lock", |_| locked.get());

  // Pause the fake, so the unlock's sync is answered only after the relock
  // went out, and leave that relock unanswered.
  let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
  fake.run(move |state| {
    state.hold_locked = true;
    let _ = go_rx.recv();
  });
  for wanted in [false, true] {
    on.set(wanted);
    event_loop
      .dispatch(Some(Duration::ZERO))
      .expect("send the lock change");
  }
  let ticket = event_loop.platform().sync();
  go_tx.send(()).expect("resume the fake");
  wait(&mut event_loop, "the unlock's sync", |event_loop| {
    event_loop.platform().synced(ticket)
  });
  assert!(fake.log().iter().any(|line| line == "lock 2"));
  assert!(locked.get(), "the old unlock's sync cleared the new lock");

  fake.run(|state| state.answer_lock());
  let ticket = event_loop.platform().sync();
  wait(&mut event_loop, "the second lock", |event_loop| {
    event_loop.platform().synced(ticket)
  });
  on.set(false);
  wait(&mut event_loop, "the last unlock", |event_loop| {
    !locked.get() && !event_loop.platform().session_locked()
  });
  cx.owner().dispose();
}

#[test]
fn a_floating_window_resized_before_its_first_configure_attaches_no_buffer() {
  let (fake, mut event_loop) = connect(Globals::default());
  let has = |line: &str| fake.log().iter().any(|logged| logged == line);
  let cx = Cx::new(Runtime::current().new_owner());
  let width = cx.signal(200_u32);
  let floating = crabshell_ui::FloatingWindow::new()
    .width(move || width.get())
    .height(240_u32);
  let id = event_loop
    .platform()
    .add_window(Window::floating(&cx, floating));
  wait(&mut event_loop, "the toplevel", |_| has("toplevel created"));

  width.set(320);
  event_loop
    .dispatch(Some(Duration::ZERO))
    .expect("send the resize");
  let ticket = event_loop.platform().sync();
  wait(&mut event_loop, "the resize", |event_loop| {
    event_loop.platform().synced(ticket)
  });
  assert!(!has("unconfigured_buffer"));

  // It leaves the size to the window, which takes the newest one.
  fake.run(|state| state.configure_toplevels());
  wait(&mut event_loop, "the first buffer", |_| {
    has("toplevel buffer")
  });
  let info = event_loop.platform().window_info(id).expect("the window");
  assert_eq!(info.size, Some((320, 240)));
  cx.owner().dispose();
}

#[test]
fn a_floating_window_recovers_from_a_first_configure_it_cant_draw() {
  let (fake, mut event_loop) = connect(Globals::default());
  let has = |line: &str| fake.log().iter().any(|logged| logged == line);
  let cx = Cx::new(Runtime::current().new_owner());
  let width = cx.signal(20_000_u32);
  let floating = crabshell_ui::FloatingWindow::new().width(move || width.get());
  event_loop
    .platform()
    .add_window(Window::floating(&cx, floating));
  wait(&mut event_loop, "the toplevel", |_| has("toplevel created"));
  fake.run(|state| state.configure_toplevels());
  let ticket = event_loop.platform().sync();
  wait(&mut event_loop, "the configure", |event_loop| {
    event_loop.platform().synced(ticket)
  });

  // The compositor has its answer and sends no other configure.
  width.set(320);
  wait(&mut event_loop, "the resized window", |_| {
    has("toplevel buffer")
  });
  cx.owner().dispose();
}

#[test]
fn a_panel_and_a_capture_take_the_newest_output_of_a_name() {
  let (fake, mut event_loop) = connect(Globals {
    capture_toplevels: true,
    log_outputs: true,
    ..Globals::default()
  });
  let has = |line: &str| fake.log().iter().any(|logged| logged == line);
  let cx = Cx::new(Runtime::current().new_owner());
  let panel = || layer_panel(&cx, "FAKE-1", crabshell_ui::Layer::Top, 30);
  let old = event_loop.platform().add_window(panel());
  frames(&mut event_loop, old, 1);
  assert!(has("layer output 0"));

  // Announced again under its name before the old one's removal.
  fake.run(|state| state.reannounce_output());
  wait(&mut event_loop, "the new output", |event_loop| {
    event_loop.platform().outputs().count() == 2
  });
  let new = event_loop.platform().add_window(panel());
  let hidden = PanelWindow::new(&Output::new("FAKE-1")).visible(false);
  let hidden = event_loop.platform().add_window(Window::new(&cx, hidden));
  let _capture = cx.capture(crabshell_ui::CaptureSource::Output("FAKE-1".into()));
  frames(&mut event_loop, new, 1);
  wait(&mut event_loop, "the capture", |_| {
    fake
      .log()
      .iter()
      .any(|line| line.starts_with("capture output"))
  });
  assert!(has("layer output 1") && has("capture output 1"));

  fake.run(|state| state.remove_first_output());
  wait(&mut event_loop, "the old output's removal", |event_loop| {
    event_loop.platform().outputs().count() == 1
  });
  assert!(event_loop.platform().window_info(old).is_none());
  assert!(event_loop.platform().window_info(new).is_some());
  assert!(event_loop.platform().window_info(hidden).is_some());
  cx.owner().dispose();
}

#[test]
fn the_compositor_hears_what_startup_asks_before_the_first_dispatch() {
  let (fake, _event_loop) = connect(Globals::default());
  let (tell, told) = std::sync::mpsc::channel();
  let deadline = Instant::now() + Duration::from_secs(5);
  loop {
    let tell = tell.clone();
    fake.run(move |state| tell.send(state.outputs_bound()).expect("the test runs"));
    if told.recv().expect("the fake runs") > 0 {
      break;
    }
    assert!(Instant::now() < deadline, "the output was never bound");
    std::thread::sleep(Duration::from_millis(5));
  }
}

#[test]
fn a_window_that_cannot_draw_is_tried_once_a_turn_and_draws_again_once_it_can() {
  let (fake, mut event_loop) = connect(Globals {
    scale: 2,
    ..Globals::default()
  });
  let cx = Cx::new(Runtime::current().new_owner());
  let (tint, id) = full_window(&cx, &mut event_loop);
  // 20,000 pixels at scale 2, and buffers stop at 16,384 a side.
  let logs = capture_logs(|| {
    fake.run(|state| state.configure_layer(0, 10_000, 30));
    wait(&mut event_loop, "the configure", |event_loop| {
      let info = event_loop.platform().window_info(id);
      info.expect("the window").size == Some((10_000, 30))
    });
  });
  assert_eq!(logs.matches("too large to draw").count(), 1, "{logs}");
  fake.run(|state| state.configure_layer(0, 640, 480));
  tint.set(9);
  frames(&mut event_loop, id, 1);
  cx.owner().dispose();
}
