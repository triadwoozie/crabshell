use super::*;

/// The system example's output: 1680 by 1050 is a whole number of logical
/// pixels at every scale from 1 to 2 in quarters, and wide enough for the
/// bar at 2.
const SYSTEM_MODE: &str = "1680x1050";

/// The time the system example's tests pin: Wednesday 18 November 2026,
/// 09:41.
const SYSTEM_NOW: &str = "2026-11-18T09:41:00";

/// Open-Meteo's reply for 7.6°C and partly cloudy, code 2, whose icon
/// the fixtures' theme lacks, so the bar draws its fallback.
pub(super) const WEATHER: &str = r#"{"latitude":52.52,"longitude":13.419998,"current_units":{"temperature_2m":"°C","weather_code":"wmo code"},"current":{"time":"2026-11-18T09:30","interval":900,"temperature_2m":7.6,"weather_code":2}}"#;

/// How much of the screen, in logical pixels from the top, the
/// clipboard's goldens hold.
const POPUP_ROWS: u32 = 260;

/// The same for the wallpaper picker, two rows of pictures tall.
const WALLPAPER_ROWS: u32 = 320;

pub(super) fn pinned_backlight() -> Backlight {
  Backlight {
    name: String::from("crabshell_backlight"),
    brightness: 60,
    max_brightness: 100,
  }
}

/// 23% CPU, 40% of 16 GiB in use, and a CPU at 52.4°C listed after
/// another sensor.
fn pinned_stats() -> SystemStats {
  let gib = 1 << 30;
  let mut stats = SystemStats::default();
  stats.cpu = 0.23;
  stats.cpus = vec![0.2, 0.26];
  stats.memory_total = 16 * gib;
  stats.memory_available = 16 * gib * 3 / 5;
  stats.temperatures = vec![
    Temperature {
      name: String::from("acpitz temp1"),
      celsius: 40.0,
    },
    Temperature {
      name: String::from("k10temp Tctl"),
      celsius: 52.4,
    },
  ];
  stats.cpu_temp = Some(52.4);
  stats.sampled = true;
  stats
}

/// The system example with its clock and stats pinned and `backlights`,
/// its icons from the fixtures' theme, logging its clipboard history.
pub(super) fn run_system(cx: &Cx, backlights: ReadSignal<Vec<Backlight>>) {
  let now: crabshell::jiff::civil::DateTime = SYSTEM_NOW.parse().expect("a time");
  let now = now
    .to_zoned(crabshell::jiff::tz::TimeZone::UTC)
    .expect("a time in UTC");
  let feeds = system::Feeds {
    now: cx.signal(now).read_only(),
    stats: cx.signal(pinned_stats()).read_only(),
    backlights,
  };
  system::shell(cx, feeds);
  cx.set_icon_theme(FIXTURE_ICONS);
  let history = cx.clipboard().history();
  cx.effect(move || {
    let top = history.with(|all| match all.first().map(|entry| &entry.content) {
      Some(ClipboardContent::Text(text)) => text.clone(),
      Some(ClipboardContent::Image(_)) => String::from("<image>"),
      _ => String::new(),
    });
    eprintln!(
      "clipboard: {} entries, {top} on top",
      history.with(Vec::len)
    );
  });
}

/// A plain HTTP server on a free local port, on a thread of its own,
/// answering each GET with the page for its path, or 404.
pub(super) struct LocalServer {
  pub(super) port: u16,
  pub(super) served: Arc<Mutex<Vec<String>>>,
}

impl LocalServer {
  pub(super) fn start(pages: Vec<(&'static str, Vec<u8>)>) -> LocalServer {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a local port");
    let port = listener.local_addr().expect("its address").port();
    let served = Arc::<Mutex<Vec<String>>>::default();
    let log = Arc::clone(&served);
    std::thread::spawn(move || {
      for stream in listener.incoming() {
        let Ok(mut stream) = stream else { return };
        let mut request = Vec::new();
        let mut buffer = [0; 1024];
        while !request.windows(4).any(|end| end == b"\r\n\r\n") {
          match stream.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(read) => request.extend_from_slice(&buffer[..read]),
          }
        }
        let request = String::from_utf8_lossy(&request);
        let path = request.split_whitespace().nth(1).unwrap_or_default();
        let page = pages.iter().find(|(name, _)| *name == path);
        let (status, body) = match page {
          Some((_, body)) => ("200 OK", body.as_slice()),
          None => ("404 Not Found", &[][..]),
        };
        let head = format!(
          "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
          body.len()
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(body);
        log.lock().expect("the log").push(path.to_owned());
      }
    });
    LocalServer { port, served }
  }

  pub(super) fn url(&self, path: &str) -> String {
    format!("http://127.0.0.1:{}{path}", self.port)
  }

  /// Waits until `path` was served.
  pub(super) fn wait_for(&self, path: &str) {
    let deadline = Instant::now() + TIMEOUT;
    while !self.served().iter().any(|served| served == path) {
      assert!(Instant::now() < deadline, "{path} was never asked for");
      std::thread::sleep(Duration::from_millis(20));
    }
  }

  pub(super) fn served(&self) -> Vec<String> {
    self.served.lock().expect("the log").clone()
  }
}

/// A stand-in for niri: its socket in the private Sway's runtime
/// directory, answered on a thread of its own. niri itself is never
/// started.
pub(super) struct FakeNiri {
  pub(super) path: PathBuf,
  pub(super) actions: Arc<Mutex<Vec<String>>>,
  pub(super) events: Arc<Mutex<Option<std::os::unix::net::UnixStream>>>,
}

impl FakeNiri {
  /// HEADLESS-1 shows workspace 1, which has the focus, and holds `web`;
  /// DP-9, which the private Sway lacks, shows 3.
  const STATE: &str = concat!(
    r#"{"WorkspacesChanged":{"workspaces":["#,
    r#"{"id":1,"idx":1,"name":null,"output":"HEADLESS-1","is_urgent":false,"is_active":true,"is_focused":true,"active_window_id":null},"#,
    r#"{"id":2,"idx":2,"name":"web","output":"HEADLESS-1","is_urgent":false,"is_active":false,"is_focused":false,"active_window_id":null},"#,
    r#"{"id":3,"idx":1,"name":null,"output":"DP-9","is_urgent":false,"is_active":true,"is_focused":false,"active_window_id":null}]}}"#,
    "\n",
    r#"{"WindowsChanged":{"windows":[]}}"#,
    "\n",
    r#"{"KeyboardLayoutsChanged":{"keyboard_layouts":{"names":["English (US)"],"current_idx":0}}}"#,
    "\n",
    r#"{"OverviewOpenedOrClosed":{"is_open":false}}"#,
    "\n",
    r#"{"ConfigLoaded":{"failed":false}}"#,
    "\n",
  );

