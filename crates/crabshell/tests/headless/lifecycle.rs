use super::*;

/// The shell's half of a reload: it says `ready` on the supervisor's
/// socket once its bar has drawn, saves its `cx.session_state` values on
/// `handoff` and exits with 0 on `exit`, and the next shell starts from
/// them.
#[test]
#[ignore = "needs headless Sway"]
fn a_reload_saves_the_count_and_the_next_shell_starts_from_it() {
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", "1"]);
  let socket = sway.runtime_dir().join("control.sock");
  let listener = std::os::unix::net::UnixListener::bind(&socket).expect("the control socket");
  let control = socket.to_str().expect("a UTF-8 path");
  let state = sway.runtime_dir().join("crabshell").join("state.json");
  let saved_count = || -> u64 {
    let text = std::fs::read_to_string(&state).expect("the saved values");
    let values: serde_json::Value = serde_json::from_str(&text).expect("JSON");
    values["clicks on HEADLESS-1"].as_u64().expect("a count")
  };
  let mut pointer = VirtualPointer::new(&sway);

  let mut first = ExampleBar::start(&sway, "counter", false, &[("CRABSHELL_CONTROL", control)]);
  let mut supervisor = accept_ready(&listener);
  // The button starts at the bar's left padding.
  pointer.move_to(30, 15, (1920, 1080));
  pointer.click();
  std::thread::sleep(Duration::from_millis(500));
  save_and_exit(&mut supervisor);
  let status = first.exit_status().expect("the shell exits");
  assert_eq!(status.code(), Some(0));
  assert_eq!(saved_count(), 1);

  let mut second = ExampleBar::start(&sway, "counter", false, &[("CRABSHELL_CONTROL", control)]);
  let mut supervisor = accept_ready(&listener);
  assert!(
    !state.exists(),
    "the next shell read the file and removed it"
  );
  save_and_exit(&mut supervisor);
  let status = second.exit_status().expect("the shell exits");
  assert_eq!(status.code(), Some(0));
  assert_eq!(saved_count(), 1, "it started from the saved count");
}

/// A reload keeps the notifications: the shell saves them with its
/// persisted values, the next one shows them again, and their ids go on.
#[test]
#[ignore = "needs headless Sway"]
fn a_reload_keeps_the_notifications_and_their_ids_go_on() {
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", "1"]);
  let socket = sway.runtime_dir().join("control.sock");
  let listener = std::os::unix::net::UnixListener::bind(&socket).expect("the control socket");
  let state = sway.runtime_dir().join("crabshell").join("state.json");
  let saved = || -> Vec<(u64, String)> {
    let text = std::fs::read_to_string(&state).expect("the saved values");
    let values: serde_json::Value = serde_json::from_str(&text).expect("JSON");
    let history = values["crabshell::services"]["notifications"]["history"]
      .as_array()
      .expect("the notifications kept")
      .clone();
    let kept = history.iter().map(|kept| {
      let id = kept["id"].as_u64().expect("an id");
      (id, kept["summary"].as_str().expect("a summary").to_owned())
    });
    kept.collect()
  };
  let desktop = Desktop::new("reload-notifications");
  let mut env: Vec<(&str, &str)> = desktop.env.iter().map(|(k, v)| (*k, v.as_str())).collect();
  env.push(("CRABSHELL_CONTROL", socket.to_str().expect("a UTF-8 path")));
  // The next shell takes the notifications name a moment after its bar
  // draws, so this tries again until it answers.
  let notify = |summary: &str| -> String {
    let deadline = Instant::now() + TIMEOUT;
    loop {
      let output = Command::new("gdbus")
        .args(["call", "--address", &desktop.session.address])
        .args(["--dest", "org.freedesktop.Notifications"])
        .args(["--object-path", "/org/freedesktop/Notifications"])
        .args(["--method", "org.freedesktop.Notifications.Notify"])
        .args(["reload", "0", "", summary, "", "[]", "{}", "0"])
        .output()
        .expect("gdbus runs");
      if output.status.success() {
        return String::from_utf8_lossy(&output.stdout).trim().to_owned();
      }
      assert!(Instant::now() < deadline, "gdbus: {output:?}");
      std::thread::sleep(Duration::from_millis(100));
    }
  };

  let mut first = ExampleBar::start(&sway, "desktop", true, &env);
  let mut supervisor = accept_ready(&listener);
  assert_eq!(notify("kept"), "(uint32 1,)");
  save_and_exit(&mut supervisor);
  assert_eq!(first.exit_status().and_then(|s| s.code()), Some(0));
  assert_eq!(saved(), [(1, String::from("kept"))]);

  let mut second = ExampleBar::start(&sway, "desktop", true, &env);
  let mut supervisor = accept_ready(&listener);
  assert_eq!(notify("next"), "(uint32 2,)", "the ids go on");
  save_and_exit(&mut supervisor);
  assert_eq!(second.exit_status().and_then(|s| s.code()), Some(0));
  let both = [(1, String::from("kept")), (2, String::from("next"))];
  assert_eq!(saved(), both, "the next shell kept the first one's");
}

