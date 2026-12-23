//! [`Image`] and the filters it is drawn through.

use std::path::PathBuf;

use crabshell_reactive::Signal;

use super::{Common, Element, ElementKind, IconSource, Widget, style_method};
#[cfg(doc)]
use super::{Icon, IconPixels};
use crate::image::ImageTransition;
use crate::prop::{IntoProp, Prop};
use crate::style::Color;

pub(crate) struct ImageProps {
  pub(crate) source: Prop<IconSource>,
  pub(crate) width: Option<Prop<u32>>,
  pub(crate) height: Option<Prop<u32>>,
  pub(crate) fit: Option<Prop<Fit>>,
  pub(crate) filters: Option<Prop<ImageFilters>>,
  pub(crate) tint: Option<Prop<Option<Color>>>,
  pub(crate) brightness: Option<Prop<f32>>,
  pub(crate) contrast: Option<Prop<f32>>,
  pub(crate) saturation: Option<Prop<f32>>,
  pub(crate) blur: Option<Prop<f32>>,
  pub(crate) pixelate: Option<Prop<f32>>,
  pub(crate) halftone: Option<Prop<f32>>,
  pub(crate) min_dot: Option<Prop<f32>>,
  pub(crate) dither: Option<Prop<u32>>,
  pub(crate) dither_mode: Option<Prop<Dither>>,
  pub(crate) decode_size: Option<Prop<Option<(u32, u32)>>>,
  pub(crate) wash: Option<Prop<Option<Color>>>,
  pub(crate) thumbnail: Option<Prop<Option<(u32, u32)>>>,
  pub(crate) preload: Option<Prop<bool>>,
  pub(crate) playing: Option<Prop<bool>>,
  pub(crate) transition: Option<Prop<ImageTransition>>,
  pub(crate) status: Option<Signal<crate::ImageStatus>>,
}

/// The filters an [`Image`] is drawn through, for the renderer. Each
/// number is finite and at least 0, and the default changes nothing.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct ImageFilters {
  /// The color every pixel is painted in, keeping its alpha.
  pub tint: Option<Color>,
  /// Scales each color channel, as CSS's `brightness()`.
  pub brightness: f32,
  /// Moves each channel from or toward the middle gray, as CSS's
  /// `contrast()`.
  pub contrast: f32,
  /// Moves each color from or toward its gray, as CSS's `saturate()`.
  pub saturation: f32,
  /// A Gaussian blur's standard deviation in logical pixels, as CSS's
  /// `blur()`.
  pub blur: f32,
  /// The side of the blocks [`Image::pixelate`] fills with each block's
  /// middle pixel, in logical pixels; 0 is off.
  pub pixelate: f32,
  /// How far apart [`Image::halftone`]'s dots are, in logical pixels; 0
  /// is off.
  pub halftone: f32,
  /// The least diameter of a halftone dot whose cell the picture shows
  /// in, from [`Image::min_dot`], in logical pixels; 0 is none.
  pub min_dot: f32,
  /// The levels per channel [`Image::dither`] leaves, 2 to 255; 0 is
  /// off.
  pub dither: u32,
  /// How [`Image::dither`] spreads the rounding, from
  /// [`Image::dither_mode`].
  pub dither_mode: Dither,
  /// The most logical pixels across and down the picture is made at
  /// before the other filters run, from [`Image::decode_size`]; a side of
  /// 0 doesn't limit that side.
  pub decode_size: Option<(u32, u32)>,
  /// The color [`Image::wash`] lays over the picture at its alpha.
  pub wash: Option<Color>,
  /// The box, in logical pixels, whose freedesktop thumbnail
  /// [`Image::thumbnail`] reads the picture from.
  pub thumbnail: Option<(u32, u32)>,
}

/// `value` if it is finite and above 0, 0 if it is finite and not, and
/// `unset` otherwise. Never -0, so equal filters hash alike.
pub(crate) const fn filter_value(value: f32, unset: f32) -> f32 {
  if !value.is_finite() {
    unset
  } else if value > 0.0 {
    value
  } else {
    0.0
  }
}

