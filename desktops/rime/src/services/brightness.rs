//! Screen backlight brightness from `/sys/class/backlight` via `cx.brightness()`.

use crabshell::prelude::*;

#[derive(Clone, Copy)]
pub struct Light {
  devices: ReadSignal<Vec<Backlight>>,
  pub available: Memo<bool>,
  pub percent: Memo<u32>,
}

/// First backlight's brightness in percent (0..=100), or `None` without one.
pub fn backlight_percent(devices: &[Backlight]) -> Option<u32> {
  let b = devices.first()?;
  let max = b.max_brightness.max(1) as u64;
  Some(((b.brightness as u64 * 100 + max / 2) / max).min(100) as u32)
}

/// Material Design brightness glyph for a 0..=100 percentage.
pub fn glyph_for(percent: u32) -> u32 {
  if percent < 34 {
    0xF00DE // md-brightness_5
  } else if percent < 67 {
    0xF00DF // md-brightness_6
  } else {
    0xF00E0 // md-brightness_7
  }
}

impl Light {
  pub fn new(cx: &Cx) -> Light {
    let devices = cx.brightness().devices();
    Light {
      devices,
      available: cx.memo(move || devices.with(|d| !d.is_empty())),
      percent: cx.memo(move || devices.with(|d| backlight_percent(d).unwrap_or(0))),
    }
  }

  pub fn glyph(self) -> u32 {
    glyph_for(self.percent.get())
  }

  /// Sets the first backlight to `v` (0..=100), keeping raw >= 1 so the screen
  /// never turns completely black from dragging the slider.
  pub fn set_percent(self, cx: &Cx, v: f32) {
    let Some((name, max)) = self
      .devices
      .with_untracked(|d| d.first().map(|b| (b.name.clone(), b.max_brightness)))
    else {
      return;
    };
    if max == 0 {
      return;
    }
    let pct = v.clamp(0.0, 100.0) as f64;
    let raw = ((pct / 100.0) * max as f64).round() as u32;
    cx.brightness().set(&name, raw.max(1).min(max));
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn backlight_percent_rounds_and_clamps() {
    assert_eq!(backlight_percent(&[]), None);
    let light = |brightness, max_brightness| Backlight {
      name: String::from("intel_backlight"),
      brightness,
      max_brightness,
    };
    assert_eq!(backlight_percent(&[light(0, 1000)]), Some(0));
    assert_eq!(backlight_percent(&[light(500, 1000)]), Some(50));
    assert_eq!(backlight_percent(&[light(1000, 1000)]), Some(100));
    assert_eq!(backlight_percent(&[light(1500, 1000)]), Some(100));
    assert_eq!(backlight_percent(&[light(1, 0)]), Some(100));
  }

  #[test]
  fn brightness_glyph_steps() {
    assert_eq!(glyph_for(0), 0xF00DE);
    assert_eq!(glyph_for(33), 0xF00DE);
    assert_eq!(glyph_for(34), 0xF00DF);
    assert_eq!(glyph_for(66), 0xF00DF);
    assert_eq!(glyph_for(67), 0xF00E0);
    assert_eq!(glyph_for(100), 0xF00E0);
  }
}
