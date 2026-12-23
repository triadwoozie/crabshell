//! The widgets, and the [`Widget`] trait they share.
//!
//! A widget value is only a description. Nothing happens until its window is
//! created: then each description becomes a node in the window's tree, and
//! each closure property becomes an effect that updates that node.

use std::path::PathBuf;
use std::rc::Rc;

use crabshell_reactive::Signal;

use crate::cx::Cx;
use crate::geometry::{Rect, Size};
use crate::input::{Handler, LinkHandler};
use crate::keyed::{KeyedList, KeyedMount};
use crate::prop::{IntoProp, Prop};
use crate::rich::Span;
use crate::screencopy::ScreencopyProps;
use crate::scroll::ScrollProps;
use crate::style::{Color, Style};
use crate::text_input::InputProps;

mod button;
mod containers;
mod image;

pub use button::Button;
pub(crate) use button::ButtonProps;
pub use containers::{Align, Column, Grid, Justify, Row, Spacer, Stack};
pub(crate) use containers::{FlexProps, GridProps};
pub use image::{Dither, Fit, Image, ImageFilters};
pub(crate) use image::{ImageProps, dither_levels, filter_value};

/// Something that can be placed in a window: one of this crate's widgets, or
/// a type of your own that is made of them.
///
/// To make your own, return another widget's element. Calling
/// `into_element` on a container describes everything inside it too, so the
/// result is plain data:
///
/// ```
/// use crabshell_ui::{Element, Row, Text, Widget};
///
/// struct Greeting;
///
/// impl Widget for Greeting {
///     fn into_element(self: Box<Self>) -> Element {
///         Box::new(Row::new().gap(4).child(Text::new("hello")).child(Text::new("world")))
///             .into_element()
///     }
/// }
/// ```
pub trait Widget: 'static {
  /// Turns the description, and everything inside it, into the element
  /// the window builds nodes from. It runs when the window is created or a
  /// list item first appears, before the window's tree is touched and
  /// without recording what it reads, so it only describes.
  fn into_element(self: Box<Self>) -> Element;
}

/// So a child kept boxed can be handed on as one.
impl Widget for Box<dyn Widget> {
  fn into_element(self: Box<Self>) -> Element {
    (*self).into_element()
  }
}

/// What a [`Widget`] turns into: plain data, with every child already turned
/// into its element. Only this crate's widgets create one.
pub struct Element {
  pub(crate) name: &'static str,
  pub(crate) common: Common,
  pub(crate) kind: ElementKind,
  pub(crate) children: Vec<ElementChild>,
}

pub(crate) enum ElementKind {
  Flex(FlexProps),
  Grid(GridProps),
  Stack,
  Spacer,
  Text(TextProps),
  Icon(IconProps),
  // Boxed: a prop for each filter makes it large.
  Image(Box<ImageProps>),
  Capture(ScreencopyProps),
  Canvas(Box<dyn FnMut(&mut crate::canvas::Pen)>),
  Shader(Box<crate::shader::ShaderProps>),
  // Boxed: a button's handlers make it the largest by far.
  Button(Box<ButtonProps>),
  // Boxed: its scroll bar's style makes it large.
  Scroll(Box<ScrollProps>),
  Input(Box<InputProps>),
}

/// What every widget takes besides its own properties.
#[derive(Default)]
pub(crate) struct Common {
  pub(crate) style: Option<Prop<Style>>,
  pub(crate) visible: Option<Prop<bool>>,
  pub(crate) geometry: Option<Signal<Rect>>,
  pub(crate) mapped_geometry: Option<Signal<Rect>>,
  pub(crate) measured: Option<Signal<Size>>,
  pub(crate) accessible_name: Option<Prop<String>>,
  pub(crate) mask_region: Option<Prop<Option<crate::Region>>>,
  /// Told the widget's size after each layout that changes it, with the
  /// tree released. Lists measure their rows with it; configs have
  /// `geometry`.
  pub(crate) measure: Option<Measure>,
}

