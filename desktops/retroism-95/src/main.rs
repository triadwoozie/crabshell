//! Retroism 95: a late-1990s desktop for Hyprland, built on Crabshell.

mod agents;
mod computer;
mod control;
mod dash;
mod desktop;
mod frame;
mod icons;
mod lock;
mod notify;
mod osd;
mod run;
mod session;
mod settings;
mod startmenu;
mod switcher;
mod taskbar;
mod theme;
mod tray;

use crabshell::prelude::*;
use crabshell::serde::{Deserialize, Serialize};

use theme::Palette;

const FONT: &[u8] = include_bytes!("assets/ark-pixel-16px-proportional-latin.otf");
pub const CABIN: &[u8] = include_bytes!("assets/cabin.png");
pub const WALLPAPER: &[u8] = include_bytes!("assets/pixel-lake-wallhaven-rqyxpw.jpg");

pub const TASKBAR_H: u32 = 34;

#[derive(Clone, PartialEq, Serialize, Deserialize, Debug)]
#[serde(default, crate = "crabshell::serde")]
pub struct Prefs {
  pub theme: String,
  /// "picture" or "teal".
  pub desktop: String,
}

impl Default for Prefs {
  fn default() -> Self {
    Prefs {
      theme: "Silver".into(),
      desktop: "picture".into(),
    }
  }
}

/// Where a dialog is: closed, on screen, or only a taskbar button.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(crate = "crabshell::serde")]
pub enum Win {
  Closed,
  Open,
  Min,
}

/// The two dialogs.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Dialog {
  Computer,
  Settings,
  Control,
}

impl Dialog {
  pub const ALL: [Dialog; 3] = [Dialog::Computer, Dialog::Settings, Dialog::Control];

  /// The window's app id, for the taskbar and for Hyprland window rules.
  pub fn app_id(self) -> &'static str {
    match self {
      Dialog::Computer => "retroism-computer",
      Dialog::Settings => "retroism-settings",
      Dialog::Control => "retroism-control",
    }
  }
}

/// Everything the panels share. Signals are Copy, so this is too.
#[derive(Clone, Copy)]
pub struct Ui {
  pub prefs: Signal<Prefs>,
  /// The Start menu and the tray popup, at most one open at a time.
  pub start: Signal<bool>,
  pub tray: Signal<bool>,
  /// The message center.
  pub notifs: Signal<bool>,
  /// Do not disturb: no balloons but critical ones.
  pub dnd: Signal<bool>,
  /// The session is locked, or about to be.
  pub locked: Signal<bool>,
  /// The "Shut Down" dialog, asking about `session`.
  pub confirm: Signal<bool>,
  pub session: Signal<session::Session>,
  /// The Run and Clipboard dialogs, opened as separate windows.
  pub run: Signal<bool>,
  pub clip: Signal<bool>,
  pub run_seq: Signal<u64>,
  pub computer: Signal<Win>,
  pub settings: Signal<Win>,
  pub control: Signal<Win>,
  /// Whether each dialog has the keyboard, as its floating window says.
  pub computer_focused: Signal<bool>,
  pub settings_focused: Signal<bool>,
  pub control_focused: Signal<bool>,
  /// Control Panel tab: 0 Network, 1 Bluetooth, 2 Sound, 3 System.
  pub control_tab: Signal<usize>,
  /// Weather place name, or `"UNSET"` when no location is set.
  pub weather_location: Signal<String>,
  /// Settings tab: 0 Appearance, 1 About.
  pub settings_tab: Signal<usize>,
  /// Start menu cascade opened from the main column.
  pub cascade: Signal<Option<startmenu::Main>>,
  /// Program group open in the Programs cascade.
  pub group: Signal<Option<usize>>,
}

impl Ui {
  pub fn pal(&self) -> Palette {
    self.prefs.with(|p| theme::palette(&p.theme))
  }

  pub fn close_menus(&self) {
    self.start.set(false);
    self.tray.set(false);
    self.notifs.set(false);
    self.run.set(false);
    self.clip.set(false);
  }

  /// Asks whether to log off, stand by, restart or shut down.
  pub fn ask(&self, session: session::Session) {
    self.session.set(session);
    self.confirm.set(true);
  }

  pub fn win(&self, dialog: Dialog) -> Signal<Win> {
    match dialog {
      Dialog::Computer => self.computer,
      Dialog::Settings => self.settings,
      Dialog::Control => self.control,
    }
  }

  pub fn focused(&self, dialog: Dialog) -> Signal<bool> {
    match dialog {
      Dialog::Computer => self.computer_focused,
      Dialog::Settings => self.settings_focused,
      Dialog::Control => self.control_focused,
    }
  }

