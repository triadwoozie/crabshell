//! Layout: taffy computes flexbox and grid layout over the window's nodes.
//!
//! `Row` and `Column` are flex containers. `Stack` and the window itself are
//! one-cell grids, so every child fills the cell. `Button` is a flex
//! container that centers its child. `Text` and `Icon` report their size
//! through taffy's measure function.
//!
//! A layout runs in three passes. The first walks the tree from the root,
//! hands each node's taffy style to taffy and reshapes text whose content or
//! inherited font changed. The second is taffy's. The third walks the tree
//! again to turn taffy's results into window coordinates, lays text out in
//! its final width, and records as damage every node that moved, appeared
//! or changed.

use std::borrow::Cow;
use std::rc::Rc;

use cosmic_text::FontSystem;
use taffy::prelude::{TaffyGridLine, TaffyGridSpan};
use taffy::{
  AlignContent, AlignItems, AvailableSpace, Dimension, Display, FlexDirection, FlexWrap,
  GridPlacement, JustifyContent, LengthPercentage, LengthPercentageAuto, Line, Overflow, Position,
};

use crate::geometry::{Affine, Point, Projective, Rect};
use crate::scroll::{BAR_MIN_LENGTH, BAR_WIDTH};
use crate::style::{Font, Quarter, Shadow, Style};
use crate::text::{Fonts, TextStyle, fonts_added};
use crate::text_input::{DEFAULT_WIDTH, Moved};
use crate::tree::{Axis, Node, NodeId, NodeKind, Tree, add_damage, centered, icon_rect};
use crate::widgets::{Align, Justify};

/// The kind of container a node sits in, which decides how it is placed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Parent {
  /// A flex container, or nothing for the root.
  Flex,
  /// A `Stack`'s one-cell grid.
  Stack,
  /// A `Grid`, whose children may span cells.
  Grid,
  /// The window's one-cell grid.
  Window,
  /// A scroll view, whose child keeps its full height.
  Scroll,
}

impl Tree {
  /// Lays the window out at `self.size` and records damage. A popup first
  /// takes the size its content wants, rounded up to whole pixels, within
  /// the size the compositor shrank it to.
  pub(crate) fn layout(&mut self, text: &mut Fonts) {
    let root = self.root;
    // A font was added: every text shapes again in a full layout, and the
    // whole window repaints, since text that kept its box may have new
    // glyphs. It's rare, so nothing finer is worth it.
    let font_added = self.fonts_added != fonts_added();
    if font_added {
      self.fonts_added = fonts_added();
      self.needs_layout = true;
    }
    // Only a transform changed: nothing moves in the layout, so taffy
    // isn't asked again. Nor is the pointer: a hover transform that moves
    // its button off a still pointer would unhover it, move it back and
    // hover it again for as long as the pointer stays.
    if self.needs_place && !self.needs_layout {
      self.place(
        root,
        Point::default(),
        Point::default(),
        &mut Vec::new(),
        text.font_system(),
      );
      self.reveal_caret(text.font_system());
      self.reveal_rects(text.font_system());
      self.needs_place = false;
      // Scrolled content moved under the pointer, as a layout would.
      if std::mem::take(&mut self.scrolled) {
        self.pointer_after_layout();
      }
      // A drag holds the hover, but what it would drop on may have moved.
      self.drop_after_place();
      return;
    }
    for shown in std::mem::take(&mut self.shown_since_layout) {
      self.focus_shown_field(shown);
    }
    self.sync(root, Parent::Flex, Font::DEFAULT.into(), text);
    // Before taffy's pass: measuring a text lays its buffer out, and
    // placing lays the shown ones out again in their boxes.
    self.measure_naturals(text.font_system());

    let fonts = text.font_system();
    if self.popup.is_some() {
      let wanted = self.fit_size(fonts, true, true);
      self.size = wanted;
      if let Some(popup) = self.popup.as_mut() {
        popup.wanted = wanted;
        if let Some(limit) = popup.limit {
          self.size = crate::Size::new(
            wanted.width.min(limit.width),
            wanted.height.min(limit.height),
          );
        }
      }
      let mut style = self.taffy.style(root).cloned().unwrap_or_default();
      style.size = definite(self.size);
      let _ = self.taffy.set_style(root, style);
    } else {
      let (fit_w, fit_h) = self.fit_axes();
      if fit_w || fit_h {
        let fitted = self.fit_size(fonts, fit_w, fit_h);
        self.size = fitted;
        let next = (
          if fit_w {
            fitted.width as u32
          } else {
            self.surface.fitted.0
          },
          if fit_h {
            fitted.height as u32
          } else {
            self.surface.fitted.1
          },
        );
        if self.surface.fitted != next {
          self.surface.fitted = next;
          self.surface.changed = true;
        }
        let mut style = self.taffy.style(root).cloned().unwrap_or_default();
        style.size = definite(self.size);
        let _ = self.taffy.set_style(root, style);
      }
    }
    let available = taffy::Size {
      width: AvailableSpace::Definite(self.size.width),
      height: AvailableSpace::Definite(self.size.height),
    };
    let measured =
      self
        .taffy
        .compute_layout_with_measure(root, available, |inputs, _id, node, style| {
          measure_leaf(inputs, style, node, fonts)
        });
    if let Err(error) = measured {
      tracing::error!(%error, "taffy failed to lay out a window");
      return;
    }

    self.place(
      root,
      Point::default(),
      Point::default(),
      &mut Vec::new(),
      fonts,
    );
    self.reveal_caret(fonts);
    self.reveal_rects(fonts);
    if font_added {
      let whole = Rect::new(0.0, 0.0, self.size.width, self.size.height);
      add_damage(&mut self.damage, whole);
    }
    self.needs_layout = false;
    self.needs_place = false;
    self.scrolled = false;
    self.pointer_after_layout();
  }

