//! Every program's windows, through
//! `wlr-foreign-toplevel-management-unstable-v1`: their titles, app ids,
//! outputs and states, and requests to activate, close, maximize,
//! minimize and fullscreen them. On Hyprland,
//! `hyprland-toplevel-mapping-v1` gives each one's window address.

use std::panic::{self, AssertUnwindSafe};

use crabshell_ui::{KeyboardFocus, Rect};

use smithay_client_toolkit::reexports::client::protocol::wl_output::WlOutput;
use smithay_client_toolkit::reexports::client::{
  Connection, Dispatch, Proxy, QueueHandle, event_created_child,
};
use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_handle_v1::{
  self, ZwlrForeignToplevelHandleV1,
};
use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_manager_v1::{
  self, ZwlrForeignToplevelManagerV1,
};

use crate::ext_toplevels::Named;
use crate::hyprland::toplevel_mapping::hyprland_toplevel_mapping_manager_v1::{
  self, HyprlandToplevelMappingManagerV1,
};
use crate::hyprland::toplevel_mapping::hyprland_toplevel_window_mapping_handle_v1::{
  self, HyprlandToplevelWindowMappingHandleV1,
};
use crate::platform::Platform;

/// The longest title or app id kept, in bytes.
const MAX_TEXT: usize = 4096;

/// The most toplevels kept.
const MAX_TOPLEVELS: usize = 1024;

/// A window the compositor shows, from any program, the shell's own
/// floating windows included.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct Toplevel {
  /// Names the window while it is open. Ids aren't reused.
  pub id: u64,
  /// Its title, or `""`.
  pub title: String,
  /// Its app id, such as `org.gnome.Nautilus`, or `""`.
  pub app_id: String,
  /// The names of the outputs it shows on, such as `DP-1`.
  pub outputs: Vec<String>,
  /// Whether it has the focus.
  pub activated: bool,
  /// Whether it is maximized.
  pub maximized: bool,
  /// Whether it is minimized.
  pub minimized: bool,
  /// Whether it is fullscreen.
  pub fullscreen: bool,
  /// The id of the window it belongs to, such as a dialog's main window.
  pub parent: Option<u64>,
  /// Hyprland's address for it, such as `0x55d4c8a3b0c0`, as
  /// `HyprlandToplevel::address` has it. `None` elsewhere, and until
  /// Hyprland answers.
  pub hyprland_address: Option<String>,
  /// The name of the workspace it is on, from the compositor's IPC on
  /// Hyprland and Sway, or niri's id for it as text on niri; `None`
  /// elsewhere, and from this platform alone.
  pub workspace: Option<String>,
  /// A unique app and title match on niri, never a Wayland capture ID.
  /// This is a hint, not proof of identity. Missing on ambiguous matches.
  pub niri_window_hint: Option<u64>,
  /// Where it is in the compositor's layout, in logical pixels, without
  /// the compositor's borders and title bar, from the IPC as `workspace`
  /// is. Neither compositor tells a resize, so it can lag one until the
  /// next window event.
  pub rect: Option<Rect>,
  /// Whether the compositor keeps it out of sight without minimizing it:
  /// a Hyprland group's tab behind the one shown, or a window in Sway's
  /// scratchpad. From the IPC as `workspace` is; `false` elsewhere.
  pub hidden: bool,
}

/// The toplevels, once a watch asked for them.
#[derive(Default)]
pub(crate) struct Foreign {
  /// Whether a watch asked, so the manager is bound once at most.
  asked: bool,
  /// In the order the compositor announced them.
  handles: Vec<Handle>,
  next: u64,
  /// Whether the list changed since the watch last heard it.
  changed: bool,
  /// Whether toplevels past the cap were logged.
  warned: bool,
  on_change: Option<Watch>,
  /// The toplevel last asked to be activated, until it is sent.
  activating: Option<u64>,
  /// The ids activated since the watch started, the last one first.
  recent: Vec<u64>,
  /// Hyprland's mapping to window addresses, if it has one.
  pub(crate) mapping: Option<HyprlandToplevelMappingManagerV1>,
}

/// What [`Platform::watch_toplevels`] calls.
type Watch = Box<dyn FnMut(&[Toplevel], &[u64])>;

impl Foreign {
  fn handle(&self, id: u64) -> Option<&ZwlrForeignToplevelHandleV1> {
    let handle = self.handles.iter().find(|handle| handle.id == id)?;
    Some(&handle.proxy)
  }

