//! A style's or a canvas's gradient worked out for each pixel and
//! dithered, so a subtle one across a wide bar shows no steps.

use crabshell_ui::{Color, Gradient, GradientShape};
use tiny_skia::{
  FillRule, FilterQuality, GradientStop, LinearGradient, Mask, Pattern, Pixmap, PixmapMut, Point,
  RadialGradient, Shader, SpreadMode, SweepGradient, Transform,
};

use super::blend::floor_byte;
use super::transition::put_row;
use super::{Painter, mul, over};

/// A 4 by 4 ordered dither: where in a step each pixel of a block rounds
/// up, in sixteenths.
const BAYER: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

/// Where a gradient's colors run, in buffer pixels.
enum Laid {
  /// From `start` to `end`.
  Linear(Point, Point),
  /// Out from the center to `reach`.
  Radial(Point, f32),
  /// Clockwise around the center from this many degrees past 12 o'clock.
  Sweep(Point, f32),
}

/// A gradient's colors on a pixmap of their own, placed at `x`, `y` in
/// the pixmap they are drawn into.
pub(super) struct Ramp {
  pixels: Pixmap,
  x: f32,
  y: f32,
}

impl Ramp {
  /// Fills `path`, in the pixmap's pixels, with these colors. It blends
  /// them through a mask of the path itself, which is faster than
  /// tiny-skia's pattern shader. The mask covers the whole pixmap, so the
  /// path is cut only where a fill would cut it.
  pub(super) fn fill(&self, pixmap: &mut PixmapMut<'_>, path: &tiny_skia::Path) {
    let Some(mut mask) = Mask::new(pixmap.width(), pixmap.height()) else {
      return;
    };
    mask.fill_path(path, FillRule::Winding, true, Transform::identity());
    let (width, stride) = (self.pixels.width() as usize, pixmap.width() as usize);
    let (x, y) = (self.x as usize, self.y as usize);
    let data = pixmap.data_mut();
    for (row, colors) in self.pixels.data().chunks_exact(width * 4).enumerate() {
      let start = (y + row) * stride + x;
      let covered = &mask.data()[start..start + width];
      if covered.iter().fold(255, |all, coverage| all & coverage) == 255 {
        put_row(&mut data[start * 4..(start + width) * 4], colors);
        continue;
      }
      for (column, (&color, &coverage)) in colors.as_chunks::<4>().0.iter().zip(covered).enumerate()
      {
        let source = match coverage {
          0 => continue,
          255 => color,
          _ => color.map(|channel| mul(channel, coverage)),
        };
        over(data, (start + column) * 4, source);
      }
    }
  }

  /// The colors as a shader, each pixel where it was worked out for.
  pub(super) fn shader(&self) -> Shader<'_> {
    Pattern::new(
      self.pixels.as_ref(),
      SpreadMode::Pad,
      FilterQuality::Nearest,
      1.0,
      Transform::from_translate(self.x, self.y),
    )
  }
}

