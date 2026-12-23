use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::activate::object_path;
use super::{DesktopEntries, Service, Sources};
use crate::testing::{
  FakeService, Harness, PrivateBus, TempDir, capture_logs, offline, reply, write_program,
};
use crate::{Config, ServicesExt};

/// A user's and a system's `applications` directory, and a `bin` for
/// `PATH`, in a directory of the test's own.
struct Dirs(TempDir);

impl Dirs {
  fn new() -> Dirs {
    let temp = TempDir::new();
    for dir in ["user", "system", "bin"] {
      std::fs::create_dir(temp.path().join(dir)).expect("a directory");
    }
    Dirs(temp)
  }

  fn user(&self) -> PathBuf {
    self.0.path().join("user")
  }

  fn system(&self) -> PathBuf {
    self.0.path().join("system")
  }

  fn bin(&self) -> PathBuf {
    self.0.path().join("bin")
  }

  fn sources(&self) -> Sources {
    Sources {
      dirs: vec![self.user(), self.system()],
      path: vec![self.bin()],
      ..Sources::default()
    }
  }

  /// A program in `bin` that writes its pid, its directory and its
  /// arguments, a line each, to `<name>.out` beside it.
  fn recorder(&self, name: &str) -> (PathBuf, PathBuf) {
    let program = self.bin().join(name);
    write_program(
      &program,
      "#!/bin/sh\n{ echo $$; pwd; printf '%s\\n' \"$@\"; } > \"$0.tmp\" && mv \"$0.tmp\" \"$0.out\"\n",
    );
    let out = self.bin().join(format!("{name}.out"));
    (program, out)
  }
}

/// Writes `text` at `relative` under `dir`, with the directories it needs.
fn write(dir: &Path, relative: &str, text: &str) {
  let path = dir.join(relative);
  let parent = path.parent().expect("a file in a directory");
  std::fs::create_dir_all(parent).expect("its directory");
  std::fs::write(&path, text).expect("a desktop file");
}

/// Like [`write`], but made by a `cp` of its own, so its last close isn't
/// heard later: see [`Writer`](crate::testing::Writer).
fn write_apart(dir: &Path, relative: &str, text: &str) {
  let made = TempDir::new();
  write(made.path(), "file", text);
  let path = dir.join(relative);
  std::fs::create_dir_all(path.parent().expect("a file in a directory")).expect("its directory");
  let copied = std::process::Command::new("cp")
    .arg(made.path().join("file"))
    .arg(path)
    .status();
  assert!(copied.expect("cp runs").success());
}

/// An application named `name` that runs `exec`, and `extra` keys.
fn app(name: &str, exec: &str, extra: &str) -> String {
  format!("[Desktop Entry]\nType=Application\nName={name}\nExec={exec}\n{extra}\n")
}

fn shell(sources: Sources) -> (Harness, DesktopEntries) {
  let shell = Harness::new(Config {
    desktop_entries: sources,
    ..offline()
  });
  let entries = shell.cx.desktop_entries();
  (shell, entries)
}

fn run(shell: &mut Harness, ms: u64) -> usize {
  shell.run_until(Instant::now() + Duration::from_millis(ms))
}

fn ids(entries: &DesktopEntries) -> Vec<String> {
  let apps = entries.applications().get_untracked();
  apps.into_iter().map(|app| app.id).collect()
}

#[test]
fn nothing_is_read_before_the_loop_turns_after_the_first_ask() {
  let dirs = Dirs::new();
  write(&dirs.user(), "a.desktop", &app("A", "a", ""));
  let mut shell = Harness::new(Config {
    desktop_entries: dirs.sources(),
    ..offline()
  });
  let service = shell.cx.service::<Service>().expect("provided");
  run(&mut shell, 50);
  assert!(service.state.borrow().is_none());

  let entries = shell.cx.desktop_entries();
  assert_eq!(ids(&entries), Vec::<String>::new());
  assert!(!service.shared.watcher.is_open());
  run(&mut shell, 50);
  assert_eq!(ids(&entries), ["a"]);
}

#[test]
fn ids_come_from_the_path_and_the_list_is_sorted_by_name() {
  let dirs = Dirs::new();
  write(
    &dirs.user(),
    "kde4/konsole.desktop",
    &app("Konsole", "konsole", ""),
  );
  write(&dirs.user(), "a/b/c.desktop", &app("beta", "c", ""));
  write(&dirs.user(), "notes.txt", &app("Notes", "notes", ""));
  write(&dirs.system(), "x.desktop", &app("Alpha", "x", ""));
  write(&dirs.system(), "w.desktop", &app("alpha", "w", ""));
  // A linked directory is followed, and a link loop read once.
  let elsewhere = dirs.0.path().join("elsewhere");
  write(&elsewhere, "e.desktop", &app("Linked", "e", ""));
  std::os::unix::fs::symlink(&elsewhere, dirs.user().join("linked")).expect("a link");
  std::os::unix::fs::symlink(".", dirs.user().join("loop")).expect("a link");
  let (mut shell, entries) = shell(dirs.sources());
  run(&mut shell, 50);
  assert_eq!(
    ids(&entries),
    ["w", "x", "a-b-c", "kde4-konsole", "linked-e"]
  );
}

