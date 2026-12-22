use super::*;

/// The icon theme in `tests/fixtures/icons` the pinned dashboard draws
/// its symbolic icons from.
pub(super) const FIXTURE_ICONS: &str = "crabshell-fixtures";

/// A battery at 72% with 2 h 10 min left, as UPower's display device
/// gives one.
pub(super) fn pinned_battery() -> PowerDevice {
  PowerDevice {
    path: String::from("/org/freedesktop/UPower/devices/DisplayDevice"),
    kind: DeviceKind::Battery,
    icon_name: String::from("battery-level-70-symbolic"),
    present: true,
    state: BatteryState::Discharging,
    percent: 72.0,
    time_to_empty: Some(Duration::from_secs(130 * 60)),
    ..PowerDevice::default()
  }
}

/// A player playing a track whose art is the file at `art`, or the URL
/// `art`.
pub(super) fn pinned_player(art: &str) -> Player {
  Player {
    id: String::from("org.mpris.MediaPlayer2.test"),
    identity: String::from("Test Player"),
    desktop_entry: String::new(),
    status: PlaybackStatus::Playing,
    title: String::from("Northern Lights"),
    artists: vec![String::from("The Exit Checks")],
    album: String::from("Phase 16"),
    art_url: if art.contains("://") {
      art.to_owned()
    } else {
      format!("file://{art}")
    },
    length: Some(Duration::from_secs(215)),
    can_play: true,
    can_pause: true,
    can_go_next: true,
    can_go_previous: false,
    can_seek: true,
    can_control: true,
    volume: Some(1.0),
    shuffle: None,
    loop_status: None,
    rate: 1.0,
    position: Duration::ZERO,
    position_known_at: Instant::now(),
  }
}

/// A minute of CPU samples that rise and fall, the same each run.
pub(super) fn pinned_cpu(cx: &Cx) -> ReadSignal<Vec<f32>> {
  let samples = (0..dashboard::HISTORY)
    .map(|at| {
      let at = at as f32;
      0.35 + 0.2 * (at / 6.0).sin() + if at as usize % 17 == 9 { 0.3 } else { 0.0 }
    })
    .collect();
  cx.signal(samples).read_only()
}

/// A PNG `width` by `height` at `path`, its pixel at x, y `color(x, y)`.
pub(super) fn pattern_png(
  path: &Path,
  width: u32,
  height: u32,
  color: impl Fn(u32, u32) -> [u8; 3],
) {
  let file = std::fs::File::create(path).expect("create the PNG");
  let mut encoder = png::Encoder::new(file, width, height);
  encoder.set_color(png::ColorType::Rgb);
  let mut writer = encoder.write_header().expect("the header");
  let pixels: Vec<u8> = (0..height)
    .flat_map(|y| (0..width).map(move |x| (x, y)))
    .flat_map(|(x, y)| color(x, y))
    .collect();
  writer.write_image_data(&pixels).expect("the pixels");
}

/// A 1920 by 1080 PNG at `path`, from `from` at the top left to `to` at
/// the bottom right.
pub(super) fn gradient_png(path: &Path, from: [u8; 3], to: [u8; 3]) {
  pattern_png(path, 1920, 1080, |x, y| {
    let t = (x + y) as f32 / (1920 + 1080) as f32;
    let mix =
      |at: usize| (f32::from(from[at]) + (f32::from(to[at]) - f32::from(from[at])) * t) as u8;
    [mix(0), mix(1), mix(2)]
  });
}

/// The pictures the dashboard's tests show, in a temporary directory: a
/// wallpaper of two colors and album art of colored squares.
pub(super) struct DashboardFiles {
  pub(super) dir: PathBuf,
}

impl DashboardFiles {
  pub(super) fn new() -> DashboardFiles {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir =
      std::env::temp_dir().join(format!("crabshell-dashboard-{}-{seq}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the pictures' directory");
    small_png(
      &dir.join("wallpaper.png"),
      &[[0x24, 0x27, 0x3a], [0x5b, 0x4a, 0x7a]],
    );
    const SQUARES: [[u8; 3]; 4] = [
      [0xf3, 0x8b, 0xa8],
      [0xf9, 0xe2, 0xaf],
      [0x89, 0xdc, 0xeb],
      [0xcb, 0xa6, 0xf7],
    ];
    pattern_png(&dir.join("art.png"), 64, 64, |x, y| {
      SQUARES[((x / 16 + y / 16) % 4) as usize]
    });
    DashboardFiles { dir }
  }

  pub(super) fn path(&self, name: &str) -> String {
    self.dir.join(name).display().to_string()
  }

  /// A 1920 by 1080 wallpaper, a picture as large as a 1080p screen, from
  /// blue at the top left to orange at the bottom right.
  pub(super) fn wallpaper_1080p(&self) -> PathBuf {
    let path = self.dir.join("wallpaper-1080p.png");
    gradient_png(&path, [0x1e, 0x66, 0xf5], [0xfe, 0x64, 0x0b]);
    path
  }

  /// The pinned dashboard's environment: its pictures, and the fixtures'
  /// icon theme, under a name no theme in `~/.icons` or the machine's
  /// data directories takes.
  pub(super) fn env(&self) -> Vec<(&'static str, String)> {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    vec![
      (CHILD, String::from("dashboard")),
      ("WALLPAPER", self.path("wallpaper.png")),
      ("DASHBOARD_ART", self.path("art.png")),
      ("XDG_DATA_DIRS", fixtures.display().to_string()),
    ]
  }
}

impl Drop for DashboardFiles {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.dir);
  }
}

