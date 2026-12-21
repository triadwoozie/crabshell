use super::*;

#[test]
#[ignore = "needs headless Sway; measures only with CRABSHELL_MEASURE set"]
fn measure_the_counter_bar() {
  run_as_child();
  let Some(mode) = std::env::var_os("CRABSHELL_MEASURE") else {
    eprintln!(
      "not measuring: set CRABSHELL_MEASURE=1 for counter and bar (~2 min), \
       or CRABSHELL_MEASURE=all for every example"
    );
    return;
  };
  let all = mode == "all";
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", "1"]);
  let counter = ExampleBar::start(&sway, "counter", true, &[]);
  let counter_measured = measure(&counter);
  let mut report = format!("counter example, {counter_measured}\n");
  drop(counter);
  // Then the v0.1 bar, on workspace 1, then switching between 1 and 2. Its
  // tray runs the watcher on a private session bus.
  let server = PrivateServer::start("measure");
  let bus = PrivateBus::start();
  let bar = ExampleBar::start(
    &sway,
    "bar",
    true,
    &[
      ("PULSE_SERVER", &server.address()),
      ("DBUS_SESSION_BUS_ADDRESS", &bus.address),
    ],
  );
  bar.wait_until_connected(&server);
  let bar_measured = measure(&bar);
  let times = switch_workspaces(&sway, &bar, 10);
  let switch_median = median(&times);
  let slowest = times.iter().copied().fold(0.0, f64::max);
  report += &format!(
    "bar example with audio on a private pipewire-pulse and the tray on a private bus, \
         {bar_measured}; workspace switch to \
         screen: median {switch_median:.1} ms, slowest {slowest:.1} ms over {} switches, each {times:.1?} ms\n",
    times.len()
  );
  drop(bar);
  drop(server);
  if all {
    // Then the same bar in a font bundled with `add_font`, run as this test
    // binary, so as a release build only under `cargo test --release`.
    let bundled = ExampleBar::spawn(
      &sway,
      this_as_shell(module_path!(), "measure_the_counter_bar"),
      &[(CHILD, "bundled counter")],
    );
    let build = if cfg!(debug_assertions) {
      "a DEBUG test binary"
    } else {
      "the release test binary"
    };
    report += &format!(
      "counter bar in DejaVu Sans bundled with add_font, run from {build}, {}\n",
      measure_without_idle(&bundled)
    );
    drop(bundled);
    // Then the counter bar following PipeWire's graph over the native
    // protocol, against one following the default sink through libpulse,
    // on one private server, run as this test binary as above.
    let server = PrivateServer::start("measure-graph");
    let socket = server.pipewire_socket();
    let runtime = socket.parent().expect("the runtime directory");
    let runtime = runtime.display().to_string();
    for (child, connected, what) in [
      (
        "pipewire counter",
        "the graph has",
        "following PipeWire's graph natively",
      ),
      (
        "audio counter",
        "the default sink is",
        "following the default sink through libpulse",
      ),
    ] {
      let env = [
        (CHILD, child),
        ("PIPEWIRE_RUNTIME_DIR", runtime.as_str()),
        ("PULSE_SERVER", &server.address()),
      ];
      let bar = ExampleBar::spawn(
        &sway,
        this_as_shell(module_path!(), "measure_the_counter_bar"),
        &env,
      );
      // Its service may connect before the first frame or after it.
      let (mut first_frame_ms, mut seen) = (None, false);
      while first_frame_ms.is_none() || !seen {
        let line = bar.wait_for("");
        seen |= line.contains(connected);
        if line.contains(FIRST_FRAME) {
          first_frame_ms = Some(ms_after(&line, FIRST_FRAME));
        }
      }
      std::thread::sleep(Duration::from_secs(60));
      let rss = bar.rss_kib();
      report += &format!(
        "counter bar {what}, run from {build}, one 1920x1080 headless output at scale 1: \
         first frame {:.1} ms after run(), RSS {rss} KiB ({:.1} MiB) after 60 s\n",
        first_frame_ms.expect("seen above"),
        rss as f64 / 1024.0
      );
    }
    drop(server);
    // Then Phase 17's notes example on the same bus. Its clock shows
    // seconds, so it never rests a whole second; stopped, it shows what else
    // wakes it.
    let notes = ExampleBar::start(
      &sway,
      "notes",
      true,
      &[
        ("DBUS_SESSION_BUS_ADDRESS", &bus.address),
        ("NOTES_NOW", NOTES_NOW),
      ],
    );
    report += &format!(
      "notes example with its clock stopped and notifications on a private bus, {}\n",
      measure(&notes)
    );
    drop(notes);
    // Then Phase 9's desktop example, with every service it uses running
    // on private buses with no daemons.
    let desktop = Desktop::new("measure-desktop");
    let started = desktop.start(&sway);
    report += &format!(
      "desktop example with every Phase 9 service started, {}\n",
      measure(&started)
    );
    drop(started);
    // Then Phase 10's overview, opened over IPC at once, listing its
    // applications and another program's window, with the wallpaper's
    // colors and `uname`. Its first frame is the opened overview's.
    let overview = Overview::new();
    let _window = AppWindow::new(&sway, "org.example.notes", "notes");
    let opened = overview.start(&sway);
    ipc_call(&sway, "overview", "open");
    report += &format!("overview example opened over IPC, {}\n", measure(&opened));
    drop(opened);
    // Then Phase 11's lock screen, locked over IPC at once. Nobody types, so
    // PAM never runs. Its first frame is the lock surface's.
    let lock = ExampleBar::start(&sway, "lock", true, &[]);
    ipc_call(&sway, "lock", "on");
    report += &format!("lock example locked over IPC, {}\n", measure(&lock));
    drop(lock);
    // Then Phase 15's control center, on a private audio server and session
    // bus, with today's date and its midnight timer, as a user runs it.
    let desktop = Desktop::new("measure-control");
    let control = desktop.run(&sway, "control");
    report += &format!(
      "control example with audio on a private pipewire-pulse and notifications on a private bus, {}\n",
      measure(&control)
    );
    drop(control);
    // Then Phase 16's dashboard over a 1920x1080 wallpaper, on private buses
    // with no UPower and no player. It samples the CPU each second while it
    // shows, so it is hidden over IPC to be idle.
    let mut desktop = Desktop::new("measure-dashboard");
    let files = DashboardFiles::new();
    desktop
      .env
      .push(("WALLPAPER", files.wallpaper_1080p().display().to_string()));
    let dashboard = desktop.run(&sway, "dashboard");
    // Shown, it never rests, so its wakeups are counted from the first frame.
    let first_frame_ms = dashboard.first_frame_ms();
    let shown: u64 = dashboard
      .wakeups_for(Duration::from_secs(60))
      .iter()
      .map(|(_, switches)| switches)
      .sum();
    report += &format!(
      "dashboard example over a 1920x1080 wallpaper, release build, one 1920x1080 headless \
       output at scale 1: first frame {first_frame_ms:.1} ms after run(); shown and sampling \
       the CPU, RSS {:.1} MiB after 60 s and {shown} context switches in them",
      dashboard.rss_kib() as f64 / 1024.0
    );
    ipc_call(&sway, "dashboard", "close");
    dashboard.wait_until_quiet();
    let wakeups = dashboard.wakeups_for(Duration::from_secs(60));
    let idle: u64 = wakeups.iter().map(|(_, switches)| switches).sum();
    report += &format!(
      "; then hidden over IPC: RSS {:.1} MiB, {idle} context switches in 60 idle s\n",
      dashboard.rss_kib() as f64 / 1024.0
    );
    drop(dashboard);
    // Then Phase 18's system bar, with workspaces from a fake niri and the
    // weather from a local server. It samples its stats every 2 s, so its
    // wakeups are counted from the first frame.
    let niri = FakeNiri::start(&sway);
    let server = LocalServer::start(vec![("/weather", WEATHER.as_bytes().to_vec())]);
    let folder = wallpaper_folder(&sway);
    let env = system_env(&niri, &server, &folder, "");
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let system = ExampleBar::start(&sway, "system", true, &env);
    let first_frame_ms = system.first_frame_ms();
    let woke: u64 = system
      .wakeups_for(Duration::from_secs(60))
      .iter()
      .map(|(_, switches)| switches)
      .sum();
    report += &format!(
      "system example with a fake niri and the weather from a local server, release build, one \
       1920x1080 headless output at scale 1: first frame {first_frame_ms:.1} ms after run(); \
       sampling its stats every 2 s, RSS {:.1} MiB after 60 s and {woke} context switches in them\n",
      system.rss_kib() as f64 / 1024.0
    );
  }
  eprint!("{report}");
  let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("headless");
  std::fs::create_dir_all(&dir).expect("create the output directory");
  std::fs::write(dir.join("measurements.txt"), report).expect("write the measurements");

  let violations = budget_violations(&counter_measured, &bar_measured, slowest);
  assert!(
    violations.is_empty(),
    "measurement budget exceeded:\n{}",
    violations.join("\n")
  );
}

