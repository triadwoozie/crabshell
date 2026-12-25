//! The left panel: everything the home screen and the deck used to show.
//! The big dot-matrix clock and the greeting at the top, then the weather,
//! date and GPU gauges, the day and the next days, the player, and the
//! system. It slides in from the left edge and samples only while open.

use crate::data::{self, Stats};
use crate::dots::{self, COLON_COLS, COLS, Grid as Cells, RIPPLE_MS, ROWS};
use crate::theme::*;
use crate::{Panel, Shared, State};
use crabshell::prelude::*;
use std::cell::Cell;
use std::time::Duration;

pub const W: f32 = 416.0;
const INNER: f32 = W - 32.0;
pub const FRAME: Style = Style::new()
  .left(10.0)
  .top(crate::bar::HEIGHT + 8.0)
  .width(W)
  .padding(16, 16)
  .radius(27.0)
  .background(CARD)
  .border(1.0, RAISED);

const PITCH: f32 = 12.8;
const DOT: f32 = 11.0;
const GAUGE: f32 = 117.0;
const GAP: u32 = 10;
/// Spectrum bands over the player's buttons, one dot column each.
pub const BANDS: usize = 15;

fn text(t: impl IntoProp<String>, style: Style) -> Text {
  Text::new(t).style(style)
}

fn label(t: impl IntoProp<String>) -> Text {
  Text::new(t).style(LABEL.font(caps(8.5, 1.7)))
}

fn small(t: impl IntoProp<String>, color: Color) -> Text {
  Text::new(t).style(Style::new().font(caps(8.0, 1.3)).color(color))
}

fn card(width: f32, height: f32, radius: f32) -> Style {
  Style::new()
    .width(width)
    .height(height)
    .radius(radius)
    .background(RAISED)
}

// --------------------------------------------------------------- the clock

/// Clears the colon's columns, which the colon canvas draws on its own.
fn without_colon(mut g: Cells) -> Cells {
  for row in g.iter_mut() {
    for c in &mut row[COLON_COLS] {
      *c = false;
    }
  }
  g
}

/// A dot-matrix clock. Opening the panel ripples the time in from blank, and
/// each minute after that a wave runs through the matrix, dot by dot. While
/// shown the colon blinks once a second; closed, nothing moves.
fn big_clock(cx: &Cx, s: State, shown: Memo<bool>) -> Stack {
  let now = cx.clock(Precision::Minute);
  let digits = cx.memo(move || now.get().strftime("%H%M").to_string());
  let grids = cx.signal((dots::grid("    "), dots::grid("    ")));
  let ripple = cx.animation_controller(Transition::new(RIPPLE_MS as u32).easing(Easing::Linear));
  let (asked, was_open) = (Cell::new(0), Cell::new(false));
  cx.effect(move || {
    let new = dots::grid(&digits.get());
    let ask = s.ripple.get();
    let open = shown.get();
    let replay = ask != asked.replace(ask);
    let opened = open && !was_open.replace(open);
    let old = if opened {
      dots::grid("    ")
    } else {
      grids.get_untracked().1
    };
    grids.set((old, new));
    // Closed, the time changes in one step; `clock ripple` always plays.
    if open || replay {
      ripple.seek(0.0);
      ripple.play();
    } else {
      ripple.seek(1.0);
    }
  });
  let t = move || ripple.progress().get() * RIPPLE_MS;
  let face = dots::matrix(
    move || {
      let (a, b) = grids.get();
      (without_colon(a), without_colon(b))
    },
    t,
    0..COLS,
    PITCH,
    DOT,
  );
  let colon = dots::matrix(move || grids.get(), t, COLON_COLS, PITCH, DOT);

  let dim = cx.signal(false);
  cx.interval(Duration::from_secs(1), move || dim.update(|d| *d = !*d))
    .when(move || shown.get());
  cx.effect(move || {
    if !shown.get() {
      dim.set(false);
    }
  });
  Stack::new().child(face).child(
    Stack::new()
      .style(move || {
        Style::new()
          .left(COLON_COLS.start as f32 * PITCH)
          .top(0.0)
          // A hard blink, one frame a second; a fade would repaint at
          // the display's refresh rate.
          .opacity(if dim.get() { 0.38 } else { 1.0 })
      })
      .child(colon),
  )
}

