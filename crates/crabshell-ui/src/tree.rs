//! A window's tree of nodes: turning elements into nodes, applying property
//! changes, and recording what needs layout and what needs repainting.
//!
//! The nodes live in taffy's tree, each carrying a [`Node`] as its context,
//! so taffy's parent and child links are the only ones.
//!
//! The tree sits in an `Rc<RefCell<..>>` that the [`Window`](crate::Window)
//! owns. Effects reach it through a `Weak`, so they never keep a dropped
//! window alive. It is never borrowed while user code runs: closures run
//! before the borrow and handlers after it, and user closures and values
//! live in the reactive runtime rather than here, so the runtime drops them.

use std::borrow::Cow;
use std::cell::{Cell, RefCell, RefMut};
use std::collections::HashSet;
use std::rc::{Rc, Weak};
use std::time::Instant;

use crabshell_reactive::Signal;
use taffy::TaffyTree;

use crate::access::Accessibility;
use crate::animation::{self, SpringMotion, Transition};
use crate::canvas::CanvasNode;
use crate::cx::{Anchor, Cx};
use crate::floating::FloatingState;
use crate::geometry::{Affine, Point, Projective, Rect, Size};
use crate::image::{ImageTransition, Leaving};
use crate::input::{CursorShape, DragValue, Handlers, Pointer};
use crate::keyboard::{Clipboard, Keyboard};
use crate::keyed::KeyedSlot;
use crate::natural::Natural;
use crate::prop::{IntoProp, Prop, PropKind};
use crate::region::Region;
use crate::screencopy::CaptureNode;
use crate::scroll::PIXELS_PER_NOTCH;
use crate::scrolling::Motion;
use crate::style::{Color, Padding, Property, Style};
use crate::text::TextNode;
use crate::text_input::InputNode;
use crate::timer::Timer;
use crate::widgets::{
  Align, Element, ElementChild, ElementKind, Fit, GridProps, IconSource, ImageFilters, Justify,
  Measure,
};
use crate::window::{
  Anchors, DEFAULT_NAMESPACE, Hints, KeyboardFocus, Layer, Margins, Output, PanelWindow, Window,
};

pub(crate) type NodeId = taffy::NodeId;

pub(crate) struct Tree {
  /// This tree, for effects to reach without keeping it alive.
  pub(crate) this: Weak<RefCell<Tree>>,
  pub(crate) taffy: TaffyTree<Node>,
  pub(crate) root: NodeId,
  pub(crate) output: Output,
  pub(crate) surface: Surface,
  /// The size the compositor gave the window.
  pub(crate) size: Size,
  pub(crate) needs_layout: bool,
  /// How many nodes layouts gave taffy a style for, for tests.
  #[cfg(test)]
  pub(crate) synced: usize,
  /// [`fonts_added`](crate::text::fonts_added) at the last layout.
  pub(crate) fonts_added: u64,
  /// A transform changed, so where things are drawn is worked out again,
  /// without laying anything out.
  pub(crate) needs_place: bool,
  /// A scroll offset changed, so the placing that follows moves content
  /// under the pointer and hovers again.
  pub(crate) scrolled: bool,
  /// Areas to repaint, gathered since the renderer last took them.
  pub(crate) damage: Vec<Rect>,
  /// Counts the changes to what nodes draw, for their `revision`.
  pub(crate) revision: u64,
  pub(crate) pointer: Pointer,
  pub(crate) keyboard: Keyboard,
  /// Popups its widgets opened, until the platform takes them.
  pub(crate) popups: Vec<Window>,
  /// Set for a popup's own tree.
  pub(crate) popup: Option<PopupState>,
  /// Set for a floating window's own tree.
  pub(crate) floating: Option<FloatingState>,
  /// The screencopy views, in the order they were built.
  pub(crate) captures: Vec<NodeId>,
  /// The images, for the platform to repaint a GIF's next frame by id.
  pub(crate) images: Vec<NodeId>,
  /// Rectangles the last layout moved, for the window to write to their
  /// widgets' `geometry` signals once the tree is released.
  pub(crate) geometry: Vec<(Signal<Rect>, Rect)>,
  /// Texts' `overflows` signals to write once the tree is released.
  pub(crate) overflows: Vec<(Signal<bool>, bool)>,
  /// The sizes to tell widgets' `measure` once the tree is released.
  pub(crate) measured: Vec<(Measure, Size)>,
  /// The widgets with a `measured` signal.
  pub(crate) naturals: Vec<Natural>,
  /// The focused field changed, so the next layout scrolls the views
  /// around it to show its caret.
  pub(crate) reveal: Option<NodeId>,
  /// Scroll offsets that showing a caret moved, for the window to write
  /// to the views' signals once the tree is released.
  pub(crate) offsets: Vec<(Signal<f32>, f32)>,
  /// Scroll views whose `ensure_visible` changed, for the next placing to
  /// scroll, each with whether it was drawn then and so may glide.
  pub(crate) revealing: Vec<(NodeId, bool)>,
  /// Widgets shown again since the last layout, which gives the focus to
  /// a field in them that asks for it.
  pub(crate) shown_since_layout: Vec<NodeId>,
  /// What the platform should do with the primary selection, from the
  /// last pointer button or key.
  pub(crate) primary: Option<Clipboard>,
  /// The screen readers' registry and this window's number in it.
  pub(crate) access: Option<(Rc<Accessibility>, u32)>,
}

/// What only a popup's tree has.
pub(crate) struct PopupState {
  /// The widget it opened from, in a panel or another popup.
  pub(crate) opener: Rc<Anchor>,
  /// `close_popup` asked for it to close.
  pub(crate) close: bool,
  /// Lives under the popup's owner, so it is gone once the widget that
  /// opened the popup is.
  pub(crate) alive: Signal<()>,
  /// Where it goes, as the config set it.
  pub(crate) placement: crate::popup::Placement,
  /// The rectangle its config's `anchor` gives, in place of the widget's.
  pub(crate) anchor: Option<Rect>,
  /// Runs once as the popup's window goes.
  pub(crate) on_close: Option<Box<dyn FnOnce()>>,
  /// The size its content wanted at the last layout.
  pub(crate) wanted: Size,
  /// The size the compositor shrank it to, which it is laid out within.
  pub(crate) limit: Option<Size>,
}

pub(crate) struct Node {
  /// The widget type, such as `"Row"`.
  pub(crate) name: &'static str,
  /// The widget path, such as `PanelWindow[DP-1]/Row/Button[2]`, for log
  /// lines.
  pub(crate) path: Rc<str>,
  /// The context of the widget's own owner.
  pub(crate) cx: Cx,
  pub(crate) style: Style,
  pub(crate) kind: NodeKind,
  /// The children in order, grouped by the call that added them: one node
  /// per `child`, any number per `children_keyed`.
  pub(crate) groups: Vec<Vec<NodeId>>,
  /// The number the next child's path gets: how many children a row,
  /// column or stack has created so far, single or keyed. Never reused, so
  /// no two children share a path.
  pub(crate) next_child: usize,
  /// The rectangle from the last layout, in window coordinates. `None`
  /// until the first.
  pub(crate) rect: Option<Rect>,
  /// `rect` without padding.
  pub(crate) content: Rect,
  /// What the node draws: `rect`, and text or an icon that overflows it.
  pub(crate) painted: Rect,
  /// `painted` together with every descendant's, moved by the node's own
  /// transform into its parent's coordinates.
  pub(crate) bounds: Rect,
  /// `painted` together with every descendant's, in the node's own
  /// coordinates, before its transform: what a transformed layer holds.
  pub(crate) inner_bounds: Rect,
  /// `bounds` in window coordinates, through every transform around it.
  pub(crate) window_bounds: Rect,
  /// `painted` in window coordinates.
  pub(crate) window_painted: Rect,
  /// What the node drew itself at the last layout, in window coordinates:
  /// `window_painted` if it has a background, a border, text or an icon,
  /// and nothing otherwise. Moving or resizing it repaints only this,
  /// since its children report their own; a spacer that grows repaints
  /// nothing.
  pub(crate) drawn: Rect,
  /// Its style's 2D transform at the last layout, from its own coordinates
  /// into its parent's.
  pub(crate) transform: Option<Affine>,
  /// Its style's 3D planar projection at the last layout (mutually exclusive
  /// with `transform`).
  pub(crate) projective: Option<Projective>,
  /// Whether its style clipped its children at the last layout.
  pub(crate) clips: bool,
  /// Whether it cast a content shadow at the last layout.
  pub(crate) casts: bool,
  /// Whether nothing around it, its own style included, turned, scaled
  /// or cast a content shadow from it at the last layout, so a part of
  /// `rect` is drawn where it is.
  pub(crate) plain: bool,
  /// Whether a content shadow it couldn't cast was logged.
  pub(crate) shadow_refused: bool,
  /// Whether a `rotate_layout` it can't take was logged.
  pub(crate) turn_refused: bool,
  /// A style change fading in, and the count of fades started, which
  /// tells a fade's clock step whether it was replaced.
  /// Boxed: its styles and runs take 3 KB, and few nodes fade at once.
  pub(crate) fade: Option<Box<Fade>>,
  pub(crate) fades: u64,
  /// A layout property changed, so the node is repainted after the next
  /// layout even if it doesn't move.
  pub(crate) changed: bool,
  /// Shown, rather than taken out of the layout with everything in it.
  pub(crate) visible: bool,
  /// A keyed list's change asked it to slide over this from where it is
  /// drawn, once the next layout says where it goes.
  pub(crate) slide: Option<Transition>,
  /// How far from its laid-out place a slide draws it, in its parent's
  /// coordinates, and the count of slides started, which tells a slide's
  /// clock step whether it was replaced.
  pub(crate) displace: Point,
  pub(crate) slides: u64,
  /// The slide under way on a spring, in its parent's coordinates, so the
  /// next one carries its speed on.
  pub(crate) glide: Option<Box<SpringMotion>>,
  /// Written with `rect` when a layout changes it.
  pub(crate) geometry: Option<Signal<Rect>>,
  /// What `geometry` was last written, so a layout that moves nothing
  /// writes nothing.
  pub(crate) written: Option<Rect>,
  /// Written with where the node is drawn, through every transform, when
  /// a layout or a placing changes it.
  pub(crate) mapped: Option<Signal<Rect>>,
  /// What `mapped` was last written.
  pub(crate) mapped_written: Option<Rect>,
  /// Told the size after a layout that changes it.
  pub(crate) measure: Option<Measure>,
  /// The size `measure` was last told.
  pub(crate) measured: Option<Size>,
  /// What a screen reader calls it, when a config named it.
  pub(crate) accessible_name: Option<String>,
  /// Where it and everything inside it show, in its own logical pixels.
  pub(crate) mask_region: Option<Region>,
  /// The tree's `revision` when what it and everything inside it draw
  /// last changed, but for its own opacity and transform.
  pub(crate) revision: u64,
}

