//! Canvases: when the paint closure runs, what it records, what that
//! repaints, and what it refuses.

use std::cell::RefCell;
use std::rc::Rc;

use super::{Counter, Harness, capture_logs, node_at};
use crate::{
  Canvas, CanvasOp, Color, Content, FillRule, Paint, Path, PathCommand, Point, Rect, Row,
  ShaderEffect, Size, Stroke, Style, Text, Window,
};

const RED: Color = Color::rgb(255, 0, 0);

#[test]
fn shader_releases_capture_from_a_disposed_context() {
  use crate::{Capture, CaptureFrame, dropped_captures};

  let mut h = Harness::new();
  let before = h.runtime.node_count();
  let source = h.cx.child();
  let capture = Capture::external(&source);
  let rgba: Rc<[u8]> = Rc::from([255, 0, 0, 255]);
  capture.set_frame(Some(CaptureFrame {
    width: 1,
    height: 1,
    logical_width: 1,
    logical_height: 1,
    rgba: Rc::clone(&rgba),
  }));
  let frame = h.cx.memo(move || capture.frame());
  let window = h.window(
    h.panel().child(
      ShaderEffect::liquid_glass()
        .capture(move || frame.get())
        .style(Style::new().width(20.0).height(20.0)),
    ),
    40.0,
    40.0,
  );
  let input_id = || {
    let view = window.view();
    let Content::Shader(shader) = node_at(view.root(), &[0]).content() else {
      panic!("expected a shader");
    };
    shader.capture.map(|input| input.id)
  };
  let id = input_id().expect("the shader shows the frame");
  window.take_damage();
  dropped_captures();

  source.owner().dispose();
  h.runtime.flush();
  assert_eq!(input_id(), None);
  assert!(window.has_damage());
  assert!(!window.needs_layout());
  assert_eq!(dropped_captures(), [id]);
  assert_eq!(Rc::strong_count(&rgba), 1);
  drop(window);
  assert_eq!(h.runtime.node_count(), before + 1, "only the memo remains");
}

#[test]
fn the_platform_repaints_one_shader_by_its_id() {
  let mut h = Harness::new();
  let shown = h.cx.signal(true);
  let opacity = h.cx.signal(1.0);
  let present = h.cx.signal(true);
  let shader = || ShaderEffect::liquid_glass();
  let size = || Style::new().width(20.0).height(20.0);
  let row = Row::new()
    .child(shader().style(size()))
    .child(
      shader()
        .style(move || size().opacity(opacity.get()))
        .visible(move || shown.get()),
    )
    .child_when(move || present.get(), move |_| shader().style(size()));
  let window = h.window(h.panel().child(row), 200.0, 30.0);
  let id = |index: usize| {
    let view = window.view();
    let Content::Shader(shader) = node_at(view.root(), &[0, index]).content() else {
      panic!("expected a shader");
    };
    shader.id
  };
  let (first, second, third) = (id(0), id(1), id(2));
  let rect = super::rect_at(&window, &[0, 0]);
  window.take_damage();

  assert!(window.repaint_image(first));
  assert_eq!(window.take_damage(), vec![rect]);
  assert!(!window.needs_layout());

  // An image's id is a small number, never the node in that slot.
  assert!(!window.repaint_image(first & u64::from(u32::MAX)));
  // Another widget's node, or one of a tree with more nodes.
  assert!(!window.repaint_image(first - 1));
  assert!(!window.repaint_image(first + 1000));
  // At opacity 0, hidden or removed.
  opacity.set(0.0);
  h.frame(&window);
  window.take_damage();
  assert!(!window.repaint_image(second));
  opacity.set(1.0);
  shown.set(false);
  h.frame(&window);
  window.take_damage();
  assert!(!window.repaint_image(second));
  assert!(window.repaint_image(third));
  present.set(false);
  h.frame(&window);
  window.take_damage();
  assert!(!window.repaint_image(third));
  assert!(!window.has_damage());
}