  /// Scrolls each view around the field that asked, innermost first, the
  /// least that shows its caret, and places the window again, so no frame
  /// shows the caret outside. The views' signals are written once the
  /// tree is released.
  fn reveal_caret(&mut self, fonts: &mut FontSystem) {
    // A field removed since it asked has no path to walk.
    let Some(field) = self.reveal.take().filter(|&id| self.node(id).is_some()) else {
      return;
    };
    for view in self.path_to(field).into_iter().rev().skip(1) {
      let caret = match self.node(field).map(|node| &node.kind) {
        Some(NodeKind::Input(input)) => input.caret,
        _ => return,
      };
      let Some(Node {
        kind: NodeKind::Scroll(scroll),
        content,
        ..
      }) = self.taffy.get_node_context_mut(view)
      else {
        continue;
      };
      let mut moved = false;
      for axis in scroll.active_mut() {
        let (start, end, low, high) = if axis.horizontal {
          (caret.x, caret.right(), content.x, content.right())
        } else {
          (caret.y, caret.bottom(), content.y, content.bottom())
        };
        let to = if start < low {
          axis.shown - (low - start)
        } else if end > high {
          axis.shown + (end - high)
        } else {
          continue;
        };
        let to = to.clamp(0.0, axis.most);
        if to == axis.shown {
          continue;
        }
        axis.offset = to;
        self.offsets.push((axis.signal, to));
        moved = true;
      }
      if moved {
        self.scrolled = true;
        let root = self.root;
        self.place(
          root,
          Point::default(),
          Point::default(),
          &mut Vec::new(),
          fonts,
        );
      }
    }
  }

  /// Scrolls each view whose `ensure_visible` changed the least that
  /// shows its rectangle: a glide if it was drawn and has a transition,
  /// else at once, placing the window again so no frame shows the jump.
  fn reveal_rects(&mut self, fonts: &mut FontSystem) {
    let mut jumped = false;
    for (id, drawn) in std::mem::take(&mut self.revealing) {
      let child = self
        .taffy
        .children(id)
        .ok()
        .and_then(|c| c.first().copied());
      let Some(child) = child.and_then(|child| self.node(child)?.rect) else {
        continue;
      };
      let Some(Node {
        kind: NodeKind::Scroll(scroll),
        content,
        ..
      }) = self.taffy.get_node_context_mut(id)
      else {
        continue;
      };
      let (Some(rect), transition) = (scroll.reveal, scroll.transition) else {
        continue;
      };
      let mut glides = Vec::new();
      for (n, axis) in scroll.active_mut().iter_mut().enumerate() {
        // Along the axis, where the rectangle and the box are with the
        // child at offset 0, and where the view is or is gliding to.
        let (child, start, end, low, high) = if axis.horizontal {
          (child.x, rect.x, rect.right(), content.x, content.right())
        } else {
          (child.y, rect.y, rect.bottom(), content.y, content.bottom())
        };
        let zero = child + axis.shown + axis.overshoot;
        let (start, end) = (zero + start - low, zero + end - low);
        let base = axis.gliding_to().unwrap_or(axis.shown);
        let to = if start < base {
          start
        } else if end > base + (high - low) {
          (end - (high - low)).min(start)
        } else {
          continue;
        };
        let to = to.clamp(0.0, axis.most);
        if to == base {
          continue;
        }
        if drawn && !transition.is_instant() {
          glides.push((n, to));
        } else {
          axis.offset = to;
          self.offsets.push((axis.signal, to));
          jumped = true;
        }
      }
      for (axis, to) in glides {
        self.glide(id, axis, to, transition);
      }
    }
    if jumped {
      self.scrolled = true;
      let root = self.root;
      self.place(
        root,
        Point::default(),
        Point::default(),
        &mut Vec::new(),
        fonts,
      );
    }
  }

  /// The size the window's content wants on each fitted axis, in whole
  /// logical pixels and clamped to 1..=16384 (what layer-shell and
  /// xdg_positioner accept), keeping any non-fitted axis at its fixed size.
  fn fit_size(&mut self, fonts: &mut FontSystem, fit_width: bool, fit_height: bool) -> crate::Size {
    /// The largest logical side Wayland layer-shell and popups take.
    const MAX_FITTED_SIDE: f32 = 16_384.0;
    let root = self.root;
    let fixed_w = if self.size.width > 0.0 {
      self.size.width
    } else {
      self.surface.width as f32
    };
    let fixed_h = if self.size.height > 0.0 {
      self.size.height
    } else {
      self.surface.height as f32
    };
    let mut style = self.taffy.style(root).cloned().unwrap_or_default();
    style.size = taffy::Size {
      width: if fit_width {
        Dimension::auto()
      } else {
        LengthPercentage::length(fixed_w).into()
      },
      height: if fit_height {
        Dimension::auto()
      } else {
        LengthPercentage::length(fixed_h).into()
      },
    };
    let _ = self.taffy.set_style(root, style);
    let available = taffy::Size {
      width: if fit_width {
        AvailableSpace::MaxContent
      } else {
        AvailableSpace::Definite(fixed_w)
      },
      height: if fit_height {
        AvailableSpace::MaxContent
      } else {
        AvailableSpace::Definite(fixed_h)
      },
    };
    let measured =
      self
        .taffy
        .compute_layout_with_measure(root, available, |inputs, _id, node, style| {
          measure_leaf(inputs, style, node, fonts)
        });
    match (measured, self.taffy.layout(root)) {
      // At least 1 px a side: xdg_positioner and layer-shell refuse empty.
      (Ok(()), Ok(layout)) => {
        let layout = rounded(layout, Point::default());
        let width = if fit_width {
          layout.size.width.clamp(1.0, MAX_FITTED_SIDE)
        } else {
          fixed_w
        };
        let height = if fit_height {
          layout.size.height.clamp(1.0, MAX_FITTED_SIDE)
        } else {
          fixed_h
        };
        crate::Size::new(width, height)
      }
      (Err(error), _) => {
        tracing::error!(%error, "taffy failed to measure a window");
        self.size
      }
      (_, Err(error)) => {
        tracing::error!(%error, "taffy has no layout for a window's root");
        self.size
      }
    }
  }

