//! Changing nodes, the fades and slides a change starts, and what each
//! change invalidates.

use std::rc::Rc;
use std::time::Instant;

use super::node::{
  ButtonNode, Fade, Flex, GridNode, IconNode, ImageNode, Node, NodeKind, Run, ScrollNode,
};
use super::{Change, NodeId, Tree, add_damage};
use crate::animation::{self, SpringMotion, Transition};
use crate::geometry::{Point, Rect};
use crate::style::Property;
use crate::text::TextNode;
use crate::text_input::InputNode;

impl Tree {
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

  pub(super) fn update_flex(&mut self, id: NodeId, f: impl FnOnce(&mut Flex) -> Change) {
    self.update(id, |node| match &mut node.kind {
      NodeKind::Flex(flex) => f(flex),
      _ => Change::None,
    });
  }

  pub(super) fn update_grid(&mut self, id: NodeId, f: impl FnOnce(&mut GridNode) -> Change) {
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

  pub(super) fn update_text(&mut self, id: NodeId, f: impl FnOnce(&mut TextNode) -> bool) {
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

  /// Changes a field; anything about it may move the caret, so it is
  /// placed again, and a focused one's caret is shown. Only a change of
  /// the text shown needs a layout.
  pub(crate) fn update_input(&mut self, id: NodeId, f: impl FnOnce(&mut InputNode)) {
    let before = self.field_before(id);
    self.update(id, |node| match &mut node.kind {
      NodeKind::Input(input) => {
        f(input);
        if input.text.needs_shaping() {
          Change::Layout
        } else {
          Change::None
        }
      }
      _ => Change::None,
    });
    // Placing it finds what moved and repaints that.
    self.needs_place = true;
    if self.keyboard.focused == Some(id) {
      self.reveal = Some(id);
    }
    self.field_changed(id, before);
  }

  /// Writes field `id`'s text to its signal, after `max_length` cut it.
  pub(super) fn write_back(&self, id: NodeId) {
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
