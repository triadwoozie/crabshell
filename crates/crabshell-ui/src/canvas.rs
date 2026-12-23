//! [`Canvas`], a widget a config draws on with paths, and the plain data
//! it records: [`Path`], [`Paint`] and [`Stroke`]. ui only records the
//! drawing; `crabshell-render` draws it.

use std::rc::Rc;

use crate::geometry::{Point, Rect, Size};
use crate::style::{Color, Gradient, Style};
use crate::tree::{NodeId, NodeKind, Tree, borrow};
use crate::widgets::{Common, Element, ElementKind, Widget, visibility_methods};

/// The most path commands and dash lengths one run of a paint closure
/// keeps, so a runaway loop can't eat memory: 16,384 is eight lines
/// across a 2048-pixel-wide graph, a point a pixel, at about 0.5 MiB.
const MOST_COMMANDS: usize = 16_384;

/// The largest number a canvas takes as a coordinate, radius, width or
/// dash, in logical pixels. Past it a number is a mistake, and the
/// renderer's arithmetic would lose it.
const MOST_COORDINATE: f32 = 1.0e6;

/// The most dashes one run of a paint closure may cut its strokes into,
/// as far as their lengths can be told before they are drawn. Each tile
/// a stroke crosses cuts it again.
const MOST_DASHES: f32 = 100_000.0;

/// How far past its path a [`Pen::shadow`] may reach, in logical pixels:
/// one and a half blurs, as far as a style's content shadow may, so the
/// work of blurring it stays bounded.
const MOST_SHADOW_REACH: f32 = 64.0;

/// How a [`Canvas`] paints a path: in one color, or in a gradient laid
/// over the canvas's box, as a style's is.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum Paint {
  /// One color.
  Color(Color),
  /// A gradient across the canvas's box.
  Gradient(Gradient),
}

impl From<Color> for Paint {
  fn from(color: Color) -> Paint {
    Paint::Color(color)
  }
}

impl From<Gradient> for Paint {
  fn from(gradient: Gradient) -> Paint {
    Paint::Gradient(gradient)
  }
}

/// One step of a [`Path`], in logical pixels from the canvas's top-left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PathCommand {
  /// Starts a new piece at the point.
  MoveTo(Point),
  /// A straight line to the point.
  LineTo(Point),
  /// A quadratic curve to `to`, bent toward `control`.
  QuadTo {
    /// Its control point.
    control: Point,
    /// Where it ends.
    to: Point,
  },
  /// A cubic curve to `to`, leaving toward `first` and arriving from
  /// `second`.
  CubicTo {
    /// The control point it leaves toward.
    first: Point,
    /// The control point it arrives from.
    second: Point,
    /// Where it ends.
    to: Point,
  },
  /// An arc of a circle, from `start` degrees through `sweep` degrees,
  /// clockwise from 3 o'clock, with a line to its start from where the
  /// path is.
  Arc {
    /// The circle's middle.
    center: Point,
    /// The circle's radius.
    radius: f32,
    /// Where it starts, in degrees clockwise from 3 o'clock.
    start: f32,
    /// How far it goes, in degrees: clockwise when positive, at most a
    /// whole turn either way.
    sweep: f32,
  },
  /// A straight line back to where the piece started, closing it.
  Close,
}

/// A shape to fill or stroke on a [`Canvas`], built from lines, curves
/// and arcs in logical pixels from the canvas's top-left corner. It is
/// plain data, so it can be built once outside the paint closure.
///
/// ```
/// use crabshell_ui::{Path, Point, Rect};
///
/// let tick = Path::new()
///     .move_to(Point::new(2.0, 8.0))
///     .line_to(Point::new(6.0, 12.0))
///     .line_to(Point::new(14.0, 4.0));
/// // A quarter of a ring from 12 o'clock, as a progress ring at 25%.
/// let progress = Path::new().arc(Point::new(20.0, 20.0), 16.0, -90.0, 90.0);
/// let card = Path::rounded_rect(Rect::new(0.0, 0.0, 40.0, 40.0), 8.0);
/// ```
#[derive(Clone, Debug, Default, PartialEq)]
#[must_use]
pub struct Path {
  commands: Vec<PathCommand>,
  rule: FillRule,
}

/// Which points a [`Path`] covers when filled, as Qt's `Qt::FillRule`
/// says. A stroke ignores it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FillRule {
  /// Inside where the pieces wind around the point other than zero times
  /// on balance, so a piece inside another fills unless it winds the
  /// other way.
  #[default]
  Nonzero,
  /// Inside where a line from the point out crosses the outline an odd
  /// number of times, so a piece inside another is a hole whichever way
  /// it winds.
  EvenOdd,
}

impl Path {
  /// An empty path.
  pub fn new() -> Path {
    Path::default()
  }

  /// Starts a new piece at `to`.
  pub fn move_to(self, to: Point) -> Path {
    self.with(PathCommand::MoveTo(to))
  }

  /// Adds a straight line to `to`.
  pub fn line_to(self, to: Point) -> Path {
    self.with(PathCommand::LineTo(to))
  }

  /// Adds a quadratic curve to `to`, bent toward `control`.
  pub fn quad_to(self, control: Point, to: Point) -> Path {
    self.with(PathCommand::QuadTo { control, to })
  }

  /// Adds a cubic curve to `to`, leaving toward `first` and arriving from
  /// `second`.
  pub fn cubic_to(self, first: Point, second: Point, to: Point) -> Path {
    self.with(PathCommand::CubicTo { first, second, to })
  }

