//! `cx.share_wallpaper` and `cx.shared_wallpaper`, on a folder of the
//! tests' own in place of `/var/cache/crabshell-greeter`.

use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::panic::Location;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crabshell_reactive::Runtime;
use crabshell_ui::{Cx, IconPixels, IconSource, IntoProp};

use super::capture_logs;
use crate::ShellExt;
use crate::greeter::{share, share_source, shared};

/// A directory of the test's own, removed when dropped, with a `home`
/// for pictures and a `cache` for the greeter's folder.
struct Dirs(PathBuf);

impl Dirs {
  fn new() -> Dirs {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("crabshell-greeter-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for sub in ["home", "cache"] {
      std::fs::create_dir_all(dir.join(sub)).expect("a directory");
    }
    Dirs(dir)
  }

  fn picture(&self, name: &str, bytes: &[u8]) -> PathBuf {
    let path = self.0.join("home").join(name);
    std::fs::write(&path, bytes).expect("a picture");
    path
  }

  fn cache(&self) -> PathBuf {
    self.0.join("cache")
  }
}

impl Drop for Dirs {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.0);
  }
}

/// Shares `path` into `folder` from a fresh context and flushes.
fn sharing(runtime: &Runtime, folder: PathBuf, path: impl IntoProp<PathBuf>) -> Cx {
  let cx = Cx::new(runtime.new_owner());
  share(&cx, folder, path.into_prop(), Location::caller());
  runtime.flush();
  cx
}

/// Shares `source` into `folder` from a fresh context and flushes.
fn sharing_source(
  runtime: &Runtime,
  folder: PathBuf,
  source: impl IntoProp<Option<IconSource>>,
) -> Cx {
  let cx = Cx::new(runtime.new_owner());
  share_source(&cx, folder, source.into_prop(), Location::caller());
  runtime.flush();
  cx
}

fn until(what: &str, done: impl Fn() -> bool) {
  let deadline = Instant::now() + Duration::from_secs(10);
  while !done() {
    assert!(Instant::now() < deadline, "timed out waiting for {what}");
    std::thread::sleep(Duration::from_millis(5));
  }
}

/// The files in `folder`, sorted, without the partial ones.
fn names(folder: &Path) -> Vec<String> {
  let mut names: Vec<String> = std::fs::read_dir(folder)
    .expect("the folder")
    .flatten()
    .map(|entry| entry.file_name().into_string().expect("UTF-8"))
    .collect();
  names.sort();
  names
}

#[test]
fn a_wallpaper_is_copied_once_readable_by_the_group_and_replaced_on_change() {
  let dirs = Dirs::new();
  let runtime = Runtime::current();
  let first = dirs.picture("first.PNG", b"first picture");
  // A link without an extension, as `~/.config/hypr/wallpaper` is.
  let link = dirs.0.join("home").join("current");
  std::os::unix::fs::symlink(&first, &link).expect("a link");
  let wall = runtime.new_owner().signal(link.clone());
  let _cx = sharing(&runtime, dirs.cache(), move || wall.get());
  let copied = dirs.cache().join("wallpaper.png");
  until("the copy", || dirs.cache().join("wallpaper").exists());
  assert_eq!(std::fs::read(&copied).expect("copied"), b"first picture");
  let meta = std::fs::metadata(&copied).expect("copied");
  assert_eq!(meta.permissions().mode() & 0o777, 0o640);
  let from = std::fs::metadata(&first).expect("the picture");
  assert_eq!(meta.modified().ok(), from.modified().ok());
  assert_eq!(names(&dirs.cache()), ["wallpaper", "wallpaper.png"]);
  assert_eq!(shared(&dirs.cache()), std::fs::canonicalize(&copied).ok());

  // The same picture again, as at the next start, copies nothing.
  let inode = meta.ino();
  let _again = sharing(&runtime, dirs.cache(), link.clone());
  std::thread::sleep(Duration::from_millis(50));
  assert_eq!(std::fs::metadata(&copied).expect("kept").ino(), inode);

  let second = dirs.picture("second.jpg", b"second picture");
  wall.set(second);
  runtime.flush();
  until("the new copy", || {
    names(&dirs.cache()) == ["wallpaper", "wallpaper.jpg"]
  });
  let now = shared(&dirs.cache()).expect("shared");
  assert_eq!(std::fs::read(now).expect("copied"), b"second picture");
}