#[test]
fn the_first_directory_wins_and_hidden_removes_the_id() {
  let dirs = Dirs::new();
  write(&dirs.user(), "both.desktop", &app("User's", "u", ""));
  write(&dirs.system(), "both.desktop", &app("System's", "s", ""));
  write(
    &dirs.user(),
    "gone.desktop",
    "[Desktop Entry]\nHidden=true\n",
  );
  write(&dirs.system(), "gone.desktop", &app("Gone", "g", ""));
  write(&dirs.system(), "system.desktop", &app("System", "s", ""));
  // Listed twice, it is read once.
  let mut sources = dirs.sources();
  sources.dirs.push(dirs.system());
  let (mut shell, entries) = shell(sources);
  run(&mut shell, 50);
  let apps = entries.applications().get_untracked();
  let names: Vec<_> = apps.iter().map(|app| (&*app.id, &*app.name)).collect();
  assert_eq!(names, [("system", "System"), ("both", "User's")]);
}

#[test]
fn lookup_finds_a_windows_application() {
  let dirs = Dirs::new();
  for (id, extra) in [
    ("foot", ""),
    ("Code", ""),
    ("code", ""),
    ("alpha", ""),
    ("beta", "StartupWMClass=Alpha"),
    ("org.x.Gamma", ""),
    ("delta", "StartupWMClass=gamma"),
    ("org.gnome.Nautilus", ""),
    ("wm", "StartupWMClass=WM-Class-X"),
  ] {
    write(&dirs.user(), &format!("{id}.desktop"), &app(id, id, extra));
  }
  let (mut shell, entries) = shell(dirs.sources());
  run(&mut shell, 50);
  let found = |app_id| entries.lookup(app_id).map(|app| app.id);
  for (app_id, id) in [
    ("foot", "foot"),
    ("FOOT", "foot"),
    ("Code", "Code"),
    ("code", "code"),
    ("ALPHA", "alpha"),
    ("gamma", "delta"),
    ("nautilus", "org.gnome.Nautilus"),
    ("wm-class-x", "wm"),
  ] {
    assert_eq!(found(app_id).as_deref(), Some(id), "{app_id}");
  }
  assert_eq!(found("missing"), None);
  assert_eq!(found(""), None);
}

#[test]
fn a_change_shows_once_the_files_are_still() {
  let dirs = Dirs::new();
  write(&dirs.user(), "a.desktop", &app("A", "a", ""));
  let (mut shell, entries) = shell(dirs.sources());
  run(&mut shell, 50);
  let seen: Rc<RefCell<Vec<Option<String>>>> = Rc::default();
  let (sink, looked) = (Rc::clone(&seen), entries.clone());
  shell.cx.effect(move || {
    let found = looked.lookup("c").map(|app| app.name);
    sink.borrow_mut().push(found);
  });
  crabshell_reactive::Runtime::current().flush();

  write(&dirs.user(), "b.desktop", &app("B", "b", ""));
  run(&mut shell, 60);
  write(&dirs.system(), "c.desktop", &app("C", "c", ""));
  // B's 100 ms have passed, but not C's.
  run(&mut shell, 70);
  assert_eq!(ids(&entries), ["a"]);
  run(&mut shell, 300);
  assert_eq!(ids(&entries), ["a", "b", "c"]);
  assert_eq!(*seen.borrow(), [None, Some("C".to_owned())]);

  // One wakeup for the change, one for the read, one for the end of
  // the run.
  std::fs::remove_file(dirs.user().join("a.desktop")).expect("removed");
  assert!(run(&mut shell, 300) <= 3);
  assert_eq!(ids(&entries), ["b", "c"]);
}

#[test]
fn new_directories_are_watched() {
  let dirs = Dirs::new();
  let later = dirs.0.path().join("later");
  std::fs::create_dir(&later).expect("a directory");
  let sources = Sources {
    dirs: vec![dirs.user(), later.join("applications")],
    ..Sources::default()
  };
  let (mut shell, entries) = shell(sources);
  run(&mut shell, 50);

  std::fs::create_dir(dirs.user().join("sub")).expect("a directory");
  run(&mut shell, 300);
  write(&dirs.user(), "sub/x.desktop", &app("X", "x", ""));
  run(&mut shell, 300);
  assert_eq!(ids(&entries), ["sub-x"]);

  // An `applications` directory made after the first read.
  write(&later, "applications/y.desktop", &app("Y", "y", ""));
  run(&mut shell, 300);
  assert_eq!(ids(&entries), ["sub-x", "y"]);
  write(&later, "applications/z.desktop", &app("Z", "z", ""));
  run(&mut shell, 300);
  assert_eq!(ids(&entries), ["sub-x", "y", "z"]);
}

#[test]
fn an_idle_list_wakes_nothing() {
  let dirs = Dirs::new();
  write(&dirs.user(), "a.desktop", &app("A", "a", ""));
  write(&dirs.user(), "sub/b.desktop", &app("B", "b", ""));
  let (mut shell, entries) = shell(dirs.sources());
  shell.settle();
  assert_eq!(ids(&entries), ["a", "sub-b"]);
  // The one wakeup is the end of the run.
  assert!(run(&mut shell, 2000) <= 1);
}

#[test]
fn a_file_written_in_place_beside_the_entries_reads_nothing() {
  use std::io::Write;
  let dirs = Dirs::new();
  write_apart(&dirs.user(), "a.desktop", &app("A", "a", ""));
  write_apart(&dirs.user(), "mimeapps.list", "");
  let (mut shell, entries) = shell(dirs.sources());
  run(&mut shell, 50);
  assert_eq!(ids(&entries), ["a"]);
  let service = shell.cx.service::<Service>().expect("provided");
  let waiting = || {
    service
      .state
      .borrow()
      .as_ref()
      .is_some_and(|state| state.waiting)
  };
  let path = dirs.user().join("mimeapps.list");
  let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
  file.write_all(b"[Default Applications]\n").unwrap();
  run(&mut shell, 20);
  assert!(!waiting(), "a write that isn't done counts for nothing");
}