  /// Adds an arc of the circle around `center`, from `start` degrees
  /// through `sweep` degrees, clockwise from 3 o'clock, as an HTML
  /// canvas's `arc` goes: a negative sweep runs counterclockwise, and a
  /// sweep past a whole turn is one. A line joins it to where the path
  /// was; on an empty path it starts a piece.
  pub fn arc(self, center: Point, radius: f32, start: f32, sweep: f32) -> Path {
    self.with(PathCommand::Arc {
      center,
      radius,
      start,
      sweep,
    })
  }

  /// Closes the piece with a straight line back to its start.
  pub fn close(self) -> Path {
    self.with(PathCommand::Close)
  }

  /// Fills it by `rule`, [`FillRule::Nonzero`] until set.
  pub fn fill_rule(mut self, rule: FillRule) -> Path {
    self.rule = rule;
    self
  }

  /// The rule it fills by.
  pub fn rule(&self) -> FillRule {
    self.rule
  }

  /// Adds `other`'s pieces after this path's, as Qt's
  /// `QPainterPath::addPath` does, keeping this path's fill rule. Its
  /// first piece starts where it would alone, never joined to this path's
  /// last. A ring is an outline with an inset copy appended, filled by
  /// [`FillRule::EvenOdd`], or by the nonzero rule with the inset wound
  /// the other way.
  pub fn append(mut self, other: &Path) -> Path {
    // A close before anything is drawn closes nothing alone.
    let rest = other
      .commands
      .iter()
      .skip_while(|command| matches!(command, PathCommand::Close));
    let start = match rest.clone().next() {
      Some(PathCommand::LineTo(to)) => Some(*to),
      Some(PathCommand::QuadTo { control, .. }) => Some(*control),
      Some(PathCommand::CubicTo { first, .. }) => Some(*first),
      Some(PathCommand::Arc {
        center,
        radius,
        start,
        ..
      }) => {
        let (sin, cos) = start.to_radians().sin_cos();
        Some(Point::new(center.x + radius * cos, center.y + radius * sin))
      }
      _ => None,
    };
    self.commands.extend(start.map(PathCommand::MoveTo));
    self.commands.extend(rest.copied());
    self
  }

  /// A rectangle.
  pub fn rect(rect: Rect) -> Path {
    Path::new()
      .move_to(Point::new(rect.x, rect.y))
      .line_to(Point::new(rect.right(), rect.y))
      .line_to(Point::new(rect.right(), rect.bottom()))
      .line_to(Point::new(rect.x, rect.bottom()))
      .close()
  }

  /// A rectangle with circular corners of `radius`, at most half its
  /// shorter side.
  pub fn rounded_rect(rect: Rect, radius: f32) -> Path {
    let r = radius.min(rect.width.min(rect.height) / 2.0);
    if r.is_nan() || r <= 0.0 {
      return Path::rect(rect);
    }
    let (left, top, right, bottom) = (rect.x, rect.y, rect.right(), rect.bottom());
    Path::new()
      .move_to(Point::new(left + r, top))
      .arc(Point::new(right - r, top + r), r, -90.0, 90.0)
      .arc(Point::new(right - r, bottom - r), r, 0.0, 90.0)
      .arc(Point::new(left + r, bottom - r), r, 90.0, 90.0)
      .arc(Point::new(left + r, top + r), r, 180.0, 90.0)
      .close()
  }

  /// The closed polygon through `points` with every corner rounded by a
  /// circular arc of `radius` that touches both edges, as a design tool's
  /// corner radius rounds a shape. See
  /// [`rounded_polygon_corners`](Self::rounded_polygon_corners).
  ///
  /// ```
  /// use crabshell_ui::{Path, Point};
  ///
  /// let notch = Path::rounded_polygon(
  ///   &[
  ///     Point::new(0.0, 0.0),
  ///     Point::new(120.0, 0.0),
  ///     Point::new(100.0, 30.0),
  ///     Point::new(20.0, 30.0),
  ///   ],
  ///   8.0,
  /// );
  /// ```
  pub fn rounded_polygon(points: &[Point], radius: f32) -> Path {
    let corners: Vec<(Point, f32)> = points.iter().map(|&point| (point, radius)).collect();
    Path::rounded_polygon_corners(&corners)
  }

  /// The closed polygon through each corner's point, in order, rounded by
  /// that corner's radius. A corner's arc takes at most half of each edge
  /// beside it, so a radius too large for its edges shrinks to fit; a
  /// corner where the edges run straight on, or turn straight back, a
  /// radius that isn't above 0, and a point repeating the one before stay
  /// sharp. Fewer than three corners, or a number that isn't finite,
  /// give an empty path.
  pub fn rounded_polygon_corners(corners: &[(Point, f32)]) -> Path {
    let finite = |(point, radius): &(Point, f32)| {
      point.x.is_finite() && point.y.is_finite() && !radius.is_nan()
    };
    if corners.len() < 3 || !corners.iter().all(finite) {
      return Path::new();
    }
    let count = corners.len();
    let mut path = Path::new();
    for (index, &(at, radius)) in corners.iter().enumerate() {
      let before = corners[(index + count - 1) % count].0;
      let after = corners[(index + 1) % count].0;
      let arc = corner_arc(before, at, after, radius);
      path = match (arc, index) {
        (Some((center, radius, start, sweep)), _) => path.arc(center, radius, start, sweep),
        (None, 0) => path.move_to(at),
        (None, _) => path.line_to(at),
      };
    }
    path.close()
  }

  /// A circle around `center`.
  pub fn circle(center: Point, radius: f32) -> Path {
    Path::new()
      .move_to(Point::new(center.x + radius, center.y))
      .arc(center, radius, 0.0, 360.0)
      .close()
  }

