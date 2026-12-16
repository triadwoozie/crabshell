//! Keybinds call into the shell with:  crabshell ipc <target> <function> [args]
//!   shell toggle dash|cc|notifs|launcher|picker|switcher   shell launcher apps|clip
//!   shell switcher [next|prev|toggle]                      shell close
//!   shell wallpaper [restore|match|<path>]
//!   weather [set <place...>|clear|get]
//!   osd volume                                             osd brightness [percent]
//!   lock lock

use std::path::PathBuf;

use crabshell::prelude::*;

use crate::services::Services;
use crate::theme::Theme;
use crate::ui::{LauncherMode, Panel, Ui};

pub fn register(cx: &Cx) {
  let ui = Ui::get(cx);
  let shell = cx.clone();
  cx.ipc("shell", "toggle", move |args| {
    let name = args.first().map_or("", String::as_str);
    let panel =
      Panel::parse(name).ok_or_else(|| format!("no panel {name:?}: dash, cc, notifs, launcher, picker or switcher"))?;
    if panel == Panel::Switcher {
      if ui.is_open(Panel::Switcher) {
        ui.close();
      } else {
        shell.window_switcher().step(1);
      }
    } else {
      ui.toggle(panel);
    }
    Ok(String::new())
  });
  cx.ipc("shell", "launcher", move |args| {
    ui.launcher(if args.first().is_some_and(|m| m == "clip") {
      LauncherMode::Clip
    } else {
      LauncherMode::Apps
    });
    Ok(String::new())
  });
  let shell = cx.clone();
  cx.ipc("shell", "switcher", move |args| {
    let dir = match args.first().map(String::as_str) {
      Some("prev") => -1,
      Some("toggle") if ui.open.get_untracked() == Panel::Switcher => {
        ui.close();
        return Ok(String::new());
      }
      _ => 1,
    };
    shell.window_switcher().step(dir);
    Ok(String::new())
  });
  cx.ipc("shell", "close", move |_| {
    ui.close();
    Ok(String::new())
  });
  let walls = Services::get(cx).walls;
  let weather_location = Services::get(cx).weather_location;
  let theme = Theme::get(cx);
  cx.ipc("weather", "set", move |args| {
    let next = crate::services::weather::normalize_setting(&args.join(" "));
    weather_location.set(next.clone());
    Ok(next)
  });
  cx.ipc("weather", "clear", move |_| {
    weather_location.set(String::from(crate::services::weather::UNSET));
    Ok(String::from(crate::services::weather::UNSET))
  });
  cx.ipc("weather", "get", move |_| Ok(weather_location.get_untracked()));
  cx.ipc("shell", "wallpaper", move |args| {
    match args.first().map(String::as_str) {
      None | Some("") => Ok(
        walls
          .current
          .get_untracked()
          .map_or_else(String::new, |p| p.display().to_string()),
      ),
      Some("restore") => {
        walls.restore();
        Ok(String::new())
      }
      Some("match") => {
        walls.match_variant(theme.pal.get_untracked().dark);
        Ok(String::new())
      }
      Some(raw) => {
        let file = PathBuf::from(raw);
        if !file.is_file() {
          return Err(format!("not a file: {raw}"));
        }
        walls.set(file);
        Ok(String::new())
      }
    }
  });
}
