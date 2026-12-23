//! `children_keyed`: a list of children that follows a list of items,
//! keeping each child while its item's key stays in the list, and while
//! it leaves when the list has an exit.

use std::cell::RefCell;
use std::collections::HashSet;
use std::collections::hash_map::{self, HashMap};
use std::hash::Hash;
use std::panic::{self, AssertUnwindSafe};
use std::rc::{Rc, Weak};
use std::time::Duration;

use crabshell_reactive::{Memo, Owner, Signal, untrack};

use crate::animation::{self, Transition};
use crate::cx::Cx;
use crate::input::panic_message;
use crate::prop::{Prop, PropKind};
use crate::timer::Timer;
use crate::tree::{NodeId, Tree, borrow};
use crate::widgets::{Element, Stack, Widget};

/// Where a keyed list lives: which child group of which container.
pub(crate) struct KeyedSlot {
  pub(crate) tree: Weak<RefCell<Tree>>,
  pub(crate) container: NodeId,
  pub(crate) group: usize,
  /// The container's context; each item gets a child of it.
  pub(crate) cx: Cx,
  /// The container's widget path, for log lines.
  pub(crate) path: Rc<str>,
}

/// Starts a keyed list once its container is in a window. The closures are
/// type-erased here, so containers don't carry the item types.
pub(crate) type KeyedMount = Box<dyn FnOnce(KeyedSlot)>;

/// How long a leaving child stays, as a value or a binding.
type Exit = Rc<dyn Fn() -> Duration>;

/// How the children a change moves slide, as a value or a binding.
type Displaced = Rc<dyn Fn() -> Transition>;

/// A keyed list before its container is in a window, with the exit and
/// slide that `exit` and `displaced` may still set.
pub(crate) struct KeyedList {
  pub(crate) exit: Option<Prop<Duration>>,
  pub(crate) displaced: Option<Prop<Transition>>,
  start: Start,
}

/// Starts the list in its slot, with its exit and slide.
type Start = Box<dyn FnOnce(KeyedSlot, Option<Exit>, Option<Displaced>)>;

impl KeyedList {
  pub(crate) fn into_mount(self) -> KeyedMount {
    let KeyedList {
      exit,
      displaced,
      start,
    } = self;
    Box::new(move |slot| start(slot, exit.map(Prop::shared), displaced.map(Prop::shared)))
  }
}

/// One item's child.
struct Entry<T> {
  /// Owns the item's signal, memo and everything `view` created.
  cx: Cx,
  value: Signal<T>,
  node: NodeId,
  /// What its context's `leaving` reads, in a list with an exit.
  leaving: Option<Signal<bool>>,
  /// The owner and timer of its exit while it leaves. The owner goes when
  /// its key comes back, so a child holds one timer however often it
  /// leaves.
  exit: Option<(Owner, Timer)>,
}

/// The element `view` builds. If it panics, that is logged and an empty
/// `Stack` stands in, so the other items still show and keep their places.
fn build<W: Widget>(label: &str, view: impl FnOnce() -> W) -> Element {
  match panic::catch_unwind(AssertUnwindSafe(|| Box::new(view()).into_element())) {
    Ok(element) => element,
    Err(payload) => {
      tracing::error!(
        "{label}: building an item panicked; it shows empty: {}",
        panic_message(payload.as_ref())
      );
      Box::new(Stack::new()).into_element()
    }
  }
}

/// The slide of the children a change moves, read untracked, or `None`
/// for a jump. If the binding panics, that is logged and they jump.
fn displaced_transition(label: &str, displaced: &dyn Fn() -> Transition) -> Option<Transition> {
  match panic::catch_unwind(AssertUnwindSafe(|| untrack(displaced))) {
    Ok(transition) => (!transition.is_instant()).then_some(transition),
    Err(payload) => {
      tracing::error!(
        "{label}: its displaced transition panicked; the children jump: {}",
        panic_message(payload.as_ref())
      );
      None
    }
  }
}

/// How long a child leaves for, read untracked as its key leaves. If the
/// binding panics, that is logged and the child goes at once.
fn exit_duration(label: &str, exit: &dyn Fn() -> Duration) -> Duration {
  match panic::catch_unwind(AssertUnwindSafe(|| untrack(exit))) {
    Ok(duration) => duration,
    Err(payload) => {
      tracing::error!(
        "{label}: its exit panicked; the child goes at once: {}",
        panic_message(payload.as_ref())
      );
      Duration::ZERO
    }
  }
}

