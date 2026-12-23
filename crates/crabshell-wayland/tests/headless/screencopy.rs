use super::*;

const RED: Color = Color::rgb(0xe0, 0x20, 0x20);
const BLUE: Color = Color::rgb(0x20, 0x40, 0xe0);

/// The test view's size, half of HEADLESS-2's 640 by 360.
const VIEW: (u32, u32) = (320, 180);

/// What the screencopy tests change: HEADLESS-2's color, and the view's
/// source, liveness and presence.
#[derive(Clone, Copy)]
struct Screens {
  color: Signal<Color>,
  source: Signal<CaptureSource>,
  live: Signal<bool>,
  shown: Signal<bool>,
}

/// A loop with HEADLESS-2, 640 by 360, filled with `RED` by a panel, and
/// once that shows, a panel in HEADLESS-1's corner with one view of
/// HEADLESS-2, `VIEW` in size. Returns once the view has its first frame.
fn screens(sway: &Sway, live: bool) -> (EventLoop, Screens, WindowId) {
  sway.msg(&["output", "HEADLESS-1", "mode", "1280x720", "scale", "1"]);
  sway.msg(&["create_output"]);
  sway.msg(&["output", "HEADLESS-2", "mode", "640x360", "scale", "1"]);
  let runtime = Runtime::current();
  let cx = Cx::new(runtime.new_owner());
  let knobs = Screens {
    color: cx.signal(RED),
    source: cx.signal(CaptureSource::Output(String::from("HEADLESS-2"))),
    live: cx.signal(live),
    shown: cx.signal(true),
  };
  let mut event_loop = sway.connect();
  let fill = PanelWindow::new(&Output::new("HEADLESS-2"))
    .anchors(Edge::Top | Edge::Bottom | Edge::Left | Edge::Right)
    .style(move || Style::new().background(knobs.color.get()));
  event_loop.platform().add_window(Window::new(&cx, fill));
  wait_for_color(sway, &mut event_loop, "HEADLESS-2", (0, 0, 640, 360), RED);
  let view = move |_: &Cx, _| {
    ScreencopyView::new(move || knobs.source.get())
      .live(move || knobs.live.get())
      .style(Style::new().width(VIEW.0 as f32).height(VIEW.1 as f32))
  };
  let viewer = PanelWindow::new(&Output::new("HEADLESS-1"))
    .anchors(Edge::Top | Edge::Left)
    .width(VIEW.0)
    .height(VIEW.1)
    .child(Row::new().children_keyed(
      move || if knobs.shown.get() { vec![0] } else { vec![] },
      |key| *key,
      view,
    ));
  let viewer = event_loop.platform().add_window(Window::new(&cx, viewer));
  run_until(&mut event_loop, "the view's first frame", |platform| {
    frame_of(platform, viewer).is_some()
  });
  (event_loop, knobs, viewer)
}

/// The frame the test view shows, if any.
fn frame_of(platform: &Platform, viewer: WindowId) -> Option<CaptureFrame> {
  let (_, window) = platform.windows().find(|(id, _)| *id == viewer)?;
  let view = window.view();
  let row = view.root().children().next()?;
  let node = row.children().next()?;
  match node.content() {
    Content::Capture(capture) => Some(capture.frame.clone()),
    _ => None,
  }
}

/// Whether every pixel of `rgba` is `color`, opaque, within 2/255.
pub(super) fn all_of(rgba: &[u8], color: Color) -> bool {
  let expected = [color.r, color.g, color.b, 255];
  rgba
    .as_chunks::<4>()
    .0
    .iter()
    .all(|pixel| pixel.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 2))
}

/// Whether the test view's frame is all `color`, at the size it needs.
fn shows(platform: &Platform, viewer: WindowId, color: Color) -> bool {
  frame_of(platform, viewer)
    .is_some_and(|frame| (frame.width, frame.height) == VIEW && all_of(&frame.rgba, color))
}

/// The pixels of `shot` in `x`, `y`, `width`, `height`.
pub(super) fn area(shot: &Image, (x, y, width, height): (u32, u32, u32, u32)) -> Vec<u8> {
  (y..y + height)
    .flat_map(|row| {
      let start = (row * shot.width + x) as usize * 4;
      shot.rgba[start..start + width as usize * 4].to_vec()
    })
    .collect()
}

/// Dispatches until `output` shows `color` over `rect` in grim's
/// screenshots.
pub(super) fn wait_for_color(
  sway: &Sway,
  event_loop: &mut EventLoop,
  output: &str,
  rect: (u32, u32, u32, u32),
  color: Color,
) {
  let deadline = Instant::now() + Duration::from_secs(10);
  while !all_of(&area(&sway.screenshot(output), rect), color) {
    assert!(Instant::now() < deadline, "{output} never showed {color:?}");
    event_loop
      .dispatch(Some(Duration::from_millis(50)))
      .expect("the connection works");
  }
}

#[test]
#[ignore = "needs headless Sway"]
fn a_view_shows_an_outputs_pixels_once_and_ends_its_session() {
  let sway = Sway::start();
  let (mut event_loop, knobs, viewer) = screens(&sway, false);
  assert!(shows(event_loop.platform(), viewer, RED));
  assert_eq!(event_loop.platform().capture_sessions(), 0, "one frame");
  settle(&mut event_loop);
  wait_for_color(
    &sway,
    &mut event_loop,
    "HEADLESS-1",
    (0, 0, VIEW.0, VIEW.1),
    RED,
  );

  knobs.color.set(BLUE);
  wait_for_color(&sway, &mut event_loop, "HEADLESS-2", (0, 0, 640, 360), BLUE);
  settle(&mut event_loop);
  assert!(
    shows(event_loop.platform(), viewer, RED),
    "still the one frame"
  );
}

