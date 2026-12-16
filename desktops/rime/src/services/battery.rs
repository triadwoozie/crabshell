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

/// Material Design battery glyph for a 0..=100 percentage and charging state.
pub fn glyph_for(percent: u32, charging: bool) -> u32 {
  if charging {
    return match percent {
      95..=u32::MAX => 0xF0085, // md-battery_charging_100
      85..=94 => 0xF008B,       // md-battery_charging_90
      75..=84 => 0xF008A,       // md-battery_charging_80
      55..=74 => 0xF0089,       // md-battery_charging_60
      35..=54 => 0xF0088,       // md-battery_charging_40
      25..=34 => 0xF0087,       // md-battery_charging_30
      15..=24 => 0xF0086,       // md-battery_charging_20
      _ => 0xF0084,             // md-battery_charging
    };
  }
  match percent {
    95..=u32::MAX => 0xF0079, // md-battery
    85..=94 => 0xF0082,       // md-battery_90
    75..=84 => 0xF0081,       // md-battery_80
    65..=74 => 0xF0080,       // md-battery_70
    55..=64 => 0xF007F,       // md-battery_60
    45..=54 => 0xF007E,       // md-battery_50
    35..=44 => 0xF007D,       // md-battery_40
    25..=34 => 0xF007C,       // md-battery_30
    15..=24 => 0xF007B,       // md-battery_20
    5..=14 => 0xF007A,        // md-battery_10
    _ => 0xF0083,             // md-battery_alert
  }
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

  pub fn glyph(self) -> u32 {
    glyph_for(self.percent.get(), self.charging.get())
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn battery_glyphs_cover_charging_and_discharging() {
    assert_eq!(glyph_for(100, false), 0xF0079);
    assert_eq!(glyph_for(50, false), 0xF007E);
    assert_eq!(glyph_for(4, false), 0xF0083);
    assert_eq!(glyph_for(100, true), 0xF0085);
    assert_eq!(glyph_for(10, true), 0xF0084);
  }
}
