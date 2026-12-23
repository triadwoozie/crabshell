//! `Image::from_source`: raw pixels and icon names drawn with an image's
//! fit, status and cache, under an icon's limits on pixels.

use std::rc::Rc;

use crabshell_reactive::Signal;
use crabshell_ui::{
  Align, Color, Dither, Fit, IconPixels, IconSource, Image, ImageFilters, ImageStatus, IntoProp,
  Row, Style, Window,
};

use super::{Removed, Scene, capture_logs};
use crate::Renderer;

const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];

/// 16 by 8 ARGB pixels in columns 4 wide: green, red, blue, green.
fn columns() -> IconSource {
  let [green, red, blue] = [[255, 0, 255, 0], [255, 255, 0, 0], [255, 0, 0, 255]];
  let row = [green, red, blue, green]
    .map(|color| color.repeat(4))
    .concat();
  IconSource::Pixels(IconPixels::new(16, 8, Rc::from(row.repeat(8))))
}

/// A 20 by 20 image of `source`, cover-cropped, in a box with round
/// corners of 10 that clips it.
fn tile(
  scene: &mut Scene,
  source: impl IntoProp<Option<IconSource>>,
  status: Signal<ImageStatus>,
) -> Window {
  let image = Image::from_source(source)
    .width(20)
    .height(20)
    .fit(Fit::Cover)
    .status(status);
  let clip = Style::new().radius(10.0).clip(true);
  let row = Row::new()
    .align(Align::Start)
    .child(Row::new().style(clip).child(image));
  scene.window(scene.panel().child(row), 20.0, 20.0)
}

fn assert_near(got: [u8; 4], expected: [u8; 4], what: &str) {
  assert!(
    got.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 8),
    "{what}: {got:?}, not {expected:?}"
  );
}

#[test]
fn raw_pixels_cover_crop_in_a_round_clipped_box_at_scales_1_and_2() {
  let mut scene = Scene::new();
  let status = scene.cx.signal(ImageStatus::Empty);
  let window = tile(&mut scene, columns(), status);
  assert_eq!(status.get(), ImageStatus::Loading);
  for scale in [1.0, 2.0] {
    let buffer = scene.full(&window, scale);
    let at = |x: f32, y: f32| buffer.pixel((x * scale) as u32, (y * scale) as u32);
    // Scaled to 40 by 20 to cover: the green columns are cut off and the
    // middle two fill half the box each.
    assert_near(at(5.0, 10.0), RED, "the left half");
    assert_near(at(15.0, 10.0), BLUE, "the right half");
    assert_eq!(at(0.0, 0.0)[3], 0, "cut by the round corner at {scale}");
    assert_eq!(at(19.5, 19.5)[3], 0, "cut by the round corner at {scale}");
  }
  assert_eq!(status.get(), ImageStatus::Ready);
}

#[test]
fn no_source_is_empty() {
  let mut scene = Scene::new();
  let status = scene.cx.signal(ImageStatus::Loading);
  let window = tile(&mut scene, None, status);
  let mut buffer = None;
  let logs = capture_logs(|| buffer = Some(scene.full(&window, 1.0)));
  let buffer = buffer.expect("drawn");
  assert_eq!(logs, "");
  assert_eq!(status.get(), ImageStatus::Empty);
  assert!(buffer.pixels.iter().all(|&byte| byte == 0), "nothing drawn");
}

