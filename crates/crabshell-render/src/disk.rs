//! Filtered pictures kept on disk between starts, in
//! `<cache home>/crabshell/images`, so a filtered wallpaper is decoded and
//! filtered once rather than at every start. Each file holds the key it
//! was made for and the premultiplied pixels, read back exactly.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crabshell_ui::{Fit, ImageFilters};
use tiny_skia::{IntSize, Pixmap};

use crate::images::Encoded;
use crate::thumbnails::{hex, md5};

/// The most bytes the kept pictures take together; past it, the ones
/// used longest ago go.
pub(crate) const MAX_DISK_BYTES: u64 = 256 * 1024 * 1024;

/// The fewest pixels a picture kept has: smaller ones are quick to make.
const MIN_PIXELS: u64 = 256 * 256;

/// How old a half-written picture is before it counts as left behind by a
/// shell that ended while writing it.
const STALE_PART: Duration = Duration::from_secs(60 * 60);

/// What a kept picture's file starts with, before its key.
pub(crate) const MAGIC: &[u8] = b"crabshell picture 1\n";

/// `source` made as [`crate::thumbnails::filtered`] makes it, read from the pictures kept
/// under `home` when one was made for the same file or bytes, size and
/// filters, or made and kept there. Without a `home`, or for a small
/// picture or one with no filter, it is made each time.
pub(crate) fn kept_or_filtered(
  home: Option<&Path>,
  source: &Encoded,
  size: (u32, u32),
  fit: Fit,
  filters: &ImageFilters,
  scale: f32,
) -> Result<Pixmap, String> {
  let make = || crate::thumbnails::filtered(home, source, size, fit, filters, scale);
  let Some((path, key)) = home.and_then(|home| entry(home, source, size, fit, filters, scale))
  else {
    return make();
  };
  if let Some(pixmap) = read(&path, &key, size) {
    return Ok(pixmap);
  }
  let pixmap = make()?;
  if let Err(error) = write(&path, &key, &pixmap) {
    tracing::debug!(path = %path.display(), %error, "couldn't keep a filtered picture");
  }
  Ok(pixmap)
}

/// Where the picture of `source` at `size` through `filters` is kept,
/// and the key it is kept under: the file's path, modification time and
/// length, or the MD5 and length of bytes compiled into the config, the
/// size, fit, filters and scale, and this version.
fn entry(
  home: &Path,
  source: &Encoded,
  size: (u32, u32),
  fit: Fit,
  filters: &ImageFilters,
  scale: f32,
) -> Option<(PathBuf, String)> {
  let mut unfiltered = ImageFilters::default();
  unfiltered.decode_size = filters.decode_size;
  unfiltered.thumbnail = filters.thumbnail;
  if *filters == unfiltered || u64::from(size.0) * u64::from(size.1) < MIN_PIXELS {
    return None;
  }
  // Hashed only for a picture that is kept: an absolute path never reads
  // as a hash does.
  let (name, modified, length) = match source {
    Encoded::File(file) => {
      let metadata = fs::metadata(file).ok()?;
      let modified = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
      (
        file.display().to_string(),
        modified.as_nanos(),
        metadata.len(),
      )
    }
    Encoded::Bytes(data) => (format!("md5:{}", hex(&md5(data.0))), 0, data.0.len() as u64),
  };
  let key = format!(
    "{}\n{name}\n{modified}\n{length}\n{}x{}\n{fit:?}\n{filters:?}\n{}\n",
    env!("CARGO_PKG_VERSION"),
    size.0,
    size.1,
    scale.to_bits(),
  );
  let mut hasher = DefaultHasher::new();
  key.hash(&mut hasher);
  let name = format!("{:016x}", hasher.finish());
  Some((home.join("crabshell").join("images").join(name), key))
}

/// The picture kept at `path` for `key`, `size` pixels, marked used now.
/// A file of another key, cut short or longer is nothing.
fn read(path: &Path, key: &str, (width, height): (u32, u32)) -> Option<Pixmap> {
  let mut file = File::open(path).ok()?;
  let metadata = file.metadata().ok()?;
  let mut header = vec![0; MAGIC.len() + key.len()];
  let bytes = width as usize * height as usize * 4;
  if !metadata.is_file() || metadata.len() != (header.len() + bytes) as u64 {
    return None;
  }
  file.read_exact(&mut header).ok()?;
  if header[..MAGIC.len()] != *MAGIC || header[MAGIC.len()..] != *key.as_bytes() {
    return None;
  }
  let mut pixels = vec![0; bytes];
  file.read_exact(&mut pixels).ok()?;
  // Used now, so it is the last to go.
  let _ = file.set_modified(SystemTime::now());
  Pixmap::from_vec(pixels, IntSize::from_wh(width, height)?)
}

/// Keeps `pixmap` at `path` for `key`, written whole before it takes the
/// name, then lets go of the oldest pictures past [`MAX_DISK_BYTES`].
fn write(path: &Path, key: &str, pixmap: &Pixmap) -> std::io::Result<()> {
  let dir = path.parent().unwrap_or(path);
  DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
  let part = path.with_extension(format!("{}.part", std::process::id()));
  let mut file = OpenOptions::new()
    .write(true)
    .create(true)
    .truncate(true)
    .mode(0o600)
    .open(&part)?;
  let written = file
    .write_all(MAGIC)
    .and_then(|()| file.write_all(key.as_bytes()))
    .and_then(|()| file.write_all(pixmap.data()))
    .and_then(|()| fs::rename(&part, path));
  if written.is_err() {
    let _ = fs::remove_file(&part);
  }
  written?;
  evict(dir, path, MAX_DISK_BYTES);
  Ok(())
}

/// Removes the pictures in `dir` used longest ago, never `keep`, until
/// they take at most `limit` bytes, and the half-written ones left behind.
pub(crate) fn evict(dir: &Path, keep: &Path, limit: u64) {
  let Ok(entries) = fs::read_dir(dir) else {
    return;
  };
  let mut kept: Vec<(SystemTime, u64, PathBuf)> = entries
    .filter_map(|entry| {
      let entry = entry.ok()?;
      let metadata = entry.metadata().ok()?;
      let path = entry.path();
      if path
        .extension()
        .is_some_and(|extension| extension == "part")
      {
        let age = metadata.modified().ok()?.elapsed().ok()?;
        if age > STALE_PART {
          let _ = fs::remove_file(&path);
        }
        return None;
      }
      (metadata.is_file() && path.extension().is_none()).then(|| {
        let used = metadata.modified().unwrap_or(UNIX_EPOCH);
        (used, metadata.len(), path)
      })
    })
    .collect();
  let mut total: u64 = kept.iter().map(|(_, bytes, _)| bytes).sum();
  kept.sort();
  for (_, bytes, path) in kept {
    if total <= limit {
      break;
    }
    if path != keep && fs::remove_file(&path).is_ok() {
      total -= bytes;
    }
  }
}
