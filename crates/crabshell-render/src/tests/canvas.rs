//! Canvases: their goldens, repaints after a change, and drawing through
//! opacity, clip and transform layers.

use crabshell_reactive::Signal;
use crabshell_ui::{
  Align, Canvas, Cap, Color, Gradient, Join, PanelWindow, Path, Point, Rect, Row, Stack, Stroke,
  Style,
};

use super::{Buffer, Scene, assert_golden};
use crate::DamageHistory;

const BACKGROUND: Style = Style::new().background(Color::hex("#1e1e2e"));
const TRACK: Color = Color::hex("#45475a");
const GREEN: Color = Color::hex("#a6e3a1");
const BLUE: Color = Color::hex("#89b4fa");
const PEACH: Color = Color::hex("#fab387");

/// A progress ring at `progress` of a turn: a track and an arc from 12
/// o'clock with round caps, inset so the caps stay inside the box.
fn ring(progress: Signal<f32>) -> Canvas {
  Canvas::new(move |pen| {
    let size = pen.size();
    let middle = Point::new(size.width / 2.0, size.height / 2.0);
    let radius = size.width.min(size.height) / 2.0 - 4.0;
    pen.stroke(&Path::circle(middle, radius), &Stroke::new(4.0, TRACK));
    let arc = Path::new().arc(middle, radius, -90.0, 360.0 * progress.get());
    pen.stroke(&arc, &Stroke::new(4.0, GREEN).cap(Cap::Round));
  })
  .style(Style::new().width(36.0).height(36.0))
}

/// The points of a small graph across `width`, for `samples`.
fn points(samples: &[f32], width: f32, height: f32) -> Vec<Point> {
  let step = width / (samples.len() - 1) as f32;
  samples
    .iter()
    .enumerate()
    .map(|(i, sample)| Point::new(i as f32 * step, height * (1.0 - sample)))
    .collect()
}

/// A filled graph with a gradient under a line through `samples`.
fn graph(samples: Signal<Vec<f32>>) -> Canvas {
  Canvas::new(move |pen| {
    let size = pen.size();
    let points = points(&samples.get(), size.width, size.height);
    let line = points[1..]
      .iter()
      .fold(Path::new().move_to(points[0]), |path, &p| path.line_to(p));
    let area = line
      .clone()
      .line_to(Point::new(size.width, size.height))
      .line_to(Point::new(0.0, size.height))
      .close();
    pen.fill(
      &area,
      Gradient::linear(
        180.0,
        Color::rgba(0x89, 0xb4, 0xfa, 0xc0),
        Color::rgba(0x89, 0xb4, 0xfa, 0),
      ),
    );
    pen.stroke(&line, &Stroke::new(1.5, BLUE).join(Join::Round));
  })
  .style(Style::new().width(80.0).height(36.0))
}

/// A dashed polyline with square caps and bevelled corners, and a cubic
/// and a quadratic curve dashed with round caps.
fn dashes() -> Canvas {
  Canvas::new(|pen| {
    let zigzag = Path::new()
      .move_to(Point::new(4.0, 30.0))
      .line_to(Point::new(16.0, 6.0))
      .line_to(Point::new(28.0, 30.0))
      .line_to(Point::new(40.0, 6.0));
    let dashed = Stroke::new(2.0, PEACH)
      .cap(Cap::Square)
      .join(Join::Bevel)
      .dash(&[5.0, 3.0], 1.0);
    pen.stroke(&zigzag, &dashed);
    let curves = Path::new()
      .move_to(Point::new(46.0, 30.0))
      .cubic_to(
        Point::new(50.0, 0.0),
        Point::new(60.0, 40.0),
        Point::new(64.0, 8.0),
      )
      .quad_to(Point::new(70.0, 0.0), Point::new(76.0, 30.0));
    pen.stroke(
      &curves,
      &Stroke::new(2.0, GREEN)
        .cap(Cap::Round)
        .dash(&[0.0, 4.0], 0.0),
    );
  })
  .style(Style::new().width(80.0).height(36.0))
}

/// A rounded canvas whose ellipse reaches past its box, cut to its
/// corners, inside a translucent, turned stack.
fn layered() -> Stack {
  Stack::new()
    .style(Style::new().opacity(0.6).rotate(12.0))
    .child(
      Canvas::new(|pen| {
        pen.fill(&Path::ellipse(Point::new(18.0, 18.0), 26.0, 12.0), PEACH);
        pen.fill(
          &Path::rounded_rect(Rect::new(8.0, 8.0, 20.0, 20.0), 4.0),
          BLUE,
        );
      })
      .style(
        Style::new()
          .width(36.0)
          .height(36.0)
          .radius(10.0)
          .border(1.0, GREEN),
      ),
    )
}

