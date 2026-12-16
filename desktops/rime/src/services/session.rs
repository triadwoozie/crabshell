use std::fs;

use crabshell::prelude::*;

use crate::services::{Compositor, compositor};
use crate::theme::{home, state_dir};
use crate::ui::Ui;

pub fn scripts() -> std::path::PathBuf {
  match compositor() {
    Compositor::Sway => home().join(".config/sway/scripts"),
    Compositor::Hyprland => home().join(".config/hypr/scripts"),
  }
}

pub fn logout(cx: &Cx) {
  match compositor() {
    Compositor::Sway => cx.sway().dispatch("exit"),
    Compositor::Hyprland => cx.hyprland().exit(),
  }
}

/// Locks immediately and suspends via logind; panels/lock.rs also listens to
/// `preparing_for_sleep` and holds sleep off with `delay_sleep_until` until
/// the lock surface is shown.
pub fn suspend(cx: &Cx) {
  Ui::get(cx).lock();
  cx.logind().suspend();
}

pub fn reboot(cx: &Cx) {
  cx.logind().reboot();
}

pub fn poweroff(cx: &Cx) {
  cx.logind().power_off();
}

/// Takes a full-screen or region screenshot, delegating to
/// `~/.config/hypr/scripts/screenshot.sh` if present, else running `grim`
/// (with `slurp` for a region) and copying the result with `wl-copy`.
pub fn screenshot(cx: &Cx, region: bool) {
  let script = scripts().join("screenshot.sh");
  if script.is_file() {
    let mut command = std::process::Command::new(script);
    if region {
      command.arg("region");
    }
    cx.exec_detached(command);
    return;
  }
  let cmd = if region {
    r#"mkdir -p "$HOME/Pictures/Screenshots" && f="$HOME/Pictures/Screenshots/shot-$(date +%Y%m%d-%H%M%S).png" && g=$(slurp) && grim -g "$g" "$f" && wl-copy < "$f""#
  } else {
    r#"mkdir -p "$HOME/Pictures/Screenshots" && f="$HOME/Pictures/Screenshots/shot-$(date +%Y%m%d-%H%M%S).png" && grim "$f" && wl-copy < "$f""#
  };
  cx.exec_detached(["sh", "-c", cmd]);
}

/// Toggles dark/light theme (`rime` / `rime-frost`). Runs
/// `~/.config/hypr/scripts/theme.sh toggle` if present, else flips
/// `~/.local/state/rime/variant` directly so the shell recolors live.
pub fn toggle_theme(cx: &Cx) {
  let script = scripts().join("theme.sh");
  if script.is_file() {
    let mut command = std::process::Command::new(script);
    command.arg("toggle");
    cx.exec_detached(command);
    return;
  }
  let dir = state_dir();
  let path = dir.join("variant");
  let current = fs::read_to_string(&path).unwrap_or_default();
  let next = if current.trim() == "rime-frost" {
    "rime\n"
  } else {
    "rime-frost\n"
  };
  let _ = fs::create_dir_all(&dir);
  let _ = fs::write(path, next);
}
