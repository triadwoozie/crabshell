//! Watching directories and files for changes, with one inotify instance
//! per shell that sleeps in the loop until the kernel reports one.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use calloop::{Interest, RegistrationToken};
use inotify::{EventMask, Inotify, WatchDescriptor, WatchMask};
use rustix::fs::{Mode, OFlags};

use crate::Shared;

/// What a directory's watch hears: a file closed after writing, a file
/// or directory made, removed or renamed, and the directory itself
/// removed or renamed. The kernel keeps one mask per inode, so every
/// directory watch takes this one and a listener passes over what it
/// doesn't want. A write to a file still open isn't in it, so a log
/// beside a followed file never wakes the shell.
pub(crate) const DIRECTORY: WatchMask = WatchMask::CLOSE_WRITE
  .union(WatchMask::CREATE)
  .union(WatchMask::DELETE)
  .union(WatchMask::MOVED_FROM)
  .union(WatchMask::MOVED_TO)
  .union(WatchMask::DELETE_SELF)
  .union(WatchMask::MOVE_SELF)
  .union(WatchMask::ONLYDIR);

/// What a link's own watch hears: its last name going, as a link renamed
/// over it takes it, and the link itself removed or moved.
pub(crate) const LINK: WatchMask = WatchMask::DONT_FOLLOW
  .union(WatchMask::ATTRIB)
  .union(WatchMask::DELETE_SELF)
  .union(WatchMask::MOVE_SELF);

/// One change in a watched directory.
pub(crate) struct Change {
  /// The file or directory in it that changed. `None` for a change to
  /// the directory itself, and when the kernel lost changes
  /// (`Q_OVERFLOW`), which every watch hears.
  pub(crate) name: Option<OsString>,
  /// What happened, such as `CREATE | ISDIR`.
  pub(crate) mask: EventMask,
}

/// The most 4 KiB reads in one turn of the loop, at least 240 changes. The
/// rest wakes the loop again, so a program that never stops changing files
/// can't keep it from drawing.
const MAX_READS: usize = 16;

type Listener = Rc<dyn Fn(&Change)>;

/// The shell's inotify instance, while any watch is alive.
#[derive(Default)]
pub(crate) struct Watcher(RefCell<Option<Instance>>);

impl Watcher {
  /// Whether the inotify instance is open.
  #[cfg(test)]
  pub(crate) fn is_open(&self) -> bool {
    self.0.borrow().is_some()
  }
}

struct Instance {
  inotify: Inotify,
  /// Its descriptor's source in the loop.
  token: RegistrationToken,
  /// Each kernel watch's listeners, with the number of the [`Watch`]
  /// each came from.
  listeners: HashMap<WatchDescriptor, Vec<(u64, Listener)>>,
  next: u64,
}

/// A watch on one directory, from [`watch`]. Dropping it stops its
/// listener, and dropping the last one takes inotify out of the loop.
pub(crate) struct Watch {
  shared: Rc<Shared>,
  wd: WatchDescriptor,
  id: u64,
  /// The device and inode watched.
  pub(crate) inode: (u64, u64),
}

/// Calls `on_change` for each change `mask` names at `path` until the
/// returned [`Watch`] drops: a directory with [`DIRECTORY`], a link with
/// [`LINK`], or a regular file with a mask of its own. Anything else at
/// the path is refused, as the kernel keeps the last mask an inode was
/// given. An inode watched twice has two listeners. One that drops may
/// still hear the changes read along with its last.
pub(crate) fn watch(
  shared: &Rc<Shared>,
  path: &Path,
  mask: WatchMask,
  on_change: impl Fn(&Change) + 'static,
) -> io::Result<Watch> {
  let (at, inode) = open(path, mask)?;
  // Through the descriptor, so what was checked is what is watched. It is
  // opened on the link itself, so following it here ends there.
  let path = format!("/proc/self/fd/{}", at.as_raw_fd());
  let mask = mask.difference(WatchMask::DONT_FOLLOW);
  let mut slot = shared.watcher.0.borrow_mut();
  if slot.is_none() {
    *slot = Some(Instance::new(shared)?);
  }
  let instance = slot.as_mut().expect("invariant: made above");
  let wd = match instance.inotify.watches().add(path, mask) {
    Ok(wd) => wd,
    Err(error) => {
      if instance.listeners.is_empty() {
        let token = instance.token;
        *slot = None;
        drop(slot);
        remove(shared, token);
      }
      return Err(error);
    }
  };
  instance.next += 1;
  let id = instance.next;
  let listeners = instance.listeners.entry(wd.clone()).or_default();
  listeners.push((id, Rc::new(on_change)));
  Ok(Watch {
    shared: Rc::clone(shared),
    wd,
    id,
    inode,
  })
}