#[test]
fn a_wallpaper_is_named_by_its_first_bytes_before_its_extension() {
  let dirs = Dirs::new();
  let runtime = Runtime::current();
  let png = b"\x89PNG\r\n\x1a\n a picture";
  // No extension, as a file another program writes may have none.
  let bare = dirs.picture("wallpaper-of-the-day", png);
  let _bare = sharing(&runtime, dirs.cache(), bare);
  until("the copy", || {
    names(&dirs.cache()) == ["wallpaper", "wallpaper.png"]
  });
  // Named `.jpg` but a PNG.
  let misnamed = dirs.picture("photo.jpg", b"\x89PNG\r\n\x1a\n another");
  let _misnamed = sharing(&runtime, dirs.cache(), misnamed);
  // The link beside the copy is replaced after it.
  until("the new copy", || {
    std::fs::read(dirs.cache().join("wallpaper.png")).is_ok_and(|bytes| bytes.ends_with(b"another"))
      && names(&dirs.cache()) == ["wallpaper", "wallpaper.png"]
  });
}

#[test]
fn a_missing_folder_is_logged_once_naming_the_setup_command() {
  let dirs = Dirs::new();
  let runtime = Runtime::current();
  let picture = dirs.picture("a.png", b"a");
  let gone = dirs.0.join("missing");
  let wall = runtime.new_owner().signal(picture.clone());
  let logs = capture_logs(|| {
    let _cx = sharing(&runtime, gone.clone(), move || wall.get());
    wall.set(dirs.picture("b.png", b"b"));
    runtime.flush();
  });
  assert_eq!(
    logs.matches("sudo crabshell setup greeter").count(),
    1,
    "{logs}"
  );
  assert!(!gone.exists());
  let logs = capture_logs(|| assert_eq!(shared(&gone), None));
  assert!(logs.contains("sudo crabshell setup greeter"), "{logs}");
}

#[test]
fn what_isnt_a_picture_within_the_cap_is_logged_and_skipped() {
  let dirs = Dirs::new();
  let runtime = Runtime::current();
  let text = dirs.picture("notes.txt", b"not a picture");
  let big = dirs.picture("big.png", b"");
  std::fs::File::options()
    .write(true)
    .open(&big)
    .and_then(|file| file.set_len((32 << 20) + 1))
    .expect("a big file");
  let logs = capture_logs(|| {
    let _text = sharing(&runtime, dirs.cache(), text.clone());
    let _big = sharing(&runtime, dirs.cache(), big.clone());
    let _folder = sharing(&runtime, dirs.cache(), dirs.0.join("home"));
    let _empty = sharing(&runtime, dirs.cache(), PathBuf::new());
  });
  assert!(logs.contains("not a PNG, JPEG"), "{logs}");
  assert!(logs.contains("over 32 MiB"), "{logs}");
  assert!(logs.contains("not a regular file"), "{logs}");
  std::thread::sleep(Duration::from_millis(50));
  assert_eq!(names(&dirs.cache()), Vec::<String>::new());
}

#[test]
fn a_shared_link_leading_out_of_the_folder_is_skipped() {
  let dirs = Dirs::new();
  let outside = dirs.picture("outside.png", b"outside");
  std::os::unix::fs::symlink(&outside, dirs.cache().join("wallpaper")).expect("a link");
  let logs = capture_logs(|| assert_eq!(shared(&dirs.cache()), None));
  assert!(logs.contains("in its folder"), "{logs}");
  std::fs::remove_file(dirs.cache().join("wallpaper")).expect("removed");
  let logs = capture_logs(|| assert_eq!(shared(&dirs.cache()), None));
  assert!(logs.contains("no wallpaper shared yet"), "{logs}");
}

#[test]
fn a_panicking_path_is_logged_with_its_call_site_and_the_shell_runs_on() {
  let dirs = Dirs::new();
  let runtime = Runtime::current();
  let logs = capture_logs(|| {
    let _cx = sharing(&runtime, dirs.cache(), || -> PathBuf {
      panic!("no wallpaper")
    });
  });
  assert!(
    logs.contains("cx.share_wallpaper (called at") && logs.contains("no wallpaper"),
    "{logs}"
  );
  // The runtime still runs other effects.
  let other = runtime.new_owner().signal(1);
  other.set(2);
  runtime.flush();
  assert_eq!(other.get_untracked(), 2);
}

