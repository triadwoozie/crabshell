//! Encodes a Crabshell [`WindowView`] into a [`vello::Scene`] in buffer pixels
//! shifted by `(-dirty.x, -dirty.y)`.

use std::f64::consts::TAU;
use std::path::Path;

use cosmic_text::skrifa::FontRef;
use cosmic_text::skrifa::raw::TableProvider;
use cosmic_text::{CacheKeyFlags, FontSystem, LayoutGlyph, SwashCache, SwashContent};
use crabshell_ui::{
  Affine as UiAffine, CanvasOp, CanvasView, Cap, CaptureView, Color, Content, Fit, Gradient,
  GradientShape, IconView, ImageFilters, ImageTransition, ImageView, InputView, Join, Mask,
  NodeView, Paint, Path as UiPath, PathCommand, Point as UiPoint, Projective, Radii, Rect, Region,
  RegionOp, RegionShape, ShaderView, Shadow, Size, Span, Style, TextView, WindowView,
  synthetic_bold,
};
use tiny_skia::Pixmap;
use vello::kurbo::{
  Affine, BezPath, Cap as KurboCap, Circle, Ellipse, Join as KurboJoin, Point, Rect as KurboRect,
  Stroke as KurboStroke,
};
use vello::peniko::{
  BlendMode, Brush, Color as PenikoColor, ColorStop, Compose, Extend, Fill,
  Gradient as PenikoGradient, ImageBrush, ImageSampler, Mix,
};
use vello::{Glyph, Scene};

use super::FontCache;
use super::shader::{ShaderEngine, ShadowCast};
use crate::damage::PixelRect;
use crate::draw::sides::{self, Sides};
use crate::draw::{self, BlurredBox, Corners, fit_dash};
use crate::icons::{Drawn, Icons};
use crate::picture::Ready;

/// GPU resources passed into scene encoding for custom `ShaderEffect` nodes.
pub(super) struct ShaderCtx<'a> {
  pub(super) device: &'a wgpu::Device,
  pub(super) queue: &'a wgpu::Queue,
  pub(super) vello: &'a mut vello::Renderer,
  pub(super) engine: &'a mut ShaderEngine,
}

/// Cubic Bézier handle ratio for a quarter circle.
const KAPPA: f64 = 0.552_284_8;

/// A transform can bring in what is laid out past the window's edge, so a
/// transformed layer has no edge to snap to.
const UNBOUNDED: Size = Size::new(f32::INFINITY, f32::INFINITY);

/// Encodes everything in `view` that intersects `dirty` into `scene`.
#[allow(clippy::too_many_arguments)]
pub(super) fn encode(
  scene: &mut Scene,
  view: &WindowView<'_>,
  dirty: PixelRect,
  (width, height): (u32, u32),
  scale: f32,
  fonts: &mut FontSystem,
  glyphs: &mut SwashCache,
  icons: &mut Icons,
  font_data: &mut FontCache,
  shaders: &mut ShaderCtx<'_>,
) {
  let mut encoder = Encoder {
    scene,
    window: view.size(),
    width,
    height,
    scale,
    dirty,
    transform: Affine::translate((-f64::from(dirty.x), -f64::from(dirty.y))),
    fonts,
    glyphs,
    icons,
    font_data,
    shaders,
    in_transform: false,
    clip: Some(Rect::new(0.0, 0.0, view.size().width, view.size().height)),
  };
  encoder.node(view.root());
}

struct Encoder<'a, 's> {
  scene: &'a mut Scene,
  /// The window's logical size, unbounded in a transformed layer.
  window: Size,
  width: u32,
  height: u32,
  scale: f32,
  dirty: PixelRect,
  /// Current transform from buffer pixels into the dirty target's pixels.
  transform: Affine,
  fonts: &'a mut FontSystem,
  glyphs: &'a mut SwashCache,
  icons: &'a mut Icons,
  font_data: &'a mut FontCache,
  shaders: &'a mut ShaderCtx<'s>,
  in_transform: bool,
  clip: Option<Rect>,
}

impl Encoder<'_, '_> {
  /// Snaps a logical X coordinate to buffer pixels, clamping the window's
  /// right edge to the buffer's width, matching CPU `Grid::x`.
  fn px_x(&self, x: f32) -> f64 {
    if x >= self.window.width {
      f64::from(self.width)
    } else {
      f64::from((x * self.scale).round())
    }
  }

  /// Snaps a logical Y coordinate to buffer pixels, matching CPU `Grid::y`.
  fn px_y(&self, y: f32) -> f64 {
    if y >= self.window.height {
      f64::from(self.height)
    } else {
      f64::from((y * self.scale).round())
    }
  }

  /// Maps a logical rectangle onto snapped buffer pixels, or `None` if empty.
  fn px_rect(&self, rect: Rect) -> Option<KurboRect> {
    let x0 = self.px_x(rect.x);
    let y0 = self.px_y(rect.y);
    let x1 = self.px_x(rect.right());
    let y1 = self.px_y(rect.bottom());
    (x1 - x0 >= 1.0 && y1 - y0 >= 1.0).then(|| KurboRect::new(x0, y0, x1, y1))
  }

  /// A box's snapped buffer rectangle and CSS-fitted pixel corner radii.
  fn box_shape(&self, rect: Rect, style: &Style) -> Option<(KurboRect, Corners)> {
    let area = self.px_rect(rect)?;
    let raw = style.radius.unwrap_or_default().corners();
    let scaled = raw.map(|r| r * self.scale);
    let fitted = Radii {
      top_left: scaled[0],
      top_right: scaled[1],
      bottom_right: scaled[2],
      bottom_left: scaled[3],
    }
    .fit(area.width() as f32, area.height() as f32)
    .corners();
    Some((area, fitted))
  }

  /// Border widths in buffer pixels each side, as the CPU rounds them.
  fn border_widths(&self, style: &Style) -> Sides {
    draw::border_widths(style, self.scale)
  }