/// The dashboard example's output: 1260 by 840 is a whole number of
/// logical pixels at every scale from 1 to 2 in quarters, and wide
/// enough for the dashboard at 2.
pub(super) const DASHBOARD_MODE: &str = "1260x840";

/// Part of Phase 16's exit check: the dashboard example, its battery,
/// CPU samples, player and pictures pinned and its icons from the
/// fixtures' theme, matches its goldens at all five scales.
#[test]
#[ignore = "needs headless Sway"]
fn the_dashboard_matches_its_goldens() {
  const TEST: &str = "the_dashboard_matches_its_goldens";
  run_as_child();
  let files = DashboardFiles::new();
  let env = files.env();
  let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (*k, v.as_str())).collect();
  for scale in ["1", "1.25", "1.5", "1.75", "2"] {
    let sway = Sway::start();
    sway.msg(&[
      "output",
      "HEADLESS-1",
      "mode",
      DASHBOARD_MODE,
      "scale",
      scale,
    ]);
    let shell = ExampleBar::spawn(&sway, this_as_shell(module_path!(), TEST), &env);
    shell.wait_for(FIRST_FRAME);
    // The first frame logged may be the wallpaper's; the dashboard's,
    // with its art blurred in a debug build, can come far later.
    let factor: f32 = scale.parse().expect("a scale");
    wait_for_shot(&sway, "HEADLESS-1", "the album art", |shot| {
      let [r, g, b] = rgb(shot, (70.0 * factor) as u32, (200.0 * factor) as u32);
      r.abs_diff(0xf3) <= 6 && g.abs_diff(0x8b) <= 6 && b.abs_diff(0xa8) <= 6
    });
    wait_for_decoded_pictures(&sway, scale);
    let shot = steady_shot(&sway, "HEADLESS-1");
    check_golden(&format!("dashboard@{scale}x"), &shot, shot.height);
  }
}

/// A config that names no icon theme gets GTK's, and one that names its
/// own keeps it over GTK's.
#[test]
#[ignore = "needs headless Sway"]
fn icon_path_sees_a_new_icon_theme_at_once() {
  const TEST: &str = "icon_path_sees_a_new_icon_theme_at_once";
  run_as_child();
  let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
  let env = [
    (CHILD, "icon path"),
    ("XDG_DATA_DIRS", fixtures.to_str().expect("UTF-8")),
  ];
  let sway = Sway::start();
  let shell = ExampleBar::spawn(&sway, this_as_shell(module_path!(), TEST), &env);
  shell.wait_for("set then found: true");
  shell.wait_for(&format!("bound to {FIXTURE_ICONS}: true"));
  shell.wait_for("bound to hicolor: false");
}

#[test]
#[ignore = "needs headless Sway"]
fn an_app_icon_and_a_notifications_window_follow_the_desktop_entries() {
  const TEST: &str = "an_app_icon_and_a_notifications_window_follow_the_desktop_entries";
  run_as_child();
  let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
  let fixtures = fixtures.to_str().expect("UTF-8");
  // The fixtures' entries only, not the user's.
  let env = [
    (CHILD, "app icon"),
    ("XDG_DATA_DIRS", fixtures),
    ("XDG_DATA_HOME", fixtures),
  ];
  let sway = Sway::start();
  let shell = ExampleBar::spawn(&sway, this_as_shell(module_path!(), TEST), &env);
  // The app id isn't in the theme, and the entries come a turn later.
  shell.wait_for("app icon: None");
  shell.wait_for(r#"app icon: Some(Name("computer-symbolic"))"#);
  shell.wait_for("notification window found: true");
}

#[test]
#[ignore = "needs headless Sway"]
fn a_config_without_an_icon_theme_gets_gtks_and_its_own_wins_over_it() {
  const TEST: &str = "a_config_without_an_icon_theme_gets_gtks_and_its_own_wins_over_it";
  run_as_child();
  let files = DashboardFiles::new();
  // With the user's fontconfig, as the goldens' fonts need.
  let config = files.dir.join("config");
  std::fs::create_dir_all(&config).expect("a config directory");
  if let Some(user) = user_config() {
    let _ = std::os::unix::fs::symlink(user.join("fontconfig"), config.join("fontconfig"));
  }
  let gtk_names = |theme: &str| {
    std::fs::create_dir_all(config.join("gtk-3.0")).expect("GTK's directory");
    let settings = format!("[Settings]\ngtk-icon-theme-name={theme}\n");
    std::fs::write(config.join("gtk-3.0/settings.ini"), settings).expect("GTK's settings");
  };
  let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
  let red_pixels = |shot: &Image| {
    let rows = shot.rgba[..shot.width as usize * 32 * 4].chunks(4);
    rows.filter(|pixel| pixel[0] > 200 && pixel[1] < 50).count()
  };
  for (theme, drawn) in [("hicolor", false), (FIXTURE_ICONS, true)] {
    gtk_names(theme);
    let env = [
      (CHILD, "themed icon"),
      ("XDG_DATA_DIRS", fixtures.to_str().expect("UTF-8")),
      ("XDG_CONFIG_HOME", config.to_str().expect("UTF-8")),
    ];
    let sway = Sway::start();
    let shell = ExampleBar::spawn(&sway, this_as_shell(module_path!(), TEST), &env);
    shell.wait_for(&format!("the theme has computer-symbolic: {drawn}"));
    shell.wait_for(FIRST_FRAME);
    let shot = steady_shot(&sway, "HEADLESS-1");
    assert_eq!(red_pixels(&shot) > 100, drawn, "GTK names {theme}");
  }

  // The dashboard names its own, which GTK's doesn't replace.
  gtk_names("hicolor");
  let mut env = files.env();
  env.push(("XDG_CONFIG_HOME", config.display().to_string()));
  let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (*k, v.as_str())).collect();
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", DASHBOARD_MODE, "scale", "1"]);
  let shell = ExampleBar::spawn(&sway, this_as_shell(module_path!(), TEST), &env);
  shell.wait_for(FIRST_FRAME);
  wait_for_shot(&sway, "HEADLESS-1", "the album art", |shot| {
    let [r, g, b] = rgb(shot, 70, 200);
    r.abs_diff(0xf3) <= 6 && g.abs_diff(0x8b) <= 6 && b.abs_diff(0xa8) <= 6
  });
  wait_for_decoded_pictures(&sway, "1");
  let shot = steady_shot(&sway, "HEADLESS-1");
  check_golden("dashboard@1x", &shot, shot.height);
}

