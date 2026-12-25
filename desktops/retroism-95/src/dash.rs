//! The tray popup's third column: the weather, what is playing, and how the machine is
//! doing. Each reads only while the popup is open.

use std::time::Duration;

use crabshell::prelude::*;

use crate::theme::{self, BIG, BOLD, Bevel};
use crate::{Ui, icons};

pub const WEATHER_UNSET: &str = "UNSET";
const COL_W: f32 = 260.0;

/// Trims a weather location; empty or `"UNSET"` (any case) means unset.
pub fn weather_place(raw: &str) -> Option<String> {
  let trimmed = raw.trim();
  if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(WEATHER_UNSET) {
    None
  } else {
    Some(trimmed.to_string())
  }
}

/// Normalizes a weather location for storage: trimmed place, or `"UNSET"`.
pub fn normalize_weather_location(raw: &str) -> String {
  weather_place(raw).unwrap_or_else(|| WEATHER_UNSET.to_string())
}

fn describe(c: Condition) -> &'static str {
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

fn weather_icon(c: Condition, day: bool) -> &'static str {
  match c {
    Condition::Clear if day => "sun",
    Condition::Clear => "moon",
    Condition::Drizzle | Condition::Rain => "rain",
    Condition::Snow => "snow",
    Condition::Thunderstorm => "storm",
    _ => "cloud",
  }
}

pub fn mmss(d: Duration) -> String {
  let s = d.as_secs();
  format!("{}:{:02}", s / 60, s % 60)
}

/// A block meter in the highlight color, `width` wide.
pub fn meter(ui: Ui, width: f32, value: impl Fn() -> f32 + 'static) -> Row {
  theme::bevel(
    move || ui.pal(),
    || Bevel::Sunken,
    move || ui.pal().field,
    (1, 1),
    Canvas::new(move |pen| {
      let size = pen.size();
      let (block, gap) = (5.0, 1.0);
      let count = ((size.width + gap) / (block + gap)).floor() as usize;
      let lit = (value().clamp(0.0, 1.0) * count as f32).round() as usize;
      let color = ui.pal().select;
      for i in 0..lit {
        let x = i as f32 * (block + gap);
        pen.fill(&Path::rect(Rect::new(x, 0.0, block, size.height)), color);
      }
    })
    .style(Style::new().width(width).height(10.0)),
  )
}

fn weather(cx: &Cx, ui: Ui) -> Column {
  let pal = move || ui.pal();
  let place = cx.memo(move || ui.weather_location.with(|s| weather_place(s)));
  let draft = cx.signal(
    ui.weather_location
      .with_untracked(|s| weather_place(s).unwrap_or_default()),
  );
  cx.effect(move || {
    let saved = place.get().unwrap_or_default();
    if draft.get_untracked() != saved {
      draft.set(saved);
    }
  });
  let save = move || {
    let next = normalize_weather_location(&draft.get_untracked());
    draft.set(weather_place(&next).unwrap_or_default());
    ui.weather_location.set(next);
  };
  let clear = move || {
    draft.set(String::new());
    ui.weather_location.set(WEATHER_UNSET.into());
  };
  let w = cx.weather(move || place.get().map(Location::Place), Units::Metric);
  let now = move || w.with(|w| w.current.clone());
  let forecast = Column::new()
    .gap(4)
    .visible(move || place.with(Option::is_some))
    .child(
      Row::new()
        .gap(10)
        .align(Align::Center)
        .child(icons::icon_dyn(
          move || now().map_or("cloud", |n| weather_icon(n.condition, n.is_day)),
          2,
        ))
        .child(
          Text::new(move || now().map_or("--".into(), |n| format!("{:.0}°C", n.temperature)))
            .style(Style::new().font(BIG)),
        )
        .child(Text::new(move || {
          now().map_or(String::new(), |n| describe(n.condition).into())
        })),
    )
    .child(Text::new(move || {
      now().map_or(
        w.with(|w| w.error.clone())
          .map_or("Fetching the forecast...".into(), |_| {
            "The forecast couldn't be fetched.".into()
          }),
        |n| {
          format!(
            "Feels like {:.0}°, wind {:.0} km/h",
            n.apparent_temperature, n.wind_speed
          )
        },
      )
    }))
    .child(
      Text::new(move || {
        w.with(|w| w.place.clone())
          .or_else(|| place.get())
          .unwrap_or_default()
      })
      .style(move || Style::new().color(pal().muted)),
    );
  let unset = Text::new("Location: UNSET. Enter a city below.")
    .style(move || Style::new().color(pal().muted))
    .visible(move || place.with(Option::is_none));
  let editor = Row::new()
    .gap(4)
    .align(Align::Center)
    .child(theme::field(
      pal,
      TextInput::new(draft)
        .placeholder(WEATHER_UNSET)
        .on_accept(move |_, _| save()),
      136.0,
    ))
    .child(theme::push(cx, pal, || false, (2, 6), Text::new("Set")).on_click(move |_| save()))
    .child(
      theme::push(cx, pal, || false, (2, 6), Text::new("Clear"))
        .enabled(move || place.with(Option::is_some) || !draft.with(String::is_empty))
        .on_click(move |_| clear()),
    );
  Column::new()
    .gap(6)
    .child(Column::new().child(forecast).child(unset))
    .child(editor)
}

