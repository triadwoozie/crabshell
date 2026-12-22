//! The wallpaper a greeter shows: the user's shell copies it into the
//! folder `sudo crabshell setup greeter` made, which the greeter's group
//! can read, and the greeter reads it from there.

use std::cell::Cell;
use std::fs::{self, File, OpenOptions, Permissions};
use std::io;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink};
use std::panic::Location;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use crabshell_ui::{Cx, IconSource, Prop};

/// The folder `sudo crabshell setup greeter` makes.
pub(crate) const FOLDER: &str = "/var/cache/crabshell-greeter";
/// The folder shared through: [`FOLDER`], or `CRABSHELL_GREETER_FOLDER`,
/// which `crabshell preview` and `measure` point at a folder never made.
pub(crate) fn folder() -> PathBuf {
  std::env::var_os("CRABSHELL_GREETER_FOLDER").map_or_else(|| PathBuf::from(FOLDER), PathBuf::from)
}

/// The link in it naming the picture, `wallpaper.<extension>` or
/// `wallpaper.<hash>.<extension>`.
const LINK: &str = "wallpaper";
/// The largest picture copied, the decoders' own cap.
const MAX_BYTES: u64 = 32 << 20;

/// `cx.share_wallpaper`, copying into `folder`.
pub(crate) fn share(cx: &Cx, folder: PathBuf, path: Prop<PathBuf>, at: &'static Location) {
  let path = path.shared();
  share_with(
    cx,
    folder,
    Rc::new(move || Some(IconSource::File(path()))),
    format!("cx.share_wallpaper (called at {at})"),
  );
}

/// `cx.share_wallpaper_source`, copying into `folder`.
pub(crate) fn share_source(
  cx: &Cx,
  folder: PathBuf,
  source: Prop<Option<IconSource>>,
  at: &'static Location,
) {
  share_with(
    cx,
    folder,
    source.shared(),
    format!("cx.share_wallpaper_source (called at {at})"),
  );
}

/// Shares whatever `source` produces into `folder`, one write at a time
/// and only the newest.
fn share_with(cx: &Cx, folder: PathBuf, source: Rc<dyn Fn() -> Option<IconSource>>, name: String) {
  let missing_logged = Cell::new(false);
  let newest = Arc::new(AtomicU64::new(0));
  let in_flight = Arc::new(AtomicUsize::new(0));
  cx.effect(move || {
    // The config's closure, if the source is one.
    let Some(source) = source() else {
      return;
    };
    if matches!(&source, IconSource::File(path) if path.as_os_str().is_empty()) {
      return;
    }
    if !folder.is_dir() {
      if !missing_logged.replace(true) {
        tracing::warn!(
          folder = %folder.display(),
          "the greeter's wallpaper folder is missing, so the wallpaper isn't shared; make it \
           with `sudo crabshell setup greeter`"
        );
      }
      return;
    }
    // Skip checking disk for "already there" while another write is in
    // flight, so switching back to the prior wallpaper still wins over it.
    let check_held = in_flight.load(Ordering::Acquire) == 0;
    let copy = match plan_source(&folder, &source, check_held) {
      Ok(Some(copy)) => copy,
      // Already there, as at each start.
      Ok(None) => return,
      Err(why) => {
        warn_skipped(&source, &why);
        return;
      }
    };
    let this = newest.fetch_add(1, Ordering::Relaxed) + 1;
    in_flight.fetch_add(1, Ordering::Release);
    let (folder, newest, active) = (
      folder.clone(),
      Arc::clone(&newest),
      InFlight(Arc::clone(&in_flight)),
    );
    let spawned = std::thread::Builder::new()
      .name(String::from("greeter-wallpaper"))
      .spawn(move || {
        let _active = active;
        // One copy at a time, and only the newest wallpaper's.
        static ONE: Mutex<()> = Mutex::new(());
        let _one = ONE
          .lock()
          .unwrap_or_else(std::sync::PoisonError::into_inner);
        if newest.load(Ordering::Relaxed) != this {
          return;
        }
        if let Err(error) = write(&folder, &copy) {
          match &copy.source {
            Source::File { from, .. } => tracing::warn!(
              path = %from.display(),
              %error,
              "couldn't share the wallpaper with the greeter"
            ),
            Source::Bytes(bytes) => tracing::warn!(
              bytes = bytes.len(),
              %error,
              "couldn't share the wallpaper with the greeter"
            ),
          }
        }
      });
    if let Err(error) = spawned {
      tracing::warn!(%error, "couldn't start sharing the wallpaper with the greeter");
    }
  })
  .named(name);
}

