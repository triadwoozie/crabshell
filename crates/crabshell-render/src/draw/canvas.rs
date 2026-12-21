//! Drawing a [`Canvas`](crabshell_ui::Canvas)'s recorded paths: each one
//! scaled from the canvas's logical pixels onto the pixel grid, cut to
//! the canvas's box, in the order the paint closure drew them.

use std::collections::HashMap;

use crabshell_ui::{
  CanvasOp, CanvasView, Cap, Color, Join, Paint, Path, PathCommand, Point, Style,
};
use tiny_skia::{
  FillRule, LineCap, LineJoin, Mask, PathBuilder, PathSegment, PathStroker, PixmapMut, StrokeDash,
  Transform,
};

use super::effects::{CELL, Cast, MAX_SHADOW_BLUR, blur_reach, paint_cast};
use super::gradient::Ramp;
use super::{LAYER_LIMIT, Painter, visible};

impl Painter<'_> {
  /// `canvas`'s drawing, through a mask of its box with `style`'s
  /// corners. A path or dash pattern tiny-skia refuses is left out. Its
  /// paths are built and stroked once a draw, in its first tile.
  pub(super) fn canvas(
    &mut self,
    pixmap: &mut PixmapMut<'_>,
    canvas: &CanvasView<'_>,
    style: &Style,
  ) {
    if canvas.ops.is_empty() {
      return;
    }
    let Some((area, _)) = self.box_shape(canvas.rect, style) else {
      return;
    };
    if !visible(pixmap, area) {
      return;
    }
    let Some(mask) = self.box_mask(pixmap, canvas.rect, style) else {
      return;
    };
    let scale = self.grid.scale;
    // From the canvas's logical pixels to this pixmap's, its corner on
    // the pixel its box starts at.
    let at = Transform::from_row(scale, 0.0, 0.0, scale, area.left(), area.top());
    // The ops live in the view for the whole draw, so their address
    // names this canvas; a layer may draw it at another scale.
    let key = (canvas.ops.as_ptr() as usize, scale.to_bits());
    // Taken out while it paints, so each op can keep its cut for the
    // next tile.
    let mut ready = self.canvases.remove(&key).unwrap_or_else(|| {
      let prepared: Vec<_> = canvas.ops.iter().map(|op| prepare(op, at)).collect();
      self.work.canvas_paths += prepared.iter().flatten().count() as u64;
      self.work.canvas_verbs_prepared += prepared
        .iter()
        .flatten()
        .map(|prepared| {
          prepared
            .filled()
            .map_or(0, |path| path.verbs().len() as u64)
        })
        .sum::<u64>();
      prepared
    });
    for (op, prepared) in canvas.ops.iter().zip(&mut ready) {
      let Some(prepared) = prepared else {
        continue;
      };
      let paint = match op {
        CanvasOp::Fill(_, paint) | CanvasOp::Stroke(_, crabshell_ui::Stroke { paint, .. }) => paint,
        CanvasOp::Shadow(_, blur, color) => {
          self.canvas_shadow(pixmap, prepared, (*blur, *color), area, &mask);
          continue;
        }
      };
      let ramp = match paint {
        Paint::Gradient(gradient) => {
          // Worked out only where the path can paint, not the whole box.
          let reach = match op {
            CanvasOp::Fill(..) | CanvasOp::Shadow(..) => 0.0,
            // A miter reaches at most twice the width past the line.
            CanvasOp::Stroke(_, stroke) => 2.0 * stroke.width.abs(),
          };
          let within = prepared
            .path
            .bounds()
            .outset(reach, reach)
            .and_then(|bounds| bounds.transform(at))
            .and_then(|bounds| bounds.outset(1.0, 1.0))
            .and_then(|bounds| bounds.intersect(&area));
          let size = (pixmap.width(), pixmap.height());
          let Some(ramp) = within.and_then(|within| self.ramp(gradient, area, within, size)) else {
            continue;
          };
          Some(ramp)
        }
        _ => None,
      };
      let Some(paint) = tiny_paint(paint, ramp.as_ref(), at) else {
        continue;
      };
      self.work.canvas_verbs_filled += paint_prepared(pixmap, prepared, &paint, at, &mask);
    }
    self.canvases.insert(key, ready);
  }

  /// A shadow op's path filled and blurred by `blur` logical pixels, in
  /// `color`, over the canvas whose box is `area`. It is cast in cells
  /// laid from the corner of where it can show, in the canvas's pixels,
  /// each blurred once a draw when a tile first needs it, so every tile
  /// and every repaint blends the same pixels.
  fn canvas_shadow(
    &mut self,
    pixmap: &mut PixmapMut<'_>,
    prepared: &mut Prepared,
    (blur, color): (f32, Color),
    area: tiny_skia::Rect,
    mask: &Mask,
  ) {
    if !blur.is_finite() || blur < 0.0 {
      return;
    }
    let scale = self.grid.scale;
    let blur = (blur * scale).min(MAX_SHADOW_BLUR);
    let reach = blur_reach(blur);
    // The canvas's corner, on a whole pixel of this pixmap.
    let (x, y) = (area.left() as i64, area.top() as i64);
    let bounds = prepared.path.bounds();
    let x0 = (bounds.left() * scale).floor() as i64 - 1 - reach;
    let y0 = (bounds.top() * scale).floor() as i64 - 1 - reach;
    let x1 = (bounds.right() * scale).ceil() as i64 + 1 + reach;
    let y1 = (bounds.bottom() * scale).ceil() as i64 + 1 + reach;
    // What this pixmap shows of it, in the canvas's pixels.
    let right = (pixmap.width() as i64).min(area.right().ceil() as i64) - x;
    let bottom = (pixmap.height() as i64).min(area.bottom().ceil() as i64) - y;
    let columns = x0.max(-x).max(0)..x1.min(right);
    let rows = y0.max(-y).max(0)..y1.min(bottom);
    if columns.is_empty() || rows.is_empty() {
      return;
    }
    // At least four reaches, so a cell's layer is mostly the cell.
    let side = (4 * reach).max(CELL);
    for row in (rows.start - y0) / side..=(rows.end - 1 - y0) / side {
      for column in (columns.start - x0) / side..=(columns.end - 1 - x0) / side {
        let (cell_x, cell_y) = (x0 + column * side, y0 + row * side);
        if !prepared.casts.contains_key(&(column, row)) {
          let layer = (
            cell_x - reach,
            cell_y - reach,
            side.min(x1 - cell_x) + 2 * reach,
            side.min(y1 - cell_y) + 2 * reach,
          );
          let cast = self.cast_path(&prepared.path, prepared.rule, layer, blur);
          prepared.casts.insert((column, row), cast);
        }
        let Some(Some(cast)) = prepared.casts.get(&(column, row)) else {
          continue;
        };
        let xs = columns.start.max(cell_x)..columns.end.min(cell_x + side);
        let ys = rows.start.max(cell_y)..rows.end.min(cell_y + side);
        let pixmap_pixels = (xs.start + x..xs.end + x, ys.start + y..ys.end + y);
        paint_cast(pixmap, cast, (x, y), pixmap_pixels, color, mask);
      }
    }
  }

  /// `path`'s coverage over a `width` by `height` layer at `left`, `top`
  /// of the canvas's pixels, blurred by `blur` pixels.
  fn cast_path(
    &mut self,
    path: &tiny_skia::Path,
    rule: FillRule,
    (left, top, width, height): (i64, i64, i64, i64),
    blur: f32,
  ) -> Option<Cast> {
    let (width, height) = (u32::try_from(width).ok()?, u32::try_from(height).ok()?);
    if width > crate::images::MAX_SIDE
      || height > crate::images::MAX_SIDE
      || u64::from(width) * u64::from(height) > LAYER_LIMIT
    {
      return None;
    }
    let mut layer = Mask::new(width, height)?;
    self.work.layer_pixels += u64::from(width) * u64::from(height);
    let scale = self.grid.scale;
    let at = Transform::from_row(scale, 0.0, 0.0, scale, -left as f32, -top as f32);
    layer.fill_path(path, rule, true, at);
    let size = (left, top, width as usize, height as usize);
    Some(self.blurred(layer.take(), size, blur))
  }
}