  /// An ellipse around `center`, `radius_x` wide and `radius_y` tall on
  /// each side.
  pub fn ellipse(center: Point, radius_x: f32, radius_y: f32) -> Path {
    // How far a cubic curve's control points sit along the tangents to
    // follow a quarter circle closely.
    const KAPPA: f32 = 0.552_284_8;
    let (x, y) = (center.x, center.y);
    let (kx, ky) = (radius_x * KAPPA, radius_y * KAPPA);
    let point = Point::new;
    Path::new()
      .move_to(point(x + radius_x, y))
      .cubic_to(
        point(x + radius_x, y + ky),
        point(x + kx, y + radius_y),
        point(x, y + radius_y),
      )
      .cubic_to(
        point(x - kx, y + radius_y),
        point(x - radius_x, y + ky),
        point(x - radius_x, y),
      )
      .cubic_to(
        point(x - radius_x, y - ky),
        point(x - kx, y - radius_y),
        point(x, y - radius_y),
      )
      .cubic_to(
        point(x + kx, y - radius_y),
        point(x + radius_x, y - ky),
        point(x + radius_x, y),
      )
      .close()
  }

  /// The steps, in order.
  pub fn commands(&self) -> &[PathCommand] {
    &self.commands
  }

  /// Total arc length of the path in logical pixels. Curves and arcs are
  /// flattened into chords; non-finite points are skipped.
  pub fn length(&self) -> f32 {
    self.sampled().length()
  }

  /// The point at fraction `t` (clamped to `0.0..=1.0`) of the path's total
  /// arc length, or `None` if the path has no finite points.
  pub fn sample(&self, t: f32) -> Option<Point> {
    self.sampled().sample(t).map(|(point, _)| point)
  }

  /// Tangent direction in degrees clockwise from 3 o'clock (matching
  /// [`Style::rotate`](crate::Style::rotate)) at fraction `t` of the path's
  /// arc length, or `None` if the path has no finite points.
  pub fn tangent(&self, t: f32) -> Option<f32> {
    self.sampled().sample(t).map(|(_, angle)| angle)
  }

  /// Flattens the path once for repeated arc-length sampling in
  /// [`PathAnimation`](crate::PathAnimation) and `PathView`.
  pub(crate) fn sampled(&self) -> SampledPath {
    SampledPath::from_path(self)
  }

  fn with(mut self, command: PathCommand) -> Path {
    self.commands.push(command);
    self
  }
}

/// One straight chord of a flattened [`Path`] with cumulative distance.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Chord {
  from: Point,
  to: Point,
  start_dist: f32,
  end_dist: f32,
  angle: f32,
}

/// An arc-length parameterized copy of a [`Path`].
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct SampledPath {
  chords: Vec<Chord>,
  total: f32,
  first: Option<Point>,
}

impl SampledPath {
  pub(crate) fn from_path(path: &Path) -> SampledPath {
    let finite_pt = |p: Point| p.x.is_finite() && p.y.is_finite();
    let mut chords = Vec::new();
    let mut total = 0.0_f32;
    let mut first = None;
    let mut at: Option<Point> = None;
    let mut start = Point::default();

    let mut push_line = |from: Point, to: Point| {
      if !finite_pt(from) || !finite_pt(to) {
        return;
      }
      let dx = to.x - from.x;
      let dy = to.y - from.y;
      let len = dx.hypot(dy);
      if len > 1e-6 && len.is_finite() {
        let start_dist = total;
        total += len;
        chords.push(Chord {
          from,
          to,
          start_dist,
          end_dist: total,
          angle: dy.atan2(dx).to_degrees(),
        });
      }
    };

    for &command in &path.commands {
      match command {
        PathCommand::MoveTo(p) => {
          if finite_pt(p) {
            first.get_or_insert(p);
            at = Some(p);
            start = p;
          }
        }
        PathCommand::LineTo(to) => {
          if finite_pt(to) {
            if let Some(from) = at {
              push_line(from, to);
            } else {
              first.get_or_insert(to);
              start = to;
            }
            at = Some(to);
          }
        }
        PathCommand::QuadTo { control, to } => {
          if finite_pt(control) && finite_pt(to) {
            let p0 = at.unwrap_or_else(|| {
              first.get_or_insert(control);
              start = control;
              control
            });
            const STEPS: usize = 16;
            let mut prev = p0;
            for i in 1..=STEPS {
              let u = i as f32 / STEPS as f32;
              let r = 1.0 - u;
              let next = Point::new(
                r * r * p0.x + 2.0 * r * u * control.x + u * u * to.x,
                r * r * p0.y + 2.0 * r * u * control.y + u * u * to.y,
              );
              push_line(prev, next);
              prev = next;
            }
            at = Some(to);
          }
        }
        PathCommand::CubicTo {
          first: c1,
          second: c2,
          to,
        } => {
          if finite_pt(c1) && finite_pt(c2) && finite_pt(to) {
            let p0 = at.unwrap_or_else(|| {
              first.get_or_insert(c1);
              start = c1;
              c1
            });
            const STEPS: usize = 24;
            let mut prev = p0;
            for i in 1..=STEPS {
              let u = i as f32 / STEPS as f32;
              let r = 1.0 - u;
              let r2 = r * r;
              let u2 = u * u;
              let next = Point::new(
                r2 * r * p0.x + 3.0 * r2 * u * c1.x + 3.0 * r * u2 * c2.x + u2 * u * to.x,
                r2 * r * p0.y + 3.0 * r2 * u * c1.y + 3.0 * r * u2 * c2.y + u2 * u * to.y,
              );
              push_line(prev, next);
              prev = next;
            }
            at = Some(to);
          }
        }
        PathCommand::Arc {
          center,
          radius,
          start: from_deg,
          sweep,
        } => {
          if finite_pt(center)
            && radius.is_finite()
            && radius >= 0.0
            && from_deg.is_finite()
            && sweep.is_finite()
          {
            let sweep = sweep.clamp(-360.0, 360.0);
            let arc_pt = |deg: f32| {
              let (sin, cos) = deg.to_radians().sin_cos();
              Point::new(center.x + radius * cos, center.y + radius * sin)
            };
            let p0 = arc_pt(from_deg);
            if let Some(prev) = at {
              push_line(prev, p0);
            } else {
              first.get_or_insert(p0);
              start = p0;
            }
            if radius > 0.0 && sweep != 0.0 {
              let steps = ((sweep.abs() / 6.0).ceil() as usize).clamp(4, 72);
              let mut prev = p0;
              for i in 1..=steps {
                let next = arc_pt(from_deg + sweep * (i as f32 / steps as f32));
                push_line(prev, next);
                prev = next;
              }
              at = Some(arc_pt(from_deg + sweep));
            } else {
              at = Some(p0);
            }
          }
        }
        PathCommand::Close => {
          if let Some(prev) = at {
            push_line(prev, start);
            at = Some(start);
          }
        }
      }
    }

    SampledPath {
      chords,
      total,
      first,
    }
  }

