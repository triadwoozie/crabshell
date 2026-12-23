//! Pixel compositing, transformed/projective layer blending, masks, and
//! analytic Gaussian box blur.

use super::kept::Area;
use super::shapes::Corners;
use super::{LAYER_MARGIN, transition};
use crabshell_ui::{Color, NodeView, Point, Projective};
use tiny_skia::{FilterQuality, Mask, Pixmap, PixmapMut, PixmapPaint, Transform};

/// `a * b / 255`, rounded.
pub(super) fn mul(a: u8, b: u8) -> u8 {
  ((u16::from(a) * u16::from(b) + 127) / 255) as u8
}

/// Blends a premultiplied `source` over the pixel at `index` (in bytes).
pub(super) fn over(data: &mut [u8], index: usize, source: [u8; 4]) {
  let rest = 255 - source[3];
  for (channel, value) in data[index..index + 4].iter_mut().zip(source) {
    *channel = value.saturating_add(mul(*channel, rest));
  }
}

/// The pixels a layer of `node` at `layer_scale` holds so that what
/// `to_target` maps into `shown`, or all of it, comes out whole: its inner
/// bounds there, and a margin where tiny-skia cuts its curves. `None` if
/// none show.
pub(super) fn layer_area(
  node: NodeView<'_>,
  to_target: Transform,
  shown: Option<tiny_skia::Rect>,
  layer_scale: f32,
) -> Option<Area> {
  let inner = node.inner_bounds();
  let drawn = tiny_skia::Rect::from_xywh(
    inner.x * layer_scale,
    inner.y * layer_scale,
    inner.width * layer_scale,
    inner.height * layer_scale,
  )?;
  let drawn = match shown {
    Some(shown) => shown.transform(to_target.invert()?)?.intersect(&drawn)?,
    None => drawn,
  };
  let area = drawn.outset(LAYER_MARGIN, LAYER_MARGIN)?.round_out()?;
  Some(Area {
    x: area.x(),
    y: area.y(),
    width: area.width(),
    height: area.height(),
  })
}

