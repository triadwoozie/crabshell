//! What an edit does while a shell runs: the handoff to the new one.

use super::*;

#[test]
fn an_edit_starts_the_new_build_beside_the_old_shell_until_it_is_ready() {
  let home = Home::new("reload");
  home.fake_config("stay");
  // An old shell told to exit before the new one is ready exits first.
  std::fs::write(home.config().join("slow"), "").expect("written");
  let supervised = home.supervise();
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  // Two saves close together build once.
  home.edit(|code| code + "// an edit\n");
  std::thread::sleep(Duration::from_millis(50));
  home.edit(|code| code + "// another\n");
  let starts = home.wait_for_starts(2, Duration::from_secs(60));
  assert_eq!(starts.len(), 2, "{starts:?}");
  assert_eq!(starts[1].0, "build");
  let (exited, at) = home.wait_for_exit(Duration::from_secs(5));
  assert_eq!((home.saves(), exited), (vec![first], first));
  assert!(
    at >= starts[1].2,
    "the old shell ran until the new one started"
  );
  let deadline = Instant::now() + Duration::from_secs(5);
  while alive(first) || home.alones().len() < 2 {
    assert!(Instant::now() < deadline, "{:?}", home.alones());
    std::thread::sleep(Duration::from_millis(20));
  }
  let alones = home.alones();
  assert_eq!(alones.len(), 2, "{alones:?}");
  assert_eq!(alones[0].0, first, "alone at once, with no old shell");
  assert_eq!(alones[1].0, starts[1].1);
  assert!(alones[1].1 >= at, "alone once the old shell exited");
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(
    log.contains("asking the shell to save for a reload"),
    "{log}"
  );
  assert_eq!(log.matches("the build took").count(), 2, "{log}");
  assert!(log.contains("reloaded with no gap"), "{log}");
  assert!(
    log.contains("the old shell ended (exit status: 0)"),
    "{log}"
  );
}

#[test]
fn a_shell_that_cant_hand_off_is_ended_without_saving() {
  let home = Home::new("reload-mute");
  home.fake_config("mute");
  let supervised = home.supervise();
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  home.edit(|code| code + "// an edit\n");
  let starts = home.wait_for_starts(2, Duration::from_secs(60));
  assert_eq!(starts.len(), 2, "{starts:?}");
  assert!(home.saves().is_empty(), "nothing saved");
  assert!(!alive(first));
  std::thread::sleep(Duration::from_millis(300));
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(
    log.contains("the shell can't hand off, so it ends without saving"),
    "{log}"
  );
  assert!(log.contains("reloaded with"), "{log}");
  assert!(!log.contains("reloaded with no gap"), "{log}");
}

#[test]
fn a_reload_the_shell_asks_for_starts_the_same_build_again() {
  let home = Home::new("asked-reload");
  home.fake_config("reload");
  let supervised = home.supervise();
  let starts = home.wait_for_starts(2, Duration::from_secs(60));
  assert_eq!(starts.len(), 2, "{starts:?}");
  let (exited, _) = home.wait_for_exit(Duration::from_secs(5));
  assert_eq!((home.saves(), exited), (vec![starts[0].1], starts[0].1));
  std::thread::sleep(Duration::from_millis(300));
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(log.contains("the shell asked for a reload"), "{log}");
  assert!(
    log.contains("nothing in the build changed; starting it again"),
    "{log}"
  );
  assert!(log.contains("reloaded with no gap"), "{log}");
  assert_eq!(home.starts().len(), 2, "asked once");
}

