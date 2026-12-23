use std::cell::Cell;

use super::*;

/// A bar that takes the keyboard, on HEADLESS-1 at scale 1, and a
/// virtual keyboard. The keyboard comes first, as on a real seat: Sway
/// gives a layer surface the keyboard as it maps.
fn typing(sway: &Sway) -> (Shell, VirtualKeyboard) {
  sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", "1"]);
  let keyboard = VirtualKeyboard::new(sway);
  let setup = Setup {
    keyboard: KeyboardFocus::Exclusive,
    ..PLAIN
  };
  let mut shell = Shell::build(sway, setup);
  shell.wait_for_bar("HEADLESS-1");
  (shell, keyboard)
}

#[test]
#[ignore = "needs headless Sway"]
fn keys_reach_a_bar_that_takes_the_keyboard_and_tab_and_enter_click() {
  let sway = Sway::start();
  let (mut shell, mut keyboard) = typing(&sway);
  let (knobs, id) = (shell.knobs, shell.window("HEADLESS-1"));
  keyboard.tap(keys::A);
  run_until(&mut shell.event_loop, "the a key", |_| {
    knobs.keys.with_untracked(|keys| !keys.is_empty())
  });
  let a = knobs.keys.with_untracked(|keys| keys[0].clone());
  assert_eq!(
    (a.key, a.text.as_deref(), a.repeat),
    (Key::Character('a'), Some("a"), false)
  );

  keyboard.tap(keys::TAB);
  run_until(
    &mut shell.event_loop,
    "the focus on the button",
    |platform| {
      platform
        .windows()
        .find(|(held, _)| *held == id)
        .and_then(|(_, window)| window.focused())
        .is_some()
    },
  );
  keyboard.tap(keys::ENTER);
  run_until(&mut shell.event_loop, "a click from Enter", |_| {
    knobs.clicks.get_untracked() == 1
  });
}

#[test]
#[ignore = "needs headless Sway"]
fn a_bar_takes_the_keyboard_once_its_focus_changes() {
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", "1"]);
  let mut keyboard = VirtualKeyboard::new(&sway);
  let mut shell = Shell::new(&sway);
  shell.wait_for_bar("HEADLESS-1");
  let knobs = shell.knobs;
  keyboard.tap(keys::A);
  settle(&mut shell.event_loop);
  assert!(
    knobs.keys.with_untracked(Vec::is_empty),
    "a bar without focus got a key"
  );
  assert!(!knobs.focused.get_untracked());

  knobs.keyboard.set(KeyboardFocus::Exclusive);
  run_until(&mut shell.event_loop, "focused", |_| {
    knobs.focused.get_untracked()
  });
  keyboard.tap(keys::A);
  run_until(&mut shell.event_loop, "the a key", |_| {
    knobs.keys.with_untracked(|keys| keys.len() == 1)
  });
  // Given up, the keyboard is gone at once, even where Sway sends keys on.
  knobs.keyboard.set(KeyboardFocus::None);
  run_until(&mut shell.event_loop, "unfocused", |_| {
    !knobs.focused.get_untracked()
  });
  keyboard.tap(keys::A);
  settle(&mut shell.event_loop);
  assert_eq!(knobs.keys.with_untracked(Vec::len), 1, "a key after None");
  // Asked for again, it comes back.
  knobs.keyboard.set(KeyboardFocus::Exclusive);
  run_until(&mut shell.event_loop, "focused again", |_| {
    knobs.focused.get_untracked()
  });
  keyboard.tap(keys::A);
  run_until(&mut shell.event_loop, "a key again", |_| {
    knobs.keys.with_untracked(|keys| keys.len() == 2)
  });
}