/// Documented v0.1 budgets (AGENTS.md Rules 1 & 2, docs/design.md).
const MAX_IDLE_RSS_KIB: u64 = 30_000_000 / 1024;
const MAX_FIRST_FRAME_MS: f64 = 100.0;
const MAX_SWITCH_MS: f64 = 16.0;

struct Measured {
  first_frame_ms: f64,
  rss_kib: u64,
  quiet: u64,
  idle: u64,
  seen: Vec<f64>,
}

impl std::fmt::Display for Measured {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(
      f,
      "release build, one 1920x1080 headless output at scale 1: \
       first frame {:.1} ms after run(), RSS {} KiB ({:.1} MiB) after 60 s, \
       {} context switches by the time it was quiet, {} more while idle, \
       seen at {:.2?} s past the minute",
      self.first_frame_ms,
      self.rss_kib,
      self.rss_kib as f64 / 1024.0,
      self.quiet,
      self.idle,
      self.seen,
    )
  }
}

/// Returns every v0.1 budget violation for `counter` and `bar`.
/// `bar`'s idle wakeups follow `an_idle_bar_wakes_only_on_the_minute`: only
/// near the minute boundary (`< 1.0` s or `> 59.9` s past the minute).
fn budget_violations(counter: &Measured, bar: &Measured, switch_slowest_ms: f64) -> Vec<String> {
  let mut violations = Vec::new();
  for (name, m) in [("counter", counter), ("bar", bar)] {
    if m.rss_kib > MAX_IDLE_RSS_KIB {
      violations.push(format!(
        "{name} idle RSS {} KiB ({:.1} MiB) exceeds {} KiB (30 MB)",
        m.rss_kib,
        m.rss_kib as f64 / 1024.0,
        MAX_IDLE_RSS_KIB,
      ));
    }
    if m.first_frame_ms.is_nan() || m.first_frame_ms > MAX_FIRST_FRAME_MS {
      violations.push(format!(
        "{name} first frame {:.1} ms exceeds {MAX_FIRST_FRAME_MS:.1} ms",
        m.first_frame_ms,
      ));
    }
  }
  if counter.idle != 0 {
    violations.push(format!(
      "counter had {} idle context switches (expected 0), seen at {:.2?} s past the minute",
      counter.idle, counter.seen,
    ));
  }
  let stray: Vec<f64> = bar
    .seen
    .iter()
    .copied()
    .filter(|&past| !(past < 1.0 || past > 59.9))
    .collect();
  if !stray.is_empty() {
    violations.push(format!(
      "bar woke away from the minute boundary at {stray:.2?} s (all wakeups: {:.2?})",
      bar.seen,
    ));
  }
  if switch_slowest_ms.is_nan() || switch_slowest_ms > MAX_SWITCH_MS {
    violations.push(format!(
      "bar slowest workspace switch {switch_slowest_ms:.1} ms exceeds {MAX_SWITCH_MS:.1} ms",
    ));
  }
  violations
}

