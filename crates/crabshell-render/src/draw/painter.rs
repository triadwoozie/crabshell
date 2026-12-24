//! Widget tree walker and per-widget drawing methods on [`Painter`].

use std::collections::HashMap;
use std::rc::Rc;

use cosmic_text::{FontSystem, LayoutGlyph, SwashCache, SwashContent};
use crabshell_ui::{
  Affine, CaptureView, Color, Content, IconView, ImageFilters, ImageView, InputView, NodeView,
  Projective, Rect, Shadow, Size, Span, Style, SubpixelOrder, TextView, synthetic_bold,
};
use tiny_skia::{
  FillRule, FilterQuality, LineCap, LineJoin, Mask, Paint, PathBuilder, PathSegment, Pixmap,
  PixmapMut, PixmapPaint, Stroke, Transform,
};

use super::blend::{
  BlurredBox, blend_mask, blend_projective, blend_transformed, composite, composite_within,
  layer_area, mul,
};
use super::glyphs::{SwashGlyphs, blend_rgba, blend_subpixel_mask, is_color_outline};
use super::kept::{Area, Kept, Layer, Seen, Want};
use super::shapes::{
  Corners, border_widths, clip_within, corner, covers, dash_into, fill, fill_all, fill_opaque, fit,
  inset, keep_near, ltrb, rect_of, rounded_rect, spread_corners, straight_inside, straight_rows,
  visible,
};
use super::{Grid, LAYER_LIMIT, Work, canvas, effects, patched, sides, tile_side, transition};
use crate::icons::{Drawn, Icons};

/// What drawing needs besides the pixmap.
pub(super) struct Painter<'a> {
  pub(super) grid: Grid,
  pub(super) glyphs: &'a mut SwashCache,
  pub(super) swash_glyphs: &'a mut SwashGlyphs,
  pub(super) subpixel: SubpixelOrder,
  pub(super) icons: &'a mut Icons,
  pub(super) fonts: &'a mut FontSystem,
  pub(super) work: &'a mut Work,
  /// The cells of content shadows cast in this draw.
  pub(super) casts: &'a mut HashMap<CastKey, effects::Cast>,
  /// Local layers rendered once per draw for 3D projective subtrees so every
  /// tile samples the exact same pixels without seams.
  pub(super) projected: &'a mut HashMap<ProjectedKey, Rc<Pixmap>>,
  /// Canvases' paths built and stroked in this draw, by canvas and scale.
  pub(super) canvases: &'a mut HashMap<CanvasKey, Vec<Option<canvas::Prepared>>>,
  /// The window's layers kept from its last draw, for this one.
  pub(super) kept: &'a mut Kept,
  /// Logs a `ShaderEffect` on CPU once per renderer.
  pub(super) warned_shader_cpu: &'a mut bool,
  /// Where the clipping widgets around what is drawn and the window's
  /// edges let anything show, in logical pixels; `None` inside a
  /// transform, whose coordinates are its own.
  pub(super) clip: Option<Rect>,
  /// Outside a transform, the buffer pixels the layers being drawn into
  /// may hold, left, top, right and bottom, whatever the tile: a kept
  /// layer is cut where they are.
  pub(super) extent: [u32; 4],
}

/// A cell of a content shadow cast in a draw: its widget's path, and the
/// cell's column and row.
pub(super) type CastKey = (String, i64, i64);

/// A 3D projective layer rendered once per frame: widget path and local pixel
/// rectangle `(x, y, width, height)`.
pub(super) type ProjectedKey = (String, i32, i32, u32, u32);

/// A canvas drawn in a draw: the address of its ops, and the bits of the
/// scale it is drawn at.
pub(super) type CanvasKey = (usize, u32);

