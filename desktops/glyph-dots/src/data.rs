//! Readings shared by the left panel and quick settings. Anything that polls
//! lives in a context that exists only while the left panel shows it.

use crabshell::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

/// Builds `build` in a context of its own while `on` holds and frees it,
/// with its timers and programs, when `on` turns false.
pub fn while_on(cx: &Cx, on: impl Fn() -> bool + 'static, build: impl Fn(&Cx) + 'static) {
  let slot: Rc<RefCell<Option<Cx>>> = Rc::default();
  let parent = cx.clone();
  cx.effect(move || {
    let want = on();
    let mut held = slot.borrow_mut();
    if want && held.is_none() {
      let child = parent.child();
      untrack(|| build(&child));
      *held = Some(child);
    } else if !want && let Some(old) = held.take() {
      old.owner().dispose();
    }
  });
}

// ------------------------------------------------------------------ weather

/// Sentinel saved when no weather city is configured.
pub const WEATHER_UNSET: &str = "UNSET";

/// Returns the trimmed weather place, or `None` when empty or `"UNSET"`.
pub fn weather_place(raw: &str) -> Option<String> {
  let trimmed = raw.trim();
  if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(WEATHER_UNSET) {
    None
  } else {
    Some(trimmed.to_owned())
  }
}

/// Normalizes user input into either a trimmed place or `"UNSET"`.
pub fn normalize_weather_location(raw: &str) -> String {
  weather_place(raw).unwrap_or_else(|| WEATHER_UNSET.to_owned())
}

/// Copies Open-Meteo's forecast for the saved place into `out`. While unset,
/// nothing is fetched and `out` is empty.
pub fn weather(cx: &Cx, location: Signal<String>, out: Signal<Weather>) {
  let place = move || location.with(|s| weather_place(s)).map(Location::Place);
  let weather = cx.weather(place, Units::MetricMs);
  cx.effect(move || out.set(weather.get()));
}

/// The freedesktop symbolic icon for a forecast's sky.
pub fn sky_icon(condition: Condition, is_day: bool) -> IconSource {
  IconSource::Name(format!("{}-symbolic", condition.icon_name(is_day)))
}

/// One word for the sky, short enough for the gauge.
pub fn sky_word(condition: Condition) -> &'static str {
  match condition {
    Condition::Clear => "CLEAR",
    Condition::PartlyCloudy => "CLOUDY",
    Condition::Overcast => "OVERCAST",
    Condition::Fog => "FOG",
    Condition::Drizzle => "DRIZZLE",
    Condition::Rain => "RAIN",
    Condition::Snow => "SNOW",
    Condition::Thunderstorm => "STORM",
    _ => "--",
  }
}

// -------------------------------------------------------------------- media levels

/// Copies the default output's spectrum into `out` while this context lives.
/// It wakes the shell 40 times a second only while that output plays.
pub fn spectrum(cx: &Cx, out: Signal<Vec<f32>>, bands: usize) {
  let sink = cx.audio().default_sink();
  let levels = cx.audio().spectrum(
    move || sink.with(|s| s.as_ref().map(|s| PeakTarget::Sink(s.name.clone()))),
    bands,
  );
  cx.effect(move || out.set(levels.get()));
}

// -------------------------------------------------------------------- stats

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stats {
  pub cpu: f32,
  /// One sample every 1.5 s, the last minute.
  pub cpu_history: Vec<f32>,
  pub mem_used: u64,
  pub mem_total: u64,
  pub disk: Option<f32>,
  pub gpu_temp: Option<f32>,
  pub gpu_load: Option<f32>,
  pub rx: f64,
  pub tx: f64,
  pub net_history: Vec<f32>,
  pub interface: String,
}

/// Samples kept for the minute graphs.
pub const HISTORY: usize = 40;

fn push(history: &mut Vec<f32>, v: f32) {
  history.push(v);
  let extra = history.len().saturating_sub(HISTORY);
  history.drain(..extra);
}