#[test]
fn caps_leave_out_what_is_too_big_and_log_once() {
  let dirs = Dirs::new();
  let big = format!("{}# {}\n", app("Big", "big", ""), "x".repeat(70 * 1024));
  write(&dirs.user(), "big.desktop", &big);
  let long = app("Long", "long", &format!("Comment={}", "x".repeat(5000)));
  write(&dirs.user(), "long.desktop", &long);
  for n in 0..super::MAX_ENTRIES {
    write(
      &dirs.user(),
      &format!("many/{n:05}.desktop"),
      &app("Many", "many", ""),
    );
  }
  let logs = capture_logs(|| {
    let (mut shell, entries) = shell(dirs.sources());
    run(&mut shell, 50);
    let apps = entries.applications().get_untracked();
    // Big and long count toward the cap, so the last two are left out.
    assert_eq!(apps.len(), super::MAX_ENTRIES - 1);
    let long = apps
      .iter()
      .find(|app| app.id == "long")
      .expect("long, without its comment");
    assert_eq!(long.comment, "");
    assert!(
      !apps
        .iter()
        .any(|app| app.id == "big" || app.id == "many-many-09999")
    );
    // Read again, logging nothing more.
    write(&dirs.user(), "again.desktop", &app("Again", "again", ""));
    run(&mut shell, 300);
  });
  for line in ["over 64 KiB", "over 4 KiB", "over 10000 desktop entries"] {
    assert_eq!(logs.matches(line).count(), 1, "{line}: {logs}");
  }
}

#[test]
fn launch_runs_the_program_apart_and_reaps_it() {
  let dirs = Dirs::new();
  let (program, out) = dirs.recorder("record");
  let program = program.display();
  let workdir = dirs.0.path().display();
  let extra = format!(
    "Path={workdir}\nActions=second;\n[Desktop Action second]\nName=Second\n\
     Exec=\"{program}\" second %u"
  );
  let exec = format!("\"{program}\" %U --name %c");
  write(
    &dirs.user(),
    "record.desktop",
    &app("Record", &exec, &extra),
  );
  let (mut shell, entries) = shell(dirs.sources());
  run(&mut shell, 50);

  let ran = |shell: &mut Harness| {
    shell.retry_until("the program's output", || out.exists(), |_| {});
    let lines = std::fs::read_to_string(&out).expect("its output");
    std::fs::remove_file(&out).expect("removed");
    let lines: Vec<String> = lines.lines().map(str::to_owned).collect();
    let proc = PathBuf::from(format!("/proc/{}", lines[0]));
    // A zombie would keep its /proc entry.
    shell.retry_until("the reap", || !proc.exists(), |_| {});
    lines[1..].to_vec()
  };
  entries.launch("record");
  assert_eq!(ran(&mut shell), [&*workdir.to_string(), "--name", "Record"]);
  entries.launch_action("record", "second");
  assert_eq!(ran(&mut shell), [&*workdir.to_string(), "second"]);
}

#[test]
fn launch_runs_exactly_the_entrys_command() {
  let dirs = Dirs::new();
  let (program, out) = dirs.recorder("record");
  let (_, terminal_out) = dirs.recorder("xdg-terminal-exec");
  let exec = format!(
    r#""{}" %U "a\\\\b" %i --name=%c %k 100%% 'c d'"#,
    program.display()
  );
  write(
    &dirs.user(),
    "record.desktop",
    &app("Record", &exec, "Icon=rec"),
  );
  let terminal = app("Term", "htop %i -d 10 %F", "Terminal=true");
  write(&dirs.user(), "term.desktop", &terminal);
  let (mut shell, entries) = shell(dirs.sources());
  run(&mut shell, 50);
  let ran = |shell: &mut Harness, out: &Path| {
    shell.retry_until("the program's output", || out.exists(), |_| {});
    let lines = std::fs::read_to_string(out).expect("its output");
    lines.lines().skip(2).map(str::to_owned).collect::<Vec<_>>()
  };

  let command = entries.lookup("record").expect("listed").command;
  let path = dirs.user().join("record.desktop").display().to_string();
  let args = [
    "a\\b",
    "--icon",
    "rec",
    "--name=Record",
    &path,
    "100%",
    "c d",
  ];
  assert_eq!(command[0], program.display().to_string());
  assert_eq!(command[1..], args);
  entries.launch("record");
  assert_eq!(ran(&mut shell, &out), command[1..]);

  let command = entries.lookup("term").expect("listed").command;
  assert_eq!(command, ["htop", "-d", "10"]);
  entries.launch("term");
  assert_eq!(ran(&mut shell, &terminal_out), command);
}

#[test]
fn a_terminal_application_runs_in_xdg_terminal_exec() {
  let dirs = Dirs::new();
  let (_, out) = dirs.recorder("xdg-terminal-exec");
  write(
    &dirs.user(),
    "top.desktop",
    &app("Top", "htop -d 10", "Terminal=true"),
  );
  let (mut shell, entries) = shell(dirs.sources());
  run(&mut shell, 50);
  entries.launch("top");
  shell.retry_until("the terminal's output", || out.exists(), |_| {});
  let lines = std::fs::read_to_string(&out).expect("its output");
  assert_eq!(
    lines.lines().skip(2).collect::<Vec<_>>(),
    ["htop", "-d", "10"]
  );
}

