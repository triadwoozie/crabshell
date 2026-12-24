//! Hidden panels, work areas and what waits for the next frame.

use super::*;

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

/// Hyprland never gives a layer surface the keyboard again when it gave it
/// up while a focus grab still held it and no other window could take it,
/// as on an empty workspace. So a grab ends before the commit that gives
/// the keyboard up, and starts after the one that asks for it.
#[test]
fn a_focus_grab_ends_before_its_window_gives_up_the_keyboard() {
  let (fake, mut event_loop) = connect(Globals {
    toplevels: true,
    focus_grab: true,
    ..Globals::default()
  });
  let cx = Cx::new(Runtime::current().new_owner());
  let open = cx.signal(false);
  let panel = PanelWindow::new(&Output::new("FAKE-1"))
    .anchors(Edge::Top)
    .width(200)
    .height(100)
    .keyboard_focus(move || match open.get() {
      true => KeyboardFocus::Exclusive,
      false => KeyboardFocus::None,
    })
    .focus_grab(open);
  let panel = event_loop.platform().add_window(Window::new(&cx, panel));
  frames(&mut event_loop, panel, 1);
  let order = |fake: &Fake| -> Vec<String> {
    let wanted = |line: &String| line.starts_with("grab") || line.starts_with("keyboard");
    fake.log().into_iter().filter(wanted).collect()
  };
  for _ in 0..2 {
    fake.clear();
    open.set(true);
    wait(&mut event_loop, "the grab", |_| order(&fake).len() == 2);
    assert_eq!(order(&fake), ["keyboard Value(Exclusive)", "grab"]);
    fake.clear();
    open.set(false);
    wait(&mut event_loop, "the grab's end", |_| {
      order(&fake).len() == 2
    });
    assert_eq!(order(&fake), ["grab destroyed", "keyboard Value(None)"]);
  }
}
