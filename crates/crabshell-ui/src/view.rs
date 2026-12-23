//! A read-only view of a laid-out window, for drawing it.

use std::cell::Ref;

use cosmic_text::{Buffer, LayoutGlyph};

use crate::canvas::CanvasOp;
use crate::geometry::{Affine, Point, Projective, Rect, Size};
use crate::image::ImageTransition;
use crate::region::Region;
use crate::rich::Span;
use crate::screencopy::CaptureFrame;
use crate::select::{cursor_at, highlights, text_selection};
use crate::style::{Color, Style};
use crate::text::{TextNode, TextRun};
use crate::tree::{Node, NodeId, NodeKind, Tree, centered, icon_rect};
use crate::widgets::{Fit, IconSource, ImageFilters};

/// The color text uses when no ancestor sets one.
const DEFAULT_TEXT_COLOR: Color = Color::rgb(0, 0, 0);

/// A window's laid-out tree, borrowed for reading. Get one from
/// [`Window::view`](crate::Window::view).
pub struct WindowView<'w> {
  tree: Ref<'w, Tree>,
}

impl<'w> WindowView<'w> {
  pub(crate) fn new(tree: Ref<'w, Tree>) -> WindowView<'w> {
    WindowView { tree }
  }

  /// The window's size in logical pixels.
  pub fn size(&self) -> Size {
    self.tree.size
  }

  /// The window's root node, which has the window's style and its child.
  pub fn root(&self) -> NodeView<'_> {
    NodeView::new(&self.tree, self.tree.root)
      .expect("invariant: the root node exists while the tree does")
  }

  /// Whether the window has any [`Image`](crate::Image), shown or not.
  pub fn has_images(&self) -> bool {
    !self.tree.images.is_empty()
  }

  /// The window's images whose `status` signal still says Loading, hidden
  /// ones too, at the box they were last laid out in, and its preload
  /// images, at their own size. The platform has the
  /// renderer load them when
  /// [`image_sources_changed`](crate::image_sources_changed) says so,
  /// drawn or not, since one may be shown only once it is Ready.
  pub fn loading_images(&self) -> Vec<ImageView<'_>> {
    self
      .tree
      .images
      .iter()
      .filter_map(|&id| {
        NodeView::new(&self.tree, id)?
          .image()
          .filter(|image| image.preload || crate::image::awaits_status(image.id))
      })
      .collect()
  }
}

/// One node of a laid-out window: a widget, or the window itself at the
/// root. Draw it, then its [`children`](Self::children) in order, so later
/// ones are on top.
#[derive(Clone, Copy)]
pub struct NodeView<'a> {
  tree: &'a Tree,
  id: NodeId,
  node: &'a Node,
}

impl<'a> NodeView<'a> {
  fn new(tree: &'a Tree, id: NodeId) -> Option<NodeView<'a>> {
    let node = tree.node(id)?;
    Some(NodeView { tree, id, node })
  }

  /// The widget type, such as `"Row"`, or `"PanelWindow"` at the root.
  pub fn name(&self) -> &'static str {
    self.node.name
  }