#[test]
fn a_bytes_wallpaper_is_written_once_readable_by_the_group_and_replaced_on_change() {
  const FIRST: &[u8] = b"\x89PNG\r\n\x1a\n first picture";
  // Same length and format as FIRST, one byte different.
  const SAME_LEN: &[u8] = b"\x89PNG\r\n\x1a\n First picture";
  const SECOND: &[u8] = b"\xff\xd8\xff\xe0 second jpeg";
  const THIRD: &[u8] = b"RIFF\x0c\x00\x00\x00WEBPVP8 third";

  let dirs = Dirs::new();
  let runtime = Runtime::current();
  let wall = runtime.new_owner().signal(Some(IconSource::Bytes(FIRST)));
  let _cx = sharing_source(&runtime, dirs.cache(), move || wall.get());
  until("the bytes copy", || dirs.cache().join("wallpaper").exists());

  let first_path = shared(&dirs.cache()).expect("shared");
  let first_name = first_path
    .file_name()
    .and_then(|name| name.to_str())
    .expect("UTF-8")
    .to_owned();
  let stem = first_name
    .strip_prefix("wallpaper.")
    .and_then(|name| name.strip_suffix(".png"))
    .unwrap_or_else(|| panic!("expected wallpaper.<16-hex>.png, got {first_name}"));
  assert_eq!(stem.len(), 16, "{first_name}");
  assert!(
    stem.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
    "{first_name}"
  );
  assert_eq!(std::fs::read(&first_path).expect("written"), FIRST);
  let meta = std::fs::metadata(&first_path).expect("metadata");
  assert_eq!(meta.permissions().mode() & 0o777, 0o640);
  assert_eq!(names(&dirs.cache()), ["wallpaper", first_name.as_str()]);

  // Same bytes at a different address (as after a rebuild) copy nothing.
  let inode = meta.ino();
  let copy: &'static [u8] = Box::leak(FIRST.to_vec().into_boxed_slice());
  let _again = sharing_source(&runtime, dirs.cache(), IconSource::Bytes(copy));
  std::thread::sleep(Duration::from_millis(50));
  assert_eq!(std::fs::metadata(&first_path).expect("kept").ino(), inode);

  // A truncated file with the same name is rewritten at start.
  std::fs::write(&first_path, b"short").expect("truncated");
  let _repair = sharing_source(&runtime, dirs.cache(), IconSource::Bytes(FIRST));
  until("repaired", || {
    std::fs::read(&first_path).is_ok_and(|bytes| bytes == FIRST)
  });

  // Same length and format, different content: new hashed name, old removed.
  wall.set(Some(IconSource::Bytes(SAME_LEN)));
  runtime.flush();
  until("the edited copy", || {
    shared(&dirs.cache()).is_some_and(|path| path != first_path)
  });
  let edited_path = shared(&dirs.cache()).expect("shared");
  let edited_name = edited_path
    .file_name()
    .and_then(|name| name.to_str())
    .expect("UTF-8")
    .to_owned();
  assert_eq!(std::fs::read(&edited_path).expect("written"), SAME_LEN);
  assert_eq!(names(&dirs.cache()), ["wallpaper", edited_name.as_str()]);

  // None and empty file path leave the shared picture alone and log nothing.
  let logs = capture_logs(|| {
    wall.set(None);
    runtime.flush();
    wall.set(Some(IconSource::File(PathBuf::new())));
    runtime.flush();
  });
  assert!(logs.is_empty(), "{logs}");
  std::thread::sleep(Duration::from_millis(50));
  assert_eq!(shared(&dirs.cache()), Some(edited_path.clone()));

  // Rapid burst across formats settles on the newest and drops older files.
  wall.set(Some(IconSource::Bytes(SECOND)));
  runtime.flush();
  wall.set(Some(IconSource::Bytes(THIRD)));
  runtime.flush();
  until("the newest copy", || {
    shared(&dirs.cache())
      .and_then(|path| std::fs::read(path).ok())
      .is_some_and(|bytes| bytes == THIRD)
  });
  let third_name = shared(&dirs.cache())
    .expect("shared")
    .file_name()
    .and_then(|name| name.to_str())
    .expect("UTF-8")
    .to_owned();
  assert!(third_name.ends_with(".webp"), "{third_name}");
  assert_eq!(names(&dirs.cache()), ["wallpaper", third_name.as_str()]);

  // Switching from Bytes to File replaces the hashed file with wallpaper.<ext>.
  let disk = dirs.picture("from-disk.png", b"\x89PNG\r\n\x1a\n from disk");
  wall.set(Some(IconSource::File(disk)));
  runtime.flush();
  until("the file copy", || {
    names(&dirs.cache()) == ["wallpaper", "wallpaper.png"]
  });
  assert_eq!(
    std::fs::read(shared(&dirs.cache()).expect("shared")).expect("written"),
    b"\x89PNG\r\n\x1a\n from disk"
  );

  // Switching back from File to Bytes removes wallpaper.png.
  wall.set(Some(IconSource::Bytes(SECOND)));
  runtime.flush();
  until("the jpeg copy", || {
    shared(&dirs.cache())
      .and_then(|path| std::fs::read(path).ok())
      .is_some_and(|bytes| bytes == SECOND)
  });
  let second_name = shared(&dirs.cache())
    .expect("shared")
    .file_name()
    .and_then(|name| name.to_str())
    .expect("UTF-8")
    .to_owned();
  assert!(second_name.ends_with(".jpg"), "{second_name}");
  assert_eq!(names(&dirs.cache()), ["wallpaper", second_name.as_str()]);
}