  /// Whether a `measured` widget is `id` or inside it.
  fn holds_measured(&self, id: NodeId) -> bool {
    self.naturals.iter().any(|natural| {
      let mut at = Some(natural.node());
      while let Some(node) = at {
        if node == id {
          return true;
        }
        at = self.taffy.parent(node);
      }
      false
    })
  }

  /// The first pass: gives taffy each node's style, and reshapes text.
  /// `inherited` is the text style inherited from the ancestors.
  fn sync(&mut self, id: NodeId, parent: Parent, inherited: TextStyle, text: &mut Fonts) {
    let size = self.size;
    #[cfg(test)]
    {
      self.synced += 1;
    }
    let Some(node) = self.taffy.get_node_context_mut(id) else {
      return;
    };
    let inherited = inherited.inherit(&node.effective_style());
    let mut reshaped = false;
    match &mut node.kind {
      NodeKind::Text(text_node) => reshaped = text_node.prepare(inherited, text),
      NodeKind::Input(input) => reshaped = input.text.prepare(inherited, text),
      _ => {}
    }
    let changed = node.changed;
    let visible = node.visible;
    let style = taffy_style(node, parent, size);
    let child_parent = match node.kind {
      NodeKind::Root => Parent::Window,
      NodeKind::Stack | NodeKind::Shader(_) => Parent::Stack,
      NodeKind::Grid(_) => Parent::Grid,
      NodeKind::Scroll(_) => Parent::Scroll,
      _ => Parent::Flex,
    };

    let same_style = self.taffy.style(id).is_ok_and(|current| *current == style);
    if !same_style {
      // Setting a style also marks the node for measuring again.
      let _ = self.taffy.set_style(id, style);
    } else if reshaped || changed {
      let _ = self.taffy.mark_dirty(id);
    }
    // New glyphs in the same box move nothing a layout sees.
    if reshaped {
      self.touch(id, true);
    }
    // taffy lays out nothing inside a hidden node, and showing it lays the
    // window out again; a `measured` widget at or under it still reads its
    // styles.
    if !visible && !self.holds_measured(id) {
      return;
    }
    for child in self.taffy.children(id).unwrap_or_default() {
      self.sync(child, child_parent, inherited, text);
    }
  }

