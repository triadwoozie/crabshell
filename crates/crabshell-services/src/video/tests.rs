use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use crabshell_reactive::Runtime;
use crabshell_ui::{
  CaptureFrame, Content, Fit, NodeView, Output, PanelWindow, Size, Style, TextSystem, Window,
};

use super::{Video, clamp_frame_size, premultiply_rgba};
use crate::Config;
use crate::testing::{GIVE_UP, Harness, TempDir, capture_logs, offline, watch_logs};

/// Finds the first `Content::Capture` frame anywhere inside `node`.
fn find_frame(node: NodeView<'_>) -> Option<CaptureFrame> {
  if let Content::Capture(view) = node.content() {
    return Some(view.frame.clone());
  }
  for child in node.children() {
    if let Some(frame) = find_frame(child) {
      return Some(frame);
    }
  }
  None
}

fn mount(shell: &Harness, video: Video) -> Window {
  let window = Window::new(
    &shell.cx,
    PanelWindow::new(&Output::new("DP-1")).child(video),
  );
  window.set_size(Size::new(200.0, 200.0));
  let mut text = TextSystem::new();
  Runtime::current().flush();
  window.layout(&mut text);
  Runtime::current().flush();
  window
}

/// Writes an executable fake `ffmpeg` script that records its PID to `pid_file`,
/// writes one solid 4x4 green RGBA frame (`64` bytes) to stdout, and then
/// sleeps until terminated.
fn write_fake_ffmpeg(dir: &Path, pid_file: &Path) -> PathBuf {
  let script = dir.join("fake-ffmpeg");
  let body = format!(
    "#!/bin/sh\n\
     echo $$ > '{pid}'\n\
     i=0\n\
     while [ $i -lt 16 ]; do\n\
       printf '\\000\\377\\000\\377'\n\
       i=$((i + 1))\n\
     done\n\
     exec sleep 30\n",
    pid = pid_file.display()
  );
  fs::write(&script, body).expect("write fake ffmpeg");
  let mut perms = fs::metadata(&script).expect("stat script").permissions();
  perms.set_mode(0o755);
  fs::set_permissions(&script, perms).expect("chmod script");
  script
}

fn read_pid(pid_file: &Path) -> Option<u32> {
  fs::read_to_string(pid_file)
    .ok()?
    .trim()
    .parse::<u32>()
    .ok()
}

fn proc_exists(pid: u32) -> bool {
  Path::new(&format!("/proc/{pid}")).exists()
}

/// The programs this thread started that aren't reaped yet, zombies too.
fn children() -> String {
  fs::read_to_string("/proc/thread-self/children").expect("the thread's children")
}

fn ffmpeg_installed() -> bool {
  let found = Command::new("ffmpeg").arg("-version").output().is_ok();
  if !found {
    eprintln!("ffmpeg isn't installed; skipping");
  }
  found
}

/// Writes an executable fake `ffmpeg` script with the given shell body.
fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
  let script = dir.join(name);
  fs::write(&script, body).expect("write script");
  let mut perms = fs::metadata(&script).expect("stat script").permissions();
  perms.set_mode(0o755);
  fs::set_permissions(&script, perms).expect("chmod script");
  script
}

#[test]
fn clamp_frame_size_caps_dimensions_and_preserves_aspect_ratio() {
  assert_eq!(clamp_frame_size(0, 100), None);
  assert_eq!(clamp_frame_size(100, 0), None);
  assert_eq!(clamp_frame_size(320, 180), Some((320, 180)));
  assert_eq!(clamp_frame_size(1920, 1080), Some((1920, 1080)));
  assert_eq!(clamp_frame_size(2560, 1440), Some((2560, 1440)));

  let (w, h) = clamp_frame_size(3840, 2160).expect("4K scales down");
  assert!(u64::from(w) * u64::from(h) <= super::MAX_FRAME_PIXELS);
  let ratio = f64::from(w) / f64::from(h);
  assert!((ratio - 16.0 / 9.0).abs() < 0.02, "ratio kept: {w}x{h}");

  let (w, h) = clamp_frame_size(8192, 4096).expect("8K scales down");
  assert!(w <= super::MAX_SIDE && h <= super::MAX_SIDE);
  assert!(u64::from(w) * u64::from(h) <= super::MAX_FRAME_PIXELS);
}

