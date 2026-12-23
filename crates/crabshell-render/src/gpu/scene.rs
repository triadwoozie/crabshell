//! Encodes a Crabshell [`WindowView`] into a [`vello::Scene`] in buffer pixels
//! shifted by `(-dirty.x, -dirty.y)`.

use cosmic_text::{FontSystem, SwashCache};
use crabshell_ui::{
  Affine as UiAffine, CaptureView, Color, Content, Fit, IconView, ImageFilters, ImageTransition,
  ImageView, Mask, NodeView, Projective, Radii, Rect, ShaderView, Shadow, Size, Style, WindowView,
};
use tiny_skia::Pixmap;
use vello::Scene;
use vello::kurbo::{Affine, BezPath, Circle, Ellipse, Point, Rect as KurboRect};
use vello::peniko::{BlendMode, Brush, Color as PenikoColor, Fill, ImageBrush, ImageSampler};

use super::FontCache;
use super::shader::{ShaderEngine, ShadowCast};
use crate::damage::PixelRect;
use crate::draw::sides::{self, Sides};
use crate::draw::{self, BlurredBox, Corners};
use crate::icons::{Drawn, Icons};
use crate::picture::Ready;

mod boxes;
mod canvas;
mod text;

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