/// Waits for the dashboard's wallpaper and the blurred art behind its
/// player, decoded off the loop, to match its golden at `scale`: past the
/// dashboard, in the output's pixels, and in the player's card.
pub(super) fn wait_for_decoded_pictures(sway: &Sway, scale: &str) {
  let golden =
    Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/golden/dashboard@{scale}x.png"));
  let Ok(bytes) = std::fs::read(&golden) else {
    return;
  };
  let golden = Image::decode(&bytes);
  let factor: f32 = scale.parse().expect("a scale");
  for at in [
    (1200, 780),
    ((520.0 * factor) as u32, (280.0 * factor) as u32),
  ] {
    let wanted = rgb(&golden, at.0, at.1);
    wait_for_shot(sway, "HEADLESS-1", "a decoded picture", |shot| {
      let shown = rgb(shot, at.0, at.1);
      shown.iter().zip(wanted).all(|(a, b)| a.abs_diff(b) <= 6)
    });
  }
}

#[test]
fn the_dashboard_reads_the_cpus_use_from_proc_stat() {
  let stat = "cpu  100 5 50 800 45 0 0 0 0 0\ncpu0 50 2 25 400 20 0 0 0 0 0\n";
  assert_eq!(dashboard::cpu_times(stat), Some((155, 1000)));
  // Guest time is already counted in user and nice time.
  let guests = "cpu  100 5 50 800 45 0 0 0 30 2\n";
  assert_eq!(dashboard::cpu_times(guests), Some((155, 1000)));
  assert_eq!(
    dashboard::usage((155, 1000), (205, 1100)),
    Some(0.5),
    "50 of 100 ticks busy"
  );
  assert_eq!(dashboard::usage((155, 1000), (155, 1000)), None, "no time");
  assert_eq!(dashboard::usage((155, 1000), (100, 900)), None, "went back");
  for bad in [
    "",
    "intr 1 2 3",
    "cpu  1 2 x 4",
    "cpu  1 2 3",
    "cpu0 1 2 3 4",
  ] {
    assert_eq!(dashboard::cpu_times(bad), None, "{bad:?}");
  }
  // This machine's parses.
  let real = std::fs::read_to_string("/proc/stat").expect("/proc/stat");
  assert!(dashboard::cpu_times(&real).is_some(), "{real}");
}

/// Whether a dashboard window is shown.
fn dashboard_shown(platform: &mut Platform) -> bool {
  platform
    .windows()
    .any(|(_, window)| window.surface().namespace == "dashboard")
}

/// Part of Phase 16's exit check: the dashboard samples the CPU once a
/// second, each sample a frame, only while it shows. Hidden, its window
/// and its sampling go, its nodes are freed and nothing wakes the loop;
/// shown again, it samples again.
#[test]
#[ignore = "needs headless Sway"]
fn the_dashboard_samples_the_cpu_only_while_it_shows() {
  let sway = Sway::start();
  let runtime = Runtime::current();
  let held: Rc<std::cell::Cell<Option<Signal<bool>>>> = Rc::default();
  let into = Rc::clone(&held);
  let mut shell = Shell::new(sway.connect(), move |cx| {
    let shown = cx.signal(false);
    let feeds = dashboard::Feeds {
      battery: cx.signal(None).read_only(),
      players: cx.signal(Vec::new()).read_only(),
      cpu: dashboard::cpu_usage,
    };
    dashboard::dashboard(cx, shown.read_only(), feeds);
    into.set(Some(shown));
  })
  .expect("the root closure runs");
  let shown = held.take().expect("the root closure ran");
  shell
    .dispatch(Some(Duration::from_millis(20)))
    .expect("the connection works");
  runtime.flush();
  let nodes = runtime.node_count();
  assert!(
    crabshell_ui::next_timer().is_none(),
    "hidden, nothing samples"
  );

  shown.set(true);
  run_until(&mut shell, "the dashboard", dashboard_shown);
  let due = crabshell_ui::next_timer().expect("the sampling is armed");
  assert!(due <= Instant::now() + Duration::from_secs(1));
  // Past its first frames: the samples come a second apart.
  settle(&mut shell);
  let before = shell.platform().stats();
  let started = Instant::now();
  let mut wakes = 0;
  while let Some(left) =
    (started + Duration::from_millis(3500)).checked_duration_since(Instant::now())
  {
    shell.dispatch(Some(left)).expect("the connection works");
    wakes += 1;
  }
  let frames = shell.platform().stats().commits - before.commits;
  assert!(
    (3..=4).contains(&frames),
    "{frames} frames in 3.5 s of sampling"
  );
  assert!(wakes <= 4 * 4, "{wakes} wakeups for {frames} samples");

  shown.set(false);
  run_until(&mut shell, "the dashboard to go", |platform| {
    !dashboard_shown(platform)
  });
  // The sync that turns its `shown` false answers after the surface goes.
  settle(&mut shell);
  runtime.flush();
  assert!(crabshell_ui::next_timer().is_none(), "the sampling stopped");
  assert_eq!(runtime.node_count(), nodes, "everything it made was freed");
  sleeps(&mut shell);

  shown.set(true);
  run_until(&mut shell, "the dashboard again", dashboard_shown);
  assert!(crabshell_ui::next_timer().is_some(), "sampling again");
}

