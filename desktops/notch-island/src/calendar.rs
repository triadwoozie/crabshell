//! The month, the weather, and the machine's load.

use std::time::Duration;

use crate::theme::*;
use crate::{State, View};
use crabshell::jiff::civil::Date;
use crabshell::prelude::*;

const CELL_W: f32 = 40.0;
const CELL_H: f32 = 30.0;
/// Stored when no weather location is configured.
pub const UNSET: &str = "UNSET";

/// Normalizes a user-provided location to a trimmed place name, or `"UNSET"`.
pub fn normalize_location(raw: &str) -> String {
  let trimmed = raw.trim();
  if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(UNSET) {
    UNSET.into()
  } else {
    trimmed.to_string()
  }
}

/// Returns the trimmed place to fetch weather for, or `None` when unset.
pub fn active_location(raw: &str) -> Option<String> {
  let trimmed = raw.trim();
  if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(UNSET) {
    None
  } else {
    Some(trimmed.to_string())
  }
}

/// Persisted weather location, defaulting to `"UNSET"`.
pub fn location(cx: &Cx) -> Signal<String> {
  cx.saved_state("weather_location", String::from(UNSET))
}

/// Registers `weather set|clear|get` IPC commands.
pub fn ipc(cx: &Cx, loc: Signal<String>) {
  cx.ipc("weather", "set", move |args| {
    let next = normalize_location(&args.join(" "));
    loc.set(next.clone());
    Ok(next)
  });
  cx.ipc("weather", "clear", move |_| {
    loc.set(UNSET.into());
    Ok(UNSET.into())
  });
  cx.ipc("weather", "get", move |_| Ok(loc.get_untracked()));
}

/// A Monday-first month: blanks before the 1st, then each day.
pub fn month_cells(first: Date) -> Vec<Option<i8>> {
  let blanks = first.weekday().to_monday_zero_offset() as usize;
  let mut cells = vec![None; blanks];
  cells.extend((1..=first.days_in_month()).map(Some));
  cells
}

pub fn view(cx: &Cx, s: State) -> Column {
  Column::new()
    .gap(18)
    .child(
      Row::new()
        .gap(22)
        .child(month(cx))
        .child(Row::new().style(Style::new().width(1.0).background(FILL2)))
        .child(weather(cx, s)),
    )
    .child(load(cx, s))
}

/// CPU, memory, temperature and the battery as four tiles, sampled every
/// 2 s only while the page shows.
fn load(cx: &Cx, s: State) -> Stack {
  let stats = cx.signal(SystemStats::default());
  let battery = cx.upower().display_device();
  let charge = move || {
    battery.with(|b| {
      b.as_ref()
        .filter(|b| b.present)
        .map(|b| b.percent as f32 / 100.0)
    })
  };
  let memory = move || {
    stats.with(|s| {
      (s.memory_total > 0).then(|| 1.0 - s.memory_available as f32 / s.memory_total as f32)
    })
  };
  let cpu = move || stats.with(|s| s.sampled.then_some(s.cpu));
  let temp = move || stats.with(|s| s.cpu_temp);
  let pct = |v: Option<f32>| v.map_or("–".into(), |v| format!("{:.0}%", v * 100.0));
  // Three or four tiles across the page.
  let w = move || {
    let n = if charge().is_some() { 4.0 } else { 3.0 };
    (crate::OPEN_W - 40.0 - 10.0 * (n - 1.0)) / n
  };
  let row = Row::new()
    .gap(10)
    .child(stat("cpu-fill", "CPU", move || pct(cpu()), cpu, w))
    .child(stat(
      "memory-fill",
      "Memory",
      move || pct(memory()),
      memory,
      w,
    ))
    .child(stat(
      "thermometer-simple-fill",
      "Temperature",
      move || temp().map_or("–".into(), |t| format!("{t:.0}°")),
      // Shown against 100 °C.
      move || temp().map(|t| (t / 100.0).clamp(0.0, 1.0)),
      w,
    ))
    .child(
      stat(
        "battery-high-fill",
        "Battery",
        move || pct(charge()),
        charge,
        w,
      )
      .visible(move || charge().is_some()),
    );
  Stack::new()
    .child_when(
      move || s.showing(View::Calendar),
      move |cx| {
        let live = cx.system_stats(Duration::from_secs(2));
        cx.effect(move || stats.set(live.get()));
        Row::new()
      },
    )
    .child(row)
}