/// `nodes` with the `leaving` ones put back: each right after the child
/// before it in `order`, the last order, and one that was first stays
/// first.
fn with_leaving(nodes: Vec<NodeId>, order: &[NodeId], leaving: &HashSet<NodeId>) -> Vec<NodeId> {
  let kept: HashSet<NodeId> = nodes.iter().copied().collect();
  let mut after: HashMap<Option<NodeId>, Vec<NodeId>> = HashMap::new();
  let mut before = None;
  for &node in order {
    if leaving.contains(&node) {
      after.entry(before).or_default().push(node);
    } else if kept.contains(&node) {
      before = Some(node);
    }
  }
  let mut all = after.remove(&None).unwrap_or_default();
  for node in nodes {
    all.push(node);
    all.extend(after.remove(&Some(node)).unwrap_or_default());
  }
  all
}

pub(crate) fn mount<T, K, W>(
  mut items: impl FnMut() -> Vec<T> + 'static,
  mut key: impl FnMut(&T) -> K + 'static,
  mut view: impl FnMut(&Cx, Memo<T>) -> W + 'static,
) -> KeyedList
where
  T: Clone + PartialEq + 'static,
  K: Eq + Hash + 'static,
  W: Widget,
{
  let start = move |slot: KeyedSlot, exit: Option<Exit>, displaced: Option<Displaced>| {
    let label = format!("{}.children", slot.path);
    let mut entries: HashMap<K, Entry<T>> = HashMap::new();
    let mut order: Vec<NodeId> = Vec::new();
    let mut warned = false;
    // An exit timer sets `finished` as it ends, which reruns the list.
    let exit = exit.map(|exit| (exit, slot.cx.signal(())));
    let cx = slot.cx.clone();
    let name = label.clone();
    cx.effect(move || {
      if let Some((_, finished)) = &exit {
        finished.get();
      }
      let list = items();

      // Keys aren't `Clone`, so the map that finds duplicates owns them,
      // then hands each back to its item's place.
      let mut places: HashMap<K, usize> = HashMap::with_capacity(list.len());
      let mut firsts: Vec<(Option<K>, T)> = Vec::with_capacity(list.len());
      for item in list {
        match places.entry(key(&item)) {
          hash_map::Entry::Vacant(place) => {
            place.insert(firsts.len());
            firsts.push((None, item));
          }
          hash_map::Entry::Occupied(_) if !warned => {
            tracing::warn!("{label}: two items have the same key; showing the first");
            warned = true;
          }
          hash_map::Entry::Occupied(_) => {}
        }
      }
      for (item_key, place) in places {
        firsts[place].0 = Some(item_key);
      }
      let next = firsts.into_iter().map(|(item_key, item)| {
        let item_key = item_key.expect("invariant: every place in the map came from an item");
        (item_key, item)
      });

      // Reuse the children whose keys stay. Build the new ones' widgets
      // now, before the tree is borrowed, without tracking what `view`
      // reads, so this effect doesn't rerun for it.
      let mut old = std::mem::take(&mut entries);
      let mut added = Vec::new();
      let mut kept = Vec::with_capacity(next.len());
      for (item_key, item) in next {
        match old.remove(&item_key) {
          Some(mut entry) => {
            // Its memo tells the child only if the value changed.
            entry.value.set(item);
            // Back while leaving: it stays, and its exit's timer goes.
            if let Some(leaving) = entry.leaving
              && leaving.get_untracked()
            {
              leaving.set(false);
              if let Some((owner, _)) = entry.exit.take() {
                owner.dispose();
              }
            }
            kept.push((item_key, Some(entry)));
          }
          None => {
            let cx = slot.cx.child();
            let leaving = exit.as_ref().map(|_| cx.signal(false));
            let cx = match leaving {
              Some(leaving) => cx.in_item(leaving.read_only()),
              None => cx,
            };
            let value = cx.signal(item);
            let memo = cx.memo(move || value.get());
            let element = untrack(|| build(&label, || view(&cx, memo)));
            added.push((cx, value, leaving, element));
            kept.push((item_key, None));
          }
        }
      }

      // The keys that left go now, or start or go on leaving.
      let mut removed = Vec::new();
      let mut going = Vec::new();
      for (item_key, mut entry) in old {
        let (Some((duration, finished)), Some(leaving)) = (exit.as_ref(), entry.leaving) else {
          removed.push(entry);
          continue;
        };
        if !leaving.get_untracked() {
          let duration = exit_duration(&label, duration.as_ref());
          // An exit of 0 removes at once, as a list without one does.
          if duration.is_zero() {
            removed.push(entry);
            continue;
          }
          leaving.set(true);
          let finished = *finished;
          let scope = entry.cx.child();
          let timer = scope.after(duration, move || {
            finished.try_set(());
          });
          // Or sooner, once nothing in it moves.
          if let Some(activity) = entry.cx.activity.clone() {
            animation::watch(scope.owner(), activity, move || {
              timer.stop();
              finished.try_set(());
            });
          }
          entry.exit = Some((scope.owner(), timer));
          going.push((item_key, entry));
        } else if entry
          .exit
          .is_some_and(|(_, timer)| untrack(|| timer.running()))
        {
          going.push((item_key, entry));
        } else {
          removed.push(entry);
        }
      }

      // Read before the tree is borrowed. Even the first items can move
      // the container's other children.
      let slide = displaced
        .as_ref()
        .and_then(|displaced| displaced_transition(&label, displaced.as_ref()));

      let Some(tree) = slot.tree.upgrade() else {
        return;
      };
      {
        let mut tree = borrow(&tree);
        let mut added = added.into_iter();
        let mut nodes = Vec::with_capacity(kept.len());
        for (item_key, entry) in kept {
          let entry = match entry {
            Some(entry) => entry,
            None => {
              let (cx, value, leaving, element) = added
                .next()
                .expect("invariant: every new key has a built element");
              let node = tree.mount(element, &cx, slot.container);
              Entry {
                cx,
                value,
                node,
                leaving,
                exit: None,
              }
            }
          };
          nodes.push(entry.node);
          entries.insert(item_key, entry);
        }
        if !going.is_empty() {
          nodes = with_leaving(nodes, &order, &going.iter().map(|(_, e)| e.node).collect());
        }
        entries.extend(going);
        if nodes != order {
          tree.set_group(slot.container, slot.group, nodes.clone());
          order = nodes;
          if let Some(transition) = slide {
            tree.slide_children(slot.container, transition);
          }
        }
        // Once out of the container, so none is searched for in it.
        let gone: Vec<NodeId> = removed.iter().map(|entry| entry.node).collect();
        tree.unmount(&gone);
      }
      // Free the removed children only after the tree is released, since
      // that drops user values and closures.
      for entry in removed {
        entry.cx.owner().dispose();
      }
    })
    .named(name);
  };
  KeyedList {
    exit: None,
    displaced: None,
    start: Box::new(start),
  }
}