#[test]
#[ignore = "needs headless Sway"]
fn a_live_view_follows_its_output_and_sleeps_while_it_doesnt_change() {
  let sway = Sway::start();
  let (mut event_loop, knobs, viewer) = screens(&sway, true);
  assert_eq!(event_loop.platform().capture_sessions(), 1);
  knobs.color.set(BLUE);
  run_until(&mut event_loop, "a frame of the new color", |platform| {
    shows(platform, viewer, BLUE)
  });
  settle(&mut event_loop);
  wait_for_color(
    &sway,
    &mut event_loop,
    "HEADLESS-1",
    (0, 0, VIEW.0, VIEW.1),
    BLUE,
  );

  // Nothing changes, so the compositor sends nothing.
  let iterations = event_loop.platform().stats().iterations;
  let started = Instant::now();
  event_loop
    .dispatch(Some(Duration::from_secs(2)))
    .expect("the connection works");
  assert!(started.elapsed() >= Duration::from_millis(1900));
  assert_eq!(event_loop.platform().stats().iterations, iterations + 1);
  assert_eq!(event_loop.platform().capture_sessions(), 1);
}

#[test]
#[ignore = "needs headless Sway"]
fn a_view_gone_moved_or_waiting_has_no_session() {
  let sway = Sway::start();
  let (mut event_loop, knobs, viewer) = screens(&sway, true);
  let sessions = |event_loop: &mut EventLoop| event_loop.platform().capture_sessions();
  knobs.shown.set(false);
  run_until(&mut event_loop, "the view gone", |platform| {
    platform.capture_sessions() == 0
  });
  knobs.shown.set(true);
  run_until(&mut event_loop, "a new view", |platform| {
    platform.capture_sessions() == 1
  });

  // An output not there yet is waited for.
  knobs
    .source
    .set(CaptureSource::Output(String::from("HEADLESS-3")));
  run_until(&mut event_loop, "the new source", |platform| {
    platform.capture_sessions() == 0
  });
  sway.msg(&["create_output"]);
  run_until(&mut event_loop, "HEADLESS-3 captured", |platform| {
    platform.capture_sessions() == 1 && frame_of(platform, viewer).is_some()
  });

  event_loop.platform().remove_window(viewer);
  event_loop
    .dispatch(Some(Duration::ZERO))
    .expect("the connection works");
  assert_eq!(sessions(&mut event_loop), 0, "the window took it");
}

#[test]
#[ignore = "needs headless Sway"]
fn unplugging_the_output_ends_its_session_and_keeps_the_last_frame() {
  let sway = Sway::start();
  let (mut event_loop, _, viewer) = screens(&sway, true);
  sway.msg(&["output", "HEADLESS-2", "unplug"]);
  run_until(&mut event_loop, "the session to end", |platform| {
    platform.capture_sessions() == 0
  });
  assert!(shows(event_loop.platform(), viewer, RED));
}

const GREEN: Color = Color::rgb(0x20, 0xc0, 0x40);

#[test]
#[ignore = "needs headless Sway"]
fn views_of_windows_show_their_pixels_and_keep_the_last_frame() {
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1280x720", "scale", "1"]);
  let runtime = Runtime::current();
  let cx = Cx::new(runtime.new_owner());
  let mut event_loop = sway.connect();
  let heard: Rc<RefCell<Vec<Toplevel>>> = Rc::default();
  let log = Rc::clone(&heard);
  event_loop
    .platform()
    .watch_toplevels(move |list, _| *log.borrow_mut() = list.to_vec());
  // An id no window has yet is waited for.
  let source = cx.signal(CaptureSource::Toplevel(u64::MAX));
  let viewer = PanelWindow::new(&Output::new("HEADLESS-1"))
    .anchors(Edge::Top | Edge::Left)
    .width(VIEW.0)
    .height(VIEW.1)
    .child(
      Row::new().child(
        ScreencopyView::new(move || source.get())
          .live(true)
          .style(Style::new().width(VIEW.0 as f32).height(VIEW.1 as f32)),
      ),
    );
  let viewer = event_loop.platform().add_window(Window::new(&cx, viewer));
  let open = cx.signal(true);
  let floating = FloatingWindow::new()
    .title("captured")
    .width(300)
    .height(200)
    .visible(move || open.get())
    .style(Style::new().background(GREEN));
  event_loop
    .platform()
    .add_window(Window::floating(&cx, floating));
  run_until(&mut event_loop, "the window listed", |_| {
    heard
      .borrow()
      .iter()
      .any(|toplevel| toplevel.title == "captured")
  });
  settle(&mut event_loop);
  assert_eq!(event_loop.platform().capture_sessions(), 0);

  let id = heard.borrow()[0].id;
  source.set(CaptureSource::Toplevel(id));
  run_until(&mut event_loop, "the window's frame", |platform| {
    frame_of(platform, viewer).is_some_and(|frame| all_of(&frame.rgba, GREEN))
  });
  assert_eq!(event_loop.platform().capture_sessions(), 1);
  // A window that doesn't change sends nothing, live view or not.
  settle(&mut event_loop);
  let iterations = event_loop.platform().stats().iterations;
  event_loop
    .dispatch(Some(Duration::from_secs(2)))
    .expect("the connection works");
  assert_eq!(event_loop.platform().stats().iterations, iterations + 1);

  open.set(false);
  run_until(&mut event_loop, "the session to end", |platform| {
    platform.capture_sessions() == 0
  });
  let frame = frame_of(event_loop.platform(), viewer).expect("the last frame stays");
  assert!(all_of(&frame.rgba, GREEN));

  // Another program's window, with an app id, pairs too. Its 100 pixel
  // blue square shows as it is, not scaled up.
  let _app = AppWindow::new(&sway, "org.example.App", "another program");
  let other = |heard: &Rc<RefCell<Vec<Toplevel>>>| {
    let heard = heard.borrow();
    let found = heard
      .iter()
      .find(|toplevel| toplevel.app_id == "org.example.App");
    found.map(|toplevel| toplevel.id)
  };
  run_until(&mut event_loop, "the other window listed", |_| {
    other(&heard).is_some()
  });
  source.set(CaptureSource::Toplevel(other(&heard).expect("listed")));
  run_until(&mut event_loop, "the other window's frame", |platform| {
    frame_of(platform, viewer).is_some_and(|frame| {
      (frame.width, frame.height) == (100, 100) && all_of(&frame.rgba, Color::rgb(0x2e, 0x6b, 0xc8))
    })
  });
}

