//! A box: its background, border, shadows, gradients and masks.

use std::f64::consts::TAU;
use std::path::Path;

use crabshell_ui::{
  Color, Gradient, GradientShape, Mask, Radii, Rect, Region, RegionOp, RegionShape, Shadow, Style,
};
use vello::kurbo::{
  Affine, BezPath, Cap as KurboCap, Ellipse, Join as KurboJoin, Point, Rect as KurboRect,
  Stroke as KurboStroke,
};
use vello::peniko::{
  BlendMode, Brush, Color as PenikoColor, ColorStop, Compose, Extend, Fill,
  Gradient as PenikoGradient, ImageBrush, Mix,
};

use super::{
  BlurredAt, Encoder, append_rounded_rect, corner_pts, kurbo_rect, ltrb, rounded_rect_path,
  to_peniko_color,
};
use crate::draw::sides::{self, Sides};
use crate::draw::{self, Corners, fit_dash};

impl Encoder<'_, '_> {
  pub(super) fn draw_box(&mut self, rect: Rect, style: &Style) {
    let inset_shadow = style.shadow.filter(|shadow| shadow.inset);
    if style.background.is_none()
      && style.gradient.is_none()
      && style.border.is_none()
      && inset_shadow.is_none()
    {
      return;
    }
    let Some((area, corners)) = self.box_shape(rect, style) else {
      return;
    };
    let path = rounded_rect_path(area, corners);

    if let Some(color) = style.background
      && color.a > 0
    {
      self.scene.fill(
        Fill::NonZero,
        self.transform,
        to_peniko_color(color),
        None,
        &path,
      );
    }
    if let Some(gradient) = style.gradient {
      let (brush, brush_transform) = self.gradient_brush(&gradient, area);
      self.scene.fill(
        Fill::NonZero,
        self.transform,
        &brush,
        brush_transform,
        &path,
      );
    }
    if let Some(shadow) = inset_shadow {
      self.inset_shadow((area, corners), self.border_widths(style), &shadow);
    }
    let Some(border) = style.border else {
      return;
    };
    let widths = self.border_widths(style);
    let Some(color) = sides::uniform(&border) else {
      for (points, color) in sides::pieces(
        ltrb(area),
        corners,
        widths,
        &border,
        (style.border_dash, self.scale),
      ) {
        let mut piece = BezPath::new();
        for (index, (x, y)) in points.into_iter().enumerate() {
          let point = (f64::from(x), f64::from(y));
          if index == 0 {
            piece.move_to(point);
          } else {
            piece.line_to(point);
          }
        }
        piece.close_path();
        let paint = to_peniko_color(color);
        self
          .scene
          .fill(Fill::NonZero, self.transform, paint, None, &piece);
      }
      return;
    };
    {
      let width = widths[0];
      if width >= 1.0 && color.a > 0 {
        let dashed = style
          .border_dash
          .is_some_and(|dash| self.dashed_border((area, corners), width, color, dash));
        if !dashed {
          let w = f64::from(width);
          let mut ring = path;
          let inner = KurboRect::new(area.x0 + w, area.y0 + w, area.x1 - w, area.y1 - w);
          if inner.width() > 0.0 && inner.height() > 0.0 {
            append_rounded_rect(&mut ring, inner, draw::inset(corners, width));
          }
          self.scene.fill(
            Fill::EvenOdd,
            self.transform,
            to_peniko_color(color),
            None,
            &ring,
          );
        }
      }
    }
  }