#[test]
fn what_cant_start_is_logged_and_runs_nothing() {
  let dirs = Dirs::new();
  let (program, out) = dirs.recorder("record");
  let program = program.display();
  write(
    &dirs.user(),
    "bad.desktop",
    &app("Bad", &format!("\"{program}\" \"open"), ""),
  );
  let bus = "[Desktop Entry]\nType=Application\nName=Bus\nDBusActivatable=true\n";
  write(&dirs.user(), "bus.desktop", bus);
  let terminal = app("Term", &format!("\"{program}\""), "Terminal=true");
  write(&dirs.user(), "term.desktop", &terminal);
  let (mut shell, entries) = shell(dirs.sources());
  run(&mut shell, 50);
  let logs = capture_logs(|| {
    entries.launch("bad");
    entries.launch("bus");
    entries.launch("term");
    entries.launch("missing");
    entries.launch_action("bus", "missing");
    run(&mut shell, 300);
  });
  assert!(!out.exists());
  for line in [
    "a malformed Exec",
    "no Exec to fall back on",
    "xdg-terminal-exec isn't on PATH",
    "no application has this ID",
    "no such action",
  ] {
    assert!(logs.contains(line), "{line}: {logs}");
  }
}

#[test]
fn an_exec_the_spec_refuses_runs_as_a_shell_splits_it_logged_once() {
  let dirs = Dirs::new();
  let (program, out) = dirs.recorder("record");
  let exec = format!("{} --opt=\"a b\" 'c d' e\\ f", program.display());
  write(&dirs.user(), "loose.desktop", &app("Loose", &exec, ""));
  let (mut shell, entries) = shell(dirs.sources());
  run(&mut shell, 50);
  let logs = capture_logs(|| {
    for _ in 0..2 {
      entries.launch("loose");
      shell.retry_until("the program's output", || out.exists(), |_| {});
      let lines = std::fs::read_to_string(&out).expect("its output");
      std::fs::remove_file(&out).expect("removed");
      let args: Vec<&str> = lines.lines().skip(2).collect();
      assert_eq!(args, ["--opt=a b", "c d", "e f"]);
    }
  });
  assert_eq!(logs.matches("split as a shell would").count(), 1, "{logs}");
}

#[test]
fn a_d_bus_application_is_activated_and_falls_back_to_its_exec() {
  let dirs = Dirs::new();
  let (program, out) = dirs.recorder("record");
  let extra = "DBusActivatable=true\nActions=new-window;\n\
               [Desktop Action new-window]\nName=New Window\nExec=record --new";
  let notes = app("Notes", &format!("\"{}\" plain", program.display()), extra);
  write(&dirs.user(), "org.example.Notes.desktop", &notes);
  let bus = PrivateBus::start();
  let mut shell = Harness::new(Config {
    desktop_entries: dirs.sources(),
    session_bus: Some(bus.address.parse().expect("dbus-daemon's address")),
    ..offline()
  });
  let entries = shell.cx.desktop_entries();
  run(&mut shell, 50);
  let found = entries.lookup("org.example.Notes").expect("the entry");
  assert!(found.dbus_activatable);

  let fake = FakeService::start(&mut shell, &bus, "org.example.Notes");
  let actions: Rc<RefCell<Vec<String>>> = Rc::default();
  fake.on("Activate", |call| reply(call, &()));
  let named = Rc::clone(&actions);
  fake.on("ActivateAction", move |call| {
    type Body = (
      String,
      Vec<zbus::OwnedVariant>,
      std::collections::HashMap<String, zbus::OwnedVariant>,
    );
    let (action, parameters, _): Body = call.body().deserialize().expect("(sava{sv})");
    assert!(parameters.is_empty());
    named.borrow_mut().push(action);
    reply(call, &())
  });
  fake.own(&mut shell);
  let called = |member: &str| {
    let (calls, call) = (
      Rc::clone(&fake.calls),
      format!("{member} /org/example/Notes"),
    );
    move || calls.borrow().contains(&call)
  };
  entries.launch("org.example.Notes");
  shell.retry_until("Activate", called("Activate"), |_| {});
  entries.launch_action("org.example.Notes", "new-window");
  shell.retry_until("ActivateAction", called("ActivateAction"), |_| {});
  assert_eq!(*actions.borrow(), ["new-window"]);
  run(&mut shell, 100);
  assert!(!out.exists(), "Exec didn't run");

  // An app that got the call and failed may have started anyway, so
  // Exec doesn't run, as after a timeout.
  fake.on("Activate", |call| {
    use zbus::DBusError;
    Some(zbus::fdo::Error::Failed("busy".into()).create_reply(&call.header()))
  });
  let logs = capture_logs(|| {
    entries.launch("org.example.Notes");
    shell.retry_until("the failure", || fake.calls.borrow().len() == 3, |_| {});
    run(&mut shell, 200);
  });
  assert!(logs.contains("not running its Exec"), "{logs}");
  assert!(!out.exists(), "Exec didn't run");

  // Nobody owns the name now, and the bus starts nothing.
  fake.leave(&mut shell);
  let logs = capture_logs(|| {
    entries.launch("org.example.Notes");
    shell.retry_until("Exec instead", || out.exists(), |_| {});
  });
  assert!(
    logs.contains("couldn't start the application over D-Bus"),
    "{logs}"
  );
  let lines = std::fs::read_to_string(&out).expect("its output");
  assert_eq!(lines.lines().nth(2), Some("plain"));
}