/// What is at `path`, held open without reading it, with its device and
/// inode, if it is the kind of thing `mask` is for.
fn open(path: &Path, mask: WatchMask) -> io::Result<(File, (u64, u64))> {
  let link = mask.contains(WatchMask::DONT_FOLLOW);
  let mut flags = OFlags::PATH | OFlags::CLOEXEC;
  flags.set(OFlags::NOFOLLOW, link);
  let at = File::from(rustix::fs::open(path, flags, Mode::empty())?);
  let meta = at.metadata()?;
  let kind = meta.file_type();
  let (fits, wanted) = if link {
    (kind.is_symlink(), "a link")
  } else if mask.contains(WatchMask::ONLYDIR) {
    (kind.is_dir(), "a directory")
  } else {
    (kind.is_file(), "a regular file")
  };
  if !fits {
    return Err(io::Error::other(format!("it isn't {wanted}")));
  }
  Ok((at, (meta.dev(), meta.ino())))
}

/// `path` with every link on the way followed, whether or not anything is
/// there. `None` past 40 links, where the kernel calls it a loop. Each
/// link is given to `found` before it is read, so a watch made there
/// misses no swap.
pub(crate) fn resolve(path: &Path, mut found: impl FnMut(&Path)) -> Option<PathBuf> {
  let mut path = path.to_owned();
  let mut links = 0;
  'walk: loop {
    let mut prefix = PathBuf::new();
    let mut components = path.components();
    while let Some(component) = components.next() {
      prefix.push(component);
      if !prefix.is_symlink() {
        continue;
      }
      if links == 40 {
        return None;
      }
      links += 1;
      found(&prefix);
      let Ok(target) = std::fs::read_link(&prefix) else {
        continue;
      };
      prefix.pop();
      path = prefix.join(target).join(components.as_path());
      continue 'walk;
    }
    return Some(prefix);
  }
}

impl Instance {
  /// A new inotify instance, waited on by the loop.
  fn new(shared: &Rc<Shared>) -> io::Result<Instance> {
    let inotify = Inotify::init()?;
    let fd = inotify.as_fd().try_clone_to_owned()?;
    // Weak, as the last watch takes it out of the loop.
    let weak = Rc::downgrade(shared);
    let ready = Box::new(move || {
      if let Some(shared) = weak.upgrade() {
        dispatch(&shared);
      }
    });
    let token = shared
      .event_loop()
      .and_then(|event_loop| event_loop.insert_fd(fd, Interest::READ, ready))
      .ok_or_else(|| io::Error::other("the event loop can't wait on inotify"))?;
    Ok(Instance {
      inotify,
      token,
      listeners: HashMap::new(),
      next: 0,
    })
  }
}

/// Takes inotify's descriptor out of the loop.
fn remove(shared: &Shared, token: RegistrationToken) {
  if let Some(event_loop) = shared.event_loop() {
    event_loop.remove(token);
  }
}

impl Drop for Watch {
  fn drop(&mut self) {
    let mut slot = self.shared.watcher.0.borrow_mut();
    let Some(instance) = slot.as_mut() else {
      return;
    };
    if let Some(listeners) = instance.listeners.get_mut(&self.wd) {
      listeners.retain(|(id, _)| *id != self.id);
      if listeners.is_empty() {
        instance.listeners.remove(&self.wd);
        // Gone already if the directory went.
        let _ = instance.inotify.watches().remove(self.wd.clone());
      }
    }
    if instance.listeners.is_empty() {
      let token = instance.token;
      *slot = None;
      drop(slot);
      remove(&self.shared, token);
    }
  }
}

/// Reads what the kernel reported and tells each listener.
fn dispatch(shared: &Shared) {
  let mut heard: Vec<(Listener, Change)> = Vec::new();
  {
    let mut slot = shared.watcher.0.borrow_mut();
    let Some(instance) = slot.as_mut() else {
      return;
    };
    let mut buffer = [0_u8; 4096];
    for _ in 0..MAX_READS {
      let events = match instance.inotify.read_events(&mut buffer) {
        Ok(events) => events,
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
        Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
        Err(error) => {
          tracing::warn!(%error, "can't read file changes");
          break;
        }
      };
      for event in events {
        let lost = event.mask.contains(EventMask::Q_OVERFLOW);
        let listeners = instance
          .listeners
          .iter()
          .filter(|(wd, _)| lost || **wd == event.wd)
          .flat_map(|(_, listeners)| listeners);
        for (_, listener) in listeners {
          let name = event.name.map(OsString::from);
          heard.push((
            Rc::clone(listener),
            Change {
              name,
              mask: event.mask,
            },
          ));
        }
      }
    }
  }
  // Outside the borrow, since a listener may add or drop watches.
  for (listener, change) in heard {
    listener(&change);
  }
}