  /// The widget path, such as `PanelWindow[DP-1]/Row/Button[2]`.
  pub fn path(&self) -> &'a str {
    &self.node.path
  }

  /// The rectangle from the last layout, in window coordinates. Empty
  /// before the first layout.
  pub fn rect(&self) -> Rect {
    self.node.rect.unwrap_or_default()
  }

  /// The area the node and everything inside it painted at the last
  /// layout: its rectangle, text and icons that overflow it, and its
  /// descendants' bounds, moved by its [`transform`](Self::transform) into
  /// its parent's coordinates. Nothing outside it needs drawing for this
  /// node.
  pub fn bounds(&self) -> Rect {
    self.node.bounds
  }

  /// [`bounds`](Self::bounds) before the node's own transform, in its own
  /// coordinates: what a layer drawn for the transform must hold. The
  /// same as `bounds` when it has none.
  pub fn inner_bounds(&self) -> Rect {
    self.node.inner_bounds
  }

  /// How the node's style moves it and everything inside it where it is
  /// drawn, from its own coordinates, which its rectangle and its
  /// children's are in, into its parent's. `None` when it doesn't. The
  /// whole subtree is drawn as one layer through it.
  pub fn transform(&self) -> Option<Affine> {
    self.node.transform
  }

  /// The node's 3D planar projection, when its style sets `rotate_x`,
  /// `rotate_y`, `translate_z` or `transform_3d`. Mutually exclusive with
  /// [`transform`](Self::transform).
  pub fn projective(&self) -> Option<Projective> {
    self.node.projective
  }

  /// A number that changes whenever anything the node and everything
  /// inside it draw changes, but for the node's own opacity and
  /// transform: a style, its own or one its text inherits, text shaped
  /// again, a picture or frame coming in, a child added, removed or
  /// moved, a scroll, a hover. A renderer that kept the node's layer may
  /// blend it in again while this stays the same. What only the renderer
  /// knows, such as its icon theme, it tracks itself.
  pub fn revision(&self) -> u64 {
    self.node.revision
  }

  /// The style in effect, with a button's hover and pressed styles laid
  /// over its own. Inherited fields aren't filled in;
  /// [`TextView::color`] has the color text is drawn in.
  pub fn style(&self) -> Style {
    *self.node.shown_style()
  }

  /// The region the node and everything inside it show within, in its
  /// own logical pixels from its rectangle's top-left corner, from
  /// `mask_region`. Draw nothing outside it or outside the rectangle.
  pub fn mask_region(&self) -> Option<&'a Region> {
    self.node.mask_region.as_ref()
  }

  /// The children, in drawing order: by their style's `z`, lowest
  /// first, then by center depth if the parent enables it, and in child
  /// order where those are equal.
  pub fn children(&self) -> impl Iterator<Item = NodeView<'a>> + 'a {
    let tree = self.tree;
    tree
      .drawn_children(self.id)
      .into_iter()
      .filter_map(move |id| NodeView::new(tree, id))
  }

  /// Whether the node cuts its children to the inside of its border: a
  /// clipping style or a scroll view.
  pub fn clips(&self) -> bool {
    self.node.clips()
  }

  /// A scroll view's first scroll bar handle and the style to draw it
  /// with, over its children, while it shows one. See
  /// [`scroll_bars`](Self::scroll_bars) for a view that scrolls both ways.
  pub fn scroll_bar(&self) -> Option<(Rect, Style)> {
    self.scroll_bars().next()
  }

  /// A scroll view's scroll bar handles, one an axis it shows a bar
  /// along, and the style to draw them with, over its children.
  pub fn scroll_bars(&self) -> impl Iterator<Item = (Rect, Style)> + 'a {
    let scroll = match &self.node.kind {
      NodeKind::Scroll(scroll) => Some(&**scroll),
      _ => None,
    };
    scroll.into_iter().flat_map(|scroll| {
      scroll
        .axes
        .iter()
        .filter_map(|axis| Some((axis.handle?.1, scroll.bar?)))
    })
  }

  /// What the node draws besides its background and border.
  pub fn content(&self) -> Content<'a> {
    match &self.node.kind {
      NodeKind::Text(text) => {
        let (color, underline, strikethrough) = self.inherited_look();
        Content::Text(TextView {
          text,
          color,
          underline,
          strikethrough,
          selected: None,
        })
      }
      NodeKind::Icon(icon) => match &icon.source {
        Some(source) => Content::Icon(IconView {
          source,
          fallback: icon.fallback.as_ref(),
          rect: icon_rect(self.node.content, icon.size),
          tint: icon.tint,
        }),
        None => Content::None,
      },
      NodeKind::Input(input) => {
        let (color, underline, strikethrough) = self.inherited_look();
        let color = if input.showing_placeholder() {
          Color::rgba(color.r, color.g, color.b, color.a / 2)
        } else {
          color
        };
        // The selected glyphs, between two cursors of the buffer.
        let selected = match (input.focused, input.selected_text_color) {
          (true, Some(selected)) => input.shown_selection().map(|range| {
            let at = |index| {
              let cursor = cursor_at(&input.text.buffer, index);
              (cursor.line, cursor.index)
            };
            (at(range.start), at(range.end), selected)
          }),
          _ => None,
        };
        Content::Input(InputView {
          text: TextView {
            text: &input.text,
            color,
            underline,
            strikethrough,
            selected,
          },
          selection_color: input.selection_color.unwrap_or(Color::rgba(
            color.r,
            color.g,
            color.b,
            color.a / 3,
          )),
          // An input method may ask for no caret while it composes.
          caret: (input.focused
            && !matches!(&input.preedit, Some(preedit) if preedit.cursor.is_none()))
          .then_some(input.caret),
          selection: if input.focused { &input.selection } else { &[] },
          area: input.area,
          underline: &input.underline,
        })
      }
      // A preload image only loads its picture.
      NodeKind::Image(image) if !image.preload => {
        self.image().map_or(Content::None, Content::Image)
      }
      NodeKind::Capture(capture) => capture
        .view(self.node.content)
        .map_or(Content::None, Content::Capture),
      NodeKind::Canvas(canvas) => Content::Canvas(CanvasView {
        ops: &canvas.ops,
        rect: self.node.rect.unwrap_or_default(),
      }),
      NodeKind::Shader(shader) => Content::Shader(ShaderView {
        id: u64::from(self.id),
        rect: self.node.rect.unwrap_or_default(),
        wgsl: &shader.wgsl,
        time: shader.time,
        progress: shader.progress,
        params: shader.params,
        params2: shader.params2,
        color: shader.color,
        color2: shader.color2,
        image: shader.image.as_ref(),
        image2: shader.image2.as_ref(),
        capture: shader
          .capture
          .as_ref()
          .and_then(|capture| capture.view(self.node.rect.unwrap_or_default())),
      }),
      _ => Content::None,
    }
  }

  /// What a screencopy view's frame is drawn through, for the renderer.
  /// It isn't in [`CaptureView`], since a new field there would break 1.x.
  #[doc(hidden)]
  pub fn capture_filters(&self) -> ImageFilters {
    match &self.node.kind {
      NodeKind::Capture(capture) => capture.filters,
      _ => ImageFilters::new(),
    }
  }

  /// The picture an image node shows, drawn or preloaded.
  fn image(&self) -> Option<ImageView<'a>> {
    let NodeKind::Image(image) = &self.node.kind else {
      return None;
    };
    Some(ImageView {
      id: image.id,
      source: image.source.as_ref()?,
      rect: centered(self.node.content, image.width, image.height),
      fit: image.fit,
      filters: image.filters,
      playing: image.playing,
      transition: image.transition,
      leaving: image
        .leaving
        .as_ref()
        .map(|leaving| (&leaving.source, leaving.t)),
      preload: image.preload,
    })
  }

  /// The color, underline and strikethrough of the node's text: each from
  /// the nearest node, starting with this one, whose style sets it.
  fn inherited_look(&self) -> (Color, bool, bool) {
    let (mut color, mut underline, mut strikethrough) = (None, None, None);
    let mut id = Some(self.id);
    while let Some(node) = id.and_then(|id| self.tree.node(id))
      && (color.is_none() || underline.is_none() || strikethrough.is_none())
    {
      let style = node.shown_style();
      color = color.or(style.color);
      underline = underline.or(style.underline);
      strikethrough = strikethrough.or(style.strikethrough);
      id = id.and_then(|id| self.tree.taffy.parent(id));
    }
    (
      color.unwrap_or(DEFAULT_TEXT_COLOR),
      underline.unwrap_or(false),
      strikethrough.unwrap_or(false),
    )
  }
}