  /// Each listed toplevel's id and what tells it from the others, in the
  /// order the compositor announced them.
  pub(crate) fn named(&self) -> impl Iterator<Item = (u64, Named<'_>)> {
    self.handles.iter().filter_map(|handle| {
      let state = handle.current.as_ref()?;
      let named = Named {
        address: handle.address.as_deref(),
        names: (&state.app_id, &state.title),
      };
      Some((handle.id, named))
    })
  }

  /// The outputs toplevel `id` is on.
  pub(crate) fn outputs(&self, id: u64) -> &[WlOutput] {
    let handle = self.handles.iter().find(|handle| handle.id == id);
    let state = handle.and_then(|handle| handle.current.as_ref());
    state.map_or(&[], |state| &state.outputs)
  }

  /// Notes that `output` came, went or got its name: the names listed
  /// change if a toplevel is on it.
  pub(crate) fn output_changed(&mut self, output: &WlOutput) {
    self.changed |= self.handles.iter().any(|handle| {
      handle
        .current
        .as_ref()
        .is_some_and(|state| state.outputs.contains(output))
    });
  }
}

/// A toplevel's handle, destroyed when dropped.
struct Handle {
  proxy: ZwlrForeignToplevelHandleV1,
  id: u64,
  /// What has come since the last `done`.
  pending: State,
  /// As of the last `done`; `None` before the first, when it isn't listed.
  current: Option<State>,
  /// What Hyprland's mapping said, formatted as its IPC does.
  address: Option<String>,
}

impl Drop for Handle {
  fn drop(&mut self) {
    self.proxy.destroy();
  }
}

#[derive(Clone, Default, PartialEq)]
struct State {
  title: String,
  app_id: String,
  outputs: Vec<WlOutput>,
  activated: bool,
  maximized: bool,
  minimized: bool,
  fullscreen: bool,
  parent: Option<u64>,
}

impl Platform {
  /// Calls `on_change` with every toplevel, in the order the compositor
  /// announced them, and the ids of those activated since the first
  /// watch, the last one first: after the next dispatch, then after each
  /// dispatch that changed one. It replaces any watch set before. If it
  /// panics, the panic is logged and the watch kept.
  ///
  /// The first watch binds `zwlr_foreign_toplevel_manager_v1`, so a shell
  /// that never asks hears nothing of other windows. Without it, the list
  /// stays empty, and that is logged. It binds Hyprland's
  /// `hyprland_toplevel_mapping_manager_v1` too, where there is one.
  pub fn watch_toplevels(&mut self, on_change: impl FnMut(&[Toplevel], &[u64]) + 'static) {
    self.foreign.on_change = Some(Box::new(on_change));
    self.foreign.changed = true;
    if std::mem::replace(&mut self.foreign.asked, true) {
      return;
    }
    // Before the toplevels, so each can be mapped as it comes.
    self.bind_mapping();
    // The handles it announces carry everything from here on.
    let bound = self
      .registry
      .bind_one::<ZwlrForeignToplevelManagerV1, _, _>(&self.qh, 1..=3, ());
    if let Err(error) = bound {
      tracing::warn!(
        %error,
        "the compositor lacks wlr-foreign-toplevel-management, so no windows are listed"
      );
    }
  }

  /// Binds Hyprland's mapping, unless it is bound or isn't there.
  pub(crate) fn bind_mapping(&mut self) {
    if self.foreign.mapping.is_none() {
      self.foreign.mapping = self.registry.bind_one(&self.qh, 1..=1, ()).ok();
    }
  }

  /// Asks the compositor to focus toplevel `id` on the first seat, at
  /// the end of a turn in which none of the shell's windows holds the
  /// keyboard exclusively. Hyprland refuses a window the focus while
  /// such a layer surface holds it, so the request goes after the commit
  /// or destroy that lets go, on the same connection. Only the last
  /// request waits. An unknown id is ignored.
  pub fn activate_toplevel(&mut self, id: u64) {
    self.foreign.activating = Some(id);
  }

  /// Sends the activation waiting, once no window holds the keyboard
  /// exclusively. After the turn's commits, before the flush.
  pub(crate) fn send_activation(&mut self) {
    let Some(id) = self.foreign.activating else {
      return;
    };
    let held = self.windows.entries.iter().any(|entry| {
      let sent = entry
        .surface
        .as_ref()
        .and_then(|surface| surface.layer_sent.as_ref());
      sent.is_some_and(|sent| sent.keyboard_focus == KeyboardFocus::Exclusive)
    });
    if held {
      return;
    }
    self.foreign.activating = None;
    let (Some(handle), Some(seat)) = (self.foreign.handle(id), self.seats.seats().next()) else {
      return;
    };
    handle.activate(&seat);
  }