/// wlroots draws a captured window in logical pixels, whatever the scale
/// of its output.
#[test]
#[ignore = "needs headless Sway"]
fn a_captured_windows_logical_size_is_its_own_at_scale_2() {
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1280x720", "scale", "2"]);
  let cx = Cx::new(Runtime::current().new_owner());
  let mut event_loop = sway.connect();
  let id = Rc::new(std::cell::Cell::new(None));
  let log = Rc::clone(&id);
  event_loop.platform().watch_toplevels(move |list, _| {
    log.set(list.first().map(|toplevel| toplevel.id));
  });
  // 100 by 100 logical pixels.
  let _app = AppWindow::new(&sway, "org.example.App", "another program");
  run_until(&mut event_loop, "the window listed", |_| id.get().is_some());
  let id = id.get().expect("listed");
  let capture = cx.capture(CaptureSource::Toplevel(id));
  run_until(&mut event_loop, "the window's frame", |_| {
    capture.frame().is_some()
  });
  let frame = capture.frame().expect("a frame");
  assert_eq!((frame.width, frame.height), (100, 100));
  assert_eq!((frame.logical_width, frame.logical_height), (100, 100));
}

#[test]
#[ignore = "needs headless Sway"]
fn a_view_of_a_turned_output_shows_it_upright() {
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1280x720", "scale", "1"]);
  sway.msg(&["create_output"]);
  sway.msg(&[
    "output",
    "HEADLESS-2",
    "mode",
    "640x360",
    "scale",
    "1",
    "transform",
    "90",
  ]);
  let cx = Cx::new(Runtime::current().new_owner());
  let mut event_loop = sway.connect();
  // Turned, the output is 360 wide and 640 tall: red left, blue right.
  let half = |color: Color| Row::new().style(Style::new().background(color).width(180.0));
  let fill = PanelWindow::new(&Output::new("HEADLESS-2"))
    .anchors(Edge::Top | Edge::Bottom | Edge::Left | Edge::Right)
    .child(Row::new().child(half(RED)).child(half(BLUE)));
  event_loop.platform().add_window(Window::new(&cx, fill));
  wait_for_color(&sway, &mut event_loop, "HEADLESS-2", (0, 0, 180, 640), RED);
  let viewer = PanelWindow::new(&Output::new("HEADLESS-1"))
    .anchors(Edge::Top | Edge::Left)
    .width(180)
    .height(320)
    .child(
      Row::new().child(
        ScreencopyView::new(CaptureSource::Output(String::from("HEADLESS-2")))
          .style(Style::new().width(180.0).height(320.0)),
      ),
    );
  let viewer = event_loop.platform().add_window(Window::new(&cx, viewer));
  run_until(&mut event_loop, "the view's frame", |platform| {
    frame_of(platform, viewer).is_some()
  });
  let frame = frame_of(event_loop.platform(), viewer).expect("a frame");
  assert!(
    frame.height > frame.width,
    "upright, {}x{}",
    frame.width,
    frame.height
  );
  let at = |x: u32, y: u32| {
    let from = ((y * frame.width + x) * 4) as usize;
    frame.rgba[from..from + 4].to_vec()
  };
  let (middle, last) = (frame.height / 2, frame.width - 1);
  assert_eq!(at(0, middle)[..3], [RED.r, RED.g, RED.b], "red at the left");
  assert_eq!(
    at(last, middle)[..3],
    [BLUE.r, BLUE.g, BLUE.b],
    "blue at the right"
  );
}

#[test]
#[ignore = "needs headless Sway"]
fn a_one_shot_view_that_grows_captures_again_at_its_new_size() {
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1280x720", "scale", "1"]);
  sway.msg(&["create_output"]);
  sway.msg(&["output", "HEADLESS-2", "mode", "640x360", "scale", "1"]);
  let cx = Cx::new(Runtime::current().new_owner());
  let mut event_loop = sway.connect();
  let fill = PanelWindow::new(&Output::new("HEADLESS-2"))
    .anchors(Edge::Top | Edge::Bottom | Edge::Left | Edge::Right)
    .style(Style::new().background(RED));
  event_loop.platform().add_window(Window::new(&cx, fill));
  wait_for_color(&sway, &mut event_loop, "HEADLESS-2", (0, 0, 640, 360), RED);
  let wide = cx.signal(32.0_f32);
  let viewer = PanelWindow::new(&Output::new("HEADLESS-1"))
    .anchors(Edge::Top | Edge::Left)
    .width(VIEW.0)
    .height(VIEW.1)
    .child(Row::new().child(
      ScreencopyView::new(CaptureSource::Output(String::from("HEADLESS-2"))).style(move || {
        Style::new()
          .width(wide.get())
          .height(wide.get() * 9.0 / 16.0)
      }),
    ));
  let viewer = event_loop.platform().add_window(Window::new(&cx, viewer));
  run_until(&mut event_loop, "the small frame", |platform| {
    frame_of(platform, viewer).is_some()
  });
  let small = frame_of(event_loop.platform(), viewer).expect("a frame");
  assert_eq!((small.width, small.height), (32, 18));
  wide.set(320.0);
  run_until(
    &mut event_loop,
    "a frame cut for the larger box",
    |platform| frame_of(platform, viewer).is_some_and(|frame| frame.width == 320),
  );
}

