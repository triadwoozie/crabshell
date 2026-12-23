//! `crabshell use`: backups, the switch and the cached builds.

use super::*;

/// Waits for `pid` to end. After an edit the new shell records its start
/// while the old one is still exiting.
fn wait_until_gone(pid: u32) {
  let deadline = Instant::now() + Duration::from_secs(10);
  while alive(pid) {
    assert!(Instant::now() < deadline, "{pid} still runs");
    std::thread::sleep(Duration::from_millis(20));
  }
}

#[test]
fn cleanup_ignores_names_a_switch_cannot_make() {
  let home = Home::new("cleanup-names");
  let backups = home.0.join(".local/state/crabshell/backups");
  let valid = backups.join("20240229-235959");
  std::fs::create_dir_all(&valid).expect("leap day");
  for name in [
    "99999999-999999",
    "20250229-000000",
    "20240431-000000",
    "20241201-240000",
    "20241201-006000",
    "20241201-000060",
    "20240229-235959-0",
    "20240229-235959-1",
    "20240229-235959-02",
  ] {
    std::fs::create_dir(backups.join(name)).expect("unrelated directory");
  }
  let prune = home.run(&["cleanup", "--prune"]);
  assert!(prune.status.success(), "{}", text(&prune.stderr));
  assert_eq!(
    text(&prune.stdout),
    format!("0 bytes\t{} (kept)\n", valid.display())
  );
  assert_eq!(std::fs::read_dir(backups).expect("backups").count(), 10);
}

#[test]
fn cleanup_refuses_to_delete_the_live_config_before_removing_any_backup() {
  let home = Home::new("cleanup-live");
  let backups = home.0.join(".local/state/crabshell/backups");
  let oldest = backups.join("20241201-100000");
  let live = backups.join("20241201-110000/config");
  for dir in [&oldest, &live, &backups.join("20241201-120000")] {
    std::fs::create_dir_all(dir).expect("backup");
  }
  std::fs::create_dir_all(home.config().parent().expect("config home")).expect("config home");
  std::os::unix::fs::symlink(&live, home.config()).expect("live config");
  let prune = home.run(&["cleanup", "--prune"]);
  assert_eq!(prune.status.code(), Some(1), "{}", text(&prune.stderr));
  assert!(oldest.is_dir() && home.config().is_dir());
}

#[test]
fn first_switch_refuses_a_backup_store_inside_the_config() {
  let home = Home::new("use-shared-home");
  let source = home.0.join("source");
  fake_source(&source, "fn main() {}");
  let first = home.run_with(
    &["use", source.to_str().expect("UTF-8")],
    home.0.join(".local/state").to_str().expect("UTF-8"),
  );
  assert_eq!(first.status.code(), Some(1));
  assert!(
    text(&first.stderr).contains("overlaps the active config"),
    "{}",
    text(&first.stderr)
  );
}

#[test]
fn first_switch_creates_the_backup_directory_for_locking() {
  let home = Home::new("use-first");
  let source = home.0.join("source");
  fake_source(&source, "fn main() {}");
  let first = home.run(&["use", source.to_str().expect("UTF-8")]);
  assert!(first.status.success(), "{}", text(&first.stderr));
  assert!(home.0.join(".local/state/crabshell/backups").is_dir());
  assert!(home.backups().is_empty());
}

