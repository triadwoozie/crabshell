use super::*;

/// Follows the clipboard, keeping each selection heard.
fn watch_clipboard(shell: &mut Shell) -> Rc<RefCell<Vec<Selection>>> {
  let heard = Rc::new(RefCell::new(Vec::new()));
  let keep = Rc::clone(&heard);
  let platform = shell.event_loop.platform();
  platform.watch_clipboard(move |selection| keep.borrow_mut().push(selection.clone()));
  heard
}

/// `wl-copy` offering `bytes` as `kind` until killed.
fn wl_copy(sway: &Sway, kind: &str, bytes: &[u8]) -> std::process::Child {
  use std::io::Write;
  let mut child = sway
    .client("wl-copy")
    .args(["--foreground", "--type", kind])
    .stdin(std::process::Stdio::piped())
    .spawn()
    .expect("wl-copy runs");
  let mut stdin = child.stdin.take().expect("its stdin");
  stdin.write_all(bytes).expect("wl-copy reads its stdin");
  child
}

fn stop(mut child: std::process::Child) {
  let _ = child.kill();
  let _ = child.wait();
}

#[test]
#[ignore = "needs headless Sway and wl-clipboard"]
fn the_clipboard_watch_follows_wl_copy_without_the_keyboard_and_sets_what_wl_paste_reads() {
  let sway = Sway::start();
  let mut shell = Shell::new(&sway);
  shell.wait_for_bar("HEADLESS-1");
  let heard = watch_clipboard(&mut shell);
  let last = move || heard.borrow().last().cloned().unwrap_or_default();
  let copy = wl_copy(&sway, "text/plain;charset=utf-8", b"first");
  run_until(&mut shell.event_loop, "the copied text", |_| {
    last().text.as_deref() == Some("first")
  });
  stop(copy);

  shell
    .event_loop
    .platform()
    .set_clipboard_text(String::from("from the shell"));
  // Sway has the text once the shell hears it back, and a wl-paste started
  // sooner can find the clipboard empty.
  run_until(&mut shell.event_loop, "its own text heard", |_| {
    last().text.as_deref() == Some("from the shell")
  });
  let mut paste = sway.client("wl-paste");
  paste.arg("--no-newline");
  assert_eq!(output_of(&mut shell, paste), "from the shell");
}

#[test]
#[ignore = "needs headless Sway and wl-clipboard"]
fn the_clipboard_watch_reads_images_when_asked_and_refuses_what_is_too_large() {
  let (logs, _logging) = capture_logs();
  let sway = Sway::start();
  let mut shell = Shell::new(&sway);
  shell.wait_for_bar("HEADLESS-1");
  let heard = watch_clipboard(&mut shell);
  let last = || heard.borrow().last().cloned().unwrap_or_default();
  // Each copy takes the clipboard from the one before, so the clipboard
  // is never empty between them.
  let mut copies = Vec::new();

  copies.push(wl_copy(&sway, "text/plain", b"before"));
  run_until(&mut shell.event_loop, "the text", |_| {
    last().text.as_deref() == Some("before")
  });
  let png = b"\x89PNG not really".to_vec();
  copies.push(wl_copy(&sway, "image/png", &png));
  run_until(
    &mut shell.event_loop,
    "an image while images are off",
    |_| last() == Selection::default(),
  );

  shell.event_loop.platform().read_clipboard_images(true);
  copies.push(wl_copy(&sway, "image/png", &png));
  run_until(&mut shell.event_loop, "the image", |_| {
    last().image == Some((String::from("image/png"), png.clone()))
  });

  copies.push(wl_copy(&sway, "image/png", &vec![7; 8 * 1024 * 1024 + 1]));
  run_until(&mut shell.event_loop, "an image too large", |_| {
    logs.text().contains("an image over 8 MiB")
  });
  copies.push(wl_copy(
    &sway,
    "text/plain",
    &vec![b'a'; 4 * 1024 * 1024 + 1],
  ));
  run_until(&mut shell.event_loop, "text too large", |_| {
    logs.text().contains("over 4 MiB of text")
  });
  let largest = heard.borrow().iter().fold(0, |most, selection| {
    let text = selection.text.as_ref().map_or(0, String::len);
    let image = selection.image.as_ref().map_or(0, |(_, bytes)| bytes.len());
    most.max(text).max(image)
  });
  assert_eq!(largest, png.len(), "nothing too large was heard");
  copies.into_iter().for_each(stop);
}