impl Painter<'_> {
  /// `gradient` laid across `area`, a box in this pixmap's pixels, worked
  /// out over the part of `within` inside a `width` by `height` pixmap.
  /// Each pixel's color is worked out in buffer pixels and dithered by
  /// less than a step, by its place in the buffer, so every tile, and a
  /// ramp over any part of the box, works out the same color for it.
  pub(super) fn ramp(
    &self,
    gradient: &Gradient,
    area: tiny_skia::Rect,
    within: tiny_skia::Rect,
    (width, height): (u32, u32),
  ) -> Option<Ramp> {
    let x0 = within.left().floor().max(0.0) as u32;
    let y0 = within.top().floor().max(0.0) as u32;
    let x1 = (within.right().ceil().max(0.0) as u32).min(width);
    let y1 = (within.bottom().ceil().max(0.0) as u32).min(height);
    let mut pixels = Pixmap::new(x1.checked_sub(x0)?, y1.checked_sub(y0)?)?;
    let worked = &self.work.gradient_pixels;
    worked.set(worked.get() + u64::from(pixels.width()) * u64::from(pixels.height()));
    let laid = self.lay_out(gradient, area);
    let stops = even(gradient);
    // The buffer pixel the ramp starts at; tiles start on whole pixels.
    let (left, top) = (
      (self.grid.left + x0 as f32).round() as i64,
      (self.grid.top + y0 as f32).round() as i64,
    );
    // A row at a time, each step over all of it, which vectorizes.
    let columns = pixels.width() as usize;
    let mut along = vec![0.0_f32; columns];
    let mut colors = [(); 4].map(|()| vec![0.0_f32; columns]);
    let mut dithers = vec![0.0_f32; columns];
    for (row, line) in pixels.data_mut().chunks_exact_mut(columns * 4).enumerate() {
      let y = top + row as i64;
      laid.row(left as f32, y as f32 + 0.5, &mut along);
      colors_at(&stops, &along, &mut colors);
      // Rounding moved by under half a step either way: a sixteenth
      // and a half past the floor, from the pixel's cell.
      let cells = BAYER[y.rem_euclid(4) as usize];
      let cells = cells.iter().cycle().skip(left.rem_euclid(4) as usize);
      for (dither, &cell) in dithers.iter_mut().zip(cells) {
        *dither = (f32::from(cell) + 0.5) / 16.0;
      }
      let [r, g, b, a] = &colors;
      let colors = r.iter().zip(g).zip(b).zip(a).zip(&dithers);
      let line = line.as_chunks_mut::<4>().0;
      for (pixel, ((((&r, &g), &b), &a), &dither)) in line.iter_mut().zip(colors) {
        // Alpha takes the same threshold, so a fade to clear doesn't
        // band, and a channel no more than alpha stays no more.
        let alpha = u32::from(floor_byte(a * 255.0 + dither));
        let channel = |value: f32| u32::from(floor_byte(value * a * 255.0 + dither)).min(alpha);
        let word = channel(r) | channel(g) << 8 | channel(b) << 16 | alpha << 24;
        *pixel = word.to_le_bytes();
      }
    }
    Some(Ramp {
      pixels,
      x: x0 as f32,
      y: y0 as f32,
    })
  }

  /// `gradient` across `area`, a box in this pixmap's pixels, as
  /// tiny-skia's undithered shader, for a mask. It is laid out in buffer
  /// pixels and moved onto the pixmap, so every tile works out the same
  /// value for a pixel.
  pub(super) fn shader(
    &self,
    gradient: &Gradient,
    area: tiny_skia::Rect,
  ) -> Option<Shader<'static>> {
    let stops = stops(gradient)
      .into_iter()
      .map(|(at, color)| {
        let color = tiny_skia::Color::from_rgba8(color.r, color.g, color.b, color.a);
        GradientStop::new(at, color)
      })
      .collect();
    let moved = Transform::from_translate(-self.grid.left, -self.grid.top);
    match self.lay_out(gradient, area) {
      Laid::Linear(start, end) => LinearGradient::new(start, end, stops, SpreadMode::Pad, moved),
      Laid::Radial(middle, reach) => {
        // tiny-skia refuses one too small to draw, which leaves the end.
        let end = gradient.stops().last()?.1;
        let end = tiny_skia::Color::from_rgba8(end.r, end.g, end.b, end.a);
        RadialGradient::new(middle, 0.0, middle, reach, stops, SpreadMode::Pad, moved)
          .or(Some(Shader::SolidColor(end)))
      }
      Laid::Sweep(middle, angle) => {
        // tiny-skia's start at 3 o'clock, and it skips a start angle
        // other than 0 when the sweep is a whole turn, so it is turned.
        let turn = Transform::from_rotate_at(angle - 90.0, middle.x, middle.y);
        let at = moved.pre_concat(turn);
        SweepGradient::new(middle, 0.0, 360.0, stops, SpreadMode::Pad, at)
      }
    }
  }

  /// Where `gradient`'s colors run across `area`, a box in this pixmap's
  /// pixels, in buffer pixels.
  fn lay_out(&self, gradient: &Gradient, area: tiny_skia::Rect) -> Laid {
    let (left, top) = (area.left() + self.grid.left, area.top() + self.grid.top);
    let (width, height) = (area.width(), area.height());
    let middle = Point::from_xy(left + width / 2.0, top + height / 2.0);
    let (x, y) = (gradient.center.x, gradient.center.y);
    let center = Point::from_xy(left + width * x, top + height * y);
    match gradient.shape {
      GradientShape::Linear(angle) => {
        // As CSS: 0 degrees points up, and the line is long enough for
        // its ends to meet the corners.
        let (sin, cos) = angle.to_radians().sin_cos();
        let half = (width * sin.abs() + height * cos.abs()) / 2.0;
        let (dx, dy) = (sin * half, -cos * half);
        let start = Point::from_xy(middle.x - dx, middle.y - dy);
        let end = Point::from_xy(middle.x + dx, middle.y + dy);
        Laid::Linear(start, end)
      }
      GradientShape::Radial => {
        let reach = match gradient.radius {
          // 0 or less leaves only the end color, as `at` reads it.
          Some(radius) => (radius * self.grid.scale).max(0.0),
          None => {
            // To the farthest corner: the far side on each axis.
            let dx = width * x.max(1.0 - x);
            let dy = height * y.max(1.0 - y);
            (dx * dx + dy * dy).sqrt()
          }
        };
        Laid::Radial(center, reach)
      }
      // As CSS: 0 degrees points up and the colors go clockwise.
      GradientShape::Sweep(angle) => Laid::Sweep(center, angle),
      _ => Laid::Radial(center, 0.0),
    }
  }
}

