//! Image filters: the tint, the color filters CSS defines, and the blur,
//! on pixels and through the picture cache.

use crabshell_ui::{Color, Dither, Fit, ImageFilters, ImageView, Rect};
use tiny_skia::Pixmap;

use super::fixture;
use crate::filters::{apply, bayer, blur, pixels};
use crate::picture::Ready;

const NONE: ImageFilters = ImageFilters::new();

/// One premultiplied pixel run through `filters`.
fn filtered(pixel: [u8; 4], filters: ImageFilters) -> [u8; 4] {
  let mut pixmap = Pixmap::new(1, 1).expect("a pixmap");
  pixmap.data_mut().copy_from_slice(&pixel);
  apply(&mut pixmap, &filters, 1.0);
  pixmap.data().try_into().expect("one pixel")
}

#[test]
fn a_tint_paints_every_pixel_and_keeps_its_alpha() {
  let red = NONE.tint(Color::rgb(255, 0, 0));
  assert_eq!(filtered([20, 60, 100, 128], red), [128, 0, 0, 128]);
  assert_eq!(filtered([0, 0, 0, 0], red), [0, 0, 0, 0]);
  // A translucent tint scales the alpha too.
  let faint = NONE.tint(Color::rgba(0, 0, 255, 128));
  assert_eq!(filtered([255, 255, 255, 255], faint), [0, 0, 128, 128]);
}

#[test]
fn a_wash_lays_its_color_over_the_picture_only_where_it_is() {
  let wash = |color| NONE.wash(color);
  // A quarter of red over white.
  let red = wash(Color::rgba(255, 0, 0, 64));
  assert_eq!(filtered([255, 255, 255, 255], red), [255, 191, 191, 255]);
  // Over a half-clear pixel it covers as much of it, keeping its alpha.
  assert_eq!(filtered([0, 0, 128, 128], red), [32, 0, 96, 128]);
  assert_eq!(filtered([0, 0, 0, 0], red), [0, 0, 0, 0]);
  // An opaque wash is the color; a clear one changes nothing.
  assert_eq!(
    filtered([10, 20, 30, 255], wash(Color::rgb(0, 0, 255))),
    [0, 0, 255, 255]
  );
  assert_eq!(
    filtered([10, 20, 30, 255], wash(Color::rgba(0, 0, 255, 0))),
    [10, 20, 30, 255]
  );
  // It runs after the color filters, so dimming doesn't dim the wash.
  let both = red.brightness(0.0);
  assert_eq!(filtered([255, 255, 255, 255], both), [64, 0, 0, 255]);
}

#[test]
fn brightness_contrast_and_saturation_follow_css() {
  let pixel = [200, 100, 50, 255];
  assert_eq!(filtered(pixel, NONE), pixel, "the defaults change nothing");
  let brightness = |value| NONE.brightness(value);
  assert_eq!(filtered(pixel, brightness(0.0)), [0, 0, 0, 255]);
  assert_eq!(filtered(pixel, brightness(0.5)), [100, 50, 25, 255]);
  assert_eq!(filtered(pixel, brightness(2.0)), [255, 200, 100, 255]);
  let contrast = |value| NONE.contrast(value);
  assert_eq!(filtered(pixel, contrast(0.0)), [128, 128, 128, 255]);
  assert_eq!(filtered(pixel, contrast(2.0)), [255, 73, 0, 255]);
  let saturation = |value| NONE.saturation(value);
  // Gray is 0.213 R + 0.715 G + 0.072 B.
  assert_eq!(filtered(pixel, saturation(0.0)), [118, 118, 118, 255]);
  let vivid = filtered(pixel, saturation(2.0));
  assert!(
    vivid[0] == 255 && vivid[1] < 100 && vivid[2] < 50,
    "{vivid:?}"
  );
  // Premultiplied: a half-transparent pixel goes half as far.
  assert_eq!(
    filtered([100, 50, 25, 128], brightness(2.0)),
    [128, 100, 50, 128]
  );
  assert_eq!(
    filtered([100, 50, 26, 128], contrast(0.0)),
    [64, 64, 64, 128]
  );
}