#[test]
fn cleanup_reports_sizes_and_prunes_only_older_backups() {
  let home = Home::new("cleanup");
  let empty = home.run(&["cleanup", "--prune"]);
  assert!(empty.status.success(), "{}", text(&empty.stderr));
  assert!(text(&empty.stderr).contains("no backups"));

  let backups = home.0.join(".local/state/crabshell/backups");
  let old = backups.join("20261204-153012");
  let second = backups.join("20261204-153012-9");
  let latest = backups.join("20261204-153012-10");
  let partial = backups.join("20261204-153013.partial");
  let unrelated = backups.join("notes");
  for dir in [&old, &second, &latest, &partial, &unrelated] {
    std::fs::create_dir_all(dir.join("src")).expect("backup directory");
  }
  std::fs::write(old.join("src/main.rs"), "old").expect("old config");
  std::fs::write(latest.join("src/main.rs"), "latest").expect("latest config");
  let outside = home.0.join("outside");
  std::fs::create_dir(&outside).expect("outside directory");
  std::fs::write(outside.join("keep"), "outside").expect("outside file");
  std::os::unix::fs::symlink(&outside, old.join("link")).expect("link in backup");
  let linked = backups.join("20261204-153014");
  std::os::unix::fs::symlink(&outside, &linked).expect("link beside backups");

  let preview = home.run(&["cleanup"]);
  assert!(preview.status.success(), "{}", text(&preview.stderr));
  let old_size = 3 + old.join("link").symlink_metadata().expect("link").len();
  assert_eq!(
    text(&preview.stdout),
    format!(
      "{old_size} bytes\t{}\n0 bytes\t{}\n6 bytes\t{} (kept)\n",
      old.display(),
      second.display(),
      latest.display()
    )
  );
  assert!(
    old.exists() && second.exists(),
    "preview keeps every backup"
  );

  let lock = std::fs::File::open(&backups).expect("the backup directory");
  rustix::fs::flock(&lock, rustix::fs::FlockOperation::LockExclusive)
    .expect("a switch in progress");
  let busy = home.run(&["cleanup", "--prune"]);
  assert_eq!(busy.status.code(), Some(1), "{}", text(&busy.stderr));
  assert!(
    old.exists() && second.exists(),
    "a busy backup store is left alone"
  );
  drop(lock);

  for _ in 0..2 {
    let prune = home.run(&["cleanup", "--prune"]);
    assert!(prune.status.success(), "{}", text(&prune.stderr));
    assert!(!old.exists() && !second.exists(), "older backups removed");
    assert!(latest.is_dir() && partial.is_dir() && unrelated.is_dir());
    assert!(linked.is_symlink() && outside.join("keep").is_file());
  }
  let restore = home.run(&["use", "--restore"]);
  assert!(restore.status.success(), "{}", text(&restore.stderr));
  assert_eq!(read(home.config().join("src/main.rs")), "latest");
}

#[test]
fn use_refuses_what_isnt_a_config_and_the_config_itself() {
  let home = Home::new("use-refuse");
  std::fs::create_dir_all(home.config().join("src")).expect("a config");
  std::fs::write(home.config().join("Cargo.toml"), "[package]\n").expect("written");
  std::fs::write(home.config().join("src/main.rs"), "// mine").expect("written");
  let plain = home.0.join("plain");
  std::fs::create_dir_all(plain.join("src")).expect("a crate");
  std::fs::write(
    plain.join("Cargo.toml"),
    "[dependencies]\ncrabshell-services = \"0.13\"\n",
  )
  .expect("written");
  std::fs::write(plain.join("src/main.rs"), "fn main() {}").expect("written");
  fake_source(&home.config().join("inside"), "fn main() {}");
  let config = home.config();
  for (dir, why) in [
    (home.0.join("missing"), "can't read"),
    (plain, "isn't a Crabshell config"),
    (config.clone(), "is the config directory"),
    (config.join("inside"), "is the config directory"),
  ] {
    let done = home.run(&["use", dir.to_str().expect("UTF-8")]);
    assert_eq!(done.status.code(), Some(1), "{dir:?}");
    assert!(
      text(&done.stderr).contains(why),
      "{dir:?}: {}",
      text(&done.stderr)
    );
  }
  let restore = home.run(&["use", "--restore"]);
  assert_eq!(restore.status.code(), Some(1));
  assert!(
    text(&restore.stderr).contains("no backups"),
    "{}",
    text(&restore.stderr)
  );
  assert!(home.run(&["use", "--list"]).status.success());
  for line in [
    &["use"][..],
    &["use", "a", "b"][..],
    &["use", "--list", "a"][..],
  ] {
    assert_eq!(home.run(line).status.code(), Some(2), "{line:?}");
  }
  assert!(home.backups().is_empty(), "nothing backed up");
  assert_eq!(
    read(config.join("src/main.rs")),
    "// mine",
    "nothing changed"
  );
}

