//! Drags into, out of and between windows.

use super::*;

/// The serial the fake's last `press_out` pressed with, once it has.
fn press_serial(fake: &Fake, event_loop: &mut EventLoop) -> String {
  let press = || {
    let log = fake.log();
    let press = log
      .iter()
      .rev()
      .find_map(|line| line.strip_prefix("press "));
    press.map(String::from)
  };
  wait(event_loop, "the press", |_| press().is_some());
  press().expect("a press")
}

type Dropped = Rc<RefCell<Vec<DragContent>>>;

fn content_target(dropped: &Dropped, hovered: crabshell_reactive::Signal<bool>) -> Button {
  let dropped = Rc::clone(dropped);
  Button::new(Text::new("in"))
    .on_drop_content(move |_, content| dropped.borrow_mut().push(content))
    .drop_hovered(hovered)
}

#[test]
fn another_programs_drag_lights_a_button_and_drops_its_uris_there() {
  let dropped = Dropped::default();
  let mut hovered = None;
  let (fake, mut event_loop, cx) = dnd_bars(|cx| {
    let lit = cx.signal(false);
    hovered = Some(lit);
    (
      content_target(&dropped, lit),
      Button::new(Text::new("other")),
    )
  });
  let hovered = hovered.expect("built");
  let list = b"# a comment\r\nfile:///a\r\n\r\nfile:///b c\r\n".to_vec();
  fake.run(move |state| {
    let types: &[&str] = &["text/plain", "text/uri-list"];
    state.drag_enter(0, (150.0, 10.0), Some((types, list)));
  });
  run_for(&mut event_loop, Duration::from_millis(30));
  assert!(!hovered.get(), "beside the button");
  fake.run(|state| state.drag_motion((50.0, 10.0)));
  logged(&fake, &mut event_loop, "accept text/uri-list");
  assert!(hovered.get());
  fake.run(|state| state.drag_drop());
  wait(&mut event_loop, "the drop", |_| {
    !dropped.borrow().is_empty()
  });
  let uris = vec![String::from("file:///a"), String::from("file:///b c")];
  assert_eq!(*dropped.borrow(), [DragContent::Uris(uris)]);
  assert!(!hovered.get());
  logged(&fake, &mut event_loop, "finish");
  let log = fake.log();
  assert!(
    log.contains(&String::from("receive text/uri-list")),
    "{log:?}"
  );
  asleep_after(&mut event_loop);
  cx.owner().dispose();
}

#[test]
fn a_drop_past_its_cap_drops_nothing_and_text_drops_as_text() {
  let dropped = Dropped::default();
  let (fake, mut event_loop, cx) = dnd_bars(|cx| {
    let target = content_target(&dropped, cx.signal(false));
    (target, Button::new(Text::new("other")))
  });
  let mut list = b"file:///".to_vec();
  list.resize(1024 * 1024 + 1, b'a');
  fake.run(move |state| {
    let types: &[&str] = &["text/uri-list"];
    state.drag_enter(0, (50.0, 10.0), Some((types, list)));
  });
  logged(&fake, &mut event_loop, "accept text/uri-list");
  fake.run(|state| state.drag_drop());
  logged(&fake, &mut event_loop, "finish");
  run_for(&mut event_loop, Duration::from_millis(30));
  assert!(dropped.borrow().is_empty(), "over 1 MiB of URIs");

  fake.clear();
  fake.run(|state| {
    let types: &[&str] = &["text/plain;charset=utf-8"];
    state.drag_enter(
      0,
      (50.0, 10.0),
      Some((types, vec![b'a'; 4 * 1024 * 1024 + 1])),
    );
  });
  logged(&fake, &mut event_loop, "accept text/plain;charset=utf-8");
  fake.run(|state| state.drag_drop());
  logged(&fake, &mut event_loop, "finish");
  run_for(&mut event_loop, Duration::from_millis(30));
  assert!(dropped.borrow().is_empty(), "over 4 MiB of text");

  fake.clear();
  fake.run(|state| {
    let types: &[&str] = &["UTF8_STRING"];
    state.drag_enter(0, (50.0, 10.0), Some((types, b"hi".to_vec())));
  });
  logged(&fake, &mut event_loop, "accept UTF8_STRING");
  fake.run(|state| state.drag_drop());
  wait(&mut event_loop, "the text", |_| {
    !dropped.borrow().is_empty()
  });
  assert_eq!(*dropped.borrow(), [DragContent::Text(String::from("hi"))]);
  assert!(fake.log().contains(&String::from("receive UTF8_STRING")));
  cx.owner().dispose();
}