/// A tile with a glyph, a label, a value and a thin bar for `level`.
fn stat(
  glyph: &'static str,
  label: &'static str,
  value: impl Fn() -> String + 'static,
  level: impl Fn() -> Option<f32> + 'static,
  w: impl Fn() -> f32 + Copy + 'static,
) -> Column {
  Column::new()
    .gap(6)
    .padding(10, 12)
    .style(move || TILE.width(w()))
    .child(
      Row::new()
        .gap(6)
        .align(Align::Center)
        .child(symbol(glyph, 12.0).style(Style::new().font(Font::new(SYMBOLS, 12.0)).color(TEXT2)))
        .child(Text::new(label).style(CAPTION)),
    )
    .child(Text::new(value).style(Style::new().font(digits(17.0, 600))))
    .child(
      Stack::new()
        .style(move || {
          Style::new()
            .width(w() - 24.0)
            .height(4.0)
            .radius(2.0)
            .background(FILL2)
            .clip(true)
        })
        .child(Row::new().style(move || {
          Style::new()
            .left(0.0)
            .top(0.0)
            .height(4.0)
            .width((w() - 24.0) * level().unwrap_or(0.0).clamp(0.0, 1.0))
            .background(TEXT)
            .transition(Transition::new(400))
        })),
    )
}

fn month(cx: &Cx) -> Column {
  let clock = cx.clock(Precision::Minute);
  let today = cx.memo(move || clock.get().date());
  let grid = cx.memo(move || month_cells(today.get().first_of_month()));
  let heads = ["M", "T", "W", "T", "F", "S", "S"].into_iter().fold(
    Grid::new()
      .columns(7)
      .style(Style::new().width(7.0 * CELL_W)),
    |g, d| {
      g.child(
        Row::new()
          .justify(Justify::Center)
          .style(Style::new().height(20.0))
          .child(Text::new(d).style(CAPTION.color(TEXT3).font(text(11.0, 600)))),
      )
    },
  );
  let days = Grid::new()
    .columns(7)
    .style(Style::new().width(7.0 * CELL_W))
    .children_keyed(
      move || grid.get().into_iter().enumerate().collect::<Vec<_>>(),
      |(i, _): &(usize, Option<i8>)| *i,
      move |_cx, cell| {
        let day = move || cell.with(|(_, d)| *d);
        let is_today = move || day() == Some(today.get().day());
        Row::new()
          .align(Align::Center)
          .justify(Justify::Center)
          .style(Style::new().height(CELL_H))
          .child(
            Row::new()
              .align(Align::Center)
              .justify(Justify::Center)
              .style(move || {
                let base = Style::new().width(28.0).height(28.0).radius(14.0);
                if is_today() {
                  base.background(RED)
                } else {
                  base
                }
              })
              .child(
                Text::new(move || day().map(|d| d.to_string()).unwrap_or_default()).style(
                  move || {
                    if is_today() {
                      Style::new().font(digits(13.0, 700)).color(TEXT)
                    } else {
                      Style::new().font(digits(13.0, 500)).color(TEXT)
                    }
                  },
                ),
              ),
          )
      },
    );
  Column::new()
    .gap(8)
    .child(
      Row::new()
        .gap(6)
        .style(Style::new().height(24.0))
        .align(Align::Center)
        .child(Text::new(move || today.get().strftime("%B").to_string()).style(TITLE))
        .child(Text::new(move || today.get().year().to_string()).style(TITLE.color(RED))),
    )
    .child(heads)
    .child(days)
}

/// A glyph for a forecast's sky.
pub fn sky_glyph(condition: Condition, night: bool) -> &'static str {
  match condition {
    Condition::Clear if night => "moon-stars-fill",
    Condition::Clear => "sun-fill",
    Condition::PartlyCloudy => "cloud-sun-fill",
    Condition::Fog => "cloud-fog-fill",
    Condition::Thunderstorm => "cloud-lightning-fill",
    Condition::Snow => "cloud-snow-fill",
    Condition::Drizzle | Condition::Rain => "cloud-rain-fill",
    _ => "cloud-fill",
  }
}

fn sky_name(condition: Condition) -> &'static str {
  match condition {
    Condition::Clear => "Clear",
    Condition::PartlyCloudy => "Partly cloudy",
    Condition::Overcast => "Overcast",
    Condition::Fog => "Fog",
    Condition::Drizzle => "Drizzle",
    Condition::Rain => "Rain",
    Condition::Snow => "Snow",
    Condition::Thunderstorm => "Thunderstorm",
    _ => "",
  }
}