/// Blends a transformed `layer` in at `opacity`, its corner going where
/// `at` says, filtered bilinearly.
/// Blends `src` onto `dst` across `cover` using inverse homography `inv` and
/// bilinear premultiplied sampling with transparent outside-edge filtering.
#[allow(clippy::too_many_arguments)]
pub(super) fn blend_projective(
  dst: &mut PixmapMut<'_>,
  src: &Pixmap,
  (cx, cy, cw, ch): (u32, u32, u32, u32),
  (src_left, src_top): (f32, f32),
  (dst_left, dst_top): (f32, f32),
  scale: f32,
  layer_scale: f32,
  inv: Projective,
  opacity: f32,
) {
  let dst_w = dst.width() as usize;
  let src_w = src.width() as i32;
  let src_h = src.height() as i32;
  let src_data = src.data();
  let dst_data = dst.data_mut();
  let sample = |ix: i32, iy: i32| -> [f32; 4] {
    if ix < 0 || iy < 0 || ix >= src_w || iy >= src_h {
      return [0.0; 4];
    }
    let off = (iy as usize * src_w as usize + ix as usize) * 4;
    [
      f32::from(src_data[off]),
      f32::from(src_data[off + 1]),
      f32::from(src_data[off + 2]),
      f32::from(src_data[off + 3]),
    ]
  };

  for py in cy..cy + ch {
    let ly = (dst_top + py as f32 + 0.5) / scale;
    let row_off = py as usize * dst_w * 4;
    for px in cx..cx + cw {
      let lx = (dst_left + px as f32 + 0.5) / scale;
      let Some(local) = inv.map(Point::new(lx, ly)) else {
        continue;
      };
      let sx = local.x * layer_scale - src_left - 0.5;
      let sy = local.y * layer_scale - src_top - 0.5;
      if sx <= -1.0 || sy <= -1.0 || sx >= src_w as f32 || sy >= src_h as f32 {
        continue;
      }
      let x0 = sx.floor() as i32;
      let y0 = sy.floor() as i32;
      let fx = sx - x0 as f32;
      let fy = sy - y0 as f32;
      let w00 = (1.0 - fx) * (1.0 - fy);
      let w10 = fx * (1.0 - fy);
      let w01 = (1.0 - fx) * fy;
      let w11 = fx * fy;
      let p00 = sample(x0, y0);
      let p10 = sample(x0 + 1, y0);
      let p01 = sample(x0, y0 + 1);
      let p11 = sample(x0 + 1, y0 + 1);
      let sa = (p00[3] * w00 + p10[3] * w10 + p01[3] * w01 + p11[3] * w11) * opacity;
      if sa < 0.5 {
        continue;
      }
      let sr = (p00[0] * w00 + p10[0] * w10 + p01[0] * w01 + p11[0] * w11) * opacity;
      let sg = (p00[1] * w00 + p10[1] * w10 + p01[1] * w01 + p11[1] * w11) * opacity;
      let sb = (p00[2] * w00 + p10[2] * w10 + p01[2] * w01 + p11[2] * w11) * opacity;
      let off = row_off + px as usize * 4;
      let inv_a = (1.0 - sa / 255.0).max(0.0);
      let oa = (sa + f32::from(dst_data[off + 3]) * inv_a)
        .round()
        .clamp(0.0, 255.0) as u8;
      let or = (sr + f32::from(dst_data[off]) * inv_a)
        .round()
        .clamp(0.0, f32::from(oa)) as u8;
      let og = (sg + f32::from(dst_data[off + 1]) * inv_a)
        .round()
        .clamp(0.0, f32::from(oa)) as u8;
      let ob = (sb + f32::from(dst_data[off + 2]) * inv_a)
        .round()
        .clamp(0.0, f32::from(oa)) as u8;
      dst_data[off] = or;
      dst_data[off + 1] = og;
      dst_data[off + 2] = ob;
      dst_data[off + 3] = oa;
    }
  }
}

pub(crate) fn blend_transformed(
  pixmap: &mut PixmapMut<'_>,
  layer: &Pixmap,
  at: Transform,
  opacity: f32,
) {
  if at.is_identity() || at.is_translate() {
    // tiny-skia samples a moved pixmap at the nearest pixel, whatever the
    // quality asked for, which puts it at this whole-pixel offset.
    let offset = ((at.tx - 0.5).ceil(), (at.ty - 0.5).ceil());
    // `as` saturates; a layer that far off misses the pixmap.
    composite(
      pixmap,
      (offset.0 as i32, offset.1 as i32),
      layer,
      opacity,
      None,
    );
    return;
  }
  if at.kx == 0.0 && at.ky == 0.0 && at.sx > 0.0 && at.sy > 0.0 {
    blend_scaled(pixmap, layer, at, opacity);
    return;
  }
  let paint = PixmapPaint {
    opacity,
    quality: FilterQuality::Bilinear,
    ..PixmapPaint::default()
  };
  pixmap.draw_pixmap(0, 0, layer.as_ref(), &paint, at, None);
}

