//! The icon cache, and icons that can't be drawn.

use std::path::PathBuf;
use std::rc::Rc;

use crabshell_ui::{Icon, IconPixels, IconSource, Image, Row};

use super::{Removed, Scene, capture_logs, fixture};
use crate::Renderer;
use crate::icons::Icons;

#[test]
fn an_icon_is_rasterized_once_per_size() {
  let mut scene = Scene::new();
  let row = Row::new()
    .child(Icon::new(fixture("shapes.svg").as_path()).size(16))
    .child(Icon::new(fixture("shapes.svg").as_path()).size(16))
    .child(Icon::new(fixture("shapes.svg").as_path()).size(20));
  let window = scene.window(scene.panel().child(row), 100.0, 24.0);
  scene.full(&window, 1.0);
  assert_eq!(scene.renderer.cached_icons(), 2);
  scene.full(&window, 1.0);
  assert_eq!(scene.renderer.cached_icons(), 2);
  assert_eq!(scene.renderer.rasterized_icons(), 2);
  // At another scale the icons are other sizes in pixels.
  scene.full(&window, 2.0);
  assert_eq!(scene.renderer.cached_icons(), 4);
  assert_eq!(scene.renderer.rasterized_icons(), 4);
}

/// A one-pixel icon; each call makes new pixel data.
fn pixels(seed: u8) -> IconSource {
  IconSource::Pixels(IconPixels::new(1, 1, Rc::from(&[255, seed, 0, 0][..])))
}

#[test]
fn past_its_capacity_the_cache_drops_icons_unused_for_16_draws() {
  let mut icons = Icons::new();
  let sources: Vec<IconSource> = (0..=200).map(pixels).collect();
  for source in &sources {
    icons.get(source, (8, 8, 1), None);
  }
  icons.end_frame();
  // Fifteen more draws use only one icon: everything was used recently.
  for _ in 1..16 {
    icons.get(&sources[7], (8, 8, 1), None);
    icons.end_frame();
  }
  assert_eq!(icons.cached(), 201);
  // The sixteenth drops the rest.
  icons.get(&sources[7], (8, 8, 1), None);
  icons.end_frame();
  assert_eq!(icons.cached(), 1);
}