/// Reads everything `stream` gets while the loop runs, until it closes.
fn read_all(event_loop: &mut EventLoop, mut stream: std::os::unix::net::UnixStream) -> Vec<u8> {
  use std::io::Read;
  stream.set_nonblocking(true).expect("non-blocking");
  let (mut bytes, mut chunk) = (Vec::new(), [0; 64 * 1024]);
  wait(event_loop, "the bytes", |_| match stream.read(&mut chunk) {
    Ok(0) => true,
    Ok(n) => {
      bytes.extend_from_slice(&chunk[..n]);
      false
    }
    Err(error) if error.kind() == io::ErrorKind::WouldBlock => false,
    Err(error) => panic!("{error}"),
  });
  bytes
}

/// Asks the drag the shell started for `kind`, as another program would.
fn read_started(fake: &Fake, event_loop: &mut EventLoop, kind: &'static str) -> Vec<u8> {
  read_all(event_loop, ask_started(fake, kind))
}

/// As [`read_started`], leaving the reading to the test.
fn ask_started(fake: &Fake, kind: &'static str) -> std::os::unix::net::UnixStream {
  let (sent, received) = std::sync::mpsc::channel();
  fake.run(move |state| sent.send(state.read_started(kind)).expect("the test waits"));
  received.recv().expect("a stream")
}

/// A drag of `text` gone out of its window, for other programs to read.
fn dragged_out(text: &str) -> (Fake, EventLoop, Cx) {
  let (fake, mut event_loop, cx) = dnd_bars(|_| {
    let content = DragContent::Text(text.to_owned());
    let source = Button::new(Text::new("drag")).drag_content(Some(content));
    (source, Button::new(Text::new("other")))
  });
  fake.run(|state| state.press_out(0, (10.0, 10.0), (10.0, -20.0)));
  wait(&mut event_loop, "the drag", |_| {
    fake.log().iter().any(|line| line.starts_with("start_drag"))
  });
  (fake, event_loop, cx)
}

/// More than a pipe or a socket holds, and no two parts of it alike.
fn long_text() -> String {
  (0..200_000).map(|n| format!("{n},")).collect()
}

#[test]
fn a_program_that_stops_reading_never_blocks_the_shell_and_later_gets_the_rest() {
  let text = long_text();
  let (fake, mut event_loop, cx) = dragged_out(&text);
  let stream = ask_started(&fake, "UTF8_STRING");
  // Lets go of the stream in the end, so a shell that blocks fails the
  // test instead of hanging it.
  let spare = stream.try_clone().expect("a second handle");
  let (finished, rescue) = std::sync::mpsc::channel::<()>();
  let rescuer = std::thread::spawn(move || {
    if rescue.recv_timeout(Duration::from_secs(3)).is_err() {
      let _ = spare.shutdown(std::net::Shutdown::Both);
    }
  });
  let start = Instant::now();
  run_for(&mut event_loop, Duration::from_millis(100));
  assert!(
    start.elapsed() < Duration::from_secs(2),
    "the shell blocked"
  );
  asleep_after(&mut event_loop);
  let read = read_all(&mut event_loop, stream);
  assert!(read == text.as_bytes(), "read {} bytes", read.len());
  asleep_after(&mut event_loop);
  drop(finished);
  let _ = rescuer.join();
  cx.owner().dispose();
}

#[test]
fn a_program_reading_into_a_regular_file_gets_everything_and_a_full_disk_is_logged() {
  let text = long_text();
  let (fake, mut event_loop, cx) = dragged_out(&text);
  let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
    .join(format!("read-into-{}.txt", std::process::id()));
  let file = std::fs::File::create(&path).expect("a file");
  fake.run(move |state| state.read_started_into("UTF8_STRING", file));
  wait(&mut event_loop, "the file", |_| {
    std::fs::metadata(&path).is_ok_and(|file| file.len() == text.len() as u64)
  });
  let written = std::fs::read(&path).expect("the file");
  let _ = std::fs::remove_file(&path);
  assert!(written == text.as_bytes());

  // Every write to `/dev/full` fails, as on a full disk.
  let full = std::fs::File::options().write(true).open("/dev/full");
  let full = full.expect("/dev/full");
  let logs = capture_logs(|| {
    fake.run(move |state| state.read_started_into("UTF8_STRING", full));
    run_for(&mut event_loop, Duration::from_millis(100));
  });
  assert!(logs.contains("No space left on device"), "{logs}");
  cx.owner().dispose();
}