#[test]
#[ignore = "needs headless Sway"]
fn alt_held_before_the_bar_takes_the_keyboard_is_released_to_it() {
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", "1"]);
  let mut keyboard = VirtualKeyboard::new(&sway);
  let mut shell = Shell::new(&sway);
  shell.wait_for_bar("HEADLESS-1");
  let knobs = shell.knobs;
  // A watch that panics is told of each key all the same.
  let told = Rc::new(Cell::new(0));
  let tell = Rc::clone(&told);
  shell.event_loop.platform().watch_key_releases(move |_| {
    tell.set(tell.get() + 1);
    panic!("watching");
  });
  // Alt goes down elsewhere, as for Alt+Tab, then the switcher shows.
  keyboard.alt(true);
  settle(&mut shell.event_loop);
  knobs.keyboard.set(KeyboardFocus::Exclusive);
  settle(&mut shell.event_loop);
  keyboard.tap(keys::TAB);
  keyboard.alt(false);
  run_until(&mut shell.event_loop, "Alt's release", |_| {
    knobs
      .released
      .with_untracked(|keys| keys.iter().any(|key| key.key == Key::Alt))
  });
  let released: Vec<Key> = knobs
    .released
    .with_untracked(|keys| keys.iter().map(|key| key.key.clone()).collect());
  assert_eq!(released, [Key::Tab, Key::Alt]);
  assert_eq!(told.get(), 2);
  let event = knobs.released.with_untracked(|keys| keys[1].clone());
  assert_eq!((event.text, event.repeat), (None, false));
  let pressed: Vec<Key> = knobs
    .keys
    .with_untracked(|keys| keys.iter().map(|key| key.key.clone()).collect());
  assert_eq!(pressed, [Key::Tab], "on_key got only the press it saw");
}

/// Whether an x reached the bar's `on_key`.
fn got_x(knobs: Knobs) -> bool {
  knobs
    .keys
    .with_untracked(|keys| keys.iter().any(|key| key.key == Key::Character('x')))
}

#[test]
#[ignore = "needs headless Sway"]
fn a_bar_that_inhibits_shortcuts_gets_the_keys_sway_binds() {
  let sway = Sway::start();
  sway.msg(&["bindsym", "x", "workspace", "number", "7"]);
  let (mut shell, mut keyboard) = typing(&sway);
  let knobs = shell.knobs;
  keyboard.tap(keys::X);
  settle(&mut shell.event_loop);
  assert!(!got_x(knobs), "Sway's binding let x through");
  assert!(
    sway.msg(&["-r", "-t", "get_workspaces"]).contains("\"7\""),
    "Sway's binding didn't run"
  );

  knobs.inhibit.set(true);
  run_until(&mut shell.event_loop, "Sway to honor it", |_| {
    knobs.inhibited.get_untracked()
  });
  settle(&mut shell.event_loop);
  // Inhibiting, nothing wakes the shell: one dispatch sleeps the whole
  // time.
  let started = Instant::now();
  shell
    .event_loop
    .dispatch(Some(Duration::from_secs(2)))
    .expect("the connection works");
  let slept = started.elapsed();
  assert!(slept >= Duration::from_millis(1900), "woke after {slept:?}");
  keyboard.tap(keys::X);
  run_until(&mut shell.event_loop, "x at the bar", |_| got_x(knobs));

  // Asked no more, Sway takes x again.
  knobs.inhibit.set(false);
  run_until(&mut shell.event_loop, "the inhibitor gone", |_| {
    !knobs.inhibited.get_untracked()
  });
  let typed = knobs.keys.with_untracked(Vec::len);
  keyboard.tap(keys::X);
  settle(&mut shell.event_loop);
  assert_eq!(knobs.keys.with_untracked(Vec::len), typed);
}

#[test]
#[ignore = "needs headless Sway"]
fn shortcuts_inhibited_follows_sway_and_turns_false_as_the_bar_goes() {
  let sway = Sway::start();
  let (mut shell, _keyboard) = typing(&sway);
  let knobs = shell.knobs;
  knobs.inhibit.set(true);
  run_until(&mut shell.event_loop, "Sway to honor it", |_| {
    knobs.inhibited.get_untracked()
  });
  sway.msg(&["seat", "-", "shortcuts_inhibitor", "deactivate"]);
  run_until(&mut shell.event_loop, "Sway taking them back", |_| {
    !knobs.inhibited.get_untracked()
  });
  sway.msg(&["seat", "-", "shortcuts_inhibitor", "activate"]);
  run_until(&mut shell.event_loop, "Sway giving them again", |_| {
    knobs.inhibited.get_untracked()
  });

  // The output goes, and the bar's inhibitor with it.
  sway.msg(&["output", "HEADLESS-1", "unplug"]);
  run_until(&mut shell.event_loop, "the bar gone", |platform| {
    platform.windows().next().is_none()
  });
  assert!(!knobs.inhibited.get_untracked());
}

