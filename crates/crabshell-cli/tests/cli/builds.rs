//! Builds in the background, and edits made while one runs.

use super::*;

/// With a saved `last-good`, `crabshell run` starts it immediately instead
/// of waiting for Cargo, then reloads into the new build once Cargo ends.
#[test]
fn last_good_starts_while_the_first_build_runs_and_reloads_when_it_differs() {
  let home = Home::new("run-fast-last-good");
  home.fake_config("stay");
  home.build_waits();
  home.fake_last_good();
  let supervised = home.supervise();
  let first = home.wait_for_starts(1, Duration::from_secs(60));
  assert_eq!(first[0].0, "last-good", "started before the build ended");
  home.let_the_build_end();
  let both = home.wait_for_starts(2, Duration::from_secs(60));
  assert_eq!(both[1].0, "build");
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(log.contains("the build took"), "{log}");
}

/// When `last-good` already matches the binary Cargo produces, the running
/// shell stays up without a redundant reload.
#[test]
fn last_good_stays_running_when_the_first_build_matches_it() {
  use std::os::unix::fs::MetadataExt;

  let home = Home::new("run-matching-last-good");
  home.fake_config("stay");
  let first_run = home.supervise();
  home.wait_for_starts(1, Duration::from_secs(60));
  first_run.signal("-TERM");
  let (code, log) = first_run.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");

  let program = home.0.join("cache/crabshell/target/debug/fake-shell");
  let last_good = home.0.join("cache/crabshell/last-good");
  let meta = std::fs::metadata(&program).expect("the built program");
  std::fs::copy(&program, &last_good).expect("copied to last-good");
  std::fs::write(
    home.0.join("cache/crabshell/last-good.stamp"),
    format!(
      "{} {} {} {} {}\n",
      meta.dev(),
      meta.ino(),
      meta.len(),
      meta.mtime(),
      meta.mtime_nsec()
    ),
  )
  .expect("stamped");
  let _ = std::fs::remove_file(home.config().join("starts"));

  let supervised = home.supervise();
  let starts = home.wait_for_starts(1, Duration::from_secs(10));
  assert_eq!(starts[0].0, "last-good");
  wait_in_log(
    &supervised,
    "the build matches last-good; the running shell stays",
    Duration::from_secs(60),
  );
  std::thread::sleep(Duration::from_millis(500));
  assert_eq!(home.starts().len(), 1, "must not reload an identical build");
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
}

/// An edit saved while the background first build runs is not lost.
#[test]
fn an_edit_during_the_background_first_build_rebuilds() {
  let home = Home::new("run-edit-bg-build");
  home.fake_config("stay");
  home.build_waits();
  home.fake_last_good();
  let supervised = home.supervise();
  let first = home.wait_for_starts(1, Duration::from_secs(60));
  assert_eq!(first[0].0, "last-good");
  std::thread::sleep(Duration::from_millis(800));
  home.edit(|code| code + "// edited during first build\n");
  home.let_the_build_end();
  let both = home.wait_for_starts(2, Duration::from_secs(60));
  assert_eq!(both[1].0, "build");
  // Once the files have settled.
  let rebuilding = "the config changed; building it";
  wait_in_log(&supervised, rebuilding, Duration::from_secs(60));
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
}

/// A running fake whose builds take `seconds` more from now on, and one
/// started by an edit.
fn during_a_slow_rebuild(home: &Home, seconds: u32) -> (common::Supervised, u32) {
  home.fake_config("stay");
  std::fs::write(
    home.config().join("build.rs"),
    format!(
      "fn main() {{\n  println!(\"cargo::rerun-if-changed=src/main.rs\");\n  \
       if std::path::Path::new(\"slow-build\").exists() {{\n    \
       std::thread::sleep(std::time::Duration::from_secs({seconds}));\n  }}\n}}\n"
    ),
  )
  .expect("a build script");
  let supervised = home.supervise();
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  std::fs::write(home.config().join("slow-build"), "").expect("written");
  home.edit(|code| code + "// one\n");
  wait_in_log(
    &supervised,
    "the config changed; building it",
    Duration::from_secs(10),
  );
  (supervised, first)
}

