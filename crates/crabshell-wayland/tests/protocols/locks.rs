//! The session lock.

use super::*;

#[test]
fn without_ext_session_lock_a_lock_is_refused_until_locked_turns_false() {
  let (_fake, mut event_loop) = connect(Globals::default());
  let runtime = Runtime::current();
  let cx = Cx::new(runtime.new_owner());
  let (on, refused) = (cx.signal(true), cx.signal(false));
  let lock = Lock::new(
    &cx,
    SessionLock::new().locked(move || on.get()).refused(refused),
  );
  let locked = lock.locked();
  event_loop.platform().add_session_lock(lock);
  wait(&mut event_loop, "the refusal", |_| refused.get_untracked());
  assert!(!locked.get_untracked());
  on.set(false);
  wait(&mut event_loop, "it to clear", |_| !refused.get_untracked());
}

#[test]
fn a_lock_surface_acks_a_configure_only_with_a_frame_of_its_size() {
  // One vblank at the start and then none, so the test answers the frame
  // callbacks itself.
  let (fake, mut event_loop) = connect(Globals {
    session_lock: true,
    vblank: Some(Duration::from_secs(3600)),
    ..Globals::default()
  });
  let has = |line: &str| fake.log().iter().any(|logged| logged == line);
  let cx = Cx::new(Runtime::current().new_owner());
  let on = cx.signal(true);
  let lock = Lock::new(&cx, SessionLock::new().locked(move || on.get()));
  event_loop.platform().add_session_lock(lock);
  wait(&mut event_loop, "the first commit", |_| {
    has("lock commit 640x480")
  });

  // The first frame's callback is out, so nothing can draw at 800x600 yet.
  // 0x0 can't be drawn at all.
  for (width, height) in [(800, 600), (0, 0)] {
    fake.run(move |state| state.configure_lock_surface(width, height));
    // The second sync follows whatever the configure made the client send.
    for _ in 0..2 {
      let ticket = event_loop.platform().sync();
      wait(&mut event_loop, "the configure", |event_loop| {
        event_loop.platform().synced(ticket)
      });
    }
  }
  assert!(!has("lock ack 2") && !has("lock ack 3"), "{:?}", fake.log());

  fake.run(|state| state.answer_frames());
  wait(&mut event_loop, "the resized commit", |_| {
    has("lock commit 800x600")
  });
  let log: Vec<String> = fake.log();
  let log: Vec<&str> = log
    .iter()
    .map(String::as_str)
    .filter(|line| line.starts_with("lock ack") || line.starts_with("lock commit"))
    .collect();
  assert_eq!(
    log,
    [
      "lock ack 1",
      "lock commit 640x480",
      "lock ack 2",
      "lock commit 800x600"
    ]
  );
  cx.owner().dispose();
}

#[test]
fn a_stale_unlock_sync_does_not_clear_a_relocked_session() {
  let (fake, mut event_loop) = connect(Globals {
    session_lock: true,
    ..Globals::default()
  });
  let cx = Cx::new(Runtime::current().new_owner());
  let on = cx.signal(true);
  let lock = Lock::new(&cx, SessionLock::new().locked(move || on.get()));
  let locked = lock.locked();
  event_loop.platform().add_session_lock(lock);
  wait(&mut event_loop, "first lock", |_| locked.get());

  // Pause the fake, so the unlock's sync is answered only after the relock
  // went out, and leave that relock unanswered.
  let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
  fake.run(move |state| {
    state.hold_locked = true;
    let _ = go_rx.recv();
  });
  for wanted in [false, true] {
    on.set(wanted);
    event_loop
      .dispatch(Some(Duration::ZERO))
      .expect("send the lock change");
  }
  let ticket = event_loop.platform().sync();
  go_tx.send(()).expect("resume the fake");
  wait(&mut event_loop, "the unlock's sync", |event_loop| {
    event_loop.platform().synced(ticket)
  });
  assert!(fake.log().iter().any(|line| line == "lock 2"));
  assert!(locked.get(), "the old unlock's sync cleared the new lock");

  fake.run(|state| state.answer_lock());
  let ticket = event_loop.platform().sync();
  wait(&mut event_loop, "the second lock", |event_loop| {
    event_loop.platform().synced(ticket)
  });
  on.set(false);
  wait(&mut event_loop, "the last unlock", |event_loop| {
    !locked.get() && !event_loop.platform().session_locked()
  });
  cx.owner().dispose();
}
