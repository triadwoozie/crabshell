//! The startup judgment against a fake compositor that describes its
//! second output, `FAKE-2`, a read after the first: the shell judges once
//! the compositor answers a sync sent when it heard of `FAKE-1`, so a bar
//! that works only on `FAKE-2` still counts.

use std::io::Read;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use crabshell_reactive::Signal;
use crabshell_ui::{Cx, FloatingWindow, Output, PanelWindow, Text};
use crabshell_wayland::EventLoop;
use smithay_client_toolkit::reexports::client::Connection;

use super::fake::{Fake, Globals};

use crate::shell::{Shell, Startup};
use crate::{IntoPanels, ShellExt};

/// A shell on a new fake with a late second output, with `root`.
fn start(root: impl FnOnce(&Cx)) -> (Fake, Shell) {
  let (fake, stream) = Fake::start(Globals {
    late_output: true,
    ..Globals::default()
  });
  let connection = Connection::from_socket(stream).expect("a connection");
  let event_loop = EventLoop::with_connection(connection).expect("the platform starts");
  let shell = Shell::new(event_loop, root).expect("root runs");
  (fake, shell)
}

/// Dispatches until the judgment is in, for at most 5 s.
fn judge(shell: &mut Shell) -> Startup {
  let deadline = Instant::now() + Duration::from_secs(5);
  loop {
    match shell.startup {
      Startup::Waiting | Startup::Syncing(_) => {}
      verdict => return verdict,
    }
    assert!(Instant::now() < deadline, "no judgment");
    shell
      .dispatch(Some(Duration::from_millis(5)))
      .expect("the connection works");
  }
}

/// A bar on every output but `FAKE-1`, whose closure panics.
fn bar_but_on_fake_1(_: &Cx, output: &Output) -> Vec<PanelWindow> {
  assert!(output.name() != "FAKE-1", "no bar for FAKE-1");
  PanelWindow::new(output)
    .height(20)
    .child(Text::new("bar"))
    .into_panels()
}

#[test]
fn a_bar_on_the_output_described_later_counts() {
  let (_fake, mut shell) = start(|cx| cx.per_output(bar_but_on_fake_1));
  assert_eq!(judge(&mut shell), Startup::Passed);
  let outputs: Vec<String> = shell.platform().outputs().map(|o| o.name.clone()).collect();
  assert_eq!(outputs, ["FAKE-1", "FAKE-2"]);
}

#[test]
fn bars_that_all_panic_leave_nothing_to_show() {
  let (_fake, mut shell) = start(|cx| {
    cx.per_output(|_: &Cx, output: &Output| -> PanelWindow {
      panic!("no bar for {}", output.name())
    });
  });
  assert_eq!(judge(&mut shell), Startup::NothingToShow);
}

/// Hidden, as a launcher waiting for its shortcut is, so the fake, which
/// has no xdg-shell, is never asked for its surface.
#[test]
fn a_floating_window_beside_bars_that_all_panic_is_something() {
  let (_fake, mut shell) = start(|cx| {
    cx.floating(
      FloatingWindow::new()
        .visible(false)
        .child(Text::new("launcher")),
    );
    cx.per_output(|_: &Cx, output: &Output| -> PanelWindow {
      panic!("no bar for {}", output.name())
    });
  });
  assert_eq!(judge(&mut shell), Startup::Passed);
}

#[test]
fn a_shell_with_no_window_says_ready_once_judged() {
  let (_fake, mut shell) = start(|cx| cx.per_output(|_: &Cx, _: &Output| Vec::new()));
  let (mut supervisor, ours) = UnixStream::pair().expect("a socket pair");
  shell.follow_supervisor(ours, None);
  assert_eq!(judge(&mut shell), Startup::Passed);
  supervisor
    .set_read_timeout(Some(Duration::from_secs(1)))
    .expect("a timeout");
  let mut said = [0_u8; 19];
  supervisor
    .read_exact(&mut said)
    .expect("the shell says ready");
  assert_eq!(&said, b"can-hand-off\nready\n");
}

/// The lines the shell has said to `supervisor`, waiting up to 1 s for
/// `last`.
fn said_until(shell: &mut Shell, supervisor: &mut UnixStream, last: &str) -> String {
  supervisor.set_nonblocking(true).expect("nonblocking");
  let mut said = Vec::new();
  let deadline = Instant::now() + Duration::from_secs(1);
  while !String::from_utf8_lossy(&said)
    .lines()
    .any(|line| line == last)
  {
    assert!(
      Instant::now() < deadline,
      "no {last:?}: {}",
      String::from_utf8_lossy(&said)
    );
    shell
      .dispatch(Some(Duration::from_millis(5)))
      .expect("the connection works");
    let mut chunk = [0_u8; 64];
    if let Ok(read) = supervisor.read(&mut chunk) {
      said.extend_from_slice(&chunk[..read]);
    }
  }
  String::from_utf8(said).expect("UTF-8")
}

