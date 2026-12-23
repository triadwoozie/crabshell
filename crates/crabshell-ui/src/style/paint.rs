//! Visual box primitives: borders, corner radii, gradients, shadows, masks,
//! padding, and layout quarter-turns.

use super::Color;
#[cfg(doc)]
use super::Style;
use crate::animation::Animate;
use crate::geometry::{Point, Rect};

/// A turn the layout sees, for [`Style::rotate_layout`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quarter {
  /// A quarter turn clockwise: text reads down.
  Clockwise,
  /// A half turn: upside down, the same size.
  Half,
  /// A quarter turn counterclockwise: text reads up.
  Counterclockwise,
}

impl Quarter {
  /// Whether the turn swaps the widget's width and height.
  pub(crate) const fn swaps(self) -> bool {
    !matches!(self, Quarter::Half)
  }

  /// The turn's sine and cosine, clockwise on screen.
  pub(crate) const fn sin_cos(self) -> (f32, f32) {
    match self {
      Quarter::Clockwise => (1.0, 0.0),
      Quarter::Half => (0.0, -1.0),
      Quarter::Counterclockwise => (-1.0, 0.0),
    }
  }
}

/// One side of a [`Border`]: its width and color, and optionally a second
/// color for its inner half, as a bevel's two rings or an etched line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BorderSide {
  /// The width in logical pixels.
  pub width: f32,
  /// The color, of the whole side or of its outer half.
  pub color: Color,
  /// The color of the inner half, or `None` for one color.
  pub inner: Option<Color>,
  /// The side's own dash, `on` and `off` in logical pixels, which wins
  /// over the style's [`border_dash`](Style::border_dash).
  pub dash: Option<(f32, f32)>,
}

impl BorderSide {
  /// A side `width` logical pixels wide in `color`.
  pub const fn new(width: f32, color: Color) -> BorderSide {
    BorderSide {
      width,
      color,
      inner: None,
      dash: None,
    }
  }

  /// Paints the inner half of the side in `color`, rounded down to whole
  /// pixels, so a side 2 wide is a line of each.
  pub const fn inner(self, color: Color) -> BorderSide {
    BorderSide {
      inner: Some(color),
      ..self
    }
  }

  /// Dashes this side alone along its middle line, `on` and `off` logical
  /// pixels, as Qt's `border-top-style: dashed` and its kin; an `on` of 0
  /// draws round dots `off` apart. It works as
  /// [`Style::border_dash`] does on each side.
  pub const fn dash(self, on: f32, off: f32) -> BorderSide {
    BorderSide {
      dash: Some((on, off)),
      ..self
    }
  }

  /// The width, 0 when it isn't a finite positive number.
  fn drawn_width(&self) -> f32 {
    if self.width.is_finite() {
      self.width.max(0.0)
    } else {
      0.0
    }
  }

  /// The side 0 wide in its colors made transparent, to fade from or to.
  fn clear(&self) -> BorderSide {
    let clear = |c: Color| Color::rgba(c.r, c.g, c.b, 0);
    BorderSide {
      width: 0.0,
      color: clear(self.color),
      inner: self.inner.map(clear),
      dash: self.dash,
    }
  }
}

/// A side's width and colors move, an inner color only one side sets from
/// or to the side's own; its dashes are the target's.
impl Animate for BorderSide {
  fn lerp(&self, to: &BorderSide, t: f32) -> BorderSide {
    let inner = match (self.inner, to.inner) {
      (None, None) => None,
      (from, end) => Some(from.unwrap_or(self.color).lerp(&end.unwrap_or(to.color), t)),
    };
    BorderSide {
      width: self.width.lerp(&to.width, t),
      color: self.color.lerp(&to.color, t),
      inner,
      dash: to.dash,
    }
  }

  fn numbers(&self, out: &mut Vec<f32>) {
    out.push(self.width);
    self.color.numbers(out);
    if let Some(inner) = self.inner {
      inner.numbers(out);
    }
  }

  fn with_numbers(&self, numbers: &mut std::slice::Iter<'_, f32>) -> BorderSide {
    BorderSide {
      width: self.width.with_numbers(numbers),
      color: self.color.with_numbers(numbers),
      inner: self.inner.map(|inner| inner.with_numbers(numbers)),
      dash: self.dash,
    }
  }
}

