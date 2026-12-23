use super::*;

/// What the launcher lists, in a temporary directory: 500 apps, the
/// names of eight numbered, and private XDG directories so the user's own
/// apps and launch counts never show.
struct LauncherApps {
  dir: PathBuf,
}

impl LauncherApps {
  fn new() -> LauncherApps {
    let dir = std::env::temp_dir().join(format!("crabshell-launcher-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let apps = dir.join("data/applications");
    std::fs::create_dir_all(&apps).expect("the applications directory");
    std::fs::create_dir_all(dir.join("none")).expect("an empty data directory");
    for n in 0..500 {
      let name = [
        "firefox", "files", "foot", "gimp", "kitty", "mpv", "obs", "vlc",
      ][n % 8];
      let number = n / 8 + 1;
      std::fs::write(
        apps.join(format!("{name}-{number}.desktop")),
        format!(
          "[Desktop Entry]\nType=Application\nName={name} {number}\n\
           Icon=application-x-executable\nExec=true\n"
        ),
      )
      .expect("a desktop entry");
    }
    LauncherApps { dir }
  }

  fn env(&self) -> Vec<(&'static str, PathBuf)> {
    vec![
      ("XDG_DATA_HOME", self.dir.join("data")),
      ("XDG_DATA_DIRS", self.dir.join("none")),
      ("XDG_STATE_HOME", self.dir.join("state")),
    ]
  }
}

impl Drop for LauncherApps {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.dir);
  }
}

/// A shell showing the launcher example on every output, with its about
/// window, and the virtual keyboard it took.
fn start_launcher(sway: &Sway) -> (Shell, VirtualKeyboard) {
  // A layer surface gets the keyboard if one exists as it maps.
  let keyboard = VirtualKeyboard::new(sway);
  let shell = Shell::new(sway.connect(), |cx| {
    let about = cx.signal(false);
    cx.floating(launcher::about_window(about));
    cx.per_output(move |cx, output| launcher::launcher(cx, output, about));
  })
  .expect("the root closure runs");
  (shell, keyboard)
}

/// The launcher's window: the one panel.
fn launcher_window(platform: &Platform) -> Option<WindowId> {
  platform
    .windows()
    .find(|(_, window)| window.floating_config().is_none() && !window.is_popup())
    .map(|(id, _)| id)
}

/// The names of the launcher's rows that are built, in order.
fn launcher_rows(platform: &Platform) -> Vec<String> {
  let Some(id) = launcher_window(platform) else {
    return Vec::new();
  };
  let (_, window) = platform
    .windows()
    .find(|(held, _)| *held == id)
    .expect("the launcher is held");
  fn texts(node: NodeView<'_>, out: &mut Vec<String>) {
    if let Content::Text(text) = node.content() {
      out.push(text.content().to_owned());
    }
    for child in node.children() {
      texts(child, out);
    }
  }
  let view = window.view();
  // The box's column, then the list after the search row.
  let list = view
    .root()
    .children()
    .next()
    .and_then(|column| column.children().nth(1))
    .expect("the launcher has a list");
  let mut out = Vec::new();
  texts(list, &mut out);
  out
}

/// The part of `shot` the launcher covers, centered on a `width` by
/// `height` output.
fn launcher_part(shot: &Image, factor: f32) -> Image {
  let (width, height) = (
    (420.0 * factor).round() as u32,
    (360.0 * factor).round() as u32,
  );
  let (x, y) = ((shot.width - width) / 2, (shot.height - height) / 2);
  let rgba = (y..y + height)
    .flat_map(|row| {
      let start = ((row * shot.width + x) * 4) as usize;
      shot.rgba[start..start + width as usize * 4].to_vec()
    })
    .collect();
  Image {
    rgba,
    width,
    height,
  }
}