#[test]
fn shader_capture_is_paint_only_and_panicking_binding_keeps_the_last_frame() {
  use crate::{Capture, CaptureFrame, dropped_captures, wanted_captures};

  let mut h = Harness::new();
  let capture = Capture::external(&h.cx);
  let boom = h.cx.signal(false);
  let crop_boom = h.cx.signal(false);
  let crop = h.cx.signal(None);
  let before = h.runtime.node_count();
  let window = h.window(
    h.panel().child(
      ShaderEffect::liquid_glass()
        .capture(move || {
          assert!(!boom.get(), "capture binding panicked");
          capture.frame()
        })
        .capture_crop(move || {
          assert!(!crop_boom.get(), "crop binding panicked");
          crop.get()
        })
        .style(Style::new().width(50.0).height(30.0)),
    ),
    100.0,
    40.0,
  );
  window.take_damage();

  let shown = || {
    let view = window.view();
    let Content::Shader(shader) = node_at(view.root(), &[0]).content() else {
      panic!("expected a shader");
    };
    shader
      .capture
      .map(|input| (input.frame.clone(), input.crop))
  };
  assert_eq!(shown(), None);
  let frame = CaptureFrame {
    width: 2,
    height: 1,
    logical_width: 2,
    logical_height: 1,
    rgba: Rc::from([255, 0, 0, 255, 0, 0, 255, 255]),
  };
  capture.set_frame(Some(frame.clone()));
  h.runtime.flush();
  assert_eq!(shown(), Some((frame.clone(), None)));
  assert!(!window.needs_layout());
  let bounds = node_at(window.view().root(), &[0]).bounds();
  assert_eq!(window.take_damage(), [bounds]);
  capture.set_frame(Some(frame.clone()));
  h.runtime.flush();
  assert!(!window.has_damage(), "identical pixels stay asleep");
  assert!(wanted_captures().is_empty());
  assert!(window.captures().is_empty());
  assert!(!crate::animating());

  let area = Some(Rect::new(1.0, 0.0, 1.0, 1.0));
  let logs = capture_logs(|| {
    boom.set(true);
    crop.set(area);
    h.runtime.flush();
  });
  assert!(
    logs.contains("PanelWindow[DP-1]/ShaderEffect.capture"),
    "{logs}"
  );
  assert_eq!(shown(), Some((frame.clone(), area)));
  assert!(window.has_damage(), "the crop binding still repaints");
  assert!(!window.needs_layout());
  window.take_damage();
  let logs = capture_logs(|| {
    crop_boom.set(true);
    h.runtime.flush();
  });
  assert!(
    logs.contains("PanelWindow[DP-1]/ShaderEffect.capture_crop"),
    "{logs}"
  );
  assert_eq!(shown(), Some((frame, area)));
  assert!(!window.has_damage());

  dropped_captures();
  drop(window);
  assert_eq!(dropped_captures().len(), 1);
  assert_eq!(h.runtime.node_count(), before);
}

/// What the canvas at `path` drew at its last good run.
fn ops(window: &Window, path: &[usize]) -> Vec<CanvasOp> {
  match node_at(window.view().root(), path).content() {
    Content::Canvas(canvas) => canvas.ops.to_vec(),
    _ => panic!("no canvas at {path:?}"),
  }
}

/// A square path `side` wide at the corner.
fn square(side: f32) -> Path {
  Path::rect(Rect::new(0.0, 0.0, side, side))
}

#[test]
fn the_paint_runs_once_laid_out_and_again_only_when_its_size_changes() {
  let mut h = Harness::new();
  let runs = Counter::default();
  let sizes = Rc::new(RefCell::new(Vec::new()));
  let width = h.cx.signal(40.0_f32);
  let sibling = h.cx.signal(RED);
  let (counted, seen) = (runs.clone(), Rc::clone(&sizes));
  let row = Row::new()
    .child(Row::new().style(move || Style::new().width(10.0).background(sibling.get())))
    .child(
      Canvas::new(move |pen| {
        counted.hit();
        seen.borrow_mut().push(pen.size());
        pen.fill(&square(4.0), RED);
      })
      .style(move || Style::new().width(width.get()).height(20.0)),
    );
  let window = Window::new(&h.cx, h.panel().child(row));
  window.set_size(Size::new(200.0, 30.0));
  h.runtime.flush();
  assert_eq!(runs.get(), 0, "it waits for its size");
  window.layout(&mut h.text);
  assert_eq!(*sizes.borrow(), [Size::new(40.0, 20.0)]);
  assert_eq!(ops(&window, &[0, 1]).len(), 1, "drawn by the first layout");

  // A sibling's paint change lays nothing out and leaves the canvas be.
  sibling.set(Color::rgb(0, 0, 255));
  h.frame(&window);
  assert_eq!(runs.get(), 1);
  // Nor does a layout that keeps its size.
  window.set_size(Size::new(300.0, 30.0));
  h.frame(&window);
  assert_eq!(runs.get(), 1);

  width.set(60.0);
  h.frame(&window);
  assert_eq!(
    *sizes.borrow(),
    [Size::new(40.0, 20.0), Size::new(60.0, 20.0)]
  );
}