/// What a list runs with a row's size after a layout changes it.
pub(crate) type Measure = Rc<dyn Fn(Size)>;

/// One entry of a container's child list: a single widget, or a keyed list
/// that grows and shrinks.
pub(crate) enum Child {
  One(Box<dyn Widget>),
  Keyed(KeyedList),
}

/// A [`Child`] with its widget turned into an element.
pub(crate) enum ElementChild {
  One(Box<Element>),
  Keyed(KeyedMount),
}

/// The element of a widget made of others: a box named `name` holding what
/// `build` makes, given a context to make its signals with.
pub(crate) fn composite(
  name: &'static str,
  common: Common,
  build: impl FnOnce(&Cx) -> Element + 'static,
) -> Element {
  // Boxed: the effect that builds it keeps its closure, and so its size.
  let mut build = Some(Box::new(build));
  // It runs once, so the empty box never shows.
  let stack = Stack::new().child_when(true, move |cx| match build.take() {
    Some(build) => Built(build(cx)),
    None => Built(Box::new(Stack::new()).into_element()),
  });
  let mut element = Box::new(stack).into_element();
  element.name = name;
  element.common = common;
  element
}

/// An element already described, as a widget.
pub(crate) struct Built(pub(crate) Element);

impl Widget for Built {
  fn into_element(self: Box<Self>) -> Element {
    self.0
  }
}

/// Turns every child widget into its element, which does the same for its
/// own children.
pub(crate) fn describe(children: Vec<Child>) -> Vec<ElementChild> {
  children
    .into_iter()
    .map(|child| match child {
      Child::One(widget) => ElementChild::One(Box::new(widget.into_element())),
      Child::Keyed(list) => ElementChild::Keyed(list.into_mount()),
    })
    .collect()
}

pub(crate) struct TextProps {
  /// The plain text, or for a rich text `None` and its spans.
  pub(crate) text: Option<Prop<String>>,
  pub(crate) spans: Option<Prop<Vec<Span>>>,
  /// A glyph text's glyph name.
  pub(crate) glyph: Option<Prop<String>>,
  pub(crate) elide: Option<Prop<Elide>>,
  pub(crate) trim: Option<Prop<Trim>>,
  pub(crate) overflows: Option<Signal<bool>>,
  pub(crate) max_lines: Option<Prop<u32>>,
  pub(crate) selectable: Option<Prop<bool>>,
  pub(crate) on_link: Option<LinkHandler>,
  pub(crate) link_hover_color: Option<Prop<Option<Color>>>,
}

pub(crate) struct IconProps {
  pub(crate) source: Prop<IconSource>,
  pub(crate) fallback: Option<Prop<IconSource>>,
  pub(crate) size: Option<Prop<u32>>,
  pub(crate) tint: Option<Prop<Option<Color>>>,
}

/// What an [`Icon`] or an [`Image::from_source`] shows.
#[derive(Clone)]
#[non_exhaustive]
pub enum IconSource {
  /// A freedesktop icon name such as `"audio-volume-high"`, looked up in
  /// the icon theme.
  Name(String),
  /// An SVG or PNG file; for an [`Image`], any file [`Image::new`]
  /// reads.
  File(PathBuf),
  /// Raw pixels, as a tray item or a notification sends them.
  Pixels(IconPixels),
  /// An encoded file's bytes compiled into the config, such as
  /// `include_bytes!("../assets/wall.png")`, read as that file would be,
  /// its format told by its first bytes. Two are equal when they are the
  /// same bytes in memory, so comparing never reads them.
  Bytes(&'static [u8]),
}

impl IconSource {
  /// What an icon string from another program names, as a desktop entry's
  /// `Icon` key or a notification's icon writes it: a file for an
  /// absolute path or a local `file://` URI, its `%xx` escapes undone, a
  /// theme icon for a plain name, and `None` for an empty string, a
  /// relative path, another URI or a malformed escape.
  pub fn parse(text: &str) -> Option<IconSource> {
    if text.starts_with('/') {
      return Some(IconSource::File(text.into()));
    }
    if text.starts_with("file://") {
      return file_path(text).map(IconSource::File);
    }
    let named = !text.is_empty() && !text.contains('/');
    named.then(|| IconSource::Name(text.to_owned()))
  }

