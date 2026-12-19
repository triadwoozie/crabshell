//! What `cx.toplevels()` adds to the compositor's window list from its
//! IPC: each window's workspace and rectangle, and the focus order.

use crabshell_reactive::ReadSignal;
use crabshell_services::{HyprlandToplevel, NiriWindow, ServicesExt, SwayWindow};
use crabshell_ui::{Cx, Rect};
use crabshell_wayland::Toplevel;

/// Where the windows' placement comes from.
#[derive(Clone, Copy)]
pub(crate) enum Placement {
  Hyprland(ReadSignal<Vec<HyprlandToplevel>>),
  Sway(ReadSignal<Vec<SwayWindow>>),
  Niri(ReadSignal<Vec<NiriWindow>>),
  /// A compositor without IPC the shell knows.
  Unknown,
}

impl Placement {
  /// The compositor's IPC, told apart by the variables each sets, as
  /// `cx.desktop_visible` tells them.
  pub(crate) fn new(cx: &Cx) -> Placement {
    let set = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    if set("HYPRLAND_INSTANCE_SIGNATURE") {
      Placement::Hyprland(cx.hyprland().toplevels())
    } else if set("NIRI_SOCKET") {
      Placement::Niri(cx.niri().windows())
    } else if set("SWAYSOCK") {
      Placement::Sway(cx.sway().windows())
    } else {
      Placement::Unknown
    }
  }

  /// `list` with each window's workspace and rectangle, and every listed
  /// id, the most recently focused first: those in `focused`, then the
  /// rest by Hyprland's focus history, or in list order elsewhere.
  /// `previous` is the last list this gave.
  pub(crate) fn apply(
    self,
    list: &[Toplevel],
    focused: &[u64],
    previous: &[Toplevel],
  ) -> (Vec<Toplevel>, Vec<u64>) {
    let mut list = list.to_vec();
    let history = match self {
      Placement::Hyprland(windows) => windows.with(|windows| hyprland(&mut list, windows)),
      Placement::Sway(windows) => {
        windows.with(|windows| sway(&mut list, windows, previous));
        Vec::new()
      }
      Placement::Niri(windows) => {
        windows.with(|windows| niri(&mut list, windows, previous));
        Vec::new()
      }
      Placement::Unknown => Vec::new(),
    };
    let recent = recent(&list, focused, &history);
    (list, recent)
  }
}

/// Fills each toplevel's workspace, rectangle and `hidden` from Hyprland's
/// window of the same address. Each one's place in Hyprland's focus
/// history.
fn hyprland(list: &mut [Toplevel], windows: &[HyprlandToplevel]) -> Vec<Option<u32>> {
  let history = list.iter_mut().map(|toplevel| {
    let address = toplevel.hyprland_address.as_ref()?;
    let window = windows.iter().find(|window| window.address == *address)?;
    toplevel.workspace = Some(window.workspace.clone());
    toplevel.rect = window
      .at
      .zip(window.size)
      .map(|([x, y], [width, height])| Rect::new(x as f32, y as f32, width as f32, height as f32));
    toplevel.hidden = window.hidden;
    window.focus_history_id
  });
  history.collect()
}

/// Fills each toplevel's workspace, rectangle and `hidden`, being in the
/// scratchpad, from Sway's window of the same app id and title.
fn sway(list: &mut [Toplevel], windows: &[SwayWindow], previous: &[Toplevel]) {
  fn key(window: &SwayWindow) -> (&str, &str) {
    (&window.app_id, &window.title)
  }
  pair(list, windows, key, previous, |toplevel, window| {
    toplevel.workspace = Some(window.workspace.clone());
    toplevel.rect = Some(window.rect);
    toplevel.hidden = window.workspace == "__i3_scratch";
  });
}

