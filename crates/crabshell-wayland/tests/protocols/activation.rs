//! Activation tokens, and when an activation, a close or a sync goes out.

use super::*;

/// Asks for an activation token for `app_id`, and dispatches until it
/// comes.
fn token(event_loop: &mut EventLoop, app_id: Option<&str>) -> String {
  let got: Rc<RefCell<Option<String>>> = Rc::default();
  let into = Rc::clone(&got);
  let asked = event_loop
    .platform()
    .request_activation_token(app_id, move |token| *into.borrow_mut() = Some(token));
  assert!(asked, "the compositor hands out tokens");
  wait(event_loop, "the token", |_| got.borrow().is_some());
  got.take().expect("the token")
}

#[test]
fn an_activation_token_names_the_last_tap_and_its_window() {
  let (fake, mut event_loop, clicks, cx) = tapped();
  assert!(event_loop.platform().offers_activation());
  // Before any input, there is no serial or surface to give.
  assert_eq!(token(&mut event_loop, Some("org.example.App")), "token-1");
  wait(&mut event_loop, "the token's end", |_| {
    fake.log().len() == 2
  });
  assert_eq!(
    fake.log(),
    [
      "token org.example.App serial none on none",
      "token destroyed"
    ]
  );

  fake.clear();
  fake.run(|state| state.tap((10.0, 10.0), 0.0, false));
  wait(&mut event_loop, "the click", |_| clicks.get() == 1);
  assert_eq!(token(&mut event_loop, None), "token-2");
  wait(&mut event_loop, "the token's end", |_| {
    fake.log().len() == 3
  });
  let down = fake.log()[0].clone();
  let serial = down.strip_prefix("down ").expect("the tap's serial");
  assert_eq!(
    fake.log()[1..],
    [
      format!("token none serial {serial} on panel"),
      String::from("token destroyed")
    ]
  );
  cx.owner().dispose();
}

#[test]
fn an_activation_token_names_the_last_clicks_press_and_its_window() {
  let (fake, mut event_loop, clicks, cx) = tapped();
  fake.run(|state| state.click((10.0, 10.0)));
  wait(&mut event_loop, "the click", |_| clicks.get() == 1);
  assert_eq!(token(&mut event_loop, Some("org.example.App")), "token-1");
  wait(&mut event_loop, "the token's end", |_| {
    fake.log().len() == 3
  });
  let press = fake.log()[0].clone();
  let serial = press.strip_prefix("press ").expect("the press's serial");
  assert_eq!(
    fake.log()[1..],
    [
      format!("token org.example.App serial {serial} on panel"),
      String::from("token destroyed")
    ]
  );
  cx.owner().dispose();
}

#[test]
fn a_panic_over_an_activation_token_is_logged_and_the_shell_goes_on() {
  let (_fake, mut event_loop, _, cx) = tapped();
  let logs = capture_logs(|| {
    let platform = event_loop.platform();
    // An app id the protocol can't carry is left out.
    assert!(platform.request_activation_token(Some("a\0b"), |_| panic!("launching")));
    assert_eq!(token(&mut event_loop, None), "token-2");
  });
  let line = "what an activation token was asked for panicked: launching";
  assert_eq!(logs.matches(line).count(), 1, "{logs}");
  cx.owner().dispose();
}

/// The bindings panic on a NUL byte, and a message over 4096 bytes ends
/// the connection.
#[test]
fn a_clipboard_type_the_protocol_cant_carry_is_left_out() {
  let (fake, mut event_loop, cx) = dnd_bars(|_| {
    let button = || Button::new(Text::new("copy"));
    (button(), button())
  });
  fake.run(|state| state.tap((10.0, 10.0), 0.0, false));
  wait(&mut event_loop, "the tap", |_| !fake.log().is_empty());
  run_for(&mut event_loop, Duration::from_millis(50));
  let long = "x".repeat(5000);
  let platform = event_loop.platform();
  platform.set_clipboard(&["a\0b", &long], b"none".to_vec());
  platform.set_clipboard(&["a\0b", &long, "text/plain"], b"one".to_vec());
  let ticket = platform.sync();
  wait(&mut event_loop, "the compositor", |event_loop| {
    event_loop.platform().synced(ticket)
  });
  cx.owner().dispose();
}

