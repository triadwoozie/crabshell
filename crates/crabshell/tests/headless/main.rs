//! Phase 2's exit criteria on headless Sway, one Sway per test: the
//! counter example matches its goldens at scales 1, 1.5 and 2, before and
//! after a click; an idle bar wakes nothing, by its own counters and from
//! outside; unplugging an output drops its bar and frees its nodes. And
//! Phase 3's: the v0.1 bar example shows the private Sway's workspaces,
//! switches them on a click, logs each switch's time to the screen, wakes
//! only on the minute with audio connected, and its volume button agrees
//! with a private pipewire-pulse through scrolls, clicks and changes made
//! elsewhere.
//!
//! Anything that asks for `cx.sway()` or `cx.audio()` runs as its own
//! process, given the private Sway's socket and a `PULSE_SERVER` that is
//! private or names nothing: in this process, libpulse would look for the
//! desktop's audio server.
//!
//! They need `sway`, `swaymsg` and `grim`, and the audio ones `pipewire`
//! and `pactl`, so they are ignored by default. Run them without the
//! session's `SWAYSOCK`, which `Sway::start()` refuses:
//!
//! ```text
//! env -u SWAYSOCK cargo test -p crabshell --test headless -- --ignored --test-threads=4
//! ```
//!
//! Goldens are written again, on purpose only, with `CRABSHELL_BLESS=1`.

#[allow(
  dead_code,
  reason = "these tests use part of the helper crabshell-wayland's share"
)]
#[path = "../../../crabshell-wayland/tests/sway/mod.rs"]
mod sway;

#[allow(
  dead_code,
  reason = "the example's bar is tested; its main isn't run here"
)]
#[path = "../../examples/counter.rs"]
mod counter;

#[allow(
  dead_code,
  reason = "the example's bar is tested; its main isn't run here"
)]
#[path = "../../examples/bar.rs"]
mod v0_1;

#[allow(
  dead_code,
  reason = "the example's launcher is tested; its main isn't run here"
)]
#[path = "../../examples/launcher.rs"]
mod launcher;

#[allow(
  dead_code,
  reason = "the example's bar is tested; its main isn't run here"
)]
#[path = "../../examples/effects.rs"]
mod effects;

#[allow(
  dead_code,
  reason = "the example's windows are tested; its main isn't run here"
)]
#[path = "../../examples/motion.rs"]
mod motion;

#[allow(
  dead_code,
  reason = "the example's panel is tested; its main isn't run here"
)]
#[path = "../../examples/control.rs"]
mod control;

#[allow(
  dead_code,
  reason = "the example's dashboard is tested; its main isn't run here"
)]
#[path = "../../examples/dashboard.rs"]
mod dashboard;

#[allow(
  dead_code,
  reason = "the example's panel is tested; its main isn't run here"
)]
#[path = "../../examples/notes.rs"]
mod notes;

#[allow(
  dead_code,
  reason = "the example's lock screen is tested; its main isn't run here"
)]
#[path = "../../examples/lock.rs"]
mod lock;

#[allow(
  dead_code,
  reason = "the example's bar is tested; its main isn't run here"
)]
#[path = "../../examples/system.rs"]
mod system;

#[allow(
  dead_code,
  reason = "the example's bar is tested; its main isn't run here"
)]
#[path = "../../examples/theme.rs"]
mod theme;

#[allow(dead_code, reason = "the services' own tests use the rest")]
#[path = "../../../crabshell-services/tests/pipewire/mod.rs"]
mod pipewire;

#[allow(dead_code, reason = "these tests use part of the fake")]
#[path = "../../../crabshell-wayland/tests/fake/mod.rs"]
mod fake;

mod bar;
mod dashboard_notes;
mod examples_shell;
mod lifecycle;
mod lock_tests;
mod measure;
mod motion_control;
mod system_wallpaper;

use bar::{BUNDLED_FONT, VOLUME, rgb, run_v0_1_bar_logging_its_volume, wait_for_shot};
use dashboard_notes::{
  DASHBOARD_MODE, DashboardFiles, FIXTURE_ICONS, NOTES_NOW, gradient_png, pattern_png,
  pinned_battery, pinned_cpu, pinned_player, wait_for_decoded_pictures,
};
use examples_shell::Overview;
use lock_tests::lock_screen;
use measure::{FIRST_FRAME, median, ms_after, switch_workspaces};
use motion_control::{CONTROL_LAYOUT, CONTROL_MODE, notification, sleeps, window_named};
use system_wallpaper::{
  FakeNiri, LocalServer, WEATHER, pinned_backlight, run_system, system_env, wallpaper_folder,
};

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, BufReader};
use std::ops::Range;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, LazyLock, Mutex, Once};
use std::time::{Duration, Instant, SystemTime};

use cosmic_text::fontdb::Source;
use crabshell::Shell;
use crabshell::prelude::*;
use crabshell_reactive::Runtime;
use crabshell_ui::{Content, NodeView, Rect};
use crabshell_wayland::{EventLoop, Platform, WindowId};
use pipewire::PrivateServer;
use sway::{AppWindow, Image, InputMethod, Sway, VirtualKeyboard, VirtualPointer, keys};

/// How long any wait may take before the test fails.
const TIMEOUT: Duration = Duration::from_secs(10);

/// A shell running the counter example's bar on every output.
fn start(sway: &Sway) -> Shell {
  Shell::new(sway.connect(), |cx| cx.per_output(counter::bar)).expect("the root closure runs")
}

/// Dispatches until `done` holds, failing the test after ten seconds.
fn run_until(shell: &mut Shell, what: &str, mut done: impl FnMut(&mut Platform) -> bool) {
  let deadline = Instant::now() + TIMEOUT;
  while !done(shell.platform()) {
    assert!(Instant::now() < deadline, "timed out waiting for {what}");
    shell
      .dispatch(Some(Duration::from_millis(20)))
      .expect("the connection works");
  }
}

/// Dispatches until no frame has been committed for half a second.
fn settle(shell: &mut Shell) {
  let deadline = Instant::now() + TIMEOUT;
  let mut commits = shell.platform().stats().commits;
  let mut quiet_since = Instant::now();
  while quiet_since.elapsed() < Duration::from_millis(500) {
    assert!(Instant::now() < deadline, "the bars never stopped drawing");
    shell
      .dispatch(Some(Duration::from_millis(20)))
      .expect("the connection works");
    let now = shell.platform().stats().commits;
    if now != commits {
      commits = now;
      quiet_since = Instant::now();
    }
  }
}