  /// The dialog that has the keyboard.
  pub fn active(&self) -> Option<Dialog> {
    Dialog::ALL.into_iter().find(|d| self.focused(*d).get())
  }

  /// A taskbar button: minimizes the active dialog, brings up and focuses any other.
  pub fn task_click(&self, cx: &Cx, dialog: Dialog) {
    if self.active() == Some(dialog) {
      self.win(dialog).set(Win::Min);
      return;
    }
    self.win(dialog).set(Win::Open);
    let toplevels = cx.toplevels();
    let id = toplevels.list().with_untracked(|all| {
      all
        .iter()
        .find(|t| t.app_id == dialog.app_id())
        .map(|t| t.id)
    });
    if let Some(id) = id {
      toplevels.activate(id);
    }
  }
}

/// Menus appear and go at once, with no motion, as on a 1990s desktop.
pub const AT_ONCE: Reveal = Reveal::pop().transition(Transition::new(0));

fn win_ipc(cx: &Cx, target: &'static str, ui: Ui, dialog: Dialog) {
  let win = ui.win(dialog);
  cx.ipc(target, "open", move |_| {
    win.set(Win::Open);
    Ok(String::new())
  });
  cx.ipc(target, "close", move |_| {
    win.set(Win::Closed);
    Ok(String::new())
  });
  cx.ipc(target, "toggle", move |_| {
    toggle(win);
    Ok(String::new())
  });
}

/// Opens a closed or minimized dialog, closes an open one.
fn toggle(win: Signal<Win>) {
  win.update(|w| {
    *w = if *w == Win::Open {
      Win::Closed
    } else {
      Win::Open
    }
  });
}

/// The `shell` commands the maintainer's Hyprland binds send to every shell, each mapped
/// to this desktop's nearest panel.
fn shell_ipc(cx: &Cx, ui: Ui) {
  let switcher = cx.window_switcher();
  cx.ipc("shell", "switcher", move |args| {
    match args.first().map(String::as_str) {
      Some("prev") => switcher.step(-1),
      Some("toggle") if switcher.open().get_untracked() => switcher.cancel(),
      None | Some("next" | "toggle") => switcher.step(1),
      Some(other) => return Err(format!("no switcher function {other:?}")),
    }
    Ok(String::new())
  });
  cx.ipc("shell", "toggle", move |args| {
    match args.first().map(String::as_str) {
      Some("dash") => ui.tray.update(|o| *o = !*o),
      Some("cc") => toggle(ui.control),
      Some("notifs") => ui.notifs.update(|o| *o = !*o),
      // Settings' Appearance tab holds the desktop picture choice.
      Some("picker") => {
        ui.settings_tab.set(0);
        toggle(ui.settings);
      }
      _ => return Err("give dash, cc, notifs or picker".into()),
    }
    Ok(String::new())
  });
  let parent = cx.clone();
  cx.ipc("shell", "launcher", move |args| {
    match args.first().map(String::as_str) {
      None | Some("apps") => run::toggle(&parent, ui, run::Mode::Apps),
      Some("clip") => run::toggle(&parent, ui, run::Mode::Clip),
      Some(other) => return Err(format!("no launcher {other:?}: give apps or clip")),
    }
    Ok(String::new())
  });
  cx.ipc("shell", "close", move |_| {
    switcher.cancel();
    ui.close_menus();
    ui.computer.set(Win::Closed);
    ui.settings.set(Win::Closed);
    ui.control.set(Win::Closed);
    Ok(String::new())
  });
}