  /// Pixel art drawn from `rows`, one character per pixel, each the
  /// color `palette` gives it; `.`, a space and a character the palette
  /// lacks are clear, and a short row is padded clear. It is drawn with
  /// hard edges, an [`Icon`] in whole pixels per cell. Both are usually
  /// `const` items: the pixels are made once per pair and shared after.
  /// Art over 256 pixels a side is refused, logged, and draws nothing.
  ///
  /// ```
  /// use crabshell_ui::{Color, Icon, IconSource};
  ///
  /// const HEART: &[&str] = &[".#.#.", "#####", ".###.", "..#.."];
  /// const RED: &[(char, Color)] = &[('#', Color::rgb(0xf3, 0x8b, 0xa8))];
  ///
  /// let heart = Icon::new(IconSource::pixels(HEART, RED)).size(10);
  /// ```
  pub fn pixels(rows: &'static [&'static str], palette: &'static [(char, Color)]) -> IconSource {
    thread_local! {
      static PARSED: std::cell::RefCell<std::collections::HashMap<[usize; 4], IconPixels>> =
        Default::default();
    }
    // Static data lives forever, so its address names it.
    let key = [
      rows.as_ptr() as usize,
      rows.len(),
      palette.as_ptr() as usize,
      palette.len(),
    ];
    let parsed = PARSED.with_borrow_mut(|parsed| {
      parsed
        .entry(key)
        .or_insert_with(|| pixel_art(rows, palette))
        .clone()
    });
    IconSource::Pixels(parsed)
  }
}

/// The most pixels a side [`IconSource::pixels`] takes.
const MAX_ART_SIDE: usize = 256;

/// `rows` in `palette`'s colors as ARGB pixels.
fn pixel_art(rows: &[&str], palette: &[(char, Color)]) -> IconPixels {
  let width = rows
    .iter()
    .map(|row| row.chars().count())
    .max()
    .unwrap_or(0);
  if width > MAX_ART_SIDE || rows.len() > MAX_ART_SIDE {
    tracing::error!(
      width,
      height = rows.len(),
      "pixel art over {MAX_ART_SIDE} pixels a side is refused, so it draws nothing"
    );
    return IconPixels {
      width: 0,
      height: 0,
      data: Rc::from([]),
      pixel_art: true,
    };
  }
  let mut data = Vec::with_capacity(width * rows.len() * 4);
  for row in rows {
    let mut cells = row.chars();
    for _ in 0..width {
      let cell = cells.next().unwrap_or('.');
      let color = palette
        .iter()
        .find(|(key, _)| *key == cell)
        .map(|(_, c)| *c);
      if color.is_none() && cell != '.' && cell != ' ' {
        tracing::warn!("pixel art uses {cell:?}, which its palette lacks, so it is clear");
      }
      let Color { r, g, b, a } = color.unwrap_or(Color::rgba(0, 0, 0, 0));
      data.extend([a, r, g, b]);
    }
  }
  // Both sides are at most 256, so they fit.
  IconPixels {
    width: width as u32,
    height: rows.len() as u32,
    data: data.into(),
    pixel_art: true,
  }
}

/// The path a local `file://` URI names, with its `%xx` escapes undone.
fn file_path(uri: &str) -> Option<PathBuf> {
  use std::os::unix::ffi::OsStringExt;
  let path = uri.strip_prefix("file://")?;
  if !path.starts_with('/') {
    return None;
  }
  let mut bytes = Vec::with_capacity(path.len());
  let mut rest = path.bytes();
  while let Some(byte) = rest.next() {
    if byte != b'%' {
      bytes.push(byte);
      continue;
    }
    let mut digit = || char::from(rest.next()?).to_digit(16);
    let (high, low) = (digit()?, digit()?);
    // Two hex digits, so at most 255.
    bytes.push((high * 16 + low) as u8);
  }
  Some(PathBuf::from(std::ffi::OsString::from_vec(bytes)))
}

