//! Hyprland's `hyprland_focus_grab_manager_v1`, logging `grab` for each
//! grab committed and `grab destroyed`.

use wayland_server::{Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New};

use self::protocol::hyprland_focus_grab_manager_v1::{self, HyprlandFocusGrabManagerV1};
use self::protocol::hyprland_focus_grab_v1::{self, HyprlandFocusGrabV1};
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
      "../crabshell-wayland/protocols/hyprland/hyprland-focus-grab-v1.xml"
    );
  }
  use self::__interfaces::*;

  wayland_scanner::generate_server_code!(
    "../crabshell-wayland/protocols/hyprland/hyprland-focus-grab-v1.xml"
  );
}

pub(super) fn globals(handle: &DisplayHandle) {
  handle.create_global::<State, HyprlandFocusGrabManagerV1, ()>(1, ());
}

plain_global!(HyprlandFocusGrabManagerV1);

impl Dispatch<HyprlandFocusGrabManagerV1, ()> for State {
  fn request(
    _: &mut State,
    _: &Client,
    _: &HyprlandFocusGrabManagerV1,
    request: hyprland_focus_grab_manager_v1::Request,
    _: &(),
    _: &DisplayHandle,
    init: &mut DataInit<'_, State>,
  ) {
    if let hyprland_focus_grab_manager_v1::Request::CreateGrab { grab } = request {
      init.init(grab, ());
    }
  }
}

impl Dispatch<HyprlandFocusGrabV1, ()> for State {
  fn request(
    state: &mut State,
    _: &Client,
    _: &HyprlandFocusGrabV1,
    request: hyprland_focus_grab_v1::Request,
    _: &(),
    _: &DisplayHandle,
    _: &mut DataInit<'_, State>,
  ) {
    match request {
      hyprland_focus_grab_v1::Request::Commit => state.log(String::from("grab")),
      hyprland_focus_grab_v1::Request::Destroy => state.log(String::from("grab destroyed")),
      _ => {}
    }
  }
}