#[test]
fn an_icon_that_fails_is_logged_once_and_draws_nothing() {
  let mut scene = Scene::new();
  scene.renderer = Renderer::with_icon_dirs(Vec::new());
  let row = Row::new()
    .child(Icon::new(fixture("missing.svg").as_path()))
    // A file that exists but is neither SVG nor PNG.
    .child(Icon::new(
      std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"),
    ))
    .child(Icon::new(IconSource::Pixels(IconPixels::new(
      4,
      4,
      Rc::from(&[0; 5][..]),
    ))))
    .child(Icon::new("audio-volume-high"));
  let window = scene.window(scene.panel().child(row), 100.0, 24.0);
  let logs = capture_logs(|| {
    let first = scene.full(&window, 1.0);
    scene.full(&window, 1.0);
    assert!(first.pixels.iter().all(|&byte| byte == 0), "nothing drawn");
  });
  assert_eq!(logs.matches("couldn't draw an icon").count(), 4, "{logs}");
  assert!(logs.contains("missing.svg"), "{logs}");
  assert!(logs.contains("only .svg and .png files"), "{logs}");
  assert!(logs.contains("4x4 pixels need 64 bytes, got 5"), "{logs}");
  assert!(
    logs.contains(r#"no icon named "audio-volume-high" in theme "hicolor""#),
    "{logs}"
  );
}

#[test]
fn the_icon_theme_is_part_of_a_names_cache_key() {
  let mut scene = Scene::new();
  scene.renderer = Renderer::with_icon_dirs(Vec::new());
  let window = scene.window(scene.panel().child(Icon::new("folder")), 30.0, 24.0);
  scene.full(&window, 1.0);
  scene.renderer.set_icon_theme("Adwaita");
  let logs = capture_logs(|| {
    scene.full(&window, 1.0);
  });
  assert!(logs.contains(r#"in theme "Adwaita""#), "{logs}");
  assert_eq!(scene.renderer.cached_icons(), 2);
}

#[test]
fn a_failed_icon_dropped_from_the_cache_is_not_logged_again() {
  let bad = IconSource::Pixels(IconPixels::new(2, 2, Rc::from(&[0; 3][..])));
  let others: Vec<IconSource> = (0..=200).map(pixels).collect();
  let mut icons = Icons::new();
  let logs = capture_logs(|| {
    assert!(icons.get(&bad, (8, 8, 1), None).is_none());
    icons.end_frame();
    // Fill the cache past its capacity with other icons and draw them
    // until the failed one is dropped, then ask for it again.
    for _ in 0..17 {
      for other in &others {
        icons.get(other, (8, 8, 1), None);
      }
      icons.end_frame();
    }
    assert!(icons.get(&bad, (8, 8, 1), None).is_none());
  });
  assert_eq!(icons.rasterized(), 203);
  assert_eq!(logs.matches("couldn't draw an icon").count(), 1, "{logs}");
}

#[test]
fn drawing_drops_icons_no_recent_draw_used() {
  let mut scene = Scene::new();
  let shown = scene.cx.signal((0..=200).collect::<Vec<u8>>());
  let row = Row::new().children_keyed(
    move || shown.get(),
    |seed| *seed,
    |_cx, seed| Icon::new(pixels(seed.get_untracked())).size(1),
  );
  let window = scene.window(scene.panel().child(row), 300.0, 4.0);
  scene.full(&window, 1.0);
  assert_eq!(scene.renderer.cached_icons(), 201);
  shown.set(vec![3]);
  scene.frame(&window);
  for _ in 0..16 {
    scene.full(&window, 1.0);
  }
  assert_eq!(scene.renderer.cached_icons(), 1);
}

/// A fresh scratch directory for one test's files.
fn scratch(test: &str) -> Removed {
  let directory =
    std::env::temp_dir().join(format!("crabshell-render-{}-{test}", std::process::id()));
  let _ = std::fs::remove_dir_all(&directory);
  std::fs::create_dir_all(&directory).expect("create a scratch directory");
  Removed(directory)
}

/// Rasterizes the icon `source` makes, on another thread, at 16 pixels.
/// `None` if it hasn't finished in 3 seconds; otherwise whether it drew and
/// what it logged.
fn rasterize_briefly(
  source: impl FnOnce() -> IconSource + Send + 'static,
) -> Option<(bool, String)> {
  let (sender, receiver) = std::sync::mpsc::channel();
  std::thread::spawn(move || {
    let source = source();
    let mut drawn = false;
    let logs = capture_logs(|| {
      let mut icons = Icons::with_themes(crate::theme::Themes::new(Vec::new()));
      drawn = icons.get(&source, (16, 16, 1), None).is_some();
    });
    let _ = sender.send((drawn, logs));
  });
  receiver
    .recv_timeout(std::time::Duration::from_secs(3))
    .ok()
}

fn file(path: &std::path::Path) -> IconSource {
  IconSource::File(path.to_owned())
}

#[test]
fn only_regular_files_under_the_size_cap_are_read() {
  let directory = scratch("hostile");
  let fifo = directory.join("pipe.png");
  let made = std::process::Command::new("mkfifo").arg(&fifo).status();
  assert!(
    made.is_ok_and(|status| status.success()),
    "mkfifo works here"
  );
  let zero = directory.join("zero.svg");
  std::os::unix::fs::symlink("/dev/zero", &zero).expect("make a symlink");
  let big = directory.join("big.png");
  std::fs::write(&big, vec![0; 4 * 1024 * 1024 + 1]).expect("write a big file");
  let big_svg = directory.join("big.svg");
  std::fs::write(&big_svg, vec![b' '; 1024 * 1024 + 1]).expect("write a big file");

  for (path, reason) in [
    (&fifo, "not a regular file"),
    (&zero, "not a regular file"),
    // Refused by size before anything is read.
    (&big, "is 4194305 bytes, more than 4194304"),
    (&big_svg, "is 1048577 bytes, more than 1048576"),
  ] {
    let moved = path.clone();
    let (drawn, logs) = rasterize_briefly(move || file(&moved)).expect("it returned quickly");
    assert!(!drawn, "{}", path.display());
    assert!(logs.contains(reason), "{}: {logs}", path.display());
  }
}

#[test]
fn reading_stops_one_byte_past_the_cap() {
  use std::cell::Cell;
  use std::io::{self, Read};

  /// Endless zeros, counting how many were read. It fails far past the
  /// cap, so a read that ignored the cap ends.
  struct Endless(Rc<Cell<u64>>);

  impl Read for Endless {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
      if self.0.get() > 1024 * 1024 {
        return Err(io::Error::other("read on past the cap"));
      }
      buffer.fill(0);
      self.0.set(self.0.get() + buffer.len() as u64);
      Ok(buffer.len())
    }
  }

  let given = Rc::new(Cell::new(0));
  let read = crate::icons::read_limited(Endless(Rc::clone(&given)), 100);
  assert_eq!(read, Err(String::from("more than 100 bytes")));
  assert_eq!(given.get(), 101);
  let read = crate::icons::read_limited(&[7_u8; 100][..], 100);
  assert_eq!(read, Ok(vec![7; 100]));
}

#[test]
fn an_svg_image_link_loads_nothing() {
  let directory = scratch("href");
  let fifo = directory.join("pipe.png");
  let made = std::process::Command::new("mkfifo").arg(&fifo).status();
  assert!(
    made.is_ok_and(|status| status.success()),
    "mkfifo works here"
  );
  let svg = |href: &str| {
    format!(
      "<svg xmlns='http://www.w3.org/2000/svg' width='16' height='16'>\
             <rect width='4' height='4' fill='red'/>\
             <image href='{href}' width='16' height='16'/></svg>"
    )
  };
  for (name, href) in [
    ("fifo.svg", fifo.display().to_string()),
    ("png.svg", fixture("disc.png").display().to_string()),
    ("svg.svg", fixture("shapes.svg").display().to_string()),
  ] {
    let path = directory.join(name);
    std::fs::write(&path, svg(&href)).expect("write the SVG");
    let mut icons = Icons::with_themes(crate::theme::Themes::new(Vec::new()));
    let moved = path.clone();
    let returned = rasterize_briefly(move || file(&moved));
    assert!(
      returned.is_some_and(|(drawn, _)| drawn),
      "{name} returned and drew"
    );
    // Only the red square is drawn; the linked file isn't read.
    let pixmap = icons
      .get(&file(&path), (16, 16, 1), None)
      .expect("drawn")
      .clone();
    let ink = pixmap
      .pixels()
      .iter()
      .filter(|pixel| pixel.alpha() > 0)
      .count();
    assert_eq!(ink, 16, "{name}");
  }
}

#[test]
fn an_svg_with_a_filter_is_refused() {
  let directory = scratch("filters");
  let spin = "<svg xmlns='http://www.w3.org/2000/svg' width='16' height='16'>\
        <filter id='f'><feTurbulence baseFrequency='0.5' numOctaves='2000000000'/></filter>\
        <rect width='16' height='16' filter='url(#f)'/></svg>";
  // The same filter inside an SVG image embedded as a data URL.
  let nested = format!(
    "<svg xmlns='http://www.w3.org/2000/svg' width='16' height='16'>\
         <image width='16' height='16' href='data:image/svg+xml;utf8,{}'/></svg>",
    spin
      .replace('<', "%3C")
      .replace('>', "%3E")
      .replace('#', "%23")
      .replace('\'', "%27")
      .replace(' ', "%20")
  );
  for (name, text) in [("spin.svg", spin.to_owned()), ("nested.svg", nested)] {
    let path = directory.join(name);
    std::fs::write(&path, text).expect("write the SVG");
    let moved = path.clone();
    let (drawn, logs) = rasterize_briefly(move || file(&moved)).expect("it returned quickly");
    assert!(!drawn, "{name}");
    assert!(logs.contains("uses a filter"), "{name}: {logs}");
  }
}

/// Writes an all-transparent RGBA PNG of `width` by `height`.
fn write_png(path: &std::path::Path, width: u32, height: u32) {
  write_rgba(
    path,
    width,
    height,
    &vec![0; width as usize * height as usize * 4],
  );
}

/// Writes straight-alpha `rgba` as a PNG of `width` by `height`.
fn write_rgba(path: &std::path::Path, width: u32, height: u32, rgba: &[u8]) {
  let file = std::fs::File::create(path).expect("create the PNG");
  let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width, height);
  encoder.set_color(png::ColorType::Rgba);
  encoder.set_depth(png::BitDepth::Eight);
  let mut writer = encoder.write_header().expect("write the PNG header");
  writer.write_image_data(rgba).expect("write the PNG pixels");
  writer.finish().expect("finish the PNG");
}

#[test]
fn a_png_wider_or_taller_than_1024_is_refused() {
  let directory = scratch("dimensions");
  for (width, height, allowed) in [(1024, 1, true), (1025, 1, false), (1, 1025, false)] {
    let path = directory.join(format!("{width}x{height}.png"));
    write_png(&path, width, height);
    let moved = path.clone();
    let (drawn, logs) = rasterize_briefly(move || file(&moved)).expect("it returned quickly");
    assert_eq!(drawn, allowed, "{width}x{height}");
    if !allowed {
      assert!(logs.contains(&format!("{width}x{height}")), "{logs}");
    }
  }
}

#[test]
fn a_large_png_is_averaged_down_not_point_sampled() {
  let directory = scratch("alias");
  let mut totals = Vec::new();
  for bar in [100_u32, 104, 108, 112] {
    // A 4-pixel white bar on a 256-pixel icon covers a quarter of one
    // column of the 16-pixel result, wherever it falls.
    let side = 256;
    let mut rgba = vec![0_u8; side * side * 4];
    for y in 0..side {
      for x in bar as usize..bar as usize + 4 {
        rgba[(y * side + x) * 4..][..4].copy_from_slice(&[255, 255, 255, 255]);
      }
    }
    let path = directory.join(format!("bar{bar}.png"));
    write_rgba(&path, side as u32, side as u32, &rgba);
    let mut icons = Icons::with_themes(crate::theme::Themes::new(Vec::new()));
    let pixmap = icons
      .get(&file(&path), (16, 16, 1), None)
      .expect("drawn")
      .clone();
    let row: u32 = (0..16)
      .map(|x| {
        pixmap
          .pixel(x, 8)
          .map_or(0, |pixel| u32::from(pixel.alpha()))
      })
      .sum();
    totals.push(row);
  }
  let (low, high) = (totals.iter().min(), totals.iter().max());
  assert!(
    high
      .zip(low)
      .is_some_and(|(high, low)| high - low <= 16 && *low > 32),
    "ink per row: {totals:?}"
  );
}

#[test]
fn halving_rounds_to_the_nearest_value() {
  // Opaque and almost opaque white in a checkerboard average to 254.5,
  // which rounds up to fully opaque. Rounding down would fade the icon a
  // little more with every halving.
  let side = 64;
  let rgba: Vec<u8> = (0..side * side)
    .flat_map(|index| {
      let alpha = if (index % side + index / side) % 2 == 0 {
        255
      } else {
        254
      };
      [255, 255, 255, alpha]
    })
    .collect();
  let directory = scratch("rounding");
  let path = directory.join("checkerboard.png");
  write_rgba(&path, side, side, &rgba);
  let mut icons = Icons::with_themes(crate::theme::Themes::new(Vec::new()));
  let pixmap = icons
    .get(&file(&path), (16, 16, 1), None)
    .expect("drawn")
    .clone();
  let center = pixmap.pixel(8, 8).map(|pixel| pixel.alpha());
  assert_eq!(center, Some(255));
}

#[test]
fn tray_pixels_over_512_are_refused() {
  for (width, allowed) in [(512, true), (513, false)] {
    let source = move || {
      IconSource::Pixels(IconPixels::new(
        width,
        1,
        Rc::from(vec![255; width as usize * 4]),
      ))
    };
    let (drawn, logs) = rasterize_briefly(source).expect("it returned quickly");
    assert_eq!(drawn, allowed, "{width}x1");
    if !allowed {
      assert!(logs.contains("513x1"), "{logs}");
    }
  }
}

#[test]
fn tray_pixels_are_cached_by_their_shared_data() {
  let data: Rc<[u8]> = Rc::from(&[255, 1, 2, 3][..]);
  let source = |data: Rc<[u8]>| IconSource::Pixels(IconPixels::new(1, 1, data));
  let mut icons = Icons::new();
  icons.get(&source(Rc::clone(&data)), (8, 8, 1), None);
  icons.get(&source(Rc::clone(&data)), (8, 8, 1), None);
  assert_eq!(icons.rasterized(), 1);
  // Equal bytes in another allocation are another icon: the cache doesn't
  // read the bytes to tell.
  icons.get(&source(Rc::from(&[255, 1, 2, 3][..])), (8, 8, 1), None);
  assert_eq!(icons.rasterized(), 2);
}

#[test]
fn icons_used_by_any_recent_draw_stay_cached() {
  // Two windows with 70 icons each: 140, past the cache's 128, but each
  // is drawn every other frame.
  let mut scene = Scene::new();
  let row = |seeds: std::ops::Range<u16>| {
    seeds.fold(Row::new(), |row, seed| {
      row.child(
        Icon::new(IconSource::Pixels(IconPixels::new(
          1,
          1,
          Rc::from(&[255, (seed % 256) as u8, (seed / 256) as u8, 7][..]),
        )))
        .size(2),
      )
    })
  };
  let a = scene.window(scene.panel().child(row(0..70)), 300.0, 4.0);
  let b = scene.window(scene.panel().child(row(1000..1070)), 300.0, 4.0);
  for _ in 0..3 {
    scene.full(&a, 1.0);
    scene.full(&b, 1.0);
  }
  assert_eq!(scene.renderer.rasterized_icons(), 140);
}

#[test]
fn an_icon_that_cant_be_loaded_draws_its_fallback() {
  let draw = |icon: Icon| {
    let mut scene = Scene::new();
    scene.renderer = Renderer::with_icon_dirs(Vec::new());
    let window = scene.window(scene.panel().child(icon.size(20)), 30.0, 24.0);
    scene.full(&window, 1.5).pixels
  };
  let shapes = draw(Icon::new(fixture("shapes.svg")));
  assert!(shapes.iter().any(|&byte| byte != 0), "the fixture draws");
  // A name not in the theme, and a file that isn't there.
  let missing_name = draw(Icon::new("not-in-any-theme").fallback(fixture("shapes.svg")));
  let missing_file = draw(Icon::new(fixture("missing.svg")).fallback(fixture("shapes.svg")));
  assert!(missing_name == shapes);
  assert!(missing_file == shapes);
  // A source that loads keeps its own picture.
  let loads = draw(Icon::new(fixture("shapes.svg")).fallback(fixture("symbolic.svg")));
  assert!(loads == shapes);
  // A fallback that fails too draws nothing.
  let neither = draw(Icon::new("not-in-any-theme").fallback("also-not-in-any-theme"));
  assert!(neither.iter().all(|&byte| byte == 0));
}

/// Standard base64 encoder for building SVG `data:` URI test fixtures.
fn base64(bytes: &[u8]) -> String {
  const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
  for chunk in bytes.chunks(3) {
    let b0 = chunk[0];
    let b1 = *chunk.get(1).unwrap_or(&0);
    let b2 = *chunk.get(2).unwrap_or(&0);
    out.push(TABLE[(b0 >> 2) as usize] as char);
    out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
    out.push(if chunk.len() > 1 {
      TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char
    } else {
      '='
    });
    out.push(if chunk.len() > 2 {
      TABLE[(b2 & 0x3f) as usize] as char
    } else {
      '='
    });
  }
  out
}

/// Encodes an all-transparent `width` by `height` RGBA PNG in memory.
fn encode_png(width: u32, height: u32) -> Vec<u8> {
  let mut bytes = Vec::new();
  let mut encoder = png::Encoder::new(&mut bytes, width, height);
  encoder.set_color(png::ColorType::Rgba);
  encoder.set_depth(png::BitDepth::Eight);
  let mut writer = encoder.write_header().expect("write the PNG header");
  writer
    .write_image_data(&vec![0; width as usize * height as usize * 4])
    .expect("write the PNG pixels");
  writer.finish().expect("finish the PNG");
  bytes
}

#[test]
fn svg_data_uris_are_capped() {
  let embed = |mime: &str, encoded: &str| {
    format!(
      "<svg xmlns='http://www.w3.org/2000/svg' width='16' height='16'>\
       <image width='16' height='16' href='data:{mime};base64,{encoded}'/></svg>"
    )
  };
  // A small valid embedded PNG is still accepted.
  let small = embed("image/png", &base64(&encode_png(4, 4)));
  assert!(crate::svg::svg_tree(small.as_bytes()).is_ok());

  // An embedded PNG wider than MAX_SIDE is refused before resvg keeps it.
  let wide = embed(
    "image/png",
    &base64(&encode_png(crate::images::MAX_SIDE + 1, 1)),
  );
  assert!(
    crate::svg::svg_tree(wide.as_bytes()).is_err(),
    "oversized PNG data URI must be refused"
  );

  // Gzipped SVGZ is refused both at top level and inside a data URI.
  assert!(
    crate::svg::svg_tree(&[0x1f, 0x8b, 0x08, 0x00]).is_err(),
    "top-level SVGZ must be refused"
  );
  let svgz = embed("image/svg+xml", &base64(&[0x1f, 0x8b, 0x08, 0x00]));
  assert!(
    crate::svg::svg_tree(svgz.as_bytes()).is_err(),
    "embedded SVGZ data URI must be refused"
  );

  // Deeply nested SVG data URIs are refused.
  let mut nested = String::from(
    "<svg xmlns='http://www.w3.org/2000/svg' width='4' height='4'><rect width='4' height='4'/></svg>",
  );
  for _ in 0..6 {
    nested = embed("image/svg+xml", &base64(nested.as_bytes()));
  }
  assert!(
    crate::svg::svg_tree(nested.as_bytes()).is_err(),
    "deeply nested SVG data URI must be refused"
  );

  // Too many embedded data URI images in one SVG are refused.
  let leaf = base64(
    b"<svg xmlns='http://www.w3.org/2000/svg' width='4' height='4'><rect width='4' height='4'/></svg>",
  );
  let mut many = String::from("<svg xmlns='http://www.w3.org/2000/svg' width='16' height='16'>");
  for _ in 0..40 {
    many.push_str(&format!(
      "<image width='4' height='4' href='data:image/svg+xml;base64,{leaf}'/>"
    ));
  }
  many.push_str("</svg>");
  assert!(
    crate::svg::svg_tree(many.as_bytes()).is_err(),
    "too many embedded data URI images must be refused"
  );

  // Cumulative embedded raster pixel budget is checked before decoding the
  // overflowing embed: five valid 2048x2048 PNGs (20,971,520 px) followed by
  // a truncated 2048x2048 PNG header (+4,194,304 > 24,000,000 px) must fail
  // on the pixel budget before attempting to decode the truncated body.
  let tile_png = encode_png(2048, 2048);
  let tile_b64 = base64(&tile_png);
  // Keep PNG signature, IHDR, and the start of IDAT so `read_info` succeeds
  // while decoding the truncated body would fail.
  let truncated_b64 = base64(&tile_png[..45]);
  let mut over_budget =
    String::from("<svg xmlns='http://www.w3.org/2000/svg' width='16' height='16'>");
  for _ in 0..5 {
    over_budget.push_str(&format!(
      "<image width='4' height='4' href='data:image/png;base64,{tile_b64}'/>"
    ));
  }
  over_budget.push_str(&format!(
    "<image width='4' height='4' href='data:image/png;base64,{truncated_b64}'/>"
  ));
  over_budget.push_str("</svg>");
  let error = crate::svg::svg_tree(over_budget.as_bytes())
    .expect_err("cumulative raster pixels past MAX_PIXELS must be refused");
  assert!(
    error.contains("exceed") && error.contains("pixels"),
    "expected pixel-budget refusal before decode, got: {error}"
  );
}

#[test]
fn an_oversized_icon_side_is_refused() {
  let source = crate::images::Encoded::File(fixture("shapes.svg"));
  assert!(
    crate::icons::rasterize(&source, 5000).is_err(),
    "5000x5000 icon exceeds MAX_PIXELS"
  );
  assert!(
    crate::icons::rasterize(&source, crate::images::MAX_SIDE + 1).is_err(),
    "icon wider than MAX_SIDE must be refused"
  );
}

#[test]
fn an_svg_with_a_huge_shape_is_refused() {
  let svg = |shape: &str| {
    format!("<svg xmlns='http://www.w3.org/2000/svg' width='1em' height='16'>{shape}</svg>")
  };
  let parsed = |shape: &str| crate::svg::svg_tree(svg(shape).as_bytes());
  // At 1e15 usvg still parses these, in a few hundred curves each.
  for huge in [
    "<path d='M0 0a1000000000000000 5 0 0 1 5 5z'/>",
    "<path d='M0 0h1-2a5-1.5E+15 0 0 1 5 5z'/>",
    "<circle r='1e15'/>",
    "<ellipse rx='1' ry='.1e16px'/>",
    "<rect width='2e15' height='2e15' rx='50%'/>",
    "<g style='font-size:1e15px'><circle r='1em'/></g>",
    "<ellipse font-size='1e15' rx='1' ry='2ex'/>",
    // Each level multiplies what a radius in `%` is of.
    "<svg width='900000000%' height='100%'><circle r='50%'/></svg>",
    "<symbol id='s'><circle r='50%'/></symbol><use href='#s' height=' 100.5 %'/>",
  ] {
    let error = parsed(huge).err();
    assert!(
      error.is_some_and(|error| error.contains("number")),
      "{huge}"
    );
  }
  for fine in [
    "<path id='a1234567890123' fill='#1e9999' d='M0 0a5 5 0 0110-.00000000000001e3 2e-15z'/>",
    "<rect style='font-size:2em;fill:#1e9999' width='2em' height='2em' rx='50%'/>",
    "<svg width='100%' height='50%'><rect x='-50%' width='200%' height='200%' rx='50%'/></svg>",
  ] {
    parsed(fine).expect(fine);
  }
  // One embedded in another is left out, as one that doesn't parse is.
  let embedded = |shape: &str| {
    let data = base64(svg(shape).as_bytes());
    let image = format!("<image width='4' height='4' href='data:image/svg+xml;base64,{data}'/>");
    parsed(&image).expect("an SVG").root().has_children()
  };
  assert!(embedded("<circle r='2'/>"));
  assert!(!embedded("<circle r='1e15'/>"));
}

#[test]
fn an_empty_name_or_path_draws_nothing_and_logs_nothing() {
  let mut scene = Scene::new();
  let logs = capture_logs(|| {
    for source in [
      IconSource::Name(String::new()),
      IconSource::File(PathBuf::new()),
    ] {
      let row = Row::new()
        .child(Icon::new(source))
        .child(Image::new(PathBuf::new()).width(8).height(8));
      let window = scene.window(scene.panel().child(row), 30.0, 24.0);
      scene.full(&window, 1.0);
    }
  });
  assert!(logs.is_empty(), "{logs}");
}