impl PartialEq for IconSource {
  fn eq(&self, other: &IconSource) -> bool {
    match (self, other) {
      (IconSource::Name(a), IconSource::Name(b)) => a == b,
      (IconSource::File(a), IconSource::File(b)) => a == b,
      (IconSource::Pixels(a), IconSource::Pixels(b)) => a == b,
      (IconSource::Bytes(a), IconSource::Bytes(b)) => std::ptr::eq(*a, *b),
      _ => false,
    }
  }
}

impl std::fmt::Debug for IconSource {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      IconSource::Name(name) => f.debug_tuple("Name").field(name).finish(),
      IconSource::File(path) => f.debug_tuple("File").field(path).finish(),
      IconSource::Pixels(pixels) => f.debug_tuple("Pixels").field(pixels).finish(),
      IconSource::Bytes(data) => write!(f, "Bytes({} bytes)", data.len()),
    }
  }
}

/// Raw icon pixels: ARGB32 in network byte order (A, R, G, B bytes), row
/// by row, as the StatusNotifierItem spec sends them.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct IconPixels {
  /// Width in pixels.
  pub width: u32,
  /// Height in pixels.
  pub height: u32,
  /// `width * height * 4` bytes. Shared, so the same icon isn't copied.
  pub data: Rc<[u8]>,
  /// Drawn as pixel art, with hard edges, instead of smoothly scaled:
  /// what [`IconSource::pixels`] makes.
  pub pixel_art: bool,
}

impl IconPixels {
  /// Raw ARGB32 icon pixels in network byte order, smoothly scaled by default.
  pub fn new(width: u32, height: u32, data: Rc<[u8]>) -> IconPixels {
    IconPixels {
      width,
      height,
      data,
      pixel_art: false,
    }
  }

  /// Marks the pixels as pixel art (nearest-neighbor scaling) or smooth.
  pub fn pixel_art(mut self, pixel_art: bool) -> IconPixels {
    self.pixel_art = pixel_art;
    self
  }
}