#[test]
fn premultiply_rgba_handles_opaque_transparent_and_translucent() {
  let mut bytes = vec![
    200, 100, 50, 255, // opaque: unchanged
    200, 100, 50, 0, // transparent: cleared to 0
    255, 128, 0, 128, // translucent: premultiplied
  ];
  premultiply_rgba(&mut bytes);
  assert_eq!(&bytes[0..4], &[200, 100, 50, 255]);
  assert_eq!(&bytes[4..8], &[0, 0, 0, 0]);
  assert_eq!(&bytes[8..12], &[128, 64, 0, 128]);
}

#[test]
fn plays_a_real_mp4_via_ffmpeg_and_decodes_expected_pixels() {
  if !ffmpeg_installed() {
    return;
  }
  let dir = TempDir::new();
  let clip = dir.path().join("red.mp4");
  let status = Command::new("ffmpeg")
    .args([
      "-y",
      "-v",
      "error",
      "-f",
      "lavfi",
      "-i",
      "color=c=red:s=32x16:d=0.2:r=10",
    ])
    .arg(&clip)
    .status()
    .expect("run ffmpeg to generate test clip");
  assert!(status.success(), "ffmpeg generated test clip");

  let mut shell = Harness::new(offline());
  let window = mount(
    &shell,
    Video::new(clip)
      .width(16)
      .height(16)
      .fit(Fit::Contain)
      .looping(false)
      .fps(10)
      .style(Style::new().radius(4.0)),
  );

  let deadline = Instant::now() + GIVE_UP;
  let frame = loop {
    if let Some(frame) = find_frame(window.view().root()) {
      break frame;
    }
    assert!(Instant::now() < deadline, "no frame arrived from ffmpeg");
    shell.run_until(Instant::now() + Duration::from_millis(25));
  };

  assert_eq!((frame.width, frame.height), (16, 16));
  assert_eq!(frame.rgba.len(), 16 * 16 * 4);
  // 32x16 letterboxed inside 16x16 leaves transparent top/bottom rows.
  assert_eq!(&frame.rgba[0..4], &[0, 0, 0, 0], "letterbox top is clear");
  let center = ((8 * 16 + 8) * 4) as usize;
  assert!(
    frame.rgba[center] > 235,
    "center red: {:?}",
    &frame.rgba[center..center + 4]
  );
  assert!(frame.rgba[center + 1] < 20, "center green");
  assert!(frame.rgba[center + 2] < 20, "center blue");
  assert_eq!(frame.rgba[center + 3], 255, "center alpha");

  // Once the non-looping clip finishes, the loop must wake nothing (Rule 2).
  // Reaped, so the loop has read its exit and its output's end.
  shell.wait_until("ffmpeg reaped", || children().trim().is_empty());
  shell.settle();
  let wakeups = shell.run_until(Instant::now() + Duration::from_millis(250));
  assert_eq!(wakeups, 1, "idle after non-looping video ends");
}

