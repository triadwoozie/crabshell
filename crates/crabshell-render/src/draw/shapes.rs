//! Rounded-rectangle paths, dashed borders, straight-edge fast paths, and
//! opaque fills.

use super::blend::mul;
use super::sides;
use crabshell_ui::{Affine, Color, Radii, Rect, Style};
use tiny_skia::{FillRule, Paint, PathBuilder, PathSegment, PixmapMut, StrokeDash, Transform};

/// Whether the rectangle `shape` with `corners` covers every pixel of the
/// pixmap whole: its edges are at or past the pixmap's, and no corner's
/// curve reaches into it.
pub(super) fn covers(pixmap: &PixmapMut<'_>, shape: tiny_skia::Rect, corners: Corners) -> bool {
  let (width, height) = (pixmap.width() as f32, pixmap.height() as f32);
  let (left, top, right, bottom) = (shape.left(), shape.top(), shape.right(), shape.bottom());
  let size = (pixmap.width(), pixmap.height());
  left <= 0.0 && top <= 0.0 && right >= width && bottom >= height && straight(size, shape, corners)
}

/// Where in a `width` by `height` pixmap the rectangle `shape` with
/// `corners` covers pixels whole, as left, top, right and bottom pixel
/// edges, when it covers the rest not at all: its edges lie on whole
/// pixels and no corner's curve reaches into the pixmap. A mask filled
/// with it would be that.
pub(crate) fn straight_inside(
  (width, height): (u32, u32),
  shape: tiny_skia::Rect,
  corners: Corners,
) -> Option<[u32; 4]> {
  let sides = [shape.left(), shape.top(), shape.right(), shape.bottom()];
  if !(sides.iter().all(|side| side.fract() == 0.0) && straight((width, height), shape, corners)) {
    return None;
  }
  let limits = [width, height, width, height];
  // `as` saturates, so an edge far outside lands on the pixmap's.
  Some(std::array::from_fn(|index| {
    (sides[index].max(0.0) as u32).min(limits[index])
  }))
}

/// The rows of a `width` by `height` pixmap no curve of `shape`'s
/// `corners` reaches, with the shape's left and right edges, as left,
/// top, right and bottom pixel edges, when its edges lie on whole pixels:
/// in those rows the shape covers pixels whole between its edges and not
/// at all outside them.
pub(crate) fn straight_rows(
  (width, height): (u32, u32),
  shape: tiny_skia::Rect,
  [top_left, top_right, bottom_right, bottom_left]: Corners,
) -> Option<[u32; 4]> {
  let sides = [shape.left(), shape.top(), shape.right(), shape.bottom()];
  if !sides.iter().all(|side| side.fract() == 0.0) {
    return None;
  }
  let (width, height) = (width as f32, height as f32);
  // `as` saturates, so an edge far outside lands on the pixmap's.
  let row = |y: f32| y.clamp(0.0, height) as u32;
  let top = row((shape.top() + top_left.max(top_right).max(0.0)).ceil());
  let bottom = row((shape.bottom() - bottom_left.max(bottom_right).max(0.0)).floor());
  let column = |x: f32| x.clamp(0.0, width) as u32;
  (top < bottom).then(|| [column(shape.left()), top, column(shape.right()), bottom])
}

/// Whether no curve of `shape`'s `corners` reaches into a `width` by
/// `height` pixmap.
fn straight((width, height): (u32, u32), shape: tiny_skia::Rect, corners: Corners) -> bool {
  let (width, height) = (width as f32, height as f32);
  let (left, top, right, bottom) = (shape.left(), shape.top(), shape.right(), shape.bottom());
  // Each corner's curve stays inside the square of its radius.
  corners.iter().enumerate().all(|(index, &radius)| {
    let x = if matches!(index, 0 | 3) {
      left
    } else {
      right - radius
    };
    let y = if index < 2 { top } else { bottom - radius };
    radius <= 0.0 || x + radius <= 0.0 || x >= width || y + radius <= 0.0 || y >= height
  })
}

/// Whether any of `area` lies inside the pixmap.
pub(super) fn visible(pixmap: &PixmapMut<'_>, area: tiny_skia::Rect) -> bool {
  area.right() > 0.0
    && area.bottom() > 0.0
    && area.left() < pixmap.width() as f32
    && area.top() < pixmap.height() as f32
}