  pub(crate) fn length(&self) -> f32 {
    self.total
  }

  /// Point and tangent angle (degrees clockwise from +x) at fraction `t`.
  pub(crate) fn sample(&self, t: f32) -> Option<(Point, f32)> {
    let first = self.first?;
    if self.chords.is_empty() || self.total <= 0.0 {
      return Some((first, 0.0));
    }
    let t = if t.is_nan() { 0.0 } else { t.clamp(0.0, 1.0) };
    let target = t * self.total;
    let idx = self
      .chords
      .partition_point(|chord| chord.end_dist < target)
      .min(self.chords.len() - 1);
    let chord = self.chords[idx];
    let span = chord.end_dist - chord.start_dist;
    let u = if span > 0.0 {
      ((target - chord.start_dist) / span).clamp(0.0, 1.0)
    } else {
      0.0
    };
    let point = Point::new(
      chord.from.x + (chord.to.x - chord.from.x) * u,
      chord.from.y + (chord.to.y - chord.from.y) * u,
    );
    Some((point, chord.angle))
  }
}

/// The arc rounding the corner at `at`, between the edge from `before`
/// and the edge to `after`, by `radius`, shrunk to take at most half of
/// each edge: its center, radius, start angle and sweep in degrees, as
/// [`Path::arc`] takes them. `None` keeps the corner sharp.
fn corner_arc(
  before: Point,
  at: Point,
  after: Point,
  radius: f32,
) -> Option<(Point, f32, f32, f32)> {
  let (in_x, in_y) = (at.x - before.x, at.y - before.y);
  let (out_x, out_y) = (after.x - at.x, after.y - at.y);
  let (into, out) = (in_x.hypot(in_y), out_x.hypot(out_y));
  if radius <= 0.0 || into == 0.0 || out == 0.0 {
    return None;
  }
  let (ax, ay, bx, by) = (in_x / into, in_y / into, out_x / out, out_y / out);
  let cross = ax * by - ay * bx;
  let turn = cross.abs().atan2(ax * bx + ay * by);
  // Straight on, or straight back, leaves no arc to fit.
  if !(1e-4..std::f32::consts::PI - 1e-4).contains(&turn) {
    return None;
  }
  let half = (turn / 2.0).tan();
  let reach = (radius * half).min(into / 2.0).min(out / 2.0);
  let radius = reach / half;
  // Positive turns clockwise on screen, where y grows downward.
  let side = cross.signum();
  let start = Point::new(at.x - ax * reach, at.y - ay * reach);
  let center = Point::new(start.x - side * ay * radius, start.y + side * ax * radius);
  let angle = (start.y - center.y).atan2(start.x - center.x).to_degrees();
  Some((center, radius, angle, side * turn.to_degrees()))
}

/// How a stroke's open ends look.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cap {
  /// Cut square at the end. The default.
  #[default]
  Butt,
  /// A half circle past the end.
  Round,
  /// A half square past the end.
  Square,
}

/// How a stroke turns its corners.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Join {
  /// A sharp point, cut flat where it would reach past 4 widths. The
  /// default.
  #[default]
  Miter,
  /// A round corner.
  Round,
  /// A corner cut flat.
  Bevel,
}

/// How a [`Canvas`] draws along a path: its width in logical pixels, its
/// paint, its ends, its corners and its dashes.
///
/// ```
/// use crabshell_ui::{Cap, Color, Join, Stroke};
///
/// let ring = Stroke::new(4.0, Color::hex("#89b4fa")).cap(Cap::Round);
/// let grid = Stroke::new(1.0, Color::rgba(255, 255, 255, 40)).dash(&[4.0, 2.0], 0.0);
/// let line = Stroke::new(2.0, Color::hex("#a6e3a1")).join(Join::Round);
/// ```
#[derive(Clone, Debug, PartialEq)]
#[must_use]
pub struct Stroke {
  /// How wide it is. 0 draws nothing.
  pub width: f32,
  /// What it is painted with.
  pub paint: Paint,
  /// How its open ends look.
  pub cap: Cap,
  /// How it turns corners.
  pub join: Join,
  /// The lengths of its dashes and the gaps between them, in turn, or
  /// empty for a solid line. An odd list is repeated, as an HTML
  /// canvas's `setLineDash` does.
  pub dash: Vec<f32>,
  /// How far into the dash pattern the stroke starts.
  pub dash_offset: f32,
}