  /// Whether a logical rectangle can touch `self.dirty` when untransformed.
  fn touches_dirty(&self, bounds: Rect) -> bool {
    if self.in_transform {
      return true;
    }
    if !(bounds.width > 0.0 && bounds.height > 0.0) {
      return false;
    }
    let left = (bounds.x * self.scale).floor() - 1.0;
    let top = (bounds.y * self.scale).floor() - 1.0;
    let right = (bounds.right() * self.scale).ceil() + 1.0;
    let bottom = (bounds.bottom() * self.scale).ceil() + 1.0;
    let dl = self.dirty.x as f32;
    let dt = self.dirty.y as f32;
    let dr = (self.dirty.x + self.dirty.width) as f32;
    let db = (self.dirty.y + self.dirty.height) as f32;
    right > dl && bottom > dt && left < dr && top < db
  }

  fn node(&mut self, node: NodeView<'_>) {
    if !self.touches_dirty(node.bounds()) {
      return;
    }
    let style = node.style();
    let opacity = style.opacity.unwrap_or(1.0);
    let opacity = if opacity.is_nan() {
      1.0
    } else {
      opacity.clamp(0.0, 1.0)
    };
    if opacity == 0.0 {
      self.skip(node);
      return;
    }

    if let Some(proj) = node.projective() {
      self.projected_node(node, &style, proj, opacity);
      return;
    }

    let prev_transform = self.transform;
    let prev_in_transform = self.in_transform;
    let prev_clip = self.clip;
    let prev_window = self.window;
    if let Some(ui_affine) = node.transform() {
      let s = f64::from(self.scale);
      let inv_s = 1.0 / s;
      // Convert logical affine into buffer-pixel affine: S * A * S^-1.
      let buf_affine = Affine::scale(s) * ui_to_kurbo_affine(ui_affine) * Affine::scale(inv_s);
      self.transform *= buf_affine;
      self.in_transform = true;
      self.clip = None;
      self.window = UNBOUNDED;
    }

    self.node_body(node, &style, opacity);

    self.transform = prev_transform;
    self.in_transform = prev_in_transform;
    self.clip = prev_clip;
    self.window = prev_window;
  }

  /// Renders a 3D projected subtree into an offscreen Vello texture and warps
  /// it through a projective WGSL pass into a texture composited into `self.scene`.
  fn projected_node(&mut self, node: NodeView<'_>, style: &Style, proj: Projective, opacity: f32) {
    let Some(inv) = proj.invert() else {
      return;
    };
    let inner = node.inner_bounds();
    let bounds = node.bounds();
    if inner.is_empty() || bounds.is_empty() {
      return;
    }
    let layer_scale = self.scale * proj.layer_zoom(inner);
    let src_left = (inner.x * layer_scale).floor() - 1.0;
    let src_top = (inner.y * layer_scale).floor() - 1.0;
    let src_right = (inner.right() * layer_scale).ceil() + 1.0;
    let src_bottom = (inner.bottom() * layer_scale).ceil() + 1.0;
    let (src_w, src_h) = ((src_right - src_left) as u32, (src_bottom - src_top) as u32);

    let dst_left = (bounds.x * self.scale).floor() - 1.0;
    let dst_top = (bounds.y * self.scale).floor() - 1.0;
    let dst_right = (bounds.right() * self.scale).ceil() + 1.0;
    let dst_bottom = (bounds.bottom() * self.scale).ceil() + 1.0;
    let (dst_w, dst_h) = ((dst_right - dst_left) as u32, (dst_bottom - dst_top) as u32);
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
      return;
    }

    let mut sub_scene = Scene::new();
    {
      let mut sub = Encoder {
        scene: &mut sub_scene,
        window: UNBOUNDED,
        width: u32::MAX,
        height: u32::MAX,
        scale: layer_scale,
        dirty: PixelRect::new(0, 0, src_w, src_h),
        transform: Affine::translate((-f64::from(src_left), -f64::from(src_top))),
        fonts: self.fonts,
        glyphs: self.glyphs,
        icons: self.icons,
        font_data: self.font_data,
        shaders: self.shaders,
        in_transform: true,
        clip: None,
      };
      sub.node_body(node, style, 1.0);
    }