#[test]
fn past_64_unfinished_reads_the_oldest_is_dropped_and_finished_ones_dont_count() {
  let text = long_text();
  let (fake, mut event_loop, cx) = dragged_out(&text);
  let oldest = ask_started(&fake, "UTF8_STRING");
  let second = ask_started(&fake, "UTF8_STRING");
  for _ in 0..64 {
    let read = read_started(&fake, &mut event_loop, "UTF8_STRING");
    assert_eq!(read.len(), text.len());
  }
  let logs = capture_logs(|| {
    let _stuck: Vec<_> = (0..63).map(|_| ask_started(&fake, "UTF8_STRING")).collect();
    run_for(&mut event_loop, Duration::from_millis(100));
    let cut = read_all(&mut event_loop, oldest);
    assert!(cut.len() < text.len(), "the oldest was let go");
    let whole = read_all(&mut event_loop, second);
    assert_eq!(whole.len(), text.len(), "the next oldest was kept");
  });
  assert_eq!(
    logs.matches("unfinished clipboard reads").count(),
    1,
    "{logs}"
  );
  run_for(&mut event_loop, Duration::from_millis(30));
  asleep_after(&mut event_loop);
  cx.owner().dispose();
}

#[test]
fn a_drag_leaving_its_window_offers_its_text_and_ends_when_taken() {
  let ends: Rc<RefCell<Vec<bool>>> = Rc::default();
  let (fake, mut event_loop, cx) = dnd_bars(|_| {
    let ends = Rc::clone(&ends);
    let source = Button::new(Text::new("drag"))
      .drag_content(Some(DragContent::Text(String::from("hello"))))
      .on_drag(move |_, drag| {
        if drag.phase == DragPhase::End {
          ends.borrow_mut().push(drag.dropped);
        }
      });
    (source, Button::new(Text::new("other")))
  });
  fake.run(|state| state.press_out(0, (10.0, 10.0), (10.0, -20.0)));
  let started = format!(
    "start_drag {} text/plain;charset=utf-8,UTF8_STRING,application/x-crabshell-drag",
    press_serial(&fake, &mut event_loop)
  );
  logged(&fake, &mut event_loop, &started);
  fake.run(|state| state.pointer_leave(0));
  run_for(&mut event_loop, Duration::from_millis(30));
  assert!(ends.borrow().is_empty(), "the leave doesn't end it");

  assert_eq!(
    read_started(&fake, &mut event_loop, "UTF8_STRING"),
    b"hello"
  );
  let private = read_started(&fake, &mut event_loop, "application/x-crabshell-drag");
  assert!(private.is_empty(), "the private type sends nothing");
  fake.run(|state| state.take_started());
  wait(&mut event_loop, "the end", |_| !ends.borrow().is_empty());
  assert_eq!(*ends.borrow(), [true]);
  logged(&fake, &mut event_loop, "source destroyed");
  cx.owner().dispose();
}

#[test]
fn a_typed_drag_crosses_from_one_window_to_a_button_in_another() {
  typed_drag_across(false);
}

/// The source's `dnd_drop_performed` may come before the target's drop.
#[test]
fn a_typed_drag_crosses_whichever_drop_event_comes_first() {
  typed_drag_across(true);
}