#[test]
fn pausing_or_hiding_stops_ffmpeg_and_wakes_nothing() {
  let dir = TempDir::new();
  let pid_file = dir.path().join("pid");
  let fake = write_fake_ffmpeg(dir.path(), &pid_file);

  let mut shell = Harness::new(Config {
    ffmpeg: fake,
    ..offline()
  });
  let playing = shell.cx.signal(true);
  let visible = shell.cx.signal(true);
  let clip = dir.path().join("dummy.mp4");
  fs::write(&clip, b"").expect("dummy file");

  let window = mount(
    &shell,
    Video::new(clip)
      .decode_size(Some((4, 4)))
      .playing(move || playing.get())
      .visible(move || visible.get())
      .width(40)
      .height(40),
  );

  let deadline = Instant::now() + GIVE_UP;
  let frame = loop {
    if let Some(frame) = find_frame(window.view().root()) {
      break frame;
    }
    assert!(Instant::now() < deadline, "fake ffmpeg sent no frame");
    shell.run_until(Instant::now() + Duration::from_millis(20));
  };
  assert_eq!((frame.width, frame.height), (4, 4));
  assert_eq!(&frame.rgba[0..4], &[0, 255, 0, 255]);
  let first_pid = read_pid(&pid_file).expect("first pid written");
  assert!(proc_exists(first_pid), "decoder is running");

  // Pausing immediately stops ffmpeg, keeps the last frame, and wakes nothing.
  playing.set(false);
  Runtime::current().flush();
  let deadline = Instant::now() + GIVE_UP;
  while proc_exists(first_pid) {
    assert!(Instant::now() < deadline, "ffmpeg did not stop when paused");
    shell.run_until(Instant::now() + Duration::from_millis(20));
  }
  assert!(
    find_frame(window.view().root()).is_some(),
    "last frame stays shown while paused"
  );
  shell.settle();
  let wakeups = shell.run_until(Instant::now() + Duration::from_millis(250));
  assert_eq!(wakeups, 1, "paused video wakes nothing");

  // Resuming starts a fresh ffmpeg, and hiding stops it too.
  let _ = fs::remove_file(&pid_file);
  playing.set(true);
  Runtime::current().flush();
  let deadline = Instant::now() + GIVE_UP;
  let second_pid = loop {
    if let Some(pid) = read_pid(&pid_file) {
      break pid;
    }
    assert!(Instant::now() < deadline, "resumed ffmpeg did not start");
    shell.run_until(Instant::now() + Duration::from_millis(20));
  };
  assert_ne!(second_pid, first_pid);

  visible.set(false);
  Runtime::current().flush();
  let deadline = Instant::now() + GIVE_UP;
  while proc_exists(second_pid) {
    assert!(Instant::now() < deadline, "ffmpeg did not stop when hidden");
    shell.run_until(Instant::now() + Duration::from_millis(20));
  }
  shell.settle();
  let wakeups = shell.run_until(Instant::now() + Duration::from_millis(250));
  assert_eq!(wakeups, 1, "hidden video wakes nothing");
}

#[test]
fn empty_source_clears_frame_and_stops_decoder() {
  let dir = TempDir::new();
  let pid_file = dir.path().join("pid");
  let fake = write_fake_ffmpeg(dir.path(), &pid_file);
  let clip = dir.path().join("dummy.mp4");
  fs::write(&clip, b"").expect("dummy file");

  let mut shell = Harness::new(Config {
    ffmpeg: fake,
    ..offline()
  });
  let source = shell.cx.signal(clip);
  let window = mount(
    &shell,
    Video::new(move || source.get())
      .decode_size(Some((4, 4)))
      .width(40)
      .height(40),
  );

  let deadline = Instant::now() + GIVE_UP;
  while find_frame(window.view().root()).is_none() {
    assert!(Instant::now() < deadline, "no initial frame");
    shell.run_until(Instant::now() + Duration::from_millis(20));
  }
  let pid = read_pid(&pid_file).expect("pid written");

  source.set(PathBuf::new());
  Runtime::current().flush();
  assert_eq!(
    find_frame(window.view().root()),
    None,
    "empty path clears shown frame"
  );
  let deadline = Instant::now() + GIVE_UP;
  while proc_exists(pid) {
    assert!(
      Instant::now() < deadline,
      "decoder did not stop on empty path"
    );
    shell.run_until(Instant::now() + Duration::from_millis(20));
  }
}