/// Phase 7's exit check: the launcher matches its goldens at each scale,
/// typing filters 500 rows within a frame a key, the wheel scrolls, Down
/// picks, the about window opens and closes from the compositor, and the
/// open launcher wakes nothing while idle.
#[test]
#[ignore = "needs headless Sway"]
fn the_launcher_types_scrolls_opens_windows_and_matches_its_goldens() {
  // The shell finds its apps through the environment, so the test runs
  // again in a child given private ones.
  if std::env::var_os(CHILD).is_none() {
    let apps = LauncherApps::new();
    let status = this_as_shell(
      module_path!(),
      "the_launcher_types_scrolls_opens_windows_and_matches_its_goldens",
    )
    .env(CHILD, "launcher")
    .envs(apps.env())
    .status()
    .expect("the test binary runs again");
    assert!(status.success(), "the launcher test failed in its child");
    return;
  }
  for (scale, factor, suffix) in [("1", 1.0, "1x"), ("1.5", 1.5, "1.5x"), ("2", 2.0, "2x")] {
    let sway = Sway::start();
    sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", scale]);
    let (mut shell, _keyboard) = start_launcher(&sway);
    run_until(&mut shell, "the launcher's apps", |platform| {
      !launcher_rows(platform).is_empty()
    });
    settle(&mut shell);
    check_golden(
      &format!("launcher@{suffix}"),
      &launcher_part(&sway.screenshot("HEADLESS-1"), factor),
      (360.0 * factor).round() as u32,
    );
  }

  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", "1"]);
  let runtime = Runtime::current();
  let (mut shell, mut keyboard) = start_launcher(&sway);
  let mut pointer = VirtualPointer::new(&sway);
  run_until(&mut shell, "the launcher's apps", |platform| {
    !launcher_rows(platform).is_empty()
  });
  settle(&mut shell);
  // An empty query lists them all by name.
  assert_eq!(
    launcher_rows(shell.platform()).first().map(String::as_str),
    Some("files 1")
  );

  // Typing filters within one frame a key.
  let commits = shell.platform().stats().commits;
  for key in [keys::F, keys::I, keys::R] {
    keyboard.tap(key);
  }
  run_until(&mut shell, "the filtered list", |platform| {
    let rows = launcher_rows(platform);
    !rows.is_empty() && rows.iter().all(|row| row.starts_with("firefox"))
  });
  settle(&mut shell);
  assert!(
    shell.platform().stats().commits <= commits + 3,
    "{} frames for three keys",
    shell.platform().stats().commits - commits
  );

  // The wheel scrolls the list: its first rows go.
  pointer.move_to(960, 600, (1920, 1080));
  pointer.scroll(5);
  run_until(&mut shell, "the list to scroll", |platform| {
    launcher_rows(platform).first().map(String::as_str) != Some("firefox 1")
  });

  // Down picks the next row and keeps it in view.
  keyboard.tap(keys::DOWN);
  settle(&mut shell);

  // The about button opens the floating window; the compositor closes it.
  runtime.flush();
  let nodes = runtime.node_count();
  let (x, y) = (960 + 210 - 12 - 30, 540 - 180 + 12 + 14);
  let (x, y) = (x.to_string(), y.to_string());
  sway.msg(&["seat", "-", "cursor", "set", &x, &y]);
  sway.msg(&["seat", "-", "cursor", "press", "button1"]);
  sway.msg(&["seat", "-", "cursor", "release", "button1"]);
  run_until(&mut shell, "the about window", |_| {
    sway.msg(&["-t", "get_tree"]).contains("about crabshell")
  });
  sway.msg(&["[title=\"about crabshell\"]", "kill"]);
  run_until(&mut shell, "the about window to close", |_| {
    !sway.msg(&["-t", "get_tree"]).contains("about crabshell")
  });
  settle(&mut shell);
  runtime.flush();
  assert_eq!(
    runtime.node_count(),
    nodes,
    "closing the window freed nothing it shouldn't"
  );

  // Idle with the field focused: one dispatch sleeps the whole time.
  let before = shell.platform().stats().iterations;
  let started = Instant::now();
  shell
    .dispatch(Some(Duration::from_secs(2)))
    .expect("the connection works");
  assert!(
    started.elapsed() >= Duration::from_millis(1900),
    "{:?}",
    started.elapsed()
  );
  assert_eq!(shell.platform().stats().iterations, before + 1);
}