  /// The third pass: turns taffy's layout of `id`, relative to its
  /// parent's corner `origin`, into window coordinates, and records damage.
  /// `cumulative` is where taffy put the parent's corner before rounding.
  /// `chain` holds the ancestors' transforms and content shadows,
  /// outermost first. Returns the bounds of `id` and its descendants, in
  /// its parent's coordinates.
  fn place(
    &mut self,
    id: NodeId,
    origin: Point,
    cumulative: Point,
    chain: &mut Vec<Step>,
    fonts: &mut FontSystem,
  ) -> Rect {
    if self.node(id).is_some_and(|node| !node.visible) {
      self.unplace(id);
      return Rect::default();
    }
    let Ok(&unrounded) = self.taffy.layout(id) else {
      return Rect::default();
    };
    let layout = rounded(&unrounded, cumulative);
    let cumulative = Point::new(
      cumulative.x + unrounded.location.x,
      cumulative.y + unrounded.location.y,
    );
    // Where taffy put it; a turned widget's own box is turned into it.
    let slot = Rect::new(
      origin.x + layout.location.x,
      origin.y + layout.location.y,
      layout.size.width,
      layout.size.height,
    );
    let turn = self.node(id).and_then(turn_of);
    let (rect, content) = match (turn, self.node(id)) {
      (Some(turn), Some(node)) => {
        let rect = if turn.swaps() {
          Rect::new(
            slot.x + (slot.width - slot.height) / 2.0,
            slot.y + (slot.height - slot.width) / 2.0,
            slot.height,
            slot.width,
          )
        } else {
          slot
        };
        let padding = node.padding();
        let (left, top) = (padding.left as f32, padding.top as f32);
        let content = Rect::new(
          rect.x + left,
          rect.y + top,
          (rect.width - left - padding.right as f32).max(0.0),
          (rect.height - top - padding.bottom as f32).max(0.0),
        );
        (rect, content)
      }
      _ => {
        let inset_left = layout.padding.left + layout.border.left;
        let inset_top = layout.padding.top + layout.border.top;
        let content = Rect::new(
          slot.x + inset_left,
          slot.y + inset_top,
          (layout.content_box_width()).max(0.0),
          (layout.content_box_height()).max(0.0),
        );
        (slot, content)
      }
    };

    // A scroll view shows its child moved up, or left, by the offset,
    // clamped so neither end scrolls past the box.
    let mut origin = Point::new(rect.x, rect.y);
    if let Some(NodeKind::Scroll(scroll)) = self.node(id).map(|node| &node.kind) {
      // Where the child ends, down and across, with the space after it.
      let (right, bottom) = self
        .taffy
        .children(id)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|child| self.taffy.layout(child).ok())
        .map(|child| rounded(child, cumulative))
        .fold((0.0_f32, 0.0_f32), |(right, bottom), child| {
          (
            right.max(
              child.location.x + child.size.width + layout.padding.right + layout.border.right,
            ),
            bottom.max(
              child.location.y + child.size.height + layout.padding.bottom + layout.border.bottom,
            ),
          )
        });
      let mut placed = [(0.0, 0.0, 0.0); 2];
      for (slot, axis) in placed.iter_mut().zip(scroll.active()) {
        let (end, length) = if axis.horizontal {
          (right, layout.size.width)
        } else {
          (bottom, layout.size.height)
        };
        let most = (end - length).max(0.0);
        let shown = if axis.offset.is_nan() {
          0.0
        } else {
          axis.offset.clamp(0.0, most)
        };
        // An overshoot is only shown, as a paint move of the child.
        let moved = shown + axis.overshoot;
        if axis.horizontal {
          origin.x -= moved;
        } else {
          origin.y -= moved;
        }
        *slot = (shown, most, length);
      }
      if let Some(NodeKind::Scroll(scroll)) = self.node_mut(id).map(|node| &mut node.kind) {
        for (axis, (shown, most, length)) in scroll.active_mut().iter_mut().zip(placed) {
          axis.shown = shown;
          axis.most = most;
          axis.length = length;
        }
      }
    }
    self.begin_slide(id, Point::new(layout.location.x, layout.location.y));
    let Some(node) = self.node_mut(id) else {
      return rect;
    };
    let shown = *node.shown_style();
    if node.effective_style().rotate_layout.is_some()
      && turn.is_none()
      && !std::mem::replace(&mut node.turn_refused, true)
    {
      tracing::warn!(
        "{}: rotate_layout turns only text, icons, images, canvases and captures, so it lays out unturned; turn each of its leaves and stack them in a Column instead",
        node.path
      );
    }
    // The style's own transform works on the place the turn lands in.
    let quarter = turn.map(|turn| quarter(turn, rect));
    let projective = shown
      .projective(slot, node.displace)
      .map(|projective| match quarter {
        Some(quarter) => projective_after(projective, &quarter),
        None => projective,
      });
    let transform = if projective.is_some() {
      None
    } else {
      let own = match (shown.transform(slot), quarter) {
        (Some(own), Some(quarter)) => Some(own.after(&quarter)),
        (own, quarter) => own.or(quarter),
      };
      displaced(own, node.displace)
    };
    node.transform = transform;
    node.projective = projective;
    let own = chain.len();
    chain.extend(transform.map(Step::Transform));
    chain.extend(projective.map(Step::Projective));
    // Inside the transform: the shadow turns with what casts it. A fading
    // one reaches anywhere between its start and its end.
    let refused = node
      .effective_style()
      .shadow
      .is_some_and(|shadow| shadow.follow_content && !shadow.casts_from_content());
    if refused && !std::mem::replace(&mut node.shadow_refused, true) {
      tracing::warn!(
        "{}: a content shadow reaching more than 64 pixels past its content isn't drawn",
        node.path
      );
    }
    chain.extend(content_shadows(node));
    let mut children = Rect::default();
    for child in self.taffy.children(id).unwrap_or_default() {
      children = children.union(self.place(child, origin, cumulative, chain, fonts));
    }
    self.place_bar(id, rect, chain);
    let bounds = self.finish_place(id, rect, content, children, (chain, own), fonts);
    chain.truncate(own);
    bounds
  }

  /// Places scroll view `id`'s bar along its right or bottom edge, inside
  /// the border, and repaints where its handle was and is when it moves,
  /// comes or goes. `chain` ends with the node's own transform.
  fn place_bar(&mut self, id: NodeId, rect: Rect, chain: &[Step]) {
    // Most nodes aren't scroll views, so nothing else is read for them.
    let Some(Node {
      kind: NodeKind::Scroll(scroll),
      style,
      ..
    }) = self.taffy.get_node_context_mut(id)
    else {
      return;
    };
    // A scroll view's style is the style in effect: only a button's
    // differs.
    let border = style.border.map_or([0.0; 4], |border| border.widths());
    let count = scroll.active().len();
    let bar = scroll.bar;
    let shows = |axis: &Axis| bar.filter(|_| axis.most > 0.0);
    // Two bars leave each other the corner they would share.
    let corner = match scroll.active() {
      [main, cross] if shows(main).is_some() && shows(cross).is_some() => {
        bar.map_or(0.0, bar_width)
      }
      _ => 0.0,
    };
    for (n, axis) in scroll.axes.iter_mut().enumerate() {
      let handle = shows(axis)
        .filter(|_| n < count)
        .and_then(|bar| bar_rects(axis, bar, rect, border, corner));
      let old = std::mem::replace(&mut axis.handle, handle);
      if old != handle {
        for (_, shape) in [old, handle].into_iter().flatten() {
          add_damage(&mut self.damage, through(chain, shape));
        }
      }
    }
  }

  /// Forgets where a hidden node and everything in it were, repainting
  /// the area they covered. Shown again, each is placed and painted as a
  /// new one is.
  fn unplace(&mut self, id: NodeId) {
    let mut pending = vec![id];
    while let Some(next) = pending.pop() {
      let Some(node) = self.taffy.get_node_context_mut(next) else {
        continue;
      };
      // Not placed since it was hidden, nor is anything in it.
      if node.rect.take().is_none() {
        continue;
      }
      if next == id {
        add_damage(&mut self.damage, node.window_bounds);
      }
      pending.extend(self.taffy.children(next).unwrap_or_default());
    }
  }

  /// The rest of [`place`](Self::place), once the children are placed:
  /// what node `id` paints, its bounds, and the damage. `chain` ends with
  /// the node's own transform and content shadows, from index `own`.
  fn finish_place(
    &mut self,
    id: NodeId,
    rect: Rect,
    content: Rect,
    children: Rect,
    (chain, own): (&[Step], usize),
    fonts: &mut FontSystem,
  ) -> Rect {
    let Some(node) = self.taffy.get_node_context_mut(id) else {
      return rect.union(children);
    };
    // What the node itself draws: its rectangle, and text or an icon
    // that overflows it. Only a clipping style cuts its children's
    // overflow; otherwise it shows, as in CSS.
    let mut painted = rect;
    let mut redrawn = node.changed;
    let mut caret = None;
    // A fading shadow is drawn anywhere between its start and its end.
    let fading = node.fade.as_ref().map(|fade| Cow::Borrowed(&fade.from));
    for style in [Some(node.effective_style()), fading].into_iter().flatten() {
      if let Some(shadow) = style.shadow.filter(|shadow| !shadow.follow_content) {
        painted = painted.union(shadow.reach(rect));
      }
    }
    match &mut node.kind {
      NodeKind::Text(text) => {
        text.finish(content, fonts);
        painted = painted.union(text.ink_box());
        if let Some((signal, written)) = text.overflows {
          let now = text.overflowing(content.width);
          if written != Some(now) {
            text.overflows = Some((signal, Some(now)));
            self.overflows.push((signal, now));
          }
        }
      }
      // A field's text is cut to its content box, so it paints only its
      // own rectangle.
      NodeKind::Input(input) => {
        input.finish(content, fonts);
        match input.place(content) {
          Moved::Nothing => {}
          Moved::Caret(from) => caret = Some([from, input.caret]),
          Moved::All => redrawn = true,
        }
      }
      NodeKind::Icon(icon) => painted = painted.union(icon_rect(content, icon.size)),
      NodeKind::Image(image) if !image.preload => {
        painted = painted.union(centered(content, image.width, image.height));
      }
      _ => {}
    }
    // Repaint what the node drew where it was and draws where it is
    // now. A node that draws nothing itself, like a spacer, adds no
    // damage; its children report their own.
    let window_painted = through(chain, painted);
    let drawn = if node.draws() {
      window_painted
    } else {
      Rect::default()
    };
    match node.rect {
      None => add_damage(&mut self.damage, drawn),
      Some(_) if node.window_painted != window_painted || redrawn => {
        add_damage(&mut self.damage, node.drawn);
        add_damage(&mut self.damage, drawn);
      }
      Some(_) => {
        for at in caret.into_iter().flatten() {
          add_damage(&mut self.damage, through(chain, at.intersect(rect)));
        }
      }
    }
    node.drawn = drawn;
    let clips = node.clips();
    let children = if clips {
      children.intersect(rect)
    } else {
      children
    };
    let inside = painted.union(children);
    let window_bounds = through(chain, inside);
    // A clip that came, went or changed shape shows or hides parts of
    // children that themselves didn't change, and a content shadow that
    // did is cast by every child too.
    let casts = chain[own..]
      .iter()
      .any(|step| matches!(step, Step::Shadow(_)));
    if (clips || node.clips || casts || node.casts)
      && node.rect.is_some()
      && (node.changed || node.window_bounds != window_bounds)
    {
      add_damage(&mut self.damage, node.window_bounds);
      add_damage(&mut self.damage, window_bounds);
    }
    let bounds = through(&chain[own..], inside);
    if let Some(signal) = node.geometry
      && node.written != Some(rect)
    {
      node.written = Some(rect);
      self.geometry.push((signal, rect));
    }
    if let Some(signal) = node.mapped {
      let mapped = transformed(chain, rect);
      if node.mapped_written != Some(mapped) {
        node.mapped_written = Some(mapped);
        self.geometry.push((signal, mapped));
      }
    }
    let size = crate::Size::new(rect.width, rect.height);
    if let Some(measure) = &node.measure
      && node.measured != Some(size)
    {
      node.measured = Some(size);
      self.measured.push((Rc::clone(measure), size));
    }
    // Moved within its own coordinates, not by a transform around it.
    let moved = node.rect != Some(rect) || node.painted != painted || redrawn || caret.is_some();
    node.clips = clips;
    node.casts = casts;
    node.plain = chain.is_empty();
    node.rect = Some(rect);
    node.content = content;
    node.painted = painted;
    node.bounds = bounds;
    // What casts a content shadow is inside the transform.
    node.inner_bounds = match chain.get(own) {
      Some(Step::Transform(_) | Step::Projective(_)) => through(&chain[own + 1..], inside),
      _ => through(&chain[own..], inside),
    };
    node.window_bounds = window_bounds;
    node.window_painted = window_painted;
    node.changed = false;
    if moved {
      self.touch(id, true);
    }
    bounds
  }
}