#[test]
fn each_color_filter_clamps_before_the_next() {
  // Brightened past white, then gray: the clamp keeps it at white's gray.
  let both = NONE.brightness(4.0).saturation(0.0);
  assert_eq!(filtered([200, 200, 0, 255], both), [237, 237, 237, 255]);
}

/// A `width` by `height` picture of one premultiplied color.
fn solid(width: usize, height: usize, pixel: [u8; 4]) -> Vec<u8> {
  pixel.repeat(width * height)
}

#[test]
fn a_blur_keeps_a_solid_picture_solid_to_its_edges() {
  let (width, height) = (30, 20);
  let mut data = solid(width, height, [40, 80, 120, 255]);
  blur(&mut data, width, height, 6.0);
  assert_eq!(
    data,
    solid(width, height, [40, 80, 120, 255]),
    "no dark rim"
  );
}

#[test]
fn a_blur_spreads_a_square_as_a_gaussian_of_its_deviation() {
  let (width, height) = (61, 61);
  // A 5 by 5 white square in the middle, bright enough that rounding
  // keeps the tails; its own spread adds 2 to the variance.
  let mut data = solid(width, height, [0, 0, 0, 0]);
  for y in 28..33 {
    for x in 28..33 {
      let at = (y * width + x) * 4;
      data[at..at + 4].copy_from_slice(&[255; 4]);
    }
  }
  let mut wide: Vec<u32> = Vec::new();
  blur(&mut data, width, height, 4.0);
  wide.extend(
    data
      .as_chunks::<4>()
      .0
      .iter()
      .map(|pixel| u32::from(pixel[3])),
  );
  let total: u32 = wide.iter().sum();
  assert!(total > 0, "something is left");
  // The spread along x: the variance of the alpha around the middle.
  let variance = wide
    .iter()
    .enumerate()
    .map(|(index, &alpha)| {
      let x = (index % width) as f64 - 30.0;
      x * x * f64::from(alpha)
    })
    .sum::<f64>()
    / f64::from(total);
  assert!(
    (14.0..=22.0).contains(&variance),
    "variance {variance}, not near 18"
  );
  // Symmetric about the middle.
  let at = |x: usize, y: usize| wide[y * width + x];
  assert_eq!(at(26, 30), at(34, 30));
  assert_eq!(at(30, 26), at(30, 34));
  assert!(at(30, 30) > at(33, 30) && at(33, 30) > at(37, 30));
}

#[test]
fn a_blur_of_nothing_or_of_an_empty_picture_does_nothing() {
  let mut data = vec![9, 8, 7, 255];
  blur(&mut data, 1, 1, 0.1);
  assert_eq!(data, [9, 8, 7, 255]);
  blur(&mut [], 0, 0, 5.0);
  let mut pixmap = Pixmap::new(2, 1).expect("a pixmap");
  pixmap
    .data_mut()
    .copy_from_slice(&[255, 0, 0, 255, 0, 0, 255, 255]);
  let before = pixmap.data().to_vec();
  apply(&mut pixmap, &NONE, 2.0);
  assert_eq!(pixmap.data(), before);
}

fn view(fit: Fit, filters: ImageFilters) -> ImageView<'static> {
  ImageView {
    id: 0,
    source: super::file_source(&fixture("stripes.png")),
    rect: Rect::new(0.0, 0.0, 1.0, 1.0),
    fit,
    filters,
    playing: true,
    transition: crabshell_ui::ImageTransition::None,
    leaving: None,
    preload: false,
  }
}