  fn dashed_border(
    &mut self,
    (area, corners): (KurboRect, Corners),
    width: f32,
    color: Color,
    (on, off): (f32, f32),
  ) -> bool {
    let half = f64::from(width) / 2.0;
    let middle = KurboRect::new(
      area.x0 + half,
      area.y0 + half,
      area.x1 - half,
      area.y1 - half,
    );
    if middle.width() <= 0.0 || middle.height() <= 0.0 {
      return false;
    }
    let corners = draw::inset(corners, width / 2.0);
    let (on_px, off_px) = (on * self.scale, off * self.scale);
    let cap = if on_px == 0.0 {
      KurboCap::Round
    } else {
      KurboCap::Butt
    };
    let square: Vec<usize> = (0..4).filter(|&i| corners[i] <= 0.0).collect();

    if square.is_empty() {
      let rounding: f64 = corners
        .iter()
        .map(|&r| (2.0 - std::f64::consts::FRAC_PI_2) * f64::from(r))
        .sum();
      let perimeter = (2.0 * (middle.width() + middle.height()) - rounding) as f32;
      let Some((dash_on, dash_off)) = fit_dash(perimeter, on_px, off_px) else {
        return false;
      };
      let path = rounded_rect_path(middle, corners);
      let stroke = KurboStroke::new(f64::from(width))
        .with_caps(cap)
        .with_join(KurboJoin::Miter)
        .with_dashes(
          f64::from(dash_on) / 2.0,
          [f64::from(dash_on), f64::from(dash_off)],
        );
      self
        .scene
        .stroke(&stroke, self.transform, to_peniko_color(color), None, &path);
      return true;
    }

    // Check every run before drawing so a rejected pattern falls back cleanly to solid.
    let mut runs = Vec::with_capacity(square.len());
    for (at, &from) in square.iter().enumerate() {
      let to = square[(at + 1) % square.len()];
      let steps = (to + 4 - from - 1) % 4 + 1;
      let [.., mut was] = corner_pts(middle, corners, from);
      let mut run = BezPath::new();
      run.move_to(was);
      let mut length = 0.0_f64;
      for idx in (from + 1..=from + steps).map(|i| i % 4) {
        let [start, one, two, end] = corner_pts(middle, corners, idx);
        run.line_to(start);
        length += was.distance(start);
        if corners[idx] > 0.0 {
          run.curve_to(one, two, end);
          length += std::f64::consts::FRAC_PI_2 * f64::from(corners[idx]);
        }
        was = end;
      }
      let Some((dash_on, dash_off)) = fit_dash(length as f32, on_px, off_px) else {
        return false;
      };
      runs.push((run, dash_on, dash_off));
    }

    for (run, dash_on, dash_off) in runs {
      let stroke = KurboStroke::new(f64::from(width))
        .with_caps(cap)
        .with_join(KurboJoin::Miter)
        .with_dashes(
          f64::from(dash_on) / 2.0,
          [f64::from(dash_on), f64::from(dash_off)],
        );
      self
        .scene
        .stroke(&stroke, self.transform, to_peniko_color(color), None, &run);
    }
    if on_px > 0.0 {
      const IN: [(f64, f64); 4] = [(0.0, -1.0), (1.0, 0.0), (0.0, 1.0), (-1.0, 0.0)];
      let mut miters = BezPath::new();
      for &index in &square {
        let [pt, ..] = corner_pts(middle, corners, index);
        let ((ax, ay), (bx, by)) = (IN[index], IN[(index + 1) % 4]);
        miters.move_to((pt.x - half * ax, pt.y - half * ay));
        miters.line_to(pt);
        miters.line_to((pt.x + half * bx, pt.y + half * by));
      }
      let stroke = KurboStroke::new(f64::from(width))
        .with_caps(KurboCap::Butt)
        .with_join(KurboJoin::Miter);
      self.scene.stroke(
        &stroke,
        self.transform,
        to_peniko_color(color),
        None,
        &miters,
      );
    }
    true
  }