/// The bar on `output`, if it has committed a frame.
fn shown_on(platform: &Platform, output: &str) -> Option<WindowId> {
  platform
    .windows()
    .filter(|(_, window)| window.output().name() == output)
    .map(|(id, _)| id)
    .find(|id| {
      platform
        .window_info(*id)
        .is_some_and(|info| info.commits > 0)
    })
}

/// The `n`th child of the bar's row.
fn in_row<T>(
  platform: &Platform,
  id: WindowId,
  n: usize,
  read: impl FnOnce(NodeView<'_>) -> T,
) -> T {
  let (_, window) = platform
    .windows()
    .find(|(held, _)| *held == id)
    .expect("the bar is held");
  let view = window.view();
  let row = view.root().children().next().expect("the bar has a row");
  read(row.children().nth(n).expect("the row holds that child"))
}

/// The counter button: the bar's row's first child.
fn button<T>(platform: &Platform, id: WindowId, read: impl FnOnce(NodeView<'_>) -> T) -> T {
  in_row(platform, id, 0, read)
}

/// A button's label, as laid out.
fn text_of(button: NodeView<'_>) -> String {
  let text = button
    .children()
    .next()
    .expect("the button holds its label");
  let Content::Text(text) = text.content() else {
    panic!("the label is text");
  };
  text.runs().map(|run| run.text).collect()
}

/// The counter button's label.
fn label(platform: &Platform, id: WindowId) -> String {
  button(platform, id, text_of)
}

/// The middle of `rect`, in whole logical pixels.
fn middle(
  Rect {
    x,
    y,
    width,
    height,
  }: Rect,
) -> (u32, u32) {
  ((x + width / 2.0) as u32, (y + height / 2.0) as u32)
}

/// The middle of the counter button, in logical pixels.
fn button_center(platform: &Platform, id: WindowId) -> (u32, u32) {
  button(platform, id, |button| middle(button.rect()))
}

/// Fails unless the label's font is Noto Sans, which `sans-serif` was when
/// the goldens were drawn: other fonts draw other pixels.
fn check_fonts(shell: &mut Shell, id: WindowId) {
  let font = button(shell.platform(), id, |button| {
    let text = button
      .children()
      .next()
      .expect("the button holds its label");
    let Content::Text(text) = text.content() else {
      panic!("the label is text");
    };
    text
      .runs()
      .flat_map(|run| run.glyphs.into_owned())
      .next()
      .map(|glyph| glyph.font_id)
  })
  .expect("the label has glyphs");
  let family = shell
    .platform()
    .text_system()
    .font_system()
    .db()
    .face(font)
    .and_then(|face| face.families.first())
    .map(|(name, _)| name.clone())
    .unwrap_or_default();
  assert_eq!(
    family, "Noto Sans",
    "the goldens were drawn with Noto Sans for `sans-serif`, but fontconfig picks \
         {family:?} here (see `fc-match sans-serif`); they can't match"
  );
}

/// Checks the top `rows` of `shot` against `tests/golden/<name>.png`,
/// within 2/255 per channel, or writes the golden when `CRABSHELL_BLESS`
/// is set. On a mismatch the screenshot is saved under the target
/// directory.
fn check_golden(name: &str, shot: &Image, rows: u32) {
  check_golden_within(name, shot, rows, 2);
}

fn check_golden_within(name: &str, shot: &Image, rows: u32, tolerance: u8) {
  assert!(
    shot.height >= rows,
    "{name}: the screenshot is shorter than the bar"
  );
  let top = Image {
    rgba: shot.rgba[..shot.width as usize * rows as usize * 4].to_vec(),
    width: shot.width,
    height: rows,
  };
  let path = Path::new(env!("CARGO_MANIFEST_DIR"))
    .join("tests/golden")
    .join(format!("{name}.png"));
  if std::env::var_os("CRABSHELL_BLESS").is_some() {
    std::fs::create_dir_all(path.parent().expect("a directory")).expect("create tests/golden");
    top.save(&path);
    return;
  }
  let bytes = std::fs::read(&path).unwrap_or_else(|_| {
    panic!(
      "no golden {}; run with CRABSHELL_BLESS=1 to write it",
      path.display()
    )
  });
  let failure = golden_difference_within(&Image::decode(&bytes), &top, tolerance);
  if let Some(failure) = failure {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("headless");
    std::fs::create_dir_all(&dir).expect("create the failure directory");
    let saved = dir.join(format!("{name}.png"));
    top.save(&saved);
    panic!(
      "{name} doesn't match its golden: {failure}; the screenshot is in {}",
      saved.display()
    );
  }
}

/// How `shot` differs from `golden`, or `None` when every pixel is within
/// 2/255.
fn golden_difference(golden: &Image, shot: &Image) -> Option<String> {
  golden_difference_within(golden, shot, 2)
}

/// How `shot` differs from `golden`, or `None` when every pixel is within
/// `tolerance`/255.
fn golden_difference_within(golden: &Image, shot: &Image, tolerance: u8) -> Option<String> {
  if (golden.width, golden.height) != (shot.width, shot.height) {
    return Some(format!(
      "size {}x{}, golden {}x{}",
      shot.width, shot.height, golden.width, golden.height
    ));
  }
  let mut differing = 0_usize;
  let mut max_diff = 0_u8;
  let mut first = None;
  for (i, (shot_px, golden_px)) in shot
    .rgba
    .as_chunks::<4>()
    .0
    .iter()
    .zip(golden.rgba.as_chunks::<4>().0)
    .enumerate()
  {
    let diff = shot_px
      .iter()
      .zip(golden_px.iter())
      .map(|(a, b)| a.abs_diff(*b))
      .max()
      .unwrap_or(0);
    if diff > tolerance {
      differing += 1;
      max_diff = max_diff.max(diff);
      if first.is_none() {
        let x = i as u32 % shot.width;
        let y = i as u32 / shot.width;
        first = Some((x, y, *shot_px, *golden_px));
      }
    }
  }
  (differing > 0).then(|| {
    let (x, y, got, want) = first.expect("at least one differing pixel");
    format!(
      "{differing} pixels differ by more than {tolerance}/255 (max {max_diff}/255, first at ({x},{y}) got {got:?} want {want:?})"
    )
  })
}

#[test]
#[ignore = "needs headless Sway"]
fn the_counter_bar_matches_its_goldens_before_and_after_a_click() {
  for (scale, factor, suffix) in [("1", 1.0, "1x"), ("1.5", 1.5, "1.5x"), ("2", 2.0, "2x")] {
    let sway = Sway::start();
    // 1920 by 1080 is a whole number of logical pixels at every scale.
    sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", scale]);
    let mut shell = start(&sway);
    run_until(&mut shell, "the bar's first frame", |platform| {
      shown_on(platform, "HEADLESS-1").is_some()
    });
    settle(&mut shell);
    let id = shown_on(shell.platform(), "HEADLESS-1").expect("the bar is shown");
    check_fonts(&mut shell, id);
    assert_eq!(label(shell.platform(), id), "clicked 0 times");
    let rows = (30.0 * factor) as u32;
    check_golden(
      &format!("counter@{suffix}"),
      &sway.screenshot("HEADLESS-1"),
      rows,
    );

    // A virtual pointer gives the seat a pointer; the platform takes it
    // while the loop runs.
    let mut pointer = VirtualPointer::new(&sway);
    settle(&mut shell);
    let (x, y) = button_center(shell.platform(), id);
    let layout = ((1920.0 / factor) as u32, (1080.0 / factor) as u32);
    pointer.move_to(x, y, layout);
    pointer.click();
    run_until(&mut shell, "the click to count", |platform| {
      label(platform, id) == "clicked once"
    });
    settle(&mut shell);
    // The pointer is still over the button, so it shows its hover style.
    check_golden(
      &format!("counter-clicked@{suffix}"),
      &sway.screenshot("HEADLESS-1"),
      rows,
    );
  }
}

/// An example as its own program, the way `run` runs it, with its log
/// lines read as they come.
struct ExampleBar {
  child: Child,
  lines: mpsc::Receiver<String>,
}

impl ExampleBar {
  /// Builds the example `name` (in release if `release`) once per test
  /// binary and returns its path.
  fn build(name: &str, release: bool) -> PathBuf {
    static BUILT: LazyLock<Mutex<HashSet<(String, bool)>>> =
      LazyLock::new(|| Mutex::new(HashSet::new()));
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    {
      let mut built = BUILT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      let key = (name.to_owned(), release);
      if !built.contains(&key) {
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let mut build = Command::new(cargo);
        build
          .args(["build", "-q", "-p", "crabshell", "--example", name])
          .current_dir(&workspace);
        if release {
          build.arg("--release");
        }
        assert!(
          build.status().is_ok_and(|status| status.success()),
          "the {name} example builds"
        );
        built.insert(key);
      }
    }
    let target = std::env::var_os("CARGO_TARGET_DIR")
      .map(PathBuf::from)
      .unwrap_or_else(|| workspace.join("target"));
    target
      .join(if release { "release" } else { "debug" })
      .join("examples")
      .join(name)
  }

  /// Builds the example `name` (in release if `release`) once per test
  /// binary and starts it on `sway`, with `extra` in its environment.
  fn start(sway: &Sway, name: &str, release: bool, extra: &[(&str, &str)]) -> ExampleBar {
    let program = ExampleBar::build(name, release);
    ExampleBar::spawn(sway, Command::new(program), extra)
  }

  /// Starts `command` as a shell on `sway`, with `extra` in its otherwise
  /// cleared environment, and its log read as it comes. Its `SWAYSOCK`
  /// is the private Sway's, never this process's. Its `PULSE_SERVER` is
  /// a socket that doesn't exist, unless `extra` names a private server:
  /// unset, libpulse could find the desktop's through HOME's client.conf.
  /// Its `DBUS_SYSTEM_BUS_ADDRESS` is one that doesn't exist either,
  /// unless `extra` gives one.
  /// Its `PATH` is this process's, unless `extra` gives one. Its
  /// `XDG_CONFIG_HOME` holds only a link to the user's fontconfig, unless
  /// `extra` gives one, so the goldens' fonts stay and the user's GTK
  /// icon theme stays out.
  fn spawn(sway: &Sway, mut command: Command, extra: &[(&str, &str)]) -> ExampleBar {
    command.env_clear();
    let nowhere = sway.runtime_dir().join("no-pulse-server");
    command.env("PULSE_SERVER", format!("unix:{}", nowhere.display()));
    // Never the desktop's system bus, where the lock example would ask
    // logind for an inhibitor.
    let no_bus = sway.runtime_dir().join("no-system-bus");
    command.env(
      "DBUS_SYSTEM_BUS_ADDRESS",
      format!("unix:path={}", no_bus.display()),
    );
    let config = sway.runtime_dir().join("xdg-config");
    if let Some(fontconfig) = user_config().map(|dir| dir.join("fontconfig"))
      && std::fs::create_dir_all(&config).is_ok()
    {
      let _ = std::os::unix::fs::symlink(fontconfig, config.join("fontconfig"));
    }
    command.env("XDG_CONFIG_HOME", &config);
    // Pictures and thumbnails the example keeps stay out of the user's.
    command.env("XDG_CACHE_HOME", sway.runtime_dir().join("xdg-cache"));
    command.env("PATH", std::env::var_os("PATH").unwrap_or_default());
    for (name, value) in extra {
      command.env(name, value);
    }
    let name = Path::new(command.get_program())
      .file_name()
      .map(|name| name.to_string_lossy().into_owned())
      .unwrap_or_default();
    let mut child = command
      .env("HOME", std::env::var_os("HOME").unwrap_or_default())
      .env("XDG_RUNTIME_DIR", sway.runtime_dir())
      .env("WAYLAND_DISPLAY", sway.display())
      .env("SWAYSOCK", sway.socket())
      .env("CRABSHELL_LOG", "info")
      .stdin(Stdio::null())
      .stdout(Stdio::null())
      .stderr(Stdio::piped())
      .spawn()
      .unwrap_or_else(|error| panic!("start {command:?}: {error}"));
    let stderr = child.stderr.take().expect("stderr is piped");
    let (sender, lines) = mpsc::channel();
    std::thread::spawn(move || {
      for line in BufReader::new(stderr).lines().map_while(Result::ok) {
        eprintln!("{name}: {line}");
        if sender.send(line).is_err() {
          break;
        }
      }
    });
    ExampleBar { child, lines }
  }

  /// The first log line containing `needle`.
  fn wait_for(&self, needle: &str) -> String {
    let deadline = Instant::now() + TIMEOUT;
    loop {
      let left = deadline.saturating_duration_since(Instant::now());
      match self.lines.recv_timeout(left) {
        Ok(line) if line.contains(needle) => return line,
        Ok(_) => {}
        Err(_) => panic!("the shell never logged {needle:?}"),
      }
    }
  }

  /// The first frame's time after `run()`, from its log line, in ms.
  fn first_frame_ms(&self) -> f64 {
    ms_after(&self.wait_for(FIRST_FRAME), FIRST_FRAME)
  }

  /// The log lines that came and weren't read yet.
  fn drain(&self) -> Vec<String> {
    self.lines.try_iter().collect()
  }

  /// Its exit status, waiting up to ten seconds; `None` if it is still
  /// running then.
  fn exit_status(&mut self) -> Option<std::process::ExitStatus> {
    let deadline = Instant::now() + TIMEOUT;
    while Instant::now() < deadline {
      if let Ok(Some(status)) = self.child.try_wait() {
        return Some(status);
      }
      std::thread::sleep(Duration::from_millis(50));
    }
    None
  }

  /// Context switches of all its threads so far: each is a wakeup.
  fn context_switches(&self) -> u64 {
    self.switches_by_thread().values().sum()
  }

  /// Each live thread's context switches so far, by thread id. A thread
  /// that exits takes its count with it, so wakeups are counted per
  /// thread, never from a total that can drop.
  fn switches_by_thread(&self) -> HashMap<String, u64> {
    let tasks = format!("/proc/{}/task", self.child.id());
    std::fs::read_dir(&tasks)
      .expect("the example is running")
      .filter_map(Result::ok)
      .filter_map(|task| {
        let status = std::fs::read_to_string(task.path().join("status")).ok()?;
        let switches = status
          .lines()
          .filter(|line| line.contains("ctxt_switches"))
          .filter_map(|line| line.split_whitespace().last()?.parse::<u64>().ok())
          .sum();
        Some((task.file_name().to_string_lossy().into_owned(), switches))
      })
      .collect()
  }

  /// Waits until its context switches stop changing for a second. A
  /// debug build on a busy machine may take a second a frame, and a
  /// motion moves at most 0.25 s a frame, so it may take a while.
  fn wait_until_quiet(&self) {
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut last = self.context_switches();
    let mut quiet_since = Instant::now();
    while quiet_since.elapsed() < Duration::from_secs(1) {
      assert!(Instant::now() < deadline, "the example never went quiet");
      std::thread::sleep(Duration::from_millis(100));
      let now = self.context_switches();
      if now != last {
        last = now;
        quiet_since = Instant::now();
      }
    }
  }

  /// Watches its context switches for `time`, every 50 ms. Returns each
  /// change seen: when, in seconds past the wall clock's minute, and how
  /// many switches it was.
  fn wakeups_for(&self, time: Duration) -> Vec<(f64, u64)> {
    let end = Instant::now() + time;
    let mut last = self.switches_by_thread();
    let mut seen = Vec::new();
    while Instant::now() < end {
      std::thread::sleep(Duration::from_millis(50));
      let now = self.switches_by_thread();
      // A new thread's switches all count; an exited one's drop out.
      let new: u64 = now
        .iter()
        .map(|(thread, switches)| switches.saturating_sub(last.get(thread).copied().unwrap_or(0)))
        .sum();
      if new > 0 {
        let wall = SystemTime::now()
          .duration_since(SystemTime::UNIX_EPOCH)
          .expect("the clock is past 1970");
        seen.push((wall.as_secs_f64() % 60.0, new));
      }
      last = now;
    }
    seen
  }

  /// Waits until `server` lists it as a client.
  fn wait_until_connected(&self, server: &PrivateServer) {
    let deadline = Instant::now() + TIMEOUT;
    let me = format!("application.process.id = \"{}\"", self.child.id());
    loop {
      let clients = server.pactl(&["list", "clients"]);
      if clients.contains(&me) {
        return;
      }
      assert!(
        Instant::now() < deadline,
        "it never connected to the private audio server: {clients}"
      );
      std::thread::sleep(Duration::from_millis(50));
    }
  }

  /// Waits for the v0.1 bar run by [`run_v0_1_bar_logging_its_volume`] to log
  /// its volume button saying `label`, and returns the button's middle.
  fn volume_says(&self, label: &str) -> (u32, u32) {
    let line = self.wait_for(&format!(" says {label}"));
    line
      .split(VOLUME)
      .nth(1)
      .and_then(|rest| rest.split(" says").next()?.split_once(','))
      .and_then(|(x, y)| Some((x.parse().ok()?, y.parse().ok()?)))
      .unwrap_or_else(|| panic!("no volume button's middle in {line:?}"))
  }

  /// Its resident memory in KiB, from `ps -o rss=`.
  fn rss_kib(&self) -> u64 {
    let output = Command::new("ps")
      .args(["-o", "rss=", "-p", &self.child.id().to_string()])
      .output()
      .expect("ps runs");
    String::from_utf8_lossy(&output.stdout)
      .trim()
      .parse()
      .expect("ps prints the RSS")
  }
}

impl Drop for ExampleBar {
  fn drop(&mut self) {
    let _ = self.child.kill();
    let _ = self.child.wait();
  }
}

/// A program whose worker thread wakes 50 times and exits, as a decode
/// thread does, counts those wakeups and nothing back when it goes.
#[test]
fn wakeups_are_counted_per_thread_so_an_exiting_one_takes_none_back() {
  const TEST: &str = "wakeups_are_counted_per_thread_so_an_exiting_one_takes_none_back";
  run_as_child();
  let child = Command::new(std::env::current_exe().expect("the test binary"))
    .args(["--exact", TEST, "--nocapture", "--test-threads=1"])
    .env(CHILD, "a thread exits")
    .stdout(Stdio::null())
    .spawn()
    .expect("the test binary runs again");
  let (_sender, lines) = mpsc::channel();
  let program = ExampleBar { child, lines };
  let woke: u64 = program
    .wakeups_for(Duration::from_millis(1500))
    .iter()
    .map(|(_, switches)| switches)
    .sum();
  assert!(woke >= 20, "{woke} wakeups seen from the worker");
}

/// Log lines captured from this thread, while a guard from
/// [`install`](Logs::install) lives.
#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl io::Write for Logs {
  fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
    self
      .0
      .lock()
      .expect("log buffer lock")
      .extend_from_slice(bytes);
    Ok(bytes.len())
  }

  fn flush(&mut self) -> io::Result<()> {
    Ok(())
  }
}

