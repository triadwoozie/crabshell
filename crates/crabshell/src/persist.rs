//! `cx.session_state`: values that survive a reload. The shell keeps one map of
//! them, by key, under the root owner. On `handoff` it writes them to a file,
//! which the next shell reads on startup.
//!
//! `cx.saved_state` keeps a second map the same way, in a [`Stored`]: read
//! from the config's state file on first use and written back after each
//! flush that changed a value, so it survives restarts too.

use std::any::Any;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Read;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::mpsc;
use std::thread::JoinHandle;

use crabshell_reactive::{Owner, Signal};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

/// The key the services' own state is saved under, beside the config's
/// values, such as the notifications kept.
pub(crate) const SERVICES_KEY: &str = "crabshell::services";

/// The `cx.saved_state` key `DesktopEntries::search` keeps its launch
/// counts under.
pub(crate) const LAUNCHES_KEY: &str = "crabshell::launches";

/// A saved value of one key, as JSON.
type Saver = Rc<dyn Fn() -> Option<Value>>;

/// One key's signal, as `Any` since each key has its own type, and how
/// to save it.
type Kept = (Box<dyn Any>, Saver);

/// The `cx.session_state` values, and the saved ones not asked for yet.
pub(crate) struct Persisted {
  root: Owner,
  values: RefCell<HashMap<String, Kept>>,
  saved: RefCell<Map<String, Value>>,
  /// Called in the flush after any kept value changes or is made, if set.
  changed: Option<Rc<dyn Fn()>>,
}

impl Persisted {
  /// Values under `root`, starting from `saved`.
  pub(crate) fn new(root: Owner, saved: Map<String, Value>) -> Persisted {
    Persisted {
      root,
      values: RefCell::default(),
      saved: RefCell::new(saved),
      changed: None,
    }
  }

  /// The signal for `key`: the one made before, or a new one under the
  /// root owner, from the saved value if it still fits `T`, else
  /// `default`. If `key` was asked for with another type, that is logged
  /// and `default` comes back.
  pub(crate) fn signal<T>(&self, key: &str, default: T) -> Result<Signal<T>, T>
  where
    T: Serialize + DeserializeOwned + 'static,
  {
    let kept = self
      .values
      .borrow()
      .get(key)
      .map(|(signal, _)| signal.downcast_ref::<Signal<T>>().copied());
    match kept {
      Some(Some(signal)) => return Ok(signal),
      Some(None) => {
        tracing::error!(
          key,
          "cx.session_state({key:?}) was asked for before with another type; this one isn't kept"
        );
        return Err(default);
      }
      None => {}
    }
    let saved = self.saved.borrow_mut().remove(key);
    // A config's own Deserialize impl is user code.
    let read = saved.map(|value| {
      panic::catch_unwind(AssertUnwindSafe(|| serde_json::from_value::<T>(value)))
        .map_err(|_| String::from("its Deserialize panicked"))
        .and_then(|read| read.map_err(|error| error.to_string()))
    });
    let initial = match read {
      Some(Ok(value)) => value,
      Some(Err(problem)) => {
        tracing::warn!(
          key,
          "the saved value no longer fits ({problem}); using the default"
        );
        default
      }
      None => default,
    };
    let signal = self.root.signal(initial);
    if let Some(changed) = &self.changed {
      let changed = Rc::clone(changed);
      // Its first run counts too: the value may be set before it.
      self.root.effect(move || {
        signal.with(|_| ());
        changed();
      });
    }
    let saver: Saver = Rc::new(move || {
      signal
        .try_with(|value| serde_json::to_value(value).ok())
        .flatten()
    });
    self
      .values
      .borrow_mut()
      .insert(key.to_owned(), (Box::new(signal), saver));
    Ok(signal)
  }

  /// Every value, as JSON. One whose Serialize fails or panics is logged
  /// and left out.
  pub(crate) fn save(&self) -> Map<String, Value> {
    let savers: Vec<(String, Saver)> = self
      .values
      .borrow()
      .iter()
      .map(|(key, (_, saver))| (key.clone(), Rc::clone(saver)))
      .collect();
    let mut saved = Map::new();
    for (key, saver) in savers {
      match panic::catch_unwind(AssertUnwindSafe(|| saver())) {
        Ok(Some(value)) => {
          saved.insert(key, value);
        }
        Ok(None) => tracing::warn!(key, "a cx.session_state value couldn't be saved"),
        Err(_) => tracing::error!(
          key,
          "a cx.session_state value's Serialize panicked; it isn't saved"
        ),
      }
    }
    saved
  }

  /// [`save`](Self::save), with the saved values no one asked for yet, so
  /// a key a context builds later isn't lost by a write before it.
  fn save_all(&self) -> Map<String, Value> {
    let mut all = self.saved.borrow().clone();
    all.extend(self.save());
    all
  }
}

