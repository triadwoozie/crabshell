//! Seats that come and go, and `zwp_keyboard_shortcuts_inhibit_manager_v1`.
//! It logs `inhibit <seat>` and `uninhibit <seat>`, the first seat being 0.

use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::server::{
  zwp_keyboard_shortcuts_inhibit_manager_v1::{self, ZwpKeyboardShortcutsInhibitManagerV1},
  zwp_keyboard_shortcuts_inhibitor_v1::{self, ZwpKeyboardShortcutsInhibitorV1},
};
use wayland_server::protocol::wl_seat::{self, WlSeat};
use wayland_server::{Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New};

use super::State;

pub(super) fn globals(handle: &DisplayHandle) {
  handle.create_global::<State, ZwpKeyboardShortcutsInhibitManagerV1, ()>(1, ());
}

impl State {
  /// Announces another seat, with no devices.
  pub fn add_seat(&mut self) {
    let index = self.seats.len();
    let handle = self.display.as_ref().expect("display handle");
    let id = handle.create_global::<State, WlSeat, usize>(7, index);
    self.seats.push((id, None));
  }

  /// Removes seat `index`, whose global goes; the others keep theirs.
  pub fn remove_seat(&mut self, index: usize) {
    let handle = self.display.as_ref().expect("display handle");
    handle.remove_global::<State>(self.seats[index].0.clone());
  }

  /// Says whether seat `index`'s shortcuts go to the window.
  pub fn set_inhibited(&mut self, index: usize, active: bool) {
    for (inhibitor, _) in self.inhibitors.iter().filter(|(_, seat)| *seat == index) {
      match active {
        true => inhibitor.active(),
        false => inhibitor.inactive(),
      }
    }
  }
}

impl GlobalDispatch<WlSeat, usize> for State {
  fn bind(
    state: &mut State,
    _: &DisplayHandle,
    _: &Client,
    resource: New<WlSeat>,
    index: &usize,
    init: &mut DataInit<'_, State>,
  ) {
    let seat = init.init(resource, ());
    seat.capabilities(wl_seat::Capability::empty());
    seat.name(format!("seat{index}"));
    state.seats[*index].1 = Some(seat);
  }
}

plain_global!(ZwpKeyboardShortcutsInhibitManagerV1);

impl Dispatch<ZwpKeyboardShortcutsInhibitManagerV1, ()> for State {
  fn request(
    state: &mut State,
    _: &Client,
    _: &ZwpKeyboardShortcutsInhibitManagerV1,
    request: zwp_keyboard_shortcuts_inhibit_manager_v1::Request,
    _: &(),
    _: &DisplayHandle,
    init: &mut DataInit<'_, State>,
  ) {
    if let zwp_keyboard_shortcuts_inhibit_manager_v1::Request::InhibitShortcuts {
      id, seat, ..
    } = request
    {
      let bound = |ours: &Option<WlSeat>| ours.as_ref() == Some(&seat);
      let index = state.seats.iter().position(|(_, ours)| bound(ours));
      let index = index.expect("a seat of ours");
      state.log(format!("inhibit {index}"));
      state.inhibitors.push((init.init(id, ()), index));
    }
  }
}

impl Dispatch<ZwpKeyboardShortcutsInhibitorV1, ()> for State {
  fn request(
    state: &mut State,
    _: &Client,
    inhibitor: &ZwpKeyboardShortcutsInhibitorV1,
    request: zwp_keyboard_shortcuts_inhibitor_v1::Request,
    _: &(),
    _: &DisplayHandle,
    _: &mut DataInit<'_, State>,
  ) {
    if let zwp_keyboard_shortcuts_inhibitor_v1::Request::Destroy = request {
      let held = state
        .inhibitors
        .iter()
        .position(|(ours, _)| ours == inhibitor);
      let (_, index) = state.inhibitors.remove(held.expect("an inhibitor held"));
      state.log(format!("uninhibit {index}"));
    }
  }
}