/// A reload as `crabshell run` does it: the old shell saves and runs on,
/// the new one starts beside it and takes the notifications over, and
/// only then says it is ready and the old one is told to exit. An app
/// sending notifications all through the swap gets every one answered,
/// and each is in the new shell's history.
#[test]
#[ignore = "needs headless Sway"]
fn notifications_sent_through_a_handoff_all_reach_the_new_shell() {
  use std::io::{Read, Write};
  use std::sync::Arc;
  use std::sync::atomic::{AtomicBool, Ordering};

  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", "1"]);
  let socket = sway.runtime_dir().join("control.sock");
  let listener = std::os::unix::net::UnixListener::bind(&socket).expect("the control socket");
  let state = sway.runtime_dir().join("crabshell").join("state.json");
  let desktop = Desktop::new("handoff-notifications");
  let mut env: Vec<(&str, &str)> = desktop.env.iter().map(|(k, v)| (*k, v.as_str())).collect();
  env.push(("CRABSHELL_CONTROL", socket.to_str().expect("a UTF-8 path")));
  let saved_ids = || -> Vec<u64> {
    let text = std::fs::read_to_string(&state).expect("the saved values");
    let values: serde_json::Value = serde_json::from_str(&text).expect("JSON");
    let history = values["crabshell::services"]["notifications"]["history"]
      .as_array()
      .expect("the notifications kept")
      .clone();
    history
      .iter()
      .map(|kept| kept["id"].as_u64().expect("an id"))
      .collect()
  };
  let said = |supervisor: &mut std::os::unix::net::UnixStream, line: &[u8]| {
    let mut heard = vec![0_u8; line.len()];
    supervisor
      .read_exact(&mut heard)
      .expect("the shell answers");
    assert_eq!(heard, line);
  };

  let mut first = ExampleBar::start(&sway, "desktop", true, &env);
  let mut old = accept_ready(&listener);
  let stop = Arc::new(AtomicBool::new(false));
  let app = std::thread::spawn({
    let (stop, address) = (Arc::clone(&stop), desktop.session.address.clone());
    move || {
      let mut ids = Vec::new();
      while !stop.load(Ordering::Relaxed) {
        let output = Command::new("gdbus")
          .args(["call", "--address", &address])
          .args(["--dest", "org.freedesktop.Notifications"])
          .args(["--object-path", "/org/freedesktop/Notifications"])
          .args(["--method", "org.freedesktop.Notifications.Notify"])
          .args(["handoff", "0", "", "a note", "", "[]", "{}", "0"])
          .output()
          .expect("gdbus runs");
        assert!(output.status.success(), "unanswered: {output:?}");
        let reply = String::from_utf8_lossy(&output.stdout);
        let id = reply
          .trim()
          .trim_start_matches("(uint32 ")
          .trim_end_matches(",)");
        ids.push(id.parse::<u64>().expect("an id"));
        std::thread::sleep(Duration::from_millis(5));
      }
      ids
    }
  });
  std::thread::sleep(Duration::from_millis(300));
  old.write_all(b"handoff\n").expect("told to hand off");
  said(&mut old, b"saved\n");
  // As the supervisor starts it: beside the old one until `alone`.
  let mut beside = env.clone();
  beside.push(("CRABSHELL_BESIDE", "1"));
  let mut second = ExampleBar::start(&sway, "desktop", true, &beside);
  let mut new = accept_ready(&listener);
  old.write_all(b"exit\n").expect("told to exit");
  assert_eq!(first.exit_status().and_then(|s| s.code()), Some(0));
  new.write_all(b"alone\n").expect("told it runs alone");
  std::thread::sleep(Duration::from_millis(300));
  stop.store(true, Ordering::Relaxed);
  let sent = app.join().expect("the app ran");
  new.write_all(b"handoff\n").expect("told to hand off");
  said(&mut new, b"saved\n");
  assert_eq!(saved_ids(), sent, "every one sent is in the new shell");
  new.write_all(b"exit\n").expect("told to exit");
  assert_eq!(second.exit_status().and_then(|s| s.code()), Some(0));
}