#[test]
fn the_cache_keeps_each_filtered_copy_and_filters_once() {
  let mut icons = crate::icons::Icons::with_themes(crate::theme::Themes::new(Vec::new()));
  let dim = NONE.brightness(0.5);
  let plain = icons
    .picture(&view(Fit::Fill, NONE), (40, 20), 1.0)
    .and_then(|pixmap| pixmap.pixel(2, 10))
    .map(|pixel| pixel.red());
  let dimmed = icons
    .picture(&view(Fit::Fill, dim), (40, 20), 1.0)
    .and_then(|pixmap| pixmap.pixel(2, 10))
    .map(|pixel| pixel.red());
  assert_eq!((plain, dimmed), (Some(255), Some(128)));
  assert_eq!(icons.rasterized(), 2);
  for _ in 0..3 {
    icons.picture(&view(Fit::Fill, dim), (40, 20), 1.0);
    icons.end_frame();
  }
  assert_eq!(icons.rasterized(), 2, "a filtered copy is made once");
  // The same blur at another scale is another copy.
  let blurred = NONE.blur(2.0);
  icons.picture(&view(Fit::Fill, blurred), (40, 20), 1.0);
  icons.picture(&view(Fit::Fill, blurred), (40, 20), 2.0);
  assert_eq!(icons.rasterized(), 4);
}

#[test]
fn a_contained_blur_blurs_the_picture_alone_and_keeps_the_box_clear() {
  let mut icons = crate::icons::Icons::with_themes(crate::theme::Themes::new(Vec::new()));
  // The 40 by 20 stripes in a 40 by 40 box: rows 10 to 30.
  let blurred = NONE.blur(3.0);
  let pixmap = icons
    .picture(&view(Fit::Contain, blurred), (40, 40), 1.0)
    .expect("drawn")
    .clone();
  let alpha = |x, y| pixmap.pixel(x, y).expect("inside").alpha();
  assert_eq!(alpha(20, 5), 0, "above the picture stays clear");
  assert_eq!(alpha(20, 35), 0, "below too");
  assert_eq!(alpha(0, 10), 255, "the picture's corner stays opaque");
  assert_eq!(alpha(39, 29), 255);
  let left = pixmap.pixel(0, 20).expect("inside");
  assert!(left.red() > 200, "the red edge stays red: {left:?}");
}

#[test]
fn a_tinted_icon_is_cached_apart_from_the_plain_one() {
  let mut icons = crate::icons::Icons::with_themes(crate::theme::Themes::new(Vec::new()));
  let source = crabshell_ui::IconSource::File(fixture("shapes.svg"));
  let white = Some(Color::rgb(255, 255, 255));
  // Inside the dark circle, off the line across it.
  let middle = |pixmap: &Ready| {
    let pixel = pixmap.pixel(6, 6).expect("inside");
    [pixel.red(), pixel.green(), pixel.blue(), pixel.alpha()]
  };
  let plain = icons.get(&source, (16, 16, 1), None).map(middle);
  let tinted = icons.get(&source, (16, 16, 1), white).map(middle);
  assert_eq!(plain, Some([0x1e, 0x1e, 0x2e, 255]));
  assert_eq!(tinted, Some([255, 255, 255, 255]));
  let corner = icons
    .get(&source, (16, 16, 1), white)
    .and_then(|pixmap| pixmap.pixel(0, 0))
    .map(|pixel| pixel.alpha());
  assert_eq!(corner, Some(0), "clear stays clear");
  assert_eq!(icons.cached(), 2);
  assert_eq!(icons.rasterized(), 2);
}