fn greeting(hour: i8) -> &'static str {
  match hour {
    5..=11 => "Good morning,",
    12..=17 => "Good afternoon,",
    18..=21 => "Good evening,",
    _ => "Good night,",
  }
}

fn user() -> String {
  let name = std::env::var("USER").unwrap_or_default().to_lowercase();
  if name.is_empty() {
    "nothing.".into()
  } else {
    format!("{name}.")
  }
}

/// "SATURDAY · 24 OCTOBER · WEEK 43"
fn date_line(now: &crabshell::jiff::Zoned) -> String {
  let week = now.date().iso_week_date().week();
  format!("{} · WEEK {week}", now.strftime("%A · %-d %B")).to_uppercase()
}

fn top(cx: &Cx, s: State, shown: Memo<bool>) -> Column {
  let now = cx.clock(Precision::Minute);
  Column::new()
    .child(big_clock(cx, s, shown).style(Style::new().height(ROWS as f32 * PITCH)))
    .child(text(
      move || date_line(&now.get()),
      Style::new()
        .font(caps(9.0, 1.9))
        .color(MUTED)
        .padding_top(14)
        .padding_left(2),
    ))
    .child(
      Row::new()
        .gap(8)
        .style(Style::new().padding_top(5))
        .child(text(
          move || greeting(now.get().hour()).to_owned(),
          Style::new().font(light(24.0)).color(INK),
        ))
        .child(text(user(), Style::new().font(light(24.0)).color(MUTED))),
    )
}

// -------------------------------------------------------------- the gauges

/// A value that sweeps up from zero whenever `again` turns true.
pub fn sweep(cx: &Cx, again: Memo<bool>, target: impl Fn() -> f32 + 'static) -> Memo<f32> {
  let k = cx.animation(move || if again.get() { 1.0 } else { 0.0 }, SWEEP);
  // Closing snaps back to zero, so the next open sweeps again.
  cx.effect(move || {
    if !again.get() {
      k.jump();
    }
  });
  let factor = k.value();
  cx.memo(move || target() * factor.get())
}

fn centered(child: impl Widget, size: f32) -> Column {
  Column::new()
    .align(Align::Center)
    .justify(Justify::Center)
    .style(Style::new().width(size).height(size))
    .child(child)
}

fn start_weather_edit(sh: Shared, editing: Signal<bool>, draft: Signal<String>) {
  let current = sh
    .weather_location
    .with_untracked(|s| data::weather_place(s))
    .unwrap_or_default();
  draft.set(current);
  editing.set(true);
}

fn weather_gauge(sh: Shared, editing: Signal<bool>, draft: Signal<String>) -> Button {
  let w = sh.weather;
  let loc = sh.weather_location;
  let is_set = move || loc.with(|s| data::weather_place(s).is_some());
  let now = move |f: fn(&CurrentWeather, &Option<DailyWeather>) -> String| {
    move || {
      w.with(|w| {
        w.current.as_ref().map_or_else(
          || {
            if is_set() {
              "OFFLINE".to_owned()
            } else {
              "UNSET".to_owned()
            }
          },
          |c| f(c, &w.daily.first().cloned()),
        )
      })
    }
  };
  let icon = move || {
    Some(w.with(|w| {
      w.current
        .as_ref()
        .map_or(named("weather-overcast-symbolic"), |c| {
          data::sky_icon(c.condition, c.is_day)
        })
    }))
  };
  Button::new(centered(
    Column::new()
      .align(Align::Center)
      .child(dots::picture(icon, 35, false, Some(INK)).style(Style::new().width(35.0).height(35.0)))
      .child(text(
        move || {
          w.with(|w| {
            w.current
              .as_ref()
              .map_or("--°".to_owned(), |c| format!("{:.0}°", c.temperature))
          })
        },
        Style::new().font(doto(30.0)).color(INK),
      ))
      .child(text(
        now(|c, today| match today {
          Some(d) => format!(
            "{} · {:.0}°/{:.0}°",
            data::sky_word(c.condition),
            d.temperature_min,
            d.temperature_max
          ),
          None => data::sky_word(c.condition).to_owned(),
        }),
        Style::new().font(caps(7.5, 1.3)).color(MUTED),
      )),
    GAUGE,
  ))
  .accessible_name("Weather location")
  .style(card(GAUGE, GAUGE, GAUGE / 2.0).transition(FADE))
  .hover_style(Style::new().background(LINE))
  .pressed_style(Style::new().scale(0.97))
  .on_click(move |_| start_weather_edit(sh, editing, draft))
}