#[test]
fn shader_effect_prop_updates_only_paint_and_panics_are_contained_and_disposed() {
  let mut h = Harness::new();
  let progress = h.cx.signal(0.1_f32);
  let boom = h.cx.signal(false);
  let before = h.runtime.node_count();
  let panel = h.panel().child(
    Row::new().child(
      ShaderEffect::ink_ripple()
        .progress(move || {
          if boom.get() {
            panic!("shader prop exploded");
          }
          progress.get()
        })
        .style(Style::new().width(50.0).height(30.0)),
    ),
  );
  let window = h.window(panel, 100.0, 40.0);
  window.take_damage();

  // Changing a shader uniform dirties paint without triggering layout.
  progress.set(0.5);
  h.runtime.flush();
  assert!(
    !window.needs_layout(),
    "shader uniform change shouldn't lay out"
  );
  assert!(window.has_damage(), "shader uniform change should repaint");
  window.take_damage();

  // Same value produces no damage and no wakeups.
  progress.set(0.5);
  h.runtime.flush();
  assert!(!window.has_damage());
  assert!(
    !crate::animating(),
    "ShaderEffect must never tick on its own"
  );

  // Panicking binding is caught, logged with widget path, and shell keeps running.
  let logs = capture_logs(|| {
    boom.set(true);
    h.runtime.flush();
  });
  assert!(
    logs.contains("PanelWindow[DP-1]/Row/ShaderEffect[0].progress"),
    "expected widget path in panic log: {logs}"
  );

  drop(window);
  assert_eq!(
    h.runtime.node_count(),
    before,
    "dropping ShaderEffect window must free every reactive node"
  );
  h.cx.owner().dispose();
  assert_eq!(h.runtime.node_count(), 0);
}

#[test]
fn a_signal_the_paint_read_repaints_only_what_the_drawing_changed() {
  let mut h = Harness::new();
  let side = h.cx.signal(4.0_f32);
  let row = Row::new().child(Text::new("label")).child(
    Canvas::new(move |pen| pen.fill(&square(side.get()), RED))
      .style(Style::new().width(30.0).height(20.0)),
  );
  let window = h.window(h.panel().child(row), 200.0, 30.0);
  window.take_damage();

  side.set(8.0);
  h.runtime.flush();
  assert!(!window.needs_layout(), "a drawing is a paint change");
  // The two squares, a pixel past them for their edges' antialiasing,
  // cut to the canvas's box.
  let canvas = node_at(window.view().root(), &[0, 1]).bounds();
  assert_eq!(
    window.take_damage(),
    [Rect::new(canvas.x, canvas.y, 9.0, 9.0)]
  );
  assert_eq!(
    ops(&window, &[0, 1]),
    [CanvasOp::Fill(square(8.0), Paint::Color(RED))]
  );

  // The same drawing again repaints nothing.
  side.update(|_| {});
  h.frame(&window);
  assert!(window.take_damage().is_empty());
}

#[test]
fn an_idle_canvas_records_nothing_again() {
  let mut h = Harness::new();
  let runs = Counter::default();
  let counted = runs.clone();
  let sibling = h.cx.signal(RED);
  let row = Row::new()
    .child(Row::new().style(move || Style::new().width(10.0).background(sibling.get())))
    .child(
      Canvas::new(move |pen| {
        counted.hit();
        pen.fill(&Path::circle(Point::new(10.0, 10.0), 8.0), RED);
      })
      .style(Style::new().width(20.0).height(20.0)),
    );
  let window = h.window(h.panel().child(row), 40.0, 20.0);
  window.take_damage();
  let beside = node_at(window.view().root(), &[0, 0]).bounds();
  for n in 1..20 {
    // A sibling's paint changes, and the window is laid out again at the
    // same size.
    sibling.set(Color::rgb(0, n, 0));
    h.runtime.flush();
    window.layout(&mut h.text);
    assert_eq!(window.take_damage(), [beside], "only the sibling repaints");
  }
  assert_eq!(runs.get(), 1);
}

#[test]
fn the_dash_budget_is_for_the_whole_run() {
  let mut h = Harness::new();
  // Each line cut into 5,000 dashes, 150,000 in all.
  let canvas = Canvas::new(|pen| {
    let line = Path::new()
      .move_to(Point::new(0.0, 0.0))
      .line_to(Point::new(50_000.0, 0.0));
    for _ in 0..30 {
      pen.stroke(&line, &Stroke::new(1.0, RED).dash(&[5.0, 5.0], 0.0));
    }
  });
  let mut window = None;
  let logs = capture_logs(|| window = Some(h.window(h.panel().child(canvas), 20.0, 20.0)));
  assert_eq!(ops(&window.expect("built"), &[0]).len(), 20);
  assert!(logs.contains("more than 100000 dashes"), "{logs}");
}

#[test]
fn a_path_started_without_move_to_counts_its_closes_from_its_start() {
  let mut h = Harness::new();
  // As drawn, each piece starts at (1000, 0) and runs out to near the
  // corner and back: 20,000 pixels in all, so 200,000 dashes.
  let canvas = Canvas::new(|pen| {
    let path = (0..10).fold(Path::new().line_to(Point::new(1000.0, 0.0)), |path, k| {
      path.line_to(Point::new(0.0, k as f32)).close()
    });
    pen.stroke(&path, &Stroke::new(1.0, RED).dash(&[0.05, 0.05], 0.0));
  });
  let mut window = None;
  let logs = capture_logs(|| window = Some(h.window(h.panel().child(canvas), 20.0, 20.0)));
  assert!(ops(&window.expect("built"), &[0]).is_empty(), "{logs}");
}