/// How long blurring a 1920 by 1080 picture by 20 pixels takes, the cost
/// of a blurred wallpaper's first draw at scale 1. Run it in a release
/// build:
/// `cargo test --release -p crabshell-render --lib time_a_1080p_blur -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement, not a check"]
fn time_a_1080p_blur() {
  let (width, height) = (1920, 1080);
  let picture: Vec<u8> = (0..width * height)
    .flat_map(|index| {
      let (x, y) = (index % width, index / width);
      [(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8, 255]
    })
    .collect();
  let runs = 10;
  let mut total = std::time::Duration::ZERO;
  for sigma in [5.0, 20.0, 60.0] {
    for _ in 0..runs {
      let mut data = picture.clone();
      let start = std::time::Instant::now();
      blur(&mut data, width, height, sigma);
      total += start.elapsed();
    }
    println!(
      "blurring 1920x1080 by {sigma} pixels takes {:.1} ms on average over {runs} runs",
      total.as_secs_f64() * 1000.0 / f64::from(runs)
    );
    total = std::time::Duration::ZERO;
  }
}

#[test]
fn repainting_part_of_a_filtered_image_matches_drawing_everything() {
  let mut scene = super::Scene::new();
  let panel = scene.panel().child(
    crabshell_ui::Row::new()
      .padding(3, 3)
      .align(crabshell_ui::Align::Start)
      .child(
        crabshell_ui::Image::new(fixture("swatches.png"))
          .width(90)
          .height(45)
          .fit(Fit::Contain)
          .blur(2.5)
          .saturation(1.5),
      ),
  );
  let window = scene.window(panel, 100.0, 60.0);
  for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
    let full = scene.full(&window, scale);
    // Damage strips that cut through the picture at odd places.
    for (x, y) in [(7.0, 4.0), (33.0, 21.0), (61.5, 40.0)] {
      let mut history = crate::DamageHistory::new();
      let mut buffer = super::Buffer::new(&window, scale);
      scene.draw(&window, &mut history, &mut buffer);
      let damage = Rect::new(x, y, 11.0, 7.0);
      super::repaint::repaint(&mut scene, &window, &[damage], &mut history, &mut buffer);
      assert!(
        buffer.pixels == full.pixels,
        "a repaint at {x}, {y} at scale {scale} differs from a full draw"
      );
    }
  }
}

#[test]
fn a_huge_blur_is_the_blur_of_the_picture_s_longer_side_and_ends_quickly() {
  let (width, height) = (24, 12);
  let picture: Vec<u8> = (0..width * height)
    .flat_map(|index| [(index * 7 % 256) as u8, 0, 0, 255])
    .collect();
  let blurred = |sigma| {
    let mut data = picture.clone();
    blur(&mut data, width, height, sigma);
    data
  };
  let longest = blurred(24.0);
  let started = std::time::Instant::now();
  assert_eq!(blurred(1e9), longest);
  assert_eq!(blurred(f32::MAX), longest);
  assert_eq!(blurred(f32::INFINITY), longest);
  assert!(started.elapsed() < std::time::Duration::from_secs(1));
  // Through the filters, where blur times scale overflows to infinity.
  let mut pixmap = Pixmap::new(width as u32, height as u32).expect("a pixmap");
  pixmap.data_mut().copy_from_slice(&picture);
  let huge = NONE.blur(f32::MAX);
  apply(&mut pixmap, &huge, 2.0);
  assert_eq!(pixmap.data(), longest);
}

