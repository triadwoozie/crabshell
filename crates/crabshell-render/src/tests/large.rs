//! Pictures past what is kept whole: shrunk while they decode, matching
//! the halving a whole picture gets, and the ceilings past that.

use crabshell_ui::{Fit, ImageFilters};

use super::fixture;
use crate::images::{Encoded, Picture, decode, filtered, halvings};

/// `data`, leaked so it can be an [`Encoded::Bytes`].
fn bytes(data: Vec<u8>) -> Encoded {
  Encoded::Bytes(crate::images::Static(Vec::leak(data)))
}

/// A `width` by `height` PNG of `color` type, its pixels a pattern with
/// every value, so halving rounds.
fn png(width: u32, height: u32, color: png::ColorType) -> Vec<u8> {
  let mut data = Vec::new();
  let mut encoder = png::Encoder::new(&mut data, width, height);
  encoder.set_color(color);
  encoder.set_depth(png::BitDepth::Eight);
  let channels = color.samples();
  let pixels = (0..width as usize * height as usize * channels)
    .map(|index| (index * 37 % 251) as u8)
    .collect::<Vec<_>>();
  let mut writer = encoder.write_header().expect("header");
  writer.write_image_data(&pixels).expect("pixels");
  writer.finish().expect("finish");
  data
}

/// `source` decoded whole, then halved `times` as scaling halves.
fn halved_whole(source: &Encoded, times: u32) -> tiny_skia::Pixmap {
  let Ok(Picture::Pixels(mut pixmap)) = decode(source, |_, _| 0) else {
    panic!("decodes whole");
  };
  for _ in 0..times {
    pixmap = crate::icons::halve(pixmap.as_ref(), (true, true)).expect("halves");
  }
  pixmap
}

#[test]
fn a_picture_shrunk_as_it_decodes_matches_one_halved_whole() {
  // Odd sides, so halving repeats the last row and column.
  let sources = [
    png::ColorType::Rgba,
    png::ColorType::Rgb,
    png::ColorType::GrayscaleAlpha,
    png::ColorType::Grayscale,
  ]
  .map(|color| (format!("{color:?}"), bytes(png(37, 23, color))));
  // 37 by 23 too, decoded whole and then halved.
  let interlaced = (
    String::from("interlaced"),
    Encoded::File(fixture("interlaced.png")),
  );
  for (name, source) in sources.into_iter().chain([interlaced]) {
    for times in 0..4 {
      let Ok(Picture::Pixels(shrunk)) = decode(&source, |_, _| times) else {
        panic!("{name} shrinks");
      };
      let whole = halved_whole(&source, times);
      assert_eq!(
        (shrunk.width(), shrunk.height()),
        (whole.width(), whole.height())
      );
      assert!(
        shrunk.data() == whole.data(),
        "{name}, halved {times} times"
      );
    }
  }
  for name in ["stripes.jpg", "stripes.webp"] {
    let source = Encoded::File(fixture(name));
    let Ok(Picture::Pixels(shrunk)) = decode(&source, |_, _| 2) else {
      panic!("{name} shrinks");
    };
    assert!(shrunk.data() == halved_whole(&source, 2).data(), "{name}");
  }
}

#[test]
fn halvings_stop_where_scaling_would() {
  // Scaling halves while both sides would still shrink past half.
  assert_eq!(halvings((7680, 4320), (1920, 1080), Fit::Cover), 1);
  assert_eq!(halvings((7680, 4320), (1919, 1079), Fit::Cover), 2);
  assert_eq!(halvings((100, 100), (100, 100), Fit::Fill), 0);
  // A Fill that squashes one side alone doesn't halve.
  assert_eq!(halvings((4000, 100), (100, 100), Fit::Fill), 0);
  assert_eq!(halvings((4000, 4000), (100, 100), Fit::Contain), 5);
}

/// A 9000 by 1 or 5000 by 5000 picture, once refused, now shrunk as it
/// loads: contained, both sides shrink, so both halve.
fn decodes_at_the_size_drawn(name: &str) {
  let picture = filtered(
    &Encoded::File(fixture(name)),
    (20, 20),
    Fit::Contain,
    &ImageFilters::default(),
    1.0,
  )
  .unwrap_or_else(|error| panic!("{name}: {error}"));
  assert_eq!((picture.width(), picture.height()), (20, 20), "{name}");
}

