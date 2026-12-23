//! `cx.desktop_visible`, whether anything covers the desktop on an
//! output, and `cx.focused_output`: what the compositor's IPC tells.

use std::rc::Rc;
use std::time::Duration;

use crabshell_reactive::{Memo, ReadSignal, untrack};
use crabshell_services::ServicesExt;
use crabshell_ui::Cx;

use crate::ShellExt;

/// How long without input counts as idle for `cx.desktop_visible`.
pub(crate) const IDLE: Duration = Duration::from_secs(300);

/// `true` while nothing covers: not `covered()`, not `idle` and not
/// `locked`. Its effect writes only a change, and wakes nothing itself.
pub(crate) fn visible(
  cx: &Cx,
  covered: Rc<dyn Fn() -> bool>,
  idle: ReadSignal<bool>,
  locked: ReadSignal<bool>,
) -> ReadSignal<bool> {
  let now = move || !locked.get() && !idle.get() && !covered();
  let shown = cx.signal(untrack(&now));
  cx.effect(move || {
    let now = now();
    if untrack(|| shown.get()) != now {
      shown.set(now);
    }
  });
  shown.read_only()
}

/// The compositor whose IPC the shell reads, told apart by the variables
/// each sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ipc {
  Hyprland,
  Niri,
  Sway,
  /// Another compositor: only Wayland protocols.
  None,
}

impl Ipc {
  pub(crate) fn from_env() -> Ipc {
    let set = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    if set("HYPRLAND_INSTANCE_SIGNATURE") {
      Ipc::Hyprland
    } else if set("NIRI_SOCKET") {
      Ipc::Niri
    } else if set("SWAYSOCK") {
      Ipc::Sway
    } else {
      Ipc::None
    }
  }
}

/// The name of the output with the keyboard focus: the focused monitor
/// on Hyprland, the focused workspace's output on niri and Sway, and
/// elsewhere the first output of the window `wlr-foreign-toplevel` says
/// is activated. `None` until the compositor says.
pub(crate) fn focused_output(cx: &Cx, ipc: Ipc) -> Memo<Option<String>> {
  match ipc {
    Ipc::Hyprland => {
      let monitors = cx.hyprland().monitors();
      cx.memo(move || monitors.with(|all| all.iter().find(|m| m.focused).map(|m| m.name.clone())))
    }
    Ipc::Niri => {
      let workspaces = cx.niri().workspaces();
      cx.memo(move || workspaces.with(|all| all.iter().find(|w| w.is_focused)?.output.clone()))
    }
    Ipc::Sway => {
      let outputs = cx.sway().outputs();
      cx.memo(move || outputs.with(|all| all.iter().find(|o| o.focused).map(|o| o.name.clone())))
    }
    Ipc::None => {
      let toplevels = cx.toplevels().list();
      cx.memo(move || {
        toplevels.with(|all| all.iter().find(|w| w.activated)?.outputs.first().cloned())
      })
    }
  }
}

/// Whether a window covers `output`'s desktop, from the compositor's own
/// IPC when the shell runs under Hyprland, niri or Sway, and from
/// wlr-foreign-toplevel-management elsewhere. It reads signals, so a
/// binding that calls it follows them.
pub(crate) fn covered(cx: &Cx, output: &str) -> Rc<dyn Fn() -> bool> {
  let output = output.to_owned();
  let ipc = Ipc::from_env();
  if ipc == Ipc::Hyprland {
    let workspaces = cx.hyprland().workspaces();
    return Rc::new(move || {
      workspaces.with(|list| {
        let mut shown = list.iter().filter(|ws| ws.monitor == output && ws.active);
        shown.any(|ws| ws.windows > 0)
      })
    });
  }
  if ipc == Ipc::Niri {
    let niri = cx.niri();
    let (workspaces, windows) = (niri.workspaces(), niri.windows());
    return Rc::new(move || {
      let shown = workspaces.with(|list| {
        let mut shown = list.iter().filter(|ws| ws.is_active);
        shown
          .find(|ws| ws.output.as_deref() == Some(&output))
          .map(|ws| ws.id)
      });
      shown.is_some_and(|id| windows.with(|list| list.iter().any(|w| w.workspace_id == Some(id))))
    });
  }
  if ipc == Ipc::Sway {
    let sway = cx.sway();
    let (workspaces, occupied) = (sway.workspaces(), sway.occupied_workspaces());
    return Rc::new(move || {
      workspaces.with(|list| {
        let mut shown = list.iter().filter(|ws| ws.visible && ws.output == output);
        shown.any(|ws| occupied.with(|names| names.contains(&ws.name)))
      })
    });
  }
  // shortcut: labwc keeps a hidden workspace's windows on its output, so they
  // count as covering it; ask once the protocols name a window's workspace.
  let toplevels = cx.toplevels().list();
  Rc::new(move || {
    toplevels.with(|list| {
      list
        .iter()
        .any(|window| !window.minimized && window.outputs.contains(&output))
    })
  })
}