#[test]
fn a_panicking_paint_is_logged_with_its_path_and_the_last_drawing_stays() {
  let mut h = Harness::new();
  let n = h.cx.signal(0);
  let row = Row::new()
    .child(Text::new(move || format!("n is {}", n.get())))
    .child(
      Canvas::new(move |pen| {
        pen.fill(&square(4.0), RED);
        assert!(n.get() != 1, "the canvas fails");
      })
      .style(Style::new().width(10.0).height(10.0)),
    );
  let window = h.window(h.panel().child(row), 200.0, 30.0);
  let drawn = ops(&window, &[0, 1]);
  let logs = capture_logs(|| {
    n.set(1);
    h.frame(&window);
  });
  assert!(
    logs.contains("effect PanelWindow[DP-1]/Row/Canvas[1].paint panicked and is disabled")
      && logs.contains("the canvas fails"),
    "{logs}"
  );
  assert_eq!(ops(&window, &[0, 1]), drawn, "the last good drawing stays");
  n.set(2);
  h.frame(&window);
  let view = window.view();
  let Content::Text(text) = node_at(view.root(), &[0, 0]).content() else {
    panic!("no text");
  };
  assert_eq!(text.content(), "n is 2", "the rest keeps running");
}

#[test]
fn numbers_it_cannot_draw_are_skipped_and_logged_once() {
  let mut h = Harness::new();
  let n = h.cx.signal(0);
  let canvas = Canvas::new(move |pen| {
    n.get();
    pen.fill(&Path::new().line_to(Point::new(f32::NAN, 0.0)), RED);
    pen.fill(&Path::new().line_to(Point::new(1.0e9, 0.0)), RED);
    pen.fill(&Path::new().arc(Point::new(0.0, 0.0), -1.0, 0.0, 90.0), RED);
    pen.stroke(&square(4.0), &Stroke::new(f32::INFINITY, RED));
    pen.stroke(&square(4.0), &Stroke::new(-1.0, RED));
    pen.stroke(&square(4.0), &Stroke::new(1.0, RED).dash(&[0.0, 0.0], 0.0));
    pen.stroke(&square(4.0), &Stroke::new(1.0, RED).dash(&[2.0, -1.0], 0.0));
    pen.stroke(&square(4.0), &Stroke::new(1.0, RED).dash(&[2.0], f32::NAN));
    // Ten million dashes along a long line.
    let long = Path::new()
      .move_to(Point::new(0.0, 0.0))
      .line_to(Point::new(1.0e6, 0.0));
    pen.stroke(&long, &Stroke::new(1.0, RED).dash(&[0.05, 0.05], 0.0));
    // A width of 0 draws nothing, quietly.
    pen.stroke(&square(4.0), &Stroke::new(0.0, RED));
    pen.fill(&square(2.0), RED);
  });
  let mut window = None;
  let logs = capture_logs(|| window = Some(h.window(h.panel().child(canvas), 20.0, 20.0)));
  let window = window.expect("built");
  assert_eq!(
    ops(&window, &[0]),
    [CanvasOp::Fill(square(2.0), Paint::Color(RED))]
  );
  assert_eq!(
    logs.matches("PanelWindow[DP-1]/Canvas.paint drew").count(),
    1,
    "{logs}"
  );
  assert!(logs.contains("NaN"), "the first is named: {logs}");
  let again = capture_logs(|| {
    n.set(1);
    h.frame(&window);
  });
  assert!(!again.contains("drew"), "once per canvas: {again}");
}

#[test]
fn a_runaway_paint_keeps_at_most_16384_commands() {
  let mut h = Harness::new();
  let canvas = Canvas::new(|pen| {
    for _ in 0..10 {
      let zigzag = (0..2_000).fold(Path::new(), |path, x| {
        path.line_to(Point::new(x as f32, (x % 2) as f32))
      });
      pen.stroke(&zigzag, &Stroke::new(1.0, RED));
    }
  });
  let mut window = None;
  let logs = capture_logs(|| window = Some(h.window(h.panel().child(canvas), 20.0, 20.0)));
  assert_eq!(ops(&window.expect("built"), &[0]).len(), 8);
  assert!(logs.contains("more than 16384 path commands"), "{logs}");
}

#[test]
fn an_odd_dash_pattern_is_repeated() {
  let mut h = Harness::new();
  let canvas = Canvas::new(|pen| {
    pen.stroke(
      &square(4.0),
      &Stroke::new(1.0, RED).dash(&[3.0, 1.0, 2.0], 1.0),
    );
  });
  let window = h.window(h.panel().child(canvas), 20.0, 20.0);
  let [CanvasOp::Stroke(_, stroke)] = &ops(&window, &[0])[..] else {
    panic!("one stroke");
  };
  assert_eq!(stroke.dash, [3.0, 1.0, 2.0, 3.0, 1.0, 2.0]);
}