impl Stroke {
  /// A solid stroke `width` wide, with butt ends and miter corners.
  pub fn new(width: f32, paint: impl Into<Paint>) -> Stroke {
    Stroke {
      width,
      paint: paint.into(),
      cap: Cap::default(),
      join: Join::default(),
      dash: Vec::new(),
      dash_offset: 0.0,
    }
  }

  /// Sets how its open ends look, dashes' included.
  pub fn cap(mut self, cap: Cap) -> Stroke {
    self.cap = cap;
    self
  }

  /// Sets how it turns corners.
  pub fn join(mut self, join: Join) -> Stroke {
    self.join = join;
    self
  }

  /// Dashes it: `pattern` holds the lengths of dashes and the gaps
  /// between them, in turn, and `offset` is how far into it the stroke
  /// starts.
  pub fn dash(mut self, pattern: &[f32], offset: f32) -> Stroke {
    self.dash = pattern.to_vec();
    self.dash_offset = offset;
    self
  }
}

/// One drawing a paint closure recorded, for the renderer.
#[derive(Clone, Debug, PartialEq)]
pub enum CanvasOp {
  /// The inside of a path, by the nonzero winding rule.
  Fill(Path, Paint),
  /// Along a path.
  Stroke(Path, Stroke),
  /// The inside of a path, by the nonzero winding rule, blurred by a
  /// number of logical pixels, in a color.
  Shadow(Path, f32, Color),
}

/// What a [`Canvas`]'s paint closure draws with. Each run starts with a
/// clean canvas, and what it draws replaces the last run's drawing.
pub struct Pen {
  size: Size,
  ops: Vec<CanvasOp>,
  commands: usize,
  /// How many dashes its strokes are cut into, at most.
  dashes: f32,
  /// Why the first drawing it skipped was skipped.
  skipped: Option<String>,
}

impl Pen {
  fn new(size: Size) -> Pen {
    Pen {
      size,
      ops: Vec::new(),
      commands: 0,
      dashes: 0.0,
      skipped: None,
    }
  }

  /// The canvas's size in logical pixels, from its last layout.
  pub fn size(&self) -> Size {
    self.size
  }

  /// Fills the inside of `path` with `paint`, a [`Color`] or a
  /// [`Gradient`] laid over the canvas's box.
  pub fn fill(&mut self, path: &Path, paint: impl Into<Paint>) {
    let commands = path.commands.len();
    match check_path(path) {
      Ok(()) => self.record(CanvasOp::Fill(path.clone(), paint.into()), commands, 0.0),
      Err(reason) => self.skip(reason),
    }
  }

  /// Draws along `path` with `stroke`.
  pub fn stroke(&mut self, path: &Path, stroke: &Stroke) {
    if stroke.width == 0.0 {
      return;
    }
    let checked = check_path(path).and_then(|()| check_stroke(path, stroke));
    match checked {
      Ok((dash, dashes)) => {
        let commands = path.commands.len() + dash.len();
        let stroke = Stroke {
          dash,
          ..stroke.clone()
        };
        self.record(CanvasOp::Stroke(path.clone(), stroke), commands, dashes);
      }
      Err(reason) => self.skip(reason),
    }
  }

  /// Fills the inside of `path` with `color`, blurred by `blur` logical
  /// pixels as a style's [`Shadow`](crate::Shadow) is, a Gaussian of half
  /// that, so a shape casts a soft shadow or glow under what is drawn
  /// next. A blur that isn't finite, is negative or reaches more than 64
  /// pixels past the path (one and a half blurs) is skipped and logged.
  pub fn shadow(&mut self, path: &Path, blur: f32, color: Color) {
    if !(blur >= 0.0 && shadow_reach(blur) <= MOST_SHADOW_REACH) {
      self.skip(format!(
        "a shadow blurred by {blur}, which isn't a number from 0 whose one and a half blurs stay within {MOST_SHADOW_REACH} pixels"
      ));
      return;
    }
    let commands = path.commands.len();
    match check_path(path) {
      Ok(()) => self.record(CanvasOp::Shadow(path.clone(), blur, color), commands, 0.0),
      Err(reason) => self.skip(reason),
    }
  }

  fn record(&mut self, op: CanvasOp, commands: usize, dashes: f32) {
    if self.commands + commands > MOST_COMMANDS {
      self.skip(format!(
        "more than {MOST_COMMANDS} path commands and dash lengths in one run"
      ));
      return;
    }
    if self.dashes + dashes > MOST_DASHES {
      self.skip(format!("more than {MOST_DASHES} dashes in one run"));
      return;
    }
    self.commands += commands;
    self.dashes += dashes;
    self.ops.push(op);
  }

  fn skip(&mut self, reason: String) {
    self.skipped.get_or_insert(reason);
  }
}

/// Whether `n` is a number a canvas takes.
fn usable(n: f32) -> bool {
  n.is_finite() && n.abs() <= MOST_COORDINATE
}