    let Some(image) = self.shaders.engine.render_projective(
      self.shaders.device,
      self.shaders.queue,
      self.shaders.vello,
      node.path(),
      &mut sub_scene,
      (src_w, src_h),
      (dst_w, dst_h),
      [dst_left, dst_top, src_left, src_top],
      (self.scale, layer_scale, opacity),
      inv,
    ) else {
      return;
    };
    self.scene.draw_image(
      &ImageBrush::new(image),
      self.transform * Affine::translate((f64::from(dst_left), f64::from(dst_top))),
    );
  }

  fn node_body(&mut self, node: NodeView<'_>, style: &Style, opacity: f32) {
    let mask = style.mask;
    let region = node.mask_region();
    let content_shadow = style.shadow.filter(|shadow| {
      shadow.casts_from_content()
        && shadow.color.a > 0
        && [shadow.x, shadow.y, shadow.blur, shadow.spread]
          .iter()
          .all(|n| n.is_finite())
    });
    let bounds_px = self
      .px_rect(node.inner_bounds())
      .or_else(|| self.px_rect(node.rect()));
    let box_px = self.px_rect(node.rect());

    // Fast path: single-shape mask_region (e.g. WallPicker slanted quad)
    // with no Style::mask and no content shadow uses a single clip/opacity layer.
    let simple_region = region
      .filter(|_| mask.is_none() && content_shadow.is_none())
      .and_then(|region| {
        if region.joined().next().is_some() {
          return None;
        }
        let path = self.region_shape_path(node.rect(), region.shape())?;
        let box_rect = box_px?;
        Some((path, box_rect, region.alpha()))
      });

    if let Some((region_path, box_rect, alpha)) = simple_region {
      self.scene.push_layer(
        Fill::NonZero,
        BlendMode::default(),
        1.0,
        self.transform,
        &box_rect,
      );
      self.scene.push_layer(
        Fill::EvenOdd,
        BlendMode::default(),
        opacity * alpha,
        self.transform,
        &region_path,
      );
      self.node_contents(node, style);
      self.scene.pop_layer();
      self.scene.pop_layer();
    } else if matches!(mask, Some(Mask::Ellipse))
      && region.is_none()
      && content_shadow.is_none()
      && let Some(area) = box_px
    {
      let ellipse = Ellipse::from_rect(area);
      self.scene.push_layer(
        Fill::NonZero,
        BlendMode::default(),
        opacity,
        self.transform,
        &ellipse,
      );
      self.node_contents(node, style);
      self.scene.pop_layer();
    } else if opacity < 1.0 || mask.is_some() || region.is_some() || content_shadow.is_some() {
      let Some(clip_rect) = bounds_px else {
        return;
      };
      if let Some(shadow) = content_shadow {
        // The shadow goes under the content in the same layer, so the
        // node's opacity covers both, as on the CPU.
        self.scene.push_layer(
          Fill::NonZero,
          BlendMode::default(),
          opacity,
          self.transform,
          &clip_rect,
        );
        self.content_shadow(node, style, &shadow, clip_rect);
        self.masked_contents(node, style, clip_rect, 1.0);
        self.scene.pop_layer();
      } else {
        self.masked_contents(node, style, clip_rect, opacity);
      }
    } else {
      self.node_contents(node, style);
    }
  }

  /// Draws `node`'s contents in a layer over `clip_rect` at `opacity`,
  /// kept only inside its style's mask and its mask region.
  fn masked_contents(
    &mut self,
    node: NodeView<'_>,
    style: &Style,
    clip_rect: KurboRect,
    opacity: f32,
  ) {
    self.scene.push_layer(
      Fill::NonZero,
      BlendMode::default(),
      opacity,
      self.transform,
      &clip_rect,
    );
    self.node_contents(node, style);
    let box_px = self.px_rect(node.rect());
    if let (Some(mask), Some(area)) = (style.mask, box_px) {
      self.apply_style_mask(area, &mask);
    }
    if let (Some(region), Some(area)) = (node.mask_region(), box_px) {
      self.apply_region_mask(node.rect(), area, region);
    }
    self.scene.pop_layer();
  }

  /// Draws the `shadow` that `node`'s masked contents cast over `area`, in
  /// buffer pixels: the contents are rendered offscreen and their alpha
  /// spread, blurred and tinted on the GPU, as the CPU's cast does.
  fn content_shadow(
    &mut self,
    node: NodeView<'_>,
    style: &Style,
    shadow: &Shadow,
    area: KurboRect,
  ) {
    let (width, height) = (area.width() as u32, area.height() as u32);
    let mut sub_scene = Scene::new();
    {
      let mut sub = Encoder {
        scene: &mut sub_scene,
        window: self.window,
        width: self.width,
        height: self.height,
        scale: self.scale,
        dirty: PixelRect::new(0, 0, width, height),
        transform: Affine::translate((-area.x0, -area.y0)),
        fonts: self.fonts,
        glyphs: self.glyphs,
        icons: self.icons,
        font_data: self.font_data,
        shaders: self.shaders,
        in_transform: true,
        clip: None,
      };
      sub.masked_contents(node, style, area, 1.0);
    }
    let scale = self.scale;
    if ![shadow.x, shadow.y, shadow.blur, shadow.spread]
      .iter()
      .all(|n| n.is_finite())
    {
      return;
    }
    let cast = ShadowCast {
      offset: ((shadow.x * scale).round(), (shadow.y * scale).round()),
      spread: (shadow.spread * scale).round().clamp(
        -crate::draw::effects::MAX_SHADOW_RADIUS,
        crate::draw::effects::MAX_SHADOW_RADIUS,
      ),
      sigma: (shadow.blur.max(0.0) * scale).min(crate::draw::effects::MAX_SHADOW_BLUR) / 2.0,
      color: shadow.color,
      cut_out: shadow.cut_out,
    };
    let shaders = &mut *self.shaders;
    let Some(image) = shaders.engine.render_shadow(
      shaders.device,
      shaders.queue,
      shaders.vello,
      node.path(),
      &mut sub_scene,
      (width, height),
      &cast,
    ) else {
      return;
    };
    self.scene.draw_image(
      &ImageBrush::new(image),
      self.transform * Affine::translate((area.x0, area.y0)),
    );
  }

  /// Preloads skipped images under opacity 0, matching CPU `Painter::skip`.
  fn skip(&mut self, node: NodeView<'_>) {
    if self.icons.look_through(node.path()) {
      let clip = self.clip;
      self.skipped(node, self.scale, clip);
    }
  }

  fn skipped(&mut self, node: NodeView<'_>, mut scale: f32, mut clip: Option<Rect>) {
    if let Some(transform) = node.transform() {
      scale *= transform.layer_zoom();
      clip = clip.and_then(|clip| draw::clip_within(clip, transform));
    } else if let Some(proj) = node.projective() {
      scale *= proj.layer_zoom(node.inner_bounds());
      clip = None;
    }
    let shows =
      |clip: Option<Rect>, rect: Rect| clip.is_none_or(|clip| !clip.intersect(rect).is_empty());
    if let Content::Image(image) = node.content()
      && shows(clip, image.rect)
    {
      let (w, h) = (
        (image.rect.width * scale).round(),
        (image.rect.height * scale).round(),
      );
      if w.is_finite() && h.is_finite() && w >= 1.0 && h >= 1.0 {
        let size = (w as u32, h as u32);
        if crate::images::check(size.0, size.1).is_ok() {
          self.icons.skipped(&image, size, scale);
        }
      }
    }
    if node.clips() {
      let rect = node.rect();
      clip = Some(clip.map_or(rect, |c| c.intersect(rect)));
    }
    for child in node.children() {
      if shows(clip, child.bounds()) {
        self.skipped(child, scale, clip);
      }
    }
  }

  fn node_contents(&mut self, node: NodeView<'_>, style: &Style) {
    let outside = |shadow: &Shadow| !shadow.follow_content && !shadow.inset;
    if let Some(shadow) = style.shadow.filter(outside) {
      self.outer_shadow(node.rect(), style, &shadow);
    }
    self.draw_box(node.rect(), style);
    match node.content() {
      Content::Text(text) => {
        let color = text.color();
        let tint = Color::rgba(color.r, color.g, color.b, color.a / 3);
        self.selection(&text.selection(), tint);
        self.text(&text);
      }
      Content::Icon(icon) => self.icon(&icon),
      Content::Image(image) => self.image(&image),
      Content::Capture(capture) => self.capture(&capture, &node.capture_filters()),
      Content::Input(input) => self.input(&input),
      Content::Canvas(canvas) => self.canvas(&canvas, style, node.path()),
      Content::Shader(shader) => self.shader(&shader, style),
      Content::None => {}
    }
    if node.clips() {
      self.clipped_children(node, style);
    } else {
      for child in node.children() {
        self.node(child);
      }
    }
  }

  fn clipped_children(&mut self, node: NodeView<'_>, style: &Style) {
    let Some((area, corners)) = self.box_shape(node.rect(), style) else {
      return;
    };
    let widths = self.border_widths(style);
    let Some(inside) = sides::inside(ltrb(area), widths).map(kurbo_rect) else {
      return;
    };
    let inside_corners = sides::inset_sides(corners, widths);
    let clip_path = rounded_rect_path(inside, inside_corners);
    self.scene.push_layer(
      Fill::NonZero,
      BlendMode::default(),
      1.0,
      self.transform,
      &clip_path,
    );
    let prev_clip = self.clip;
    let rect = node.rect();
    self.clip = self.clip.map(|c| c.intersect(rect));
    for child in node.children() {
      self.node(child);
    }
    for (handle, bar) in node.scroll_bars() {
      self.draw_box(handle, &bar);
    }
    self.clip = prev_clip;
    self.scene.pop_layer();
  }

  fn draw_box(&mut self, rect: Rect, style: &Style) {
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

  fn outer_shadow(&mut self, rect: Rect, style: &Style, shadow: &Shadow) {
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

  fn apply_style_mask(&mut self, area: KurboRect, mask: &Mask) {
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

  fn apply_region_mask(&mut self, rect: Rect, area: KurboRect, region: &Region) {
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

  fn region_shape_path(&self, rect: Rect, shape: RegionShape) -> Option<BezPath> {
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

  fn gradient_brush(&self, gradient: &Gradient, area: KurboRect) -> (Brush, Option<Affine>) {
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

  fn shader(&mut self, shader: &ShaderView<'_>, style: &Style) {
    let Some((area, corners)) = self.box_shape(shader.rect, style) else {
      return;
    };
    let width = area.width().round().max(0.0) as u32;
    let height = area.height().round().max(0.0) as u32;
    if !ShaderEngine::supports_size((width, height)) {
      return;
    }
    let input0 = shader.capture.as_ref().and_then(|capture| {
      let pixels = self.icons.capture(
        capture,
        (width, height),
        (&ImageFilters::new(), self.scale),
        false,
      )?;
      Some(self.shaders.engine.upload_capture(
        self.shaders.device,
        self.shaders.queue,
        capture.id,
        pixels,
      ))
    });
    let input0 = input0.or_else(|| {
      shader
        .image
        .and_then(|source| self.shader_image((shader.id, 0), source, (width, height)))
    });
    let input1 = shader
      .image2
      .and_then(|source| self.shader_image((shader.id, 1), source, (width, height)));
    let Some(image) = self.shaders.engine.render(
      self.shaders.device,
      self.shaders.queue,
      self.shaders.vello,
      shader,
      (width, height),
      [input0.as_ref(), input1.as_ref()],
    ) else {
      return;
    };
    let clip_path = rounded_rect_path(area, corners);
    let brush = Brush::Image(ImageBrush::new(image));
    self.scene.fill(
      Fill::NonZero,
      self.transform,
      &brush,
      Some(Affine::translate((area.x0, area.y0))),
      &clip_path,
    );
  }

  /// The picture `source` as texture `at`, a shader's id and the texture's
  /// number.
  fn shader_image(
    &mut self,
    at: (u64, usize),
    source: &crabshell_ui::IconSource,
    box_size: (u32, u32),
  ) -> Option<wgpu::TextureView> {
    let pixmap = self.icons.shader_input(at, source, box_size, self.scale)?;
    Some(
      self
        .shaders
        .engine
        .upload_input(self.shaders.device, self.shaders.queue, pixmap),
    )
  }

  fn canvas(&mut self, canvas: &CanvasView<'_>, style: &Style, node: &str) {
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

  fn selection(&mut self, spans: &[Rect], tint: Color) {
    if tint.a == 0 {
      return;
    }
    let color = to_peniko_color(tint);
    for span in spans {
      if let Some(area) = self.px_rect(*span) {
        self
          .scene
          .fill(Fill::NonZero, self.transform, color, None, &area);
      }
    }
  }

  fn input(&mut self, input: &InputView<'_>) {
    let Some(area) = self.px_rect(input.area) else {
      return;
    };
    self.scene.push_layer(
      Fill::NonZero,
      BlendMode::default(),
      1.0,
      self.transform,
      &area,
    );
    let color = input.text.color();
    self.selection(input.selection, input.selection_color);
    self.text(&input.text);
    let peniko_color = to_peniko_color(color);
    for line in input.underline {
      if let Some(rect) = self.px_rect(*line) {
        self
          .scene
          .fill(Fill::NonZero, self.transform, peniko_color, None, &rect);
      }
    }
    if let Some(caret) = input.caret {
      let left = self.px_x(caret.x);
      let right = self.px_x(caret.right()).max(left + 1.0);
      let top = self.px_y(caret.y);
      let bottom = self.px_y(caret.bottom());
      if bottom > top {
        self.scene.fill(
          Fill::NonZero,
          self.transform,
          peniko_color,
          None,
          &KurboRect::new(left, top, right, bottom),
        );
      }
    }
    self.scene.pop_layer();
  }

  fn text(&mut self, text: &TextView<'_>) {
    let scale = self.scale;
    let origin = text.origin();
    let origin_x = origin.x * scale;

    for run in text.runs() {
      let baseline = ((origin.y + run.line_y) * scale).round();
      let span_color = |span: &Span, glyph: &LayoutGlyph| match text.glyph_lit(run.line_i, glyph) {
        true => text.link_hover_color().or(span.color),
        false => span.color,
      };
      let glyph_color = |glyph: &LayoutGlyph| {
        let span = text.span(run.line_i, glyph);
        text
          .selected_color(run.line_i, glyph)
          .or_else(|| span.and_then(|span| span_color(span, glyph)))
          .unwrap_or(text.color())
      };

      // Group contiguous glyphs sharing a font instance, size, italic flag and color.
      let mut idx = 0;
      while idx < run.glyphs.len() {
        let first = &run.glyphs[idx];
        let color = glyph_color(first);
        let mut end = idx + 1;
        while end < run.glyphs.len() {
          let g = &run.glyphs[end];
          if (
            g.font_id,
            g.font_weight,
            g.font_variations,
            g.font_size.to_bits(),
            g.cache_key_flags,
            glyph_color(g),
          ) == (
            first.font_id,
            first.font_weight,
            first.font_variations,
            first.font_size.to_bits(),
            first.cache_key_flags,
            color,
          ) {
            end += 1;
          } else {
            break;
          }
        }
        let batch = &run.glyphs[idx..end];
        idx = end;
        if color.a == 0 {
          continue;
        }
        if let Some(font_data) = self.font_data.get(self.fonts, first.font_id) {
          let coords: Vec<_> = self
            .fonts
            .get_font_instance(first.font_id, first.font_weight, first.font_variations)
            .map(|font| {
              font
                .shaper()
                .coords()
                .iter()
                .map(|coord| coord.to_bits())
                .collect()
            })
            .unwrap_or_default();
          let skew = first
            .cache_key_flags
            .contains(CacheKeyFlags::FAKE_ITALIC)
            .then(|| Affine::new([1.0, 0.0, 14.0_f64.to_radians().tan(), 1.0, 0.0, 0.0]));
          // An emoji keeps its own colors and takes only the alpha. Vello
          // gives a bitmap the brush's alpha, not its color's, and a glyph
          // of color layers none, so those fade as one layer.
          let opaque = to_peniko_color(Color { a: 255, ..color });
          let alpha = f32::from(color.a) / 255.0;
          let layered = alpha < 1.0
            && FontRef::from_index(font_data.data.as_ref(), font_data.index)
              .is_ok_and(|font| font.colr().is_ok());
          if layered {
            let em = f64::from(first.font_size * scale);
            let last = &batch[batch.len() - 1];
            let (from, to) = (
              first.x.min(last.x),
              (first.x + first.w).max(last.x + last.w),
            );
            let around = KurboRect::new(
              f64::from(origin_x + from * scale) - em,
              f64::from(baseline) - 2.0 * em,
              f64::from(origin_x + to * scale) + em,
              f64::from(baseline) + em,
            );
            let blend = BlendMode::default();
            self
              .scene
              .push_layer(Fill::NonZero, blend, alpha, self.transform, &around);
          }
          let bold = synthetic_bold(first) * scale;
          // Synthetic bold draws the glyphs again, shifted right by the
          // width it adds, as the CPU's outlines grow to the right.
          let shifts: &[f32] = if bold > 0.0 { &[0.0, bold] } else { &[0.0] };
          for &shift in shifts {
            let vello_glyphs = batch.iter().map(|g| Glyph {
              id: u32::from(g.glyph_id),
              x: origin_x + (g.x + g.x_offset) * scale + shift,
              y: baseline - g.y_offset * scale,
            });
            self
              .scene
              .draw_glyphs(&font_data)
              .normalized_coords(&coords)
              .font_size(first.font_size * scale)
              .hint(text.hinting() == crabshell_ui::TextHinting::Normal)
              .transform(self.transform)
              .glyph_transform(skew)
              .brush(opaque)
              .brush_alpha(if layered { 1.0 } else { alpha })
              .draw(Fill::NonZero, vello_glyphs);
          }
          if layered {
            self.scene.pop_layer();
          }
        } else {
          // Fallback through SwashCache if font bytes can't be obtained directly.
          for g in batch {
            self.draw_swash_glyph(g, origin_x, baseline, color);
          }
        }
      }

      let own = (text.underline(), text.strikethrough());
      if own != (false, false) {
        self.decorations(origin.x, &run.glyphs, baseline, own, text.color());
      }
      let same_span = |a: &LayoutGlyph, b: &LayoutGlyph| match (
        text.span(run.line_i, a),
        text.span(run.line_i, b),
      ) {
        (Some(a), Some(b)) => std::ptr::eq(a, b),
        (a, b) => a.is_none() && b.is_none(),
      };
      for glyphs in run.glyphs.chunk_by(same_span) {
        let Some(span) = text.span(run.line_i, &glyphs[0]) else {
          continue;
        };
        let lit = text.glyph_lit(run.line_i, &glyphs[0]);
        let lines = (span.underline || lit, span.strikethrough);
        if lines != (false, false) {
          let color = span_color(span, &glyphs[0]).unwrap_or(text.color());
          self.decorations(origin.x, glyphs, baseline, lines, color);
        }
      }
    }
  }

  fn draw_swash_glyph(&mut self, glyph: &LayoutGlyph, origin_x: f32, baseline: f32, color: Color) {
    let physical = glyph.physical((origin_x, baseline), self.scale);
    let Some(image) = self.glyphs.get_image(self.fonts, physical.cache_key) else {
      return;
    };
    let (w, h) = (image.placement.width, image.placement.height);
    if w == 0 || h == 0 {
      return;
    }
    let Some(mut pixmap) = Pixmap::new(w, h) else {
      return;
    };
    match image.content {
      SwashContent::Mask => {
        for (dst, &cov) in pixmap
          .data_mut()
          .as_chunks_mut::<4>()
          .0
          .iter_mut()
          .zip(&image.data)
        {
          let a = ((u16::from(color.a) * u16::from(cov) + 127) / 255) as u8;
          dst[0] = ((u16::from(color.r) * u16::from(a) + 127) / 255) as u8;
          dst[1] = ((u16::from(color.g) * u16::from(a) + 127) / 255) as u8;
          dst[2] = ((u16::from(color.b) * u16::from(a) + 127) / 255) as u8;
          dst[3] = a;
        }
      }
      SwashContent::Color => {
        let premultiplied = draw::glyphs::is_color_outline(image);
        draw::glyphs::blend_rgba(
          &mut pixmap.as_mut(),
          0,
          0,
          w,
          h,
          (&image.data, premultiplied),
          color.a,
        );
      }
      SwashContent::SubpixelMask => return,
    }
    let img = Ready::from(pixmap).image();
    let x = f64::from(physical.x + image.placement.left);
    let y = f64::from(physical.y - image.placement.top);
    self.scene.draw_image(
      &ImageBrush::new(img),
      self.transform * Affine::translate((x, y)),
    );
  }

  fn decorations(
    &mut self,
    origin: f32,
    glyphs: &[LayoutGlyph],
    baseline: f32,
    lines: (bool, bool),
    color: Color,
  ) {
    let same_font = |a: &LayoutGlyph, b: &LayoutGlyph| {
      (a.font_id, a.font_weight, a.font_size, a.font_variations)
        == (b.font_id, b.font_weight, b.font_size, b.font_variations)
    };
    for batch in glyphs.chunk_by(same_font) {
      let Some(first) = batch.first() else {
        continue;
      };
      let Some(font) =
        self
          .fonts
          .get_font_instance(first.font_id, first.font_weight, first.font_variations)
      else {
        continue;
      };
      let metrics = font.metrics();
      let em = f32::from(metrics.units_per_em);
      if em == 0.0 {
        continue;
      }
      let (start, end) = batch.iter().fold((f32::MAX, f32::MIN), |(s, e), g| {
        (s.min(g.x), e.max(g.x + g.w))
      });
      let x0 = f64::from(((origin + start) * self.scale).round());
      let x1 = f64::from(((origin + end) * self.scale).round());
      let size = first.font_size * self.scale;
      let peniko_color = to_peniko_color(color);
      for (on, decoration, fallback) in [
        (lines.0, metrics.underline, -0.125),
        (lines.1, metrics.strikeout, 0.3),
      ] {
        if !on {
          continue;
        }
        let (offset, thickness) = decoration.map_or((fallback, 1.0 / 14.0), |d| {
          (d.offset / em, d.thickness / em)
        });
        let thickness = f64::from((thickness.clamp(0.0, 0.25) * size).round().max(1.0));
        let y = f64::from(baseline - (offset.clamp(-0.25, 0.5) * size).round());
        if x1 > x0 {
          self.scene.fill(
            Fill::NonZero,
            self.transform,
            peniko_color,
            None,
            &KurboRect::new(x0, y, x1, y + thickness),
          );
        }
      }
    }
  }

  fn icon(&mut self, icon: &IconView<'_>) {
    let side = (icon.rect.width * self.scale).round();
    if !side.is_finite() || side < 1.0 {
      return;
    }
    let side_px = side as u32;
    if crate::images::check(side_px, side_px).is_err() {
      return;
    }
    let x = f64::from((icon.rect.x * self.scale).round());
    let y = f64::from((icon.rect.y * self.scale).round());
    if !x.is_finite() || !y.is_finite() {
      return;
    }
    let size = icon.rect.width.round() as u32;
    let theme_scale = self.scale.ceil().max(1.0) as u32;
    let sizes = (side_px, size, theme_scale);
    let source = match icon.fallback {
      Some(fallback) if self.icons.get(icon.source, sizes, icon.tint).is_none() => fallback,
      _ => icon.source,
    };
    if let Some(pixels) = self.icons.get(source, sizes, icon.tint) {
      let img = pixels.image();
      self.scene.draw_image(
        &ImageBrush::new(img),
        self.transform * Affine::translate((x, y)),
      );
    }
  }

  fn image(&mut self, image: &ImageView<'_>) {
    let (w, h) = (
      (image.rect.width * self.scale).round(),
      (image.rect.height * self.scale).round(),
    );
    if !(w.is_finite() && h.is_finite() && w >= 1.0 && h >= 1.0) {
      return;
    }
    let (x, y) = (
      f64::from((image.rect.x * self.scale).round()),
      f64::from((image.rect.y * self.scale).round()),
    );
    if !x.is_finite() || !y.is_finite() {
      return;
    }
    let (width, height) = (w as u32, h as u32);
    if crate::images::check(width, height).is_err() {
      return;
    }
    match self.icons.image(image, (width, height), self.scale) {
      Some(Drawn::One(pixels)) if (pixels.width(), pixels.height()) == (width, height) => {
        let img = pixels.image();
        self.scene.draw_image(
          &ImageBrush::new(img),
          self.transform * Affine::translate((x, y)),
        );
      }
      Some(Drawn::One(pixels)) => {
        let img = pixels.image();
        let sx = f64::from(width) / f64::from(pixels.width());
        let sy = f64::from(height) / f64::from(pixels.height());
        let dst = KurboRect::new(x, y, x + f64::from(width), y + f64::from(height));
        if image.fit == Fit::Cover && (sx - sy).abs() > 0.05 * sx.max(sy) {
          let drawn_w = f64::from(pixels.width()) * sy;
          let dx = (f64::from(width) - drawn_w) / 2.0;
          self.scene.push_layer(
            Fill::NonZero,
            BlendMode::default(),
            1.0,
            self.transform,
            &dst,
          );
          self.scene.draw_image(
            &ImageBrush::new(img),
            self.transform * Affine::translate((x + dx, y)) * Affine::scale(sy),
          );
          self.scene.pop_layer();
        } else {
          self.scene.draw_image(
            &ImageBrush::new(img),
            self.transform * Affine::translate((x, y)) * Affine::scale_non_uniform(sx, sy),
          );
        }
      }
      Some(Drawn::Two { from, to, t }) => {
        draw_image_transition(
          self.scene,
          self.transform,
          (x, y),
          from,
          to,
          t,
          image.transition,
        );
      }
      None => {}
    }
  }

  fn capture(&mut self, capture: &CaptureView<'_>, filters: &ImageFilters) {
    let (w, h) = (
      (capture.rect.width * self.scale).round(),
      (capture.rect.height * self.scale).round(),
    );
    if !(w.is_finite() && h.is_finite() && w >= 1.0 && h >= 1.0) {
      return;
    }
    let (width, height) = (w as u32, h as u32);
    if crate::images::check(width, height).is_err() {
      return;
    }
    if let Some(pixels) = self
      .icons
      .capture(capture, (width, height), (filters, self.scale), true)
    {
      let img = pixels.image();
      let x = f64::from((capture.rect.x * self.scale).round());
      let y = f64::from((capture.rect.y * self.scale).round());
      self.scene.draw_image(
        &ImageBrush::new(img),
        self.transform * Affine::translate((x, y)),
      );
    }
  }
}

fn to_peniko_color(color: Color) -> PenikoColor {
  PenikoColor::from_rgba8(color.r, color.g, color.b, color.a)
}

fn ui_to_kurbo_affine(a: UiAffine) -> Affine {
  Affine::new([
    f64::from(a.sx),
    f64::from(a.ky),
    f64::from(a.kx),
    f64::from(a.sy),
    f64::from(a.tx),
    f64::from(a.ty),
  ])
}

fn corner_pts(rect: KurboRect, corners: Corners, index: usize) -> [Point; 4] {
  let (l, t, r, b) = (rect.x0, rect.y0, rect.x1, rect.y1);
  let radius = f64::from(corners[index]);
  let k = radius * (1.0 - KAPPA);
  let pts = match index {
    0 => [(l, t + radius), (l, t + k), (l + k, t), (l + radius, t)],
    1 => [(r - radius, t), (r - k, t), (r, t + k), (r, t + radius)],
    2 => [(r, b - radius), (r, b - k), (r - k, b), (r - radius, b)],
    _ => [(l + radius, b), (l + k, b), (l, b - k), (l, b - radius)],
  };
  pts.map(|(x, y)| Point::new(x, y))
}

/// `rect`'s edges as `[left, top, right, bottom]`, as the border pieces
/// vello's fill rule for a canvas path's.
fn fill_rule(path: &crabshell_ui::Path) -> Fill {
  match path.rule() {
    crabshell_ui::FillRule::EvenOdd => Fill::EvenOdd,
    _ => Fill::NonZero,
  }
}

/// take them.
fn ltrb(rect: KurboRect) -> sides::Area {
  [rect.x0, rect.y0, rect.x1, rect.y1].map(|edge| edge as f32)
}

fn kurbo_rect([left, top, right, bottom]: sides::Area) -> KurboRect {
  KurboRect::new(
    f64::from(left),
    f64::from(top),
    f64::from(right),
    f64::from(bottom),
  )
}

fn rounded_rect_path(rect: KurboRect, corners: Corners) -> BezPath {
  let mut path = BezPath::new();
  append_rounded_rect(&mut path, rect, corners);
  path
}

fn append_rounded_rect(path: &mut BezPath, rect: KurboRect, corners: Corners) {
  if corners.iter().all(|&r| r <= 0.0) {
    path.move_to((rect.x0, rect.y0));
    path.line_to((rect.x1, rect.y0));
    path.line_to((rect.x1, rect.y1));
    path.line_to((rect.x0, rect.y1));
    path.close_path();
    return;
  }
  let [.., start] = corner_pts(rect, corners, 0);
  path.move_to(start);
  for index in [1, 2, 3, 0] {
    let [s, c1, c2, end] = corner_pts(rect, corners, index);
    path.line_to(s);
    if corners[index] > 0.0 {
      path.curve_to(c1, c2, end);
    }
  }
  path.close_path();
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

#[allow(clippy::too_many_arguments)]
fn draw_image_transition(
  scene: &mut Scene,
  transform: Affine,
  (x, y): (f64, f64),
  from: Option<&Ready>,
  to: &Ready,
  t: f32,
  kind: ImageTransition,
) {
  let (w, h) = (f64::from(to.width()), f64::from(to.height()));
  let same_size_from = from.filter(|f| (f.width(), f.height()) == (to.width(), to.height()));
  let at = transform * Affine::translate((x, y));
  let t = t.clamp(0.0, 1.0);
  match kind {
    ImageTransition::None => {
      let img = to.image();
      scene.draw_image(&ImageBrush::new(img), at);
    }
    ImageTransition::Crossfade(_) => {
      if let Some(old) = same_size_from {
        let old_img = old.image();
        let brush = ImageBrush {
          image: old_img,
          sampler: ImageSampler {
            alpha: 1.0 - t,
            ..ImageSampler::default()
          },
        };
        scene.draw_image(&brush, at);
      }
      let new_img = to.image();
      let brush = ImageBrush {
        image: new_img,
        sampler: ImageSampler {
          alpha: t,
          ..ImageSampler::default()
        },
      };
      scene.draw_image(&brush, at);
    }
    ImageTransition::Wipe(_, angle) => {
      let angle = if angle.is_finite() { angle } else { 90.0 };
      if let Some(old) = same_size_from {
        let old_img = old.image();
        scene.draw_image(&ImageBrush::new(old_img), at);
      }
      let (sin, cos) = f64::from(angle).to_radians().sin_cos();
      let half = (w * sin.abs() + h * cos.abs()) / 2.0;
      let reach = half * 2.0 * f64::from(t) - half;
      let (dx, dy) = (sin, -cos);
      let (px, py) = (-dy, dx);
      let span = w.hypot(h) * 2.0;
      let cx = w / 2.0 + dx * reach;
      let cy = h / 2.0 + dy * reach;
      let bx = cx - dx * span;
      let by = cy - dy * span;
      let mut poly = BezPath::new();
      poly.move_to((cx - px * span, cy - py * span));
      poly.line_to((cx + px * span, cy + py * span));
      poly.line_to((bx + px * span, by + py * span));
      poly.line_to((bx - px * span, by - py * span));
      poly.close_path();
      scene.push_layer(Fill::NonZero, BlendMode::default(), 1.0, at, &poly);
      let new_img = to.image();
      scene.draw_image(&ImageBrush::new(new_img), at);
      scene.pop_layer();
    }
    ImageTransition::Circle(_) => {
      if let Some(old) = same_size_from {
        let old_img = old.image();
        scene.draw_image(&ImageBrush::new(old_img), at);
      }
      let radius = (w / 2.0).hypot(h / 2.0) * f64::from(t);
      if radius > 0.0 {
        let circle = Circle::new((w / 2.0, h / 2.0), radius);
        scene.push_layer(Fill::NonZero, BlendMode::default(), 1.0, at, &circle);
        let new_img = to.image();
        scene.draw_image(&ImageBrush::new(new_img), at);
        scene.pop_layer();
      }
    }
    ImageTransition::Pixelate(_) => {
      if let Some(mut scratch) = Pixmap::new(to.width(), to.height()) {
        draw::draw_transition(
          &mut scratch.as_mut(),
          (0, 0),
          same_size_from.map(|from| &**from),
          to,
          t,
          kind,
        );
        let img = Ready::from(scratch).image();
        scene.draw_image(&ImageBrush::new(img), at);
      }
    }
    _ => {
      let img = to.image();
      scene.draw_image(&ImageBrush::new(img), at);
    }
  }
}

/// A blurred box whose corners differ, which vello can't draw: its place
/// within its first pixel, as `f64` bits, and how it looks. A box that
/// moves by whole pixels keeps its key.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct BlurredKey {
  sides: [u64; 4],
  corners: [u32; 4],
  sigma: u32,
  color: Color,
  invert: bool,
}

/// A [`BlurredKey`] and the whole pixels it is moved by.
pub(super) struct BlurredAt {
  pub(super) key: BlurredKey,
  pub(super) by: (f64, f64),
}

impl BlurredAt {
  fn new(shape: KurboRect, corners: Corners, sigma: f64, color: Color, invert: bool) -> BlurredAt {
    let by = (shape.x0.floor(), shape.y0.floor());
    let sides = [
      shape.x0 - by.0,
      shape.y0 - by.1,
      shape.x1 - by.0,
      shape.y1 - by.1,
    ];
    BlurredAt {
      key: BlurredKey {
        sides: sides.map(f64::to_bits),
        corners: corners.map(f32::to_bits),
        sigma: (sigma as f32).to_bits(),
        color,
        invert,
      },
      by,
    }
  }
}

impl BlurredKey {
  /// Draws it on the CPU, with the analytic [`BlurredBox`]. Returns its
  /// top-left corner too.
  pub(super) fn draw(&self) -> Option<(Pixmap, i32, i32)> {
    let [x0, y0, x1, y1] = self.sides.map(f64::from_bits);
    raster_blurred_box(
      KurboRect::new(x0, y0, x1, y1),
      self.corners.map(f32::from_bits),
      f32::from_bits(self.sigma),
      self.color,
      self.invert,
    )
  }
}

/// Fallback rasterizer for blurred shadows with mixed per-corner radii using
/// CPU's analytic [`BlurredBox`]. Returns `(pixmap, origin_x, origin_y)`.
fn raster_blurred_box(
  shape: KurboRect,
  corners: Corners,
  sigma: f32,
  color: Color,
  invert: bool,
) -> Option<(Pixmap, i32, i32)> {
  let reach = f64::from(3.0 * sigma);
  let left = (shape.x0 - reach).floor() as i32;
  let top = (shape.y0 - reach).floor() as i32;
  let right = (shape.x1 + reach).ceil() as i32;
  let bottom = (shape.y1 + reach).ceil() as i32;
  let width = u32::try_from(right - left).ok()?;
  let height = u32::try_from(bottom - top).ok()?;
  if width == 0 || height == 0 || u64::from(width) * u64::from(height) > (1 << 22) {
    return None;
  }
  let ts_rect = tiny_skia::Rect::from_ltrb(
    shape.x0 as f32,
    shape.y0 as f32,
    shape.x1 as f32,
    shape.y1 as f32,
  )?;
  let blurred = BlurredBox::new(ts_rect, corners, sigma);
  let mut pixmap = Pixmap::new(width, height)?;
  let mut mask = Vec::with_capacity(width as usize);
  let data = pixmap.data_mut();
  for row in 0..height {
    mask.clear();
    let y = (top + row as i32) as f32 + 0.5;
    let xs = (0..width).map(|c| (left + c as i32) as f32 + 0.5);
    blurred.row(y, xs, &mut mask);
    let dst_row =
      &mut data[row as usize * width as usize * 4..(row as usize + 1) * width as usize * 4];
    for (px, &cov) in dst_row.as_chunks_mut::<4>().0.iter_mut().zip(&mask) {
      let cov = if invert { 255 - cov } else { cov };
      let a = ((u16::from(color.a) * u16::from(cov) + 127) / 255) as u8;
      px[0] = ((u16::from(color.r) * u16::from(a) + 127) / 255) as u8;
      px[1] = ((u16::from(color.g) * u16::from(a) + 127) / 255) as u8;
      px[2] = ((u16::from(color.b) * u16::from(a) + 127) / 255) as u8;
      px[3] = a;
    }
  }
  Some((pixmap, left, top))
}