/// The methods every container has: `child`, `children_keyed`,
/// `child_when`, `exit` and `displaced`.
macro_rules! container_methods {
  () => {
    /// Adds `child` after the children added so far.
    pub fn child(mut self, child: impl Widget) -> Self {
      self.children.push(Child::One(Box::new(child)));
      self
    }

    /// Adds one child per item, after the children added so far.
    ///
    /// `items` runs in an effect, so the list updates when a signal it
    /// read changes. `key` names each item. `view` builds the child for
    /// a key the first time it appears, and that child is kept while
    /// its key stays in the list, even if it moves. `view` receives the
    /// item's [`Cx`] and a [`Memo`] that updates when that item's value
    /// changes. When a key leaves the list, its child and everything
    /// created in `view` are freed, at once or after an
    /// [`exit`](Self::exit). If two items share a key, only the first is
    /// shown and the duplicate is logged.
    pub fn children_keyed<T, K, W>(
      mut self,
      items: impl FnMut() -> Vec<T> + 'static,
      key: impl FnMut(&T) -> K + 'static,
      view: impl FnMut(&Cx, Memo<T>) -> W + 'static,
    ) -> Self
    where
      T: Clone + PartialEq + 'static,
      K: Eq + Hash + 'static,
      W: Widget,
    {
      self
        .children
        .push(Child::Keyed(keyed::mount(items, key, view)));
      self
    }

    /// Adds the child `view` builds while `active` is true, after the
    /// children added so far, as Qt's `Loader { active }` and
    /// Quickshell's `LazyLoader` do. It is built in a context of its own
    /// each time `active` turns true, and when it turns false the child
    /// and everything `view` made, its signals, effects, timers and
    /// services, are freed, at once or after an [`exit`](Self::exit).
    /// So a panel's content built this way stops its polling and drops
    /// what it held while the panel is closed. It is a
    /// [`children_keyed`](Self::children_keyed) list of one, so `exit`
    /// and [`displaced`](Self::displaced) after it apply to it, and a
    /// panic in `view` is logged with the container's path and shows
    /// nothing.
    pub fn child_when<W: Widget>(
      mut self,
      active: impl IntoProp<bool>,
      view: impl FnMut(&Cx) -> W + 'static,
    ) -> Self {
      self
        .children
        .push(Child::Keyed(keyed::when(active.into_prop(), view)));
      self
    }

    /// Lets the children of the last [`children_keyed`](Self::children_keyed)
    /// list added leave over `exit` instead of at once. A child whose key
    /// leaves stays mounted and painted right after the child that was
    /// before it, and its context's [`leaving`](Cx::leaving) turns `true`,
    /// so its own `cx.animate` can fade or shrink it out. It is freed at
    /// the first tick of the animation clock that finds nothing moving in
    /// it, or after `exit` at the latest; motion the clock doesn't run in
    /// the item, such as one stepped by `cx.interval`, doesn't hold it.
    /// If its key comes back first, the same child, with its
    /// state, takes the key's new place. A closure is read as each key
    /// leaves, and an exit of 0 removes at once. Leaving children still
    /// take pointer and keyboard input; a handler can check
    /// [`cx.leaving()`](Cx::leaving) to ignore clicks during the exit.
    pub fn exit(mut self, exit: impl IntoProp<Duration>) -> Self {
      let last = self
        .children
        .iter_mut()
        .rev()
        .find_map(|child| match child {
          Child::Keyed(list) => Some(list),
          Child::One(_) => None,
        });
      match last {
        Some(list) => list.exit = Some(exit.into_prop()),
        None => tracing::warn!("`exit` was called before any `children_keyed`; it does nothing"),
      }
      self
    }

    /// Slides the children that a change of the last
    /// [`children_keyed`](Self::children_keyed) list moves, instead of
    /// jumping: when its keys are added, leave (once their
    /// [`exit`](Self::exit) ends) or move, each child of this container
    /// whose place changes goes from where it was drawn to its new place
    /// over `transition`. It moves where it is drawn and hit, as
    /// [`Style::translate`](crate::Style::translate) does, so a slide never
    /// lays the window out again. A child moved again mid-slide starts from
    /// where it is drawn. Other layout changes, such as a resize or text
    /// growing, still move children at once, and a new child shows in its
    /// place. A closure is read at each change of the list, and a
    /// transition of 0 jumps.
    pub fn displaced(mut self, transition: impl IntoProp<crate::Transition>) -> Self {
      let last = self
        .children
        .iter_mut()
        .rev()
        .find_map(|child| match child {
          Child::Keyed(list) => Some(list),
          Child::One(_) => None,
        });
      match last {
        Some(list) => list.displaced = Some(transition.into_prop()),
        None => {
          tracing::warn!("`displaced` was called before any `children_keyed`; it does nothing")
        }
      }
      self
    }
  };
}