#[test]
fn use_backs_up_the_config_and_puts_the_new_one_in_its_place() {
  let home = Home::new("use-switch");
  let config = home.config();
  for dir in ["src/deep", "target", ".git"] {
    std::fs::create_dir_all(config.join(dir)).expect("a config");
  }
  std::fs::write(config.join("Cargo.toml"), "[package]\n").expect("written");
  std::fs::write(config.join("src/main.rs"), "// mine").expect("written");
  std::fs::write(config.join("src/deep/x.rs"), "// deep").expect("written");
  std::fs::write(config.join("notes.txt"), "notes").expect("written");
  std::fs::write(config.join("target/kept"), "build output").expect("written");
  std::fs::write(config.join(".git/HEAD"), "mine").expect("written");
  let source = home.0.join("showcase");
  fake_source(&source, "fn main() {}");
  std::fs::create_dir_all(source.join(".git")).expect("a repo");
  std::fs::write(source.join(".git/HEAD"), "the showcase's").expect("written");
  // Built in: a file a source names, and one the build script reads.
  std::fs::create_dir_all(source.join("src/ui")).expect("a module");
  std::fs::write(
    source.join("src/ui/wall.rs"),
    "const WALL: &[u8] = include_bytes! ( \"../../wall.png\" );",
  )
  .expect("written");
  std::fs::write(source.join("wall.png"), "a picture").expect("written");
  std::fs::write(source.join("build.rs"), "fn main() {}").expect("written");
  std::fs::write(source.join("Cargo.lock"), "# locked").expect("written");
  // Not built from: what a showcase keeps beside its config.
  std::fs::create_dir_all(source.join("captures")).expect("captures");
  std::fs::write(source.join("captures/demo.mp4"), "a video").expect("written");
  std::fs::write(source.join("README.md"), "a showcase").expect("written");

  let done = home.run(&["use", source.to_str().expect("UTF-8")]);
  assert!(done.status.success(), "{}", text(&done.stderr));
  let said = text(&done.stderr);
  assert!(
    said.contains("crabshell: left out README.md, captures; "),
    "{said}"
  );
  assert_eq!(read(config.join("wall.png")), "a picture");
  assert_eq!(read(config.join("build.rs")), "fn main() {}");
  assert_eq!(read(config.join("Cargo.lock")), "# locked");
  assert!(config.join("src/ui/wall.rs").is_file());
  assert!(!config.join("captures").exists(), "the videos stay out");
  assert!(!config.join("README.md").exists());
  assert!(said.contains("crabshell: switched to "), "{said}");
  assert!(
    said.contains("\ncrabshell: no `crabshell run` is running"),
    "{said}"
  );
  assert_eq!(
    read(config.join("Cargo.toml")),
    read(source.join("Cargo.toml"))
  );
  assert_eq!(read(config.join("src/main.rs")), "fn main() {}");
  assert_eq!(read(config.join("assets/wall.txt")), "a wallpaper");
  assert!(config.join("crabshell/src/lib.rs").is_file());
  assert!(
    !config.join("notes.txt").exists(),
    "what the new config lacks goes"
  );
  assert!(!config.join("src/deep").exists());
  assert!(!config.join("target/junk").exists(), "target isn't copied");
  assert_eq!(
    read(config.join("target/kept")),
    "build output",
    "nor replaced"
  );
  assert_eq!(read(config.join(".git/HEAD")), "mine", "nor .git");
  let mut left: Vec<String> = std::fs::read_dir(&config)
    .expect("the config")
    .flatten()
    .map(|entry| entry.file_name().to_string_lossy().into_owned())
    .collect();
  left.sort();
  assert_eq!(
    left,
    [
      ".git",
      "Cargo.lock",
      "Cargo.toml",
      "assets",
      "build.rs",
      "crabshell",
      "src",
      "target",
      "wall.png"
    ]
  );

  let backups = home.backups();
  assert_eq!(backups.len(), 1, "{backups:?}");
  assert_eq!(read(backups[0].join("src/main.rs")), "// mine");
  assert_eq!(read(backups[0].join("src/deep/x.rs")), "// deep");
  assert_eq!(read(backups[0].join("notes.txt")), "notes");
  assert!(!backups[0].join("target").exists(), "without target/");
  let list = home.run(&["use", "--list"]);
  assert_eq!(text(&list.stdout), format!("{}\n", backups[0].display()));

  let restored = home.run(&["use", "--restore"]);
  assert!(restored.status.success(), "{}", text(&restored.stderr));
  assert_eq!(read(config.join("src/main.rs")), "// mine");
  assert_eq!(read(config.join("src/deep/x.rs")), "// deep");
  assert_eq!(read(config.join("notes.txt")), "notes");
  assert!(!config.join("assets").exists());
  // What it replaced is backed up too, so a second --restore goes back.
  let backups = home.backups();
  assert_eq!(backups.len(), 2, "{backups:?}");
  assert_eq!(read(backups[1].join("src/main.rs")), "fn main() {}");
}