/// Paints `prepared` into `pixmap` through `at` and `mask`, as tiny-skia's
/// `fill_path` or `stroke_path` would its op, and gives the path verbs it
/// filled.
fn paint_prepared(
  pixmap: &mut PixmapMut<'_>,
  prepared: &mut Prepared,
  paint: &tiny_skia::Paint<'_>,
  at: Transform,
  mask: &Mask,
) -> u64 {
  if let Some(Stroked::Hairline(stroke)) = &prepared.stroke {
    pixmap.stroke_path(&prepared.path, paint, stroke, at, Some(mask));
    return 0;
  }
  let rule = prepared.rule;
  let Some(path) = prepared.cut_for(pixmap.height(), at) else {
    return 0;
  };
  // A stroke over a pixel wide is filled as `stroke_path` fills it.
  pixmap.fill_path(path, paint, rule, at, Some(mask));
  path.verbs().len() as u64
}

/// A canvas stroke `op` drawn through `at` into a clear `size` pixmap,
/// prepared as a canvas draws it and straight by tiny-skia's
/// `stroke_path`, for tests.
#[cfg(test)]
pub(crate) fn stroked_both_ways(op: &CanvasOp, at: Transform, size: u32) -> (Vec<u8>, Vec<u8>) {
  let CanvasOp::Stroke(path, stroke) = op else {
    panic!("a test passes a stroke");
  };
  let mask = {
    let mut mask = Mask::new(size, size).expect("a test's size is positive");
    mask.data_mut().fill(255);
    mask
  };
  let paint = tiny_paint(&stroke.paint, None, at).expect("a test's paint is a color");
  let mut prepared = tiny_skia::Pixmap::new(size, size).expect("a test's size is positive");
  if let Some(mut op) = prepare(op, at) {
    paint_prepared(&mut prepared.as_mut(), &mut op, &paint, at, &mask);
  }
  let mut straight = tiny_skia::Pixmap::new(size, size).expect("a test's size is positive");
  if let (Some(path), Some(stroke)) = (build(path), tiny_stroke(stroke)) {
    straight.stroke_path(&path, &paint, &stroke, at, Some(&mask));
  }
  (prepared.take(), straight.take())
}