#[test]
#[ignore = "needs headless Sway"]
fn a_held_key_repeats_until_released_and_then_nothing_wakes() {
  let sway = Sway::start();
  let (mut shell, mut keyboard) = typing(&sway);
  let knobs = shell.knobs;
  keyboard.press(keys::A);
  run_until(&mut shell.event_loop, "three repeats", |_| {
    knobs
      .keys
      .with_untracked(|keys| keys.iter().filter(|key| key.repeat).count() >= 3)
  });
  keyboard.release(keys::A);
  settle(&mut shell.event_loop);
  let typed = knobs.keys.with_untracked(Vec::len);
  // No repeat timer is left: one dispatch sleeps the whole time.
  let before = shell.event_loop.platform().stats().iterations;
  let started = std::time::Instant::now();
  shell
    .event_loop
    .dispatch(Some(Duration::from_secs(2)))
    .expect("the connection works");
  assert!(
    started.elapsed() >= Duration::from_millis(1900),
    "{:?}",
    started.elapsed()
  );
  assert_eq!(shell.event_loop.platform().stats().iterations, before + 1);
  assert_eq!(knobs.keys.with_untracked(Vec::len), typed);
}

#[test]
#[ignore = "needs headless Sway"]
fn a_key_held_as_the_keyboard_goes_stops_repeating() {
  let sway = Sway::start();
  let (mut shell, mut keyboard) = typing(&sway);
  let knobs = shell.knobs;
  keyboard.press(keys::A);
  run_until(&mut shell.event_loop, "a repeat", |_| {
    knobs
      .keys
      .with_untracked(|keys| keys.iter().any(|key| key.repeat))
  });
  keyboard.unplug();
  settle(&mut shell.event_loop);
  let before = shell.event_loop.platform().stats().iterations;
  let started = std::time::Instant::now();
  shell
    .event_loop
    .dispatch(Some(Duration::from_secs(2)))
    .expect("the connection works");
  assert!(
    started.elapsed() >= Duration::from_millis(1900),
    "{:?}",
    started.elapsed()
  );
  assert_eq!(shell.event_loop.platform().stats().iterations, before + 1);
}

#[test]
#[ignore = "needs headless Sway"]
fn an_input_method_composes_and_commits_into_a_text_field() {
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", "1"]);
  let mut keyboard = VirtualKeyboard::new(&sway);
  let mut method = InputMethod::new(&sway);
  let setup = Setup {
    keyboard: KeyboardFocus::Exclusive,
    field: true,
    ..PLAIN
  };
  let mut shell = Shell::build(&sway, setup);
  let id = shell.wait_for_bar("HEADLESS-1");
  run_until(
    &mut shell.event_loop,
    "the input method to activate",
    |_| {
      method.poll();
      method.active()
    },
  );
  // What the first text field in the bar shows.
  fn field_text(node: crabshell_ui::NodeView<'_>) -> Option<String> {
    match node.content() {
      Content::Input(input) => Some(input.text.content().to_owned()),
      _ => node.children().find_map(field_text),
    }
  }
  let shown = |platform: &Platform| {
    platform
      .windows()
      .find(|(held, _)| *held == id)
      .and_then(|(_, window)| field_text(window.view().root()))
  };
  let before = method.dones();
  method.preedit("ni", 2);
  run_until(&mut shell.event_loop, "the preedit shown", |platform| {
    shown(platform).as_deref() == Some("ni")
  });
  // Sway ignores a commit whose serial isn't the latest `done`, so wait
  // for the one the field's answer brings.
  run_until(&mut shell.event_loop, "the field's answer", |_| {
    method.poll();
    method.dones() > before
  });
  assert_eq!(
    shell.knobs.typed.get_untracked(),
    "",
    "composing commits nothing"
  );

  method.commit("你");
  let typed = shell.knobs.typed;
  run_until(&mut shell.event_loop, "the committed text", |_| {
    typed.get_untracked() == "你"
  });
  // The field tells the input method what it now holds.
  run_until(&mut shell.event_loop, "the surrounding text", |_| {
    method.poll();
    method.surrounding() == "你"
  });
  // Tab moves to the password field, which input methods never see.
  keyboard.tap(keys::TAB);
  run_until(
    &mut shell.event_loop,
    "the input method to deactivate",
    |_| {
      method.poll();
      !method.active()
    },
  );
}