#[test]
#[ignore = "needs headless Sway"]
fn a_frame_is_cut_for_the_scale_windows_draw_at() {
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1280x720", "scale", "1.25"]);
  sway.msg(&["create_output"]);
  sway.msg(&["output", "HEADLESS-2", "mode", "640x360", "scale", "1"]);
  let cx = Cx::new(Runtime::current().new_owner());
  let mut event_loop = sway.connect();
  let source = CaptureSource::Output(String::from("HEADLESS-2"));
  let viewer = PanelWindow::new(&Output::new("HEADLESS-1"))
    .anchors(Edge::Top | Edge::Left)
    .width(VIEW.0)
    .height(VIEW.1)
    .child(Row::new().child(
      ScreencopyView::new(source).style(Style::new().width(VIEW.0 as f32).height(VIEW.1 as f32)),
    ));
  let viewer = event_loop.platform().add_window(Window::new(&cx, viewer));
  run_until(&mut event_loop, "the view's frame", |platform| {
    frame_of(platform, viewer).is_some()
  });
  let frame = frame_of(event_loop.platform(), viewer).expect("a frame");
  // 320 by 180 at 1.25, not at the 2 `wl_output.scale` says.
  assert_eq!((frame.width, frame.height), (400, 225));
}

/// Every frame the views in `window` show, in the order they are drawn.
fn frames_in(platform: &Platform, window: WindowId) -> Vec<CaptureFrame> {
  fn walk(node: crabshell_ui::NodeView<'_>, out: &mut Vec<CaptureFrame>) {
    if let Content::Capture(capture) = node.content() {
      out.push(capture.frame.clone());
    }
    node.children().for_each(|child| walk(child, out));
  }
  let mut frames = Vec::new();
  if let Some((_, found)) = platform.windows().find(|(id, _)| *id == window) {
    walk(found.view().root(), &mut frames);
  }
  frames
}

#[test]
#[ignore = "needs headless Sway"]
fn views_of_one_output_share_a_session_and_one_scrolled_away_sleeps() {
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1280x720", "scale", "1"]);
  sway.msg(&["create_output"]);
  sway.msg(&["output", "HEADLESS-2", "mode", "640x360", "scale", "1"]);
  let cx = Cx::new(Runtime::current().new_owner());
  let mut event_loop = sway.connect();
  let color = cx.signal(RED);
  let fill = PanelWindow::new(&Output::new("HEADLESS-2"))
    .anchors(Edge::Top | Edge::Bottom | Edge::Left | Edge::Right)
    .style(move || Style::new().background(color.get()));
  event_loop.platform().add_window(Window::new(&cx, fill));
  wait_for_color(&sway, &mut event_loop, "HEADLESS-2", (0, 0, 640, 360), RED);
  let both = cx.signal(true);
  let offset = cx.signal(0.0_f32);
  let view = || {
    ScreencopyView::new(CaptureSource::Output(String::from("HEADLESS-2")))
      .live(true)
      .style(Style::new().width(160.0).height(90.0))
  };
  // The second view sits at the top of a scroll view as tall as it, over
  // a spacer it scrolls to.
  let scrolled = ScrollView::new(
    Column::new()
      .child(view())
      .child(Spacer::new().style(Style::new().height(90.0))),
  )
  .offset(offset)
  .style(Style::new().width(160.0).height(90.0));
  let viewer = PanelWindow::new(&Output::new("HEADLESS-1"))
    .anchors(Edge::Top | Edge::Left)
    .width(320)
    .height(90)
    .child(
      Row::new()
        .children_keyed(
          move || if both.get() { vec![0] } else { vec![] },
          |key| *key,
          move |_, _| view(),
        )
        .child(scrolled),
    );
  let viewer = event_loop.platform().add_window(Window::new(&cx, viewer));
  run_until(&mut event_loop, "both views' frames", |platform| {
    frames_in(platform, viewer).len() == 2
  });
  assert_eq!(event_loop.platform().capture_sessions(), 1, "one shared");
  let frames = frames_in(event_loop.platform(), viewer);
  assert!(Rc::ptr_eq(&frames[0].rgba, &frames[1].rgba), "one frame");
  assert!(all_of(&frames[0].rgba, RED));
  assert_eq!((frames[0].width, frames[0].height), (160, 90));

  both.set(false);
  run_until(&mut event_loop, "the first view gone", |platform| {
    frames_in(platform, viewer).len() == 1
  });
  assert_eq!(event_loop.platform().capture_sessions(), 1, "still shown");
  offset.set(90.0);
  run_until(&mut event_loop, "the session to end", |platform| {
    platform.capture_sessions() == 0
  });
  // Out of sight, a change to its source wakes nothing.
  color.set(BLUE);
  wait_for_color(&sway, &mut event_loop, "HEADLESS-2", (0, 0, 640, 360), BLUE);
  settle(&mut event_loop);
  let iterations = event_loop.platform().stats().iterations;
  event_loop
    .dispatch(Some(Duration::from_secs(2)))
    .expect("the connection works");
  assert_eq!(event_loop.platform().stats().iterations, iterations + 1);
  assert!(all_of(
    &frames_in(event_loop.platform(), viewer)[0].rgba,
    RED
  ));

  offset.set(0.0);
  run_until(&mut event_loop, "a frame of the new color", |platform| {
    let frames = frames_in(platform, viewer);
    platform.capture_sessions() == 1 && all_of(&frames[0].rgba, BLUE)
  });
  // A view that joins a session of a still source gets its last frame.
  settle(&mut event_loop);
  both.set(true);
  run_until(&mut event_loop, "the joining view's frame", |platform| {
    let frames = frames_in(platform, viewer);
    frames.len() == 2 && Rc::ptr_eq(&frames[0].rgba, &frames[1].rgba)
  });
  assert_eq!(event_loop.platform().capture_sessions(), 1);
}

