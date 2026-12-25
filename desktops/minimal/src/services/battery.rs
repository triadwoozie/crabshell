//! Laptop battery state via `cx.system_info()` and `cx.upower()`.
//! UPower is only started when the machine is detected as a laptop.

use crabshell::prelude::*;

#[derive(Clone, Copy)]
pub struct Battery {
  pub available: Memo<bool>,
  pub percent: Memo<u32>,
  pub charging: Memo<bool>,
  pub low: Memo<bool>,
}

impl Battery {
  pub fn new(cx: &Cx) -> Battery {
    let info = cx.system_info();
    let is_laptop = cx.memo(move || info.with(|i| i.is_laptop));
    let device: Signal<Option<ReadSignal<Option<PowerDevice>>>> = cx.signal(None);
    let shell = cx.clone();
    cx.effect(move || {
      if is_laptop.get() && device.with_untracked(Option::is_none) {
        device.set(Some(shell.upower().display_device()));
      }
    });
    let available = cx.memo(move || {
      device
        .get()
        .is_some_and(|dev| dev.with(|d| d.as_ref().is_some_and(|d| d.present)))
    });
    let percent = cx.memo(move || {
      device.get().map_or(0, |dev| {
        dev.with(|d| {
          d.as_ref()
            .filter(|d| d.present)
            .map_or(0, |d| d.percent.round().clamp(0.0, 100.0) as u32)
        })
      })
    });
    let charging = cx.memo(move || {
      device.get().is_some_and(|dev| {
        dev.with(|d| {
          d.as_ref().is_some_and(|d| {
            d.present
              && matches!(
                d.state,
                BatteryState::Charging | BatteryState::FullyCharged | BatteryState::PendingCharge
              )
          })
        })
      })
    });
    let low = cx.memo(move || available.get() && !charging.get() && percent.get() <= 20);
    Battery {
      available,
      percent,
      charging,
      low,
    }
  }
}