#[test]
fn an_id_that_isnt_a_d_bus_name_runs_its_exec() {
  assert_eq!(
    object_path("org.gnome.Nautilus")
      .as_ref()
      .map(|path| path.as_str()),
    Some("/org/gnome/Nautilus")
  );
  assert_eq!(
    object_path("org.example.my-app")
      .as_ref()
      .map(|path| path.as_str()),
    Some("/org/example/my_app")
  );
  assert_eq!(object_path("firefox"), None, "one element");
  assert_eq!(object_path("org..x"), None);
  assert_eq!(object_path("1org.example"), None);

  let dirs = Dirs::new();
  let (program, out) = dirs.recorder("record");
  let exec = format!("\"{}\"", program.display());
  write(
    &dirs.user(),
    "firefox.desktop",
    &app("Firefox", &exec, "DBusActivatable=true"),
  );
  let (mut shell, entries) = shell(dirs.sources());
  run(&mut shell, 50);
  let logs = capture_logs(|| entries.launch("firefox"));
  shell.retry_until("Exec instead", || out.exists(), |_| {});
  assert!(logs.contains("isn't a D-Bus name"), "{logs}");
}

#[test]
fn a_linked_directory_added_or_removed_shows() {
  let dirs = Dirs::new();
  let elsewhere = dirs.0.path().join("elsewhere");
  write(&elsewhere, "linked.desktop", &app("Linked", "linked", ""));
  let (mut shell, entries) = shell(dirs.sources());
  run(&mut shell, 50);
  std::os::unix::fs::symlink(&elsewhere, dirs.user().join("foo")).expect("a link");
  run(&mut shell, 300);
  assert_eq!(ids(&entries), ["foo-linked"]);
  std::fs::remove_file(dirs.user().join("foo")).expect("the link removed");
  run(&mut shell, 300);
  assert!(ids(&entries).is_empty());
}

#[test]
fn a_link_on_the_way_to_a_root_swapped_for_another_reads_again() {
  // As NixOS links a user's profile: a link to a link to the store, with
  // the middle one swapped for a new generation.
  let dirs = Dirs::new();
  let base = dirs.0.path();
  write_apart(
    &base.join("store/one"),
    "applications/x.desktop",
    &app("X", "x", ""),
  );
  write(
    &base.join("store/two"),
    "applications/y.desktop",
    &app("Y", "y", ""),
  );
  std::fs::create_dir(base.join("profiles")).expect("a directory");
  let profile = base.join("profiles/profile");
  std::os::unix::fs::symlink(base.join("store/one"), &profile).expect("a link");
  std::os::unix::fs::symlink("profiles/profile", base.join("home-profile")).expect("a link");
  // A link to itself ends the walk rather than the shell.
  std::os::unix::fs::symlink("loop", base.join("loop")).expect("a link");
  let sources = Sources {
    dirs: vec![
      base.join("loop/applications"),
      base.join("home-profile/applications"),
    ],
    ..Sources::default()
  };
  let (mut shell, entries) = shell(sources);
  run(&mut shell, 50);
  assert_eq!(ids(&entries), ["x"]);
  // Files saved beside the links, as dotfiles beside a NixOS profile in
  // `$HOME`, wake nothing.
  std::fs::write(base.join("profiles/notes"), "x").expect("a file");
  std::fs::write(base.join(".bashrc"), "x").expect("a file");
  std::fs::rename(base.join(".bashrc"), base.join(".profile")).expect("renamed");
  assert_eq!(run(&mut shell, 300), 1, "only the run's own deadline");

  let swap = |target: &str| {
    let new = base.join("profiles/profile.new");
    std::os::unix::fs::symlink(base.join(target), &new).expect("a link");
    std::fs::rename(&new, &profile).expect("swapped");
  };
  swap("store/two");
  run(&mut shell, 300);
  assert_eq!(ids(&entries), ["y"]);
  swap("store/one");
  run(&mut shell, 300);
  assert_eq!(ids(&entries), ["x"]);
  // Asleep again once read.
  assert!(run(&mut shell, 500) <= 1);
}

#[test]
fn a_fifo_named_like_an_entry_is_skipped() {
  let dirs = Dirs::new();
  write(&dirs.user(), "a.desktop", &app("A", "a", ""));
  let fifo = dirs.user().join("trap.desktop");
  let made = std::process::Command::new("mkfifo")
    .arg(&fifo)
    .status()
    .expect("mkfifo runs");
  assert!(made.success());
  let (mut shell, entries) = shell(dirs.sources());
  // Opening the FIFO would block here for good.
  run(&mut shell, 50);
  assert_eq!(ids(&entries), ["a"]);
}

/// What the shell was asked tokens for, and each request's callback.
type Asked = Rc<RefCell<Vec<(Option<String>, Box<dyn FnOnce(String)>)>>>;

/// Lets `shell`'s services ask for activation tokens, keeping each request
/// for the test to answer.
fn ask_for_tokens(shell: &Harness) -> Asked {
  let asked = Asked::default();
  let into = Rc::clone(&asked);
  crate::provide_activation_tokens(&shell.cx, move |app_id, done| {
    into.borrow_mut().push((app_id.map(str::to_owned), done));
  });
  asked
}

/// Answers the one request waiting with `token`, checking it named `id`.
fn answer(asked: &Asked, id: &str, token: &str) {
  let (app_id, done) = asked.borrow_mut().pop().expect("a token's request");
  assert!(asked.borrow().is_empty());
  assert_eq!(app_id.as_deref(), Some(id));
  done(token.to_owned());
}