#[test]
fn told_to_hand_off_the_shell_saves_says_so_and_runs_on() {
  use std::io::Write;

  let (_fake, mut shell) = start(|cx| {
    cx.session_state("clicks", 3_u32).set(4);
    cx.per_output(|_: &Cx, _: &Output| Vec::new());
  });
  let dir = std::env::temp_dir().join(format!("crabshell-handoff-{}", std::process::id()));
  let file = dir.join("crabshell").join("state.json");
  let (mut supervisor, ours) = UnixStream::pair().expect("a socket pair");
  shell.follow_supervisor(ours, Some(file.clone()));
  said_until(&mut shell, &mut supervisor, "ready");
  supervisor.write_all(b"handoff\n").expect("written");
  assert_eq!(said_until(&mut shell, &mut supervisor, "saved"), "saved\n");
  let saved = crate::persist::load(&file);
  assert_eq!(saved.get("clicks"), Some(&serde_json::json!(4)));
  let _ = std::fs::remove_dir_all(&dir);
  // Still running: it goes on dispatching.
  shell
    .dispatch(Some(Duration::from_millis(5)))
    .expect("the connection works");
}

#[test]
fn reload_asks_the_supervisor_and_without_one_is_logged() {
  let (_fake, mut shell) = start(|cx| cx.per_output(|_: &Cx, _: &Output| Vec::new()));
  let logs = super::capture_logs(|| shell.cx().reload());
  assert!(logs.contains("cx.reload needs crabshell run"), "{logs}");
  let (mut supervisor, ours) = UnixStream::pair().expect("a socket pair");
  shell.follow_supervisor(ours, None);
  shell.cx().reload();
  let said = said_until(&mut shell, &mut supervisor, "reload");
  assert!(said.starts_with("can-hand-off\n"), "{said}");
}

/// A shell the supervisor starts beside the old one of a reload registers
/// no global shortcut, which Hyprland would refuse by ending its
/// connection, until the supervisor says `alone`.
#[test]
fn a_shell_beside_the_old_one_waits_for_alone() {
  use std::io::Write;

  let (_fake, stream) = Fake::start(Globals::default());
  let connection = Connection::from_socket(stream).expect("a connection");
  let event_loop = EventLoop::with_connection(connection).expect("the platform starts");
  let mut shell = None;
  let logs = super::capture_logs(|| {
    let built = Shell::build(
      event_loop,
      serde_json::Map::new(),
      [None, None],
      None,
      true,
      None,
      |cx| {
        let _ = cx.global_shortcut("crabshell", "launcher", "Show the launcher");
        cx.per_output(|_: &Cx, _: &Output| Vec::new());
      },
    );
    let mut built = built.expect("root runs");
    judge(&mut built);
    shell = Some(built);
  });
  let mut shell = shell.expect("the shell");
  assert!(
    !logs.contains("global shortcuts are never pressed"),
    "{logs}"
  );
  let (mut supervisor, ours) = UnixStream::pair().expect("a socket pair");
  shell.follow_supervisor(ours, None);
  supervisor.write_all(b"alone\n").expect("written");
  let logs = super::capture_logs(|| {
    for _ in 0..10 {
      shell
        .dispatch(Some(Duration::from_millis(5)))
        .expect("the connection works");
    }
  });
  assert!(logs.contains("running alone"), "{logs}");
  assert!(
    logs.contains("global shortcuts are never pressed"),
    "{logs}"
  );
}

#[test]
fn a_shell_beside_the_old_one_goes_alone_when_the_supervisor_hangs_up() {
  let (_fake, stream) = Fake::start(Globals::default());
  let connection = Connection::from_socket(stream).expect("a connection");
  let event_loop = EventLoop::with_connection(connection).expect("the platform starts");
  let mut shell = None;
  let logs = super::capture_logs(|| {
    let built = Shell::build(
      event_loop,
      serde_json::Map::new(),
      [None, None],
      None,
      true,
      None,
      |cx| {
        let _ = cx.global_shortcut("crabshell", "launcher", "Show the launcher");
        cx.per_output(|_: &Cx, _: &Output| Vec::new());
      },
    );
    let mut built = built.expect("root runs");
    judge(&mut built);
    shell = Some(built);
  });
  let mut shell = shell.expect("the shell");
  assert!(
    !logs.contains("global shortcuts are never pressed"),
    "{logs}"
  );
  let (supervisor, ours) = UnixStream::pair().expect("a socket pair");
  shell.follow_supervisor(ours, None);
  drop(supervisor);
  let logs = super::capture_logs(|| {
    for _ in 0..10 {
      shell
        .dispatch(Some(Duration::from_millis(5)))
        .expect("the connection works");
    }
  });
  assert!(logs.contains("running alone"), "{logs}");
  assert!(
    logs.contains("global shortcuts are never pressed"),
    "{logs}"
  );
}