  pub(super) fn outer_shadow(&mut self, rect: Rect, style: &Style, shadow: &Shadow) {
    let numbers = [shadow.x, shadow.y, shadow.blur, shadow.spread];
    if shadow.color.a == 0 || !numbers.iter().all(|n| n.is_finite()) {
      return;
    }
    let Some((area, box_corners)) = self.box_shape(rect, style) else {
      return;
    };
    let spread = f64::from(shadow.spread * self.scale);
    let shape = KurboRect::new(
      area.x0 + f64::from(shadow.x * self.scale) - spread,
      area.y0 + f64::from(shadow.y * self.scale) - spread,
      area.x1 + f64::from(shadow.x * self.scale) + spread,
      area.y1 + f64::from(shadow.y * self.scale) + spread,
    );
    if shape.width() <= 0.0 || shape.height() <= 0.0 {
      return;
    }
    let corners = Radii {
      top_left: draw::spread_corners(box_corners, spread as f32)[0],
      top_right: draw::spread_corners(box_corners, spread as f32)[1],
      bottom_right: draw::spread_corners(box_corners, spread as f32)[2],
      bottom_left: draw::spread_corners(box_corners, spread as f32)[3],
    }
    .fit(shape.width() as f32, shape.height() as f32)
    .corners();
    let sigma = f64::from(shadow.blur.max(0.0) * self.scale) / 2.0;

    if sigma < 0.25 {
      let mut path = rounded_rect_path(shape, corners);
      if shadow.cut_out {
        let clip_rect = shape.union(area);
        self.scene.push_layer(
          Fill::NonZero,
          BlendMode::default(),
          1.0,
          self.transform,
          &clip_rect,
        );
        self.scene.fill(
          Fill::NonZero,
          self.transform,
          to_peniko_color(shadow.color),
          None,
          &path,
        );
        self.cut_out_box(area, box_corners, clip_rect);
        self.scene.pop_layer();
      } else {
        let _ = &mut path;
        self.scene.fill(
          Fill::NonZero,
          self.transform,
          to_peniko_color(shadow.color),
          None,
          &path,
        );
      }
      return;
    }

    let reach = 3.0 * sigma;
    let outer_rect = shape.inflate(reach, reach);
    let uniform = corners.iter().all(|&c| (c - corners[0]).abs() < 0.01);

    if shadow.cut_out {
      self.scene.push_layer(
        Fill::NonZero,
        BlendMode::default(),
        1.0,
        self.transform,
        &outer_rect,
      );
    }
    if uniform {
      self.scene.draw_blurred_rounded_rect(
        self.transform,
        shape,
        to_peniko_color(shadow.color),
        f64::from(corners[0]),
        sigma,
      );
    } else if let Some((blurred, at)) =
      self
        .shaders
        .engine
        .blurred_box(BlurredAt::new(shape, corners, sigma, shadow.color, false))
    {
      self.scene.draw_image(
        &ImageBrush::new(blurred.image()),
        self.transform * Affine::translate(at),
      );
    }
    if shadow.cut_out {
      self.cut_out_box(area, box_corners, outer_rect);
      self.scene.pop_layer();
    }
  }

  fn cut_out_box(&mut self, area: KurboRect, corners: Corners, bounds: KurboRect) {
    let box_path = rounded_rect_path(area, corners);
    self.scene.push_layer(
      Fill::NonZero,
      BlendMode::new(Mix::Normal, Compose::DestOut),
      1.0,
      self.transform,
      &bounds,
    );
    self.scene.fill(
      Fill::NonZero,
      self.transform,
      PenikoColor::WHITE,
      None,
      &box_path,
    );
    self.scene.pop_layer();
  }

  fn inset_shadow(
    &mut self,
    (area, corners): (KurboRect, Corners),
    border: Sides,
    shadow: &Shadow,
  ) {
    let numbers = [shadow.x, shadow.y, shadow.blur, shadow.spread];
    if shadow.color.a == 0 || !numbers.iter().all(|n| n.is_finite()) {
      return;
    }
    let Some(inside) = sides::inside(ltrb(area), border).map(kurbo_rect) else {
      return;
    };
    let inside_corners = sides::inset_sides(corners, border);
    let inside_path = rounded_rect_path(inside, inside_corners);
    let (ox, oy, spread) = (
      f64::from(shadow.x * self.scale),
      f64::from(shadow.y * self.scale),
      f64::from(shadow.spread * self.scale),
    );
    let hole = KurboRect::new(
      inside.x0 + ox + spread,
      inside.y0 + oy + spread,
      inside.x1 + ox - spread,
      inside.y1 + oy - spread,
    );
    let sigma = f64::from(shadow.blur.max(0.0) * self.scale) / 2.0;

    if hole.width() <= 0.0 || hole.height() <= 0.0 {
      self.scene.fill(
        Fill::NonZero,
        self.transform,
        to_peniko_color(shadow.color),
        None,
        &inside_path,
      );
      return;
    }
    let shrunk = draw::spread_corners(inside_corners, -(spread as f32));
    let hole_corners = Radii {
      top_left: shrunk[0],
      top_right: shrunk[1],
      bottom_right: shrunk[2],
      bottom_left: shrunk[3],
    }
    .fit(hole.width() as f32, hole.height() as f32)
    .corners();

    if sigma < 0.25 {
      self.scene.push_layer(
        Fill::NonZero,
        BlendMode::default(),
        1.0,
        self.transform,
        &inside_path,
      );
      self.scene.fill(
        Fill::NonZero,
        self.transform,
        to_peniko_color(shadow.color),
        None,
        &inside_path,
      );
      self.cut_out_box(hole, hole_corners, inside);
      self.scene.pop_layer();
      return;
    }

    let uniform = hole_corners
      .iter()
      .all(|&c| (c - hole_corners[0]).abs() < 0.01);
    if uniform {
      self.scene.draw_blurred_rounded_rect_in(
        &inside_path,
        self.transform,
        hole,
        to_peniko_color(shadow.color),
        f64::from(hole_corners[0]),
        sigma,
        true,
      );
    } else if let Some((blurred, at)) = self.shaders.engine.blurred_box(BlurredAt::new(
      hole,
      hole_corners,
      sigma,
      shadow.color,
      true,
    )) {
      self.scene.push_layer(
        Fill::NonZero,
        BlendMode::default(),
        1.0,
        self.transform,
        &inside_path,
      );
      self.scene.draw_image(
        &ImageBrush::new(blurred.image()),
        self.transform * Affine::translate(at),
      );
      self.scene.pop_layer();
    }
  }

