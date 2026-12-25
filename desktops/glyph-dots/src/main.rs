mod bar;
mod calendar;
mod data;
mod dialogs;
mod dots;
mod drawers;
mod home;
mod launcher;
mod lock;
mod notes;
mod osd;
mod panels;
mod quick;
mod switcher;
mod theme;
mod wallpaper;

use crabshell::prelude::*;
use data::Stats;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Panel {
  None,
  Launcher,
  Quick,
  Home,
  Power,
  Calendar,
  Switcher,
  Walls,
  Notifs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
  Apps,
  Run,
  Windows,
  Calc,
  Clip,
}

impl Mode {
  pub const ALL: [Mode; 5] = [Mode::Apps, Mode::Run, Mode::Windows, Mode::Calc, Mode::Clip];
  pub fn name(self) -> &'static str {
    match self {
      Mode::Apps => "APPS",
      Mode::Run => "RUN",
      Mode::Windows => "WINDOWS",
      Mode::Calc => "CALC",
      Mode::Clip => "CLIP",
    }
  }
}

/// What the user has open and switched.
#[derive(Clone, Copy)]
pub struct State {
  pub panel: Signal<Panel>,
  pub query: Signal<String>,
  pub mode: Signal<Mode>,
  pub picked: Signal<usize>,
  /// Bumped to replay the clock's ripple.
  pub ripple: Signal<u32>,
  pub dnd: Signal<bool>,
  pub caffeine: Signal<bool>,
  pub locked: Signal<bool>,
}

impl State {
  pub fn open(self, p: Panel) {
    self.panel.set(p);
  }
  pub fn toggle(self, p: Panel) {
    let now = self.panel.get_untracked();
    self.panel.set(if now == p { Panel::None } else { p });
  }
  pub fn close(self) {
    self.panel.set(Panel::None);
  }
  pub fn is(self, p: Panel) -> bool {
    self.panel.get() == p
  }
}

/// Readings the home screen and the panels share.
#[derive(Clone, Copy)]
pub struct Shared {
  pub weather: Signal<Weather>,
  pub weather_location: Signal<String>,
  pub stats: Signal<Stats>,
  /// The output's levels by pitch, for the player card.
  pub spectrum: Signal<Vec<f32>>,
  pub player: Memo<Option<Player>>,
  pub art: Memo<Option<IconSource>>,
  pub progress: Memo<(f32, Duration, Duration)>,
}