/// Refuses a path with a number that isn't finite, is past
/// [`MOST_COORDINATE`], or is a negative radius.
fn check_path(path: &Path) -> Result<(), String> {
  for command in &path.commands {
    let (points, numbers): (&[Point], &[f32]) = match command {
      PathCommand::MoveTo(point) | PathCommand::LineTo(point) => (std::slice::from_ref(point), &[]),
      PathCommand::QuadTo { control, to } => (&[*control, *to], &[]),
      PathCommand::CubicTo { first, second, to } => (&[*first, *second, *to], &[]),
      PathCommand::Arc {
        center,
        radius,
        start,
        sweep,
      } => {
        if *radius < 0.0 {
          return Err(format!("an arc with a negative radius, {radius}"));
        }
        (std::slice::from_ref(center), &[*radius, *start, *sweep])
      }
      PathCommand::Close => (&[], &[]),
    };
    let all = points
      .iter()
      .flat_map(|p| [p.x, p.y])
      .chain(numbers.iter().copied());
    if let Some(bad) = all.into_iter().find(|&n| !usable(n)) {
      return Err(format!(
        "a path holding {bad}, which isn't a finite number within {MOST_COORDINATE}"
      ));
    }
  }
  Ok(())
}

/// Refuses a stroke whose width or dashes the renderer can't draw, and
/// gives its dash pattern with an even number of lengths and at most how
/// many dashes it cuts its path into.
fn check_stroke(path: &Path, stroke: &Stroke) -> Result<(Vec<f32>, f32), String> {
  if !(usable(stroke.width) && stroke.width > 0.0) {
    return Err(format!("a stroke {} wide", stroke.width));
  }
  if stroke.dash.is_empty() {
    return Ok((Vec::new(), 0.0));
  }
  if !usable(stroke.dash_offset) || stroke.dash.iter().any(|&n| !(usable(n) && n >= 0.0)) {
    return Err(format!(
      "a dash pattern {:?} at offset {}",
      stroke.dash, stroke.dash_offset
    ));
  }
  let mut dash = stroke.dash.clone();
  if dash.len() % 2 == 1 {
    dash.extend_from_within(..);
  }
  let interval: f32 = dash.iter().sum();
  let dashes = path_length(path) / interval * (dash.len() / 2) as f32;
  if !(interval > 0.0 && dashes.is_finite()) {
    return Err(format!("a dash pattern {:?}", stroke.dash));
  }
  Ok((dash, dashes))
}

/// At least the length of `path`: the lengths of its control polygons
/// and arcs.
fn path_length(path: &Path) -> f32 {
  /// The distance from `at` to `to`, which becomes where the path is.
  fn step(at: &mut Option<Point>, to: Point) -> f32 {
    let from = at.replace(to).unwrap_or(to);
    (to.x - from.x).hypot(to.y - from.y)
  }
  let (mut length, mut at, mut start) = (0.0, None, Point::default());
  for command in &path.commands {
    // As drawn, a path that doesn't start with a move starts a piece at
    // the first point of its first command.
    if at.is_none() {
      let first = match *command {
        PathCommand::MoveTo(point) | PathCommand::LineTo(point) => Some(point),
        PathCommand::QuadTo { control, .. } => Some(control),
        PathCommand::CubicTo { first, .. } => Some(first),
        PathCommand::Arc {
          center,
          radius,
          start,
          ..
        } => {
          let (sin, cos) = start.to_radians().sin_cos();
          Some(Point::new(center.x + radius * cos, center.y + radius * sin))
        }
        PathCommand::Close => None,
      };
      if let Some(first) = first {
        (at, start) = (Some(first), first);
      }
    }
    length += match *command {
      PathCommand::MoveTo(to) => {
        (at, start) = (Some(to), to);
        0.0
      }
      PathCommand::LineTo(to) => step(&mut at, to),
      PathCommand::QuadTo { control, to } => step(&mut at, control) + step(&mut at, to),
      PathCommand::CubicTo { first, second, to } => {
        step(&mut at, first) + step(&mut at, second) + step(&mut at, to)
      }
      PathCommand::Arc {
        center,
        radius,
        start: from,
        sweep,
      } => {
        let point = |degrees: f32| {
          let (sin, cos) = degrees.to_radians().sin_cos();
          Point::new(center.x + radius * cos, center.y + radius * sin)
        };
        let sweep = sweep.clamp(-360.0, 360.0);
        let line = step(&mut at, point(from));
        at = Some(point(from + sweep));
        line + radius * sweep.abs().to_radians()
      }
      PathCommand::Close => step(&mut at, start),
    };
  }
  length
}

/// The part of a canvas, in its logical pixels, where drawing `new` in
/// place of `old` can change a pixel, or `None` when nothing can. Ops are
/// compared in order. Where a fill or a solid stroke keeps its paint, only
/// the pieces of its path that changed count: outside them every point
/// keeps its winding, so a drawer moving on a screen-sized canvas repaints
/// around the drawer. A new paint or fill rule, a dashed stroke, whose dashes all move
/// along, or an op added or gone counts its whole path.
pub(crate) fn changed_area(old: &[CanvasOp], new: &[CanvasOp]) -> Option<Rect> {
  let mut area = Reach::default();
  for index in 0..old.len().max(new.len()) {
    match (old.get(index), new.get(index)) {
      (Some(a), Some(b)) if a == b => {}
      (Some(CanvasOp::Fill(a, paint)), Some(CanvasOp::Fill(b, same)))
        if paint == same && a.rule == b.rule =>
      {
        area.add(changed_pieces(&pieces(a, true), &pieces(b, true)), 0.0);
      }
      (Some(CanvasOp::Stroke(a, stroke)), Some(CanvasOp::Stroke(b, same)))
        if stroke == same && stroke.dash.is_empty() =>
      {
        let changed = changed_pieces(&pieces(a, false), &pieces(b, false));
        area.add(changed, stroke_reach(stroke));
      }
      (Some(CanvasOp::Shadow(a, blur, color)), Some(CanvasOp::Shadow(b, same, too)))
        if blur == same && color == too && a.rule == b.rule =>
      {
        let changed = changed_pieces(&pieces(a, true), &pieces(b, true));
        area.add(changed, shadow_reach(*blur));
      }
      (a, b) => {
        for op in [a, b].into_iter().flatten() {
          area.add(op_reach(op), 0.0);
        }
      }
    }
  }
  area.rect()
}