fn date_gauge(cx: &Cx, s: State) -> Button {
  let day = cx.clock(Precision::Day);
  let week = Row::new().gap(5).children_keyed(
    move || {
      let today = day.get().weekday().to_monday_zero_offset() as usize;
      ["M", "T", "W", "T", "F", "S", "S"]
        .iter()
        .enumerate()
        .map(|(i, l)| (i, *l, i == today))
        .collect::<Vec<_>>()
    },
    |d| (d.0, d.2),
    |_cx, d| {
      let (_, letter, today) = d.get_untracked();
      Text::new(letter).style(
        Style::new()
          .font(caps(8.0, 0.0))
          .color(if today { INK } else { MUTED })
          .underline(today),
      )
    },
  );
  Button::new(
    Stack::new()
      .style(Style::new().width(GAUGE).height(GAUGE))
      .child(
        Column::new()
          .style(Style::new().padding(13, 13))
          .child(label(move || {
            day.get().strftime("%B").to_string().to_uppercase()
          }))
          .child(text(
            move || day.get().strftime("%d").to_string(),
            Style::new().font(doto(54.0)).color(INK),
          ))
          .child(week.style(Style::new().padding_left(3))),
      ),
  )
  .accessible_name("Calendar")
  .style(card(GAUGE, GAUGE, 24.0).transition(FADE))
  .hover_style(Style::new().background(LINE))
  .pressed_style(Style::new().scale(0.97))
  .on_click(move |_| s.toggle(Panel::Calendar))
}

fn gpu_gauge(cx: &Cx, sh: Shared, shown: Memo<bool>) -> Stack {
  let load = sweep(cx, shown, move || {
    sh.stats.with(|s| s.gpu_load.unwrap_or(0.0))
  });
  Stack::new()
    .style(card(GAUGE, GAUGE, GAUGE / 2.0))
    .child(dots::ring_scaled(GAUGE, 40, 7.2, 0.8, move || load.get()))
    .child(centered(
      Column::new()
        .align(Align::Center)
        .child(text(
          move || {
            sh.stats.with(|s| {
              s.gpu_load
                .map_or("--".into(), |l| format!("{:.0}", l * 100.0))
            })
          },
          Style::new().font(doto(37.0)).color(INK),
        ))
        .child(text(
          move || {
            sh.stats.with(|s| {
              s.gpu_temp
                .map_or("GPU".into(), |t| format!("GPU · {t:.0}°"))
            })
          },
          Style::new().font(caps(8.0, 1.6)).color(MUTED),
        )),
      GAUGE,
    ))
}

// ----------------------------------------------------- the day, the next days

fn minutes(hm: &str) -> Option<f32> {
  let (h, m) = hm.split_once(':')?;
  Some(h.parse::<f32>().ok()? * 60.0 + m.parse::<f32>().ok()?)
}

/// How far through the daylight we are, or through the day without a forecast.
pub fn daylight(now_min: f32, sunrise: &str, sunset: &str) -> f32 {
  match (minutes(sunrise), minutes(sunset)) {
    (Some(a), Some(b)) if b > a => ((now_min - a) / (b - a)).clamp(0.0, 1.0),
    _ => now_min / 1440.0,
  }
}