  pub(super) fn apply_style_mask(&mut self, area: KurboRect, mask: &Mask) {
    match mask {
      Mask::Ellipse => {
        let ellipse = Ellipse::from_rect(area);
        self.scene.push_layer(
          Fill::NonZero,
          BlendMode::new(Mix::Normal, Compose::DestIn),
          1.0,
          self.transform,
          &area,
        );
        self.scene.fill(
          Fill::NonZero,
          self.transform,
          PenikoColor::WHITE,
          None,
          &ellipse,
        );
        self.scene.pop_layer();
      }
      Mask::Gradient(gradient) => {
        let (brush, brush_transform) = self.gradient_brush(gradient, area);
        self.scene.push_layer(
          Fill::NonZero,
          BlendMode::new(Mix::Normal, Compose::DestIn),
          1.0,
          self.transform,
          &area,
        );
        self.scene.fill(
          Fill::NonZero,
          self.transform,
          &brush,
          brush_transform,
          &area,
        );
        self.scene.pop_layer();
      }
      Mask::Image(path) => {
        let (w, h) = (area.width().round() as u32, area.height().round() as u32);
        if crate::images::check(w, h).is_err() {
          return;
        }
        let Some(picture) = self.icons.mask(Path::new(path), (w, h), self.scale) else {
          return;
        };
        let img = picture.image();
        self.scene.push_layer(
          Fill::NonZero,
          BlendMode::new(Mix::Normal, Compose::DestIn),
          1.0,
          self.transform,
          &area,
        );
        self.scene.draw_image(
          &ImageBrush::new(img),
          self.transform * Affine::translate((area.x0, area.y0)),
        );
        self.scene.pop_layer();
      }
      _ => {}
    }
  }

  pub(super) fn apply_region_mask(&mut self, rect: Rect, area: KurboRect, region: &Region) {
    self.scene.push_layer(
      Fill::NonZero,
      BlendMode::new(Mix::Normal, Compose::DestIn),
      region.alpha(),
      self.transform,
      &area,
    );
    self.draw_region(rect, area, region);
    self.scene.pop_layer();
  }

  fn draw_region(&mut self, rect: Rect, area: KurboRect, region: &Region) {
    if let Some(path) = self.region_shape_path(rect, region.shape()) {
      self.scene.fill(
        Fill::EvenOdd,
        self.transform,
        PenikoColor::WHITE,
        None,
        &path,
      );
    }
    for (op, next) in region.joined() {
      let compose = match op {
        RegionOp::Union => Compose::SrcOver,
        RegionOp::Subtract => Compose::DestOut,
        RegionOp::Intersect => Compose::DestIn,
        RegionOp::Xor => Compose::Xor,
      };
      self.scene.push_layer(
        Fill::NonZero,
        BlendMode::new(Mix::Normal, compose),
        next.alpha(),
        self.transform,
        &area,
      );
      self.draw_region(rect, area, next);
      self.scene.pop_layer();
    }
  }