/// A `width` by `height` pixmap from `pixel(x, y)`.
fn pixmap(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Pixmap {
  let mut pixmap = Pixmap::new(width, height).expect("a pixmap");
  for (index, chunk) in pixmap
    .data_mut()
    .as_chunks_mut::<4>()
    .0
    .iter_mut()
    .enumerate()
  {
    *chunk = pixel(index as u32 % width, index as u32 / width);
  }
  pixmap
}

fn at(pixmap: &Pixmap, x: u32, y: u32) -> [u8; 4] {
  let index = ((y * pixmap.width() + x) * 4) as usize;
  pixmap.data()[index..index + 4].try_into().expect("a pixel")
}

#[test]
fn stylizing_sizes_are_whole_buffer_pixels_rounded_half_away_from_zero() {
  assert_eq!(pixels(0.0, 2.0), 0, "off");
  assert_eq!(pixels(1.5, 1.25), 2);
  assert_eq!(pixels(3.0, 1.5), 5, "4.5 rounds up");
  assert_eq!(pixels(0.1, 1.0), 1, "at least a pixel");
  assert_eq!(pixels(f32::MAX, 2.0), usize::MAX, "saturates");
}

#[test]
fn the_bayer_matrix_is_the_8x8_one() {
  let row: Vec<usize> = (0..8).map(|x| bayer(x, 0)).collect();
  assert_eq!(row, [0, 32, 8, 40, 2, 34, 10, 42]);
  assert_eq!((bayer(0, 1), bayer(1, 1), bayer(9, 9)), (48, 16, 16));
  let mut all: Vec<usize> = (0..64).map(|i| bayer(i % 8, i / 8)).collect();
  all.sort_unstable();
  assert_eq!(all, (0..64).collect::<Vec<_>>(), "each threshold once");
}

#[test]
fn pixelate_fills_each_block_with_its_middle_pixel() {
  // Each pixel its own color, so a block shows which one it took.
  let mut picture = pixmap(5, 3, |x, y| [(x * 40) as u8, (y * 80) as u8, 0, 255]);
  let blocks = NONE.pixelate(2.0);
  apply(&mut picture, &blocks, 1.0);
  for (x, y, from) in [
    (0, 0, (1, 1)),
    (1, 1, (1, 1)),
    (3, 0, (3, 1)),
    (4, 2, (4, 2)),
  ] {
    assert_eq!(
      at(&picture, x, y),
      [from.0 * 40, from.1 * 80, 0, 255],
      "{x}, {y}"
    );
  }
  // At scale 2, a block of 1.5 is 3 pixels.
  let mut picture = pixmap(6, 1, |x, _| [x as u8 * 40, 0, 0, 255]);
  apply(&mut picture, &NONE.pixelate(1.5), 2.0);
  let reds: Vec<u8> = (0..6).map(|x| at(&picture, x, 0)[0]).collect();
  assert_eq!(reds, [40, 40, 40, 160, 160, 160]);
}

#[test]
fn a_halftone_dot_s_area_follows_the_cell_s_luminance_in_its_color() {
  let cell = |pixel: [u8; 4]| {
    let mut picture = pixmap(8, 8, |_, _| pixel);
    let dots = NONE.halftone(8.0);
    apply(&mut picture, &dots, 1.0);
    picture
  };
  let white = cell([255, 255, 255, 255]);
  assert_eq!(at(&white, 4, 4), [255; 4], "the middle is covered");
  assert!(at(&white, 0, 0)[3] < 20, "the corner is nearly clear");
  let black = cell([0, 0, 0, 255]);
  assert!(black.data().iter().all(|&byte| byte == 0), "black is clear");
  // An odd cell has a pixel at its middle, which a dot of no size leaves
  // clear too.
  let mut black = pixmap(3, 3, |_, _| [0, 0, 0, 255]);
  apply(&mut black, &NONE.halftone(3.0), 1.0);
  assert_eq!(at(&black, 1, 1), [0; 4]);
  // A gray a quarter of white, in sRGB values as CSS filters work, covers
  // about a quarter of the cell.
  let gray = cell([64, 64, 64, 255]);
  let ink: f32 = gray
    .data()
    .as_chunks::<4>()
    .0
    .iter()
    .map(|p| f32::from(p[3]))
    .sum();
  let covered = ink / 255.0 / 64.0;
  assert!((0.2..0.3).contains(&covered), "covered {covered}");
  // A dot keeps its cell's color, premultiplied by its coverage.
  let red = cell([255, 0, 0, 255]);
  let middle = at(&red, 4, 4);
  assert!(
    middle[3] > 0 && middle[0] == middle[3] && middle[1] == 0,
    "{middle:?}"
  );
}

#[test]
fn dither_leaves_n_levels_averaging_the_color() {
  let dithered = |pixel: [u8; 4], levels, scale| {
    let mut picture = pixmap(16, 16, |_, _| pixel);
    let filters = NONE.dither(levels);
    apply(&mut picture, &filters, scale);
    picture
  };
  let two = dithered([128, 64, 255, 255], 2, 1.0);
  let reds: Vec<u8> = two.data().as_chunks::<4>().0.iter().map(|p| p[0]).collect();
  assert!(reds.iter().all(|&red| red == 0 || red == 255));
  let mean = reds.iter().map(|&red| f32::from(red)).sum::<f32>() / 256.0;
  assert!((120.0..136.0).contains(&mean), "mean {mean}");
  assert!(
    two
      .data()
      .as_chunks::<4>()
      .0
      .iter()
      .all(|p| p[2] == 255 && p[3] == 255)
  );
  let four = dithered([100, 100, 100, 255], 4, 1.0);
  assert!(
    four
      .data()
      .iter()
      .all(|byte| [0, 85, 170, 255].contains(byte))
  );
  // Premultiplied: a half-transparent pixel's levels are of its alpha.
  let faint = dithered([64, 64, 64, 128], 2, 1.0);
  assert!(
    faint
      .data()
      .as_chunks::<4>()
      .0
      .iter()
      .all(|p| (p[0] == 0 || p[0] == 128) && p[3] == 128)
  );
  // At scale 2, the pattern is laid in logical pixels: 2 by 2 alike.
  let doubled = dithered([128, 128, 128, 255], 2, 2.0);
  for (x, y) in [(0, 0), (2, 0), (4, 6), (14, 14)] {
    let first = at(&doubled, x, y);
    for (dx, dy) in [(1, 0), (0, 1), (1, 1)] {
      assert_eq!(at(&doubled, x + dx, y + dy), first, "{x}, {y}");
    }
  }
  assert_ne!(
    at(&doubled, 0, 0),
    at(&doubled, 2, 0),
    "the pattern changes"
  );
}

#[test]
fn pixelated_and_dithered_blocks_stay_whole() {
  for dither_mode in [Dither::Ordered, Dither::Diffuse] {
    let mut picture = pixmap(16, 16, |x, y| [(x * 16) as u8, (y * 16) as u8, 128, 255]);
    let filters = NONE.pixelate(4.0).dither(2).dither_mode(dither_mode);
    apply(&mut picture, &filters, 1.0);
    for y in 0..16 {
      for x in 0..16 {
        assert_eq!(
          at(&picture, x, y),
          at(&picture, x / 4 * 4, y / 4 * 4),
          "{dither_mode:?} {x}, {y}"
        );
      }
    }
  }
}

#[test]
fn diffuse_dither_carries_each_rounding_to_the_next_pixels() {
  let diffused = |picture: &mut Pixmap, levels, scale| {
    let filters = NONE.dither(levels).dither_mode(Dither::Diffuse);
    apply(picture, &filters, scale);
  };
  // Worked by hand with Floyd–Steinberg's 7, 3, 5 and 1 sixteenths: 0.4
  // rounds down and pushes the next pixel over the middle, which pushes
  // back on the row below. The ordered pattern lights (0, 1) instead.
  let mut square = pixmap(2, 2, |_, _| [102, 102, 102, 255]);
  diffused(&mut square, 2, 1.0);
  let lit = |picture: &Pixmap, x, y| at(picture, x, y)[0] == 255;
  assert_eq!(
    [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(x, y)| lit(&square, x, y)),
    [false, true, false, false]
  );
  // Over a dark flat color, the lit share is the color's.
  let mut dark = pixmap(32, 32, |_, _| [40, 40, 40, 255]);
  diffused(&mut dark, 2, 1.0);
  let bytes = dark.data().as_chunks::<4>().0;
  assert!(
    bytes
      .iter()
      .all(|p| [0, 255].contains(&p[0]) && p[3] == 255)
  );
  let share = bytes.iter().filter(|p| p[0] == 255).count();
  assert!((150..=171).contains(&share), "{share} of 1024 lit");
  // Premultiplied: a half-transparent pixel's levels are of its alpha.
  // A clear one stays clear and hands no error on, so the faint half
  // still averages its color.
  let mut faint = pixmap(8, 8, |x, _| if x < 4 { [0; 4] } else { [64, 64, 64, 128] });
  diffused(&mut faint, 2, 1.0);
  let mut lit = 0;
  for y in 0..8 {
    for x in 0..8 {
      let pixel = at(&faint, x, y);
      if x < 4 {
        assert_eq!(pixel, [0; 4]);
      } else {
        assert!([0, 128].contains(&pixel[0]) && pixel[3] == 128, "{pixel:?}");
        lit += usize::from(pixel[0] == 128);
      }
    }
  }
  assert!((12..=20).contains(&lit), "{lit} of 32 lit");
  // At scale 2, each cell is a logical pixel: 2 by 2 alike, and the
  // same cells light as at scale 1.
  let mut doubled = pixmap(64, 64, |_, _| [40, 40, 40, 255]);
  diffused(&mut doubled, 2, 2.0);
  for y in 0..32 {
    for x in 0..32 {
      for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
        assert_eq!(at(&doubled, x * 2 + dx, y * 2 + dy), at(&dark, x, y));
      }
    }
  }
}