/// `cx.ipc` in a shell `run` started: it serves at the socket named for
/// `WAYLAND_DISPLAY`, the handler's signal reaches its effect on the
/// loop's flush, and the socket goes when the shell exits for a reload.
#[test]
#[ignore = "needs headless Sway"]
fn an_ipc_handler_answers_and_its_socket_goes_at_a_reload() {
  use std::io::{Read, Write};

  run_as_child();
  let sway = Sway::start();
  let control = sway.runtime_dir().join("control.sock");
  let listener = std::os::unix::net::UnixListener::bind(&control).expect("the control socket");
  let mut shell = ExampleBar::spawn(
    &sway,
    this_as_shell(
      module_path!(),
      "an_ipc_handler_answers_and_its_socket_goes_at_a_reload",
    ),
    &[
      (CHILD, "ipc"),
      ("CRABSHELL_CONTROL", control.to_str().expect("UTF-8")),
    ],
  );
  let mut supervisor = accept_ready(&listener);
  let socket = sway
    .runtime_dir()
    .join("crabshell")
    .join(format!("ipc-{}.sock", sway.display()));
  let mut client = std::os::unix::net::UnixStream::connect(&socket).expect("the IPC socket");
  client.set_read_timeout(Some(TIMEOUT)).expect("a timeout");
  client
    .write_all(b"{\"args\":[\"2\"],\"function\":\"add\",\"target\":\"counter\"}\n")
    .expect("asked");
  let mut reply = String::new();
  client.read_to_string(&mut reply).expect("the reply");
  assert_eq!(reply, "{\"ok\":\"2\"}\n");
  shell.wait_for("the count is 2");

  save_and_exit(&mut supervisor);
  let status = shell.exit_status().expect("the shell exits");
  assert_eq!(status.code(), Some(0));
  assert!(!socket.exists(), "the shell removed its socket");
}

#[test]
#[ignore = "needs headless Sway"]
fn cx_floating_shows_a_window_while_its_context_lives() {
  let sway = Sway::start();
  let runtime = Runtime::current();
  let kept: std::rc::Rc<std::cell::RefCell<Option<(Cx, usize)>>> = Default::default();
  let hold = std::rc::Rc::clone(&kept);
  let mut shell = Shell::new(sway.connect(), move |cx| {
    let before = Runtime::current().node_count();
    let child = cx.child();
    child.floating(
      FloatingWindow::new()
        .title("crabshell-cx-floating")
        .child(Text::new("hello")),
    );
    *hold.borrow_mut() = Some((child, before));
  })
  .expect("the root closure runs");
  run_until(&mut shell, "the floating window", |platform| {
    platform.windows().any(|(id, _)| {
      platform
        .window_info(id)
        .is_some_and(|info| info.commits > 0)
    })
  });
  assert!(
    sway
      .msg(&["-t", "get_tree"])
      .contains("crabshell-cx-floating")
  );
  let (child, before) = kept.borrow_mut().take().expect("the root ran");
  child.owner().dispose();
  run_until(&mut shell, "the window to go", |platform| {
    platform.windows().count() == 0
  });
  runtime.flush();
  assert_eq!(
    runtime.node_count(),
    before,
    "everything the window made is freed"
  );
}

#[test]
#[ignore = "needs headless Sway"]
fn cx_lazy_window_shows_a_floating_window_only_while_active() {
  let sway = Sway::start();
  let runtime = Runtime::current();
  let kept: std::rc::Rc<Cell<Option<Signal<bool>>>> = Default::default();
  let hold = std::rc::Rc::clone(&kept);
  let mut shell = Shell::new(sway.connect(), move |cx| {
    let active = cx.signal(false);
    cx.lazy_window(
      move || active.get(),
      |_cx| {
        FloatingWindow::new()
          .title("crabshell-lazy-floating")
          .child(Text::new("hello"))
      },
    );
    hold.set(Some(active));
  })
  .expect("the root closure runs");
  let active = kept.get().expect("the root ran");
  runtime.flush();
  let idle = runtime.node_count();
  active.set(true);
  run_until(&mut shell, "the floating window", |platform| {
    platform.windows().any(|(id, _)| {
      platform
        .window_info(id)
        .is_some_and(|info| info.commits > 0)
    })
  });
  assert!(
    sway
      .msg(&["-t", "get_tree"])
      .contains("crabshell-lazy-floating")
  );
  active.set(false);
  run_until(&mut shell, "the window to go", |platform| {
    platform.windows().count() == 0
  });
  runtime.flush();
  assert_eq!(runtime.node_count(), idle, "everything it made is freed");
}