fn panel(scene: &Scene) -> PanelWindow {
  let progress = scene.cx.signal(0.7_f32);
  let samples = scene
    .cx
    .signal(vec![0.2, 0.5, 0.35, 0.8, 0.6, 0.9, 0.4, 0.55]);
  scene.panel().style(BACKGROUND).child(
    Row::new()
      .padding(4, 6)
      .gap(8)
      .align(Align::Center)
      .child(ring(progress))
      .child(graph(samples))
      .child(dashes())
      .child(layered()),
  )
}

/// A progress ring with round caps, a filled graph with a gradient, a
/// dashed polyline and curves, and a canvas cut to its rounded box inside
/// an opacity and transform layer.
#[test]
fn canvases() {
  for (scale, suffix) in [(1.0, "1x"), (1.5, "1.5x"), (2.0, "2x")] {
    let mut scene = Scene::new();
    let panel = panel(&scene);
    let window = scene.window(panel, 270.0, 44.0);
    let buffer = scene.full(&window, scale);
    assert_golden(&format!("canvas@{suffix}"), &buffer);
  }
}

#[test]
fn a_canvas_redrawn_after_a_change_matches_a_fresh_draw() {
  for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
    let mut scene = Scene::new();
    let progress = scene.cx.signal(0.3_f32);
    let samples = scene.cx.signal(vec![0.1, 0.9, 0.3]);
    // The graph spans the tile edge at 64 buffer pixels.
    let panel = scene.panel().style(BACKGROUND).child(
      Row::new()
        .padding(4, 6)
        .gap(8)
        .align(Align::Center)
        .child(ring(progress))
        .child(graph(samples))
        .child(layered()),
    );
    let window = scene.window(panel, 200.0, 44.0);
    let mut history = DamageHistory::new();
    let mut buffer = Buffer::new(&window, scale);
    scene.draw(&window, &mut history, &mut buffer);

    progress.set(0.85);
    samples.set(vec![0.7, 0.2, 0.6, 0.4]);
    scene.frame(&window);
    let damage = window.take_damage();
    let canvases = [
      super::node_at(window.view().root(), &[0, 0]).bounds(),
      super::node_at(window.view().root(), &[0, 1]).bounds(),
    ];
    assert_eq!(damage, canvases, "only the two canvases repaint");
    super::repaint::repaint(&mut scene, &window, &damage, &mut history, &mut buffer);
    let full = scene.full(&window, scale);
    assert!(buffer.pixels == full.pixels, "at {scale}");
  }
}

#[test]
fn a_canvas_draws_only_inside_its_box() {
  let mut scene = Scene::new();
  let canvas = Canvas::new(|pen| {
    pen.fill(&Path::rect(Rect::new(-50.0, -50.0, 200.0, 200.0)), BLUE);
  })
  .style(Style::new().width(20.0).height(10.0));
  let panel = scene.panel().child(Row::new().padding(5, 5).child(canvas));
  let window = scene.window(panel, 40.0, 30.0);
  for scale in [1.0, 1.5, 2.0] {
    let buffer = scene.full(&window, scale);
    let px = |x: f32, y: f32| buffer.pixel((x * scale) as u32, (y * scale) as u32);
    assert_eq!(px(10.0, 8.0), [0x89, 0xb4, 0xfa, 255], "inside at {scale}");
    for (x, y) in [(2.0, 8.0), (27.0, 8.0), (10.0, 2.0), (10.0, 17.0)] {
      assert_eq!(px(x, y), [0, 0, 0, 0], "outside at {x}, {y} at {scale}");
    }
  }
}

/// A 400 by 140 canvas of 300 small circles, each filled with a sweep
/// gradient, and stroked with one every other.
fn dots() -> Canvas {
  Canvas::new(|pen| {
    for index in 0..300 {
      let middle = Point::new(
        8.0 + (index % 30) as f32 * 13.0,
        8.0 + (index / 30) as f32 * 13.0,
      );
      let sweep = Gradient::sweep(index as f32, BLUE, PEACH);
      let circle = Path::circle(middle, 5.0);
      pen.fill(&circle, sweep);
      if index % 2 == 0 {
        pen.stroke(&circle, &Stroke::new(1.5, sweep));
      }
    }
  })
  .style(Style::new().width(400.0).height(140.0))
}