#[test]
fn a_broken_edit_keeps_the_shell_and_says_why() {
  let home = Home::new("broken-edit");
  home.fake_config("stay");
  let bus = PrivateBus::start(&home);
  let supervised = home.supervise_on(Some(&bus));
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  home.edit(|code| code + "fn broken() {\n");
  let notes = bus.wait_for(1, Duration::from_secs(60));
  assert_eq!(notes.len(), 1, "{notes:?}");
  assert_eq!(notes[0].0, "Your Crabshell config didn't build");
  let problem = notes[0].1.clone();
  assert!(alive(first), "the old shell runs on");
  assert_eq!(home.starts().len(), 1);
  // Sending it left nothing that wakes the supervisor.
  std::thread::sleep(Duration::from_millis(500));
  let before = switches(supervised.pid());
  std::thread::sleep(Duration::from_secs(2));
  assert_eq!(switches(supervised.pid()), before, "it woke while idle");

  home.edit(|code| code.replace("fn broken() {\n", ""));
  let starts = home.wait_for_starts(2, Duration::from_secs(60));
  assert_eq!(starts.len(), 2, "fixing it reloads");
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(log.contains("the running shell stays"), "{log}");
  assert!(is_compiler_error(&log, &problem), "{problem:?}\n{log}");
}

#[test]
fn edits_that_change_nothing_dont_reload() {
  let home = Home::new("no-change");
  home.fake_config("stay");
  let supervised = home.supervise();
  home.wait_for_starts(1, Duration::from_secs(60));
  // Not the config's sources: no build at all.
  std::fs::write(home.config().join("notes.txt"), "mine").expect("written");
  std::fs::write(home.config().join("src/.main.rs.swp"), "vim").expect("written");
  std::thread::sleep(Duration::from_secs(1));
  // A new directory builds, and so does a file in it once that build is
  // done, but the program stays the same.
  std::fs::create_dir(home.config().join("src/more")).expect("a directory");
  let same = "nothing in the build changed";
  wait_in_log_times(&supervised, same, 1, Duration::from_secs(60));
  std::fs::write(home.config().join("src/more/unused.rs"), "// mine").expect("written");
  wait_in_log_times(&supervised, same, 2, Duration::from_secs(60));
  // Time for a third build, which mustn't come.
  std::thread::sleep(Duration::from_secs(1));
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert_eq!(
    log.matches("the config changed; building it").count(),
    2,
    "{log}"
  );
  assert_eq!(
    log.matches("nothing in the build changed").count(),
    2,
    "{log}"
  );
  assert_eq!(home.starts().len(), 1);
}

#[test]
fn a_shell_that_ignores_save_is_killed_after_5_s() {
  let home = Home::new("deaf");
  home.fake_config("deaf");
  let supervised = home.supervise();
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  home.edit(|code| code + "// an edit\n");
  // Asked after `asked_after` and by `asked_by`, however long the build
  // took.
  let deadline = Instant::now() + Duration::from_secs(60);
  let mut asked_after = Instant::now();
  loop {
    let looked = Instant::now();
    if supervised.log().contains("asking the shell to save") {
      break;
    }
    asked_after = looked;
    assert!(Instant::now() < deadline, "{}", supervised.log());
    std::thread::sleep(Duration::from_millis(10));
  }
  let asked_by = Instant::now();
  // A second edit while the reload waits doesn't put off the kill.
  std::thread::sleep(Duration::from_millis(2500));
  home.edit(|code| code + "// another\n");
  // Killed after `last_alive` and by `dead_by`.
  let mut last_alive = Instant::now();
  loop {
    let looked = Instant::now();
    if !alive(first) {
      break;
    }
    last_alive = looked;
    assert!(Instant::now() < deadline, "{}", supervised.log());
    std::thread::sleep(Duration::from_millis(10));
  }
  let dead_by = Instant::now();
  // The longest and shortest the wait could have been, so a late look
  // can't fail it.
  let longest = dead_by - asked_after;
  let shortest = last_alive.saturating_duration_since(asked_by);
  assert!(longest >= Duration::from_secs(5), "{longest:?}");
  assert!(shortest < Duration::from_millis(7500), "{shortest:?}");
  let starts = home.wait_for_starts(2, Duration::from_secs(60));
  assert_eq!(starts.len(), 2, "{starts:?}");
  assert!(home.saves().is_empty());
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(log.contains("didn't end within 5 s; killing it"), "{log}");
  assert_eq!(log.matches("asking the shell to save").count(), 1, "{log}");
  assert_eq!(log.matches("the build took").count(), 3, "{log}");
}