#[test]
fn disposing_owner_and_stop_all_kill_ffmpeg_and_free_reactive_nodes() {
  let dir = TempDir::new();
  let pid_file = dir.path().join("pid");
  let fake = write_fake_ffmpeg(dir.path(), &pid_file);
  let clip = dir.path().join("dummy.mp4");
  fs::write(&clip, b"").expect("dummy file");

  let mut shell = Harness::new(Config {
    ffmpeg: fake,
    ..offline()
  });
  let before_nodes = Runtime::current().node_count();

  {
    let child = shell.cx.child();
    let owner = child.owner();
    let window = Window::new(
      &child,
      PanelWindow::new(&Output::new("DP-1")).child(
        Video::new(clip.clone())
          .decode_size(Some((4, 4)))
          .width(40)
          .height(40),
      ),
    );
    window.set_size(Size::new(100.0, 100.0));
    let mut text = TextSystem::new();
    Runtime::current().flush();
    window.layout(&mut text);
    Runtime::current().flush();

    let deadline = Instant::now() + GIVE_UP;
    let pid = loop {
      if let Some(pid) = read_pid(&pid_file) {
        break pid;
      }
      assert!(Instant::now() < deadline, "decoder never started");
      shell.run_until(Instant::now() + Duration::from_millis(20));
    };

    drop(window);
    owner.dispose();
    let deadline = Instant::now() + GIVE_UP;
    while proc_exists(pid) {
      assert!(Instant::now() < deadline, "owner drop did not kill ffmpeg");
      shell.run_until(Instant::now() + Duration::from_millis(20));
    }
  }
  assert_eq!(
    Runtime::current().node_count(),
    before_nodes,
    "all reactive nodes freed with owner"
  );

  // Also check `stop_programs`, which the shell runs right before `exit`.
  let _ = fs::remove_file(&pid_file);
  let _window = mount(
    &shell,
    Video::new(clip)
      .decode_size(Some((4, 4)))
      .width(40)
      .height(40),
  );
  let deadline = Instant::now() + GIVE_UP;
  let pid = loop {
    if let Some(pid) = read_pid(&pid_file) {
      break pid;
    }
    assert!(Instant::now() < deadline, "second decoder never started");
    shell.run_until(Instant::now() + Duration::from_millis(20));
  };
  crate::stop_programs(&shell.cx);
  let deadline = Instant::now() + GIVE_UP;
  while proc_exists(pid) {
    assert!(
      Instant::now() < deadline,
      "stop_programs did not kill ffmpeg"
    );
    shell.run_until(Instant::now() + Duration::from_millis(20));
  }
}

#[test]
fn missing_ffmpeg_and_corrupt_file_log_once_and_keep_running() {
  // Missing ffmpeg binary.
  let mut shell = Harness::new(Config {
    ffmpeg: PathBuf::from("/nonexistent/crabshell-ffmpeg"),
    ..offline()
  });
  let logs = watch_logs(|logs| {
    let _window = mount(
      &shell,
      Video::new("/nonexistent/clip.mp4")
        .decode_size(Some((16, 16)))
        .width(16)
        .height(16),
    );
    shell.wait_until("the missing ffmpeg logged", || logs().contains("ffmpeg"));
  });
  assert!(logs.contains("ffmpeg"), "missing ffmpeg logged: {logs}");
  let wakeups = shell.run_until(Instant::now() + Duration::from_millis(200));
  assert_eq!(wakeups, 1, "missing ffmpeg wakes nothing");

  // Failing ffmpeg process (non-zero exit with stderr) logs once and stays idle.
  let dir = TempDir::new();
  let failing = write_script(
    dir.path(),
    "failing-ffmpeg",
    "#!/bin/sh\necho 'invalid video data' >&2\nexit 1\n",
  );
  let bad = dir.path().join("not-a-video.mp4");
  fs::write(&bad, b"this is definitely not an mp4").expect("write garbage");
  let mut shell = Harness::new(Config {
    ffmpeg: failing,
    ..offline()
  });
  let logs = watch_logs(|logs| {
    let _window = mount(
      &shell,
      Video::new(bad.clone())
        .decode_size(Some((16, 16)))
        .looping(false)
        .width(16)
        .height(16),
    );
    let failed = || logs().contains("ffmpeg failed");
    shell.wait_until("the failing ffmpeg logged", failed);
  });
  assert!(
    logs.contains("ffmpeg failed: invalid video data"),
    "failing ffmpeg logged: {logs}"
  );
  let wakeups = shell.run_until(Instant::now() + Duration::from_millis(200));
  assert_eq!(wakeups, 1, "failing ffmpeg wakes nothing");

  // Also test real ffmpeg on a corrupt file when installed.
  if ffmpeg_installed() {
    let mut shell = Harness::new(offline());
    let logs = watch_logs(|logs| {
      let _window = mount(
        &shell,
        Video::new(bad)
          .decode_size(Some((16, 16)))
          .looping(false)
          .width(16)
          .height(16),
      );
      let failed = || logs().contains("ffmpeg failed");
      shell.wait_until("the corrupt file logged", failed);
    });
    assert!(
      logs.contains("ffmpeg failed"),
      "corrupt file logged: {logs}"
    );
    let wakeups = shell.run_until(Instant::now() + Duration::from_millis(200));
    assert_eq!(wakeups, 1, "corrupt file wakes nothing");
  }
}