/// The `visible`, `geometry`, `measured`, `mapped_geometry`, `accessible_name` and
/// `mask_region` methods every widget has.
macro_rules! visibility_methods {
  () => {
    /// Shows or hides the widget. Hidden, it is taken out of the layout,
    /// so its space goes to the others, and it isn't drawn, hit or
    /// reached by Tab; it drops the keyboard focus and the pointer. Its
    /// bindings and state stay, so it shows again as it was; a
    /// container's `child_when` frees them instead. Shown by default.
    pub fn visible(mut self, visible: impl $crate::IntoProp<bool>) -> Self {
      self.common.visible = Some(visible.into_prop());
      self
    }

    /// Shares where the widget is: after each layout that moves or
    /// resizes it, its laid-out rectangle in the window's logical
    /// pixels, scrolled with any scroll view around it but not moved by
    /// a style's translate, scale or rotate, is written to `geometry`. A
    /// hidden widget writes nothing. An effect that reads it may change
    /// the layout: the window is laid out again at once, until nothing
    /// moves.
    pub fn geometry(mut self, geometry: ::crabshell_reactive::Signal<$crate::Rect>) -> Self {
      self.common.geometry = Some(geometry);
      self
    }

    /// Shares the widget's natural size: what it would take with nothing
    /// limiting it, as a row with room to spare lays it out, written
    /// after each layout that changes it. It is written while the widget
    /// is hidden too, sized as if shown, and while its parent squeezes
    /// or stretches it, so a panel can size itself from content it
    /// hasn't shown yet. Its own style's sizes still count. Hidden
    /// widgets inside it take no room, as on screen.
    pub fn measured(mut self, measured: ::crabshell_reactive::Signal<$crate::Size>) -> Self {
      self.common.measured = Some(measured);
      self
    }

    /// Shares where the widget is drawn: the box around it once its own
    /// and its ancestors' translate, scale and rotate have moved it, in
    /// the window's logical pixels, scrolled with any scroll view around
    /// it. It is written after each layout that moves it and after each
    /// change of a transform or an offset that does, every frame of an
    /// animated one. A hidden widget writes nothing. Where the window
    /// itself is on its output is unknown: Wayland doesn't tell a client.
    pub fn mapped_geometry(mut self, geometry: ::crabshell_reactive::Signal<$crate::Rect>) -> Self {
      self.common.mapped_geometry = Some(geometry);
      self
    }

    /// What a screen reader calls the widget, instead of what it shows:
    /// a button's text, a text's own, or a field's placeholder. An icon
    /// button needs one to be read at all.
    pub fn accessible_name(mut self, name: impl $crate::IntoProp<String>) -> Self {
      self.common.accessible_name = Some(name.into_prop());
      self
    }

    /// Keeps the widget and everything inside it only within `region`,
    /// given in the widget's own logical pixels from its top-left
    /// corner, with antialiased edges and rounded corners. Nothing shows
    /// outside the widget's box, as with a style's
    /// [`mask`](crate::Style::mask), and both apply when both are set.
    /// `None`, the default, keeps it all.
    ///
    /// It changes only what is drawn: the pointer still hits the whole
    /// widget, so a click in a hole reaches it. A window's own
    /// [`mask`](crate::PanelWindow::mask) is what lets clicks through.
    ///
    /// A new region repaints the widget's painted area, its box unless
    /// its children overflow it, and never lays the window out, so a
    /// region that changes every frame of an animation costs a repaint
    /// of that area each frame. A full-screen 1080p picture with a few
    /// rounded holes took about 6 to 8 ms a frame at scale 1 and 22 to
    /// 25 ms at scale 2 on a 12-core laptop, most of it in the tiles a
    /// hole's edge crosses.
    pub fn mask_region(mut self, region: impl $crate::IntoProp<Option<$crate::Region>>) -> Self {
      self.common.mask_region = Some(region.into_prop());
      self
    }
  };
}

/// The `style` method every widget has, with `visible` and `geometry`.
macro_rules! style_method {
  () => {
    /// Sets the widget's [`Style`](crate::Style).
    pub fn style(mut self, style: impl $crate::IntoProp<$crate::Style>) -> Self {
      $crate::prop::add_style(&mut self.common.style, style.into_prop());
      self
    }

    $crate::widgets::visibility_methods!();
  };
}

pub(crate) use {container_methods, style_method, visibility_methods};

/// Where text that doesn't fit is cut, with "…" in its place.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Elide {
  /// Not cut: the text keeps its width and overflows. The default.
  #[default]
  None,
  /// The start of the last line shown.
  Start,
  /// The middle of the last line shown.
  Middle,
  /// The end of the last line shown.
  End,
}

/// How much of its lines a text's box holds, as CSS's `text-box-trim`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Trim {
  /// Each line's whole height, with the room above and below its glyphs.
  /// The default.
  #[default]
  None,
  /// Only what the glyphs draw, rounded out to whole pixels, so an icon
  /// glyph sits in a box its own size.
  Ink,
  /// From the capital height of the first line to the baseline of the
  /// last, as wide as the text, so its capitals line up with the box.
  Cap,
}