/// A border drawn inside a widget's edge, a [`BorderSide`] each side. It
/// takes no layout space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Border {
  /// The top side.
  pub top: BorderSide,
  /// The right side.
  pub right: BorderSide,
  /// The bottom side.
  pub bottom: BorderSide,
  /// The left side.
  pub left: BorderSide,
}

impl Border {
  /// The same `side` all round.
  pub const fn all(side: BorderSide) -> Border {
    Border {
      top: side,
      right: side,
      bottom: side,
      left: side,
    }
  }

  /// The four sides, clockwise from the top.
  pub const fn sides(&self) -> [BorderSide; 4] {
    [self.top, self.right, self.bottom, self.left]
  }

  /// Each side's width in logical pixels, clockwise from the top, 0 for
  /// one that isn't a finite positive number.
  pub fn widths(&self) -> [f32; 4] {
    self.sides().map(|side| side.drawn_width())
  }

  pub(super) fn clear(&self) -> Border {
    Border {
      top: self.top.clear(),
      right: self.right.clear(),
      bottom: self.bottom.clear(),
      left: self.left.clear(),
    }
  }
}

/// Each side moves on its own.
impl Animate for Border {
  fn lerp(&self, to: &Border, t: f32) -> Border {
    Border {
      top: self.top.lerp(&to.top, t),
      right: self.right.lerp(&to.right, t),
      bottom: self.bottom.lerp(&to.bottom, t),
      left: self.left.lerp(&to.left, t),
    }
  }

  fn numbers(&self, out: &mut Vec<f32>) {
    for side in self.sides() {
      side.numbers(out);
    }
  }

  fn with_numbers(&self, numbers: &mut std::slice::Iter<'_, f32>) -> Border {
    Border {
      top: self.top.with_numbers(numbers),
      right: self.right.with_numbers(numbers),
      bottom: self.bottom.with_numbers(numbers),
      left: self.left.with_numbers(numbers),
    }
  }
}

/// How round each corner of a widget's box is: the radius in logical
/// pixels, 0 for a square corner. When two corners on a side need more
/// than its length, all four shrink by the same factor until they fit,
/// as in CSS, so two on one side never overlap.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Radii {
  /// The top-left corner.
  pub top_left: f32,
  /// The top-right corner.
  pub top_right: f32,
  /// The bottom-right corner.
  pub bottom_right: f32,
  /// The bottom-left corner.
  pub bottom_left: f32,
}

impl Radii {
  /// Every corner `radius` round.
  pub const fn all(radius: f32) -> Radii {
    Radii {
      top_left: radius,
      top_right: radius,
      bottom_right: radius,
      bottom_left: radius,
    }
  }

  /// The four, from the top left clockwise.
  pub const fn corners(&self) -> [f32; 4] {
    [
      self.top_left,
      self.top_right,
      self.bottom_right,
      self.bottom_left,
    ]
  }

  /// These corners on a `width` by `height` box, as CSS fits them: a
  /// number that isn't one, or a negative one, is 0, and when two corners
  /// on a side add up to more than its length, all four are multiplied
  /// by the one factor that makes the tightest side fit. Drawing and
  /// pointer input both use it, so they agree.
  pub fn fit(&self, width: f32, height: f32) -> Radii {
    let [top_left, top_right, bottom_right, bottom_left] =
      fit_corners(self.corners(), width, height);
    Radii {
      top_left,
      top_right,
      bottom_right,
      bottom_left,
    }
  }