pub(super) fn fill(pixmap: &mut PixmapMut<'_>, path: PathBuilder, color: Color, rule: FillRule) {
  let Some(path) = path.finish() else {
    return;
  };
  let mut paint = Paint::default();
  paint.set_color_rgba8(color.r, color.g, color.b, color.a);
  paint.anti_alias = true;
  pixmap.fill_path(&path, &paint, rule, Transform::identity(), None);
}

/// Each corner's radius in pixels, from the top left clockwise.
pub(crate) type Corners = [f32; 4];

/// Dashes `path`, `length` pixels long, by `on` and `off` stretched so a
/// whole number of them fits, each centered on a multiple of the period
/// from its start, and adds them to `all`. `false` when the pattern can't
/// be drawn.
pub(super) fn dash_into(
  all: &mut PathBuilder,
  path: PathBuilder,
  length: f32,
  on: f32,
  off: f32,
) -> bool {
  let Some((on, off)) = fit_dash(length, on, off) else {
    return false;
  };
  let (Some(path), Some(dash)) = (path.finish(), StrokeDash::new(vec![on, off], on / 2.0)) else {
    return false;
  };
  if let Some(dashes) = path.dash(&dash, 1.0) {
    all.push_path(&dashes);
  }
  true
}

/// How far a cubic curve's control points sit along the tangents to
/// follow a quarter circle closely.
const KAPPA: f32 = 0.552_284_8;

/// Where corner `index` of `rect`, from the top left clockwise, starts
/// and ends going clockwise, with its quarter circle's control points
/// between: `[start, one, two, end]`, all one point for a square corner.
pub(super) fn corner(
  rect: tiny_skia::Rect,
  corners: Corners,
  index: usize,
) -> [tiny_skia::Point; 4] {
  let (l, t, r, b) = (rect.left(), rect.top(), rect.right(), rect.bottom());
  let radius = corners[index];
  let k = radius * (1.0 - KAPPA);
  let points = match index {
    0 => [(l, t + radius), (l, t + k), (l + k, t), (l + radius, t)],
    1 => [(r - radius, t), (r - k, t), (r, t + k), (r, t + radius)],
    2 => [(r, b - radius), (r, b - k), (r - k, b), (r - radius, b)],
    _ => [(l + radius, b), (l + k, b), (l, b - k), (l, b - radius)],
  };
  points.map(|(x, y)| tiny_skia::Point::from_xy(x, y))
}

/// `corners` for a shadow's shape grown by `spread` pixels, or shrunk by
/// a negative one. As in CSS, a corner smaller than the spread grows by
/// less, so a square box keeps square corners.
pub(crate) fn spread_corners(corners: Corners, spread: f32) -> Corners {
  corners.map(|radius| {
    if spread > 0.0 && radius < spread {
      radius + spread * (1.0 + (radius / spread - 1.0).powi(3))
    } else {
      (radius + spread).max(0.0)
    }
  })
}

/// `corners` fitted to `area` as CSS fits them ([`Radii::fit`]).
pub(super) fn fit(
  [top_left, top_right, bottom_right, bottom_left]: Corners,
  area: tiny_skia::Rect,
) -> Corners {
  let radii = Radii {
    top_left,
    top_right,
    bottom_right,
    bottom_left,
  };
  radii.fit(area.width(), area.height()).corners()
}

/// A border's width in buffer pixels each side, clockwise from the top,
/// at `scale`: as in CSS, rounded down to whole pixels, but at least one
/// for a side above 0. 0 without a border.
pub(crate) fn border_widths(style: &Style, scale: f32) -> sides::Sides {
  let Some(border) = style.border else {
    return [0.0; 4];
  };
  border.widths().map(|width| {
    if width > 0.0 {
      (width * scale).floor().max(1.0)
    } else {
      0.0
    }
  })
}

/// `rect`'s edges as `[left, top, right, bottom]`.
pub(crate) fn ltrb(rect: tiny_skia::Rect) -> sides::Area {
  [rect.left(), rect.top(), rect.right(), rect.bottom()]
}