/// A line of text.
///
/// The text, `elide`, `max_lines` and `trim` change the layout. Color, font,
/// alignment, line height and decorations come from the nearest widget
/// whose [`Style`] sets each, starting with the text's own.
pub struct Text {
  text: TextProps,
  common: Common,
}

impl Text {
  /// Text showing `text`: a string, or a closure that returns a `String`.
  pub fn new(text: impl IntoProp<String>) -> Text {
    Text::shows(Some(text.into_prop()), None, None)
  }

  /// Text made of styled spans: a `Vec<Span>`, or a closure that returns
  /// one. Each span takes what it doesn't set from the text, and
  /// everything else a `Text` takes works the same.
  pub fn rich(spans: impl IntoProp<Vec<Span>>) -> Text {
    Text::shows(None, Some(spans.into_prop()), None)
  }

  /// The glyph named `name` in the text's font, such as `"house"` in an
  /// icon font: a string, or a closure that returns a `String`. The name
  /// is looked up in the font's `post` or CFF glyph names, then among
  /// its ligatures, as Phosphor, Lucide and Material Symbols spell their
  /// icons (`bell-fill`), the first time each is shaped. A name neither
  /// finds shows as text and is logged.
  pub fn glyph(name: impl IntoProp<String>) -> Text {
    Text::shows(None, None, Some(name.into_prop()))
  }

  fn shows(
    text: Option<Prop<String>>,
    spans: Option<Prop<Vec<Span>>>,
    glyph: Option<Prop<String>>,
  ) -> Text {
    Text {
      text: TextProps {
        text,
        spans,
        glyph,
        elide: None,
        trim: None,
        overflows: None,
        max_lines: None,
        selectable: None,
        on_link: None,
        link_hover_color: None,
      },
      common: Common::default(),
    }
  }

  /// Runs `handler` with a link span's URL when a left click lands on
  /// the span's glyphs. Over a link the cursor is the pointing hand and
  /// the click goes to nothing else, not even a button around the text;
  /// elsewhere the text lets the pointer through as before. In a
  /// [`selectable`](Self::selectable) text, a press and release on one
  /// link that selected nothing opens it, and a drag selects. Tab stops
  /// on each link shown, in text order, and Enter or Space opens the one
  /// focused. A link under the pointer or the focus draws underlined, in
  /// [`link_hover_color`](Self::link_hover_color) if set. A handler that
  /// panics is logged and disabled, and its links are plain text.
  pub fn on_link(mut self, handler: impl Fn(&Cx, &str) + 'static) -> Text {
    self.text.on_link = Some(Rc::new(Handler::new(handler)));
    self
  }

  /// The color a link is drawn in while the pointer is over it or the
  /// keyboard focus is on it: a color, `None`, or a closure returning
  /// either. Either way the link is underlined; with `None`, the default,
  /// it keeps its own color.
  pub fn link_hover_color(mut self, color: impl IntoProp<Option<Color>>) -> Text {
    self.text.link_hover_color = Some(color.into_prop());
    self
  }

  /// When on, the text takes the pointer with an I-beam: a press, a drag,
  /// a double click on a word, a triple click on a line and Shift+click
  /// select it, as in a text field, and a
  /// press takes the keyboard focus, so Ctrl+C copies the selection.
  /// Inside a [`Button`], it takes the press, so the button doesn't
  /// click. Tab doesn't stop on it. Off by default.
  pub fn selectable(mut self, selectable: impl IntoProp<bool>) -> Text {
    self.text.selectable = Some(selectable.into_prop());
    self
  }

  /// When on, text that doesn't fit ends in "…" instead of being cut off.
  /// Off by default. The same as [`elide`](Self::elide) with
  /// [`Elide::End`] or [`Elide::None`]; whichever is called last wins.
  pub fn ellipsis(mut self, ellipsis: impl IntoProp<bool>) -> Text {
    let elide = ellipsis
      .into_prop()
      .map(|on| if on { Elide::End } else { Elide::None });
    self.text.elide = Some(elide);
    self
  }