impl Logs {
  fn install(&self) -> tracing::subscriber::DefaultGuard {
    static GLOBAL: Once = Once::new();
    GLOBAL.call_once(|| {
      let _ = tracing::subscriber::set_global_default(Undecided);
    });
    let writer = self.clone();
    tracing::subscriber::set_default(
      tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_writer(move || writer.clone())
        .finish(),
    )
  }

  fn text(&self) -> String {
    String::from_utf8_lossy(&self.0.lock().expect("log buffer lock")).into_owned()
  }
}

/// Keeps tracing's callsite cache from turning a log line off on a thread
/// that isn't capturing, so parallel tests see their own logs.
struct Undecided;

impl tracing::Subscriber for Undecided {
  fn register_callsite(
    &self,
    _: &'static tracing::Metadata<'static>,
  ) -> tracing::subscriber::Interest {
    tracing::subscriber::Interest::sometimes()
  }

  fn max_level_hint(&self) -> Option<tracing::level_filters::LevelFilter> {
    Some(tracing::level_filters::LevelFilter::TRACE)
  }

  fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
    false
  }

  fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
    tracing::span::Id::from_u64(1)
  }

  fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

  fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

  fn event(&self, _: &tracing::Event<'_>) {}

  fn enter(&self, _: &tracing::span::Id) {}

  fn exit(&self, _: &tracing::span::Id) {}
}