/// How far the effects bar's indicator has slid, from the width of the
/// spacer before it.
fn indicator_offset(platform: &Platform, id: WindowId) -> f32 {
  let (_, window) = platform
    .windows()
    .find(|(held, _)| *held == id)
    .expect("the bar is held");
  let view = window.view();
  // The row, the tabs' column, the indicator's row, then its spacer.
  view
    .root()
    .children()
    .next()
    .and_then(|row| row.children().next())
    .and_then(|column| column.children().nth(1))
    .and_then(|indicator| indicator.children().next())
    .map_or(f32::NAN, |spacer| spacer.rect().width)
}

/// Phase 8's exit check: the effects bar matches its goldens at each
/// scale; hovering a tab and picking another draws frames only while the
/// fade and the slide run, then the bar sleeps; and its blur, which Sway
/// can't give, is logged once.
#[test]
#[ignore = "needs headless Sway"]
fn the_effects_bar_draws_only_while_it_moves_and_matches_its_goldens() {
  for (scale, factor, suffix) in [("1", 1.0, "1x"), ("1.5", 1.5, "1.5x"), ("2", 2.0, "2x")] {
    let sway = Sway::start();
    sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", scale]);
    let mut shell = Shell::new(sway.connect(), |cx| cx.per_output(effects::effects))
      .expect("the root closure runs");
    run_until(&mut shell, "the bar's first frame", |platform| {
      shown_on(platform, "HEADLESS-1").is_some()
    });
    settle(&mut shell);
    check_golden(
      &format!("effects@{suffix}"),
      &sway.screenshot("HEADLESS-1"),
      (48.0 * factor) as u32,
    );
  }

  let logs = Logs::default();
  let _logging = logs.install();
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", "1"]);
  let mut shell = Shell::new(sway.connect(), |cx| cx.per_output(effects::effects))
    .expect("the root closure runs");
  run_until(&mut shell, "the bar's first frame", |platform| {
    shown_on(platform, "HEADLESS-1").is_some()
  });
  let id = shown_on(shell.platform(), "HEADLESS-1").expect("the bar is shown");
  let mut pointer = VirtualPointer::new(&sway);
  settle(&mut shell);
  assert_eq!(indicator_offset(shell.platform(), id), 0.0);

  // The third tab: 12 in, past two 40-pixel tabs and their 4-pixel gaps.
  let before = shell.platform().stats();
  pointer.move_to(12 + 2 * 44 + 20, 20, (1920, 1080));
  pointer.click();
  run_until(
    &mut shell,
    "the indicator under the third tab",
    |platform| indicator_offset(platform, id) == 88.0,
  );
  settle(&mut shell);
  let after = shell.platform().stats();
  let frames = after.commits - before.commits;
  // 250 ms at 60 Hz is about 15 frames; frame callbacks may merge some.
  assert!((6..=60).contains(&frames), "{frames} frames for the slide");
  let iterations = after.iterations - before.iterations;
  assert!(
    iterations < 400,
    "{iterations} loop iterations for one slide"
  );
  eprintln!(
    "the slide and fade took {frames} frames, drawn in {:.2} ms each",
    (after.drawing - before.drawing).as_secs_f64() * 1000.0 / frames as f64
  );

  // Ended: one dispatch sleeps the whole time.
  let before = shell.platform().stats().iterations;
  let started = Instant::now();
  shell
    .dispatch(Some(Duration::from_secs(2)))
    .expect("the connection works");
  assert!(started.elapsed() >= Duration::from_millis(1900));
  assert_eq!(shell.platform().stats().iterations, before + 1);
  assert_eq!(
    logs.text().matches("can't blur behind windows").count(),
    1,
    "{}",
    logs.text()
  );
}

/// The desktop example's toast color, from examples/desktop.rs.
const TOAST_BACKGROUND: [u8; 3] = [0x31, 0x32, 0x44];