  /// Where text that doesn't fit is cut, with "…" in its place:
  /// [`Elide::None`] by default. With `max_lines` above 1, the last line
  /// shown is cut.
  pub fn elide(mut self, elide: impl IntoProp<Elide>) -> Text {
    self.text.elide = Some(elide.into_prop());
    self
  }

  /// Lets the text wrap onto at most this many lines, at word boundaries,
  /// or inside a word too long for a line. The default is 1, which never
  /// wraps. 0 counts as 1.
  pub fn max_lines(mut self, max_lines: impl IntoProp<u32>) -> Text {
    self.text.max_lines = Some(max_lines.into_prop());
    self
  }

  /// Cuts the text's box to its ink or to its capitals: [`Trim::None`]
  /// by default. A trimmed text is as wide as it is, so it neither wraps
  /// nor elides, and an alignment doesn't move it in its box.
  pub fn trim(mut self, trim: impl IntoProp<Trim>) -> Text {
    self.text.trim = Some(trim.into_prop());
    self
  }

  /// Layout writes to `overflows` whether the text doesn't fit: it is
  /// wider than its box, an ellipsis cut it, or it has more lines than
  /// [`max_lines`](Self::max_lines) shows. It is written after each
  /// layout that changes it, as [`geometry`](Self::geometry) is, so a
  /// binding can show a tooltip or scroll the text.
  pub fn overflows(mut self, overflows: Signal<bool>) -> Text {
    self.text.overflows = Some(overflows);
    self
  }

  style_method!();
}

impl Widget for Text {
  fn into_element(self: Box<Self>) -> Element {
    Element {
      name: "Text",
      common: self.common,
      kind: ElementKind::Text(self.text),
      children: Vec::new(),
    }
  }
}

/// An icon, drawn as a square.
///
/// A file is refused, logged once and drawn as nothing, or as the
/// [`fallback`](Icon::fallback), when it is an SVG over 1 MiB, one that
/// uses a filter, a PNG over 4 MiB or 1024 pixels
/// a side, or anything else that doesn't decode. Some apps' theme icons
/// use filters, such as Btrfs Assistant's.
pub struct Icon {
  icon: IconProps,
  common: Common,
}

impl Icon {
  /// The default size in logical pixels.
  pub const DEFAULT_SIZE: u32 = 16;

  /// An icon showing `source`: an icon name (`&str`), a file (`&Path` or
  /// `PathBuf`), an [`IconSource`], or a closure that returns one.
  pub fn new(source: impl IntoProp<IconSource>) -> Icon {
    Icon {
      icon: IconProps {
        source: source.into_prop(),
        fallback: None,
        size: None,
        tint: None,
      },
      common: Common::default(),
    }
  }

  /// Sets the width and height in logical pixels.
  pub fn size(mut self, size: impl IntoProp<u32>) -> Icon {
    self.icon.size = Some(size.into_prop());
    self
  }

  /// Paints the icon's pixels in `tint`, keeping their alpha, as a
  /// symbolic icon's color follows the theme. `None`, the default, draws
  /// it as it is.
  pub fn tint(mut self, tint: impl IntoProp<Option<Color>>) -> Icon {
    self.icon.tint = Some(tint.into_prop());
    self
  }

  /// What to draw when the icon's own source isn't in the theme or its
  /// file can't be loaded or is refused, as [`Icon`] lists, taking what
  /// [`Icon::new`] takes. A chain of fallbacks picks one with
  /// `cx.icon_path`, which skips refused files too.
  pub fn fallback(mut self, fallback: impl IntoProp<IconSource>) -> Icon {
    self.icon.fallback = Some(fallback.into_prop());
    self
  }

  style_method!();
}

impl Widget for Icon {
  fn into_element(self: Box<Self>) -> Element {
    Element {
      name: "Icon",
      common: self.common,
      kind: ElementKind::Icon(self.icon),
      children: Vec::new(),
    }
  }
}