/// `src` moves last, and a read-only one can't move, so everything else is
/// already swapped when it fails.
#[test]
fn use_puts_the_old_config_back_when_the_swap_fails() {
  use std::os::unix::fs::PermissionsExt;
  let home = Home::new("use-rollback");
  let config = home.config();
  std::fs::create_dir_all(config.join("src")).expect("a config");
  std::fs::write(config.join("Cargo.toml"), "[package]\n").expect("written");
  std::fs::write(config.join("src/main.rs"), "// mine").expect("written");
  std::fs::write(config.join("notes.txt"), "notes").expect("written");
  let mode = |mode| {
    std::fs::set_permissions(config.join("src"), std::fs::Permissions::from_mode(mode))
      .expect("its mode");
  };
  mode(0o555);
  let source = home.0.join("showcase");
  fake_source(&source, "fn main() {}");
  let done = home.run(&["use", source.to_str().expect("UTF-8")]);
  mode(0o755);
  let said = text(&done.stderr);
  assert_eq!(done.status.code(), Some(1), "{said}");
  assert!(said.contains("the config you had is in"), "{said}");
  assert_eq!(read(config.join("Cargo.toml")), "[package]\n");
  assert_eq!(read(config.join("src/main.rs")), "// mine");
  assert_eq!(read(config.join("notes.txt")), "notes");
  let mut left: Vec<_> = std::fs::read_dir(&config)
    .expect("the config")
    .flatten()
    .map(|entry| entry.file_name())
    .collect();
  left.sort();
  assert_eq!(
    left,
    ["Cargo.toml", "notes.txt", "src"],
    "nothing left over"
  );
}

#[test]
fn use_puts_a_backup_named_by_its_path_back_whole() {
  let home = Home::new("use-backup-path");
  let config = home.config();
  fake_source(&config, "// mine");
  std::fs::create_dir_all(config.join("pam")).expect("a folder");
  std::fs::write(config.join("pam/lock"), "auth").expect("written");
  std::fs::write(config.join("rustfmt.toml"), "tab_spaces = 2").expect("written");
  let showcase = home.0.join("showcase");
  fake_source(&showcase, "fn main() {}");
  let done = home.run(&["use", showcase.to_str().expect("UTF-8")]);
  assert!(done.status.success(), "{}", text(&done.stderr));
  assert!(!config.join("pam").exists());

  // As `use`'s own advice names it, not as --restore.
  let backup = home.backups().pop().expect("a backup");
  let back = home.run(&["use", backup.to_str().expect("UTF-8")]);
  assert!(back.status.success(), "{}", text(&back.stderr));
  assert!(
    !text(&back.stderr).contains("left out"),
    "{}",
    text(&back.stderr)
  );
  assert_eq!(read(config.join("pam/lock")), "auth");
  assert_eq!(read(config.join("rustfmt.toml")), "tab_spaces = 2");
}

