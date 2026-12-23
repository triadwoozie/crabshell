use super::*;

#[test]
#[ignore = "needs headless Sway"]
fn a_shell_never_looks_for_the_desktops_audio_server() {
  let sway = Sway::start();
  let mut sleep = Command::new("sleep");
  sleep.arg("10");
  let shell = ExampleBar::spawn(&sway, sleep, &[]);
  let environ =
    std::fs::read(format!("/proc/{}/environ", shell.child.id())).expect("the shell's environment");
  let server = environ
    .split(|byte| *byte == 0)
    .find_map(|entry| entry.strip_prefix(b"PULSE_SERVER="))
    .map(|server| String::from_utf8_lossy(server).into_owned())
    .expect("PULSE_SERVER is set, so libpulse never looks elsewhere");
  let socket = server.strip_prefix("unix:").expect("a unix socket");
  assert!(
    Path::new(socket).starts_with(sway.runtime_dir()) && !Path::new(socket).exists(),
    "{server} is a socket in the private Sway's directory that doesn't exist"
  );
}

#[test]
#[ignore = "needs headless Sway"]
fn an_idle_counter_bar_wakes_nothing() {
  let sway = Sway::start();
  // In this process: with nothing to do, one dispatch waits out its whole
  // timeout, and the platform's counters stand still.
  let mut shell = start(&sway);
  run_until(&mut shell, "the bar's first frame", |platform| {
    shown_on(platform, "HEADLESS-1").is_some()
  });
  settle(&mut shell);
  let before = shell.platform().stats();
  let waited = Instant::now();
  shell
    .dispatch(Some(Duration::from_secs(5)))
    .expect("the connection works");
  let waited = waited.elapsed();
  assert!(
    waited >= Duration::from_millis(4950),
    "something woke the loop after {waited:?}"
  );
  let after = shell.platform().stats();
  assert_eq!(
    after.wayland_wakeups, before.wayland_wakeups,
    "Wayland events"
  );
  assert_eq!(after.commits, before.commits, "frames");
  // Nor did the switch log start the Sway service to read it.
  assert!(crabshell_services::Sway::started(shell.cx()).is_none());
  drop(shell);

  // From outside, for a minute: the example program, sleeping in the
  // loop `run` runs, gets no context switches at all. A timer as slow as
  // one a minute would show.
  let bar = ExampleBar::start(&sway, "counter", false, &[]);
  bar.wait_for("first frame committed");
  bar.wait_until_quiet();
  let before = bar.context_switches();
  std::thread::sleep(Duration::from_secs(60));
  assert_eq!(
    bar.context_switches(),
    before,
    "context switches in 60 idle seconds"
  );
}

/// The counter bar with a hot edge over its top pixel that waits 100 ms,
/// counting how often it ran.
fn start_hot_edge(sway: &Sway, entered: &Rc<Cell<u32>>) -> Shell {
  let entered = Rc::clone(entered);
  Shell::new(sway.connect(), move |cx| {
    let entered = Rc::clone(&entered);
    cx.per_output(move |cx, output| {
      let entered = Rc::clone(&entered);
      let edge = HotEdge::new(output, Edge::Top)
        .dwell(Duration::from_millis(100))
        .on_enter(move |_| entered.set(entered.get() + 1));
      vec![counter::bar(cx, output), edge.window(cx)]
    });
  })
  .expect("the root closure runs")
}

/// Dispatches for five seconds and fails if anything woke the loop.
fn wakes_nothing(shell: &mut Shell, what: &str) {
  let before = shell.platform().stats();
  let waited = Instant::now();
  shell
    .dispatch(Some(Duration::from_secs(5)))
    .expect("the connection works");
  let waited = waited.elapsed();
  assert!(
    waited >= Duration::from_millis(4950),
    "something woke the loop after {waited:?} {what}"
  );
  let after = shell.platform().stats();
  assert_eq!(after.wayland_wakeups, before.wayland_wakeups, "{what}");
  assert_eq!(after.commits, before.commits, "{what}");
}

#[test]
#[ignore = "needs headless Sway"]
fn a_hot_edge_runs_on_the_top_pixel_at_each_scale_and_lets_the_bar_be_clicked() {
  let sway = Sway::start();
  let entered = Rc::new(Cell::new(0));
  let mut shell = start_hot_edge(&sway, &entered);
  run_until(&mut shell, "the bar and the strip", |platform| {
    platform.windows().count() == 2
      && platform.windows().all(|(id, _)| {
        platform
          .window_info(id)
          .is_some_and(|info| info.commits > 0)
      })
  });
  let mut pointer = VirtualPointer::new(&sway);
  for (scale, factor) in [
    ("1", 1.0),
    ("1.25", 1.25),
    ("1.5", 1.5),
    ("1.75", 1.75),
    ("2", 2.0),
  ] {
    sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", scale]);
    settle(&mut shell);
    let layout = ((1920.0 / factor) as u32, (1080.0 / factor) as u32);
    let before = entered.get();
    pointer.move_to(layout.0 / 2, 0, layout);
    run_until(&mut shell, "the dwell to pass", |_| {
      entered.get() == before + 1
    });
    // Off the edge onto the bar, and back: one more.
    pointer.move_to(layout.0 / 2, 10, layout);
    settle(&mut shell);
    pointer.move_to(layout.0 / 3, 0, layout);
    run_until(&mut shell, "the second touch", |_| {
      entered.get() == before + 2
    });
    pointer.move_to(layout.0 / 2, 10, layout);
    settle(&mut shell);
    assert_eq!(entered.get(), before + 2, "at {scale}");

    // A click at the top of the bar's button, under the strip, reaches it.
    let id = shell
      .platform()
      .windows()
      .find(|(_, window)| window.surface().height == 30)
      .map(|(id, _)| id)
      .expect("the bar is held");
    let rect = button(shell.platform(), id, |button| button.rect());
    let before_label = label(shell.platform(), id);
    pointer.move_to(
      (rect.x + rect.width / 2.0) as u32,
      rect.y as u32 + 1,
      layout,
    );
    pointer.click();
    run_until(&mut shell, "the click on the bar", |platform| {
      label(platform, id) != before_label
    });
  }
}

#[test]
#[ignore = "needs headless Sway"]
fn output_info_follows_a_scale_change() {
  let sway = Sway::start();
  let info = Rc::new(Cell::new(None));
  let held = Rc::clone(&info);
  let mut shell = Shell::new(sway.connect(), move |cx| {
    held.set(Some(cx.output_info("HEADLESS-1")));
  })
  .expect("the root closure runs");
  let info = info.take().expect("root ran");
  let size = move || {
    info
      .get_untracked()
      .map(|info| (info.width, info.height, info.fractional_scale))
  };
  run_until(&mut shell, "HEADLESS-1", |_| size().is_some());
  sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", "1.5"]);
  run_until(&mut shell, "the new scale", |_| {
    size() == Some((1280, 720, 1.5))
  });
  sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", "1"]);
  run_until(&mut shell, "scale 1", |_| size() == Some((1920, 1080, 1.0)));
}

/// `cx.scale()` inside a window follows its output's scale, fractional ones
/// included.
#[test]
#[ignore = "needs headless Sway"]
fn a_windows_scale_follows_its_outputs() {
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "scale", "1.5"]);
  let seen = Rc::new(Cell::new(None));
  let told = Rc::clone(&seen);
  let mut shell = Shell::new(sway.connect(), move |cx| {
    cx.per_output(move |_, output| {
      let told = Rc::clone(&told);
      let row = Row::new().children_keyed(
        || vec![()],
        |_| (),
        move |cx, _| {
          let (scale, told) = (cx.scale(), Rc::clone(&told));
          Text::new(move || {
            told.set(Some(scale.get()));
            format!("{}", scale.get())
          })
        },
      );
      let edges = Edge::Top | Edge::Left | Edge::Right;
      vec![
        PanelWindow::new(output)
          .anchors(edges)
          .height(30)
          .child(row),
      ]
    });
  })
  .expect("the root closure runs");
  for scale in ["1.5", "1.25", "1.75", "2", "1"] {
    sway.msg(&["output", "HEADLESS-1", "scale", scale]);
    let wanted = scale.parse().ok();
    run_until(&mut shell, scale, |_| seen.get() == wanted);
  }
}