#[test]
fn shapes_are_built_from_plain_commands() {
  assert_eq!(
    Path::rect(Rect::new(1.0, 2.0, 3.0, 4.0)).commands(),
    [
      PathCommand::MoveTo(Point::new(1.0, 2.0)),
      PathCommand::LineTo(Point::new(4.0, 2.0)),
      PathCommand::LineTo(Point::new(4.0, 6.0)),
      PathCommand::LineTo(Point::new(1.0, 6.0)),
      PathCommand::Close,
    ]
  );
  // The radius is held to half the shorter side.
  let pill = Path::rounded_rect(Rect::new(0.0, 0.0, 40.0, 10.0), 50.0);
  assert!(pill.commands().contains(&PathCommand::Arc {
    center: Point::new(35.0, 5.0),
    radius: 5.0,
    start: -90.0,
    sweep: 90.0,
  }));
  assert_eq!(
    Path::rounded_rect(Rect::new(0.0, 0.0, 4.0, 4.0), 0.0),
    Path::rect(Rect::new(0.0, 0.0, 4.0, 4.0))
  );
}

#[test]
fn a_dropped_canvas_frees_everything_it_made() {
  let mut h = Harness::new();
  let empty = h.runtime.node_count();
  let n = h.cx.signal(0);
  let before = h.runtime.node_count();
  let canvas = Canvas::new(move |pen| pen.fill(&square(n.get() as f32), RED));
  let window = h.window(h.panel().child(canvas), 20.0, 20.0);
  assert!(h.runtime.node_count() > before);
  drop(window);
  assert_eq!(h.runtime.node_count(), before);
  assert!(before > empty);
}

#[test]
fn path_length_sample_and_tangent_cover_lines_curves_arcs_and_empty() {
  assert_eq!(Path::new().length(), 0.0);
  assert_eq!(Path::new().sample(0.5), None);
  assert_eq!(Path::new().tangent(0.5), None);

  // Single MoveTo has length 0 and samples at that point.
  let dot = Path::new().move_to(Point::new(7.0, 9.0));
  assert_eq!(dot.length(), 0.0);
  assert_eq!(dot.sample(0.5), Some(Point::new(7.0, 9.0)));

  // Straight horizontal line.
  let line = Path::new()
    .move_to(Point::new(10.0, 20.0))
    .line_to(Point::new(110.0, 20.0));
  assert!((line.length() - 100.0).abs() < 0.01);
  let p = line.sample(0.25).expect("point");
  assert!((p.x - 35.0).abs() < 0.01 && (p.y - 20.0).abs() < 0.01);
  assert!((line.tangent(0.25).expect("angle") - 0.0).abs() < 0.01);

  // Circle of radius 50: circumference ~ 100*pi, quarter-way is bottom (50, 100).
  let circle = Path::circle(Point::new(50.0, 50.0), 50.0);
  let expected_len = 2.0 * std::f32::consts::PI * 50.0;
  assert!(
    (circle.length() - expected_len).abs() < 1.0,
    "got {}",
    circle.length()
  );
  let bottom = circle.sample(0.25).expect("bottom");
  assert!(
    (bottom.x - 50.0).abs() < 1.0 && (bottom.y - 100.0).abs() < 1.0,
    "{bottom:?}"
  );

  // Quadratic and cubic curves stay finite and land on their endpoints.
  let curve = Path::new()
    .move_to(Point::new(0.0, 0.0))
    .quad_to(Point::new(50.0, 100.0), Point::new(100.0, 0.0))
    .cubic_to(
      Point::new(130.0, -50.0),
      Point::new(170.0, 50.0),
      Point::new(200.0, 0.0),
    );
  assert!(curve.length() > 200.0);
  assert_eq!(curve.sample(0.0), Some(Point::new(0.0, 0.0)));
  let end = curve.sample(1.0).expect("end");
  assert!((end.x - 200.0).abs() < 0.01 && end.y.abs() < 0.01);
}

fn arc(center: (f32, f32), radius: f32, start: f32, sweep: f32) -> PathCommand {
  PathCommand::Arc {
    center: Point::new(center.0, center.1),
    radius,
    start,
    sweep,
  }
}

/// Each command's numbers rounded to a thousandth, so arcs worked out with
/// trigonometry compare exactly.
fn rounded(path: &Path) -> Vec<PathCommand> {
  let r = |v: f32| (v * 1000.0).round() / 1000.0 + 0.0;
  let p = |point: Point| Point::new(r(point.x), r(point.y));
  path
    .commands()
    .iter()
    .map(|command| match *command {
      PathCommand::MoveTo(to) => PathCommand::MoveTo(p(to)),
      PathCommand::LineTo(to) => PathCommand::LineTo(p(to)),
      PathCommand::Arc {
        center,
        radius,
        start,
        sweep,
      } => PathCommand::Arc {
        center: p(center),
        radius: r(radius),
        start: r(start),
        sweep: r(sweep),
      },
      other => other,
    })
    .collect()
}