/// One level, or 256 and up, leaves nothing to dither.
pub(crate) const fn dither_levels(value: u32) -> u32 {
  if value >= 2 && value <= 255 { value } else { 0 }
}

impl ImageFilters {
  /// No filters: draws the picture as it is.
  pub const fn new() -> ImageFilters {
    ImageFilters {
      tint: None,
      brightness: 1.0,
      contrast: 1.0,
      saturation: 1.0,
      blur: 0.0,
      pixelate: 0.0,
      halftone: 0.0,
      min_dot: 0.0,
      dither: 0,
      dither_mode: Dither::Ordered,
      decode_size: None,
      wash: None,
      thumbnail: None,
    }
  }

  /// Paints every pixel in `tint`, keeping its alpha, as [`Image::tint`] does.
  pub const fn tint(self, tint: Color) -> ImageFilters {
    ImageFilters {
      tint: Some(tint),
      ..self
    }
  }

  /// Scales the colors, as [`Image::brightness`] does: 1 leaves them, 0 is
  /// black and 2 twice as bright.
  pub const fn brightness(self, brightness: f32) -> ImageFilters {
    ImageFilters {
      brightness: filter_value(brightness, 1.0),
      ..self
    }
  }

  /// Sets the contrast, as [`Image::contrast`] does: 1 leaves the colors, 0
  /// is middle gray and more than 1 is stronger.
  pub const fn contrast(self, contrast: f32) -> ImageFilters {
    ImageFilters {
      contrast: filter_value(contrast, 1.0),
      ..self
    }
  }

  /// Sets the saturation, as [`Image::saturation`] does: 1 leaves the
  /// colors, 0 is gray and more than 1 is more vivid.
  pub const fn saturation(self, saturation: f32) -> ImageFilters {
    ImageFilters {
      saturation: filter_value(saturation, 1.0),
      ..self
    }
  }

  /// Lays `color` over the picture at its alpha, as [`Image::wash`] does.
  pub const fn wash(self, color: Color) -> ImageFilters {
    ImageFilters {
      wash: Some(color),
      ..self
    }
  }

  /// Blurs the picture by a Gaussian of standard deviation `blur` logical
  /// pixels, as [`Image::blur`] does.
  pub const fn blur(self, blur: f32) -> ImageFilters {
    ImageFilters {
      blur: filter_value(blur, 0.0),
      ..self
    }
  }

  /// Fills square blocks `size` logical pixels a side with each block's
  /// middle pixel, as [`Image::pixelate`] does.
  pub const fn pixelate(self, size: f32) -> ImageFilters {
    ImageFilters {
      pixelate: filter_value(size, 0.0),
      ..self
    }
  }

  /// Redraws the picture as round dots `cell` logical pixels apart, as
  /// [`Image::halftone`] does.
  pub const fn halftone(self, cell: f32) -> ImageFilters {
    ImageFilters {
      halftone: filter_value(cell, 0.0),
      ..self
    }
  }

  /// Gives every halftone dot where the picture shows at least `diameter`
  /// logical pixels across, as [`Image::min_dot`] does.
  pub const fn min_dot(self, diameter: f32) -> ImageFilters {
    ImageFilters {
      min_dot: filter_value(diameter, 0.0),
      ..self
    }
  }

  /// Reduces each channel to `levels` evenly spaced values with dithering,
  /// 2 to 255, as [`Image::dither`] does.
  pub const fn dither(self, levels: u32) -> ImageFilters {
    ImageFilters {
      dither: dither_levels(levels),
      ..self
    }
  }

  /// Picks how [`dither`](ImageFilters::dither) spreads rounding, as
  /// [`Image::dither_mode`] does.
  pub const fn dither_mode(self, mode: Dither) -> ImageFilters {
    ImageFilters {
      dither_mode: mode,
      ..self
    }
  }

  /// Makes the picture at most `size` logical pixels before filters run, as
  /// [`Image::decode_size`] does.
  pub const fn decode_size(self, size: (u32, u32)) -> ImageFilters {
    ImageFilters {
      decode_size: Some(size),
      ..self
    }
  }