#[test]
#[ignore = "needs headless Sway"]
fn a_text_area_takes_keys_and_input_method_text_and_then_sleeps() {
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", "1"]);
  let mut keyboard = VirtualKeyboard::new(&sway);
  let mut method = InputMethod::new(&sway);
  let setup = Setup {
    keyboard: KeyboardFocus::Exclusive,
    field: true,
    area: true,
    ..PLAIN
  };
  let mut shell = Shell::build(&sway, setup);
  shell.wait_for_bar("HEADLESS-1");
  let typed = shell.knobs.typed;
  for key in [keys::H, keys::ENTER, keys::I] {
    keyboard.tap(key);
  }
  run_until(&mut shell.event_loop, "two typed lines", |_| {
    typed.get_untracked() == "h\ni"
  });
  run_until(
    &mut shell.event_loop,
    "the input method to activate",
    |_| {
      method.poll();
      method.active()
    },
  );
  method.commit("你");
  run_until(&mut shell.event_loop, "the committed text", |_| {
    typed.get_untracked() == "h\ni你"
  });
  // The input method is told the text with its line break.
  run_until(&mut shell.event_loop, "the surrounding text", |_| {
    method.poll();
    method.surrounding() == "h\ni你"
  });
  // A focused area wakes nothing while nothing happens. One event comes
  // after the input method's last change, as it does for a one-line
  // field, and then the loop sleeps.
  settle(&mut shell.event_loop);
  shell
    .event_loop
    .dispatch(Some(Duration::from_secs(1)))
    .expect("the connection works");
  sleeps_through(&mut shell.event_loop, Duration::from_secs(2));
}

/// The rectangle of the first text field in the bar.
fn field_rect(node: crabshell_ui::NodeView<'_>) -> Option<crabshell_ui::Rect> {
  match node.content() {
    Content::Input(_) => Some(node.rect()),
    _ => node.children().find_map(field_rect),
  }
}

#[test]
#[ignore = "needs headless Sway"]
fn dragging_selects_in_a_field_past_the_bar_and_shift_click_extends() {
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", "1"]);
  let mut keyboard = VirtualKeyboard::new(&sway);
  let mut pointer = VirtualPointer::new(&sway);
  let setup = Setup {
    keyboard: KeyboardFocus::Exclusive,
    field: true,
    ..PLAIN
  };
  let mut shell = Shell::build(&sway, setup);
  let id = shell.wait_for_bar("HEADLESS-1");
  shell.knobs.typed.set(String::from("hello"));
  settle(&mut shell.event_loop);
  let window = |platform: &Platform| {
    platform
      .windows()
      .find(|(held, _)| *held == id)
      .map(|(_, window)| (field_rect(window.view().root()), window.field()))
  };
  let (rect, _) = window(shell.event_loop.platform()).expect("the bar");
  let rect = rect.expect("a field");
  let (x, y) = (rect.x as u32 + 1, (rect.y + rect.height / 2.0) as u32);
  pointer.move_to(x, y, (1920, 1080));
  settle(&mut shell.event_loop);
  pointer.press(VirtualPointer::LEFT);
  // Far below the bar: the press holds the pointer, so the bar still
  // hears where it goes.
  pointer.move_to(1900, 900, (1920, 1080));
  pointer.release(VirtualPointer::LEFT);
  run_until(
    &mut shell.event_loop,
    "the whole text selected",
    |platform| {
      window(platform)
        .and_then(|(_, field)| field)
        .is_some_and(|field| (field.anchor, field.cursor) == (0, 5))
    },
  );

  // A click inside places the caret; Shift and a click at the end
  // extend from there. Slower than a double click, which picks a word.
  std::thread::sleep(Duration::from_millis(450));
  pointer.move_to(x, y, (1920, 1080));
  pointer.press(VirtualPointer::LEFT);
  pointer.release(VirtualPointer::LEFT);
  run_until(
    &mut shell.event_loop,
    "the caret at the start",
    |platform| {
      window(platform)
        .and_then(|(_, field)| field)
        .is_some_and(|field| (field.anchor, field.cursor) == (0, 0))
    },
  );
  keyboard.shift(true);
  pointer.move_to(rect.right() as u32 - 1, y, (1920, 1080));
  pointer.press(VirtualPointer::LEFT);
  pointer.release(VirtualPointer::LEFT);
  keyboard.shift(false);
  run_until(
    &mut shell.event_loop,
    "the selection extended",
    |platform| {
      window(platform)
        .and_then(|(_, field)| field)
        .is_some_and(|field| (field.anchor, field.cursor) == (0, 5))
    },
  );
}