/// Fills each toplevel's workspace, niri's id for it as text, from niri's
/// window of the same app id and title, a missing one counting as empty.
/// Workspace-relative tiles are separate from global window rectangles.
fn niri(list: &mut [Toplevel], windows: &[NiriWindow], previous: &[Toplevel]) {
  fn key(window: &NiriWindow) -> (&str, &str) {
    let app_id = window.app_id.as_deref().unwrap_or_default();
    (app_id, window.title.as_deref().unwrap_or_default())
  }
  // Reserve previous partners before assigning unmatched windows in list order.
  let mut taken = vec![false; windows.len()];
  let mut pairs = vec![None; list.len()];
  for (i, t) in list.iter().enumerate() {
    let Some(old) = previous.iter().find(|old| old.id == t.id) else {
      continue;
    };
    let name = (t.app_id.as_str(), t.title.as_str());
    let workspace = old.workspace.as_ref().and_then(|ws| ws.parse().ok());
    let partner = windows.iter().enumerate().position(|(j, w)| {
      !taken[j]
        && key(w) == name
        && match old.niri_window_hint {
          Some(id) => id == w.id,
          None => w.workspace_id.is_some() && w.workspace_id == workspace,
        }
    });
    if let Some(j) = partner {
      taken[j] = true;
      pairs[i] = Some(j);
    }
  }
  for (i, j) in pairs.into_iter().enumerate() {
    let t = &list[i];
    let name = (t.app_id.as_str(), t.title.as_str());
    let partner = j.or_else(|| {
      windows
        .iter()
        .enumerate()
        .position(|(j, w)| !taken[j] && key(w) == name)
    });
    let Some(j) = partner else {
      list[i].workspace = previous
        .iter()
        .find(|old| old.id == t.id)
        .and_then(|old| old.workspace.clone());
      list[i].niri_window_hint = None;
      continue;
    };
    taken[j] = true;
    let unique = !t.app_id.is_empty()
      && !t.title.is_empty()
      && !windows
        .iter()
        .enumerate()
        .any(|(k, w)| k != j && key(w) == name)
      && !list
        .iter()
        .enumerate()
        .any(|(k, w)| k != i && w.app_id == t.app_id && w.title == t.title);
    list[i].niri_window_hint = unique.then_some(windows[j].id);
    list[i].workspace = windows[j].workspace_id.map(|id| id.to_string());
  }
}

/// Calls `place` for each toplevel with the compositor's window of the
/// same app id and title, as `key` gives them, pairing equal ones in
/// order, since the two share no identifier. One with none keeps its
/// place in `previous`, as a new title reaches the list before the
/// compositor's IPC has it.
fn pair<W>(
  list: &mut [Toplevel],
  windows: &[W],
  key: impl Fn(&W) -> (&str, &str),
  previous: &[Toplevel],
  place: impl Fn(&mut Toplevel, &W),
) {
  let mut taken = vec![false; windows.len()];
  for toplevel in list {
    let found = windows.iter().enumerate().position(|(index, window)| {
      !taken[index] && key(window) == (toplevel.app_id.as_str(), toplevel.title.as_str())
    });
    if let Some(index) = found {
      taken[index] = true;
      place(toplevel, &windows[index]);
    } else if let Some(was) = previous.iter().find(|was| was.id == toplevel.id) {
      toplevel.workspace = was.workspace.clone();
      toplevel.rect = was.rect;
      toplevel.hidden = was.hidden;
    }
  }
}

/// Every id in `list`: `focused` first, then the rest by `history`, each
/// one's place in Hyprland's, and in list order among those it doesn't
/// rank.
fn recent(list: &[Toplevel], focused: &[u64], history: &[Option<u32>]) -> Vec<u64> {
  let mut rest: Vec<(u32, u64)> = list
    .iter()
    .enumerate()
    .filter(|(_, toplevel)| !focused.contains(&toplevel.id))
    .map(|(index, toplevel)| {
      let place = history.get(index).copied().flatten();
      (place.unwrap_or(u32::MAX), toplevel.id)
    })
    .collect();
  // Stable, so equal places keep list order.
  rest.sort_by_key(|(place, _)| *place);
  let rest = rest.into_iter().map(|(_, id)| id);
  focused.iter().copied().chain(rest).collect()
}