#[test]
fn a_rounded_polygon_rounds_each_corner_with_an_arc_touching_both_edges() {
  let square = [(0.0, 0.0), (40.0, 0.0), (40.0, 40.0), (0.0, 40.0)].map(|(x, y)| Point::new(x, y));
  // Clockwise on screen: each corner turns 90 degrees clockwise.
  assert_eq!(
    rounded(&Path::rounded_polygon(&square, 8.0)),
    [
      arc((8.0, 8.0), 8.0, 180.0, 90.0),
      arc((32.0, 8.0), 8.0, -90.0, 90.0),
      arc((32.0, 32.0), 8.0, 0.0, 90.0),
      arc((8.0, 32.0), 8.0, 90.0, 90.0),
      PathCommand::Close,
    ]
  );
  // Counterclockwise, the arcs sweep the other way.
  let reversed: Vec<Point> = square.iter().rev().copied().collect();
  let first = rounded(&Path::rounded_polygon(&reversed, 8.0))[0];
  assert_eq!(first, arc((8.0, 32.0), 8.0, 180.0, -90.0));
  // A radius too large for the edges shrinks to take half of each.
  let round = Path::rounded_polygon(&square, 100.0);
  assert!((round.length() - 2.0 * std::f32::consts::PI * 20.0).abs() < 0.1);
  // A sharp corner's arc touches its edges `radius / tan(angle / 2)` from it.
  let thin = [(0.0, 0.0), (100.0, 0.0), (0.0, 20.0)].map(|(x, y)| Point::new(x, y));
  let path = Path::rounded_polygon(&thin, 4.0);
  let PathCommand::Arc { center, radius, .. } = path.commands()[1] else {
    panic!("an arc at the sharp corner: {:?}", path.commands());
  };
  assert!((radius - 4.0).abs() < 1e-4);
  assert!(
    (center.y - 4.0).abs() < 1e-3,
    "it touches the top edge: {center:?}"
  );
}

#[test]
fn a_rounded_polygon_keeps_straight_and_unrounded_corners_sharp_and_refuses_bad_points() {
  let p = Point::new;
  // A point on a straight edge, a corner of radius 0 and a repeated point.
  let corners = [
    (p(0.0, 0.0), 6.0),
    (p(20.0, 0.0), 6.0),
    (p(40.0, 0.0), 0.0),
    (p(40.0, 40.0), 6.0),
    (p(40.0, 40.0), 6.0),
    (p(0.0, 40.0), 6.0),
  ];
  let commands = rounded(&Path::rounded_polygon_corners(&corners));
  assert_eq!(commands[1], PathCommand::LineTo(p(20.0, 0.0)));
  assert_eq!(commands[2], PathCommand::LineTo(p(40.0, 0.0)));
  assert_eq!(commands[3], PathCommand::LineTo(p(40.0, 40.0)));
  assert_eq!(commands[4], PathCommand::LineTo(p(40.0, 40.0)));
  assert!(matches!(commands[0], PathCommand::Arc { .. }));
  assert_eq!(commands.last(), Some(&PathCommand::Close));
  // A sharp first corner starts the piece.
  let sharp = Path::rounded_polygon(&[p(0.0, 0.0), p(10.0, 0.0), p(0.0, 10.0)], 0.0);
  assert_eq!(sharp.commands()[0], PathCommand::MoveTo(p(0.0, 0.0)));
  // Two points, or one that isn't finite, give nothing.
  assert!(
    Path::rounded_polygon(&[p(0.0, 0.0), p(1.0, 1.0)], 4.0)
      .commands()
      .is_empty()
  );
  let bad = [p(0.0, 0.0), p(f32::NAN, 0.0), p(0.0, 10.0)];
  assert!(Path::rounded_polygon(&bad, 4.0).commands().is_empty());
  assert!(
    Path::rounded_polygon(&[p(0.0, 0.0), p(9.0, 0.0), p(0.0, 9.0)], f32::NAN)
      .commands()
      .is_empty()
  );
}