/// One step out from a node's coordinates to its parent's, for working
/// out where its painting lands.
#[derive(Clone, Copy)]
pub(crate) enum Step {
  /// The node's 2D affine transform.
  Transform(Affine),
  /// The node's 3D planar projective transform.
  Projective(Projective),
  /// A shadow cast by what the node and its children draw, which reaches
  /// past what casts it.
  Shadow(Shadow),
}

/// Rounds `layout` as taffy's own rounding would, from `cumulative`, where
/// taffy put its parent's corner. taffy's pass is off: in 0.15.1 it reads
/// absolute children a container no longer has and panics.
pub(crate) fn rounded(layout: &taffy::Layout, cumulative: Point) -> taffy::Layout {
  let round = |value: f32| (value + 0.5).floor();
  let (x, y) = (
    cumulative.x + layout.location.x,
    cumulative.y + layout.location.y,
  );
  let (width, height) = (layout.size.width, layout.size.height);
  let start = |at: f32, by: f32| round(at + by) - round(at);
  let end = |at: f32, length: f32, by: f32| round(at + length) - round(at + length - by);
  let mut out = *layout;
  out.location.x = round(x) - round(cumulative.x);
  out.location.y = round(y) - round(cumulative.y);
  out.size.width = start(x, width);
  out.size.height = start(y, height);
  out.border.left = start(x, layout.border.left);
  out.border.right = end(x, width, layout.border.right);
  out.border.top = start(y, layout.border.top);
  out.border.bottom = end(y, height, layout.border.bottom);
  out.padding.left = start(x, layout.padding.left);
  out.padding.right = end(x, width, layout.padding.right);
  out.padding.top = start(y, layout.padding.top);
  out.padding.bottom = end(y, height, layout.padding.bottom);
  out
}

/// The content shadows `node` casts, a fading one's too, as steps out
/// of it.
fn content_shadows(node: &Node) -> Vec<Step> {
  let fading = node.fade.as_ref().map(|fade| Cow::Borrowed(&fade.from));
  [Some(node.effective_style()), fading]
    .into_iter()
    .flatten()
    .filter_map(|style| style.shadow)
    .filter(Shadow::casts_from_content)
    .map(Step::Shadow)
    .collect()
}