  /// Reads the picture from its freedesktop thumbnail for a box of `size`
  /// logical pixels, as [`Image::thumbnail`] does.
  pub const fn thumbnail(self, size: (u32, u32)) -> ImageFilters {
    ImageFilters {
      thumbnail: Some(size),
      ..self
    }
  }

  /// Keeps every number finite and at least 0 (never -0) and `dither` in
  /// 2..=255 or 0, so a struct literal obeys the same bounds as the builders.
  pub(crate) const fn sanitized(self) -> ImageFilters {
    ImageFilters {
      brightness: filter_value(self.brightness, 1.0),
      contrast: filter_value(self.contrast, 1.0),
      saturation: filter_value(self.saturation, 1.0),
      blur: filter_value(self.blur, 0.0),
      pixelate: filter_value(self.pixelate, 0.0),
      halftone: filter_value(self.halftone, 0.0),
      min_dot: filter_value(self.min_dot, 0.0),
      dither: dither_levels(self.dither),
      ..self
    }
  }

  /// This value with every field named in `mask` kept from `current`.
  pub(crate) const fn keeping(self, current: ImageFilters, mask: u16) -> ImageFilters {
    if mask == 0 {
      return self;
    }
    ImageFilters {
      tint: if mask & (1 << 0) != 0 {
        current.tint
      } else {
        self.tint
      },
      brightness: if mask & (1 << 1) != 0 {
        current.brightness
      } else {
        self.brightness
      },
      contrast: if mask & (1 << 2) != 0 {
        current.contrast
      } else {
        self.contrast
      },
      saturation: if mask & (1 << 3) != 0 {
        current.saturation
      } else {
        self.saturation
      },
      blur: if mask & (1 << 4) != 0 {
        current.blur
      } else {
        self.blur
      },
      pixelate: if mask & (1 << 5) != 0 {
        current.pixelate
      } else {
        self.pixelate
      },
      halftone: if mask & (1 << 6) != 0 {
        current.halftone
      } else {
        self.halftone
      },
      min_dot: if mask & (1 << 7) != 0 {
        current.min_dot
      } else {
        self.min_dot
      },
      dither: if mask & (1 << 8) != 0 {
        current.dither
      } else {
        self.dither
      },
      dither_mode: if mask & (1 << 9) != 0 {
        current.dither_mode
      } else {
        self.dither_mode
      },
      decode_size: if mask & (1 << 10) != 0 {
        current.decode_size
      } else {
        self.decode_size
      },
      wash: if mask & (1 << 11) != 0 {
        current.wash
      } else {
        self.wash
      },
      thumbnail: if mask & (1 << 12) != 0 {
        current.thumbnail
      } else {
        self.thumbnail
      },
    }
  }
}

impl Default for ImageFilters {
  fn default() -> ImageFilters {
    ImageFilters::new()
  }
}

/// How [`Image::dither`] spreads each pixel's rounding to its levels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Dither {
  /// An 8x8 Bayer pattern tied to each pixel's place, so it stays put
  /// while the picture changes, as an animation or a binding's wash.
  #[default]
  Ordered,
  /// Floyd–Steinberg error diffusion, Qt's default: each rounding is
  /// carried to the next pixels, so no pattern repeats, but any change
  /// moves the whole grain after it.
  Diffuse,
}

/// How an [`Image`] fills its box when their shapes differ, as CSS's
/// `object-fit`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Fit {
  /// Stretched to the box. The default.
  #[default]
  Fill,
  /// As large as fits whole, centered, keeping its shape.
  Contain,
  /// Covering the whole box, centered, keeping its shape; what sticks out
  /// is cut off.
  Cover,
}