#[test]
fn huge_stylizing_sizes_make_one_block_or_cell_and_end_quickly() {
  let started = std::time::Instant::now();
  let mut picture = pixmap(9, 5, |x, y| [x as u8 * 20, y as u8 * 40, 0, 255]);
  let huge = NONE.pixelate(f32::MAX).halftone(f32::MAX);
  apply(&mut picture, &huge, 2.0);
  let first = at(&picture, 4, 2);
  assert!(first[3] > 0, "the one dot is drawn");
  assert!(started.elapsed() < std::time::Duration::from_secs(1));
}

#[test]
fn a_stylized_picture_is_cached_once_per_setting_and_contained_blocks_start_at_its_corner() {
  let mut icons = crate::icons::Icons::with_themes(crate::theme::Themes::new(Vec::new()));
  let blocks = NONE.pixelate(4.0);
  let pixmap = icons
    .picture(&view(Fit::Contain, blocks), (40, 40), 1.0)
    .expect("drawn")
    .clone();
  // The 40 by 20 stripes in a 40 by 40 box: rows 10 to 30.
  let alpha = |y| pixmap.pixel(20, y).expect("inside").alpha();
  assert_eq!(
    (alpha(9), alpha(10), alpha(29), alpha(30)),
    (0, 255, 255, 0)
  );
  let dots = NONE.halftone(3.0);
  let dither = NONE.dither(3);
  let diffuse = dither.dither_mode(Dither::Diffuse);
  for filters in [NONE, dots, dither, diffuse, dots, dither, diffuse, NONE] {
    icons.picture(&view(Fit::Fill, filters), (40, 20), 1.0);
    icons.end_frame();
  }
  assert_eq!(icons.rasterized(), 5, "each setting is made once");
}