#[cfg(test)]
mod tests {
  use std::cell::RefCell;
  use std::ffi::OsString;
  use std::rc::Rc;
  use std::time::{Duration, Instant};

  use inotify::{EventMask, WatchMask};

  use super::{DIRECTORY, LINK, resolve, watch};
  use crate::Shared;
  use crate::testing::{Harness, TempDir, offline};

  fn shared(shell: &Harness) -> Rc<Shared> {
    Rc::new(Shared::new(
      shell.cx.owner(),
      &shell.event_loop.handle(),
      offline(),
    ))
  }

  type Heard = Rc<RefCell<Vec<(Option<OsString>, EventMask)>>>;

  /// A listener that keeps what it hears.
  fn heard() -> (Heard, impl Fn(&super::Change)) {
    let heard: Heard = Rc::default();
    let sink = Rc::clone(&heard);
    let listener = move |change: &super::Change| {
      sink.borrow_mut().push((change.name.clone(), change.mask));
    };
    (heard, listener)
  }

  fn run(shell: &mut Harness, ms: u64) -> usize {
    shell.run_until(Instant::now() + Duration::from_millis(ms))
  }

  #[test]
  fn a_change_calls_back_until_the_watch_drops() {
    let mut shell = Harness::new(offline());
    let shared = shared(&shell);
    let dir = TempDir::new();
    let (heard, listener) = heard();
    let watch = watch(&shared, dir.path(), DIRECTORY, listener).expect("a watch");
    // Asleep until something changes.
    assert_eq!(run(&mut shell, 200), 1);

    std::fs::write(dir.path().join("a.desktop"), "x").expect("a file");
    std::fs::create_dir(dir.path().join("sub")).expect("a directory");
    run(&mut shell, 100);
    let names: Vec<_> = heard
      .borrow()
      .iter()
      .map(|(name, _)| name.clone())
      .collect();
    assert!(names.contains(&Some("a.desktop".into())), "{names:?}");
    let made_dir = heard.borrow().iter().any(|(name, mask)| {
      name.as_deref() == Some("sub".as_ref()) && mask.contains(EventMask::CREATE | EventMask::ISDIR)
    });
    assert!(made_dir, "{:?}", heard.borrow());

    // The last watch takes inotify out of the loop, whose callback held
    // the one weak reference.
    assert_eq!(Rc::weak_count(&shared), 1);
    drop(watch);
    assert_eq!(Rc::weak_count(&shared), 0);
    assert!(shared.watcher.0.borrow().is_none());
    heard.borrow_mut().clear();
    std::fs::write(dir.path().join("b.desktop"), "x").expect("a file");
    assert_eq!(run(&mut shell, 100), 1);
    assert!(heard.borrow().is_empty(), "{:?}", heard.borrow());
  }

  /// A program that changes files faster than the shell reads would
  /// otherwise keep the loop in one turn.
  #[test]
  fn a_flood_of_changes_is_read_over_several_turns() {
    let mut shell = Harness::new(offline());
    let shared = shared(&shell);
    let dir = TempDir::new();
    let (heard, listener) = heard();
    let _watch = watch(&shared, dir.path(), DIRECTORY, listener).expect("a watch");
    // About 220 bytes a change, so 440 KiB in all.
    let long = "x".repeat(200);
    for n in 0..2000 {
      std::fs::create_dir(dir.path().join(format!("{n:04}{long}"))).expect("a directory");
    }
    assert_eq!(run(&mut shell, 0), 1);
    let first = heard.borrow().len();
    assert!((1..1000).contains(&first), "{first} in one turn");
    shell.wait_until("the rest", || heard.borrow().len() == 2000);
  }

  #[test]
  fn two_watches_on_one_directory_each_hear_it() {
    let mut shell = Harness::new(offline());
    let shared = shared(&shell);
    let dir = TempDir::new();
    let (first, listener) = heard();
    let first_watch = watch(&shared, dir.path(), DIRECTORY, listener).expect("a watch");
    let (second, listener) = heard();
    let _second_watch = watch(&shared, dir.path(), DIRECTORY, listener).expect("a watch");

    std::fs::write(dir.path().join("a"), "x").expect("a file");
    run(&mut shell, 100);
    assert!(!first.borrow().is_empty());
    assert!(!second.borrow().is_empty());

    drop(first_watch);
    first.borrow_mut().clear();
    second.borrow_mut().clear();
    std::fs::write(dir.path().join("b"), "x").expect("a file");
    run(&mut shell, 100);
    assert!(first.borrow().is_empty(), "{:?}", first.borrow());
    assert!(!second.borrow().is_empty());
  }