#[test]
#[ignore = "needs headless Sway"]
fn a_view_joining_a_session_stalled_on_a_hidden_window_still_follows_its_source() {
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1280x720", "scale", "1"]);
  sway.msg(&["create_output"]);
  sway.msg(&["output", "HEADLESS-2", "mode", "640x360", "scale", "1"]);
  let cx = Cx::new(Runtime::current().new_owner());
  let mut event_loop = sway.connect();
  let color = cx.signal(RED);
  let fill = PanelWindow::new(&Output::new("HEADLESS-2"))
    .anchors(Edge::Top | Edge::Bottom | Edge::Left | Edge::Right)
    .style(move || Style::new().background(color.get()));
  event_loop.platform().add_window(Window::new(&cx, fill));
  wait_for_color(&sway, &mut event_loop, "HEADLESS-2", (0, 0, 640, 360), RED);
  let viewer = |layer: Layer, edge: Edge| {
    let view = ScreencopyView::new(CaptureSource::Output(String::from("HEADLESS-2")))
      .live(true)
      .style(Style::new().width(160.0).height(90.0));
    let panel = PanelWindow::new(&Output::new("HEADLESS-1"))
      .anchors(Edge::Top | edge)
      .layer(layer)
      .width(160)
      .height(90)
      .child(Row::new().child(view));
    Window::new(&cx, panel)
  };
  let shows = |platform: &Platform, window: WindowId, color: Color| {
    let frames = frames_in(platform, window);
    frames.len() == 1 && all_of(&frames[0].rgba, color)
  };
  let first = event_loop
    .platform()
    .add_window(viewer(Layer::Bottom, Edge::Left));
  run_until(&mut event_loop, "the first view's frame", |platform| {
    shows(platform, first, RED)
  });

  // A fullscreen window hides the first viewer, which then gets no frame
  // callbacks: it draws the next frame, and the one after waits for it.
  sway.msg(&["focus", "output", "HEADLESS-1"]);
  let _cover = AppWindow::new(&sway, "org.example.Cover", "cover");
  sway.msg(&["[app_id=org.example.Cover]", "fullscreen", "enable"]);
  settle(&mut event_loop);
  for next in [BLUE, GREEN] {
    color.set(next);
    run_until(&mut event_loop, "the hidden view's frame", |platform| {
      shows(platform, first, next)
    });
  }
  settle(&mut event_loop);

  // A view that joins shows the last frame, and the source's next change.
  let second = event_loop
    .platform()
    .add_window(viewer(Layer::Overlay, Edge::Right));
  run_until(&mut event_loop, "the joining view's frame", |platform| {
    shows(platform, second, GREEN)
  });
  assert_eq!(event_loop.platform().capture_sessions(), 1);
  color.set(RED);
  run_until(
    &mut event_loop,
    "the joining view's next frame",
    |platform| shows(platform, second, RED),
  );

  // With the first viewer closed, the second still follows.
  settle(&mut event_loop);
  event_loop.platform().remove_window(first);
  color.set(BLUE);
  run_until(
    &mut event_loop,
    "a frame after the first closed",
    |platform| shows(platform, second, BLUE),
  );
}