#[test]
fn stylizing_after_a_small_decode_size_stays_crisp_at_the_box_s_size() {
  let mut icons = crate::icons::Icons::with_themes(crate::theme::Themes::new(Vec::new()));
  let filters = NONE.pixelate(4.0).decode_size((10, 5));
  let pixmap = icons
    .picture(&view(Fit::Fill, filters), (40, 20), 1.0)
    .expect("drawn")
    .clone();
  for y in 0..20 {
    for x in 0..40 {
      assert_eq!(
        pixmap.pixel(x, y),
        pixmap.pixel(x / 4 * 4, y / 4 * 4),
        "{x}, {y}"
      );
    }
  }
}

#[test]
fn repainting_part_of_a_stylized_image_matches_drawing_everything() {
  let mut scene = super::Scene::new();
  let image = |fit| {
    crabshell_ui::Image::new(fixture("swatches.png"))
      .width(45)
      .height(30)
      .fit(fit)
  };
  let panel = scene.panel().child(
    crabshell_ui::Row::new()
      .padding(3, 3)
      .align(crabshell_ui::Align::Start)
      .child(image(Fit::Contain).halftone(2.5).dither(3))
      .child(image(Fit::Cover).pixelate(1.5).dither(2)),
  );
  let window = scene.window(panel, 100.0, 40.0);
  for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
    let full = scene.full(&window, scale);
    for (x, y) in [(7.0, 4.0), (40.5, 11.0), (61.5, 20.0)] {
      let mut history = crate::DamageHistory::new();
      let mut buffer = super::Buffer::new(&window, scale);
      scene.draw(&window, &mut history, &mut buffer);
      let damage = Rect::new(x, y, 11.0, 7.0);
      super::repaint::repaint(&mut scene, &window, &[damage], &mut history, &mut buffer);
      assert!(
        buffer.pixels == full.pixels,
        "a repaint at {x}, {y} at scale {scale} differs from a full draw"
      );
    }
  }
}