/// A picture from a PNG, JPEG, GIF, WebP or SVG file, drawn at a fixed
/// size.
///
/// [`width`](Image::width) and [`height`](Image::height) set the
/// picture's size, [`DEFAULT_SIZE`](Image::DEFAULT_SIZE) by default; style
/// sizing doesn't. A style that stretches or sizes the image grows only its
/// layout box, and the picture stays `width` by `height`, centered in it.
/// So a full-screen wallpaper takes its output's size from `OutputInfo`,
/// as in `.width(move || size.get().0).height(move || size.get().1)`.
///
/// A PNG, JPEG or WebP larger than its box is halved as it decodes, down
/// to about the size drawn, so an 8K wallpaper (7680×4320) shows. A file
/// over 32 MiB or 16384 pixels a side is refused and logged once, and the
/// image keeps what it had. A JPEG or WebP is decoded whole before it is
/// halved, so one taking over 96 MiB decoded, at 3 bytes a pixel (4 for a
/// WebP with alpha), is refused too, as is a GIF over 8192 pixels a side
/// or 24 million pixels, and a picture that would still be past those
/// after halving, such as a very wide one squashed by [`Fit::Fill`].
///
/// A GIF of more than one frame plays while it is drawn, at its own
/// delays, looping as the file says, and repaints its box on each frame.
/// Its frames are kept at the size drawn, in buffer pixels, at most 8 Mi
/// pixels together, so a full-screen GIF on a 1080p output of more than
/// four frames shows its first frame only, and at scale 2 every one does.
/// The filters run once on the picture
/// at the size drawn, and the result is cached, so a filtered image costs
/// what a plain one does to draw.
///
/// An image the renderer skips, at opacity 0, under an ancestor at
/// opacity 0, or cut out by its mask region, still loads its picture at
/// the size it would be drawn at whenever its area is repainted, with or
/// without a [`status`](Image::status), and the cache keeps it as it
/// keeps a drawn one, so revealing or moving it draws it on its first
/// frame. That is the way to keep pictures warm. A GIF doesn't play
/// there. A hidden image, with `visible` false, loads nothing unless it
/// has a status.
pub struct Image {
  image: ImageProps,
  common: Common,
}

impl Image {
  /// The default width and height in logical pixels.
  pub const DEFAULT_SIZE: u32 = 64;

  /// An image of the file at `source`: a path (`&str`, `String`, `&Path`
  /// or `PathBuf`) or a closure that returns one.
  pub fn new(source: impl IntoProp<PathBuf>) -> Image {
    Image {
      image: ImageProps {
        source: source.into_prop().map(IconSource::File),
        width: None,
        height: None,
        fit: None,
        filters: None,
        tint: None,
        brightness: None,
        contrast: None,
        saturation: None,
        blur: None,
        pixelate: None,
        halftone: None,
        min_dot: None,
        dither: None,
        dither_mode: None,
        decode_size: None,
        wash: None,
        thumbnail: None,
        preload: None,
        playing: None,
        transition: None,
        status: None,
      },
      common: Common::default(),
    }
  }

  /// An image of an [`IconSource`], or a closure that returns an
  /// `Option` of one, such as crabshell-services' `Notification::image`:
  /// raw pixels, a file as [`new`](Image::new) reads it, or an icon name
  /// looked up in the icon theme at the box's larger side and the
  /// window's scale rounded up, then read as that file. `None` shows
  /// nothing and is [`ImageStatus::Empty`], as an empty path is. `fit`,
  /// the filters, `transition` and `status` work as for a file.
  ///
  /// Pixels keep an [`Icon`]'s limits: at most 512 a side and exactly
  /// `width * height * 4` bytes, or the image is [`ImageStatus::Failed`]
  /// and the bad buffer is logged once. They are scaled on the loop's
  /// thread, once for each size, fit and filters, and cached by their
  /// shared allocation, so images showing the same [`IconPixels`] share
  /// one picture. A new source with the same bytes keeps the one shown. A
  /// name that no theme has, or whose file is refused, fails as a missing
  /// file does; read [`status`](Image::status) to show something else.
  ///
  /// [`ImageStatus::Empty`]: crate::ImageStatus::Empty
  /// [`ImageStatus::Failed`]: crate::ImageStatus::Failed
  pub fn from_source(source: impl IntoProp<Option<IconSource>>) -> Image {
    let mut image = Image::new(PathBuf::new());
    image.image.source = source
      .into_prop()
      .map(|source| source.unwrap_or_else(crate::image::empty_source));
    image
  }