/// A canvas op ready to paint into any tile of a draw at one scale: its
/// path, for a stroke how tiny-skia draws it, and the part of what it
/// fills that the last row of tiles needed.
pub(super) struct Prepared {
  path: tiny_skia::Path,
  /// The rule it fills by: the path's for a fill or shadow, nonzero for
  /// a stroke's outline.
  rule: FillRule,
  stroke: Option<Stroked>,
  /// The rows it was cut for, as `at`'s vertical move and the pixmap's
  /// height, and the cut, or `None` where the whole path is needed.
  cut: Option<((u32, u32), Option<tiny_skia::Path>)>,
  /// A shadow's cells cast so far this draw, by column and row, `None`
  /// where one can't be.
  casts: HashMap<(i64, i64), Option<Cast>>,
}

impl Prepared {
  /// The path it fills: the outline of a stroke over a pixel wide, or
  /// its own path. A hairline fills none.
  fn filled(&self) -> Option<&tiny_skia::Path> {
    match &self.stroke {
      None => Some(&self.path),
      Some(Stroked::Outline(outline)) => Some(outline),
      Some(Stroked::Hairline(_)) => None,
    }
  }

  /// What it fills in a pixmap `height` pixels tall drawn through `at`:
  /// the [`cut`] for those rows, kept for the next tile in the row.
  fn cut_for(&mut self, height: u32, at: Transform) -> Option<&tiny_skia::Path> {
    let rows = (at.ty.to_bits(), height);
    if self.cut.as_ref().is_none_or(|(kept, _)| *kept != rows) {
      // A pixel's margin past the rows, so rounding can't drop a piece
      // tiny-skia would have kept. `at` scales by more than 0.
      let top = (-1.0 - at.ty) / at.sy;
      let bottom = (height as f32 + 1.0 - at.ty) / at.sy;
      let cut = cut(self.filled()?, top, bottom);
      self.cut = Some((rows, cut));
    }
    let part = self.cut.as_ref().and_then(|(_, cut)| cut.as_ref());
    part.or(self.filled())
  }
}

