//! Rasterizing icon files, bytes and raw pixels.

use std::io::Read;
use std::path::Path;

use crabshell_ui::IconPixels;
use tiny_skia::{FilterQuality, Pixmap, PixmapPaint, PixmapRef, Transform};

use super::{MAX_PIXELS_SIDE, MAX_PNG_BYTES, MAX_PNG_SIDE, MAX_SVG_BYTES};
use crate::images::{Encoded, Format};

const NOT_AN_ICON: &str = "only .svg and .png files can be icons";

/// Rasterizes an SVG or PNG file or bytes, told apart as an image's are.
/// Icon files can come from other programs, so only regular files under a
/// size cap are read.
pub(crate) fn rasterize(source: &Encoded, side: u32) -> Result<Pixmap, String> {
  match source.format() {
    Ok(Format::Svg) => rasterize_svg(&source.read(MAX_SVG_BYTES)?, side),
    Ok(Format::Png) => fit(
      &crate::images::decode_png(&source.read(MAX_PNG_BYTES)?, MAX_PNG_SIDE, |_, _| 0)?,
      side,
    ),
    _ => Err(String::from(NOT_AN_ICON)),
  }
}

/// Whether [`rasterize`] can draw `source`, without drawing it.
pub(crate) fn check(source: &Encoded) -> Result<(), String> {
  match source.format() {
    Ok(Format::Svg) => crate::svg::svg_tree(&source.read(MAX_SVG_BYTES)?).map(drop),
    Ok(Format::Png) => {
      crate::images::decode_png(&source.read(MAX_PNG_BYTES)?, MAX_PNG_SIDE, |_, _| 0).map(drop)
    }
    _ => Err(String::from(NOT_AN_ICON)),
  }
}

/// Reads a regular file of at most `cap` bytes. A pipe or device would
/// block or never end, so it is refused before it is opened.
pub(crate) fn read_capped(path: &Path, cap: u64) -> Result<Vec<u8>, String> {
  let metadata = std::fs::metadata(path).map_err(|error| error.to_string())?;
  if !metadata.is_file() {
    return Err(String::from("not a regular file"));
  }
  if metadata.len() > cap {
    return Err(format!(
      "the file is {} bytes, more than {cap}",
      metadata.len()
    ));
  }
  let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
  read_limited(file, cap)
}

/// Reads at most `cap` bytes from `reader`, and fails if there is more. A
/// file can grow after its size was checked, and files in `/proc` report
/// no size at all.
pub(crate) fn read_limited(reader: impl Read, cap: u64) -> Result<Vec<u8>, String> {
  let mut data = Vec::new();
  reader
    .take(cap + 1)
    .read_to_end(&mut data)
    .map_err(|error| error.to_string())?;
  if data.len() as u64 > cap {
    return Err(format!("more than {cap} bytes"));
  }
  Ok(data)
}

fn rasterize_svg(data: &[u8], side: u32) -> Result<Pixmap, String> {
  let tree = crate::svg::svg_tree(data)?;
  let size = tree.size();
  let mut pixmap = empty(side)?;
  let scale = side as f32 / size.width().max(size.height());
  let transform = Transform::from_scale(scale, scale).post_translate(
    (side as f32 - size.width() * scale) / 2.0,
    (side as f32 - size.height() * scale) / 2.0,
  );
  crate::svg::render(&tree, transform, &mut pixmap);
  Ok(pixmap)
}

/// Raw tray pixels, ARGB in network byte order, as a pixmap.
pub(super) fn from_argb(pixels: &IconPixels) -> Result<Pixmap, String> {
  if pixels.width > MAX_PIXELS_SIDE || pixels.height > MAX_PIXELS_SIDE {
    return Err(format!(
      "{}x{} pixels are larger than {MAX_PIXELS_SIDE} a side",
      pixels.width, pixels.height
    ));
  }
  let expected = u64::from(pixels.width) * u64::from(pixels.height) * 4;
  if pixels.data.len() as u64 != expected {
    return Err(format!(
      "{}x{} pixels need {expected} bytes, got {}",
      pixels.width,
      pixels.height,
      pixels.data.len()
    ));
  }
  let rgba = pixels
    .data
    .as_chunks::<4>()
    .0
    .iter()
    .flat_map(|argb| [argb[1], argb[2], argb[3], argb[0]])
    .collect();
  premultiplied(rgba, pixels.width, pixels.height)
}

