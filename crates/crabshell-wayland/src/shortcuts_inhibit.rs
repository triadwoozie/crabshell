//! Handing the compositor's own shortcuts to a window while it has the
//! keyboard, through `keyboard-shortcuts-inhibit-unstable-v1`.

use calloop::LoopSignal;
use crabshell_reactive::Signal;
use crabshell_ui::Window;
use smithay_client_toolkit::reexports::client::protocol::wl_seat::WlSeat;
use smithay_client_toolkit::reexports::client::{Connection, Dispatch, QueueHandle};
use smithay_client_toolkit::seat::SeatState;
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::zwp_keyboard_shortcuts_inhibit_manager_v1::{
  self, ZwpKeyboardShortcutsInhibitManagerV1,
};
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::zwp_keyboard_shortcuts_inhibitor_v1::{
  self, ZwpKeyboardShortcutsInhibitorV1,
};

use crate::platform::Platform;
use crate::surface::Surface;
use crate::windows::WindowId;

/// The compositor's shortcuts inhibitor manager.
pub(crate) struct ShortcutsInhibit {
  pub(crate) manager: Option<ZwpKeyboardShortcutsInhibitManagerV1>,
  /// Whether a window asked without the protocol, which is logged once.
  warned: bool,
  /// Wakes the loop, so a `false` written as an inhibitor goes is seen.
  wakeup: LoopSignal,
}

impl ShortcutsInhibit {
  pub(crate) fn new(
    manager: Option<ZwpKeyboardShortcutsInhibitManagerV1>,
    wakeup: LoopSignal,
  ) -> ShortcutsInhibit {
    ShortcutsInhibit {
      manager,
      warned: false,
      wakeup,
    }
  }
}

/// A window's shortcuts inhibitors, destroyed with its surface.
pub(crate) struct ShortcutsInhibitor {
  /// One for each seat.
  seats: Vec<SeatInhibitor>,
  /// The window's `shortcuts_inhibited`, true while any seat's are.
  signal: Option<Signal<bool>>,
  wakeup: LoopSignal,
}

/// A window's inhibitor for one seat, destroyed when dropped.
struct SeatInhibitor {
  seat: WlSeat,
  proxy: ZwpKeyboardShortcutsInhibitorV1,
  /// Whether the compositor said `active` last.
  active: bool,
}

impl Drop for SeatInhibitor {
  fn drop(&mut self) {
    self.proxy.destroy();
  }
}

impl ShortcutsInhibitor {
  fn active(&self) -> bool {
    self.seats.iter().any(|ours| ours.active)
  }

  /// Drops the inhibitors of the seats `kept` turns down.
  fn retain(&mut self, kept: impl Fn(&WlSeat) -> bool) {
    let was = self.active();
    self.seats.retain(|ours| kept(&ours.seat));
    if was
      && !self.active()
      && let Some(signal) = self.signal
      && signal.try_set(false)
    {
      // Dropped after the flush, so nothing else would run the effects.
      self.wakeup.wakeup();
    }
  }
}

impl Drop for ShortcutsInhibitor {
  fn drop(&mut self) {
    self.retain(|_| false);
  }
}

impl Surface {
  /// Holds a shortcuts inhibitor for each of `seats` on this surface
  /// while `window`, held as `id`, asks for them, and none otherwise.
  pub(crate) fn inhibit_shortcuts(
    &mut self,
    inhibit: &mut ShortcutsInhibit,
    (id, window): (WindowId, &Window),
    seats: &SeatState,
    qh: &QueueHandle<Platform>,
  ) {
    if !window.inhibits_shortcuts() {
      self.shortcuts_inhibitor = None;
      return;
    }
    let Some(manager) = &inhibit.manager else {
      if !std::mem::replace(&mut inhibit.warned, true) {
        tracing::warn!(
          "the compositor lacks keyboard-shortcuts-inhibit-unstable-v1, so it keeps its shortcuts"
        );
      }
      return;
    };
    let mut held = self
      .shortcuts_inhibitor
      .take()
      .unwrap_or_else(|| ShortcutsInhibitor {
        seats: Vec::new(),
        signal: window.shortcuts_inhibited(),
        wakeup: inhibit.wakeup.clone(),
      });
    held.retain(|ours| seats.seats().any(|seat| seat == *ours));
    // A second one for a seat would end the connection.
    for seat in seats.seats() {
      if held.seats.iter().all(|ours| ours.seat != seat) {
        held.seats.push(SeatInhibitor {
          proxy: manager.inhibit_shortcuts(self.wl_surface(), &seat, qh, id),
          seat,
          active: false,
        });
      }
    }
    self.shortcuts_inhibitor = Some(held);
  }
}

impl Dispatch<ZwpKeyboardShortcutsInhibitorV1, WindowId> for Platform {
  fn event(
    platform: &mut Platform,
    proxy: &ZwpKeyboardShortcutsInhibitorV1,
    event: zwp_keyboard_shortcuts_inhibitor_v1::Event,
    id: &WindowId,
    _: &Connection,
    _: &QueueHandle<Platform>,
  ) {
    let active = match event {
      zwp_keyboard_shortcuts_inhibitor_v1::Event::Active => true,
      zwp_keyboard_shortcuts_inhibitor_v1::Event::Inactive => false,
      _ => return,
    };
    let Some(inhibitor) = platform
      .windows
      .entries
      .iter_mut()
      .find(|entry| entry.id == *id)
      .and_then(|entry| entry.surface.as_mut()?.shortcuts_inhibitor.as_mut())
    else {
      return;
    };
    let Some(ours) = inhibitor.seats.iter_mut().find(|ours| ours.proxy == *proxy) else {
      return;
    };
    ours.active = active;
    if let Some(signal) = inhibitor.signal {
      signal.try_set(inhibitor.active());
    }
  }
}

impl Dispatch<ZwpKeyboardShortcutsInhibitManagerV1, ()> for Platform {
  fn event(
    _: &mut Platform,
    _: &ZwpKeyboardShortcutsInhibitManagerV1,
    _: zwp_keyboard_shortcuts_inhibit_manager_v1::Event,
    _: &(),
    _: &Connection,
    _: &QueueHandle<Platform>,
  ) {
  }
}