impl Laid {
  /// How far along the colors each pixel's middle is, from 0 to 1, in the
  /// row at `y` from the pixel at `left`.
  fn row(&self, left: f32, y: f32, out: &mut [f32]) {
    // Through `i32`, whose cast to `f32` vectorizes.
    let pixels = (0_i32..).map(|column| left + column as f32 + 0.5);
    let pixels = out.iter_mut().zip(pixels);
    match *self {
      Laid::Linear(start, end) => {
        let (dx, dy) = (end.x - start.x, end.y - start.y);
        let (down, length) = ((y - start.y) * dy, dx * dx + dy * dy);
        for (t, x) in pixels {
          *t = ((x - start.x) * dx + down) / length;
        }
      }
      Laid::Radial(_, reach) if reach <= 0.0 => out.fill(1.0),
      Laid::Radial(middle, reach) => {
        for (t, x) in pixels {
          let (dx, dy) = (x - middle.x, y - middle.y);
          *t = (dx * dx + dy * dy).sqrt() / reach;
        }
      }
      // Clockwise from 12 o'clock, with y down.
      Laid::Sweep(middle, angle) => {
        for (t, x) in pixels {
          let turned = (x - middle.x).atan2(middle.y - y).to_degrees();
          *t = ((turned - angle) / 360.0).rem_euclid(1.0);
        }
      }
    }
    for t in out {
      *t = if t.is_nan() { 0.0 } else { t.clamp(0.0, 1.0) };
    }
  }
}

/// `gradient`'s stops as tiny-skia takes them. tiny-skia blends colors
/// before their alpha, so a clear stop would fade through its own color;
/// as in CSS, each side of one fades out in its neighbor's.
fn stops(gradient: &Gradient) -> Vec<(f32, Color)> {
  let given = gradient.stops();
  let mut stops = Vec::with_capacity(given.len() * 2);
  for (index, &(at, color)) in given.iter().enumerate() {
    if color.a > 0 {
      stops.push((at, color));
      continue;
    }
    for neighbor in [index.checked_sub(1), Some(index + 1)]
      .into_iter()
      .flatten()
    {
      if let Some(&(_, near)) = given.get(neighbor) {
        stops.push((at, Color::rgba(near.r, near.g, near.b, 0)));
      }
    }
  }
  stops
}

/// [`stops`] from 0 to 1 in order, as tiny-skia evens them out, each
/// color's channels from 0 to 1, alpha not applied.
fn even(gradient: &Gradient) -> Vec<(f32, [f32; 4])> {
  let channels = |color: Color| [color.r, color.g, color.b, color.a].map(|c| f32::from(c) / 255.0);
  let given = stops(gradient);
  let mut stops = Vec::with_capacity(given.len() + 2);
  let mut last = 0.0;
  for &(at, color) in &given {
    let at = if at.is_nan() {
      0.0
    } else {
      at.clamp(last, 1.0)
    };
    if stops.is_empty() && at > 0.0 {
      stops.push((0.0, channels(color)));
    }
    stops.push((at, channels(color)));
    last = at;
  }
  if let Some(&(at, color)) = stops.last()
    && at < 1.0
  {
    stops.push((1.0, color));
  }
  stops
}

/// The color each of `along` of the way along `stops`, a channel at a time,
/// blended before its alpha is applied, as tiny-skia does.
fn colors_at(stops: &[(f32, [f32; 4])], along: &[f32], colors: &mut [Vec<f32>; 4]) {
  let last = stops.last().map_or([0.0; 4], |&(_, color)| color);
  for (line, value) in colors.iter_mut().zip(last) {
    line.fill(value);
  }
  // Backward, so the first pair that ends past `t` is what stays.
  for pair in stops.windows(2).rev() {
    let ((from, a), (to, b)) = (pair[0], pair[1]);
    for (channel, line) in colors.iter_mut().enumerate() {
      let (a, change) = (a[channel], b[channel] - a[channel]);
      for (value, &t) in line.iter_mut().zip(along) {
        let f = ((t - from) / (to - from)).clamp(0.0, 1.0);
        *value = if t < to { a + change * f } else { *value };
      }
    }
  }
}