pub(crate) enum NodeKind {
  /// The `PanelWindow` itself.
  Root,
  Flex(Flex),
  Grid(GridNode),
  Stack,
  Spacer,
  Text(Box<TextNode>),
  Icon(IconNode),
  Image(ImageNode),
  Capture(CaptureNode),
  Canvas(CanvasNode),
  Shader(crate::shader::ShaderNode),
  // Boxed: its scroll bar's style makes it large.
  Scroll(Box<ScrollNode>),
  Input(Box<InputNode>),
  // Boxed: its three styles make it the largest by far.
  Button(Box<ButtonNode>),
}

pub(crate) struct Flex {
  pub(crate) column: bool,
  pub(crate) grow: bool,
  pub(crate) wrap: bool,
  pub(crate) reverse: bool,
  pub(crate) gap: u32,
  pub(crate) padding_vertical: Option<u32>,
  pub(crate) padding_horizontal: Option<u32>,
  pub(crate) align: Align,
  pub(crate) justify: Justify,
}

pub(crate) struct GridNode {
  pub(crate) columns: u32,
  pub(crate) gap: u32,
  pub(crate) row_gap: Option<u32>,
  pub(crate) column_gap: Option<u32>,
  pub(crate) padding_vertical: Option<u32>,
  pub(crate) padding_horizontal: Option<u32>,
}

pub(crate) struct ScrollNode {
  /// The main axis, down or across in a horizontal view, then the
  /// sideways one of a view that scrolls both ways.
  pub(crate) axes: [Axis; 2],
  /// Scrolls along x, with its child at full width.
  pub(crate) horizontal: bool,
  /// Scrolls down and across, with its child at its full size.
  pub(crate) both: bool,
  /// The scroll bar's style, when it has one.
  pub(crate) bar: Option<Style>,
  /// A touchpad fling and a dragged child's release keep it moving.
  pub(crate) kinetic: bool,
  /// A touchpad, drag or fling may go past either end.
  pub(crate) overshoots: bool,
  /// A mouse's left button drags the child, as a finger does.
  pub(crate) mouse_drag: bool,
  /// What a list moved the offset by since a motion last looked.
  pub(crate) shifts: Option<Rc<Cell<f32>>>,
  /// Told whether the view is moving.
  pub(crate) moving: Option<Rc<Cell<bool>>>,
  /// The timers that page again while the bar's track is held: the
  /// first wait, then the repeat.
  pub(crate) repeat: Option<(Timer, Timer)>,
  /// What `ensure_visible` and a wheel's notch glide over.
  pub(crate) transition: Transition,
  /// Logical pixels a wheel's notch scrolls.
  pub(crate) wheel_step: f32,
  /// The rectangle of the child kept in view, in its own coordinates.
  pub(crate) reveal: Option<Rect>,
}

/// One way a scroll view scrolls.
pub(crate) struct Axis {
  /// Written by scrolling, read for the offset.
  pub(crate) signal: Signal<f32>,
  /// The offset asked for; placing shows it clamped to the content.
  pub(crate) offset: f32,
  /// The offset shown at the last placing.
  pub(crate) shown: f32,
  /// How far the child can scroll, from the last placing.
  pub(crate) most: f32,
  /// The box's length along the axis at the last placing.
  pub(crate) length: f32,
  /// Runs along x.
  pub(crate) horizontal: bool,
  /// The bar's track and handle from the last placing, in the node's own
  /// coordinates, while the child is longer than the box.
  pub(crate) handle: Option<(Rect, Rect)>,
  /// How far past an end the child is shown, in logical pixels: below 0
  /// before the start, above it past the end.
  pub(crate) overshoot: f32,
  pub(crate) motion: Motion,
}

impl Axis {
  fn new(signal: Signal<f32>, horizontal: bool) -> Axis {
    Axis {
      signal,
      offset: 0.0,
      shown: 0.0,
      most: 0.0,
      length: 0.0,
      horizontal,
      handle: None,
      overshoot: 0.0,
      motion: Motion::default(),
    }
  }
}

impl ScrollNode {
  /// The axes it scrolls along: the main one, and the sideways one too
  /// while it scrolls both ways.
  pub(crate) fn active(&self) -> &[Axis] {
    &self.axes[..1 + usize::from(self.both)]
  }

  pub(crate) fn active_mut(&mut self) -> &mut [Axis] {
    &mut self.axes[..1 + usize::from(self.both)]
  }

  /// Points each axis its way: both ways, the main one runs down.
  pub(crate) fn orient(&mut self) {
    let across = self.horizontal && !self.both;
    self.axes[0].horizontal = across;
    self.axes[1].horizontal = !across;
  }
}

pub(crate) struct ImageNode {
  /// Names the image for the renderer's playback of a GIF and the
  /// platform's repaint of its next frame.
  pub(crate) id: u64,
  pub(crate) source: Option<IconSource>,
  pub(crate) width: u32,
  pub(crate) height: u32,
  pub(crate) fit: Fit,
  pub(crate) filters: ImageFilters,
  /// Bitmask of `ImageFilters` fields set by individual filter props after
  /// `Image::filters`, so reactive updates to `filters` preserve them.
  pub(crate) filter_overrides: u16,
  pub(crate) playing: bool,
  pub(crate) transition: ImageTransition,
  /// The picture a running transition leaves.
  pub(crate) leaving: Option<Leaving>,
  /// Shared play generation for the active transition, allocated lazily on
  /// first transition so replaced or dropped delays cancel immediately.
  pub(crate) play: Option<Rc<Cell<u64>>>,
  /// Whether it only loads its picture, from `Image::preload`.
  pub(crate) preload: bool,
}

pub(crate) struct IconNode {
  /// `None` until the icon's binding first runs.
  pub(crate) source: Option<IconSource>,
  pub(crate) fallback: Option<IconSource>,
  pub(crate) size: u32,
  pub(crate) tint: Option<Color>,
}

pub(crate) struct ButtonNode {
  /// The state styles set, boxed as most buttons leave one out.
  pub(crate) hover_style: Option<Box<Style>>,
  pub(crate) pressed_style: Option<Box<Style>>,
  pub(crate) focus_style: Option<Box<Style>>,
  /// Kept in the reactive runtime, which drops the user's closures when
  /// the button's owner goes.
  pub(crate) handlers: Signal<Handlers>,
  /// Written while the pointer is over the button or inside it.
  pub(crate) hover_signal: Option<Signal<bool>>,
  /// Written while a left press on the button is held.
  pub(crate) pressed_signal: Option<Signal<bool>>,
  /// Written with where the pointer is while it is over the button or
  /// dragging it.
  pub(crate) position_signal: Option<Signal<Option<Point>>>,
  /// What a drag of it carries, kept in the reactive runtime as the
  /// handlers are.
  pub(crate) drag_data: Option<Signal<Option<DragValue>>>,
  /// Written while a drag it would take a drop from is over it.
  pub(crate) drop_hovered: Option<Signal<bool>>,
  /// The range of the slider it is the body of.
  pub(crate) value: Option<crate::slider::Range>,
  /// Off, the pointer passes through it and Tab skips it.
  pub(crate) enabled: bool,
  /// The cursor over it.
  pub(crate) cursor: CursorShape,
  /// Its long press, made the first time it is held.
  pub(crate) long_press: Option<Timer>,
  pub(crate) hovered: bool,
  pub(crate) pressed: bool,
  /// Focused while its window has the keyboard.
  pub(crate) focused: bool,
}

/// The layer-surface settings of the window.
pub(crate) struct Surface {
  pub(crate) anchors: Anchors,
  pub(crate) width: u32,
  pub(crate) height: u32,
  /// Whether sides left at 0 (and not anchored across) fit their content.
  pub(crate) fit_content: bool,
  /// The content-fitted size in logical pixels from the last layout.
  pub(crate) fitted: (u32, u32),
  pub(crate) exclusive_zone: Option<i32>,
  pub(crate) layer: Layer,
  pub(crate) margins: Margins,
  pub(crate) keyboard_focus: KeyboardFocus,
  pub(crate) namespace: String,
  pub(crate) mask: Option<Region>,
  /// Whether a `mask` of `None` is what the content draws rather than
  /// the whole window.
  pub(crate) mask_content: bool,
  /// Whether a panel wants a surface: visible, or moving out.
  pub(crate) mapped: bool,
  /// Written by the platform: whether the compositor shows the panel.
  pub(crate) shown: Option<Signal<bool>>,
  /// A panel's or floating window's blur region.
  pub(crate) blur: Option<Region>,
  /// The renderer the window asks for; `None` takes the shell's.
  pub(crate) renderer: Option<crate::RenderBackend>,
  /// Whether a panel or floating window keeps the screen from idling.
  pub(crate) inhibit_idle: bool,
  /// Whether it takes the compositor's shortcuts while it has the keys.
  pub(crate) inhibit_shortcuts: bool,
  /// Written by the platform: whether the compositor honors that.
  pub(crate) shortcuts_inhibited: Option<Signal<bool>>,
  /// Shared by the windows in one focus grab.
  pub(crate) focus_grab: Option<Signal<bool>>,
  /// The opacity the compositor shows the window at, within 0 to 1.
  pub(crate) compositor_opacity: f32,
  /// Whether a value outside 0 to 1 was logged, which happens once.
  pub(crate) opacity_logged: bool,
  /// The part the compositor is told holds anything to see.
  pub(crate) visible_mask: Option<Region>,
  /// A panel's place on its output, from its `position` signal.
  pub(crate) position: Option<Point>,
  pub(crate) position_signal: Option<Signal<Point>>,
  /// Its output's logical size, as the platform last said.
  pub(crate) bounds: Option<Size>,
  /// Where a panel being dragged has got to, in fractions of a pixel.
  pub(crate) moving: Option<Point>,
  /// Something changed since the platform last read the settings.
  pub(crate) changed: bool,
}