/// The rectangle with edges `[left, top, right, bottom]`, if it has any
/// area.
pub(super) fn rect_of([left, top, right, bottom]: sides::Area) -> Option<tiny_skia::Rect> {
  tiny_skia::Rect::from_ltrb(left, top, right, bottom)
}

/// `corners` for a shape `by` pixels inside the edge.
pub(crate) fn inset(corners: Corners, by: f32) -> Corners {
  corners.map(|radius| (radius - by).max(0.0))
}

/// Adds a rectangle with circular `corners` to `path`, clockwise from
/// the end of its top-left one.
pub(crate) fn rounded_rect(path: &mut PathBuilder, rect: tiny_skia::Rect, corners: Corners) {
  if corners.iter().all(|&radius| radius <= 0.0) {
    path.push_rect(rect);
    return;
  }
  let [.., start] = corner(rect, corners, 0);
  path.move_to(start.x, start.y);
  for index in [1, 2, 3, 0] {
    corner_points(rect, corners, index, |x, y| path.line_to(x, y));
  }
  path.close();
}

/// Calls `each` with the points corner `index` of `rect` is drawn
/// through, from the top left clockwise, in order from its start to its
/// end: one point for a square corner.
pub(crate) fn corner_points(
  rect: tiny_skia::Rect,
  corners: Corners,
  index: usize,
  mut each: impl FnMut(f32, f32),
) {
  let [start, .., end] = corner(rect, corners, index);
  each(start.x, start.y);
  // tiny-skia flattens the part of a curve inside the pixmap on its own,
  // coarser, so a tile edge across a corner would change its shape. Lines
  // are cut where they lie, so the corner goes in as lines, each point
  // `start` plus an offset worked out from the radius alone, so every
  // tile places them alike.
  let radius = corners[index];
  let steps = corner_steps(radius);
  for step in 1..steps {
    let t = step as f32 / steps as f32;
    let (one, two, three) = (
      3.0 * (1.0 - t).powi(2) * t,
      3.0 * (1.0 - t) * t * t,
      t * t * t,
    );
    // The top-left corner's control points from its start, turned a
    // quarter clockwise for each corner after it.
    let k = radius * (1.0 - KAPPA);
    let (mut x, mut y) = (
      two * k + three * radius,
      -(one * radius * KAPPA + (two + three) * radius),
    );
    for _ in 0..index {
      (x, y) = (-y, x);
    }
    each(start.x + x, start.y + y);
  }
  if steps > 0 {
    each(end.x, end.y);
  }
}

/// How many lines a corner of `radius` pixels is drawn with: enough that
/// none strays more than a 64th of a pixel from the curve up to a radius
/// of 200, at most 64. 0 for a square corner.
fn corner_steps(radius: f32) -> u32 {
  if radius > 0.0 {
    // A quarter turn in n chords strays r(1 - cos(pi / 4n)) ~ r pi^2 / 32n^2.
    // `as` saturates, so a huge radius stays in range before the cap.
    ((std::f32::consts::PI * (radius * 2.0).sqrt()).ceil() as u32).clamp(1, 64)
  } else {
    0
  }
}

/// A dash of `on` pixels and a gap of `off`, stretched or squeezed so a
/// whole number of them goes around `perimeter`, at least one. `None` for
/// a pattern that can't be drawn: a number that isn't finite or is
/// negative, no gap, or a period shorter than a pixel.
pub(crate) fn fit_dash(perimeter: f32, on: f32, off: f32) -> Option<(f32, f32)> {
  let period = on + off;
  if !(on >= 0.0 && off > 0.0 && period.is_finite() && period >= 1.0 && perimeter > 0.0) {
    return None;
  }
  let count = (perimeter / period).round().max(1.0);
  let stretch = perimeter / (count * period);
  Some((on * stretch, off * stretch))
}

/// Fills the whole pixmap with `color`, blended over what is there, as
/// tiny-skia's antialiased path fill gives a shape covering it, within a
/// level, without its raster pipeline. `true`, so `draw_box` chains it as
/// it does `fill_opaque`.
pub(crate) fn fill_all(pixmap: &mut PixmapMut<'_>, color: Color) -> bool {
  let alpha = color.a;
  let source = [
    mul(color.r, alpha),
    mul(color.g, alpha),
    mul(color.b, alpha),
    alpha,
  ];
  let pixels = pixmap.data_mut().as_chunks_mut::<4>().0;
  match alpha {
    0 => {}
    255 => pixels.fill(source),
    _ => {
      let rest = 255 - alpha;
      for pixel in pixels {
        *pixel =
          std::array::from_fn(|channel| source[channel].saturating_add(mul(pixel[channel], rest)));
      }
    }
  }
  true
}

