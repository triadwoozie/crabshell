//! Pictures read through the freedesktop thumbnail cache, as the
//! Thumbnail Managing Standard lays it out: a PNG per file in
//! `<cache home>/thumbnails/<size>`, named by the MD5 of the file's URI,
//! that file managers share. A thumbnail missing or older than its file
//! is made and kept there.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{Cursor, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;
use std::time::UNIX_EPOCH;

use crabshell_ui::{Fit, ImageFilters};
use tiny_skia::Pixmap;

use crate::icons::read_capped;
use crate::images::{self, Encoded, Format, Picture, decode, decode_png, finish, halvings};

/// The standard's sizes: each directory and the longest side its
/// thumbnails have.
const TIERS: [(&str, u32); 4] = [
  ("normal", 128),
  ("large", 256),
  ("x-large", 512),
  ("xx-large", 1024),
];

/// The largest thumbnail file read: a 1024-pixel RGBA PNG stored raw.
const MAX_THUMBNAIL_BYTES: u64 = 5 * 1024 * 1024;

/// `source` made as [`images::filtered`] makes it, from its thumbnail
/// under `home` when `filters.thumbnail` asks for one and a size of the
/// standard's holds it; otherwise from the file.
pub(crate) fn filtered(
  home: Option<&Path>,
  source: &Encoded,
  size: (u32, u32),
  fit: Fit,
  filters: &ImageFilters,
  scale: f32,
) -> Result<Pixmap, String> {
  if let (Some(home), Some(want), Encoded::File(file)) = (home, filters.thumbnail, source)
    && size.0 > 0
    && size.1 > 0
    && let Some(picture) = thumbnail(home, file, want, scale)
  {
    return finish(&picture?, size, fit, filters, scale);
  }
  images::filtered(source, size, fit, filters, scale)
}

/// The thumbnail of `file` for a `want` logical pixel box at `scale`, at
/// the smallest of the standard's sizes that holds its longer side: the
/// one kept under `home` if it is as new as the file, else made from the
/// file and kept. `None` when no size holds it or the file is a GIF or an
/// SVG, which are read as they are.
fn thumbnail(
  home: &Path,
  file: &Path,
  want: (u32, u32),
  scale: f32,
) -> Option<Result<Picture, String>> {
  let format = Encoded::File(file.to_owned()).format().ok()?;
  if !matches!(format, Format::Png | Format::Jpeg | Format::Webp) {
    return None;
  }
  // `as` saturates, and NaN is 0.
  let side = (want.0.max(want.1) as f32 * scale).round() as u32;
  let (tier, most) = TIERS.into_iter().find(|&(_, most)| most >= side)?;
  let metadata = fs::metadata(file).ok()?;
  let modified = metadata
    .modified()
    .ok()?
    .duration_since(UNIX_EPOCH)
    .ok()?
    .as_secs();
  let uri = uri(&std::path::absolute(file).ok()?);
  let stamp = Stamp {
    uri: &uri,
    modified,
    length: metadata.len(),
  };
  let path = home
    .join("thumbnails")
    .join(tier)
    .join(format!("{}.png", hex(&md5(uri.as_bytes()))));
  if let Some(pixmap) = read(&path, &stamp, most) {
    return Some(Ok(Picture::Pixels(pixmap)));
  }
  Some(make(file, most).map(|pixmap| {
    if let Err(error) = write(&path, &stamp, &pixmap) {
      tracing::debug!(path = %path.display(), %error, "couldn't keep a thumbnail");
    }
    Picture::Pixels(pixmap)
  }))
}

/// What a thumbnail says of the file it was made from.
struct Stamp<'a> {
  uri: &'a str,
  /// Seconds since the epoch.
  modified: u64,
  length: u64,
}

/// `file` decoded and shrunk to at most `most` pixels a side, keeping
/// its shape; a smaller picture keeps its size.
fn make(file: &Path, most: u32) -> Result<Pixmap, String> {
  let target = (most, most);
  let picture = decode(&Encoded::File(file.to_owned()), |width, height| {
    halvings((width, height), target, Fit::Contain)
  })?;
  let Picture::Pixels(pixmap) = picture else {
    return Err(String::from("an SVG has no thumbnail"));
  };
  let (width, height) = (pixmap.width() as f32, pixmap.height() as f32);
  let factor = (most as f32 / width.max(height)).min(1.0);
  if factor == 1.0 {
    return Ok(pixmap);
  }
  // `as` saturates, and each side is at least a pixel.
  let side = |length: f32| ((length * factor).round() as u32).max(1);
  images::scale(pixmap.as_ref(), side(width), side(height), Fit::Fill)
}

/// The thumbnail at `path` if it was made from the file `stamp` says, as
/// it is now, and is at most `most` pixels a side. Thumbnails come from
/// other programs, so one that is bad, too large or stale is nothing.
fn read(path: &Path, stamp: &Stamp<'_>, most: u32) -> Option<Pixmap> {
  let data = read_capped(path, MAX_THUMBNAIL_BYTES).ok()?;
  let decoder = png::Decoder::new(Cursor::new(&data[..]));
  let reader = decoder.read_info().ok()?;
  let text = |key: &str| {
    reader
      .info()
      .uncompressed_latin1_text
      .iter()
      .find(|chunk| chunk.keyword == key)
      .map(|chunk| chunk.text.as_str())
  };
  let fresh = text("Thumb::URI") == Some(stamp.uri)
    && text("Thumb::MTime").and_then(|time| time.parse().ok()) == Some(stamp.modified)
    && text("Thumb::Size").is_none_or(|size| size.parse().ok() == Some(stamp.length));
  if !fresh {
    return None;
  }
  decode_png(&data, most, |_, _| 0).ok()
}