/// [`blend_transformed`] for a transform that only scales and moves:
/// tiny-skia's pipeline gives the same within a level, twice as slow,
/// which a layer the size of a window notices. Each pixel whose middle
/// lands on the layer mixes the four layer pixels around where it lands,
/// the edge ones past it. Each layer row is mixed across once, for the
/// two pixmap rows that need it, then mixed down and blended in.
pub(super) fn blend_scaled(
  pixmap: &mut PixmapMut<'_>,
  layer: &Pixmap,
  at: Transform,
  opacity: f32,
) {
  // Along one axis: the first pixel, then for each the two layer pixels it
  // mixes and how far it is from the first to the second.
  let taps = |scale: f32, offset: f32, length: u32, limit: u32| {
    let start = (offset - 0.5).ceil().max(0.0);
    let end = (offset + length as f32 * scale - 0.5)
      .ceil()
      .min(limit as f32);
    let last = length as usize - 1;
    // `as` saturates, so a far-off layer gives an empty range.
    let taps: Vec<(usize, usize, f32)> = (start as u32..end.max(start) as u32)
      .map(|pixel| {
        let x = (pixel as f32 + 0.5 - offset) / scale - 0.5;
        let floor = x.floor();
        let index = |at: f32| (at.max(0.0) as usize).min(last);
        (index(floor), index(floor + 1.0), x - floor)
      })
      .collect();
    (start as usize, taps)
  };
  let (x0, columns) = taps(at.sx, at.tx, layer.width(), pixmap.width());
  let (y0, rows) = taps(at.sy, at.ty, layer.height(), pixmap.height());
  if columns.is_empty() || rows.is_empty() {
    return;
  }
  let opacity = opacity.clamp(0.0, 1.0);
  let stride = pixmap.width() as usize;
  let width = layer.width() as usize;
  let source = layer.data().as_chunks::<4>().0;
  let data = pixmap.data_mut().as_chunks_mut::<4>().0;
  // Layer row `index` mixed across at the columns, in levels.
  let across = |index: usize, mixed: &mut Vec<[f32; 4]>| {
    let row = &source[index * width..(index + 1) * width];
    mixed.clear();
    mixed.extend(columns.iter().map(|&(left, right, t)| {
      let (a, b) = (row[left], row[right]);
      std::array::from_fn(|channel| {
        let (a, b) = (f32::from(a[channel]), f32::from(b[channel]));
        a + (b - a) * t
      })
    }));
  };
  let (mut upper, mut lower, mut faded) = (Vec::new(), Vec::new(), Vec::new());
  let (mut upper_row, mut lower_row) = (usize::MAX, usize::MAX);
  for (y, &(top, bottom, down)) in rows.iter().enumerate() {
    if upper_row != top {
      if lower_row == top {
        std::mem::swap(&mut upper, &mut lower);
        std::mem::swap(&mut upper_row, &mut lower_row);
      } else {
        across(top, &mut upper);
        upper_row = top;
      }
    }
    if lower_row != bottom {
      across(bottom, &mut lower);
      lower_row = bottom;
    }
    let (near, far) = ((1.0 - down) * opacity, down * opacity);
    // Mixed down and faded, rounded to levels channel by channel, then
    // blended over what is there a pixel at a time, both of which
    // vectorize.
    faded.clear();
    let lanes = upper.as_flattened().iter().zip(lower.as_flattened());
    faded.extend(lanes.map(|(&a, &b)| floor_byte((a * near + b * far + 0.5).min(255.0))));
    let start = (y0 + y) * stride + x0;
    let target = &mut data[start..start + columns.len()];
    for (to, from) in target.iter_mut().zip(faded.as_chunks::<4>().0) {
      *to = over_word(u32::from_le_bytes(*to), u32::from_le_bytes(*from)).to_le_bytes();
    }
  }
}

/// `value as u8` for a value from 0 to under 256, in steps that vectorize,
/// which a cast doesn't: adding 2^23 leaves the value rounded to a whole
/// number in the low bits of the sum, one too many where it rounded up.
/// Only that range: 256 and up wrap, and a negative value or NaN is junk.
pub(crate) fn floor_byte(value: f32) -> u8 {
  debug_assert!(
    (0.0..256.0).contains(&value),
    "floor_byte takes 0 to under 256, not {value}"
  );
  const WHOLE: f32 = 8_388_608.0;
  let shifted = value + WHOLE;
  let up = u32::from(shifted - WHOLE > value);
  (shifted.to_bits().wrapping_sub(up) & 0xff) as u8
}

