//! What the services share to talk over Unix sockets and pipes without
//! ever holding up the loop: connecting, and writing what fits now and the
//! rest once there is room.

#[cfg(test)]
mod tests;

use std::io::{self, ErrorKind, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::Path;

use calloop::{Interest, RegistrationToken};

use crate::EventLoop;

/// The most room an [`Outbox`] keeps once all of it was written.
const KEPT: usize = 64 * 1024;

/// A non-blocking connection to the Unix socket at `path`, made without
/// waiting: a listen backlog that is full is `WouldBlock`.
pub(crate) fn open(path: &Path) -> io::Result<UnixStream> {
  use rustix::io::{Errno, retry_on_intr};
  use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType};
  let flags = SocketFlags::NONBLOCK | SocketFlags::CLOEXEC;
  let fd = rustix::net::socket_with(AddressFamily::UNIX, SocketType::STREAM, flags, None)?;
  let address = SocketAddrUnix::new(path)?;
  match retry_on_intr(|| rustix::net::connect(&fd, &address)) {
    Ok(()) => Ok(UnixStream::from(fd)),
    // A Unix socket never connects in the background; were one to, it
    // would be as full.
    Err(Errno::AGAIN | Errno::INPROGRESS) => Err(io::Error::new(
      ErrorKind::WouldBlock,
      "it has no room for another connection now",
    )),
    Err(errno) => Err(errno.into()),
  }
}

/// Writes all of `bytes` in one write, as a new socket has room for a
/// short request. An error if they don't fit.
pub(crate) fn send(out: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
  loop {
    match out.write(bytes) {
      Ok(written) if written == bytes.len() => return Ok(()),
      Ok(_) => return Err(io::Error::other("the request didn't fit the socket")),
      Err(error) if error.kind() == ErrorKind::Interrupted => {}
      Err(error) => return Err(error),
    }
  }
}

/// Bytes on their way to a non-blocking socket or pipe. Each is zeroed
/// once written or dropped, since some are passwords. Only a buffer that
/// had to grow leaves a copy, so a password goes through [`Outbox::push`].
#[derive(Default)]
pub(crate) struct Outbox {
  bytes: Vec<u8>,
  /// How many of `bytes` were written.
  sent: usize,
  /// The loop source that waits for room, while some are left.
  writer: Option<RegistrationToken>,
}

impl Outbox {
  /// How many bytes wait.
  pub(crate) fn len(&self) -> usize {
    self.bytes.len() - self.sent
  }

  pub(crate) fn is_empty(&self) -> bool {
    self.len() == 0
  }

  /// Where to append what goes next.
  pub(crate) fn buffer(&mut self) -> &mut Vec<u8> {
    &mut self.bytes
  }

  /// Queues `bytes`, as they are while nothing waits, so no copy is made.
  pub(crate) fn push(&mut self, mut bytes: Vec<u8>) {
    if self.is_empty() {
      self.bytes = bytes;
      self.sent = 0;
    } else {
      self.bytes.extend_from_slice(&bytes);
      zero(&mut bytes);
    }
  }

  /// Drops what waits.
  pub(crate) fn clear(&mut self) {
    zero(&mut self.bytes);
    self.bytes = Vec::new();
    self.sent = 0;
  }

  /// Writes what `out` takes now. An error means it takes no more, ever.
  pub(crate) fn write_to(&mut self, out: &mut impl Write) -> io::Result<()> {
    while !self.is_empty() {
      match out.write(&self.bytes[self.sent..]) {
        Ok(0) => return Err(ErrorKind::WriteZero.into()),
        Ok(written) => {
          zero(&mut self.bytes[self.sent..self.sent + written]);
          self.sent += written;
        }
        Err(error) if error.kind() == ErrorKind::Interrupted => {}
        Err(error) if error.kind() == ErrorKind::WouldBlock => break,
        Err(error) => return Err(error),
      }
    }
    // Only once half is written, so each byte moves about once at most.
    if self.sent >= self.len() {
      let left = self.len();
      self.bytes.copy_within(self.sent.., 0);
      zero(&mut self.bytes[left..]);
      self.bytes.truncate(left);
      self.sent = 0;
    }
    if self.is_empty() {
      self.bytes.shrink_to(KEPT);
    }
    Ok(())
  }

  /// Has the loop call `ready` whenever `out` has room, while bytes wait,
  /// and stops that once none do. An error means the rest would never go.
  pub(crate) fn watch(
    &mut self,
    out: &impl AsFd,
    event_loop: &dyn EventLoop,
    ready: impl FnMut() + 'static,
  ) -> io::Result<()> {
    if self.is_empty() {
      self.unwatch(event_loop);
    } else if self.writer.is_none() {
      let fd = out.as_fd().try_clone_to_owned()?;
      let writer = event_loop.insert_fd(fd, Interest::WRITE, Box::new(ready));
      self.writer = Some(writer.ok_or_else(|| io::Error::other("the loop refused it"))?);
    }
    Ok(())
  }

  /// Stops waiting for room, as before the connection goes.
  pub(crate) fn unwatch(&mut self, event_loop: &dyn EventLoop) {
    if let Some(writer) = self.writer.take() {
      event_loop.remove(writer);
    }
  }
}

impl Drop for Outbox {
  fn drop(&mut self) {
    zero(&mut self.bytes);
  }
}

/// Overwrites `bytes` with zeros, as for a password once sent.
pub(crate) fn zero(bytes: &mut [u8]) {
  bytes.fill(0);
  // So the compiler can't drop the writes as dead before a free.
  std::hint::black_box(bytes);
}
