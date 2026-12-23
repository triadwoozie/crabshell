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

use std::cell::{RefCell, RefMut};
use std::collections::HashSet;
use std::rc::{Rc, Weak};

use crabshell_reactive::Signal;
use taffy::TaffyTree;

use crate::access::Accessibility;
use crate::cx::{Anchor, Cx};
use crate::floating::FloatingState;
use crate::geometry::{Point, Rect, Size};
use crate::input::Pointer;
use crate::keyboard::{Clipboard, Keyboard};
use crate::natural::Natural;
use crate::region::Region;
use crate::widgets::Measure;
use crate::window::{Anchors, DEFAULT_NAMESPACE, KeyboardFocus, Layer, Margins, Output, Window};

mod mount;
mod node;
mod update;

pub(crate) use node::{Axis, ButtonNode, ImageNode, Node, NodeKind, ScrollNode};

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