  pub(super) fn start(sway: &Sway) -> FakeNiri {
    use std::io::Write;
    let path = sway.runtime_dir().join("niri.sock");
    let listener = std::os::unix::net::UnixListener::bind(&path).expect("niri's socket");
    let fake = FakeNiri {
      path,
      actions: Arc::default(),
      events: Arc::default(),
    };
    let (actions, events) = (Arc::clone(&fake.actions), Arc::clone(&fake.events));
    std::thread::spawn(move || {
      for stream in listener.incoming() {
        let Ok(mut stream) = stream else { return };
        let mut request = String::new();
        if BufReader::new(&stream).read_line(&mut request).is_err() {
          continue;
        }
        let handled = "{\"Ok\":\"Handled\"}\n";
        if request == "\"EventStream\"\n" {
          let _ = stream.write_all(format!("{handled}{}", Self::STATE).as_bytes());
          *events.lock().expect("the event stream") = Some(stream);
        } else {
          let _ = stream.write_all(handled.as_bytes());
          let action = request.trim_end().to_owned();
          actions.lock().expect("the actions").push(action);
        }
      }
    });
    fake
  }

  /// Sends `event` on the event stream, once the shell opened it.
  pub(super) fn send(&self, event: &str) {
    use std::io::Write;
    let deadline = Instant::now() + TIMEOUT;
    loop {
      if let Some(stream) = self.events.lock().expect("the event stream").as_mut() {
        stream
          .write_all(format!("{event}\n").as_bytes())
          .expect("an event sent");
        return;
      }
      assert!(Instant::now() < deadline, "the shell never followed niri");
      std::thread::sleep(Duration::from_millis(20));
    }
  }

  /// Waits until the shell sent `action`.
  pub(super) fn wait_for_action(&self, action: &str) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
      let actions = self.actions.lock().expect("the actions").clone();
      if actions.iter().any(|sent| sent == action) {
        return;
      }
      assert!(Instant::now() < deadline, "no {action} in {actions:?}");
      std::thread::sleep(Duration::from_millis(20));
    }
  }
}

/// The wallpaper picker's folder, in the private Sway's runtime
/// directory: three pictures, a text file and a folder, which it leaves
/// out.
pub(super) fn wallpaper_folder(sway: &Sway) -> PathBuf {
  let folder = sway.runtime_dir().join("wallpapers");
  std::fs::create_dir_all(folder.join("old")).expect("the folder");
  gradient_png(
    &folder.join("dunes.png"),
    [0xfa, 0xb3, 0x87],
    [0x8c, 0x4a, 0x2f],
  );
  pattern_png(&folder.join("lake.png"), 160, 90, |x, y| {
    if y > 50 + x / 20 {
      [0x1e, 0x66, 0xf5]
    } else {
      [0x89, 0xdc, 0xeb]
    }
  });
  pattern_png(&folder.join("Night Sky.PNG"), 64, 36, |x, y| {
    if (x * 7 + y * 13) % 29 == 0 {
      [0xf9, 0xe2, 0xaf]
    } else {
      [0x11, 0x11, 0x1b]
    }
  });
  std::fs::write(folder.join("notes.txt"), "not a picture").expect("a text file");
  folder
}

/// The environment the system example's child runs in, as `mode`.
pub(super) fn system_env(
  niri: &FakeNiri,
  server: &LocalServer,
  folder: &Path,
  mode: &str,
) -> Vec<(&'static str, String)> {
  let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
  vec![
    (CHILD, mode.to_owned()),
    ("NIRI_SOCKET", niri.path.display().to_string()),
    ("WEATHER_URL", server.url("/weather")),
    ("WALLPAPERS", folder.display().to_string()),
    ("XDG_DATA_DIRS", fixtures.display().to_string()),
  ]
}