#[test]
fn use_reloads_the_running_shell_and_says_how_it_went() {
  let home = Home::new("use-reload");
  home.fake_config("stay");
  let supervised = home.supervise();
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  let showcase = home.0.join("showcase");
  fake_source(&showcase, FAKE_SHELL);
  let done = home.run(&["use", showcase.to_str().expect("UTF-8")]);
  assert!(
    done.status.success(),
    "{}\n{}",
    text(&done.stderr),
    supervised.log()
  );
  let said = text(&done.stderr);
  assert!(said.contains("\ncrabshell: switched to "), "{said}");
  assert!(said.contains("; the shell runs it now"), "{said}");
  assert!(!alive(first), "the old shell is gone");
  // The new config's own record, since the old one's went with it.
  let second = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  assert!(alive(second));

  let broken = home.0.join("broken");
  fake_source(&broken, "fn main() {");
  let failed = home.run(&["use", broken.to_str().expect("UTF-8")]);
  assert_eq!(failed.status.code(), Some(1), "{}", text(&failed.stdout));
  let said = text(&failed.stderr);
  let problem = said
    .split_once("the new config didn't build: ")
    .and_then(|(_, rest)| rest.lines().next())
    .expect("it says why");
  assert!(is_compiler_error(&supervised.log(), problem), "{said}");
  assert!(
    text(&failed.stderr).contains("use --restore"),
    "{}",
    text(&failed.stderr)
  );
  assert!(alive(second), "the running shell stays");

  let restored = home.run(&["use", "--restore"]);
  assert!(restored.status.success(), "{}", text(&restored.stderr));
  assert!(!alive(second), "replaced by the restored build");
  assert_eq!(read(home.config().join("src/main.rs")), FAKE_SHELL);
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
}

/// With a supervisor in each of two sessions, `use` asks the one on its own
/// display, and any other when none is.
#[test]
fn use_asks_the_supervisor_on_its_own_display() {
  let home = Home::new("use-two-sessions");
  let source = home.0.join("showcase");
  fake_source(&source, "fn main() {}");
  let sockets = home.0.join("run/crabshell");
  std::fs::create_dir_all(&sockets).expect("a runtime directory");
  // Each stands for a supervisor: its pid names the socket, and its
  // environment says the display.
  let mut sessions: Vec<_> = ["wayland-7", "wayland-8", "wayland-9"]
    .into_iter()
    .map(|display| {
      let sleep = Command::new("sleep")
        .arg("60")
        .env("WAYLAND_DISPLAY", display)
        .spawn()
        .expect("sleep starts");
      // The kernel shows no environment until its exec is over.
      let environment = format!("/proc/{}/environ", sleep.id());
      let deadline = Instant::now() + Duration::from_secs(5);
      while !std::fs::read_to_string(&environment).is_ok_and(|all| all.contains(display)) {
        assert!(Instant::now() < deadline, "sleep has no environment");
        std::thread::sleep(Duration::from_millis(1));
      }
      let socket = sockets.join(format!("control-{}.sock", sleep.id()));
      let listener = std::os::unix::net::UnixListener::bind(socket).expect("listening");
      std::thread::spawn(move || {
        for stream in listener.incoming() {
          let mut stream = stream.expect("a client");
          let _ = stream.read_exact(&mut [0; b"report-build\n".len()]);
          let _ = stream.write_all(b"waiting\nunchanged\n");
        }
      });
      (display, sleep)
    })
    .collect();
  let asked = |display: &str| {
    let config_home = home.0.join("config");
    let mut switch = home.command(
      &["use", source.to_str().expect("UTF-8")],
      config_home.to_str().expect("UTF-8"),
    );
    let done = switch.env("WAYLAND_DISPLAY", display).output();
    let done = done.expect("the crabshell binary runs");
    assert!(done.status.success(), "{}", text(&done.stderr));
    text(&done.stderr)
  };
  let said: Vec<String> = sessions.iter().map(|(display, _)| asked(display)).collect();
  // By its path, as `WAYLAND_DISPLAY` may also give it.
  let by_path = asked("/run/user/7/wayland-8");
  let elsewhere = asked("wayland-1");
  for (_, sleep) in &mut sessions {
    sleep.kill().expect("killed");
    sleep.wait().expect("reaped");
  }
  let process = |at: usize| format!("(process {})", sessions[at].1.id());
  for (at, said) in said.iter().enumerate() {
    assert!(said.contains(&process(at)), "{}: {said}", sessions[at].0);
  }
  assert!(by_path.contains(&process(1)), "{by_path}");
  assert!(elsewhere.contains("(process "), "{elsewhere}");
}