/// One of the player's buttons, with a small glyph.
fn transport(
  cx: &Cx,
  ui: Ui,
  glyph: impl Fn() -> &'static str + 'static,
  name: &'static str,
) -> Button {
  theme::push(
    cx,
    move || ui.pal(),
    || false,
    (6, 0),
    icons::icon_dyn(glyph, 1),
  )
  .style(Style::new().width(36.0))
  .accessible_name(name)
}

fn media(cx: &Cx, ui: Ui) -> Column {
  let pal = move || ui.pal();
  let mpris = cx.mpris();
  let players = mpris.players();
  let player = cx.memo(move || {
    players.with(|all| {
      all
        .iter()
        .find(|p| p.status == PlaybackStatus::Playing)
        .or(all.first())
        .cloned()
    })
  });
  let id = move || player.with(|p| p.as_ref().map(|p| p.id.clone()));
  let position = mpris.position(id);
  let art = cx
    .cover_art(move || player.with(|p| p.as_ref().map(|p| p.art_url.clone()).unwrap_or_default()));
  let length = move || player.with(|p| p.as_ref().and_then(|p| p.length));
  let control = move |f: fn(&Mpris, &str)| {
    move |cx: &Cx| {
      if let Some(id) = untrack(id) {
        f(&cx.mpris(), &id);
      }
    }
  };
  let playing = move || {
    player.with(|p| {
      p.as_ref()
        .is_some_and(|p| p.status == PlaybackStatus::Playing)
    })
  };
  let well = theme::bevel(
    pal,
    || Bevel::Sunken,
    move || pal().dark,
    (0, 0),
    Stack::new()
      .style(Style::new().width(64.0).height(64.0))
      .child(
        Image::new(move || art.get().unwrap_or_default())
          .width(64)
          .height(64)
          .fit(Fit::Cover)
          .visible(move || art.with(Option::is_some)),
      )
      .child(
        Row::new()
          .justify(Justify::Center)
          .align(Align::Center)
          .style(Style::new().width(64.0).height(64.0))
          .child(icons::icon("note", 2))
          .visible(move || art.with(Option::is_none)),
      ),
  );
  let words = Column::new()
    .gap(2)
    .style(Style::new().width(COL_W - 80.0))
    .child(
      Text::new(move || player.with(|p| p.as_ref().map(|p| p.title.clone()).unwrap_or_default()))
        .ellipsis(true)
        .style(Style::new().font(BOLD)),
    )
    .child(
      Text::new(move || {
        player.with(|p| p.as_ref().map(|p| p.artists.join(", ")).unwrap_or_default())
      })
      .ellipsis(true),
    )
    .child(
      Text::new(move || {
        player.with(|p| p.as_ref().map(|p| p.identity.clone()).unwrap_or_default())
      })
      .ellipsis(true)
      .style(move || Style::new().color(pal().muted)),
    );
  let shown = Column::new()
    .gap(6)
    .visible(move || player.with(Option::is_some))
    .child(
      Row::new()
        .gap(10)
        .align(Align::Start)
        .child(well)
        .child(words),
    )
    .child(
      Row::new()
        .gap(6)
        .align(Align::Center)
        .child(meter(ui, 120.0, move || {
          length().map_or(0.0, |l| {
            position.get().as_secs_f32() / l.as_secs_f32().max(1.0)
          })
        }))
        .child(Text::new(move || match length() {
          Some(l) => format!("{} / {}", mmss(position.get()), mmss(l)),
          None => mmss(position.get()),
        })),
    )
    .child(
      Row::new()
        .gap(2)
        .child(transport(cx, ui, || "prev", "Previous").on_click(control(Mpris::previous)))
        .child(
          transport(
            cx,
            ui,
            move || if playing() { "pause" } else { "play" },
            "Play or pause",
          )
          .on_click(control(Mpris::play_pause)),
        )
        .child(transport(cx, ui, || "next", "Next").on_click(control(Mpris::next))),
    );
  Column::new().child(shown).child(
    Text::new("Nothing is playing.")
      .style(move || Style::new().color(pal().muted))
      .visible(move || player.with(Option::is_none)),
  )
}