impl Default for Surface {
  fn default() -> Surface {
    Surface {
      anchors: Anchors::NONE,
      width: 0,
      height: 0,
      fit_content: false,
      fitted: (0, 0),
      exclusive_zone: None,
      layer: Layer::Top,
      margins: Margins::default(),
      keyboard_focus: KeyboardFocus::None,
      namespace: String::from(DEFAULT_NAMESPACE),
      mask: None,
      mask_content: false,
      mapped: true,
      shown: None,
      blur: None,
      renderer: None,
      inhibit_idle: false,
      inhibit_shortcuts: false,
      shortcuts_inhibited: None,
      focus_grab: None,
      compositor_opacity: 1.0,
      opacity_logged: false,
      visible_mask: None,
      position: None,
      position_signal: None,
      bounds: None,
      moving: None,
      changed: false,
    }
  }
}

/// A style change fading in from `from`, each [`Property`] on its own
/// run, by its position in the list; one at rest has none.
pub(crate) struct Fade {
  pub(crate) from: Style,
  pub(crate) runs: [Option<Run>; Property::COUNT],
  pub(crate) generation: u64,
}

/// One property's fade: when it began, unset until the clock's first
/// tick, over what, and how far it has gone, eased. One on a spring moves
/// its group's numbers instead, and stays at 1.
pub(crate) struct Run {
  start: Option<Instant>,
  transition: Transition,
  t: f32,
  spring: Option<(SpringMotion, Vec<f32>)>,
}

impl Run {
  /// A fade of `property` over `transition` from `from` to `to`, carrying
  /// on the speed of `before`, the spring it interrupts, on a spring.
  fn new(
    property: Property,
    transition: Transition,
    from: &Style,
    to: &Style,
    before: Option<SpringMotion>,
  ) -> Run {
    let spring = transition.spring.and_then(|spring| {
      // Each end as a fade sees it: a field only one sets is cleared.
      let (mut at, mut goal) = (Vec::new(), Vec::new());
      property.numbers(&from.lerp(to, [0.0; Property::COUNT]), &mut at);
      property.numbers(&from.lerp(to, [1.0; Property::COUNT]), &mut goal);
      let moves = at != goal || before.is_some();
      let fits = at.len() == goal.len() && at.iter().chain(&goal).all(|n| n.is_finite());
      let delay = std::time::Duration::from_millis(transition.delay.into());
      (moves && fits).then(|| (SpringMotion::new(spring, &at, &goal, delay, before), at))
    });
    Run {
      start: animation::start_time(),
      transition,
      t: if spring.is_some() { 1.0 } else { 0.0 },
      spring,
    }
  }
}

impl Fade {
  /// How far each property has gone; 1 for one at rest.
  fn progress(&self) -> [f32; Property::COUNT] {
    std::array::from_fn(|i| self.runs[i].as_ref().map_or(1.0, |run| run.t))
  }
}

/// What a property change invalidates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Change {
  None,
  Paint,
  /// A paint change that moves where the node is drawn: its old area is
  /// repainted now, and its new one once it is placed again.
  Place,
  Layout,
}

/// Borrows the tree for an effect or a pointer event.
pub(crate) fn borrow(tree: &RefCell<Tree>) -> RefMut<'_, Tree> {
  tree
    .try_borrow_mut()
    .expect("invariant: a window's tree is not borrowed while effects or handlers run")
}

impl Node {
  fn new(name: &'static str, path: Rc<str>, cx: Cx, kind: NodeKind) -> Node {
    Node {
      name,
      path,
      cx,
      style: Style::new(),
      kind,
      groups: Vec::new(),
      next_child: 0,
      rect: None,
      content: Rect::default(),
      painted: Rect::default(),
      bounds: Rect::default(),
      inner_bounds: Rect::default(),
      window_bounds: Rect::default(),
      window_painted: Rect::default(),
      drawn: Rect::default(),
      transform: None,
      projective: None,
      clips: false,
      casts: false,
      plain: false,
      shadow_refused: false,
      turn_refused: false,
      fade: None,
      fades: 0,
      changed: true,
      visible: true,
      slide: None,
      displace: Point::default(),
      slides: 0,
      glide: None,
      geometry: None,
      written: None,
      mapped: None,
      mapped_written: None,
      measure: None,
      measured: None,
      accessible_name: None,
      mask_region: None,
      revision: 0,
    }
  }

  /// The style in effect: a button's focus, hover and pressed styles laid
  /// over its own, in that order.
  pub(crate) fn effective_style(&self) -> Cow<'_, Style> {
    let mut style = Cow::Borrowed(&self.style);
    let NodeKind::Button(button) = &self.kind else {
      return style;
    };
    for (on, over) in [
      (button.focused, &button.focus_style),
      (button.hovered, &button.hover_style),
      (button.hovered && button.pressed, &button.pressed_style),
    ] {
      if let Some(over) = over.as_deref().filter(|_| on) {
        style = Cow::Owned(style.merge(*over));
      }
    }
    style
  }

  /// The style as drawn: the style in effect, or partway to it while a
  /// change fades in.
  pub(crate) fn shown_style(&self) -> Cow<'_, Style> {
    match &self.fade {
      Some(fade) => {
        let effective = self.effective_style();
        let mut shown = fade.from.lerp(&effective, fade.progress());
        for property in Property::ALL {
          match &fade.runs[property as usize] {
            // A group at rest shows its style exactly, not a rounding away.
            None => property.copy(&mut shown, &effective),
            Some(Run {
              spring: Some((_, numbers)),
              ..
            }) => shown = property.with_numbers(&shown, numbers),
            Some(_) => {}
          }
        }
        Cow::Owned(shown)
      }
      None => self.effective_style(),
    }
  }

  /// Whether the node cuts its children to the inside of its border: a
  /// clipping style or a scroll view.
  pub(crate) fn clips(&self) -> bool {
    self.effective_style().clips() || matches!(self.kind, NodeKind::Scroll(_) | NodeKind::Input(_))
  }

  /// Whether the node draws anything itself, in its style in effect. The
  /// window always does: its area is what a repaint clears.
  pub(crate) fn draws(&self) -> bool {
    let style = self.effective_style();
    matches!(
      self.kind,
      NodeKind::Root
        | NodeKind::Text(_)
        | NodeKind::Icon(_)
        | NodeKind::Image(_)
        | NodeKind::Capture(_)
        | NodeKind::Canvas(_)
        | NodeKind::Shader(_)
        | NodeKind::Input(_)
    ) || style.background.is_some()
      || style.gradient.is_some()
      || style.shadow.is_some()
      // A fade still shows what the style had.
      || self.fade.is_some()
      || style.border.is_some()
  }

  /// The padding in effect: a row's, column's or grid's own wins over its
  /// style's, on both sides of its axis.
  pub(crate) fn padding(&self) -> Padding {
    let style = self.effective_style().padding.unwrap_or_default();
    let (vertical, horizontal) = match &self.kind {
      NodeKind::Flex(flex) => (flex.padding_vertical, flex.padding_horizontal),
      NodeKind::Grid(grid) => (grid.padding_vertical, grid.padding_horizontal),
      _ => return style,
    };
    let (top, bottom) = vertical.map_or((style.top, style.bottom), |own| (own, own));
    let (left, right) = horizontal.map_or((style.left, style.right), |own| (own, own));
    Padding {
      top,
      right,
      bottom,
      left,
    }
  }
}

impl Tree {
  /// A tree holding only the window's root node, a `name` such as
  /// `"PanelWindow"`, owned by `cx`, which is anchored at the root.
  pub(crate) fn new(
    this: Weak<RefCell<Tree>>,
    name: &'static str,
    output: Output,
    cx: Cx,
    path: Rc<str>,
  ) -> Tree {
    let mut taffy = TaffyTree::new();
    // Rounded in `place` instead; see `layout::rounded`.
    taffy.disable_rounding();
    let anchor = cx.anchor.clone();
    let access = cx.service::<Accessibility>().map(|access| {
      let window = access.register(this.clone());
      (access, window)
    });
    let root = taffy
      .new_leaf_with_context(
        taffy::Style::default(),
        Node::new(name, path, cx, NodeKind::Root),
      )
      .expect("invariant: adding a leaf to taffy never fails");
    if let Some(anchor) = anchor {
      anchor.set(this.clone(), root);
    }
    Tree {
      this,
      taffy,
      root,
      output,
      surface: Surface::default(),
      size: Size::default(),
      needs_layout: true,
      #[cfg(test)]
      synced: 0,
      fonts_added: 0,
      needs_place: false,
      scrolled: false,
      damage: Vec::new(),
      revision: 0,
      pointer: Pointer::default(),
      keyboard: Keyboard::default(),
      popups: Vec::new(),
      popup: None,
      floating: None,
      captures: Vec::new(),
      images: Vec::new(),
      geometry: Vec::new(),
      overflows: Vec::new(),
      measured: Vec::new(),
      naturals: Vec::new(),
      reveal: None,
      offsets: Vec::new(),
      revealing: Vec::new(),
      shown_since_layout: Vec::new(),
      primary: None,
      access,
    }
  }

  pub(crate) fn node(&self, id: NodeId) -> Option<&Node> {
    self.taffy.get_node_context(id)
  }

  pub(crate) fn node_mut(&mut self, id: NodeId) -> Option<&mut Node> {
    self.taffy.get_node_context_mut(id)
  }

  /// Whether node `id` and every node above it are shown.
  pub(crate) fn shown(&self, id: NodeId) -> bool {
    let mut at = Some(id);
    while let Some(current) = at {
      if self.node(current).is_some_and(|node| !node.visible) {
        return false;
      }
      at = self.taffy.parent(current);
    }
    true
  }

  /// Whether node `id` or a node above it is drawn at opacity 0, as the
  /// renderer reads it, so nothing in it shows.
  pub(crate) fn transparent(&self, id: NodeId) -> bool {
    let mut at = Some(id);
    while let Some(current) = at {
      let opacity = self
        .node(current)
        .and_then(|node| node.shown_style().opacity);
      if opacity.is_some_and(|opacity| opacity <= 0.0) {
        return true;
      }
      at = self.taffy.parent(current);
    }
    false
  }

