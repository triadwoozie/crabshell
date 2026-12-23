//! A widget's `measured` size: what it takes with nothing limiting it,
//! hidden or not. Each measured widget keeps a copy of its subtree's
//! layout styles in a taffy tree of its own, laid out at max-content, so
//! the window's layout and its caches are never touched, and an unchanged
//! subtree costs one cache hit.

use std::collections::HashMap;
use std::rc::Rc;

use cosmic_text::FontSystem;
use crabshell_reactive::Signal;
use taffy::{AvailableSpace, Display, Position, TaffyTree};

use crate::geometry::{Point, Size};
use crate::layout::{measure_leaf, rounded, shown_display};
use crate::tree::{Node, NodeId, Tree};

/// One widget's `measured` signal and the copy of its subtree.
pub(crate) struct Natural {
  /// The measured widget, in the window's tree.
  node: NodeId,
  signal: Signal<Size>,
  /// What was last written, so an unchanged size writes nothing.
  written: Option<Size>,
  /// The copy, each node's context the window node it stands for.
  copy: TaffyTree<NodeId>,
  /// Each window node's copy, the `revision` it last had and the pass
  /// that last saw it.
  copies: HashMap<NodeId, (taffy::NodeId, u64, u64)>,
  pass: u64,
}

impl Natural {
  pub(crate) fn new(node: NodeId, signal: Signal<Size>) -> Natural {
    let mut copy = TaffyTree::new();
    // As the window's: taffy 0.15.1's rounding can panic.
    copy.disable_rounding();
    Natural {
      node,
      signal,
      written: None,
      copy,
      copies: HashMap::new(),
      pass: 0,
    }
  }

  /// The measured widget.
  pub(crate) fn node(&self) -> NodeId {
    self.node
  }

  /// Brings the copy up to date with `taffy` and lays it out, giving the
  /// size when it isn't the one last written.
  fn measure(&mut self, taffy: &mut TaffyTree<Node>, fonts: &mut FontSystem) -> Option<Size> {
    self.pass += 1;
    let root = self.sync(taffy, self.node)?;
    let stale: Vec<NodeId> = self
      .copies
      .iter()
      .filter(|(_, (_, _, seen))| *seen != self.pass)
      .map(|(id, _)| *id)
      .collect();
    for id in stale {
      if let Some((copy, _, _)) = self.copies.remove(&id) {
        let _ = self.copy.remove(copy);
      }
    }
    let available = taffy::Size {
      width: AvailableSpace::MaxContent,
      height: AvailableSpace::MaxContent,
    };
    let laid = self
      .copy
      .compute_layout_with_measure(root, available, |inputs, _, id, style| {
        let node = id.and_then(|id| taffy.get_node_context_mut(*id));
        measure_leaf(inputs, style, node, fonts)
      });
    if let Err(error) = laid {
      tracing::error!(%error, "taffy failed to measure a widget's natural size");
      return None;
    }
    let layout = rounded(self.copy.layout(root).ok()?, Point::default());
    let size = Size::new(layout.size.width, layout.size.height);
    (self.written != Some(size)).then(|| {
      self.written = Some(size);
      size
    })
  }

  /// Copies window node `id` and everything under it, giving its copy.
  fn sync(&mut self, taffy: &TaffyTree<Node>, id: NodeId) -> Option<taffy::NodeId> {
    let node = taffy.get_node_context(id)?;
    let mut style = taffy.style(id).ok()?.clone();
    if id == self.node {
      // Measured as if shown, wherever it sits.
      if style.display == Display::None {
        style.display = shown_display(node);
      }
      style.position = Position::Relative;
    }
    let revision = node.revision;
    let copy = match self.copies.get(&id) {
      Some(&(copy, _, _)) => copy,
      None => self
        .copy
        .new_leaf_with_context(style.clone(), id)
        .expect("invariant: adding a leaf to taffy never fails"),
    };
    let before = self.copies.insert(id, (copy, revision, self.pass));
    if self.copy.style(copy).is_ok_and(|current| *current != style) {
      let _ = self.copy.set_style(copy, style);
    } else if before.is_some_and(|(_, was, _)| was != revision) {
      // Its text, image or children may have changed.
      let _ = self.copy.mark_dirty(copy);
    }
    let children: Vec<taffy::NodeId> = taffy
      .children(id)
      .unwrap_or_default()
      .into_iter()
      .filter_map(|child| self.sync(taffy, child))
      .collect();
    if self.copy.children(copy).ok().as_deref() != Some(&children[..]) {
      let _ = self.copy.set_children(copy, &children);
    }
    Some(copy)
  }
}

impl Tree {
  /// Measures each `measured` widget's natural size, keeping the sizes
  /// that changed for the window to write once the tree is released, and
  /// forgets the widgets that are gone.
  pub(crate) fn measure_naturals(&mut self, fonts: &mut FontSystem) {
    if self.naturals.is_empty() {
      return;
    }
    let mut naturals = std::mem::take(&mut self.naturals);
    naturals.retain_mut(|natural| {
      if self.taffy.get_node_context(natural.node).is_none() {
        return false;
      }
      if let Some(size) = natural.measure(&mut self.taffy, fonts) {
        let signal = natural.signal;
        let write = move |size| {
          // A signal whose owner is gone just isn't written.
          signal.try_set(size);
        };
        self.measured.push((Rc::new(write), size));
      }
      true
    });
    self.naturals = naturals;
  }
}
