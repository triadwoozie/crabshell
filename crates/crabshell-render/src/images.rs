//! Images: PNG, JPEG, GIF, WebP and SVG files or bytes, decoded under
//! size caps and scaled to the size they are drawn at. Image files come
//! from other programs and the network, so every decoder is told the caps
//! before it allocates.

use std::borrow::Cow;
use std::hash::{Hash, Hasher};
use std::io::Cursor;
use std::path::{Path, PathBuf};

use crabshell_ui::{Fit, ImageFilters};
use tiny_skia::{FilterQuality, Pixmap, PixmapPaint, PixmapRef, Transform};
#[cfg(feature = "jpeg")]
use zune_jpeg::JpegDecoder;
#[cfg(feature = "jpeg")]
use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};

use crate::icons::{halve, read_capped};
use crate::svg::{self, svg_tree};

/// The largest image file read, in bytes.
pub(crate) const MAX_BYTES: u64 = 32 * 1024 * 1024;

/// The largest SVG image read, in bytes.
const MAX_SVG_BYTES: u64 = 4 * 1024 * 1024;

/// The widest and tallest picture kept, and GIF canvas decoded, in pixels.
pub(crate) const MAX_SIDE: u32 = 8192;

/// The most pixels a picture kept, or a GIF canvas, may have: a 6K
/// picture, 96 MiB.
pub(crate) const MAX_PIXELS: u64 = 24_000_000;

/// The widest and tallest PNG, JPEG or WebP file decoded, in pixels. A
/// larger file shrinks as it decodes, down to the size it is drawn at.
pub(crate) const MAX_FILE_SIDE: u32 = 16384;

/// The most bytes a JPEG, WebP or interlaced PNG may take decoded whole,
/// before it shrinks: as much as a picture kept at the caps, so an 8K
/// JPEG fits as RGB. Other PNGs decode a row at a time.
pub(crate) const MAX_DECODED: u64 = 96 * 1024 * 1024;

/// `source` as a `width` by `height` pixmap, scaled as `fit` says,
/// through `filters` at `scale` buffer pixels a logical pixel.
pub(crate) fn filtered(
  source: &Encoded,
  (width, height): (u32, u32),
  fit: Fit,
  filters: &ImageFilters,
  scale: f32,
) -> Result<Pixmap, String> {
  check(width, height)?;
  let picture = decode(source, |w, h| halvings((w, h), (width, height), fit))?;
  finish(&picture, (width, height), fit, filters, scale)
}

/// How many times scaling a `source` sized picture to `target` as `fit`
/// says halves it first: while both sides would still shrink past half.
pub(crate) fn halvings(mut source: (u32, u32), target: (u32, u32), fit: Fit) -> u32 {
  let mut times = 0;
  loop {
    let (x, y) = factors((source.0 as f32, source.1 as f32), target, fit);
    if x >= 0.5 || y >= 0.5 || source == (1, 1) {
      return times;
    }
    source = (source.0.div_ceil(2), source.1.div_ceil(2));
    times += 1;
  }
}

/// Raw pixels as [`finish`] draws a picture, with hard edges if they are
/// `pixel_art`.
pub(crate) fn of_pixels(
  pixmap: Pixmap,
  pixel_art: bool,
  size: (u32, u32),
  fit: Fit,
  filters: &ImageFilters,
  scale: f32,
) -> Result<Pixmap, String> {
  // Placed with hard edges first, so `finish` keeps them.
  let pixmap = match pixel_art {
    true => hard_edged(pixmap.as_ref(), size, fit)?,
    false => pixmap,
  };
  finish(&Picture::Pixels(pixmap), size, fit, filters, scale)
}