#[test]
fn a_least_dot_keeps_dark_cells_dotted_and_clear_ones_clear() {
  let dots = |pixel: [u8; 4], min_dot: f32, scale: f32| {
    let mut picture = pixmap(8, 8, |_, _| pixel);
    let filters = NONE.halftone(8.0 / scale).min_dot(min_dot);
    apply(&mut picture, &filters, scale);
    picture
  };
  let ink = |picture: &tiny_skia::Pixmap| {
    picture
      .data()
      .as_chunks::<4>()
      .0
      .iter()
      .map(|p| f32::from(p[3]) / 255.0)
      .sum::<f32>()
  };
  // Black has no dot of its own; the least one is 4 pixels across, about
  // 12.6 pixels of ink, in black.
  let black = dots([0, 0, 0, 255], 4.0, 1.0);
  assert!((11.0..14.5).contains(&ink(&black)), "{}", ink(&black));
  assert_eq!(at(&black, 4, 4), [0, 0, 0, 255]);
  assert_eq!(at(&black, 0, 0), [0; 4], "the corner stays clear");
  // At scale 2 the same logical dot is twice as wide.
  let doubled = dots([0, 0, 0, 255], 2.0, 2.0);
  assert!((11.0..14.5).contains(&ink(&doubled)), "{}", ink(&doubled));
  // A clear cell gets no dot, and a dot larger than the least keeps its size.
  assert_eq!(ink(&dots([0; 4], 4.0, 1.0)), 0.0);
  let white = dots([255; 4], 4.0, 1.0);
  assert_eq!(ink(&white), ink(&dots([255; 4], 0.0, 1.0)));
}

#[test]
fn a_contained_picture_made_small_is_stylized_from_its_own_corner() {
  // The 40 by 20 stripes in a 40 by 42 box: rows 11 to 31.
  let mut icons = crate::icons::Icons::with_themes(crate::theme::Themes::new(Vec::new()));
  for filters in [NONE.pixelate(4.0), NONE.pixelate(4.0).decode_size((20, 0))] {
    let pixmap = icons
      .picture(&view(Fit::Contain, filters), (40, 42), 1.0)
      .expect("drawn")
      .clone();
    let decode_size = filters.decode_size;
    for y in 0..42 {
      let inside = (11..31).contains(&y);
      for x in 0..40 {
        let pixel = pixmap.pixel(x, y).expect("inside");
        assert_eq!(
          pixel.alpha(),
          if inside { 255 } else { 0 },
          "{decode_size:?} at {x}, {y}"
        );
        if inside {
          let corner = pixmap.pixel(x / 4 * 4, (y - 11) / 4 * 4 + 11);
          assert_eq!(Some(pixel), corner, "{decode_size:?} at {x}, {y}");
        }
      }
    }
  }
}