  /// Whether `point` is inside `rect` with these corners, [fitted](Self::fit)
  /// to it, after `insets` are taken off each side, clockwise from the
  /// top, and each corner loses the larger of its two sides'.
  pub(crate) fn contains(&self, rect: Rect, insets: [f32; 4], point: Point) -> bool {
    let [top, right, bottom, left] = insets;
    let inner = Rect::new(
      rect.x + left,
      rect.y + top,
      rect.width - left - right,
      rect.height - top - bottom,
    );
    if !inner.contains(point) {
      return false;
    }
    let [top_left, top_right, bottom_right, bottom_left] =
      self.fit(rect.width, rect.height).corners();
    let [top_left, top_right, bottom_right, bottom_left] = [
      top_left - top.max(left),
      top_right - top.max(right),
      bottom_right - bottom.max(right),
      bottom_left - bottom.max(left),
    ]
    .map(|r| r.max(0.0));
    let (left, top, right, bottom) = (inner.x, inner.y, inner.right(), inner.bottom());
    // Each corner's circle, and the side of its middle the corner is on.
    [
      (top_left, left + top_left, top + top_left, -1.0, -1.0),
      (top_right, right - top_right, top + top_right, 1.0, -1.0),
      (
        bottom_right,
        right - bottom_right,
        bottom - bottom_right,
        1.0,
        1.0,
      ),
      (
        bottom_left,
        left + bottom_left,
        bottom - bottom_left,
        -1.0,
        1.0,
      ),
    ]
    .into_iter()
    .all(|(r, cx, cy, sx, sy)| {
      let (dx, dy) = (point.x - cx, point.y - cy);
      r <= 0.0 || dx * sx <= 0.0 || dy * sy <= 0.0 || dx.hypot(dy) <= r
    })
  }
}

/// `corners`, from the top left clockwise, fitted to a `width` by
/// `height` box as [`Radii::fit`] says.
pub(crate) fn fit_corners(corners: [f32; 4], width: f32, height: f32) -> [f32; 4] {
  // A radius past this is a pill's either way, and two of them still add
  // up to a finite number.
  const MOST: f32 = 1e6;
  let corners = corners.map(|r| if r.is_nan() { 0.0 } else { r.clamp(0.0, MOST) });
  let [top_left, top_right, bottom_right, bottom_left] = corners;
  let sides = [
    (width, top_left + top_right),
    (height, top_right + bottom_right),
    (width, bottom_right + bottom_left),
    (height, bottom_left + top_left),
  ];
  let factor = sides
    .into_iter()
    .filter(|&(_, radii)| radii > 0.0)
    // `max` makes a side that isn't a number 0, leaving no corners.
    .fold(1.0_f32, |factor, (side, radii)| {
      factor.min(side.max(0.0) / radii)
    });
  corners.map(|r| r * factor)
}

/// Each corner moves on its own.
impl Animate for Radii {
  fn lerp(&self, to: &Radii, t: f32) -> Radii {
    Radii {
      top_left: self.top_left.lerp(&to.top_left, t),
      top_right: self.top_right.lerp(&to.top_right, t),
      bottom_right: self.bottom_right.lerp(&to.bottom_right, t),
      bottom_left: self.bottom_left.lerp(&to.bottom_left, t),
    }
  }

  fn numbers(&self, out: &mut Vec<f32>) {
    out.extend(self.corners());
  }

  fn with_numbers(&self, numbers: &mut std::slice::Iter<'_, f32>) -> Radii {
    let [top_left, top_right, bottom_right, bottom_left] =
      self.corners().map(|corner| corner.with_numbers(numbers));
    Radii {
      top_left,
      top_right,
      bottom_right,
      bottom_left,
    }
  }
}

/// Colors that blend into each other across a widget's box, drawn over
/// its background with the same corners.
///
/// ```
/// use crabshell_ui::{Color, Gradient, Style};
///
/// const DUSK: Style = Style::new().gradient(
///     Gradient::linear(90.0, Color::hex("#1e1e2e"), Color::hex("#45475a"))
///         .stop(0.5, Color::hex("#313244")),
/// );
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gradient {
  /// Which way the colors run.
  pub shape: GradientShape,
  /// Where a radial or sweep gradient is centered, as fractions of the
  /// box: 0, 0 is its top-left corner and 1, 1 its bottom-right. 0.5, 0.5
  /// by default. A linear gradient ignores it.
  pub center: Point,
  /// A radial gradient's radius in logical pixels, or `None`, the
  /// default, to reach the farthest corner from its center. Other shapes
  /// ignore it.
  pub radius: Option<f32>,
  /// The first `count` hold each color and where it sits, from 0 at the
  /// start to 1 at the end.
  stops: [(f32, Color); 8],
  count: u8,
}