/// Set when this test binary runs again as a shell; the value says which.
const CHILD: &str = "CRABSHELL_HEADLESS_CHILD";

/// This test binary, to run again as a shell: the test called `test`,
/// which runs one when [`CHILD`] is set.
fn this_as_shell(module: &str, test: &str) -> Command {
  let full = match module.strip_prefix("headless::") {
    Some(prefix) => format!("{prefix}::{test}"),
    None => test.to_owned(),
  };
  let mut command = Command::new(std::env::current_exe().expect("the test binary"));
  command.args(["--exact", &full, "--ignored", "--nocapture"]);
  command
}

/// In a child run as a shell: runs the shell `CHILD` names, which never
/// returns.
fn run_as_child() {
  match std::env::var(CHILD).as_deref() {
    Ok("panics") => crabshell::run(|_| panic!("a broken config")),
    // Every output's bar panics, or only HEADLESS-1's.
    Ok("bars panic") => crabshell::run(|cx| {
      cx.per_output(|_: &Cx, output: &Output| -> PanelWindow {
        panic!("no bar for {}", output.name())
      });
    }),
    Ok("one bar panics") => crabshell::run(|cx| {
      cx.per_output(|cx: &Cx, output: &Output| {
        assert!(output.name() != "HEADLESS-1", "no bar for HEADLESS-1");
        counter::bar(cx, output)
      });
    }),
    Ok("a thread exits") => {
      let worker = std::thread::spawn(|| {
        for _ in 0..50 {
          std::thread::sleep(Duration::from_millis(10));
        }
      });
      let _ = worker.join();
      std::thread::sleep(Duration::from_secs(2));
      std::process::exit(0);
    }
    Ok("counter") => crabshell::run(|cx| cx.per_output(counter::bar)),
    // Lists the app windows as `title workspace x,y,width,height` by
    // title, a hidden one's title ending in `!`, then every window's
    // title, the most recently focused first.
    Ok("toplevels") => crabshell::run(|cx| {
      let toplevels = cx.toplevels();
      cx.ipc("toplevels", "dump", move |_| {
        let list = toplevels.list().get_untracked();
        let apps = list.iter().filter(|toplevel| toplevel.app_id == "app");
        let mut apps: Vec<String> = apps
          .map(|toplevel| {
            let workspace = toplevel.workspace.clone().unwrap_or_default();
            let rect = toplevel.rect.map_or(String::new(), |r| {
              format!("{},{},{},{}", r.x, r.y, r.width, r.height)
            });
            let hidden = if toplevel.hidden { "!" } else { "" };
            format!("{}{hidden} {workspace} {rect}", toplevel.title)
          })
          .collect();
        apps.sort();
        let recent: Vec<String> = toplevels
          .recent()
          .get_untracked()
          .iter()
          .filter_map(|id| list.iter().find(|toplevel| toplevel.id == *id))
          .map(|toplevel| toplevel.title.clone())
          .collect();
        Ok(format!("{} | {}", apps.join("; "), recent.join(",")))
      });
      cx.per_output(counter::bar);
    }),
    Ok("v0.1") => run_v0_1_bar_logging_its_volume(),
    Ok("exits") => crabshell::run(|cx| {
      let program = cx.process(|| ["sh", "-c", "echo $$; exec sleep 30"]);
      let _program = program.on_line(|pid| eprintln!("the program is {pid}"));
      let shell = cx.clone();
      cx.ipc("shell", "exit", move |_| {
        // A launcher that starts a program and ends at once.
        let started = std::env::var("EXIT_STARTS").expect("where to say it started");
        shell.exec_detached(["sh", "-c", &format!("echo yes > {started}")]);
        shell.exit(3)
      });
      cx.per_output(counter::bar);
    }),
    Ok("programs") => crabshell::run(|cx| {
      let program = cx.process(|| ["sh", "-c", "echo $$; exec sleep 30"]);
      let _program = program.on_line(|pid| eprintln!("the program is {pid}"));
      cx.ipc("shell", "ping", |_| Ok(String::from("pong")));
      cx.per_output(counter::bar);
    }),
    // `other` refuses everyone without asking, so no account is reached.
    Ok("lock example") => crabshell::run(|cx| lock::setup(cx, "other")),
    // Locks and unlocks over IPC, and exits once the signal says unlocked.
    Ok("lock and exit") => crabshell::run(|cx| {
      let want = cx.signal(false);
      cx.ipc("lock", "on", move |_| {
        want.set(true);
        Ok(String::new())
      });
      cx.ipc("lock", "off", move |_| {
        want.set(false);
        Ok(String::new())
      });
      let shown = cx.session_lock(lock_screen(move || want.get()));
      let was = std::cell::Cell::new(false);
      let shell = cx.clone();
      cx.effect(move || {
        if shown.get() {
          was.set(true);
          eprintln!("the session is locked: true");
        } else if was.get() {
          shell.exit(0);
        }
      });
    }),
    Ok("lock") => crabshell::run(|cx| {
      let locked = cx.session_state("locked", false);
      cx.ipc("lock", "on", move |_| {
        locked.set(true);
        Ok(String::new())
      });
      cx.ipc("lock", "off", move |_| {
        locked.set(false);
        Ok(String::new())
      });
      let shown = cx.session_lock(lock_screen(move || locked.get()));
      cx.effect(move || eprintln!("the session is locked: {}", shown.get()));
      cx.per_output(counter::bar);
    }),
    // The notes example, whose links panic instead of opening.
    Ok("notes") => crabshell::run(|cx| notes::shell(cx, |_, _| panic!("no browser"))),
    // The counter bar with a service connected, for its RSS.
    Ok("pipewire counter") => crabshell::run(|cx| {
      let nodes = cx.pipewire().nodes();
      cx.effect(move || {
        let count = nodes.with(Vec::len);
        if count > 0 {
          eprintln!("the graph has {count} nodes");
        }
      });
      cx.per_output(counter::bar);
    }),
    Ok("audio counter") => crabshell::run(|cx| {
      let sink = cx.audio().default_sink();
      cx.effect(move || {
        if let Some(sink) = sink.get() {
          eprintln!("the default sink is {}", sink.name);
        }
      });
      cx.per_output(counter::bar);
    }),
    // The counter bar in a font bundled from bytes, as `include_bytes!`
    // gives them: fontconfig never starts.
    Ok("bundled counter") => crabshell::run(|cx| {
      let bytes = std::fs::read(BUNDLED_FONT).expect("DejaVu Sans is installed");
      cx.add_font(Box::leak(bytes.into_boxed_slice()));
      let font = Style::new().font(Font::new("DejaVu Sans", 13.0));
      cx.per_output(move |cx, output| counter::bar(cx, output).style(font));
    }),
    // The dashboard example with each of its feeds pinned.
    Ok("dashboard") => crabshell::run(|cx| {
      let art = std::env::var("DASHBOARD_ART").unwrap_or_default();
      let feeds = dashboard::Feeds {
        battery: cx.signal(Some(pinned_battery())).read_only(),
        players: cx.signal(vec![pinned_player(&art)]).read_only(),
        cpu: pinned_cpu,
      };
      dashboard::shell(cx, feeds);
      cx.set_icon_theme(FIXTURE_ICONS);
    }),
    // The system example with its clock, stats and backlight pinned, and
    // its clipboard history logged.
    Ok("system") => crabshell::run(|cx| {
      let backlight = cx.signal(vec![pinned_backlight()]).read_only();
      run_system(cx, backlight);
    }),
    // The same with the machine's own backlights, if any.
    Ok("system idle") => crabshell::run(|cx| run_system(cx, cx.brightness().devices())),
    // `cx.icon_path` after `cx.set_icon_theme` in one closure, and in a
    // binding that reads the theme's name as the docs say.
    Ok("icon path") => crabshell::run(|cx| {
      cx.set_icon_theme(FIXTURE_ICONS);
      let found = cx.icon_path("computer-symbolic", 16).is_some();
      eprintln!("set then found: {found}");
      let theme = cx.signal(String::from(FIXTURE_ICONS));
      let probe = cx.clone();
      cx.effect(move || {
        let name = theme.get();
        let found = probe.icon_path("computer-symbolic", 16).is_some();
        eprintln!("bound to {name}: {found}");
      });
      let setter = cx.clone();
      cx.after(Duration::from_millis(100), move || {
        setter.set_icon_theme("hicolor");
        theme.set(String::from("hicolor"));
      });
      cx.per_output(counter::bar);
    }),
    // `cx.app_icon` and `cx.notification_toplevel` in bindings, before
    // and after the fixtures' desktop entries load, with a floating window
    // whose app id names the fixtures' app.
    Ok("app icon") => crabshell::run(|cx| {
      cx.set_icon_theme(FIXTURE_ICONS);
      let probe = cx.clone();
      cx.effect(move || {
        let icon = probe.app_icon("crabshell-test-app", 16);
        eprintln!("app icon: {icon:?}");
      });
      cx.floating(
        FloatingWindow::new()
          .title("a window")
          .app_id("crabshell-test-app")
          .child(Text::new("app")),
      );
      // Only the entry's name, Hermit, ties the app name to the app id.
      let notification = Notification {
        id: 1,
        app_name: String::from("Hermit"),
        app_icon: String::new(),
        summary: String::from("hello"),
        body: String::new(),
        actions: Vec::new(),
        urgency: Urgency::Normal,
        timeout: Timeout::Default,
        image: None,
        desktop_entry: String::new(),
        category: String::new(),
        resident: false,
        transient: false,
        received: SystemTime::now(),
      };
      let probe = cx.clone();
      cx.effect(move || {
        let found = probe.notification_toplevel(&notification);
        let list = probe.toplevels().list().get();
        let ours = list
          .iter()
          .find(|window| window.app_id == "crabshell-test-app");
        let ours = ours.map(|window| window.id);
        eprintln!(
          "notification window found: {}",
          found.is_some() && found == ours
        );
      });
      cx.per_output(counter::bar);
    }),
    // A red icon from the fixtures' theme, as a missing icon's fallback,
    // on a bar that names no theme.
    Ok("themed icon") => crabshell::run(|cx| {
      let found = cx.icon_path("computer-symbolic", 32).is_some();
      eprintln!("the theme has computer-symbolic: {found}");
      cx.per_output(|_, output| {
        PanelWindow::new(output)
          .anchors(Edge::Top | Edge::Left | Edge::Right)
          .height(32)
          .style(Style::new().background(Color::rgb(0, 0, 0)))
          .child(
            Icon::new("not-in-any-theme")
              .fallback("computer-symbolic")
              .size(32)
              .tint(Color::rgb(255, 0, 0)),
          )
      });
    }),
    Ok("popover") => crabshell::run(|cx| {
      let open = cx.signal(false);
      cx.effect(move || eprintln!("open is {}", open.get()));
      cx.ipc_toggle("popover", open);
      cx.popover(open, Reveal::pop(), |_cx, output| {
        PanelWindow::new(output).width(100).height(100)
      });
    }),
    // A window switcher in a popover that says each key it gets.
    Ok("switcher") => crabshell::run(|cx| {
      let switcher = cx.window_switcher();
      cx.effect(move || eprintln!("switcher open is {}", switcher.open().get()));
      let instant = Reveal::pop().transition(Transition::new(0));
      cx.popover(switcher.open(), instant, |cx, output| {
        let focused = cx.signal(false);
        cx.effect(move || {
          if focused.get() {
            eprintln!("the switcher has the keyboard");
          }
        });
        PanelWindow::new(output)
          .width(200)
          .height(100)
          .focused(focused)
          .on_key(|_, event| {
            eprintln!("the switcher got {:?}", event.key);
            false
          })
      });
    }),
    Ok("popover group") => crabshell::run(|cx| {
      let [a, b] = cx.popover_group(["a", "b"]);
      cx.effect(move || eprintln!("open are {} {}", a.get(), b.get()));
      for open in [a, b] {
        let instant = Reveal::pop().transition(Transition::new(0));
        let popover = cx.popover(open, instant, |_cx, output| {
          PanelWindow::new(output).width(100).height(100)
        });
        cx.effect(move || eprintln!("shown is {}", popover.shown().get()));
      }
    }),
    Ok("ipc") => crabshell::run(|cx| {
      let count = cx.signal(0_i64);
      cx.effect(move || eprintln!("the count is {}", count.get()));
      cx.ipc("counter", "add", move |args| {
        let step: i64 = args
          .first()
          .and_then(|step| step.parse().ok())
          .ok_or_else(|| String::from("add takes a number"))?;
        count.update(|count| *count += step);
        Ok(count.get_untracked().to_string())
      });
      cx.per_output(counter::bar);
    }),
    _ => {}
  }
}