#[test]
fn without_xdg_activation_no_token_is_asked_for() {
  let (_fake, mut event_loop) = connect(Globals::default());
  let platform = event_loop.platform();
  assert!(!platform.offers_activation());
  assert!(
    !platform.request_activation_token(Some("org.example.App"), |_| { panic!("no token comes") })
  );
}

#[test]
fn deactivate_and_remove_go_out_with_a_commit_only_where_the_compositor_takes_them() {
  let (fake, mut event_loop) = connect(Globals {
    workspaces: Some(vec![
      ("one", Can::Activate | Can::Deactivate | Can::Remove),
      ("two", Can::Activate),
    ]),
    ..Globals::default()
  });
  let heard: Rc<RefCell<Vec<Windowset>>> = Rc::default();
  let log = Rc::clone(&heard);
  event_loop
    .platform()
    .watch_windowsets(move |sets, _| *log.borrow_mut() = sets.to_vec());
  wait(&mut event_loop, "the workspaces", |_| {
    heard.borrow().len() == 2
  });
  let (one, two) = {
    let heard = heard.borrow();
    assert!(heard[0].can_deactivate && heard[0].can_remove);
    assert!(!heard[1].can_deactivate && !heard[1].can_remove);
    (heard[0].id, heard[1].id)
  };

  let platform = event_loop.platform();
  platform.deactivate_windowset(one);
  platform.remove_windowset(one);
  platform.deactivate_windowset(two);
  platform.remove_windowset(two);
  wait(&mut event_loop, "the requests", |_| {
    fake.log().last().map(String::as_str) == Some("commit")
  });
  assert_eq!(fake.log(), ["deactivate one", "remove one", "commit"]);

  // Neither request goes out for a windowset that refuses both, and
  // each is logged.
  fake.clear();
  let logs = Logs::default();
  let writer = logs.clone();
  let subscriber = tracing_subscriber::fmt()
    .with_max_level(tracing::Level::DEBUG)
    .with_writer(move || writer.clone())
    .finish();
  let guard = tracing::subscriber::set_default(subscriber);
  let platform = event_loop.platform();
  platform.deactivate_windowset(two);
  platform.remove_windowset(two);
  drop(guard);
  let logged = logs.text();
  for what in ["deactivate", "remove"] {
    let line =
      format!("the compositor doesn't take {what} for this windowset, so it isn't sent id={two}");
    assert!(logged.contains(&line), "{logged}");
  }
  let platform = event_loop.platform();
  platform.activate_windowset(two);
  wait(&mut event_loop, "the activation", |_| {
    fake.log().last().map(String::as_str) == Some("commit")
  });
  assert_eq!(fake.log(), ["activate two", "commit"]);
}

/// A loop on a fake listing one other window, `editor`, with a panel
/// that holds the keyboard exclusively while `open`, and the editor's id.
fn switcher() -> (
  Fake,
  EventLoop,
  crabshell_reactive::Signal<bool>,
  WindowId,
  u64,
) {
  let (fake, mut event_loop) = connect(Globals {
    toplevels: true,
    pointer: true,
    ..Globals::default()
  });
  let heard: Rc<RefCell<Vec<u64>>> = Rc::default();
  let log = Rc::clone(&heard);
  event_loop.platform().watch_toplevels(move |list, _| {
    *log.borrow_mut() = list.iter().map(|toplevel| toplevel.id).collect();
  });
  let cx = Cx::new(Runtime::current().new_owner());
  let open = cx.signal(true);
  let panel = PanelWindow::new(&Output::new("FAKE-1"))
    .anchors(Edge::Top | Edge::Left | Edge::Right)
    .height(30)
    .keyboard_focus(move || match open.get() {
      true => KeyboardFocus::Exclusive,
      false => KeyboardFocus::None,
    });
  let panel = event_loop.platform().add_window(Window::new(&cx, panel));
  frames(&mut event_loop, panel, 1);
  wait(&mut event_loop, "the editor", |_| heard.borrow().len() == 1);
  let editor = heard.borrow()[0];
  (fake, event_loop, open, panel, editor)
}