  /// Gives the focus to the first field in Tab order under `id`, just
  /// shown, whose `focus` is still true, as it asked while hidden.
  pub(crate) fn focus_shown_field(&mut self, id: NodeId) {
    let mut pending = vec![id];
    while let Some(next) = pending.pop() {
      let Some(node) = self.node(next) else {
        continue;
      };
      if !node.visible {
        continue;
      }
      if matches!(&node.kind, NodeKind::Input(input) if input.wants_focus) {
        self.focus(Some(next));
        return;
      }
      let mut children = self.taffy.children(next).unwrap_or_default();
      children.reverse();
      pending.extend(children);
    }
  }

  /// `id`'s shown children in the order they are drawn, and so found by
  /// the pointer last first: by their style's `z`, lowest first, then by
  /// center depth if asked, and in child order where those are equal.
  pub(crate) fn drawn_children(&self, id: NodeId) -> Vec<NodeId> {
    let mut children = self.taffy.children(id).unwrap_or_default();
    children.retain(|&child| self.node(child).is_some_and(|node| node.visible));
    if self
      .node(id)
      .is_some_and(|node| node.shown_style().depth_sort == Some(true))
    {
      let mut levels: Vec<_> = children
        .iter()
        .filter_map(|&child| {
          let node = self.node(child)?;
          let z = node.effective_style().z.unwrap_or(0);
          let depth = node
            .rect
            .map_or(0.0, |rect| node.shown_style().center_depth(rect));
          Some((child, z, depth))
        })
        .collect();
      levels.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.2.total_cmp(&b.2)));
      children.clear();
      children.extend(levels.into_iter().map(|(child, _, _)| child));
      return children;
    }
    let z = |&child: &NodeId| {
      let node = self.node(child);
      node.and_then(|node| node.effective_style().z).unwrap_or(0)
    };
    // Most children set no `z`. A stable sort keeps child order for equal z.
    if children.iter().any(|child| z(child) != 0) {
      children.sort_by_cached_key(z);
    }
    children
  }

  /// The size a panel asks for: its own sides, or the fitted ones.
  pub(crate) fn requested_size(&self) -> (u32, u32) {
    let (fit_w, fit_h) = self.fit_axes();
    let surface = &self.surface;
    (
      if fit_w {
        surface.fitted.0
      } else {
        surface.width
      },
      if fit_h {
        surface.fitted.1
      } else {
        surface.height
      },
    )
  }

  /// Which sides fit their content while `fit_content` is true: a
  /// panel's sides left at 0 and not anchored to both opposite edges, a
  /// floating window's unset sides.
  pub(crate) fn fit_axes(&self) -> (bool, bool) {
    if !self.surface.fit_content || self.popup.is_some() {
      return (false, false);
    }
    // A floating window fits each side it leaves unset, unless the
    // compositor sizes it whole.
    if let Some(floating) = &self.floating {
      if floating.maximized || floating.fullscreen {
        return (false, false);
      }
      return (floating.width == 0, floating.height == 0);
    }
    let anchors = self.surface.anchors;
    let width = self.surface.width == 0
      && !(anchors.contains(crate::Edge::Left) && anchors.contains(crate::Edge::Right));
    let height = self.surface.height == 0
      && !(anchors.contains(crate::Edge::Top) && anchors.contains(crate::Edge::Bottom));
    (width, height)
  }

  /// Applies the window's own properties and adds its child, which the
  /// caller already turned into an element.
  pub(crate) fn mount_panel(&mut self, panel: PanelWindow, child: Option<Element>) {
    let root = self.root;
    let PanelWindow {
      output: _,
      anchors,
      width,
      height,
      fit_content,
      mask_content,
      exclusive_zone,
      layer,
      margins,
      keyboard_focus,
      namespace,
      hints,
      on_key,
      on_key_release,
      focused,
      position,
      popover: _,
      visible: _,
      exit: _,
      shown,
      mapped,
      style,
      child: _,
      pointer_inside,
    } = panel;
    self.keyboard.handler = on_key;
    self.keyboard.release = on_key_release;
    self.keyboard.entered_signal = focused;
    self.pointer.window_inside = pointer_inside;
    // A dragged panel hangs from the top-left corner instead.
    let (anchors, margins) = match position {
      Some(signal) => {
        self.surface.anchors = crate::Edge::Top | crate::Edge::Left;
        self.surface.position_signal = Some(signal);
        let at = (move || signal.get()).into_prop();
        self.bind(root, at, "position", |tree, _, at| {
          tree.surface.set(|s| &mut s.position, Some(at));
        });
        (None, None)
      }
      None => (anchors, margins),
    };
    self.bind_opt(root, anchors, "anchors", |tree, _, value| {
      tree.surface.set(|s| &mut s.anchors, value);
      if tree.surface.fit_content {
        tree.needs_layout = true;
      }
    });
    self.bind_opt(root, width, "width", |tree, _, value| {
      tree.surface.set(|s| &mut s.width, value);
      if tree.surface.fit_content {
        tree.needs_layout = true;
      }
    });
    self.bind_opt(root, height, "height", |tree, _, value| {
      tree.surface.set(|s| &mut s.height, value);
      if tree.surface.fit_content {
        tree.needs_layout = true;
      }
    });
    self.bind_opt(root, fit_content, "fit_content", |tree, _, value| {
      if tree.surface.fit_content != value {
        tree.surface.fit_content = value;
        tree.surface.changed = true;
        tree.needs_layout = true;
      }
    });
    self.surface.shown = shown;
    if let Some(mapped) = mapped {
      let mapped = (move || mapped.get()).into_prop();
      self.bind(root, mapped, "visible", |tree, _, value| {
        tree.surface.set(|s| &mut s.mapped, value);
      });
    }
    self.bind_opt(root, mask_content, "mask_content", |tree, _, value| {
      tree.surface.set(|s| &mut s.mask_content, value);
    });
    self.bind_opt(root, exclusive_zone, "exclusive_zone", |tree, _, value| {
      tree.surface.set(|s| &mut s.exclusive_zone, Some(value));
    });
    self.bind_opt(root, layer, "layer", |tree, _, value| {
      tree.surface.set(|s| &mut s.layer, value);
    });
    self.bind_opt(root, margins, "margins", |tree, _, value| {
      tree.surface.set(|s| &mut s.margins, value);
    });
    self.bind_opt(root, keyboard_focus, "keyboard_focus", |tree, _, value| {
      tree.surface.set(|s| &mut s.keyboard_focus, value);
    });
    self.bind_opt(root, namespace, "namespace", |tree, _, value| {
      tree.surface.set(|s| &mut s.namespace, value);
    });
    self.bind_compositor_hints(hints);
    self.mount_root(style, child);
    self.surface.changed = true;
  }

  /// Binds what a window asks of the compositor: its input mask, opacity,
  /// visible mask, blur region, whether it inhibits idle and shortcuts,
  /// and the signals the platform writes, and the renderer it asks for.
  pub(crate) fn bind_compositor_hints(&mut self, hints: Hints) {
    let Hints {
      renderer,
      mask,
      compositor_opacity,
      visible_mask,
      blur,
      inhibit_idle,
      inhibit_shortcuts,
      shortcuts_inhibited,
      focus_grab,
    } = hints;
    self.bind_opt(self.root, mask, "mask", |tree, _, value| {
      tree.surface.set(|s| &mut s.mask, value);
    });
    self.bind_opt(
      self.root,
      compositor_opacity,
      "compositor_opacity",
      |tree, id, asked| {
        // Hyprland ends the connection on a value outside 0 to 1.
        let opacity = if asked.is_nan() {
          1.0
        } else {
          asked.clamp(0.0, 1.0)
        };
        if opacity != asked && !std::mem::replace(&mut tree.surface.opacity_logged, true) {
          let path = tree.node(id).map_or("", |node| &node.path);
          tracing::warn!(
            "{path}.compositor_opacity of {asked} is outside 0 to 1, so {opacity} is used"
          );
        }
        tree.surface.set(|s| &mut s.compositor_opacity, opacity);
      },
    );
    self.bind_opt(self.root, visible_mask, "visible_mask", |tree, _, value| {
      tree.surface.set(|s| &mut s.visible_mask, value);
    });
    self.bind_opt(self.root, blur, "blur", |tree, _, value| {
      tree.surface.set(|s| &mut s.blur, value);
    });
    self.bind_opt(self.root, inhibit_idle, "inhibit_idle", |tree, _, value| {
      tree.surface.set(|s| &mut s.inhibit_idle, value);
    });
    self.bind_opt(
      self.root,
      inhibit_shortcuts,
      "inhibit_shortcuts",
      |tree, _, value| tree.surface.set(|s| &mut s.inhibit_shortcuts, value),
    );
    self.surface.shortcuts_inhibited = shortcuts_inhibited;
    self.surface.focus_grab = focus_grab;
    self.bind_renderer(renderer);
  }

  /// Binds the renderer a window asks for. The compositor hears nothing:
  /// a change repaints the window whole, for the platform to draw it with
  /// the other renderer.
  pub(crate) fn bind_renderer(&mut self, renderer: Option<Prop<crate::RenderBackend>>) {
    self.bind_opt(self.root, renderer, "renderer", |tree, id, value| {
      if tree.surface.renderer != Some(value) {
        tree.surface.renderer = Some(value);
        tree.invalidate(id, Change::Paint);
      }
    });
  }

  /// Applies the root's style and adds its child, as a panel's or a
  /// popup's.
  pub(crate) fn mount_root(&mut self, style: Option<Prop<Style>>, child: Option<Element>) {
    let root = self.root;
    self.bind_opt(root, style, "style", set_style);
    if let Some(child) = child {
      let cx = self.node(root).map(|node| node.cx.clone());
      let cx = cx.expect("invariant: the root node exists while the tree does");
      let child = self.mount(child, &cx, root);
      self.set_group(root, 0, vec![child]);
    }
  }

  /// Turns `element` and everything in it into nodes under a new child
  /// owner of `parent_cx`. The caller adds the returned node to `parent`.
  pub(crate) fn mount(&mut self, element: Element, parent_cx: &Cx, parent: NodeId) -> NodeId {
    let Element {
      name,
      common,
      mut kind,
      children,
    } = element;
    let index = self.next_index(parent);
    let parent_path = self.node(parent).map_or("", |node| &node.path);
    let path: Rc<str> = match index {
      Some(index) => format!("{parent_path}/{name}[{index}]"),
      None => format!("{parent_path}/{name}"),
    }
    .into();
    let anchor = Rc::new(Anchor::default());
    let cx = parent_cx
      .child()
      .named(path.to_string())
      .at(Rc::clone(&anchor));

    // The node starts with defaults; the properties are applied below.
    let node_kind = match &mut kind {
      ElementKind::Flex(props) => NodeKind::Flex(Flex {
        column: props.column,
        grow: props.grow,
        wrap: false,
        reverse: false,
        gap: 0,
        padding_vertical: None,
        padding_horizontal: None,
        align: Align::default(),
        justify: Justify::default(),
      }),
      ElementKind::Grid(_) => NodeKind::Grid(GridNode {
        columns: 1,
        gap: 0,
        row_gap: None,
        column_gap: None,
        padding_vertical: None,
        padding_horizontal: None,
      }),
      ElementKind::Stack => NodeKind::Stack,
      ElementKind::Spacer => NodeKind::Spacer,
      ElementKind::Text(props) => {
        let mut text = TextNode::new();
        text.on_link = props.on_link.take();
        text.overflows = props.overflows.map(|signal| (signal, None));
        NodeKind::Text(Box::new(text))
      }
      ElementKind::Input(props) => NodeKind::Input(Box::new(InputNode::new(
        props.text,
        cx.signal(props.on_accept.take()),
        props.multiline,
      ))),
      ElementKind::Scroll(props) => {
        let main = props.offset.unwrap_or_else(|| cx.signal(0.0));
        // Without `both`, the sideways axis never scrolls, so it needs no
        // signal of its own.
        let cross = props
          .offset_x
          .or_else(|| props.both.is_some().then(|| cx.signal(0.0)))
          .unwrap_or(main);
        NodeKind::Scroll(Box::new(ScrollNode {
          axes: [Axis::new(main, false), Axis::new(cross, true)],
          horizontal: false,
          both: false,
          bar: None,
          kinetic: true,
          overshoots: true,
          mouse_drag: true,
          shifts: props.shifts.take(),
          moving: props.moving.take(),
          repeat: None,
          transition: Transition::new(0),
          wheel_step: PIXELS_PER_NOTCH,
          reveal: None,
        }))
      }
      ElementKind::Image(_) => NodeKind::Image(ImageNode::new()),
      ElementKind::Capture(_) => NodeKind::Capture(CaptureNode::new()),
      ElementKind::Canvas(_) => NodeKind::Canvas(CanvasNode::default()),
      ElementKind::Shader(_) => NodeKind::Shader(crate::shader::ShaderNode::default()),
      ElementKind::Icon(_) => NodeKind::Icon(IconNode {
        source: None,
        fallback: None,
        size: crate::Icon::DEFAULT_SIZE,
        tint: None,
      }),
      ElementKind::Button(props) => NodeKind::Button(Box::new(ButtonNode {
        hover_style: None,
        pressed_style: None,
        focus_style: None,
        handlers: cx.signal(std::mem::take(&mut props.handlers)),
        hover_signal: props.hovered,
        pressed_signal: props.pressed,
        position_signal: props.position,
        drag_data: props
          .drag_data
          .take()
          .map(|data| drag_data_signal(&cx, &path, data)),
        drop_hovered: props.drop_hovered,
        value: props.value,
        enabled: true,
        cursor: CursorShape::Pointer,
        long_press: None,
        hovered: false,
        pressed: false,
        focused: false,
      })),
    };
    let id = self
      .taffy
      .new_leaf_with_context(
        taffy::Style::default(),
        Node::new(name, Rc::clone(&path), cx.clone(), node_kind),
      )
      .expect("invariant: adding a leaf to taffy never fails");
    anchor.set(self.this.clone(), id);
    if let Some(node) = self.node_mut(id) {
      node.geometry = common.geometry;
      node.mapped = common.mapped_geometry;
      node.measure = common.measure;
    }
    if let Some(signal) = common.measured {
      self.naturals.push(Natural::new(id, signal));
    }

    self.bind_opt(id, common.style, "style", set_style);
    self.bind_opt(id, common.visible, "visible", set_visible);
    self.bind_opt(
      id,
      common.accessible_name,
      "accessible_name",
      set_accessible_name,
    );
    self.bind_opt(id, common.mask_region, "mask_region", |tree, id, region| {
      tree.update(id, |node| {
        if node.mask_region == region {
          Change::None
        } else {
          node.mask_region = region;
          Change::Paint
        }
      });
    });
    self.bind_kind(id, kind);
    self.mount_children(id, children, &cx, &path);
    id
  }

  /// Applies the properties only one kind of widget has.
  fn bind_kind(&mut self, id: NodeId, kind: ElementKind) {
    match kind {
      ElementKind::Flex(props) => {
        self.bind_opt(id, props.gap, "gap", |tree, id, value| {
          tree.update_flex(id, |flex| replace(&mut flex.gap, value))
        });
        self.bind_opt(id, props.padding_vertical, "padding", |tree, id, value| {
          tree.update_flex(id, |flex| replace(&mut flex.padding_vertical, Some(value)))
        });
        self.bind_opt(
          id,
          props.padding_horizontal,
          "padding",
          |tree, id, value| {
            tree.update_flex(id, |flex| {
              replace(&mut flex.padding_horizontal, Some(value))
            })
          },
        );
        self.bind_opt(id, props.align, "align", |tree, id, value| {
          tree.update_flex(id, |flex| replace(&mut flex.align, value))
        });
        self.bind_opt(id, props.justify, "justify", |tree, id, value| {
          tree.update_flex(id, |flex| replace(&mut flex.justify, value))
        });
        self.bind_opt(id, props.wrap, "wrap", |tree, id, value| {
          tree.update_flex(id, |flex| replace(&mut flex.wrap, value))
        });
        self.bind_opt(id, props.reverse, "reverse", |tree, id, value| {
          tree.update_flex(id, |flex| replace(&mut flex.reverse, value))
        });
        self.bind_opt(id, props.column_binding, "horizontal", |tree, id, value| {
          tree.update_flex(id, |flex| replace(&mut flex.column, value))
        });
      }
      ElementKind::Grid(props) => self.bind_grid(id, props),
      ElementKind::Text(props) => {
        // The old selection's bytes may not be in the new text.
        self.bind_opt(id, props.text, "text", |tree, id, value| {
          let mut renamed = false;
          tree.update_text(id, |text| {
            renamed = text.set_content(value);
            text.forget_selection_if(renamed)
          });
          if renamed {
            tree.text_renamed(id);
          }
        });
        self.bind_opt(id, props.spans, "spans", |tree, id, value| {
          let mut renamed = false;
          tree.update_text(id, |text| {
            renamed = text.set_spans(value);
            renamed
          });
          if renamed {
            tree.text_renamed(id);
          }
          tree.drop_stale_link_focus(id);
        });
        self.bind_opt(id, props.glyph, "glyph", |tree, id, name| {
          let mut renamed = false;
          tree.update_text(id, |text| {
            renamed = text.set_glyph(Some(name));
            renamed
          });
          if renamed {
            tree.text_renamed(id);
          }
        });
        self.bind_opt(id, props.selectable, "selectable", Tree::set_selectable);
        let hover = props.link_hover_color;
        self.bind_opt(id, hover, "link_hover_color", |tree, id, color| {
          tree.update(id, |node| match &mut node.kind {
            NodeKind::Text(text) if text.link_hover_color != color => {
              text.link_hover_color = color;
              Change::Paint
            }
            _ => Change::None,
          });
        });
        self.bind_opt(id, props.elide, "elide", |tree, id, value| {
          tree.update_text(id, |text| text.set_elide(value))
        });
        self.bind_opt(id, props.max_lines, "max_lines", |tree, id, value| {
          tree.update_text(id, |text| text.set_max_lines(value))
        });
        self.bind_opt(id, props.trim, "trim", |tree, id, value| {
          tree.update_text(id, |text| text.set_trim(value))
        });
      }
      ElementKind::Input(props) => {
        let signal = props.text;
        self.bind(
          id,
          (move || signal.get()).into_prop(),
          "text",
          |tree, id, value| {
            let mut cut = false;
            tree.update_input(id, |input| {
              cut = input.edit.set_text(value);
              input.refresh();
            });
            if cut {
              tree.write_back(id);
            }
          },
        );
        self.bind_opt(id, props.max_length, "max_length", |tree, id, value| {
          let mut cut = false;
          tree.update_input(id, |input| {
            input.edit.max_length = value;
            cut = input.edit.fit();
            input.refresh();
          });
          if cut {
            tree.write_back(id);
          }
        });
        self.bind_opt(
          id,
          props.selection_color,
          "selection_color",
          |tree, id, color| {
            tree.update(id, |node| match &mut node.kind {
              NodeKind::Input(input) if input.selection_color != color => {
                input.selection_color = color;
                Change::Paint
              }
              _ => Change::None,
            });
          },
        );
        let selected = props.selected_text_color;
        self.bind_opt(id, selected, "selected_text_color", |tree, id, color| {
          tree.update(id, |node| match &mut node.kind {
            NodeKind::Input(input) if input.selected_text_color != color => {
              input.selected_text_color = color;
              Change::Paint
            }
            _ => Change::None,
          });
        });
        self.bind_opt(id, props.read_only, "read_only", |tree, id, value| {
          tree.update_input(id, |input| {
            input.edit.read_only = value;
            // What an input method was composing goes with its edits.
            if value {
              input.preedit = None;
              input.refresh();
            }
          });
        });
        self.bind_opt(id, props.placeholder, "placeholder", |tree, id, value| {
          let mut renamed = false;
          tree.update_input(id, |input| {
            renamed = input.placeholder != value;
            input.placeholder = value;
            input.refresh();
          });
          if renamed {
            tree.node_event(id, crate::AccessEvent::NameChanged);
          }
        });
        self.bind_opt(id, props.wrap, "wrap", |tree, id, value| {
          tree.update_input(id, |input| {
            input.text.set_wrap(value);
          });
        });
        self.bind_opt(id, props.password, "password", |tree, id, value| {
          tree.update_input(id, |input| {
            input.password = value;
            input.refresh();
          });
        });
        self.bind_opt(id, props.focus, "focus", |tree, id, value| {
          if let Some(NodeKind::Input(input)) = tree.node_mut(id).map(|node| &mut node.kind) {
            input.wants_focus = value;
          }
          if value {
            tree.focus(Some(id));
          }
        });
      }
      ElementKind::Scroll(props) => {
        self.bind_opt(id, props.horizontal, "horizontal", |tree, id, value| {
          tree.update_scroll(id, |scroll| {
            let change = replace(&mut scroll.horizontal, value);
            scroll.orient();
            change
          });
        });
        self.bind_opt(id, props.kinetic, "kinetic", |tree, id, value| {
          tree.update_scroll(id, |scroll| {
            scroll.kinetic = value;
            Change::None
          });
        });
        self.bind_opt(id, props.overshoot, "overshoot", |tree, id, value| {
          tree.update_scroll(id, |scroll| {
            scroll.overshoots = value;
            scroll.stop_overshoot()
          });
        });
        self.bind_opt(id, props.mouse_drag, "mouse_drag", |tree, id, value| {
          tree.update_scroll(id, |scroll| {
            scroll.mouse_drag = value;
            Change::None
          });
        });
        self.bind_opt(id, props.scroll_bar, "scroll_bar", |tree, id, value| {
          // Placed again to find the handle, which repaints it.
          tree.update_scroll(id, |scroll| match replace(&mut scroll.bar, value) {
            Change::None => Change::None,
            _ => Change::Place,
          });
        });
        self.bind_opt(id, props.both, "both", |tree, id, value| {
          tree.update_scroll(id, |scroll| {
            if replace(&mut scroll.both, value) == Change::None {
              return Change::None;
            }
            scroll.orient();
            scroll.stop_overshoot();
            Change::Layout
          });
        });
        self.bind_opt(
          id,
          props.transition,
          "scroll_transition",
          |tree, id, value| {
            tree.update_scroll(id, |scroll| {
              scroll.transition = value;
              Change::None
            });
          },
        );
        self.bind_opt(id, props.wheel_step, "wheel_step", |tree, id, value| {
          tree.update_scroll(id, |scroll| {
            let positive = value.is_finite() && value > 0.0;
            scroll.wheel_step = if positive { value } else { PIXELS_PER_NOTCH };
            Change::None
          });
        });
        self.bind_opt(
          id,
          props.ensure_visible,
          "ensure_visible",
          |tree, id, value| {
            let drawn = tree.node(id).is_some_and(|node| node.rect.is_some());
            tree.update_scroll(id, |scroll| {
              scroll.reveal = value;
              if value.is_some() {
                Change::Place
              } else {
                Change::None
              }
            });
            if value.is_some() {
              tree.revealing.push((id, drawn));
            }
          },
        );
        if let Some(NodeKind::Scroll(scroll)) = self.node(id).map(|node| &node.kind) {
          let [main, cross] = [scroll.axes[0].signal, scroll.axes[1].signal];
          self.bind(
            id,
            (move || main.get()).into_prop(),
            "offset",
            set_offset::<0>,
          );
          if cross != main {
            self.bind(
              id,
              (move || cross.get()).into_prop(),
              "offset_x",
              set_offset::<1>,
            );
          }
        }
      }
      ElementKind::Image(props) => self.bind_image(id, *props),
      ElementKind::Capture(props) => self.bind_capture(id, props),
      ElementKind::Canvas(paint) => self.bind_canvas(id, paint),
      ElementKind::Shader(props) => self.bind_shader(id, *props),
      ElementKind::Icon(props) => self.bind_icon(id, props),
      ElementKind::Button(props) => {
        self.bind_opt(id, props.hover_style, "hover_style", |tree, id, value| {
          tree.update_button_style(id, |button| button.hover_style = Some(Box::new(value)));
        });
        self.bind_opt(
          id,
          props.pressed_style,
          "pressed_style",
          |tree, id, value| {
            tree.update_button_style(id, |button| button.pressed_style = Some(Box::new(value)));
          },
        );
        self.bind_opt(id, props.focus_style, "focus_style", |tree, id, value| {
          tree.update_button_style(id, |button| button.focus_style = Some(Box::new(value)));
        });
        self.bind_opt(id, props.cursor, "cursor", |tree, id, value| {
          if let Some(NodeKind::Button(button)) = tree.node_mut(id).map(|node| &mut node.kind) {
            button.cursor = value;
          }
        });
        if let Some(range) = props.value {
          let value = move || range.value.try_get();
          self.bind(id, value.into_prop(), "value", |tree, id, _| {
            tree.node_event(id, crate::AccessEvent::ValueChanged);
          });
        }
        // Before `focus`, so a button made disabled never takes it.
        if let Some(enabled) = props.enabled {
          self.bind_enabled(id, enabled);
        }
        self.bind_opt(id, props.focus, "focus", |tree, id, value| {
          if value && tree.enabled(id) {
            tree.focus(Some(id));
          }
        });
      }
      ElementKind::Stack | ElementKind::Spacer => {}
    }
  }

  fn bind_grid(&mut self, id: NodeId, props: GridProps) {
    self.bind_opt(id, props.columns, "columns", |tree, id, value| {
      tree.update_grid(id, |grid| replace(&mut grid.columns, value))
    });
    self.bind_opt(id, props.gap, "gap", |tree, id, value| {
      tree.update_grid(id, |grid| replace(&mut grid.gap, value))
    });
    self.bind_opt(id, props.row_gap, "row_gap", |tree, id, value| {
      tree.update_grid(id, |grid| replace(&mut grid.row_gap, Some(value)))
    });
    self.bind_opt(id, props.column_gap, "column_gap", |tree, id, value| {
      tree.update_grid(id, |grid| replace(&mut grid.column_gap, Some(value)))
    });
    self.bind_opt(id, props.padding_vertical, "padding", |tree, id, value| {
      tree.update_grid(id, |grid| replace(&mut grid.padding_vertical, Some(value)))
    });
    self.bind_opt(
      id,
      props.padding_horizontal,
      "padding",
      |tree, id, value| {
        tree.update_grid(id, |grid| {
          replace(&mut grid.padding_horizontal, Some(value))
        })
      },
    );
  }

  /// Mounts a container's children, each `child` call as one group and
  /// each `children_keyed` call as a group its effect fills.
  fn mount_children(&mut self, id: NodeId, children: Vec<ElementChild>, cx: &Cx, path: &Rc<str>) {
    for child in children {
      let Some(node) = self.node(id) else {
        return;
      };
      let group = node.groups.len();
      match child {
        ElementChild::One(element) => {
          let child = self.mount(*element, cx, id);
          self.add_child(id, child);
        }
        ElementChild::Keyed(mount) => {
          self.set_group(id, group, Vec::new());
          mount(KeyedSlot {
            tree: self.this.clone(),
            container: id,
            group,
            cx: cx.clone(),
            path: Rc::clone(path),
          });
        }
      }
    }
  }

  /// The number in the path of `parent`'s next child, such as the 2 in
  /// `Row/Button[2]`. `None` for the only child of a window or button.
  fn next_index(&mut self, parent: NodeId) -> Option<usize> {
    let node = self.node_mut(parent)?;
    if !matches!(
      node.kind,
      NodeKind::Flex(_) | NodeKind::Grid(_) | NodeKind::Stack
    ) {
      return None;
    }
    let index = node.next_child;
    node.next_child += 1;
    Some(index)
  }

  /// Adds `child` to `parent`, which is being mounted, as its next group.
  /// `set_group` would go through all its children again for each.
  fn add_child(&mut self, parent: NodeId, child: NodeId) {
    let Some(node) = self.node_mut(parent) else {
      return;
    };
    node.groups.push(vec![child]);
    self
      .taffy
      .add_child(parent, child)
      .expect("invariant: a parent being mounted and its new child are in the tree");
    self.touch(parent, true);
    self.needs_layout = true;
  }

  /// Replaces the nodes of one child group of `parent`, adding the group if
  /// it is the next one.
  pub(crate) fn set_group(&mut self, parent: NodeId, group: usize, nodes: Vec<NodeId>) {
    let before = self.access_children(parent);
    let Some(node) = self.node_mut(parent) else {
      return;
    };
    if group == node.groups.len() {
      node.groups.push(nodes);
    } else if let Some(slot) = node.groups.get_mut(group) {
      *slot = nodes;
    }
    let children: Vec<NodeId> = node.groups.iter().flatten().copied().collect();
    self
      .taffy
      .set_children(parent, &children)
      .expect("invariant: every node in a child group is in the tree");
    // A reorder may move nothing, yet draws the children in a new order.
    self.touch(parent, true);
    self.needs_layout = true;
    if let Some(before) = before {
      self.children_changed(parent, &before, &children);
    }
  }

  /// Removes `ids` and everything under them, and repaints where they
  /// were. Their owners are disposed by whoever owns them, after the tree
  /// is released.
  pub(crate) fn unmount(&mut self, ids: &[NodeId]) {
    if ids.is_empty() {
      return;
    }
    for id in ids {
      if let Some(node) = self.taffy.get_node_context(*id)
        && node.rect.is_some()
      {
        add_damage(&mut self.damage, node.window_bounds);
      }
    }
    let mut removed = Vec::new();
    let mut pending = ids.to_vec();
    while let Some(next) = pending.pop() {
      removed.push(next);
      if let Ok(children) = self.taffy.children(next) {
        pending.extend(children);
      }
    }
    self.pointer.forget(&removed);
    for node in &removed {
      if let Some(NodeKind::Capture(capture)) = self.node(*node).map(|node| &node.kind) {
        capture.gone();
      }
    }
    self.keyboard.forget(&removed);
    // A parent goes before its children, which then have no list to be
    // searched for in.
    for node in removed {
      // `remove` only fails for a node that isn't in the tree.
      let _ = self.taffy.remove(node);
    }
    let taffy = &self.taffy;
    let here = |node: NodeId| taffy.get_node_context(node).is_some();
    self.captures.retain(|&node| here(node));
    self.images.retain(|&node| here(node));
    self.naturals.retain(|natural| here(natural.node()));
    self.shown_since_layout.retain(|&node| here(node));
    self.revealing.retain(|&(node, _)| here(node));
    self.reveal = self.reveal.filter(|&node| here(node));
    self.needs_layout = true;
  }

  /// Applies `prop` to node `id` with `apply`: once now for a value, or
  /// from an effect under the node's owner for a binding. The effect is
  /// named after the widget path and `name`, for log lines.
  pub(crate) fn bind<T: 'static>(
    &mut self,
    id: NodeId,
    prop: Prop<T>,
    name: &str,
    apply: fn(&mut Tree, NodeId, T),
  ) {
    match prop.0 {
      PropKind::Value(value) => apply(self, id, value),
      PropKind::Binding(mut compute) => {
        let Some(node) = self.node(id) else {
          return;
        };
        let label = format!("{}.{name}", node.path);
        let tree = self.this.clone();
        node
          .cx
          .effect(move || {
            // The user's closure runs before the tree is borrowed.
            let value = compute();
            if let Some(tree) = tree.upgrade() {
              apply(&mut borrow(&tree), id, value);
            }
          })
          .named(label);
      }
    }
  }

  pub(crate) fn bind_opt<T: 'static>(
    &mut self,
    id: NodeId,
    prop: Option<Prop<T>>,
    name: &str,
    apply: fn(&mut Tree, NodeId, T),
  ) {
    if let Some(prop) = prop {
      self.bind(id, prop, name, apply);
    }
  }

  /// Runs `f` on node `id`, if it still exists, and records and returns
  /// what it invalidated.
  pub(crate) fn update(&mut self, id: NodeId, f: impl FnOnce(&mut Node) -> Change) -> Change {
    let Some(node) = self.node_mut(id) else {
      return Change::None;
    };
    let change = f(node);
    self.invalidate(id, change);
    change
  }

  /// [`update`](Self::update) for a change to what node `id` shows of its
  /// style, which may move only its opacity and transform: the renderer
  /// blends a layer it kept through those, so its `revision` stays.
  fn update_shown(&mut self, id: NodeId, f: impl FnOnce(&mut Node) -> Change) -> Change {
    let Some(node) = self.node_mut(id) else {
      return Change::None;
    };
    let before = *node.shown_style();
    let change = f(node);
    let after = *node.shown_style();
    if change != Change::None && !before.inherits_like(&after) {
      self.touch_inside(id);
    }
    let own = !before.same_but_layering(&after);
    self.invalidate_drawn(id, change, own);
    change
  }

  /// Records that what node `id` draws changed, with everything around it,
  /// in their `revision`s; `own` false leaves its own, for a change only to
  /// its opacity or transform.
  pub(crate) fn touch(&mut self, id: NodeId, own: bool) {
    self.revision += 1;
    let now = self.revision;
    let mut at = if own { Some(id) } else { self.taffy.parent(id) };
    while let Some(current) = at {
      if let Some(node) = self.node_mut(current) {
        node.revision = now;
      }
      at = self.taffy.parent(current);
    }
  }

  /// [`touch`](Self::touch) for node `id` and everything inside it, whose
  /// text inherits what changed.
  fn touch_inside(&mut self, id: NodeId) {
    self.touch(id, true);
    let now = self.revision;
    let mut pending = vec![id];
    while let Some(next) = pending.pop() {
      if let Some(node) = self.node_mut(next) {
        node.revision = now;
      }
      pending.extend(self.taffy.children(next).unwrap_or_default());
    }
  }

  /// Runs `f` on node `id` and works out from the style in effect before
  /// and after whether the change needs a layout or only a repaint.
  pub(crate) fn update_style(&mut self, id: NodeId, f: impl FnOnce(&mut Node)) -> Change {
    let mut restarted = None;
    let change = self.update_shown(id, |node| {
      let shown = *node.shown_style();
      let before = *node.effective_style();
      // A state style showed over its own, and now none does.
      let was_over = before != node.style;
      f(node);
      let after = *node.effective_style();
      let back = was_over && after == node.style;
      if before == after {
        return Change::None;
      }
      if !before.same_layout(&after) {
        node.fade = None;
        return Change::Layout;
      }
      // Each group whose target changed fades again from what showed; the
      // others keep their fade. A node not yet drawn shows its style at once.
      let drawn = node.rect.is_some();
      let mut fade = node.fade.take().unwrap_or_else(|| {
        Box::new(Fade {
          from: shown,
          runs: [const { None }; Property::COUNT],
          generation: 0,
        })
      });
      let mut started = false;
      for property in Property::ALL {
        let transition = after
          .transition_of(property, back)
          .filter(|transition| drawn && !transition.is_instant());
        if property.same(&before, &after) {
          // A style that no longer fades this group cuts its fade short.
          if transition.is_none() {
            fade.runs[property as usize] = None;
          }
          continue;
        }
        let slot = &mut fade.runs[property as usize];
        let before = slot
          .take()
          .and_then(|run| run.spring)
          .map(|(motion, _)| motion);
        property.copy(&mut fade.from, &shown);
        *slot =
          transition.map(|transition| Run::new(property, transition, &fade.from, &after, before));
        started |= transition.is_some();
      }
      if started {
        node.fades += 1;
        fade.generation = node.fades;
        restarted = Some(node.fades);
      }
      if fade.runs.iter().any(Option::is_some) {
        node.fade = Some(fade);
      }
      // A shadow reaches past the box, so the area painted is worked
      // out again, to cover a fade's start as well as its end.
      if before.shadow != after.shadow {
        Change::Layout
      // Against what showed: a fade cut short leaves it partway.
      } else if !shown.same_transform(&after) {
        Change::Place
      } else {
        Change::Paint
      }
    });
    if let Some(generation) = restarted {
      self.start_fade(id, generation);
    }
    change
  }

  /// Advances node `id`'s fade number `generation` with the animation
  /// clock, each property on its own run, repainting it each tick
  /// something moves, until every run ends or another fade replaces it.
  fn start_fade(&self, id: NodeId, generation: u64) {
    let tree = self.this.clone();
    let label = self.node(id).map_or_else(
      || Rc::from("a fade"),
      |node| format!("{}.transition", node.path).into(),
    );
    let busy = self.node(id).and_then(|node| node.cx.busy());
    animation::start(
      label,
      busy,
      Box::new(move |now| {
        let Some(tree) = tree.upgrade() else {
          return false;
        };
        let Ok(mut tree) = tree.try_borrow_mut() else {
          return true;
        };
        let mut mine = false;
        let mut ended = true;
        // When the next tick is needed: `None` for next frame.
        let mut rest = Some(None::<Instant>);
        tree.update_shown(id, |node| {
          let effective = *node.effective_style();
          let Some(fade) = node
            .fade
            .as_mut()
            .filter(|fade| fade.generation == generation)
          else {
            return Change::None;
          };
          mine = true;
          // A fading transform moves through areas neither end covers.
          let moves = !fade.from.same_transform(&effective);
          let mut changed = false;
          for slot in &mut fade.runs {
            let Some(run) = slot else {
              continue;
            };
            let (done, until) = match &mut run.spring {
              Some((motion, numbers)) => {
                let at = motion.at(now);
                changed |= at.as_ref() != Some(numbers);
                // Still through its delay, it sleeps until the pull begins.
                let until = match motion.pull() {
                  Some(pull) if now < pull && motion.still_until_pull() => Some(pull),
                  _ => run.transition.rest_for(0.0, true).map(|rest| now + rest),
                };
                let done = at.is_none();
                if let Some(at) = at {
                  *numbers = at;
                }
                (done, until)
              }
              None => {
                let begun = *run.start.get_or_insert(now);
                let (t, done) = run.transition.progress(begun, now);
                changed |= done || t != run.t;
                run.t = t;
                (done, run.transition.rest_until(begun, now))
              }
            };
            if done {
              *slot = None;
              continue;
            }
            ended = false;
            rest = match (rest, until) {
              (Some(Some(a)), Some(b)) => Some(Some(a.min(b))),
              (Some(None), Some(b)) => Some(Some(b)),
              _ => None,
            };
          }
          if ended {
            node.fade = None;
          }
          // Nothing on screen changes while every run waits out its delay.
          match (changed, moves) {
            (false, _) => Change::None,
            (true, true) => Change::Place,
            (true, false) => Change::Paint,
          }
        });
        if mine && !ended {
          animation::rest(rest.flatten(), now, None, None);
        }
        mine && !ended
      }),
    );
  }

  /// Asks every child of `container` to slide over `transition` from
  /// where it is drawn to where the next layout puts it.
  pub(crate) fn slide_children(&mut self, container: NodeId, transition: Transition) {
    for child in self.taffy.children(container).unwrap_or_default() {
      if let Some(node) = self.node_mut(child) {
        node.slide = Some(transition);
      }
    }
  }

  /// Starts node `id`'s pending slide, now that the layout put it at
  /// `location` in its parent: it is drawn where it was, `displace` away,
  /// and eases to its place. A node not drawn before has nowhere to come
  /// from.
  pub(crate) fn begin_slide(&mut self, id: NodeId, location: Point) {
    let parent = self
      .taffy
      .parent(id)
      .and_then(|parent| self.node(parent)?.rect);
    let Some(node) = self.node_mut(id) else {
      return;
    };
    let Some(transition) = node.slide.take() else {
      return;
    };
    let (Some(old), Some(parent)) = (node.rect, parent) else {
      return;
    };
    // Against the parent, so a parent that moved too moves it at once.
    let by = Point::new(
      old.x - parent.x + node.displace.x - location.x,
      old.y - parent.y + node.displace.y - location.y,
    );
    if by == node.displace {
      return;
    }
    // On a spring it moves where it is drawn toward its place, so a slide
    // it is still in carries its speed on.
    let before = node.glide.take();
    if let Some(spring) = transition
      .spring
      .filter(|_| !transition.duration().is_zero())
    {
      let from = [location.x + by.x, location.y + by.y];
      let delay = std::time::Duration::from_millis(transition.delay.into());
      let goal = [location.x, location.y];
      let before = before.map(|before| *before);
      node.glide = Some(Box::new(SpringMotion::new(
        spring, &from, &goal, delay, before,
      )));
    }
    node.displace = by;
    node.slides += 1;
    let generation = node.slides;
    let label: Rc<str> = format!("{}.displaced", node.path).into();
    let busy = node.cx.busy();
    let tree = self.this.clone();
    let mut started = animation::start_time();
    animation::start(
      label,
      busy,
      Box::new(move |now| {
        let Some(tree) = tree.upgrade() else {
          return false;
        };
        let Ok(mut tree) = tree.try_borrow_mut() else {
          return true;
        };
        let begun = *started.get_or_insert(now);
        let (t, mut ended) = transition.progress(begun, now);
        let mut until = transition.rest_until(begun, now);
        let mut mine = false;
        tree.update(id, |node| {
          if node.slides != generation {
            return Change::None;
          }
          mine = true;
          let at = match node.glide.as_mut() {
            Some(glide) => {
              let at = glide.at(now);
              ended = at.is_none();
              until = match glide.pull() {
                Some(pull) if now < pull && glide.still_until_pull() => Some(pull),
                _ => transition.rest_for(0.0, true).map(|rest| now + rest),
              };
              at.map_or(Point::default(), |at| {
                Point::new(at[0] - location.x, at[1] - location.y)
              })
            }
            None => {
              let left = if ended { 0.0 } else { 1.0 - t };
              Point::new(by.x * left, by.y * left)
            }
          };
          if ended {
            node.glide = None;
          }
          if std::mem::replace(&mut node.displace, at) == at {
            Change::None
          } else {
            Change::Place
          }
        });
        if mine && !ended {
          animation::rest(until, now, None, None);
        }
        mine && !ended
      }),
    );
  }

  fn update_flex(&mut self, id: NodeId, f: impl FnOnce(&mut Flex) -> Change) {
    self.update(id, |node| match &mut node.kind {
      NodeKind::Flex(flex) => f(flex),
      _ => Change::None,
    });
  }

  fn update_grid(&mut self, id: NodeId, f: impl FnOnce(&mut GridNode) -> Change) {
    self.update(id, |node| match &mut node.kind {
      NodeKind::Grid(grid) => f(grid),
      _ => Change::None,
    });
  }

  pub(crate) fn update_scroll(&mut self, id: NodeId, f: impl FnOnce(&mut ScrollNode) -> Change) {
    self.update(id, |node| match &mut node.kind {
      NodeKind::Scroll(scroll) => f(scroll),
      _ => Change::None,
    });
  }

  fn update_text(&mut self, id: NodeId, f: impl FnOnce(&mut TextNode) -> bool) {
    self.update(id, |node| match &mut node.kind {
      NodeKind::Text(text) => {
        if f(text) {
          Change::Layout
        } else {
          Change::None
        }
      }
      _ => Change::None,
    });
  }

  /// Changes a field; anything about it may move the caret, so it is laid
  /// out again, and a focused one's caret is shown.
  pub(crate) fn update_input(&mut self, id: NodeId, f: impl FnOnce(&mut InputNode)) {
    let before = self.field_before(id);
    let change = self.update(id, |node| match &mut node.kind {
      NodeKind::Input(input) => {
        f(input);
        Change::Layout
      }
      _ => Change::None,
    });
    if change == Change::Layout && self.keyboard.focused == Some(id) {
      self.reveal = Some(id);
    }
    self.field_changed(id, before);
  }

  /// Writes field `id`'s text to its signal, after `max_length` cut it.
  fn write_back(&self, id: NodeId) {
    if let Some(NodeKind::Input(input)) = self.node(id).map(|node| &node.kind) {
      // A signal whose owner is gone just isn't written.
      input.signal.try_set(input.edit.text.clone());
    }
  }

  pub(crate) fn update_image(&mut self, id: NodeId, f: impl FnOnce(&mut ImageNode) -> Change) {
    self.update(id, |node| match &mut node.kind {
      NodeKind::Image(image) => f(image),
      _ => Change::None,
    });
  }

  pub(crate) fn update_icon(&mut self, id: NodeId, f: impl FnOnce(&mut IconNode) -> Change) {
    self.update(id, |node| match &mut node.kind {
      NodeKind::Icon(icon) => f(icon),
      _ => Change::None,
    });
  }

  pub(crate) fn update_button_style(
    &mut self,
    id: NodeId,
    f: impl FnOnce(&mut ButtonNode),
  ) -> Change {
    self.update_style(id, |node| {
      if let NodeKind::Button(button) = &mut node.kind {
        f(button);
      }
    })
  }

  /// Records that node `id` needs a repaint, or the window a layout.
  pub(crate) fn invalidate(&mut self, id: NodeId, change: Change) {
    self.invalidate_drawn(id, change, true);
  }

  /// Repaints `area` of node `id`, in logical pixels from its top-left
  /// corner, cut to its box; or the whole node when it isn't laid out or
  /// something around it turns it or casts a shadow from it.
  pub(crate) fn repaint_part(&mut self, id: NodeId, area: Rect) {
    let Some(node) = self.taffy.get_node_context_mut(id) else {
      return;
    };
    let Some(rect) = node.rect.filter(|_| node.plain) else {
      self.invalidate(id, Change::Paint);
      return;
    };
    let part = Rect::new(rect.x + area.x, rect.y + area.y, area.width, area.height);
    add_damage(&mut self.damage, part.intersect(rect));
    // As `invalidate` does: a later move repaints where it was.
    node.drawn = node.window_painted;
    self.touch(id, true);
  }

  /// [`invalidate`](Self::invalidate), touching node `id`'s own `revision`
  /// only if `own`.
  fn invalidate_drawn(&mut self, id: NodeId, change: Change, own: bool) {
    if change != Change::None {
      self.touch(id, own);
    }
    match change {
      Change::None => {}
      Change::Paint | Change::Place => {
        // A node that was never laid out is painted after its first
        // layout anyway. Its bounds cover the descendants, which
        // inherit its color and opacity.
        if let Some(node) = self.taffy.get_node_context_mut(id)
          && node.rect.is_some()
        {
          add_damage(&mut self.damage, node.window_bounds);
          // It may draw now, as when a background was added, so a
          // later move repaints where it was.
          node.drawn = node.window_painted;
        }
        self.needs_place |= change == Change::Place;
      }
      Change::Layout => {
        if let Some(node) = self.node_mut(id) {
          node.changed = true;
        }
        self.needs_layout = true;
      }
    }
  }
}