/// How far past its path a stroke can paint: a miter's point, at most
/// twice the width, and a pixel for a hairline's antialiasing.
fn stroke_reach(stroke: &Stroke) -> f32 {
  2.0 * stroke.width + 1.0
}

/// How far past its path a shadow paints: one and a half blurs, past
/// which it fades below a 255th, as a style's shadow does.
fn shadow_reach(blur: f32) -> f32 {
  1.5 * blur
}

/// Everywhere `op` paints.
fn op_reach(op: &CanvasOp) -> Reach {
  match op {
    CanvasOp::Fill(path, _) => Reach::around(&pieces(path, true), 0.0),
    CanvasOp::Stroke(path, stroke) => Reach::around(&pieces(path, false), stroke_reach(stroke)),
    CanvasOp::Shadow(path, blur, _) => Reach::around(&pieces(path, true), shadow_reach(*blur)),
  }
}

/// The pieces of `old` and `new` past their common start and end.
fn changed_pieces(old: &[Piece], new: &[Piece]) -> Reach {
  let start = old.iter().zip(new).take_while(|(a, b)| a == b).count();
  let end = old[start..]
    .iter()
    .rev()
    .zip(new[start..].iter().rev())
    .take_while(|(a, b)| a == b)
    .count();
  let mut reach = Reach::around(&old[start..old.len() - end], 0.0);
  reach.add(Reach::around(&new[start..new.len() - end], 0.0), 0.0);
  reach
}

/// One piece of a path as drawn: where it starts and how it goes on, a
/// closing line as a line back to its piece's start.
#[derive(Clone, Copy, PartialEq)]
struct Piece {
  from: Point,
  to: PathCommand,
}

/// `path`'s pieces in order, as the renderer draws it: a line or curve
/// with no piece started starts one at its first point, and an arc starts
/// with a line from where the path is. `fill` adds the line a fill closes
/// each open piece with.
fn pieces(path: &Path, fill: bool) -> Vec<Piece> {
  let mut out = Vec::with_capacity(path.commands.len() + 1);
  // Where the path is, where its piece started, and whether a fill must
  // close it.
  let (mut at, mut start, mut open) = (None::<Point>, Point::default(), false);
  let close = |out: &mut Vec<Piece>, at: Point, start: Point, open: bool| {
    if fill && open && at != start {
      out.push(Piece {
        from: at,
        to: PathCommand::LineTo(start),
      });
    }
  };
  for &command in &path.commands {
    let first = match command {
      PathCommand::MoveTo(to) => {
        if let Some(at) = at {
          close(&mut out, at, start, open);
        }
        (at, start, open) = (Some(to), to, false);
        continue;
      }
      PathCommand::Close => {
        if let Some(from) = at {
          out.push(Piece {
            from,
            to: PathCommand::LineTo(start),
          });
          (at, open) = (Some(start), false);
        }
        continue;
      }
      PathCommand::LineTo(to) => to,
      PathCommand::QuadTo { control, .. } => control,
      PathCommand::CubicTo { first, .. } => first,
      PathCommand::Arc {
        center,
        radius,
        start,
        ..
      } => arc_point(center, radius, start),
    };
    let from = *at.get_or_insert_with(|| {
      start = first;
      first
    });
    out.push(Piece { from, to: command });
    open = true;
    at = Some(match command {
      PathCommand::LineTo(to)
      | PathCommand::QuadTo { to, .. }
      | PathCommand::CubicTo { to, .. } => to,
      PathCommand::Arc {
        center,
        radius,
        start,
        sweep,
      } => arc_point(center, radius, start + sweep.clamp(-360.0, 360.0)),
      PathCommand::MoveTo(_) | PathCommand::Close => unreachable!("handled above"),
    });
  }
  if let Some(at) = at {
    close(&mut out, at, start, open);
  }
  out
}

/// The point `degrees` clockwise from 3 o'clock on the circle around
/// `center`.
fn arc_point(center: Point, radius: f32, degrees: f32) -> Point {
  let (sin, cos) = degrees.to_radians().sin_cos();
  Point::new(center.x + radius * cos, center.y + radius * sin)
}

/// The box around some pieces' points, curves' control points and arcs'
/// whole circles, which hold every point the pieces pass, grown by how
/// far each paints past them.
#[derive(Default)]
struct Reach(Option<(Point, Point)>);

impl Reach {
  fn around(pieces: &[Piece], by: f32) -> Reach {
    let mut reach = Reach::default();
    for piece in pieces {
      reach.point(piece.from, by);
      match piece.to {
        PathCommand::MoveTo(to) | PathCommand::LineTo(to) => reach.point(to, by),
        PathCommand::QuadTo { control, to } => {
          reach.point(control, by);
          reach.point(to, by);
        }
        PathCommand::CubicTo { first, second, to } => {
          reach.point(first, by);
          reach.point(second, by);
          reach.point(to, by);
        }
        PathCommand::Arc { center, radius, .. } => reach.point(center, by + radius),
        PathCommand::Close => {}
      }
    }
    reach
  }