/// Phase 9's exit check: the desktop example, with every Phase 9 service
/// started on private buses with no daemons and a private audio server,
/// matches its goldens at each scale; a notification an app sends shows
/// as a toast and goes when it expires; and then the shell sleeps.
#[test]
#[ignore = "needs headless Sway"]
fn the_desktop_bar_shows_a_toast_and_sleeps_with_every_service_started() {
  let desktop = Desktop::new("desktop");
  for (scale, factor, suffix) in [("1", 1.0, "1x"), ("1.5", 1.5, "1.5x"), ("2", 2.0, "2x")] {
    let sway = Sway::start();
    sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", scale]);
    let bar = desktop.start(&sway);
    bar.wait_for(FIRST_FRAME);
    let shot = steady_shot(&sway, "HEADLESS-1");
    check_golden(&format!("desktop@{suffix}"), &shot, (30.0 * factor) as u32);
  }

  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", "1"]);
  let bar = desktop.start(&sway);
  bar.wait_for(FIRST_FRAME);
  steady_shot(&sway, "HEADLESS-1");
  // Inside the first toast: 8 in from the right edge, 36 down.
  let inside = (1920 - 8 - 340 + 6, 36 + 6);
  assert_ne!(
    rgb(&sway.screenshot("HEADLESS-1"), inside.0, inside.1),
    TOAST_BACKGROUND
  );
  let answer = desktop.notify("Hello", 1500);
  assert!(answer.contains("uint32 1"), "{answer}");
  wait_for_shot(&sway, "HEADLESS-1", "the toast", |shot| {
    rgb(shot, inside.0, inside.1) == TOAST_BACKGROUND
  });
  wait_for_shot(&sway, "HEADLESS-1", "the toast to expire", |shot| {
    rgb(shot, inside.0, inside.1) != TOAST_BACKGROUND
  });

  // Asleep: no wakeups for 10 s with every service started.
  steady_shot(&sway, "HEADLESS-1");
  let wakeups = bar.wakeups_for(Duration::from_secs(10));
  assert!(wakeups.is_empty(), "woke while idle: {wakeups:?}");
}

/// What the overview example reads, in a temporary directory: three
/// applications that write their name to `launched` when started, one
/// hidden, icons for each, a wallpaper of two colors, and private XDG
/// directories so the user's own never show.
pub(super) struct Overview {
  pub(super) dir: PathBuf,
}

impl Overview {
  pub(super) fn new() -> Overview {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("crabshell-overview-{}-{seq}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let apps = dir.join("data/applications");
    std::fs::create_dir_all(&apps).expect("the applications directory");
    std::fs::create_dir_all(dir.join("none")).expect("an empty data directory");
    let launch = dir.join("launch.sh");
    write_script(
      &launch,
      &format!(
        "#!/bin/sh\necho \"$XDG_ACTIVATION_TOKEN $DESKTOP_STARTUP_ID\" > {}\necho \"$1\" > {}\n",
        dir.join("token").display(),
        dir.join("launched").display()
      ),
    );
    for (id, name, comment, color) in [
      ("files", "Files", "Browse your files", [0x89, 0xb4, 0xfa]),
      ("notes", "Notes", "Write things down", [0xa6, 0xe3, 0xa1]),
      ("terminal", "Terminal", "", [0xf3, 0x8b, 0xa8]),
    ] {
      let icon = small_png(&dir.join(format!("{id}.png")), &[color; 4]);
      std::fs::write(
        apps.join(format!("{id}.desktop")),
        format!(
          "[Desktop Entry]\nType=Application\nName={name}\nComment={comment}\nIcon={}\nExec={} {id}\n",
          icon.display(),
          launch.display()
        ),
      )
      .expect("a desktop entry");
    }
    std::fs::write(
      apps.join("hidden.desktop"),
      "[Desktop Entry]\nType=Application\nName=Hidden\nNoDisplay=true\nExec=true\n",
    )
    .expect("a hidden entry");
    small_png(
      &dir.join("wallpaper.png"),
      &[[0x1e, 0x66, 0xf5], [0xfe, 0x64, 0x0b]],
    );
    Overview { dir }
  }

  pub(super) fn env(&self) -> Vec<(&'static str, String)> {
    let at = |name: &str| self.dir.join(name).display().to_string();
    vec![
      ("XDG_DATA_HOME", at("data")),
      ("XDG_DATA_DIRS", at("none")),
      ("XDG_STATE_HOME", at("state")),
      ("WALLPAPER", at("wallpaper.png")),
    ]
  }

  pub(super) fn start(&self, sway: &Sway) -> ExampleBar {
    let env = self.env();
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (*k, v.as_str())).collect();
    ExampleBar::start(sway, "overview", true, &env)
  }