/// The system example, run as this test binary for `test`, on one test
/// thread, so libtest never wakes it to say the test runs long.
fn start_system(sway: &Sway, test: &str, env: &[(&'static str, String)]) -> ExampleBar {
  let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (*k, v.as_str())).collect();
  let mut command = this_as_shell(module_path!(), test);
  command.arg("--test-threads=1");
  ExampleBar::spawn(sway, command, &env)
}

/// Copies two texts and a picture with `wl-copy`, each once the shell
/// has the one before in its history. Returns the copies, which serve
/// their selection until killed.
fn fill_clipboard(sway: &Sway, shell: &ExampleBar, picture: &Path) -> Vec<Child> {
  let copy = |args: &[&str], stdin: Stdio| {
    sway
      .client("wl-copy")
      .arg("--foreground")
      .args(args)
      .stdin(stdin)
      .spawn()
      .expect("wl-copy runs")
  };
  let first = copy(
    &["cargo run --release -p crabshell --example system"],
    Stdio::null(),
  );
  shell.wait_for("clipboard: 1 entries");
  let file = std::fs::File::open(picture).expect("the picture");
  let second = copy(&["--type", "image/png"], Stdio::from(file));
  shell.wait_for("clipboard: 2 entries, <image> on top");
  let line =
    "A line long enough that the clipboard's popup cuts it off at its edge\nand a second line";
  let third = copy(&[line], Stdio::null());
  shell.wait_for("clipboard: 3 entries");
  vec![first, second, third]
}

/// Whether `wl-copy` runs here.
fn has_wl_copy() -> bool {
  Command::new("wl-copy")
    .arg("--version")
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .status()
    .is_ok_and(|status| status.success())
}

/// The top `rows` of `shot`.
fn top_rows(shot: &Image, rows: u32) -> Image {
  Image {
    rgba: shot.rgba[..shot.width as usize * rows as usize * 4].to_vec(),
    width: shot.width,
    height: rows,
  }
}

/// A screenshot of HEADLESS-1 whose top `rows` match the golden `name`,
/// waiting for what arrives off the loop, such as a fetched reply or a
/// decoded picture. Without a golden, while blessing, or once it times
/// out, a steady one, which `check_golden` then judges.
fn shot_matching(sway: &Sway, name: &str, rows: u32, tolerance: u8) -> Image {
  let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/golden/{name}.png"));
  if let (None, Ok(bytes)) = (std::env::var_os("CRABSHELL_BLESS"), std::fs::read(&path)) {
    let golden = Image::decode(&bytes);
    let deadline = Instant::now() + TIMEOUT;
    while Instant::now() < deadline {
      let shot = sway.screenshot("HEADLESS-1");
      if golden_difference_within(&golden, &top_rows(&shot, rows), tolerance).is_none() {
        return shot;
      }
      std::thread::sleep(Duration::from_millis(50));
    }
  }
  steady_shot(sway, "HEADLESS-1")
}

/// Phase 18's exit check: the system example, with workspaces from a
/// fake niri, the weather from a local HTTP server, its clipboard filled
/// by `wl-copy` and its pictures in a temporary folder, matches its
/// goldens at all five scales: the bar, the clipboard's popup, and the
/// wallpaper picker. A click on the clipboard's picture puts it back on
/// top and closes the popup.
#[test]
#[ignore = "needs headless Sway and wl-clipboard"]
fn the_system_bar_and_its_popups_match_their_goldens() {
  const TEST: &str = "the_system_bar_and_its_popups_match_their_goldens";
  run_as_child();
  if !has_wl_copy() {
    eprintln!("skipped: wl-copy from wl-clipboard isn't installed");
    return;
  }
  for scale in ["1", "1.25", "1.5", "1.75", "2"] {
    let factor: f32 = scale.parse().expect("a scale");
    let rows = |logical: u32| (logical as f32 * factor) as u32;
    let layout = ((1680.0 / factor) as u32, (1050.0 / factor) as u32);
    let sway = Sway::start();
    sway.msg(&["output", "HEADLESS-1", "mode", SYSTEM_MODE, "scale", scale]);
    let niri = FakeNiri::start(&sway);
    let server = LocalServer::start(vec![("/weather", WEATHER.as_bytes().to_vec())]);
    let folder = wallpaper_folder(&sway);
    let mut pointer = VirtualPointer::new(&sway);
    let shell = start_system(&sway, TEST, &system_env(&niri, &server, &folder, "system"));
    shell.wait_for(FIRST_FRAME);
    server.wait_for("/weather");
    let mut copies = fill_clipboard(&sway, &shell, &folder.join("lake.png"));

    let name = format!("system@{scale}x");
    let bar = shot_matching(&sway, &name, rows(system::HEIGHT), 2);
    check_golden(&name, &bar, rows(system::HEIGHT));

    // wlroots pixman and gles2 differ by up to 3/255 when compositing
    // fractional-scale popups.
    let popup_tolerance = if scale.contains('.') { 3 } else { 2 };

    // A popup covers this point, logical 150 from the right and 100 down.
    let inside = ((layout.0 - 150) as f32 * factor) as u32;
    let inside = (inside, (100.0 * factor) as u32);
    let shown = |what: &str| {
      wait_for_shot(&sway, "HEADLESS-1", what, |shot| {
        rgb(shot, inside.0, inside.1) != rgb(&bar, inside.0, inside.1)
      });
    };

    // The clipboard's button, second from the right.
    pointer.move_to(layout.0 - 62, 15, layout);
    pointer.click();
    shown("the clipboard's popup");
    let name = format!("system-clipboard@{scale}x");
    check_golden_within(
      &name,
      &shot_matching(&sway, &name, rows(POPUP_ROWS), popup_tolerance),
      rows(POPUP_ROWS),
      popup_tolerance,
    );
    // The picture, the second entry.
    pointer.move_to(layout.0 - 150, 120, layout);
    pointer.click();
    shell.wait_for("clipboard: 3 entries, <image> on top");
    wait_for_shot(&sway, "HEADLESS-1", "the popup to close", |shot| {
      let below = |shot: &Image| top_rows(shot, rows(POPUP_ROWS));
      golden_difference(&below(&bar), &below(shot)).is_none()
    });

    // The wallpaper picker's button, at the right.
    pointer.move_to(layout.0 - 22, 15, layout);
    pointer.click();
    shown("the wallpaper picker");
    let name = format!("system-wallpapers@{scale}x");
    check_golden_within(
      &name,
      &shot_matching(&sway, &name, rows(WALLPAPER_ROWS), popup_tolerance),
      rows(WALLPAPER_ROWS),
      popup_tolerance,
    );
    for copy in &mut copies {
      let _ = copy.kill();
      let _ = copy.wait();
    }
  }
}

/// Part of Phase 18's exit check: the system bar follows a workspace
/// switch niri announces, asks niri for a workspace on a click, follows
/// its wallpaper folder only while the picker is open, and then, with its
/// clock and stats pinned, wakes for nothing in a minute: not the niri
/// stream, the weather's half-hourly fetch, the clipboard, the
/// backlights, or the folder.
#[test]
#[ignore = "needs headless Sway"]
fn the_system_bar_follows_niri_and_sleeps() {
  const TEST: &str = "the_system_bar_follows_niri_and_sleeps";
  run_as_child();
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", SYSTEM_MODE, "scale", "1"]);
  let niri = FakeNiri::start(&sway);
  let server = LocalServer::start(vec![("/weather", WEATHER.as_bytes().to_vec())]);
  let folder = wallpaper_folder(&sway);
  let mut pointer = VirtualPointer::new(&sway);
  let env = system_env(&niri, &server, &folder, "system idle");
  let shell = start_system(&sway, TEST, &env);
  shell.wait_for(FIRST_FRAME);
  server.wait_for("/weather");
  // Another program's window, whose click closes a popup.
  let _app = AppWindow::new(&sway, "org.example.App", "another program");
  let before = steady_shot(&sway, "HEADLESS-1");
  let bar = |shot: &Image| top_rows(shot, system::HEIGHT);

  // niri switches to `web` and says so; the bar follows.
  niri.send(r#"{"WorkspaceActivated":{"id":2,"focused":true}}"#);
  wait_for_shot(&sway, "HEADLESS-1", "web shown", |shot| {
    golden_difference(&bar(&before), &bar(shot)).is_some()
  });
  // Workspace 1's button, at the left, asks niri for it.
  pointer.move_to(8 + 11, 15, (1680, 1050));
  pointer.click();
  niri.wait_for_action(r#"{"Action":{"FocusWorkspace":{"reference":{"Id":1}}}}"#);

  // The picker follows its folder while open: a new picture shows.
  pointer.move_to(1680 - 22, 15, (1680, 1050));
  pointer.click();
  wait_for_shot(&sway, "HEADLESS-1", "the picker", |shot| {
    rgb(shot, 1680 - 150, 100) != rgb(&before, 1680 - 150, 100)
  });
  let opened = steady_shot(&sway, "HEADLESS-1");
  let picker = |shot: &Image| top_rows(shot, WALLPAPER_ROWS);
  small_png(&folder.join("added.png"), &[[0xa6, 0xe3, 0xa1]]);
  wait_for_shot(&sway, "HEADLESS-1", "the new picture", |shot| {
    golden_difference(&picker(&opened), &picker(shot)).is_some()
  });
  // A click on the other program closes it.
  pointer.move_to(840, 600, (1680, 1050));
  pointer.click();
  wait_for_shot(&sway, "HEADLESS-1", "the picker to close", |shot| {
    rgb(shot, 1680 - 150, 100) == rgb(&before, 1680 - 150, 100)
  });

  // Closed, it follows nothing: a picture added while idle wakes nothing.
  shell.wait_until_quiet();
  let mut wakeups = shell.wakeups_for(Duration::from_secs(5));
  small_png(&folder.join("later.png"), &[[0xf3, 0x8b, 0xa8]]);
  wakeups.extend(shell.wakeups_for(Duration::from_secs(5)));
  assert!(wakeups.is_empty(), "woke while idle: {wakeups:?}");
}

/// Part of Phase 18's exit check: the dashboard shows album art from a
/// plain `http:` URL on a local server, fetched once through
/// `cx.cover_art` into the cache, exactly as it shows the same picture
/// from a file.
#[test]
#[ignore = "needs headless Sway"]
fn the_dashboard_shows_cover_art_from_an_http_server() {
  const TEST: &str = "the_dashboard_shows_cover_art_from_an_http_server";
  run_as_child();
  let files = DashboardFiles::new();
  let art = std::fs::read(files.path("art.png")).expect("the art");
  let server = LocalServer::start(vec![("/covers/northern-lights", art)]);
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", DASHBOARD_MODE, "scale", "1"]);
  let cache = sway.runtime_dir().join("cache");
  let mut env = files.env();
  env.retain(|(name, _)| *name != "DASHBOARD_ART");
  env.push(("DASHBOARD_ART", server.url("/covers/northern-lights")));
  env.push(("XDG_CACHE_HOME", cache.display().to_string()));
  let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (*k, v.as_str())).collect();
  let shell = ExampleBar::spawn(&sway, this_as_shell(module_path!(), TEST), &env);
  shell.wait_for(FIRST_FRAME);
  wait_for_shot(&sway, "HEADLESS-1", "the album art", |shot| {
    let [r, g, b] = rgb(shot, 70, 200);
    r.abs_diff(0xf3) <= 6 && g.abs_diff(0x8b) <= 6 && b.abs_diff(0xa8) <= 6
  });
  wait_for_decoded_pictures(&sway, "1");
  let shot = steady_shot(&sway, "HEADLESS-1");
  check_golden("dashboard@1x", &shot, shot.height);
  assert_eq!(server.served(), ["/covers/northern-lights"]);
  let kept = std::fs::read_dir(cache.join("crabshell/art"))
    .expect("the art cache")
    .count();
  assert_eq!(kept, 1, "one picture in the cache");
}

#[test]
fn the_system_bar_reads_the_weather_pictures_and_the_cpus_temperature() {
  assert_eq!(system::parse_weather(WEATHER), Some((7.6, 2)));
  for bad in [
    "",
    "not json",
    "{}",
    r#"{"current":{"temperature_2m":"warm","weather_code":2}}"#,
    r#"{"current":{"temperature_2m":7.6}}"#,
    r#"{"current":{"temperature_2m":7.6,"weather_code":-1}}"#,
  ] {
    assert_eq!(system::parse_weather(bad), None, "{bad:?}");
  }
  assert_eq!(system::weather_icon(0), "weather-clear-symbolic");
  assert_eq!(system::weather_icon(65), "weather-showers-symbolic");
  assert_eq!(system::weather_icon(1000), "weather-severe-alert-symbolic");

  for picture in ["a.png", "B.JPG", "c.jpeg", "d.webp", "e.gif", "f.g.png"] {
    assert!(system::is_picture(picture), "{picture}");
  }
  for other in ["notes.txt", "png", ".png.txt", "icon.svg", ""] {
    assert!(!system::is_picture(other), "{other}");
  }

  let empty = SystemStats::default();
  assert_eq!(
    system::share("cpu", &empty, empty.cpu),
    "cpu –",
    "before a sample"
  );
  let stats = pinned_stats();
  assert_eq!(system::share("mem", &stats, 0.4), "mem 40%");
}

#[test]
fn the_wallpaper_folder_is_absolute_against_the_current_directory() {
  let here = std::env::current_dir().expect("a current directory");
  let wallpapers = |folder: Option<&str>, home: Option<&str>| {
    system::wallpapers_from(folder.map(Into::into), home.map(Into::into))
  };
  assert_eq!(
    wallpapers(Some("/srv/walls"), None),
    Path::new("/srv/walls")
  );
  assert_eq!(
    wallpapers(Some("walls"), Some("/home/me")),
    here.join("walls")
  );
  assert_eq!(
    wallpapers(None, Some("/home/me")),
    Path::new("/home/me/Pictures/Wallpapers")
  );
  for home in [None, Some(""), Some("me")] {
    let expected = here
      .join(home.unwrap_or_default())
      .join("Pictures/Wallpapers");
    assert_eq!(wallpapers(None, home), expected, "HOME {home:?}");
  }
}

#[test]
fn a_file_uri_escapes_all_but_unreserved_bytes() {
  assert_eq!(
    system::file_uri(Path::new("/home/me/Pictures/Night Sky #2 (ü).png")),
    "file:///home/me/Pictures/Night%20Sky%20%232%20%28%C3%BC%29.png"
  );
  assert_eq!(
    system::file_uri(Path::new("/a-b_c.d~e")),
    "file:///a-b_c.d~e"
  );
}

/// Part of Phase 18's exit check, on the fake compositor: a picture in
/// the wallpaper picker dragged out of its window offers other programs
/// its file's URI as `text/uri-list`.
#[test]
fn a_wallpaper_dragged_out_of_the_picker_offers_its_file_uri() {
  use smithay_client_toolkit::reexports::client::Connection;
  let (fake, stream) = fake::Fake::start(fake::Globals {
    pointer: true,
    data_device: true,
    ..fake::Globals::default()
  });
  let connection = Connection::from_socket(stream).expect("a connection");
  let mut event_loop = EventLoop::with_connection(connection).expect("the platform starts");
  let wait =
    |event_loop: &mut EventLoop, what: &str, done: &mut dyn FnMut(&mut EventLoop) -> bool| {
      let deadline = Instant::now() + TIMEOUT;
      while !done(event_loop) {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        event_loop
          .dispatch(Some(Duration::from_millis(5)))
          .expect("the connection works");
      }
    };
  let cx = Cx::new(Runtime::current().new_owner());
  let picture = FolderEntry {
    path: PathBuf::from("/pictures/Night Sky.png"),
    name: String::from("Night Sky.png"),
    is_dir: false,
    size: 1,
    modified: None,
  };
  let bar = PanelWindow::new(&Output::new("FAKE-1"))
    .anchors(Edge::Top | Edge::Left | Edge::Right)
    .height(100)
    .child(Row::new().child(system::thumbnail(picture)));
  let id = event_loop
    .platform()
    .add_window(crabshell_ui::Window::new(&cx, bar));
  wait(&mut event_loop, "the first frame", &mut |event_loop| {
    let info = event_loop.platform().window_info(id);
    info.is_some_and(|info| info.commits > 0)
  });
  fake.run(|state| state.press_out(0, (40.0, 40.0), (40.0, 300.0)));
  let mut started = None;
  wait(&mut event_loop, "the drag", &mut |_| {
    started = fake
      .log()
      .into_iter()
      .find(|line| line.starts_with("start_drag "));
    started.is_some()
  });
  let types = started
    .expect("a drag")
    .rsplit(' ')
    .next()
    .map(String::from);
  assert_eq!(
    types.as_deref(),
    Some("text/uri-list,application/x-crabshell-drag")
  );
  let (sent, received) = mpsc::channel();
  fake.run(move |state| {
    sent
      .send(state.read_started("text/uri-list"))
      .expect("the test waits")
  });
  let mut stream = received.recv().expect("a stream");
  stream.set_nonblocking(true).expect("non-blocking");
  let mut bytes = Vec::new();
  wait(&mut event_loop, "the URI list", &mut |_| {
    use std::io::Read;
    let mut chunk = [0; 64];
    match stream.read(&mut chunk) {
      Ok(0) => true,
      Ok(n) => {
        bytes.extend_from_slice(&chunk[..n]);
        false
      }
      Err(error) if error.kind() == io::ErrorKind::WouldBlock => false,
      Err(error) => panic!("{error}"),
    }
  });
  assert_eq!(bytes, b"file:///pictures/Night%20Sky.png\r\n");
  cx.owner().dispose();
}

#[test]
fn the_theme_path_follows_env_xdg_and_home() {
  let resolve = |explicit: Option<&str>, xdg: Option<&str>, home: Option<&str>| {
    theme::theme_path_from(
      explicit.map(Into::into),
      xdg.map(Into::into),
      home.map(Into::into),
    )
  };
  assert_eq!(
    resolve(Some("/tmp/custom.json"), Some("/cfg"), Some("/home/me")),
    Path::new("/tmp/custom.json")
  );
  assert_eq!(
    resolve(Some(""), Some("/cfg"), Some("/home/me")),
    Path::new("/cfg/crabshell/theme.json")
  );
  assert_eq!(
    resolve(None, None, Some("/home/me")),
    Path::new("/home/me/.config/crabshell/theme.json")
  );
  assert_eq!(
    resolve(None, None, None),
    Path::new("./crabshell/theme.json")
  );
}

/// Zero-rebuild theme reloading on headless Sway: editing `theme.json` on
/// disk repaints the running bar with the new palette and font without
/// restarting, malformed JSON logs and keeps the previous palette, and the
/// bar sleeps with zero wakeups while the file is untouched.
#[test]
#[ignore = "needs headless Sway"]
fn a_theme_file_reloads_live_survives_bad_json_and_sleeps_when_idle() {
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", "1"]);
  let path = sway.runtime_dir().join("theme.json");
  std::fs::write(
    &path,
    r##"{"name":"ocean","background":"#204080","accent":"#e06040","font":"sans-serif","transition_ms":0}"##,
  )
  .expect("initial theme written");

  let runtime = Runtime::current();
  runtime.flush();
  let nodes_before = runtime.node_count();

  let watch_path = path.clone();
  let mut shell = Shell::new(sway.connect(), move |cx| {
    let current = cx.json_file(watch_path, theme::Theme::default());
    cx.per_output(move |cx, output| theme::bar(cx, output, current));
  })
  .expect("the root closure runs");

  run_until(&mut shell, "the themed bar's first frame", |platform| {
    shown_on(platform, "HEADLESS-1").is_some()
  });
  settle(&mut shell);

  // Sample the open middle of the bar (the Spacer between the pills and the right label).
  assert_eq!(
    rgb(&sway.screenshot("HEADLESS-1"), 960, 18),
    [0x20, 0x40, 0x80],
    "initial theme background"
  );

  // Rewrite theme.json on disk: live repaint without restarting the shell.
  let commits_before = shell.platform().stats().commits;
  std::fs::write(
    &path,
    r##"{"name":"crimson","background":"#802040","accent":"#40e080","font":"DejaVu Sans","transition_ms":0}"##,
  )
  .expect("updated theme written");
  run_until(&mut shell, "the reloaded theme commit", |platform| {
    platform.stats().commits > commits_before
  });
  settle(&mut shell);
  assert_eq!(
    rgb(&sway.screenshot("HEADLESS-1"), 960, 18),
    [0x80, 0x20, 0x40],
    "reloaded theme background"
  );

  // Malformed JSON logs once and keeps the last valid theme without crashing.
  let logs = Logs::default();
  let _logging = logs.install();
  std::fs::write(&path, "{ invalid json").expect("broken theme written");
  run_until(&mut shell, "the malformed JSON log", |_| {
    logs.text().contains("the JSON file keeps its value")
  });
  settle(&mut shell);
  assert_eq!(
    rgb(&sway.screenshot("HEADLESS-1"), 960, 18),
    [0x80, 0x20, 0x40],
    "last valid theme survives malformed JSON"
  );

  // Idle with the inotify watch active: sleeps the whole timeout with zero wakeups.
  let before = shell.platform().stats();
  let waited = Instant::now();
  shell
    .dispatch(Some(Duration::from_secs(2)))
    .expect("the connection works");
  assert!(
    waited.elapsed() >= Duration::from_millis(1900),
    "theme watcher woke while idle after {:?}",
    waited.elapsed()
  );
  let after = shell.platform().stats();
  assert_eq!(after.wayland_wakeups, before.wayland_wakeups);
  assert_eq!(after.commits, before.commits);

  drop(shell);
  runtime.flush();
  assert_eq!(
    runtime.node_count(),
    nodes_before,
    "all reactive nodes freed on drop"
  );
}

/// Optional GPU backend end-to-end on headless Sway at fractional scale 1.5:
/// draws the counter bar through `vello` on `wgpu`, agrees with the CPU
/// snapshot, repaints cleanly on click via partial damage, and sleeps with
/// zero wakeups when idle.
#[cfg(feature = "gpu")]
#[test]
#[ignore = "needs headless Sway"]
fn the_gpu_renderer_draws_a_bar_matches_cpu_pixels_and_sleeps_when_idle() {
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", "1.5"]);

  let runtime = Runtime::current();
  runtime.flush();
  let nodes_before = runtime.node_count();

  let mut shell = Shell::new(sway.connect(), |cx| {
    cx.set_renderer(RenderBackend::Gpu);
    cx.per_output(counter::bar);
  })
  .expect("the root closure runs");

  run_until(&mut shell, "the GPU bar's first frame", |platform| {
    shown_on(platform, "HEADLESS-1").is_some()
  });
  // The device opens on a helper thread, while the bar draws on the CPU.
  run_until(&mut shell, "the GPU device", |platform| {
    !platform.gpu_opening()
  });
  settle(&mut shell);
  assert!(shell.platform().gpu_open(), "GPU backend activated");

  let id = shown_on(shell.platform(), "HEADLESS-1").expect("bar shown");
  let cpu = shell
    .platform()
    .snapshot(id)
    .expect("CPU reference snapshot");
  let shot = sway.screenshot("HEADLESS-1");
  assert_eq!(shot.width, cpu.width);
  let rows = cpu.height;
  // Interior bar background pixel must match CPU exactly.
  assert_eq!(
    rgb(&shot, shot.width / 2, rows / 2),
    [0x1e, 0x1e, 0x2e],
    "GPU bar background matches CPU"
  );
  // Across the whole bar, mean per-channel difference against CPU stays tiny
  // (only subpixel AA differences on glyph edges).
  let total_channels = (cpu.width as u64) * (rows as u64) * 3;
  let mut diff_sum = 0_u64;
  for y in 0..rows {
    for x in 0..cpu.width {
      let i = ((y * cpu.width + x) * 4) as usize;
      for c in 0..3 {
        diff_sum += u64::from(shot.rgba[i + c].abs_diff(cpu.rgba[i + c]));
      }
    }
  }
  let mean_diff = diff_sum as f64 / total_channels as f64;
  assert!(
    mean_diff < 2.0,
    "GPU bar diverged from CPU snapshot (mean channel diff {mean_diff:.3})"
  );

  // Clicking the counter button exercises partial-damage repainting on GPU.
  let mut pointer = VirtualPointer::new(&sway);
  settle(&mut shell);
  let (x, y) = button_center(shell.platform(), id);
  pointer.move_to(x, y, ((1920.0 / 1.5) as u32, (1080.0 / 1.5) as u32));
  pointer.click();
  run_until(&mut shell, "the GPU bar click", |platform| {
    label(platform, id) == "clicked once"
  });
  settle(&mut shell);
  let cpu_after = shell
    .platform()
    .snapshot(id)
    .expect("CPU snapshot after click");
  let shot_after = sway.screenshot("HEADLESS-1");
  assert_ne!(
    shot_after.rgba[..(cpu.width * rows * 4) as usize],
    shot.rgba[..(cpu.width * rows * 4) as usize],
    "GPU partial-damage repaint updated screen pixels"
  );
  let mut diff_after = 0_u64;
  for y in 0..rows {
    for x in 0..cpu_after.width {
      let i = ((y * cpu_after.width + x) * 4) as usize;
      for c in 0..3 {
        diff_after += u64::from(shot_after.rgba[i + c].abs_diff(cpu_after.rgba[i + c]));
      }
    }
  }
  let mean_diff_after = diff_after as f64 / total_channels as f64;
  assert!(
    mean_diff_after < 2.0,
    "GPU partial repaint diverged from CPU snapshot (mean channel diff {mean_diff_after:.3})"
  );

  // Idle: GPU backend holds no timers or background polling threads.
  let before = shell.platform().stats();
  let waited = Instant::now();
  shell
    .dispatch(Some(Duration::from_secs(2)))
    .expect("the connection works");
  assert!(
    waited.elapsed() >= Duration::from_millis(1900),
    "GPU bar woke while idle after {:?}",
    waited.elapsed()
  );
  let after = shell.platform().stats();
  assert_eq!(after.wayland_wakeups, before.wayland_wakeups);
  assert_eq!(after.commits, before.commits);

  drop(shell);
  runtime.flush();
  assert_eq!(
    runtime.node_count(),
    nodes_before,
    "all reactive nodes freed on drop"
  );
}

/// A PNG `width` by `height` whose `split` columns on the left are `left`
/// and the rest `right`, as a config would bundle a wallpaper.
fn split_png(width: u32, height: u32, split: u32, left: [u8; 3], right: [u8; 3]) -> Vec<u8> {
  let mut bytes = Vec::new();
  let mut encoder = png::Encoder::new(&mut bytes, width, height);
  encoder.set_color(png::ColorType::Rgb);
  encoder.set_depth(png::BitDepth::Eight);
  let row: Vec<u8> = (0..width)
    .flat_map(|x| if x < split { left } else { right })
    .collect();
  let mut writer = encoder.write_header().expect("the PNG header");
  writer
    .write_image_data(&row.repeat(height as usize))
    .expect("the PNG pixels");
  writer.finish().expect("the PNG ends");
  bytes
}

/// Whether `pixel` is within 2 of `color` in each channel.
fn near(pixel: [u8; 3], color: [u8; 3]) -> bool {
  pixel.iter().zip(color).all(|(a, b)| a.abs_diff(b) <= 2)
}

#[test]
#[ignore = "needs headless Sway"]
fn a_wallpaper_covers_its_output_at_each_scale_and_changes_to_a_file() {
  const RED: [u8; 3] = [255, 0, 0];
  const BLUE: [u8; 3] = [0, 0, 255];
  const GREEN: [u8; 3] = [0, 255, 0];
  // A 4:1 picture, red on its left 3/8, on a 16:9 output. Cover scales
  // it to the output's height and crops 5/16 of its width off each side,
  // so red ends 7/32 across; Fill would end it 3/8 across, and Contain
  // would leave the top and bottom bare.
  let bundled: &'static [u8] = Box::leak(split_png(64, 16, 24, RED, BLUE).into_boxed_slice());
  let dir = std::env::temp_dir().join(format!("crabshell-wallpaper-{}", std::process::id()));
  std::fs::create_dir_all(&dir).expect("made");
  let green = dir.join("green.png");
  std::fs::write(&green, split_png(4, 4, 0, GREEN, GREEN)).expect("written");
  for scale in ["1", "1.25", "1.5", "1.75", "2"] {
    let sway = Sway::start();
    sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", scale]);
    let from_file: Rc<Cell<Option<Signal<bool>>>> = Rc::default();
    let mut shell = Shell::new(sway.connect(), {
      let (from_file, green) = (Rc::clone(&from_file), green.clone());
      move |cx| {
        let file = cx.signal(false);
        from_file.set(Some(file));
        cx.per_output(move |cx, output| {
          let green = green.clone();
          Wallpaper::from_source(move || {
            Some(if file.get() {
              IconSource::File(green.clone())
            } else {
              IconSource::Bytes(bundled)
            })
          })
          // Longer than the default, so a decode slowed by a busy
          // machine leaves frames of it to see.
          .transition(ImageTransition::crossfade(Transition::new(3000)))
          .window(cx, output)
        });
      }
    })
    .expect("the root closure runs");
    run_until(&mut shell, "the wallpaper's first frame", |platform| {
      shown_on(platform, "HEADLESS-1").is_some()
    });
    settle(&mut shell);
    // grim's shot is the logical size times the scale, rounded down.
    let shot = sway.screenshot("HEADLESS-1");
    let (w, h) = (shot.width, shot.height);
    assert!(w >= 1919 && h >= 1079, "a {w}x{h} shot at {scale}");
    // Away from 7/32, where the colors blend as they are scaled.
    for (x, color) in [(0, RED), (w / 10, RED), (w * 3 / 10, BLUE), (w - 1, BLUE)] {
      for y in [0, h / 2, h - 1] {
        assert!(
          near(rgb(&shot, x, y), color),
          "at scale {scale}, ({x}, {y}) is {:?}",
          rgb(&shot, x, y)
        );
      }
    }
    from_file.get().expect("root ran").set(true);
    let deadline = Instant::now() + TIMEOUT;
    let mut blended = false;
    loop {
      // The shell draws only while it dispatches, never while grim runs.
      let step = Instant::now();
      while step.elapsed() < Duration::from_millis(150) {
        shell
          .dispatch(Some(Duration::from_millis(10)))
          .expect("the connection works");
      }
      let corner = rgb(&sway.screenshot("HEADLESS-1"), w - 1, h - 1);
      if near(corner, GREEN) {
        break;
      }
      // The crossfade shows frames between the two.
      blended |= !near(corner, BLUE);
      assert!(
        Instant::now() < deadline,
        "the file never came in at {scale}"
      );
    }
    assert!(blended, "no crossfade at {scale}");
  }
  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "needs headless Sway"]
fn a_wallpaper_on_an_output_plugged_in_later_covers_it_and_goes_with_it() {
  let sway = Sway::start();
  let runtime = Runtime::current();
  let bundled: &'static [u8] =
    Box::leak(split_png(4, 4, 0, [0, 0, 255], [0, 0, 255]).into_boxed_slice());
  let mut shell = Shell::new(sway.connect(), move |cx| {
    cx.per_output(move |cx, output| {
      Wallpaper::from_source(Some(IconSource::Bytes(bundled))).window(cx, output)
    });
  })
  .expect("the root closure runs");
  run_until(&mut shell, "the first wallpaper", |platform| {
    shown_on(platform, "HEADLESS-1").is_some()
  });
  settle(&mut shell);
  runtime.flush();
  let nodes = runtime.node_count();
  sway.msg(&["create_output"]);
  sway.msg(&["output", "HEADLESS-2", "mode", "1280x720", "scale", "1.5"]);
  run_until(&mut shell, "a wallpaper on the new output", |platform| {
    shown_on(platform, "HEADLESS-2").is_some()
  });
  settle(&mut shell);
  let shot = sway.screenshot("HEADLESS-2");
  for (x, y) in [(0, 0), (shot.width - 1, shot.height - 1)] {
    assert!(near(rgb(&shot, x, y), [0, 0, 255]), "({x}, {y})");
  }
  sway.msg(&["output", "HEADLESS-2", "unplug"]);
  run_until(&mut shell, "the second wallpaper to go", |platform| {
    platform.windows().count() == 1
  });
  runtime.flush();
  assert_eq!(runtime.node_count(), nodes, "its owner was disposed");
}

#[test]
#[ignore = "needs headless Sway"]
fn the_desktop_shows_until_a_window_or_a_lock_covers_it_and_ends_with_its_context() {
  let sway = Sway::start();
  let runtime = Runtime::current();
  type Kept = Option<(Cx, Signal<bool>, ReadSignal<bool>, usize)>;
  let kept: Rc<std::cell::RefCell<Kept>> = Rc::default();
  let hold = Rc::clone(&kept);
  let mut shell = Shell::new(sway.connect(), move |cx| {
    // The window list lives under the root, shared by every caller.
    let _ = cx.toplevels();
    let before = Runtime::current().node_count();
    let child = cx.child();
    let on = child.signal(false);
    child.session_lock(lock_screen(move || on.get()));
    let shown = child.desktop_visible("HEADLESS-1");
    *hold.borrow_mut() = Some((child, on, shown, before));
  })
  .expect("the root closure runs");
  let (on, shown) = kept
    .borrow()
    .as_ref()
    .map(|(_, on, shown, _)| (*on, *shown))
    .expect("the root ran");
  settle(&mut shell);
  assert!(shown.get_untracked(), "an empty desktop shows");

  // Outside Hyprland, niri and Sway's IPC, as this in-process shell is,
  // the windows come from wlr-foreign-toplevel-management.
  let window = AppWindow::new(&sway, "app", "one");
  run_until(&mut shell, "the window to cover it", |_| {
    !shown.get_untracked()
  });
  drop(window);
  run_until(&mut shell, "the window to go", |_| shown.get_untracked());

  on.set(true);
  run_until(&mut shell, "the lock to cover it", |_| {
    !shown.get_untracked()
  });
  on.set(false);
  run_until(&mut shell, "the unlock", |_| shown.get_untracked());

  let (child, _, _, before) = kept.borrow_mut().take().expect("the root ran");
  child.owner().dispose();
  run_until(&mut shell, "the idle watch to end", |platform| {
    platform.idle_watches() == 0 && platform.session_locks() == 0
  });
  runtime.flush();
  assert_eq!(runtime.node_count(), before, "everything it made is freed");
}

#[test]
#[ignore = "needs headless Sway"]
fn a_desktop_visible_signal_wakes_nothing_while_nothing_changes() {
  let sway = Sway::start();
  let mut shell = Shell::new(sway.connect(), |cx| {
    cx.per_output(|cx, output| {
      let shown = cx.desktop_visible(&output.name());
      PanelWindow::new(output)
        .anchors(Edge::Top | Edge::Left | Edge::Right)
        .height(20)
        .child(Text::new(move || {
          if shown.get() { "shown" } else { "covered" }.to_string()
        }))
    });
  })
  .expect("the root closure runs");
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
}

#[test]
#[ignore = "needs headless Sway"]
fn after_hidden_runs_grim_without_a_closing_popover_and_stays_idle() {
  let sway = Sway::start();
  let open_slot: Rc<Cell<Option<Signal<bool>>>> = Rc::default();
  let hold = Rc::clone(&open_slot);
  let mut shell = Shell::new(sway.connect(), move |cx| {
    cx.per_output(|_cx, output| {
      PanelWindow::new(output)
        .anchors(Edge::Top | Edge::Left | Edge::Right)
        .height(30)
        .style(Style::new().background(Color::rgb(0x1e, 0x1e, 0x2e)))
    });
    let open = cx.signal(false);
    hold.set(Some(open));
    cx.popover(
      open,
      Reveal::pop().exit(Transition::new(80)),
      |_cx, output| {
        PanelWindow::new(output)
          .anchors(Edge::Top)
          .margins(Margins {
            top: 60,
            ..Margins::default()
          })
          .width(300)
          .height(200)
          .style(Style::new().background(Color::rgb(0xe0, 0x20, 0x20)))
      },
    );
  })
  .expect("the root closure runs");

  run_until(&mut shell, "the bar's first frame", |platform| {
    shown_on(platform, "HEADLESS-1").is_some()
  });
  let open = open_slot.get().expect("root ran");
  open.set(true);
  run_until(&mut shell, "the popover to appear", |platform| {
    platform
      .windows()
      .filter(|(id, _)| platform.window_info(*id).is_some_and(|i| i.commits > 0))
      .count()
      == 2
  });
  settle(&mut shell);

  let sample = |img: &sway::Image| -> [u8; 4] {
    let x = img.width / 2;
    let y = 160;
    let i = ((y * img.width + x) * 4) as usize;
    [
      img.rgba[i],
      img.rgba[i + 1],
      img.rgba[i + 2],
      img.rgba[i + 3],
    ]
  };
  let shown_px = sample(&sway.screenshot("HEADLESS-1"));
  assert!(
    shown_px[0] > 200 && shown_px[1] < 60 && shown_px[2] < 60,
    "the red popover was drawn before closing: {shown_px:?}"
  );

  let fired = Rc::new(Cell::new(false));
  let flag = Rc::clone(&fired);
  let started = Instant::now();
  open.set(false);
  shell.cx().after_hidden(open, move |_| flag.set(true));

  run_until(&mut shell, "after_hidden to fire", |_| fired.get());
  assert!(
    started.elapsed() >= Duration::from_millis(75),
    "waited out the 80 ms exit transition"
  );
  // Take the screenshot immediately when after_hidden fires, with no extra settle.
  let hidden_px = sample(&sway.screenshot("HEADLESS-1"));
  assert!(
    hidden_px[0] < 100,
    "grim saw the closing popover after after_hidden fired: {hidden_px:?}"
  );
  assert_eq!(shell.platform().after_frame_waits(), 0);

  settle(&mut shell);
  let before = shell.platform().stats();
  let waited = Instant::now();
  shell
    .dispatch(Some(Duration::from_secs(5)))
    .expect("the connection works");
  assert!(
    waited.elapsed() >= Duration::from_millis(4950),
    "something woke the loop after {:?}",
    waited.elapsed()
  );
  let after = shell.platform().stats();
  assert_eq!(after.wayland_wakeups, before.wayland_wakeups);
  assert_eq!(after.commits, before.commits);
}

#[test]
#[ignore = "needs headless Sway"]
fn wallpaper_filters_follow_a_binding_without_replacing_the_source() {
  use crabshell::prelude::{ImageFilters, ImageStatus};
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "640x480", "scale", "1.25"]);
  let red = [255, 0, 0];
  let blue = [0, 0, 255];
  let bytes: &'static [u8] = Box::leak(split_png(4, 4, 0, red, red).into_boxed_slice());
  let signals = Rc::new(Cell::new(None));
  let held = Rc::clone(&signals);
  let mut shell = Shell::new(sway.connect(), move |cx| {
    let dim = cx.signal(false);
    let status = cx.signal(ImageStatus::Empty);
    held.set(Some((dim, status)));
    cx.per_output(move |cx, output| {
      Wallpaper::from_source(Some(IconSource::Bytes(bytes)))
        .transition(ImageTransition::none())
        .filters(move || {
          if dim.get() {
            ImageFilters::new().blur(3.0).wash(Color::rgb(0, 0, 255))
          } else {
            ImageFilters::new()
          }
        })
        .status(status)
        .window(cx, output)
    });
  })
  .unwrap();
  let (dim, status) = signals.get().unwrap();
  for (active, expected) in [(false, red), (true, blue), (false, red)] {
    dim.set(active);
    let deadline = Instant::now() + TIMEOUT;
    loop {
      shell.dispatch(Some(Duration::from_millis(40))).unwrap();
      if status.get() == ImageStatus::Ready
        && near(rgb(&sway.screenshot("HEADLESS-1"), 100, 100), expected)
      {
        break;
      }
      assert!(
        Instant::now() < deadline,
        "missing {expected:?} with {:?}",
        status.get()
      );
    }
  }
  settle(&mut shell);
  let commits = shell.platform().stats().commits;
  shell.dispatch(Some(Duration::from_millis(150))).unwrap();
  assert_eq!(shell.platform().stats().commits, commits);
}