fn typed_drag_across(source_first: bool) {
  let ends: Rc<RefCell<Vec<bool>>> = Rc::default();
  let drops: Rc<RefCell<Vec<u32>>> = Rc::default();
  let mut hovered = None;
  let (fake, mut event_loop, cx) = dnd_bars(|cx| {
    let (ends, drops) = (Rc::clone(&ends), Rc::clone(&drops));
    let lit = cx.signal(false);
    hovered = Some(lit);
    let source = Button::new(Text::new("drag"))
      .drag_data(Some(7_u32))
      .on_drag(move |_, drag| {
        if drag.phase == DragPhase::End {
          ends.borrow_mut().push(drag.dropped);
        }
      });
    let target = Button::new(Text::new("in"))
      .on_drop(move |_, value: u32| drops.borrow_mut().push(value))
      .drop_hovered(lit);
    (source, target)
  });
  let hovered = hovered.expect("built");
  fake.run(|state| state.press_out(0, (10.0, 10.0), (10.0, 40.0)));
  let started = format!(
    "start_drag {} application/x-crabshell-drag",
    press_serial(&fake, &mut event_loop)
  );
  logged(&fake, &mut event_loop, &started);
  fake.run(|state| {
    state.pointer_leave(0);
    state.drag_enter(1, (50.0, 10.0), None);
  });
  logged(
    &fake,
    &mut event_loop,
    "accept application/x-crabshell-drag",
  );
  assert!(hovered.get());
  fake.run(move |state| match source_first {
    true => state.drag_drop_source_first(),
    false => state.drag_drop(),
  });
  wait(&mut event_loop, "the drop", |_| !drops.borrow().is_empty());
  assert_eq!(*drops.borrow(), [7]);
  assert_eq!(*ends.borrow(), [true]);
  assert!(!hovered.get());
  logged(&fake, &mut event_loop, "finish");
  asleep_after(&mut event_loop);
  cx.owner().dispose();
}

/// A source removed mid-drag cancels the drag, and the finger the
/// compositor's drag took is let go, so the next tap clicks.
#[test]
fn a_source_removed_mid_drag_cancels_the_drag() {
  let mut knobs = None;
  let (fake, mut event_loop, cx) = dnd_bars(|cx| {
    let (on, clicks) = (cx.signal(true), cx.signal(0_u32));
    knobs = Some((on, clicks));
    let source = Button::new(Text::new("drag"))
      .drag_data(Some(7_u32))
      .on_click(move |_| clicks.update(|n| *n += 1))
      .visible(move || on.get());
    (source, Button::new(Text::new("other")))
  });
  let (shown, clicks) = knobs.expect("built");
  for touch in [false, true] {
    fake.clear();
    shown.set(true);
    frames_any(&mut event_loop);
    fake.run(move |state| match touch {
      true => state.touch_out(0, (10.0, 10.0), (10.0, 40.0)),
      false => state.press_out(0, (10.0, 10.0), (10.0, 40.0)),
    });
    let started = format!(
      "start_drag {} application/x-crabshell-drag",
      press_serial(&fake, &mut event_loop)
    );
    logged(&fake, &mut event_loop, &started);
    shown.set(false);
    logged(&fake, &mut event_loop, "source destroyed");
  }
  shown.set(true);
  frames_any(&mut event_loop);
  fake.run(|state| state.tap((10.0, 10.0), 0.0, false));
  wait(&mut event_loop, "the tap's click", |_| clicks.get() == 1);
  cx.owner().dispose();
}

/// Lets a change reach the windows.
fn frames_any(event_loop: &mut EventLoop) {
  run_for(event_loop, Duration::from_millis(30));
}

#[test]
fn a_drag_back_over_its_own_window_still_moves_its_button() {
  let moves: Rc<RefCell<Vec<(DragPhase, f32)>>> = Rc::default();
  let (fake, mut event_loop, cx) = dnd_bars(|_| {
    let moves = Rc::clone(&moves);
    let source = Button::new(Text::new("drag"))
      .drag_data(Some(7_u32))
      .on_drag(move |_, drag| moves.borrow_mut().push((drag.phase, drag.position.x)));
    (source, Button::new(Text::new("other")))
  });
  fake.run(|state| state.press_out(0, (10.0, 10.0), (10.0, 40.0)));
  let started = format!(
    "start_drag {} application/x-crabshell-drag",
    press_serial(&fake, &mut event_loop)
  );
  logged(&fake, &mut event_loop, &started);
  moves.borrow_mut().clear();
  fake.run(|state| {
    state.pointer_leave(0);
    state.drag_enter(0, (60.0, 10.0), None);
    state.drag_motion((80.0, 10.0));
  });
  wait(&mut event_loop, "the moves back", |_| {
    moves.borrow().len() == 2
  });
  assert_eq!(
    *moves.borrow(),
    [(DragPhase::Move, 60.0), (DragPhase::Move, 80.0)]
  );
  fake.run(|state| state.drag_drop());
  logged(&fake, &mut event_loop, "cancel");
  wait(&mut event_loop, "the end", |_| moves.borrow().len() == 3);
  assert_eq!(moves.borrow()[2], (DragPhase::End, 80.0));
  cx.owner().dispose();
}

