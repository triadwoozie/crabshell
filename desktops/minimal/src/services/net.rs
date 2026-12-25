use crabshell::prelude::*;

#[derive(Clone, Copy)]
pub struct Net {
  pub wifi_enabled: ReadSignal<bool>,
  pub wired: Memo<bool>,
  pub network: Memo<Option<WifiNetwork>>,
  pub connected: Memo<bool>,
}

impl Net {
  pub fn new(cx: &Cx) -> Net {
    let network = cx.network();
    let (devices, wifi) = (network.devices(), network.wifi_networks());
    let wired = cx.memo(move || {
      devices.with(|d| {
        d.iter()
          .any(|d| d.kind == NetworkKind::Ethernet && d.state == NetworkState::Connected)
      })
    });
    let current = cx.memo(move || wifi.with(|w| w.iter().find(|w| w.connected).cloned()));
    Net {
      wifi_enabled: network.wifi_enabled(),
      wired,
      network: current,
      connected: cx.memo(move || wired.get() || current.with(Option::is_some)),
    }
  }

  pub fn ssid(self) -> String {
    self
      .network
      .with(|n| n.as_ref().map(|n| n.ssid.clone()).unwrap_or_default())
  }
  pub fn set_wifi(self, cx: &Cx, on: bool) {
    cx.network().set_wifi_enabled(on);
  }
}