#[test]
fn a_launched_program_gets_the_activation_token_and_nothing_stays_in_the_loop() {
  let dirs = Dirs::new();
  let tokens = dirs.bin().join("tokens");
  let script = format!(
    "#!/bin/sh\necho \"$XDG_ACTIVATION_TOKEN $DESKTOP_STARTUP_ID\" > \"{0}.tmp\" && mv \"{0}.tmp\" \"{0}\"\n",
    tokens.display()
  );
  let program = dirs.bin().join("tokened");
  write_program(&program, &script);
  let exec = format!("\"{}\"", program.display());
  write(&dirs.user(), "tokened.desktop", &app("Tokened", &exec, ""));
  let (mut shell, entries) = shell(dirs.sources());
  let asked = ask_for_tokens(&shell);
  run(&mut shell, 50);

  entries.launch("tokened");
  run(&mut shell, 50);
  assert!(!tokens.exists(), "it waits for the token");
  answer(&asked, "tokened", "token-7");
  shell.retry_until("the program's output", || tokens.exists(), |_| {});
  let read = std::fs::read_to_string(&tokens).expect("its output");
  assert_eq!(read, "token-7 token-7\n");
  // Its exit and the end of the run wake the loop; no timer is left.
  let wakeups = run(&mut shell, 300);
  assert!(wakeups <= 2, "{wakeups} wakeups");
  assert_eq!(run(&mut shell, 300), 1);

  // A token that never comes: it starts after the wait, with none.
  std::fs::remove_file(&tokens).expect("removed");
  let launched = Instant::now();
  entries.launch("tokened");
  shell.retry_until("the program's output", || tokens.exists(), |_| {});
  assert!(launched.elapsed() >= super::activation::WAIT);
  let read = std::fs::read_to_string(&tokens).expect("its output");
  assert_eq!(read, " \n");
}

#[test]
fn a_d_bus_application_gets_the_activation_token_in_its_platform_data() {
  let dirs = Dirs::new();
  let extra = "DBusActivatable=true\nActions=new-window;\n\
               [Desktop Action new-window]\nName=New Window\nExec=true";
  write(
    &dirs.user(),
    "org.example.Notes.desktop",
    &app("Notes", "true", extra),
  );
  let bus = PrivateBus::start();
  let mut shell = Harness::new(Config {
    desktop_entries: dirs.sources(),
    session_bus: Some(bus.address.parse().expect("dbus-daemon's address")),
    ..offline()
  });
  let entries = shell.cx.desktop_entries();
  let asked = ask_for_tokens(&shell);
  run(&mut shell, 50);

  type Data = std::collections::HashMap<String, zbus::OwnedVariant>;
  // Each call's token, the one it should carry first: the two calls may
  // reach the bus in either order.
  let data: Rc<RefCell<Vec<(&str, Data)>>> = Rc::default();
  let fake = FakeService::start(&mut shell, &bus, "org.example.Notes");
  let into = Rc::clone(&data);
  fake.on("Activate", move |call| {
    let (platform_data,): (Data,) = call.body().deserialize().expect("(a{sv})");
    into.borrow_mut().push(("token-1", platform_data));
    reply(call, &())
  });
  let into = Rc::clone(&data);
  fake.on("ActivateAction", move |call| {
    type Body = (String, Vec<zbus::OwnedVariant>, Data);
    let (_, _, platform_data): Body = call.body().deserialize().expect("(sava{sv})");
    into.borrow_mut().push(("token-2", platform_data));
    reply(call, &())
  });
  fake.own(&mut shell);

  entries.launch("org.example.Notes");
  answer(&asked, "org.example.Notes", "token-1");
  entries.launch_action("org.example.Notes", "new-window");
  answer(&asked, "org.example.Notes", "token-2");
  shell.retry_until("both calls", || data.borrow().len() == 2, |_| {});
  for (token, platform_data) in data.borrow().iter() {
    for key in ["activation-token", "desktop-startup-id"] {
      let value = platform_data.get(key).expect("the token");
      assert_eq!(<&str>::try_from(&**value).ok(), Some(*token), "{key}");
    }
  }
}

#[test]
fn loaded_turns_true_once_the_first_read_is_done() {
  let dirs = Dirs::new();
  let (mut shell, entries) = shell(dirs.sources());
  assert!(!entries.loaded().get_untracked());
  run(&mut shell, 50);
  // An empty list read is still a read.
  assert!(entries.loaded().get_untracked());
  assert!(shell.cx.desktop_entries().loaded().get_untracked());
}

/// The IDs `search(query)` gives, in order.
fn found(entries: &DesktopEntries, query: &str) -> Vec<String> {
  let apps = crabshell_reactive::untrack(|| entries.search(query));
  apps.into_iter().map(|app| app.id).collect()
}

fn search_dirs() -> Dirs {
  let dirs = Dirs::new();
  write(
    &dirs.user(),
    "files.desktop",
    &app("File Manager", "nautilus", ""),
  );
  write(
    &dirs.user(),
    "firefox.desktop",
    &app(
      "Firefox",
      "/usr/lib/firefox/firefox %u",
      "GenericName=Web Browser\nKeywords=internet;www;",
    ),
  );
  write(
    &dirs.user(),
    "reset.desktop",
    &app("Wi-Fi Reset Fire", "reset", ""),
  );
  write(&dirs.user(), "term.desktop", &app("Terminal", "foot", ""));
  write(
    &dirs.user(),
    "hidden.desktop",
    &app("Fire Hidden", "x", "NoDisplay=true"),
  );
  dirs
}