// One test a picture, so they decode in parallel.
#[test]
fn a_too_wide_png_decodes_at_the_size_drawn() {
  decodes_at_the_size_drawn("too-wide.png");
}

#[test]
fn a_too_wide_jpeg_decodes_at_the_size_drawn() {
  decodes_at_the_size_drawn("too-wide.jpg");
}

#[test]
fn a_too_wide_webp_decodes_at_the_size_drawn() {
  decodes_at_the_size_drawn("too-wide.webp");
}

#[test]
fn a_png_of_too_many_pixels_decodes_at_the_size_drawn() {
  decodes_at_the_size_drawn("too-many.png");
}

#[test]
fn a_jpeg_of_too_many_pixels_decodes_at_the_size_drawn() {
  decodes_at_the_size_drawn("too-many.jpg");
}

#[test]
fn a_webp_of_too_many_pixels_decodes_at_the_size_drawn() {
  decodes_at_the_size_drawn("too-many.webp");
}

#[test]
fn a_gif_past_the_caps_is_still_refused() {
  // A GIF's frames are kept whole, so it keeps the caps.
  for name in ["too-wide.gif", "too-many.gif"] {
    let source = Encoded::File(fixture(name));
    assert!(filtered(&source, (20, 20), Fit::Fill, &ImageFilters::default(), 1.0).is_err());
  }
}

/// `data` with the 16-bit big-endian number at `at` set to `value`.
fn patched(mut data: Vec<u8>, at: usize, value: u16) -> Vec<u8> {
  data[at..at + 2].copy_from_slice(&value.to_be_bytes());
  data
}

/// A PNG's `data` saying it is `width` by `height`, its header's CRC
/// fixed to match.
fn with_ihdr_size(mut data: Vec<u8>, width: u32, height: u32) -> Vec<u8> {
  data[16..20].copy_from_slice(&width.to_be_bytes());
  data[20..24].copy_from_slice(&height.to_be_bytes());
  // CRC-32 of the chunk's type and contents, bytes 12 to 29.
  let mut crc = !0_u32;
  for &byte in &data[12..29] {
    crc ^= u32::from(byte);
    for _ in 0..8 {
      crc = if crc & 1 == 1 {
        crc >> 1 ^ 0xedb8_8320
      } else {
        crc >> 1
      };
    }
  }
  data[29..33].copy_from_slice(&(!crc).to_be_bytes());
  data
}

#[test]
fn files_past_the_ceilings_are_refused_before_they_decode() {
  // A side past 16384 pixels.
  let wide = bytes(png(16385, 1, png::ColorType::Grayscale));
  let error = decode(&wide, |_, _| 8).err().expect("too wide");
  assert!(error.contains("16385x1"), "{error}");
  // A picture decoded whole past 96 MiB: a JPEG of 6000 by 6000 pixels
  // takes 108 MB as RGB. The header alone says so, before any pixel.
  let jpeg = std::fs::read(fixture("too-many.jpg")).expect("fixture");
  let sof = jpeg
    .windows(2)
    .position(|marker| marker == [0xff, 0xc0])
    .expect("a baseline JPEG");
  let jpeg = patched(patched(jpeg, sof + 5, 6000), sof + 7, 6000);
  let error = decode(&bytes(jpeg), |_, _| 8).err().expect("too many");
  assert!(error.contains("6000x6000"), "{error}");
  // An interlaced PNG is decoded whole too.
  let interlaced = std::fs::read(fixture("interlaced.png")).expect("fixture");
  let interlaced = bytes(with_ihdr_size(interlaced, 5000, 5100));
  let error = decode(&interlaced, |_, _| 8).err().expect("interlaced");
  assert!(error.contains("5000x5100"), "{error}");
  // The picture kept may not pass the old caps: one not shrunk enough is
  // refused once its header is read.
  let kept = bytes(png(9000, 1, png::ColorType::Grayscale));
  let error = decode(&kept, |_, _| 0).err().expect("kept too wide");
  assert!(error.contains("9000x1"), "{error}");
}