/// This process's resident memory in MiB, from `/proc/self/status`.
fn own_rss_mib() -> f64 {
  let status = std::fs::read_to_string("/proc/self/status").expect("/proc/self/status");
  let kib: u64 = status
    .lines()
    .find_map(|line| line.strip_prefix("VmRSS:"))
    .and_then(|rest| rest.trim().strip_suffix("kB")?.trim().parse().ok())
    .expect("a VmRSS line");
  kib as f64 / 1024.0
}

/// Part of Phase 16's exit check, in this process: the dashboard's
/// wallpaper, filling a 1920x1080 output at scale 1, crossfades to a new
/// picture over a frame each refresh, holding both decoded pictures,
/// about 16 MB, only while it runs; then the old one is freed and the
/// loop sleeps. Run it in a release build for the frame time:
/// `env -u SWAYSOCK cargo test --release -p crabshell --test headless a_1080p -- --ignored --nocapture`.
///
/// It runs again as a child with the `GLIBC_TUNABLES` the supervisor
/// starts every shell with, so it checks what `crabshell run` gives a
/// real shell: glibc's mmap threshold pinned at 128 KiB. Left to move, the
/// threshold rises to the size of a large block once one is freed, so the
/// next picture is put on the heap, and a picture freed there leaves the
/// RSS at its high-water mark. Run with `GLIBC_TUNABLES` set to anything
/// else, it checks that process as it is.
#[test]
#[ignore = "needs headless Sway"]
fn a_1080p_wallpaper_crossfade_holds_both_pictures_only_while_it_runs() {
  if std::env::var_os("GLIBC_TUNABLES").is_none() {
    let status = this_as_shell(
      module_path!(),
      "a_1080p_wallpaper_crossfade_holds_both_pictures_only_while_it_runs",
    )
    // crabshell-cli's `supervise::TUNABLE`.
    .env(
      "GLIBC_TUNABLES",
      "glibc.malloc.mmap_threshold=131072:glibc.malloc.arena_max=2",
    )
    .status()
    .expect("the test runs again");
    assert!(status.success(), "the crossfade check failed: {status}");
    return;
  }
  let files = DashboardFiles::new();
  let (first, second) = (files.dir.join("first.png"), files.dir.join("second.png"));
  gradient_png(&first, [0x1e, 0x66, 0xf5], [0xfe, 0x64, 0x0b]);
  gradient_png(&second, [0xa6, 0xe3, 0xa1], [0x31, 0x32, 0x44]);
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", "1"]);
  let held: Rc<std::cell::Cell<Option<Signal<Option<PathBuf>>>>> = Rc::default();
  let into = Rc::clone(&held);
  let start = first.clone();
  let mut shell = Shell::new(sway.connect(), move |cx| {
    let wallpaper = cx.signal(Some(start.clone()));
    cx.per_output(move |cx, output| dashboard::wallpaper_window(cx, output, wallpaper.read_only()));
    into.set(Some(wallpaper));
  })
  .expect("the root closure runs");
  let wallpaper = held.take().expect("the root closure ran");
  run_until(&mut shell, "the wallpaper", |platform| {
    platform
      .windows()
      .any(|(_, window)| window.surface().namespace == "wallpaper")
  });
  settle(&mut shell);
  let resting = own_rss_mib();

  wallpaper.set(Some(second));
  let before = shell.platform().stats();
  // The first frame starts decoding the new picture and parks the crossfade
  // off the animation clock until decode finishes; `image.leaving` stays
  // `Some` across both the decode wait and the crossfade itself.
  let crossfading = |platform: &mut Platform| {
    platform.windows().any(|(_, window)| {
      window.surface().namespace == "wallpaper"
        && matches!(
          window
            .view()
            .root()
            .children()
            .next()
            .map(|node| node.content()),
          Some(crabshell_ui::Content::Image(image)) if image.leaving.is_some()
        )
    })
  };
  run_until(&mut shell, "the new picture's first frame", |platform| {
    platform.stats().commits > before.commits
  });
  assert!(crossfading(shell.platform()), "the crossfade runs");
  let fading = shell.platform().stats();
  let mut both = own_rss_mib();
  // A debug build on a busy machine takes seconds to decode the picture.
  let deadline = Instant::now() + Duration::from_secs(60);
  while crossfading(shell.platform()) || crabshell_ui::animating() {
    assert!(Instant::now() < deadline, "the crossfade never ended");
    shell
      .dispatch(Some(Duration::from_millis(20)))
      .expect("the connection works");
    both = both.max(own_rss_mib());
  }
  let after = shell.platform().stats();
  settle(&mut shell);
  let ended = own_rss_mib();
  let frames = after.commits - fading.commits;
  let ms = (after.drawing - fading.drawing).as_secs_f64() * 1000.0 / frames as f64;
  eprintln!(
    "a 1920x1080 crossfade at scale 1 drew {frames} frames in {ms:.2} ms each; RSS {resting:.1} MiB \
     resting, {both:.1} MiB at most while both pictures were held, {ended:.1} MiB once it ended"
  );
  // About 48 at 60 Hz in a release build; a debug build draws a few.
  assert!(frames >= 3, "{frames} frames for the crossfade");
  // A 1920x1080 picture decoded is 7.9 MiB.
  assert!(both >= resting + 6.0, "both pictures held: {both:.1} MiB");
  assert!(ended <= both - 6.0, "the old picture freed: {ended:.1} MiB");
  sleeps(&mut shell);
}