#[test]
fn panicking_user_closures_are_caught_logged_and_keep_shell_running() {
  let dir = TempDir::new();
  let pid_file = dir.path().join("pid");
  let fake = write_fake_ffmpeg(dir.path(), &pid_file);
  let clip = dir.path().join("dummy.mp4");
  fs::write(&clip, b"").expect("dummy file");

  let mut shell = Harness::new(Config {
    ffmpeg: fake,
    ..offline()
  });
  let boom_source = shell.cx.signal(true);
  let boom_playing = shell.cx.signal(false);

  let logs = capture_logs(|| {
    let window = mount(
      &shell,
      Video::new({
        let clip = clip.clone();
        move || {
          assert!(!boom_source.get(), "boom in source");
          clip.clone()
        }
      })
      .playing(move || {
        assert!(!boom_playing.get(), "boom in playing");
        true
      })
      .decode_size(Some((4, 4)))
      .width(40)
      .height(40),
    );
    assert_eq!(find_frame(window.view().root()), None);

    // Recover from source panic and verify playback starts normally.
    boom_source.set(false);
    Runtime::current().flush();
    let deadline = Instant::now() + GIVE_UP;
    while find_frame(window.view().root()).is_none() {
      assert!(
        Instant::now() < deadline,
        "did not recover after source panic"
      );
      shell.run_until(Instant::now() + Duration::from_millis(20));
    }

    // Panic in `playing` closure stops playback safely without crashing.
    boom_playing.set(true);
    Runtime::current().flush();
    shell.settle();
  });

  assert!(
    logs.contains("Video.source") && logs.contains("boom in source"),
    "source panic logged: {logs}"
  );
  assert!(
    logs.contains("Video.playing") && logs.contains("boom in playing"),
    "playing panic logged: {logs}"
  );
}

#[test]
fn a_second_style_call_lays_its_fields_over_the_first() {
  let shell = Harness::new(Config {
    ffmpeg: PathBuf::from("/nonexistent/crabshell-ffmpeg"),
    ..offline()
  });
  let red = crabshell_ui::Color::rgb(200, 0, 0);
  let blue = crabshell_ui::Color::rgb(0, 0, 200);
  let mut window = None;
  capture_logs(|| {
    window = Some(mount(
      &shell,
      Video::new("/nonexistent/clip.mp4")
        .style(Style::new().width(30.0).height(20.0).background(red))
        .style(Style::new().background(blue)),
    ));
  });
  let window = window.expect("mounted");
  let view = window.view();
  let style = view.root().children().next().expect("the video").style();
  assert_eq!(style.background, Some(blue));
  assert_eq!((style.width, style.height), (Some(30.0), Some(20.0)));
}

#[test]
fn off_screen_video_stops_ffmpeg_and_wakes_nothing() {
  let dir = TempDir::new();
  let pid_file = dir.path().join("pid");
  let fake = write_fake_ffmpeg(dir.path(), &pid_file);
  let clip = dir.path().join("dummy.mp4");
  fs::write(&clip, b"").expect("dummy file");

  let mut shell = Harness::new(Config {
    ffmpeg: fake,
    ..offline()
  });
  let before_nodes = Runtime::current().node_count();
  {
    let scope = shell.cx.counting_windows();
    let window = Window::new(
      &scope,
      PanelWindow::new(&Output::new("DP-1")).child(
        Video::new(clip)
          .decode_size(Some((4, 4)))
          .width(40)
          .height(40),
      ),
    );
    let shown = window.shown_signal().expect("every panel has one");
    window.set_size(Size::new(200.0, 200.0));
    let mut text = TextSystem::new();
    Runtime::current().flush();
    window.layout(&mut text);
    Runtime::current().flush();

    // Hidden before first frame: ffmpeg never starts and nothing wakes.
    let wakeups = shell.run_until(Instant::now() + Duration::from_millis(200));
    assert_eq!(wakeups, 1, "off-screen video wakes nothing");
    assert!(
      read_pid(&pid_file).is_none(),
      "ffmpeg must not start while off-screen"
    );

    // Shown on screen: ffmpeg starts and produces a frame.
    shown.set(true);
    Runtime::current().flush();
    shell.wait_until("frame arrived once on screen", || {
      find_frame(window.view().root()).is_some()
    });
    let first_pid = read_pid(&pid_file).expect("first pid written");
    assert!(proc_exists(first_pid), "decoder is running");

    // Going off screen stops ffmpeg, keeps the last frame, and wakes nothing.
    shown.set(false);
    Runtime::current().flush();
    shell.wait_until("ffmpeg stopped when off screen", || !proc_exists(first_pid));
    assert!(
      find_frame(window.view().root()).is_some(),
      "last frame stays shown while off screen"
    );
    shell.settle();
    let wakeups = shell.run_until(Instant::now() + Duration::from_millis(250));
    assert_eq!(wakeups, 1, "off-screen video wakes nothing after hiding");

    // Showing again starts a fresh ffmpeg.
    let _ = fs::remove_file(&pid_file);
    shown.set(true);
    Runtime::current().flush();
    shell.wait_until("resumed ffmpeg started", || read_pid(&pid_file).is_some());
    let second_pid = read_pid(&pid_file).expect("second pid written");
    assert_ne!(second_pid, first_pid);

    drop(window);
    scope.owner().dispose();
    shell.wait_until("disposed ffmpeg reaped", || !proc_exists(second_pid));
  }
  assert_eq!(
    Runtime::current().node_count(),
    before_nodes,
    "all reactive nodes freed with scope"
  );
}