/// `path` without the pieces wholly above `top` or wholly below `bottom`,
/// or `None` when it has none. A filled tile cuts a big path's edges to
/// its own rows: tiny-skia's edge clipper drops each such piece without
/// an edge, and each run of them becomes a line to where it ends, which
/// it drops too, so every contour still closes where it did. That line's
/// end lies past the rows, so tiny-skia still clips the cut path, and its
/// edges and pixels are the same.
fn cut(path: &tiny_skia::Path, top: f32, bottom: f32) -> Option<tiny_skia::Path> {
  let bounds = path.bounds();
  if bounds.top() >= top && bounds.bottom() <= bottom {
    return None;
  }
  let off = |ys: &[f32]| ys.iter().all(|&y| y < top) || ys.iter().all(|&y| y > bottom);
  let mut builder = PathBuilder::new();
  // Where the path is, and where a run left out ends.
  let mut at = tiny_skia::Point::zero();
  let mut skipped = None;
  let mut any = false;
  let end_run = |builder: &mut PathBuilder, skipped: &mut Option<tiny_skia::Point>| {
    if let Some(end) = skipped.take() {
      builder.line_to(end.x, end.y);
    }
  };
  for segment in path.segments() {
    let (ys, to): (&[f32], _) = match segment {
      PathSegment::MoveTo(to) => {
        end_run(&mut builder, &mut skipped);
        builder.move_to(to.x, to.y);
        at = to;
        continue;
      }
      PathSegment::Close => {
        end_run(&mut builder, &mut skipped);
        builder.close();
        continue;
      }
      PathSegment::LineTo(to) => (&[at.y, to.y], to),
      PathSegment::QuadTo(control, to) => (&[at.y, control.y, to.y], to),
      PathSegment::CubicTo(first, second, to) => (&[at.y, first.y, second.y, to.y], to),
    };
    at = to;
    if off(ys) {
      skipped = Some(to);
      any = true;
      continue;
    }
    end_run(&mut builder, &mut skipped);
    match segment {
      PathSegment::QuadTo(control, to) => builder.quad_to(control.x, control.y, to.x, to.y),
      PathSegment::CubicTo(first, second, to) => {
        builder.cubic_to(first.x, first.y, second.x, second.y, to.x, to.y);
      }
      _ => builder.line_to(to.x, to.y),
    }
  }
  end_run(&mut builder, &mut skipped);
  if !any {
    return None;
  }
  builder.finish()
}

/// `path` filled through `at` into a clear `size` pixmap whole and cut to
/// its rows as a canvas's tile cuts it, for tests.
#[cfg(test)]
pub(crate) fn filled_both_ways(
  path: &tiny_skia::Path,
  at: Transform,
  size: u32,
) -> (Vec<u8>, Vec<u8>) {
  let paint = tiny_skia::Paint {
    anti_alias: true,
    ..tiny_skia::Paint::default()
  };
  let mut prepared = Prepared {
    path: path.clone(),
    rule: FillRule::Winding,
    stroke: None,
    cut: None,
    casts: HashMap::new(),
  };
  let mut cut = tiny_skia::Pixmap::new(size, size).expect("a test's size is positive");
  if let Some(part) = prepared.cut_for(size, at) {
    cut.fill_path(part, &paint, FillRule::Winding, at, None);
  }
  let mut whole = tiny_skia::Pixmap::new(size, size).expect("a test's size is positive");
  whole.fill_path(path, &paint, FillRule::Winding, at, None);
  (cut.take(), whole.take())
}

/// A stroke as tiny-skia's `stroke_path` draws it at a scale.
enum Stroked {
  /// The outline of a stroke over a pixel wide, dashed first, to fill.
  Outline(tiny_skia::Path),
  /// A stroke at most a pixel wide, drawn as a hairline from the path.
  Hairline(tiny_skia::Stroke),
}

/// `op` ready to paint through `at`, whose scale alone matters here, or
/// `None` for a path or dash pattern tiny-skia refuses. Stroking the
/// outline once, as `stroke_path` would in every tile, is what keeps a big
/// canvas from costing a full stroke per tile.
fn prepare(op: &CanvasOp, at: Transform) -> Option<Prepared> {
  let (path, stroke) = match op {
    CanvasOp::Fill(path, _) | CanvasOp::Shadow(path, ..) => (build(path)?, None),
    CanvasOp::Stroke(path, stroke) => {
      let path = build(path)?;
      let stroke = tiny_stroke(stroke)?;
      // `stroke_path`'s choice for a transform that only scales and moves.
      let stroked = if stroke.width * at.sx <= 1.0 {
        Stroked::Hairline(stroke)
      } else {
        let res_scale = PathStroker::compute_resolution_scale(&at);
        let dashed;
        let line = match &stroke.dash {
          Some(dash) => {
            dashed = path.dash(dash, res_scale)?;
            &dashed
          }
          None => &path,
        };
        Stroked::Outline(line.stroke(&stroke, res_scale)?)
      };
      (path, Some(stroked))
    }
  };
  let rule = match op {
    CanvasOp::Fill(path, _) | CanvasOp::Shadow(path, ..)
      if path.rule() == crabshell_ui::FillRule::EvenOdd =>
    {
      FillRule::EvenOdd
    }
    _ => FillRule::Winding,
  };
  Some(Prepared {
    path,
    rule,
    stroke,
    cut: None,
    casts: HashMap::new(),
  })
}