/// The largest state file `cx.saved_state` reads or writes.
pub(crate) const MAX_STORED: u64 = 1024 * 1024;

/// The largest reload handoff file `cx.session_state` reads, matching
/// the notification handoff cap.
pub(crate) const MAX_SESSION: u64 = 16 * 1024 * 1024;

/// Runs a closure on the loop's thread soon.
type Later = dyn Fn(Box<dyn FnOnce()>);

/// A write for the writer thread: the file and its new contents.
type Job = (PathBuf, Vec<u8>);

/// `cx.saved_state`'s values, kept by key as `cx.session_state`'s are, read from
/// `file` on first use and written back off the loop's thread after each
/// flush that changed one.
pub(crate) struct Stored {
  root: Owner,
  /// The method that hands out the values, for the log.
  call: &'static str,
  file: Option<PathBuf>,
  /// Runs a closure on the loop's thread after the current flush.
  later: Rc<Later>,
  kept: OnceCell<Persisted>,
  me: Weak<Stored>,
  /// Whether a write waits for `later`.
  scheduled: Cell<bool>,
  /// Whether a write too big was logged.
  too_big: Cell<bool>,
  /// The file's contents as last read or written, so a flush that
  /// changed nothing, as the first, writes nothing.
  last: RefCell<Vec<u8>>,
  writer: RefCell<Option<(mpsc::Sender<Job>, JoinHandle<()>)>>,
}

impl Stored {
  /// Values in `file`, or only in memory without one. `later` runs a
  /// closure on the loop's thread soon, after the current flush.
  pub(crate) fn new(
    root: Owner,
    call: &'static str,
    file: Option<PathBuf>,
    later: impl Fn(Box<dyn FnOnce()>) + 'static,
  ) -> Rc<Stored> {
    Rc::new_cyclic(|me| Stored {
      root,
      call,
      file,
      later: Rc::new(later),
      kept: OnceCell::new(),
      me: me.clone(),
      scheduled: Cell::new(false),
      too_big: Cell::new(false),
      last: RefCell::default(),
      writer: RefCell::default(),
    })
  }

  /// The signal for `key`, as [`Persisted::signal`] gives it.
  pub(crate) fn signal<T>(&self, key: &str, default: T) -> Result<Signal<T>, T>
  where
    T: Serialize + DeserializeOwned + 'static,
  {
    self.kept().signal(key, default)
  }

  /// The values, read from the file the first time.
  fn kept(&self) -> &Persisted {
    self.kept.get_or_init(|| {
      let me = self.me.clone();
      let changed: Rc<dyn Fn()> = Rc::new(move || {
        let Some(stored) = me.upgrade() else { return };
        if stored.scheduled.replace(true) {
          return;
        }
        let me = Rc::downgrade(&stored);
        (stored.later)(Box::new(move || {
          // `finish` may have written it already.
          if let Some(stored) = me.upgrade().filter(|stored| stored.scheduled.get()) {
            stored.write();
          }
        }));
      });
      if self.file.is_none() {
        let call = self.call;
        tracing::warn!("no directory to keep {call} values in, so they last only this run");
      }
      let saved = self
        .file
        .as_deref()
        .map(|file| read_stored(file, self.call))
        .unwrap_or_default();
      *self.last.borrow_mut() = serde_json::to_vec_pretty(&saved).unwrap_or_default();
      Persisted {
        changed: Some(changed),
        ..Persisted::new(self.root, saved)
      }
    })
  }

  /// Hands every value to the writer thread, started on first use. A
  /// file over [`MAX_STORED`] is logged once and not written.
  fn write(&self) {
    self.scheduled.set(false);
    let (Some(file), Some(kept)) = (&self.file, self.kept.get()) else {
      return;
    };
    let call = self.call;
    let bytes = match serde_json::to_vec_pretty(&kept.save_all()) {
      Ok(bytes) => bytes,
      Err(error) => return tracing::error!(%error, "{call} values can't be written"),
    };
    if *self.last.borrow() == bytes {
      return;
    }
    if bytes.len() as u64 > MAX_STORED {
      if !self.too_big.replace(true) {
        tracing::error!(
          path = %file.display(),
          bytes = bytes.len(),
          "{call} values are over {MAX_STORED} bytes, so they aren't written"
        );
      }
      return;
    }
    *self.last.borrow_mut() = bytes.clone();
    let mut writer = self.writer.borrow_mut();
    if writer.is_none() {
      let (sender, receiver) = mpsc::channel::<Job>();
      match std::thread::Builder::new()
        .name("crabshell-state".into())
        .spawn(move || write_on_thread(&receiver, call))
      {
        Ok(thread) => *writer = Some((sender, thread)),
        Err(error) => {
          tracing::warn!(%error, "no thread to write {call} values; writing on the loop");
          return report(write_bytes(file, &partial(file), &bytes), file, call);
        }
      }
    }
    if let Some((sender, _)) = writer.as_ref() {
      let _ = sender.send((file.clone(), bytes));
    }
  }