/// A release example's numbers on one 1920x1080 output: its first frame,
/// its RSS 60 s after it, and its wakeups while idle until then.
fn measure(bar: &ExampleBar) -> Measured {
  let first_frame_ms = bar.first_frame_ms();
  let started = Instant::now();
  bar.wait_until_quiet();
  let quiet = bar.context_switches();
  let wakeups = bar.wakeups_for(Duration::from_secs(60).saturating_sub(started.elapsed()));
  let idle: u64 = wakeups.iter().map(|(_, switches)| switches).sum();
  let seen: Vec<f64> = wakeups.iter().map(|(past, _)| *past).collect();
  let rss_kib = bar.rss_kib();
  Measured {
    first_frame_ms,
    rss_kib,
    quiet,
    idle,
    seen,
  }
}

/// [`measure`] without the idle wakeups, for a shell run as this test
/// binary: libtest wakes it at 60 s to say the test is still running.
fn measure_without_idle(bar: &ExampleBar) -> String {
  let first_frame_ms = bar.first_frame_ms();
  std::thread::sleep(Duration::from_secs(60));
  let rss = bar.rss_kib();
  format!(
    "one 1920x1080 headless output at scale 1: \
         first frame {first_frame_ms:.1} ms after run(), RSS {rss} KiB ({:.1} MiB) after 60 s, \
         idle not counted, since the test harness wakes it",
    rss as f64 / 1024.0
  )
}