#[test]
#[ignore = "needs headless Sway"]
fn cx_idle_monitor_turns_true_when_idle_and_ends_with_its_context() {
  let sway = Sway::start();
  let runtime = Runtime::current();
  type Kept = Option<(Cx, ReadSignal<bool>, usize)>;
  let kept: std::rc::Rc<std::cell::RefCell<Kept>> = Default::default();
  let hold = std::rc::Rc::clone(&kept);
  let mut shell = Shell::new(sway.connect(), move |cx| {
    let before = Runtime::current().node_count();
    let child = cx.child();
    let idle = child.idle_monitor(Duration::from_millis(300));
    *hold.borrow_mut() = Some((child, idle, before));
  })
  .expect("the root closure runs");
  let idle = kept
    .borrow()
    .as_ref()
    .map(|(_, idle, _)| *idle)
    .expect("the root ran");
  assert!(!idle.get_untracked());
  run_until(&mut shell, "idle", |_| idle.get_untracked());
  assert_eq!(shell.platform().idle_watches(), 1);

  let (child, _, before) = kept.borrow_mut().take().expect("the root ran");
  child.owner().dispose();
  run_until(&mut shell, "the watch to end", |platform| {
    platform.idle_watches() == 0
  });
  runtime.flush();
  assert_eq!(runtime.node_count(), before, "everything it made is freed");
}

#[test]
#[ignore = "needs headless Sway"]
fn cx_global_shortcut_without_hyprland_stays_false_logs_once_and_frees_everything() {
  // Sway lacks hyprland-global-shortcuts-v1.
  let logs = Logs::default();
  let _guard = logs.install();
  let sway = Sway::start();
  let runtime = Runtime::current();
  type Kept = Option<(Cx, [ReadSignal<bool>; 2], usize)>;
  let kept: std::rc::Rc<std::cell::RefCell<Kept>> = Default::default();
  let hold = std::rc::Rc::clone(&kept);
  let mut shell = Shell::new(sway.connect(), move |cx| {
    let before = Runtime::current().node_count();
    let child = cx.child();
    let held = [
      child.global_shortcut("crabshell", "launcher", "Show the launcher"),
      child.global_shortcut("crabshell", "lock", "Lock the session"),
    ];
    *hold.borrow_mut() = Some((child, held, before));
  })
  .expect("the root closure runs");
  run_until(&mut shell, "the missing protocol logged", |_| {
    logs.text().contains("lacks hyprland-global-shortcuts-v1")
  });
  settle(&mut shell);
  let (child, held, before) = kept.borrow_mut().take().expect("the root ran");
  assert!(held.iter().all(|held| !held.get_untracked()));
  assert_eq!(shell.platform().shortcut_watches(), 0);
  let text = logs.text();
  assert_eq!(
    text.matches("lacks hyprland-global-shortcuts-v1").count(),
    1,
    "{text}"
  );

  child.owner().dispose();
  settle(&mut shell);
  runtime.flush();
  assert_eq!(runtime.node_count(), before, "everything it made is freed");
}

#[test]
#[ignore = "needs headless Sway"]
fn cx_quantize_colors_follows_its_path_then_sleeps_and_ends_with_its_context() {
  let sway = Sway::start();
  let runtime = Runtime::current();
  let files = (
    one_color_png("quantize-red", [255, 0, 0]),
    one_color_png("quantize-blue", [0, 0, 255]),
  );
  let (red, blue) = (files.0.to_path_buf(), files.1.to_path_buf());
  type Kept = Option<(Cx, Signal<PathBuf>, ReadSignal<Vec<Color>>, usize)>;
  let kept: std::rc::Rc<std::cell::RefCell<Kept>> = Default::default();
  let hold = std::rc::Rc::clone(&kept);
  let first = red.clone();
  let mut shell = Shell::new(sway.connect(), move |cx| {
    let before = Runtime::current().node_count();
    let child = cx.child();
    let path = child.signal(first);
    let colors = child.quantize_colors(move || path.get(), 2);
    *hold.borrow_mut() = Some((child, path, colors, before));
  })
  .expect("the root closure runs");
  let (path, colors) = kept
    .borrow()
    .as_ref()
    .map(|(_, path, colors, _)| (*path, *colors))
    .expect("the root ran");
  assert!(colors.get_untracked().is_empty());
  run_until(&mut shell, "red", |_| {
    colors.get_untracked() == [Color::rgb(255, 0, 0)]
  });
  path.set(blue);
  run_until(&mut shell, "blue", |_| {
    colors.get_untracked() == [Color::rgb(0, 0, 255)]
  });
  // The job and its source are gone, so the shell sleeps.
  let waited = Instant::now();
  shell
    .dispatch(Some(Duration::from_secs(2)))
    .expect("the connection works");
  let waited = waited.elapsed();
  assert!(
    waited >= Duration::from_millis(1950),
    "something woke the loop after {waited:?}"
  );

  let (child, _, _, before) = kept.borrow_mut().take().expect("the root ran");
  child.owner().dispose();
  runtime.flush();
  assert_eq!(runtime.node_count(), before, "everything it made is freed");
}