#[test]
fn bad_pixels_fail_and_are_logged_once() {
  let bad = [
    (4, 4, vec![0; 5], "4x4 pixels need 64 bytes, got 5"),
    (
      513,
      1,
      vec![0; 513 * 4],
      "513x1 pixels are larger than 512 a side",
    ),
  ];
  for (width, height, data, error) in bad {
    let mut scene = Scene::new();
    let status = scene.cx.signal(ImageStatus::Empty);
    let source = IconSource::Pixels(IconPixels::new(width, height, Rc::from(data)));
    let window = tile(&mut scene, source, status);
    let logs = capture_logs(|| {
      let first = scene.full(&window, 1.0);
      scene.full(&window, 1.0);
      assert!(first.pixels.iter().all(|&byte| byte == 0), "nothing drawn");
    });
    assert_eq!(status.get(), ImageStatus::Failed, "{error}");
    assert_eq!(logs.matches("couldn't draw").count(), 1, "{logs}");
    assert!(logs.contains(error), "{logs}");
  }
}

#[test]
fn the_same_pixels_again_reuse_the_cached_picture() {
  let mut scene = Scene::new();
  let pixels = columns();
  let source = scene.cx.signal(Some(pixels.clone()));
  let image = |source: Prop| {
    Image::from_source(source)
      .width(20)
      .height(20)
      .fit(Fit::Cover)
  };
  let row = Row::new()
    .align(Align::Start)
    .child(image(Box::new(move || source.get())))
    .child(image(Box::new(move || Some(pixels.clone()))));
  let window = scene.window(scene.panel().child(row), 40.0, 20.0);
  scene.full(&window, 1.0);
  assert_eq!(
    scene.renderer.rasterized_icons(),
    1,
    "two images, one picture"
  );
  let shown = source.get_untracked();
  source.set(None);
  scene.frame(&window);
  scene.full(&window, 1.0);
  let before = scene.renderer.rasterized_icons();
  source.set(shown);
  scene.frame(&window);
  scene.full(&window, 1.0);
  assert_eq!(
    scene.renderer.rasterized_icons(),
    before,
    "the same pixels came back"
  );
  // Equal bytes in another allocation are the same source, so the image
  // keeps the pixels it shows.
  source.set(Some(columns()));
  scene.frame(&window);
  scene.full(&window, 1.0);
  assert_eq!(scene.renderer.rasterized_icons(), before);
  let IconSource::Pixels(mut other) = columns() else {
    unreachable!("columns are pixels");
  };
  other.data = Rc::from(other.data.iter().map(|byte| !byte).collect::<Vec<u8>>());
  source.set(Some(IconSource::Pixels(other)));
  scene.frame(&window);
  scene.full(&window, 1.0);
  assert_eq!(scene.renderer.rasterized_icons(), before + 1);
}

type Prop = Box<dyn FnMut() -> Option<IconSource>>;

