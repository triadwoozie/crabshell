//! A window's frames, buffers, scale, blur and size.

use super::*;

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