/// `use` asks while the supervisor builds: the answer comes once that
/// build is done, and only then are the files switched.
#[test]
fn use_waits_for_a_build_underway_then_switches() {
  let home = Home::new("use-building");
  home.fake_config("stay");
  std::fs::write(
    home.config().join("build.rs"),
    "fn main() {\n  std::thread::sleep(std::time::Duration::from_secs(5));\n}\n",
  )
  .expect("a slow build");
  // Out of the config, as the shell starts while `use` backs that up.
  let records = home.0.join("records");
  std::fs::create_dir(&records).expect("a records directory");
  let mut run = home.command(&["run"], home.0.join("config").to_str().expect("UTF-8"));
  run.env("FAKE_RECORDS", &records);
  let supervised = home.spawn_supervisor(run);
  wait_in_log(&supervised, "Compiling fake-shell", Duration::from_secs(60));
  let showcase = home.0.join("showcase");
  fake_source(&showcase, FAKE_SHELL);
  let done = home.run(&["use", showcase.to_str().expect("UTF-8")]);
  assert!(
    done.status.success(),
    "{}\n{}",
    text(&done.stderr),
    supervised.log()
  );
  assert!(!home.config().join("build.rs").exists(), "switched");
  let log = supervised.log();
  let built = log.find("the build took").expect("the first build");
  let changed = log.find("the config changed").expect("the switch's build");
  assert!(built < changed, "{log}");
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
}

/// `crabshell use` connecting while the background first build runs waits
/// for it before switching files.
#[test]
fn use_waits_for_a_background_first_build_then_switches() {
  let home = Home::new("use-bg-building");
  home.fake_config("stay");
  std::fs::write(
    home.config().join("build.rs"),
    "fn main() {\n  std::thread::sleep(std::time::Duration::from_secs(3));\n}\n",
  )
  .expect("a slow build");
  home.fake_last_good();
  let records = home.0.join("records");
  std::fs::create_dir(&records).expect("a records directory");
  let mut run = home.command(&["run"], home.0.join("config").to_str().expect("UTF-8"));
  run.env("FAKE_RECORDS", &records);
  let supervised = home.spawn_supervisor(run);
  wait_in_log(&supervised, "Compiling fake-shell", Duration::from_secs(60));
  let showcase = home.0.join("showcase");
  fake_source(&showcase, FAKE_SHELL);
  let done = home.run(&["use", showcase.to_str().expect("UTF-8")]);
  assert!(
    done.status.success(),
    "{}\n{}",
    text(&done.stderr),
    supervised.log()
  );
  assert!(!home.config().join("build.rs").exists(), "switched");
  let log = supervised.log();
  let built = log.find("the build took").expect("the first build");
  let changed = log.find("the config changed").expect("the switch's build");
  assert!(built < changed, "{log}");
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
}