#[test]
fn an_icon_name_is_looked_up_and_drawn_as_its_file() {
  let dir =
    Removed(std::env::temp_dir().join(format!("crabshell-pixel-images-{}", std::process::id())));
  std::fs::create_dir_all(&*dir).expect("a directory for the icon");
  let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10" fill="red"/></svg>"#;
  std::fs::write(dir.join("picture.svg"), svg).expect("write the icon");
  let mut scene = Scene::new();
  scene.renderer = Renderer::with_icon_dirs(vec![dir.to_path_buf()]);
  let name = scene.cx.signal(String::from("picture"));
  let status = scene.cx.signal(ImageStatus::Empty);
  let window = tile(
    &mut scene,
    move || Some(IconSource::Name(name.get())),
    status,
  );
  let buffer = scene.full(&window, 2.0);
  assert_near(buffer.pixel(20, 20), RED, "the middle");
  assert_eq!(status.get(), ImageStatus::Ready);
  name.set(String::from("nowhere"));
  scene.frame(&window);
  let logs = capture_logs(|| {
    scene.full(&window, 2.0);
  });
  assert_eq!(status.get(), ImageStatus::Failed);
  assert!(
    logs.contains(r#"no icon name "nowhere" in the theme"#),
    "{logs}"
  );
}

#[test]
fn a_transition_leaves_one_set_of_pixels_for_another() {
  let mut icons = crate::icons::Icons::with_themes(crate::theme::Themes::new(Vec::new()));
  let (from, to) = (
    columns(),
    IconSource::Pixels(IconPixels::new(1, 1, Rc::from(&[255, 0, 0, 255][..]))),
  );
  let view = |leaving| crabshell_ui::ImageView {
    id: 1,
    source: &to,
    rect: crabshell_ui::Rect::new(0.0, 0.0, 4.0, 4.0),
    fit: Fit::Cover,
    filters: crabshell_ui::ImageFilters::default(),
    playing: true,
    transition: crabshell_ui::ImageTransition::crossfade(crabshell_ui::Transition::new(100)),
    leaving,
    preload: false,
  };
  icons.image(&view(None), (4, 4), 1.0);
  icons.end_frame();
  let drawn = icons.image(&view(Some((&from, 0.5))), (4, 4), 1.0);
  assert!(
    matches!(
      drawn,
      Some(crate::icons::Drawn::Two {
        from: Some(_),
        t: 0.5,
        ..
      })
    ),
    "both pictures drawn"
  );
}

#[test]
fn a_gone_images_pixels_leave_the_cache() {
  let mut scene = Scene::new();
  let data: Rc<[u8]> = Rc::from(vec![255; 512 * 512 * 4]);
  // A strong count here would be the config still holding the pixels.
  let weak = Rc::downgrade(&data);
  let pixels = IconSource::Pixels(IconPixels::new(512, 512, data));
  let source = scene.cx.signal(Some(pixels));
  let status = scene.cx.signal(ImageStatus::Empty);
  let window = tile(&mut scene, move || source.get(), status);
  scene.full(&window, 1.0);
  assert_eq!(status.get(), ImageStatus::Ready);
  assert!(
    scene.renderer.cached_bytes() > 512 * 512 * 4,
    "counts the bytes"
  );
  source.set(None);
  scene.frame(&window);
  scene.full(&window, 1.0);
  assert_eq!(weak.strong_count(), 0, "the image let go of them");
  drop(window);
  let other = scene.window(scene.panel().child(Row::new()), 20.0, 20.0);
  for _ in 0..3 {
    scene.full(&other, 1.0);
  }
  assert_eq!(weak.strong_count(), 0, "nothing holds the pixels");
  assert!(scene.renderer.cached_bytes() < 512 * 512 * 4);
}

/// Pixel art keeps hard edges at every scale: each drawn pixel is a
/// palette color or the background, never a blend of them, and as an
/// icon every cell is the same whole number of pixels.
#[test]
fn pixel_art_draws_hard_edged_whole_cells() {
  const ART: &[&str] = &["r.r", ".r.", "r.r"];
  const PALETTE: &[(char, crabshell_ui::Color)] = &[('r', crabshell_ui::Color::rgb(255, 0, 0))];
  for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
    let mut scene = Scene::new();
    let panel = scene.panel().child(
      Row::new()
        .align(Align::Start)
        .child(crabshell_ui::Icon::new(IconSource::pixels(ART, PALETTE)).size(10))
        .child(
          Image::from_source(Some(IconSource::pixels(ART, PALETTE)))
            .width(20)
            .height(14),
        ),
    );
    let window = scene.window(panel, 40.0, 20.0);
    let buffer = scene.full(&window, scale);
    let mut red_runs = std::collections::BTreeSet::new();
    for y in 0..buffer.height {
      let mut run = 0;
      for x in 0..buffer.width {
        let pixel = buffer.pixel(x, y);
        assert!(
          pixel == RED || pixel[3] == 0,
          "a blended pixel {pixel:?} at {x}, {y} at scale {scale}"
        );
        let icon = (x as f32) < 10.0 * scale;
        if pixel == RED {
          run += 1;
        } else if run > 0 {
          if icon {
            red_runs.insert(run);
          }
          run = 0;
        }
      }
    }
    assert_eq!(
      red_runs.len(),
      1,
      "uneven icon cells at {scale}: {red_runs:?}"
    );
  }
}