fn main() {
  crabshell::run(|cx| {
    cx.add_font(FONT);
    cx.set_text_hinting(TextHinting::Normal);

    let [start, tray, notifs, confirm, run, clip] =
      cx.popover_group(["start", "tray", "notifs", "confirm", "run", "clip"]);
    let ui = Ui {
      prefs: cx.saved_state("prefs", Prefs::default()),
      start,
      tray,
      notifs,
      dnd: cx.saved_state("dnd", false),
      locked: lock::locked_signal(cx),
      confirm,
      session: cx.signal(session::Session::ShutDown),
      run,
      clip,
      run_seq: cx.signal(0),
      computer: cx.session_state("computer", Win::Closed),
      settings: cx.session_state("settings", Win::Closed),
      control: cx.session_state("control", Win::Closed),
      computer_focused: cx.signal(false),
      settings_focused: cx.signal(false),
      control_focused: cx.signal(false),
      control_tab: cx.signal(0),
      weather_location: cx.saved_state("weather_location", String::from(dash::WEATHER_UNSET)),
      settings_tab: cx.signal(0),
      cascade: cx.signal(None),
      group: cx.signal(None),
    };
    cx.provide(ui);

    cx.per_output(move |cx, output| {
      vec![
        desktop::wallpaper(cx, output, ui),
        desktop::icons(cx, output, ui),
        taskbar::taskbar(cx, output, ui),
      ]
    });

    cx.lazy_window(
      move || ui.computer.get() == Win::Open,
      move |cx| computer::window(cx, ui),
    );
    cx.lazy_window(
      move || ui.settings.get() == Win::Open,
      move |cx| settings::window(cx, ui),
    );
    cx.lazy_window(
      move || ui.control.get() == Win::Open,
      move |cx| control::window(cx, ui),
    );
    cx.popover(ui.start, AT_ONCE, move |cx, output| {
      startmenu::menu(cx, output, ui)
    });
    cx.popover(ui.tray, AT_ONCE, move |cx, output| {
      tray::popup(cx, output, ui)
    });
    switcher::switcher(cx, ui);
    notify::setup(cx, ui);
    lock::setup(cx, ui);
    session::setup(cx, ui);
    run::setup(cx, ui);
    agents::setup(cx, ui);
    osd::setup(cx, ui);
    desktop::share(cx, ui);

    // A closed menu forgets which cascade was open.
    cx.effect(move || {
      if !ui.start.get() {
        ui.cascade.set(None);
      }
    });

    cx.ipc("start", "cascade", move |args| {
      let main = match args.first().map(String::as_str) {
        Some("programs") => startmenu::Main::Programs,
        Some("power") => startmenu::Main::Power,
        _ => return Err("give programs or power, and for programs a group number".into()),
      };
      ui.start.set(true);
      ui.cascade.set(Some(main));
      ui.group.set(args.get(1).and_then(|n| n.parse().ok()));
      Ok(String::new())
    });
    win_ipc(cx, "computer", ui, Dialog::Computer);
    win_ipc(cx, "settings", ui, Dialog::Settings);
    win_ipc(cx, "control", ui, Dialog::Control);
    cx.ipc("control", "tab", move |args| {
      let tab = match args.first().map(String::as_str) {
        Some("network") => 0,
        Some("bluetooth") => 1,
        Some("sound") => 2,
        Some("system") => 3,
        _ => return Err("give network, bluetooth, sound or system".into()),
      };
      ui.control_tab.set(tab);
      ui.control.set(Win::Open);
      Ok(String::new())
    });
    shell_ipc(cx, ui);
    cx.ipc("settings", "about", move |_| {
      ui.settings_tab.set(1);
      ui.settings.set(Win::Open);
      Ok(String::new())
    });
    cx.ipc("panels", "close", move |_| {
      ui.close_menus();
      ui.computer.set(Win::Closed);
      ui.settings.set(Win::Closed);
      ui.control.set(Win::Closed);
      Ok(String::new())
    });
    cx.ipc("theme", "list", |_| {
      Ok(
        theme::THEMES
          .iter()
          .map(|p| p.name)
          .collect::<Vec<_>>()
          .join("\n"),
      )
    });
    cx.ipc("theme", "get", move |_| {
      Ok(ui.prefs.with_untracked(|p| p.theme.clone()))
    });
    cx.ipc("theme", "set", move |args| {
      let name = args
        .first()
        .ok_or("give a theme name; `theme list` shows them")?;
      let found = theme::THEMES
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(name))
        .ok_or_else(|| format!("no theme named {name}"))?;
      ui.prefs.update(|p| p.theme = found.name.into());
      Ok(found.name.into())
    });
    cx.ipc("desktop", "set", move |args| {
      let kind = match args.first().map(String::as_str) {
        Some("picture") => "picture",
        Some("teal") => "teal",
        _ => return Err("give picture or teal".into()),
      };
      ui.prefs.update(|p| p.desktop = kind.into());
      Ok(kind.into())
    });
    cx.ipc("weather", "get", move |_| {
      Ok(
        ui.weather_location
          .with_untracked(|s| dash::normalize_weather_location(s)),
      )
    });
    cx.ipc("weather", "set", move |args| {
      let next = dash::normalize_weather_location(&args.join(" "));
      ui.weather_location.set(next.clone());
      Ok(next)
    });
    cx.ipc("weather", "clear", move |_| {
      ui.weather_location.set(dash::WEATHER_UNSET.into());
      Ok(dash::WEATHER_UNSET.into())
    });
  });
}