fn day_strip(cx: &Cx, sh: Shared, editing: Signal<bool>, draft: Signal<String>) -> Column {
  let now = cx.clock(Precision::Minute);
  let w = sh.weather;
  let loc = sh.weather_location;
  let place = move || loc.with(|s| data::weather_place(s));
  let hm = |t: Option<crabshell::jiff::civil::DateTime>| {
    t.map_or(String::new(), |t| t.strftime("%H:%M").to_string())
  };
  let sun = move |rise: bool| {
    move || {
      w.with(|w| {
        w.daily
          .first()
          .map(|d| hm(if rise { d.sunrise } else { d.sunset }))
          .filter(|t| !t.is_empty())
          .unwrap_or_else(|| "--:--".into())
      })
    }
  };
  let progress = move || {
    let n = now.get();
    let at = n.hour() as f32 * 60.0 + n.minute() as f32;
    w.with(|w| match w.daily.first() {
      Some(d) => daylight(at, &hm(d.sunrise), &hm(d.sunset)),
      None => daylight(at, "", ""),
    })
  };
  // Today and the next three days, as the reference shows four.
  let days = Row::new().gap(3).children_keyed(
    move || w.with(|w| w.daily.iter().take(4).cloned().collect::<Vec<_>>()),
    |d: &DailyWeather| d.date,
    |_cx, d| {
      Column::new()
        .align(Align::Center)
        .gap(3)
        .child(small(
          move || d.with(|d| d.date.strftime("%a").to_string().to_uppercase()),
          MUTED,
        ))
        // Plain: a halftone at this size breaks the glyph into noise.
        .child(
          Icon::new(move || d.with(|d| data::sky_icon(d.condition, true)))
            .size(16)
            .tint(INK),
        )
        .child(small(
          move || d.with(|d| format!("{:.0}° {:.0}°", d.temperature_max, d.temperature_min)),
          INK,
        ))
    },
  );
  let commit = move |text: &str| {
    loc.set(data::normalize_weather_location(text));
    editing.set(false);
  };
  let clear = move || {
    loc.set(data::WEATHER_UNSET.to_owned());
    draft.set(String::new());
    editing.set(false);
  };
  let bar_w = INNER - 28.0;
  let location_view = Row::new()
    .align(Align::Center)
    .gap(6)
    .visible(move || !editing.get())
    .style(Style::new().width(bar_w))
    .child(
      Button::new(
        Row::new()
          .align(Align::Center)
          .gap(5)
          .child(icon("mark-location-symbolic", 10, MUTED))
          .child(
            Text::new(move || match place() {
              Some(city) => city.to_uppercase(),
              None => "WEATHER · UNSET".into(),
            })
            .elide(Elide::End)
            .style(move || {
              Style::new()
                .font(caps(8.0, 1.4))
                .color(if place().is_some() { INK } else { MUTED })
                .max_width(bar_w - 88.0)
            }),
          ),
      )
      .accessible_name("Edit weather location")
      .style(
        Style::new()
          .height(21.0)
          .padding(0, 8)
          .radius(10.5)
          .background(CARD)
          .transition(FADE),
      )
      .hover_style(Style::new().background(LINE))
      .on_click(move |_| start_weather_edit(sh, editing, draft)),
    )
    .child(Spacer::new())
    .child(
      Button::new(
        Text::new(move || {
          if place().is_some() {
            "EDIT"
          } else {
            "SET CITY"
          }
          .to_owned()
        })
        .style(Style::new().font(caps(8.0, 1.3)).color(INK)),
      )
      .style(
        Style::new()
          .height(21.0)
          .padding(0, 8)
          .radius(10.5)
          .background(CARD)
          .transition(FADE),
      )
      .hover_style(Style::new().background(LINE))
      .on_click(move |_| start_weather_edit(sh, editing, draft)),
    )
    .child(
      Button::new(Text::new("CLEAR").style(Style::new().font(caps(8.0, 1.3)).color(MUTED)))
        .visible(move || place().is_some())
        .style(
          Style::new()
            .height(21.0)
            .padding(0, 8)
            .radius(10.5)
            .background(CARD)
            .transition(FADE),
        )
        .hover_style(Style::new().background(LINE))
        .on_click(move |_| clear()),
    );
  let location_edit = Row::new()
    .align(Align::Center)
    .gap(6)
    .visible(move || editing.get())
    .style(Style::new().width(bar_w))
    .child(
      TextInput::new(draft)
        .placeholder("City name (Enter to save)")
        .focus(move || editing.get())
        .selection_color(RED.with_alpha(0.4))
        .on_accept(move |_, text| commit(text))
        .style(
          Style::new()
            .grow(1.0)
            .basis(0.0)
            .min_width(0.0)
            .height(24.0)
            .radius(12.0)
            .padding(0, 10)
            .background(BLACK)
            .border(1.0, LINE)
            .font(sans(10.5))
            .color(INK),
        ),
    )
    .child(
      Button::new(Text::new("SAVE").style(Style::new().font(caps(8.0, 1.3)).color(BLACK)))
        .style(
          Style::new()
            .height(24.0)
            .padding(0, 10)
            .radius(12.0)
            .background(INK)
            .transition(FADE),
        )
        .hover_style(Style::new().background(MUTED))
        .on_click(move |_| commit(&draft.get_untracked())),
    )
    .child(
      Button::new(Text::new("CLEAR").style(Style::new().font(caps(8.0, 1.3)).color(MUTED)))
        .style(
          Style::new()
            .height(24.0)
            .padding(0, 8)
            .radius(12.0)
            .background(CARD)
            .transition(FADE),
        )
        .hover_style(Style::new().background(LINE))
        .on_click(move |_| clear()),
    );

  const LEFT: f32 = 157.0;
  let body = Row::new()
    .align(Align::Center)
    .gap(10)
    .style(Style::new().width(bar_w))
    .child(
      Column::new()
        .gap(5)
        .style(Style::new().width(LEFT))
        .child(label(move || {
          w.with(|w| match &w.current {
            Some(c) => format!(
              "FEELS {:.0}° · {:.0} M/S",
              c.apparent_temperature, c.wind_speed
            ),
            None => "DAYLIGHT".into(),
          })
        }))
        .child(dots::line(progress, 6.4, INK, LINE).style(Style::new().height(10.0).width(LEFT)))
        .child(
          Row::new()
            .align(Align::Center)
            .gap(5)
            .style(Style::new().width(LEFT))
            .child(icon("daytime-sunrise-symbolic", 13, MUTED))
            .child(small(sun(true), MUTED))
            .child(Spacer::new())
            .child(icon("daytime-sunset-symbolic", 13, MUTED))
            .child(small(sun(false), MUTED)),
        )
        // Open-Meteo's data is CC BY 4.0.
        .child(small(
          move || {
            if place().is_some() {
              "WEATHER BY OPEN-METEO.COM"
            } else {
              "SET A CITY FOR FORECAST"
            }
            .to_owned()
          },
          FAINT,
        )),
    )
    .child(Spacer::new())
    .child(days);

  Column::new()
    .gap(8)
    .style(
      Style::new()
        .width(INNER)
        .radius(21.0)
        .background(RAISED)
        .padding(11, 14),
    )
    .child(location_view)
    .child(location_edit)
    .child(body)
}

