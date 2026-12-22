use std::cell::Cell;
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::time::Duration;

use super::{KEPT, Outbox, open, send};
use crate::testing::{TempDir, capture_logs, listen_with_room_for_one, without_waiting};

/// Takes at most `step` bytes a write and `room` in all, and is
/// interrupted before each.
struct Slow {
  got: Vec<u8>,
  step: usize,
  room: usize,
  interrupted: bool,
}

fn slow(step: usize, room: usize) -> Slow {
  Slow {
    got: Vec::new(),
    step,
    room,
    interrupted: false,
  }
}

impl Write for Slow {
  fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
    self.interrupted = !self.interrupted;
    if self.interrupted {
      return Err(ErrorKind::Interrupted.into());
    }
    let taken = bytes.len().min(self.step).min(self.room);
    if taken == 0 {
      return Err(ErrorKind::WouldBlock.into());
    }
    self.room -= taken;
    self.got.extend_from_slice(&bytes[..taken]);
    Ok(taken)
  }

  fn flush(&mut self) -> io::Result<()> {
    Ok(())
  }
}

#[test]
fn everything_goes_in_order_past_interrupts_and_a_full_socket() {
  let mut outbox = Outbox::default();
  outbox.push(b"0123".to_vec());
  outbox.push(b"4567".to_vec());
  let mut out = slow(2, 3);
  outbox.write_to(&mut out).expect("still open");
  assert_eq!((out.got.as_slice(), outbox.len()), (&b"012"[..], 5));
  outbox.buffer().extend_from_slice(b"89");
  out.room = 100;
  outbox.write_to(&mut out).expect("still open");
  assert_eq!(out.got, b"0123456789");
  assert!(outbox.is_empty());
}

#[test]
fn an_output_that_takes_nothing_is_an_error_not_a_spin() {
  let mut outbox = Outbox::default();
  outbox.push(b"abc".to_vec());
  let error = without_waiting(|| outbox.write_to(&mut &mut [0; 2][..]));
  assert_eq!(
    error.expect_err("no room, ever").kind(),
    ErrorKind::WriteZero
  );
}

#[test]
fn written_bytes_are_zeroed_and_moved_only_once_half_went() {
  let mut outbox = Outbox::default();
  outbox.push(b"abcdef".to_vec());
  outbox.write_to(&mut slow(1, 2)).expect("still open");
  assert_eq!(
    (outbox.bytes.as_slice(), outbox.sent),
    (&b"\0\0cdef"[..], 2)
  );
  outbox.write_to(&mut slow(1, 1)).expect("still open");
  assert_eq!((outbox.bytes.as_slice(), outbox.sent), (&b"def"[..], 0));
  outbox.push(vec![b'x'; 2 * KEPT]);
  outbox
    .write_to(&mut slow(usize::MAX, usize::MAX))
    .expect("still open");
  assert!(outbox.bytes.capacity() <= KEPT, "a big write's room stays");
}

#[test]
fn a_loop_that_refuses_the_fd_is_an_error_and_a_socket_is_watched_until_all_went() {
  let mut event_loop = calloop::EventLoop::<()>::try_new().expect("an event loop");
  let handle = event_loop.handle();
  let mut outbox = Outbox::default();
  outbox.push(b"abc".to_vec());
  let dir = TempDir::new();
  // epoll takes no regular file.
  let file = std::fs::File::create(dir.path().join("f")).expect("a file");
  capture_logs(|| {
    outbox
      .watch(&file, &handle, || {})
      .expect_err("the rest would never go");
  });

  let (mut ours, mut theirs) = UnixStream::pair().expect("a pair");
  let calls = Rc::new(Cell::new(0));
  let count = Rc::clone(&calls);
  outbox
    .watch(&ours, &handle, move || count.set(count.get() + 1))
    .expect("watched");
  let mut turn = || {
    let turn = event_loop.dispatch(Some(Duration::ZERO), &mut ());
    turn.expect("the loop runs");
    calls.get()
  };
  assert_eq!(turn(), 1);
  outbox.write_to(&mut ours).expect("still open");
  outbox.watch(&ours, &handle, || {}).expect("nothing left");
  assert_eq!(turn(), 1, "nothing left wakes nothing");
  let mut got = [0; 3];
  theirs.read_exact(&mut got).expect("all of it");
  assert_eq!(&got, b"abc");
}

#[test]
fn a_request_goes_whole_past_an_interrupt_or_is_an_error() {
  let mut out = slow(8, 100);
  send(&mut out, b"request").expect("it fits");
  assert_eq!(out.got, b"request");
  assert!(send(&mut slow(3, 100), b"request").is_err());
}

#[test]
fn a_full_backlog_is_an_error_at_once() {
  let dir = TempDir::new();
  let path = dir.path().join("s");
  let listener = listen_with_room_for_one(&path);
  let _first = open(&path).expect("room for one");
  let error = without_waiting(|| open(&path)).expect_err("no room");
  assert_eq!(error.kind(), ErrorKind::WouldBlock);
  drop(listener);
  let error = open(&path).expect_err("nothing listens");
  assert_eq!(error.kind(), ErrorKind::ConnectionRefused);
}