/// The premultiplied pixel `from` over `to`, as little-endian words of
/// RGBA bytes: each channel of `from` plus `to`'s times 255 less `from`'s
/// alpha over 255, rounded, saturated, as [`over`] gives, two channels a
/// multiply.
pub(crate) fn over_word(to: u32, from: u32) -> u32 {
  let rest = 255 - (from >> 24);
  // Two channels times `rest`, each rounded over 255 in its 16 bits: a
  // product plus 128, at most 65153, plus its high byte, shifted down.
  let times_rest = |pair: u32| {
    let product = (pair & 0x00ff_00ff) * rest + 0x0080_0080;
    ((product + ((product >> 8) & 0x00ff_00ff)) >> 8) & 0x00ff_00ff
  };
  // A sum past 255 sets its ninth bit, which turns it into 255.
  let saturated = |a: u32, b: u32| {
    let sum = a + b;
    let over = sum & 0x0100_0100;
    (sum | (over - (over >> 8))) & 0x00ff_00ff
  };
  let even = saturated(from & 0x00ff_00ff, times_rest(to));
  let odd = saturated((from >> 8) & 0x00ff_00ff, times_rest(to >> 8));
  even | odd << 8
}

/// Blends the premultiplied `layer` over the pixmap with its corner at
/// `left`, `top`, at `opacity` and through `mask`, which is the pixmap's
/// size. tiny-skia's `draw_pixmap` gives the same within a level at a
/// whole-pixel offset, through a float pipeline several times slower,
/// which a layer the size of the screen notices.
pub(crate) fn composite(
  pixmap: &mut PixmapMut<'_>,
  at: (i32, i32),
  layer: &Pixmap,
  opacity: f32,
  mask: Option<&Mask>,
) {
  let whole = [0, 0, pixmap.width(), pixmap.height()];
  composite_within(pixmap, at, layer, opacity, mask, whole);
}

/// [`composite`] of only what lands within `area` of the pixmap: its
/// left, top, right and bottom pixel edges.
pub(crate) fn composite_within(
  pixmap: &mut PixmapMut<'_>,
  (left, top): (i32, i32),
  layer: &Pixmap,
  opacity: f32,
  mask: Option<&Mask>,
  [area_left, area_top, area_right, area_bottom]: [u32; 4],
) {
  if opacity >= 1.0 && mask.is_none() {
    let area = [area_left, area_top, area_right, area_bottom];
    transition::blit_within(pixmap, (left, top), layer, area);
    return;
  }
  let width = layer.width() as usize;
  let Some((x0, x1, y0, y1)) = overlap(pixmap, left, top, layer.width(), layer.height()) else {
    return;
  };
  // The layer's pixels that land in the area.
  let from = |edge: u32, at: i32| (i64::from(edge) - i64::from(at)).max(0) as usize;
  let (x0, x1) = (
    x0.max(from(area_left, left)),
    x1.min(from(area_right, left)),
  );
  let (y0, y1) = (y0.max(from(area_top, top)), y1.min(from(area_bottom, top)));
  if x0 >= x1 || y0 >= y1 {
    return;
  }
  // In 65536ths, so an opacity near 0 or 1 isn't rounded a level off.
  let scale = (opacity.clamp(0.0, 1.0) * 65536.0).round() as u32;
  let stride = pixmap.width() as usize;
  let mask = mask.map(Mask::data);
  let data = pixmap.data_mut();
  let source = layer.data();
  // Without branches, so the loops vectorize; a clear pixel or one the
  // mask leaves out blends as nothing.
  let fade = |pixel: [u8; 4], coverage: u8| {
    pixel.map(|channel| mul(((u32::from(channel) * scale + 32768) >> 16) as u8, coverage))
  };
  let blend = |to: &mut [u8; 4], from: [u8; 4]| {
    *to = over_word(u32::from_le_bytes(*to), u32::from_le_bytes(from)).to_le_bytes();
  };
  for y in y0..y1 {
    // `overlap` keeps these inside the pixmap.
    let start =
      (i64::from(top) + y as i64) as usize * stride + (i64::from(left) + x0 as i64) as usize;
    let end = start + (x1 - x0);
    let row = source[(y * width + x0) * 4..(y * width + x1) * 4]
      .as_chunks::<4>()
      .0;
    // A clear row blends as nothing; ORed whole, which vectorizes.
    if row
      .iter()
      .fold(0, |all, pixel| all | u32::from_le_bytes(*pixel))
      == 0
    {
      continue;
    }
    let target = data[start * 4..end * 4].as_chunks_mut::<4>().0;
    match mask {
      Some(mask) => {
        for ((to, from), &coverage) in target.iter_mut().zip(row).zip(&mask[start..end]) {
          blend(to, fade(*from, coverage));
        }
      }
      None => {
        for (to, from) in target.iter_mut().zip(row) {
          blend(to, fade(*from, 255));
        }
      }
    }
  }
}