/// Which way a [`Gradient`]'s colors run.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum GradientShape {
  /// Along a line through the middle at this many degrees, as in CSS: 0
  /// runs from the bottom up, 90 from left to right, 180 from the top
  /// down. Its ends meet the corners.
  Linear(f32),
  /// In circles out from the gradient's [`center`](Gradient::center) to
  /// its [`radius`](Gradient::radius).
  Radial,
  /// Around the gradient's [`center`](Gradient::center), clockwise from
  /// this many degrees, as CSS's `conic-gradient(from …)`: 0 starts at 12
  /// o'clock, 90 at 3.
  Sweep(f32),
}

impl Gradient {
  /// A gradient from `from` to `to` along a line at `angle` degrees: 0
  /// runs from the bottom up, 90 from left to right.
  pub const fn linear(angle: f32, from: Color, to: Color) -> Gradient {
    Gradient::new(GradientShape::Linear(angle), from, to)
  }

  /// A gradient from `from` in the middle to `to` at the farthest corner.
  /// [`center`](Gradient::center) moves the middle and
  /// [`radius`](Gradient::radius) sets how far it reaches.
  ///
  /// ```
  /// use crabshell_ui::{Color, Gradient, Style};
  ///
  /// // A glow up and to the right, 42 pixels across.
  /// const GLOW: Style = Style::new().gradient(
  ///     Gradient::radial(Color::rgba(255, 255, 255, 89), Color::rgba(255, 255, 255, 0))
  ///         .center(0.7, 0.3)
  ///         .radius(42.0),
  /// );
  /// ```
  pub const fn radial(from: Color, to: Color) -> Gradient {
    Gradient::new(GradientShape::Radial, from, to)
  }

  /// A gradient from `from` to `to` once around the middle, clockwise
  /// from `angle` degrees: 0 starts at 12 o'clock, 90 at 3, as CSS's
  /// `conic-gradient(from 90deg, …)`. The end meets the start there.
  /// [`center`](Gradient::center) moves the middle.
  ///
  /// ```
  /// use crabshell_ui::{Color, Gradient, Style};
  ///
  /// const RING: Style = Style::new().radius(20.0).gradient(
  ///     Gradient::sweep(0.0, Color::hex("#89b4fa"), Color::hex("#89b4fa"))
  ///         .stop(0.5, Color::hex("#f5c2e7")),
  /// );
  /// ```
  pub const fn sweep(angle: f32, from: Color, to: Color) -> Gradient {
    Gradient::new(GradientShape::Sweep(angle), from, to)
  }

  const fn new(shape: GradientShape, from: Color, to: Color) -> Gradient {
    Gradient {
      shape,
      center: Point::new(0.5, 0.5),
      radius: None,
      stops: [
        (0.0, from),
        (1.0, to),
        (1.0, to),
        (1.0, to),
        (1.0, to),
        (1.0, to),
        (1.0, to),
        (1.0, to),
      ],
      count: 2,
    }
  }

  /// Adds `color` at `at`, from 0 to 1, before the end color. Add them
  /// in order. A gradient has at most eight colors, so a seventh stop
  /// panics, which is a compile error in a `const`.
  pub const fn stop(self, at: f32, color: Color) -> Gradient {
    assert!(self.count < 8, "a gradient has at most eight colors");
    let mut stops = self.stops;
    let last = self.count as usize - 1;
    stops[last + 1] = stops[last];
    stops[last] = (at, color);
    Gradient {
      stops,
      count: self.count + 1,
      ..self
    }
  }

  /// Centers a radial or sweep gradient at `x`, `y`, fractions of the
  /// box: 0, 0 is its top-left corner and 1, 1 its bottom-right. The
  /// default is 0.5, 0.5. A center outside the box works, as CSS's
  /// `at 120% 50%`. A linear gradient ignores it.
  pub const fn center(self, x: f32, y: f32) -> Gradient {
    Gradient {
      center: Point::new(x, y),
      ..self
    }
  }

  /// Sets a radial gradient's radius to `radius` logical pixels, instead
  /// of reaching the farthest corner from its center. Past the radius
  /// the end color holds, as in CSS, and a radius of 0 or less leaves only
  /// the end color. Other shapes ignore it.
  pub const fn radius(self, radius: f32) -> Gradient {
    Gradient {
      radius: Some(radius),
      ..self
    }
  }

  /// Each color and where it sits, from the start to the end.
  pub fn stops(&self) -> &[(f32, Color)] {
    &self.stops[..usize::from(self.count)]
  }

