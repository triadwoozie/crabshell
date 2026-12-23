//! `Copy` handles for querying and controlling toplevel windows and
//! `ext-workspace-v1` windowsets.

use crabshell_reactive::ReadSignal;
use crabshell_wayland::{Platform, Toplevel, Windowset, WindowsetProjection};

#[cfg(doc)]
use super::ShellExt;
use super::{Requests, request};

/// Every program's windows, from [`cx.toplevels()`](ShellExt::toplevels),
/// the shell's own floating windows included. It is `Copy`, so closures
/// capture it as they do a signal.
#[derive(Clone, Copy)]
pub struct Toplevels {
  pub(super) list: ReadSignal<Vec<Toplevel>>,
  pub(super) recent: ReadSignal<Vec<u64>>,
  /// `None` on a context the shell didn't set up.
  pub(super) requests: Option<ReadSignal<Requests>>,
}

impl Toplevels {
  /// Every window, in the order the compositor announced them. Empty
  /// until the compositor answers, and without the protocol. On Hyprland
  /// and Sway each one's `workspace` and `rect` come from the compositor's
  /// IPC, which the first `cx.toplevels()` connects to, and on niri its
  /// `workspace`, niri's id for it.
  pub fn list(&self) -> ReadSignal<Vec<Toplevel>> {
    self.list
  }

  /// The id of every window in [`list`](Self::list), the most recently
  /// focused first, as a window switcher orders them. The shell keeps it
  /// from the compositor's `activated` changes, so it works the same on
  /// every compositor; a window closed leaves it. Windows not focused
  /// since the shell started follow, by Hyprland's own focus history
  /// there, and in list order elsewhere, after the focused one.
  pub fn recent(&self) -> ReadSignal<Vec<u64>> {
    self.recent
  }

  /// Asks the compositor to focus window `id`, switching to its
  /// workspace: the way a window switcher focuses its pick on Sway,
  /// Hyprland (whatever `misc:focus_on_activate` says) and niri. It goes
  /// at the end of the turn, once none of the shell's windows holds the
  /// keyboard exclusively, since Hyprland refuses the focus while one
  /// does; so a switcher calls it and closes itself in the same handler.
  /// Here and below, an id that isn't listed is ignored.
  pub fn activate(&self, id: u64) {
    self.send("toplevels.activate", move |platform| {
      platform.activate_toplevel(id);
    });
  }

  /// A list with no shell behind it, whose requests go nowhere.
  #[cfg(test)]
  pub(crate) fn detached(
    list: ReadSignal<Vec<Toplevel>>,
    recent: ReadSignal<Vec<u64>>,
  ) -> Toplevels {
    Toplevels {
      list,
      recent,
      requests: None,
    }
  }

  /// Asks window `id` to close. Its program may ask the user first.
  pub fn close(&self, id: u64) {
    self.send("toplevels.close", move |platform| {
      platform.close_toplevel(id)
    });
  }

  /// Asks the compositor to maximize window `id`, or to stop. Sway
  /// ignores it.
  pub fn set_maximized(&self, id: u64, maximized: bool) {
    self.send("toplevels.set_maximized", move |platform| {
      platform.set_toplevel_maximized(id, maximized);
    });
  }

  /// Asks the compositor to minimize window `id`, or to stop. Sway
  /// ignores it, and Hyprland, which has no minimized state, only reports
  /// it as its `minimized` IPC event.
  pub fn set_minimized(&self, id: u64, minimized: bool) {
    self.send("toplevels.set_minimized", move |platform| {
      platform.set_toplevel_minimized(id, minimized);
    });
  }

  /// Asks the compositor to make window `id` fullscreen, on an output of
  /// its choosing, or to stop.
  pub fn set_fullscreen(&self, id: u64, fullscreen: bool) {
    self.send("toplevels.set_fullscreen", move |platform| {
      platform.set_toplevel_fullscreen(id, fullscreen);
    });
  }

  fn send(&self, what: &'static str, f: impl FnOnce(&mut Platform) + 'static) {
    request(self.requests, what, f);
  }
}

/// The compositor's workspaces, from
/// [`cx.window_manager()`](ShellExt::window_manager), as Quickshell's
/// `WindowManager` has them: windowsets, each in a projection shown on
/// some outputs. It is `Copy`, so closures capture it as they do a
/// signal.
#[derive(Clone, Copy)]
pub struct WindowManager {
  pub(super) windowsets: ReadSignal<Vec<Windowset>>,
  pub(super) projections: ReadSignal<Vec<WindowsetProjection>>,
  /// `None` on a context the shell didn't set up.
  pub(super) requests: Option<ReadSignal<Requests>>,
}

impl WindowManager {
  /// Every windowset, in the order the compositor announced them. Empty
  /// until the compositor answers, and without the protocol.
  pub fn windowsets(&self) -> ReadSignal<Vec<Windowset>> {
    self.windowsets
  }

  /// Every projection, in the order the compositor announced them.
  pub fn projections(&self) -> ReadSignal<Vec<WindowsetProjection>> {
    self.projections
  }

  /// The windowsets in the projections shown on `output`, such as
  /// `"DP-1"`, as Quickshell's `ScreenProjection` gives them: what a bar
  /// on that output lists, without the hidden ones the protocol says not
  /// to show. Read in a binding, it reruns when they change. Empty once
  /// the shell is gone.
  pub fn windowsets_on(&self, output: &str) -> Vec<Windowset> {
    let shown: Vec<u64> = self
      .projections
      .try_with(|all| {
        let on = all
          .iter()
          .filter(|projection| projection.outputs.iter().any(|o| o == output));
        on.map(|projection| projection.id).collect()
      })
      .unwrap_or_default();
    self
      .windowsets
      .try_with(|all| {
        let on = all
          .iter()
          .filter(|set| !set.hidden && set.projection.is_some_and(|id| shown.contains(&id)));
        on.cloned().collect()
      })
      .unwrap_or_default()
  }

  /// Asks the compositor to show windowset `id`. Here and below, an id
  /// that isn't listed is ignored, the compositor ignores what the
  /// windowset's `can_` fields leave out, and the requests made in one
  /// turn of the loop reach the compositor together.
  pub fn activate(&self, id: u64) {
    request(self.requests, "window_manager.activate", move |platform| {
      platform.activate_windowset(id);
    });
  }

  /// Asks the compositor to stop showing windowset `id`.
  pub fn deactivate(&self, id: u64) {
    request(
      self.requests,
      "window_manager.deactivate",
      move |platform| {
        platform.deactivate_windowset(id);
      },
    );
  }

  /// Asks the compositor to remove windowset `id`.
  pub fn remove(&self, id: u64) {
    request(self.requests, "window_manager.remove", move |platform| {
      platform.remove_windowset(id);
    });
  }

  /// Asks the compositor to move windowset `id` to projection
  /// `projection`, as Quickshell's `setProjection`.
  pub fn assign(&self, id: u64, projection: u64) {
    request(self.requests, "window_manager.assign", move |platform| {
      platform.assign_windowset(id, projection);
    });
  }

  /// Asks the compositor for a new windowset in projection `projection`,
  /// named `name` if it agrees. A name past 4000 bytes or with a NUL byte
  /// is refused and logged.
  pub fn create_windowset(&self, projection: u64, name: impl Into<String>) {
    let name = name.into();
    request(
      self.requests,
      "window_manager.create_windowset",
      move |platform| {
        platform.create_windowset(projection, name);
      },
    );
  }
}
