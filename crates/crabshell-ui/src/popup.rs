//! Popups: [`PopupWindow`], the description of one, and how a widget opens
//! and closes it with [`Cx::open_popup`] and [`Cx::close_popup`].

use std::cell::RefCell;
use std::panic::{self, AssertUnwindSafe};
use std::rc::Rc;

use crabshell_reactive::untrack;

use crate::cx::{Anchor, Cx};
use crate::geometry::{Rect, Size};
use crate::input::panic_message;
use crate::prop::{IntoProp, Prop};
use crate::region::Region;
use crate::style::Style;
use crate::tree::{PopupState, Tree, borrow};
use crate::widgets::Widget;
use crate::window::{Anchors, Hints, Window};

/// A popup: a window next to the widget that opened it, sized to fit its
/// one child. Open one with [`Cx::open_popup`].
///
/// ```
/// use crabshell_ui::{Button, PopupWindow, Text};
///
/// let button = Button::new(Text::new("open")).on_click(|cx| {
///     cx.open_popup(|_cx| PopupWindow::new().child(Text::new("hello")))
/// });
/// ```
#[derive(Default)]
pub struct PopupWindow {
  style: Option<Prop<Style>>,
  child: Option<Box<dyn Widget>>,
  edges: Option<Prop<Anchors>>,
  gravity: Option<Prop<Anchors>>,
  adjustment: Option<Prop<Adjust>>,
  anchor: Option<Prop<Rect>>,
  on_close: Option<Box<dyn FnOnce()>>,
  hints: Hints,
}

/// How a popup may move or shrink to stay on its output, combined with
/// `|`, as `xdg_positioner`'s constraint adjustments. The compositor
/// flips first, then slides, then resizes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Adjust(u8);

impl Adjust {
  /// Never moved: it may leave the output.
  pub const NONE: Adjust = Adjust(0);
  /// Slid sideways.
  pub const SLIDE_X: Adjust = Adjust(1);
  /// Slid up or down.
  pub const SLIDE_Y: Adjust = Adjust(2);
  /// Flipped to the other side.
  pub const FLIP_X: Adjust = Adjust(4);
  /// Flipped to above or below.
  pub const FLIP_Y: Adjust = Adjust(8);
  /// Made narrower, to the part on the output. It is laid out at the
  /// width the compositor gives, and what doesn't fit is cut off.
  pub const RESIZE_X: Adjust = Adjust(16);
  /// Made shorter, to the part on the output, as `RESIZE_X`.
  pub const RESIZE_Y: Adjust = Adjust(32);
  /// Slid either way.
  pub const SLIDE: Adjust = Adjust(1 | 2);
  /// Flipped either way.
  pub const FLIP: Adjust = Adjust(4 | 8);
  /// Resized either way.
  pub const RESIZE: Adjust = Adjust(16 | 32);
  /// Any of them: flipped, then slid, then resized.
  pub const ALL: Adjust = Adjust(63);

  /// Whether every adjustment in `other` is allowed.
  pub const fn contains(self, other: Adjust) -> bool {
    self.0 & other.0 == other.0
  }
}

impl std::ops::BitOr for Adjust {
  type Output = Adjust;

  fn bitor(self, other: Adjust) -> Adjust {
    Adjust(self.0 | other.0)
  }
}

/// Where a popup goes next to the widget that opened it. Unset parts
/// keep the defaults: below the widget from a horizontal bar, beside it
/// from a vertical bar or another popup, flipped or slid to stay on the
/// output.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Placement {
  /// The edge or corner of the widget's rectangle the popup hangs from.
  pub edges: Option<Anchors>,
  /// Which way the popup extends from there.
  pub gravity: Option<Anchors>,
  /// How it may move to stay on the output.
  pub adjustment: Option<Adjust>,
}

impl PopupWindow {
  /// An empty popup.
  pub fn new() -> PopupWindow {
    PopupWindow::default()
  }