impl Tree {
  /// Where `rect`, in the coordinates node `id`'s rectangle is in, lands
  /// in the window, as the place pass works it out: through the
  /// transforms and content shadows of the node and its ancestors.
  pub(crate) fn window_area(&self, id: NodeId, rect: Rect) -> Rect {
    let chain: Vec<Step> = self
      .path_to(id)
      .into_iter()
      .filter_map(|id| self.node(id))
      .flat_map(|node| {
        node
          .transform
          .map(Step::Transform)
          .into_iter()
          .chain(node.projective.map(Step::Projective))
          .chain(content_shadows(node))
      })
      .collect();
    through(&chain, rect)
  }
}

/// Where `rect`, in the innermost space of `chain`, lands in the window:
/// through each step from the innermost out. A transform grows it by a
/// logical pixel first, since a transformed layer is filtered bilinearly
/// and bleeds up to half a pixel past its content; a content shadow adds
/// the shadow it casts.
pub(crate) fn through(chain: &[Step], rect: Rect) -> Rect {
  chain.iter().rev().fold(rect, |rect, step| {
    // A line, empty itself, would cover an area once turned.
    if rect.is_empty() {
      return rect;
    }
    match step {
      Step::Transform(transform) => transform.map_rect(rect.outset(1.0)),
      Step::Projective(projective) => projective.map_rect(rect.outset(1.0)),
      Step::Shadow(shadow) => rect.union(shadow.reach(rect)),
    }
  })
}

/// The box around `rect`, in the innermost space of `chain`, once each
/// transform in it, from the innermost out, has moved it.
fn transformed(chain: &[Step], rect: Rect) -> Rect {
  chain.iter().rev().fold(rect, |rect, step| match step {
    Step::Transform(transform) => transform.map_rect(rect),
    Step::Projective(projective) => projective.map_rect(rect),
    Step::Shadow(_) => rect,
  })
}

/// `transform`, then a slide's move `by`, in the parent's coordinates.
fn displaced(transform: Option<Affine>, by: Point) -> Option<Affine> {
  if by == Point::default() {
    return transform;
  }
  let mut moved = transform.unwrap_or(Affine {
    sx: 1.0,
    ky: 0.0,
    kx: 0.0,
    sy: 1.0,
    tx: 0.0,
    ty: 0.0,
  });
  moved.tx += by.x;
  moved.ty += by.y;
  Some(moved)
}

/// A scroll bar's track and handle inside `rect`, a scroll view's box
/// with a border `border` wide each side, clockwise from the top: as long
/// as the part shown, placed by the offset shown, and never shorter than
/// [`BAR_MIN_LENGTH`] unless the track is.
fn bar_rects(
  axis: &Axis,
  bar: Style,
  rect: Rect,
  [top, right, bottom, left]: [f32; 4],
  corner: f32,
) -> Option<(Rect, Rect)> {
  let width = bar_width(bar);
  let (along, start) = if axis.horizontal {
    (rect.width - left - right - corner, rect.x + left)
  } else {
    (rect.height - top - bottom - corner, rect.y + top)
  };
  if along <= 0.0 {
    return None;
  }
  let view = if axis.horizontal {
    rect.width
  } else {
    rect.height
  };
  let length = (along * view / (view + axis.most))
    .max(BAR_MIN_LENGTH)
    .min(along);
  let at = start + (along - length) * axis.shown / axis.most;
  Some(if axis.horizontal {
    let y = rect.bottom() - bottom - width;
    (
      Rect::new(start, y, along, width),
      Rect::new(at, y, length, width),
    )
  } else {
    let x = rect.right() - right - width;
    (
      Rect::new(x, start, width, along),
      Rect::new(x, at, width, length),
    )
  })
}

/// A scroll bar's thickness: its style's `width`, or 6.
fn bar_width(bar: Style) -> f32 {
  bar
    .width
    .filter(|w| w.is_finite() && *w > 0.0)
    .unwrap_or(BAR_WIDTH)
}

/// taffy's size for a leaf: the one it was given, or measured. Placing it
/// lays its text out in that size, so taffy's last pass, which gives both
/// sides, measures nothing.
pub(crate) fn measure_leaf(
  inputs: taffy::LayoutInput,
  style: &taffy::Style,
  node: Option<&mut Node>,
  fonts: &mut FontSystem,
) -> taffy::LayoutOutput {
  let given = inputs.run_mode == taffy::RunMode::PerformLayout
    && inputs.known_dimensions.width.is_some()
    && inputs.known_dimensions.height.is_some();
  taffy::compute_leaf_layout(
    inputs,
    style,
    |_, _| 0.0,
    |known, available| match given {
      true => taffy::Size::ZERO,
      false => measure(node, fonts, known, available),
    },
  )
}

/// Measures a leaf as [`measure_own`] does, on its side when it is
/// turned a quarter.
fn measure(
  node: Option<&mut Node>,
  fonts: &mut FontSystem,
  known: taffy::Size<Option<f32>>,
  available: taffy::Size<AvailableSpace>,
) -> taffy::Size<f32> {
  if node
    .as_deref()
    .and_then(turn_of)
    .is_some_and(Quarter::swaps)
  {
    swapped(measure_own(node, fonts, swapped(known), swapped(available)))
  } else {
    measure_own(node, fonts, known, available)
  }
}

/// The quarter turn `node` is laid out in: its style's, when it is a leaf
/// that can turn.
fn turn_of(node: &Node) -> Option<Quarter> {
  let turn = node.effective_style().rotate_layout?;
  matches!(
    node.kind,
    NodeKind::Text(_)
      | NodeKind::Icon(_)
      | NodeKind::Image(_)
      | NodeKind::Canvas(_)
      | NodeKind::Capture(_)
  )
  .then_some(turn)
}

/// `size` on its side.
fn swapped<T>(size: taffy::Size<T>) -> taffy::Size<T> {
  taffy::Size {
    width: size.height,
    height: size.width,
  }
}

/// `turn` about the middle of `rect`.
fn quarter(turn: Quarter, rect: Rect) -> Affine {
  let (sin, cos) = turn.sin_cos();
  let (x, y) = (rect.x + rect.width / 2.0, rect.y + rect.height / 2.0);
  Affine {
    sx: cos,
    ky: sin,
    kx: -sin,
    sy: cos,
    tx: x - (cos * x - sin * y),
    ty: y - (sin * x + cos * y),
  }
}