/// A seconds clock ticks while its panel is on the screen and wakes
/// nothing while the panel is hidden, as it would be on another
/// workspace's output or behind `visible`.
#[test]
#[ignore = "needs headless Sway"]
fn a_hidden_panel_with_a_seconds_clock_wakes_nothing() {
  let sway = Sway::start();
  let wanted = Rc::new(Cell::new(None));
  let held = Rc::clone(&wanted);
  let mut shell = Shell::new(sway.connect(), move |cx| {
    let visible = cx.signal(true);
    cx.per_output(move |cx, output| {
      let clock = cx.clock(Precision::Second);
      held.set(Some((visible, clock)));
      let seconds = move || format!("{}", clock.get().second());
      vec![
        PanelWindow::new(output)
          .anchors(Edge::Top | Edge::Left | Edge::Right)
          .height(30)
          .visible(move || visible.get())
          .child(Text::new(seconds)),
      ]
    });
  })
  .expect("the root closure runs");
  // Whether the panel has a surface that drew; hidden, it has none.
  let surface = |platform: &Platform| {
    let (id, _) = platform.windows().next()?;
    platform
      .window_info(id)
      .map(|info| info.shown && info.commits > 0)
  };
  run_until(&mut shell, "the panel's first frame", |platform| {
    surface(platform) == Some(true)
  });
  // Startup can commit extra frames before the clock connects to the bus.
  let (visible, clock) = wanted.take().expect("the output has a clock");
  let start = clock.get().timestamp().as_second();
  run_until(&mut shell, "two clock ticks", |_| {
    clock.get().timestamp().as_second() >= start + 2
  });
  visible.set(false);
  run_until(&mut shell, "the panel to hide", |platform| {
    surface(platform) == Some(false)
  });
  settle(&mut shell);
  wakes_nothing(&mut shell, "with the clock's only panel hidden");
  visible.set(true);
  run_until(&mut shell, "the panel back", |platform| {
    surface(platform) == Some(true)
  });
  let commits = shell.platform().stats().commits;
  run_until(&mut shell, "the clock to tick again", |platform| {
    platform.stats().commits > commits + 1
  });
}

/// Headless outputs have no gamma, so Sway may refuse it; either way the
/// tint goes out once and nothing wakes the shell after.
#[test]
#[ignore = "needs headless Sway"]
fn a_counter_bar_with_night_light_on_wakes_nothing() {
  let sway = Sway::start();
  let mut shell = Shell::new(sway.connect(), |cx| {
    cx.night_light(Some(4500));
    cx.per_output(counter::bar);
  })
  .expect("the root closure runs");
  run_until(&mut shell, "the bar's first frame", |platform| {
    shown_on(platform, "HEADLESS-1").is_some()
  });
  settle(&mut shell);
  wakes_nothing(&mut shell, "with night light on");
}

/// A counter bar beside a reader of the work area, which the bar's zone
/// shrinks: the probe is configured as the bar takes its zone, then
/// nothing wakes the shell.
#[test]
#[ignore = "needs headless Sway"]
fn a_counter_bar_reading_the_work_area_wakes_nothing() {
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", "1"]);
  let area = Rc::new(Cell::new(None));
  let read = Rc::clone(&area);
  let mut shell = Shell::new(sway.connect(), move |cx| {
    let work_area = cx.work_area("HEADLESS-1");
    cx.effect(move || read.set(work_area.get()));
    cx.per_output(counter::bar);
  })
  .expect("the root closure runs");
  run_until(&mut shell, "the bar's first frame", |platform| {
    shown_on(platform, "HEADLESS-1").is_some()
  });
  settle(&mut shell);
  assert_eq!(area.get(), Some((1920, 1050)), "the bar's zone taken off");
  wakes_nothing(&mut shell, "with the work area read");
}

#[test]
#[ignore = "needs headless Sway"]
fn a_hot_edge_wakes_nothing_while_the_pointer_is_elsewhere_or_rests_on_it() {
  let sway = Sway::start();
  let entered = Rc::new(Cell::new(0));
  let mut shell = start_hot_edge(&sway, &entered);
  run_until(&mut shell, "the bar and the strip", |platform| {
    platform.windows().count() == 2
  });
  let mut pointer = VirtualPointer::new(&sway);
  pointer.move_to(900, 600, (1920, 1080));
  settle(&mut shell);
  wakes_nothing(&mut shell, "with the pointer away from the edge");
  pointer.move_to(900, 0, (1920, 1080));
  run_until(&mut shell, "the dwell to pass", |_| entered.get() == 1);
  settle(&mut shell);
  wakes_nothing(&mut shell, "with the pointer resting on the edge");
  assert_eq!(entered.get(), 1);
}

/// The close delay's timer is armed only while the pointer is away
/// after a touch, and once `on_leave` ran nothing wakes.
#[test]
#[ignore = "needs headless Sway"]
fn a_hot_edge_with_a_close_delay_wakes_nothing_once_on_leave_ran() {
  let sway = Sway::start();
  let left = Rc::new(Cell::new(0));
  let leave = Rc::clone(&left);
  let mut shell = Shell::new(sway.connect(), move |cx| {
    let leave = Rc::clone(&leave);
    cx.per_output(move |cx, output| {
      let leave = Rc::clone(&leave);
      let edge = HotEdge::new(output, Edge::Top)
        .close_delay(Duration::from_millis(300))
        .on_enter(|_| {})
        .on_leave(move |_| leave.set(leave.get() + 1));
      vec![counter::bar(cx, output), edge.window(cx)]
    });
  })
  .expect("the root closure runs");
  // Both on screen, or the pointer enters the bar under the strip to come.
  run_until(&mut shell, "the bar and the strip", |platform| {
    platform
      .windows()
      .filter(|(id, _)| {
        platform
          .window_info(*id)
          .is_some_and(|info| info.commits > 0)
      })
      .count()
      == 2
  });
  let mut pointer = VirtualPointer::new(&sway);
  pointer.move_to(900, 0, (1920, 1080));
  settle(&mut shell);
  pointer.move_to(900, 600, (1920, 1080));
  run_until(&mut shell, "the close delay to pass", |_| left.get() == 1);
  settle(&mut shell);
  wakes_nothing(&mut shell, "after the close delay ran on_leave");
  assert_eq!(left.get(), 1);
}

#[test]
#[ignore = "needs headless Sway"]
fn a_hot_edge_with_a_child_runs_on_enter_and_on_leave_at_each_scale() {
  let sway = Sway::start();
  let (entered, left) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
  let (enter, leave) = (Rc::clone(&entered), Rc::clone(&left));
  let mut shell = Shell::new(sway.connect(), move |cx| {
    let (enter, leave) = (Rc::clone(&enter), Rc::clone(&leave));
    cx.per_output(move |cx, output| {
      let (enter, leave) = (Rc::clone(&enter), Rc::clone(&leave));
      // A visible handle 20 pixels tall on the bottom edge.
      let edge = HotEdge::new(output, Edge::Bottom)
        .on_enter(move |_| enter.set(enter.get() + 1))
        .on_leave(move |_| leave.set(leave.get() + 1))
        .window(cx)
        .height(20)
        .child(Button::new(Text::new("handle")));
      vec![edge]
    });
  })
  .expect("the root closure runs");
  run_until(&mut shell, "the strip", |platform| {
    platform.windows().any(|(id, _)| {
      platform
        .window_info(id)
        .is_some_and(|info| info.commits > 0)
    })
  });
  let mut pointer = VirtualPointer::new(&sway);
  for (scale, factor) in [("1", 1.0), ("1.5", 1.5), ("2", 2.0)] {
    sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", scale]);
    settle(&mut shell);
    let layout = ((1920.0 / factor) as u32, (1080.0 / factor) as u32);
    let before = (entered.get(), left.get());
    pointer.move_to(layout.0 / 2, layout.1 / 2, layout);
    settle(&mut shell);
    // Onto the handle, across it, and off it.
    pointer.move_to(layout.0 / 2, layout.1 - 5, layout);
    run_until(&mut shell, "the enter", |_| entered.get() == before.0 + 1);
    pointer.move_to(layout.0 / 3, layout.1 - 15, layout);
    settle(&mut shell);
    assert_eq!(entered.get(), before.0 + 1, "one touch at {scale}");
    assert_eq!(left.get(), before.1, "still on it at {scale}");
    pointer.move_to(layout.0 / 3, layout.1 / 2, layout);
    run_until(&mut shell, "the leave", |_| left.get() == before.1 + 1);
  }
}

/// The corners' radius and color signals.
type CornerSignals = (Signal<u32>, Signal<Color>);

/// A shell with rounded corners of `radius` on every output over what
/// `under` builds, and the radius and color signals.
fn start_corners(
  sway: &Sway,
  radius: u32,
  under: fn(&Cx, &Output) -> PanelWindow,
) -> (Shell, Signal<u32>, Signal<Color>) {
  let held: Rc<Cell<Option<CornerSignals>>> = Rc::default();
  let hold = Rc::clone(&held);
  let shell = Shell::new(sway.connect(), move |cx| {
    let radius = cx.signal(radius);
    let color = cx.signal(ScreenCorners::COLOR);
    hold.set(Some((radius, color)));
    cx.per_output(move |cx, output| {
      let mut windows = ScreenCorners::new(move || radius.get())
        .color(move || color.get())
        .windows(cx, output);
      windows.push(under(cx, output));
      windows
    });
  })
  .expect("the root closure runs");
  let (radius, color) = held.get().expect("the root ran");
  (shell, radius, color)
}

/// A gray background-layer panel over the whole output, so black corners
/// show.
fn backdrop(_cx: &Cx, output: &Output) -> PanelWindow {
  PanelWindow::new(output)
    .layer(Layer::Background)
    .anchors(Edge::Top | Edge::Bottom | Edge::Left | Edge::Right)
    .exclusive_zone(-1)
    .style(Style::new().background(Color::rgb(0x80, 0x80, 0x80)))
    .child(Spacer::new())
}