/// A shell started again by `run` counts its first frame from its first
/// start, which the first process leaves in `CRABSHELL_STARTED`, so the
/// logged time includes the restart. Here the variable says 2 s ago and
/// the tunable is set already, so nothing starts again.
#[test]
#[ignore = "needs headless Sway"]
fn a_restarted_shell_counts_its_first_frame_from_its_first_start() {
  let sway = Sway::start();
  ExampleBar::build("counter", false);
  let ago = std::time::SystemTime::now() - Duration::from_secs(2);
  let nanos = ago
    .duration_since(std::time::UNIX_EPOCH)
    .expect("after 1970")
    .as_nanos()
    .to_string();
  let counter = ExampleBar::start(
    &sway,
    "counter",
    false,
    &[
      ("CRABSHELL_STARTED", &nanos),
      (
        "GLIBC_TUNABLES",
        "glibc.malloc.mmap_threshold=131072:glibc.malloc.arena_max=2",
      ),
    ],
  );
  let ms = counter.first_frame_ms();
  assert!(
    (2000.0..4000.0).contains(&ms),
    "first frame {ms:.1} ms after the first start"
  );
}

/// A shell started without the supervisor, as the dashboard example
/// from a terminal, starts itself again with the `GLIBC_TUNABLES` the
/// supervisor gives a shell, so a wallpaper it replaces is given back:
/// before, the RSS kept the high-water mark of both pictures, 52 MiB
/// against 30.
#[test]
#[ignore = "needs headless Sway"]
fn a_shell_run_alone_starts_again_with_the_mmap_threshold_and_frees_a_replaced_wallpaper() {
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", "1"]);
  let files = DashboardFiles::new();
  let mut desktop = Desktop::new("tuned");
  let first = files.wallpaper_1080p().display().to_string();
  desktop.env.push(("WALLPAPER", first));
  let dashboard = desktop.run(&sway, "dashboard");
  dashboard.wait_for(FIRST_FRAME);
  let environ = std::fs::read(format!("/proc/{}/environ", dashboard.child.id()))
    .expect("the shell's environment");
  let tuned = environ.split(|&byte| byte == 0).any(|entry| {
    entry == b"GLIBC_TUNABLES=glibc.malloc.mmap_threshold=131072:glibc.malloc.arena_max=2"
  });
  assert!(
    tuned,
    "the shell started again with the supervisor's tunable"
  );
  let first_start = environ
    .split(|&byte| byte == 0)
    .any(|entry| entry.starts_with(b"CRABSHELL_STARTED="));
  assert!(first_start, "the first start's time carried over");
  ipc_call(&sway, "dashboard", "close");
  dashboard.wait_until_quiet();
  let resting = dashboard.rss_kib() as f64 / 1024.0;

  let second = files.dir.join("second.png");
  gradient_png(&second, [0xa6, 0xe3, 0xa1], [0x31, 0x32, 0x44]);
  ipc_call_with(&sway, "wallpaper", "set", &[&second.display().to_string()]);
  // The crossfade runs 800 ms after the new picture is decoded.
  std::thread::sleep(Duration::from_secs(2));
  dashboard.wait_until_quiet();
  let after = dashboard.rss_kib() as f64 / 1024.0;
  eprintln!("a 1080p wallpaper replaced: RSS {resting:.1} MiB before, {after:.1} MiB after");
  // A 1920x1080 picture decoded is 7.9 MiB.
  assert!(
    after < resting + 4.0,
    "the old picture given back: {after:.1} MiB"
  );
}