  /// Sets the width in logical pixels.
  pub fn width(mut self, width: impl IntoProp<u32>) -> Image {
    self.image.width = Some(width.into_prop());
    self
  }

  /// Sets the height in logical pixels.
  pub fn height(mut self, height: impl IntoProp<u32>) -> Image {
    self.image.height = Some(height.into_prop());
    self
  }

  /// Sets how the picture fills the image's box when their shapes differ.
  pub fn fit(mut self, fit: impl IntoProp<Fit>) -> Image {
    self.image.fit = Some(fit.into_prop());
    self
  }

  /// Sets every filter at once from an [`ImageFilters`] value or closure.
  /// Replaces any individual filter calls made before it; calls made after
  /// it override their own field.
  pub fn filters(mut self, filters: impl IntoProp<ImageFilters>) -> Image {
    self.image.filters = Some(filters.into_prop());
    self.image.tint = None;
    self.image.brightness = None;
    self.image.contrast = None;
    self.image.saturation = None;
    self.image.blur = None;
    self.image.pixelate = None;
    self.image.halftone = None;
    self.image.min_dot = None;
    self.image.dither = None;
    self.image.dither_mode = None;
    self.image.decode_size = None;
    self.image.wash = None;
    self.image.thumbnail = None;
    self
  }

  /// Paints the picture's pixels in `tint`, keeping their alpha, as
  /// [`Icon::tint`] does. `None`, the default, draws it as it is.
  pub fn tint(mut self, tint: impl IntoProp<Option<Color>>) -> Image {
    self.image.tint = Some(tint.into_prop());
    self
  }

  /// Scales the colors, as CSS's `brightness()`: 1, the default, leaves
  /// them, 0 is black and 2 twice as bright. A number that isn't finite
  /// counts as 1, and one below 0 as 0.
  pub fn brightness(mut self, brightness: impl IntoProp<f32>) -> Image {
    self.image.brightness = Some(brightness.into_prop());
    self
  }

  /// Sets the contrast, as CSS's `contrast()`: 1, the default, leaves the
  /// colors, 0 is middle gray and more than 1 is stronger. A number that
  /// isn't finite counts as 1, and one below 0 as 0.
  pub fn contrast(mut self, contrast: impl IntoProp<f32>) -> Image {
    self.image.contrast = Some(contrast.into_prop());
    self
  }

  /// Sets the saturation, as CSS's `saturate()`: 1, the default, leaves
  /// the colors, 0 is gray and more than 1 is more vivid. A number that
  /// isn't finite counts as 1, and one below 0 as 0.
  pub fn saturation(mut self, saturation: impl IntoProp<f32>) -> Image {
    self.image.saturation = Some(saturation.into_prop());
    self
  }

  /// Blurs the picture, as CSS's `blur()`: the Gaussian's standard
  /// deviation in logical pixels, 0 by default. Pixels past the picture's
  /// edge count as its edge pixels, so a blurred picture keeps its edges
  /// opaque. A number that isn't finite or is below 0 counts as 0. The
  /// blur is for still pictures, such as album art and wallpapers: a
  /// blurred GIF shows its first frame, still.
  pub fn blur(mut self, blur: impl IntoProp<f32>) -> Image {
    self.image.blur = Some(blur.into_prop());
    self
  }

  /// Fills square blocks `size` logical pixels a side with each block's
  /// middle pixel, nearest-neighbor rather than an average, for a
  /// pixel-art look; 0, the default, is off. The
  /// blocks are whole buffer pixels, the size times the scale rounded half
  /// away from zero, laid from the picture's corner. A number that isn't
  /// finite or is at most 0 counts as off.
  pub fn pixelate(mut self, size: impl IntoProp<f32>) -> Image {
    self.image.pixelate = Some(size.into_prop());
    self
  }

