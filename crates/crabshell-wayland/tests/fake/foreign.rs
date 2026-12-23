//! Other programs' windows, listed through
//! `wlr-foreign-toplevel-management`: `editor` at first, then what a test
//! opens, focuses and closes. Activating one logs `activate <name>`.
//! Hyprland's `hyprland_toplevel_mapping_manager_v1` gives the `n`th
//! window opened the address `0x55550000a00n`, and fails for a window
//! whose name starts with `unmapped`. The ext handles in `capture.rs` get
//! the address of the window each stands for.

use wayland_protocols_wlr::foreign_toplevel::v1::server::{
  zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
  zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1,
};
use wayland_server::{Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource};

use self::mapping::hyprland_toplevel_mapping_manager_v1::{self, HyprlandToplevelMappingManagerV1};
use self::mapping::hyprland_toplevel_window_mapping_handle_v1::HyprlandToplevelWindowMappingHandleV1;
use super::State;

/// The server side of Hyprland's mapping protocol, generated as
/// crabshell-wayland's `hyprland.rs` generates the client side. The path
/// works from crabshell's tests too, which include this fake.
mod mapping {
  #![allow(dead_code, non_camel_case_types, unused_imports, missing_docs)]
  #![allow(non_upper_case_globals, clippy::all)]

  use wayland_protocols::ext::foreign_toplevel_list::v1::server::*;
  use wayland_protocols_wlr::foreign_toplevel::v1::server::*;
  use wayland_server;
  use wayland_server::protocol::*;

  pub mod __interfaces {
    use wayland_protocols::ext::foreign_toplevel_list::v1::server::__interfaces::*;
    use wayland_protocols_wlr::foreign_toplevel::v1::server::__interfaces::*;
    use wayland_server::backend as wayland_backend;
    use wayland_server::protocol::__interfaces::*;
    wayland_scanner::generate_interfaces!(
      "../crabshell-wayland/protocols/hyprland/hyprland-toplevel-mapping-v1.xml"
    );
  }
  use self::__interfaces::*;

  wayland_scanner::generate_server_code!(
    "../crabshell-wayland/protocols/hyprland/hyprland-toplevel-mapping-v1.xml"
  );
}

/// The address of the first window opened.
pub(super) const FIRST_ADDRESS: u64 = 0x5555_0000_a000;

/// The windows listed, once the client binds the manager.
#[derive(Default)]
pub struct Foreign {
  /// The manager and what makes handles for its client.
  bound: Option<(ZwlrForeignToplevelManagerV1, DisplayHandle, Client)>,
  /// Each open window's name, handle and address.
  windows: Vec<(String, ZwlrForeignToplevelHandleV1, u64)>,
  opened: u64,
}

pub(super) fn globals(handle: &DisplayHandle, mapping: bool) {
  handle.create_global::<State, ZwlrForeignToplevelManagerV1, ()>(3, ());
  if mapping {
    handle.create_global::<State, HyprlandToplevelMappingManagerV1, ()>(1, ());
  }
}

impl State {
  /// Lists a new window, titled and app-id'd `name`.
  pub fn open_toplevel(&mut self, name: &str) {
    let (manager, handle, client) = self.foreign.bound.as_ref().expect("a toplevel manager");
    let toplevel = client
      .create_resource::<ZwlrForeignToplevelHandleV1, _, State>(handle, 3, ())
      .expect("a toplevel");
    manager.toplevel(&toplevel);
    toplevel.title(name.into());
    toplevel.app_id(name.into());
    toplevel.done();
    let address = FIRST_ADDRESS + self.foreign.opened;
    self.foreign.opened += 1;
    self.foreign.windows.push((name.into(), toplevel, address));
  }