/// A private session bus, for the v0.1 bar's tray: a `dbus-daemon` on an
/// address of its own, which starts no services. It stops on drop.
struct PrivateBus {
  daemon: Child,
  address: String,
  config: PathBuf,
}

impl PrivateBus {
  fn start() -> PrivateBus {
    let config = private_bus_config();
    let mut daemon = Command::new("dbus-daemon")
      .arg(format!("--config-file={}", config.display()))
      .args(["--nofork", "--print-address"])
      .stdout(Stdio::piped())
      .spawn()
      .expect("dbus-daemon starts (it comes with dbus)");
    let stdout = daemon.stdout.take().expect("dbus-daemon's stdout");
    let mut address = String::new();
    BufReader::new(stdout)
      .read_line(&mut address)
      .expect("dbus-daemon prints its address");
    let address = address.trim().to_owned();
    PrivateBus {
      daemon,
      address,
      config,
    }
  }
}

impl Drop for PrivateBus {
  fn drop(&mut self) {
    let _ = self.daemon.kill();
    let _ = self.daemon.wait();
    let _ = std::fs::remove_file(&self.config);
    // Killed, dbus-daemon can't remove its socket in /tmp, so it is removed here.
    if let Some(socket) = self
      .address
      .strip_prefix("unix:path=")
      .and_then(|rest| rest.split(',').next())
    {
      let _ = std::fs::remove_file(socket);
    }
  }
}