#[test]
#[ignore = "needs headless Sway"]
fn cx_toplevels_lists_the_shells_floating_window_and_closes_it() {
  let sway = Sway::start();
  type Kept = Option<(Toplevels, Signal<bool>)>;
  let kept: std::rc::Rc<std::cell::Cell<Kept>> = Default::default();
  let hold = std::rc::Rc::clone(&kept);
  let mut shell = Shell::new(sway.connect(), move |cx| {
    let open = cx.signal(true);
    cx.floating(
      FloatingWindow::new()
        .title("crabshell-floating")
        .width(300)
        .height(200)
        .visible(move || open.get())
        .on_close(move |_| open.set(false))
        .child(Text::new("floating")),
    );
    hold.set(Some((cx.toplevels(), open)));
  })
  .expect("the root closure runs");
  let (toplevels, open) = kept.take().expect("the root ran");
  assert!(
    shell.cx().toplevels().list() == toplevels.list(),
    "every caller shares one list"
  );
  let ours = || {
    let list = toplevels.list().get_untracked();
    list
      .into_iter()
      .find(|toplevel| toplevel.title == "crabshell-floating")
  };
  run_until(&mut shell, "the floating window listed", |_| {
    ours().is_some_and(|toplevel| toplevel.outputs == ["HEADLESS-1"])
  });

  // A new scale makes the platform tell the same list again, which
  // isn't set, so nothing that reads it runs.
  let runs = std::rc::Rc::new(std::cell::Cell::new(0));
  let counted = std::rc::Rc::clone(&runs);
  let list = toplevels.list();
  let watcher = shell.cx().child();
  watcher.effect(move || {
    list.with(|_| ());
    counted.set(counted.get() + 1);
  });
  Runtime::current().flush();
  let before = runs.get();
  sway.msg(&["output", "HEADLESS-1", "scale", "2"]);
  for _ in 0..10 {
    shell
      .dispatch(Some(Duration::from_millis(30)))
      .expect("the connection works");
  }
  assert_eq!(runs.get(), before, "an unchanged list was set again");
  watcher.owner().dispose();

  toplevels.close(ours().expect("listed").id);
  run_until(&mut shell, "the window to close", |_| !open.get_untracked());
  run_until(&mut shell, "an empty list", |_| {
    toplevels.list().get_untracked().is_empty()
  });
}

#[test]
#[ignore = "needs headless Sway"]
fn cx_window_manager_lists_sways_workspaces_and_switches_them() {
  let sway = Sway::start();
  let runtime = Runtime::current();
  runtime.flush();
  let before = runtime.node_count();
  let kept: std::rc::Rc<std::cell::Cell<Option<WindowManager>>> = Default::default();
  let hold = std::rc::Rc::clone(&kept);
  let mut shell = Shell::new(sway.connect(), move |cx| {
    cx.per_output(counter::bar);
    hold.set(Some(cx.window_manager()));
  })
  .expect("the root closure runs");
  let manager = kept.take().expect("the root ran");
  assert!(
    shell.cx().window_manager().windowsets() == manager.windowsets(),
    "every caller shares one list"
  );
  let named = |name: &str| {
    let on = manager.windowsets_on("HEADLESS-1");
    on.into_iter().find(|set| set.name == name)
  };
  run_until(&mut shell, "workspace 1", |_| {
    named("1").is_some_and(|set| set.active)
  });

  // A window keeps workspace 1 once another shows.
  let _app = AppWindow::new(&sway, "org.example.App", "another program");
  sway.msg(&["workspace", "two"]);
  run_until(&mut shell, "workspace two", |_| {
    named("two").is_some_and(|set| set.active)
  });
  manager.activate(named("1").expect("listed").id);
  run_until(&mut shell, "workspace 1 again", |_| {
    named("1").is_some_and(|set| set.active) && named("two").is_none()
  });
  let projection = manager.projections().get_untracked()[0].id;
  manager.create_windowset(projection, "made");
  run_until(&mut shell, "a new workspace", |_| {
    named("made").is_some_and(|set| set.active)
  });

  // Each output lists its own; workspace 1 moves with `assign`.
  let names_on = |output: &str| -> Vec<String> {
    let on = manager.windowsets_on(output).into_iter();
    on.map(|set| set.name).collect()
  };
  sway.msg(&["create_output"]);
  run_until(&mut shell, "HEADLESS-2's workspace", |_| {
    names_on("HEADLESS-2") == ["2"] && named("2").is_none()
  });
  let second = manager.windowsets_on("HEADLESS-2")[0].projection;
  manager.assign(named("1").expect("listed").id, second.expect("in one"));
  run_until(&mut shell, "workspace 1 on HEADLESS-2", |_| {
    names_on("HEADLESS-2").contains(&String::from("1")) && named("1").is_none()
  });
  settle(&mut shell);

  // A new scale makes the platform tell the same lists again, which
  // aren't set, so nothing that reads them runs.
  let runs = std::rc::Rc::new(std::cell::Cell::new(0));
  let counted = std::rc::Rc::clone(&runs);
  let watcher = shell.cx().child();
  watcher.effect(move || {
    manager.windowsets_on("HEADLESS-1");
    counted.set(counted.get() + 1);
  });
  runtime.flush();
  let ran = runs.get();
  sway.msg(&["output", "HEADLESS-1", "scale", "2"]);
  settle(&mut shell);
  assert_eq!(runs.get(), ran, "unchanged lists were set again");
  watcher.owner().dispose();
  // Nothing changes, so nothing wakes the shell.
  let started = Instant::now();
  shell
    .dispatch(Some(Duration::from_secs(2)))
    .expect("the connection works");
  let slept = started.elapsed();
  assert!(slept >= Duration::from_millis(1950), "woke after {slept:?}");

  drop(shell);
  runtime.flush();
  assert_eq!(runtime.node_count(), before, "everything it made is freed");
}

