//! Image files: each format, the fit modes and the caps.

use crabshell_ui::{Fit, ImageFilters, ImageView};
use tiny_skia::Pixmap;

use super::fixture;
use crate::images::{filtered, scale};
use crate::picture::Ready;

/// The file at `path` as a `width` by `height` pixmap, unfiltered.
fn rasterize(path: &std::path::Path, width: u32, height: u32, fit: Fit) -> Result<Pixmap, String> {
  filtered(
    &crate::images::Encoded::File(path.to_owned()),
    (width, height),
    fit,
    &ImageFilters::default(),
    1.0,
  )
}

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const CLEAR: [u8; 4] = [0, 0, 0, 0];

/// `stripes.*` is 40 by 20 pixels: red, green and blue stripes 10, 20 and
/// 10 pixels wide.
fn load(name: &str, width: u32, height: u32, fit: Fit) -> Pixmap {
  rasterize(&fixture(name), width, height, fit).unwrap_or_else(|error| panic!("{name}: {error}"))
}

/// Checks the pixel at `x`, `y` within 8/255 per channel, since JPEG is
/// lossy and scaling blends near edges.
fn assert_pixel(pixmap: &Pixmap, (x, y): (u32, u32), expected: [u8; 4], what: &str) {
  let pixel = pixmap.pixel(x, y).expect("the pixel is inside");
  let got = [pixel.red(), pixel.green(), pixel.blue(), pixel.alpha()];
  assert!(
    got.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 8),
    "{what}: pixel {x},{y} is {got:?}, not {expected:?}"
  );
}

#[test]
fn every_format_decodes_to_the_same_picture() {
  for name in ["stripes.png", "stripes.jpg", "stripes.gif", "stripes.webp"] {
    let image = load(name, 40, 20, Fit::Fill);
    assert_pixel(&image, (4, 10), RED, name);
    assert_pixel(&image, (20, 10), GREEN, name);
    assert_pixel(&image, (35, 10), BLUE, name);
  }
}

#[test]
fn fill_stretches_contain_letterboxes_and_cover_crops() {
  let fill = load("stripes.png", 20, 20, Fit::Fill);
  assert_pixel(&fill, (1, 10), RED, "fill");
  assert_pixel(&fill, (10, 0), GREEN, "fill");
  assert_pixel(&fill, (18, 19), BLUE, "fill");

  // 20 by 10, in rows 5 to 15.
  let contain = load("stripes.png", 20, 20, Fit::Contain);
  assert_pixel(&contain, (10, 2), CLEAR, "contain");
  assert_pixel(&contain, (10, 17), CLEAR, "contain");
  assert_pixel(&contain, (1, 10), RED, "contain");
  assert_pixel(&contain, (10, 10), GREEN, "contain");

  // 40 by 20, so only the middle 20 columns show: all green.
  let cover = load("stripes.png", 20, 20, Fit::Cover);
  for x in [0, 10, 19] {
    assert_pixel(&cover, (x, 10), GREEN, "cover");
  }
}

#[test]
fn a_large_picture_shrinks_smoothly() {
  // Halved twice, then scaled: the stripes blend a little at their edges
  // but stay where they were.
  let small = load("stripes.png", 4, 2, Fit::Fill);
  let channels = |x, y| {
    let pixel = small.pixel(x, y).expect("the pixel is inside");
    [pixel.red(), pixel.green(), pixel.blue()]
  };
  let [red, _, blue] = channels(0, 1);
  assert!(red > 200 && blue < 50, "left {:?}", channels(0, 1));
  let [red, _, blue] = channels(3, 0);
  assert!(blue > 200 && red < 50, "right {:?}", channels(3, 0));
  let [_, green, _] = channels(1, 1);
  assert!(green > 200, "middle {:?}", channels(1, 1));
}

#[test]
fn a_gif_frame_covering_part_of_its_canvas_lands_where_it_says() {
  // A 10 by 10 red frame at 5, 5 on a 40 by 20 canvas.
  let image = load("partial.gif", 40, 20, Fit::Fill);
  assert_pixel(&image, (10, 10), RED, "partial");
  assert_pixel(&image, (2, 2), CLEAR, "partial");
  assert_pixel(&image, (30, 10), CLEAR, "partial");
}