  /// Marks window `name` activated and every other one not.
  pub fn focus_toplevel(&mut self, name: &str) {
    let activated = zwlr_foreign_toplevel_handle_v1::State::Activated as u32;
    for (ours, toplevel, _) in &self.foreign.windows {
      let state = match ours == name {
        true => activated.to_ne_bytes().to_vec(),
        false => Vec::new(),
      };
      toplevel.state(state);
      toplevel.done();
    }
  }

  /// Says window `name` is now on the `index`th output, `FAKE-1` first.
  pub fn enter_output(&mut self, name: &str, index: usize) {
    let window = self.foreign.windows.iter().find(|(ours, ..)| ours == name);
    let (_, toplevel, _) = window.expect("an open window");
    toplevel.output_enter(&self.outputs[index]);
    toplevel.done();
  }

  /// Says window `name` left the `index`th output.
  pub fn leave_output(&mut self, name: &str, index: usize) {
    let window = self.foreign.windows.iter().find(|(ours, ..)| ours == name);
    let (_, toplevel, _) = window.expect("an open window");
    toplevel.output_leave(&self.outputs[index]);
    toplevel.done();
  }

  /// Closes window `name`.
  pub fn close_toplevel(&mut self, name: &str) {
    let windows = &mut self.foreign.windows;
    let index = windows.iter().position(|(ours, ..)| ours == name);
    let (_, toplevel, _) = windows.remove(index.expect("an open window"));
    toplevel.closed();
  }
}

impl GlobalDispatch<ZwlrForeignToplevelManagerV1, ()> for State {
  fn bind(
    state: &mut State,
    handle: &DisplayHandle,
    client: &Client,
    manager: New<ZwlrForeignToplevelManagerV1>,
    _: &(),
    init: &mut DataInit<'_, State>,
  ) {
    let manager = init.init(manager, ());
    state.foreign.bound = Some((manager, handle.clone(), client.clone()));
    state.open_toplevel("editor");
  }
}

ignore!(ZwlrForeignToplevelManagerV1: ());

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for State {
  fn request(
    state: &mut State,
    _: &Client,
    toplevel: &ZwlrForeignToplevelHandleV1,
    request: zwlr_foreign_toplevel_handle_v1::Request,
    _: &(),
    _: &DisplayHandle,
    _: &mut DataInit<'_, State>,
  ) {
    if let zwlr_foreign_toplevel_handle_v1::Request::Activate { .. } = request {
      let windows = &state.foreign.windows;
      let name = windows.iter().find(|(_, ours, _)| ours == toplevel);
      let name = name.map_or("a closed window", |(name, ..)| name.as_str());
      state.log(format!("activate {name}"));
    }
  }
}

plain_global!(HyprlandToplevelMappingManagerV1);

impl Dispatch<HyprlandToplevelMappingManagerV1, ()> for State {
  fn request(
    state: &mut State,
    _: &Client,
    _: &HyprlandToplevelMappingManagerV1,
    request: hyprland_toplevel_mapping_manager_v1::Request,
    _: &(),
    _: &DisplayHandle,
    init: &mut DataInit<'_, State>,
  ) {
    use hyprland_toplevel_mapping_manager_v1::Request;
    let (handle, toplevel) = match request {
      Request::GetWindowForToplevelWlr { handle, toplevel } => (handle, toplevel),
      Request::GetWindowForToplevel { handle, toplevel } => {
        let id = toplevel.data::<&'static str>().expect("the capture ID");
        let address = super::capture::address(id);
        let handle = init.init(handle, ());
        handle.window_address((address >> 32) as u32, address as u32);
        return;
      }
      _ => return,
    };
    let handle = init.init(handle, ());
    let window = state
      .foreign
      .windows
      .iter()
      .find(|(_, ours, _)| *ours == toplevel);
    match window {
      Some((name, _, address)) if !name.starts_with("unmapped") => {
        handle.window_address((address >> 32) as u32, *address as u32);
      }
      _ => handle.failed(),
    }
  }
}

ignore!(HyprlandToplevelWindowMappingHandleV1: ());
