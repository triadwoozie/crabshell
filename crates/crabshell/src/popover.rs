//! `cx.popover`: popover panels that exist only while open or moving out,
//! `cx.popover_group`, which keeps at most one of several open, and
//! `cx.ipc_toggle`, the command line's way to open and close one.

use std::cell::Cell;
use std::panic::{self, AssertUnwindSafe, Location};
use std::rc::Rc;
use std::time::Duration;

use crabshell_reactive::{Memo, Owner, Signal, untrack};
use crabshell_ui::{
  Button, CursorShape, Cx, Edge, Output, PanelWindow, Prop, Region, Reveal, Stack, Style, linger,
};

use crate::hidden::Scopes;
use crate::per_output::IntoPanels;
use crate::shell::{Service, ipc_at, panic_message, per_output_at};

/// A popover's `on_close`, shared so it can be read without being taken.
type CloseHandler = Rc<dyn Fn(&Cx)>;

/// What [`cx.popover`](crate::ShellExt::popover) gives back: whether its
/// panels are there, and a place for what runs once they are gone. A
/// `Copy` handle, like a signal.
#[derive(Clone, Copy)]
pub struct Popover {
  shown: Memo<bool>,
  on_close: Signal<Option<CloseHandler>>,
  click_outside: Signal<bool>,
}

impl Popover {
  /// `true` while `open` is or the panels still move out, and `false`
  /// once they are freed, after the exit transition's time and delay.
  pub fn shown(&self) -> Memo<bool> {
    self.shown
  }

  /// Runs `handler` with the popover's context each time it has moved out
  /// and its panels are freed, whatever closed it: Escape, a click
  /// elsewhere, the toggle, or another member of its group opening. One
  /// opened again while moving out never closed. A panic in it is logged
  /// with `cx.popover`'s call site and turns it off.
  pub fn on_close(self, handler: impl Fn(&Cx) + 'static) -> Popover {
    self.on_close.set(Some(Rc::new(handler)));
    self
  }

  /// Closes the popover on a press outside it on any output, on
  /// compositors without `hyprland-focus-grab-v1`, such as Sway and niri.
  /// While it is open, each output holds a transparent panel on the top
  /// layer, under the popover's own, that takes the press, so it reaches
  /// no bar or window below. Each takes a buffer the size of its output,
  /// 8 MB at 1080p. On Hyprland a click elsewhere closes a popover without
  /// this.
  pub fn close_on_click_outside(self) -> Popover {
    self.click_outside.set(true);
    self
  }
}

/// The transparent panel over all of `output` that closes a popover. It
/// stays until the popover is freed, letting clicks through meanwhile: a
/// panel shown again would go above the popover's.
fn click_catcher(output: &Output, open: Signal<bool>) -> PanelWindow {
  const FILL: Style = Style::new().left(0.0).right(0.0).top(0.0).bottom(0.0);
  PanelWindow::new(output)
    .anchors(Edge::Top | Edge::Bottom | Edge::Left | Edge::Right)
    .exclusive_zone(-1)
    .mask(move || (!open.get()).then(Region::empty))
    .child(
      Button::new(Stack::new())
        .style(FILL)
        .cursor(CursorShape::Default)
        .accessible_name("Close")
        .on_any_press(move |_, _| open.set(false)),
    )
}

/// Builds `build`'s panels on every output as popovers while `open` is
/// true, and frees them once they have moved out after it turns false.
pub(crate) fn show<W: IntoPanels>(
  cx: &Cx,
  open: Signal<bool>,
  reveal: Prop<Reveal>,
  build: impl Fn(&Cx, &Output) -> W + 'static,
  at: &'static Location<'static>,
) -> Popover {
  let reveal = reveal.shared();
  let reveal = cx
    .memo(move || reveal())
    .named(format!("cx.popover at {at}: reveal"));
  let reveal = move || reveal.try_get().unwrap_or(Reveal::pop());
  let shown = linger(
    cx,
    move || open.get(),
    move || {
      let exit = reveal().exit;
      exit.duration() + Duration::from_millis(exit.delay.into())
    },
  );
  let on_close = cx.signal(None::<CloseHandler>);
  let click_outside = cx.signal(false);
  let (parent, build) = (cx.clone(), Rc::new(build));
  let built_owner: Rc<Cell<Option<Owner>>> = Rc::default();
  if let Some(service) = cx.service::<Service>() {
    Scopes::register(
      &service.scopes,
      cx,
      Rc::clone(&built_owner),
      Some((open, shown)),
    );
  }
  let mut built: Option<Cx> = None;
  cx.effect(move || {
    let now = shown.get();
    if let Some(old) = built.take() {
      built_owner.set(None);
      old.owner().dispose();
      closed(&parent, on_close, at);
    }
    if !now {
      return;
    }
    let child = parent.child();
    built_owner.set(Some(child.owner()));
    let build = Rc::clone(&build);
    untrack(|| {
      per_output_at(
        &child,
        move |cx: &Cx, output: &Output| {
          let panels = build(cx, output).into_panels();
          let popovers = panels.into_iter().map(|panel| panel.popover(open, reveal));
          // First, so the popover's own panels go above it.
          let catcher = click_outside
            .get_untracked()
            .then(|| click_catcher(output, open));
          catcher.into_iter().chain(popovers).collect::<Vec<_>>()
        },
        at,
      );
    });
    built = Some(child);
  });
  Popover {
    shown,
    on_close,
    click_outside,
  }
}

/// Runs the popover's `on_close`, if it has one, isolated.
fn closed(cx: &Cx, on_close: Signal<Option<CloseHandler>>, at: &Location<'static>) {
  let Some(handler) = untrack(|| on_close.try_get()).flatten() else {
    return;
  };
  let result = panic::catch_unwind(AssertUnwindSafe(|| untrack(|| handler(cx))));
  if let Err(payload) = result {
    let message = panic_message(payload.as_ref());
    tracing::error!("cx.popover at {at}: on_close panicked and is disabled: {message}");
    on_close.set(None);
  }
}

/// A signal per name, each toggled by `crabshell ipc <name>`, where
/// opening one closes the others.
pub(crate) fn group<const N: usize>(
  cx: &Cx,
  names: [&str; N],
  at: &'static Location<'static>,
) -> [Signal<bool>; N] {
  let members = names.map(|name| {
    let open = cx.signal(false);
    ipc_toggle(cx, name, open, at);
    open
  });
  for (index, open) in members.into_iter().enumerate() {
    cx.effect(move || {
      if !open.get() {
        return;
      }
      for (other, member) in members.into_iter().enumerate() {
        if other != index && member.get_untracked() {
          member.set(false);
        }
      }
    });
  }
  members
}

/// Registers `toggle`, `open` and `close` under `target` for `open`.
pub(crate) fn ipc_toggle(
  cx: &Cx,
  target: &str,
  open: Signal<bool>,
  at: &'static Location<'static>,
) {
  let set = move |to: bool| {
    if open.get_untracked() != to {
      open.set(to);
    }
    Ok(String::new())
  };
  ipc_at(
    cx,
    target,
    "toggle",
    move |_| set(!open.get_untracked()),
    at,
  );
  ipc_at(cx, target, "open", move |_| set(true), at);
  ipc_at(cx, target, "close", move |_| set(false), at);
}