/// Switching back to a previously built config via `crabshell use` reuses
/// the content-hashed binary cache without invoking Cargo again, and
/// intermediate live edits do not evict other cached themes.
#[test]
fn use_reuses_cached_binary_when_switching_back() {
  let home = Home::new("use-bin-cache");
  home.fake_config("stay");
  let (wrapper, count_file) = cargo_counter(&home);
  let records = home.0.join("records");
  std::fs::create_dir(&records).expect("records dir");
  let config_home = home.0.join("config");
  let mut run = home.command(&["run"], config_home.to_str().expect("UTF-8"));
  run
    .env("CARGO", &wrapper)
    .env("FAKE_RECORDS", &records)
    .env("CRABSHELL_BIN_CACHE_MAX", "2");
  let supervised = home.spawn_supervisor(run);
  let first = home.wait_for_starts_in(&records, 1, Duration::from_secs(60))[0].1;

  // Build two distinct configs A and B with committed Cargo.lock files.
  let theme_a = home.0.join("theme-a");
  let theme_b = home.0.join("theme-b");
  fake_source(&theme_a, &format!("// theme A\n{FAKE_SHELL}"));
  fake_source(&theme_b, &format!("// theme B\n{FAKE_SHELL}"));

  // Switch to A (cache miss -> builds once and caches A).
  let sw_a1 = home.run(&["use", theme_a.to_str().expect("UTF-8")]);
  assert!(
    sw_a1.status.success(),
    "{}\n{}",
    text(&sw_a1.stderr),
    supervised.log()
  );
  let pid_a1 = home.wait_for_starts_in(&records, 2, Duration::from_secs(60))[1].1;
  assert!(!alive(first));
  std::fs::copy(home.config().join("Cargo.lock"), theme_a.join("Cargo.lock")).expect("lock A");

  // Switch to B (cache miss -> builds once and caches B).
  let sw_b1 = home.run(&["use", theme_b.to_str().expect("UTF-8")]);
  assert!(
    sw_b1.status.success(),
    "{}\n{}",
    text(&sw_b1.stderr),
    supervised.log()
  );
  let pid_b1 = home.wait_for_starts_in(&records, 3, Duration::from_secs(60))[2].1;
  assert!(!alive(pid_a1));
  std::fs::copy(home.config().join("Cargo.lock"), theme_b.join("Cargo.lock")).expect("lock B");

  // Two throwaway live edits on B must NOT evict A from the 2-slot cache.
  std::fs::write(
    home.config().join("src/main.rs"),
    format!("// theme B tweak 1\n{FAKE_SHELL}"),
  )
  .expect("edit 1");
  let pid_b_edit1 = home.wait_for_starts_in(&records, 4, Duration::from_secs(60))[3].1;
  wait_until_gone(pid_b1);
  std::fs::write(
    home.config().join("src/main.rs"),
    format!("// theme B tweak 2\n{FAKE_SHELL}"),
  )
  .expect("edit 2");
  let pid_b_edit2 = home.wait_for_starts_in(&records, 5, Duration::from_secs(60))[4].1;
  wait_until_gone(pid_b_edit1);

  let builds_before_cached_switches = count_lines(&count_file);

  // Switch back to A -> MUST still hit binary cache (0 new Cargo invocations)!
  // Meanwhile, `wants_report` caches the final tweaked B before replacing it.
  let sw_a2 = home.run(&["use", theme_a.to_str().expect("UTF-8")]);
  assert!(
    sw_a2.status.success(),
    "{}\n{}",
    text(&sw_a2.stderr),
    supervised.log()
  );
  assert!(
    text(&sw_a2.stderr).contains("the shell runs it now"),
    "{}",
    text(&sw_a2.stderr)
  );
  let pid_a2 = home.wait_for_starts_in(&records, 6, Duration::from_secs(10))[5].1;
  assert!(!alive(pid_b_edit2), "tweaked B replaced by cached theme A");

  // Restore (back to tweaked B) -> MUST also hit binary cache (0 new Cargo invocations)!
  let sw_b2 = home.run(&["use", "--restore"]);
  assert!(
    sw_b2.status.success(),
    "{}\n{}",
    text(&sw_b2.stderr),
    supervised.log()
  );
  assert!(
    text(&sw_b2.stderr).contains("the shell runs it now"),
    "{}",
    text(&sw_b2.stderr)
  );
  let pid_b2 = home.wait_for_starts_in(&records, 7, Duration::from_secs(10))[6].1;
  assert!(!alive(pid_a2), "theme A replaced by cached tweaked B");

  assert_eq!(
    count_lines(&count_file),
    builds_before_cached_switches,
    "cached switches should not invoke cargo:\n{}",
    supervised.log()
  );
  assert!(
    supervised.log().contains("(from cache)"),
    "log should mention cache hit:\n{}",
    supervised.log()
  );
  assert!(alive(pid_b2));

  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
}