#[test]
fn search_ranks_word_starts_runs_and_every_field() {
  let dirs = search_dirs();
  let (mut shell, entries) = shell(dirs.sources());
  run(&mut shell, 50);
  assert_eq!(found(&entries, "fm"), ["files"]);
  assert_eq!(found(&entries, "fire"), ["firefox", "reset"]);
  assert_eq!(found(&entries, "  FIRE "), ["firefox", "reset"]);
  assert_eq!(found(&entries, "fi"), ["firefox", "files", "reset"]);
  // The generic name, a keyword and the program run count too.
  assert_eq!(found(&entries, "browser"), ["firefox"]);
  assert_eq!(found(&entries, "www"), ["firefox"]);
  assert_eq!(found(&entries, "foot"), ["term"]);
  assert_eq!(found(&entries, "zzz"), Vec::<String>::new());
  // An empty query lists every app a launcher shows, by name.
  assert_eq!(found(&entries, ""), ["files", "firefox", "term", "reset"]);
}

#[test]
fn launches_are_counted_and_rank_an_app_higher() {
  let dirs = search_dirs();
  write(&dirs.user(), "fire2.desktop", &app("Fire", "true", ""));
  let (mut shell, entries) = shell(dirs.sources());
  run(&mut shell, 50);
  assert_eq!(found(&entries, "fire")[0], "fire2");
  assert_eq!(found(&entries, "")[0], "files");
  entries.launch("term");
  entries.launch("term");
  entries.launch_action("term", "nothing-such");
  entries.launch("no-such-app");
  assert_eq!(found(&entries, "")[0], "term");
  let counts = shell.cx.service::<Service>().expect("provided").counts();
  let counts = counts.get_untracked();
  assert_eq!(
    counts.into_iter().collect::<Vec<_>>(),
    [("term".to_owned(), 2)]
  );
}

#[test]
fn launch_counts_live_in_the_signal_the_shell_provides() {
  let dirs = search_dirs();
  let mut shell = Harness::new(Config {
    desktop_entries: dirs.sources(),
    ..offline()
  });
  let saved = shell.cx.signal(std::collections::BTreeMap::from([(
    "reset".to_owned(),
    20_u32,
  )]));
  crate::provide_launch_counts(&shell.cx, move || Some(saved));
  let entries = shell.cx.desktop_entries();
  run(&mut shell, 50);
  // Without launches Firefox leads; see the test above.
  assert_eq!(found(&entries, "fi")[0], "reset");
  entries.launch("files");
  assert_eq!(saved.get_untracked().get("files"), Some(&1));
}

#[test]
fn a_match_at_word_starts_beats_one_with_fewer_skips() {
  let dirs = Dirs::new();
  write(&dirs.user(), "firmware.desktop", &app("Firmware", "fw", ""));
  write(&dirs.user(), "fax.desktop", &app("Fax Machine", "fax", ""));
  let (mut shell, entries) = shell(dirs.sources());
  run(&mut shell, 50);
  assert_eq!(found(&entries, "fm"), ["fax", "firmware"]);
}

#[test]
fn matched_gives_the_bytes_search_scored_for_highlighting() {
  assert_eq!(
    DesktopEntries::matched("fm", "File Manager"),
    Some(vec![0, 5])
  );
  // The best placement, as search scores it: word starts over one run.
  assert_eq!(
    DesktopEntries::matched(" FIRE ", "Wi-Fi Reset Fire"),
    Some(vec![3, 4, 6, 7])
  );
  // Byte offsets, so each one starts a character of the text.
  assert_eq!(DesktopEntries::matched("ab", "éab"), Some(vec![2, 3]));
  assert_eq!(DesktopEntries::matched("zz", "File Manager"), None);
  assert_eq!(
    DesktopEntries::matched("", "File Manager"),
    Some(Vec::new())
  );
}

#[test]
fn highlighted_joins_neighboring_matched_letters_and_leaves_the_rest_plain() {
  use crabshell_ui::Span;
  let bold = || Span::default().bold();
  assert_eq!(
    DesktopEntries::highlighted("fm", "File Manager", bold()),
    [
      Span::new("F").bold(),
      Span::new("ile "),
      Span::new("M").bold(),
      Span::new("anager"),
    ]
  );
  // A run of matched letters is one span, and the matched span's text is
  // replaced.
  assert_eq!(
    DesktopEntries::highlighted("fi", "File", Span::new("ignored").underline()),
    [Span::new("Fi").underline(), Span::new("le")]
  );
  // Matched letters at the end, and characters wider than a byte.
  assert_eq!(
    DesktopEntries::highlighted("ab", "éab", bold()),
    [Span::new("é"), Span::new("ab").bold()]
  );
  // No match and an empty query both give the text as one plain span.
  for query in ["zz", "", "  "] {
    assert_eq!(
      DesktopEntries::highlighted(query, "File Manager", bold()),
      [Span::new("File Manager")],
      "{query:?}"
    );
  }
  assert_eq!(DesktopEntries::highlighted("", "", bold()), [Span::new("")]);
}

#[test]
fn scope_unit_name_escapes_and_bounds_app_ids() {
  use crate::spawn::scope_unit_name;
  assert_eq!(
    scope_unit_name("org.gnome.Nautilus", 42),
    "app-crabshell-org.gnome.Nautilus-42.scope"
  );
  assert_eq!(
    scope_unit_name("my-app 1", 7),
    "app-crabshell-my\\x2dapp\\x201-7.scope"
  );
  assert_eq!(
    scope_unit_name(".hidden", 9),
    "app-crabshell-\\x2ehidden-9.scope"
  );
  assert_eq!(scope_unit_name("", 5), "app-crabshell-app-5.scope");
  let long = scope_unit_name(&"-".repeat(100), 123456);
  assert!(long.len() <= 255, "len {} > 255: {long}", long.len());
  assert!(long.ends_with("-123456.scope"), "{long}");
  // Must not truncate mid-\xNN escape.
  let middle = long
    .strip_prefix("app-crabshell-")
    .and_then(|s| s.strip_suffix("-123456.scope"))
    .expect("prefix and suffix");
  assert_eq!(middle.len() % 4, 0, "whole escapes only: {middle}");
}

