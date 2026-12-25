//! The weather setting, and how `cx.weather`'s conditions read and look.

use crabshell::prelude::*;

pub const UNSET: &str = "UNSET";

/// Returns the trimmed place name to query, or `None` while unset.
pub fn active_place(raw: &str) -> Option<String> {
  let trimmed = raw.trim();
  if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(UNSET) {
    None
  } else {
    Some(trimmed.to_owned())
  }
}

/// Normalizes user input before saving it into `weather_location`.
pub fn normalize_setting(raw: &str) -> String {
  active_place(raw).unwrap_or_else(|| String::from(UNSET))
}

pub fn describe(c: Condition) -> &'static str {
  match c {
    Condition::Clear => "Clear",
    Condition::PartlyCloudy => "Partly cloudy",
    Condition::Overcast => "Cloudy",
    Condition::Fog => "Fog",
    Condition::Drizzle => "Drizzle",
    Condition::Rain => "Rain",
    Condition::Snow => "Snow",
    Condition::Thunderstorm => "Thunderstorm",
    _ => "Unknown",
  }
}

pub fn glyph_for(c: Condition, day: bool) -> u32 {
  match c {
    Condition::Clear if day => 0xF0599,
    Condition::Clear => 0xF0594,
    Condition::PartlyCloudy if day => 0xF0595,
    Condition::PartlyCloudy => 0xF0F31,
    Condition::Fog => 0xF0591,
    Condition::Drizzle | Condition::Rain => 0xF0597,
    Condition::Snow => 0xF0598,
    Condition::Thunderstorm => 0xF067E,
    _ => 0xF0590,
  }
}