/// Raw tray pixmaps drawn through `Image::filters` at every scale: tinted,
/// grayscale, pixelated, halftoned, dithered, and refused past the 512 px cap.
#[test]
fn filtered_tray_pixmaps_draw_at_every_scale_and_keep_size_caps() {
  // 16x16 colorful gradient ARGB pixmap, like an app's StatusNotifierItem icon.
  let data: Vec<u8> = (0..16_u32 * 16)
    .flat_map(|index| {
      let (x, y) = (index % 16, index / 16);
      [255, (x * 16) as u8, (240 - y * 15) as u8, 80]
    })
    .collect();
  let source = IconSource::Pixels(IconPixels::new(16, 16, Rc::from(data)));

  for scale in [1.0_f32, 1.25, 1.5, 1.75, 2.0] {
    let side = (16.0 * scale).round() as u32;
    let draw = |filters: ImageFilters| {
      let mut scene = Scene::new();
      let image = Image::from_source(Some(source.clone()))
        .width(16)
        .height(16)
        .fit(Fit::Contain)
        .playing(false)
        .filters(filters);
      let window = scene.window(scene.panel().child(image), 16.0, 16.0);
      scene.full(&window, scale)
    };

    // Tint paints every opaque pixel white.
    let tinted = draw(ImageFilters::new().tint(Color::rgb(255, 255, 255)));
    assert_eq!((tinted.width, tinted.height), (side, side));
    for y in 0..side {
      for x in 0..side {
        assert_eq!(
          tinted.pixel(x, y),
          [255, 255, 255, 255],
          "tinted at ({x}, {y}) scale {scale}"
        );
      }
    }

    // Saturation 0 turns every pixel gray (r == g == b).
    let gray = draw(ImageFilters::new().saturation(0.0));
    let plain = draw(ImageFilters::new());
    assert_ne!(gray.pixels, plain.pixels, "grayscale changes colors");
    for y in 0..side {
      for x in 0..side {
        let p = gray.pixel(x, y);
        assert!(
          p[0] == p[1] && p[1] == p[2],
          "not gray {p:?} at ({x}, {y}) scale {scale}"
        );
      }
    }

    // Pixelate groups every scaled 4 px block to one color.
    let block = (4.0 * scale).round() as u32;
    let pixelated = draw(ImageFilters::new().pixelate(4.0));
    let first = pixelated.pixel(0, 0);
    for y in 0..block {
      for x in 0..block {
        assert_eq!(
          pixelated.pixel(x, y),
          first,
          "block mismatch at ({x}, {y}) scale {scale}"
        );
      }
    }

    // Halftone leaves transparent space between dots and draws dots inside cells.
    let dotted = draw(
      ImageFilters::new()
        .saturation(0.0)
        .contrast(1.5)
        .halftone(4.0),
    );
    let mut clear = 0;
    let mut drawn = 0;
    for y in 0..side {
      for x in 0..side {
        let a = dotted.pixel(x, y)[3];
        if a == 0 {
          clear += 1;
        } else if a > 128 {
          drawn += 1;
        }
      }
    }
    assert!(
      clear > 0 && drawn > 0,
      "expected halftone dots and gaps at scale {scale}: clear={clear}, drawn={drawn}"
    );

    // Dither to 2 levels leaves every channel at 0 or 255.
    let dithered = draw(ImageFilters::new().dither(2).dither_mode(Dither::Diffuse));
    for y in 0..side {
      for x in 0..side {
        let p = dithered.pixel(x, y);
        assert!(
          p[..3].iter().all(|&c| c == 0 || c == 255),
          "dithered channel not 0 or 255: {p:?} at scale {scale}"
        );
      }
    }
  }

  // Oversized tray pixmaps are still refused through `Image::filters`.
  let mut scene = Scene::new();
  let huge = IconSource::Pixels(IconPixels::new(513, 1, Rc::from(vec![255; 513 * 4])));
  let image = Image::from_source(Some(huge))
    .width(16)
    .height(16)
    .fit(Fit::Contain)
    .playing(false)
    .filters(ImageFilters::new().pixelate(2.0));
  let window = scene.window(scene.panel().child(image), 16.0, 16.0);
  let logs = capture_logs(|| {
    let buffer = scene.full(&window, 1.0);
    assert!(buffer.pixels.iter().all(|&b| b == 0), "nothing drawn");
  });
  assert!(
    logs.contains("513x1 pixels are larger than 512 a side"),
    "{logs}"
  );
}

