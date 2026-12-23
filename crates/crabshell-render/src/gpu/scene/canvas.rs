//! A canvas's shapes and their shadows.

use crabshell_ui::{
  CanvasOp, CanvasView, Cap, Join, Paint, Path as UiPath, PathCommand, Point as UiPoint, Style,
};
use vello::Scene;
use vello::kurbo::{
  Affine, BezPath, Cap as KurboCap, Join as KurboJoin, Point, Rect as KurboRect,
  Stroke as KurboStroke,
};
use vello::peniko::{BlendMode, Brush, Fill, ImageBrush};

use super::super::shader::ShadowCast;
use super::{Encoder, fill_rule, rounded_rect_path, to_peniko_color};

impl Encoder<'_, '_> {
  pub(super) fn canvas(&mut self, canvas: &CanvasView<'_>, style: &Style, node: &str) {
    if canvas.ops.is_empty() {
      return;
    }
    let Some((area, corners)) = self.box_shape(canvas.rect, style) else {
      return;
    };
    let clip_path = rounded_rect_path(area, corners);
    self.scene.push_layer(
      Fill::NonZero,
      BlendMode::default(),
      1.0,
      self.transform,
      &clip_path,
    );
    let s = f64::from(self.scale);
    let at = self.transform * Affine::translate((area.x0, area.y0)) * Affine::scale(s);
    // Gradient brushes are laid out over the canvas's box in buffer pixels,
    // so undo the canvas-local transform on the brush.
    let undo_local = Affine::scale(1.0 / s) * Affine::translate((-area.x0, -area.y0));
    for (index, op) in canvas.ops.iter().enumerate() {
      let (path, paint) = match op {
        CanvasOp::Fill(path, paint)
        | CanvasOp::Stroke(path, crabshell_ui::Stroke { paint, .. }) => (path, paint),
        CanvasOp::Shadow(path, blur, color) => {
          if let Some(bez) = build_canvas_path(path) {
            let key = format!("{node}/shadow[{index}]");
            self.canvas_shadow(&bez, fill_rule(path), (*blur, *color), at, area, &key);
          }
          continue;
        }
      };
      let Some(bez) = build_canvas_path(path) else {
        continue;
      };
      let (brush, brush_transform) = match paint {
        Paint::Color(color) => (Brush::Solid(to_peniko_color(*color)), None),
        Paint::Gradient(gradient) => {
          let (brush, grad_xform) = self.gradient_brush(gradient, area);
          let combined = match grad_xform {
            Some(gx) => undo_local * gx,
            None => undo_local,
          };
          (brush, Some(combined))
        }
        _ => continue,
      };
      match op {
        CanvasOp::Fill(..) | CanvasOp::Shadow(..) => {
          self
            .scene
            .fill(fill_rule(path), at, &brush, brush_transform, &bez);
        }
        CanvasOp::Stroke(_, stroke) => {
          if stroke.width <= 0.0 || !stroke.width.is_finite() {
            continue;
          }
          let mut ks = KurboStroke::new(f64::from(stroke.width))
            .with_caps(match stroke.cap {
              Cap::Butt => KurboCap::Butt,
              Cap::Round => KurboCap::Round,
              Cap::Square => KurboCap::Square,
            })
            .with_join(match stroke.join {
              Join::Miter => KurboJoin::Miter,
              Join::Round => KurboJoin::Round,
              Join::Bevel => KurboJoin::Bevel,
            });
          if !stroke.dash.is_empty() {
            let mut pattern: Vec<f64> = stroke.dash.iter().map(|&d| f64::from(d)).collect();
            if pattern.len() % 2 == 1 {
              let copy = pattern.clone();
              pattern.extend(copy);
            }
            if pattern.iter().all(|&d| d.is_finite() && d >= 0.0)
              && pattern.iter().sum::<f64>() > 0.0
            {
              ks = ks.with_dashes(f64::from(stroke.dash_offset), pattern);
            }
          }
          self.scene.stroke(&ks, at, &brush, brush_transform, &bez);
        }
      }
    }
    self.scene.pop_layer();
  }