/// A window whose view moves from one source to another, while it can't
/// draw, is no longer waited for: the first source's session goes on
/// with the views left. The shown viewer turns on painting the cursor,
/// which starts a session of its own with no frame, and its view keeps
/// the frame it had, the same pixels as the new session's first; so
/// only the hidden viewer, new to it, is waited for.
#[test]
#[ignore = "needs headless Sway"]
fn a_session_stops_waiting_for_a_window_whose_view_moved_to_another_source() {
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1280x720", "scale", "1"]);
  for name in ["HEADLESS-2", "HEADLESS-3"] {
    sway.msg(&["create_output"]);
    sway.msg(&["output", name, "mode", "640x360", "scale", "1"]);
  }
  let cx = Cx::new(Runtime::current().new_owner());
  let mut event_loop = sway.connect();
  let color = cx.signal(RED);
  for (name, color) in [("HEADLESS-2", color), ("HEADLESS-3", cx.signal(GREEN))] {
    let fill = PanelWindow::new(&Output::new(name))
      .anchors(Edge::Top | Edge::Bottom | Edge::Left | Edge::Right)
      .style(move || Style::new().background(color.get()));
    event_loop.platform().add_window(Window::new(&cx, fill));
    let now = color.get_untracked();
    wait_for_color(&sway, &mut event_loop, name, (0, 0, 640, 360), now);
  }
  let source = |name: &str| CaptureSource::Output(String::from(name));
  // 0: only the shown viewer shows the first source; 1: the hidden one
  // shows it too, and both paint the cursor; 2: the hidden one shows the
  // second source.
  let phase = cx.signal(0_u8);
  let tint = cx.signal(BAR);
  let hidden = PanelWindow::new(&Output::new("HEADLESS-1"))
    .anchors(Edge::Top | Edge::Left)
    .layer(Layer::Bottom)
    .width(160)
    .height(90)
    .style(move || Style::new().background(tint.get()))
    .child(Row::new().children_keyed(
      move || if phase.get() > 0 { vec![0] } else { vec![] },
      |key| *key,
      move |_, _| {
        let name = move || {
          if phase.get() == 1 {
            "HEADLESS-2"
          } else {
            "HEADLESS-3"
          }
        };
        ScreencopyView::new(move || source(name()))
          .live(true)
          .paint_cursors(true)
          .style(Style::new().width(80.0).height(45.0))
      },
    ));
  let hidden = event_loop.platform().add_window(Window::new(&cx, hidden));
  let shown = PanelWindow::new(&Output::new("HEADLESS-1"))
    .anchors(Edge::Top | Edge::Right)
    .layer(Layer::Overlay)
    .width(160)
    .height(90)
    .child(
      Row::new().child(
        ScreencopyView::new(source("HEADLESS-2"))
          .live(true)
          .paint_cursors(move || phase.get() > 0)
          .style(Style::new().width(160.0).height(90.0)),
      ),
    );
  let shown = event_loop.platform().add_window(Window::new(&cx, shown));
  let shows = |platform: &Platform, window: WindowId, color: Color| {
    let frames = frames_in(platform, window);
    frames.len() == 1 && all_of(&frames[0].rgba, color)
  };
  run_until(&mut event_loop, "the first source's frame", |platform| {
    shows(platform, shown, RED)
  });

  // A fullscreen window hides the bottom viewer, which draws once more,
  // and then gets no frame callbacks.
  sway.msg(&["focus", "output", "HEADLESS-1"]);
  let _cover = AppWindow::new(&sway, "org.example.Cover", "cover");
  sway.msg(&["[app_id=org.example.Cover]", "fullscreen", "enable"]);
  settle(&mut event_loop);
  let commits = |platform: &Platform| platform.window_info(hidden).map_or(0, |info| info.commits);
  let before = commits(event_loop.platform());
  tint.set(MAGENTA);
  run_until(
    &mut event_loop,
    "the hidden viewer's last draw",
    |platform| commits(platform) > before,
  );
  settle(&mut event_loop);

  // The new session's first frame is new only to the hidden viewer, so
  // the session waits for that one alone.
  phase.set(1);
  run_until(&mut event_loop, "the hidden viewer's frame", |platform| {
    shows(platform, hidden, RED)
  });
  settle(&mut event_loop);
  phase.set(2);
  color.set(BLUE);
  run_until(
    &mut event_loop,
    "the first source's next frame",
    |platform| shows(platform, shown, BLUE),
  );
}

/// HEADLESS-1 at 1280 by 720 and HEADLESS-2 at 640 by 360, both at
/// `scale`, with HEADLESS-2 filled by a panel: `left` on its left half and
/// `right` on its right. Returns once HEADLESS-2 shows it.
fn halves(sway: &Sway, cx: &Cx, scale: u32, left: Color, right: Signal<Color>) -> EventLoop {
  let scale = scale.to_string();
  sway.msg(&["output", "HEADLESS-1", "mode", "1280x720", "scale", &scale]);
  sway.msg(&["create_output"]);
  sway.msg(&["output", "HEADLESS-2", "mode", "640x360", "scale", &scale]);
  let mut event_loop = sway.connect();
  let half = Style::new().width(0.0).grow(1.0);
  let fill = PanelWindow::new(&Output::new("HEADLESS-2"))
    .anchors(Edge::Top | Edge::Bottom | Edge::Left | Edge::Right)
    .child(
      Row::new()
        .child(Row::new().style(half.background(left)))
        .child(Row::new().style(move || half.background(right.get()))),
    );
  event_loop.platform().add_window(Window::new(cx, fill));
  wait_for_color(sway, &mut event_loop, "HEADLESS-2", (0, 0, 320, 360), left);
  let right = right.get();
  wait_for_color(
    sway,
    &mut event_loop,
    "HEADLESS-2",
    (320, 0, 320, 360),
    right,
  );
  event_loop
}

/// The frames the views in the viewer's first row show, in order.
fn frames_of(platform: &Platform, viewer: WindowId) -> Vec<Option<CaptureFrame>> {
  let Some((_, window)) = platform.windows().find(|(id, _)| *id == viewer) else {
    return Vec::new();
  };
  let view = window.view();
  let Some(row) = view.root().children().next() else {
    return Vec::new();
  };
  row
    .children()
    .map(|node| match node.content() {
      Content::Capture(capture) => Some(capture.frame.clone()),
      _ => None,
    })
    .collect()
}

