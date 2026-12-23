//! [`Cx`], the context that widget code, event handlers and list views get.

use std::any::{Any, TypeId};
use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use crabshell_reactive::{Effect, Memo, Owner, ReadSignal, Signal, untrack};

use crate::animation::{Activity, Busy};
use crate::style::Font;
use crate::text::{TextMetrics, TextSystem};
use crate::tree::{NodeId, Tree};

/// The context widget code runs in.
///
/// A `Cx` wraps the reactive [`Owner`] of one part of the shell: a window,
/// a widget or one item of a keyed list. Signals, memos and effects created
/// through it belong to that owner, so they are freed when that part of the
/// shell goes away. Event handlers receive the `Cx` of their button, and
/// [`children_keyed`](crate::Row::children_keyed) views receive the `Cx` of
/// their item.
///
/// A context also carries the shell's services, keyed by type: the
/// platform, and later the clock, Sway, audio and the tray. Every context
/// made from it shares the same map, so a service provided once at the
/// root reaches every widget and handler.
#[derive(Clone)]
pub struct Cx {
  owner: Owner,
  services: Rc<Services>,
  /// The widget this context belongs to, if any, for
  /// [`open_popup`](Self::open_popup). A child context shares it.
  pub(crate) anchor: Option<Rc<Anchor>>,
  /// Whether the keyed item this context is in, or one around it, is
  /// leaving. A child context shares it; outside such an item it is the
  /// root's signal that stays `false`.
  leaving: ReadSignal<bool>,
  /// The count of animations in the innermost item of a list with an
  /// exit this context is in, which that item's exit waits for.
  pub(crate) activity: Option<Rc<Activity>>,
  /// The windows of the scope this context is in, if it counts them.
  on_screen: OnScreen,
  /// The scale of the window this context is in, which a child context
  /// shares; outside a window, the root's signal that stays 1.
  scale: Signal<f64>,
}

/// Whether any window built in a scope that counts its windows, as
/// `per_output`'s do, is on the screen: what a service reads to pause a
/// feed nothing shows, such as a clock's ticks. Outside such a scope it
/// is always `true`.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default)]
pub struct OnScreen(Option<Signal<Vec<Signal<bool>>>>);

impl OnScreen {
  /// Whether a window of the scope is on the screen, tracked, so an
  /// effect that reads it runs again when that changes.
  pub fn get(self) -> bool {
    let Some(windows) = self.0 else {
      return true;
    };
    let windows = windows.try_get().unwrap_or_default();
    windows.iter().any(|shown| shown.try_get() == Some(true))
  }

  /// How many windows it counts.
  #[cfg(test)]
  pub(crate) fn windows(self) -> usize {
    self.0.map_or(0, |list| list.with_untracked(Vec::len))
  }

  /// Counts a window whose `shown` is `shown`, dropping those disposed.
  pub(crate) fn add(self, shown: Signal<bool>) {
    let Some(list) = self.0 else {
      return;
    };
    let mut windows = untrack(|| list.try_get()).unwrap_or_default();
    windows.retain(|window| untrack(|| window.try_get()).is_some());
    windows.push(shown);
    list.try_set(windows);
  }
}

/// Where a widget is: its window's tree and its node. Set once the node
/// exists, which is after its context is made.
#[derive(Default)]
pub(crate) struct Anchor(OnceCell<(Weak<RefCell<Tree>>, NodeId)>);

impl Anchor {
  pub(crate) fn set(&self, tree: Weak<RefCell<Tree>>, node: NodeId) {
    // A second set can't happen: each anchor is made for one node.
    let _ = self.0.set((tree, node));
  }

  /// The tree, while the window is there, and the node.
  pub(crate) fn get(&self) -> Option<(Rc<RefCell<Tree>>, NodeId)> {
    let (tree, node) = self.0.get()?;
    Some((tree.upgrade()?, *node))
  }
}

/// The services of one shell, by type.
#[derive(Default)]
struct Services(RefCell<HashMap<TypeId, Rc<dyn Any>>>);

impl std::fmt::Debug for Cx {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    let services = self.services.0.borrow().len();
    f.debug_struct("Cx")
      .field("owner", &self.owner)
      .field("services", &services)
      .finish()
  }
}