  /// Redraws the picture as a grid of round dots `cell` logical pixels
  /// apart, as print or the Nothing look does; 0, the default, is off.
  /// Each dot has its cell's average color, and its area follows the
  /// cell's luminance, so white fills the cell and black leaves it
  /// clear. Between the dots the picture is clear, so what is behind the
  /// image shows; a [`tint`](Image::tint) or `saturation(0.0)` gives
  /// dots of one color. The cell is whole buffer pixels, as
  /// [`pixelate`](Image::pixelate)'s blocks are. A number that isn't
  /// finite or is at most 0 counts as off.
  pub fn halftone(mut self, cell: impl IntoProp<f32>) -> Image {
    self.image.halftone = Some(cell.into_prop());
    self
  }

  /// Gives every [`halftone`](Image::halftone) dot whose cell the
  /// picture shows in at least `diameter` logical pixels, so dark parts
  /// and thin strokes keep a dot instead of dropping out; 0, the default,
  /// is none. A dot is still cut to its cell. A number that isn't finite
  /// or is at most 0 counts as none.
  pub fn min_dot(mut self, diameter: impl IntoProp<f32>) -> Image {
    self.image.min_dot = Some(diameter.into_prop());
    self
  }

  /// Reduces each color channel to `levels` evenly spaced values with
  /// dithering, for a retro look; 0, the default, is off, and so are 1
  /// and anything past 255. It works in logical pixels, or in blocks
  /// under [`pixelate`](Image::pixelate), so it keeps its look at any
  /// scale. [`dither_mode`](Image::dither_mode) picks how.
  pub fn dither(mut self, levels: impl IntoProp<u32>) -> Image {
    self.image.dither = Some(levels.into_prop());
    self
  }

  /// How [`dither`](Image::dither) spreads the rounding:
  /// [`Dither::Ordered`], the default, lays an 8x8 pattern that holds
  /// still while the picture changes; [`Dither::Diffuse`] carries each
  /// rounding to the next pixels, which keeps dark art from turning into
  /// a regular grid at few levels.
  pub fn dither_mode(mut self, mode: impl IntoProp<Dither>) -> Image {
    self.image.dither_mode = Some(mode.into_prop());
    self
  }

  /// Makes the picture at most `width` by `height` pixels, then runs the
  /// filters and scales the result up to the box, as Qt's `sourceSize`.
  /// A wallpaper blurred behind a lock screen can be made at half the
  /// screen's size, which blurs four times faster and looks the same.
  /// The size is in logical pixels, as the box's, so at scale 2
  /// `decode_size((960, 540))` makes a 1920x1080 picture. The picture
  /// keeps the box's shape and `fit`, worked out at the small size, so a
  /// [`Fit::Contain`] picture's edges land on the small picture's pixels.
  /// A side of 0 doesn't limit that side, and a size at least the box's
  /// changes nothing. `None`, the default, makes the picture at the box's
  /// size.
  ///
  /// The file is still read whole; what shrinks is the scaling and the
  /// filters after it. The cache keeps the picture at the box's size,
  /// so it saves time, not memory. A new size makes the picture again,
  /// as a new box size does: a [`status`](Image::status) stays Ready,
  /// and the box shows the old picture until the new one comes in.
  pub fn decode_size(mut self, size: impl IntoProp<Option<(u32, u32)>>) -> Image {
    self.image.decode_size = Some(size.into_prop());
    self
  }

  /// Lays `color` over the picture at the color's alpha, only where the
  /// picture is, as a translucent sheet of it would cover an opaque
  /// picture: `Color::hex("#1e1e2e").with_alpha(0.4)` washes a wallpaper
  /// toward a theme's base. It runs after the tint and the color filters
  /// and before the blur and the stylizing ones, so a dithered picture
  /// is dithered in the washed colors. `None`, the default, is off.
  pub fn wash(mut self, color: impl IntoProp<Option<Color>>) -> Image {
    self.image.wash = Some(color.into_prop());
    self
  }