#[test]
fn an_svg_is_drawn_at_the_size_asked() {
  let image = load("shapes.svg", 40, 20, Fit::Contain);
  assert_eq!((image.width(), image.height()), (40, 20));
  assert!(image.pixels().iter().any(|pixel| pixel.alpha() > 0));
}

#[test]
fn oversized_missing_and_unknown_files_are_refused() {
  // A GIF's canvas is decoded whole, so it keeps the caps; the other
  // formats shrink as they decode (see `large`).
  let error = rasterize(&fixture("too-wide.gif"), 10, 10, Fit::Fill).expect_err("wide");
  assert!(error.contains("9000"), "{error}");
  // 5000 by 5000: each side fits, but 25M pixels is past the cap.
  let error = rasterize(&fixture("too-many.gif"), 10, 10, Fit::Fill).expect_err("many");
  assert!(error.contains("5000x5000"), "{error}");
  assert!(rasterize(&fixture("missing.png"), 10, 10, Fit::Fill).is_err());
  let error = rasterize(&fixture("shapes.bmp"), 10, 10, Fit::Fill).expect_err("bmp");
  assert!(error.contains(".png, .jpg"), "{error}");
  assert!(rasterize(&fixture("stripes.png"), 0, 10, Fit::Fill).is_err());
}

#[test]
fn fine_detail_averages_out_instead_of_aliasing() {
  // One-pixel black and white columns.
  let mut columns = Pixmap::new(64, 4).expect("a pixmap");
  for (index, pixel) in columns
    .data_mut()
    .as_chunks_mut::<4>()
    .0
    .iter_mut()
    .enumerate()
  {
    let value = if index % 2 == 0 { 0 } else { 255 };
    *pixel = [value, value, value, 255];
  }
  let small = scale(columns.as_ref(), 3, 1, Fit::Fill).expect("scaled");
  for x in 0..3 {
    let gray = small.pixel(x, 0).expect("inside").red();
    assert!((100..=156).contains(&gray), "pixel {x} is {gray}, not gray");
  }
}

#[test]
fn a_gif_frame_with_no_pixels_is_refused() {
  // A 4 by 4 GIF whose one frame is interlaced and 0 by 0.
  let mut gif = b"GIF89a\x04\x00\x04\x00\x80\x00\x00".to_vec();
  gif.extend_from_slice(&[0, 0, 0, 255, 255, 255]);
  gif.extend_from_slice(&[0x2c, 0, 0, 0, 0, 0, 0, 0, 0, 0x40]);
  gif.extend_from_slice(&[2, 2, 0x44, 0x01, 0, 0x3b]);
  assert!(crate::images::gif(&gif).is_err());
}

#[test]
fn an_image_past_the_window_edge_is_cut_not_squashed() {
  // A 20 by 20 picture, red above blue, centered in a 10-pixel bar: rows
  // 5 to 15 show, so the top half of the bar is red.
  let mut scene = super::Scene::new();
  let panel = scene.panel().child(
    crabshell_ui::Row::new()
      .align(crabshell_ui::Align::Center)
      .child(
        crabshell_ui::Image::new(fixture("bands.png"))
          .width(20)
          .height(20),
      ),
  );
  let window = scene.window(panel, 40.0, 10.0);
  let buffer = scene.full(&window, 1.0);
  let pixel = |x: u32, y: u32| {
    let at = ((y * buffer.width + x) * 4) as usize;
    [buffer.pixels[at], buffer.pixels[at + 2]]
  };
  assert_eq!(pixel(5, 4), [255, 0], "row 4 is red");
  assert_eq!(pixel(5, 5), [0, 255], "row 5 is blue");
}

