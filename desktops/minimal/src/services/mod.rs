//! What the shell reads from the rest of the desktop, one module per
//! service. Made once in the root closure and shared: `Services::get(cx)`.

pub mod audio;
pub mod battery;
pub mod bt;
pub mod kbd;
pub mod net;
pub mod notifs;
pub mod power;
pub mod session;
pub mod walls;

use crabshell::prelude::*;

use crate::settings;

#[derive(Clone, Copy)]
pub struct Services {
  pub audio: audio::Audio,
  pub battery: battery::Battery,
  pub bt: bt::Bt,
  pub kbd: kbd::Kbd,
  pub net: net::Net,
  pub notifs: notifs::Notifs,
  pub power: power::Power,
  /// Night light, held at `settings::NIGHT_LIGHT` while on.
  pub night: Signal<bool>,
  pub walls: walls::Walls,
}

impl Services {
  pub fn provide(cx: &Cx) -> Services {
    let services = Services {
      audio: audio::Audio::new(cx),
      battery: battery::Battery::new(cx),
      bt: bt::Bt::new(cx),
      kbd: kbd::Kbd::new(cx),
      net: net::Net::new(cx),
      notifs: notifs::Notifs::new(cx),
      power: power::Power::new(cx),
      night: cx.session_state("night light", false),
      walls: walls::Walls::new(cx),
    };
    cx.provide(services);
    let night = services.night;
    cx.night_light(move || night.get().then_some(settings::NIGHT_LIGHT));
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