impl Cx {
  /// A context that creates everything under `owner`, with no services
  /// yet.
  pub fn new(owner: Owner) -> Cx {
    Cx {
      leaving: owner.signal(false).read_only(),
      scale: owner.signal(1.0),
      owner,
      services: Rc::default(),
      anchor: None,
      activity: None,
      on_screen: OnScreen::default(),
    }
  }

  /// The owner that signals, memos and effects created through this
  /// context belong to.
  pub fn owner(&self) -> Owner {
    self.owner
  }

  /// A context for a part of the shell inside this one: what it creates
  /// is freed when this context's owner is. The services are shared with
  /// the child.
  pub fn child(&self) -> Cx {
    Cx {
      owner: self.owner.child(),
      services: Rc::clone(&self.services),
      anchor: self.anchor.clone(),
      leaving: self.leaving,
      activity: self.activity.clone(),
      on_screen: self.on_screen,
      scale: self.scale,
    }
  }

  /// A child context whose windows, and those of its children, are
  /// counted for [`on_screen`](Self::on_screen), as `per_output` makes.
  #[doc(hidden)]
  pub fn counting_windows(&self) -> Cx {
    let cx = self.child();
    let windows = cx.signal(Vec::new());
    Cx {
      on_screen: OnScreen(Some(windows)),
      ..cx
    }
  }

  /// Whether a window this context's scope counts is on the screen.
  #[doc(hidden)]
  pub fn on_screen(&self) -> OnScreen {
    self.on_screen
  }

  /// How many physical pixels a logical one takes in the window this
  /// context is in, such as 1.5, for picking or making a picture at the size
  /// it shows at. It follows the compositor, and is 1 until the window has
  /// a surface. A popup starts with its opener's scale.
  ///
  /// The contexts that `per_output` and a floating window's builder get are
  /// outside the window they build, where this stays 1. Read it from a
  /// widget's context there, such as a `children_keyed` item's, or the
  /// output's `fractional_scale` from `cx.output_info`.
  pub fn scale(&self) -> ReadSignal<f64> {
    self.scale.read_only()
  }

  /// The context of a new window's root, at `anchor`, with a scale of its
  /// own that starts as the one around it.
  pub(crate) fn in_window(self, anchor: Rc<Anchor>) -> Cx {
    let around = untrack(|| self.scale.try_get());
    Cx {
      scale: self.signal(around.unwrap_or(1.0)),
      ..self.at(anchor)
    }
  }

  /// Writes the window's scale, if it is a new one.
  pub(crate) fn set_scale(&self, scale: f64) {
    if untrack(|| self.scale.try_get()).is_some_and(|now| now != scale) {
      self.scale.set(scale);
    }
  }

  /// Whether the keyed item this context is in is leaving: `true` from
  /// when its key leaves a list with an [`exit`](crate::Row::exit) until
  /// it is removed, or until the key comes back, and while an item of
  /// such a list around it is leaving. Every context made inside the item
  /// reads the same signal, and outside one it stays `false`.
  pub fn leaving(&self) -> ReadSignal<bool> {
    self.leaving
  }

  /// The context of an item of a list with an exit, which leaves when
  /// `own` is true or the item around it leaves.
  pub(crate) fn in_item(self, own: ReadSignal<bool>) -> Cx {
    let outer = self.leaving;
    // Only inside another such item can an outer one leave.
    let leaving = match self.activity {
      Some(_) => {
        let either = move || own.try_get() == Some(true) || outer.try_get() == Some(true);
        let both = self.signal(untrack(either));
        self.effect(move || {
          let now = either();
          if untrack(|| both.try_get()) != Some(now) {
            both.try_set(now);
          }
        });
        both.read_only()
      }
      None => own,
    };
    Cx {
      leaving,
      activity: Some(Activity::new(self.activity.clone())),
      ..self
    }
  }

  /// Counts an animation starting in this context as running in the
  /// items it is in, until the result is dropped.
  pub(crate) fn busy(&self) -> Option<Busy> {
    self.activity.as_ref().map(Busy::new)
  }

  /// Gives the context's owner a debug name, such as a widget path.
  pub(crate) fn named(self, name: impl Into<String>) -> Cx {
    Cx {
      owner: self.owner.named(name),
      ..self
    }
  }

  /// The context of a widget's own node, at `anchor`.
  pub(crate) fn at(self, anchor: Rc<Anchor>) -> Cx {
    Cx {
      anchor: Some(anchor),
      ..self
    }
  }

