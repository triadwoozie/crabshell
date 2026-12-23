//! Hyprland's `hyprland_global_shortcuts_manager_v1`, whose shortcuts a
//! test presses and releases.

use wayland_server::{Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource};

use self::protocol::hyprland_global_shortcut_v1::HyprlandGlobalShortcutV1;
use self::protocol::hyprland_global_shortcuts_manager_v1::{
  self, HyprlandGlobalShortcutsManagerV1,
};
use super::State;

/// The server side of the protocol, generated as in `foreign.rs`.
mod protocol {
  #![allow(dead_code, non_camel_case_types, unused_imports, missing_docs)]
  #![allow(non_upper_case_globals, clippy::all)]

  use wayland_server;
  use wayland_server::protocol::*;

  pub mod __interfaces {
    use wayland_server::backend as wayland_backend;
    use wayland_server::protocol::__interfaces::*;
    wayland_scanner::generate_interfaces!(
      "../crabshell-wayland/protocols/hyprland/hyprland-global-shortcuts-v1.xml"
    );
  }
  use self::__interfaces::*;

  wayland_scanner::generate_server_code!(
    "../crabshell-wayland/protocols/hyprland/hyprland-global-shortcuts-v1.xml"
  );
}

/// The shortcuts registered.
pub type Registered = Vec<HyprlandGlobalShortcutV1>;

pub(super) fn globals(handle: &DisplayHandle) {
  handle.create_global::<State, HyprlandGlobalShortcutsManagerV1, ()>(1, ());
}

impl State {
  /// Presses and releases the first shortcut `times` times at once, as a
  /// shell that was busy meanwhile reads them.
  pub fn tap_shortcut(&mut self, times: u32) {
    let shortcut = self.shortcuts.first().expect("a shortcut");
    for _ in 0..times {
      shortcut.pressed(0, 0, 0);
      shortcut.released(0, 0, 0);
    }
  }
}

plain_global!(HyprlandGlobalShortcutsManagerV1);
ignore!(HyprlandGlobalShortcutV1: ());

impl Dispatch<HyprlandGlobalShortcutsManagerV1, ()> for State {
  fn request(
    state: &mut State,
    _: &Client,
    _: &HyprlandGlobalShortcutsManagerV1,
    request: hyprland_global_shortcuts_manager_v1::Request,
    _: &(),
    _: &DisplayHandle,
    init: &mut DataInit<'_, State>,
  ) {
    use hyprland_global_shortcuts_manager_v1::Request;
    if let Request::RegisterShortcut { shortcut, id, .. } = request {
      state.shortcuts.push(init.init(shortcut, ()));
      state.log(format!("shortcut {id}"));
    }
  }
}