#[test]
fn a_drop_from_a_program_that_never_closes_its_pipe_goes_at_the_next_drop() {
  let dropped = Dropped::default();
  let (fake, mut event_loop, cx) = dnd_bars(|cx| {
    let target = content_target(&dropped, cx.signal(false));
    (target, Button::new(Text::new("other")))
  });
  fake.run(|state| state.stuck_drag_enter(0, (50.0, 10.0), "UTF8_STRING", b"stuck".to_vec()));
  logged(&fake, &mut event_loop, "accept UTF8_STRING");
  fake.run(|state| state.drag_drop());
  logged(&fake, &mut event_loop, "receive UTF8_STRING");
  run_for(&mut event_loop, Duration::from_millis(30));
  assert!(dropped.borrow().is_empty(), "the pipe never ended");

  fake.clear();
  fake.run(|state| {
    let types: &[&str] = &["UTF8_STRING"];
    state.drag_enter(0, (50.0, 10.0), Some((types, b"hi".to_vec())));
  });
  logged(&fake, &mut event_loop, "accept UTF8_STRING");
  fake.run(|state| state.drag_drop());
  wait(&mut event_loop, "the text", |_| {
    !dropped.borrow().is_empty()
  });
  assert_eq!(*dropped.borrow(), [DragContent::Text(String::from("hi"))]);
  let (sent, received) = std::sync::mpsc::channel();
  fake.run(move |state| {
    sent
      .send(state.stuck_pipe_closed())
      .expect("the test waits")
  });
  assert!(
    received.recv().expect("an answer"),
    "the stuck read was let go"
  );
  cx.owner().dispose();
}

#[test]
fn a_target_hidden_under_a_still_drag_withdraws_the_accept() {
  let dropped = Dropped::default();
  let mut knobs = None;
  let (fake, mut event_loop, cx) = dnd_bars(|cx| {
    let (on, lit) = (cx.signal(true), cx.signal(false));
    knobs = Some((on, lit));
    let target = content_target(&dropped, lit).visible(move || on.get());
    (target, Button::new(Text::new("other")))
  });
  let (shown, hovered) = knobs.expect("built");
  fake.run(|state| {
    let types: &[&str] = &["text/uri-list"];
    state.drag_enter(0, (50.0, 10.0), Some((types, b"file:///a".to_vec())));
  });
  logged(&fake, &mut event_loop, "accept text/uri-list");
  assert!(hovered.get());
  shown.set(false);
  logged(&fake, &mut event_loop, "accept none");
  assert!(!hovered.get());
  fake.run(|state| state.drag_drop());
  logged(&fake, &mut event_loop, "cancel");
  run_for(&mut event_loop, Duration::from_millis(30));
  assert!(dropped.borrow().is_empty());
  cx.owner().dispose();
}

/// A drag of the shell's dropped on a program that never finishes
/// doesn't make the next drag offering the private type count as its own.
#[test]
fn a_private_type_drag_after_a_drop_never_finished_is_another_programs() {
  let dropped = Dropped::default();
  let (fake, mut event_loop, cx) = dnd_bars(|cx| {
    let source = Button::new(Text::new("drag")).drag_data(Some(7_u32));
    (source, content_target(&dropped, cx.signal(false)))
  });
  fake.run(|state| state.press_out(0, (10.0, 10.0), (10.0, 40.0)));
  let started = format!(
    "start_drag {} application/x-crabshell-drag",
    press_serial(&fake, &mut event_loop)
  );
  logged(&fake, &mut event_loop, &started);
  fake.run(|state| {
    state.pointer_leave(0);
    state.drop_started();
    let types: &[&str] = &["application/x-crabshell-drag", "UTF8_STRING"];
    state.drag_enter(1, (50.0, 10.0), Some((types, b"other".to_vec())));
  });
  logged(&fake, &mut event_loop, "accept UTF8_STRING");
  fake.run(|state| state.drag_drop());
  wait(&mut event_loop, "the text", |_| {
    !dropped.borrow().is_empty()
  });
  assert_eq!(
    *dropped.borrow(),
    [DragContent::Text(String::from("other"))]
  );
  cx.owner().dispose();
}