/// A session bus's config with no service directories, written to a file
/// of its own. `dbus-daemon --session` would read the system's, and start
/// real services, such as the desktop's notification daemon, on demand.
fn private_bus_config() -> PathBuf {
  use std::sync::atomic::{AtomicU32, Ordering};
  static BUSES: AtomicU32 = AtomicU32::new(0);
  let path = std::env::temp_dir().join(format!(
    "crabshell-bus-{}-{}.conf",
    std::process::id(),
    BUSES.fetch_add(1, Ordering::Relaxed)
  ));
  std::fs::write(
    &path,
    "<busconfig><type>session</type><listen>unix:tmpdir=/tmp</listen>\
     <policy context=\"default\"><allow send_destination=\"*\" eavesdrop=\"true\"/>\
     <allow eavesdrop=\"true\"/><allow own=\"*\"/></policy></busconfig>",
  )
  .expect("the bus's config");
  path
}

/// Waits for a shell to connect to `listener`, say it can hand off and
/// that it is ready; gives the connection back.
fn accept_ready(listener: &std::os::unix::net::UnixListener) -> std::os::unix::net::UnixStream {
  use std::io::Read;

  listener
    .set_nonblocking(true)
    .expect("a non-blocking listener");
  let deadline = Instant::now() + Duration::from_secs(10);
  let mut stream = loop {
    match listener.accept() {
      Ok((stream, _)) => break stream,
      Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
        assert!(Instant::now() < deadline, "the shell never connected");
        std::thread::sleep(Duration::from_millis(20));
      }
      Err(error) => panic!("accept the shell: {error}"),
    }
  };
  stream.set_nonblocking(false).expect("a blocking stream");
  stream
    .set_read_timeout(Some(Duration::from_secs(10)))
    .expect("a read timeout");
  let read_line = |stream: &mut std::os::unix::net::UnixStream| {
    let mut line = Vec::new();
    let mut byte = [0_u8; 1];
    loop {
      stream
        .read_exact(&mut byte)
        .expect("the shell says something");
      if byte[0] == b'\n' {
        return String::from_utf8(line).expect("UTF-8");
      }
      line.push(byte[0]);
    }
  };
  assert_eq!(read_line(&mut stream), "can-hand-off");
  // A shell that starts locked (e.g. from persisted state) may tell
  // `locked` before its first bar frame commits `ready`.
  loop {
    match read_line(&mut stream).as_str() {
      "ready" => break,
      "locked" => {}
      other => panic!("unexpected line before ready: {other:?}"),
    }
  }
  stream
}