  /// Asks toplevel `id` to close. An unknown id is ignored.
  pub fn close_toplevel(&mut self, id: u64) {
    if let Some(handle) = self.foreign.handle(id) {
      handle.close();
    }
  }

  /// Asks the compositor to maximize toplevel `id`, or to stop. An
  /// unknown id is ignored.
  pub fn set_toplevel_maximized(&mut self, id: u64, maximized: bool) {
    match self.foreign.handle(id) {
      Some(handle) if maximized => handle.set_maximized(),
      Some(handle) => handle.unset_maximized(),
      None => {}
    }
  }

  /// Asks the compositor to minimize toplevel `id`, or to stop. An
  /// unknown id is ignored.
  pub fn set_toplevel_minimized(&mut self, id: u64, minimized: bool) {
    match self.foreign.handle(id) {
      Some(handle) if minimized => handle.set_minimized(),
      Some(handle) => handle.unset_minimized(),
      None => {}
    }
  }

  /// Asks the compositor to make toplevel `id` fullscreen on an output
  /// of its choosing, or to stop. An unknown id is ignored, and so is a
  /// compositor with version 1 of the protocol, which can't.
  pub fn set_toplevel_fullscreen(&mut self, id: u64, fullscreen: bool) {
    match self
      .foreign
      .handle(id)
      .filter(|handle| handle.version() >= 2)
    {
      Some(handle) if fullscreen => handle.set_fullscreen(None),
      Some(handle) => handle.unset_fullscreen(),
      None => {}
    }
  }

  /// Tells the watch the list, if it changed. Before the flush, so the
  /// effects it sets off run in this iteration.
  pub(crate) fn report_toplevels(&mut self) {
    if !std::mem::take(&mut self.foreign.changed) {
      return;
    }
    let name = |output: &WlOutput| {
      let known = self.known.iter().find(|(known, _)| known == output);
      known.map(|(_, info)| info.name.clone())
    };
    let list: Vec<Toplevel> = self
      .foreign
      .handles
      .iter()
      .filter_map(|handle| {
        let state = handle.current.as_ref()?;
        Some(Toplevel {
          id: handle.id,
          title: state.title.clone(),
          app_id: state.app_id.clone(),
          // An output not announced yet is left out until it is.
          outputs: state.outputs.iter().filter_map(name).collect(),
          activated: state.activated,
          maximized: state.maximized,
          minimized: state.minimized,
          fullscreen: state.fullscreen,
          parent: state.parent,
          hyprland_address: handle.address.clone(),
          workspace: None,
          niri_window_hint: None,
          rect: None,
          hidden: false,
        })
      })
      .collect();
    let recent = &self.foreign.recent;
    if let Some(on_change) = &mut self.foreign.on_change
      && let Err(payload) = panic::catch_unwind(AssertUnwindSafe(|| on_change(&list, recent)))
    {
      let message = crate::events::panic_message(payload.as_ref());
      tracing::error!("a toplevel watch panicked: {message}");
    }
  }
}