  pub(super) fn launched(&self) -> Option<String> {
    self.line("launched")
  }

  /// The activation token the last launched application was given, in
  /// both variables.
  pub(super) fn token(&self) -> Option<String> {
    self.line("token")
  }

  /// A file a launched script writes, once its whole line is there.
  fn line(&self, name: &str) -> Option<String> {
    let text = std::fs::read_to_string(self.dir.join(name)).ok()?;
    text.ends_with('\n').then_some(text)
  }
}

impl Drop for Overview {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.dir);
  }
}

/// Phase 10's exit check: the overview example opens and closes from the
/// command line, lists the applications from desktop entries, recent
/// ones first, and another program's window, shows the wallpaper's colors
/// and `uname -s`, launches an application on a click, and sleeps while
/// it is open.
#[test]
#[ignore = "needs headless Sway"]
fn the_overview_opens_from_the_command_line_launches_an_app_and_sleeps() {
  let overview = Overview::new();
  // The overview's top 40 + 420 logical pixels.
  for (scale, factor, suffix) in [("1", 1.0, "1x"), ("1.5", 1.5, "1.5x"), ("2", 2.0, "2x")] {
    let sway = Sway::start();
    sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", scale]);
    sway.msg(&["default_border", "none"]);
    let _window = AppWindow::new_filled(&sway, "org.example.notes", "notes");
    let shell = overview.start(&sway);
    assert_eq!(ipc_call(&sway, "overview", "open"), "{\"ok\":\"\"}\n");
    shell.wait_for(FIRST_FRAME);
    let shot = steady_shot(&sway, "HEADLESS-1");
    check_golden(
      &format!("overview@{suffix}"),
      &shot,
      (460.0 * factor) as u32,
    );
  }

  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", "1"]);
  sway.msg(&["default_border", "none"]);
  let _window = AppWindow::new(&sway, "org.example.notes", "notes");
  // A headless seat has no pointer until a program gives it one.
  let mut pointer = VirtualPointer::new(&sway);
  let shell = overview.start(&sway);
  let closed = steady_shot(&sway, "HEADLESS-1");
  ipc_call(&sway, "overview", "toggle");
  shell.wait_for(FIRST_FRAME);
  let open = steady_shot(&sway, "HEADLESS-1");
  assert_ne!(open.rgba, closed.rgba, "toggle opened it");

  // Asleep while open, with every Phase 10 service it uses started.
  let wakeups = shell.wakeups_for(Duration::from_secs(10));
  assert!(wakeups.is_empty(), "woke while idle: {wakeups:?}");

  // The third application, Terminal: 18 + 12 + 18 + 10 + 16 + 2 down the
  // card, then two rows of 28 and their gaps.
  pointer.move_to(1920 / 2 - 300, 40 + 76 + 2 * 30 + 14, (1920, 1080));
  pointer.click();
  let deadline = Instant::now() + TIMEOUT;
  while overview.launched().is_none() || overview.token().is_none() {
    assert!(Instant::now() < deadline, "nothing was launched");
    std::thread::sleep(Duration::from_millis(50));
  }
  assert_eq!(overview.launched().as_deref(), Some("terminal\n"));
  // Sway handed out an activation token for the click, in both variables.
  let token = overview.token().expect("the token's file");
  let (xdg, startup) = token.trim_end().split_once(' ').expect("two words");
  assert!(!xdg.is_empty() && xdg == startup, "{token:?}");
  wait_for_shot(&sway, "HEADLESS-1", "the overview to close", |shot| {
    shot.rgba == closed.rgba
  });
  let recent = std::fs::read_to_string(overview.dir.join("state/crabshell/overview.json"))
    .expect("the recent applications");
  assert!(recent.contains("terminal"), "{recent}");

  // Opened again, it lists Terminal first.
  ipc_call(&sway, "overview", "toggle");
  let reopened = steady_shot(&sway, "HEADLESS-1");
  assert_ne!(reopened.rgba, open.rgba, "the order changed");
  drop(shell);
}