/// The four `side` square corners of `shot`, tiled two by two in their
/// places.
fn corners_of(shot: &Image, side: u32) -> Image {
  let mut rgba = Vec::new();
  for y in (0..side).chain(shot.height - side..shot.height) {
    for x in (0..side).chain(shot.width - side..shot.width) {
      let at = (y * shot.width + x) as usize * 4;
      rgba.extend_from_slice(&shot.rgba[at..at + 4]);
    }
  }
  Image {
    rgba,
    width: side * 2,
    height: side * 2,
  }
}

#[test]
#[ignore = "needs headless Sway"]
fn screen_corners_match_their_goldens_at_each_scale_and_follow_radius_and_color() {
  let sway = Sway::start();
  let (mut shell, radius, color) = start_corners(&sway, 20, backdrop);
  run_until(&mut shell, "the corners and the backdrop", |platform| {
    drawn(platform) == 5
  });
  for (scale, factor, suffix) in [
    ("1", 1.0, "1x"),
    ("1.25", 1.25, "1.25x"),
    ("1.5", 1.5, "1.5x"),
    ("1.75", 1.75, "1.75x"),
    ("2", 2.0, "2x"),
  ] {
    sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", scale]);
    settle(&mut shell);
    // The corner and four pixels of what is beside it.
    let side = (20.0 * factor) as u32 + 4;
    let shot = corners_of(&sway.screenshot("HEADLESS-1"), side);
    check_golden(&format!("corners@{suffix}"), &shot, shot.height);
  }

  let background = rgb(&sway.screenshot("HEADLESS-1"), 960, 540);
  color.set(Color::rgb(255, 0, 0));
  settle(&mut shell);
  assert_eq!(rgb(&sway.screenshot("HEADLESS-1"), 0, 0), [255, 0, 0]);
  radius.set(0);
  settle(&mut shell);
  let shot = sway.screenshot("HEADLESS-1");
  assert_eq!(rgb(&shot, 0, 0), background, "0 turns the corners off");
  assert_eq!(rgb(&shot, 1919, 1079), background);
}

#[test]
#[ignore = "needs headless Sway"]
fn a_click_in_a_screen_corner_reaches_the_bar_below_at_each_scale() {
  let sway = Sway::start();
  let (mut shell, _, _) = start_corners(&sway, 32, counter::bar);
  run_until(&mut shell, "the bar and the corners", |platform| {
    drawn(platform) == 5
  });
  let mut pointer = VirtualPointer::new(&sway);
  for (scale, factor) in [
    ("1", 1.0),
    ("1.25", 1.25),
    ("1.5", 1.5),
    ("1.75", 1.75),
    ("2", 2.0),
  ] {
    sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", scale]);
    settle(&mut shell);
    let id = shell
      .platform()
      .windows()
      .find(|(_, window)| window.surface().height == 30)
      .map(|(id, _)| id)
      .expect("the bar is held");
    let rect = button(shell.platform(), id, |button| button.rect());
    let (x, y) = (rect.x as u32 + 1, rect.y as u32 + 1);
    // Inside the top-left corner's square, where it paints.
    let off_center = (32.0 - x as f32).hypot(32.0 - y as f32);
    assert!(off_center > 33.0, "({x}, {y}) is in the painted part");
    let layout = ((1920.0 / factor) as u32, (1080.0 / factor) as u32);
    let before = label(shell.platform(), id);
    pointer.move_to(x, y, layout);
    pointer.click();
    run_until(&mut shell, "the click on the bar", |platform| {
      label(platform, id) != before
    });
  }
}

/// An overlay over the whole bar, masked to its content: a 60 pixel box
/// at its right end that counts clicks. A click on the bar's button,
/// under the overlay, reaches the bar, and one on the box the box.
#[test]
#[ignore = "needs headless Sway"]
fn a_content_mask_lets_clicks_through_beside_the_content_at_each_scale() {
  let sway = Sway::start();
  let hits = Rc::new(Cell::new(0));
  let count = Rc::clone(&hits);
  let mut shell = Shell::new(sway.connect(), move |cx| {
    let count = Rc::clone(&count);
    cx.per_output(move |cx, output| {
      let count = Rc::clone(&count);
      let overlay = PanelWindow::new(output)
        .anchors(Edge::Top | Edge::Left | Edge::Right)
        .height(30)
        .exclusive_zone(-1)
        .layer(Layer::Overlay)
        .mask_content(true)
        .child(
          Row::new().child(Spacer::new()).child(
            Button::new(Spacer::new())
              .style(
                Style::new()
                  .width(60.0)
                  .height(30.0)
                  .background(Color::rgb(0x20, 0x20, 0x20)),
              )
              .on_click(move |_| count.set(count.get() + 1)),
          ),
        );
      vec![counter::bar(cx, output), overlay]
    });
  })
  .expect("the root closure runs");
  run_until(&mut shell, "the bar and the overlay", |platform| {
    drawn(platform) == 2
  });
  let mut pointer = VirtualPointer::new(&sway);
  for (scale, factor) in [
    ("1", 1.0),
    ("1.25", 1.25),
    ("1.5", 1.5),
    ("1.75", 1.75),
    ("2", 2.0),
  ] {
    sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", scale]);
    settle(&mut shell);
    let layout = ((1920.0 / factor) as u32, (1080.0 / factor) as u32);
    let id = shell
      .platform()
      .windows()
      .find(|(_, window)| window.surface().layer != Layer::Overlay)
      .map(|(id, _)| id)
      .expect("the bar is held");
    let (x, y) = button_center(shell.platform(), id);
    let before = label(shell.platform(), id);
    pointer.move_to(x, y, layout);
    pointer.click();
    run_until(&mut shell, "the click on the bar", |platform| {
      label(platform, id) != before
    });
    let before = hits.get();
    pointer.move_to(layout.0 - 30, 15, layout);
    pointer.click();
    run_until(&mut shell, "the click on the box", |_| {
      hits.get() == before + 1
    });
  }
  settle(&mut shell);
  wakes_nothing(&mut shell, "with a content mask at rest");
}

#[test]
#[ignore = "needs headless Sway"]
fn screen_corners_wake_nothing_while_idle() {
  let sway = Sway::start();
  let (mut shell, _, _) = start_corners(&sway, 12, counter::bar);
  run_until(&mut shell, "the bar and the corners", |platform| {
    drawn(platform) == 5
  });
  settle(&mut shell);
  wakes_nothing(&mut shell, "with corners shown");
}

#[test]
#[ignore = "needs headless Sway"]
fn screen_corners_come_and_go_with_their_output_and_free_their_nodes() {
  let sway = Sway::start();
  let runtime = Runtime::current();
  let (mut shell, _, _) = start_corners(&sway, 12, backdrop);
  run_until(&mut shell, "the first output's corners", |platform| {
    drawn(platform) == 5
  });
  settle(&mut shell);
  runtime.flush();
  let nodes = runtime.node_count();

  sway.msg(&["create_output"]);
  run_until(&mut shell, "corners on the new output", |platform| {
    drawn(platform) == 10 && on(platform, "HEADLESS-2") == 5
  });
  settle(&mut shell);
  assert!(runtime.node_count() > nodes, "the new corners have nodes");

  sway.msg(&["output", "HEADLESS-2", "unplug"]);
  run_until(&mut shell, "the new output's corners to go", |platform| {
    platform.windows().count() == 5 && platform.outputs().all(|output| output.name != "HEADLESS-2")
  });
  runtime.flush();
  assert_eq!(
    runtime.node_count(),
    nodes,
    "HEADLESS-2's corners are freed"
  );
}