/// Fills `out` every 1.5 s while this context lives: CPU, memory, network
/// and root disk use, and the first GPU every 5 s.
pub fn sample(cx: &Cx, out: Signal<Stats>) {
  let stats = cx.system_stats(Duration::from_millis(1500));
  let primary = cx.network().primary_interface();
  cx.effect(move || {
    stats.with(|s| {
      out.update(|o| {
        o.cpu = s.cpu;
        push(&mut o.cpu_history, s.cpu);
        o.mem_total = s.memory_total;
        o.mem_used = s.memory_total.saturating_sub(s.memory_available);
        if let Some(d) = s.disks.iter().find(|d| d.mount_point == "/" && d.total > 0) {
          o.disk = Some(1.0 - (d.available as f64 / d.total as f64) as f32);
        }
        let name = primary.get_untracked();
        if let Some(n) = s
          .network
          .iter()
          .find(|n| Some(&n.interface) == name.as_ref())
        {
          o.interface = n.interface.clone();
          o.rx = n.rx_bytes_per_second.unwrap_or(0.0);
          o.tx = n.tx_bytes_per_second.unwrap_or(0.0);
          // A log scale, so a page load and a download both show.
          let level = ((o.rx + o.tx + 1.0).log10() / 8.0) as f32;
          push(&mut o.net_history, level);
        }
      })
    })
  });
  let gpus = cx.gpu_stats(Duration::from_secs(5));
  cx.effect(move || {
    let (temp, load) = gpus.with(|g| g.first().map_or((None, None), |g| (g.temperature, g.load)));
    out.update(|o| {
      o.gpu_temp = temp;
      o.gpu_load = load;
    });
  });
}

/// "15,1G" in the Nothing style, with a decimal comma.
pub fn gib(bytes: u64) -> String {
  format!("{:.1}G", bytes as f64 / (1u64 << 30) as f64).replace('.', ",")
}

/// Bytes per second as a number and unit: (1, "KB/S").
pub fn rate(bps: f64) -> (String, &'static str) {
  let kb = bps / 1000.0;
  if kb < 1000.0 {
    (format!("{:.0}", kb.max(0.0)), "KB/S")
  } else {
    (format!("{:.1}", kb / 1000.0), "MB/S")
  }
}

// -------------------------------------------------------------------- media

/// The playing player, or the first one.
pub fn player(cx: &Cx) -> Memo<Option<Player>> {
  let players = cx.mpris().players();
  cx.memo(move || {
    players.with(|all| {
      all
        .iter()
        .find(|p| p.status == PlaybackStatus::Playing)
        .or(all.first())
        .cloned()
    })
  })
}

/// The album art: a local file as it is, a remote one downloaded by
/// `cx.cover_art`. `Image` reads JPEG as well as PNG, so nothing is converted.
pub fn art(cx: &Cx, player: Memo<Option<Player>>) -> Memo<Option<IconSource>> {
  let file = cx
    .cover_art(move || player.with(|p| p.as_ref().map(|p| p.art_url.clone()).unwrap_or_default()));
  cx.memo(move || file.get().map(IconSource::File))
}

pub fn fmt_time(d: Duration) -> String {
  let s = d.as_secs();
  format!("{:02}:{:02}", s / 60, s % 60)
}

/// The track position, ticking each second while the player plays, copied
/// into `out` while this context lives.
pub fn position(cx: &Cx, player: Memo<Option<Player>>, out: Signal<Duration>) {
  let at = cx
    .mpris()
    .position(move || player.with(|p| p.as_ref().map(|p| p.id.clone())));
  cx.effect(move || out.set(at.get()));
}

/// How far through the track: the fraction, the position and the length.
pub fn progress(
  cx: &Cx,
  player: Memo<Option<Player>>,
  at: Signal<Duration>,
) -> Memo<(f32, Duration, Duration)> {
  cx.memo(move || {
    let len = player.with(|p| p.as_ref().and_then(|p| p.length).unwrap_or_default());
    let at = at.get();
    let frac = if len.is_zero() {
      0.0
    } else {
      (at.as_secs_f32() / len.as_secs_f32()).clamp(0.0, 1.0)
    };
    (frac, at, len)
  })
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn units() {
    assert_eq!(gib(16_213_000_000), "15,1G");
    assert_eq!(rate(1_500.0), ("2".to_string(), "KB/S"));
    assert_eq!(rate(2_400_000.0), ("2.4".to_string(), "MB/S"));
    assert_eq!(fmt_time(Duration::from_secs(1364)), "22:44");
  }

  #[test]
  fn weather_location_normalization() {
    assert_eq!(weather_place(""), None);
    assert_eq!(weather_place("   "), None);
    assert_eq!(weather_place("UNSET"), None);
    assert_eq!(weather_place("unset"), None);
    assert_eq!(weather_place("  Tokyo  "), Some("Tokyo".into()));
    assert_eq!(normalize_weather_location(""), "UNSET");
    assert_eq!(normalize_weather_location(" unset "), "UNSET");
    assert_eq!(normalize_weather_location("  New York  "), "New York");
  }
}