#[test]
#[ignore = "needs headless Sway"]
fn cx_outputs_lists_each_output_and_follows_its_changes() {
  use std::cell::{Cell, RefCell};
  use std::rc::Rc;

  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", "1"]);
  let runtime = Runtime::current();
  runtime.flush();
  let before = runtime.node_count();
  let kept: Rc<Cell<Option<ReadSignal<Vec<OutputInfo>>>>> = Rc::default();
  // What each bar's builder found of its own output as it built.
  let found: Rc<RefCell<Vec<Option<OutputInfo>>>> = Rc::default();
  let (hold, saw) = (Rc::clone(&kept), Rc::clone(&found));
  let mut shell = Shell::new(sway.connect(), move |cx| {
    let saw = Rc::clone(&saw);
    cx.per_output(move |cx, output| {
      let name = output.name();
      let all = cx.outputs().get_untracked();
      saw
        .borrow_mut()
        .push(all.into_iter().find(|info| info.name == name));
      counter::bar(cx, output)
    });
    hold.set(Some(cx.outputs()));
  })
  .expect("the root closure runs");
  let outputs = kept.take().expect("the root ran");
  assert!(
    shell.cx().outputs() == outputs,
    "every caller shares one list"
  );
  let named = |name: &str| {
    let all = outputs.get_untracked();
    all.into_iter().find(|info| info.name == name)
  };
  run_until(&mut shell, "HEADLESS-1's bar", |platform| {
    shown_on(platform, "HEADLESS-1").is_some()
  });
  let one = named("HEADLESS-1").expect("listed");
  let primary = shell.cx().clone();
  let chosen = primary.memo({
    let cx = primary.clone();
    move || cx.primary_output("HEADLESS-2").map(|o| o.name)
  });
  runtime.flush();
  assert_eq!(chosen.get().as_deref(), Some("HEADLESS-1"));
  assert_eq!((one.x, one.y, one.width, one.height), (0, 0, 1920, 1080));
  assert_eq!((one.scale, one.fractional_scale), (1, 1.0));
  // A config can name the types of its fields.
  let mode: Option<crabshell::Mode> = one.mode;
  assert_eq!(
    mode.map(|mode| (mode.width, mode.height)),
    Some((1920, 1080))
  );
  assert_eq!(one.transform, crabshell::Turn::default());
  assert_eq!(*found.borrow(), [Some(one)], "its bar's builder found it");

  // A binding that reads the list follows a new scale.
  let watcher = shell.cx().child();
  let scales = Rc::new(RefCell::new(Vec::new()));
  let seen = Rc::clone(&scales);
  watcher.effect(move || {
    let all = outputs.get();
    seen.borrow_mut().push(
      all
        .iter()
        .map(|info| info.fractional_scale)
        .collect::<Vec<_>>(),
    );
  });
  runtime.flush();
  sway.msg(&["output", "HEADLESS-1", "scale", "1.5"]);
  run_until(&mut shell, "HEADLESS-1 at 1.5", |_| {
    named("HEADLESS-1").is_some_and(|info| (info.fractional_scale, info.width) == (1.5, 1280))
  });
  runtime.flush();
  assert_eq!(scales.borrow().last(), Some(&vec![1.5]));

  // An output that comes is listed after the first, and one that goes
  // leaves the list.
  sway.msg(&["create_output"]);
  run_until(&mut shell, "HEADLESS-2's bar", |platform| {
    shown_on(platform, "HEADLESS-2").is_some()
  });
  let names = || -> Vec<String> {
    let all = outputs.get_untracked();
    all.into_iter().map(|info| info.name).collect()
  };
  assert_eq!(names(), ["HEADLESS-1", "HEADLESS-2"]);
  assert_eq!(chosen.get().as_deref(), Some("HEADLESS-2"));
  assert_eq!(found.borrow().len(), 2);
  assert!(found.borrow()[1].is_some(), "HEADLESS-2's builder found it");
  sway.msg(&["output", "HEADLESS-2", "unplug"]);
  run_until(&mut shell, "HEADLESS-2 to go", |_| {
    names() == ["HEADLESS-1"]
  });
  assert_eq!(chosen.get().as_deref(), Some("HEADLESS-1"));
  watcher.owner().dispose();

  drop(shell);
  runtime.flush();
  assert_eq!(runtime.node_count(), before, "everything it made is freed");
}