/// `paint` as tiny-skia's, a gradient from `ramp`, laid over the box as a
/// style's is. The shader undoes `at`, which tiny-skia applies to shaders
/// as well as paths.
fn tiny_paint<'a>(
  paint: &Paint,
  ramp: Option<&'a Ramp>,
  at: Transform,
) -> Option<tiny_skia::Paint<'a>> {
  let mut out = tiny_skia::Paint {
    anti_alias: true,
    ..tiny_skia::Paint::default()
  };
  match paint {
    Paint::Color(color) => out.set_color_rgba8(color.r, color.g, color.b, color.a),
    Paint::Gradient(_) => {
      let mut shader = ramp?.shader();
      shader.transform(at.invert()?);
      out.shader = shader;
    }
    _ => return None,
  }
  Some(out)
}

/// `stroke` as tiny-skia's, or `None` for a dash pattern it refuses.
fn tiny_stroke(stroke: &crabshell_ui::Stroke) -> Option<tiny_skia::Stroke> {
  let dash = if stroke.dash.is_empty() {
    None
  } else {
    Some(StrokeDash::new(stroke.dash.clone(), stroke.dash_offset)?)
  };
  Some(tiny_skia::Stroke {
    width: stroke.width,
    line_cap: match stroke.cap {
      Cap::Butt => LineCap::Butt,
      Cap::Round => LineCap::Round,
      Cap::Square => LineCap::Square,
    },
    line_join: match stroke.join {
      Join::Miter => LineJoin::Miter,
      Join::Round => LineJoin::Round,
      Join::Bevel => LineJoin::Bevel,
    },
    dash,
    ..tiny_skia::Stroke::default()
  })
}

/// `path` as tiny-skia's, or `None` when it draws nothing. As on an HTML
/// canvas, a line or curve with no piece started starts one at its first
/// point.
fn build(path: &Path) -> Option<tiny_skia::Path> {
  let mut builder = PathBuilder::new();
  let start = |builder: &mut PathBuilder, at: Point| {
    if builder.is_empty() {
      builder.move_to(at.x, at.y);
    }
  };
  for command in path.commands() {
    match *command {
      PathCommand::MoveTo(to) => builder.move_to(to.x, to.y),
      PathCommand::LineTo(to) => {
        start(&mut builder, to);
        builder.line_to(to.x, to.y);
      }
      PathCommand::QuadTo { control, to } => {
        start(&mut builder, control);
        builder.quad_to(control.x, control.y, to.x, to.y);
      }
      PathCommand::CubicTo { first, second, to } => {
        start(&mut builder, first);
        builder.cubic_to(first.x, first.y, second.x, second.y, to.x, to.y);
      }
      PathCommand::Arc {
        center,
        radius,
        start,
        sweep,
      } => arc(&mut builder, center, radius, start, sweep),
      PathCommand::Close => builder.close(),
    }
  }
  builder.finish()
}

/// Adds an arc of the circle around `center` from `start` degrees through
/// `sweep`, clockwise from 3 o'clock, as cubic curves of at most a
/// quarter turn each, after a line from where the path is.
fn arc(builder: &mut PathBuilder, center: Point, radius: f32, start: f32, sweep: f32) {
  let point = |degrees: f32| {
    let (sin, cos) = degrees.to_radians().sin_cos();
    (center.x + radius * cos, center.y + radius * sin)
  };
  let (x, y) = point(start);
  if builder.is_empty() {
    builder.move_to(x, y);
  } else if builder.last_point() != Some(tiny_skia::Point::from_xy(x, y)) {
    builder.line_to(x, y);
  }
  let sweep = sweep.clamp(-360.0, 360.0);
  if sweep == 0.0 || radius == 0.0 {
    return;
  }
  let parts = (sweep.abs() / 90.0).ceil();
  let step = sweep / parts;
  // How far along each end's tangent the control points sit for a cubic
  // to follow an arc of `step` closely.
  let reach = 4.0 / 3.0 * (step.to_radians() / 4.0).tan() * radius;
  for part in 0..parts as u32 {
    let from = start + step * part as f32;
    let to = start + step * (part + 1) as f32;
    let (x0, y0) = point(from);
    let (x1, y1) = point(to);
    let (sin0, cos0) = from.to_radians().sin_cos();
    let (sin1, cos1) = to.to_radians().sin_cos();
    builder.cubic_to(
      x0 - reach * sin0,
      y0 + reach * cos0,
      x1 + reach * sin1,
      y1 - reach * cos1,
      x1,
      y1,
    );
  }
}