#[test]
fn append_adds_the_other_paths_pieces_each_starting_its_own() {
  let p = Point::new;
  let square = Path::rect(Rect::new(0.0, 0.0, 10.0, 10.0));
  let tick = Path::new().move_to(p(1.0, 1.0)).line_to(p(2.0, 2.0));
  let both = square.clone().append(&tick);
  assert_eq!(both.commands()[..5], square.commands()[..]);
  assert_eq!(both.commands()[5..], tick.commands()[..]);
  // A path that starts with an arc, as a rounded polygon does, or with a
  // line, starts a piece where it would alone instead of joining the last.
  let ring =
    Path::circle(p(5.0, 5.0), 4.0).append(&Path::rounded_rect(Rect::new(3.0, 3.0, 4.0, 4.0), 1.0));
  let inner = Path::rounded_polygon(&[p(3.0, 3.0), p(7.0, 3.0), p(7.0, 7.0)], 1.0);
  let joined = rounded(&square.clone().append(&inner));
  let PathCommand::Arc {
    center,
    radius,
    start,
    ..
  } = inner.commands()[0]
  else {
    panic!("a rounded polygon starts with an arc");
  };
  let (sin, cos) = start.to_radians().sin_cos();
  let begin = rounded(&Path::new().move_to(p(center.x + radius * cos, center.y + radius * sin)));
  assert_eq!(joined[5], begin[0]);
  assert_eq!(joined[6..], rounded(&inner)[..]);
  let line = square
    .clone()
    .append(&Path::new().close().line_to(p(3.0, 4.0)));
  assert_eq!(
    line.commands()[5..],
    [
      PathCommand::MoveTo(p(3.0, 4.0)),
      PathCommand::LineTo(p(3.0, 4.0))
    ]
  );
  // An empty path adds nothing, and an empty one takes the other whole.
  assert_eq!(square.clone().append(&Path::new()), square);
  assert_eq!(Path::new().append(&tick), tick);
  assert_eq!(
    ring
      .commands()
      .iter()
      .filter(|c| matches!(c, PathCommand::MoveTo(_)))
      .count(),
    2
  );
}

#[test]
fn a_path_fills_by_the_nonzero_rule_unless_it_says_even_odd() {
  let square = Path::rect(Rect::new(0.0, 0.0, 10.0, 10.0));
  assert_eq!(square.rule(), FillRule::Nonzero);
  let odd = square.clone().fill_rule(FillRule::EvenOdd);
  assert_eq!(odd.rule(), FillRule::EvenOdd);
  assert_eq!(odd.commands(), square.commands());
  // The rule is part of the drawing, so changing it repaints.
  assert_ne!(odd, square);
  // An appended path keeps the rule of the one it is added to.
  assert_eq!(odd.clone().append(&square).rule(), FillRule::EvenOdd);
  assert_eq!(square.append(&odd).rule(), FillRule::Nonzero);
}

/// The wallpaper's outline on a 1920 by 1080 frame, clockwise, with a
/// drawer `open` of its 400 pixels out of the top edge between 560 and
/// 1360.
fn hole(open: f32) -> Path {
  let depth = 6.0 + 400.0 * open;
  [
    (560.0, 6.0),
    (560.0, depth),
    (1360.0, depth),
    (1360.0, 6.0),
    (1914.0, 6.0),
    (1914.0, 1074.0),
    (60.0, 1074.0),
  ]
  .into_iter()
  .fold(
    Path::new().move_to(Point::new(60.0, 6.0)),
    |path, (x, y)| path.line_to(Point::new(x, y)),
  )
  .close()
}

/// A screen-sized canvas: paper around the hole, and its edge stroked
/// `width` wide.
fn frame(h: &mut Harness, open: crabshell_reactive::Signal<f32>, width: f32) -> Window {
  let canvas = Canvas::new(move |pen| {
    let paper = Path::rect(Rect::new(0.0, 0.0, 1920.0, 1080.0));
    pen.fill(&paper, RED);
    pen.stroke(&hole(open.get()), &Stroke::new(width, Color::rgb(0, 0, 0)));
  })
  .style(Style::new().width(1920.0).height(1080.0));
  h.window(h.panel().child(canvas), 1920.0, 1080.0)
}

#[test]
fn a_drawer_moving_on_a_screen_sized_canvas_repaints_only_around_it() {
  let mut h = Harness::new();
  let open = h.cx.signal(0.25_f32);
  let window = frame(&mut h, open, 10.0);
  window.take_damage();

  open.set(0.5);
  h.frame(&window);
  // The drawer's three sides, old and new, as far as a miter reaches,
  // twice the width, and a pixel.
  let reach = 2.0 * 10.0 + 1.0 + 1.0;
  assert_eq!(
    window.take_damage(),
    [Rect::new(
      560.0 - reach,
      0.0,
      800.0 + 2.0 * reach,
      206.0 + reach
    )]
  );
}