/// What the shell logs once a workspace switch is on screen, before its
/// time.
const SWITCHED: &str = "workspace switch on screen in ";

/// Switches the private Sway between workspaces 2 and 1 `n` times, a
/// quarter second apart so the bar is idle each time, and returns each
/// switch's time to the screen from `bar`'s log, in ms. Each switch must
/// be logged exactly once.
pub(super) fn switch_workspaces(sway: &Sway, bar: &ExampleBar, n: usize) -> Vec<f64> {
  let mut times = Vec::new();
  for i in 0..=n {
    std::thread::sleep(Duration::from_millis(250));
    let extra = bar.drain();
    assert!(
      !extra.iter().any(|line| line.contains(SWITCHED)),
      "a switch was logged twice: {extra:?}"
    );
    if i < n {
      sway.msg(&["workspace", if i % 2 == 0 { "2" } else { "1" }]);
      times.push(ms_after(&bar.wait_for(SWITCHED), SWITCHED));
    }
  }
  times
}

/// The middle of `times`, or the upper of the two middle ones.
pub(super) fn median(times: &[f64]) -> f64 {
  let mut sorted = times.to_vec();
  sorted.sort_by(f64::total_cmp);
  sorted[sorted.len() / 2]
}

/// What `run` logs once the first frame is committed, before its time.
pub(super) const FIRST_FRAME: &str = "first frame committed ";

/// The number of ms in `line` right after `prefix`, as in `... 4.2 ms`.
pub(super) fn ms_after(line: &str, prefix: &str) -> f64 {
  line
    .split(prefix)
    .nth(1)
    .and_then(|rest| rest.split(" ms").next())
    .and_then(|ms| ms.parse().ok())
    .unwrap_or_else(|| panic!("no time after {prefix:?} in {line:?}"))
}

#[test]
fn measured_display_keeps_report_format() {
  let sample = Measured {
    first_frame_ms: 12.9,
    rss_kib: 21094,
    quiet: 42,
    idle: 2,
    seen: vec![0.04],
  };
  assert_eq!(
    sample.to_string(),
    "release build, one 1920x1080 headless output at scale 1: \
     first frame 12.9 ms after run(), RSS 21094 KiB (20.6 MiB) after 60 s, \
     42 context switches by the time it was quiet, 2 more while idle, \
     seen at [0.04] s past the minute"
  );
}

#[test]
fn budget_violations_catches_each_exceeded_limit() {
  let ok_counter = || Measured {
    first_frame_ms: 100.0,
    rss_kib: MAX_IDLE_RSS_KIB,
    quiet: 30,
    idle: 0,
    seen: Vec::new(),
  };
  let ok_bar = || Measured {
    first_frame_ms: 100.0,
    rss_kib: MAX_IDLE_RSS_KIB,
    quiet: 60,
    idle: 2,
    seen: vec![59.95, 0.05],
  };
  assert!(budget_violations(&ok_counter(), &ok_bar(), 16.0).is_empty());

  let mut bad = ok_counter();
  bad.rss_kib = MAX_IDLE_RSS_KIB + 1;
  assert_eq!(budget_violations(&bad, &ok_bar(), 16.0).len(), 1);

  let mut bad = ok_counter();
  bad.first_frame_ms = 100.1;
  assert_eq!(budget_violations(&bad, &ok_bar(), 16.0).len(), 1);

  let mut bad = ok_counter();
  bad.idle = 1;
  bad.seen = vec![12.34];
  assert_eq!(budget_violations(&bad, &ok_bar(), 16.0).len(), 1);

  let mut bad = ok_bar();
  bad.rss_kib = MAX_IDLE_RSS_KIB + 1;
  assert_eq!(budget_violations(&ok_counter(), &bad, 16.0).len(), 1);

  let mut bad = ok_bar();
  bad.first_frame_ms = 100.1;
  assert_eq!(budget_violations(&ok_counter(), &bad, 16.0).len(), 1);

  let mut bad = ok_bar();
  bad.seen = vec![0.02, 23.45];
  assert_eq!(budget_violations(&ok_counter(), &bad, 16.0).len(), 1);

  assert_eq!(budget_violations(&ok_counter(), &ok_bar(), 16.1).len(), 1);
}