#[test]
#[ignore = "needs headless Sway"]
fn dragging_a_panels_handle_moves_it_inside_the_output_at_each_scale() {
  const RED: Color = Color::rgb(0xff, 0, 0);
  let sway = Sway::start();
  let runtime = Runtime::current();
  let position: Rc<Cell<Option<Signal<Point>>>> = Rc::default();
  let held = Rc::clone(&position);
  let mut shell = Shell::new(sway.connect(), move |cx| {
    let at = cx.signal(Point::new(100.0, 100.0));
    held.set(Some(at));
    cx.per_output(move |_, output| {
      PanelWindow::new(output)
        .width(300)
        .height(200)
        .position(at)
        .style(Style::new().background(RED))
        .child(Button::new(Spacer::new()).on_press(|cx| cx.start_move()))
    });
  })
  .expect("the root closure runs");
  let position = position.get().expect("the root ran");
  run_until(&mut shell, "the panel", |platform| {
    shown_on(platform, "HEADLESS-1").is_some()
  });
  let mut pointer = VirtualPointer::new(&sway);
  for (scale, factor) in [
    ("1", 1.0),
    ("1.25", 1.25),
    ("1.5", 1.5),
    ("1.75", 1.75),
    ("2", 2.0),
  ] {
    sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", scale]);
    position.set(Point::new(100.0, 100.0));
    settle(&mut shell);
    let info = shell
      .platform()
      .outputs()
      .next()
      .expect("one output")
      .clone();
    let layout = (info.width, info.height);

    // Held 50 pixels in, dragged 200 right and 100 down in steps.
    pointer.move_to(150, 150, layout);
    pointer.press(VirtualPointer::LEFT);
    settle(&mut shell);
    for step in 1..=10 {
      pointer.move_to(150 + 20 * step, 150 + 10 * step, layout);
      shell
        .dispatch(Some(Duration::from_millis(20)))
        .expect("the connection works");
    }
    pointer.release(VirtualPointer::LEFT);
    settle(&mut shell);
    let at = position.get_untracked();
    assert!(
      (at.x - 300.0).abs() <= 1.0 && (at.y - 200.0).abs() <= 1.0,
      "moved to {at:?} at {scale}"
    );
    // The compositor shows it there: red inside the new place, and not
    // where it was.
    let shot = sway.screenshot("HEADLESS-1");
    let physical = |x: f32, y: f32| ((x * factor) as u32, (y * factor) as u32);
    let (x, y) = physical(at.x + 150.0, at.y + 100.0);
    assert_eq!(rgb(&shot, x, y), [0xff, 0, 0], "the panel at {scale}");
    let (x, y) = physical(110.0, 110.0);
    assert_ne!(rgb(&shot, x, y), [0xff, 0, 0], "left behind at {scale}");

    // Dragged past the bottom right corner, it stops at the output's edge.
    pointer.move_to(400, 250, layout);
    pointer.press(VirtualPointer::LEFT);
    settle(&mut shell);
    pointer.move_to(layout.0 - 1, layout.1 - 1, layout);
    settle(&mut shell);
    pointer.release(VirtualPointer::LEFT);
    settle(&mut shell);
    let edge = Point::new(info.width as f32 - 300.0, info.height as f32 - 200.0);
    assert_eq!(position.get_untracked(), edge, "kept inside at {scale}");
    let id = shown_on(shell.platform(), "HEADLESS-1").expect("the panel is shown");
    let (_, window) = shell
      .platform()
      .windows()
      .find(|(held, _)| *held == id)
      .expect("held");
    assert_eq!(
      window.surface().margins,
      Margins::new(edge.y as i32, 0, 0, edge.x as i32)
    );
    pointer.move_to(10, 10, layout);
    settle(&mut shell);
  }
  // Over the panel after the drags, nothing wakes.
  let at = position.get_untracked();
  pointer.move_to(at.x as u32 + 20, at.y as u32 + 20, (960, 540));
  settle(&mut shell);
  wakes_nothing(&mut shell, "resting on a dragged panel");
  drop(shell);
  runtime.flush();
}

/// `rect.x` and `rect.y` of the workspace on HEADLESS-1: where the space
/// other windows get starts, past every exclusive zone.
fn workspace_origin(sway: &Sway) -> (u32, u32) {
  let json: String = sway
    .msg(&["-t", "get_workspaces"])
    .split_whitespace()
    .collect();
  // Sway writes each workspace's rect before its output.
  let before = json
    .find("\"output\":\"HEADLESS-1\"")
    .map(|at| &json[..at])
    .unwrap_or_else(|| panic!("no workspace on HEADLESS-1: {json}"));
  let rect = &before[before.rfind("\"rect\":").expect("a workspace has a rect")..];
  let field = |name: &str| -> u32 {
    rect
      .split(&format!("\"{name}\":"))
      .nth(1)
      .and_then(|rest| rest.split([',', '}']).next())
      .and_then(|value| value.trim().parse().ok())
      .unwrap_or_else(|| panic!("no rect.{name} in {rect}"))
  };
  (field("x"), field("y"))
}

#[test]
#[ignore = "needs headless Sway"]
fn reserved_edges_keep_their_zones_at_each_scale_and_wake_nothing() {
  let sway = Sway::start();
  let mut shell = Shell::new(sway.connect(), |cx| {
    cx.per_output(|_cx, output| {
      vec![
        PanelWindow::reserve_edge(output, Edge::Left, 50),
        PanelWindow::reserve_edge(output, Edge::Top, 20),
      ]
    });
  })
  .expect("the root closure runs");
  run_until(&mut shell, "both strips", |platform| drawn(platform) == 2);
  for scale in ["1", "1.25", "1.5", "1.75", "2"] {
    sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", scale]);
    settle(&mut shell);
    assert_eq!(workspace_origin(&sway), (50, 20), "at {scale}");
  }
  wakes_nothing(&mut shell, "holding two zones");
}

/// A panel's `visible` and `shown` signals.
type Shown = (Signal<bool>, Signal<bool>);

/// A magenta 300 by 200 panel at the top of each output, shown while the
/// first signal is true and 150 ms more, writing the second.
fn start_hidden_panel(sway: &Sway) -> (Shell, Signal<bool>, Signal<bool>) {
  let held: Rc<Cell<Option<Shown>>> = Rc::default();
  let hold = Rc::clone(&held);
  let shell = Shell::new(sway.connect(), move |cx| {
    let (visible, shown) = (cx.signal(false), cx.signal(false));
    hold.set(Some((visible, shown)));
    cx.per_output(move |_cx, output| {
      PanelWindow::new(output)
        .anchors(Edge::Top)
        .width(300)
        .height(200)
        .visible(move || visible.get())
        .exit(Duration::from_millis(150))
        .shown(shown)
        .style(Style::new().background(Color::rgb(0xff, 0x00, 0xff)))
    });
  })
  .expect("the root closure runs");
  let (visible, shown) = held.get().expect("the root ran");
  (shell, visible, shown)
}

/// Whether the screen shows magenta in the middle of the panel's place.
fn magenta_at_top(sway: &Sway) -> bool {
  let shot = sway.screenshot("HEADLESS-1");
  let at = ((100 * shot.width + shot.width / 2) * 4) as usize;
  shot.rgba[at..at + 3] == [0xff, 0x00, 0xff]
}

#[test]
#[ignore = "needs headless Sway"]
fn a_hidden_panel_leaves_the_screen_after_its_exit_and_shown_follows_at_each_scale() {
  let sway = Sway::start();
  let (mut shell, visible, shown) = start_hidden_panel(&sway);
  settle(&mut shell);
  assert_eq!(shell.platform().windows().count(), 1, "held while hidden");
  assert_eq!(drawn(shell.platform()), 0, "with no surface");
  wakes_nothing(&mut shell, "while hidden");
  for scale in ["1", "1.25", "1.5", "1.75", "2"] {
    sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", scale]);
    visible.set(true);
    run_until(&mut shell, "the panel on screen", |_| shown.get_untracked());
    assert!(magenta_at_top(&sway), "at {scale}");
    visible.set(false);
    let hidden = Instant::now();
    run_until(&mut shell, "the panel to leave", |_| !shown.get_untracked());
    assert!(hidden.elapsed() >= Duration::from_millis(100), "at {scale}");
    assert!(!magenta_at_top(&sway), "gone at {scale}");
    assert_eq!(shell.platform().windows().count(), 1);
  }
  settle(&mut shell);
  wakes_nothing(&mut shell, "after the exit");
}

/// A 300 by 200 popover tied to the signal it returns, on every output.
fn start_popover(sway: &Sway) -> (Shell, Signal<bool>) {
  let held: Rc<Cell<Option<Signal<bool>>>> = Rc::default();
  let hold = Rc::clone(&held);
  let shell = Shell::new(sway.connect(), move |cx| {
    let open = cx.signal(false);
    hold.set(Some(open));
    cx.popover(open, Reveal::slide(Edge::Top), |_cx, output| {
      PanelWindow::new(output)
        .anchors(Edge::Top)
        .width(300)
        .height(200)
        .style(Style::new().background(Color::rgb(0x20, 0x20, 0x20)))
        .child(Text::new("popover"))
    });
  })
  .expect("the root closure runs");
  (shell, held.get().expect("the root ran"))
}

/// How many of the shell's windows have committed a frame.
fn drawn(platform: &Platform) -> usize {
  platform
    .windows()
    .filter(|(id, _)| {
      platform
        .window_info(*id)
        .is_some_and(|info| info.commits > 0)
    })
    .count()
}

#[test]
#[ignore = "needs headless Sway"]
fn a_popover_exists_only_while_open_and_escape_closes_it_at_each_scale() {
  let sway = Sway::start();
  let runtime = Runtime::current();
  let (mut shell, open) = start_popover(&sway);
  settle(&mut shell);
  runtime.flush();
  let nodes = runtime.node_count();
  assert_eq!(
    shell.platform().windows().count(),
    0,
    "closed, nothing is built"
  );
  wakes_nothing(&mut shell, "while closed");

  let mut keyboard = VirtualKeyboard::new(&sway);
  for scale in ["1", "1.25", "1.5", "1.75", "2"] {
    sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", scale]);
    open.set(true);
    run_until(&mut shell, "the popover", |platform| drawn(platform) == 1);
    let id = shown_on(shell.platform(), "HEADLESS-1").expect("shown");
    let info = shell.platform().window_info(id).expect("held");
    assert_eq!(info.size, Some((300, 200)), "at {scale}");
    settle(&mut shell);
    // It holds the keyboard, so Escape reaches it.
    keyboard.tap(keys::ESC);
    run_until(&mut shell, "Escape to close it", |_| !open.get_untracked());
    let closed = Instant::now();
    run_until(&mut shell, "the popover to go", |platform| {
      platform.windows().count() == 0
    });
    // It slides out for 200 ms before it goes; a timer can't fire early.
    assert!(closed.elapsed() >= Duration::from_millis(150), "at {scale}");
    runtime.flush();
    assert_eq!(runtime.node_count(), nodes, "freed at {scale}");
  }

  // Open, it follows the outputs.
  sway.msg(&["output", "HEADLESS-1", "scale", "1"]);
  open.set(true);
  sway.msg(&["create_output"]);
  run_until(&mut shell, "a popover on each output", |platform| {
    drawn(platform) == 2
  });
  sway.msg(&["output", "HEADLESS-2", "unplug"]);
  run_until(&mut shell, "the second to go", |platform| {
    platform.windows().count() == 1
  });
  open.set(false);
  run_until(&mut shell, "both to go", |platform| {
    platform.windows().count() == 0
  });
  settle(&mut shell);
  wakes_nothing(&mut shell, "closed again");
}