#[test]
fn a_new_paint_or_a_dashed_stroke_repaints_the_whole_path() {
  let mut h = Harness::new();
  let color = h.cx.signal(RED);
  let offset = h.cx.signal(0.0_f32);
  let canvas = Canvas::new(move |pen| {
    pen.fill(&square(10.0), color.get());
    let line = Path::new()
      .move_to(Point::new(0.0, 30.0))
      .line_to(Point::new(offset.get(), 30.0))
      .line_to(Point::new(50.0, 30.0));
    pen.stroke(&line, &Stroke::new(2.0, RED).dash(&[4.0, 2.0], 0.0));
  })
  .style(Style::new().width(100.0).height(40.0));
  let window = h.window(h.panel().child(canvas), 100.0, 40.0);
  window.take_damage();

  color.set(Color::rgb(0, 0, 255));
  h.frame(&window);
  assert_eq!(
    window.take_damage(),
    [Rect::new(-1.0, -1.0, 12.0, 12.0).intersect(Rect::new(0.0, 0.0, 100.0, 40.0))]
  );

  // A point moved at the start of a dashed line moves every dash after it.
  offset.set(5.0);
  h.frame(&window);
  let reach = 2.0 * 2.0 + 1.0 + 1.0;
  assert_eq!(
    window.take_damage(),
    [Rect::new(0.0, 30.0 - reach, 50.0 + reach, 2.0 * reach)]
  );
}

#[test]
fn moving_where_a_fill_starts_repaints_back_to_where_it_closes() {
  let mut h = Harness::new();
  let start = h.cx.signal(10.0_f32);
  let canvas = Canvas::new(move |pen| {
    let shape = Path::new()
      .move_to(Point::new(start.get(), 10.0))
      .line_to(Point::new(90.0, 10.0))
      .line_to(Point::new(90.0, 50.0))
      .line_to(Point::new(50.0, 70.0));
    pen.fill(&shape, RED);
  })
  .style(Style::new().width(100.0).height(80.0));
  let window = h.window(h.panel().child(canvas), 100.0, 80.0);
  window.take_damage();

  start.set(20.0);
  h.frame(&window);
  // The first line and the line the fill closes the shape with, from
  // (50, 70) back to the start.
  assert_eq!(window.take_damage(), [Rect::new(9.0, 9.0, 82.0, 62.0)]);
}

#[test]
fn a_turned_canvas_repaints_its_whole_box() {
  let mut h = Harness::new();
  let side = h.cx.signal(4.0_f32);
  let canvas = Canvas::new(move |pen| pen.fill(&square(side.get()), RED))
    .style(Style::new().width(30.0).height(20.0).rotate(10.0));
  let window = h.window(h.panel().child(canvas), 60.0, 60.0);
  window.take_damage();

  side.set(8.0);
  h.frame(&window);
  let canvas = node_at(window.view().root(), &[0]).bounds();
  assert_eq!(window.take_damage(), [canvas]);
}

#[test]
fn a_shadow_is_recorded_and_one_reaching_past_64_pixels_is_skipped() {
  let mut h = Harness::new();
  let canvas = Canvas::new(move |pen| {
    pen.shadow(&square(4.0), 2.0, RED);
    // One and a half blurs past the path, over 64 pixels.
    pen.shadow(&square(4.0), 43.0, RED);
    pen.shadow(&square(4.0), f32::NAN, RED);
    pen.shadow(&square(4.0), -1.0, RED);
    pen.shadow(
      &Path::new().line_to(Point::new(f32::INFINITY, 0.0)),
      2.0,
      RED,
    );
  });
  let mut window = None;
  let logs = capture_logs(|| window = Some(h.window(h.panel().child(canvas), 20.0, 20.0)));
  let window = window.expect("built");
  assert_eq!(
    ops(&window, &[0]),
    [CanvasOp::Shadow(square(4.0), 2.0, RED)]
  );
  assert!(logs.contains("a shadow blurred by 43"), "{logs}");
}

#[test]
fn a_moving_shadow_repaints_as_far_as_its_blur_reaches() {
  let mut h = Harness::new();
  let open = h.cx.signal(0.25_f32);
  let canvas = Canvas::new(move |pen| pen.shadow(&hole(open.get()), 8.0, RED))
    .style(Style::new().width(1920.0).height(1080.0));
  let window = h.window(h.panel().child(canvas), 1920.0, 1080.0);
  window.take_damage();

  open.set(0.5);
  h.frame(&window);
  // The drawer's three sides, old and new, as far as one and a half
  // blurs reach, and a pixel.
  let reach = 1.5 * 8.0 + 1.0;
  assert_eq!(
    window.take_damage(),
    [Rect::new(
      560.0 - reach,
      0.0,
      800.0 + 2.0 * reach,
      206.0 + reach
    )]
  );
}

#[test]
fn a_new_fill_rule_repaints_the_whole_path() {
  let mut h = Harness::new();
  let rule = h.cx.signal(FillRule::Nonzero);
  let canvas = Canvas::new(move |pen| {
    pen.fill(&square(10.0).fill_rule(rule.get()), RED);
  })
  .style(Style::new().width(100.0).height(40.0));
  let window = h.window(h.panel().child(canvas), 100.0, 40.0);
  window.take_damage();
  rule.set(FillRule::EvenOdd);
  h.frame(&window);
  assert_eq!(window.take_damage(), [Rect::new(0.0, 0.0, 11.0, 11.0)]);
}