  /// Sets the popup's style. Its color and font are inherited by every
  /// [`Text`](crate::Text) in it that doesn't set its own.
  pub fn style(mut self, style: impl IntoProp<Style>) -> PopupWindow {
    crate::prop::add_style(&mut self.style, style.into_prop());
    self
  }

  /// Sets the popup's one child. The popup is as large as the child wants
  /// to be, plus the style's padding.
  pub fn child(mut self, child: impl Widget) -> PopupWindow {
    self.child = Some(Box::new(child));
    self
  }

  /// Sets the edge or corner of the widget the popup hangs from, such as
  /// `Edge::Bottom | Edge::Left`; opposite edges cancel. Read when it
  /// opens, as the compositor places a popup once.
  pub fn edges(mut self, edges: impl IntoProp<Anchors>) -> PopupWindow {
    self.edges = Some(edges.into_prop());
    self
  }

  /// Sets which way the popup extends from its edges, such as
  /// `Edge::Bottom | Edge::Right`. Read when it opens.
  pub fn gravity(mut self, gravity: impl IntoProp<Anchors>) -> PopupWindow {
    self.gravity = Some(gravity.into_prop());
    self
  }

  /// Sets how the popup may move or shrink to stay on its output. The
  /// default flips and slides it. Read when it opens.
  pub fn adjustment(mut self, adjustment: impl IntoProp<Adjust>) -> PopupWindow {
    self.adjustment = Some(adjustment.into_prop());
    self
  }

  /// Sets the rectangle the popup hangs from, in the logical pixels of
  /// the window that opens it, as a widget's `geometry` gives them, in
  /// place of the widget's own: a tray menu hangs from the bar's whole
  /// height with `.anchor(move || Rect { y: 0.0, height: 30.0, ..button.get() })`.
  /// Read when it opens, as `edges` is. The popup still belongs to the
  /// widget.
  pub fn anchor(mut self, rect: impl IntoProp<Rect>) -> PopupWindow {
    self.anchor = Some(rect.into_prop());
    self
  }

  /// Runs `handler` once when the popup closes, whatever closed it:
  /// [`Cx::close_popup`], a click outside, or the widget that opened it
  /// going. It gets no context, since by then the widget's may be gone. A
  /// panic in it is logged as `<path>/PopupWindow.on_close`.
  pub fn on_close(mut self, handler: impl FnOnce() + 'static) -> PopupWindow {
    self.on_close = Some(Box::new(handler));
    self
  }

  /// Sets the part of the popup that takes pointer input, as
  /// [`PanelWindow::mask`](crate::PanelWindow::mask) does, and `None`, the
  /// default, is the whole popup. A popup a click opened holds the
  /// pointer, so a click outside its mask reaches the shell's own window
  /// below, but over another program it closes the popup, as any click
  /// outside does.
  pub fn mask(mut self, mask: impl IntoProp<Option<Region>>) -> PopupWindow {
    self.hints.mask = Some(mask.into_prop());
    self
  }

  /// Sets the opacity the compositor shows the whole popup at, blur
  /// included, as
  /// [`PanelWindow::compositor_opacity`](crate::PanelWindow::compositor_opacity)
  /// does.
  pub fn compositor_opacity(mut self, opacity: impl IntoProp<f32>) -> PopupWindow {
    self.hints.compositor_opacity = Some(opacity.into_prop());
    self
  }

  /// Tells the compositor which part of the popup holds anything to see,
  /// as [`PanelWindow::visible_mask`](crate::PanelWindow::visible_mask)
  /// does.
  pub fn visible_mask(mut self, region: impl IntoProp<Option<Region>>) -> PopupWindow {
    self.hints.visible_mask = Some(region.into_prop());
    self
  }

  /// Draws the popup on the CPU or the GPU, as
  /// [`PanelWindow::renderer`](crate::PanelWindow::renderer) does. Unset,
  /// it takes the shell's default, not its opener's.
  pub fn renderer(mut self, renderer: impl IntoProp<crate::RenderBackend>) -> PopupWindow {
    self.hints.renderer = Some(renderer.into_prop());
    self
  }
}

