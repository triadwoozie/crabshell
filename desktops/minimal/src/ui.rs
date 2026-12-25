//! Which panel is open. Only one at a time; islands, keybinds (ipc.rs) and
//! the click-outside catcher all go through here.

use crabshell::prelude::*;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Panel {
  None,
  Dash,
  Cc,
  Notifs,
  Launcher,
  Picker,
  Switcher,
}

impl Panel {
  pub fn parse(name: &str) -> Option<Panel> {
    Some(match name {
      "dash" => Panel::Dash,
      "cc" => Panel::Cc,
      "notifs" => Panel::Notifs,
      "launcher" => Panel::Launcher,
      "picker" => Panel::Picker,
      "switcher" => Panel::Switcher,
      _ => return None,
    })
  }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LauncherMode {
  Apps,
  Clip,
}

#[derive(Clone, Copy)]
pub struct Ui {
  pub open: Signal<Panel>,
  pub launcher_mode: Signal<LauncherMode>,
  // the session lock (panels/lock.rs binds the lock to this and clears it
  // after a successful unlock)
  pub locked: Signal<bool>,
  /// True while a system auth modal (polkit or Bluetooth pairing) holds focus.
  pub modal_active: Signal<bool>,
}

impl Ui {
  pub fn provide(cx: &Cx) -> Ui {
    let ui = Ui {
      open: cx.signal(Panel::None),
      launcher_mode: cx.signal(LauncherMode::Apps),
      // kept until a reboot, so a shell that crashes while locked locks again
      locked: cx.runtime_state("locked", false),
      modal_active: cx.signal(false),
    };
    cx.provide(ui);
    ui
  }

  pub fn get(cx: &Cx) -> Ui {
    *cx
      .service::<Ui>()
      .expect("the root closure provides the ui state")
  }

  pub fn is_open(self, panel: Panel) -> bool {
    self.open.get() == panel
  }
  pub fn toggle(self, panel: Panel) {
    if self.modal_active.get_untracked() && panel != Panel::None {
      return;
    }
    self
      .open
      .update(|open| *open = if *open == panel { Panel::None } else { panel });
  }
  pub fn show(self, panel: Panel) {
    if self.modal_active.get_untracked() && panel != Panel::None {
      return;
    }
    self.open.set(panel);
  }
  pub fn close(self) {
    self.open.set(Panel::None);
  }
  pub fn launcher(self, mode: LauncherMode) {
    if self.modal_active.get_untracked() {
      return;
    }
    if self.open.get_untracked() == Panel::Launcher && self.launcher_mode.get_untracked() == mode {
      self.close();
      return;
    }
    self.launcher_mode.set(mode);
    self.open.set(Panel::Launcher);
  }
  pub fn lock(self) {
    self.open.set(Panel::None);
    if !self.locked.get_untracked() {
      self.locked.set(true);
    }
  }
}