  /// Writes what waits and lets the writer thread finish, before the
  /// shell exits or hands over to a new one.
  pub(crate) fn finish(&self) {
    if self.scheduled.get() {
      self.write();
    }
    let writer = self.writer.borrow_mut().take();
    if let Some((sender, thread)) = writer {
      drop(sender);
      let _ = thread.join();
    }
  }
}

/// The writer thread: writes the newest of what waits, until the shell
/// drops its sender. A failure is logged once until a write works again.
fn write_on_thread(receiver: &mpsc::Receiver<Job>, call: &str) {
  let mut failed = false;
  while let Ok(mut write) = receiver.recv() {
    while let Ok(newer) = receiver.try_recv() {
      write = newer;
    }
    let (file, bytes) = write;
    match write_bytes(&file, &partial(&file), &bytes) {
      Ok(()) => failed = false,
      Err(error) if !failed => {
        failed = true;
        report(Err(error), &file, call);
      }
      Err(_) => {}
    }
  }
}

fn report(result: std::io::Result<()>, file: &Path, call: &str) {
  if let Err(error) = result {
    tracing::error!(path = %file.display(), %error, "can't write the {call} values");
  }
}

/// The file a write goes through, one per process, since an old and a new
/// shell may both write during a reload.
fn partial(file: &Path) -> PathBuf {
  file.with_extension(format!("json.{}.partial", std::process::id()))
}

/// `cx.saved_state`'s file: `<name>/state.json` in `$XDG_STATE_HOME` when
/// that is an absolute path, else in `$HOME/.local/state`, where `name` is
/// the file name of the shell's program, `argv[0]`. `None` without them.
pub(crate) fn stored_file(
  xdg: Option<OsString>,
  home: Option<OsString>,
  program: Option<OsString>,
) -> Option<PathBuf> {
  let name = Path::new(&program?).file_name()?.to_owned();
  let xdg = xdg.map(PathBuf::from).filter(|dir| dir.is_absolute());
  let home = || {
    let home = home.filter(|home| !home.is_empty())?;
    Some(PathBuf::from(home).join(".local").join("state"))
  };
  Some(xdg.or_else(home)?.join(name).join("state.json"))
}

/// `cx.runtime_state`'s file: `crabshell/runtime-<name>.json` in
/// `$XDG_RUNTIME_DIR`, named as [`stored_file`] is. `None` without them.
/// The prefix keeps it apart from `cx.session_state`'s `state.json`.
pub(crate) fn runtime_file(
  runtime_dir: Option<OsString>,
  program: Option<OsString>,
) -> Option<PathBuf> {
  let mut file = OsString::from("runtime-");
  file.push(Path::new(&program?).file_name()?);
  file.push(".json");
  let dir = runtime_dir
    .map(PathBuf::from)
    .filter(|dir| dir.is_absolute())?;
  Some(dir.join("crabshell").join(file))
}

/// The values in a state file at `path`, for `call`; none when it is missing. One
/// that isn't a regular file, is over [`MAX_STORED`] or doesn't parse is
/// logged, and moved to `state.json.bad` when it is a file, so it is
/// logged once and a later write doesn't destroy it.
fn read_stored(path: &Path, call: &str) -> Map<String, Value> {
  let read = || -> Result<Map<String, Value>, String> {
    let meta = std::fs::metadata(path).map_err(|error| error.to_string())?;
    if !meta.is_file() {
      return Err(String::from("it isn't a regular file"));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
      .and_then(|file| file.take(MAX_STORED + 1).read_to_end(&mut bytes))
      .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_STORED {
      return Err(format!("it is over {MAX_STORED} bytes"));
    }
    serde_json::from_slice(&bytes).map_err(|error| format!("it doesn't parse: {error}"))
  };
  match read() {
    Ok(values) => values,
    Err(_) if !path.exists() => Map::new(),
    Err(why) => {
      let bad = path.with_extension("json.bad");
      let moved = std::fs::metadata(path).is_ok_and(|meta| meta.is_file())
        && std::fs::rename(path, &bad).is_ok();
      let kept = if moved {
        bad.display().to_string()
      } else {
        String::from("in place")
      };
      tracing::warn!(
        path = %path.display(),
        "the {call} values aren't read, so defaults are used: {why}; the file is kept {kept}"
      );
      Map::new()
    }
  }
}

/// Where values are saved between shells: `crabshell/state.json` in
/// `XDG_RUNTIME_DIR`. `None`, logged, without one.
pub(crate) fn state_file() -> Option<PathBuf> {
  match std::env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty()) {
    Some(dir) => Some(Path::new(&dir).join("crabshell").join("state.json")),
    None => {
      tracing::warn!("no XDG_RUNTIME_DIR, so cx.session_state values don't survive a reload");
      None
    }
  }
}