impl Surface {
  /// Sets one field and remembers that the settings changed.
  fn set<T: PartialEq>(&mut self, field: impl FnOnce(&mut Surface) -> &mut T, value: T) {
    let slot = field(self);
    if *slot != value {
      *slot = value;
      self.changed = true;
    }
  }
}

/// Sets scroll view `id`'s offset along its axis number `AXIS`. The child
/// keeps its layout; only where it is drawn moves.
fn set_offset<const AXIS: usize>(tree: &mut Tree, id: NodeId, value: f32) {
  let change = tree.update(id, |node| match &mut node.kind {
    NodeKind::Scroll(scroll) if scroll.axes[AXIS].offset != value => {
      scroll.axes[AXIS].offset = value;
      Change::Place
    }
    _ => Change::None,
  });
  tree.scrolled |= change == Change::Place;
}

fn set_style(tree: &mut Tree, id: NodeId, style: Style) {
  tree.update_style(id, |node| node.style = style);
}

fn set_accessible_name(tree: &mut Tree, id: NodeId, name: String) {
  let Some(node) = tree.node_mut(id) else {
    return;
  };
  if node.accessible_name.as_ref() != Some(&name) {
    node.accessible_name = Some(name);
    tree.node_event(id, crate::AccessEvent::NameChanged);
  }
}

