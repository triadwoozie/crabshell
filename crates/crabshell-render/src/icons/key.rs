//! What a cached icon or picture was made from.

use std::hash::{Hash, Hasher};
use std::rc::Rc;

use crabshell_ui::{Color, Fit, ImageFilters};

use crate::images::Encoded;

/// What an icon was rasterized from, and at what size.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Key {
  /// A name, with the logical size and whole scale it was looked up at.
  Name {
    theme: String,
    name: String,
    size: u32,
    scale: u32,
    side: u32,
    tint: Option<Color>,
  },
  /// A file or bytes, rasterized as an icon.
  File {
    path: Encoded,
    side: u32,
    tint: Option<Color>,
  },
  /// An image file or bytes, scaled to `width` by `height` pixels, as a
  /// file was when last modified: a file rewritten in place, or one that
  /// appears after a failure, is read again.
  Image {
    path: Encoded,
    modified: Option<std::time::SystemTime>,
    width: u32,
    height: u32,
    fit: Fit,
    filters: FilterKey,
  },
  /// Raw pixels drawn as an image, by their shared allocation, scaled to
  /// `size` as an image file is.
  Picture {
    data: Shared,
    pixels: (u32, u32),
    pixel_art: bool,
    size: (u32, u32),
    fit: Fit,
    filters: FilterKey,
  },
  /// An icon name drawn as an image that no theme has, failed once.
  Missing { theme: String, name: String },
  /// Raw pixels, by their shared allocation: reading the bytes on every
  /// draw would cost as much as rasterizing them.
  Pixels {
    data: Shared,
    width: u32,
    height: u32,
    pixel_art: bool,
    side: u32,
    tint: Option<Color>,
  },
}

/// An image's filters as a cache key: the tint and the bits of each
/// number, the blur's in buffer pixels, since that is what it changes,
/// and the stylizing sizes in the whole buffer pixels they draw at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct FilterKey {
  tint: Option<Color>,
  numbers: [u32; 5],
  stylized: [usize; 4],
  decode_size: Option<(u32, u32)>,
  wash: Option<Color>,
  thumbnail: Option<(u32, u32)>,
}

impl FilterKey {
  pub(super) fn new(filters: &ImageFilters, scale: f32) -> FilterKey {
    FilterKey {
      tint: filters.tint,
      numbers: [
        filters.brightness,
        filters.contrast,
        filters.saturation,
        filters.blur * scale,
        filters.min_dot * scale,
      ]
      .map(f32::to_bits),
      stylized: [
        crate::filters::pixels(filters.pixelate, scale),
        crate::filters::pixels(filters.halftone, scale),
        filters.dither as usize,
        filters.dither_mode as usize,
      ],
      decode_size: filters.decode_size,
      wash: filters.wash,
      thumbnail: filters.thumbnail,
    }
  }
}

/// Tray pixel data, compared and hashed by its address. The key holds a
/// reference, so the address can't be reused by other data while cached.
#[derive(Clone)]
pub(super) struct Shared(pub(super) Rc<[u8]>);

impl PartialEq for Shared {
  fn eq(&self, other: &Shared) -> bool {
    Rc::ptr_eq(&self.0, &other.0)
  }
}

impl Eq for Shared {}

impl Hash for Shared {
  fn hash<H: Hasher>(&self, state: &mut H) {
    (address(&self.0), self.0.len()).hash(state);
  }
}

impl std::fmt::Debug for Shared {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "{} bytes", self.0.len())
  }
}

impl Key {
  /// The raw pixels the key holds, which stay alive while it is kept.
  pub(super) fn pixels(&self) -> Option<&Rc<[u8]>> {
    match self {
      Key::Picture { data, .. } | Key::Pixels { data, .. } => Some(&data.0),
      _ => None,
    }
  }

  /// Whether both are of one file or bytes, whenever modified, or of the same
  /// raw pixels.
  pub(super) fn same_source(&self, other: &Key) -> bool {
    match (self, other) {
      (Key::Image { path, .. }, Key::Image { path: other, .. }) => path == other,
      (Key::Picture { data, .. }, Key::Picture { data: other, .. }) => data == other,
      _ => false,
    }
  }

  /// Whether both are the same image file, as last modified.
  pub(super) fn same_file(&self, other: &Key) -> bool {
    match (self, other) {
      (
        Key::Image { path, modified, .. },
        Key::Image {
          path: other_path,
          modified: other_modified,
          ..
        },
      ) => (path, modified) == (other_path, other_modified),
      _ => false,
    }
  }
}

/// Where `data` is, which tells allocations apart while they live.
pub(super) fn address(data: &Rc<[u8]>) -> usize {
  Rc::as_ptr(data) as *const u8 as usize
}