/// A list of the one child `view` builds, while `active`.
pub(crate) fn when<W: Widget>(
  active: Prop<bool>,
  mut view: impl FnMut(&Cx) -> W + 'static,
) -> KeyedList {
  if matches!(active.0, PropKind::Value(true)) {
    return single(view);
  }
  let active = active.shared();
  mount(
    move || if active() { vec![()] } else { Vec::new() },
    |_| (),
    move |cx, _| view(cx),
  )
}

/// A list of the one child `view` builds, which stays as long as its
/// container. It costs a few KB less than a list that follows items, and is
/// how a widget made of others gets a context to make its signals with.
fn single<W: Widget>(mut view: impl FnMut(&Cx) -> W + 'static) -> KeyedList {
  let start = move |slot: KeyedSlot, _: Option<Exit>, displaced: Option<Displaced>| {
    let label = format!("{}.children", slot.path);
    let name = label.clone();
    let cx = slot.cx.clone();
    // An effect, so `view` runs once the tree is released. It reads
    // nothing tracked, so it runs once, and keeps what `view` holds.
    cx.effect(move || {
      let element = untrack(|| build(&label, || view(&slot.cx)));
      let slide = displaced
        .as_ref()
        .and_then(|displaced| displaced_transition(&label, displaced.as_ref()));
      let Some(tree) = slot.tree.upgrade() else {
        return;
      };
      let mut tree = borrow(&tree);
      let node = tree.mount(element, &slot.cx, slot.container);
      tree.set_group(slot.container, slot.group, vec![node]);
      if let Some(transition) = slide {
        tree.slide_children(slot.container, transition);
      }
    })
    .named(name);
  };
  KeyedList {
    exit: None,
    displaced: None,
    start: Box::new(start),
  }
}