#[test]
#[ignore = "needs headless Sway"]
fn shift_released_while_the_keyboard_is_elsewhere_doesnt_extend_a_click() {
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", "1"]);
  let mut keyboard = VirtualKeyboard::new(&sway);
  let mut pointer = VirtualPointer::new(&sway);
  let setup = Setup {
    keyboard: KeyboardFocus::Exclusive,
    field: true,
    ..PLAIN
  };
  let mut shell = Shell::build(&sway, setup);
  let id = shell.wait_for_bar("HEADLESS-1");
  let knobs = shell.knobs;
  knobs.typed.set(String::from("hello"));
  settle(&mut shell.event_loop);
  let field = |platform: &Platform| {
    platform
      .windows()
      .find(|(held, _)| *held == id)
      .and_then(|(_, window)| window.field())
  };
  let rect = shell
    .event_loop
    .platform()
    .windows()
    .find(|(held, _)| *held == id)
    .and_then(|(_, window)| field_rect(window.view().root()))
    .expect("a field");
  let y = (rect.y + rect.height / 2.0) as u32;
  let mut click = |x: u32| {
    // Slower than a double click, which picks a word.
    std::thread::sleep(Duration::from_millis(450));
    pointer.move_to(x, y, (1920, 1080));
    pointer.press(VirtualPointer::LEFT);
    pointer.release(VirtualPointer::LEFT);
  };
  click(rect.x as u32 + 1);
  run_until(
    &mut shell.event_loop,
    "the caret at the start",
    |platform| field(platform).is_some_and(|field| (field.anchor, field.cursor) == (0, 0)),
  );
  keyboard.shift(true);
  settle(&mut shell.event_loop);
  // The keyboard goes to another program, and Shift comes up there.
  knobs.keyboard.set(KeyboardFocus::None);
  settle(&mut shell.event_loop);
  let app = AppWindow::new(&sway, "org.example.App", "another program");
  run_until(&mut shell.event_loop, "the keyboard to leave", |platform| {
    field(platform).is_none()
  });
  keyboard.shift(false);
  click(rect.right() as u32 - 1);
  settle(&mut shell.event_loop);
  drop(app);
  knobs.keyboard.set(KeyboardFocus::Exclusive);
  run_until(&mut shell.event_loop, "the keyboard back", |platform| {
    field(platform).is_some()
  });
  let state = field(shell.event_loop.platform()).expect("the field");
  assert_eq!((state.anchor, state.cursor), (5, 5), "a plain click");
}

#[test]
#[ignore = "needs headless Sway and wl-clipboard"]
fn ctrl_c_copies_a_field_to_other_programs_and_ctrl_v_pastes_from_them() {
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", "1"]);
  let mut keyboard = VirtualKeyboard::new(&sway);
  let setup = Setup {
    keyboard: KeyboardFocus::Exclusive,
    field: true,
    ..PLAIN
  };
  let mut shell = Shell::build(&sway, setup);
  shell.wait_for_bar("HEADLESS-1");
  let typed = shell.knobs.typed;
  for key in [keys::H, keys::E, keys::L, keys::L, keys::O] {
    keyboard.tap(key);
  }
  run_until(&mut shell.event_loop, "the typing", |_| {
    typed.get_untracked() == "hello"
  });
  keyboard.ctrl(keys::A);
  keyboard.ctrl(keys::C);
  settle(&mut shell.event_loop);

  // wl-paste waits for the shell to write, so the loop runs meanwhile.
  let paste = sway
    .client("wl-paste")
    .arg("--no-newline")
    .stdout(std::process::Stdio::piped())
    .spawn()
    .expect("wl-paste runs");
  let paste = Rc::new(RefCell::new(Some(paste)));
  let output = Rc::new(RefCell::new(None));
  let (child, out) = (Rc::clone(&paste), Rc::clone(&output));
  run_until(&mut shell.event_loop, "wl-paste to finish", move |_| {
    let mut child = child.borrow_mut();
    match child.as_mut().map(std::process::Child::try_wait) {
      Some(Ok(Some(_))) => {
        let done = child.take().expect("still held");
        *out.borrow_mut() = Some(done.wait_with_output().expect("its output"));
        true
      }
      _ => false,
    }
  });
  let pasted = output.borrow_mut().take().expect("wl-paste finished");
  assert_eq!(String::from_utf8_lossy(&pasted.stdout), "hello");

  let mut copy = sway
    .client("wl-copy")
    .args(["--foreground", "--paste-once", "pasted"])
    .spawn()
    .expect("wl-copy runs");
  // The shell hears of wl-copy's offer in its own time: until then,
  // Ctrl+V pastes what the field itself copied.
  // Retried a few times a second, so pastes don't race each other.
  let mut last = std::time::Instant::now() - Duration::from_secs(1);
  run_until(&mut shell.event_loop, "the paste from wl-copy", |_| {
    if typed.get_untracked() != "pasted" && last.elapsed() > Duration::from_millis(300) {
      last = std::time::Instant::now();
      keyboard.ctrl(keys::A);
      keyboard.ctrl(keys::V);
    }
    typed.get_untracked() == "pasted"
  });
  let _ = copy.kill();
  let _ = copy.wait();
}