#[test]
fn an_edit_replaces_a_crashing_shell_at_once() {
  let home = Home::new("fix-crash");
  home.fake_config("crash");
  let supervised = home.supervise();
  let starts = home.wait_for_starts(3, Duration::from_secs(60));
  assert_eq!(starts.len(), 3, "{starts:?}");
  // The next restart is due 4 s after the third start. The fix ignores
  // the mode, so its build stays up.
  home.edit(|code| code.replace("\"crash\" =>", "\"crashes\" =>"));
  let starts = home.wait_for_starts(4, Duration::from_secs(60));
  assert_eq!(starts.len(), 4, "{starts:?}");
  let gap = starts[3].2 - starts[2].2;
  // The restart that was due doesn't start another.
  std::thread::sleep(Duration::from_millis(4500 - gap.min(4500) as u64 + 500));
  assert_eq!(home.starts().len(), 4, "{:?}", home.starts());
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
}

/// Reloads just before the old shell turns 60 s old, so its healthy
/// timer fires after the new build replaced it on disk.
#[test]
#[ignore = "waits 60 s"]
fn a_reload_never_keeps_the_new_build_before_it_runs() {
  let home = Home::new("reload-at-60");
  home.fake_config("deaf");
  let supervised = home.supervise();
  home.wait_for_starts(1, Duration::from_secs(60));
  let program = home.0.join("cache/crabshell/target/debug/fake-shell");
  let old = std::fs::read(&program).expect("built");
  std::thread::sleep(Duration::from_secs(57));
  // A change to the program's bytes, which a comment wouldn't make.
  home.edit(|code| code.replace("expect(\"a record\")", "expect(\"the record\")"));
  let starts = home.wait_for_starts(2, Duration::from_secs(60));
  assert_eq!(starts.len(), 2, "{starts:?}");
  let kept = std::fs::read(home.0.join("cache/crabshell/last-good")).expect("kept");
  assert!(kept == old, "last-good is the program that ran 60 s");
  assert!(kept != std::fs::read(&program).expect("rebuilt"));
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
}

#[test]
fn stopping_during_a_reload_ends_both() {
  let home = Home::new("stop-reload");
  home.fake_config("deaf");
  let supervised = home.supervise();
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  home.edit(|code| code + "// an edit\n");
  // The build is done and the reload waits on a shell that won't save.
  wait_in_log(
    &supervised,
    "asking the shell to save",
    Duration::from_secs(60),
  );
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(60));
  assert_eq!(code, Some(0), "{log}");
  // Ended by SIGTERM, before a 5 s kill.
  assert!(!log.contains("killing it"), "{log}");
  assert!(!alive(first));
  assert_eq!(home.starts().len(), 1, "the new build never started");
}

#[test]
fn a_write_through_a_symlink_rebuilds() {
  let home = Home::new("symlink");
  home.fake_config("stay");
  let elsewhere = home.0.join("elsewhere");
  std::fs::create_dir(&elsewhere).expect("a directory");
  std::fs::write(elsewhere.join("linked.rs"), "// mine").expect("written");
  std::os::unix::fs::symlink(
    elsewhere.join("linked.rs"),
    home.config().join("src/linked.rs"),
  )
  .expect("a link");
  let supervised = home.supervise();
  home.wait_for_starts(1, Duration::from_secs(60));
  std::fs::write(elsewhere.join("linked.rs"), "// changed").expect("written");
  std::thread::sleep(Duration::from_millis(1500));
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert_eq!(
    log.matches("the config changed; building it").count(),
    1,
    "{log}"
  );
}

#[test]
fn an_edit_during_the_first_build_rebuilds() {
  let home = Home::new("edit-while-building");
  home.fake_config("stay");
  // A build script that holds the first build up for 3 s.
  std::fs::write(
    home.config().join("build.rs"),
    "fn main() {\n  println!(\"cargo::rerun-if-changed=build.rs\");\n  \
     std::thread::sleep(std::time::Duration::from_secs(3));\n}\n",
  )
  .expect("written");
  let supervised = home.supervise();
  std::thread::sleep(Duration::from_millis(1500));
  home.edit(|code| code + "// an edit\n");
  let starts = home.wait_for_starts(1, Duration::from_secs(60));
  assert_eq!(starts.len(), 1);
  std::thread::sleep(Duration::from_millis(1500));
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(
    log.contains("the config changed; building it"),
    "the edit was missed: {log}"
  );
}