/// A shell told to end by SIGTERM or SIGINT, as `crabshell run` on Ctrl-C
/// or a session ending tells it, stops the programs it started and
/// removes its IPC socket, then ends by that signal, as it did before.
#[test]
#[ignore = "needs headless Sway"]
fn a_signal_ends_the_shell_with_its_programs_and_socket() {
  use std::os::unix::process::ExitStatusExt;

  run_as_child();
  for signal in ["TERM", "INT"] {
    let sway = Sway::start();
    let mut shell = ExampleBar::spawn(
      &sway,
      this_as_shell(
        module_path!(),
        "a_signal_ends_the_shell_with_its_programs_and_socket",
      ),
      &[(CHILD, "programs")],
    );
    let line = shell.wait_for("the program is ");
    let pid: u32 = line
      .rsplit(' ')
      .next()
      .and_then(|pid| pid.trim().parse().ok())
      .expect("a pid");
    let socket = sway
      .runtime_dir()
      .join("crabshell")
      .join(format!("ipc-{}.sock", sway.display()));
    assert!(socket.exists(), "the IPC socket is there");
    let sent = Command::new("kill")
      .args([format!("-{signal}"), shell.child.id().to_string()])
      .status()
      .expect("kill runs");
    assert!(sent.success());
    let status = shell.exit_status().expect("the shell exits");
    let number = if signal == "TERM" { 15 } else { 2 };
    assert_eq!(status.signal(), Some(number), "{status}");
    assert!(!socket.exists(), "the shell removed its socket");
    let deadline = Instant::now() + TIMEOUT;
    while Path::new(&format!("/proc/{pid}")).exists() {
      assert!(Instant::now() < deadline, "its program {pid} still runs");
      std::thread::sleep(Duration::from_millis(50));
    }
  }
}

/// Under Sway, `cx.toplevels()` gives each window the workspace and
/// rectangle Sway's tree has for it, and keeps the focus order: the
/// window focused at the start first, then the one focused since. A
/// window moved to the scratchpad is hidden.
#[test]
#[ignore = "needs headless Sway"]
fn cx_toplevels_places_sways_windows_and_orders_them_by_focus() {
  run_as_child();
  let sway = Sway::start();
  sway.msg(&["default_border", "none"]);
  let _one = AppWindow::new(&sway, "app", "one");
  sway.msg(&["workspace", "2"]);
  let _two = AppWindow::new(&sway, "app", "two");
  let _shell = ExampleBar::spawn(
    &sway,
    this_as_shell(
      module_path!(),
      "cx_toplevels_places_sways_windows_and_orders_them_by_focus",
    ),
    &[(CHILD, "toplevels")],
  );
  // Where Sway's tree puts the window titled `title`.
  let rect = |title: &str| {
    let tree: serde_json::Value =
      serde_json::from_str(&sway.msg(&["-t", "get_tree", "-r"])).expect("swaymsg prints the tree");
    fn find<'a>(node: &'a serde_json::Value, title: &str) -> Option<&'a serde_json::Value> {
      if node["name"] == title && node["shell"].is_string() {
        return Some(node);
      }
      let mut kids = node["nodes"].as_array().into_iter().flatten();
      kids.find_map(|kid| find(kid, title))
    }
    let node = find(&tree, title).expect("the window is in the tree");
    let (outer, inner) = (&node["rect"], &node["window_rect"]);
    let at = |key: &str| outer[key].as_i64().unwrap_or(0) + inner[key].as_i64().unwrap_or(0);
    let size = |key: &str| inner[key].as_i64().unwrap_or(0);
    format!(
      "{},{},{},{}",
      at("x"),
      at("y"),
      size("width"),
      size("height")
    )
  };
  let wait = |want: &str| {
    let deadline = Instant::now() + TIMEOUT;
    loop {
      let reply = ipc_call(&sway, "toplevels", "dump");
      if reply.contains(want) {
        return reply;
      }
      assert!(Instant::now() < deadline, "never {want}: {reply}");
      std::thread::sleep(Duration::from_millis(50));
    }
  };
  let placed = format!("one 1 {}; two 2 {}", rect("one"), rect("two"));
  wait(&format!("{placed} | two,one"));
  sway.msg(&["[title=one]", "focus"]);
  wait(&format!("{placed} | one,two"));
  sway.msg(&["[title=two]", "move", "scratchpad"]);
  wait("two! __i3_scratch ");
}