impl Cx {
  /// Opens a popup next to the widget this context belongs to, such as the
  /// button whose handler got it. `build` describes the popup and gets its
  /// context: what it creates there goes when the popup does.
  ///
  /// The popup belongs to the widget, so it closes when the widget goes,
  /// as well as on [`close_popup`](Self::close_popup) and when the user
  /// clicks outside it. If `build` panics, that is logged with the
  /// widget's path and nothing opens. A context of no widget, such as the
  /// one `per_output` gives, logs that and opens nothing.
  pub fn open_popup(&self, build: impl FnOnce(&Cx) -> PopupWindow) {
    let Some((anchor, (tree, node))) = self
      .anchor
      .clone()
      .and_then(|anchor| anchor.get().map(|found| (anchor, found)))
    else {
      return tracing::warn!("open_popup needs a widget's context, such as a handler's");
    };
    let opener = {
      let tree = tree
        .try_borrow()
        .expect("invariant: a window's tree is not borrowed while user code runs");
      tree
        .node(node)
        .map(|node| node.path.clone())
        .zip(Some(tree.output.clone()))
    };
    let Some((opener, output)) = opener else {
      return;
    };
    let path: Rc<str> = format!("{opener}/PopupWindow").into();
    let root = Rc::new(Anchor::default());
    let cx = self
      .child()
      .named(path.to_string())
      .in_window(Rc::clone(&root));
    // Untracked, so an effect that opens a popup doesn't rerun, and open
    // another, when something `build` read changes.
    let built = panic::catch_unwind(AssertUnwindSafe(|| {
      untrack(|| {
        let popup = build(&cx);
        let child = popup.child.map(|child| child.into_element());
        (
          popup.style,
          child,
          (popup.edges, popup.gravity, popup.adjustment, popup.hints),
          (popup.anchor, popup.on_close),
        )
      })
    }));
    let (style, child, placement, (rect, on_close)) = match built {
      Ok(built) => built,
      Err(payload) => {
        tracing::error!(
          "{path} panicked while it was built, so it doesn't open: {}",
          panic_message(payload.as_ref())
        );
        cx.owner().dispose();
        return;
      }
    };
    let owner = cx.owner();
    let alive = cx.signal(());
    let popup = Rc::new_cyclic(|this| {
      let mut tree = Tree::new(this.clone(), "PopupWindow", output, cx, path);
      tree.popup = Some(PopupState {
        opener: anchor,
        close: false,
        alive,
        placement: Placement::default(),
        anchor: None,
        on_close,
        wanted: Size::default(),
        limit: None,
      });
      RefCell::new(tree)
    });
    {
      let mut tree = borrow(&popup);
      tree.mount_root(style, child);
      let (edges, gravity, adjustment, hints) = placement;
      let root = tree.root;
      tree.bind_opt(root, edges, "edges", |tree, _, value| {
        if let Some(popup) = tree.popup.as_mut() {
          popup.placement.edges = Some(value);
        }
      });
      tree.bind_opt(root, gravity, "gravity", |tree, _, value| {
        if let Some(popup) = tree.popup.as_mut() {
          popup.placement.gravity = Some(value);
        }
      });
      tree.bind_opt(root, adjustment, "adjustment", |tree, _, value| {
        if let Some(popup) = tree.popup.as_mut() {
          popup.placement.adjustment = Some(value);
        }
      });
      tree.bind_opt(root, rect, "anchor", |tree, _, value| {
        if let Some(popup) = tree.popup.as_mut() {
          popup.anchor = Some(value);
        }
      });
      tree.bind_compositor_hints(hints);
    }
    borrow(&tree).popups.push(Window { tree: popup, owner });
  }

  /// Closes the popup this context's widget is in, with every popup it
  /// opened and every popup that opened it, as a menu does once one of
  /// its entries is clicked. Outside a popup it logs that and does
  /// nothing.
  pub fn close_popup(&self) {
    if !self.close_popups_if_any() {
      tracing::warn!("close_popup was called outside a popup");
    }
  }