#[test]
fn bytes_formats_caps_missing_folder_and_non_file_sources() {
  const CASES: [(&[u8], &str); 5] = [
    (b"\x89PNG\r\n\x1a\n png", ".png"),
    (b"\xff\xd8\xff\xe0 jpg", ".jpg"),
    (b"RIFF\x0c\x00\x00\x00WEBPVP8 webp", ".webp"),
    (b"GIF89a gif", ".gif"),
    (b"\xEF\xBB\xBF <svg/>", ".svg"),
  ];
  for (bytes, ext) in CASES {
    let dirs = Dirs::new();
    let runtime = Runtime::current();
    let _cx = sharing_source(&runtime, dirs.cache(), IconSource::Bytes(bytes));
    until(ext, || dirs.cache().join("wallpaper").exists());
    let path = shared(&dirs.cache()).expect("shared");
    let name = path.file_name().and_then(|n| n.to_str()).expect("UTF-8");
    assert!(name.ends_with(ext), "expected {ext}, got {name}");
    assert_eq!(std::fs::read(&path).expect("written"), bytes);
  }

  let dirs = Dirs::new();
  let runtime = Runtime::current();
  let mut big = b"\x89PNG\r\n\x1a\n".to_vec();
  big.resize((32 << 20) + 1, 0);
  let big: &'static [u8] = Box::leak(big.into_boxed_slice());
  let pixels = IconSource::Pixels(IconPixels::new(1, 1, std::rc::Rc::from([255, 255, 0, 0])));
  let logs = capture_logs(|| {
    let _bad = sharing_source(&runtime, dirs.cache(), IconSource::Bytes(b"not a picture"));
    let _empty = sharing_source(&runtime, dirs.cache(), IconSource::Bytes(b""));
    let _big = sharing_source(&runtime, dirs.cache(), IconSource::Bytes(big));
    let _name = sharing_source(
      &runtime,
      dirs.cache(),
      IconSource::Name(String::from("audio-volume-high")),
    );
    let _pixels = sharing_source(&runtime, dirs.cache(), pixels);
  });
  assert_eq!(logs.matches("not a PNG, JPEG").count(), 2, "{logs}");
  assert!(logs.contains("over 32 MiB"), "{logs}");
  assert!(logs.contains("audio-volume-high"), "{logs}");
  assert!(logs.contains("raw pixels"), "{logs}");
  std::thread::sleep(Duration::from_millis(50));
  assert_eq!(names(&dirs.cache()), Vec::<String>::new());

  // Missing folder logs once and is used once created on the next change.
  let gone = dirs.0.join("missing");
  let wall = runtime
    .new_owner()
    .signal(Some(IconSource::Bytes(CASES[0].0)));
  let logs = capture_logs(|| {
    let _cx = sharing_source(&runtime, gone.clone(), move || wall.get());
    wall.set(Some(IconSource::Bytes(CASES[1].0)));
    runtime.flush();
    std::fs::create_dir_all(&gone).expect("created later");
    wall.set(Some(IconSource::Bytes(CASES[2].0)));
    runtime.flush();
    until("shared after folder created", || {
      gone.join("wallpaper").exists()
    });
  });
  assert_eq!(
    logs.matches("sudo crabshell setup greeter").count(),
    1,
    "{logs}"
  );
  assert_eq!(
    std::fs::read(shared(&gone).expect("shared")).expect("written"),
    CASES[2].0
  );
}