/// What a node draws besides its background and border.
pub enum Content<'a> {
  /// Nothing.
  None,
  /// Text.
  Text(TextView<'a>),
  /// An icon.
  Icon(IconView<'a>),
  /// An image.
  Image(ImageView<'a>),
  /// A screencopy view's frame.
  Capture(CaptureView<'a>),
  /// A text field.
  Input(InputView<'a>),
  /// A canvas's drawing.
  Canvas(CanvasView<'a>),
  /// A custom WGSL fragment shader.
  Shader(ShaderView<'a>),
}

/// A custom WGSL fragment shader, ready to draw into `rect` with its style's
/// rounded corners.
pub struct ShaderView<'a> {
  /// Stable node id for GPU texture reuse across frames.
  pub id: u64,
  /// Where: the shader widget's rectangle in logical pixels.
  pub rect: Rect,
  /// Fragment body defining `fn shade(uv: vec2<f32>) -> vec4<f32>`.
  pub wgsl: &'a str,
  /// Uniform `u.time`.
  pub time: f32,
  /// Uniform `u.progress`.
  pub progress: f32,
  /// Uniform `u.params`.
  pub params: [f32; 4],
  /// Uniform `u.params2`.
  pub params2: [f32; 4],
  /// Uniform `u.color`.
  pub color: Color,
  /// Uniform `u.color2`.
  pub color2: Color,
  /// Optional texture bound as `tex0`.
  pub image: Option<&'a IconSource>,
  /// Optional texture bound as `tex1`.
  pub image2: Option<&'a IconSource>,
  /// Optional captured texture bound as `tex0` ahead of `image`.
  pub capture: Option<CaptureView<'a>>,
}

/// A canvas's drawing, ready to draw: each op in order, in logical pixels
/// from the corner of `rect`, cut to it and its style's rounded corners.
pub struct CanvasView<'a> {
  /// What the paint closure drew at its last run that didn't panic.
  pub ops: &'a [CanvasOp],
  /// Where: the canvas's rectangle.
  pub rect: Rect,
}

/// A text field, ready to draw: the selection behind the text, then the
/// text, then the caret.
pub struct InputView<'a> {
  /// What the field shows; a placeholder comes in half its color.
  pub text: TextView<'a>,
  /// The caret, while the field has the keyboard.
  pub caret: Option<Rect>,
  /// The selection, while the field has the keyboard: one span, or more
  /// where right-to-left and left-to-right text mix.
  pub selection: &'a [Rect],
  /// The color to draw the selection in: the field's own, or a third of
  /// the text's alpha.
  pub selection_color: Color,
  /// The content box everything is cut to.
  pub area: Rect,
  /// The line under text an input method is composing.
  pub underline: &'a [Rect],
}

/// Laid-out text, ready to draw. Lines can stick out of the node's
/// rectangle when it is too small for them; draw them unclipped, as CSS
/// does. The window's damage covers them.
pub struct TextView<'a> {
  text: &'a TextNode,
  color: Color,
  underline: bool,
  strikethrough: bool,
  /// From which line and byte to which the glyphs take a field's
  /// selected text color, and the color.
  selected: Option<(Place, Place, Color)>,
}

/// A buffer line and a byte in it.
type Place = (usize, usize);

impl<'a> TextView<'a> {
  /// The text itself.
  pub fn content(&self) -> &'a str {
    &self.text.content
  }

  /// The cosmic-text buffer layout measured, for drawing glyphs from.
  pub fn buffer(&self) -> &'a Buffer {
    &self.text.buffer
  }

  /// The lines to draw: the buffer's lines, at most `max_lines`. Glyph
  /// positions are relative to [`origin`](Self::origin).
  pub fn runs(&self) -> impl Iterator<Item = TextRun<'a>> + 'a {
    self.text.runs()
  }

  /// The top-left corner of the first line, in window coordinates.
  pub fn origin(&self) -> Point {
    self.text.origin
  }

  /// The color to draw in, inherited if the text's own style doesn't set
  /// one.
  pub fn color(&self) -> Color {
    self.color
  }

  /// The hinting mode this text was shaped with.
  pub fn hinting(&self) -> crate::style::TextHinting {
    self.text.hinting
  }

  /// The span of a rich text that `glyph`, on the run of buffer line
  /// `line`, belongs to, if any. The ellipsis belongs to none, though
  /// cosmic-text gives it the first span's color.
  pub fn span(&self, line: usize, glyph: &LayoutGlyph) -> Option<&'a Span> {
    let index = self.text.glyph_span(line, glyph)?;
    self.text.spans.get(index)
  }

  /// Whether `glyph`, on the run of buffer line `line`, belongs to a
  /// link drawn lit, because the pointer is over it or the keyboard focus
  /// is on it: underlined, and in
  /// [`link_hover_color`](Self::link_hover_color) if the text has one.
  pub fn glyph_lit(&self, line: usize, glyph: &LayoutGlyph) -> bool {
    let text = self.text;
    (text.hovered_link.is_some() || text.focused_link.is_some())
      && text
        .glyph_span(line, glyph)
        .is_some_and(|index| text.lit(index))
  }

  /// The color a lit link is drawn in; without one it keeps its own.
  pub fn link_hover_color(&self) -> Option<Color> {
    self.text.link_hover_color
  }

  /// The color `glyph`, on the run of buffer line `line`, is drawn in
  /// because it is selected in a field with a selected text color, over
  /// any span or link color.
  pub fn selected_color(&self, line: usize, glyph: &LayoutGlyph) -> Option<Color> {
    let (start, end, color) = self.selected?;
    let at = (line, glyph.start);
    (start <= at && at < end).then_some(color)
  }

  /// Whether to draw a line under the glyphs, in the text's color.
  pub fn underline(&self) -> bool {
    self.underline
  }

  /// Whether to draw a line through the glyphs, in the text's color.
  pub fn strikethrough(&self) -> bool {
    self.strikethrough
  }

  /// Where a selectable text's selection shows, in window coordinates,
  /// to be drawn behind it: a rectangle for each line it covers, or more
  /// where right-to-left and left-to-right text mix.
  pub fn selection(&self) -> Vec<Rect> {
    text_selection(self.text).map_or_else(Vec::new, |range| highlights(self.text, range))
  }
}