#[test]
fn a_beside_shell_without_a_supervisor_connection_leaves_the_old_ipc_socket_intact() {
  use std::os::unix::fs::MetadataExt;
  use std::os::unix::net::UnixListener;

  let dir = std::env::temp_dir().join(format!("crabshell-beside-ipc-{}", std::process::id()));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).expect("dir");
  let socket = dir.join("ipc-wayland-0.sock");
  let _old = UnixListener::bind(&socket).expect("old shell socket");
  let before = std::fs::symlink_metadata(&socket).expect("socket").ino();

  let (_fake, stream) = Fake::start(Globals::default());
  let connection = Connection::from_socket(stream).expect("a connection");
  let event_loop = EventLoop::with_connection(connection).expect("the platform starts");
  let mut shell = Shell::build(
    event_loop,
    serde_json::Map::new(),
    [None, None],
    Some(socket.clone()),
    true,
    None,
    |cx| {
      cx.ipc("bar", "ping", |_| Ok(String::from("pong")));
      cx.per_output(|_: &Cx, _: &Output| Vec::new());
    },
  )
  .expect("root runs");
  judge(&mut shell);
  drop(shell);

  let after = std::fs::symlink_metadata(&socket)
    .expect("old socket still exists")
    .ino();
  assert_eq!(after, before, "the old shell's IPC socket is untouched");
  let _ = std::fs::remove_dir_all(&dir);
}

/// `cx.saved_state` and `cx.runtime_state` through a shell: a value set in
/// root reaches its own file through the loop and the writer thread, and
/// the next shell reads it.
#[test]
fn a_persisted_value_reaches_the_state_file_and_the_next_shell() {
  let dir = std::env::temp_dir().join(format!("crabshell-persisted-{}", std::process::id()));
  let _ = std::fs::remove_dir_all(&dir);
  let files = [dir.join("state.json"), dir.join("runtime.json")];
  let shell_with = |root: Box<dyn FnOnce(&Cx)>| {
    let (fake, stream) = Fake::start(Globals::default());
    let connection = Connection::from_socket(stream).expect("a connection");
    let event_loop = EventLoop::with_connection(connection).expect("the platform starts");
    let shell = Shell::build(
      event_loop,
      serde_json::Map::new(),
      files.clone().map(Some),
      None,
      false,
      None,
      root,
    );
    (fake, shell.expect("root runs"))
  };
  let (_fake, mut shell) = shell_with(Box::new(|cx| {
    cx.saved_state("theme", 0_u32).set(3);
    cx.runtime_state("theme", 0_u32).set(4);
  }));
  let deadline = Instant::now() + Duration::from_secs(5);
  let written = |file: usize, value: char| {
    std::fs::read_to_string(&files[file]).is_ok_and(|text| text.contains(value))
  };
  while !(written(0, '3') && written(1, '4')) {
    assert!(Instant::now() < deadline, "never written");
    shell
      .dispatch(Some(Duration::from_millis(5)))
      .expect("the connection works");
  }
  drop(shell);
  let seen = std::rc::Rc::new(std::cell::Cell::new((0, 0)));
  let (_fake, shell) = shell_with(Box::new({
    let seen = std::rc::Rc::clone(&seen);
    move |cx| {
      let theme = |state: Signal<u32>| state.get_untracked();
      let saved = theme(cx.saved_state("theme", 0));
      seen.set((saved, theme(cx.runtime_state("theme", 0))));
    }
  }));
  assert_eq!(seen.get(), (3, 4));
  drop(shell);
  let _ = std::fs::remove_dir_all(&dir);
}

/// `DesktopEntries::search` keeps its launch counts as `cx.saved_state`
/// under the shell's own key: asking for that key with another type
/// afterwards is refused, as it is for any key asked for before.
#[test]
fn launch_counts_are_kept_with_the_saved_state() {
  let logs = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
  let seen = std::rc::Rc::clone(&logs);
  let (fake, stream) = Fake::start(Globals::default());
  let connection = Connection::from_socket(stream).expect("a connection");
  let event_loop = EventLoop::with_connection(connection).expect("the platform starts");
  let root = move |cx: &Cx| {
    let entries = crabshell_services::ServicesExt::desktop_entries(cx);
    assert!(entries.search("").is_empty());
    *seen.borrow_mut() = super::capture_logs(|| {
      cx.saved_state("crabshell::launches", 0_u8);
    });
  };
  let shell = Shell::build(
    event_loop,
    serde_json::Map::new(),
    [None, None],
    None,
    false,
    None,
    root,
  );
  drop(shell.expect("root runs"));
  drop(fake);
  let logs = logs.borrow();
  assert!(logs.contains("another type"), "{logs}");
}