/// Open-Meteo's forecast for `s.weather_location`, only fetched when set.
fn weather(cx: &Cx, s: State) -> Column {
  let draft = cx.signal(String::new());
  let place = cx.memo(move || active_location(&s.weather_location.get()));
  let has_place = move || place.with(Option::is_some);

  let start_edit = move || {
    draft.set(place.get_untracked().unwrap_or_default());
    s.weather_editing.set(true);
  };

  let editor = Row::new()
    .gap(6)
    .padding(0, 10)
    .align(Align::Center)
    .style(Style::new().height(32.0).radius(10.0).background(FILL))
    .visible(move || s.weather_editing.get())
    .child(
      symbol("map-pin-fill", 13.0).style(Style::new().font(Font::new(SYMBOLS, 13.0)).color(TEXT2)),
    )
    .child(
      TextInput::new(draft)
        .placeholder("City or place (Enter)")
        .focus(move || s.showing(View::Calendar) && s.weather_editing.get())
        .on_accept(move |_, text| {
          s.weather_location.set(normalize_location(text));
          s.weather_editing.set(false);
        })
        .style(Style::new().grow(1.0).font(text(12.0, 500)).color(TEXT)),
    )
    .child(
      Button::new(
        line_symbol("x-bold", 10.0).style(
          Style::new()
            .font(Font::new(SYMBOLS_LINE, 10.0))
            .color(TEXT2),
        ),
      )
      .accessible_name("Cancel editing weather location")
      .style(Style::new().width(20.0).height(20.0).radius(10.0))
      .hover_style(Style::new().background(FILL2).color(TEXT))
      .on_click(move |_| s.weather_editing.set(false)),
    );

  let unset_view = Column::new()
    .gap(10)
    .align(Align::Center)
    .justify(Justify::Center)
    .style(Style::new().grow(1.0))
    .visible(move || !has_place() && !s.weather_editing.get())
    .child(
      Text::glyph("cloud-fill").style(Style::new().font(Font::new(SYMBOLS, 28.0)).color(TEXT3)),
    )
    .child(Text::new("Weather · UNSET").style(SECONDARY))
    .child(
      Button::new(
        Row::new()
          .gap(6)
          .align(Align::Center)
          .child(symbol("map-pin-fill", 12.0))
          .child(Text::new("Set location").style(BODY.font(text(12.0, 600)))),
      )
      .accessible_name("Set weather location")
      .style(TILE.height(30.0).padding(0, 12).radius(10.0))
      .hover_style(TILE_HOVER)
      .pressed_style(TILE_PRESSED)
      .on_click(move |_| start_edit()),
    );

  Column::new()
    .gap(8)
    .style(Style::new().grow(1.0).shrink(1.0).min_width(0.0))
    .child(editor)
    .child(forecast(cx, s, place, start_edit).visible(has_place))
    .child(unset_view)
}