#[test]
#[ignore = "needs headless Sway"]
fn ipc_toggle_opens_and_closes_a_popover_from_the_command_line() {
  run_as_child();
  let sway = Sway::start();
  let shell = ExampleBar::spawn(
    &sway,
    this_as_shell(
      module_path!(),
      "ipc_toggle_opens_and_closes_a_popover_from_the_command_line",
    ),
    &[(CHILD, "popover")],
  );
  shell.wait_for("open is false");
  assert_eq!(ipc_call(&sway, "popover", "toggle"), "{\"ok\":\"\"}\n");
  shell.wait_for("open is true");
  ipc_call(&sway, "popover", "toggle");
  shell.wait_for("open is false");
  ipc_call(&sway, "popover", "open");
  shell.wait_for("open is true");
  ipc_call(&sway, "popover", "close");
  shell.wait_for("open is false");
}

#[test]
#[ignore = "needs headless Sway"]
fn a_popover_group_keeps_one_member_open_from_the_command_line() {
  run_as_child();
  let sway = Sway::start();
  let shell = ExampleBar::spawn(
    &sway,
    this_as_shell(
      module_path!(),
      "a_popover_group_keeps_one_member_open_from_the_command_line",
    ),
    &[(CHILD, "popover group")],
  );
  shell.wait_for("open are false false");
  ipc_call(&sway, "a", "open");
  shell.wait_for("open are true false");
  ipc_call(&sway, "b", "toggle");
  shell.wait_for("open are false true");
  ipc_call(&sway, "a", "toggle");
  shell.wait_for("open are true false");
  ipc_call(&sway, "a", "close");
  shell.wait_for("open are false false");
}

/// Two popovers of a group, with a slow exit, so both show as they switch.
fn start_group(sway: &Sway) -> (Shell, [Signal<bool>; 2]) {
  let held: Rc<Cell<Option<[Signal<bool>; 2]>>> = Rc::default();
  let hold = Rc::clone(&held);
  let shell = Shell::new(sway.connect(), move |cx| {
    let members = cx.popover_group(["left", "right"]);
    hold.set(Some(members));
    for (open, edge) in members.into_iter().zip([Edge::Left, Edge::Right]) {
      let reveal = Reveal::slide(edge).exit(Transition::new(300));
      cx.popover(open, reveal, move |_cx, output| {
        PanelWindow::new(output)
          .anchors(edge)
          .width(200)
          .height(200)
          .style(Style::new().background(Color::rgb(0x20, 0x20, 0x20)))
      });
    }
  })
  .expect("the root closure runs");
  (shell, held.get().expect("the root ran"))
}

#[test]
#[ignore = "needs headless Sway"]
fn opening_a_group_member_closes_the_other_and_only_the_open_one_takes_input() {
  let sway = Sway::start();
  let runtime = Runtime::current();
  let (mut shell, [left, right]) = start_group(&sway);
  settle(&mut shell);
  runtime.flush();
  let nodes = runtime.node_count();
  left.set(true);
  run_until(&mut shell, "the left drawer", |platform| {
    drawn(platform) == 1
  });
  settle(&mut shell);
  let first = shown_on(shell.platform(), "HEADLESS-1").expect("shown");
  right.set(true);
  run_until(&mut shell, "both while the left moves out", |platform| {
    drawn(platform) == 2
  });
  assert!(!left.get_untracked(), "the group closed it");
  let (_, window) = shell
    .platform()
    .windows()
    .find(|(id, _)| *id == first)
    .expect("still moving out");
  assert_eq!(
    window.surface().mask,
    Some(Region::empty()),
    "it takes no clicks"
  );
  assert_eq!(window.surface().keyboard_focus, KeyboardFocus::None);
  assert_eq!(
    window.focus_grab().map(|grab| grab.get_untracked()),
    Some(false)
  );
  run_until(&mut shell, "the left drawer to go", |platform| {
    platform.windows().count() == 1
  });
  right.set(false);
  run_until(&mut shell, "both gone", |platform| {
    platform.windows().count() == 0
  });
  settle(&mut shell);
  runtime.flush();
  assert_eq!(runtime.node_count(), nodes, "freed");
  wakes_nothing(&mut shell, "closed");
}

#[test]
#[ignore = "needs headless Sway"]
fn a_panicking_popover_build_is_logged_with_its_call_site_and_the_shell_runs_on() {
  let sway = Sway::start();
  let logs = Logs::default();
  let _guard = logs.install();
  let held: Rc<Cell<Option<Signal<bool>>>> = Rc::default();
  let hold = Rc::clone(&held);
  let mut shell = Shell::new(sway.connect(), move |cx| {
    let open = cx.signal(false);
    hold.set(Some(open));
    cx.popover(open, Reveal::pop(), |_cx, _output| -> PanelWindow {
      panic!("no popover")
    });
    cx.per_output(counter::bar);
  })
  .expect("the root closure runs");
  let open = held.get().expect("the root ran");
  run_until(&mut shell, "the bar", |platform| {
    shown_on(platform, "HEADLESS-1").is_some()
  });
  open.set(true);
  let result = panic::catch_unwind(AssertUnwindSafe(|| {
    run_until(&mut shell, "the panic's log line", |_| {
      logs.text().contains("no popover")
    });
  }));
  assert!(result.is_ok(), "a panic escaped Shell::dispatch");
  let text = logs.text();
  assert!(
    text.contains("per_output[HEADLESS-1] (called at crates/crabshell/tests/headless/bar.rs:"),
    "logged with the config's call site: {text}"
  );
  settle(&mut shell);
  assert_eq!(shell.platform().windows().count(), 1, "the bar stays");
}

/// The font file the bundled-font tests read, as a config would bundle it.
pub(super) const BUNDLED_FONT: &str = "/usr/share/fonts/dejavu/DejaVuSans.ttf";

#[test]
#[ignore = "needs headless Sway"]
fn a_bundled_font_lays_out_the_bar_and_measures_with_it() {
  // Leaked, as `include_bytes!` would keep them.
  let Ok(bytes) = std::fs::read(BUNDLED_FONT) else {
    eprintln!("skipped: no {BUNDLED_FONT}");
    return;
  };
  let bytes: &'static [u8] = Box::leak(bytes.into_boxed_slice());
  let font = Font::new("DejaVu Sans", 13.0);
  let sway = Sway::start();
  let measured = Rc::new(Cell::new(None));
  let mut shell = Shell::new(sway.connect(), |cx| {
    cx.add_font(bytes);
    measured.set(Some(cx.measure_text("clicked 0 times", font)));
    cx.per_output(move |cx, output| counter::bar(cx, output).style(Style::new().font(font)));
  })
  .expect("the root closure runs");
  run_until(&mut shell, "the bar", |platform| {
    shown_on(platform, "HEADLESS-1").is_some()
  });
  let id = shown_on(shell.platform(), "HEADLESS-1").expect("the bar is shown");
  // Every face is the bundled one's: the platform lays out with the fonts
  // the root context added to, and fontconfig loaded no file.
  let fonts = shell.platform().text_system().font_system();
  let bundled = |source: &Source| matches!(source, Source::Binary(_));
  let files = fonts.db().faces().filter(|face| !bundled(&face.source));
  assert_eq!(files.count(), 0, "faces were loaded from files");
  assert!(!fonts.db().is_empty());
  drop(fonts);
  assert_eq!(label(shell.platform(), id), "clicked 0 times");
  let width = button(shell.platform(), id, |button| {
    button.children().next().expect("the label").rect().width
  });
  let measured = measured.get().expect("root measured");
  assert_eq!(measured.width.ceil(), width);
}