#[test]
fn a_canvas_gradient_is_worked_out_only_around_its_path() {
  let mut scene = Scene::new();
  let panel = scene.panel().child(Row::new().padding(4, 4).child(dots()));
  let window = scene.window(panel, 408.0, 148.0);
  let before = scene.renderer.gradient_pixels();
  scene.full(&window, 2.0);
  let worked = scene.renderer.gradient_pixels() - before;
  // Each circle is 20 pixels across at scale 2, its stroke a little
  // more: 450 paths of at most 32 by 32 pixels with the margins, where
  // the whole canvas's box in each tile would be thousands of times more.
  assert!(worked > 0 && worked <= 450 * 32 * 32, "{worked} pixels");
}

/// How long a full draw of [`dots`] takes at scale 2, at best. Run it in
/// a release build:
/// `cargo test --release -p crabshell-render --lib time_a_canvas_of_gradient_dots -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement, not a check"]
fn time_a_canvas_of_gradient_dots() {
  let mut scene = Scene::new();
  let panel = scene.panel().child(Row::new().padding(4, 4).child(dots()));
  let window = scene.window(panel, 408.0, 148.0);
  let fastest = (0..10)
    .map(|_| {
      let start = std::time::Instant::now();
      scene.full(&window, 2.0);
      start.elapsed()
    })
    .min()
    .expect("a draw");
  println!(
    "{:.1} ms a full draw at scale 2",
    fastest.as_secs_f64() * 1000.0
  );
}

/// A full-screen frame like a desktop shell's: the screen's edge with a
/// rounded hole and a drawer `open` of 300 pixels out of its top edge,
/// under eight soft stroked shadows of its inner outline.
pub(super) fn frame(open: Signal<f32>) -> Canvas {
  Canvas::new(move |pen| {
    let size = pen.size();
    let drawer = 300.0 * open.get();
    let (left, top, right, bottom) = (12.0, 12.0, size.width - 12.0, size.height - 12.0);
    let (middle, half, round) = (size.width / 2.0, 260.0, 18.0);
    let inner = Path::new()
      .move_to(Point::new(left + round, top))
      .line_to(Point::new(middle - half - round, top))
      .cubic_to(
        Point::new(middle - half, top),
        Point::new(middle - half, top + drawer),
        Point::new(middle - half + round, top + drawer),
      )
      .line_to(Point::new(middle + half - round, top + drawer))
      .cubic_to(
        Point::new(middle + half, top + drawer),
        Point::new(middle + half, top),
        Point::new(middle + half + round, top),
      )
      .line_to(Point::new(right - round, top))
      .arc(Point::new(right - round, top + round), round, -90.0, 90.0)
      .line_to(Point::new(right, bottom - round))
      .arc(Point::new(right - round, bottom - round), round, 0.0, 90.0)
      .line_to(Point::new(left + round, bottom))
      .arc(Point::new(left + round, bottom - round), round, 90.0, 90.0)
      .line_to(Point::new(left, top + round))
      .arc(Point::new(left + round, top + round), round, 180.0, 90.0)
      .close();
    for step in 1..=8 {
      let shadow = Color::rgba(0, 0, 0, 12);
      pen.stroke(
        &inner,
        &Stroke::new(3.0 * step as f32, shadow).join(Join::Round),
      );
    }
    pen.stroke(&inner, &Stroke::new(2.0, BLUE).join(Join::Round));
  })
  .style(Style::new().width(1920.0).height(1080.0))
}

#[test]
fn a_canvas_is_prepared_once_a_draw_whatever_its_tiles() {
  let mut scene = Scene::new();
  let open = scene.cx.signal(0.5_f32);
  let panel = scene.panel().child(frame(open));
  let window = scene.window(panel, 1920.0, 1080.0);
  let before = scene.renderer.canvas_paths();
  scene.full(&window, 2.0);
  // Nine strokes, over 2040 tiles at scale 2.
  assert_eq!(scene.renderer.canvas_paths() - before, 9);
}