/// On startup with `last-good` present, `crabshell run` checks `bins/` before
/// spawning Cargo: it stays on `last-good` in O(1) when `last-good.key` matches,
/// and reloads from the cached binary without Cargo when it differs.
#[test]
fn run_with_last_good_reuses_cached_binary_on_startup() {
  let home = Home::new("startup-bin-cache");
  home.fake_config("stay");
  let (wrapper, count_file) = cargo_counter(&home);
  let records = home.0.join("records");
  std::fs::create_dir(&records).expect("records dir");
  let config_home = home.0.join("config");

  // First run builds and caches the config in `bins/`.
  let mut run1 = home.command(&["run"], config_home.to_str().expect("UTF-8"));
  run1.env("CARGO", &wrapper).env("FAKE_RECORDS", &records);
  let sup1 = home.spawn_supervisor(run1);
  home.wait_for_starts_in(&records, 1, Duration::from_secs(60));
  sup1.signal("-TERM");
  let (code, log) = sup1.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");

  // Find the single cached entry in `bins/` and seed `last-good` with its key.
  let bins = home.0.join("cache/crabshell/bins");
  let entry = std::fs::read_dir(&bins)
    .expect("bins")
    .flatten()
    .find(|e| e.file_name().len() == 64)
    .expect("cached entry");
  let key = entry.file_name().to_string_lossy().into_owned();
  let cached_bin = entry.path().join("fake-shell");
  let last_good = home.0.join("cache/crabshell/last-good");
  std::fs::copy(&cached_bin, &last_good).expect("last-good");
  std::fs::write(
    home.0.join("cache/crabshell/last-good.stamp"),
    "0 0 0 0 0\n",
  )
  .expect("stamp");
  std::fs::write(home.0.join("cache/crabshell/last-good.key"), &key).expect("key");

  let before = count_lines(&count_file);

  // Restart with matching `last-good.key` -> 0 Cargo runs, stays on `last-good`.
  let mut run2 = home.command(&["run"], config_home.to_str().expect("UTF-8"));
  run2.env("CARGO", &wrapper).env("FAKE_RECORDS", &records);
  let sup2 = home.spawn_supervisor(run2);
  wait_in_log(
    &sup2,
    "the build matches last-good; the running shell stays",
    Duration::from_secs(10),
  );
  assert!(sup2.log().contains("(from cache)"), "{}", sup2.log());
  assert_eq!(count_lines(&count_file), before, "no cargo on matching key");
  sup2.signal("-TERM");
  let (code, log) = sup2.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");

  // Change `last-good.key` to a different key -> 0 Cargo runs, reloads to cached binary.
  std::fs::write(home.0.join("cache/crabshell/last-good.key"), "0".repeat(64)).expect("other key");
  let starts_before = home.starts_in(&records).len();
  let mut run3 = home.command(&["run"], config_home.to_str().expect("UTF-8"));
  run3.env("CARGO", &wrapper).env("FAKE_RECORDS", &records);
  let sup3 = home.spawn_supervisor(run3);
  let starts = home.wait_for_starts_in(&records, starts_before + 2, Duration::from_secs(10));
  assert_eq!(starts[starts_before].0, "last-good");
  assert_eq!(starts[starts_before + 1].0, "build");
  assert!(sup3.log().contains("(from cache)"), "{}", sup3.log());
  assert_eq!(
    count_lines(&count_file),
    before,
    "no cargo on cached reload"
  );
  sup3.signal("-TERM");
  let (code, log) = sup3.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
}