#[test]
#[ignore = "needs headless Sway"]
fn a_click_on_a_link_in_a_button_runs_on_link_at_each_scale() {
  for (scale, factor) in [("1", 1.0), ("1.5", 1.5)] {
    let sway = Sway::start();
    sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", scale]);
    let opened = Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let clicks = Rc::new(Cell::new(0));
    let (log, count) = (Rc::clone(&opened), Rc::clone(&clicks));
    let mut shell = Shell::new(sway.connect(), move |cx| {
      let (log, count) = (Rc::clone(&log), Rc::clone(&count));
      cx.per_output(move |_cx, output| {
        let (log, count) = (Rc::clone(&log), Rc::clone(&count));
        let body = parse_markup("read <a href=\"https://example.org\">the notes</a>");
        let text = Text::rich(body).on_link(move |_cx, url| log.borrow_mut().push(url.to_owned()));
        PanelWindow::new(output)
          .anchors(Edge::Top | Edge::Left | Edge::Right)
          .height(30)
          .child(
            Row::new()
              .padding(4, 8)
              .align(Align::Center)
              .child(Button::new(text).on_click(move |_| count.set(count.get() + 1))),
          )
      });
    })
    .expect("the root closure runs");
    run_until(&mut shell, "the bar's first frame", |platform| {
      shown_on(platform, "HEADLESS-1").is_some()
    });
    settle(&mut shell);
    let id = shown_on(shell.platform(), "HEADLESS-1").expect("the bar is shown");
    // The middle of the link's glyphs, where layout put them.
    let (x, y) = button(shell.platform(), id, |button| {
      let label = button.children().next().expect("the button holds its text");
      let Content::Text(text) = label.content() else {
        panic!("the label is text");
      };
      let run = text.runs().next().expect("one line");
      let link: Vec<_> = run.glyphs.iter().filter(|g| g.metadata == 2).collect();
      let (first, last) = (link[0], link[link.len() - 1]);
      let origin = text.origin();
      (
        (origin.x + (first.x + last.x + last.w) / 2.0) as u32,
        (origin.y + run.line_top + run.line_height / 2.0) as u32,
      )
    });
    let mut pointer = VirtualPointer::new(&sway);
    settle(&mut shell);
    let layout = ((1920.0 / factor) as u32, (1080.0 / factor) as u32);
    pointer.move_to(x, y, layout);
    pointer.click();
    run_until(&mut shell, "the link to open", |_| {
      !opened.borrow().is_empty()
    });
    assert_eq!(*opened.borrow(), ["https://example.org"], "at {scale}");
    assert_eq!(clicks.get(), 0, "the button got the click at {scale}");
  }
}

#[test]
#[ignore = "needs headless Sway"]
fn unplugging_an_output_drops_its_bar_and_frees_its_nodes() {
  let sway = Sway::start();
  let runtime = Runtime::current();
  let mut shell = start(&sway);
  run_until(&mut shell, "the first bar", |platform| {
    shown_on(platform, "HEADLESS-1").is_some()
  });
  settle(&mut shell);
  runtime.flush();
  let nodes = runtime.node_count();

  sway.msg(&["create_output"]);
  run_until(&mut shell, "a bar on the new output", |platform| {
    shown_on(platform, "HEADLESS-2").is_some()
  });
  settle(&mut shell);
  assert!(runtime.node_count() > nodes, "the second bar has nodes");

  // Sway closes the bar's surface before it removes the output, so this
  // takes per_output's closed-window path; its unit tests guard the
  // removal path.
  sway.msg(&["output", "HEADLESS-2", "unplug"]);
  run_until(&mut shell, "the second bar to go", |platform| {
    platform.windows().count() == 1 && platform.outputs().all(|output| output.name != "HEADLESS-2")
  });
  runtime.flush();
  // All but HEADLESS-2's persisted click count, which the shell keeps for
  // when it comes back.
  assert_eq!(
    runtime.node_count(),
    nodes + 1,
    "per_output's owner for HEADLESS-2 was disposed"
  );
}

/// The bar's background and the focused workspace's, from examples/bar.rs.
const BAR_BACKGROUND: [u8; 3] = [0x1e, 0x1e, 0x2e];
const FOCUSED: [u8; 3] = [0x45, 0x47, 0x5a];

/// The pixel at `x`, `y` of `shot`, without its alpha.
pub(super) fn rgb(shot: &Image, x: u32, y: u32) -> [u8; 3] {
  let at = (y as usize * shot.width as usize + x as usize) * 4;
  [shot.rgba[at], shot.rgba[at + 1], shot.rgba[at + 2]]
}

/// The columns of the focused workspace's button in the bar along the top
/// of `shot`: the longest run of its background on the rows between the
/// button's top edge and its text. A text edge can blend to that color
/// too, but never 16 pixels in a row.
fn focused_button(shot: &Image) -> Option<Range<u32>> {
  let close = |pixel: [u8; 3]| pixel.iter().zip(FOCUSED).all(|(a, b)| a.abs_diff(b) <= 2);
  let mut longest = 0..0;
  for y in 4..9 {
    let mut start = 0;
    for x in 0..=shot.width {
      if x < shot.width && close(rgb(shot, x, y)) {
        continue;
      }
      if x - start > longest.len() as u32 {
        longest = start..x;
      }
      start = x + 1;
    }
  }
  (longest.len() >= 16).then_some(longest)
}

/// Whether the columns `button` of the bar in `shot` hold a label on the
/// bar's background: an unfocused workspace's button.
fn labelled(shot: &Image, button: &Range<u32>) -> bool {
  let area = button.clone().flat_map(|x| (4..26).map(move |y| (x, y)));
  let pixels: Vec<[u8; 3]> = area.map(|(x, y)| rgb(shot, x, y)).collect();
  pixels.contains(&BAR_BACKGROUND) && pixels.iter().any(|pixel| *pixel != BAR_BACKGROUND)
}

/// Screenshots `output` until `ready` holds for it, failing after ten
/// seconds.
pub(super) fn wait_for_shot(sway: &Sway, output: &str, what: &str, ready: impl Fn(&Image) -> bool) {
  let deadline = Instant::now() + TIMEOUT;
  while !ready(&sway.screenshot(output)) {
    assert!(
      Instant::now() < deadline,
      "timed out waiting for {what} on {output}"
    );
    std::thread::sleep(Duration::from_millis(50));
  }
}

/// The private Sway's focused workspace, as `swaymsg -t get_workspaces`
/// says.
fn focused_in(sway: &Sway) -> Option<String> {
  let json = sway.msg(&["-t", "get_workspaces", "-r"]);
  let list: Vec<Workspace> = serde_json::from_str(&json).expect("swaymsg prints the list");
  list.into_iter().find(|ws| ws.focused).map(|ws| ws.name)
}

/// The private Sway with two 1920 by 1080 outputs side by side, focused
/// workspace 1 on HEADLESS-1 and workspace 2 on HEADLESS-2, and the bar
/// example showing them. Sway removes an empty workspace once it isn't
/// shown, so one output would never show two. Returns where workspace 1's
/// button is.
fn start_bar(release: bool) -> (Sway, ExampleBar, Range<u32>) {
  let sway = Sway::start();
  sway.msg(&[
    "output",
    "HEADLESS-1",
    "mode",
    "1920x1080",
    "position",
    "0",
    "0",
  ]);
  sway.msg(&["create_output"]);
  sway.msg(&[
    "output",
    "HEADLESS-2",
    "mode",
    "1920x1080",
    "position",
    "1920",
    "0",
  ]);
  let bar = ExampleBar::start(&sway, "bar", release, &[]);
  let deadline = Instant::now() + TIMEOUT;
  let one = loop {
    if let Some(one) = focused_button(&sway.screenshot("HEADLESS-1")) {
      break one;
    }
    assert!(
      Instant::now() < deadline,
      "workspace 1 never showed focused"
    );
    std::thread::sleep(Duration::from_millis(50));
  };
  wait_for_shot(&sway, "HEADLESS-2", "workspace 2, not focused", |shot| {
    focused_button(shot).is_none() && labelled(shot, &one)
  });
  assert_eq!(focused_in(&sway).as_deref(), Some("1"));
  (sway, bar, one)
}

#[test]
#[ignore = "needs headless Sway"]
fn the_bar_shows_each_outputs_workspaces_as_sway_switches() {
  let (sway, _bar, one) = start_bar(false);
  sway.msg(&["workspace", "2"]);
  // Each output's first button starts at the same place.
  wait_for_shot(&sway, "HEADLESS-2", "workspace 2, focused", |shot| {
    focused_button(shot).is_some_and(|two| two.start == one.start)
  });
  wait_for_shot(&sway, "HEADLESS-1", "workspace 1, not focused", |shot| {
    focused_button(shot).is_none() && labelled(shot, &one)
  });
}

#[test]
#[ignore = "needs headless Sway"]
fn clicking_a_workspace_focuses_it_in_the_private_sway() {
  let (sway, _bar, one) = start_bar(false);
  sway.msg(&["workspace", "2"]);
  wait_for_shot(&sway, "HEADLESS-1", "workspace 1, not focused", |shot| {
    focused_button(shot).is_none()
  });
  let mut pointer = VirtualPointer::new(&sway);
  let x = (one.start + one.end) / 2;
  // The shell takes the new pointer while its loop runs, in its own
  // process; a click before that misses, so it clicks until Sway agrees.
  let deadline = Instant::now() + TIMEOUT;
  while focused_in(&sway).as_deref() != Some("1") {
    assert!(
      Instant::now() < deadline,
      "the click never focused workspace 1"
    );
    pointer.move_to(x, 15, (3840, 1080));
    pointer.click();
    std::thread::sleep(Duration::from_millis(200));
  }
  wait_for_shot(&sway, "HEADLESS-1", "workspace 1, focused again", |shot| {
    focused_button(shot) == Some(one.clone())
  });
}