  /// Adds the square `by` around `point`.
  fn point(&mut self, point: Point, by: f32) {
    let (low, high) = (
      Point::new(point.x - by, point.y - by),
      Point::new(point.x + by, point.y + by),
    );
    self.0 = Some(match self.0 {
      None => (low, high),
      Some((a, b)) => (
        Point::new(a.x.min(low.x), a.y.min(low.y)),
        Point::new(b.x.max(high.x), b.y.max(high.y)),
      ),
    });
  }

  /// Adds `other`, grown by `by`.
  fn add(&mut self, other: Reach, by: f32) {
    if let Some((low, high)) = other.0 {
      self.point(low, by);
      self.point(high, by);
    }
  }

  /// The box, a pixel past every side for the antialiasing, or `None` if
  /// it holds no point.
  fn rect(&self) -> Option<Rect> {
    let (low, high) = self.0?;
    Some(Rect::new(
      low.x - 1.0,
      low.y - 1.0,
      high.x - low.x + 2.0,
      high.y - low.y + 2.0,
    ))
  }
}

/// A box a config draws on with paths, arcs, curves and dashed strokes,
/// for progress rings, graphs and audio visualizers.
///
/// The paint closure gets a [`Pen`] and runs when the canvas is first
/// laid out, when its laid-out size changes, and when a signal it read
/// changes; each run replaces the drawing, and repaints only where the
/// new drawing can differ. Coordinates are logical pixels from the canvas's
/// top-left, and the drawing is cut to its box and rounded corners. Size
/// it with its style's `width` and `height`, or let its parent stretch
/// it, as any box. A panic in the closure is logged with the canvas's
/// path, such as `PanelWindow[DP-1]/Row/Canvas[2].paint`, and the last
/// drawing stays.
///
/// A new drawing repaints only around the pieces of its paths that
/// changed, as far as a stroke reaches, so a drawer opening out of a
/// screen-sized frame repaints about the drawer. A new paint, a dashed
/// stroke, or a canvas a transform turns or scales repaints its whole
/// path or box. On the CPU, a draw strokes the paths once, and each
/// repainted 64-pixel tile fills the pieces in its own rows, so one
/// screen-sized canvas costs about what a grid of small ones would.
///
/// ```
/// use crabshell_ui::{Canvas, Cap, Color, Path, Point, Stroke, Style};
///
/// # let cx = crabshell_ui::Cx::new(crabshell_reactive::Runtime::current().new_owner());
/// let charge = cx.signal(0.6_f32);
/// let ring = Canvas::new(move |pen| {
///     let size = pen.size();
///     let middle = Point::new(size.width / 2.0, size.height / 2.0);
///     let radius = size.width.min(size.height) / 2.0 - 3.0;
///     let arc = Path::new().arc(middle, radius, -90.0, 360.0 * charge.get());
///     pen.stroke(&arc, &Stroke::new(4.0, Color::hex("#a6e3a1")).cap(Cap::Round));
/// })
/// .style(Style::new().width(24.0).height(24.0));
/// ```
pub struct Canvas {
  paint: Box<dyn FnMut(&mut Pen)>,
  common: Common,
}

impl Canvas {
  /// A canvas `paint` draws on.
  pub fn new(paint: impl FnMut(&mut Pen) + 'static) -> Canvas {
    Canvas {
      paint: Box::new(paint),
      common: Common::default(),
    }
  }

  /// Sets the style: its `width` and `height` size the canvas, and its
  /// background and border are drawn under the drawing.
  pub fn style(mut self, style: impl crate::IntoProp<Style>) -> Canvas {
    crate::prop::add_style(&mut self.common.style, style.into_prop());
    self
  }

  visibility_methods!();
}

impl Widget for Canvas {
  fn into_element(self: Box<Self>) -> Element {
    Element {
      name: "Canvas",
      common: self.common,
      kind: ElementKind::Canvas(self.paint),
      children: Vec::new(),
    }
  }
}

/// What a canvas node holds: the last run's drawing.
#[derive(Default)]
pub(crate) struct CanvasNode {
  pub(crate) ops: Vec<CanvasOp>,
}

impl Tree {
  /// Runs `paint` in an effect under the canvas's owner once the canvas
  /// has a size, and again whenever that size or a signal it read
  /// changes, storing what it drew.
  pub(crate) fn bind_canvas(&mut self, id: NodeId, mut paint: Box<dyn FnMut(&mut Pen)>) {
    let Some(node) = self.node_mut(id) else {
      return;
    };
    let cx = node.cx.clone();
    let path = Rc::clone(&node.path);
    // `None` until the first layout says how large it is.
    let size = cx.signal(None::<Size>);
    node.measure = Some(Rc::new(move |laid: Size| {
      size.try_set(Some(laid));
    }));
    let tree = self.this.clone();
    let label = format!("{path}.paint");
    let mut logged = false;
    cx.effect(move || {
      let Some(size) = size.get() else {
        return;
      };
      let mut pen = Pen::new(size);
      // The user's closure runs before the tree is borrowed.
      paint(&mut pen);
      let Pen { ops, skipped, .. } = pen;
      if let Some(reason) = skipped
        && !std::mem::replace(&mut logged, true)
      {
        tracing::warn!(
          "{path}.paint drew {reason}, so that drawing is skipped; later ones aren't logged"
        );
      }
      let Some(tree) = tree.upgrade() else {
        return;
      };
      let mut tree = borrow(&tree);
      let Some(NodeKind::Canvas(canvas)) = tree.node_mut(id).map(|node| &mut node.kind) else {
        return;
      };
      let changed = changed_area(&canvas.ops, &ops);
      canvas.ops = ops;
      if let Some(area) = changed {
        tree.repaint_part(id, area);
      }
    })
    .named(label);
  }
}