/// `picture` scaled to `width` by `height` as `fit` says, through
/// `filters` at `scale`. With a decode size, in logical pixels, smaller
/// than the box, the picture is made at that size times `scale`, the box's
/// shape kept, filtered there and stretched up to the box.
pub(crate) fn finish(
  picture: &Picture,
  (width, height): (u32, u32),
  fit: Fit,
  filters: &ImageFilters,
  scale: f32,
) -> Result<Pixmap, String> {
  check(width, height)?;
  let shrink = filters.decode_size.map_or(1.0, |sides| {
    // A side of 0 doesn't limit that side; the size is logical, as the box's.
    let limit = |most: u32, side: u32| match most {
      0 => 1.0,
      _ => most as f32 * scale / side as f32,
    };
    limit(sides.0, width).min(limit(sides.1, height))
  });
  let blurred = filters.blur != 0.0 && shrink >= 1.0;
  if fit != Fit::Contain || !(blurred || crate::filters::stylizes(filters)) {
    return filled(picture, (width, height), fit, filters, (scale, shrink));
  }
  // A contained picture is blurred or stylized on its own, in whole
  // pixels, before it is centered, so its edges blur against themselves,
  // not the clear box, and its blocks and dots start at its corner.
  let (x, y) = factors(picture.size(), (width, height), fit);
  let (source_width, source_height) = picture.size();
  let inner = (
    ((source_width * x).round() as u32).clamp(1, width),
    ((source_height * y).round() as u32).clamp(1, height),
  );
  let inside = filled(picture, inner, Fit::Fill, filters, (scale, shrink))?;
  let mut pixmap = Pixmap::new(width, height).ok_or("an image with no pixels")?;
  pixmap.draw_pixmap(
    ((width - inner.0) / 2) as i32,
    ((height - inner.1) / 2) as i32,
    inside.as_ref(),
    &PixmapPaint::default(),
    Transform::identity(),
    None,
  );
  Ok(pixmap)
}

/// [`finish`] for a picture filtered over its whole box, made at `shrink`
/// times the box's size when that is less than 1.
fn filled(
  picture: &Picture,
  (width, height): (u32, u32),
  fit: Fit,
  filters: &ImageFilters,
  (scale, shrink): (f32, f32),
) -> Result<Pixmap, String> {
  if shrink >= 1.0 {
    let mut pixmap = draw(picture, width, height, fit)?;
    crate::filters::apply(&mut pixmap, filters, scale);
    return Ok(pixmap);
  }
  // `as` saturates, and each side is at least a pixel.
  let small = (
    ((width as f32 * shrink).round() as u32).max(1),
    ((height as f32 * shrink).round() as u32).max(1),
  );
  // The stylizing filters run at the box's size, so they stay crisp.
  let mut plain = *filters;
  plain.decode_size = None;
  plain.pixelate = 0.0;
  plain.halftone = 0.0;
  plain.min_dot = 0.0;
  plain.dither = 0;
  let made = finish(picture, small, fit, &plain, scale * shrink)?;
  let mut pixmap = Pixmap::new(width, height).ok_or("an image with no pixels")?;
  let paint = PixmapPaint {
    quality: FilterQuality::Bilinear,
    ..PixmapPaint::default()
  };
  let stretch = Transform::from_scale(
    width as f32 / small.0 as f32,
    height as f32 / small.1 as f32,
  );
  pixmap.draw_pixmap(0, 0, made.as_ref(), &paint, stretch, None);
  crate::filters::stylize(&mut pixmap, filters, scale);
  Ok(pixmap)
}

/// `picture` as a `width` by `height` pixmap, scaled as `fit` says.
fn draw(picture: &Picture, width: u32, height: u32, fit: Fit) -> Result<Pixmap, String> {
  match picture {
    Picture::Svg(tree) => svg(tree, width, height, fit),
    Picture::Pixels(image) => scale(image.as_ref(), width, height, fit),
  }
}

/// A decoded image file: pixels, or an SVG to draw at any size.
pub(crate) enum Picture {
  Pixels(Pixmap),
  Svg(Box<svg::Tree>),
}

impl Picture {
  /// Its width and height, in pixels or the SVG's own units.
  fn size(&self) -> (f32, f32) {
    match self {
      Picture::Pixels(pixmap) => (pixmap.width() as f32, pixmap.height() as f32),
      Picture::Svg(tree) => (tree.size().width(), tree.size().height()),
    }
  }
}