// ------------------------------------------------------------------- media

/// Play/pause, a red disc, the one live thing on screen.
pub fn play_button(player: Memo<Option<Player>>, size: f32) -> Button {
  let playing = move || {
    player.with(|p| {
      p.as_ref()
        .is_some_and(|p| p.status == PlaybackStatus::Playing)
    })
  };
  Button::new(
    Icon::new(move || {
      named(if playing() {
        "media-playback-pause-symbolic"
      } else {
        "media-playback-start-symbolic"
      })
    })
    .size((size * 0.36) as u32)
    .tint(Color::hex("#ffffff")),
  )
  .accessible_name("Play or pause")
  .style(
    Style::new()
      .width(size)
      .height(size)
      .radius(size / 2.0)
      .background(RED)
      .transition(FADE),
  )
  .hover_style(Style::new().background(RED.lighter(0.06)))
  .pressed_style(Style::new().scale(0.94))
  .on_click(move |cx| {
    if let Some(id) = player.with_untracked(|p| p.as_ref().map(|p| p.id.clone())) {
      cx.mpris().play_pause(&id);
    }
  })
}

fn skip_sized(player: Memo<Option<Player>>, next: bool, size: f32, glyph_size: u32) -> Button {
  let glyph = if next {
    "media-skip-forward-symbolic"
  } else {
    "media-skip-backward-symbolic"
  };
  Button::new(icon(glyph, glyph_size, MUTED))
    .accessible_name(if next { "Next" } else { "Previous" })
    .style(Style::new().width(size).height(size).radius(size / 2.0))
    .hover_style(Style::new().background(LINE))
    .on_click(move |cx| {
      if let Some(id) = player.with_untracked(|p| p.as_ref().map(|p| p.id.clone())) {
        if next {
          cx.mpris().next(&id)
        } else {
          cx.mpris().previous(&id)
        }
      }
    })
}