  /// A canvas shadow: `bez`, drawn through `at` from the canvas's
  /// logical pixels, filled offscreen over where its blur can reach within
  /// `area`, the canvas's box in buffer pixels, and its alpha blurred and
  /// tinted on the GPU, as a content shadow's is. `key` names its target.
  fn canvas_shadow(
    &mut self,
    bez: &BezPath,
    rule: Fill,
    (blur, color): (f32, crabshell_ui::Color),
    at: Affine,
    area: KurboRect,
    key: &str,
  ) {
    if !blur.is_finite() || blur < 0.0 {
      return;
    }
    let blur_px = (blur * self.scale).min(crate::draw::effects::MAX_SHADOW_BLUR);
    let reach = f64::from(1.5 * blur_px + 2.0);
    let bounds = at.transform_rect_bbox(vello::kurbo::Shape::bounding_box(bez));
    let cast = bounds.inflate(reach, reach).intersect(area).expand();
    if cast.width() < 1.0 || cast.height() < 1.0 {
      return;
    }
    let mut sub_scene = Scene::new();
    sub_scene.fill(
      rule,
      Affine::translate((-cast.x0, -cast.y0)) * at,
      &Brush::Solid(to_peniko_color(crabshell_ui::Color::rgb(255, 255, 255))),
      None,
      bez,
    );
    let shadow = ShadowCast {
      offset: (0.0, 0.0),
      spread: 0.0,
      sigma: blur_px / 2.0,
      color,
      cut_out: false,
    };
    let shaders = &mut *self.shaders;
    let Some(image) = shaders.engine.render_shadow(
      shaders.device,
      shaders.queue,
      shaders.vello,
      key,
      &mut sub_scene,
      (cast.width() as u32, cast.height() as u32),
      &shadow,
    ) else {
      return;
    };
    self.scene.draw_image(
      &ImageBrush::new(image),
      self.transform * Affine::translate((cast.x0, cast.y0)),
    );
  }
}

fn build_canvas_path(path: &UiPath) -> Option<BezPath> {
  let mut out = BezPath::new();
  let mut has_point = false;
  let mut last = Point::ZERO;
  for command in path.commands() {
    match *command {
      PathCommand::MoveTo(to) => {
        let p = Point::new(f64::from(to.x), f64::from(to.y));
        out.move_to(p);
        last = p;
        has_point = true;
      }
      PathCommand::LineTo(to) => {
        let p = Point::new(f64::from(to.x), f64::from(to.y));
        if !has_point {
          out.move_to(p);
        }
        out.line_to(p);
        last = p;
        has_point = true;
      }
      PathCommand::QuadTo { control, to } => {
        let c = Point::new(f64::from(control.x), f64::from(control.y));
        let p = Point::new(f64::from(to.x), f64::from(to.y));
        if !has_point {
          out.move_to(c);
        }
        out.quad_to(c, p);
        last = p;
        has_point = true;
      }
      PathCommand::CubicTo { first, second, to } => {
        let c1 = Point::new(f64::from(first.x), f64::from(first.y));
        let c2 = Point::new(f64::from(second.x), f64::from(second.y));
        let p = Point::new(f64::from(to.x), f64::from(to.y));
        if !has_point {
          out.move_to(c1);
        }
        out.curve_to(c1, c2, p);
        last = p;
        has_point = true;
      }
      PathCommand::Arc {
        center,
        radius,
        start,
        sweep,
      } => {
        last = append_arc(&mut out, &mut has_point, last, center, radius, start, sweep);
      }
      PathCommand::Close => out.close_path(),
    }
  }
  (!out.elements().is_empty()).then_some(out)
}

fn append_arc(
  out: &mut BezPath,
  has_point: &mut bool,
  last: Point,
  center: UiPoint,
  radius: f32,
  start: f32,
  sweep: f32,
) -> Point {
  let point = |deg: f64| {
    let (sin, cos) = deg.to_radians().sin_cos();
    Point::new(
      f64::from(center.x) + f64::from(radius) * cos,
      f64::from(center.y) + f64::from(radius) * sin,
    )
  };
  let start_pt = point(f64::from(start));
  if !*has_point {
    out.move_to(start_pt);
    *has_point = true;
  } else if last != start_pt {
    out.line_to(start_pt);
  }
  let sweep = f64::from(sweep.clamp(-360.0, 360.0));
  if sweep == 0.0 || radius == 0.0 {
    return start_pt;
  }
  let parts = (sweep.abs() / 90.0).ceil();
  let step = sweep / parts;
  let reach = 4.0 / 3.0 * (step.to_radians() / 4.0).tan() * f64::from(radius);
  let mut end_pt = start_pt;
  for part in 0..parts as u32 {
    let from = f64::from(start) + step * f64::from(part);
    let to = f64::from(start) + step * f64::from(part + 1);
    let p0 = point(from);
    let p1 = point(to);
    let (sin0, cos0) = from.to_radians().sin_cos();
    let (sin1, cos1) = to.to_radians().sin_cos();
    out.curve_to(
      Point::new(p0.x - reach * sin0, p0.y + reach * cos0),
      Point::new(p1.x + reach * sin1, p1.y - reach * cos1),
      p1,
    );
    end_pt = p1;
  }
  end_pt
}