  /// Reads the picture from the file's freedesktop thumbnail, the one
  /// file managers share in `~/.cache/thumbnails`, made for a box of
  /// `size` logical pixels: a picker of wallpaper thumbnails reads a few
  /// kilobytes each instead of every full-size file. The thumbnail is the
  /// smallest of the standard's 128, 256, 512 and 1024 pixels that holds
  /// the longer side at the window's scale, then fits the box as the file
  /// would, through the filters. One missing, or older than the file, is
  /// made from the file and kept there. A size whose side passes 1024
  /// pixels, a GIF, an SVG, bytes and pixels read the file as they are,
  /// and so does every image in a shell not started by `crabshell::run`.
  /// `None`, the default, reads the file.
  pub fn thumbnail(mut self, size: impl IntoProp<Option<(u32, u32)>>) -> Image {
    self.image.thumbnail = Some(size.into_prop());
    self
  }

  /// Makes the image only load its picture: it takes no room, draws
  /// nothing, and loads the picture at its [`width`](Image::width) and
  /// [`height`](Image::height) at the window's scale as soon as its
  /// source is set, with the filters it has, keeping it cached while it
  /// stays. Another image showing the same source at that size and with
  /// those filters then draws it at once, as a wallpaper picker's next
  /// card does. Its [`status`](Image::status) says when the picture is
  /// in. False, the default, draws the image.
  pub fn preload(mut self, preload: impl IntoProp<bool>) -> Image {
    self.image.preload = Some(preload.into_prop());
    self
  }

  /// Whether an animated GIF plays, true by default. False pauses it on
  /// the frame it shows.
  pub fn playing(mut self, playing: impl IntoProp<bool>) -> Image {
    self.image.playing = Some(playing.into_prop());
    self
  }

  /// How a new source comes in: [`ImageTransition::None`], the default,
  /// shows it at once; the others bring it in over the old picture on the
  /// animation clock, repainting only the image's box. A new source
  /// mid-transition starts again from the picture most of the box shows:
  /// the one leaving before halfway, the one coming in from halfway on.
  /// An empty source, such as [`from_source`](Image::from_source)'s
  /// `None`, plays the transition backward on the old picture, so a
  /// crossfade fades it out. A new source that can't be loaded keeps the
  /// old picture; the clock still runs and repaints the box for the transition's length, since
  /// only the renderer learns the file is bad.
  pub fn transition(mut self, transition: impl IntoProp<ImageTransition>) -> Image {
    self.image.transition = Some(transition.into_prop());
    self
  }

  /// Shares where the picture is, as Qt's `Image.status`, so a config can
  /// fade album art in once it has loaded or show a glyph when a picture
  /// can't be read: [`ImageStatus::Empty`] for an empty path,
  /// [`ImageStatus::Loading`] from each new source until its picture is
  /// loaded, [`ImageStatus::Ready`] once it is, and
  /// [`ImageStatus::Failed`] when the file can't be read or decoded, the
  /// pixels or name of [`from_source`](Image::from_source) are bad or
  /// missing, or it is past the size limits. Each new source is loaded in
  /// the loop turn that set it, whether the image is drawn or not, so its
  /// own status can show it: one at opacity 0 or cut out by its mask
  /// region loads at its size, as it does without a status, and one
  /// hidden or of no size at the box it was last laid out in, or one
  /// pixel if it has none. A hidden image is decoded again at its size
  /// once shown, so binding its opacity to Ready is the cheap
  /// way to fade it in. A picture decoded again at another size stays
  /// Ready. Written only on a change; the signal belongs to the config,
  /// and the image repaints nothing for it.
  ///
  /// [`ImageStatus::Empty`]: crate::ImageStatus::Empty
  /// [`ImageStatus::Loading`]: crate::ImageStatus::Loading
  /// [`ImageStatus::Ready`]: crate::ImageStatus::Ready
  /// [`ImageStatus::Failed`]: crate::ImageStatus::Failed
  pub fn status(mut self, status: Signal<crate::ImageStatus>) -> Image {
    self.image.status = Some(status);
    self
  }

  style_method!();
}

impl Widget for Image {
  fn into_element(self: Box<Self>) -> Element {
    Element {
      name: "Image",
      common: self.common,
      kind: ElementKind::Image(Box::new(self.image)),
      children: Vec::new(),
    }
  }
}