pub fn skip(player: Memo<Option<Player>>, next: bool) -> Button {
  skip_sized(player, next, 30.0, 14)
}

/// The album art as a disc; a dim ring of dots when nothing plays.
pub fn art_disc(art: Memo<Option<IconSource>>, size: f32) -> Stack {
  Stack::new()
    .style(Style::new().width(size).height(size))
    .child(
      dots::picture(move || art.get(), size as u32, true, None)
        .visible(move || art.with(Option::is_some)),
    )
    .child(
      dots::ring(size, (size / 7.0) as usize, 4.0, || 0.0)
        .visible(move || art.with(Option::is_none)),
    )
}

fn player_label(p: &Option<Player>) -> String {
  let source = p
    .as_ref()
    .map(|p| {
      if p.identity.is_empty() {
        p.id.clone()
      } else {
        p.identity.clone()
      }
    })
    .unwrap_or_default()
    .to_uppercase();
  if source.is_empty() {
    "NOW PLAYING".into()
  } else {
    format!("NOW PLAYING · {source}")
  }
}

fn media_card(sh: Shared) -> Row {
  const TEXT: f32 = 157.0;
  let p = sh.player;
  let times = move |end: bool| {
    move || {
      let (_, at, len) = sh.progress.get();
      data::fmt_time(if end { len } else { at })
    }
  };
  Row::new()
    .align(Align::Center)
    .gap(11)
    .style(card(INNER, 99.0, 24.0).padding(0, 13))
    .child(art_disc(sh.art, 67.0))
    .child(
      Column::new()
        .style(Style::new().width(TEXT))
        .child(
          Text::new(move || p.with(player_label))
            .elide(Elide::End)
            .style(LABEL.font(caps(8.0, 1.6))),
        )
        .child(
          Text::new(move || {
            p.with(|p| {
              p.as_ref()
                .map_or("Nothing playing".into(), |p| p.title.clone())
            })
          })
          .elide(Elide::End)
          .style(Style::new().font(medium(13.5)).color(INK).padding_top(5)),
        )
        .child(
          Text::new(move || p.with(|p| p.as_ref().map_or(String::new(), |p| p.artists.join(", "))))
            .elide(Elide::End)
            .style(Style::new().font(sans(11.0)).color(MUTED)),
        )
        .child(
          dots::line(move || sh.progress.get().0, 6.4, INK, LINE)
            .style(Style::new().height(10.0).width(TEXT).padding_top(3)),
        )
        .child(
          Row::new()
            .style(Style::new().width(TEXT).padding_top(2))
            .child(small(times(false), MUTED))
            .child(Spacer::new())
            .child(small(times(true), MUTED)),
        ),
    )
    .child(
      Column::new()
        .align(Align::Center)
        .gap(8)
        .child(
          dots::graph(move || sh.spectrum.get(), BANDS, 4)
            .style(Style::new().width(BANDS as f32 * 5.6).height(19.0)),
        )
        .child(
          Row::new()
            .align(Align::Center)
            .gap(3)
            .child(skip_sized(p, false, 24.0, 11))
            .child(play_button(p, 35.0))
            .child(skip_sized(p, true, 24.0, 11)),
        ),
    )
}

// ------------------------------------------------------------------ system

fn stat(
  label_text: &'static str,
  value: impl Fn(&Stats) -> String + 'static,
  st: Signal<Stats>,
) -> Column {
  Column::new()
    .gap(2)
    .style(Style::new().width((INNER - 28.0) / 4.0))
    .child(label(label_text))
    .child(text(
      move || st.with(&value),
      Style::new().font(doto(24.0)).color(INK),
    ))
}