  #[test]
  fn a_missing_directory_is_refused_and_leaves_nothing() {
    let shell = Harness::new(offline());
    let shared = shared(&shell);
    let dir = TempDir::new();
    let (_, listener) = heard();
    assert!(watch(&shared, &dir.path().join("missing"), DIRECTORY, listener).is_err());
    assert_eq!(Rc::weak_count(&shared), 0);
    assert!(shared.watcher.0.borrow().is_none());
  }

  /// The kernel keeps one mask per inode, so another kind's mask would
  /// take a directory's or a file's own away.
  #[test]
  fn an_inode_of_another_kind_is_refused_and_keeps_its_mask() {
    let mut shell = Harness::new(offline());
    let shared = shared(&shell);
    let dir = TempDir::new();
    let (folder, file) = (dir.path().join("folder"), dir.path().join("file"));
    std::fs::create_dir(&folder).expect("a directory");
    std::fs::write(&file, "").expect("a file");
    let (in_folder, listener) = heard();
    let _folder = watch(&shared, &folder, DIRECTORY, listener).expect("a watch");
    let (in_file, listener) = heard();
    let _file = watch(&shared, &file, WatchMask::MODIFY, listener).expect("a watch");
    for (path, mask) in [
      (&folder, WatchMask::MODIFY),
      (&folder, LINK),
      (&file, LINK),
      (&file, DIRECTORY),
    ] {
      assert!(
        watch(&shared, path, mask, |_| {}).is_err(),
        "{path:?} {mask:?}"
      );
    }
    std::fs::write(folder.join("a"), "x").expect("a file");
    std::fs::write(&file, "x").expect("written");
    run(&mut shell, 100);
    assert!(!in_folder.borrow().is_empty());
    assert!(!in_file.borrow().is_empty());
  }

  /// A directory swapped in for the file while it is being watched never
  /// loses its own mask.
  #[test]
  fn a_directory_swapped_in_during_the_add_keeps_its_mask() {
    use std::sync::atomic::{AtomicBool, Ordering};

    use rustix::fs::{CWD, RenameFlags, renameat_with};

    let mut shell = Harness::new(offline());
    let shared = shared(&shell);
    let dir = TempDir::new();
    let (folder, file) = (dir.path().join("folder"), dir.path().join("file"));
    std::fs::create_dir(&folder).expect("a directory");
    std::fs::write(&file, "").expect("a file");
    let (heard, listener) = heard();
    let _folder = watch(&shared, &folder, DIRECTORY, listener).expect("a watch");
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
      let swapping = scope.spawn(|| {
        let mut swaps = 0;
        while !stop.load(Ordering::Relaxed) || swaps % 2 == 1 {
          renameat_with(CWD, &folder, CWD, &file, RenameFlags::EXCHANGE).expect("swapped");
          swaps += 1;
        }
      });
      for _ in 0..20_000 {
        // Kept out of the test's way: only its mask could matter.
        drop(watch(&shared, &file, WatchMask::MODIFY, |_| {}));
      }
      stop.store(true, Ordering::Relaxed);
      swapping.join().expect("the swaps");
    });
    while run(&mut shell, 0) > 1 {}
    run(&mut shell, 200);
    heard.borrow_mut().clear();
    std::fs::create_dir(folder.join("sub")).expect("a directory");
    run(&mut shell, 100);
    let made = heard.borrow().iter().any(|(name, _)| name.is_some());
    assert!(made, "{:?}", heard.borrow());
  }

  #[test]
  fn a_path_is_resolved_through_each_link_as_it_is_once_found() {
    use std::os::unix::fs::symlink;
    let dir = TempDir::new();
    let base = dir.path();
    std::fs::create_dir(base.join("b")).expect("a directory");
    symlink("a", base.join("link")).expect("a link");
    symlink("../missing", base.join("b/inner")).expect("a link");
    let mut found = Vec::new();
    let resolved = resolve(&base.join("link/inner/file"), |link| {
      // Swapped once its watch would be in: the new target counts.
      if found.is_empty() {
        std::fs::remove_file(link).expect("removed");
        symlink("b", link).expect("a link");
      }
      found.push(link.to_owned());
    });
    assert_eq!(found, [base.join("link"), base.join("b/inner")]);
    assert_eq!(resolved, Some(base.join("b/../missing/file")));

    // As far as the kernel goes.
    symlink("loop", base.join("loop")).expect("a link");
    let mut links = 0;
    assert_eq!(resolve(&base.join("loop"), |_| links += 1), None);
    assert_eq!(links, 40);
  }
}