/// `inner`, then `outer`.
fn projective_after(outer: Projective, inner: &Affine) -> Projective {
  let inner = [
    [inner.sx, inner.kx, inner.tx],
    [inner.ky, inner.sy, inner.ty],
    [0.0, 0.0, 1.0],
  ];
  Projective {
    m: std::array::from_fn(|row| {
      std::array::from_fn(|column| (0..3).map(|k| outer.m[row][k] * inner[k][column]).sum())
    }),
  }
}

/// Measures a leaf: text through its buffer, an icon as a square, an
/// image at its size.
fn measure_own(
  node: Option<&mut Node>,
  fonts: &mut FontSystem,
  known: taffy::Size<Option<f32>>,
  available: taffy::Size<AvailableSpace>,
) -> taffy::Size<f32> {
  match node.map(|node| &mut node.kind) {
    Some(NodeKind::Text(text)) => text.measure(fonts, known, available),
    // An area is as tall as its lines, and wraps them at its width, or
    // else is as wide as its longest, plus the caret.
    Some(NodeKind::Input(input)) if input.edit.multiline => {
      let wrap = input.text.wrap;
      let width = known.width.or(wrap.then_some(DEFAULT_WIDTH));
      // Aligned lines wrap left of the caret's last pixel, as
      // `InputNode::finish` lays them out.
      let room = |width: f32| match wrap && input.text.aligned() {
        true => (width - 1.0).max(0.0),
        false => width,
      };
      let known = taffy::Size {
        width: width.map(room),
        height: known.height,
      };
      let lines = input.text.measure(fonts, known, available);
      taffy::Size {
        width: width.unwrap_or((lines.width + 1.0).max(DEFAULT_WIDTH)),
        height: lines.height,
      }
    }
    // A field is as tall as a line and doesn't grow as it is typed in.
    Some(NodeKind::Input(input)) => {
      let line = input.text.measure(fonts, known, available);
      taffy::Size {
        width: known.width.unwrap_or(DEFAULT_WIDTH),
        height: line.height,
      }
    }
    // A preload image takes no room.
    Some(NodeKind::Image(image)) if image.preload => taffy::Size {
      width: known.width.unwrap_or(0.0),
      height: known.height.unwrap_or(0.0),
    },
    Some(NodeKind::Image(image)) => taffy::Size {
      width: known.width.unwrap_or(image.width as f32),
      height: known.height.unwrap_or(image.height as f32),
    },
    Some(NodeKind::Icon(icon)) => {
      let side = icon.size as f32;
      taffy::Size {
        width: known.width.unwrap_or(side),
        height: known.height.unwrap_or(side),
      }
    }
    _ => taffy::Size {
      width: known.width.unwrap_or(0.0),
      height: known.height.unwrap_or(0.0),
    },
  }
}

/// The taffy style for `node`, which sits in a `parent` container. `size`
/// is the window's, which the root takes.
fn taffy_style(node: &Node, parent: Parent, size: crate::Size) -> taffy::Style {
  let padding = node.padding();
  let side = |pixels: u32| LengthPercentage::length(pixels as f32);
  let mut style = taffy::Style {
    padding: taffy::Rect {
      left: side(padding.left),
      right: side(padding.right),
      top: side(padding.top),
      bottom: side(padding.bottom),
    },
    // taffy's default, static, isn't a containing block, so an absolute
    // child would be placed from the window instead of its parent.
    position: Position::Relative,
    display: shown_display(node),
    ..taffy::Style::default()
  };
  match &node.kind {
    NodeKind::Root => {
      style.size = definite(size);
      style.grid_template_columns = vec![taffy::prelude::fr(1.0)];
      style.grid_template_rows = vec![taffy::prelude::fr(1.0)];
    }
    NodeKind::Flex(flex) => {
      style.flex_direction = match (flex.column, flex.reverse) {
        (false, false) => FlexDirection::Row,
        (false, true) => FlexDirection::RowReverse,
        (true, false) => FlexDirection::Column,
        (true, true) => FlexDirection::ColumnReverse,
      };
      if flex.wrap {
        style.flex_wrap = FlexWrap::Wrap;
        // Lines pack at the start, as Qt's Flow does, rather than
        // stretch to share a taller box, as CSS's do.
        style.align_content = AlignContent::FLEX_START;
      }
      if flex.grow {
        style.flex_grow = 1.0;
      }
      let gap = LengthPercentage::length(flex.gap as f32);
      style.gap = taffy::Size {
        width: gap,
        height: gap,
      };
      style.align_items = align_items(flex.align);
      style.justify_content = match flex.justify {
        // Flex starts and ends, which a reversed row swaps.
        Justify::Start => JustifyContent::FLEX_START,
        Justify::Center => JustifyContent::CENTER,
        Justify::End => JustifyContent::FLEX_END,
        Justify::SpaceBetween => JustifyContent::SPACE_BETWEEN,
        Justify::SpaceAround => JustifyContent::SPACE_AROUND,
        Justify::SpaceEvenly => JustifyContent::SPACE_EVENLY,
      };
    }
    NodeKind::Grid(grid) => {
      // `minmax(0, 1fr)`: equal widths, whatever the content wants.
      let column = taffy::prelude::minmax(
        taffy::MinTrackSizingFunction::length(0.0),
        taffy::MaxTrackSizingFunction::fr(1.0),
      );
      let count = grid.columns.clamp(1, u32::from(u16::MAX)) as u16;
      style.grid_template_columns = vec![taffy::prelude::repeat(count, vec![column])];
      // Rows as tall as their content, packed at the top, rather than
      // stretched to share a taller grid, as CSS's are.
      style.align_content = AlignContent::START;
      let gap = |own: Option<u32>| LengthPercentage::length(own.unwrap_or(grid.gap) as f32);
      style.gap = taffy::Size {
        width: gap(grid.column_gap),
        height: gap(grid.row_gap),
      };
    }
    NodeKind::Stack | NodeKind::Shader(_) => {}
    NodeKind::Scroll(scroll) => {
      // As in CSS, a scroll container isn't held to its content's size.
      if scroll.both {
        // The child takes its own width along the row and, not
        // stretched, its own height.
        style.flex_direction = FlexDirection::Row;
        style.align_items = AlignItems::START;
        style.overflow = taffy::Point {
          x: Overflow::Scroll,
          y: Overflow::Scroll,
        };
      } else if scroll.horizontal {
        style.flex_direction = FlexDirection::Row;
        style.overflow = taffy::Point {
          x: Overflow::Scroll,
          y: Overflow::Visible,
        };
      } else {
        style.flex_direction = FlexDirection::Column;
        style.overflow = taffy::Point {
          x: Overflow::Visible,
          y: Overflow::Scroll,
        };
      }
      style.scrollbar_width = 0.0;
    }
    NodeKind::Spacer => style.flex_grow = 1.0,
    NodeKind::Button(_) => {
      style.align_items = AlignItems::CENTER;
      style.justify_content = JustifyContent::CENTER;
    }
    NodeKind::Text(_)
    | NodeKind::Icon(_)
    | NodeKind::Image(_)
    | NodeKind::Capture(_)
    | NodeKind::Canvas(_)
    | NodeKind::Input(_) => {}
  }
  if !node.visible {
    style.display = Display::None;
  }
  // A size the style sets wins over the content's, but never over the
  // window's own.
  let own = node.effective_style();
  if !matches!(node.kind, NodeKind::Root) {
    own_layout(&mut style, &own, parent);
  }
  if turn_of(node).is_some_and(Quarter::swaps) {
    // Its place is its own box on its side.
    style.size = swapped(style.size);
    style.min_size = swapped(style.min_size);
    style.max_size = swapped(style.max_size);
    let padding = style.padding;
    style.padding = taffy::Rect {
      left: padding.top,
      right: padding.bottom,
      top: padding.left,
      bottom: padding.right,
    };
  }
  if parent == Parent::Scroll {
    // A child with a height of its own would otherwise shrink to what its
    // content needs.
    style.flex_shrink = 0.0;
  }
  // A cell would be an absolute child's containing block, not the
  // parent's padding box.
  if matches!(parent, Parent::Stack | Parent::Window) && !own.absolute() {
    let cell = Line {
      start: GridPlacement::from_line_index(1),
      end: GridPlacement::from_span(1),
    };
    style.grid_row = cell.clone();
    style.grid_column = cell;
  }
  if parent == Parent::Grid
    && let Some((columns, rows)) = own.span
  {
    let span = |cells: u32| GridPlacement::from_span(cells.clamp(1, u32::from(u16::MAX)) as u16);
    style.grid_column = Line {
      start: span(columns),
      end: GridPlacement::Auto,
    };
    style.grid_row = Line {
      start: span(rows),
      end: GridPlacement::Auto,
    };
  }
  style
}