fn main() {
  crabshell::run(|cx| {
    cx.add_font(include_bytes!("../assets/fonts/Doto-VF.ttf"));
    cx.add_font(include_bytes!("../assets/fonts/SpaceGrotesk-VF.ttf"));
    cx.add_font(include_bytes!("../assets/fonts/SpaceMono-Regular.ttf"));
    cx.add_font(include_bytes!("../assets/fonts/SpaceMono-Bold.ttf"));
    cx.set_icon_theme("Adwaita");

    let s = State {
      panel: cx.signal(Panel::None),
      query: cx.signal(String::new()),
      mode: cx.signal(Mode::Apps),
      picked: cx.signal(0),
      ripple: cx.signal(0),
      dnd: cx.signal(false),
      caffeine: cx.signal(false),
      locked: lock::locked(cx),
    };
    lock::lock(cx, s.locked);
    let stats = cx.signal(Stats::default());
    let weather = cx.signal(Weather::default());
    let weather_location = cx.saved_state("weather_location", String::from(data::WEATHER_UNSET));
    let spectrum = cx.signal(Vec::new());
    let player = data::player(cx);
    let position = cx.signal(Duration::ZERO);
    // Everything that polls runs only while the left panel shows it.
    let home = move || s.is(Panel::Home);
    data::while_on(cx, home, move |cx| {
      data::sample(cx, stats);
      data::weather(cx, weather_location, weather);
      data::spectrum(cx, spectrum, home::BANDS);
      data::position(cx, player, position);
    });
    let sh = Shared {
      weather,
      weather_location,
      stats,
      spectrum,
      player,
      art: data::art(cx, player),
      progress: data::progress(cx, player, position),
    };
    let sw = cx.window_switcher();
    // The switcher is one of the overlay's panels: opening it closes the
    // others, and opening another closes it.
    cx.effect(move || {
      if sw.open().get() {
        s.open(Panel::Switcher);
      } else if s.panel.get_untracked() == Panel::Switcher {
        s.close();
      }
    });
    cx.effect(move || {
      if !s.is(Panel::Switcher) && sw.open().get_untracked() {
        sw.cancel();
      }
    });
    notes::serve(cx, s);
    wallpaper::share(cx);
    // A dialog takes the keyboard, so the panels make way for it.
    let polkit = cx.polkit_agent().request();
    let pairing = dialogs::bluetooth_pairing(cx);
    cx.effect(move || {
      if polkit.with(Option::is_some) || pairing.with(Option::is_some) {
        s.close();
      }
    });
    ipc(cx, s, sw, weather_location);

    let outputs = cx.outputs();
    let primary = cx.memo(move || outputs.with(|all| all.first().map(|o| o.name.clone())));
    cx.per_output(move |cx, o| {
      let name = o.name();
      let is_primary = cx.memo(move || primary.with(|p| p.as_deref() == Some(name.as_str())));
      let here = o.clone();
      cx.lazy_window(
        move || is_primary.get() && polkit.with(Option::is_some),
        move |cx| dialogs::polkit(cx, &here),
      );
      let here = o.clone();
      // One dialog at a time: polkit's goes first.
      cx.lazy_window(
        move || is_primary.get() && pairing.with(Option::is_some) && polkit.with(Option::is_none),
        move |cx| dialogs::pairing(cx, &here),
      );
      let here = o.clone();
      cx.lazy_window(
        move || is_primary.get(),
        move |cx| bar::window(cx, &here, s, sh),
      );
      let here = o.clone();
      cx.lazy_window(
        move || is_primary.get(),
        move |cx| panels::window(cx, &here, s, sh, sw),
      );
      let here = o.clone();
      cx.lazy_window(
        move || is_primary.get(),
        move |cx| notes::toasts(cx, &here, s),
      );
      let here = o.clone();
      cx.lazy_window(
        move || is_primary.get(),
        move |cx| osd::window(cx, &here, s),
      );
      // Wallpaper on every output; single-monitor chrome follows the primary output.
      vec![wallpaper::window(cx, o)]
    });
  });
}

/// The output's size in logical pixels, for what is laid out across it.
pub fn screen(cx: &Cx, o: &Output) -> Memo<(f32, f32)> {
  let info = cx.output_info(o.name());
  cx.memo(move || {
    info.with(|i| {
      i.as_ref()
        .map_or((0.0, 0.0), |i| (i.width as f32, i.height as f32))
    })
  })
}

