//! Watching the config for edits: every file its build reads, as the binary
//! cache's key does, with inotify.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};

use inotify::{EventMask, Inotify, WatchDescriptor, WatchMask};

use crate::supervise::file_stamp;

/// The events that mean a file changed, appeared or went: a write that
/// finished, and the renames and removals editors save with.
const CHANGES: WatchMask = WatchMask::CLOSE_WRITE
  .union(WatchMask::CREATE)
  .union(WatchMask::DELETE)
  .union(WatchMask::MOVED_FROM)
  .union(WatchMask::MOVED_TO);

/// The entries at the top of a config that its build reads.
const INPUTS: [&str; 8] = [
  ".cargo",
  "Cargo.lock",
  "Cargo.toml",
  "assets",
  "build.rs",
  "rust-toolchain",
  "rust-toolchain.toml",
  "src",
];

/// How many levels below the config are watched, so a symlink out of it
/// can't lead the walk any deeper.
const MAX_DEPTH: usize = 16;

/// The config's watches.
pub(crate) struct Watcher {
  inotify: Inotify,
  config: PathBuf,
  /// Each watched path under an input, by its watch.
  dirs: HashMap<WatchDescriptor, PathBuf>,
  /// The config directory's own watch.
  root: WatchDescriptor,
  /// `Cargo.lock` as the last build compiled it: cargo writes it too.
  lock: Option<String>,
}

impl Watcher {
  /// Watches [`INPUTS`] in `config`.
  pub(crate) fn new(config: &Path) -> std::io::Result<Watcher> {
    let inotify = Inotify::init()?;
    let root = inotify.watches().add(config, CHANGES)?;
    let mut watcher = Watcher {
      inotify,
      config: config.to_owned(),
      dirs: HashMap::new(),
      root,
      lock: None,
    };
    watcher.watch_inputs();
    watcher.lock_settled();
    Ok(watcher)
  }

  /// Cargo is done with `Cargo.lock`: as it is now isn't an edit, and any
  /// later change is. Cargo writes the lock before it compiles, so its first
  /// JSON message says so.
  pub(crate) fn lock_settled(&mut self) {
    self.lock = file_stamp(&self.config.join("Cargo.lock"));
  }

  /// A copy of the inotify descriptor, for the loop to wait on.
  pub(crate) fn fd(&self) -> std::io::Result<OwnedFd> {
    self.inotify.as_fd().try_clone_to_owned()
  }

  /// Reads what happened since last time, and says whether the config
  /// changed. New directories under the inputs are watched too, and ones
  /// moved out no longer are. While cargo is `resolving`, before
  /// [`lock_settled`](Self::lock_settled), a change to `Cargo.lock` is its own.
  pub(crate) fn changed(&mut self, resolving: bool) -> bool {
    let mut buffer = [0_u8; 4096];
    let mut changed = false;
    let lock = self.config.join("Cargo.lock");
    let mut rescan = false;
    let mut new_dirs = Vec::new();
    let mut gone = Vec::new();
    loop {
      let events = match self.inotify.read_events(&mut buffer) {
        Ok(events) => events,
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
        Err(error) => {
          crate::log(&format!("can't read file changes: {error}"));
          break;
        }
      };
      let mut any = false;
      for event in events {
        any = true;
        if event.mask.contains(EventMask::Q_OVERFLOW) {
          // Events were lost, new directories' among them.
          changed = true;
          rescan = true;
          continue;
        }
        if event.mask.contains(EventMask::IGNORED) {
          // The file behind a link was replaced, as `git checkout` does: the
          // watch went with the old one.
          if let Some(path) = self.dirs.remove(&event.wd)
            && path.symlink_metadata().is_ok()
          {
            changed |= path != lock || (!resolving && file_stamp(&lock) != self.lock);
            new_dirs.push(path);
          }
          continue;
        }
        let name = event.name.unwrap_or_default();
        let is_dir = event.mask.contains(EventMask::ISDIR);
        let arrived = event
          .mask
          .intersects(EventMask::CREATE | EventMask::MOVED_TO);
        let path = if event.wd == self.root {
          if !INPUTS.iter().any(|input| name == *input) {
            continue;
          }
          self.config.join(name)
        } else if let Some(dir) = self.dirs.get(&event.wd) {
          dir.join(name)
        } else {
          continue;
        };
        changed |= if path == lock {
          !resolving && file_stamp(&lock) != self.lock
        } else {
          event.wd == self.root || relevant(name)
        };
        // A new symlink is watched for what it points at.
        if arrived && (is_dir || path.is_symlink()) {
          new_dirs.push(path);
        } else if is_dir && event.mask.contains(EventMask::MOVED_FROM) {
          gone.push(path);
        }
      }
      if !any {
        break;
      }
    }
    // A directory moved away is no longer the config's.
    for path in gone {
      let watches: Vec<WatchDescriptor> = (self.dirs.iter())
        .filter(|(_, dir)| dir.starts_with(&path))
        .map(|(watch, _)| watch.clone())
        .collect();
      for watch in watches {
        self.dirs.remove(&watch);
        let _ = self.inotify.watches().remove(watch);
      }
    }
    if rescan {
      self.watch_inputs();
    }
    for dir in new_dirs {
      self.watch_tree(&dir);
    }
    changed
  }

  /// Watches each input that is a directory or a symlink. The config
  /// directory's watch covers the files. Once a build ends too, for an input
  /// whose link had no target for a moment.
  pub(crate) fn watch_inputs(&mut self) {
    for input in INPUTS {
      let path = self.config.join(input);
      if path.is_dir() || path.is_symlink() {
        self.watch_tree(&path);
      }
    }
  }

  /// Watches `dir` and every directory under it, and each symlink's
  /// target, since a write through a link isn't seen in the link's
  /// directory. One that can't be read is logged and skipped, and one
  /// more than [`MAX_DEPTH`] levels below the config is skipped.
  fn watch_tree(&mut self, dir: &Path) {
    let inside = dir.strip_prefix(&self.config).unwrap_or(dir);
    if inside.components().count() > MAX_DEPTH {
      return;
    }
    match self.inotify.watches().add(dir, CHANGES) {
      // Watched already, as through a symlink loop.
      Ok(watch) if self.dirs.contains_key(&watch) => return,
      Ok(watch) => {
        self.dirs.insert(watch, dir.to_owned());
      }
      Err(error) => {
        if error.kind() != std::io::ErrorKind::NotFound {
          crate::log(&format!("can't watch {}: {error}", dir.display()));
        }
        return;
      }
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
      return;
    };
    for entry in entries.flatten() {
      if entry
        .file_type()
        .is_ok_and(|kind| kind.is_dir() || kind.is_symlink())
      {
        self.watch_tree(&entry.path());
      }
    }
  }
}

/// Whether a change to `name` under an input can change the build: not an
/// editor's hidden swap, backup or auto-save file.
pub(crate) fn relevant(name: &OsStr) -> bool {
  let name = name.to_string_lossy();
  let auto_save = name.len() > 1 && name.starts_with('#') && name.ends_with('#');
  !(name.starts_with('.') || name.ends_with('~') || name == "4913" || auto_save)
}