/// The supervisor stays awake to its shell and to signals while cargo runs.
#[test]
fn a_crash_and_a_stop_during_a_rebuild_dont_wait_for_it() {
  let home = Home::new("crash-while-rebuilding");
  // Longer than a busy machine takes to restart the shell.
  let (supervised, first) = during_a_slow_rebuild(&home, 30);
  let kill = |signal: &str, pid: u32| {
    let sent = Command::new("kill")
      .args([signal, &pid.to_string()])
      .status();
    assert!(sent.expect("kill runs").success());
  };
  kill("-KILL", first);
  let starts = home.wait_for_starts(2, Duration::from_secs(60));
  assert_eq!(starts.len(), 2, "{starts:?}");
  let built = "the build took";
  assert_eq!(supervised.log().matches(built).count(), 1, "still building");
  // A paused shell acts on SIGTERM late, so cargo ends before it.
  kill("-STOP", starts[1].1);
  // `kill` returns before the shell stops, and a SIGTERM that lands first
  // ends it.
  let status = format!("/proc/{}/status", starts[1].1);
  let deadline = Instant::now() + Duration::from_secs(10);
  while !std::fs::read_to_string(&status)
    .expect("the shell runs")
    .contains("State:\tT")
  {
    assert!(Instant::now() < deadline, "the shell never stopped");
    std::thread::sleep(Duration::from_millis(5));
  }
  supervised.signal("-TERM");
  std::thread::sleep(Duration::from_millis(500));
  kill("-CONT", starts[1].1);
  let (code, log) = supervised.wait(Duration::from_secs(2));
  assert_eq!(code, Some(0), "{log}");
  assert_eq!(log.matches(built).count(), 1, "stopped mid-build: {log}");
}

/// An edit saved just before `crabshell use` asks is built first, so its
/// outcome isn't taken for the switch's.
#[test]
fn a_report_asked_right_after_an_edit_is_for_the_build_after_it() {
  let home = Home::new("report-after-edit");
  home.fake_config("stay");
  let supervised = home.supervise();
  home.wait_for_starts(1, Duration::from_secs(60));
  // The first build is cached once the shell is up; an edit before would
  // keep it out.
  let cached = || {
    let bins = std::fs::read_dir(home.0.join("cache/crabshell/bins"));
    bins.is_ok_and(|bins| {
      bins
        .flatten()
        .any(|bin| !bin.file_name().to_string_lossy().starts_with('.'))
    })
  };
  let deadline = Instant::now() + Duration::from_secs(20);
  while !cached() {
    assert!(Instant::now() < deadline, "{}", supervised.log());
    std::thread::sleep(Duration::from_millis(20));
  }
  home.edit(|code| code + "fn broken() {\n");
  let waiting = ask_for_the_build(&home, &supervised);
  let log = supervised.log();
  assert!(log.contains("the running shell stays"), "{log}");
  home.edit(|code| code.replace("fn broken() {\n", "// fixed\n"));
  assert_eq!(outcome(waiting), "reloaded\n");
  // Back to the first build, which the binary cache has: no cargo runs.
  home.edit(|code| code.replace("// fixed\n", ""));
  let waiting = ask_for_the_build(&home, &supervised);
  let log = supervised.log();
  assert!(log.contains("(from cache)"), "{log}");
  drop(waiting);
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
}