#[test]
#[ignore = "needs headless Sway"]
fn a_screencopy_view_shows_the_floating_window_the_shell_opened() {
  const GREEN: Color = Color::rgb(0x20, 0xc0, 0x40);
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1280x720", "scale", "1"]);
  let mut shell = Shell::new(sway.connect(), |cx| {
    cx.floating(
      FloatingWindow::new()
        .title("captured")
        .width(300)
        .height(200)
        .style(Style::new().background(GREEN)),
    );
    let toplevels = cx.toplevels();
    cx.per_output(move |_, output| {
      let source = move || {
        let list = toplevels.list().get();
        let window = list.iter().find(|toplevel| toplevel.title == "captured");
        // No window has `u64::MAX`, so the view waits.
        CaptureSource::Toplevel(window.map_or(u64::MAX, |toplevel| toplevel.id))
      };
      PanelWindow::new(output)
        .anchors(Edge::Top | Edge::Left)
        .width(160)
        .height(90)
        .child(
          ScreencopyView::new(source)
            .live(true)
            .style(Style::new().width(160.0).height(90.0)),
        )
    });
  })
  .expect("the root closure runs");
  let green = |platform: &Platform| {
    let Some(id) = shown_on(platform, "HEADLESS-1") else {
      return false;
    };
    let (_, window) = platform
      .windows()
      .find(|(held, _)| *held == id)
      .expect("the bar is held");
    let view = window.view();
    let Some(node) = view.root().children().next() else {
      return false;
    };
    let Content::Capture(capture) = node.content() else {
      return false;
    };
    let expected = [GREEN.r, GREEN.g, GREEN.b, 255];
    let pixels = capture.frame.rgba.as_chunks::<4>().0;
    pixels
      .iter()
      .all(|pixel| pixel.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 2))
  };
  run_until(&mut shell, "the window's frame in the view", |platform| {
    green(platform)
  });
  assert_eq!(shell.platform().capture_sessions(), 1);
}

/// A stand-in for greetd on the other end of `GREETD_SOCK`.
struct FakeGreetd(std::os::unix::net::UnixStream);

impl FakeGreetd {
  /// The greeter's next request, as JSON text.
  fn request(&mut self) -> String {
    use std::io::Read;
    let mut length = [0; 4];
    self.0.read_exact(&mut length).expect("a request's length");
    let mut body = vec![0; u32::from_ne_bytes(length) as usize];
    self.0.read_exact(&mut body).expect("a request");
    String::from_utf8(body).expect("UTF-8")
  }

  fn reply(&mut self, json: &str) {
    use std::io::Write;
    let length = u32::try_from(json.len()).expect("small").to_ne_bytes();
    self.0.write_all(&length).expect("a reply's length");
    self.0.write_all(json.as_bytes()).expect("a reply");
  }
}