/// Reloads with no new shell beside: tells the shell `handoff`, waits for
/// `saved`, then tells it `exit`.
fn save_and_exit(supervisor: &mut std::os::unix::net::UnixStream) {
  use std::io::{Read, Write};

  supervisor
    .write_all(b"handoff\n")
    .expect("told to hand off");
  let mut said = Vec::new();
  let mut byte = [0_u8; 1];
  while !said.ends_with(b"saved\n") {
    supervisor
      .read_exact(&mut byte)
      .expect("the shell says saved");
    said.push(byte[0]);
  }
  supervisor.write_all(b"exit\n").expect("told to exit");
}

/// A test's file or directory, removed when the test ends, a panic
/// included, so test runs leave nothing in the temp dir.
struct Removed(std::path::PathBuf);

impl std::ops::Deref for Removed {
  type Target = std::path::PathBuf;

  fn deref(&self) -> &std::path::PathBuf {
    &self.0
  }
}

impl Drop for Removed {
  fn drop(&mut self) {
    if std::fs::remove_dir_all(&self.0).is_err() {
      let _ = std::fs::remove_file(&self.0);
    }
  }
}

/// Writes `body` as an executable script at `path` through `cp`, so this
/// process holds no write handle across another test's fork (ETXTBSY).
fn write_script(path: &Path, body: &str) {
  use std::os::unix::fs::PermissionsExt;
  let draft = path.with_extension("draft");
  std::fs::write(&draft, body).expect("write the script draft");
  std::fs::set_permissions(&draft, std::fs::Permissions::from_mode(0o755))
    .expect("make the script runnable");
  let copied = Command::new("cp").arg(&draft).arg(path).status();
  assert!(
    copied.is_ok_and(|status| status.success()),
    "copy script to {path:?}"
  );
  let _ = std::fs::remove_file(&draft);
}