/// How long [`frame`] takes to draw at scales 1 and 2: whole, and as its
/// drawer opens frame by frame into one buffer, the median and slowest.
/// Run it in a release build:
/// `cargo test --release -p crabshell-render --lib time_a_full_screen_canvas -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement, not a check"]
fn time_a_full_screen_canvas() {
  for scale in [1.0, 2.0] {
    let mut scene = Scene::new();
    let open = scene.cx.signal(0.0_f32);
    let panel = scene.panel().child(frame(open));
    let window = scene.window(panel, 1920.0, 1080.0);
    let whole = (0..5)
      .map(|_| {
        let start = super::cpu_time();
        scene.full(&window, scale);
        (super::cpu_time() - start).as_secs_f64() * 1000.0
      })
      .fold(f64::INFINITY, f64::min);
    let mut history = DamageHistory::new();
    let mut buffer = Buffer::new(&window, scale);
    scene.draw(&window, &mut history, &mut buffer);
    let mut times: Vec<f64> = (1..=30)
      .map(|step| {
        open.set(step as f32 / 30.0);
        scene.frame(&window);
        let start = super::cpu_time();
        scene.draw(&window, &mut history, &mut buffer);
        (super::cpu_time() - start).as_secs_f64() * 1000.0
      })
      .collect();
    times.sort_by(f64::total_cmp);
    println!(
      "scale {scale}: {whole:.1} ms whole, opening {:.1} ms median, {:.1} ms slowest",
      times[times.len() / 2],
      times[times.len() - 1]
    );
  }
}

#[test]
fn a_prepared_stroke_draws_as_tiny_skia_strokes_it() {
  let path = Path::new()
    .move_to(Point::new(3.0, 4.0))
    .cubic_to(
      Point::new(20.0, 2.0),
      Point::new(4.0, 26.0),
      Point::new(27.0, 24.0),
    )
    .line_to(Point::new(6.0, 28.0));
  // Around a pixel wide, where tiny-skia switches to hairlines, at every
  // scale, solid and dashed.
  for width in [0.0, 0.5, 0.75, 0.8, 1.0, 1.2, 1.5, 3.0] {
    for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
      for dash in [&[][..], &[4.0, 2.0][..]] {
        let stroke = Stroke::new(width, BLUE).join(Join::Round).dash(dash, 1.0);
        let op = crabshell_ui::CanvasOp::Stroke(path.clone(), stroke);
        let at = tiny_skia::Transform::from_row(scale, 0.0, 0.0, scale, 1.0, 2.0);
        let (prepared, straight) = crate::draw::canvas::stroked_both_ways(&op, at, 72);
        assert!(
          prepared == straight,
          "width {width} at scale {scale}, dashes {dash:?}"
        );
      }
    }
  }
}

#[test]
fn a_canvas_tile_fills_only_the_pieces_in_its_rows() {
  let mut scene = Scene::new();
  let open = scene.cx.signal(0.5_f32);
  let panel = scene.panel().child(frame(open));
  let window = scene.window(panel, 1920.0, 1080.0);
  scene.full(&window, 2.0);
  let (prepared, filled) = scene.renderer.canvas_verbs();
  // The frame's strokes cover all 2040 tiles at scale 2. Filled whole in
  // each, a verb would be filled 2040 times; cut to each row of tiles,
  // only the long sides and each piece's start reach every row.
  let per_verb = filled as f64 / prepared as f64;
  assert!(
    per_verb < 2040.0 / 2.0,
    "each verb filled {per_verb:.0} times"
  );
}

/// A random path of `contours` pieces of lines and curves over a 300 by
/// 300 area, some closed, from a seed.
fn random_path(seed: &mut u64, contours: usize) -> tiny_skia::Path {
  let mut next = move || {
    *seed = seed
      .wrapping_mul(6_364_136_223_846_793_005)
      .wrapping_add(1_442_695_040_888_963_407);
    ((*seed >> 33) as f32 / (1u64 << 31) as f32) * 300.0
  };
  let mut builder = tiny_skia::PathBuilder::new();
  for contour in 0..contours {
    builder.move_to(next(), next());
    for step in 0..8 {
      match (step + contour) % 3 {
        0 => builder.line_to(next(), next()),
        1 => builder.quad_to(next(), next(), next(), next()),
        _ => builder.cubic_to(next(), next(), next(), next(), next(), next()),
      }
    }
    if contour % 2 == 0 {
      builder.close();
    }
  }
  builder.finish().expect("a random path has points")
}

#[test]
fn a_path_cut_to_a_tiles_rows_fills_as_the_whole_path_does() {
  let mut seed = 7;
  let mut cuts = 0;
  for _ in 0..40 {
    let path = random_path(&mut seed, 3);
    for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
      // Tiles across the path and past it, on and off whole pixels.
      for (tx, ty) in [
        (0.0, 0.0),
        (-64.0, -128.0),
        (-192.0, -64.0),
        (-130.5, -300.25),
        (-37.0, -500.0),
        (20.0, -45.75),
      ] {
        let at = tiny_skia::Transform::from_row(scale, 0.0, 0.0, scale, tx, ty);
        let (cut, whole) = crate::draw::canvas::filled_both_ways(&path, at, 64);
        cuts += 1;
        assert!(
          cut == whole,
          "seed {seed} at scale {scale}, tile {tx}, {ty}"
        );
      }
    }
  }
  assert_eq!(cuts, 40 * 5 * 6);
}