#[test]
#[ignore = "needs headless Sway"]
fn each_workspace_switch_logs_its_time_to_the_screen() {
  // Release, as a config's template builds its dependencies optimized.
  // Each switch repaints both outputs' bars.
  let (sway, bar, _) = start_bar(true);
  let mut times = switch_workspaces(&sway, &bar, 10);
  // A bar that never finishes its frame, on an output that is off, doesn't
  // keep the other output's commit from showing the switch.
  sway.msg(&["output", "HEADLESS-2", "power", "off"]);
  times.extend(switch_workspaces(&sway, &bar, 4));
  let median = median(&times);
  let slowest = times.iter().copied().fold(0.0, f64::max);
  eprintln!("workspace switch to screen: median {median:.1} ms, each {times:.1?} ms");
  let frame = 1000.0 / 60.0;
  assert!(
    slowest <= frame,
    "a switch took {slowest:.1} ms, more than a frame at 60 Hz: {times:?}"
  );
}

#[test]
#[ignore = "needs headless Sway"]
fn an_idle_bar_wakes_only_on_the_minute() {
  let sway = Sway::start();
  // Connected, so libpulse's thread and socket are watched too.
  let server = PrivateServer::start("idle");
  let bar = ExampleBar::start(&sway, "bar", false, &[("PULSE_SERVER", &server.address())]);
  bar.wait_for(FIRST_FRAME);
  bar.wait_until_connected(&server);
  bar.wait_until_quiet();
  // 65 s holds a minute boundary or two, and the minute clock's tick on
  // each, early by up to 50 ms or late by the sampling.
  let wakeups = bar.wakeups_for(Duration::from_secs(65));
  eprintln!("idle wakeups, as (seconds past the minute, context switches): {wakeups:.2?}");
  assert!(!wakeups.is_empty(), "the clock never ticked in 65 s");
  for (past, _) in &wakeups {
    assert!(
      *past < 1.0 || *past > 59.9,
      "a wakeup {past:.2} s past the minute, away from the clock's tick: {wakeups:.2?}"
    );
  }
}

/// How many windows `platform` holds for `output`.
fn on(platform: &Platform, output: &str) -> usize {
  platform
    .windows()
    .filter(|(_, window)| window.output().name() == output)
    .count()
}

#[test]
#[ignore = "needs headless Sway"]
fn a_panic_after_a_nested_per_output_doesnt_end_the_shell() {
  let sway = Sway::start();
  let logs = Logs::default();
  let _guard = logs.install();
  // f asks for more bars from its own context, then fails: that context
  // is gone by the time the nested request runs.
  let mut shell = Shell::new(sway.connect(), |cx| {
    cx.per_output(|cx: &Cx, output: &Output| -> PanelWindow {
      cx.per_output(counter::bar);
      panic!("the bar for {} fails", output.name());
    })
  })
  .expect("the root closure runs");
  let result = panic::catch_unwind(AssertUnwindSafe(|| {
    for _ in 0..50 {
      shell
        .dispatch(Some(Duration::from_millis(20)))
        .expect("the connection works");
    }
  }));
  assert!(
    result.is_ok(),
    "a panic escaped Shell::dispatch, which would end the shell"
  );
  let logs = logs.text();
  assert!(
    logs.contains("per_output[HEADLESS-1] (called at crates/crabshell/tests/headless/bar.rs:"),
    "the panic is logged with the path of the per_output call: {logs}"
  );
  assert_eq!(shell.platform().windows().count(), 0);
}

#[test]
#[ignore = "needs headless Sway"]
fn a_panicking_timer_is_logged_with_its_place_and_the_shell_runs_on() {
  let sway = Sway::start();
  let logs = Logs::default();
  let _guard = logs.install();
  let fine = Rc::new(std::cell::Cell::new(0_u32));
  let counted = Rc::clone(&fine);
  let mut shell = Shell::new(sway.connect(), move |cx| {
    let counted = Rc::clone(&counted);
    cx.per_output(move |cx: &Cx, output: &Output| {
      cx.interval(Duration::from_millis(50), || panic!("the timer fails"));
      let counted = Rc::clone(&counted);
      cx.interval(Duration::from_millis(50), move || {
        counted.set(counted.get() + 1)
      });
      counter::bar(cx, output)
    })
  })
  .expect("the root closure runs");
  let result = panic::catch_unwind(AssertUnwindSafe(|| {
    run_until(&mut shell, "the other timer's fifth fire", |_| {
      fine.get() >= 5
    });
  }));
  assert!(result.is_ok(), "a panic escaped Shell::dispatch");
  let logs = logs.text();
  assert!(
    logs.contains("timer cx.interval at crates/crabshell/tests/headless/bar.rs:")
      && logs.contains("in per_output[HEADLESS-1] (called at ")
      && logs.contains("panicked and stops: the timer fails"),
    "the panic is logged with the call site and the context: {logs}"
  );
  assert_eq!(logs.matches("the timer fails").count(), 1, "it stopped");
  assert!(
    shown_on(shell.platform(), "HEADLESS-1").is_some(),
    "the bar is still up"
  );
}

#[test]
#[ignore = "needs headless Sway"]
fn a_nested_builders_bars_go_with_its_context() {
  let sway = Sway::start();
  let logs = Logs::default();
  let _guard = logs.install();
  let mut shell = Shell::new(sway.connect(), |cx| {
    cx.per_output(|cx: &Cx, output: &Output| {
      // An extra bar on every output, asked for while building
      // HEADLESS-1's: it belongs to HEADLESS-1's context.
      if output.name() == "HEADLESS-1" {
        cx.per_output(counter::bar);
      }
      counter::bar(cx, output)
    })
  })
  .expect("the root closure runs");
  run_until(&mut shell, "two bars on HEADLESS-1", |platform| {
    on(platform, "HEADLESS-1") == 2
  });
  sway.msg(&["create_output"]);
  run_until(&mut shell, "two bars on HEADLESS-2", |platform| {
    on(platform, "HEADLESS-2") == 2
  });
  settle(&mut shell);
  sway.msg(&["output", "HEADLESS-1", "unplug"]);
  run_until(
    &mut shell,
    "HEADLESS-1 and its extra bars to go",
    |platform| {
      platform.outputs().all(|output| output.name != "HEADLESS-1")
        && on(platform, "HEADLESS-2") == 1
    },
  );
  sway.msg(&["create_output"]);
  run_until(&mut shell, "a bar on HEADLESS-3", |platform| {
    on(platform, "HEADLESS-3") == 1
  });
  settle(&mut shell);
  assert_eq!(
    on(shell.platform(), "HEADLESS-3"),
    1,
    "only the root's builder is left"
  );
  let logs = logs.text();
  assert!(!logs.contains("panicked"), "{logs}");
}

#[test]
#[ignore = "needs headless Sway"]
fn a_plain_unplug_logs_no_warning() {
  let sway = Sway::start();
  let logs = Logs::default();
  let _guard = logs.install();
  let mut shell = start(&sway);
  run_until(&mut shell, "a bar", |platform| {
    on(platform, "HEADLESS-1") == 1
  });
  sway.msg(&["create_output"]);
  run_until(&mut shell, "a second bar", |platform| {
    on(platform, "HEADLESS-2") == 1
  });
  settle(&mut shell);
  let mark = logs.text().len();
  sway.msg(&["output", "HEADLESS-2", "unplug"]);
  run_until(&mut shell, "HEADLESS-2 to go", |platform| {
    platform.outputs().all(|output| output.name != "HEADLESS-2")
  });
  settle(&mut shell);
  let during = logs.text()[mark..].to_owned();
  assert!(
    !during.contains("WARN") && !during.contains("ERROR"),
    "a plain unplug logged a warning or an error:\n{during}"
  );
}

#[test]
#[ignore = "needs headless Sway"]
fn dropping_a_shell_frees_its_nodes() {
  let sway = Sway::start();
  let runtime = Runtime::current();
  runtime.flush();
  let before = runtime.node_count();
  {
    let mut shell = start(&sway);
    run_until(&mut shell, "a bar", |platform| {
      on(platform, "HEADLESS-1") == 1
    });
    settle(&mut shell);
    assert!(runtime.node_count() > before);
  }
  runtime.flush();
  assert_eq!(
    runtime.node_count(),
    before,
    "nodes left after the Shell was dropped"
  );
}

#[test]
#[ignore = "needs headless Sway"]
fn the_root_context_hands_out_running_services() {
  let sway = Sway::start();
  let mut clock = None;
  let mut shell = Shell::new(sway.connect(), |cx| {
    clock = Some(cx.clock(Precision::Second));
  })
  .expect("the root closure runs");
  let clock = clock.expect("the root closure ran");
  // Without the services, cx.clock() hands out a clock that stands still.
  let first = clock.get_untracked();
  run_until(&mut shell, "a second clock to tick", |_| {
    clock.get_untracked() != first
  });
}

/// What `wl-paste` prints, the shell running meanwhile, since it waits
/// for the shell to write.
fn wl_paste(sway: &Sway, shell: &mut Shell) -> String {
  let mut child = Some(
    sway
      .client("wl-paste")
      .arg("--no-newline")
      .stdout(Stdio::piped())
      .spawn()
      .expect("wl-paste runs"),
  );
  let mut output = None;
  run_until(shell, "wl-paste to finish", |_| {
    if let Some(Ok(Some(_))) = child.as_mut().map(Child::try_wait) {
      let done = child.take().expect("still held");
      output = Some(done.wait_with_output().expect("its output"));
    }
    output.is_some()
  });
  String::from_utf8_lossy(&output.expect("finished").stdout).into_owned()
}

