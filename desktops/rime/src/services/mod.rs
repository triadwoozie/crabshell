//! What the shell reads from the rest of the desktop, one module per rime
//! singleton. Made once in the root closure and shared: `Services::get(cx)`.

pub mod audio;
pub mod battery;
pub mod brightness;
pub mod bt;
pub mod kbd;
pub mod media;
pub mod net;
pub mod notifs;
pub mod session;
pub mod walls;
pub mod weather;

use std::sync::OnceLock;

use crabshell::prelude::*;

/// Night light's color temperature while on.
pub const KELVIN: u32 = 4500;

/// Active Wayland compositor, detected once from the session environment so
/// only its IPC service is started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compositor {
  Sway,
  Hyprland,
}

fn compositor_from_env(swaysock: Option<&str>, hypr_sig: Option<&str>, desktop: Option<&str>) -> Compositor {
  let sway = swaysock.is_some_and(|v| !v.is_empty());
  let hypr = hypr_sig.is_some_and(|v| !v.is_empty());
  match (sway, hypr) {
    (true, false) => Compositor::Sway,
    (false, true) => Compositor::Hyprland,
    _ => {
      if desktop.is_some_and(|d| d.to_ascii_lowercase().contains("sway")) {
        Compositor::Sway
      } else {
        Compositor::Hyprland
      }
    }
  }
}

pub fn compositor() -> Compositor {
  static DETECTED: OnceLock<Compositor> = OnceLock::new();
  *DETECTED.get_or_init(|| {
    let swaysock = std::env::var("SWAYSOCK").ok();
    let hypr_sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok();
    let desktop = std::env::var("XDG_CURRENT_DESKTOP")
      .ok()
      .or_else(|| std::env::var("XDG_SESSION_DESKTOP").ok());
    compositor_from_env(swaysock.as_deref(), hypr_sig.as_deref(), desktop.as_deref())
  })
}

#[derive(Clone, Copy)]
pub struct Services {
  pub compositor: Compositor,
  pub audio: audio::Audio,
  pub battery: battery::Battery,
  pub brightness: brightness::Light,
  pub bt: bt::Bt,
  pub kbd: kbd::Kbd,
  pub media: media::Media,
  pub net: net::Net,
  pub notifs: notifs::Notifs,
  /// Night light, held at `KELVIN` while on.
  pub night: Signal<bool>,
  pub walls: walls::Walls,
  /// Weather city setting, `"UNSET"` until the user sets one.
  pub weather_location: Signal<String>,
}

impl Services {
  pub fn provide(cx: &Cx) -> Services {
    let compositor = compositor();
    let services = Services {
      compositor,
      audio: audio::Audio::new(cx),
      battery: battery::Battery::new(cx),
      brightness: brightness::Light::new(cx),
      bt: bt::Bt::new(cx),
      kbd: kbd::Kbd::new(cx, compositor),
      media: media::Media::new(cx),
      net: net::Net::new(cx),
      notifs: notifs::Notifs::new(cx),
      night: cx.session_state("night light", false),
      walls: walls::Walls::new(cx),
      weather_location: cx.saved_state("weather_location", String::from(weather::UNSET)),
    };
    cx.provide(services);
    let night = services.night;
    cx.night_light(move || night.get().then_some(KELVIN));
    // Start native clipboard history and register the default Bluetooth pairing agent.
    let _ = cx.clipboard().history();
    cx.bluetooth_agent().make_default();
    services
  }

  pub fn get(cx: &Cx) -> Services {
    *cx
      .service::<Services>()
      .expect("the root closure provides the services")
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn detects_sway_or_hyprland_from_env() {
    assert_eq!(
      compositor_from_env(Some("/run/user/1000/sway-ipc.sock"), None, None),
      Compositor::Sway
    );
    assert_eq!(compositor_from_env(None, Some("abc123"), None), Compositor::Hyprland);
    assert_eq!(
      compositor_from_env(Some("/tmp/sway"), Some("abc"), Some("sway")),
      Compositor::Sway
    );
    assert_eq!(
      compositor_from_env(Some("/tmp/sway"), Some("abc"), Some("Hyprland")),
      Compositor::Hyprland
    );
    assert_eq!(compositor_from_env(Some(""), None, Some("sway")), Compositor::Sway);
    assert_eq!(compositor_from_env(None, None, None), Compositor::Hyprland);
  }
}