/// What `command` prints once it exits, the loop running meanwhile, since
/// a reader waits for the shell to write.
pub(super) fn output_of(shell: &mut Shell, mut command: Command) -> String {
  let child = command
    .stdout(std::process::Stdio::piped())
    .spawn()
    .expect("the client runs");
  let child = Rc::new(RefCell::new(Some(child)));
  let output = Rc::new(RefCell::new(None));
  let (held, out) = (Rc::clone(&child), Rc::clone(&output));
  run_until(&mut shell.event_loop, "the client to finish", move |_| {
    let mut held = held.borrow_mut();
    match held.as_mut().map(std::process::Child::try_wait) {
      Some(Ok(Some(_))) => {
        let done = held.take().expect("still held");
        *out.borrow_mut() = Some(done.wait_with_output().expect("its output"));
        true
      }
      _ => false,
    }
  });
  let output = output.borrow_mut().take().expect("the client finished");
  String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
#[ignore = "needs headless Sway and wl-clipboard"]
fn a_drag_selection_becomes_the_primary_selection_and_a_middle_click_pastes_it() {
  let sway = Sway::start();
  sway.msg(&["output", "HEADLESS-1", "mode", "1920x1080", "scale", "1"]);
  let _keyboard = VirtualKeyboard::new(&sway);
  let mut pointer = VirtualPointer::new(&sway);
  let setup = Setup {
    keyboard: KeyboardFocus::Exclusive,
    field: true,
    ..PLAIN
  };
  let mut shell = Shell::build(&sway, setup);
  let id = shell.wait_for_bar("HEADLESS-1");
  let typed = shell.knobs.typed;
  typed.set(String::from("hello"));
  settle(&mut shell.event_loop);
  let rect = shell
    .event_loop
    .platform()
    .windows()
    .find(|(held, _)| *held == id)
    .and_then(|(_, window)| field_rect(window.view().root()))
    .expect("a field");
  let (x, y) = (rect.x as u32 + 1, (rect.y + rect.height / 2.0) as u32);
  pointer.move_to(x, y, (1920, 1080));
  settle(&mut shell.event_loop);
  pointer.press(VirtualPointer::LEFT);
  pointer.move_to(1900, y, (1920, 1080));
  pointer.release(VirtualPointer::LEFT);
  settle(&mut shell.event_loop);
  let mut paste = sway.client("wl-paste");
  paste.args(["--primary", "--no-newline"]);
  assert_eq!(output_of(&mut shell, paste), "hello");

  let mut copy = sway
    .client("wl-copy")
    .args(["--primary", "--foreground", "XY"])
    .spawn()
    .expect("wl-copy runs");
  // The shell hears of wl-copy's offer in its own time: until then, a
  // middle click pastes what the field offered, so the text is reset.
  // Each click's paste lands before the next reset, however slowly a busy
  // machine passes it on, unless it never comes.
  let mut clicked: Option<Instant> = None;
  let deadline = Instant::now() + Duration::from_secs(60);
  while typed.get_untracked() != "XYhello" {
    assert!(Instant::now() < deadline, "no middle-click paste in 60 s");
    let landed = typed.get_untracked() != "hello";
    if clicked.is_none_or(|at| landed || at.elapsed() > Duration::from_secs(2)) {
      typed.set(String::from("hello"));
      // In the field before the click, as a later write puts the caret at
      // its end.
      settle(&mut shell.event_loop);
      clicked = Some(Instant::now());
      pointer.move_to(x, y, (1920, 1080));
      pointer.press(VirtualPointer::MIDDLE);
      pointer.release(VirtualPointer::MIDDLE);
    }
    shell
      .event_loop
      .dispatch(Some(Duration::from_millis(20)))
      .expect("the connection works");
  }
  let _ = copy.kill();
  let _ = copy.wait();
}