impl Painter<'_> {
  /// A painter for a pixmap on `grid`, in the same space.
  pub(super) fn on(&mut self, grid: Grid) -> Painter<'_> {
    Painter {
      grid,
      glyphs: &mut *self.glyphs,
      swash_glyphs: &mut *self.swash_glyphs,
      subpixel: self.subpixel,
      icons: &mut *self.icons,
      fonts: &mut *self.fonts,
      work: &mut *self.work,
      casts: &mut *self.casts,
      projected: &mut *self.projected,
      canvases: &mut *self.canvases,
      kept: &mut *self.kept,
      warned_shader_cpu: &mut *self.warned_shader_cpu,
      clip: self.clip,
      extent: self.extent,
    }
  }

  /// The extent within a layer that holds what lands in `rect`.
  fn narrowed(&self, rect: Rect) -> [u32; 4] {
    let window = Grid {
      left: 0.0,
      top: 0.0,
      ..self.grid
    };
    let [left, top, right, bottom] = self.extent;
    match window.cover(rect, window.width, window.height) {
      Some((x, y, width, height)) => [
        left.max(x),
        top.max(y),
        right.min(x + width),
        bottom.min(y + height),
      ],
      None => [0; 4],
    }
  }

  /// Draws `node` and everything inside it. With an opacity below 1, a
  /// mask, a mask region or a content shadow, they are drawn into one layer first, which
  /// is masked, given its shadow and blended in at that opacity, so
  /// overlapping children don't show through each other.
  pub(super) fn node(&mut self, pixmap: &mut PixmapMut<'_>, node: NodeView<'_>) {
    // Nothing the node or its descendants paint reaches this area.
    let Some((x, y, width, height)) =
      self
        .grid
        .cover(node.bounds(), pixmap.width(), pixmap.height())
    else {
      return;
    };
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
    let shadow = effects::cast_by_content(&style);
    // A region that covers this area whole or not at all needs no layer;
    // a content shadow may still fall where it is clear.
    let region = node
      .mask_region()
      .filter(|_| node.transform().is_none() && node.projective().is_none() && shadow.is_none())
      .map(|region| {
        let inner = self.on(self.grid.moved(x, y));
        inner.region_cover(width, height, node.rect(), region)
      });
    if matches!(region, Some(effects::Cover::Clear)) {
      self.skip(node);
      return;
    }
    if node.transform().is_none() && node.projective().is_none() && opacity >= 1.0 {
      self.still(node, &style);
    }
    if let Some(proj) = node.projective() {
      self.projected(pixmap, node, &style, proj, opacity);
    } else if let Some(transform) = node.transform() {
      self.transformed(pixmap, node, &style, transform, opacity);
    } else if opacity < 1.0
      || style.mask.is_some()
      || matches!(region, Some(effects::Cover::Part(_)))
      || shadow.is_some()
    {
      if opacity < 1.0 && self.kept_fade(pixmap, node, &style, shadow, opacity) {
        return;
      }
      // The layer covers only what the subtree paints in this area.
      let Some(mut layer) = Pixmap::new(width, height) else {
        return;
      };
      self.work.layer_pixels += u64::from(layer.width()) * u64::from(layer.height());
      let mut inner = self.on(self.grid.moved(x, y));
      inner.extent = inner.narrowed(node.bounds());
      inner.layer_contents(&mut layer.as_mut(), node, &style, shadow, region);
      composite(pixmap, (x as i32, y as i32), &layer, opacity, None);
    } else {
      self.node_contents(pixmap, node, &style);
    }
  }

  /// Loads the pictures of the images in `node` and everything inside it
  /// that a reveal would draw, which this draw skips, at the size drawing
  /// them would give, so the reveal draws them on its first frame, and a
  /// kept layer keeps them cached while it blends in. Each
  /// node skipped is looked through once a draw, and none in a window
  /// without images.
  fn skip(&mut self, node: NodeView<'_>) {
    if self.icons.look_through(node.path()) {
      let (grid, clip) = (self.grid, self.clip);
      self.skipped(node, grid, clip, false);
    }
  }

  /// Keeps the cached pictures and scaled captures inside a kept layer
  /// marked used for this draw, once a draw.
  fn keep_inside(&mut self, node: NodeView<'_>) {
    if self.icons.keep_through(node.path()) {
      let (grid, clip) = (self.grid, self.clip);
      self.skipped(node, grid, clip, true);
    }
  }

  /// [`skip`](Self::skip)'s walk of `node` on `grid`, loading the images
  /// that show within `clip`, and with `captures` marking scaled captures
  /// used too.
  fn skipped(
    &mut self,
    node: NodeView<'_>,
    mut grid: Grid,
    mut clip: Option<Rect>,
    captures: bool,
  ) {
    self.work.skipped += 1;
    if let Some(transform) = node.transform() {
      (grid.linear, grid.zoom, grid.scale) = grid.through(transform);
      // A kept layer holds more than what shows now, so it keeps it all.
      clip = clip
        .filter(|_| !captures)
        .and_then(|clip| clip_within(clip, transform));
    } else if let Some(proj) = node.projective() {
      let zoom = (grid.zoom * proj.layer_zoom(node.inner_bounds())).clamp(1.0, 4.0);
      grid.scale = grid.scale / grid.zoom * zoom;
      grid.zoom = zoom;
      clip = None;
    }
    let shows =
      |clip: Option<Rect>, rect: Rect| clip.is_none_or(|clip| !clip.intersect(rect).is_empty());
    match node.content() {
      Content::Image(image) if shows(clip, image.rect) => {
        let (width, height) = (
          (image.rect.width * grid.scale).round(),
          (image.rect.height * grid.scale).round(),
        );
        if width.is_finite() && height.is_finite() && width >= 1.0 && height >= 1.0 {
          // `as` saturates, so a huge box stays in range.
          let size = (width as u32, height as u32);
          if crate::images::check(size.0, size.1).is_ok() {
            self.icons.skipped(&image, size, grid.scale);
          }
        }
      }
      Content::Capture(capture) if captures && shows(clip, capture.rect) => {
        self.icons.keep_capture(capture.id);
      }
      _ => {}
    }
    if node.clips() {
      let rect = node.rect();
      clip = Some(clip.map_or(rect, |clip| clip.intersect(rect)));
    }
    for child in node.children() {
      if shows(clip, child.bounds()) {
        self.skipped(child, grid, clip, captures);
      }
    }
  }

  /// Whether this draw blends `node`'s layer from the last instead of
  /// drawing it, which is decided on the node's first visit: only when
  /// the last draw drew it through a layer too, nothing inside it changed
  /// since, and its own `transform` did, or without one its `opacity`.
  /// Outside a transform, where `want` says where the layer goes now;
  /// `fill` draws it over an area.
  fn keeps(
    &mut self,
    node: NodeView<'_>,
    (opacity, transform): (f32, Option<Affine>),
    want: Want,
    fill: impl FnOnce(&mut Painter<'_>, Area) -> Option<Pixmap>,
  ) -> bool {
    let frame = self.kept.frame;
    if let Some(seen) = self.kept.seen.get(node.path())
      && seen.frame == frame
    {
      return seen.layer.is_some();
    }
    let seen = self.kept.seen.remove(node.path());
    let revision = node.revision();
    // A transformed layer kept is drawn whole, without the seams of one
    // cut to each tile, so it is kept only while the transform moves,
    // when those seams move too; a still one fading draws as before.
    let keep = seen.as_ref().is_some_and(|seen| {
      seen.revision == revision
        && match transform {
          Some(_) => seen.transform != transform,
          None => seen.opacity != opacity,
        }
    });
    let Want { needed, whole, at } = want;
    let fits = |layer: &Layer| layer.area.holds(&needed) && layer.at == at;
    let mut layer = seen
      .and_then(|seen| seen.layer)
      .filter(|layer| keep && fits(layer));
    let pixels = |area: &Area| u64::from(area.width) * u64::from(area.height);
    // All of it when it fits, so a layer that moves into view needn't be
    // drawn again.
    let area = [whole, needed]
      .into_iter()
      .find(|area| pixels(area) <= LAYER_LIMIT);
    if keep
      && layer.is_none()
      && let Some(area) = area
    {
      // A transform inside takes its zoom from the one moving around it.
      let (nested, playing) = self.inside(node);
      let refused = playing || nested && transform.is_some();
      let held = (!refused).then(|| self.kept.hold(pixels(&area) * 4));
      if let Some(held) = held.flatten()
        && let Some(pixmap) = fill(self, area)
      {
        layer = Some(Layer {
          pixmap,
          area,
          at,
          _held: held,
        });
      }
    }
    let kept = layer.is_some();
    self.kept.seen.insert(
      node.path().to_owned(),
      Seen {
        frame,
        revision,
        opacity,
        transform,
        layer,
      },
    );
    kept
  }

  /// Notes, once a draw, that `node` was drawn as it is, with no layer,
  /// when its style moves it by nothing, so a draw that then moves or
  /// fades it keeps its layer from the first frame that does: an
  /// animation that starts from rest is moving by then.
  fn still(&mut self, node: NodeView<'_>, style: &Style) {
    let moves = style.translate.is_some() || style.scale.is_some() || style.rotate.is_some();
    let frame = self.kept.frame;
    if !moves
      || self.clip.is_none()
      || self
        .kept
        .seen
        .get(node.path())
        .is_some_and(|seen| seen.frame == frame)
    {
      return;
    }
    let seen = Seen {
      frame,
      revision: node.revision(),
      opacity: 1.0,
      transform: None,
      layer: None,
    };
    self.kept.seen.insert(node.path().to_owned(), seen);
  }

  /// Whether anything inside `node` has a transform of its own, and
  /// whether `node` or anything inside it is a playing GIF or a
  /// transitioning image, which a kept layer would stop or evict.
  fn inside(&self, node: NodeView<'_>) -> (bool, bool) {
    let active = matches!(
      node.content(),
      Content::Image(image) if self.icons.animates(image.id) || image.leaving.is_some()
    );
    node
      .children()
      .fold((false, active), |(nested, playing), child| {
        let (deeper, plays) = self.inside(child);
        (
          nested || deeper || child.transform().is_some() || child.projective().is_some(),
          playing || plays,
        )
      })
  }

  /// Blends `node`'s kept layer in at `opacity`, if this draw keeps one,
  /// drawn over all of the window it can show in a tile at a time as
  /// each tile's own layer is, so the pixels match.
  fn kept_fade(
    &mut self,
    pixmap: &mut PixmapMut<'_>,
    node: NodeView<'_>,
    style: &Style,
    shadow: Option<Shadow>,
    opacity: f32,
  ) -> bool {
    let Some(clip) = self.clip else {
      return false;
    };
    let window = Grid {
      left: 0.0,
      top: 0.0,
      ..self.grid
    };
    let Some((x, y, width, height)) =
      window.cover(node.bounds().intersect(clip), window.width, window.height)
    else {
      return false;
    };
    let area = Area {
      x: x as i32,
      y: y as i32,
      width,
      height,
    };
    let want = Want {
      needed: area,
      whole: area,
      at: (window.scale, window.zoom),
    };
    let fill = |painter: &mut Painter<'_>, _: Area| {
      let mut kept = painter.kept.pixmap(width, height)?;
      let side = tile_side();
      for row in y / side..=(y + height - 1) / side {
        for column in x / side..=(x + width - 1) / side {
          // What the tile's own layer holds: the tile, cut where the
          // layers around are.
          let [ex, ey, ex1, ey1] = painter.extent;
          let (left, top) = ((column * side).max(ex), (row * side).max(ey));
          let right = ((column + 1) * side).min(window.width).min(ex1);
          let bottom = ((row + 1) * side).min(window.height).min(ey1);
          if left >= right || top >= bottom {
            continue;
          }
          let tile = window.moved(left, top);
          let size = (right - left, bottom - top);
          let Some((dx, dy, w, h)) = tile.cover(node.bounds(), size.0, size.1) else {
            continue;
          };
          let mut layer = Pixmap::new(w, h)?;
          painter.work.layer_pixels += u64::from(w) * u64::from(h);
          let extent = painter.narrowed(node.bounds());
          let mut inner = painter.on(tile.moved(dx, dy));
          inner.extent = extent;
          inner.layer_contents(&mut layer.as_mut(), node, style, shadow, None);
          let at = ((left + dx) as i32 - area.x, (top + dy) as i32 - area.y);
          transition::blit(&mut kept.as_mut(), at, &layer);
        }
      }
      Some(kept)
    };
    if !self.keeps(node, (opacity, None), want, fill) {
      return false;
    }
    self.keep_inside(node);
    let Some(layer) = self.kept.layer(node.path()) else {
      return false;
    };
    // The grid's corner is a whole pixel.
    let at = (
      layer.area.x - self.grid.left as i32,
      layer.area.y - self.grid.top as i32,
    );
    composite(pixmap, at, &layer.pixmap, opacity, None);
    true
  }

  /// What `node_contents` draws into a fresh `layer`, kept only where the
  /// style's mask is opaque and inside the node's mask region, which
  /// `cover` holds when it was worked out over this layer already, with
  /// `shadow` cast by what is left put under it.
  pub(super) fn layer_contents(
    &mut self,
    layer: &mut PixmapMut<'_>,
    node: NodeView<'_>,
    style: &Style,
    shadow: Option<Shadow>,
    cover: Option<effects::Cover>,
  ) {
    self.node_contents(layer, node, style);
    if let Some(mask) = &style.mask {
      self.mask(layer, node.rect(), mask);
    }
    let (width, height) = (layer.width(), layer.height());
    let cover = cover.or_else(|| {
      let region = node.mask_region()?;
      Some(self.region_cover(width, height, node.rect(), region))
    });
    match cover {
      Some(effects::Cover::Clear) => layer.fill(tiny_skia::Color::TRANSPARENT),
      Some(effects::Cover::Part(cut)) => layer.apply_mask(&cut),
      Some(effects::Cover::Whole) | None => {}
    }
    if let Some(shadow) = shadow {
      self.content_shadow(layer, node, &shadow);
    }
  }

  /// Draws `node` and everything inside it into a layer in its own
  /// coordinates, then blends that in through its `transform`, filtered
  /// bilinearly, at `opacity`: one layer for both. The layer covers only
  /// what lands in this pixmap, in the node's own buffer pixels times the
  /// zoom of every transform around it, so what they scale up stays
  /// sharp, and a pixel is always drawn the same way in the same tile.
  fn transformed(
    &mut self,
    pixmap: &mut PixmapMut<'_>,
    node: NodeView<'_>,
    style: &Style,
    transform: Affine,
    opacity: f32,
  ) {
    let Affine {
      sx,
      ky,
      kx,
      sy,
      tx,
      ty,
    } = transform;
    let Grid {
      scale, left, top, ..
    } = self.grid;
    let zoomed = self.grid.through(transform);
    let layer_scale = zoomed.2;
    // From the node's own pixels, zoomed, to its parent's.
    let device = Transform::from_scale(scale, scale)
      .pre_concat(Transform::from_row(sx, ky, kx, sy, tx, ty))
      .pre_scale(1.0 / layer_scale, 1.0 / layer_scale);
    let to_pixmap = device.post_translate(-left, -top);
    if let Some(clip) = self.clip {
      // All of the window it can show in, for a layer kept.
      let shown = tiny_skia::Rect::from_ltrb(
        (clip.x * scale).floor(),
        (clip.y * scale).floor(),
        (clip.right() * scale).ceil(),
        (clip.bottom() * scale).ceil(),
      );
      let needed = shown.and_then(|shown| layer_area(node, device, Some(shown), layer_scale));
      let whole = layer_area(node, device, None, layer_scale);
      if let (Some(needed), Some(whole)) = (needed, whole) {
        let want = Want {
          needed,
          whole,
          at: (layer_scale, zoomed.1),
        };
        let fill =
          |painter: &mut Painter<'_>, area| painter.transformed_layer(node, style, area, zoomed);
        if self.keeps(node, (opacity, Some(transform)), want, fill) {
          self.keep_inside(node);
          if let Some(layer) = self.kept.layer(node.path()) {
            let corner = (layer.area.x as f32, layer.area.y as f32);
            let at = to_pixmap.pre_translate(corner.0, corner.1);
            blend_transformed(pixmap, &layer.pixmap, at, opacity);
            return;
          }
        }
      }
    }
    let shown = tiny_skia::Rect::from_xywh(0.0, 0.0, pixmap.width() as f32, pixmap.height() as f32);
    let Some(area) = shown.and_then(|shown| layer_area(node, to_pixmap, Some(shown), layer_scale))
    else {
      return;
    };
    let pixels = u64::from(area.width) * u64::from(area.height);
    if pixels > LAYER_LIMIT {
      tracing::debug!(
        "{} is transformed into a layer too large to draw",
        node.path()
      );
      return;
    }
    let Some(layer) = self.transformed_layer(node, style, area, zoomed) else {
      return;
    };
    let at = to_pixmap.pre_translate(area.x as f32, area.y as f32);
    blend_transformed(pixmap, &layer, at, opacity);
  }

  /// Draws `node` and everything inside it into a local layer in its own
  /// coordinates (cached per draw across tiles so seams never appear), then
  /// warps it onto `pixmap` by inverse-mapping each destination pixel through
  /// `proj.invert()`.
  fn projected(
    &mut self,
    pixmap: &mut PixmapMut<'_>,
    node: NodeView<'_>,
    style: &Style,
    proj: Projective,
    opacity: f32,
  ) {
    let Some(inv) = proj.invert() else {
      return;
    };
    let inner = node.inner_bounds();
    if inner.is_empty() {
      return;
    }
    let Some(cover) = self
      .grid
      .cover(node.bounds(), pixmap.width(), pixmap.height())
    else {
      return;
    };
    let zoom = (self.grid.zoom * proj.layer_zoom(inner)).clamp(1.0, 4.0);
    let layer_scale = self.grid.scale / self.grid.zoom * zoom;
    let left = (inner.x * layer_scale).floor() as i32 - 1;
    let top = (inner.y * layer_scale).floor() as i32 - 1;
    let right = (inner.right() * layer_scale).ceil() as i32 + 1;
    let bottom = (inner.bottom() * layer_scale).ceil() as i32 + 1;
    if right <= left || bottom <= top {
      return;
    }
    let width = (right - left) as u32;
    let height = (bottom - top) as u32;
    if u64::from(width) * u64::from(height) > LAYER_LIMIT {
      tracing::debug!(
        "{} is projected into a layer too large to draw",
        node.path()
      );
      return;
    }
    let area = Area {
      x: left,
      y: top,
      width,
      height,
    };
    let key: ProjectedKey = (
      node.path().to_owned(),
      area.x,
      area.y,
      area.width,
      area.height,
    );
    let layer = if let Some(cached) = self.projected.get(&key) {
      Rc::clone(cached)
    } else {
      let Some(rendered) =
        self.transformed_layer(node, style, area, (self.grid.linear, zoom, layer_scale))
      else {
        return;
      };
      let rc = Rc::new(rendered);
      self.projected.insert(key, Rc::clone(&rc));
      rc
    };
    blend_projective(
      pixmap,
      &layer,
      cover,
      (area.x as f32, area.y as f32),
      (self.grid.left, self.grid.top),
      self.grid.scale,
      layer_scale,
      inv,
      opacity,
    );
  }

  /// `node`'s layer over `area`, in its own pixels at the scale and zoom
  /// `through` worked out, with the transforms around it.
  fn transformed_layer(
    &mut self,
    node: NodeView<'_>,
    style: &Style,
    area: Area,
    (linear, zoom, layer_scale): (Affine, f32, f32),
  ) -> Option<Pixmap> {
    let mut layer = self.kept.pixmap(area.width, area.height)?;
    self.work.layer_pixels += u64::from(area.width) * u64::from(area.height);
    let mut inner = self.on(Grid {
      scale: layer_scale,
      zoom,
      linear,
      // A transform can bring in what is laid out past the window's edge,
      // so a layer has no edge to snap to.
      window: Size::new(f32::INFINITY, f32::INFINITY),
      width: u32::MAX,
      height: u32::MAX,
      left: area.x as f32,
      top: area.y as f32,
    });
    inner.clip = None;
    let shadow = effects::cast_by_content(style);
    inner.layer_contents(&mut layer.as_mut(), node, style, shadow, None);
    Some(layer)
  }

  fn node_contents(&mut self, pixmap: &mut PixmapMut<'_>, node: NodeView<'_>, style: &Style) {
    self.work.nodes += 1;
    // A content shadow is cast by the layer this is drawn into, and an
    // inset one inside the box.
    let outside = |shadow: &Shadow| !shadow.follow_content && !shadow.inset;
    if let Some(shadow) = style.shadow.filter(outside) {
      self.shadow(pixmap, node.rect(), style, &shadow);
    }
    self.draw_box(pixmap, node.rect(), style);
    match node.content() {
      Content::Text(text) => {
        let color = text.color();
        let tint = Color::rgba(color.r, color.g, color.b, color.a / 3);
        self.selection(pixmap, &text.selection(), tint);
        self.text(pixmap, &text);
      }
      Content::Icon(icon) => self.icon(pixmap, &icon),
      Content::Image(image) => self.image(pixmap, &image),
      Content::Capture(capture) => self.capture(pixmap, &capture, &node.capture_filters()),
      Content::Input(input) => self.input(pixmap, &input),
      Content::Canvas(canvas) => self.canvas(pixmap, &canvas, style),
      Content::Shader(_) => {
        if !std::mem::replace(self.warned_shader_cpu, true) {
          tracing::warn!(
            "ShaderEffect requires RenderBackend::Gpu (--features gpu); rendering style background and children only"
          );
        }
      }
      Content::None => {}
    }
    if node.clips() {
      self.clipped_children(pixmap, node, style);
    } else {
      for child in node.children() {
        self.node(pixmap, child);
      }
    }
  }

  /// `node`'s children, drawn into a layer that is blended in through a
  /// mask of the inside of the node's border. The mask is drawn in the
  /// area's own pixels, on the same fixed grid as everything else, so a
  /// repaint cuts every edge exactly as a full draw does.
  fn clipped_children(&mut self, pixmap: &mut PixmapMut<'_>, node: NodeView<'_>, style: &Style) {
    let Some((area, corners)) = self.box_shape(node.rect(), style) else {
      return;
    };
    let widths = self.border_widths(style);
    let Some(inside) = sides::inside(ltrb(area), widths).and_then(rect_of) else {
      return;
    };
    let corners = sides::inset_sides(corners, widths);
    let rect = node.rect();
    self.through_mask(pixmap, rect, (inside, corners), |painter, layer| {
      painter.clip = painter.clip.map(|clip| clip.intersect(rect));
      for child in node.children() {
        painter.node(layer, child);
      }
      // A scroll view always clips; its bar is cut to its corners too.
      for (handle, bar) in node.scroll_bars() {
        painter.draw_box(layer, handle, &bar);
      }
    });
  }

  /// What `draw` paints within `cover`, a logical rectangle, blended in
  /// through a mask of `shape`, a pixel rectangle with rounded corners.
  fn through_mask(
    &mut self,
    pixmap: &mut PixmapMut<'_>,
    cover: Rect,
    (shape, corners): (tiny_skia::Rect, Corners),
    draw: impl FnOnce(&mut Painter<'_>, &mut PixmapMut<'_>),
  ) {
    if !visible(pixmap, shape) {
      return;
    }
    let extent = self.narrowed(cover);
    if covers(pixmap, shape, corners) {
      // The mask would keep everything, so the layer adds nothing.
      let grid = self.grid;
      let mut inner = self.on(grid);
      inner.extent = extent;
      draw(&mut inner, pixmap);
      return;
    }
    let Some((x, y, layer_width, layer_height)) =
      self.grid.cover(cover, pixmap.width(), pixmap.height())
    else {
      return;
    };
    let Some(mut layer) = self.kept.pixmap(layer_width, layer_height) else {
      return;
    };
    self.work.layer_pixels += u64::from(layer_width) * u64::from(layer_height);
    let mut inner = self.on(self.grid.moved(x, y));
    inner.extent = extent;
    draw(&mut inner, &mut layer.as_mut());
    let at = (x as i32, y as i32);
    let size = (pixmap.width(), pixmap.height());
    if let Some(inside) = straight_inside(size, shape, corners) {
      // The mask would keep that rectangle whole and nothing else.
      transition::blit_within(pixmap, at, &layer, inside);
    } else if let Some(mut mask) = self.kept.mask(size.0, size.1) {
      let mut path = PathBuilder::new();
      rounded_rect(&mut path, shape, corners);
      if let Some(path) = path.finish() {
        mask.fill_path(&path, FillRule::Winding, true, Transform::identity());
        let (width, height) = size;
        match straight_rows(size, shape, corners) {
          // Between its corners' rows, the mask keeps the rectangle whole.
          Some([left, top, right, bottom]) => {
            composite_within(pixmap, at, &layer, 1.0, Some(&mask), [0, 0, width, top]);
            transition::blit_within(pixmap, at, &layer, [left, top, right, bottom]);
            let below = [0, bottom, width, height];
            composite_within(pixmap, at, &layer, 1.0, Some(&mask), below);
          }
          None => composite(pixmap, at, &layer, 1.0, Some(&mask)),
        }
      }
      self.kept.spare(mask.take());
    }
    self.kept.spare(layer.take());
  }

  /// A widget's rectangle on the pixel grid and each corner's radius in
  /// pixels, fitted to it as CSS does, so two on one side never overlap.
  /// `None` if it covers no pixel.
  pub(super) fn box_shape(&self, rect: Rect, style: &Style) -> Option<(tiny_skia::Rect, Corners)> {
    let area = self.grid.rect(rect)?;
    let corners = style.radius.unwrap_or_default().corners();
    let corners = fit(corners.map(|radius| radius * self.grid.scale), area);
    Some((area, corners))
  }

  /// The border's width in pixels each side, clockwise from the top:
  /// as in CSS, rounded down to whole pixels, but at least one. 0 without
  /// a border.
  fn border_widths(&self, style: &Style) -> sides::Sides {
    border_widths(style, self.grid.scale)
  }

  /// The background, an inset shadow and the border of a widget's
  /// rectangle.
  fn draw_box(&self, pixmap: &mut PixmapMut<'_>, rect: Rect, style: &Style) {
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
    if !visible(pixmap, area) {
      return;
    }

    if let Some(color) = style.background
      && !(covers(pixmap, area, corners) && fill_all(pixmap, color))
      && !(corners == [0.0; 4] && fill_opaque(pixmap, area, color))
    {
      let mut path = PathBuilder::new();
      rounded_rect(&mut path, area, corners);
      fill(pixmap, path, color, FillRule::Winding);
    }
    if let Some(gradient) = style.gradient {
      let mut path = PathBuilder::new();
      rounded_rect(&mut path, area, corners);
      let size = (pixmap.width(), pixmap.height());
      if let (Some(path), Some(ramp)) = (path.finish(), self.ramp(&gradient, area, area, size)) {
        ramp.fill(pixmap, &path);
      }
    }
    if let Some(shadow) = inset_shadow {
      self.inset_shadow(pixmap, (area, corners), self.border_widths(style), &shadow);
    }
    let Some(border) = style.border else {
      return;
    };
    let widths = self.border_widths(style);
    if let Some(color) = sides::uniform(&border) {
      let width = widths[0];
      let inner = tiny_skia::Rect::from_ltrb(
        area.left() + width,
        area.top() + width,
        area.right() - width,
        area.bottom() - width,
      );
      // A ring whose hole covers the pixmap has nothing in it.
      if inner.is_some_and(|inner| covers(pixmap, inner, inset(corners, width))) {
        return;
      }
      let dashed = width >= 1.0
        && style
          .border_dash
          .is_some_and(|dash| self.dashed_border(pixmap, (area, corners), width, color, dash));

      if width >= 1.0 && !dashed {
        // A ring: the outer shape with the inner one cut out.
        let mut path = PathBuilder::new();
        rounded_rect(&mut path, area, corners);
        if let Some(inner) = inner {
          rounded_rect(&mut path, inner, inset(corners, width));
        }
        fill(pixmap, path, color, FillRule::EvenOdd);
      }
      return;
    }
    let inner = sides::inside(ltrb(area), widths).and_then(rect_of);
    if inner.is_some_and(|inner| covers(pixmap, inner, sides::inset_sides(corners, widths))) {
      return;
    }
    for (points, color) in sides::pieces(
      ltrb(area),
      corners,
      widths,
      &border,
      (style.border_dash, self.grid.scale),
    ) {
      let mut path = PathBuilder::new();
      for (index, (x, y)) in points.into_iter().enumerate() {
        if index == 0 {
          path.move_to(x, y);
        } else {
          path.line_to(x, y);
        }
      }
      path.close();
      fill(pixmap, path, color, FillRule::Winding);
    }
  }

  /// A border `width` pixels wide inside `area`, dashed by `on` and `off`
  /// logical pixels along its middle line, so the dashes follow the
  /// corners. The line is laid out and dashed in buffer pixels and moved
  /// onto the pixmap, so tiles cut the dashes in the same places. `false`
  /// when the pattern or the box can't take dashes, to draw it solid.
  fn dashed_border(
    &self,
    pixmap: &mut PixmapMut<'_>,
    (area, corners): (tiny_skia::Rect, Corners),
    width: f32,
    color: Color,
    (on, off): (f32, f32),
  ) -> bool {
    let Grid {
      scale, left, top, ..
    } = self.grid;
    let half = width / 2.0;
    let Some(middle) = tiny_skia::Rect::from_ltrb(
      area.left() + left + half,
      area.top() + top + half,
      area.right() + left - half,
      area.bottom() + top - half,
    ) else {
      return false;
    };
    let corners = inset(corners, half);
    let (on, off) = (on * scale, off * scale);
    let mut all = PathBuilder::new();
    let square: Vec<usize> = (0..4).filter(|&index| corners[index] <= 0.0).collect();
    if square.is_empty() {
      // Each corner trades two radii of straight line for a quarter
      // circle.
      let rounding: f32 = corners
        .iter()
        .map(|radius| (2.0 - std::f32::consts::FRAC_PI_2) * radius)
        .sum();
      let perimeter = 2.0 * (middle.width() + middle.height()) - rounding;
      // As curves, not `rounded_rect`'s lines: the stroke gives curves
      // back anyway, and lines would move the dashes.
      let mut path = PathBuilder::new();
      let [.., start] = corner(middle, corners, 0);
      path.move_to(start.x, start.y);
      for index in [1, 2, 3, 0] {
        let [start, one, two, end] = corner(middle, corners, index);
        path.line_to(start.x, start.y);
        path.cubic_to(one.x, one.y, two.x, two.y, end.x, end.y);
      }
      path.close();
      if !dash_into(&mut all, path, perimeter, on, off) {
        return false;
      }
    } else {
      // As browsers do, each run from one square corner to the next gets
      // its own whole number of dashes, centered on both corners.
      for (at, &from) in square.iter().enumerate() {
        let to = square[(at + 1) % square.len()];
        let steps = (to + 4 - from - 1) % 4 + 1;
        let [.., mut was] = corner(middle, corners, from);
        let mut path = PathBuilder::new();
        path.move_to(was.x, was.y);
        let mut length = 0.0;
        for index in (from + 1..=from + steps).map(|index| index % 4) {
          let [start, one, two, end] = corner(middle, corners, index);
          path.line_to(start.x, start.y);
          length += was.distance(start);
          if corners[index] > 0.0 {
            path.cubic_to(one.x, one.y, two.x, two.y, end.x, end.y);
            length += std::f32::consts::FRAC_PI_2 * corners[index];
          }
          was = end;
        }
        if !dash_into(&mut all, path, length, on, off) {
          return false;
        }
      }
      // The two half dashes meeting at a square corner end on its middle
      // line, so the outer quarter of the corner is filled by a piece
      // joined there with a miter. A dot is round there as anywhere.
      if on > 0.0 {
        // Each corner's incoming direction, clockwise from the top left.
        const IN: [(f32, f32); 4] = [(0.0, -1.0), (1.0, 0.0), (0.0, 1.0), (-1.0, 0.0)];
        for &index in &square {
          let [point, ..] = corner(middle, corners, index);
          let ((ax, ay), (bx, by)) = (IN[index], IN[(index + 1) % 4]);
          all.move_to(point.x - half * ax, point.y - half * ay);
          all.line_to(point.x, point.y);
          all.line_to(point.x + half * bx, point.y + half * by);
        }
      }
    }
    let Some(dashes) = all.finish() else {
      return true;
    };
    // Every tile the border crosses would stroke every dash, so only the
    // dashes near this one are kept. A closed outline that misses the
    // tile adds nothing inside it, so the pixels are the same. A miter
    // reaches at most twice the width past its line.
    let reach = 2.0 * width + 1.0;
    let near = [
      left - reach,
      top - reach,
      left + pixmap.width() as f32 + reach,
      top + pixmap.height() as f32 + reach,
    ];
    let mut kept = PathBuilder::new();
    let mut contour = Vec::new();
    for segment in dashes.segments() {
      if matches!(segment, PathSegment::MoveTo(_)) {
        keep_near(&mut kept, &contour, near);
        contour.clear();
      }
      contour.push(segment);
    }
    keep_near(&mut kept, &contour, near);
    let Some(kept) = kept.finish() else {
      return true;
    };
    let stroke = Stroke {
      width,
      // A dash of 0 is a dot.
      line_cap: if on == 0.0 {
        LineCap::Round
      } else {
        LineCap::Butt
      },
      line_join: LineJoin::Miter,
      ..Stroke::default()
    };
    let mut paint = Paint::default();
    paint.set_color_rgba8(color.r, color.g, color.b, color.a);
    paint.anti_alias = true;
    let moved = Transform::from_translate(-left, -top);
    pixmap.stroke_path(&kept, &paint, &stroke, moved, None);
    true
  }

  /// `shadow` of the box `rect` with `style`'s corners. A sharp one is a
  /// filled shape; a blurred one is worked out pixel by pixel in buffer
  /// pixels, so every tile agrees, and only within one and a half blurs
  /// of its shape, past which it fades below a 255th. A large one is
  /// drawn from a small one of its corners, blur and place within a pixel,
  /// worked out once while drawing keeps using it.
  fn shadow(&mut self, pixmap: &mut PixmapMut<'_>, rect: Rect, style: &Style, shadow: &Shadow) {
    let Grid {
      scale, left, top, ..
    } = self.grid;
    let numbers = [shadow.x, shadow.y, shadow.blur, shadow.spread];
    if shadow.color.a == 0 || !numbers.iter().all(|n| n.is_finite()) {
      return;
    }
    let Some((area, box_corners)) = self.box_shape(rect, style) else {
      return;
    };
    if shadow.cut_out && covers(pixmap, area, box_corners) {
      return;
    }
    // The shape in buffer pixels.
    let spread = shadow.spread * scale;
    let Some(shape) = tiny_skia::Rect::from_ltrb(
      area.left() + left + shadow.x * scale - spread,
      area.top() + top + shadow.y * scale - spread,
      area.right() + left + shadow.x * scale + spread,
      area.bottom() + top + shadow.y * scale + spread,
    ) else {
      return;
    };
    let corners = fit(spread_corners(box_corners, spread), shape);
    // CSS draws a blur as a Gaussian of half its length.
    let sigma = shadow.blur.max(0.0) * scale / 2.0;
    // A cut-out shadow leaves clear what the box's background covers: a
    // rectangle where no curve of the box's own corners reaches this
    // pixmap, else a mask.
    let straight = shadow
      .cut_out
      .then(|| straight_inside((pixmap.width(), pixmap.height()), area, box_corners))
      .flatten()
      .filter(|_| sigma >= 0.25);
    let cut = if shadow.cut_out && straight.is_none() {
      let mask = self.kept.mask(pixmap.width(), pixmap.height());
      mask.and_then(|mask| self.fill_box(mask, rect, style))
    } else {
      None
    };
    // Between the corners' rows, the box covers a span whole and the rest
    // not at all, so those rows need no mask.
    let straight_rows = cut
      .as_ref()
      .and_then(|_| straight_rows((pixmap.width(), pixmap.height()), area, box_corners));
    if sigma < 0.25 {
      let mut path = PathBuilder::new();
      let Some(shape) = shape.transform(Transform::from_translate(-left, -top)) else {
        return;
      };
      rounded_rect(&mut path, shape, corners);
      let Some(path) = path.finish() else {
        return;
      };
      let mut paint = Paint::default();
      let color = shadow.color;
      paint.set_color_rgba8(color.r, color.g, color.b, color.a);
      paint.anti_alias = true;
      let outside = cut.map(|mut cut| {
        cut.invert();
        cut
      });
      let (rule, at) = (FillRule::Winding, Transform::identity());
      pixmap.fill_path(&path, &paint, rule, at, outside.as_ref());
      return;
    }
    let reach = 3.0 * sigma;
    let columns = (shape.left() - reach - left).floor().max(0.0) as u32
      ..((shape.right() + reach - left).ceil().max(0.0) as u32).min(pixmap.width());
    let rows = (shape.top() - reach - top).floor().max(0.0) as u32
      ..((shape.bottom() + reach - top).ceil().max(0.0) as u32).min(pixmap.height());
    if columns.is_empty() || rows.is_empty() {
      return;
    }
    let patch = patched::Patch::key(shape, corners, sigma).and_then(|key| self.kept.patch(key));
    let blurred = patch
      .is_none()
      .then(|| BlurredBox::new(shape, corners, sigma));
    let stride = pixmap.width() as usize;
    let mut mask = Vec::with_capacity(columns.len());
    for row in rows {
      // A cut-out shadow leaves what the box covers whole clear, so only
      // the runs of columns between are worked out.
      let band = straight_rows.filter(|&[_, top, _, bottom]| (top..bottom).contains(&row));
      let cut = cut
        .as_ref()
        .filter(|_| band.is_none())
        .map(|cut| &cut.data()[row as usize * stride..][..stride]);
      let inside = straight
        .or(band)
        .filter(|&[_, top, _, bottom]| (top..bottom).contains(&row))
        .map(|[left, _, right, _]| left..right);
      let clear = |column: u32| {
        inside
          .as_ref()
          .is_some_and(|inside| inside.contains(&column))
          || cut.is_some_and(|cut| cut[column as usize] == 255)
      };
      let mut start = columns.start;
      while start < columns.end {
        if let Some(inside) = inside.as_ref().filter(|inside| inside.contains(&start)) {
          start = inside.end;
          continue;
        }
        if clear(start) {
          start += 1;
          continue;
        }
        let end = (start + 1..columns.end)
          .find(|&column| clear(column))
          .unwrap_or(columns.end);
        let run = start..end;
        start = end;
        mask.clear();
        match (patch, &blurred) {
          (Some(patch), _) => {
            // The grid's corner is a whole pixel.
            let columns = run.clone().map(|column| left as i64 + i64::from(column));
            patch.row(shape, top as i64 + i64::from(row), columns, &mut mask);
          }
          (None, Some(blurred)) => {
            let xs = run.clone().map(|column| left + column as f32 + 0.5);
            blurred.row(top + row as f32 + 0.5, xs, &mut mask);
          }
          (None, None) => {}
        }
        if let Some(cut) = cut {
          let under = &cut[run.start as usize..run.end as usize];
          for (alpha, &covered) in mask.iter_mut().zip(under) {
            *alpha = mul(*alpha, 255 - covered);
          }
        }
        let width = run.len() as u32;
        blend_mask(
          pixmap,
          run.start as i32,
          row as i32,
          width,
          1,
          &mask,
          shadow.color,
        );
      }
    }
    if let Some(cut) = cut {
      self.kept.spare(cut.take());
    }
  }

  /// An inset `shadow` inside `area` with `corners`, within a border
  /// `border` pixels wide: the inside of the border, but for a hole of its
  /// shape moved, shrunk by the spread and blurred, as CSS draws one. Like
  /// an outer shadow, it is worked out in buffer pixels, so tiles agree.
  fn inset_shadow(
    &self,
    pixmap: &mut PixmapMut<'_>,
    (area, corners): (tiny_skia::Rect, Corners),
    border: sides::Sides,
    shadow: &Shadow,
  ) {
    let Grid {
      scale, left, top, ..
    } = self.grid;
    let numbers = [shadow.x, shadow.y, shadow.blur, shadow.spread];
    if shadow.color.a == 0 || !numbers.iter().all(|n| n.is_finite()) {
      return;
    }
    let Some(inside) = sides::inside(ltrb(area), border).and_then(rect_of) else {
      return;
    };
    let inside_corners = sides::inset_sides(corners, border);
    if !visible(pixmap, inside) {
      return;
    }
    let mut path = PathBuilder::new();
    rounded_rect(&mut path, inside, inside_corners);
    let Some(path) = path.finish() else {
      return;
    };
    // The hole in buffer pixels; a spread that swallows it leaves none.
    let (x, y, spread) = (shadow.x * scale, shadow.y * scale, shadow.spread * scale);
    let hole = tiny_skia::Rect::from_ltrb(
      inside.left() + left + x + spread,
      inside.top() + top + y + spread,
      inside.right() + left + x - spread,
      inside.bottom() + top + y - spread,
    );
    let hole = hole.map(|hole| (hole, fit(spread_corners(inside_corners, -spread), hole)));
    let sigma = shadow.blur.max(0.0) * scale / 2.0;
    let color = shadow.color;
    if sigma < 0.25 {
      let mut outside = None;
      if let Some((hole, corners)) = hole {
        let mut cut = PathBuilder::new();
        let Some(moved) = hole.transform(Transform::from_translate(-left, -top)) else {
          return;
        };
        rounded_rect(&mut cut, moved, corners);
        let Some(mut mask) = Mask::new(pixmap.width(), pixmap.height()) else {
          return;
        };
        let (rule, at) = (FillRule::Winding, Transform::identity());
        let Some(cut) = cut.finish() else {
          return;
        };
        mask.fill_path(&cut, rule, true, at);
        mask.invert();
        outside = Some(mask);
      }
      let mut paint = Paint::default();
      paint.set_color_rgba8(color.r, color.g, color.b, color.a);
      paint.anti_alias = true;
      let (rule, at) = (FillRule::Winding, Transform::identity());
      pixmap.fill_path(&path, &paint, rule, at, outside.as_ref());
      return;
    }
    // The inside of the border covers these pixels, and the shadow shows
    // where the blurred hole doesn't.
    let Some(mut mask) = Mask::new(pixmap.width(), pixmap.height()) else {
      return;
    };
    mask.fill_path(&path, FillRule::Winding, true, Transform::identity());
    let columns = inside.left().floor().max(0.0) as u32
      ..(inside.right().ceil().max(0.0) as u32).min(pixmap.width());
    let rows = inside.top().floor().max(0.0) as u32
      ..(inside.bottom().ceil().max(0.0) as u32).min(pixmap.height());
    if columns.is_empty() || rows.is_empty() {
      return;
    }
    let blurred = hole.map(|(hole, corners)| BlurredBox::new(hole, corners, sigma));
    let mut alpha = Vec::with_capacity(columns.len() * rows.len());
    for row in rows.clone() {
      let start = alpha.len();
      match &blurred {
        Some(blurred) => {
          let xs = columns.clone().map(|column| left + column as f32 + 0.5);
          blurred.row(top + row as f32 + 0.5, xs, &mut alpha);
        }
        None => alpha.resize(start + columns.len(), 0),
      }
      let stride = pixmap.width() as usize;
      let row = &mask.data()[row as usize * stride..];
      let covered = &row[columns.start as usize..columns.end as usize];
      for (value, &covered) in alpha[start..].iter_mut().zip(covered) {
        *value = mul(255 - *value, covered);
      }
    }
    let (width, height) = (columns.len() as u32, rows.len() as u32);
    let (x, y) = (columns.start as i32, rows.start as i32);
    blend_mask(pixmap, x, y, width, height, &alpha, color);
  }

  /// How much of each of this pixmap's pixels the box `rect` with
  /// `style`'s corners covers, as its background fills it.
  pub(super) fn box_mask(&self, pixmap: &PixmapMut<'_>, rect: Rect, style: &Style) -> Option<Mask> {
    self.fill_box(Mask::new(pixmap.width(), pixmap.height())?, rect, style)
  }

  /// [`box_mask`](Self::box_mask) filled into the clear `mask`.
  fn fill_box(&self, mut mask: Mask, rect: Rect, style: &Style) -> Option<Mask> {
    let (area, corners) = self.box_shape(rect, style)?;
    let mut path = PathBuilder::new();
    rounded_rect(&mut path, area, corners);
    let (rule, at) = (FillRule::Winding, Transform::identity());
    mask.fill_path(&path.finish()?, rule, true, at);
    Some(mask)
  }

  /// Glyphs, drawn as masks in their span's color or else the text's,
  /// then any underline and strikethrough. The baseline sits on a whole
  /// pixel so horizontal strokes stay sharp; glyphs keep their sub-pixel
  /// horizontal position.
  fn text(&mut self, pixmap: &mut PixmapMut<'_>, text: &TextView<'_>) {
    let Grid {
      scale, left, top, ..
    } = self.grid;
    let origin = text.origin();
    // A glyph's quarter pixel is chosen from the text's first whole pixel,
    // not the tile's, so the parts of it in two tiles agree.
    let start = (origin.x * scale).floor();
    let x = origin.x * scale - start;
    let left = start - left;
    for run in text.runs() {
      self.work.text_steps += 1;
      // Rounded in buffer coordinates, so every area drawn agrees.
      let baseline = ((origin.y + run.line_y) * scale).round() - top;
      if baseline + run.line_height * scale < 0.0 {
        continue;
      }
      // Lines go down, so the rest are below too.
      if baseline - run.line_height * scale > pixmap.height() as f32 {
        break;
      }
      // A lit link takes the hover color, if the text has one.
      let span_color = |span: &Span, glyph: &LayoutGlyph| match text.glyph_lit(run.line_i, glyph) {
        true => text.link_hover_color().or(span.color),
        false => span.color,
      };
      let use_subpixel = matches!(self.subpixel, SubpixelOrder::Rgb | SubpixelOrder::Bgr)
        && scale == 1.0
        && (
          self.grid.linear.sx,
          self.grid.linear.ky,
          self.grid.linear.kx,
          self.grid.linear.sy,
        ) == (1.0, 0.0, 0.0, 1.0);
      // How far a glyph may reach past its own width.
      let reach = 2.0 * run.line_height * scale;
      for glyph in run.glyphs.iter() {
        let from = left + x + glyph.x * scale;
        if from + glyph.w * scale + reach < 0.0 || from - reach > pixmap.width() as f32 {
          continue;
        }
        self.work.text_steps += 1;
        let span = text.span(run.line_i, glyph);
        let color = text.selected_color(run.line_i, glyph);
        let color = color.or_else(|| span.and_then(|span| span_color(span, glyph)));
        let color = color.unwrap_or(text.color());
        if color.a == 0 {
          continue;
        }
        let physical = glyph.physical((x, baseline), scale);
        let bold = synthetic_bold(glyph);
        let Some(image) = (if use_subpixel || bold > 0.0 {
          self
            .swash_glyphs
            .get(self.fonts, physical.cache_key, use_subpixel, bold * scale)
        } else {
          self
            .glyphs
            .get_image(self.fonts, physical.cache_key)
            .as_ref()
        }) else {
          continue;
        };
        let left = left as i32 + physical.x + image.placement.left;
        let top = physical.y - image.placement.top;
        let (width, height) = (image.placement.width, image.placement.height);
        match image.content {
          SwashContent::Mask => {
            blend_mask(pixmap, left, top, width, height, &image.data, color);
          }
          SwashContent::Color => {
            let premultiplied = is_color_outline(image);
            let rgba = (image.data.as_slice(), premultiplied);
            blend_rgba(pixmap, left, top, width, height, rgba, color.a);
          }
          SwashContent::SubpixelMask => {
            blend_subpixel_mask(
              pixmap,
              left,
              top,
              width,
              height,
              &image.data,
              color,
              self.subpixel == SubpixelOrder::Bgr,
            );
          }
        }
      }
      let origin = text.origin().x;
      let own = (text.underline(), text.strikethrough());
      if own != (false, false) {
        self.decorations(pixmap, origin, &run.glyphs, baseline, own, text.color());
      }
      // A span's own lines run across its glyphs on the line, each in its
      // color. cosmic-text's decoration spans join two decorated spans
      // across the text between them, so they aren't used.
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
          self.decorations(pixmap, origin, glyphs, baseline, lines, color);
        }
      }
    }
  }

  /// The underline and strikethrough across `glyphs`, each run of
  /// glyphs from one font at the place and thickness that font gives, so
  /// a fallback glyph's line sits where its own font puts it.
  fn decorations(
    &mut self,
    pixmap: &mut PixmapMut<'_>,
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
    for glyphs in glyphs.chunk_by(same_font) {
      self.font_decorations(pixmap, origin, glyphs, baseline, lines, color);
    }
  }

  /// The underline and strikethrough across `glyphs`, all from one font,
  /// at the place and thickness it gives, as cosmic-text draws them.
  /// Edges snap to whole pixels in the buffer, so every tile agrees, and
  /// each line is at least a pixel thick. A line is kept within half an
  /// em of the baseline, which the text's painted area covers.
  fn font_decorations(
    &mut self,
    pixmap: &mut PixmapMut<'_>,
    origin: f32,
    glyphs: &[LayoutGlyph],
    baseline: f32,
    (underline, strikethrough): (bool, bool),
    color: Color,
  ) {
    let Some(first) = glyphs.first() else {
      return;
    };
    let Some(font) =
      self
        .fonts
        .get_font_instance(first.font_id, first.font_weight, first.font_variations)
    else {
      return;
    };
    let metrics = font.metrics();
    let em = f32::from(metrics.units_per_em);
    if em == 0.0 {
      return;
    }
    let Grid { scale, left, .. } = self.grid;
    let (start, end) = glyphs
      .iter()
      .fold((f32::MAX, f32::MIN), |(start, end), glyph| {
        (start.min(glyph.x), end.max(glyph.x + glyph.w))
      });
    let x0 = ((origin + start) * scale).round() - left;
    let x1 = ((origin + end) * scale).round() - left;
    let size = first.font_size * scale;
    // cosmic-text's defaults for a font that gives none.
    let lines = [
      (underline, metrics.underline, -0.125),
      (strikethrough, metrics.strikeout, 0.3),
    ];
    for (on, decoration, offset) in lines {
      if !on {
        continue;
      }
      let (offset, thickness) =
        decoration.map_or((offset, 1.0 / 14.0), |d| (d.offset / em, d.thickness / em));
      // The offset is to the line's top, upward from the baseline.
      let thickness = (thickness.clamp(0.0, 0.25) * size).round().max(1.0);
      let y = baseline - (offset.clamp(-0.25, 0.5) * size).round();
      if let Some(area) = tiny_skia::Rect::from_ltrb(x0, y, x1, y + thickness) {
        let mut path = PathBuilder::new();
        path.push_rect(area);
        fill(pixmap, path, color, FillRule::Winding);
      }
    }
  }

  /// A text field, cut to its content box.
  fn input(&mut self, pixmap: &mut PixmapMut<'_>, input: &InputView<'_>) {
    let Some(area) = self.grid.rect(input.area) else {
      return;
    };
    self.through_mask(pixmap, input.area, (area, [0.0; 4]), |painter, layer| {
      painter.input_contents(layer, input);
    });
  }

  /// A field's selection in its color, the text, and a caret in the
  /// text's color.
  fn input_contents(&mut self, pixmap: &mut PixmapMut<'_>, input: &InputView<'_>) {
    let color = input.text.color();
    self.selection(pixmap, input.selection, input.selection_color);
    self.text(pixmap, &input.text);
    for line in input.underline {
      if let Some(area) = self.grid.rect(*line) {
        let mut path = PathBuilder::new();
        path.push_rect(area);
        fill(pixmap, path, color, FillRule::Winding);
      }
    }
    if let Some(caret) = input.caret {
      // At least one pixel wide whatever the scale.
      let left = self.grid.x(caret.x);
      let right = self.grid.x(caret.right()).max(left + 1.0);
      if let Some(area) = tiny_skia::Rect::from_ltrb(
        left,
        self.grid.y(caret.y),
        right,
        self.grid.y(caret.bottom()),
      ) {
        let mut path = PathBuilder::new();
        path.push_rect(area);
        fill(pixmap, path, color, FillRule::Winding);
      }
    }
  }

  /// A selection, behind text, in `tint`.
  fn selection(&mut self, pixmap: &mut PixmapMut<'_>, spans: &[Rect], tint: Color) {
    for span in spans {
      if let Some(area) = self.grid.rect(*span) {
        let mut path = PathBuilder::new();
        path.push_rect(area);
        fill(pixmap, path, tint, FillRule::Winding);
      }
    }
  }

  /// An image, scaled to its box in pixels.
  fn image(&mut self, pixmap: &mut PixmapMut<'_>, image: &ImageView<'_>) {
    let Some((x, y, width, height)) = self.picture_area(pixmap, image.rect) else {
      return;
    };
    match self.icons.image(image, (width, height), self.grid.scale) {
      Some(Drawn::One(pixels)) if (pixels.width(), pixels.height()) == (width, height) => {
        transition::blit(pixmap, (x, y), pixels);
      }
      // A picture of another size, while this one is decoded.
      Some(Drawn::One(pixels)) => {
        let paint = PixmapPaint {
          quality: FilterQuality::Bilinear,
          ..PixmapPaint::default()
        };
        let sx = width as f32 / pixels.width() as f32;
        let sy = height as f32 / pixels.height() as f32;
        // Under Fit::Cover, keep the waiting picture's aspect ratio when a
        // narrower cached strip is waiting for a wider decode (such as a
        // WallPicker card opening from card_width to focused_width).
        if image.fit == crabshell_ui::Fit::Cover && (sx - sy).abs() > 0.05 * sx.max(sy) {
          let scale = sy;
          let drawn_w = pixels.width() as f32 * scale;
          if drawn_w <= width as f32 {
            let dx = (width as f32 - drawn_w) / 2.0;
            let transform =
              Transform::from_scale(scale, scale).post_translate(x as f32 + dx, y as f32);
            pixmap.draw_pixmap(0, 0, pixels.as_ref(), &paint, transform, None);
          } else {
            let src_w = ((width as f32 / scale).round() as u32).clamp(1, pixels.width());
            let src_x = (pixels.width() - src_w) / 2;
            if let Some(crop) =
              tiny_skia::IntRect::from_xywh(src_x as i32, 0, src_w, pixels.height())
              && let Some(cropped) = pixels.clone_rect(crop)
            {
              let transform = Transform::from_scale(width as f32 / cropped.width() as f32, scale)
                .post_translate(x as f32, y as f32);
              pixmap.draw_pixmap(0, 0, cropped.as_ref(), &paint, transform, None);
            }
          }
        } else {
          let stretch = Transform::from_scale(sx, sy).post_translate(x as f32, y as f32);
          pixmap.draw_pixmap(0, 0, pixels.as_ref(), &paint, stretch, None);
        }
      }
      Some(Drawn::Two { from, to, t }) => {
        transition::draw(
          pixmap,
          (x, y),
          from.map(|from| &**from),
          to,
          t,
          image.transition,
        );
      }
      None => {}
    }
  }

  /// A screencopy view's frame, scaled to its box in pixels.
  fn capture(
    &mut self,
    pixmap: &mut PixmapMut<'_>,
    capture: &CaptureView<'_>,
    filters: &ImageFilters,
  ) {
    let Some((x, y, width, height)) = self.picture_area(pixmap, capture.rect) else {
      return;
    };
    if let Some(pixels) =
      self
        .icons
        .capture(capture, (width, height), (filters, self.grid.scale), true)
    {
      transition::blit(pixmap, (x, y), pixels);
    }
  }

  /// Where a picture in `rect` goes in the pixmap, and its size in
  /// pixels; `None` if it covers no pixel of it. Placed and sized apart,
  /// as an icon is, so a picture past the window's edge is cut there
  /// instead of squeezed inside it.
  fn picture_area(&self, pixmap: &PixmapMut<'_>, rect: Rect) -> Option<(i32, i32, u32, u32)> {
    let Grid {
      scale, left, top, ..
    } = self.grid;
    let (width, height) = ((rect.width * scale).round(), (rect.height * scale).round());
    let (x, y) = (
      (rect.x * scale).round() - left,
      (rect.y * scale).round() - top,
    );
    if !(width.is_finite() && height.is_finite() && width >= 1.0 && height >= 1.0) {
      return None;
    }
    let (w, h) = (width as u32, height as u32);
    if crate::images::check(w, h).is_err() {
      return None;
    }
    let area = tiny_skia::Rect::from_xywh(x, y, width, height)?;
    // `as` saturates, so a huge box stays in range.
    visible(pixmap, area).then_some((x as i32, y as i32, w, h))
  }

  /// An icon, rasterized at its size in pixels.
  fn icon(&mut self, pixmap: &mut PixmapMut<'_>, icon: &IconView<'_>) {
    let Grid {
      scale, left, top, ..
    } = self.grid;
    let side = (icon.rect.width * scale).round();
    if !side.is_finite() || side < 1.0 {
      return;
    }
    let side_px = side as u32;
    if crate::images::check(side_px, side_px).is_err() {
      return;
    }
    let x = (icon.rect.x * scale).round() - left;
    let y = (icon.rect.y * scale).round() - top;
    if !x.is_finite() || !y.is_finite() {
      return;
    }
    // Theme directories come in whole scales; 1.5 looks for @2 icons.
    let size = icon.rect.width.round() as u32;
    let theme_scale = scale.ceil().max(1.0) as u32;
    let sizes = (side_px, size, theme_scale);
    // Asked twice when there is a fallback; the second is a cache hit.
    let source = match icon.fallback {
      Some(fallback) if self.icons.get(icon.source, sizes, icon.tint).is_none() => fallback,
      _ => icon.source,
    };
    if let Some(image) = self.icons.get(source, sizes, icon.tint) {
      // `as` saturates, so a huge offset stays in range.
      transition::blit(pixmap, (x as i32, y as i32), image);
    }
  }
}