thread_local! {
  /// How many times [`counted_cpu`] started the CPU's samples.
  static CPU_STARTS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// [`pinned_cpu`], counting each start in [`CPU_STARTS`].
fn counted_cpu(cx: &Cx) -> ReadSignal<Vec<f32>> {
  CPU_STARTS.with(|starts| starts.set(starts.get() + 1));
  pinned_cpu(cx)
}

/// `dashboard open` on a dashboard already open sets `shown` to the value
/// it has: nothing is built again, so its windows stay and its CPU
/// history goes on.
#[test]
#[ignore = "needs headless Sway"]
fn opening_an_open_dashboard_keeps_its_windows_and_cpu_history() {
  let sway = Sway::start();
  let held: Rc<std::cell::Cell<Option<Signal<bool>>>> = Rc::default();
  let into = Rc::clone(&held);
  let mut shell = Shell::new(sway.connect(), move |cx| {
    let shown = cx.signal(true);
    let feeds = dashboard::Feeds {
      battery: cx.signal(None).read_only(),
      players: cx.signal(Vec::new()).read_only(),
      cpu: counted_cpu,
    };
    dashboard::dashboard(cx, shown.read_only(), feeds);
    into.set(Some(shown));
  })
  .expect("the root closure runs");
  let shown = held.take().expect("the root closure ran");
  run_until(&mut shell, "the dashboard", dashboard_shown);
  settle(&mut shell);
  let window = window_named(shell.platform(), "dashboard");
  assert_eq!(CPU_STARTS.with(std::cell::Cell::get), 1);

  shown.set(true);
  settle(&mut shell);
  assert_eq!(
    window_named(shell.platform(), "dashboard"),
    window,
    "the same window"
  );
  assert_eq!(
    CPU_STARTS.with(std::cell::Cell::get),
    1,
    "the same CPU history"
  );
}

#[test]
fn the_dashboards_wallpaper_takes_absolute_paths_only() {
  let args = |args: &[&str]| args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
  assert_eq!(
    dashboard::wallpaper_path(&args(&["/home/me/hills.jpg"])),
    Ok(PathBuf::from("/home/me/hills.jpg"))
  );
  let refused = Err(String::from("set takes an absolute path"));
  for bad in [&[][..], &[""], &["hills.jpg"], &["./hills.jpg"]] {
    assert_eq!(dashboard::wallpaper_path(&args(bad)), refused, "{bad:?}");
  }
}

/// When the notes example's clock is stopped in its tests, as its
/// `NOTES_NOW` takes it.
pub(super) const NOTES_NOW: &str = "2026-11-17T11:11:11";

/// The notifications the notes example's tests send, oldest first, as
/// summary and markup body: one too long for a card's three lines, one
/// with the other tags, and one with a link.
const NOTES_SENT: [(&str, &str); 3] = [
  (
    "Disk almost full",
    "Only <b>2 GB</b> left on <i>/home</i>. This body runs on well past the \
     three lines a card shows, so the last line it shows ends in an ellipsis, \
     and the rest of it waits for the app that sent it.",
  ),
  (
    "Meeting moved",
    "Design review is now at <i>3 pm</i> in room 4. <u>Bring the notes.</u>",
  ),
  (
    "Build finished",
    "<b>crabshell</b> passed 1,204 tests &amp; failed none. See \
     <a href=\"https://example.org/log\">the log</a>.",
  ),
];

/// Where the link in [`NOTES_SENT`] goes.
const NOTES_LINK: &str = "https://example.org/log";

/// `at` as the notes example's clock shows it.
fn notes_time(at: &str) -> crabshell::jiff::Zoned {
  let at: crabshell::jiff::civil::DateTime = at.parse().expect("a date and time");
  at.to_zoned(crabshell::jiff::tz::TimeZone::UTC)
    .expect("in range")
}

/// [`NOTES_SENT`] as the server keeps them with body markup on, ids from 1.
fn notes_notifications() -> Vec<Notification> {
  NOTES_SENT
    .iter()
    .zip(1..)
    .map(|((summary, body), id)| Notification {
      app_name: String::from("exit-check"),
      body: (*body).to_owned(),
      ..notification(id, summary)
    })
    .collect()
}

/// Sends [`NOTES_SENT`] on the bus at `address`, once something serves
/// notifications there.
fn notify_notes(address: &str) {
  let deadline = Instant::now() + TIMEOUT;
  let served = || {
    let output = Command::new("gdbus")
      .args(["call", "--address", address])
      .args(["--dest", "org.freedesktop.DBus"])
      .args(["--object-path", "/org/freedesktop/DBus"])
      .args(["--method", "org.freedesktop.DBus.NameHasOwner"])
      .arg("org.freedesktop.Notifications")
      .output()
      .expect("gdbus runs");
    String::from_utf8_lossy(&output.stdout).contains("true")
  };
  while !served() {
    assert!(Instant::now() < deadline, "nothing serves notifications");
    std::thread::sleep(Duration::from_millis(50));
  }
  for (summary, body) in NOTES_SENT {
    notify_on(address, summary, body, 0);
  }
}

/// Where the notes panel is in an output's logical pixels: 8 in from the
/// top right of an output `layout` wide.
fn notes_origin(layout: (u32, u32)) -> (f32, f32) {
  ((layout.0 - 8 - notes::WIDTH) as f32, 8.0)
}

/// The notes panel's link in [`NOTES_SENT`]: the middle of its glyphs in
/// the window, and its text's widget path.
fn notes_link(platform: &Platform) -> ((f32, f32), String) {
  let id = window_named(platform, "notes");
  let (_, window) = platform
    .windows()
    .find(|(held, _)| *held == id)
    .expect("the panel is held");
  let body = parse_markup(NOTES_SENT[2].1);
  // A glyph's metadata is its span's index plus one.
  let link = 1
    + body
      .iter()
      .position(|span| span.link.is_some())
      .expect("a link");
  fn find(node: NodeView<'_>, link: usize) -> Option<((f32, f32), String)> {
    if let Content::Text(text) = node.content() {
      for run in text.runs() {
        let glyphs: Vec<_> = run.glyphs.iter().filter(|g| g.metadata == link).collect();
        if let (Some(first), Some(last)) = (glyphs.first(), glyphs.last())
          && run.text.contains("the log")
        {
          let origin = text.origin();
          let x = origin.x + (first.x + last.x + last.w) / 2.0;
          let y = origin.y + run.line_top + run.line_height / 2.0;
          return Some(((x, y), node.path().to_owned()));
        }
      }
    }
    node.children().find_map(|child| find(child, link))
  }
  find(window.view().root(), link).expect("the link is laid out")
}

/// The middle of the notes panel's note area, in the window.
fn notes_area(platform: &Platform) -> (f32, f32) {
  let id = window_named(platform, "notes");
  let (_, window) = platform
    .windows()
    .find(|(held, _)| *held == id)
    .expect("the panel is held");
  fn find(node: NodeView<'_>) -> Option<Rect> {
    match node.content() {
      Content::Input(_) => Some(node.rect()),
      _ => node.children().find_map(find),
    }
  }
  let area = find(window.view().root()).expect("the note area");
  (area.x + area.width / 2.0, area.y + area.height / 2.0)
}

/// The notes panel for [`notes_notifications`] at `scale`, built in this
/// process with plain signals, as the example lays it out: where its
/// link is on an output `layout` big, and its path. Nothing is clicked,
/// so the desktop's session bus is never asked for notifications.
fn notes_link_on_screen(sway: &Sway, layout: (u32, u32)) -> ((u32, u32), String) {
  let mut shell = Shell::new(sway.connect(), |cx| {
    let feeds = notes::Feeds {
      now: cx.signal(notes_time(NOTES_NOW)).read_only(),
      notifications: cx.signal(notes_notifications()).read_only(),
      open: |_, _| {},
    };
    cx.per_output(move |cx, output| notes::panel(cx, output, feeds));
  })
  .expect("the root closure runs");
  run_until(&mut shell, "the panel's first frame", |platform| {
    shown_on(platform, "HEADLESS-1").is_some()
  });
  settle(&mut shell);
  let ((x, y), path) = notes_link(shell.platform());
  let (left, top) = notes_origin(layout);
  (((left + x) as u32, (top + y) as u32), path)
}

/// The notes example's clock in proportional digits, at its size.
const PROPORTIONAL_CLOCK: Style = Style::new().font(
  Font::new("sans-serif", 36.0)
    .weight(300)
    .features(&PROPORTIONAL_DIGITS),
);
const PROPORTIONAL_DIGITS: [FontFeature; 1] = [FontFeature::new(*b"pnum", 1)];

/// Part of Phase 17's exit check, in this process with plain signals for
/// the services: the notes example's clock, in tabular digits, is as wide
/// at 00:00:00 as at 11:11:11, as its `geometry` says, while one in
/// proportional digits beside it changes width; its note takes
/// typed keys and an input method's text into its persisted signal; and
/// then the loop sleeps.
#[test]
#[ignore = "needs headless Sway"]
fn the_notes_clock_holds_its_width_and_its_note_takes_keys_and_input_method_text() {
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", CONTROL_MODE, "scale", "1"]);
  let mut pointer = VirtualPointer::new(&sway);
  let mut keyboard = VirtualKeyboard::new(&sway);
  let mut method = InputMethod::new(&sway);
  let knobs = Cell::new(None);
  let mut shell = Shell::new(sway.connect(), |cx| {
    let now = cx.signal(notes_time(NOTES_NOW));
    let clock = cx.signal(Rect::default());
    let proportional = cx.signal(Rect::default());
    let note = cx.session_state(notes::NOTE_KEY, String::new());
    knobs.set(Some((now, clock, proportional, note)));
    let feeds = notes::Feeds {
      now: now.read_only(),
      notifications: cx.signal(notes_notifications()).read_only(),
      open: |_, _| {},
    };
    cx.per_output(move |cx, output| {
      let probe = PanelWindow::new(output)
        .anchors(Edge::Top | Edge::Left)
        .width(400)
        .height(60)
        .namespace("clock")
        .child(
          Row::new()
            .gap(8)
            .child(notes::clock(now.read_only()).geometry(clock))
            .child(
              notes::clock(now.read_only())
                .style(PROPORTIONAL_CLOCK)
                .geometry(proportional),
            ),
        );
      vec![notes::panel(cx, output, feeds), probe]
    });
  })
  .expect("the root closure runs");
  let (now, clock, proportional, note) = knobs.get().expect("the root closure ran");
  run_until(&mut shell, "both windows' first frames", |platform| {
    let shown = platform.windows().filter(|(id, _)| {
      platform
        .window_info(*id)
        .is_some_and(|info| info.commits > 0)
    });
    shown.count() == 2
  });
  settle(&mut shell);
  let clock_text = |platform: &Platform| {
    let id = window_named(platform, "clock");
    in_row(platform, id, 0, |text| {
      let Content::Text(text) = text.content() else {
        panic!("the clock is text");
      };
      text.runs().map(|run| run.text).collect::<String>()
    })
  };
  assert_eq!(clock_text(shell.platform()), "11:11:11");
  let ones = (clock.get_untracked(), proportional.get_untracked());
  assert!(ones.0.width > 0.0, "laid out: {ones:?}");
  now.set(notes_time("2026-11-17T00:00:00"));
  settle(&mut shell);
  assert_eq!(clock_text(shell.platform()), "00:00:00");
  let zeros = (clock.get_untracked(), proportional.get_untracked());
  // Noto Sans, the goldens' sans-serif, has tabular figures anyway, so the
  // example's feature matters for fonts like Inter. The proportional clock
  // shows this probe sees digits change width.
  assert_ne!(ones.1.width, zeros.1.width, "proportional digits");
  assert_eq!(ones.0.width, zeros.0.width, "11:11:11, then 00:00:00");

  // A click in the note gives the panel the keyboard and the area the focus.
  let (x, y) = notes_area(shell.platform());
  let (left, top) = notes_origin(CONTROL_LAYOUT);
  pointer.move_to((left + x) as u32, (top + y) as u32, CONTROL_LAYOUT);
  pointer.click();
  run_until(&mut shell, "the input method to activate", |_| {
    method.poll();
    method.active()
  });
  // Tab types a tab in the note rather than moving the focus.
  for key in [keys::H, keys::ENTER, keys::I, keys::TAB] {
    keyboard.tap(key);
  }
  run_until(&mut shell, "two typed lines and a tab", |_| {
    note.get_untracked() == "h\ni\t"
  });
  // Sway ignores a commit whose serial isn't the latest `done`, so wait
  // until the input method has heard the typed text.
  run_until(&mut shell, "the input method to hear it", |_| {
    method.poll();
    method.surrounding() == "h\ni\t"
  });
  method.commit("你");
  run_until(&mut shell, "the committed text", |_| {
    note.get_untracked() == "h\ni\t你"
  });
  run_until(&mut shell, "the surrounding text", |_| {
    method.poll();
    method.surrounding() == "h\ni\t你"
  });
  // One event comes after the input method's last change, and then the
  // loop sleeps.
  settle(&mut shell);
  shell
    .dispatch(Some(Duration::from_secs(1)))
    .expect("the connection works");
  sleeps(&mut shell);
}

/// A fake `xdg-open` in its own directory, which writes the URL it is
/// given to `opened` beside it, for a `PATH` that finds it first.
struct FakeOpener {
  dir: PathBuf,
}

impl FakeOpener {
  fn new() -> FakeOpener {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir =
      Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("opener-{}-{seq}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("the opener's directory");
    let script = dir.join("xdg-open");
    let body = "#!/bin/sh\nprintf '%s' \"$1\" > \"$(dirname \"$0\")/opened.part\"\n\
                mv \"$(dirname \"$0\")/opened.part\" \"$(dirname \"$0\")/opened\"\n";
    write_script(&script, body);
    FakeOpener { dir }
  }

  /// This directory, then this process's `PATH`.
  fn path(&self) -> String {
    let rest = std::env::var("PATH").unwrap_or_default();
    format!("{}:{rest}", self.dir.display())
  }

  /// The URL it was run with, once it has been.
  fn opened(&self) -> String {
    let deadline = Instant::now() + TIMEOUT;
    loop {
      if let Ok(url) = std::fs::read_to_string(self.dir.join("opened")) {
        return url;
      }
      assert!(Instant::now() < deadline, "xdg-open never ran");
      std::thread::sleep(Duration::from_millis(50));
    }
  }
}

impl Drop for FakeOpener {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.dir);
  }
}

