//! Pictures ready to draw, which the caches and the GPU share.

use std::sync::Arc;

use tiny_skia::Pixmap;
#[cfg(feature = "gpu")]
use vello::peniko::{Blob, ImageAlphaType, ImageData, ImageFormat};

/// A picture scaled and filtered for its box. A clone shares its pixels,
/// which never change.
#[derive(Clone)]
pub(crate) struct Ready {
  // `Arc`, since the decode worker makes pictures on its own thread.
  pixels: Arc<Pixels>,
  /// The same pixels as vello takes them, with an id no other picture
  /// gets, so an upload is never taken for another picture's.
  #[cfg(feature = "gpu")]
  blob: Blob<u8>,
}

struct Pixels(Pixmap);

impl AsRef<[u8]> for Pixels {
  fn as_ref(&self) -> &[u8] {
    self.0.data()
  }
}

impl From<Pixmap> for Ready {
  fn from(pixmap: Pixmap) -> Ready {
    let pixels = Arc::new(Pixels(pixmap));
    Ready {
      #[cfg(feature = "gpu")]
      blob: Blob::new(Arc::clone(&pixels) as _),
      pixels,
    }
  }
}

impl std::ops::Deref for Ready {
  type Target = Pixmap;

  fn deref(&self) -> &Pixmap {
    &self.pixels.0
  }
}

#[cfg(feature = "gpu")]
impl Ready {
  /// Names these pixels among every picture's.
  pub(crate) fn id(&self) -> u64 {
    self.blob.id()
  }

  /// The picture as vello draws it, without copying a pixel.
  pub(crate) fn image(&self) -> ImageData {
    ImageData {
      data: self.blob.clone(),
      format: ImageFormat::Rgba8,
      alpha_type: ImageAlphaType::AlphaPremultiplied,
      width: self.width(),
      height: self.height(),
    }
  }
}