/// Shows or hides node `id`. Hidden, it and everything in it let go of
/// the keyboard focus and the pointer at once; the next layout frees its
/// space and repaints where it was.
fn set_visible(tree: &mut Tree, id: NodeId, visible: bool) {
  // Seen by a screen reader if laid out, or hidden after it was, which
  // drops its rectangle.
  let seen = tree
    .node(id)
    .is_some_and(|node| node.rect.is_some() || !node.visible);
  if tree.update(id, |node| replace(&mut node.visible, visible)) == Change::None {
    return;
  }
  if seen {
    tree.access_event(|window| crate::AccessEvent::Shown(tree.access_id(window, id), visible));
  }
  // A text that shows or hides changes the name of the button around it.
  tree.button_renamed(id);
  if visible {
    // Once the flush is over, so the fields' `focus` bindings have run.
    tree.shown_since_layout.push(id);
    return;
  }
  let mut hidden = Vec::new();
  let mut pending = vec![id];
  while let Some(next) = pending.pop() {
    hidden.push(next);
    pending.extend(tree.taffy.children(next).unwrap_or_default());
  }
  if tree
    .keyboard
    .focused
    .is_some_and(|focused| hidden.contains(&focused))
  {
    tree.focus(None);
  }
  tree.pointer_hide(&hidden);
}