/// An icon, ready to draw.
pub struct IconView<'a> {
  /// What to show.
  pub source: &'a IconSource,
  /// What to show when `source` can't be loaded.
  pub fallback: Option<&'a IconSource>,
  /// Where: a square of the icon's size, centered in the node.
  pub rect: Rect,
  /// The color its pixels are painted in, keeping their alpha.
  pub tint: Option<Color>,
}

/// An image, ready to draw.
pub struct ImageView<'a> {
  /// Names the image, so a renderer can keep a GIF's playback and the
  /// platform repaint it with [`Window::repaint_image`](crate::Window::repaint_image).
  pub id: u64,
  /// What to show: a file, an icon name looked up in the theme at the
  /// box's larger side, or raw pixels.
  pub source: &'a IconSource,
  /// Where: a box of the image's size, centered in the node.
  pub rect: Rect,
  /// How the picture fills the box.
  pub fit: Fit,
  /// What the picture is drawn through.
  pub filters: ImageFilters,
  /// Whether a GIF plays; paused, it stays on its frame.
  pub playing: bool,
  /// How a new source comes in. With one other than none, a source that
  /// can't be loaded shows the last one that could.
  pub transition: ImageTransition,
  /// While a transition runs: the source it leaves and how far along it is,
  /// eased, from 0 (all old) to 1 (all new); an easing that overshoots
  /// may stray past either end.
  pub leaving: Option<(&'a IconSource, f32)>,
  /// Whether the image only loads its picture, at this rect's size,
  /// taking no room and drawing nothing, from
  /// [`Image::preload`](crate::Image::preload).
  pub preload: bool,
}

/// A screencopy view's or shader input's frame, ready to draw.
pub struct CaptureView<'a> {
  /// Names the view, so a cache can keep its frame scaled to its box.
  pub id: u64,
  /// The frame last captured.
  pub frame: &'a CaptureFrame,
  /// Where: the view's content box.
  pub rect: Rect,
  /// How the frame fills the box.
  pub fit: Fit,
  /// The part of the frame shown, in the source's logical pixels; `None`
  /// for all of it.
  pub crop: Option<Rect>,
}
