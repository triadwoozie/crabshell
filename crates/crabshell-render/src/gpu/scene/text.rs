//! Text, text inputs, selections and decorations.

use cosmic_text::skrifa::FontRef;
use cosmic_text::skrifa::raw::TableProvider;
use cosmic_text::{CacheKeyFlags, LayoutGlyph, SwashContent};
use crabshell_ui::{Color, InputView, Rect, Span, TextView, synthetic_bold};
use tiny_skia::Pixmap;
use vello::Glyph;
use vello::kurbo::{Affine, Rect as KurboRect};
use vello::peniko::{BlendMode, Fill, ImageBrush};

use super::{Encoder, to_peniko_color};
use crate::draw;
use crate::picture::Ready;

impl Encoder<'_, '_> {
  pub(super) fn selection(&mut self, spans: &[Rect], tint: Color) {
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

  pub(super) fn input(&mut self, input: &InputView<'_>) {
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

  pub(super) fn text(&mut self, text: &TextView<'_>) {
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
}