#[test]
fn blurred_raw_pixels_are_made_on_the_worker_and_small_plain_ones_at_once() {
  let data: Rc<[u8]> = Rc::from((0..64 * 64 * 4).map(|at| at as u8).collect::<Vec<_>>());
  let build = |scene: &mut Scene, data: Rc<[u8]>, side: u32, blur: f32| {
    let image = Image::from_source(IconSource::Pixels(IconPixels::new(64, 64, data)))
      .width(side)
      .height(side)
      .fit(Fit::Cover)
      .blur(blur);
    let row = Row::new().align(Align::Start).child(image);
    scene.window(scene.panel().child(row), side as f32, side as f32)
  };
  let mut scene = Scene::new();
  scene.renderer.decode_off_thread();
  let small = build(&mut scene, Rc::clone(&data), 40, 0.0);
  scene.full(&small, 1.0);
  assert!(!scene.renderer.decoding(), "in the first frame");

  for (side, blur) in [(40, 6.0), (300, 0.0)] {
    let window = build(&mut scene, Rc::clone(&data), side, blur);
    let mut history = crate::DamageHistory::new();
    let mut buffer = super::Buffer::new(&window, 1.0);
    scene.draw(&window, &mut history, &mut buffer);
    assert!(scene.renderer.decoding(), "{side}: sent to the worker");
    assert!(scene.renderer.waits_for_pictures());
    // Drawn again meanwhile, it waits for the same job.
    scene.full(&window, 1.0);
    let ids = super::wait(&mut scene);
    assert_eq!(ids.len(), 1, "{side}");
    assert!(!scene.renderer.decoding());
    assert!(window.repaint_image(ids[0]));
    scene.draw(&window, &mut history, &mut buffer);
    let at_once = build(&mut Scene::new(), Rc::clone(&data), side, blur);
    assert!(
      buffer.pixels == Scene::new().full(&at_once, 1.0).pixels,
      "{side}: as made at once"
    );
  }
  assert_eq!(scene.renderer.decoded_off_thread(), 2);
}

#[test]
fn raw_pixels_shown_at_a_new_size_draw_stretched_while_the_worker_makes_them() {
  let mut scene = Scene::new();
  scene.renderer.decode_off_thread();
  let side = scene.cx.signal(300);
  let pixels = IconPixels::new(2, 2, Rc::from([255, 200, 0, 0].repeat(4)));
  let image = Image::from_source(IconSource::Pixels(pixels))
    .width(move || side.get())
    .height(300)
    .fit(Fit::Fill);
  let row = Row::new().align(Align::Start).child(image);
  let window = scene.window(scene.panel().child(row), 500.0, 300.0);
  scene.full(&window, 1.0);
  super::wait(&mut scene);
  // Two sizes on the way to the last: the first one's job is left.
  scene.renderer.decoder().hold();
  for width in [400, 500] {
    side.set(width);
    scene.frame(&window);
    let buffer = scene.full(&window, 1.0);
    assert_near(buffer.pixel(390, 150), [200, 0, 0, 255], "stretched");
  }
  scene.renderer.decoder().release();
  while scene.renderer.decoding() {
    super::wait(&mut scene);
  }
  assert_eq!(scene.renderer.decoded_off_thread(), 2, "one job was left");
}