#[test]
#[ignore = "needs headless Sway"]
fn a_capture_shown_whole_and_cropped_is_taken_once_at_scales_1_and_2() {
  for scale in [1, 2] {
    let sway = Sway::start();
    let cx = Cx::new(Runtime::current().new_owner());
    let mut event_loop = halves(&sway, &cx, scale, RED, cx.signal(BLUE));
    let capture = cx.capture(CaptureSource::Output(String::from("HEADLESS-2")));
    // HEADLESS-2's right half, in its logical pixels.
    let (width, height) = (640.0 / scale as f32, 360.0 / scale as f32);
    let right = Rect::new(width / 2.0, 0.0, width / 2.0, height);
    let viewer = PanelWindow::new(&Output::new("HEADLESS-1"))
      .anchors(Edge::Top | Edge::Left)
      .width(240)
      .height(90)
      .child(
        Row::new()
          .child(ScreencopyView::of(capture).style(Style::new().width(160.0).height(90.0)))
          .child(
            ScreencopyView::of(capture)
              .crop(Some(right))
              .style(Style::new().width(80.0).height(90.0)),
          ),
      );
    let viewer = event_loop.platform().add_window(Window::new(&cx, viewer));
    let mut most = 0;
    run_until(&mut event_loop, "the capture's frame", |platform| {
      most = most.max(platform.capture_sessions());
      frames_of(platform, viewer).iter().all(Option::is_some)
    });
    assert_eq!(most, 1, "one session for both views");
    assert_eq!(event_loop.platform().capture_sessions(), 0, "one frame");
    let frames: Vec<CaptureFrame> = frames_of(event_loop.platform(), viewer)
      .into_iter()
      .flatten()
      .collect();
    assert!(
      Rc::ptr_eq(&frames[0].rgba, &frames[1].rgba),
      "the one frame"
    );
    assert_eq!((frames[0].width, frames[0].height), (640, 360), "whole");
    assert_eq!(
      (frames[0].logical_width, frames[0].logical_height),
      (640 / scale, 360 / scale)
    );
    // In HEADLESS-1's pixels, past the edges a scaled frame blends.
    let px = |logical: u32| logical * scale;
    let inside = |x: u32, width: u32| (px(x) + 2, 2, px(width) - 4, px(90) - 4);
    wait_for_color(&sway, &mut event_loop, "HEADLESS-1", inside(0, 80), RED);
    wait_for_color(&sway, &mut event_loop, "HEADLESS-1", inside(80, 80), BLUE);
    wait_for_color(&sway, &mut event_loop, "HEADLESS-1", inside(160, 80), BLUE);
  }
}

#[test]
#[ignore = "needs headless Sway"]
fn shown_turns_true_after_the_frame_that_drew_it_and_refresh_brings_a_new_one() {
  let sway = Sway::start();
  let cx = Cx::new(Runtime::current().new_owner());
  let color = cx.signal(RED);
  let mut event_loop = halves(&sway, &cx, 1, RED, color);
  let capture = cx.capture(CaptureSource::Output(String::from("HEADLESS-2")));
  let ready = capture.ready();
  let shown = cx.signal(false);
  let viewer = PanelWindow::new(&Output::new("HEADLESS-1"))
    .anchors(Edge::Top | Edge::Left)
    .width(VIEW.0)
    .height(VIEW.1)
    .child(
      Row::new().child(
        ScreencopyView::of(capture)
          .shown(shown)
          .style(Style::new().width(VIEW.0 as f32).height(VIEW.1 as f32)),
      ),
    );
  let viewer = event_loop.platform().add_window(Window::new(&cx, viewer));
  // The right half, which the refresh turns blue.
  let right = (VIEW.0 / 2 + 2, 2, VIEW.0 / 2 - 4, VIEW.1 - 4);
  for (round, expected) in [(0, RED), (1, BLUE)] {
    if round == 1 {
      color.set(BLUE);
      wait_for_color(
        &sway,
        &mut event_loop,
        "HEADLESS-2",
        (320, 0, 320, 360),
        BLUE,
      );
      settle(&mut event_loop);
      capture.refresh();
      assert!(!ready.get(), "a new frame on its way");
      assert!(shown.get(), "the old one stays on screen");
    }
    // After each iteration: whether the frame was there, the viewer's
    // commits and whether the view was shown.
    let commits = |event_loop: &mut EventLoop| {
      let info = event_loop.platform().window_info(viewer);
      info.expect("there").commits
    };
    let mut steps = vec![(false, commits(&mut event_loop), false)];
    let deadline = Instant::now() + Duration::from_secs(10);
    while !shown.get() || !ready.get() {
      assert!(Instant::now() < deadline, "never shown in round {round}");
      event_loop
        .dispatch(Some(Duration::from_millis(20)))
        .expect("the connection works");
      steps.push((ready.get(), commits(&mut event_loop), shown.get()));
    }
    // The first commit once the frame landed drew it, and its frame
    // callback came in a later iteration.
    let landed = steps.iter().position(|step| step.0).expect("ready");
    let drew = (landed..steps.len())
      .find(|&at| steps[at].1 > steps[at - 1].1)
      .expect("a commit");
    assert!(!steps[drew].2, "shown in its commit's iteration: {steps:?}");
    let shot = sway.screenshot("HEADLESS-1");
    assert!(
      all_of(&area(&shot, right), expected),
      "on screen, round {round}"
    );
  }
}