#[test]
fn heavy_stderr_output_never_deadlocks_ffmpeg() {
  let dir = TempDir::new();
  let clip = dir.path().join("dummy.mp4");
  fs::write(&clip, b"").expect("dummy file");

  // Writes 128 KiB (>64 KiB pipe buffer) to stderr before writing one 4x4
  // frame to stdout, then sleeps until stopped.
  let spammy = write_script(
    dir.path(),
    "spammy-ffmpeg",
    "#!/bin/sh\n\
     dd if=/dev/zero bs=4096 count=32 2>/dev/null | tr '\\0' 'E' >&2\n\
     i=0\n\
     while [ $i -lt 16 ]; do\n\
       printf '\\000\\377\\000\\377'\n\
       i=$((i + 1))\n\
     done\n\
     exec sleep 30\n",
  );
  let mut shell = Harness::new(Config {
    ffmpeg: spammy,
    ..offline()
  });
  let window = mount(
    &shell,
    Video::new(clip.clone())
      .decode_size(Some((4, 4)))
      .width(40)
      .height(40),
  );
  // Bounded deadline so a deadlock fails fast instead of hanging 60 s.
  let deadline = Instant::now() + Duration::from_secs(5);
  let frame = loop {
    if let Some(frame) = find_frame(window.view().root()) {
      break frame;
    }
    assert!(
      Instant::now() < deadline,
      "ffmpeg deadlocked on full stderr pipe"
    );
    shell.run_until(Instant::now() + Duration::from_millis(20));
  };
  assert_eq!((frame.width, frame.height), (4, 4));
  assert_eq!(&frame.rgba[0..4], &[0, 255, 0, 255]);
  drop(window);

  // Also check that a failing ffmpeg writing >128 KiB to stderr still logs
  // its initial error message and exits without deadlocking.
  let failing_spam = write_script(
    dir.path(),
    "failing-spam-ffmpeg",
    "#!/bin/sh\n\
     echo 'first fatal line' >&2\n\
     dd if=/dev/zero bs=4096 count=32 2>/dev/null | tr '\\0' 'E' >&2\n\
     exit 1\n",
  );
  let mut shell = Harness::new(Config {
    ffmpeg: failing_spam,
    ..offline()
  });
  let logs = watch_logs(|logs| {
    let _window = mount(
      &shell,
      Video::new(clip)
        .decode_size(Some((4, 4)))
        .looping(false)
        .width(40)
        .height(40),
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while !logs().contains("first fatal line") {
      assert!(
        Instant::now() < deadline,
        "failing spammy ffmpeg deadlocked on stderr: {}",
        logs()
      );
      shell.run_until(Instant::now() + Duration::from_millis(20));
    }
  });
  assert!(
    logs.contains("ffmpeg failed: first fatal line"),
    "initial stderr preserved: {logs}"
  );
  shell.settle();
  let wakeups = shell.run_until(Instant::now() + Duration::from_millis(200));
  assert_eq!(wakeups, 1, "idle after failing spammy ffmpeg exits");
}