/// What an `Image` of `path` with `filters` hands the renderer.
fn view(path: &std::path::Path, fit: Fit, filters: ImageFilters) -> ImageView<'_> {
  ImageView {
    id: 0,
    source: super::file_source(path),
    rect: crabshell_ui::Rect::new(0.0, 0.0, 1.0, 1.0),
    fit,
    filters,
    playing: true,
    transition: crabshell_ui::ImageTransition::None,
    leaving: None,
    preload: false,
  }
}

/// The image file at `path` from `icons`'s cache, unfiltered, at scale 1.
fn cached<'a>(
  icons: &'a mut crate::icons::Icons,
  path: &std::path::Path,
  size: (u32, u32),
  fit: Fit,
) -> Option<&'a Ready> {
  icons.picture(&view(path, fit, ImageFilters::default()), size, 1.0)
}

fn icons() -> crate::icons::Icons {
  crate::icons::Icons::with_themes(crate::theme::Themes::new(Vec::new()))
}

/// A directory of its own for one test, removed first if a run left it.
fn scratch(name: &str) -> std::path::PathBuf {
  let dir = std::env::temp_dir().join(format!("crabshell-images-{}-{name}", std::process::id()));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).expect("a scratch directory");
  dir
}

#[test]
fn a_file_rewritten_or_appearing_later_is_read_again() {
  let dir = scratch("rewritten");
  let path = dir.join("cover.png");
  let mut icons = icons();
  // Each read is a draw of its own: a file's time is looked at once a
  // draw.
  let top_left = |icons: &mut crate::icons::Icons| {
    let pixel = cached(icons, &path, (20, 20), Fit::Fill)
      .and_then(|pixmap| pixmap.pixel(0, 0))
      .map(|pixel| [pixel.red(), pixel.blue()]);
    icons.end_frame();
    pixel
  };
  // Missing at first: drawn as nothing.
  assert_eq!(top_left(&mut icons), None);
  std::fs::copy(fixture("stripes.png"), &path).expect("copy");
  assert_eq!(top_left(&mut icons), Some([255, 0]));
  // Rewritten in place with another picture, a moment later.
  std::fs::copy(fixture("bands.png"), &path).expect("copy");
  let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
  std::fs::File::options()
    .write(true)
    .open(&path)
    .and_then(|file| file.set_modified(later))
    .expect("set the time");
  let pixel = top_left(&mut icons).expect("drawn");
  assert_eq!(pixel, [255, 0]);
  let bottom = cached(&mut icons, &path, (20, 20), Fit::Fill)
    .and_then(|pixmap| pixmap.pixel(0, 19))
    .map(|pixel| pixel.blue());
  assert_eq!(bottom, Some(255), "the new picture, blue below");
  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cached_pictures_past_the_byte_budget_are_dropped_once_unused() {
  let mut icons = icons();
  let path = fixture("stripes.png");
  // 2000 by 2000 is 16 MB a picture; three are past the 32 MB budget.
  for side in [2000, 2001, 2002] {
    assert!(cached(&mut icons, &path, (side, 2000), Fit::Fill).is_some());
  }
  assert_eq!(icons.cached(), 3);
  for _ in 0..20 {
    cached(&mut icons, &path, (2002, 2000), Fit::Fill);
    icons.end_frame();
  }
  assert_eq!(icons.cached(), 1);
}

#[test]
fn an_image_is_copied_where_opaque_and_blended_where_not() {
  let dir = scratch("blit");
  let path = dir.join("row.png");
  // One row: opaque red, clear, and half-covered blue.
  let row = [RED, CLEAR, [0, 0, 255, 128]].concat();
  super::write_png(&path, &row, 3, 1);
  let mut scene = super::Scene::new();
  let panel = scene
    .panel()
    .style(crabshell_ui::Style::new().background(crabshell_ui::Color::rgb(0, 200, 0)))
    .child(crabshell_ui::Image::new(path).width(3).height(1));
  let window = scene.window(panel, 3.0, 1.0);
  let buffer = scene.full(&window, 1.0);
  assert_eq!(buffer.pixel(0, 0), RED);
  assert_eq!(
    buffer.pixel(1, 0),
    [0, 200, 0, 255],
    "clear shows what is under"
  );
  assert_eq!(buffer.pixel(2, 0), [0, 100, 128, 255], "half over green");
  let _ = std::fs::remove_dir_all(&dir);
}

/// A picture scaled to its own size, as a screenshot is for a view of
/// the whole output, is its own pixels under every fit.
#[test]
fn a_picture_scaled_to_its_own_size_keeps_its_pixels() {
  let mut picture = Pixmap::new(5, 3).expect("a picture");
  for (at, pixel) in picture.pixels_mut().iter_mut().enumerate() {
    let alpha = [255, 128, 0][at % 3];
    let channel = (at * 40 % 256).min(alpha as usize) as u8;
    *pixel = tiny_skia::PremultipliedColorU8::from_rgba(channel, 0, alpha / 2, alpha)
      .expect("premultiplied");
  }
  for fit in [Fit::Fill, Fit::Contain, Fit::Cover] {
    let scaled = scale(picture.as_ref(), 5, 3, fit).expect("scaled");
    assert!(scaled == picture, "{fit:?}");
  }
}

/// A decode size makes the picture that small, keeping the box's shape,
/// then scales it up to the box; one at least the box's size, or with
/// sides of 0, changes nothing. The cache keeps the two apart.
#[test]
fn a_decode_size_makes_the_picture_small_then_scales_it_up() {
  let stripes = fixture("stripes.png");
  let at = |decode_size| {
    let mut filters = ImageFilters::new();
    filters.decode_size = decode_size;
    filtered(
      &crate::images::Encoded::File(stripes.clone()),
      (40, 20),
      Fit::Fill,
      &filters,
      1.0,
    )
    .expect("decoded")
  };
  let full = at(None);
  assert_pixel(&full, (9, 10), RED, "full size");
  // Four pixels across, one a stripe of ten, blend where they meet once
  // scaled up.
  let coarse = at(Some((4, 2)));
  assert_eq!((coarse.width(), coarse.height()), (40, 20));
  let first = coarse.pixel(0, 10).expect("inside");
  assert!(first.red() > 200 && first.green() < 50, "red: {first:?}");
  let edge = coarse.pixel(9, 10).expect("inside");
  assert!(
    edge.red() < 200 && edge.green() > 50,
    "red meets green: {edge:?}"
  );
  assert!(at(Some((4, 0))) == coarse, "a side of 0 doesn't limit it");
  // The size is logical: at scale 2 the same size makes the picture twice as fine.
  let filters = ImageFilters::new().decode_size((2, 1));
  let doubled = filtered(
    &crate::images::Encoded::File(stripes.clone()),
    (40, 20),
    Fit::Fill,
    &filters,
    2.0,
  )
  .expect("decoded");
  assert!(doubled == coarse, "logical at scale 2");
  for unlimited in [(40, 20), (100, 0), (0, 0)] {
    assert!(at(Some(unlimited)) == full, "{unlimited:?}");
  }

  let mut icons = icons();
  let sizes = [None, Some((4, 2))].map(|decode_size| {
    let mut filters = ImageFilters::new();
    filters.decode_size = decode_size;
    let picture = icons.picture(&view(&stripes, Fit::Fill, filters), (40, 20), 1.0);
    picture.expect("cached").pixel(9, 10).expect("inside")
  });
  assert_ne!(sizes[0], sizes[1], "cached apart");
}

#[test]
fn a_symlink_without_an_extension_decodes_by_its_targets_extension() {
  let dir = scratch("symlink-no-ext");
  let png_link = dir.join("wallpaper");
  std::os::unix::fs::symlink(fixture("stripes.png"), &png_link).expect("png symlink");
  let image = rasterize(&png_link, 40, 20, Fit::Fill).expect("decoded through symlink");
  assert_pixel(&image, (4, 10), RED, "symlink png red");
  assert_pixel(&image, (20, 10), GREEN, "symlink png green");
  assert_pixel(&image, (35, 10), BLUE, "symlink png blue");

  let gif_link = dir.join("animated-wallpaper");
  std::os::unix::fs::symlink(fixture("partial.gif"), &gif_link).expect("gif symlink");
  let frames = crate::animation::frames(
    &crate::images::Encoded::File(gif_link.clone()),
    (40, 20),
    Fit::Fill,
    &ImageFilters::default(),
    1.0,
    crate::images::MAX_BYTES as usize,
    None,
  )
  .expect("gif decoded through symlink");
  assert_pixel(&frames.frames[0].pixmap, (10, 10), RED, "symlink gif");
  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_file_without_an_extension_decodes_by_its_first_bytes() {
  // As AccountsService keeps a user's picture: `icons/<user>`, a PNG.
  let dir = scratch("no-ext");
  let face = dir.join("idan");
  std::fs::copy(fixture("stripes.png"), &face).expect("a copy");
  let image = rasterize(&face, 40, 20, Fit::Fill).expect("decoded by its bytes");
  assert_pixel(&image, (4, 10), RED, "red");
  assert_pixel(&image, (35, 10), BLUE, "blue");
  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_mislabeled_file_decodes_by_its_first_bytes() {
  let dir = scratch("mislabeled");
  let photo = dir.join("photo.jpg");
  std::fs::copy(fixture("stripes.png"), &photo).expect("a copy");
  let image = rasterize(&photo, 40, 20, Fit::Fill).expect("a PNG named .jpg");
  assert_pixel(&image, (20, 10), GREEN, "green");
  // Bytes that tell nothing fall back to the extension.
  let blank = dir.join("blank.png");
  std::fs::write(&blank, b"\0\0\0\0").expect("a file");
  let error = rasterize(&blank, 10, 10, Fit::Fill).expect_err("not a PNG");
  assert!(!error.contains(".png, .jpg"), "decoded as PNG: {error}");
  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn oversized_destination_dimensions_are_refused() {
  let too_wide = crate::images::MAX_SIDE + 1;
  let png_path = fixture("stripes.png");
  let svg_path = fixture("shapes.svg");
  let png_source = crate::images::Encoded::File(png_path.clone());

  // `filtered` refuses oversized destinations before scaling or decoding.
  assert!(rasterize(&png_path, too_wide, 1, Fit::Fill).is_err());
  assert!(rasterize(&svg_path, too_wide, 1, Fit::Fill).is_err());

  // `finish` enforces the cap across decode_size, plain, and Fit::Contain+blur paths.
  let picture = crate::images::decode(&png_source, |_, _| 0).expect("decode fixture");
  let mut with_decode_size = ImageFilters::new();
  with_decode_size.decode_size = Some((4, 1));
  let blurred = ImageFilters::new().blur(2.0);
  for (fit, filters) in [
    (Fit::Fill, ImageFilters::default()),
    (Fit::Fill, with_decode_size),
    (Fit::Contain, blurred),
  ] {
    assert!(
      crate::images::finish(&picture, (too_wide, 1), fit, &filters, 1.0).is_err(),
      "finish must refuse ({too_wide}, 1) for {fit:?}"
    );
  }

  // `scale`, `hard_edged`, `svg`, and `animation::frames_within` also enforce the cap.
  let pixmap = Pixmap::new(4, 4).expect("a small pixmap");
  assert!(scale(pixmap.as_ref(), too_wide, 1, Fit::Fill).is_err());
  assert!(crate::images::hard_edged(pixmap.as_ref(), (too_wide, 1), Fit::Fill).is_err());
  let tree = crate::svg::svg_tree(&std::fs::read(&svg_path).expect("read svg")).expect("svg");
  assert!(crate::images::svg(&tree, too_wide, 1, Fit::Fill).is_err());
  assert!(
    crate::animation::frames_within(
      &crate::images::Encoded::File(fixture("partial.gif")),
      (too_wide, 1),
      Fit::Fill,
      &ImageFilters::default(),
      1.0,
      crate::animation::Limits {
        work: 1024 * 1024,
        kept: 1024 * 1024,
      },
    )
    .is_err()
  );
  // Also refuse pixel count past MAX_PIXELS even when each side fits MAX_SIDE.
  assert!(
    crate::images::finish(
      &picture,
      (5000, 5000),
      Fit::Fill,
      &ImageFilters::default(),
      1.0
    )
    .is_err()
  );
}

#[test]
fn oversized_image_and_icon_widgets_are_skipped_without_rasterizing() {
  let too_wide = crate::images::MAX_SIDE + 1;
  let mut scene = super::Scene::new();
  let panel = scene
    .panel()
    .child(
      crabshell_ui::Image::new(fixture("stripes.png"))
        .width(too_wide)
        .height(1),
    )
    .child(crabshell_ui::Icon::new(fixture("shapes.svg")).size(5000))
    .child(crabshell_ui::Icon::new(fixture("shapes.svg")).size(u32::MAX));
  let window = scene.window(panel, 64.0, 64.0);
  let _ = scene.full(&window, 1.0);
  assert_eq!(
    scene.renderer.rasterized_icons(),
    0,
    "oversized Image and Icon widgets must be skipped before rasterizing"
  );
}

#[test]
fn a_fill_squashing_one_side_averages_what_it_drops() {
  // One white line in eight, squashed 64 times across the lines.
  let line = |at: u32| if at.is_multiple_of(8) { 255 } else { 0 };
  let across = pixmap_of(1280, 40, |x, _| line(x));
  let down = pixmap_of(40, 1280, |_, y| line(y));
  for (name, picture) in [("across", across), ("down", down)] {
    let scaled = scale(picture.as_ref(), 20, 20, Fit::Fill).expect("scaled");
    for pixel in scaled.pixels() {
      assert!(
        pixel.red().abs_diff(32) <= 2 && pixel.alpha() == 255,
        "{name}: {pixel:?}"
      );
    }
  }
}

/// A gray `width` by `height` pixmap, each pixel as `gray` says.
fn pixmap_of(width: u32, height: u32, gray: impl Fn(u32, u32) -> u8) -> tiny_skia::Pixmap {
  let mut pixmap = tiny_skia::Pixmap::new(width, height).expect("a pixmap");
  for (at, pixel) in pixmap
    .data_mut()
    .as_chunks_mut::<4>()
    .0
    .iter_mut()
    .enumerate()
  {
    let gray = gray(at as u32 % width, at as u32 / width);
    *pixel = [gray, gray, gray, 255];
  }
  pixmap
}

/// A chunk of a WebP file.
#[cfg(feature = "webp")]
fn chunk(name: &[u8; 4], body: &[u8]) -> Vec<u8> {
  let mut chunk = [name, &(body.len() as u32).to_le_bytes()[..], body].concat();
  chunk.resize(chunk.len() + body.len() % 2, 0);
  chunk
}

#[cfg(feature = "webp")]
#[test]
fn a_webp_frame_larger_than_its_canvas_is_refused_before_it_is_decoded() {
  let decode = |canvas: u32, animated: bool| {
    // A lossy 5000 by 5000 picture, past the file's header and its own.
    let file = std::fs::read(fixture("too-many.webp")).expect("fixture");
    let mut frame = chunk(b"VP8 ", &file[20..]);
    let side = &(canvas - 1).to_le_bytes()[..3];
    let mut flags = 0;
    if animated {
      flags = 2;
      let header = [&[0; 6][..], side, side, &[0; 4]].concat();
      let frames = chunk(b"ANMF", &[header, frame].concat());
      frame = [chunk(b"ANIM", &[0; 6]), frames].concat();
    }
    let extended = chunk(b"VP8X", &[&[flags, 0, 0, 0], side, side].concat());
    let body = [&b"WEBP"[..], &extended, &frame].concat();
    let source =
      crate::images::Encoded::Bytes(crate::images::Static(Vec::leak(chunk(b"RIFF", &body))));
    crate::images::decode(&source, |_, _| 8).map(drop)
  };
  for animated in [false, true] {
    let error = decode(10, animated).expect_err("refused");
    assert!(
      error.contains("frame of 5000x5000 is larger than its 10x10 canvas"),
      "{animated}: {error}"
    );
    decode(5000, animated).unwrap_or_else(|error| panic!("{animated}: {error}"));
  }
}