  /// `t` of the way from this gradient to `to`, or `None` when their
  /// shapes or numbers of colors differ.
  pub(super) fn blend(&self, to: &Gradient, t: f32) -> Option<Gradient> {
    let shape = match (self.shape, to.shape) {
      (GradientShape::Linear(from), GradientShape::Linear(to)) => {
        GradientShape::Linear(from.lerp(&to, t))
      }
      (GradientShape::Radial, GradientShape::Radial) => GradientShape::Radial,
      (GradientShape::Sweep(from), GradientShape::Sweep(to)) => {
        GradientShape::Sweep(from.lerp(&to, t))
      }

      _ => return None,
    };
    // A radius only one side sets has no length to blend from.
    let radius = match (self.radius, to.radius) {
      (Some(from), Some(to)) => Some(from.lerp(&to, t)),
      (None, None) => None,
      _ => return None,
    };
    if self.count != to.count {
      return None;
    }
    let mut stops = to.stops;
    for (stop, (from, to)) in stops.iter_mut().zip(self.stops.iter().zip(to.stops)) {
      *stop = (from.0.lerp(&to.0, t), from.1.lerp(&to.1, t));
    }
    Some(Gradient {
      shape,
      center: self.center.lerp(&to.center, t),
      radius,
      stops,
      count: to.count,
    })
  }

  /// This gradient with every color transparent.
  pub(super) fn clear(mut self) -> Gradient {
    for (_, color) in &mut self.stops {
      color.a = 0;
    }
    self
  }
}

/// Its angle, center, radius and stops move. One of another shape, number
/// of colors, or with a radius only one sets is the target at once.
impl Animate for Gradient {
  fn lerp(&self, to: &Gradient, t: f32) -> Gradient {
    self.blend(to, t).unwrap_or(*to)
  }

  fn numbers(&self, out: &mut Vec<f32>) {
    if let GradientShape::Linear(angle) | GradientShape::Sweep(angle) = self.shape {
      out.push(angle);
    }
    self.center.numbers(out);
    out.extend(self.radius);
    for (at, color) in self.stops() {
      out.push(*at);
      color.numbers(out);
    }
  }

  fn with_numbers(&self, numbers: &mut std::slice::Iter<'_, f32>) -> Gradient {
    let mut gradient = *self;
    if let GradientShape::Linear(angle) | GradientShape::Sweep(angle) = &mut gradient.shape {
      *angle = angle.with_numbers(numbers);
    }
    gradient.center = self.center.with_numbers(numbers);
    gradient.radius = self.radius.map(|radius| radius.with_numbers(numbers));
    for (at, color) in &mut gradient.stops[..usize::from(self.count)] {
      *at = at.with_numbers(numbers);
      *color = color.with_numbers(numbers);
    }
    gradient
  }
}

/// A shadow cast by a widget's box, as CSS's `box-shadow`: the box's
/// shape moved by `x` and `y`, grown by `spread` and blurred over `blur`
/// logical pixels. Unlike CSS's, it is drawn under the box too, so a
/// translucent background shows it through, unless it is
/// [`cut_out`](Shadow::cut_out). An [`inset`](Shadow::inset) one is drawn
/// inside the box instead. A style has one shadow; a second comes from a
/// box wrapped around the widget.
///
/// ```
/// use crabshell_ui::{Color, Shadow, Style};
///
/// const CARD: Style = Style::new()
///     .background(Color::hex("#1e1e2e"))
///     .radius(8.0)
///     .shadow(Shadow::new(0.0, 4.0, 12.0, Color::rgba(0, 0, 0, 96)));
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
  /// How far right it is moved.
  pub x: f32,
  /// How far down it is moved.
  pub y: f32,
  /// How far its edge is blurred. 0 is a sharp edge.
  pub blur: f32,
  /// How much larger than the box it is on each side, or smaller when
  /// negative.
  pub spread: f32,
  /// Its color.
  pub color: Color,
  /// Whether it is left out under the box, as under translucent glass.
  pub cut_out: bool,
  /// Whether it is cast by what the widget and its children draw,
  /// through their alpha, instead of by its box.
  pub follow_content: bool,
  /// Whether it is drawn inside the box, around a hole of the box's
  /// shape, instead of outside it.
  pub inset: bool,
}