/// Phase 17's exit check: the notes example, on a private session bus
/// with its clock stopped at 11:11:11 and three notifications sent with
/// markup, matches its goldens at all five scales; a click on the link in
/// a body runs `xdg-open` with its URL, a fake one first on a private
/// `PATH`; and then the shell wakes nothing for a minute.
#[test]
#[ignore = "needs headless Sway"]
fn the_notes_example_shows_markup_opens_a_link_and_sleeps() {
  let bus = PrivateBus::start();
  let opener = FakeOpener::new();
  let path = opener.path();
  let env = [
    ("DBUS_SESSION_BUS_ADDRESS", bus.address.as_str()),
    ("NOTES_NOW", NOTES_NOW),
    ("PATH", path.as_str()),
  ];
  for scale in ["1", "1.25", "1.5", "1.75", "2"] {
    let sway = Sway::start();
    sway.msg(&["output", "HEADLESS-1", "mode", CONTROL_MODE, "scale", scale]);
    let shell = ExampleBar::start(&sway, "notes", true, &env);
    shell.wait_for(FIRST_FRAME);
    notify_notes(&bus.address);
    let shot = steady_shot(&sway, "HEADLESS-1");
    check_golden(&format!("notes@{scale}x"), &shot, shot.height);
  }

  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", CONTROL_MODE, "scale", "1"]);
  let ((x, y), _) = notes_link_on_screen(&sway, CONTROL_LAYOUT);
  let mut pointer = VirtualPointer::new(&sway);
  let shell = ExampleBar::start(&sway, "notes", true, &env);
  shell.wait_for(FIRST_FRAME);
  notify_notes(&bus.address);
  steady_shot(&sway, "HEADLESS-1");
  pointer.move_to(x, y, CONTROL_LAYOUT);
  pointer.click();
  assert_eq!(opener.opened(), NOTES_LINK);

  // Asleep: no wakeups for ten seconds.
  shell.wait_until_quiet();
  let wakeups = shell.wakeups_for(Duration::from_secs(10));
  assert!(wakeups.is_empty(), "woke while idle: {wakeups:?}");
}

