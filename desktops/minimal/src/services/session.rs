//! The compositor the shell runs under, and the commands it starts.

use std::path::PathBuf;
use std::process::Command;

use crabshell::prelude::*;

use crate::settings;

/// `path` in the home folder.
pub fn in_home(path: &str) -> PathBuf {
  PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(path)
}

/// True when running under Sway rather than Hyprland.
pub fn is_sway() -> bool {
  std::env::var_os("SWAYSOCK").is_some_and(|v| !v.is_empty())
    && std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_none_or(|v| v.is_empty())
}

pub fn logout(cx: &Cx) {
  if is_sway() {
    cx.sway().dispatch("exit");
  } else {
    cx.hyprland().exit();
  }
}

pub fn reboot(cx: &Cx) {
  cx.logind().reboot();
}

pub fn poweroff(cx: &Cx) {
  cx.logind().power_off();
}

/// Saves a picture of the screen with `grim` and copies it with `wl-copy`.
pub fn screenshot(cx: &Cx) {
  let mut command = Command::new("sh");
  command
    .arg("-c")
    .arg(
      r#"mkdir -p "$1" && f="$1/$(date +%Y-%m-%d_%H-%M-%S).png" && grim "$f" && wl-copy --type image/png < "$f""#,
    )
    .arg("sh")
    .arg(in_home(settings::SCREENSHOTS));
  cx.exec_detached(command);
}

/// Runs one of the settings' commands with `value` added at its end.
pub fn run_hook(cx: &Cx, hook: Option<&str>, value: &str) {
  if let Some(hook) = hook {
    cx.exec_detached(["sh", "-c", &format!("{hook} \"$1\""), "sh", value]);
  }
}

/// Starts an app, in a terminal if it needs one.
pub fn launch(cx: &Cx, app: &DesktopEntry) {
  let terminal = settings::TERMINAL
    .map(Into::into)
    .or_else(|| std::env::var_os("TERMINAL"))
    .filter(|t| !t.is_empty());
  match terminal {
    Some(terminal) if app.terminal => {
      let mut command = Command::new(terminal);
      command.arg("-e").args(&app.command);
      if let Some(dir) = &app.working_dir {
        command.current_dir(dir);
      }
      cx.exec_detached(command);
    }
    _ => cx.desktop_entries().launch(&app.id),
  }
}