impl Shadow {
  /// A shadow moved by `x` and `y` and blurred over `blur`, the box's
  /// size.
  pub const fn new(x: f32, y: f32, blur: f32, color: Color) -> Shadow {
    Shadow {
      x,
      y,
      blur,
      spread: 0.0,
      color,
      cut_out: false,
      follow_content: false,
      inset: false,
    }
  }

  /// The same shadow `spread` larger on each side.
  pub const fn spread(self, spread: f32) -> Shadow {
    Shadow { spread, ..self }
  }

  /// The same shadow left out under the box's own shape, so a translucent
  /// background, such as glass the compositor blurs, shows what is
  /// behind it instead of the shadow. CSS's `box-shadow` is always drawn
  /// this way.
  pub const fn cut_out(self) -> Shadow {
    Shadow {
      cut_out: true,
      ..self
    }
  }

  /// The same shadow cast by what the widget and everything inside it
  /// draw, through their alpha, instead of by its box, so text and icons
  /// get a drop shadow, as Qt's `MultiEffect` shadow gives. It is drawn
  /// under them, offset, spread and blurred as a box shadow is, and
  /// after a [`mask`](Style::mask), so it follows the masked shape. Cut
  /// out, it is left out under the content's own alpha.
  ///
  /// It costs a blur each time the content repaints, so give a plain box
  /// a box shadow instead. One reaching more than 64 logical pixels past
  /// the content, its spread plus one and a half blurs, isn't drawn and
  /// is logged once.
  ///
  /// ```
  /// use crabshell_ui::{Color, Shadow, Style};
  ///
  /// const LABEL: Style = Style::new()
  ///     .color(Color::hex("#cdd6f4"))
  ///     .shadow(Shadow::new(0.0, 1.0, 3.0, Color::rgba(0, 0, 0, 160)).follow_content());
  /// ```
  pub const fn follow_content(self) -> Shadow {
    Shadow {
      follow_content: true,
      ..self
    }
  }

  /// The same shadow drawn inside the box, as CSS's `box-shadow: inset`:
  /// over the background and under the border and content, everywhere
  /// inside the border but a hole of the box's shape, moved by `x` and
  /// `y`, shrunk by `spread` and blurred, so a pressed button or a well
  /// looks sunk in. It never reaches past the box, and it is always cast
  /// by the box, so [`follow_content`](Shadow::follow_content) and
  /// [`cut_out`](Shadow::cut_out) do nothing to it.
  ///
  /// ```
  /// use crabshell_ui::{Color, Shadow, Style};
  ///
  /// const PRESSED: Style = Style::new()
  ///     .background(Color::hex("#313244"))
  ///     .radius(6.0)
  ///     .shadow(Shadow::new(0.0, 2.0, 6.0, Color::rgba(0, 0, 0, 128)).inset());
  /// ```
  pub const fn inset(self) -> Shadow {
    Shadow {
      inset: true,
      ..self
    }
  }

  /// Whether this shadow is cast by the content and can be: its numbers
  /// are finite and it reaches at most 64 logical pixels past what casts
  /// it, the size of its spread plus one and a half blurs. One reaching
  /// farther is left out whole and the content drawn without it, so the
  /// work of casting it stays bounded.
  pub fn casts_from_content(&self) -> bool {
    let reach = self.spread.abs() + 1.5 * self.blur.max(0.0);
    self.follow_content
      && !self.inset
      && [self.x, self.y, reach].iter().all(|n| n.is_finite())
      && reach <= 64.0
  }

  /// The area this shadow of `rect` covers: its shape, grown by one and a
  /// half blurs, past which the blur fades below a 255th. A spread that
  /// swallows the box still reaches between the edges it would have, so
  /// a fade from it stays within its start and end. A shadow with a
  /// number that isn't finite is never drawn, and an inset one stays
  /// inside, so each reaches only `rect`.
  pub(crate) fn reach(&self, rect: Rect) -> Rect {
    let grow = self.spread + 1.5 * self.blur.max(0.0);
    if self.inset || ![self.x, self.y, grow].iter().all(|n| n.is_finite()) {
      return rect;
    }
    let (left, right) = (rect.x + self.x - grow, rect.right() + self.x + grow);
    let (top, bottom) = (rect.y + self.y - grow, rect.bottom() + self.y + grow);
    Rect::new(
      left.min(right),
      top.min(bottom),
      (right - left).abs(),
      (bottom - top).abs(),
    )
  }