fn stat_row(
  label: &'static str,
  ui: Ui,
  value: impl Fn() -> f32 + 'static,
  text: impl Fn() -> String + 'static,
) -> Row {
  Row::new()
    .gap(6)
    .align(Align::Center)
    .child(Text::new(label).style(Style::new().width(64.0)))
    .child(meter(ui, 113.0, value))
    .child(Text::new(text).style(Style::new().width(52.0).text_align(TextAlign::End)))
}

fn system(cx: &Cx, ui: Ui) -> Column {
  let stats = cx.system_stats(Duration::from_secs(2));
  let battery = cx.upower().display_device();
  let battery = cx.memo(move || {
    battery.with(|b| {
      b.clone()
        .filter(|b| b.present && b.kind == DeviceKind::Battery)
    })
  });
  let memory = move || {
    stats.with(|s| {
      if s.memory_total == 0 {
        0.0
      } else {
        1.0 - s.memory_available as f32 / s.memory_total as f32
      }
    })
  };
  let temp = move || stats.with(|s| s.cpu_temp);
  let charge = move || battery.with(|b| b.as_ref().map_or(0.0, |b| b.percent as f32 / 100.0));
  Column::new()
    .gap(6)
    .child(stat_row(
      "CPU",
      ui,
      move || stats.with(|s| s.cpu),
      move || format!("{:.0}%", stats.with(|s| s.cpu) * 100.0),
    ))
    .child(stat_row("Memory", ui, memory, move || {
      format!("{:.0}%", memory() * 100.0)
    }))
    .child(
      stat_row(
        "Temp.",
        ui,
        move || temp().map_or(0.0, |t| t / 100.0),
        move || temp().map_or(String::new(), |t| format!("{t:.0}°C")),
      )
      .visible(move || temp().is_some()),
    )
    .child(
      stat_row("Battery", ui, charge, move || {
        let charging = battery.with(|b| {
          b.as_ref()
            .is_some_and(|b| b.state == BatteryState::Charging)
        });
        format!(
          "{}{:.0}%",
          if charging { "+" } else { "" },
          charge() * 100.0
        )
      })
      .visible(move || battery.with(Option::is_some)),
    )
}

/// The weather, the player and the machine, one labelled frame each.
pub fn column(cx: &Cx, ui: Ui) -> Column {
  let pal = move || ui.pal();
  Column::new()
    .gap(6)
    .style(Style::new().width(COL_W + 28.0))
    .child(theme::group(pal, "Weather", weather(cx, ui)))
    .child(theme::group(pal, "Now Playing", media(cx, ui)))
    .child(theme::group(pal, "System", system(cx, ui)))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn times_read_as_minutes_and_seconds() {
    assert_eq!(mmss(Duration::from_secs(65)), "1:05");
    assert_eq!(mmss(Duration::from_secs(3600)), "60:00");
  }

  #[test]
  fn weather_location_treats_blank_and_unset_as_none() {
    for raw in ["", "   ", "UNSET", "unset", "  UnSet  "] {
      assert_eq!(weather_place(raw), None);
      assert_eq!(normalize_weather_location(raw), "UNSET");
    }
    assert_eq!(weather_place("  Tel Aviv  "), Some("Tel Aviv".into()));
    assert_eq!(normalize_weather_location("  Tel Aviv  "), "Tel Aviv");
  }
}