/// The stop signals are caught the whole time and never blocked, so one that
/// arrives as a program starts still ends the shell too, and no program
/// inherits them blocked or ignored.
#[test]
fn run_always_catches_its_stop_signals_and_leaves_its_programs_theirs() {
  let home = Home::new("signals");
  home.fake_config("stay");
  let supervised = home.supervise();
  let shell = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  // SIGINT is signal 2 and SIGTERM 15, each one bit of these masks.
  let stop_signals = 1 << 1 | 1 << 14;
  let mask = |pid: u32, name: &str| {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).expect("it runs");
    let line = status.lines().find_map(|line| line.strip_prefix(name));
    let mask = line.expect("a mask").trim_start_matches(':').trim();
    u64::from_str_radix(mask, 16).expect("hex") & stop_signals
  };
  assert_eq!(mask(supervised.pid(), "SigCgt"), stop_signals, "caught");
  for name in ["SigBlk", "SigIgn"] {
    assert_eq!(mask(supervised.pid(), name), 0, "the supervisor's {name}");
    assert_eq!(mask(shell, name), 0, "the shell's {name}");
  }
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(!alive(shell));
}

/// A `cargo update` while cargo compiles is an edit, not cargo's own write
/// of `Cargo.lock`: the config is built again, during the first build and
/// a later one alike, and only once each.
#[test]
fn a_lockfile_edited_while_cargo_compiles_rebuilds() {
  let home = Home::new("lock-while-compiling");
  home.fake_config("stay");
  std::fs::write(
    home.config().join("build.rs"),
    "fn main() {\n  println!(\"cargo::rerun-if-changed=src/main.rs\");\n  \
     std::thread::sleep(std::time::Duration::from_secs(3));\n}\n",
  )
  .expect("a slow build");
  // Cargo writes the lock itself in the first build.
  let lock = home.config().join("Cargo.lock");
  let update = || {
    // The build script runs by now, long after cargo read the lock.
    std::thread::sleep(Duration::from_millis(1500));
    let edited = std::fs::read_to_string(&lock).expect("the lock") + "\n# edited\n";
    std::fs::write(&lock, edited).expect("written");
  };
  let (rebuild, built) = ("the config changed; building it", "the build took");
  let limit = Duration::from_secs(60);
  let supervised = home.supervise();
  wait_in_log(&supervised, "Compiling fake-shell", limit);
  update();
  wait_in_log_times(&supervised, rebuild, 1, limit);
  wait_in_log_times(&supervised, built, 2, limit);

  home.edit(|code| code + "// an edit\n");
  wait_in_log_times(&supervised, rebuild, 2, limit);
  update();
  wait_in_log_times(&supervised, rebuild, 3, limit);
  wait_in_log_times(&supervised, built, 4, limit);
  std::thread::sleep(Duration::from_secs(1));
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert_eq!(log.matches(rebuild).count(), 3, "{log}");
}

/// What was built before a lockfile was edited must not be cached for it.
#[test]
fn a_lockfile_edited_during_the_first_build_doesnt_get_its_binary() {
  let home = Home::new("lock-while-building");
  home.fake_config("stay");
  // The wrapper runs cargo, then waits for the edit and touches the program,
  // as if cargo had linked it after the edit. The rebuild the edit causes
  // waits until the test has looked at the cache.
  let lock = home.config().join("Cargo.lock");
  let made = Command::new("cargo")
    .args(["generate-lockfile", "--offline"])
    .current_dir(home.config())
    .status();
  assert!(made.expect("cargo runs").success());
  let cargo = home.0.join("slow-cargo");
  write_program(
    &cargo,
    &format!(
      "#!/bin/sh\nif [ -e '{0}/edited' ]; then\n  \
       while [ ! -e '{0}/checked' ]; do sleep 0.05; done\n  exec cargo \"$@\"\nfi\n\
       cargo \"$@\" || exit\nsleep 0.2\ntouch '{0}/built'\n\
       while [ ! -e '{0}/edited' ]; do sleep 0.05; done\ntouch '{1}'\n",
      home.0.display(),
      home
        .0
        .join("cache/crabshell/target/debug/fake-shell")
        .display()
    ),
  );
  let mut run = home.command(&["run"], home.0.join("config").to_str().expect("UTF-8"));
  run.env("CARGO", &cargo);
  let supervised = home.spawn_supervisor(run);
  let deadline = Instant::now() + Duration::from_secs(60);
  while !home.0.join("built").exists() {
    assert!(Instant::now() < deadline, "{}", supervised.log());
    std::thread::sleep(Duration::from_millis(20));
  }
  let edited = std::fs::read_to_string(&lock).expect("the lock") + "\n# edited\n";
  std::fs::write(&lock, edited).expect("written");
  std::fs::write(home.0.join("edited"), "").expect("written");
  let limit = Duration::from_secs(60);
  home.wait_for_starts(1, limit);
  wait_in_log(&supervised, "the config changed; building it", limit);
  let bins = home.0.join("cache/crabshell/bins");
  assert!(!bins.exists(), "the old program is kept under the new lock");
  std::fs::write(home.0.join("checked"), "").expect("written");
  wait_in_log(&supervised, "nothing in the build changed", limit);
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
}