/// Keeps `pixmap` at `path` as the standard asks: a PNG with the file's
/// URI, modification time and length, readable only by its owner, in a
/// directory only its owner opens, written whole before it takes the
/// name.
fn write(path: &Path, stamp: &Stamp<'_>, pixmap: &Pixmap) -> Result<(), String> {
  let dir = path.parent().unwrap_or(path);
  DirBuilder::new()
    .recursive(true)
    .mode(0o700)
    .create(dir)
    .map_err(|error| error.to_string())?;
  let part = path.with_extension(format!("{}.part", std::process::id()));
  let written = encode(&part, stamp, pixmap)
    .and_then(|()| fs::rename(&part, path).map_err(|error| error.to_string()));
  if written.is_err() {
    let _ = fs::remove_file(&part);
  }
  written
}

/// Writes `pixmap` to `path` as an RGBA PNG with `stamp`'s text.
fn encode(path: &Path, stamp: &Stamp<'_>, pixmap: &Pixmap) -> Result<(), String> {
  let mut data = Vec::new();
  let mut encoder = png::Encoder::new(&mut data, pixmap.width(), pixmap.height());
  encoder.set_color(png::ColorType::Rgba);
  encoder.set_depth(png::BitDepth::Eight);
  for (key, value) in [
    ("Thumb::URI", stamp.uri.to_owned()),
    ("Thumb::MTime", stamp.modified.to_string()),
    ("Thumb::Size", stamp.length.to_string()),
    ("Software", String::from("Crabshell")),
  ] {
    encoder
      .add_text_chunk(key.to_owned(), value)
      .map_err(|error| error.to_string())?;
  }
  let pixels: Vec<u8> = pixmap
    .pixels()
    .iter()
    .flat_map(|pixel| {
      let color = pixel.demultiply();
      [color.red(), color.green(), color.blue(), color.alpha()]
    })
    .collect();
  let mut writer = encoder.write_header().map_err(|error| error.to_string())?;
  writer
    .write_image_data(&pixels)
    .and_then(|()| writer.finish())
    .map_err(|error| error.to_string())?;
  OpenOptions::new()
    .write(true)
    .create(true)
    .truncate(true)
    .mode(0o600)
    .open(path)
    .and_then(|mut file| file.write_all(&data))
    .map_err(|error| error.to_string())
}

/// The `file://` URI of the absolute path `path`, escaped as GLib's
/// `g_filename_to_uri` escapes it, so its MD5 names the same thumbnail
/// file managers use.
pub(crate) fn uri(path: &Path) -> String {
  let mut uri = String::from("file://");
  for &byte in path.as_os_str().as_bytes() {
    // What GLib leaves as it is in a path; everything else is escaped.
    if byte.is_ascii_alphanumeric() || b"!$&'()*+,-./:=@_~".contains(&byte) {
      uri.push(char::from(byte));
    } else {
      uri.push_str(&format!("%{byte:02X}"));
    }
  }
  uri
}

/// `bytes` as lowercase hex digits.
pub(crate) fn hex(bytes: &[u8]) -> String {
  bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The MD5 digest of `data`, as RFC 1321 defines it: the standard names
/// thumbnails by it, and none of the crates Crabshell uses has it.
pub(crate) fn md5(data: &[u8]) -> [u8; 16] {
  const SHIFTS: [u32; 16] = [7, 12, 17, 22, 5, 9, 14, 20, 4, 11, 16, 23, 6, 10, 15, 21];
  // The integer part of 2^32 × |sin(i + 1)|.
  let constants: [u32; 64] =
    std::array::from_fn(|i| ((i as f64 + 1.0).sin().abs() * 4_294_967_296.0) as u32);
  let mut state: [u32; 4] = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];
  let mut message = data.to_vec();
  message.push(0x80);
  while message.len() % 64 != 56 {
    message.push(0);
  }
  message.extend_from_slice(&((data.len() as u64).wrapping_mul(8)).to_le_bytes());
  for block in message.as_chunks::<64>().0 {
    let words: Vec<u32> = block
      .as_chunks::<4>()
      .0
      .iter()
      .map(|&word| u32::from_le_bytes(word))
      .collect();
    let [mut a, mut b, mut c, mut d] = state;
    for i in 0..64 {
      let (f, g) = match i / 16 {
        0 => ((b & c) | (!b & d), i),
        1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
        2 => (b ^ c ^ d, (3 * i + 5) % 16),
        _ => (c ^ (b | !d), (7 * i) % 16),
      };
      let sum = a
        .wrapping_add(f)
        .wrapping_add(constants[i])
        .wrapping_add(words[g]);
      (a, d, c) = (d, c, b);
      b = b.wrapping_add(sum.rotate_left(SHIFTS[(i / 16) * 4 + i % 4]));
    }
    for (word, add) in state.iter_mut().zip([a, b, c, d]) {
      *word = word.wrapping_add(add);
    }
  }
  let mut digest = [0; 16];
  for (chunk, word) in digest.as_chunks_mut::<4>().0.iter_mut().zip(state) {
    *chunk = word.to_le_bytes();
  }
  digest
}

/// Where the thumbnail of `file` at `tier`'s size is kept under `home`,
/// for tests.
#[cfg(test)]
pub(crate) fn path(home: &Path, tier: &str, file: &Path) -> std::path::PathBuf {
  let uri = uri(&std::path::absolute(file).expect("an absolute path"));
  home
    .join("thumbnails")
    .join(tier)
    .join(format!("{}.png", hex(&md5(uri.as_bytes()))))
}