/// Phase 11's greeter check: the greeter example, typed into, makes a
/// session for its user, asks again after a refused password, starts the
/// session once authenticated and exits 0, as greetd needs.
#[test]
#[ignore = "needs headless Sway"]
fn the_greeter_logs_in_after_a_refused_password_and_exits() {
  const SECRET: &str =
    r#"{"type":"auth_message","auth_message_type":"secret","auth_message":"Password:"}"#;
  const ASKS: &str = "greetd: Asking";
  let sway = Sway::start();
  let socket = sway.runtime_dir().join("greetd.sock");
  let listener = std::os::unix::net::UnixListener::bind(&socket).expect("the fake greetd");
  let mut keyboard = VirtualKeyboard::new(&sway);
  let greeter = ExampleBar::start(
    &sway,
    "greeter",
    false,
    &[("GREETD_SOCK", socket.to_str().expect("UTF-8"))],
  );
  greeter.wait_for(FIRST_FRAME);
  for key in [keys::C, keys::A, keys::L, keys::ENTER] {
    keyboard.tap(key);
  }
  let (stream, _) = listener.accept().expect("the greeter connects");
  stream.set_read_timeout(Some(TIMEOUT)).expect("a timeout");
  let mut greetd = FakeGreetd(stream);
  assert_eq!(
    greetd.request(),
    r#"{"type":"create_session","username":"cal"}"#
  );
  greetd.reply(SECRET);
  greeter.wait_for(ASKS);

  // A wrong password: the attempt ends and greetd asks again.
  for key in [keys::I, keys::C, keys::E, keys::ENTER] {
    keyboard.tap(key);
  }
  assert_eq!(
    greetd.request(),
    r#"{"type":"post_auth_message_response","response":"ice"}"#
  );
  greetd.reply(r#"{"type":"error","error_type":"auth_error","description":"Wrong password"}"#);
  assert_eq!(greetd.request(), r#"{"type":"cancel_session"}"#);
  greetd.reply(r#"{"type":"success"}"#);
  assert_eq!(
    greetd.request(),
    r#"{"type":"create_session","username":"cal"}"#
  );
  greetd.reply(SECRET);
  greeter.wait_for(ASKS);

  for key in [keys::F, keys::I, keys::R, keys::E, keys::ENTER] {
    keyboard.tap(key);
  }
  assert_eq!(
    greetd.request(),
    r#"{"type":"post_auth_message_response","response":"fire"}"#
  );
  greetd.reply(r#"{"type":"success"}"#);
  assert_eq!(
    greetd.request(),
    r#"{"cmd":["sway"],"env":[],"type":"start_session"}"#
  );
  greetd.reply(r#"{"type":"success"}"#);
  let mut greeter = greeter;
  let status = greeter.exit_status().expect("the greeter exits");
  assert_eq!(status.code(), Some(0), "{status}");
}

/// A stand-in for Hyprland: its two sockets under the private Sway's
/// runtime directory, answered on threads of their own from `lists`.
/// Hyprland itself is never started.
struct FakeHyprland {
  /// `j/workspaces`, `j/monitors`, `j/clients` and `j/activewindow`.
  lists: Arc<Mutex<[String; 4]>>,
  commands: Arc<Mutex<Vec<String>>>,
  events: Arc<Mutex<Option<std::os::unix::net::UnixStream>>>,
}

impl FakeHyprland {
  const SIGNATURE: &str = "crabshell-test";

  /// HEADLESS-1 shows workspace 1, which has the focus and a window
  /// titled `notes`, and workspace 2 is on it too.
  fn start(sway: &Sway) -> FakeHyprland {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;

    let dir = sway.runtime_dir().join("hypr").join(Self::SIGNATURE);
    std::fs::create_dir_all(&dir).expect("Hyprland's directory");
    let fake = FakeHyprland {
      lists: Arc::new(Mutex::new([
        String::new(),
        String::new(),
        String::new(),
        String::new(),
      ])),
      commands: Arc::default(),
      events: Arc::default(),
    };
    fake.focus(1);
    let requests = UnixListener::bind(dir.join(".socket.sock")).expect("the request socket");
    let (lists, commands) = (Arc::clone(&fake.lists), Arc::clone(&fake.commands));
    std::thread::spawn(move || {
      for stream in requests.incoming() {
        let Ok(mut stream) = stream else { return };
        let mut bytes = vec![0; 64 * 1024];
        let Ok(read) = stream.read(&mut bytes) else {
          continue;
        };
        let command = String::from_utf8_lossy(&bytes[..read]).into_owned();
        let lists = lists.lock().expect("the lists");
        let reply = match command.as_str() {
          "j/workspaces" => lists[0].clone(),
          "j/monitors" => lists[1].clone(),
          "j/clients" => lists[2].clone(),
          "j/activewindow" => lists[3].clone(),
          "j/status" => String::from(r#"{"configProvider":"hyprlang","backend":"drm"}"#),
          _ => {
            commands.lock().expect("the commands").push(command);
            String::from("ok")
          }
        };
        let _ = stream.write_all(reply.as_bytes());
      }
    });
    let events = UnixListener::bind(dir.join(".socket2.sock")).expect("the event socket");
    let stream = Arc::clone(&fake.events);
    std::thread::spawn(move || {
      if let Ok((accepted, _)) = events.accept() {
        *stream.lock().expect("the event stream") = Some(accepted);
      }
    });
    fake
  }

  /// Workspace `id`, 1 or 2, gets the focus.
  fn focus(&self, id: u32) {
    let workspace = |n: u32| {
      format!(
        r#"{{"id":{n},"name":"{n}","monitor":"HEADLESS-1","monitorID":0,"windows":{},"hasfullscreen":false}}"#,
        u32::from(n == 1)
      )
    };
    *self.lists.lock().expect("the lists") = [
      format!("[{},{}]", workspace(1), workspace(2)),
      format!(
        r#"[{{"id":0,"name":"HEADLESS-1","description":"","width":1920,"height":1080,"x":0,"y":0,"activeWorkspace":{{"id":{id},"name":"{id}"}},"scale":1.00,"focused":true}}]"#
      ),
      String::from(
        r#"[{"address":"0x5a1","workspace":{"id":1,"name":"1"},"floating":false,"monitor":0,"class":"notes","title":"notes","fullscreen":0}]"#,
      ),
      if id == 1 {
        String::from(r#"{"address":"0x5a1","class":"notes","title":"notes"}"#)
      } else {
        String::from("{}")
      },
    ];
  }

  /// Sends `line` on the event socket, once the shell connected to it.
  fn send(&self, line: &str) {
    use std::io::Write;
    let deadline = Instant::now() + TIMEOUT;
    loop {
      if let Some(stream) = self.events.lock().expect("the event stream").as_mut() {
        stream
          .write_all(format!("{line}\n").as_bytes())
          .expect("an event sent");
        return;
      }
      assert!(Instant::now() < deadline, "the shell never followed events");
      std::thread::sleep(Duration::from_millis(20));
    }
  }

  fn commands(&self) -> Vec<String> {
    self.commands.lock().expect("the commands").clone()
  }
}

/// Phase 12's exit check: the Hyprland example, against a fake Hyprland
/// on headless Sway, matches its goldens at scales 1, 1.5 and 2, switches
/// workspaces on a click, follows Hyprland's events, and sleeps.
#[test]
#[ignore = "needs headless Sway"]
fn the_hyprland_bar_follows_hyprland_switches_and_sleeps() {
  let env = [("HYPRLAND_INSTANCE_SIGNATURE", FakeHyprland::SIGNATURE)];
  for (scale, factor, suffix) in [("1", 1.0, "1x"), ("1.5", 1.5, "1.5x"), ("2", 2.0, "2x")] {
    let sway = Sway::start();
    sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", scale]);
    let _hyprland = FakeHyprland::start(&sway);
    let bar = ExampleBar::start(&sway, "hyprland", false, &env);
    bar.wait_for(FIRST_FRAME);
    let shot = steady_shot(&sway, "HEADLESS-1");
    check_golden(&format!("hyprland@{suffix}"), &shot, (30.0 * factor) as u32);
  }

  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", "1"]);
  let hyprland = FakeHyprland::start(&sway);
  // A headless seat has no pointer until a program gives it one.
  let mut pointer = VirtualPointer::new(&sway);
  let bar = ExampleBar::start(&sway, "hyprland", false, &env);
  bar.wait_for(FIRST_FRAME);
  let before = steady_shot(&sway, "HEADLESS-1");

  // Workspace 2's button: 8 of padding, 28 for workspace 1, a gap of 4.
  pointer.move_to(8 + 28 + 4 + 14, 15, (1920, 1080));
  pointer.click();
  let deadline = Instant::now() + TIMEOUT;
  while !hyprland
    .commands()
    .contains(&String::from("dispatch workspace 2"))
  {
    assert!(Instant::now() < deadline, "{:?}", hyprland.commands());
    std::thread::sleep(Duration::from_millis(20));
  }

  // Hyprland switches and says so; the bar follows.
  hyprland.focus(2);
  hyprland.send("workspacev2>>2,2");
  wait_for_shot(&sway, "HEADLESS-1", "workspace 2 focused", |shot| {
    shot.rgba[..1920 * 30 * 4] != before.rgba[..1920 * 30 * 4]
  });

  let wakeups = bar.wakeups_for(Duration::from_secs(10));
  assert!(wakeups.is_empty(), "woke while idle: {wakeups:?}");
}
