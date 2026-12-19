//! `Wallpaper`: a picture that covers an output, in a background window.

use std::path::PathBuf;

use crabshell_ui::{
  Color, Cx, Dither, Edge, Fit, IconSource, Image, ImageTransition, IntoProp, Layer, Output,
  PanelWindow, Transition,
};

use crate::ShellExt;

/// A wallpaper: a picture that covers its output at the output's size and
/// scale, cropped to fill it ([`Fit::Cover`]), crossfading when its source
/// changes. [`window`](Wallpaper::window) makes the background-layer window
/// for one output, so it goes in `cx.per_output`:
///
/// ```no_run
/// use std::path::PathBuf;
///
/// use crabshell::prelude::*;
///
/// fn main() {
///     crabshell::run(|cx| {
///         // The wallpaper picked last, kept across restarts.
///         let wall = cx.saved_state("wallpaper", PathBuf::from("/usr/share/backgrounds/default.png"));
///         cx.per_output(move |cx, output| Wallpaper::new(move || wall.get()).window(cx, output));
///     });
/// }
/// ```
///
/// Setting `wall` from anywhere, such as a [`WallPicker`](crabshell_ui::WallPicker)'s
/// `on_apply`, crossfades every output to the new picture.
///
/// The filters, such as [`wash`](Wallpaper::wash) and
/// [`dither`](Wallpaper::dither), run once on the picture at the output's
/// size, and the result is kept on disk, so the next start reads it back
/// instead of decoding and filtering the file again.
///
/// An 8K (7680×4320) file shows, halved to the output's size as it
/// decodes. A file past an [`Image`]'s limits is refused, and the output
/// keeps the picture it had.
pub struct Wallpaper(Image);

impl Wallpaper {
  /// The transition a new source comes in with unless
  /// [`transition`](Wallpaper::transition) sets another: a 600 ms
  /// crossfade.
  pub const TRANSITION: ImageTransition = ImageTransition::crossfade(Transition::new(600));

  /// A wallpaper of the file at `path`, or a closure that returns one, read
  /// as [`Image::new`] reads it.
  pub fn new(path: impl IntoProp<PathBuf>) -> Wallpaper {
    Wallpaper::of(Image::new(path))
  }

  /// A wallpaper of an [`IconSource`], or a closure that returns an
  /// `Option` of one, as [`Image::from_source`] shows it, such as
  /// `IconSource::Bytes(include_bytes!("../wall.png"))`. `None` shows
  /// nothing, and the transition fades the old picture out.
  pub fn from_source(source: impl IntoProp<Option<IconSource>>) -> Wallpaper {
    Wallpaper::of(Image::from_source(source))
  }

  fn of(image: Image) -> Wallpaper {
    Wallpaper(image.fit(Fit::Cover).transition(Wallpaper::TRANSITION))
  }

  /// How the picture fills the output when their shapes differ,
  /// [`Fit::Cover`] by default.
  pub fn fit(self, fit: impl IntoProp<Fit>) -> Wallpaper {
    Wallpaper(self.0.fit(fit))
  }

  /// How a new source comes in, [`Wallpaper::TRANSITION`] by default.
  pub fn transition(self, transition: impl IntoProp<ImageTransition>) -> Wallpaper {
    Wallpaper(self.0.transition(transition))
  }

  /// Replaces the full set of image filters. Individual filter calls
  /// after this one override their own field. Use a binding to switch
  /// between two cached looks without changing the wallpaper path.
  pub fn filters(self, filters: impl IntoProp<crabshell_ui::ImageFilters>) -> Wallpaper {
    Wallpaper(self.0.filters(filters))
  }

  /// Reports image loading and decoding, independently of presentation.
  /// Use a separate signal per output.
  pub fn status(self, status: crabshell_reactive::Signal<crabshell_ui::ImageStatus>) -> Wallpaper {
    Wallpaper(self.0.status(status))
  }

  /// Lays `color` over the picture at its alpha, as [`Image::wash`] does.
  pub fn wash(self, color: impl IntoProp<Option<Color>>) -> Wallpaper {
    Wallpaper(self.0.wash(color))
  }

  /// Scales the colors, as [`Image::brightness`] does.
  pub fn brightness(self, brightness: impl IntoProp<f32>) -> Wallpaper {
    Wallpaper(self.0.brightness(brightness))
  }

  /// Sets the contrast, as [`Image::contrast`] does.
  pub fn contrast(self, contrast: impl IntoProp<f32>) -> Wallpaper {
    Wallpaper(self.0.contrast(contrast))
  }

  /// Sets the saturation, as [`Image::saturation`] does.
  pub fn saturation(self, saturation: impl IntoProp<f32>) -> Wallpaper {
    Wallpaper(self.0.saturation(saturation))
  }

  /// Blurs the picture, as [`Image::blur`] does.
  pub fn blur(self, blur: impl IntoProp<f32>) -> Wallpaper {
    Wallpaper(self.0.blur(blur))
  }

  /// Fills square blocks with their middle pixel, as [`Image::pixelate`] does.
  pub fn pixelate(self, size: impl IntoProp<f32>) -> Wallpaper {
    Wallpaper(self.0.pixelate(size))
  }

  /// Redraws the picture as dots, as [`Image::halftone`] does.
  pub fn halftone(self, cell: impl IntoProp<f32>) -> Wallpaper {
    Wallpaper(self.0.halftone(cell))
  }

  /// Keeps each halftone dot at least `diameter` wide, as [`Image::min_dot`] does.
  pub fn min_dot(self, diameter: impl IntoProp<f32>) -> Wallpaper {
    Wallpaper(self.0.min_dot(diameter))
  }

  /// Dithers each channel to `levels` values, as [`Image::dither`] does.
  pub fn dither(self, levels: impl IntoProp<u32>) -> Wallpaper {
    Wallpaper(self.0.dither(levels))
  }

  /// Picks ordered or diffused dithering, as [`Image::dither_mode`] does.
  pub fn dither_mode(self, mode: impl IntoProp<Dither>) -> Wallpaper {
    Wallpaper(self.0.dither_mode(mode))
  }

  /// A window in the background layer of `output`, anchored to every
  /// edge, taking no space from other windows and no keyboard, named
  /// `wallpaper`, with the picture at the output's logical size from
  /// [`cx.outputs()`](ShellExt::outputs), so it follows a new mode or
  /// scale.
  pub fn window(self, cx: &Cx, output: &Output) -> PanelWindow {
    let outputs = cx.outputs();
    let name = output.name();
    let size = cx.memo(move || {
      outputs.with(|outputs| {
        let info = outputs.iter().find(|info| info.name == name);
        info.map_or((0, 0), |info| (info.width, info.height))
      })
    });
    PanelWindow::new(output)
      .layer(Layer::Background)
      .anchors(Edge::Top | Edge::Bottom | Edge::Left | Edge::Right)
      .exclusive_zone(-1)
      .namespace("wallpaper")
      .child(
        self
          .0
          .width(move || size.get().0)
          .height(move || size.get().1),
      )
  }
}