/// The lowercased file extension of `path`, following symlinks when `path`
/// itself has none (such as `/etc/greetd/wallpaper` pointing to a `.png`).
pub(crate) fn extension(path: &Path) -> Option<String> {
  let ext = |p: &Path| {
    p.extension()
      .and_then(|extension| extension.to_str())
      .map(str::to_ascii_lowercase)
  };
  ext(path).or_else(|| std::fs::canonicalize(path).ok().and_then(|p| ext(&p)))
}

/// Where an image's encoded bytes are: a file, or bytes compiled into the
/// config.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Encoded {
  File(PathBuf),
  Bytes(Static),
}

/// Bytes compiled into the config, compared and hashed by address and
/// length, so a cache key never reads them.
#[derive(Clone, Copy)]
pub(crate) struct Static(pub(crate) &'static [u8]);

impl PartialEq for Static {
  fn eq(&self, other: &Static) -> bool {
    std::ptr::eq(self.0, other.0)
  }
}

impl Eq for Static {}

impl Hash for Static {
  fn hash<H: Hasher>(&self, state: &mut H) {
    (self.0.as_ptr() as usize, self.0.len()).hash(state);
  }
}

impl std::fmt::Debug for Static {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "{} bytes", self.0.len())
  }
}

impl std::fmt::Display for Encoded {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Encoded::File(path) => path.display().fmt(f),
      Encoded::Bytes(data) => write!(f, "{} bytes", data.0.len()),
    }
  }
}

/// The formats an image can be in.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Format {
  Svg,
  Png,
  Jpeg,
  Gif,
  Webp,
}

impl Format {
  /// The usual file extension for it.
  fn extension(self) -> &'static str {
    match self {
      Format::Svg => "svg",
      Format::Png => "png",
      Format::Jpeg => "jpg",
      Format::Gif => "gif",
      Format::Webp => "webp",
    }
  }
}

/// The usual extension for the image file at `path`, such as `png`, its
/// format told as an `Image`'s is, or `None` if no decoder reads it.
pub fn image_extension(path: &Path) -> Option<&'static str> {
  Encoded::File(path.to_owned())
    .format()
    .ok()
    .map(Format::extension)
}

/// The usual extension for encoded image `bytes`, such as `png`, its
/// format told by its first bytes as an `Image`'s is, or `None` if no
/// decoder reads it.
pub fn image_bytes_extension(bytes: &[u8]) -> Option<&'static str> {
  sniff(bytes).map(Format::extension)
}

impl Encoded {
  /// The format, from the first bytes, or for a file whose first bytes
  /// don't tell, from its extension. A file's bytes beat its name: an
  /// AccountsService face has no extension, and a download may be misnamed.
  pub(crate) fn format(&self) -> Result<Format, String> {
    match self {
      Encoded::File(path) => sniff(&head(path))
        .or_else(|| match extension(path).as_deref() {
          Some("svg") => Some(Format::Svg),
          Some("png") => Some(Format::Png),
          Some("jpg" | "jpeg") => Some(Format::Jpeg),
          Some("gif") => Some(Format::Gif),
          Some("webp") => Some(Format::Webp),
          _ => None,
        })
        .ok_or_else(|| {
          String::from(
            "images must be PNG, JPEG, GIF, WebP or SVG, or .png, .jpg, .gif, .webp or .svg files",
          )
        }),
      Encoded::Bytes(data) => {
        sniff(data.0).ok_or_else(|| String::from("image bytes must be PNG, JPEG, GIF, WebP or SVG"))
      }
    }
  }

  /// The bytes, refused past `cap`: a file must be a regular one.
  pub(crate) fn read(&self, cap: u64) -> Result<Cow<'static, [u8]>, String> {
    match self {
      Encoded::File(path) => read_capped(path, cap).map(Cow::Owned),
      Encoded::Bytes(data) if data.0.len() as u64 > cap => Err(format!(
        "the image is {} bytes, more than {cap}",
        data.0.len()
      )),
      Encoded::Bytes(data) => Ok(Cow::Borrowed(data.0)),
    }
  }
}

/// The bytes [`sniff`] reads at most.
const HEAD: u64 = 512;