/// The values the last shell saved in `path`, which is then removed, so a
/// shell started later, as after a crash, starts fresh. A file that is
/// missing gives none; one that isn't a regular file, is over
/// [`MAX_SESSION`] or doesn't parse is logged.
pub(crate) fn load(path: &Path) -> Map<String, Value> {
  use rustix::fs::{Mode, OFlags};

  // Nonblocking and no-follow so a symlink or FIFO can't be followed or
  // block startup before we inspect the opened descriptor.
  let flags =
    OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::NOCTTY | OFlags::CLOEXEC;
  let file = match rustix::fs::open(path, flags, Mode::empty()) {
    Ok(fd) => std::fs::File::from(fd),
    Err(rustix::io::Errno::NOENT) => return Map::new(),
    Err(rustix::io::Errno::LOOP) => {
      tracing::warn!(
        path = %path.display(),
        "can't read the saved values: it isn't a regular file"
      );
      return Map::new();
    }
    Err(error) => {
      let error = std::io::Error::from(error);
      tracing::warn!(path = %path.display(), %error, "can't read the saved values");
      return Map::new();
    }
  };
  let meta = match file.metadata() {
    Ok(meta) => meta,
    Err(error) => {
      tracing::warn!(path = %path.display(), %error, "can't read the saved values");
      return Map::new();
    }
  };
  if !meta.is_file() {
    tracing::warn!(
      path = %path.display(),
      "can't read the saved values: it isn't a regular file"
    );
    return Map::new();
  }
  if meta.len() > MAX_SESSION {
    let _ = std::fs::remove_file(path);
    tracing::warn!(
      path = %path.display(),
      "the saved values are over {MAX_SESSION} bytes"
    );
    return Map::new();
  }
  let mut bytes = Vec::new();
  let read = file.take(MAX_SESSION + 1).read_to_end(&mut bytes);
  let _ = std::fs::remove_file(path);
  if let Err(error) = read {
    tracing::warn!(path = %path.display(), %error, "can't read the saved values");
    return Map::new();
  }
  if bytes.len() as u64 > MAX_SESSION {
    tracing::warn!(
      path = %path.display(),
      "the saved values are over {MAX_SESSION} bytes"
    );
    return Map::new();
  }
  match serde_json::from_slice(&bytes) {
    Ok(values) => values,
    Err(error) => {
      tracing::warn!(path = %path.display(), %error, "the saved values don't parse");
      Map::new()
    }
  }
}

/// Writes `values` to `path`, through a new file beside it that replaces
/// it whole, in a directory only this user can read. A directory that is
/// a symlink is refused, and one others can read is made private first.
pub(crate) fn write(path: &Path, values: &Map<String, Value>) -> std::io::Result<()> {
  write_bytes(
    path,
    &path.with_extension("json.partial"),
    &serde_json::to_vec(values)?,
  )
}

/// Writes `bytes` to `path` through `partial`, flushed to disk before it
/// replaces `path`, in a private directory as [`write`] does.
fn write_bytes(path: &Path, partial: &Path, bytes: &[u8]) -> std::io::Result<()> {
  use std::io::Write;
  use std::os::unix::fs::OpenOptionsExt;

  if let Some(dir) = path.parent() {
    private_dir(dir)?;
  }
  match std::fs::remove_file(partial) {
    Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
    _ => {}
  }
  // New, so it never writes through a link left in its place.
  let mut file = std::fs::OpenOptions::new()
    .write(true)
    .create_new(true)
    .mode(0o600)
    .open(partial)?;
  file.write_all(bytes)?;
  file.sync_all()?;
  drop(file);
  std::fs::rename(partial, path)
}

/// Creates `dir` for this user only. One that is a symlink is refused,
/// and one others can read is made private.
pub(crate) fn private_dir(dir: &Path) -> std::io::Result<()> {
  use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

  std::fs::DirBuilder::new()
    .recursive(true)
    .mode(0o700)
    .create(dir)?;
  let meta = std::fs::symlink_metadata(dir)?;
  if !meta.is_dir() {
    return Err(std::io::Error::other(format!(
      "{} isn't a directory",
      dir.display()
    )));
  }
  if meta.permissions().mode() & 0o077 != 0 {
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
  }
  Ok(())
}