/// `text` cut to [`MAX_TEXT`] bytes, at a character's start.
pub(crate) fn cut(mut text: String) -> String {
  text.truncate(text.floor_char_boundary(MAX_TEXT));
  text
}

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for Platform {
  fn event(
    platform: &mut Platform,
    _: &ZwlrForeignToplevelManagerV1,
    event: zwlr_foreign_toplevel_manager_v1::Event,
    _: &(),
    _: &Connection,
    qh: &QueueHandle<Platform>,
  ) {
    let foreign = &mut platform.foreign;
    match event {
      zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel } => {
        if foreign.handles.len() >= MAX_TOPLEVELS {
          if !std::mem::replace(&mut foreign.warned, true) {
            tracing::warn!("more than {MAX_TOPLEVELS} windows; the rest aren't listed");
          }
          toplevel.destroy();
          return;
        }
        if let Some(mapping) = &foreign.mapping {
          mapping.get_window_for_toplevel_wlr(&toplevel, qh, foreign.next);
        }
        foreign.handles.push(Handle {
          proxy: toplevel,
          id: foreign.next,
          pending: State::default(),
          current: None,
          address: None,
        });
        foreign.next += 1;
      }
      zwlr_foreign_toplevel_manager_v1::Event::Finished => {
        tracing::info!("the compositor stopped listing windows");
        foreign.changed |= !foreign.handles.is_empty();
        foreign.handles.clear();
        foreign.recent.clear();
      }
      _ => {}
    }
  }

  event_created_child!(Platform, ZwlrForeignToplevelManagerV1, [
    zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ()),
  ]);
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for Platform {
  fn event(
    platform: &mut Platform,
    proxy: &ZwlrForeignToplevelHandleV1,
    event: zwlr_foreign_toplevel_handle_v1::Event,
    _: &(),
    _: &Connection,
    _: &QueueHandle<Platform>,
  ) {
    use zwlr_foreign_toplevel_handle_v1::{Event, State as Flag};
    let foreign = &mut platform.foreign;
    // A handle past the cap was destroyed, and isn't here.
    let Some(index) = foreign.handles.iter().position(|ours| ours.proxy == *proxy) else {
      return;
    };
    // The parent is a handle announced before.
    let parent = match &event {
      Event::Parent { parent } => parent.as_ref().and_then(|parent| {
        let found = foreign.handles.iter().find(|ours| ours.proxy == *parent);
        found.map(|ours| ours.id)
      }),
      _ => None,
    };
    let handle = &mut foreign.handles[index];
    let pending = &mut handle.pending;
    match event {
      Event::Title { title } => pending.title = cut(title),
      Event::AppId { app_id } => pending.app_id = cut(app_id),
      Event::OutputEnter { output } if !pending.outputs.contains(&output) => {
        pending.outputs.push(output);
      }
      Event::OutputLeave { output } => pending.outputs.retain(|ours| *ours != output),
      Event::State { state } => {
        let flags: Vec<u32> = state
          .as_chunks::<4>()
          .0
          .iter()
          .map(|bytes| u32::from_ne_bytes(*bytes))
          .collect();
        let has = |flag: Flag| flags.contains(&(flag as u32));
        pending.activated = has(Flag::Activated);
        pending.maximized = has(Flag::Maximized);
        pending.minimized = has(Flag::Minimized);
        pending.fullscreen = has(Flag::Fullscreen);
      }
      Event::Parent { .. } => pending.parent = parent,
      Event::Done if handle.current.as_ref() != Some(&handle.pending) => {
        handle.current = Some(handle.pending.clone());
        foreign.changed = true;
        if handle.pending.activated {
          let id = handle.id;
          foreign.recent.retain(|recent| *recent != id);
          foreign.recent.insert(0, id);
        }
      }
      Event::Closed => {
        foreign.changed |= handle.current.is_some();
        let closed = foreign.handles.remove(index).id;
        foreign.recent.retain(|recent| *recent != closed);
        // The protocol doesn't promise to tell a child its parent went;
        // wlroots does, others may not.
        for other in &mut foreign.handles {
          if other.pending.parent == Some(closed) {
            other.pending.parent = None;
          }
          if let Some(current) = other
            .current
            .as_mut()
            .filter(|current| current.parent == Some(closed))
          {
            current.parent = None;
            foreign.changed = true;
          }
        }
      }
      _ => {}
    }
  }
}

impl Dispatch<HyprlandToplevelMappingManagerV1, ()> for Platform {
  fn event(
    _: &mut Platform,
    _: &HyprlandToplevelMappingManagerV1,
    _: hyprland_toplevel_mapping_manager_v1::Event,
    _: &(),
    _: &Connection,
    _: &QueueHandle<Platform>,
  ) {
  }
}

/// The address a mapping's answer gives, as Hyprland's IPC writes it, or
/// `None` if it failed.
pub(crate) fn window_address(
  event: &hyprland_toplevel_window_mapping_handle_v1::Event,
) -> Option<String> {
  use hyprland_toplevel_window_mapping_handle_v1::Event;
  let Event::WindowAddress {
    address_hi,
    address,
  } = event
  else {
    return None;
  };
  let address = u64::from(*address_hi) << 32 | u64::from(*address);
  Some(format!("0x{address:x}"))
}

impl Dispatch<HyprlandToplevelWindowMappingHandleV1, u64> for Platform {
  fn event(
    platform: &mut Platform,
    proxy: &HyprlandToplevelWindowMappingHandleV1,
    event: hyprland_toplevel_window_mapping_handle_v1::Event,
    id: &u64,
    _: &Connection,
    _: &QueueHandle<Platform>,
  ) {
    proxy.destroy();
    let Some(address) = window_address(&event) else {
      return;
    };
    let foreign = &mut platform.foreign;
    // A toplevel that closed meanwhile isn't here.
    if let Some(handle) = foreign.handles.iter_mut().find(|handle| handle.id == *id) {
      handle.address = Some(address);
      foreign.changed |= handle.current.is_some();
    }
  }
}