/// The signal holding what a drag of a button carries: `data` itself, or
/// what its binding last gave, from an effect that never touches the tree.
fn drag_data_signal(
  cx: &Cx,
  path: &str,
  data: Prop<Option<DragValue>>,
) -> Signal<Option<DragValue>> {
  match data.0 {
    PropKind::Value(value) => cx.signal(value),
    PropKind::Binding(mut compute) => {
      let signal = cx.signal(None);
      cx.effect(move || signal.set(compute()))
        .named(format!("{path}.drag_data"));
      signal
    }
  }
}

/// Where an icon of `size` logical pixels is drawn in its node's `content`
/// box: a square, centered, on whole pixels. It overflows a smaller box.
pub(crate) fn icon_rect(content: Rect, size: u32) -> Rect {
  centered(content, size, size)
}

/// A `width` by `height` box centered in `content`, on whole logical
/// pixels.
pub(crate) fn centered(content: Rect, width: u32, height: u32) -> Rect {
  let (width, height) = (width as f32, height as f32);
  Rect::new(
    content.x + ((content.width - width) / 2.0).round(),
    content.y + ((content.height - height) / 2.0).round(),
    width,
    height,
  )
}

/// Adds `rect` to the areas to repaint, unless it is empty or among the
/// last ones added. Repeats further back go before the list grows, so a
/// window that isn't drawn for a while doesn't pile them up, and many
/// changes at once aren't each compared with all the others.
pub(crate) fn add_damage(damage: &mut Vec<Rect>, rect: Rect) {
  const COMPARED: usize = 64;
  if rect.is_empty() || damage.iter().rev().take(COMPARED).any(|at| *at == rect) {
    return;
  }
  if damage.len() == damage.capacity() && damage.len() >= COMPARED {
    let mut seen = HashSet::with_capacity(damage.len());
    let bits = |r: &Rect| [r.x, r.y, r.width, r.height].map(f32::to_bits);
    damage.retain(|at| seen.insert(bits(at)));
    damage.reserve(damage.len());
  }
  damage.push(rect);
}

/// Stores `value` in `slot` and reports a layout change if it differs.
pub(crate) fn replace<T: PartialEq>(slot: &mut T, value: T) -> Change {
  if *slot == value {
    Change::None
  } else {
    *slot = value;
    Change::Layout
  }
}
