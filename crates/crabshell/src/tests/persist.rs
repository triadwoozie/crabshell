//! `cx.session_state`'s values: kept by key under the root owner, saved as JSON,
//! and read back by the next shell.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use crabshell_reactive::{Owner, Runtime};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::{Removed, capture_logs};
use crate::persist::{self, Persisted, Stored};

fn saved(pairs: &[(&str, Value)]) -> Map<String, Value> {
  pairs
    .iter()
    .map(|(key, value)| ((*key).to_owned(), value.clone()))
    .collect()
}

#[test]
fn a_value_saved_by_one_shell_is_where_the_next_one_starts() {
  let runtime = Runtime::current();
  let first = Persisted::new(runtime.new_owner(), Map::new());
  let clicks = first.signal("clicks", 0_u32).expect("kept");
  let name = first.signal("name", String::from("bar")).expect("kept");
  clicks.set(3);
  name.set(String::from("top"));
  let values = first.save();
  assert_eq!(
    values,
    saved(&[("clicks", json!(3)), ("name", json!("top"))])
  );

  let next = Persisted::new(runtime.new_owner(), values);
  assert_eq!(
    next.signal("clicks", 0_u32).expect("kept").get_untracked(),
    3
  );
  assert_eq!(
    next
      .signal("name", String::new())
      .expect("kept")
      .get_untracked(),
    "top"
  );
  assert_eq!(
    next.signal("other", 7_u32).expect("kept").get_untracked(),
    7,
    "unsaved: the default"
  );
}

#[test]
fn the_same_key_gives_the_same_signal_under_the_root_owner() {
  let runtime = Runtime::current();
  let root = runtime.new_owner();
  let persisted = Persisted::new(root, Map::new());
  let inner = root.child();
  let first = inner.signal(()); // just something under the child
  let a = persisted.signal("clicks", 0_u32).expect("kept");
  let b = persisted.signal("clicks", 9_u32).expect("kept");
  a.set(5);
  assert_eq!(b.get_untracked(), 5, "one signal");
  // It belongs to the root, so a context that goes leaves it.
  inner.dispose();
  assert!(first.try_get().is_none());
  assert_eq!(a.try_get(), Some(5));
  // And it goes with the root.
  root.dispose();
  assert_eq!(a.try_get(), None);
}

#[test]
fn a_saved_value_that_no_longer_fits_falls_back_to_the_default_and_is_logged() {
  let runtime = Runtime::current();
  let persisted = Persisted::new(runtime.new_owner(), saved(&[("clicks", json!("three"))]));
  let logs = capture_logs(|| {
    assert_eq!(
      persisted
        .signal("clicks", 1_u32)
        .expect("kept")
        .get_untracked(),
      1
    );
  });
  assert!(logs.contains("the saved value no longer fits"), "{logs}");
  // Asked again, it is the same signal, with no second log line.
  let logs = capture_logs(|| {
    persisted.signal("clicks", 1_u32).expect("kept");
  });
  assert_eq!(logs, "");
}

#[test]
fn another_type_for_a_key_is_logged_and_not_kept() {
  let runtime = Runtime::current();
  let persisted = Persisted::new(runtime.new_owner(), Map::new());
  persisted.signal("clicks", 0_u32).expect("kept").set(2);
  let logs = capture_logs(|| {
    let other = persisted.signal("clicks", String::from("x"));
    assert_eq!(other, Err(String::from("x")), "the default comes back");
  });
  assert!(
    logs.contains("asked for before with another type"),
    "{logs}"
  );
  assert_eq!(persisted.save(), saved(&[("clicks", json!(2))]));
}

/// A type whose own serde code panics, as a config's might.
#[derive(Clone, Debug, PartialEq)]
struct Touchy(u32);

impl Serialize for Touchy {
  fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
    panic!("no saving")
  }
}