/// Decrements the in-flight worker count when the worker exits or fails
/// to spawn.
struct InFlight(Arc<AtomicUsize>);

impl Drop for InFlight {
  fn drop(&mut self) {
    self.0.fetch_sub(1, Ordering::Release);
  }
}

/// Logs why `source` wasn't shared without printing raw bytes or pixels.
fn warn_skipped(source: &IconSource, why: &str) {
  match source {
    IconSource::File(path) => {
      tracing::warn!(path = %path.display(), why, "the wallpaper isn't shared with the greeter");
    }
    IconSource::Bytes(bytes) => {
      tracing::warn!(
        bytes = bytes.len(),
        why,
        "the wallpaper isn't shared with the greeter"
      );
    }
    IconSource::Name(name) => {
      tracing::warn!(name, why, "the wallpaper isn't shared with the greeter");
    }
    IconSource::Pixels(pixels) => {
      tracing::warn!(
        width = pixels.width,
        height = pixels.height,
        why,
        "the wallpaper isn't shared with the greeter"
      );
    }
    _ => {
      tracing::warn!(why, "the wallpaper isn't shared with the greeter");
    }
  }
}

/// A copy to make: the picture and its name in the folder.
struct Planned {
  name: String,
  source: Source,
}

/// Where the picture's bytes come from.
enum Source {
  File {
    from: PathBuf,
    len: u64,
    modified: SystemTime,
  },
  Bytes(&'static [u8]),
}

/// The copy `source` needs, `None` when the folder holds it already, or
/// why it can't be shared.
fn plan_source(
  folder: &Path,
  source: &IconSource,
  check_held: bool,
) -> Result<Option<Planned>, String> {
  match source {
    IconSource::File(path) => plan_file(folder, path, check_held),
    IconSource::Bytes(bytes) => plan_bytes(folder, bytes, check_held),
    IconSource::Name(_) => Err(String::from("an icon name isn't a file or image bytes")),
    IconSource::Pixels(_) => Err(String::from("raw pixels aren't a file or image bytes")),
    _ => Err(String::from("this source isn't a file or image bytes")),
  }
}

/// The copy `path` needs, `None` when the folder holds it already, or why
/// it can't be shared.
fn plan_file(folder: &Path, path: &Path, check_held: bool) -> Result<Option<Planned>, String> {
  // A link without an extension, such as `~/.config/hypr/wallpaper`,
  // names its picture's.
  let from = fs::canonicalize(path).map_err(|error| error.to_string())?;
  let meta = fs::metadata(&from).map_err(|error| error.to_string())?;
  // Opening a FIFO would wait for a writer.
  if !meta.is_file() {
    return Err(String::from("not a regular file"));
  }
  if meta.len() > MAX_BYTES {
    return Err(String::from("over 32 MiB"));
  }
  // Its first bytes, else its extension, as an `Image` tells them.
  let extension = crabshell_render::image_extension(&from)
    .ok_or("not a PNG, JPEG, WebP, GIF or SVG file by its first bytes or extension")?;
  let modified = meta.modified().map_err(|error| error.to_string())?;
  let name = format!("wallpaper.{extension}");
  let already = check_held
    && fs::read_link(folder.join(LINK)).is_ok_and(|to| to == Path::new(&name))
    && fs::symlink_metadata(folder.join(&name)).is_ok_and(|held| {
      held.is_file() && held.len() == meta.len() && held.modified().ok() == Some(modified)
    });
  let copy = Planned {
    name,
    source: Source::File {
      from,
      len: meta.len(),
      modified,
    },
  };
  Ok((!already).then_some(copy))
}

/// The copy `bytes` needs, `None` when the folder holds it already, or
/// why it can't be shared.
fn plan_bytes(
  folder: &Path,
  bytes: &'static [u8],
  check_held: bool,
) -> Result<Option<Planned>, String> {
  if bytes.len() as u64 > MAX_BYTES {
    return Err(String::from("over 32 MiB"));
  }
  let extension = crabshell_render::image_bytes_extension(bytes)
    .ok_or("not a PNG, JPEG, WebP, GIF or SVG by its first bytes")?;
  let name = format!("wallpaper.{:016x}.{extension}", hash(bytes));
  let already = check_held
    && fs::read_link(folder.join(LINK)).is_ok_and(|to| to == Path::new(&name))
    && fs::symlink_metadata(folder.join(&name))
      .is_ok_and(|held| held.is_file() && held.len() == bytes.len() as u64);
  let copy = Planned {
    name,
    source: Source::Bytes(bytes),
  };
  Ok((!already).then_some(copy))
}

/// 64-bit FNV-1a over `bytes`: stays the same across Rust releases and
/// rebuilds, so the next start sees the picture is already in the folder.
fn hash(bytes: &[u8]) -> u64 {
  let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
  for &byte in bytes {
    hash ^= u64::from(byte);
    hash = hash.wrapping_mul(0x0100_0000_01b3);
  }
  hash
}

/// Creates a brand-new partial file with mode 0640, removing any stale entry
/// first so a symlink left at `partial` is never written through.
fn create_partial(partial: &Path) -> io::Result<File> {
  match fs::remove_file(partial) {
    Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
    _ => {}
  }
  OpenOptions::new()
    .write(true)
    .create_new(true)
    .mode(0o640)
    .open(partial)
}

/// Copies the picture into `folder`, readable by its group, through a
/// partial file renamed into place, then points the link at it and
/// removes older pictures.
fn write(folder: &Path, copy: &Planned) -> io::Result<()> {
  let pid = std::process::id();
  let partial = folder.join(format!(".{}.{pid}", copy.name));
  let mut created = false;
  let written = (|| {
    let to = match &copy.source {
      Source::File {
        from,
        len,
        modified,
      } => {
        let from = File::open(from)?;
        let mut to = create_partial(&partial)?;
        created = true;
        let copied = io::copy(&mut io::Read::take(from, MAX_BYTES + 1), &mut to)?;
        if copied != *len {
          return Err(io::Error::other("the picture changed while it was copied"));
        }
        // The folder is set-group-ID, so the file is the greeter group's;
        // set_permissions ensures 0640 even under a restrictive umask.
        to.set_permissions(Permissions::from_mode(0o640))?;
        // So the next start sees it is there already.
        to.set_modified(*modified)?;
        to
      }
      Source::Bytes(bytes) => {
        let mut to = create_partial(&partial)?;
        created = true;
        io::Write::write_all(&mut to, bytes)?;
        // The folder is set-group-ID, so the file is the greeter group's;
        // set_permissions ensures 0640 even under a restrictive umask.
        to.set_permissions(Permissions::from_mode(0o640))?;
        to
      }
    };
    to.sync_all()?;
    drop(to);
    fs::rename(&partial, folder.join(&copy.name))
  })();
  if written.is_err() {
    if created {
      let _ = fs::remove_file(&partial);
    }
    return written;
  }
  let link = folder.join(format!(".{LINK}.{pid}"));
  match fs::remove_file(&link) {
    Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
    _ => {}
  }
  symlink(&copy.name, &link)?;
  if let Err(error) = fs::rename(&link, folder.join(LINK)) {
    let _ = fs::remove_file(&link);
    return Err(error);
  }
  for entry in fs::read_dir(folder)?.flatten() {
    let name = entry.file_name();
    let old = name
      .to_str()
      .is_some_and(|name| name.starts_with("wallpaper.") && name != copy.name);
    if old {
      let _ = fs::remove_file(entry.path());
    }
  }
  Ok(())
}

/// `cx.shared_wallpaper`, from `folder`.
pub(crate) fn shared(folder: &Path) -> Option<PathBuf> {
  if !folder.is_dir() {
    tracing::warn!(
      folder = %folder.display(),
      "no shared wallpaper: the folder is missing; make it with `sudo crabshell setup greeter`"
    );
    return None;
  }
  let link = folder.join(LINK);
  let path = match fs::canonicalize(&link) {
    Ok(path) => path,
    Err(error) if error.kind() == io::ErrorKind::NotFound => {
      tracing::info!(folder = %folder.display(), "no wallpaper shared yet");
      return None;
    }
    Err(error) => {
      tracing::warn!(path = %link.display(), %error, "can't read the shared wallpaper");
      return None;
    }
  };
  // Only a picture in the folder, within the decoders' cap.
  let inside = fs::canonicalize(folder).is_ok_and(|folder| path.parent() == Some(&*folder));
  let fits = fs::metadata(&path).is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_BYTES);
  if !(inside && fits) {
    tracing::warn!(path = %path.display(), "the shared wallpaper isn't a picture of up to 32 MiB in its folder; it is skipped");
    return None;
  }
  Some(path)
}