  /// This shadow, transparent.
  pub(super) fn clear(self) -> Shadow {
    Shadow {
      color: Color::rgba(self.color.r, self.color.g, self.color.b, 0),
      ..self
    }
  }
}

/// Its place, blur, spread and color move; whether it is inset, cut out or
/// cast by the content is the target's at once.
impl Animate for Shadow {
  fn lerp(&self, to: &Shadow, t: f32) -> Shadow {
    Shadow {
      x: self.x.lerp(&to.x, t),
      y: self.y.lerp(&to.y, t),
      blur: self.blur.lerp(&to.blur, t),
      spread: self.spread.lerp(&to.spread, t),
      color: self.color.lerp(&to.color, t),
      cut_out: to.cut_out,
      follow_content: to.follow_content,
      inset: to.inset,
    }
  }

  fn numbers(&self, out: &mut Vec<f32>) {
    out.extend([self.x, self.y, self.blur, self.spread]);
    self.color.numbers(out);
  }

  fn with_numbers(&self, numbers: &mut std::slice::Iter<'_, f32>) -> Shadow {
    Shadow {
      x: self.x.with_numbers(numbers),
      y: self.y.with_numbers(numbers),
      blur: self.blur.with_numbers(numbers),
      spread: self.spread.with_numbers(numbers),
      color: self.color.with_numbers(numbers),
      ..*self
    }
  }
}

/// Where a widget and everything inside it show, as Qt's `OpacityMask`:
/// what they draw is kept only where the mask is opaque, its alpha
/// multiplying theirs, and nothing shows outside the widget's box. Set it
/// with [`Style::mask`].
///
/// ```
/// use crabshell_ui::{Color, Gradient, Mask, Style};
///
/// const AVATAR: Style = Style::new().mask(Mask::ellipse());
/// // A list that fades out over its last fifth.
/// const FADING: Style = Style::new().mask(Mask::gradient(
///     Gradient::linear(180.0, Color::rgb(0, 0, 0), Color::rgba(0, 0, 0, 0))
///         .stop(0.8, Color::rgb(0, 0, 0)),
/// ));
/// const STAR: Style = Style::new().mask(Mask::image("/usr/share/my-shell/star.png"));
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum Mask {
  /// An ellipse filling the box.
  Ellipse,
  /// A gradient's alpha, laid over the box as a background's is.
  Gradient(Gradient),
  /// A file's alpha, stretched over the box. It is read through the
  /// [`Image`](crate::Image) loaders and their caps; one that is missing
  /// or refused is logged once and the widget is drawn unmasked.
  Image(&'static str),
}

impl Mask {
  /// An ellipse filling the box, for round avatars and album art.
  pub const fn ellipse() -> Mask {
    Mask::Ellipse
  }

  /// `gradient`'s alpha laid over the box, for lists and strips that fade
  /// out at an edge. Only the colors' alpha counts.
  pub const fn gradient(gradient: Gradient) -> Mask {
    Mask::Gradient(gradient)
  }

  /// The alpha of the image file at `path`, stretched over the box.
  ///
  /// The path is `&'static str`, so a style holding it can be a `const`.
  /// For a path made at run time, leak it once, outside any closure: a
  /// `String::leak` inside a `move || Style` binding leaks again each
  /// time the binding runs.
  ///
  /// ```
  /// use crabshell_ui::{Mask, Stack, Style};
  ///
  /// let home = std::env::var("HOME").unwrap_or_default();
  /// // Once, here, not in the closure below.
  /// let face: &'static str = format!("{home}/.face").leak();
  /// let avatar = Stack::new().style(move || Style::new().mask(Mask::image(face)));
  /// ```
  pub const fn image(path: &'static str) -> Mask {
    Mask::Image(path)
  }
}

/// Space between a widget's edge and its content, in logical pixels, on
/// each side.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Padding {
  /// Above the content.
  pub top: u32,
  /// Right of the content.
  pub right: u32,
  /// Below the content.
  pub bottom: u32,
  /// Left of the content.
  pub left: u32,
}