#[test]
fn a_new_build_that_crashes_before_ready_leaves_the_old_shell_running() {
  let home = Home::new("crash-before-ready");
  home.fake_config("stay");
  let bus = PrivateBus::start(&home);
  let supervised = home.supervise_on(Some(&bus));
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  let crash = "fn main() {\n  std::process::exit(3);";
  home.edit(|code| code.replacen("fn main() {", crash, 1));
  let notes = bus.wait_for(1, Duration::from_secs(60));
  assert_eq!(notes.len(), 1, "{notes:?}");
  assert_eq!(notes[0].0, "Your Crabshell config didn't start");
  assert!(notes[0].1.contains("exit status: 3"), "{notes:?}");
  assert!(alive(first), "the old shell runs on");
  assert_eq!(home.saves(), [first]);
  // The fix reloads the old shell, which was still the running one.
  home.edit(|code| code.replacen(crash, "fn main() {", 1));
  let starts = home.wait_for_starts(2, Duration::from_secs(60));
  assert_eq!(starts.len(), 2, "{starts:?}");
  assert_eq!(home.wait_for_exit(Duration::from_secs(5)).0, first);
  std::thread::sleep(Duration::from_millis(300));
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(log.contains("so the old shell stays"), "{log}");
  assert_eq!(log.matches("reloaded with no gap").count(), 1, "{log}");
}

#[test]
fn stopping_while_the_new_shell_starts_ends_both() {
  let home = Home::new("stop-swap");
  home.fake_config("stay");
  let supervised = home.supervise();
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  // The new build never says ready, so the old one stays beside it.
  let hang = "fn main() {\n  std::thread::sleep(std::time::Duration::from_secs(3600));";
  home.edit(|code| code.replacen("fn main() {", hang, 1));
  let deadline = Instant::now() + Duration::from_secs(60);
  while home.saves().is_empty() {
    assert!(Instant::now() < deadline, "no save");
    std::thread::sleep(Duration::from_millis(50));
  }
  std::thread::sleep(Duration::from_millis(300));
  let pid = supervised.pid();
  let children = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"))
    .expect("the supervisor's children");
  let children: Vec<u32> = children
    .split_whitespace()
    .map(|child| child.parse().expect("a pid"))
    .collect();
  assert_eq!(children.len(), 2, "both shells run: {children:?}");
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(!alive(first), "{log}");
  assert!(children.iter().all(|&child| !alive(child)), "{log}");
}

/// A `main` that sleeps before it connects, so the build never says ready.
const HANG: &str = "fn main() {\n  std::thread::sleep(std::time::Duration::from_secs(3600));";

#[test]
fn a_new_build_never_ready_is_killed_after_10_s_and_the_old_shell_stays() {
  let home = Home::new("never-ready");
  home.fake_config("stay");
  let bus = PrivateBus::start(&home);
  let supervised = home.supervise_on(Some(&bus));
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  home.edit(|code| code.replacen("fn main() {", HANG, 1));
  wait_in_log(
    &supervised,
    "starting the new build beside it",
    Duration::from_secs(60),
  );
  let started = Instant::now();
  let notes = bus.wait_for(1, Duration::from_secs(30));
  let waited = started.elapsed();
  assert!(
    (Duration::from_secs(9)..Duration::from_secs(13)).contains(&waited),
    "{waited:?}"
  );
  assert_eq!(notes[0].0, "Your Crabshell config didn't start");
  assert!(notes[0].1.contains("wasn't ready within 10 s"), "{notes:?}");
  assert!(alive(first), "the old shell runs on");
  // A fix reloads it as usual.
  home.edit(|code| code.replacen(HANG, "fn main() {", 1));
  let starts = home.wait_for_starts(2, Duration::from_secs(60));
  assert_eq!(starts.len(), 2, "{starts:?}");
  assert_eq!(home.wait_for_exit(Duration::from_secs(5)).0, first);
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(log.contains("killing it"), "{log}");
}