/// The display `node` has while shown: the window, grids and stacks are
/// grids, the rest flex boxes.
pub(crate) fn shown_display(node: &Node) -> Display {
  match node.kind {
    NodeKind::Root | NodeKind::Grid(_) | NodeKind::Stack | NodeKind::Shader(_) => Display::Grid,
    _ => Display::Flex,
  }
}

/// What a widget's own style says about its place: sizes, flex fields,
/// alignment and absolute position. A number that isn't finite is unset.
fn own_layout(style: &mut taffy::Style, own: &Style, parent: Parent) {
  let finite = |value: Option<f32>| value.filter(|value| value.is_finite());
  let length = |value: Option<f32>| match finite(value) {
    Some(value) => Dimension::length(value.max(0.0)),
    None => Dimension::auto(),
  };
  let limit = |value: Option<f32>, none: LengthPercentageAuto| match finite(value) {
    Some(value) => LengthPercentageAuto::length(value.max(0.0)),
    None => none,
  };
  style.size = taffy::Size {
    width: length(own.width),
    height: length(own.height),
  };
  // As in CSS, an item can't be smaller than its content by default.
  // The window's size comes from the compositor, so its child is exactly
  // that size, and content too wide overflows inside it.
  let least = if parent == Parent::Window {
    LengthPercentageAuto::length(0.0)
  } else {
    LengthPercentageAuto::auto()
  };
  style.min_size = taffy::Size {
    width: limit(own.min_width, least),
    height: limit(own.min_height, least),
  };
  style.max_size = taffy::Size {
    width: limit(own.max_width, LengthPercentageAuto::auto()),
    height: limit(own.max_height, LengthPercentageAuto::auto()),
  };
  if let Some(grow) = finite(own.grow) {
    style.flex_grow = grow.max(0.0);
  }
  if let Some(shrink) = finite(own.shrink) {
    style.flex_shrink = shrink.max(0.0);
  }
  if let Some(basis) = finite(own.basis) {
    style.flex_basis = Dimension::length(basis.max(0.0));
  }
  style.align_self = own.align_self.map(align_items);
  style.justify_self = own.justify_self.map(align_items);
  if own.absolute() {
    let inset = |value: Option<f32>| match finite(value) {
      Some(value) => LengthPercentageAuto::length(value),
      None => LengthPercentageAuto::auto(),
    };
    style.position = Position::Absolute;
    style.inset = taffy::Rect {
      left: inset(own.left),
      right: inset(own.right),
      top: inset(own.top),
      bottom: inset(own.bottom),
    };
  }
}

/// `align` as taffy's.
fn align_items(align: Align) -> AlignItems {
  match align {
    Align::Start => AlignItems::START,
    Align::Center => AlignItems::CENTER,
    Align::End => AlignItems::END,
    Align::Stretch => AlignItems::STRETCH,
  }
}

/// A taffy size of exactly `size`.
fn definite(size: crate::Size) -> taffy::Size<taffy::Dimension> {
  taffy::Size {
    width: taffy::Dimension::length(size.width),
    height: taffy::Dimension::length(size.height),
  }
}