#[test]
fn a_panicking_source_is_logged_with_its_call_site_and_the_shell_runs_on() {
  let dirs = Dirs::new();
  let runtime = Runtime::current();
  let logs = capture_logs(|| {
    let _cx = sharing_source(&runtime, dirs.cache(), || -> Option<IconSource> {
      panic!("no wallpaper source")
    });
  });
  assert!(
    logs.contains("cx.share_wallpaper_source (called at") && logs.contains("no wallpaper source"),
    "{logs}"
  );
  let other = runtime.new_owner().signal(1);
  other.set(2);
  runtime.flush();
  assert_eq!(other.get_untracked(), 2);
}

#[test]
fn share_wallpaper_callers_compile_and_dispose_cleanly() {
  // Type-checked without running so no test writes to /var/cache/crabshell-greeter.
  fn _existing_and_new_callers(cx: &Cx) {
    let path = PathBuf::from("/tmp/wall.png");
    cx.share_wallpaper(path.clone());
    cx.share_wallpaper(&path);
    cx.share_wallpaper(path.as_path());
    cx.share_wallpaper("/tmp/wall.png");
    cx.share_wallpaper(String::from("/tmp/wall.png"));
    cx.share_wallpaper(move || path.clone());
    cx.share_wallpaper(|| "/tmp/wall.png".into());
    cx.share_wallpaper(PathBuf::new);
    cx.share_wallpaper(Default::default);

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
    cx.share_wallpaper_source(IconSource::Bytes(PNG));
    cx.share_wallpaper_source(Some(IconSource::Bytes(PNG)));
    cx.share_wallpaper_source(None);
    cx.share_wallpaper_source(|| Some(IconSource::Bytes(PNG)));
    cx.share_wallpaper_source(|| Some(IconSource::File(PathBuf::from("/tmp/wall.png"))));
  }

  let runtime = Runtime::current();
  let before = runtime.node_count();
  let dirs = Dirs::new();
  {
    let cx = Cx::new(runtime.new_owner());
    cx.share_wallpaper(PathBuf::new());
    cx.share_wallpaper_source(None);
    share_source(
      &cx,
      dirs.cache(),
      IconSource::Bytes(b"\x89PNG\r\n\x1a\n dispose").into_prop(),
      Location::caller(),
    );
    runtime.flush();
    until("written before dispose", || {
      dirs.cache().join("wallpaper").exists()
    });
    cx.owner().dispose();
  }
  assert_eq!(runtime.node_count(), before);
}

#[test]
fn a_symlink_in_the_partial_files_place_is_never_written_through() {
  let dirs = Dirs::new();
  let runtime = Runtime::current();
  let picture = dirs.picture("first.png", b"\x89PNG\r\n\x1a\n safe picture");
  let elsewhere = dirs.0.join("elsewhere");
  let partial = dirs
    .cache()
    .join(format!(".wallpaper.png.{}", std::process::id()));
  std::os::unix::fs::symlink(&elsewhere, &partial).expect("a link");
  let _cx = sharing(&runtime, dirs.cache(), picture);
  until("the copy", || dirs.cache().join("wallpaper").exists());
  assert!(
    !elsewhere.exists(),
    "nothing written through the partial symlink"
  );
  let copied = dirs.cache().join("wallpaper.png");
  assert_eq!(
    std::fs::read(&copied).expect("copied"),
    b"\x89PNG\r\n\x1a\n safe picture"
  );
  let meta = std::fs::metadata(&copied).expect("copied");
  assert_eq!(meta.permissions().mode() & 0o777, 0o640);
}