/// Part of Phase 17's exit check: a link handler in the notes panel that
/// panics is logged with its widget path, and the shell runs on, its
/// server still taking notifications.
#[test]
#[ignore = "needs headless Sway"]
fn a_panicking_link_in_the_notes_panel_is_logged_with_its_path_and_the_shell_runs_on() {
  run_as_child();
  let bus = PrivateBus::start();
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", CONTROL_MODE, "scale", "1"]);
  let ((x, y), path) = notes_link_on_screen(&sway, CONTROL_LAYOUT);
  let mut pointer = VirtualPointer::new(&sway);
  let mut shell = ExampleBar::spawn(
    &sway,
    this_as_shell(
      module_path!(),
      "a_panicking_link_in_the_notes_panel_is_logged_with_its_path_and_the_shell_runs_on",
    ),
    &[
      (CHILD, "notes"),
      ("DBUS_SESSION_BUS_ADDRESS", &bus.address),
      ("NOTES_NOW", NOTES_NOW),
    ],
  );
  shell.wait_for(FIRST_FRAME);
  notify_notes(&bus.address);
  steady_shot(&sway, "HEADLESS-1");
  pointer.move_to(x, y, CONTROL_LAYOUT);
  pointer.click();
  let line = shell.wait_for("on_link panicked");
  // A keyed child's index in a path is its place when it was built, and
  // here the cards came one at a time, the link's last.
  let (card, text) = path
    .split_once("/Button[0]/")
    .expect("the link is in the first card");
  let expected = format!("handler {card}/Button[2]/{text}.on_link panicked and is disabled");
  assert!(line.contains(&expected), "{line:?} names {expected:?}");
  notify_on(&bus.address, "After", "the panic", 0);
  assert!(
    shell
      .child
      .try_wait()
      .expect("the shell's status")
      .is_none(),
    "the shell runs on"
  );
}