#[test]
fn a_launched_application_is_placed_in_a_transient_systemd_user_scope() {
  let dirs = Dirs::new();
  let pid_file = dirs.bin().join("pid");
  let script = format!(
    "#!/bin/sh\necho $$ > \"{0}.tmp\" && mv \"{0}.tmp\" \"{0}\"\nsleep 0.4\n",
    pid_file.display()
  );
  let program = dirs.bin().join("scoped-app");
  write_program(&program, &script);
  let exec = format!("\"{}\"", program.display());
  write(&dirs.user(), "my-app.desktop", &app("My App", &exec, ""));

  let bus = PrivateBus::start();
  let mut shell = Harness::new(Config {
    desktop_entries: dirs.sources(),
    session_bus: Some(bus.address.parse().expect("dbus-daemon's address")),
    ..offline()
  });
  let entries = shell.cx.desktop_entries();
  run(&mut shell, 50);

  let fake = FakeService::start(&mut shell, &bus, "org.freedesktop.systemd1");
  type Props = Vec<(String, zbus::OwnedVariant)>;
  type Body = (String, String, Props, Vec<(String, Props)>);
  let received: Rc<RefCell<Option<(String, String, Props)>>> = Rc::default();
  let into = Rc::clone(&received);
  fake.on("StartTransientUnit", move |call| {
    let (name, mode, props, aux): Body = call.body().deserialize().expect("(ssa(sv)a(sa(sv)))");
    assert!(aux.is_empty());
    *into.borrow_mut() = Some((name, mode, props));
    let job = zbus::OwnedObjectPath::try_from("/org/freedesktop/systemd1/job/1").expect("path");
    reply(call, &job)
  });
  fake.own(&mut shell);

  entries.launch("my-app");
  shell.retry_until("the launched app's pid", || pid_file.exists(), |_| {});
  let pid: u32 = std::fs::read_to_string(&pid_file)
    .expect("pid written")
    .trim()
    .parse()
    .expect("numeric pid");
  shell.retry_until("StartTransientUnit", || received.borrow().is_some(), |_| {});

  let (unit, mode, props) = received.borrow_mut().take().expect("received");
  assert_eq!(unit, format!("app-crabshell-my\\x2dapp-{pid}.scope"));
  assert_eq!(mode, "fail");
  let prop = |key: &str| {
    props
      .iter()
      .find(|(k, _)| k == key)
      .map(|(_, v)| v)
      .unwrap_or_else(|| panic!("missing property {key}"))
  };
  let pids: Vec<u32> = <&zbus::Array>::try_from(prop("PIDs"))
    .expect("au")
    .inner()
    .iter()
    .map(|entry| u32::try_from(entry).expect("u32"))
    .collect();
  assert_eq!(pids, vec![pid]);
  assert_eq!(<&str>::try_from(prop("Slice")).expect("s"), "app.slice");
  assert_eq!(
    <&str>::try_from(prop("CollectMode")).expect("s"),
    "inactive-or-failed"
  );
  assert_eq!(<&str>::try_from(prop("Description")).expect("s"), "My App");

  // Wait for the child to exit and be reaped; nothing stays in the loop.
  let proc = PathBuf::from(format!("/proc/{pid}"));
  shell.retry_until("the reap", || !proc.exists(), |_| {});
  assert_eq!(run(&mut shell, 300), 1, "idle after launch and reap");

  // `cx.exec_detached` places its child in a transient systemd scope too.
  std::fs::remove_file(&pid_file).expect("removed");
  shell
    .cx
    .exec_detached([program.to_string_lossy().into_owned()]);
  shell.retry_until("detached pid", || pid_file.exists(), |_| {});
  let detached_pid: u32 = std::fs::read_to_string(&pid_file)
    .expect("detached pid")
    .trim()
    .parse()
    .expect("numeric");
  shell.retry_until("detached scope", || received.borrow().is_some(), |_| {});
  let (unit, _, _) = received.borrow_mut().take().expect("received");
  assert_eq!(
    unit,
    format!("app-crabshell-scoped\\x2dapp-{detached_pid}.scope")
  );
  let proc_detached = PathBuf::from(format!("/proc/{detached_pid}"));
  shell.retry_until("detached reap", || !proc_detached.exists(), |_| {});

  // Without systemd on the bus, launch still runs quietly with no warning.
  fake.leave(&mut shell);
  std::fs::remove_file(&pid_file).expect("removed");
  let logs = capture_logs(|| {
    entries.launch("my-app");
    shell.retry_until("re-launch without systemd", || pid_file.exists(), |_| {});
    run(&mut shell, 200);
  });
  assert!(!logs.contains("WARN"), "no warning without systemd: {logs}");
  let pid2: u32 = std::fs::read_to_string(&pid_file)
    .expect("pid2")
    .trim()
    .parse()
    .expect("numeric");
  let proc2 = PathBuf::from(format!("/proc/{pid2}"));
  shell.retry_until("the second reap", || !proc2.exists(), |_| {});
}