#[test]
#[ignore = "needs headless Sway"]
fn a_capture_sleeps_after_its_frame_and_goes_with_its_context() {
  let sway = Sway::start();
  let root = Cx::new(Runtime::current().new_owner());
  let mut event_loop = halves(&sway, &root, 1, RED, root.signal(BLUE));
  let before = Runtime::current().node_count();
  let cx = root.child();
  let capture = cx.capture(CaptureSource::Output(String::from("HEADLESS-2")));
  // One of an output not there yet waits for it.
  let waiting = cx.capture(CaptureSource::Output(String::from("HEADLESS-3")));
  let viewer = PanelWindow::new(&Output::new("HEADLESS-1"))
    .anchors(Edge::Top | Edge::Left)
    .width(VIEW.0)
    .height(VIEW.1)
    .child(Row::new().child(
      ScreencopyView::of(capture).style(Style::new().width(VIEW.0 as f32).height(VIEW.1 as f32)),
    ));
  let viewer = event_loop.platform().add_window(Window::new(&cx, viewer));
  run_until(&mut event_loop, "the frame", |_| capture.ready().get());
  settle(&mut event_loop);
  assert_eq!(event_loop.platform().capture_sessions(), 0);
  let iterations = event_loop.platform().stats().iterations;
  event_loop
    .dispatch(Some(Duration::from_secs(2)))
    .expect("the connection works");
  assert_eq!(
    event_loop.platform().stats().iterations,
    iterations + 1,
    "nothing woke the loop"
  );

  event_loop.platform().remove_window(viewer);
  cx.owner().dispose();
  assert_eq!(Runtime::current().node_count(), before);
  // The output the waiting capture wanted comes, too late.
  sway.msg(&["create_output"]);
  let deadline = Instant::now() + Duration::from_secs(1);
  while Instant::now() < deadline {
    event_loop
      .dispatch(Some(Duration::from_millis(20)))
      .expect("the connection works");
    assert_eq!(event_loop.platform().capture_sessions(), 0);
  }
  assert!(waiting.ready().try_get().is_none(), "freed");
}

#[test]
#[ignore = "needs headless Sway"]
fn a_floating_window_that_hides_takes_its_views_off_screen() {
  let sway = Sway::start();
  let cx = Cx::new(Runtime::current().new_owner());
  let mut event_loop = halves(&sway, &cx, 1, RED, cx.signal(BLUE));
  let capture = cx.capture(CaptureSource::Output(String::from("HEADLESS-2")));
  let shown = cx.signal(false);
  let open = cx.signal(true);
  let floating = FloatingWindow::new()
    .title("overlay")
    .width(VIEW.0)
    .height(VIEW.1)
    .visible(move || open.get())
    .child(
      ScreencopyView::of(capture)
        .shown(shown)
        .style(Style::new().width(VIEW.0 as f32).height(VIEW.1 as f32)),
    );
  event_loop
    .platform()
    .add_window(Window::floating(&cx, floating));
  run_until(&mut event_loop, "the view shown", |_| shown.get());
  open.set(false);
  run_until(&mut event_loop, "the view hidden", |_| !shown.get());
  open.set(true);
  run_until(&mut event_loop, "the view shown again", |_| shown.get());
}

#[test]
#[ignore = "needs headless Sway"]
fn a_refresh_while_a_frame_is_on_its_way_takes_a_session_of_its_own() {
  let sway = Sway::start();
  let cx = Cx::new(Runtime::current().new_owner());
  let mut event_loop = halves(&sway, &cx, 1, RED, cx.signal(BLUE));
  let capture = cx.capture(CaptureSource::Output(String::from("HEADLESS-2")));
  run_until(&mut event_loop, "the first frame", |_| {
    capture.ready().get()
  });
  let (logs, _guard) = capture_logs_from(tracing::Level::DEBUG);
  // One sync starts a session for the first refresh; its frame can't
  // have come before the second.
  capture.refresh();
  event_loop
    .dispatch(Some(Duration::ZERO))
    .expect("the connection works");
  assert_eq!(event_loop.platform().capture_sessions(), 1);
  capture.refresh();
  let [(second, _)] = crabshell_ui::wanted_captures()[..] else {
    panic!("one request");
  };
  run_until(&mut event_loop, "the second frame", |_| {
    capture.ready().get()
  });
  let started: Vec<String> = logs
    .text()
    .lines()
    .filter(|line| line.contains("a capture session starts"))
    .map(str::to_owned)
    .collect();
  assert_eq!(started.len(), 2, "{started:?}");
  assert!(
    started[1].contains(&format!("asked=[{second}]")),
    "the second request's own session: {started:?}"
  );
  settle(&mut event_loop);
  assert_eq!(event_loop.platform().capture_sessions(), 0);
}

#[test]
#[ignore = "needs headless Sway"]
fn a_captures_frame_is_freed_once_its_views_and_context_go() {
  let sway = Sway::start();
  let root = Cx::new(Runtime::current().new_owner());
  let mut event_loop = halves(&sway, &root, 1, RED, root.signal(BLUE));
  let cx = root.child();
  let capture = cx.capture(CaptureSource::Output(String::from("HEADLESS-2")));
  let viewer = PanelWindow::new(&Output::new("HEADLESS-1"))
    .anchors(Edge::Top | Edge::Left)
    .width(VIEW.0)
    .height(VIEW.1)
    .child(Row::new().child(
      ScreencopyView::of(capture).style(Style::new().width(VIEW.0 as f32).height(VIEW.1 as f32)),
    ));
  let viewer = event_loop.platform().add_window(Window::new(&cx, viewer));
  run_until(&mut event_loop, "the frame drawn", |platform| {
    platform
      .window_info(viewer)
      .is_some_and(|info| info.commits > 0)
      && frames_of(platform, viewer)
        .first()
        .is_some_and(Option::is_some)
  });
  settle(&mut event_loop);
  let frame = frames_of(event_loop.platform(), viewer)[0]
    .clone()
    .expect("a frame");
  event_loop.platform().remove_window(viewer);
  cx.owner().dispose();
  // Nothing draws after: the next iteration lets go all the same.
  event_loop
    .dispatch(Some(Duration::ZERO))
    .expect("the connection works");
  assert_eq!(Rc::strong_count(&frame.rgba), 1, "only this test holds it");
}
