//! A [`Node`] of the tree and what each kind of widget keeps in it.

use std::borrow::Cow;
use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use crabshell_reactive::Signal;

use super::NodeId;
use crate::animation::{self, SpringMotion, Transition};
use crate::canvas::CanvasNode;
use crate::cx::Cx;
use crate::geometry::{Affine, Point, Projective, Rect, Size};
use crate::image::{ImageTransition, Leaving};
use crate::input::{CursorShape, DragValue, Handlers};
use crate::region::Region;
use crate::screencopy::CaptureNode;
use crate::scrolling::Motion;
use crate::style::{Color, Padding, Property, Style};
use crate::text::TextNode;
use crate::text_input::InputNode;
use crate::timer::Timer;
use crate::widgets::{Align, Fit, IconSource, ImageFilters, Justify, Measure};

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
  pub(super) fn new(signal: Signal<f32>, horizontal: bool) -> Axis {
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
  pub(super) start: Option<Instant>,
  pub(super) transition: Transition,
  pub(super) t: f32,
  pub(super) spring: Option<(SpringMotion, Vec<f32>)>,
}

impl Run {
  /// A fade of `property` over `transition` from `from` to `to`, carrying
  /// on the speed of `before`, the spring it interrupts, on a spring.
  pub(super) fn new(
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

impl Node {
  pub(super) fn new(name: &'static str, path: Rc<str>, cx: Cx, kind: NodeKind) -> Node {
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