/// The lines about the panel letting go of the keyboard and the editor's
/// activation, in the order they came.
fn letting_go(fake: &Fake) -> Vec<String> {
  let log = fake.log();
  let from = log
    .iter()
    .position(|line| line.contains("None") || line == "layer destroyed");
  let mut lines: Vec<String> = log[from.unwrap_or(log.len())..].to_vec();
  // The commit that applies the keyboard change, and no later frame's.
  if let Some(commit) = lines.iter().position(|line| line == "layer commit") {
    let rest = lines.split_off(commit + 1);
    lines.extend(rest.into_iter().filter(|line| line != "layer commit"));
  }
  lines
}

/// Hyprland refuses to focus a window while a layer surface holds the
/// keyboard exclusively, and gives the focus back to the window that had
/// it once the surface lets go. So a switcher that
/// lets go and activates its pick in one turn has the activation sent
/// after the commit that lets go.
#[test]
fn an_activation_goes_after_the_commit_that_lets_go_of_the_keyboard() {
  let (fake, mut event_loop, open, _, editor) = switcher();
  fake.clear();
  event_loop.platform().activate_toplevel(editor);
  open.set(false);
  wait(&mut event_loop, "the activation", |_| {
    let log = fake.log();
    log.iter().any(|line| line == "activate editor") && log.iter().any(|line| line.contains("None"))
  });
  assert_eq!(
    letting_go(&fake),
    ["keyboard Value(None)", "layer commit", "activate editor"]
  );
}

/// A window that holds the keyboard exclusively and is dropped a turn
/// later, as a `per_output` window is once its context goes, holds the
/// activation until it is destroyed; without such a window it goes at
/// once.
#[test]
fn an_activation_waits_while_a_window_holds_the_keyboard_exclusively() {
  let (fake, mut event_loop, _, panel, editor) = switcher();
  fake.clear();
  event_loop.platform().activate_toplevel(editor);
  run_for(&mut event_loop, Duration::from_millis(100));
  assert!(
    !fake.log().iter().any(|line| line == "activate editor"),
    "sent while held: {:?}",
    fake.log()
  );
  event_loop.platform().remove_window(panel);
  wait(&mut event_loop, "the activation", |_| {
    fake.log().iter().any(|line| line == "activate editor")
  });
  assert_eq!(letting_go(&fake), ["layer destroyed", "activate editor"]);

  fake.clear();
  event_loop.platform().activate_toplevel(editor);
  wait(&mut event_loop, "the activation", |_| {
    fake.log() == ["activate editor"]
  });
}

/// An output described a read after the first is listed by the time a
/// sync sent after the first is done: Wayland sends the answer after
/// every event before it.
#[test]
fn a_sync_is_done_after_every_event_sent_before_it() {
  let (_fake, mut event_loop) = connect(Globals {
    late_output: true,
    ..Globals::default()
  });
  let names = |event_loop: &mut EventLoop| -> Vec<String> {
    let outputs = event_loop.platform().outputs();
    outputs.map(|output| output.name.clone()).collect()
  };
  wait(&mut event_loop, "the first output", |event_loop| {
    !names(event_loop).is_empty()
  });
  assert_eq!(names(&mut event_loop), ["FAKE-1"], "FAKE-2 comes later");
  let ticket = event_loop.platform().sync();
  assert!(!event_loop.platform().synced(ticket));
  wait(&mut event_loop, "the sync", |event_loop| {
    event_loop.platform().synced(ticket)
  });
  assert_eq!(names(&mut event_loop), ["FAKE-1", "FAKE-2"]);
  assert!(event_loop.platform().synced(ticket - 1), "an older ticket");
}