fn system(cx: &Cx, sh: Shared) -> Column {
  let st = sh.stats;
  // A laptop's battery takes the disk's place.
  let device = cx.upower().display_device();
  let battery = move || device.with(|d| d.as_ref().filter(|d| d.present).map(|d| d.percent));
  let half = (INNER - 28.0 - 16.0) / 2.0;
  let stats = Row::new()
    .child(stat("CPU", |s| format!("{:.0}%", s.cpu * 100.0), st))
    .child(stat(
      "MEM",
      |s| {
        if s.mem_total == 0 {
          "--".into()
        } else {
          data::gib(s.mem_used)
        }
      },
      st,
    ))
    .child(stat(
      "GPU",
      |s| s.gpu_temp.map_or("--".into(), |t| format!("{t:.0}°")),
      st,
    ))
    .child(
      Column::new()
        .gap(2)
        .style(Style::new().width((INNER - 28.0) / 4.0))
        .child(label(move || {
          if battery().is_some() { "BAT" } else { "DISK" }.to_owned()
        }))
        .child(text(
          move || match battery() {
            Some(p) => format!("{p:.0}%"),
            None => st.with(|s| s.disk.map_or("--".into(), |d| format!("{:.0}%", d * 100.0))),
          },
          Style::new().font(doto(24.0)).color(INK),
        )),
    );
  let speed = move |down: bool| {
    let arrow = if down {
      "go-down-symbolic"
    } else {
      "go-up-symbolic"
    };
    Row::new()
      .align(Align::End)
      .gap(5)
      .child(icon(arrow, 10, INK).style(Style::new().padding_bottom(3)))
      .child(
        Text::new(move || st.with(|s| data::rate(if down { s.rx } else { s.tx }).0))
          .style(Style::new().font(doto(17.5)).color(INK)),
      )
      .child(
        small(
          move || st.with(|s| data::rate(if down { s.rx } else { s.tx }).1.to_owned()),
          MUTED,
        )
        .style(
          Style::new()
            .font(caps(8.0, 1.3))
            .color(MUTED)
            .padding_bottom(4),
        ),
      )
  };
  let cpu = Column::new()
    .gap(8)
    .style(Style::new().width(half))
    .child(label("CPU · 60 S"))
    .child(
      dots::graph(move || st.with(|s| s.cpu_history.clone()), data::HISTORY, 7)
        .style(Style::new().width(half).height(37.0)),
    );
  let net = Column::new()
    .gap(3)
    .style(Style::new().width(half))
    .child(label(move || {
      st.with(|s| {
        if s.interface.is_empty() {
          "NET".into()
        } else {
          format!("NET · {}", s.interface.to_uppercase())
        }
      })
    }))
    .child(Row::new().gap(14).child(speed(true)).child(speed(false)))
    .child(
      dots::graph(move || st.with(|s| s.net_history.clone()), 24, 4)
        .style(Style::new().width(half).height(24.0)),
    );
  Column::new()
    .gap(10)
    .style(
      Style::new()
        .width(INNER)
        .radius(24.0)
        .background(RAISED)
        .padding(14, 14),
    )
    .child(stats)
    .child(Row::new().gap(16).child(cpu).child(net))
}

// ------------------------------------------------------------------- panel

pub fn panel(cx: &Cx, s: State, sh: Shared) -> Column {
  let shown = cx.memo(move || s.is(Panel::Home));
  let editing = cx.signal(false);
  let draft = cx.signal(String::new());
  cx.effect(move || {
    if !shown.get() {
      editing.set(false);
    }
  });
  let gauges = Row::new()
    .justify(Justify::SpaceBetween)
    .child(weather_gauge(sh, editing, draft))
    .child(date_gauge(cx, s))
    .child(gpu_gauge(cx, sh, shown));
  Column::new()
    .gap(GAP)
    .child(top(cx, s, shown))
    .child(gauges.style(Style::new().width(INNER).padding_top(6)))
    .child(day_strip(cx, sh, editing, draft))
    .child(media_card(sh))
    .child(system(cx, sh))
}

#[cfg(test)]
mod tests {
  use super::daylight;

  #[test]
  fn daylight_runs_sunrise_to_sunset() {
    let at = 17.0 * 60.0 + 11.0;
    assert!((daylight(at, "07:42", "18:04") - 0.9148).abs() < 1e-3);
    assert_eq!(daylight(60.0, "07:42", "18:04"), 0.0);
    assert_eq!(daylight(720.0, "", ""), 0.5);
  }
}