#[test]
#[ignore = "needs headless Sway and wl-clipboard"]
fn the_clipboard_follows_other_programs_keeps_a_history_and_sets_what_they_paste() {
  let sway = Sway::start();
  let mut held = None;
  let mut shell = Shell::new(sway.connect(), |cx| {
    held = Some(cx.clipboard());
    cx.per_output(counter::bar);
  })
  .expect("the root closure runs");
  let clipboard = held.expect("the root closure ran");
  let (text, history) = (clipboard.text(), clipboard.history());
  run_until(&mut shell, "the bar", |platform| {
    shown_on(platform, "HEADLESS-1").is_some()
  });
  let texts = move || {
    let entries = history.get_untracked();
    let text = |entry: &ClipboardEntry| match &entry.content {
      ClipboardContent::Text(text) => text.clone(),
      ClipboardContent::Image(_) => String::from("<image>"),
      _ => String::from("<other>"),
    };
    entries.iter().map(text).collect::<Vec<_>>()
  };

  // The bar never has the keyboard, and still hears the copy.
  let mut copy = sway
    .client("wl-copy")
    .args(["--foreground", "from elsewhere"])
    .spawn()
    .expect("wl-copy runs");
  run_until(&mut shell, "the copy", |_| {
    text.get_untracked().as_deref() == Some("from elsewhere")
  });
  clipboard.set_text("from the config");
  run_until(&mut shell, "the config's own copy", |_| {
    texts() == ["from the config", "from elsewhere"]
  });
  assert_eq!(wl_paste(&sway, &mut shell), "from the config");
  let _ = copy.kill();
  let _ = copy.wait();

  let older = history.get_untracked()[1].id;
  clipboard.copy(older);
  run_until(&mut shell, "the entry back on top", |_| {
    texts() == ["from elsewhere", "from the config"]
  });
  assert_eq!(wl_paste(&sway, &mut shell), "from elsewhere");
  clipboard.remove(older);
  assert_eq!(texts(), ["from the config"]);
  settle(&mut shell);

  // Following the clipboard wakes nothing while it doesn't change.
  let before = shell.platform().stats();
  let waited = Instant::now();
  shell
    .dispatch(Some(Duration::from_secs(3)))
    .expect("the connection works");
  let waited = waited.elapsed();
  assert!(
    waited >= Duration::from_millis(2950),
    "woke after {waited:?}"
  );
  assert_eq!(
    shell.platform().stats().wayland_wakeups,
    before.wayland_wakeups
  );
  clipboard.clear_history();
  assert!(texts().is_empty());
}

/// What [`run_v0_1_bar_logging_its_volume`] logs, before the volume button's
/// middle and label.
pub(super) const VOLUME: &str = "the volume button at ";

/// The v0.1 bar on every output, on a loop of its own that logs the volume
/// button's middle and label whenever they change: what the bar shows,
/// read from its laid-out tree after each turn. Never returns.
pub(super) fn run_v0_1_bar_logging_its_volume() -> ! {
  let event_loop = EventLoop::connect().expect("the private Sway");
  let mut shell =
    Shell::new(event_loop, |cx| cx.per_output(v0_1::bar)).expect("the root closure runs");
  let mut logged = String::new();
  loop {
    shell.dispatch(None).expect("the connection works");
    let platform = shell.platform();
    let Some(id) = shown_on(platform, "HEADLESS-1") else {
      continue;
    };
    // Between the tray and the clock.
    let ((x, y), label) = in_row(platform, id, 3, |button| {
      (middle(button.rect()), text_of(button))
    });
    let line = format!("{VOLUME}{x},{y} says {label}");
    if line != logged {
      eprintln!("{line}");
      logged = line;
    }
  }
}

/// Phase 3's exit check for audio, plus mute and the way back.
#[test]
#[ignore = "needs headless Sway and pipewire"]
fn the_volume_button_and_the_audio_server_agree() {
  run_as_child();
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080"]);
  let server = PrivateServer::start("volume");
  server.pactl(&["set-sink-volume", "@DEFAULT_SINK@", "50%"]);
  let volume = || server.pactl(&["get-sink-volume", "@DEFAULT_SINK@"]);
  let mute = || server.pactl(&["get-sink-mute", "@DEFAULT_SINK@"]);
  // Before the shell, so the seat has a pointer when the shell binds it,
  // and the first scroll can't miss.
  let mut pointer = VirtualPointer::new(&sway);
  let bar = ExampleBar::spawn(
    &sway,
    this_as_shell(
      module_path!(),
      "the_volume_button_and_the_audio_server_agree",
    ),
    &[(CHILD, "v0.1"), ("PULSE_SERVER", &server.address())],
  );
  let layout = (1920, 1080);
  let (x, y) = bar.volume_says("vol 50%");

  // One notch up.
  pointer.move_to(x, y, layout);
  pointer.scroll(-1);
  bar.volume_says("vol 55%");
  assert!(volume().contains(" 55% "), "{}", volume());

  // Two notches down.
  pointer.scroll(1);
  pointer.scroll(1);
  let (x, y) = bar.volume_says("vol 45%");
  assert!(volume().contains(" 45% "), "{}", volume());

  // A click mutes, and another unmutes.
  pointer.move_to(x, y, layout);
  pointer.click();
  let (x, y) = bar.volume_says("muted");
  assert_eq!(mute().trim(), "Mute: yes");
  pointer.move_to(x, y, layout);
  pointer.click();
  bar.volume_says("vol 45%");
  assert_eq!(mute().trim(), "Mute: no");

  // A change from elsewhere shows.
  server.pactl(&["set-sink-volume", "@DEFAULT_SINK@", "30%"]);
  bar.volume_says("vol 30%");
}

#[test]
#[ignore = "needs headless Sway"]
fn a_root_that_panics_exits_1() {
  run_as_child();
  let sway = Sway::start();
  let mut shell = ExampleBar::spawn(
    &sway,
    this_as_shell(module_path!(), "a_root_that_panics_exits_1"),
    &[(CHILD, "panics")],
  );
  shell.wait_for("the root closure panicked");
  let status = shell.exit_status().expect("the shell exits");
  assert_eq!(
    status.code(),
    Some(crabshell::EXIT_ROOT_PANICKED),
    "{status}"
  );
}

#[test]
#[ignore = "needs headless Sway"]
fn a_shell_whose_bars_all_panic_at_startup_exits_1() {
  run_as_child();
  let sway = Sway::start();
  sway.msg(&["create_output"]);
  let mut shell = ExampleBar::spawn(
    &sway,
    this_as_shell(
      module_path!(),
      "a_shell_whose_bars_all_panic_at_startup_exits_1",
    ),
    &[(CHILD, "bars panic")],
  );
  for output in ["HEADLESS-1", "HEADLESS-2"] {
    let line = shell.wait_for(&format!("per_output[{output}] (called at "));
    assert!(
      line.contains("crates/crabshell/tests/headless/main.rs:"),
      "the panic is logged with its path: {line}"
    );
  }
  shell.wait_for("has nothing to show");
  let status = shell.exit_status().expect("the shell exits");
  assert_eq!(
    status.code(),
    Some(crabshell::EXIT_ROOT_PANICKED),
    "{status}"
  );
}

#[test]
#[ignore = "needs headless Sway"]
fn a_bar_that_panics_on_one_of_two_outputs_leaves_the_shell_running() {
  run_as_child();
  let sway = Sway::start();
  sway.msg(&["create_output"]);
  let mut shell = ExampleBar::spawn(
    &sway,
    this_as_shell(
      module_path!(),
      "a_bar_that_panics_on_one_of_two_outputs_leaves_the_shell_running",
    ),
    &[(CHILD, "one bar panics")],
  );
  shell.wait_for("per_output[HEADLESS-1] (called at ");
  // The verdict comes before any frame, so the shell outlived it.
  shell.wait_for(FIRST_FRAME);
  // Later, only the panicked build is left, which is no verdict: the shell
  // still hears of the next output.
  sway.msg(&["output", "HEADLESS-2", "unplug"]);
  shell.wait_for("output removed name=\"HEADLESS-2\"");
  sway.msg(&["create_output"]);
  shell.wait_for("output added name=\"HEADLESS-3\"");
  assert!(
    shell.child.try_wait().expect("its status").is_none(),
    "the shell ended"
  );
}

#[test]
#[ignore = "needs headless Sway"]
fn losing_the_compositor_exits_2() {
  run_as_child();
  let sway = Sway::start();
  let mut shell = ExampleBar::spawn(
    &sway,
    this_as_shell(module_path!(), "losing_the_compositor_exits_2"),
    &[(CHILD, "counter")],
  );
  shell.wait_for("first frame committed");
  // Sway goes, as at logout.
  drop(sway);
  let status = shell.exit_status().expect("the shell exits");
  assert_eq!(
    status.code(),
    Some(crabshell::EXIT_NO_COMPOSITOR),
    "{status}"
  );
}

#[test]
#[ignore = "needs headless Sway"]
fn a_disabled_interval_has_no_wakeup() {
  let sway = Sway::start();
  let mut shell = Shell::new(sway.connect(), |cx| {
    cx.interval(Duration::from_millis(25), || {}).when(false);
    cx.per_output(counter::bar);
  })
  .expect("the root closure runs");
  settle(&mut shell);
  wakes_nothing(&mut shell, "with an interval disabled");
}