  /// [`close_popup`](Self::close_popup), saying whether there was a popup
  /// to close. It marks this popup and each popup that opened it, one
  /// tree borrowed at a time; the popups they opened close with them.
  pub(crate) fn close_popups_if_any(&self) -> bool {
    let mut next = self
      .anchor
      .as_ref()
      .and_then(|anchor| anchor.get())
      .map(|(tree, _)| tree);
    let mut closed = false;
    while let Some(tree) = next.take() {
      let mut tree = borrow(&tree);
      let Some(popup) = tree.popup.as_mut() else {
        break;
      };
      popup.close = true;
      closed = true;
      next = popup.opener.get().map(|(tree, _)| tree);
    }
    closed
  }
}

impl Window {
  /// Takes the popups this window's widgets opened since the last call.
  pub fn take_popups(&self) -> Vec<Window> {
    std::mem::take(&mut borrow(&self.tree).popups)
  }

  /// For a popup, the rectangle its config's `anchor` gives, or else that
  /// of the widget that opened it at its window's last layout, in that
  /// window's logical pixels. The platform places the popup next to it.
  /// `None` for a panel, once the widget is gone, or before its first
  /// layout without an `anchor`.
  pub fn anchor(&self) -> Option<Rect> {
    let (opener, given) = {
      let tree = self.tree.borrow();
      let popup = tree.popup.as_ref()?;
      (Rc::clone(&popup.opener), popup.anchor)
    };
    let (tree, node) = opener.get()?;
    let tree = tree.borrow();
    let rect = tree.node(node)?.rect;
    given.or(rect)
  }

  /// Runs a popup's `on_close`, isolated, once; the window is going.
  pub(crate) fn run_on_close(&self) {
    let (handler, path) = {
      let mut tree = borrow(&self.tree);
      let root = tree.root;
      let path = tree.node(root).map(|node| Rc::clone(&node.path));
      (
        tree.popup.as_mut().and_then(|popup| popup.on_close.take()),
        path,
      )
    };
    let Some(handler) = handler else {
      return;
    };
    if let Err(payload) = panic::catch_unwind(AssertUnwindSafe(handler)) {
      tracing::error!(
        "{}.on_close panicked: {}",
        path.as_deref().unwrap_or("PopupWindow"),
        panic_message(payload.as_ref())
      );
    }
  }

  /// Where this popup goes, as its config set it; the defaults for a
  /// panel.
  pub fn placement(&self) -> Placement {
    let tree = self.tree.borrow();
    tree
      .popup
      .as_ref()
      .map(|popup| popup.placement)
      .unwrap_or_default()
  }

  /// For a popup, the size the compositor shrank it to, so it fits on
  /// its output, or `None` once it takes the size it wants. It is laid
  /// out and drawn no larger, its content cut off. Other windows ignore
  /// it.
  pub fn limit_size(&self, limit: Option<Size>) {
    let mut tree = borrow(&self.tree);
    let Some(popup) = tree.popup.as_mut() else {
      return;
    };
    if popup.limit != limit {
      popup.limit = limit;
      tree.needs_layout = true;
    }
  }

  /// The size the window asks the compositor for: a popup's content size
  /// at its last layout, before any limit; another window's size.
  pub fn wanted_size(&self) -> Size {
    let tree = self.tree.borrow();
    tree.popup.as_ref().map_or(tree.size, |popup| popup.wanted)
  }

  /// Whether this window is a popup.
  pub fn is_popup(&self) -> bool {
    self.tree.borrow().popup.is_some()
  }

  /// Whether this popup should close: [`Cx::close_popup`] asked, or the
  /// widget that opened it is gone. Always `false` for a panel.
  pub fn wants_close(&self) -> bool {
    let tree = self.tree.borrow();
    tree
      .popup
      .as_ref()
      .is_some_and(|popup| popup.close || popup.alive.try_with(|_| ()).is_none())
  }
}