/// Fills `area` with the opaque `color` straight into the pixels, as
/// tiny-skia's path fill gives it, without its raster pipeline: a
/// window's background under a picture was half of a 1080p repaint.
/// `false`, drawing nothing, unless `color` is opaque and every edge is on
/// a whole pixel.
pub(crate) fn fill_opaque(pixmap: &mut PixmapMut<'_>, area: tiny_skia::Rect, color: Color) -> bool {
  let edges = [area.left(), area.top(), area.right(), area.bottom()];
  if color.a != 255 || edges.iter().any(|edge| edge.fract() != 0.0) {
    return false;
  }
  let (width, height) = (pixmap.width() as f32, pixmap.height() as f32);
  let [left, top, right, bottom] = [
    area.left().clamp(0.0, width),
    area.top().clamp(0.0, height),
    area.right().clamp(0.0, width),
    area.bottom().clamp(0.0, height),
  ]
  .map(|edge| edge as usize);
  let stride = pixmap.width() as usize * 4;
  let pixel = [color.r, color.g, color.b, 255];
  for row in pixmap
    .data_mut()
    .chunks_exact_mut(stride)
    .take(bottom)
    .skip(top)
  {
    row[left * 4..right * 4].as_chunks_mut::<4>().0.fill(pixel);
  }
  true
}

/// Adds `contour` to `kept` when the box around its points reaches into
/// `near`, given as left, top, right and bottom.
pub(super) fn keep_near(
  kept: &mut PathBuilder,
  contour: &[PathSegment],
  [left, top, right, bottom]: [f32; 4],
) {
  let (mut low, mut high) = (
    (f32::INFINITY, f32::INFINITY),
    (f32::NEG_INFINITY, f32::NEG_INFINITY),
  );
  let points = contour.iter().flat_map(|segment| match *segment {
    PathSegment::MoveTo(a) | PathSegment::LineTo(a) => [Some(a), None, None],
    PathSegment::QuadTo(a, b) => [Some(a), Some(b), None],
    PathSegment::CubicTo(a, b, c) => [Some(a), Some(b), Some(c)],
    PathSegment::Close => [None; 3],
  });
  for point in points.flatten() {
    low = (low.0.min(point.x), low.1.min(point.y));
    high = (high.0.max(point.x), high.1.max(point.y));
  }
  if low.0 > right || low.1 > bottom || high.0 < left || high.1 < top {
    return;
  }
  for segment in contour {
    match *segment {
      PathSegment::MoveTo(a) => kept.move_to(a.x, a.y),
      PathSegment::LineTo(a) => kept.line_to(a.x, a.y),
      PathSegment::QuadTo(a, b) => kept.quad_to(a.x, a.y, b.x, b.y),
      PathSegment::CubicTo(a, b, c) => kept.cubic_to(a.x, a.y, b.x, b.y, c.x, c.y),
      PathSegment::Close => kept.close(),
    }
  }
}

/// The part of a `transform`ed node's own coordinates a reveal may soon show
/// within `clip`, in its parent's: `clip` and as much again on each side,
/// since a transform often slides in as it shows. `None`, for all of it, when
/// the transform flattens the node, so it can't be undone.
pub(crate) fn clip_within(clip: Rect, transform: Affine) -> Option<Rect> {
  let Affine {
    sx,
    ky,
    kx,
    sy,
    tx,
    ty,
  } = transform;
  let (width, height) = (clip.width, clip.height);
  let near =
    tiny_skia::Rect::from_xywh(clip.x - width, clip.y - height, width * 3.0, height * 3.0)?;
  let inner = Transform::from_row(sx, ky, kx, sy, tx, ty)
    .invert()
    .and_then(|undo| near.transform(undo))?;
  Some(Rect::new(
    inner.x(),
    inner.y(),
    inner.width(),
    inner.height(),
  ))
}
