//! Which renderer each window draws with, and the GPU device's life.

use super::*;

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