  /// Makes `service` reachable from every context of this shell, through
  /// [`service`](Self::service), and returns it shared. A service of the
  /// same type provided before is replaced; whoever holds it keeps it.
  pub fn provide<T: 'static>(&self, service: T) -> Rc<T> {
    let service = Rc::new(service);
    let shared: Rc<dyn Any> = Rc::clone(&service) as Rc<dyn Any>;
    let replaced = self
      .services
      .0
      .borrow_mut()
      .insert(TypeId::of::<T>(), shared);
    // Dropped after the map is released: its `Drop` may use a context.
    drop(replaced);
    service
  }

  /// The service of type `T`, if one was provided.
  pub fn service<T: 'static>(&self) -> Option<Rc<T>> {
    let service = self.services.0.borrow().get(&TypeId::of::<T>()).cloned()?;
    service.downcast::<T>().ok()
  }

  /// Creates a [`Signal`] holding `value`. See [`Owner::signal`].
  #[track_caller]
  pub fn signal<T: 'static>(&self, value: T) -> Signal<T> {
    self.owner.signal(value)
  }

  /// Creates a [`Memo`] that derives its value with `f`. See
  /// [`Owner::memo`].
  #[track_caller]
  pub fn memo<T: PartialEq + 'static>(&self, f: impl FnMut() -> T + 'static) -> Memo<T> {
    self.owner.memo(f)
  }

  /// Creates an [`Effect`] that reruns `f` when something it read changes.
  /// See [`Owner::effect`].
  #[track_caller]
  pub fn effect(&self, f: impl FnMut() + 'static) -> Effect {
    self.owner.effect(f)
  }

  /// Runs `handler` with each new value `value` gives, but not with the
  /// first, the value at startup, so an OSD shows for a volume key and not
  /// as the audio server is reached. `None`, a value not read yet or gone,
  /// runs nothing and is passed over: a change is a `Some` unlike the last
  /// `Some`. `value` is tracked as an effect's closure is, and `handler`
  /// isn't. A panic in either is logged as this context's path with
  /// `.on_change` and stops both.
  ///
  /// ```
  /// # use crabshell_reactive::Runtime;
  /// # use crabshell_ui::Cx;
  /// # let cx = Cx::new(Runtime::current().new_owner());
  /// let volume = cx.signal(None::<u32>);
  /// cx.on_change(move || volume.get(), |_cx, percent| println!("now {percent}%"));
  /// ```
  #[track_caller]
  pub fn on_change<T: PartialEq + 'static>(
    &self,
    mut value: impl FnMut() -> Option<T> + 'static,
    handler: impl Fn(&Cx, &T) + 'static,
  ) -> Effect {
    let cx = self.clone();
    let mut last = None;
    let name = match self.owner.name() {
      Some(path) => format!("{path}.on_change"),
      None => String::from("on_change"),
    };
    self
      .effect(move || {
        let Some(now) = value() else {
          return;
        };
        if last.as_ref().is_some_and(|last| *last != now) {
          untrack(|| handler(&cx, &now));
        }
        last = Some(now);
      })
      .named(name)
  }

  /// Measures `text` as a [`Text`](crate::Text) with `font` lays it out,
  /// with the same fonts and fallbacks. Each line break starts another
  /// line: the width is the widest line's and the height a line height per
  /// line. [`TextMetrics::ink`] is the box the glyphs draw, for sizing an
  /// icon glyph by its ink rather than its advance. It isn't reactive
  /// itself; a binding that calls it runs again when the signals it read
  /// change.
  pub fn measure_text(&self, text: &str, font: Font) -> TextMetrics {
    self.text_system().fonts().measure(text, font)
  }

  /// Adds the fonts in `bytes`, such as `include_bytes!("fonts/Inter.ttf")`,
  /// without copying them. A family they provide is used before any
  /// installed font of that name, and text already laid out shapes again.
  /// Bytes that hold no font are logged and ignored.
  pub fn add_font(&self, bytes: &'static [u8]) {
    self.text_system().fonts().add(bytes);
  }

  /// The shell's text system, which the platform provides; one is made if
  /// it didn't.
  fn text_system(&self) -> Rc<TextSystem> {
    self
      .service()
      .unwrap_or_else(|| self.provide(TextSystem::new()))
  }
}