  pub(super) fn region_shape_path(&self, rect: Rect, shape: RegionShape) -> Option<BezPath> {
    match shape {
      RegionShape::Empty => None,
      RegionShape::Rect(bounds, raw_corners) => {
        let r = self.region_bounds_rect(rect, bounds)?;
        let scaled = raw_corners.map(|radius| radius * self.scale);
        let corners = Radii {
          top_left: scaled[0],
          top_right: scaled[1],
          bottom_right: scaled[2],
          bottom_left: scaled[3],
        }
        .fit(r.width() as f32, r.height() as f32)
        .corners();
        Some(rounded_rect_path(r, corners))
      }
      RegionShape::Ellipse(bounds) => {
        let r = self.region_bounds_rect(rect, bounds)?;
        let ellipse = Ellipse::from_rect(r);
        let mut path = BezPath::new();
        use vello::kurbo::Shape as _;
        path.extend(ellipse.path_elements(0.1));
        Some(path)
      }
      RegionShape::Quad(corners) => {
        if !corners.iter().all(|[x, y]| x.is_finite() && y.is_finite()) {
          return None;
        }
        let s = f64::from(self.scale);
        let ox = f64::from(rect.x) * s;
        let oy = f64::from(rect.y) * s;
        let mut path = BezPath::new();
        path.move_to((
          ox + f64::from(corners[0][0]) * s,
          oy + f64::from(corners[0][1]) * s,
        ));
        for &[x, y] in &corners[1..] {
          path.line_to((ox + f64::from(x) * s, oy + f64::from(y) * s));
        }
        path.close_path();
        Some(path)
      }
    }
  }

  fn region_bounds_rect(&self, rect: Rect, [l, t, r, b]: [i32; 4]) -> Option<KurboRect> {
    let logical = Rect::new(
      rect.x + l as f32,
      rect.y + t as f32,
      (r - l) as f32,
      (b - t) as f32,
    );
    self.px_rect(logical)
  }

  pub(super) fn gradient_brush(
    &self,
    gradient: &Gradient,
    area: KurboRect,
  ) -> (Brush, Option<Affine>) {
    let stops: Vec<ColorStop> = gradient
      .stops()
      .iter()
      .map(|&(offset, color)| ColorStop {
        offset: if offset.is_nan() {
          0.0
        } else {
          offset.clamp(0.0, 1.0)
        },
        color: to_peniko_color(color).into(),
      })
      .collect();
    let (left, top) = (area.x0, area.y0);
    let (width, height) = (area.width(), area.height());
    let middle = Point::new(left + width / 2.0, top + height / 2.0);
    let center = Point::new(
      left + width * f64::from(gradient.center.x),
      top + height * f64::from(gradient.center.y),
    );
    match gradient.shape {
      GradientShape::Linear(angle) => {
        let (sin, cos) = f64::from(angle).to_radians().sin_cos();
        let half = (width * sin.abs() + height * cos.abs()) / 2.0;
        let (dx, dy) = (sin * half, -cos * half);
        let start = Point::new(middle.x - dx, middle.y - dy);
        let end = Point::new(middle.x + dx, middle.y + dy);
        let grad = PenikoGradient::new_linear(start, end)
          .with_extend(Extend::Pad)
          .with_stops(stops.as_slice());
        (Brush::Gradient(grad), None)
      }
      GradientShape::Radial => {
        let reach = match gradient.radius {
          Some(r) => (f64::from(r) * f64::from(self.scale)).max(0.0),
          None => {
            let dx = width * f64::from(gradient.center.x.max(1.0 - gradient.center.x));
            let dy = height * f64::from(gradient.center.y.max(1.0 - gradient.center.y));
            (dx * dx + dy * dy).sqrt()
          }
        };
        if reach <= 0.0 {
          let end = gradient
            .stops()
            .last()
            .map_or(Color::rgba(0, 0, 0, 0), |&(_, c)| c);
          return (Brush::Solid(to_peniko_color(end)), None);
        }
        let grad = PenikoGradient::new_radial(center, reach as f32)
          .with_extend(Extend::Pad)
          .with_stops(stops.as_slice());
        (Brush::Gradient(grad), None)
      }
      GradientShape::Sweep(angle) => {
        // Vello sweep angles run clockwise from 3 o'clock; rotate from CSS's 12 o'clock.
        let grad = PenikoGradient::new_sweep(center, 0.0, TAU as f32)
          .with_extend(Extend::Pad)
          .with_stops(stops.as_slice());
        let turn = Affine::rotate_about(f64::from(angle - 90.0).to_radians(), center);
        (Brush::Gradient(grad), Some(turn))
      }
      _ => (Brush::Solid(PenikoColor::TRANSPARENT), None),
    }
  }
}