fn ipc(cx: &Cx, s: State, sw: WindowSwitcher, weather_location: Signal<String>) {
  for (target, panel) in [
    ("launcher", Panel::Launcher),
    ("quick", Panel::Quick),
    ("home", Panel::Home),
    ("power", Panel::Power),
    ("calendar", Panel::Calendar),
    ("wallpaper", Panel::Walls),
    ("notifications", Panel::Notifs),
  ] {
    cx.ipc(target, "toggle", move |_| {
      s.toggle(panel);
      Ok(String::new())
    });
    cx.ipc(target, "open", move |_| {
      s.open(panel);
      Ok(String::new())
    });
    cx.ipc(target, "close", move |_| {
      if s.panel.get_untracked() == panel {
        s.close();
      }
      Ok(String::new())
    });
  }
  cx.ipc("launcher", "search", move |args| {
    s.mode.set(Mode::Apps);
    s.query.set(args.join(" "));
    s.open(Panel::Launcher);
    Ok(String::new())
  });
  cx.ipc("launcher", "mode", move |args| {
    let mode = Mode::ALL
      .into_iter()
      .find(|m| {
        args
          .first()
          .is_some_and(|a| m.name().eq_ignore_ascii_case(a))
      })
      .ok_or("expected apps, run, windows, calc or clip")?;
    s.mode.set(mode);
    if args.len() > 1 {
      s.query.set(args[1..].join(" "));
    }
    s.open(Panel::Launcher);
    Ok(mode.name().to_lowercase())
  });
  // The names the user's own shell answers, so its Alt+Tab bind drives
  // this one too; `crabshell ipc switcher next` works as well.
  cx.ipc("shell", "switcher", move |args| {
    match args.first().map(String::as_str) {
      Some("prev") => sw.step(-1),
      Some("toggle") if sw.open().get_untracked() => sw.cancel(),
      _ => sw.step(1),
    }
    Ok(String::new())
  });
  // The panel names the user's own shell binds its keys to.
  cx.ipc("shell", "toggle", move |args| {
    let panel = match args.first().map(String::as_str) {
      Some("picker" | "wallpaper") => Panel::Walls,
      Some("dash") => Panel::Home,
      Some("cc") => Panel::Quick,
      Some("notifs") => Panel::Notifs,
      _ => return Err("expected dash, cc, notifs or picker".into()),
    };
    s.toggle(panel);
    Ok(String::new())
  });
  cx.ipc("shell", "launcher", move |args| {
    let mode = parse_launcher_mode(args.first().map(String::as_str))?;
    let (next_panel, next_mode) =
      launcher_toggle(s.panel.get_untracked(), s.mode.get_untracked(), mode);
    if next_panel == Panel::None {
      s.close();
    } else {
      s.mode.set(next_mode);
      s.open(next_panel);
    }
    Ok(String::new())
  });
  cx.ipc("shell", "close", move |_| {
    s.close();
    Ok(String::new())
  });
  cx.ipc("panels", "close", move |_| {
    s.close();
    Ok(String::new())
  });
  cx.ipc("clock", "ripple", move |_| {
    s.ripple.update(|n| *n = n.wrapping_add(1));
    Ok(String::new())
  });
  cx.ipc("weather", "set", move |args| {
    let value = data::normalize_weather_location(&args.join(" "));
    weather_location.set(value.clone());
    Ok(value)
  });
  cx.ipc("weather", "clear", move |_| {
    weather_location.set(data::WEATHER_UNSET.to_owned());
    Ok(data::WEATHER_UNSET.to_owned())
  });
  cx.ipc("weather", "get", move |_| {
    Ok(weather_location.with_untracked(|s| data::normalize_weather_location(s)))
  });
  let parent = cx.clone();
  cx.ipc("notifications", "demo", move |_| {
    quick::demo_notifications(&parent);
    Ok("sent three sample notifications".into())
  });
  let parent = cx.clone();
  cx.ipc("notifications", "clear-demo", move |_| {
    Ok(format!(
      "dismissed {} sample notifications",
      quick::clear_demo(&parent)
    ))
  });
}

fn parse_launcher_mode(arg: Option<&str>) -> Result<Mode, &'static str> {
  match arg {
    None | Some("apps") => Ok(Mode::Apps),
    Some("clip") => Ok(Mode::Clip),
    _ => Err("expected apps or clip"),
  }
}

fn launcher_toggle(panel: Panel, current: Mode, requested: Mode) -> (Panel, Mode) {
  if panel == Panel::Launcher && current == requested {
    (Panel::None, current)
  } else {
    (Panel::Launcher, requested)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn launcher_ipc_parses_and_toggles_modes() {
    assert_eq!(parse_launcher_mode(None), Ok(Mode::Apps));
    assert_eq!(parse_launcher_mode(Some("apps")), Ok(Mode::Apps));
    assert_eq!(parse_launcher_mode(Some("clip")), Ok(Mode::Clip));
    assert!(parse_launcher_mode(Some("run")).is_err());

    // Closed -> opens in requested mode.
    assert_eq!(
      launcher_toggle(Panel::None, Mode::Apps, Mode::Apps),
      (Panel::Launcher, Mode::Apps)
    );
    assert_eq!(
      launcher_toggle(Panel::None, Mode::Apps, Mode::Clip),
      (Panel::Launcher, Mode::Clip)
    );
    assert_eq!(
      launcher_toggle(Panel::Home, Mode::Apps, Mode::Apps),
      (Panel::Launcher, Mode::Apps)
    );

    // Open in same mode -> closes.
    assert_eq!(
      launcher_toggle(Panel::Launcher, Mode::Apps, Mode::Apps),
      (Panel::None, Mode::Apps)
    );
    assert_eq!(
      launcher_toggle(Panel::Launcher, Mode::Clip, Mode::Clip),
      (Panel::None, Mode::Clip)
    );

    // Open in a different mode -> switches and stays open.
    assert_eq!(
      launcher_toggle(Panel::Launcher, Mode::Apps, Mode::Clip),
      (Panel::Launcher, Mode::Clip)
    );
    assert_eq!(
      launcher_toggle(Panel::Launcher, Mode::Clip, Mode::Apps),
      (Panel::Launcher, Mode::Apps)
    );
    assert_eq!(
      launcher_toggle(Panel::Launcher, Mode::Run, Mode::Apps),
      (Panel::Launcher, Mode::Apps)
    );
  }
}