#[test]
#[ignore = "needs headless Sway"]
fn the_clipboard_watch_hears_a_password_managers_hint_past_the_type_cap_and_reads_no_secret() {
  let sway = Sway::start();
  let mut shell = Shell::new(&sway);
  shell.wait_for_bar("HEADLESS-1");
  let heard = watch_clipboard(&mut shell);
  // Another client offers a secret, as a password manager does, with the
  // hint last among 70 types, past the 64 an offer keeps.
  let fillers: Vec<String> = (0..68).map(|n| format!("x-filler/{n}")).collect();
  let mut types = vec!["text/plain;charset=utf-8"];
  types.extend(fillers.iter().map(String::as_str));
  types.push("x-kde-passwordManagerHint");
  assert_eq!(types.len(), 70);
  let mut manager = sway.connect();
  manager.platform().watch_clipboard(|_| {});
  manager
    .platform()
    .set_clipboard(&types, b"hunter2".to_vec());
  let expected = Selection {
    text: None,
    image: None,
    secret: true,
  };
  run_until(&mut shell.event_loop, "the secret", |_| {
    manager
      .dispatch(Some(Duration::ZERO))
      .expect("the connection works");
    heard.borrow().last() == Some(&expected)
  });
}

#[test]
#[ignore = "needs headless Sway"]
fn a_new_paste_drops_one_still_waiting_on_a_program_that_doesnt_write() {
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
  // Another program takes the clipboard, then stops answering for a while.
  let mut frozen = sway.connect();
  frozen.platform().watch_clipboard(|_| {});
  frozen.platform().set_clipboard_text(String::from("abc"));
  frozen
    .dispatch(Some(Duration::ZERO))
    .expect("the connection works");
  settle(&mut shell.event_loop);
  for _ in 0..3 {
    keyboard.ctrl(keys::V);
  }
  settle(&mut shell.event_loop);
  assert_eq!(typed.get_untracked(), "", "nothing came yet");
  let mut dispatch_both = |shell: &mut Shell| {
    frozen
      .dispatch(Some(Duration::ZERO))
      .expect("the connection works");
    shell
      .event_loop
      .dispatch(Some(Duration::from_millis(20)))
      .expect("the connection works");
  };
  let deadline = Instant::now() + Duration::from_secs(10);
  while typed.get_untracked().is_empty() {
    assert!(Instant::now() < deadline, "timed out waiting for the paste");
    dispatch_both(&mut shell);
  }
  let quiet = Instant::now() + Duration::from_secs(1);
  while Instant::now() < quiet {
    dispatch_both(&mut shell);
  }
  assert_eq!(typed.get_untracked(), "abc", "one paste, not three");
}

#[test]
#[ignore = "needs headless Sway and wl-clipboard"]
fn a_clipboard_watch_that_panics_is_logged_and_kept() {
  let (logs, _logging) = capture_logs();
  let sway = Sway::start();
  let mut shell = Shell::new(&sway);
  shell.wait_for_bar("HEADLESS-1");
  let heard = Rc::new(RefCell::new(Vec::new()));
  let keep = Rc::clone(&heard);
  shell
    .event_loop
    .platform()
    .watch_clipboard(move |selection| {
      keep.borrow_mut().push(selection.text.clone());
      panic!("clipboard panic");
    });
  let first = wl_copy(&sway, "text/plain", b"one");
  // The empty clipboard there at the start panics first, so the wait is
  // for "one" itself: a second copy started sooner could land before it.
  run_until(&mut shell.event_loop, "the panic logged", |_| {
    heard.borrow().last() == Some(&Some(String::from("one")))
      && logs
        .text()
        .contains("a clipboard watch panicked: clipboard panic")
  });
  let second = wl_copy(&sway, "text/plain", b"two");
  run_until(&mut shell.event_loop, "the watch kept", |_| {
    heard.borrow().last() == Some(&Some(String::from("two")))
  });
  stop(first);
  stop(second);
}

#[test]
#[ignore = "needs headless Sway and wl-clipboard"]
fn the_clipboard_wakes_nothing_while_it_doesnt_change_or_while_nothing_follows_it() {
  let sway = Sway::start();
  let mut shell = Shell::new(&sway);
  shell.wait_for_bar("HEADLESS-1");
  settle(&mut shell.event_loop);
  // Nothing follows the clipboard, so a copy wakes nothing.
  let copy = wl_copy(&sway, "text/plain", b"unheard");
  let asleep = |shell: &mut Shell| {
    let started = Instant::now();
    shell
      .event_loop
      .dispatch(Some(Duration::from_secs(2)))
      .expect("the connection works");
    started.elapsed()
  };
  let slept = asleep(&mut shell);
  assert!(slept >= Duration::from_millis(1900), "woke after {slept:?}");
  stop(copy);

  let heard = watch_clipboard(&mut shell);
  let copy = wl_copy(&sway, "text/plain", b"heard");
  run_until(&mut shell.event_loop, "the copy", |_| {
    heard.borrow().last().and_then(|last| last.text.as_deref()) == Some("heard")
  });
  settle(&mut shell.event_loop);
  let count = heard.borrow().len();
  let slept = asleep(&mut shell);
  assert!(slept >= Duration::from_millis(1900), "woke after {slept:?}");
  assert_eq!(heard.borrow().len(), count);
  stop(copy);
}