/// The first [`HEAD`] bytes of a regular file, or none: a pipe would
/// block, so it is refused before it is opened, as `read_capped` does.
fn head(path: &Path) -> Vec<u8> {
  let mut head = Vec::new();
  if std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file())
    && let Ok(file) = std::fs::File::open(path)
  {
    // A short or failed read leaves the extension to decide.
    let _ = std::io::Read::read_to_end(&mut std::io::Read::take(file, HEAD), &mut head);
  }
  head
}

/// The format `data`'s first bytes show, if any. SVG is text that starts
/// with `<` after any byte order mark and whitespace.
pub(crate) fn sniff(data: &[u8]) -> Option<Format> {
  let text = data.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(data);
  match data {
    [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => Some(Format::Png),
    [0xff, 0xd8, 0xff, ..] => Some(Format::Jpeg),
    [b'G', b'I', b'F', b'8', ..] => Some(Format::Gif),
    _ if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") => Some(Format::Webp),
    _ if text.trim_ascii_start().starts_with(b"<") => Some(Format::Svg),
    _ => None,
  }
}

/// Reads and decodes `source` under the caps. A PNG, JPEG or WebP is
/// halved as many times as `halvings` says for its width and height as it
/// decodes, as [`halve`](crate::icons::halve) would halve it whole.
pub(crate) fn decode(
  source: &Encoded,
  halvings: impl Fn(u32, u32) -> u32,
) -> Result<Picture, String> {
  let format = source.format()?;
  let cap = match format {
    Format::Svg => MAX_SVG_BYTES,
    _ => MAX_BYTES,
  };
  decode_as(format, &source.read(cap)?, halvings)
}

/// [`decode`] for bytes already read.
pub(crate) fn decode_as(
  format: Format,
  data: &[u8],
  halvings: impl Fn(u32, u32) -> u32,
) -> Result<Picture, String> {
  let image = match format {
    Format::Svg => return Ok(Picture::Svg(Box::new(svg_tree(data)?))),
    Format::Png => decode_png(data, MAX_FILE_SIDE, halvings)?,
    Format::Jpeg => jpeg(data, halvings)?,
    Format::Gif => gif(data)?,
    Format::Webp => webp(data, halvings)?,
  };
  Ok(Picture::Pixels(image))
}

/// Refuses a `width` by `height` `what` past `side` pixels a side.
fn within(width: u32, height: u32, side: u32, what: &str) -> Result<(), String> {
  if width > side || height > side {
    return Err(format!(
      "a {width}x{height} {what} is larger than {side} pixels a side"
    ));
  }
  Ok(())
}

/// Refuses a `width` by `height` `what` of `channels` bytes a pixel whose
/// whole decoded picture is past [`MAX_DECODED`].
fn whole(width: u32, height: u32, channels: u64, what: &str) -> Result<(), String> {
  let bytes = u64::from(width) * u64::from(height) * channels;
  if bytes > MAX_DECODED {
    return Err(format!(
      "a {width}x{height} {what} takes {bytes} bytes to decode, more than {MAX_DECODED}"
    ));
  }
  Ok(())
}

/// Halves rows as they come, as [`halve`](crate::icons::halve) halves a
/// whole picture, holding one row a halving, so a large picture is never
/// held whole.
struct Shrink {
  /// Each halving's width and the row waiting for the one below it.
  levels: Vec<(u32, Option<Vec<u8>>)>,
  pixels: Vec<u8>,
  size: (u32, u32),
}

impl Shrink {
  /// Shrinks a `size` picture `halvings` times, refusing a result past
  /// the caps.
  fn new(mut size: (u32, u32), halvings: u32) -> Result<Shrink, String> {
    let mut levels = Vec::new();
    // Halving a single pixel leaves it as it is.
    for _ in 0..halvings {
      if size.0 <= 1 && size.1 <= 1 {
        break;
      }
      levels.push((size.0, None));
      size = (size.0.div_ceil(2), size.1.div_ceil(2));
    }
    check(size.0, size.1)?;
    let pixels = Vec::with_capacity(size.0 as usize * size.1 as usize * 4);
    Ok(Shrink {
      levels,
      pixels,
      size,
    })
  }

  /// Takes the next row, premultiplied RGBA.
  fn push(&mut self, row: Vec<u8>) {
    self.push_at(0, row);
  }

  fn push_at(&mut self, level: usize, row: Vec<u8>) {
    let Some((width, waiting)) = self.levels.get_mut(level) else {
      self.pixels.extend_from_slice(&row);
      return;
    };
    match waiting.take() {
      None => *waiting = Some(row),
      Some(above) => {
        let half = halve_rows(&above, &row, *width);
        self.push_at(level + 1, half);
      }
    }
  }

  /// The picture: a row left without a pair is halved with itself, as
  /// at an odd bottom edge.
  fn finish(mut self) -> Result<Pixmap, String> {
    for level in 0..self.levels.len() {
      let (width, waiting) = &mut self.levels[level];
      if let Some(row) = waiting.take() {
        let half = halve_rows(&row, &row, *width);
        self.push_at(level + 1, half);
      }
    }
    let size =
      tiny_skia::IntSize::from_wh(self.size.0, self.size.1).ok_or("an image with no pixels")?;
    Pixmap::from_vec(self.pixels, size).ok_or_else(|| String::from("an image cut short"))
  }
}

/// Two rows `width` pixels wide as one half as wide, rounded up, each
/// pixel the average of the 2 by 2 block it covers; past an odd right
/// edge, the last pixel stands in for the missing one.
fn halve_rows(above: &[u8], below: &[u8], width: u32) -> Vec<u8> {
  let width = width as usize;
  let mut half = Vec::with_capacity(width.div_ceil(2) * 4);
  for x in 0..width.div_ceil(2) {
    let (left, right) = (x * 2 * 4, (x * 2 + 1).min(width - 1) * 4);
    for channel in 0..4 {
      let sum = u32::from(above[left + channel])
        + u32::from(above[right + channel])
        + u32::from(below[left + channel])
        + u32::from(below[right + channel]);
      half.push(((sum + 2) / 4) as u8);
    }
  }
  half
}

/// `width` pixels of `row`, `channels` samples each (gray, gray and
/// alpha, RGB or RGBA), as premultiplied RGBA.
fn rgba_row(row: &[u8], channels: usize, width: u32) -> Vec<u8> {
  let mut rgba = Vec::with_capacity(width as usize * 4);
  for pixel in row.chunks_exact(channels).take(width as usize) {
    let alpha = if channels.is_multiple_of(2) {
      pixel[channels - 1]
    } else {
      255
    };
    let color = if channels >= 3 {
      [pixel[0], pixel[1], pixel[2]]
    } else {
      [pixel[0]; 3]
    };
    let alpha16 = u16::from(alpha);
    for channel in color {
      rgba.push(((u16::from(channel) * alpha16 + 127) / 255) as u8);
    }
    rgba.push(alpha);
  }
  rgba
}

/// Decodes a PNG of at most `max_side` pixels a side, halved as many
/// times as `halvings` says for its size. Rows are read and halved one at
/// a time; an interlaced PNG, whose rows come in passes, is decoded whole
/// first, within [`MAX_DECODED`].
pub(crate) fn decode_png(
  data: &[u8],
  max_side: u32,
  halvings: impl Fn(u32, u32) -> u32,
) -> Result<Pixmap, String> {
  // Every row is checked against these too, so a lying header can't make
  // the decoder allocate more.
  let side = u64::from(max_side);
  let limits = png::Limits {
    bytes: (side * side * 8).min(MAX_DECODED) as usize,
  };
  let mut decoder = png::Decoder::new_with_limits(Cursor::new(data), limits);
  decoder.set_transformations(png::Transformations::normalize_to_color8());
  let mut reader = decoder.read_info().map_err(|error| error.to_string())?;
  let (width, height) = (reader.info().width, reader.info().height);
  within(width, height, max_side, "PNG")?;
  let channels = reader.output_color_type().0.samples();
  if reader.info().interlaced {
    whole(width, height, channels as u64, "interlaced PNG")?;
  }
  let mut shrink = Shrink::new((width, height), halvings(width, height))?;
  if reader.info().interlaced {
    let size = reader
      .output_buffer_size()
      .ok_or("the PNG is too large to decode")?;
    let mut buffer = vec![0; size];
    let info = reader
      .next_frame(&mut buffer)
      .map_err(|error| error.to_string())?;
    for row in buffer.chunks_exact(info.line_size).take(height as usize) {
      shrink.push(rgba_row(row, channels, width));
    }
  } else {
    while let Some(row) = reader.next_row().map_err(|error| error.to_string())? {
      shrink.push(rgba_row(row.data(), channels, width));
    }
  }
  shrink.finish()
}

/// Refuses a `width` by `height` image past the caps.
pub(crate) fn check(width: u32, height: u32) -> Result<(), String> {
  if width == 0 || height == 0 {
    return Err(String::from("an image with no pixels"));
  }
  if width > MAX_SIDE || height > MAX_SIDE || u64::from(width) * u64::from(height) > MAX_PIXELS {
    return Err(format!(
      "a {width}x{height} image is larger than {MAX_SIDE} pixels a side or {MAX_PIXELS} pixels"
    ));
  }
  Ok(())
}

/// Why a build without the Cargo feature `feature` refuses a `format`.
#[allow(dead_code, reason = "no format uses it while every feature is on")]
pub(crate) fn off<T>(format: &str, feature: &str) -> Result<T, String> {
  Err(format!(
    "this shell was built without {format} support, Crabshell's `{feature}` feature"
  ))
}

#[cfg(not(feature = "jpeg"))]
fn jpeg(_: &[u8], _: impl Fn(u32, u32) -> u32) -> Result<Pixmap, String> {
  off("JPEG", "jpeg")
}

#[cfg(feature = "jpeg")]
fn jpeg(data: &[u8], halvings: impl Fn(u32, u32) -> u32) -> Result<Pixmap, String> {
  let options = DecoderOptions::default()
    .set_max_width(MAX_FILE_SIDE as usize)
    .set_max_height(MAX_FILE_SIDE as usize)
    .jpeg_set_out_colorspace(ColorSpace::RGB);
  let mut decoder = JpegDecoder::new_with_options(ZCursor::new(data), options);
  decoder
    .decode_headers()
    .map_err(|error| error.to_string())?;
  let info = decoder.info().ok_or("a JPEG without a size")?;
  let (width, height) = (u32::from(info.width), u32::from(info.height));
  within(width, height, MAX_FILE_SIDE, "JPEG")?;
  whole(width, height, 3, "JPEG")?;
  let mut shrink = Shrink::new((width, height), halvings(width, height))?;
  let rgb = decoder.decode().map_err(|error| error.to_string())?;
  for row in rgb.chunks_exact(width as usize * 3) {
    shrink.push(rgba_row(row, 3, width));
  }
  shrink.finish()
}

#[cfg(not(feature = "gif"))]
pub(crate) fn gif(_: &[u8]) -> Result<Pixmap, String> {
  off("GIF", "gif")
}

/// The first frame of a GIF, on its whole canvas.
#[cfg(feature = "gif")]
pub(crate) fn gif(data: &[u8]) -> Result<Pixmap, String> {
  crate::animation::Gif::open(data)?
    .next_frame()?
    .map(|(pixmap, _)| pixmap)
    .ok_or_else(|| String::from("a GIF with no frames"))
}

#[cfg(not(feature = "webp"))]
fn webp(_: &[u8], _: impl Fn(u32, u32) -> u32) -> Result<Pixmap, String> {
  off("WebP", "webp")
}

/// Refuses a WebP holding a lossy frame larger than its `canvas`: image-webp
/// 0.2.5 makes room for one as its own header sizes it, up to 16383 a side,
/// before it checks it against the canvas.
#[cfg(feature = "webp")]
fn frames_within_canvas(data: &[u8], canvas: (u32, u32)) -> Result<(), String> {
  // Past `RIFF`, the file's size and `WEBP`, a list of chunks: a name, a
  // size and as many bytes, padded to an even number.
  let mut chunks = data.get(12..).unwrap_or_default();
  while let Some((header, body)) = chunks.split_first_chunk::<8>() {
    let [name @ .., a, b, c, d] = header;
    let size = u32::from_le_bytes([*a, *b, *c, *d]) as usize;
    // An animation's frame holds chunks of its own after 16 bytes.
    let next = if name == b"ANMF" {
      16
    } else {
      size.saturating_add(size % 2)
    };
    // A frame's size follows 6 bytes, 14 bits a side.
    if name == b"VP8 "
      && let Some(&[w0, w1, h0, h1]) = body.get(6..10)
    {
      let [width, height] = [[w0, w1], [h0, h1]].map(|side| u16::from_le_bytes(side) & 0x3fff);
      if u32::from(width) > canvas.0 || u32::from(height) > canvas.1 {
        return Err(format!(
          "a WebP frame of {width}x{height} is larger than its {}x{} canvas",
          canvas.0, canvas.1
        ));
      }
    }
    chunks = body.get(next..).unwrap_or_default();
  }
  Ok(())
}

/// A WebP, or the first frame of an animated one.
#[cfg(feature = "webp")]
fn webp(data: &[u8], halvings: impl Fn(u32, u32) -> u32) -> Result<Pixmap, String> {
  let mut decoder =
    image_webp::WebPDecoder::new(Cursor::new(data)).map_err(|error| error.to_string())?;
  let (width, height) = decoder.dimensions();
  within(width, height, MAX_FILE_SIDE, "WebP")?;
  let channels = if decoder.has_alpha() { 4 } else { 3 };
  whole(width, height, channels as u64, "WebP")?;
  frames_within_canvas(data, (width, height))?;
  let mut shrink = Shrink::new((width, height), halvings(width, height))?;
  decoder.set_memory_limit(MAX_DECODED as usize);
  let size = decoder
    .output_buffer_size()
    .ok_or("the WebP is too large to decode")?;
  let mut buffer = vec![0; size];
  decoder
    .read_image(&mut buffer)
    .map_err(|error| error.to_string())?;
  for row in buffer.chunks_exact(width as usize * channels) {
    shrink.push(rgba_row(row, channels, width));
  }
  shrink.finish()
}

/// Reads an embedded raster image's header dimensions without decoding pixels.
#[cfg(feature = "svg")]
pub(crate) fn raster_size(format: Format, data: &[u8]) -> Result<(u32, u32), String> {
  match format {
    Format::Png => {
      let limits = png::Limits {
        bytes: MAX_DECODED as usize,
      };
      let reader = png::Decoder::new_with_limits(Cursor::new(data), limits)
        .read_info()
        .map_err(|error| error.to_string())?;
      Ok((reader.info().width, reader.info().height))
    }
    #[cfg(feature = "jpeg")]
    Format::Jpeg => {
      let options = DecoderOptions::default()
        .set_max_width(MAX_SIDE as usize)
        .set_max_height(MAX_SIDE as usize);
      let mut decoder = JpegDecoder::new_with_options(ZCursor::new(data), options);
      decoder
        .decode_headers()
        .map_err(|error| error.to_string())?;
      let info = decoder.info().ok_or("a JPEG without a size")?;
      Ok((u32::from(info.width), u32::from(info.height)))
    }
    #[cfg(feature = "gif")]
    Format::Gif => {
      let decoder = gif::DecodeOptions::new()
        .read_info(Cursor::new(data))
        .map_err(|error| error.to_string())?;
      Ok((u32::from(decoder.width()), u32::from(decoder.height())))
    }
    #[cfg(feature = "webp")]
    Format::Webp => {
      let decoder =
        image_webp::WebPDecoder::new(Cursor::new(data)).map_err(|error| error.to_string())?;
      Ok(decoder.dimensions())
    }
    // `decode_raster` says which feature is off.
    _ => decode_raster(format, data).map(|image| (image.width(), image.height())),
  }
}

/// Decodes embedded raster `data` under the image caps, without halving.
#[cfg(feature = "svg")]
pub(crate) fn decode_raster(format: Format, data: &[u8]) -> Result<Pixmap, String> {
  match format {
    Format::Png => decode_png(data, MAX_SIDE, |_, _| 0),
    Format::Jpeg => jpeg(data, |_, _| 0),
    Format::Gif => gif(data),
    Format::Webp => webp(data, |_, _| 0),
    Format::Svg => Err(String::from("expected a raster image")),
  }
}

pub(crate) fn svg(tree: &svg::Tree, width: u32, height: u32, fit: Fit) -> Result<Pixmap, String> {
  check(width, height)?;
  let size = tree.size();
  let mut pixmap = Pixmap::new(width, height).ok_or("an image with no pixels")?;
  let transform = placement((size.width(), size.height()), (width, height), fit);
  svg::render(tree, transform, &mut pixmap);
  Ok(pixmap)
}

/// `image` scaled into a `width` by `height` pixmap as `fit` says. An
/// image more than twice the size is first halved, averaging each 2 by 2
/// block, so detail shrinks smoothly instead of flickering. A `Fill` that
/// squashes one side past half more than the other halves that one alone.
pub(crate) fn scale(
  image: PixmapRef<'_>,
  width: u32,
  height: u32,
  fit: Fit,
) -> Result<Pixmap, String> {
  check(width, height)?;
  // Every fit places a picture of the box's size as it is.
  if (image.width(), image.height()) == (width, height) {
    return Ok(image.to_owned());
  }
  let mut halved;
  let mut image = image;
  loop {
    let (x, y) = factors(
      (image.width() as f32, image.height() as f32),
      (width, height),
      fit,
    );
    let past_half = (x < 0.5, y < 0.5);
    if past_half == (false, false) {
      break;
    }
    halved = halve(image, past_half)?;
    image = halved.as_ref();
  }
  let mut pixmap = Pixmap::new(width, height).ok_or("an image with no pixels")?;
  let transform = placement(
    (image.width() as f32, image.height() as f32),
    (width, height),
    fit,
  );
  let paint = PixmapPaint {
    quality: FilterQuality::Bicubic,
    ..PixmapPaint::default()
  };
  pixmap.draw_pixmap(0, 0, image, &paint, transform, None);
  Ok(pixmap)
}

/// Pixel art `image` as a `width` by `height` pixmap, scaled as `fit`
/// says without blending, so its edges stay hard.
pub(crate) fn hard_edged(
  image: PixmapRef<'_>,
  (width, height): (u32, u32),
  fit: Fit,
) -> Result<Pixmap, String> {
  check(width, height)?;
  let mut pixmap = Pixmap::new(width, height).ok_or("an image with no pixels")?;
  let source = (image.width() as f32, image.height() as f32);
  let (x, y) = factors(source, (width, height), fit);
  // Placed on whole pixels, so no cell is cut in two.
  let transform = Transform::from_scale(x, y).post_translate(
    ((width as f32 - source.0 * x) / 2.0).floor(),
    ((height as f32 - source.1 * y) / 2.0).floor(),
  );
  let paint = PixmapPaint {
    quality: FilterQuality::Nearest,
    ..PixmapPaint::default()
  };
  pixmap.draw_pixmap(0, 0, image, &paint, transform, None);
  Ok(pixmap)
}

/// How much `fit` scales a `source` sized picture across and down to fill
/// `target`.
pub(crate) fn factors(source: (f32, f32), target: (u32, u32), fit: Fit) -> (f32, f32) {
  let across = target.0 as f32 / source.0;
  let down = target.1 as f32 / source.1;
  match fit {
    Fit::Fill => (across, down),
    Fit::Contain => (across.min(down), across.min(down)),
    Fit::Cover => (across.max(down), across.max(down)),
    _ => (across, down),
  }
}

/// Scales a `source` sized picture as `fit` says and centers it in
/// `target`; a cover's overflow is cut by the target's edges.
fn placement(source: (f32, f32), target: (u32, u32), fit: Fit) -> Transform {
  let (x, y) = factors(source, target, fit);
  Transform::from_scale(x, y).post_translate(
    (target.0 as f32 - source.0 * x) / 2.0,
    (target.1 as f32 - source.1 * y) / 2.0,
  )
}
