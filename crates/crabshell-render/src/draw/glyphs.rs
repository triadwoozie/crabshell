//! Swash glyph rasterization, LCD subpixel masks, color glyphs, and
//! subpixel-safe nearby-color blending.

use std::collections::HashMap;

use super::blend::{mul, over, over_word, overlap};
use cosmic_text::{CacheKey, CacheKeyFlags, FontSystem, SwashImage};
use crabshell_ui::Color;
use swash::zeno::Format;
use tiny_skia::PixmapMut;

/// Lazily initialized cache of the glyph masks drawn here rather than by
/// cosmic-text: horizontal LCD subpixel masks and synthetic bold, keyed
/// by the extra width in buffer pixels too.
#[derive(Default)]
pub(super) struct SwashGlyphs {
  context: Option<swash::scale::ScaleContext>,
  pub(super) images: HashMap<(CacheKey, bool, u32), Option<SwashImage>>,
}

impl SwashGlyphs {
  pub(super) fn get(
    &mut self,
    fonts: &mut FontSystem,
    key: CacheKey,
    subpixel: bool,
    bold: f32,
  ) -> Option<&SwashImage> {
    let entry = (key, subpixel, bold.to_bits());
    if !self.images.contains_key(&entry) {
      let context = self
        .context
        .get_or_insert_with(swash::scale::ScaleContext::new);
      let format = match subpixel {
        true => Format::Subpixel,
        false => Format::Alpha,
      };
      let image = rasterize(fonts, context, key, format, bold);
      self.images.insert(entry, image);
    }
    self.images.get(&entry).and_then(Option::as_ref)
  }
}

/// `key`'s glyph as a `format` mask, `bold` buffer pixels wider unless it
/// is a color glyph.
fn rasterize(
  fonts: &mut FontSystem,
  context: &mut swash::scale::ScaleContext,
  key: CacheKey,
  format: Format,
  bold: f32,
) -> Option<SwashImage> {
  use swash::scale::image::Content as ImageContent;
  use swash::scale::{Render, Source, StrikeWith};
  use swash::zeno::{Angle, Mask as ZenoMask, Origin, Transform as ZenoTransform, Vector};

  let font = fonts.get_font_instance(key.font_id, key.font_weight, key.font_variations)?;
  let swash_font = font.as_swash();
  let variable_weight = swash_font
    .variations()
    .find_by_tag(swash::Tag::from_be_bytes(*b"wght"));
  let mut scaler = context
    .builder(swash_font)
    .size(f32::from_bits(key.font_size_bits))
    .hint(!key.flags.contains(CacheKeyFlags::DISABLE_HINTING));
  if key.font_variations != 0 {
    scaler = scaler.normalized_coords(font.shaper().coords().iter().map(|coord| coord.to_bits()));
  } else if let Some(variation) = variable_weight {
    scaler = scaler.normalized_coords(swash_font.variations().normalized_coords([(
      swash::Tag::from_be_bytes(*b"wght"),
      f32::from(key.font_weight.0).clamp(variation.min_value(), variation.max_value()),
    )]));
  }
  let mut scaler = scaler.build();
  let offset = if key.flags.contains(CacheKeyFlags::PIXEL_FONT) {
    Vector::new(key.x_bin.as_float().round(), key.y_bin.as_float().round())
  } else {
    Vector::new(key.x_bin.as_float(), key.y_bin.as_float())
  };
  let skew = key
    .flags
    .contains(CacheKeyFlags::FAKE_ITALIC)
    .then(|| ZenoTransform::skew(Angle::from_degrees(14.0), Angle::from_degrees(0.0)));
  let color = scaler.has_color_outlines() || scaler.has_color_bitmaps();
  if bold > 0.0
    && !color
    && let Some(mut outline) = scaler.scale_outline(key.glyph_id)
  {
    // swash moves right edges by twice the strength and leaves left ones.
    outline.embolden(bold / 2.0, 0.0);
    if let Some(skew) = &skew {
      outline.transform(skew);
    }
    // Sized first, as swash does: zeno's `render` places a bottom-left
    // origin mask one height too low.
    let mut data = Vec::new();
    let placement = ZenoMask::new(outline.path())
      .format(format)
      .origin(Origin::BottomLeft)
      .offset(offset)
      .render_offset(offset)
      .inspect(|format, width, height| data.resize(format.buffer_size(width, height), 0))
      .render_into(&mut data, None);
    let content = match format {
      Format::Alpha => ImageContent::Mask,
      _ => ImageContent::SubpixelMask,
    };
    return Some(SwashImage {
      source: Source::Outline,
      content,
      placement,
      data,
    });
  }
  Render::new(&[
    Source::ColorOutline(0),
    Source::ColorBitmap(StrikeWith::BestFit),
    Source::Outline,
  ])
  .format(format)
  .offset(offset)
  .transform(skew)
  .render(&mut scaler, key.glyph_id)
}