/// A 4 by 4 PNG of one color, in the temp dir.
fn one_color_png(name: &str, [r, g, b]: [u8; 3]) -> Removed {
  static NEXT: AtomicU32 = AtomicU32::new(0);
  let seq = NEXT.fetch_add(1, Ordering::Relaxed);
  let path =
    std::env::temp_dir().join(format!("crabshell-{}-{seq}-{name}.png", std::process::id()));
  let file = std::fs::File::create(&path).expect("create the PNG");
  let mut encoder = png::Encoder::new(file, 4, 4);
  encoder.set_color(png::ColorType::Rgb);
  let mut writer = encoder.write_header().expect("the header");
  writer
    .write_image_data(&[r, g, b].repeat(16))
    .expect("the pixels");
  Removed(path)
}

/// The private buses and audio server the desktop example runs on, and
/// the environment that points it at them, never at the desktop's.
struct Desktop {
  server: PrivateServer,
  _system: PrivateBus,
  session: PrivateBus,
  env: Vec<(&'static str, String)>,
}

impl Desktop {
  fn new(name: &str) -> Desktop {
    let server = PrivateServer::start(name);
    let (system, session) = (PrivateBus::start(), PrivateBus::start());
    let env = vec![
      ("PULSE_SERVER", server.address()),
      ("DBUS_SYSTEM_BUS_ADDRESS", system.address.clone()),
      ("DBUS_SESSION_BUS_ADDRESS", session.address.clone()),
    ];
    Desktop {
      server,
      _system: system,
      session,
      env,
    }
  }

  fn start(&self, sway: &Sway) -> ExampleBar {
    self.run(sway, "desktop")
  }

  /// Starts the example `name` on these buses and this audio server.
  fn run(&self, sway: &Sway, name: &str) -> ExampleBar {
    let env: Vec<(&str, &str)> = self.env.iter().map(|(k, v)| (*k, v.as_str())).collect();
    ExampleBar::start(sway, name, true, &env)
  }

  /// Sends a notification, as an app would, and returns gdbus's answer.
  fn notify(&self, summary: &str, timeout_ms: i32) -> String {
    self.notify_with(summary, "from the exit check", timeout_ms)
  }

  /// [`notify`](Self::notify) with `body`.
  fn notify_with(&self, summary: &str, body: &str, timeout_ms: i32) -> String {
    notify_on(&self.session.address, summary, body, timeout_ms)
  }
}

/// The user's XDG config directory, where fontconfig reads its settings.
fn user_config() -> Option<PathBuf> {
  let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
  let home = || std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config"));
  xdg.filter(|dir| dir.is_absolute()).or_else(home)
}

/// Sends a notification on the bus at `address`, as an app would, and
/// returns gdbus's answer.
fn notify_on(address: &str, summary: &str, body: &str, timeout_ms: i32) -> String {
  let output = Command::new("gdbus")
    .args(["call", "--address", address])
    .args(["--dest", "org.freedesktop.Notifications"])
    .args(["--object-path", "/org/freedesktop/Notifications"])
    .args(["--method", "org.freedesktop.Notifications.Notify"])
    .args(["exit-check", "0", "", summary, body, "[]", "{}"])
    .arg(timeout_ms.to_string())
    .env_clear()
    .env("PATH", std::env::var_os("PATH").unwrap_or_default())
    .output()
    .expect("gdbus runs");
  assert!(output.status.success(), "gdbus: {output:?}");
  String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Waits until two screenshots in a row, 300 ms apart, are the same.
fn steady_shot(sway: &Sway, output: &str) -> Image {
  let deadline = Instant::now() + TIMEOUT;
  let mut last = sway.screenshot(output);
  loop {
    std::thread::sleep(Duration::from_millis(300));
    let shot = sway.screenshot(output);
    if shot.rgba == last.rgba {
      return shot;
    }
    assert!(Instant::now() < deadline, "{output} never stopped changing");
    last = shot;
  }
}

/// A PNG 4 pixels wide with a row for each of `colors`, at `path`.
fn small_png(path: &Path, colors: &[[u8; 3]]) -> PathBuf {
  let file = std::fs::File::create(path).expect("create the PNG");
  let height = u32::try_from(colors.len()).expect("a few rows");
  let mut encoder = png::Encoder::new(file, 4, height);
  encoder.set_color(png::ColorType::Rgb);
  let mut writer = encoder.write_header().expect("the header");
  let pixels: Vec<u8> = colors.iter().flat_map(|color| color.repeat(4)).collect();
  writer.write_image_data(&pixels).expect("the pixels");
  path.to_owned()
}

/// Calls the shell's IPC handler `target`.`function` on `sway`, as
/// `crabshell ipc` does, and returns the reply line.
fn ipc_call(sway: &Sway, target: &str, function: &str) -> String {
  ipc_call_with(sway, target, function, &[])
}

/// [`ipc_call`] with `args`.
fn ipc_call_with(sway: &Sway, target: &str, function: &str, args: &[&str]) -> String {
  use std::io::Write;
  let socket = sway
    .runtime_dir()
    .join("crabshell")
    .join(format!("ipc-{}.sock", sway.display()));
  let deadline = Instant::now() + TIMEOUT;
  let mut stream = loop {
    match std::os::unix::net::UnixStream::connect(&socket) {
      Ok(stream) => break stream,
      Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
      Err(error) => panic!("no IPC socket at {}: {error}", socket.display()),
    }
  };
  stream
    .set_read_timeout(Some(TIMEOUT))
    .expect("a read timeout");
  let args = serde_json::to_string(args).expect("the arguments as JSON");
  writeln!(
    stream,
    r#"{{"target":"{target}","function":"{function}","args":{args}}}"#
  )
  .expect("the request");
  let mut reply = String::new();
  BufReader::new(stream)
    .read_line(&mut reply)
    .expect("the reply");
  reply
}