#[test]
fn an_edit_while_the_new_shell_starts_replaces_it_beside_the_old_one() {
  let home = Home::new("replace-starting");
  home.fake_config("stay");
  let supervised = home.supervise();
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  home.edit(|code| code.replacen("fn main() {", HANG, 1));
  wait_in_log(
    &supervised,
    "starting the new build beside it",
    Duration::from_secs(60),
  );
  home.edit(|code| code.replacen(HANG, "fn main() {", 1));
  let starts = home.wait_for_starts(2, Duration::from_secs(60));
  assert_eq!(starts.len(), 2, "{starts:?}");
  assert_eq!(home.wait_for_exit(Duration::from_secs(5)).0, first);
  std::thread::sleep(Duration::from_millis(300));
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(
    log.contains("ending the new shell, which isn't ready yet"),
    "{log}"
  );
  assert!(log.contains("ended for a newer build"), "{log}");
  assert!(!log.contains("so the old shell stays"), "{log}");
  // The ended shell read what it saved, so it saved again for the next.
  assert_eq!(home.saves(), [first, first]);
  assert_eq!(home.besides(), [starts[1].1], "started beside the old one");
}

/// A program the shell started connects and says `ready` in its place:
/// the kernel says who connected, so it doesn't count.
#[test]
fn a_connection_from_another_process_isnt_the_shells() {
  let home = Home::new("stray");
  home.fake_config("stray");
  let supervised = home.supervise();
  wait_in_log(&supervised, "the build took", Duration::from_secs(60));
  std::thread::sleep(Duration::from_millis(1500));
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(!log.contains("the shell is ready"), "{log}");
}

#[test]
fn a_new_build_that_dies_right_after_connecting_leaves_the_old_shell() {
  let home = Home::new("dies-connected");
  home.fake_config("stay");
  let supervised = home.supervise();
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  let late = "  if mode.trim() != \"late\" {";
  let dies = "  std::process::exit(4);\n  if mode.trim() != \"late\" {";
  home.edit(|code| code.replacen(late, dies, 1));
  wait_in_log(
    &supervised,
    "so the old shell stays",
    Duration::from_secs(60),
  );
  assert!(alive(first), "the old shell runs on");
  // The old shell's connection is still its own: a fix reloads it.
  home.edit(|code| code.replacen(dies, late, 1));
  let starts = home.wait_for_starts(2, Duration::from_secs(60));
  assert_eq!(starts.len(), 2, "{starts:?}");
  assert_eq!(home.wait_for_exit(Duration::from_secs(5)).0, first);
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(log.contains("exit status: 4"), "{log}");
}

/// The supervisor's children: the shells running.
fn shells(supervised: &common::Supervised) -> Vec<u32> {
  let pid = supervised.pid();
  let children = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"))
    .expect("the supervisor's children");
  children
    .split_whitespace()
    .map(|child| child.parse().expect("a pid"))
    .collect()
}

/// The old shell crashes while the new one starts slowly: the new one is
/// the only shell then, and isn't killed for being late.
#[test]
fn a_new_shell_left_alone_by_a_crash_is_never_late() {
  let home = Home::new("old-crashes");
  home.fake_config("stay");
  let supervised = home.supervise();
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  home.edit(|code| code.replacen("fn main() {", HANG, 1));
  wait_in_log(
    &supervised,
    "starting the new build beside it",
    Duration::from_secs(60),
  );
  std::thread::sleep(Duration::from_millis(300));
  let new: Vec<u32> = shells(&supervised)
    .into_iter()
    .filter(|&pid| pid != first)
    .collect();
  assert_eq!(new.len(), 1, "{new:?}");
  let killed = std::process::Command::new("kill")
    .args(["-KILL", &first.to_string()])
    .status()
    .expect("kill runs");
  assert!(killed.success());
  std::thread::sleep(Duration::from_secs(12));
  assert!(alive(new[0]), "the new shell runs on");
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(log.contains("the old shell ended"), "{log}");
  assert!(!log.contains("wasn't ready"), "{log}");
}