/// An edit saved, and a `crabshell use` that asks, while a rebuild runs both
/// wait for it: the edit is built next, and the ask answered after that.
#[test]
fn an_edit_and_a_report_during_a_rebuild_wait_for_it() {
  let home = Home::new("edit-while-rebuilding");
  let (supervised, _) = during_a_slow_rebuild(&home, 4);
  home.edit(|code| code + "// two\n");
  let waiting = ask_for_the_build(&home, &supervised);
  let log = supervised.log();
  assert_eq!(
    log.matches("the config changed; building it").count(),
    2,
    "{log}"
  );
  assert_eq!(log.matches("the build took").count(), 3, "{log}");
  std::fs::remove_file(home.config().join("slow-build")).expect("fast again");
  home.edit(|code| code.replacen("fn main() {", "fn main() {\n  // three", 1));
  assert_eq!(outcome(waiting), "reloaded\n");
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
}

/// `CRABSHELL_BIN_CACHE_MAX=0` disables the binary cache so switching back
/// runs Cargo again and writes nothing into `bins/`.
#[test]
fn bin_cache_can_be_disabled_with_env_var() {
  let home = Home::new("use-bin-cache-off");
  home.fake_config("stay");
  let (wrapper, count_file) = cargo_counter(&home);
  let records = home.0.join("records");
  std::fs::create_dir(&records).expect("records dir");
  let config_home = home.0.join("config");
  let mut run = home.command(&["run"], config_home.to_str().expect("UTF-8"));
  run
    .env("CARGO", &wrapper)
    .env("FAKE_RECORDS", &records)
    .env("CRABSHELL_BIN_CACHE_MAX", "0");
  let supervised = home.spawn_supervisor(run);
  home.wait_for_starts_in(&records, 1, Duration::from_secs(60));

  let theme_a = home.0.join("theme-a");
  let theme_b = home.0.join("theme-b");
  fake_source(&theme_a, &format!("// theme A\n{FAKE_SHELL}"));
  fake_source(&theme_b, &format!("// theme B\n{FAKE_SHELL}"));
  assert!(
    home
      .run(&["use", theme_a.to_str().expect("UTF-8")])
      .status
      .success()
  );
  home.wait_for_starts_in(&records, 2, Duration::from_secs(60));
  std::fs::copy(home.config().join("Cargo.lock"), theme_a.join("Cargo.lock")).expect("lock A");
  assert!(
    home
      .run(&["use", theme_b.to_str().expect("UTF-8")])
      .status
      .success()
  );
  home.wait_for_starts_in(&records, 3, Duration::from_secs(60));
  let before = count_lines(&count_file);
  assert!(
    home
      .run(&["use", theme_a.to_str().expect("UTF-8")])
      .status
      .success()
  );
  home.wait_for_starts_in(&records, 4, Duration::from_secs(60));
  assert_eq!(
    count_lines(&count_file),
    before + 1,
    "cargo must run when cache is disabled"
  );
  assert!(
    !home.0.join("cache/crabshell/bins").exists(),
    "no bins dir created"
  );
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
}