/// Blends an RGBA LCD subpixel mask onto `pixmap`. Opaque destination
/// pixels (`dst_a == 255`) blend per-channel RGB (or BGR when `bgr`),
/// while translucent destination pixels fall back to average grayscale
/// coverage so transparent surfaces never get color fringing.
#[allow(clippy::too_many_arguments)]
pub(super) fn blend_subpixel_mask(
  pixmap: &mut PixmapMut<'_>,
  left: i32,
  top: i32,
  width: u32,
  height: u32,
  mask: &[u8],
  color: Color,
  bgr: bool,
) {
  if mask.len() < width as usize * height as usize * 4 {
    return;
  }
  let Some((columns, columns_end, rows, rows_end)) = overlap(pixmap, left, top, width, height)
  else {
    return;
  };
  let stride = pixmap.width() as usize;
  let data = pixmap.data_mut();
  for row in rows..rows_end {
    let y = (i64::from(top) + row as i64) as usize;
    let x = (i64::from(left) + columns as i64) as usize;
    let at = (y * stride + x) * 4;
    let target = data[at..at + (columns_end - columns) * 4]
      .as_chunks_mut::<4>()
      .0;
    let m_start = (row * width as usize + columns) * 4;
    let m_end = (row * width as usize + columns_end) * 4;
    let coverage = mask[m_start..m_end].as_chunks::<4>().0;
    for (to, &[mr, mg, mb, _]) in target.iter_mut().zip(coverage) {
      let (cr, cg, cb) = if bgr { (mb, mg, mr) } else { (mr, mg, mb) };
      if to[3] == 255 {
        let ar = mul(color.a, cr);
        let ag = mul(color.a, cg);
        let ab = mul(color.a, cb);
        to[0] = mul(color.r, ar) + mul(to[0], 255 - ar);
        to[1] = mul(color.g, ag) + mul(to[1], 255 - ag);
        to[2] = mul(color.b, ab) + mul(to[2], 255 - ab);
      } else {
        let avg = ((u16::from(cr) + u16::from(cg) + u16::from(cb) + 1) / 3) as u8;
        let alpha = mul(color.a, avg);
        let source = [
          mul(color.r, alpha),
          mul(color.g, alpha),
          mul(color.b, alpha),
          alpha,
        ];
        *to = over_word(u32::from_le_bytes(*to), u32::from_le_bytes(source)).to_le_bytes();
      }
    }
  }
}

/// Whether a color glyph came from vector color layers (COLR), which swash
/// renders premultiplied, rather than an embedded bitmap, which it hands
/// over as stored: straight alpha.
///
/// cosmic-text doesn't re-export swash's `Source`, and swash isn't a
/// dependency of this crate, so the variant is read from its name.
pub(crate) fn is_color_outline(image: &SwashImage) -> bool {
  format!("{:?}", image.source).starts_with("ColorOutline")
}

/// Blends a color glyph's RGBA pixels at `opacity` out of 255. `rgba` says
/// whether they are premultiplied already.
pub(crate) fn blend_rgba(
  pixmap: &mut PixmapMut<'_>,
  left: i32,
  top: i32,
  width: u32,
  height: u32,
  (rgba, premultiplied): (&[u8], bool),
  opacity: u8,
) {
  if rgba.len() < width as usize * height as usize * 4 {
    return;
  }
  let Some((columns, columns_end, rows, rows_end)) = overlap(pixmap, left, top, width, height)
  else {
    return;
  };
  let stride = pixmap.width() as usize;
  let data = pixmap.data_mut();
  for row in rows..rows_end {
    for column in columns..columns_end {
      let index = (row * width as usize + column) * 4;
      let alpha = mul(rgba[index + 3], opacity);
      if alpha == 0 {
        continue;
      }
      // Premultiplied colors only need the opacity; straight ones need
      // their own alpha too.
      let factor = if premultiplied { opacity } else { alpha };
      let source = [
        mul(rgba[index], factor),
        mul(rgba[index + 1], factor),
        mul(rgba[index + 2], factor),
        alpha,
      ];
      let x = (i64::from(left) + column as i64) as usize;
      let y = (i64::from(top) + row as i64) as usize;
      over(data, (y * stride + x) * 4, source);
    }
  }
}