impl<'de> Deserialize<'de> for Touchy {
  fn deserialize<D: serde::Deserializer<'de>>(_: D) -> Result<Touchy, D::Error> {
    panic!("no reading")
  }
}

#[test]
fn panicking_serde_code_is_logged_and_the_rest_is_saved() {
  let runtime = Runtime::current();
  let persisted = Persisted::new(runtime.new_owner(), saved(&[("touchy", json!(1))]));
  let logs = capture_logs(|| {
    assert_eq!(
      persisted
        .signal("touchy", Touchy(5))
        .expect("kept")
        .get_untracked(),
      Touchy(5)
    );
    persisted.signal("clicks", 4_u32).expect("kept");
    assert_eq!(persisted.save(), saved(&[("clicks", json!(4))]));
  });
  assert!(logs.contains("its Deserialize panicked"), "{logs}");
  assert!(logs.contains("Serialize panicked"), "{logs}");
}

#[test]
fn the_file_is_written_whole_read_once_and_private() {
  use std::os::unix::fs::PermissionsExt;

  let dir = std::env::temp_dir().join(format!("crabshell-persist-{}", std::process::id()));
  let _ = std::fs::remove_dir_all(&dir);
  let file = dir.join("crabshell").join("state.json");
  persist::write(&file, &saved(&[("clicks", json!(3))])).expect("written");
  let mode = std::fs::metadata(file.parent().expect("a directory"))
    .expect("the directory")
    .permissions()
    .mode();
  assert_eq!(mode & 0o777, 0o700);
  assert_eq!(persist::load(&file), saved(&[("clicks", json!(3))]));
  assert!(!file.exists(), "read once");
  assert_eq!(persist::load(&file), Map::new());

  std::fs::write(&file, "not json").expect("written");
  let logs = capture_logs(|| assert_eq!(persist::load(&file), Map::new()));
  assert!(logs.contains("don't parse"), "{logs}");

  // A directory others can read is made private, and a link in the
  // partial file's place is never written through.
  let crabshell = file.parent().expect("a directory");
  std::fs::set_permissions(crabshell, std::fs::Permissions::from_mode(0o755)).expect("loosened");
  let elsewhere = dir.join("elsewhere");
  std::os::unix::fs::symlink(&elsewhere, file.with_extension("json.partial")).expect("a link");
  persist::write(&file, &saved(&[("clicks", json!(4))])).expect("written");
  let mode = std::fs::metadata(crabshell)
    .expect("the directory")
    .permissions()
    .mode();
  assert_eq!(mode & 0o777, 0o700);
  assert!(!elsewhere.exists(), "nothing written through the link");
  assert_eq!(persist::load(&file), saved(&[("clicks", json!(4))]));

  // A directory that is a link is refused.
  std::fs::remove_dir_all(crabshell).expect("removed");
  std::fs::create_dir(dir.join("real")).expect("a directory");
  std::os::unix::fs::symlink(dir.join("real"), crabshell).expect("a link");
  assert!(persist::write(&file, &saved(&[])).is_err());
  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn load_skips_oversized_and_non_regular_session_files() {
  let dir = temp_dir("session-load-cap");
  std::fs::create_dir_all(&*dir).expect("made");

  // A symlink in place of state.json is skipped without following it.
  let target = dir.join("target.json");
  std::fs::write(&target, r#"{"clicks": 9}"#).expect("written");
  let link = dir.join("link.json");
  std::os::unix::fs::symlink(&target, &link).expect("a link");
  let logs = capture_logs(|| assert_eq!(persist::load(&link), Map::new()));
  assert!(logs.contains("regular file"), "{logs}");
  assert!(target.exists(), "target left alone");

  // A FIFO in place of state.json is skipped without blocking.
  let fifo = dir.join("fifo.json");
  rustix::fs::mknodat(
    rustix::fs::CWD,
    &fifo,
    rustix::fs::FileType::Fifo,
    rustix::fs::Mode::from_raw_mode(0o600),
    0,
  )
  .expect("a fifo");
  let logs = capture_logs(|| assert_eq!(persist::load(&fifo), Map::new()));
  assert!(logs.contains("regular file"), "{logs}");

  // A regular file past the cap is skipped, logged, and removed.
  let big = dir.join("big.json");
  let payload = format!(r#"{{"pad":"{}"}}"#, "x".repeat(16 * 1024 * 1024));
  std::fs::write(&big, payload).expect("written");
  let logs = capture_logs(|| assert_eq!(persist::load(&big), Map::new()));
  assert!(logs.contains("over"), "{logs}");
  assert!(!big.exists(), "oversized handoff file removed");
}

/// A [`Stored`] on `file` whose writes wait in the queue it returns, as
/// they wait for the loop in a shell.
fn stored(root: Owner, file: Option<PathBuf>) -> (Rc<Stored>, Rc<RefCell<Vec<Later>>>) {
  let queue: Rc<RefCell<Vec<Later>>> = Rc::default();
  let pending = Rc::clone(&queue);
  let stored = Stored::new(root, "cx.saved_state", file, move |write| {
    pending.borrow_mut().push(write)
  });
  (stored, queue)
}

type Later = Box<dyn FnOnce()>;

fn run_queue(queue: &RefCell<Vec<Later>>) {
  let writes: Vec<Later> = queue.borrow_mut().drain(..).collect();
  writes.into_iter().for_each(|write| write());
}

fn read_json(path: &std::path::Path) -> Value {
  serde_json::from_slice(&std::fs::read(path).expect("the file")).expect("JSON")
}

fn temp_dir(name: &str) -> Removed {
  let dir = std::env::temp_dir().join(format!("crabshell-{name}-{}", std::process::id()));
  let _ = std::fs::remove_dir_all(&dir);
  Removed(dir)
}

#[test]
fn a_persisted_value_is_written_once_per_flush_and_read_after_a_restart() {
  let runtime = Runtime::current();
  let dir = temp_dir("stored");
  let file = dir.join("my-shell").join("state.json");
  std::fs::create_dir_all(file.parent().expect("a directory")).expect("made");
  std::fs::write(&file, r#"{"later": 7}"#).expect("written");
  let nodes = runtime.node_count();
  let root = runtime.new_owner();
  let (first, queue) = stored(root, Some(file.clone()));
  let dark = first.signal("dark", false).expect("kept");
  let size = first.signal("size", 10_u32).expect("kept");
  runtime.flush();
  run_queue(&queue);
  first.finish();
  assert_eq!(
    read_json(&file),
    json!({"dark": false, "size": 10, "later": 7}),
    "new keys are written with their defaults"
  );
  let modified = std::fs::metadata(&file)
    .and_then(|meta| meta.modified())
    .expect("a time");
  runtime.flush();
  run_queue(&queue);
  first.finish();
  let unchanged = std::fs::metadata(&file)
    .and_then(|meta| meta.modified())
    .expect("a time");
  assert_eq!(modified, unchanged, "nothing changed, nothing written");
  dark.set(true);
  size.set(12);
  size.set(14);
  runtime.flush();
  assert_eq!(queue.borrow().len(), 1, "one write for the flush");
  run_queue(&queue);
  first.finish();
  // A key nobody asked for this run is kept.
  assert_eq!(
    read_json(&file),
    json!({"dark": true, "size": 14, "later": 7})
  );
  root.dispose();
  assert_eq!(runtime.node_count(), nodes, "everything went with the root");

  let root = runtime.new_owner();
  let (next, _) = stored(root, Some(file.clone()));
  assert!(next.signal("dark", false).expect("kept").get_untracked());
  assert_eq!(
    next.signal("size", 10_u32).expect("kept").get_untracked(),
    14
  );
  root.dispose();
}

#[test]
fn a_persisted_write_waiting_for_the_loop_is_done_by_finish() {
  let runtime = Runtime::current();
  let dir = temp_dir("stored-finish");
  let file = dir.join("state.json");
  let root = runtime.new_owner();
  let (stored, queue) = stored(root, Some(file.clone()));
  stored.signal("dark", false).expect("kept").set(true);
  runtime.flush();
  stored.finish();
  assert_eq!(read_json(&file), json!({"dark": true}));
  // The queued write finds nothing left to do.
  std::fs::remove_file(&file).expect("removed");
  run_queue(&queue);
  stored.finish();
  assert!(!file.exists());
  root.dispose();
}

#[test]
fn a_corrupt_or_oversized_state_file_is_logged_once_and_set_aside() {
  let runtime = Runtime::current();
  let dir = temp_dir("stored-bad");
  let file = dir.join("state.json");
  let bad = dir.join("state.json.bad");
  std::fs::create_dir_all(&*dir).expect("made");
  let big = format!(
    r#"{{"dark": "{}"}}"#,
    "x".repeat(persist::MAX_STORED as usize)
  );
  for (contents, why) in [("{not json", "doesn't parse"), (big.as_str(), "over")] {
    std::fs::write(&file, contents).expect("written");
    let root = runtime.new_owner();
    let logs = capture_logs(|| {
      let (stored, _) = stored(root, Some(file.clone()));
      assert!(!stored.signal("dark", false).expect("kept").get_untracked());
      stored.signal("size", 1_u32).expect("kept");
    });
    assert_eq!(logs.matches("aren't read").count(), 1, "{logs}");
    assert!(logs.contains(why), "{logs}");
    assert!(!file.exists() && bad.exists(), "set aside, not overwritten");
    root.dispose();
  }
}

#[test]
fn a_persisted_value_whose_serialize_panics_is_left_out_of_the_write() {
  let runtime = Runtime::current();
  let dir = temp_dir("stored-panic");
  let file = dir.join("state.json");
  let root = runtime.new_owner();
  let (stored, queue) = stored(root, Some(file.clone()));
  let logs = capture_logs(|| {
    stored
      .signal("touchy", Touchy(1))
      .expect("kept")
      .set(Touchy(2));
    stored.signal("dark", false).expect("kept").set(true);
    runtime.flush();
    run_queue(&queue);
    stored.finish();
  });
  assert!(logs.contains("Serialize panicked"), "{logs}");
  assert_eq!(read_json(&file), json!({"dark": true}));
  root.dispose();
}

#[test]
fn the_state_file_is_named_after_the_program_in_the_state_home() {
  let file = |xdg: Option<&str>, home: Option<&str>, program: Option<&str>| {
    persist::stored_file(
      xdg.map(Into::into),
      home.map(Into::into),
      program.map(Into::into),
    )
  };
  let path = |p: &str| Some(PathBuf::from(p));
  assert_eq!(
    file(Some("/s"), Some("/h"), Some("/c/target/debug/my-shell")),
    path("/s/my-shell/state.json")
  );
  assert_eq!(
    file(Some("rel"), Some("/h"), Some("my-shell")),
    path("/h/.local/state/my-shell/state.json"),
    "a relative XDG_STATE_HOME is ignored"
  );
  assert_eq!(file(None, None, Some("my-shell")), None);
  assert_eq!(file(None, Some("/h"), None), None);
  assert_eq!(file(None, Some("/h"), Some("/")), None);

  let file = |dir: Option<&str>, program: Option<&str>| {
    persist::runtime_file(dir.map(Into::into), program.map(Into::into))
  };
  assert_eq!(
    file(Some("/run/user/1000"), Some("/c/target/debug/my-shell")),
    path("/run/user/1000/crabshell/runtime-my-shell.json")
  );
  assert_eq!(file(None, Some("my-shell")), None);
  assert_eq!(file(Some("rel"), Some("my-shell")), None);
}