/// A pixmap from straight-alpha RGBA bytes.
pub(crate) fn premultiplied(mut rgba: Vec<u8>, width: u32, height: u32) -> Result<Pixmap, String> {
  for pixel in rgba.as_chunks_mut::<4>().0 {
    let alpha = u16::from(pixel[3]);
    for channel in &mut pixel[..3] {
      *channel = ((u16::from(*channel) * alpha + 127) / 255) as u8;
    }
  }
  let size = tiny_skia::IntSize::from_wh(width, height).ok_or("an icon with no pixels")?;
  Pixmap::from_vec(rgba, size).ok_or_else(|| String::from("icon pixels of the wrong length"))
}

/// Scales `image` to fit a `side` by `side` pixmap, centered. An image more
/// than twice the size is first halved, averaging each 2 by 2 block, so
/// thin details shrink to faint lines instead of vanishing or flickering.
pub(super) fn fit(image: &Pixmap, side: u32) -> Result<Pixmap, String> {
  let mut halved;
  let mut image = image;
  while image.width().max(image.height()) > side * 2 {
    halved = halve(image.as_ref(), (true, true))?;
    image = &halved;
  }
  let mut pixmap = empty(side)?;
  let scale = side as f32 / image.width().max(image.height()) as f32;
  let transform = Transform::from_scale(scale, scale).post_translate(
    (side as f32 - image.width() as f32 * scale) / 2.0,
    (side as f32 - image.height() as f32 * scale) / 2.0,
  );
  let paint = PixmapPaint {
    quality: FilterQuality::Bicubic,
    ..PixmapPaint::default()
  };
  pixmap.draw_pixmap(0, 0, image.as_ref(), &paint, transform, None);
  Ok(pixmap)
}

/// Pixel art `image` in a `side` pixel square, every cell the same whole
/// number of pixels, as many as fit, centered on whole pixels; art larger
/// than the square is shrunk to it. Sampled without blending, so edges
/// stay hard.
pub(super) fn whole_cells(image: &Pixmap, side: u32) -> Result<Pixmap, String> {
  let longest = image.width().max(image.height());
  let cell = match side / longest {
    0 => side as f32 / longest as f32,
    cells => cells as f32,
  };
  let mut pixmap = empty(side)?;
  let offset = |length: u32| ((side as f32 - length as f32 * cell) / 2.0).floor();
  let transform =
    Transform::from_scale(cell, cell).post_translate(offset(image.width()), offset(image.height()));
  let paint = PixmapPaint {
    quality: FilterQuality::Nearest,
    ..PixmapPaint::default()
  };
  pixmap.draw_pixmap(0, 0, image.as_ref(), &paint, transform, None);
  Ok(pixmap)
}

/// `image` at half its size, rounded up, along the sides `across` and `down`
/// say, each pixel the average of the 2 by 2, 2 by 1 or 1 by 2 block it
/// covers. Premultiplied pixels average correctly.
pub(crate) fn halve(image: PixmapRef<'_>, (across, down): (bool, bool)) -> Result<Pixmap, String> {
  let (width, height) = (image.width(), image.height());
  // How many pixels of the image one covers. Along a side kept, the sum
  // below counts its pixel twice, which leaves the average as it is.
  let (step_x, step_y) = (1 + u32::from(across), 1 + u32::from(down));
  let (half_width, half_height) = (width.div_ceil(step_x), height.div_ceil(step_y));
  let mut half = Pixmap::new(half_width, half_height).ok_or("an icon with no pixels")?;
  let source = image.data();
  let target = half.data_mut();
  for y in 0..half_height {
    for x in 0..half_width {
      let mut sum = [0_u32; 4];
      for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
        // At an odd edge, the last pixel stands in for the missing one.
        let sx = (x * step_x + dx * u32::from(across)).min(width - 1);
        let sy = (y * step_y + dy * u32::from(down)).min(height - 1);
        let index = (sy * width + sx) as usize * 4;
        for (total, &value) in sum.iter_mut().zip(&source[index..index + 4]) {
          *total += u32::from(value);
        }
      }
      let index = (y * half_width + x) as usize * 4;
      for (value, total) in target[index..index + 4].iter_mut().zip(sum) {
        *value = ((total + 2) / 4) as u8;
      }
    }
  }
  Ok(half)
}

fn empty(side: u32) -> Result<Pixmap, String> {
  crate::images::check(side, side)?;
  Pixmap::new(side, side).ok_or_else(|| String::from("an icon with no pixels"))
}