/// The title of the window Sway focuses.
fn focused_title(sway: &Sway) -> Option<String> {
  let tree: serde_json::Value =
    serde_json::from_str(&sway.msg(&["-t", "get_tree", "-r"])).expect("swaymsg prints the tree");
  fn find(node: &serde_json::Value) -> Option<String> {
    if node["focused"] == true {
      return node["name"].as_str().map(str::to_owned);
    }
    let mut kids = node["nodes"].as_array().into_iter().flatten();
    kids.find_map(find)
  }
  find(&tree)
}

/// Waits until Sway focuses the window titled `title`.
fn wait_for_focus(sway: &Sway, title: &str) {
  let deadline = Instant::now() + TIMEOUT;
  while focused_title(sway).as_deref() != Some(title) {
    assert!(Instant::now() < deadline, "never focused {title}");
    std::thread::sleep(Duration::from_millis(50));
  }
}

#[test]
#[ignore = "needs headless Sway"]
fn the_window_switcher_opens_over_ipc_and_alts_release_focuses_its_pick() {
  run_as_child();
  let sway = Sway::start();
  let _one = AppWindow::new(&sway, "app", "one");
  let _two = AppWindow::new(&sway, "app", "two");
  let shell = ExampleBar::spawn(
    &sway,
    this_as_shell(
      module_path!(),
      "the_window_switcher_opens_over_ipc_and_alts_release_focuses_its_pick",
    ),
    &[(CHILD, "switcher")],
  );
  shell.wait_for("switcher open is false");
  sway.msg(&["[title=one]", "focus"]);
  sway.msg(&["[title=two]", "focus"]);
  wait_for_focus(&sway, "two");
  let mut keyboard = VirtualKeyboard::new(&sway);

  // Alt goes down, then the compositor's Alt+Tab bind would call this.
  keyboard.alt(true);
  assert_eq!(ipc_call(&sway, "switcher", "next"), "{\"ok\":\"\"}\n");
  shell.wait_for("switcher open is true");
  // Keys sent before the popover maps go to the window that had focus.
  shell.wait_for("the switcher has the keyboard");
  // A key the popover gets says it holds the keyboard.
  keyboard.shift(true);
  keyboard.shift(false);
  shell.wait_for("the switcher got Shift");
  keyboard.alt(false);
  shell.wait_for("switcher open is false");
  wait_for_focus(&sway, "one");

  // Closed without a pick, nothing moves.
  ipc_call(&sway, "switcher", "toggle");
  shell.wait_for("switcher open is true");
  ipc_call(&sway, "switcher", "close");
  shell.wait_for("switcher open is false");
  std::thread::sleep(Duration::from_millis(200));
  assert_eq!(focused_title(&sway).as_deref(), Some("one"));
}

/// `cx.exit(code)` ends the shell with that status, its programs stopped
/// and its IPC socket removed, as a greeter does once its session starts.
/// glibc's `exit` also drops the services, so the program check holds even
/// without the explicit stop, which stays because Rust doesn't promise it.
/// A program started just before, still waiting for its activation token,
/// starts without it.
#[test]
#[ignore = "needs headless Sway"]
fn cx_exit_ends_the_shell_with_its_status_programs_and_socket() {
  use std::io::Write;

  run_as_child();
  let sway = Sway::start();
  let started = sway.runtime_dir().join("started");
  let mut shell = ExampleBar::spawn(
    &sway,
    this_as_shell(
      module_path!(),
      "cx_exit_ends_the_shell_with_its_status_programs_and_socket",
    ),
    &[
      (CHILD, "exits"),
      ("EXIT_STARTS", &started.display().to_string()),
    ],
  );
  let line = shell.wait_for("the program is ");
  let pid: u32 = line
    .rsplit(' ')
    .next()
    .and_then(|pid| pid.trim().parse().ok())
    .expect("a pid");
  let socket = sway
    .runtime_dir()
    .join("crabshell")
    .join(format!("ipc-{}.sock", sway.display()));
  let mut client = std::os::unix::net::UnixStream::connect(&socket).expect("the IPC socket");
  writeln!(
    client,
    r#"{{"target":"shell","function":"exit","args":[]}}"#
  )
  .expect("asked");
  let status = shell.exit_status().expect("the shell exits");
  assert_eq!(status.code(), Some(3), "{status}");
  assert!(!socket.exists(), "the shell removed its socket");
  let deadline = Instant::now() + TIMEOUT;
  while !started.exists() {
    assert!(
      Instant::now() < deadline,
      "the program started at exit never ran"
    );
    std::thread::sleep(Duration::from_millis(50));
  }
  let deadline = Instant::now() + TIMEOUT;
  while Path::new(&format!("/proc/{pid}")).exists() {
    assert!(Instant::now() < deadline, "its program {pid} still runs");
    std::thread::sleep(Duration::from_millis(50));
  }
}