/// The new build can't start, so the old shell stays; nothing ends it 10 s
/// later for a new shell that never came.
#[test]
fn a_new_build_that_cant_start_leaves_the_old_shell_for_good() {
  let home = Home::new("cant-start");
  home.fake_config("stay");
  let bus = PrivateBus::start(&home);
  let supervised = home.supervise_on(Some(&bus));
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  // A linker that writes a program whose interpreter doesn't exist, so
  // starting it fails.
  let linker = home.0.join("bad-linker");
  write_program(
    &linker,
    "#!/bin/sh\nwhile [ $# -gt 0 ]; do [ \"$1\" = -o ] && out=$2; shift; done\n\
     printf '#!/nonexistent/crabshell-test\\n' > \"$out\"\nchmod +x \"$out\"\n",
  );
  std::fs::create_dir_all(home.config().join(".cargo")).expect("a directory");
  std::fs::write(
    home.config().join(".cargo/config.toml"),
    format!(
      "[build]\nrustflags = [\"-C\", \"linker={}\"]\n",
      linker.display()
    ),
  )
  .expect("written");
  home.edit(|code| code + "// an edit\n");
  let notes = bus.wait_for(1, Duration::from_secs(120));
  assert_eq!(notes[0].0, "Your Crabshell config didn't start");
  assert!(notes[0].1.contains("didn't start"), "{notes:?}");
  std::thread::sleep(Duration::from_secs(12));
  assert!(alive(first), "the old shell runs on");
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(!log.contains("wasn't ready"), "{log}");
  assert!(!log.contains("killing it"), "{log}");
}

/// A `main` that becomes a process ignoring SIGTERM, as a shell whose loop
/// is stuck would.
const DEAF_HANG: &str = "fn main() {\n  use std::os::unix::process::CommandExt;\n  \
  let _ = std::process::Command::new(\"sh\").args([\"-c\", \"trap '' TERM; exec sleep 3600\"]).exec();";

/// The old shell crashes while the new one, which ignores SIGTERM, is
/// being replaced: the new one is still killed, and the newest build
/// starts at once, not as a crash's restart.
#[test]
fn a_shell_being_replaced_is_killed_and_the_newest_starts_when_the_old_one_crashes() {
  let home = Home::new("replaced-alone");
  home.fake_config("stay");
  let supervised = home.supervise();
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  home.edit(|code| code.replacen("fn main() {", DEAF_HANG, 1));
  wait_in_log(
    &supervised,
    "starting the new build beside it",
    Duration::from_secs(60),
  );
  home.edit(|code| code.replacen(DEAF_HANG, "fn main() {", 1));
  wait_in_log(
    &supervised,
    "ending the new shell, which isn't ready yet",
    Duration::from_secs(60),
  );
  let killed = std::process::Command::new("kill")
    .args(["-KILL", &first.to_string()])
    .status()
    .expect("kill runs");
  assert!(killed.success());
  let starts = home.wait_for_starts(2, Duration::from_secs(15));
  assert_eq!(starts.len(), 2, "{starts:?}\n{}", supervised.log());
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(log.contains("which starts now"), "{log}");
  assert!(!log.contains("starting it again in"), "not a crash: {log}");
}

/// Told to stop, the supervisor ends a shell that ignores SIGTERM 5 s
/// later, rather than waiting on it.
#[test]
fn a_shell_that_ignores_sigterm_is_killed_when_run_stops() {
  let home = Home::new("deaf-stop");
  home.fake_config("stay");
  home.edit(|code| code.replacen("fn main() {", DEAF_HANG, 1));
  let supervised = home.supervise();
  wait_in_log(&supervised, "the build took", Duration::from_secs(60));
  std::thread::sleep(Duration::from_millis(500));
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(8));
  assert_eq!(code, Some(0), "{log}");
  assert!(log.contains("killing it"), "{log}");
}