/// Canvas shadows: a card's soft drop shadow under it, a ring's glow, and
/// a wide blur under a pill, which the renderer blurs at a quarter of its
/// resolution, on paper.
pub(super) fn shadows_panel(scene: &Scene) -> PanelWindow {
  let card = Path::rounded_rect(Rect::new(16.0, 18.0, 56.0, 40.0), 8.0);
  let dropped = Path::rounded_rect(Rect::new(16.0, 21.0, 56.0, 40.0), 8.0);
  let ring = Path::circle(Point::new(124.0, 42.0), 18.0);
  let pill = Path::rounded_rect(Rect::new(180.0, 28.0, 84.0, 28.0), 14.0);
  scene
    .panel()
    .style(Style::new().background(Color::hex("#f3e9dc")))
    .child(
      Canvas::new(move |pen| {
        pen.shadow(&dropped, 6.0, Color::rgba(0x2b, 0x1a, 0x16, 120));
        pen.fill(&card, Color::hex("#ffffff"));
        pen.shadow(&ring, 4.0, BLUE);
        pen.stroke(&ring, &Stroke::new(3.0, Color::hex("#1e66f5")));
        pen.shadow(&pill, 16.0, Color::rgba(0, 0, 0, 160));
        pen.fill(&pill, PEACH);
      })
      .style(Style::new().width(300.0).height(84.0)),
    )
}

/// Shadows blurred at full, half and a quarter of the resolution, at
/// every scale.
#[test]
fn canvas_shadows() {
  for (scale, suffix) in [
    (1.0, "1x"),
    (1.25, "1.25x"),
    (1.5, "1.5x"),
    (1.75, "1.75x"),
    (2.0, "2x"),
  ] {
    let mut scene = Scene::new();
    let panel = shadows_panel(&scene);
    let window = scene.window(panel, 300.0, 84.0);
    let buffer = scene.full(&window, scale);
    assert_golden(&format!("canvas_shadows@{suffix}"), &buffer);
  }
}

/// A shadow is blurred in cells that each read past their edges as far
/// as the blur reaches, so along a long straight edge it shows no seam
/// where the cells and the tiles meet.
#[test]
fn a_canvas_shadow_shows_no_seam_between_its_cells() {
  for scale in [1.0, 1.5, 2.0] {
    for blur in [3.0, 12.0, 40.0] {
      let mut scene = Scene::new();
      let bar = Path::rect(Rect::new(-100.0, 200.0, 1400.0, 100.0));
      let panel = scene.panel().child(
        Canvas::new(move |pen| pen.shadow(&bar, blur, Color::rgb(0, 0, 0)))
          .style(Style::new().width(1200.0).height(400.0)),
      );
      let window = scene.window(panel, 1200.0, 400.0);
      let buffer = scene.full(&window, scale);
      for y in [195.0, 200.0 - blur / 2.0, 210.0, 300.0 + blur] {
        let y = (y * scale) as u32;
        let row: Vec<u8> = (0..buffer.width).map(|x| buffer.pixel(x, y)[3]).collect();
        let (low, high) = (row.iter().min(), row.iter().max());
        assert_eq!(low, high, "row {y} at blur {blur} and scale {scale}");
      }
    }
  }
}

#[test]
fn a_zoomed_canvas_shadow_stays_within_the_layer_limit() {
  let mut scene = Scene::new();
  let bar = Path::rect(Rect::new(0.0, 0.0, 400.0, 400.0));
  let canvas = Canvas::new(move |pen| pen.shadow(&bar, 42.0, Color::rgb(0, 0, 0)))
    .style(Style::new().width(400.0).height(400.0).scale(4.0));
  let window = scene.window(scene.panel().child(canvas), 64.0, 64.0);
  let _ = scene.full(&window, 2.0);
  // A single uncapped zoomed cell at blur 42 * scale 8 (~3084x3084) blows
  // past LAYER_LIMIT (4,194,304 px).
  let layer_pixels = scene.renderer.work().0;
  assert!(
    layer_pixels <= 1 << 22,
    "zoomed canvas shadow allocated {layer_pixels} layer pixels, exceeding LAYER_LIMIT"
  );
}