/// The part of a `width` by `height` image placed at `left`, `top` that
/// lies inside the pixmap: the first and last column and row, as image
/// coordinates.
pub(super) fn overlap(
  pixmap: &PixmapMut<'_>,
  left: i32,
  top: i32,
  width: u32,
  height: u32,
) -> Option<(usize, usize, usize, usize)> {
  let column_start = (-i64::from(left)).max(0);
  let row_start = (-i64::from(top)).max(0);
  let column_end = i64::from(width).min(i64::from(pixmap.width()) - i64::from(left));
  let row_end = i64::from(height).min(i64::from(pixmap.height()) - i64::from(top));
  (column_start < column_end && row_start < row_end).then_some((
    column_start as usize,
    column_end as usize,
    row_start as usize,
    row_end as usize,
  ))
}

/// Blends a glyph's coverage mask in `color`.
pub(super) fn blend_mask(
  pixmap: &mut PixmapMut<'_>,
  left: i32,
  top: i32,
  width: u32,
  height: u32,
  mask: &[u8],
  color: Color,
) {
  if mask.len() < width as usize * height as usize {
    return;
  }
  let Some((columns, columns_end, rows, rows_end)) = overlap(pixmap, left, top, width, height)
  else {
    return;
  };
  let stride = pixmap.width() as usize;
  let data = pixmap.data_mut();
  // Without branches, so the loop vectorizes; a coverage of 0 blends as
  // nothing.
  for row in rows..rows_end {
    let y = (i64::from(top) + row as i64) as usize;
    let x = (i64::from(left) + columns as i64) as usize;
    let at = (y * stride + x) * 4;
    let target = data[at..at + (columns_end - columns) * 4]
      .as_chunks_mut::<4>()
      .0;
    let coverage = &mask[row * width as usize + columns..row * width as usize + columns_end];
    for (to, &coverage) in target.iter_mut().zip(coverage) {
      let alpha = mul(color.a, coverage);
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

/// How many rows a point near a corner sums.
const SAMPLES: usize = 8;

/// A rectangle with rounded corners blurred by a Gaussian: how much of it
/// covers each point. Away from the corners it is a plain rectangle,
/// whose blur is the product of each axis's, from the error function.
/// Near a corner, each row's span is blurred across and the rows are
/// summed over eight samples of the Gaussian down. Each corner has its
/// own radius; the largest says where the corners' rows begin.
pub(crate) struct BlurredBox {
  middle: (f32, f32),
  half: (f32, f32),
  corners: Corners,
  largest: f32,
  sigma: f32,
  /// What the samples sum to where the shape covers them all, a little
  /// under 1, so a point the shape covers whole is covered whole.
  whole: f32,
}

impl BlurredBox {
  pub(crate) fn new(shape: tiny_skia::Rect, corners: Corners, sigma: f32) -> BlurredBox {
    let step = 6.0 * sigma / SAMPLES as f32;
    let whole = (0..SAMPLES)
      .map(|sample| gaussian(step * (sample as f32 + 0.5) - 3.0 * sigma, sigma) * step)
      .sum();
    BlurredBox {
      whole,
      middle: (
        (shape.left() + shape.right()) / 2.0,
        (shape.top() + shape.bottom()) / 2.0,
      ),
      half: (shape.width() / 2.0, shape.height() / 2.0),
      corners,
      largest: corners.into_iter().fold(0.0, f32::max),
      sigma,
    }
  }

  /// Pushes the coverage at each of `xs` on the row at `y`, out of 255,
  /// onto `mask`.
  pub(crate) fn row(&self, y: f32, xs: impl Iterator<Item = f32>, mask: &mut Vec<u8>) {
    let y = y - self.middle.1;
    let (half_width, half_height) = self.half;
    let reach = 3.0 * self.sigma;
    let down = self.along(y, half_height);
    let clear_of_corners = y.abs() <= half_height - self.largest - reach;
    let rows = if clear_of_corners {
      [(0.0, 0.0, 0.0); SAMPLES]
    } else {
      self.rows_near(y)
    };
    for x in xs {
      let x = x - self.middle.0;
      let coverage = if clear_of_corners || x.abs() <= half_width - self.largest - reach {
        self.along(x, half_width) * down
      } else {
        let sum: f32 = rows
          .iter()
          .map(|&(left, right, weight)| self.between(x, left, right) * weight)
          .sum();
        (sum / self.whole).clamp(0.0, 1.0)
      };
      mask.push((coverage * 255.0).round() as u8);
    }
  }

  /// The blur of the span from `-half` to `half` at `p`.
  fn along(&self, p: f32, half: f32) -> f32 {
    self.between(p, half, half)
  }

  /// The blur of the span from `-left` to `right` at `p`. One the blur
  /// stays inside of is covered whole.
  fn between(&self, p: f32, left: f32, right: f32) -> f32 {
    let reach = 3.0 * self.sigma;
    if -(left - reach) <= p && p <= right - reach {
      return 1.0;
    }
    let scale = std::f32::consts::FRAC_1_SQRT_2 / self.sigma;
    0.5 * (erf((p + left) * scale) - erf((p - right) * scale))
  }

  /// The rows of the shape a point at height `y` near a corner sums: for
  /// each sample within the shape and the Gaussian's reach, how far the
  /// row reaches left and right of the middle, and its weight.
  fn rows_near(&self, y: f32) -> [(f32, f32, f32); SAMPLES] {
    let (half_width, half_height) = self.half;
    let reach = 3.0 * self.sigma;
    let start = (y - half_height).clamp(-reach, reach);
    let end = (y + half_height).clamp(-reach, reach);
    let step = (end - start) / SAMPLES as f32;
    std::array::from_fn(|sample| {
      let offset = start + step * (sample as f32 + 0.5);
      // How far into a corner's rows this one is, and how much it
      // narrows there.
      let row = y - offset;
      let [top_left, top_right, bottom_right, bottom_left] = self.corners;
      let (left, right) = if row < 0.0 {
        (top_left, top_right)
      } else {
        (bottom_left, bottom_right)
      };
      let span = |radius: f32| {
        let into_corner = (row.abs() - (half_height - radius)).max(0.0);
        half_width - radius
          + (radius * radius - into_corner * into_corner)
            .max(0.0)
            .sqrt()
      };
      (span(left), span(right), gaussian(offset, self.sigma) * step)
    })
  }
}

/// The normal distribution's density at `x`, for a deviation of `sigma`.
fn gaussian(x: f32, sigma: f32) -> f32 {
  let root_two_pi = (2.0 * std::f32::consts::PI).sqrt();
  (-(x * x) / (2.0 * sigma * sigma)).exp() / (root_two_pi * sigma)
}

/// The error function, within 5e-4, an eighth of a color level, by
/// Abramowitz and Stegun's 7.1.27, which needs no exponential.
fn erf(x: f32) -> f32 {
  let a = x.abs();
  let d = 1.0 + a * (0.278_393 + a * (0.230_389 + a * (0.000_972 + a * 0.078_108)));
  let d = d * d;
  (1.0 - 1.0 / (d * d)).copysign(x)
}