/// The forecast for `place`, under a line that names it and edits it.
fn forecast(
  cx: &Cx,
  s: State,
  place: Memo<Option<String>>,
  start_edit: impl Fn() + 'static,
) -> Column {
  let w = cx.weather(move || place.get().map(Location::Place), Units::Metric);
  let has = move || w.with(|w| w.current.is_some());
  let get = move |f: fn(&CurrentWeather, Option<&DailyWeather>) -> String| {
    move || {
      w.with(|w| {
        w.current
          .as_ref()
          .map(|c| f(c, w.daily.first()))
          .unwrap_or_default()
      })
    }
  };

  let place_bar = Row::new()
    .gap(4)
    .align(Align::Center)
    .visible(move || !s.weather_editing.get())
    .child(
      Button::new(
        Row::new()
          .gap(5)
          .align(Align::Center)
          .style(Style::new().grow(1.0).shrink(1.0).min_width(0.0))
          .child(
            // Open-Meteo's data is CC BY 4.0, so the line credits it.
            Text::new(move || {
              let label = w
                .with(|w| w.place.clone())
                .or_else(|| place.get())
                .unwrap_or_default();
              format!("{label} · Open-Meteo")
            })
            .ellipsis(true)
            .style(
              SECONDARY
                .font(text(13.0, 600))
                .grow(1.0)
                .shrink(1.0)
                .min_width(0.0),
            ),
          )
          .child(
            symbol("pencil-simple-fill", 11.0)
              .style(Style::new().font(Font::new(SYMBOLS, 11.0)).color(TEXT3)),
          ),
      )
      .accessible_name("Edit weather location")
      .style(
        Style::new()
          .grow(1.0)
          .shrink(1.0)
          .min_width(0.0)
          .padding(2, 4)
          .radius(6.0),
      )
      .hover_style(Style::new().background(FILL))
      .on_click(move |_| start_edit()),
    )
    .child(
      Button::new(
        line_symbol("x-bold", 10.0).style(
          Style::new()
            .font(Font::new(SYMBOLS_LINE, 10.0))
            .color(TEXT3),
        ),
      )
      .accessible_name("Clear weather location")
      .style(Style::new().width(20.0).height(20.0).radius(10.0))
      .hover_style(Style::new().background(FILL2).color(TEXT))
      .on_click(move |_| {
        s.weather_editing.set(false);
        s.weather_location.set(UNSET.into());
      }),
    );

  // The next five three-hour slots.
  let hours = Row::new().gap(4).children_keyed(
    move || {
      w.with(|w| {
        w.hourly
          .iter()
          .step_by(3)
          .take(5)
          .cloned()
          .collect::<Vec<_>>()
      })
    },
    |h: &HourlyWeather| h.time,
    |_cx, hour| {
      Column::new()
        .gap(6)
        .align(Align::Center)
        .style(Style::new().width(46.0))
        .child(
          Text::new(move || hour.with(|h| h.time.strftime("%H").to_string()))
            .style(CAPTION.font(digits(11.0, 500))),
        )
        .child(
          Text::glyph(move || hour.with(|h| sky_glyph(h.condition, !h.is_day).to_string()))
            .style(Style::new().font(Font::new(SYMBOLS, 16.0)).color(TEXT)),
        )
        .child(
          Text::new(move || hour.with(|h| format!("{:.0}°", h.temperature)))
            .style(BODY.font(digits(12.0, 600))),
        )
    },
  );

  let info = Column::new()
    .gap(4)
    .visible(has)
    .child(
      Row::new()
        .gap(12)
        .align(Align::Center)
        .child(
          Text::new(get(|c, _| format!("{:.0}°", c.temperature)))
            .style(Style::new().font(display(46.0, 300))),
        )
        .child(
          Text::glyph(move || {
            w.with(|w| {
              w.current
                .as_ref()
                .map_or("cloud-fill", |c| sky_glyph(c.condition, !c.is_day))
                .to_string()
            })
          })
          .style(Style::new().font(Font::new(SYMBOLS, 34.0)).color(TEXT)),
        ),
    )
    .child(
      Text::new(get(|c, _| sky_name(c.condition).to_string()))
        .ellipsis(true)
        .style(BODY.font(text(14.0, 500))),
    )
    .child(
      Text::new(get(|c, today| match today {
        Some(d) => format!(
          "H:{:.0}°  L:{:.0}°  Feels {:.0}°",
          d.temperature_max, d.temperature_min, c.apparent_temperature
        ),
        None => format!("Feels {:.0}°", c.apparent_temperature),
      }))
      .style(SECONDARY.font(digits(12.0, 500))),
    )
    .child(Row::new().style(Style::new().height(10.0)))
    .child(hours);

  let waiting = Column::new()
    .gap(8)
    .align(Align::Center)
    .justify(Justify::Center)
    .style(Style::new().grow(1.0))
    .visible(move || !has())
    .child(
      Text::glyph("cloud-fill").style(Style::new().font(Font::new(SYMBOLS, 28.0)).color(TEXT3)),
    )
    .child(
      Text::new(move || {
        if w.with(|w| w.error.is_some()) {
          "Weather unavailable"
        } else {
          "Checking the weather…"
        }
        .to_string()
      })
      .style(SECONDARY),
    );

  Column::new()
    .gap(4)
    .style(Style::new().grow(1.0))
    .child(place_bar)
    .child(info)
    .child(waiting)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn months_start_on_monday() {
    // December 2026 starts on a Tuesday.
    let cells = month_cells(Date::new(2026, 12, 1).unwrap());
    assert_eq!(cells[0], None);
    assert_eq!(cells[1], Some(1));
    assert_eq!(cells.last(), Some(&Some(31)));
    // February 2027 starts on a Monday and has 28 days.
    let cells = month_cells(Date::new(2027, 2, 1).unwrap());
    assert_eq!(cells[0], Some(1));
    assert_eq!(cells.len(), 28);
  }

  #[test]
  fn night_sky_shows_the_moon() {
    assert_eq!(sky_glyph(Condition::Clear, true), "moon-stars-fill");
    assert_eq!(sky_glyph(Condition::Snow, false), "cloud-snow-fill");
  }

  #[test]
  fn weather_location_treats_blank_and_unset_as_none() {
    assert_eq!(active_location(""), None);
    assert_eq!(active_location("   "), None);
    assert_eq!(active_location("UNSET"), None);
    assert_eq!(active_location(" unset "), None);
    assert_eq!(active_location("  Tokyo  "), Some("Tokyo".into()));
    assert_eq!(normalize_location(""), "UNSET");
    assert_eq!(normalize_location("unset"), "UNSET");
    assert_eq!(normalize_location("  Berlin "), "Berlin");
  }
}
