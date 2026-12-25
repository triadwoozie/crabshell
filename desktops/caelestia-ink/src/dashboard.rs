//! The tabbed dashboard that grows down from the top edge.

use crate::shape::{BAR, BORDER, RADIUS};
use crate::theme::*;
use crate::{Motion, State, Tab};
use crabshell::jiff::ToSpan;
use crabshell::prelude::*;
use std::time::Duration;

/// Sentinel persisted when no weather location has been configured.
pub const WEATHER_UNSET: &str = "UNSET";

/// Returns the trimmed weather place, or `None` when empty or `"UNSET"`
/// (case-insensitive).
pub fn weather_place(raw: &str) -> Option<String> {
  let trimmed = raw.trim();
  if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(WEATHER_UNSET) {
    None
  } else {
    Some(trimmed.to_owned())
  }
}

/// Normalizes a location for saved state: trimmed place, or `"UNSET"`.
pub fn normalize_weather_location(raw: &str) -> String {
  weather_place(raw).unwrap_or_else(|| WEATHER_UNSET.to_owned())
}

const PAD: f32 = 16.0;
const HEADER: f32 = 56.0;
const BODY_TOP: f32 = 68.0;
/// A tab button's height in the header.
const TAB_H: f32 = 40.0;

pub fn key(s: State, event: &KeyEvent) -> bool {
  if s.weather_editing.get_untracked() {
    return false;
  }
  let i = Tab::ALL
    .iter()
    .position(|t| *t == s.tab.get_untracked())
    .unwrap_or(0);
  let n = Tab::ALL.len();
  let next = match event.key {
    Key::Right | Key::Tab if !event.modifiers.shift => (i + 1) % n,
    Key::Left | Key::Tab => (i + n - 1) % n,
    _ => return false,
  };
  s.tab.set(Tab::ALL[next]);
  true
}

/// `hovered` is true while the pointer is over the drawer, so a peeked
/// dashboard stays open under it. The box stays put and the page slides
/// inside it, so opening moves a layer instead of laying the page out.
/// The page hangs from the screen edge, not from the drawer's moving
/// bottom, so a tab change keeps the header still while the box reshapes.
pub fn drawer(cx: &Cx, s: State, m: Motion, hovered: Signal<bool>) -> Button {
  cx.effect(move || {
    if !s.dashboard.get() || s.tab.get() != Tab::Dashboard {
      untrack(|| s.weather_editing.set(false));
    }
  });
  let alive = cx.memo(move || s.dashboard.get() || m.dash.get() > 0.001);
  Button::new(
    Column::new()
      .style(move || {
        let (tw, th) = s.tab.get().size();
        let dh = m.dash_h.get();
        // The button centers the page; this undoes that, so the page's
        // top sits on the screen edge once open.
        let dy = (m.dash.get() - 1.0) * dh + (th - dh) / 2.0;
        Style::new()
          .width(tw)
          .height(th)
          .shrink(0.0)
          .translate(0.0, dy)
          .opacity((m.dash.get() * 1.4 - 0.2).clamp(0.0, 1.0))
      })
      .children_keyed(
        move || {
          if alive.get() {
            vec![s.tab.get()]
          } else {
            vec![]
          }
        },
        |tab: &Tab| *tab,
        move |cx, tab| page(cx, s, tab.get_untracked()),
      ),
  )
  .cursor(CursorShape::Default)
  .hovered(hovered)
  .style(move || {
    let (w, _) = m.size.get();
    let dw = m.dash_w.get();
    Style::new()
      .left((w + BAR - BORDER - dw) / 2.0)
      .top(0.0)
      .width(dw)
      .height(m.dash_h.get())
      .radii(0.0, 0.0, RADIUS, RADIUS)
      .clip(true)
  })
  .visible(move || alive.get())
}

fn page(cx: &Cx, s: State, tab: Tab) -> Column {
  let (w, h) = tab.size();
  let inner = w - 2.0 * PAD;
  let body = match tab {
    Tab::Dashboard => Row::new()
      .gap(13)
      .child(dash_body(cx, s))
      .child(media_card(cx)),
    Tab::Media => Row::new().child(media_page(cx)),
    Tab::Performance => Row::new().child(performance(cx)),
  };
  Column::new()
    .style(Style::new().width(w).height(h))
    .padding(0, PAD as u32)
    .child(header(cx, s, inner, tab))
    .child(Row::new().style(Style::new().height(BODY_TOP - HEADER).shrink(0.0)))
    .child(body.style(Style::new().width(inner).height(h - BODY_TOP - 14.0)))
}

fn header(cx: &Cx, s: State, inner: f32, current: Tab) -> Stack {
  let cell = inner / Tab::ALL.len() as f32;
  let index = Tab::ALL.iter().position(|t| *t == current).unwrap_or(0) as f32;
  // The underline spans the icon, the gap and the label.
  let label_w = cx.measure_text(current.name(), sans(15.0)).width + 18.0 + 8.0 + 8.0;
  let x = index * cell + (cell - label_w) / 2.0;
  let mut tabs = Row::new().style(Style::new().width(inner).height(TAB_H));
  for tab in Tab::ALL {
    let on = tab == current;
    let tint = if on { ACCENT } else { INK };
    let glyph = match tab {
      Tab::Dashboard => "view-grid-symbolic",
      Tab::Media => "folder-music-symbolic",
      Tab::Performance => "power-profile-performance-symbolic",
    };
    tabs = tabs.child(
      Button::new(
        Row::new()
          .align(Align::Center)
          .justify(Justify::Center)
          .gap(8)
          .child(icon(glyph, 18, tint))
          .child(Text::new(tab.name()).style(Style::new().font(sans(15.0)).color(tint))),
      )
      .accessible_name(tab.name())
      .style(
        Style::new()
          .width(cell)
          .height(TAB_H)
          .radius(12.0)
          .transition(FADE),
      )
      .hover_style(Style::new().background(CARD))
      .on_click(move |_| s.tab.set(tab)),
    );
  }
  Stack::new()
    .style(
      Style::new()
        .width(inner)
        .height(HEADER)
        .padding_top(BORDER as u32 + 2),
    )
    .child(tabs)
    .child(
      Row::new().style(
        Style::new()
          .left(0.0)
          .top(HEADER - 1.0)
          .width(inner)
          .height(1.0)
          .background(DIVIDER),
      ),
    )
    .child(
      Row::new().style(
        Style::new()
          .left(x)
          .top(HEADER - 4.0)
          .width(label_w)
          .height(3.0)
          .radii(3.0, 3.0, 0.0, 0.0)
          .background(ACCENT),
      ),
    )
}

// ---------------------------------------------------------------- dashboard

fn dash_body(cx: &Cx, s: State) -> Column {
  Column::new()
    .gap(13)
    .style(Style::new().width(568.0))
    .child(
      Row::new()
        .gap(13)
        .child(weather_card(cx, s))
        .child(user_card(cx)),
    )
    .child(
      Row::new()
        .gap(13)
        .child(clock_card(cx))
        .child(calendar(cx, s))
        .child(resources(cx)),
    )
}

fn condition_name(c: Condition) -> &'static str {
  match c {
    Condition::Clear => "Clear",
    Condition::PartlyCloudy => "Partly cloudy",
    Condition::Overcast => "Overcast",
    Condition::Fog => "Fog",
    Condition::Drizzle => "Drizzle",
    Condition::Rain => "Rain",
    Condition::Snow => "Snow",
    Condition::Thunderstorm => "Thunderstorm",
    _ => "Unknown",
  }
}

/// The weather at `place`. Nothing is fetched while it is `None`.
fn weather_live(
  cx: &Cx,
  place: Memo<Option<String>>,
  start_edit: impl Fn() + Copy + 'static,
  clear: impl Fn() + Copy + 'static,
) -> Column {
  let weather = cx.weather(move || place.get().map(Location::Place), Units::Metric);
  let now = move || weather.with(|w| w.current.clone());
  Column::new()
    .align(Align::Center)
    .justify(Justify::Center)
    .gap(6)
    .padding(8, 12)
    .style(Style::new().left(0.0).top(0.0).width(226.0).height(104.0))
    .child(
      Row::new()
        .align(Align::Center)
        .justify(Justify::Center)
        .gap(14)
        .child(
          Icon::new(move || {
            let name = now().map_or("weather-few-clouds", |n| n.condition.icon_name(n.is_day));
            IconSource::Name(format!("{name}-symbolic"))
          })
          .size(42)
          .tint(INK),
        )
        .child(
          Column::new()
            .align(Align::Start)
            .gap(1)
            .child(
              Text::new(move || {
                now().map_or("--°C".into(), |n| format!("{:.0}°C", n.temperature))
              })
              .style(Style::new().font(sans(26.0)).color(ACCENT)),
            )
            .child(
              Text::new(move || {
                now()
                  .map_or("Offline", |n| condition_name(n.condition))
                  .to_owned()
              })
              .elide(Elide::End)
              .style(Style::new().font(sans(13.0)).color(INK).max_width(126.0)),
            ),
        ),
    )
    .child(
      Row::new()
        .align(Align::Center)
        .justify(Justify::Center)
        .gap(4)
        .style(Style::new().width(202.0).height(22.0))
        .child(
          Button::new(
            Row::new()
              .align(Align::Center)
              .gap(4)
              .child(icon("mark-location-symbolic", 12, MUTED))
              .child(
                Text::new(move || place.get().unwrap_or_default())
                  .elide(Elide::End)
                  .style(Style::new().font(sans(12.0)).color(MUTED).max_width(150.0)),
              ),
          )
          .accessible_name("Change weather location")
          .style(Style::new().padding(2, 6).radius(10.0).transition(FADE))
          .hover_style(Style::new().background(HOVER))
          .on_click(move |_| start_edit()),
        )
        .child(
          Button::new(icon("window-close-symbolic", 11, MUTED))
            .accessible_name("Clear weather location")
            .style(Style::new().padding(4, 4).radius(10.0).transition(FADE))
            .hover_style(Style::new().background(HOVER))
            .on_click(move |_| clear()),
        ),
    )
}

/// The weather card: the forecast, a button to set the location while there
/// is none, or the field that edits it.
fn weather_card(cx: &Cx, s: State) -> Stack {
  let draft = cx.signal(String::new());
  let place = cx.memo(move || weather_place(&s.weather_location.get()));
  let start_edit = move || {
    s.peek.set(None);
    draft.set(place.get_untracked().unwrap_or_default());
    s.weather_editing.set(true);
  };
  let save = move |text: &str| {
    s.weather_location.set(normalize_weather_location(text));
    s.weather_editing.set(false);
  };
  let clear = move || {
    s.weather_location.set(WEATHER_UNSET.to_owned());
    s.weather_editing.set(false);
  };
  let live = weather_live(cx, place, start_edit, clear)
    .visible(move || !s.weather_editing.get() && place.with(Option::is_some));
  let unset = Column::new()
    .align(Align::Center)
    .justify(Justify::Center)
    .gap(8)
    .padding(10, 12)
    .style(Style::new().left(0.0).top(0.0).width(226.0).height(104.0))
    .visible(move || !s.weather_editing.get() && place.with(Option::is_none))
    .child(
      Row::new()
        .align(Align::Center)
        .gap(12)
        .child(icon("weather-few-clouds-symbolic", 34, FAINT))
        .child(
          Column::new()
            .gap(1)
            .child(Text::new("--°C").style(Style::new().font(sans(24.0)).color(MUTED)))
            .child(Text::new(WEATHER_UNSET).style(Style::new().font(sans(11.0)).color(FAINT))),
        ),
    )
    .child(
      Button::new(
        Row::new()
          .align(Align::Center)
          .gap(5)
          .child(icon("mark-location-symbolic", 12, ACCENT))
          .child(Text::new("Set location").style(Style::new().font(sans(12.0)).color(INK))),
      )
      .accessible_name("Set weather location")
      .style(
        Style::new()
          .padding(4, 10)
          .radius(12.0)
          .background(PILL)
          .transition(FADE),
      )
      .hover_style(Style::new().background(BLUSH))
      .on_click(move |_| start_edit()),
    );
  let editor = Column::new()
    .justify(Justify::Center)
    .gap(6)
    .padding(8, 12)
    .style(Style::new().left(0.0).top(0.0).width(226.0).height(104.0))
    .visible(move || s.weather_editing.get())
    .child(
      Row::new()
        .align(Align::Center)
        .gap(6)
        .style(Style::new().width(202.0).height(18.0))
        .child(icon("mark-location-symbolic", 13, ACCENT))
        .child(Text::new("Weather location").style(Style::new().font(medium(12.0)).color(INK)))
        .child(Spacer::new())
        .child(
          Button::new(icon("window-close-symbolic", 11, MUTED))
            .accessible_name("Cancel")
            .style(Style::new().padding(3, 3).radius(8.0))
            .hover_style(Style::new().background(HOVER))
            .on_click(move |_| s.weather_editing.set(false)),
        ),
    )
    .child(
      Row::new()
        .align(Align::Center)
        .padding(0, 10)
        .style(
          Style::new()
            .width(202.0)
            .height(30.0)
            .radius(15.0)
            .background(SURFACE),
        )
        .child(
          TextInput::new(draft)
            .placeholder("City or place")
            .focus(move || s.weather_editing.get())
            .on_accept(move |_, text| save(text))
            .style(Style::new().grow(1.0).font(sans(13.0)).color(INK)),
        ),
    )
    .child(
      Row::new()
        .gap(6)
        .justify(Justify::End)
        .style(Style::new().width(202.0))
        .child(
          Button::new(Text::new("Clear").style(Style::new().font(sans(12.0)).color(MUTED)))
            .style(
              Style::new()
                .height(24.0)
                .padding(0, 10)
                .radius(12.0)
                .background(PILL)
                .transition(FADE),
            )
            .hover_style(Style::new().background(HOVER))
            .visible(move || place.with(Option::is_some))
            .on_click(move |_| clear()),
        )
        .child(
          Button::new(Text::new("Save").style(Style::new().font(medium(12.0)).color(ON_ACCENT)))
            .style(
              Style::new()
                .height(24.0)
                .padding(0, 10)
                .radius(12.0)
                .background(ACCENT)
                .transition(FADE),
            )
            .hover_style(Style::new().background(ACCENT_DEEP))
            .on_click(move |_| save(&draft.get_untracked())),
        ),
    );
  Stack::new()
    .style(CARD_STYLE.width(226.0).height(104.0))
    .child(live)
    .child(unset)
    .child(editor)
}

/// Uptime from the boot time and the minute clock, so nothing reads /proc.
fn uptime(cx: &Cx, info: ReadSignal<SystemInfo>) -> impl Fn() -> String + Copy + use<> {
  let clock = cx.clock(Precision::Minute);
  move || {
    let secs = info.with(|i| i.boot_time).map_or(0, |boot| {
      clock
        .get()
        .timestamp()
        .duration_since(boot)
        .as_secs()
        .max(0)
    });
    let (h, m) = (secs / 3600, secs / 60 % 60);
    let unit = |n: i64, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
    match h {
      0 => format!("up {}", unit(m, "minute")),
      _ => format!("up {}, {}", unit(h, "hour"), unit(m, "minute")),
    }
  }
}

fn user_card(cx: &Cx) -> Row {
  let info = cx.system_info();
  let face = move || info.with(|i| i.face.clone());
  let initial = move || {
    info
      .with(|i| i.user.as_deref().and_then(|u| u.chars().next()))
      .unwrap_or('i')
      .to_uppercase()
      .to_string()
  };
  let avatar = Stack::new()
    .style(
      Style::new()
        .width(76.0)
        .height(76.0)
        .radius(38.0)
        .background(ACCENT)
        .clip(true),
    )
    .child(
      Text::new(initial)
        .style(
          Style::new()
            .font(medium(34.0))
            .color(ON_ACCENT)
            .align_self(Align::Center)
            .justify_self(Align::Center),
        )
        .visible(move || face().is_none()),
    )
    .child(
      Image::from_source(move || face().map(IconSource::File))
        .width(76)
        .height(76)
        .fit(Fit::Cover)
        .visible(move || face().is_some()),
    );
  let up = uptime(cx, info);
  let desktop = move || info.with(|i| i.desktop.clone().unwrap_or_else(|| "Hyprland".into()));
  let line = |glyph: Icon, text: Text| {
    Row::new()
      .align(Align::Center)
      .gap(8)
      .child(glyph)
      .child(Text::new(":").style(LABEL))
      .child(
        text
          .elide(Elide::End)
          .style(LABEL.font(sans(15.0)).max_width(190.0)),
      )
  };
  Row::new()
    .align(Align::Center)
    .gap(16)
    .padding(0, 14)
    .style(CARD_STYLE.width(329.0).height(104.0))
    .child(avatar)
    .child(
      Column::new()
        .gap(6)
        .child(line(
          Icon::new(std::path::Path::new("/usr/share/icons/cachyos.svg"))
            .fallback("distributor-logo-symbolic")
            .size(16)
            .tint(ACCENT),
          Text::new(move || info.with(|i| i.os_name.clone())),
        ))
        .child(line(
          icon("preferences-desktop-multitasking-symbolic", 16, ACCENT),
          Text::new(desktop),
        ))
        .child(line(icon("alarm-symbolic", 16, OLIVE), Text::new(up))),
    )
}

fn clock_card(cx: &Cx) -> Column {
  let now = cx.clock(Precision::Minute);
  let big = |fmt: &'static str| {
    Text::new(move || now.get().strftime(fmt).to_string()).style(
      Style::new()
        .font(medium(30.0).features(&[FontFeature::TABULAR_NUMBERS]))
        .color(ACCENT_DEEP),
    )
  };
  let dot = || {
    Row::new().style(
      Style::new()
        .width(7.0)
        .height(7.0)
        .radius(3.5)
        .background(ACCENT),
    )
  };
  Column::new()
    .align(Align::Center)
    .justify(Justify::Center)
    .gap(8)
    .style(CARD_STYLE.width(96.0).height(247.0))
    .child(big("%H"))
    .child(Row::new().gap(5).child(dot()).child(dot()).child(dot()))
    .child(big("%M"))
    .child(
      Text::new(move || now.get().strftime("%a, %-d").to_string())
        .style(Style::new().font(sans(15.0)).color(MUTED).padding_top(6)),
    )
}

/// Six weeks from the Monday on or before the first of the month.
pub fn month_cells(today: crabshell::jiff::civil::Date) -> Vec<(i8, bool, bool)> {
  let first = today.first_of_month();
  let lead = first.weekday().to_monday_zero_offset() as i64;
  let start = first.checked_sub(lead.days()).unwrap_or(first);
  (0..42)
    .map(|i| {
      let d = start.checked_add(i.days()).unwrap_or(start);
      (d.day(), d.month() == today.month(), d == today)
    })
    .collect()
}

fn calendar(cx: &Cx, _s: State) -> Column {
  let day = cx.clock(Precision::Day);
  let cells = cx.memo(move || month_cells(day.get().date()));
  let mut grid = Grid::new().columns(7).row_gap(1);
  for name in ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"] {
    grid = grid.child(
      Text::new(name).style(
        Style::new()
          .font(medium(15.0))
          .color(INK)
          .text_align(TextAlign::Center)
          .height(29.0),
      ),
    );
  }
  for i in 0..42 {
    let cell = move || cells.with(|c| c[i]);
    grid = grid.child(
      Stack::new()
        .style(Style::new().height(30.0))
        .child(Row::new().style(move || {
          let today = cell().2;
          Style::new()
            .width(30.0)
            .height(30.0)
            .radius(15.0)
            .background(if today {
              ACCENT
            } else {
              Color::rgba(0, 0, 0, 0)
            })
            .align_self(Align::Center)
            .justify_self(Align::Center)
        }))
        .child(Text::new(move || cell().0.to_string()).style(move || {
          let (_, inside, today) = cell();
          Style::new()
            .font(sans(15.0))
            .color(if today {
              ON_ACCENT
            } else if inside {
              INK
            } else {
              FAINT
            })
            .align_self(Align::Center)
            .justify_self(Align::Center)
        })),
    );
  }
  Column::new()
    .justify(Justify::Center)
    .padding(12, 12)
    .style(CARD_STYLE.width(338.0).height(247.0))
    .child(grid)
}

/// The share of the root file system in use, as `df` counts it.
fn disk(stats: ReadSignal<SystemStats>) -> impl Fn() -> Option<f32> + Copy {
  move || {
    stats.with(|s| {
      let d = s.disks.iter().find(|d| d.mount_point == "/")?;
      Some(d.total.saturating_sub(d.free) as f32 / d.total.max(1) as f32)
    })
  }
}

fn resources(cx: &Cx) -> Row {
  const BAR_H: f32 = 184.0;
  let stats = cx.system_stats(Duration::from_secs(2));
  let disk = disk(stats);
  let memory = move || {
    stats.with(|s| {
      if s.memory_total == 0 {
        0.0
      } else {
        1.0 - s.memory_available as f32 / s.memory_total as f32
      }
    })
  };
  // The machine's battery, on a laptop; a desktop has none present.
  let power = cx.upower().display_device();
  let battery = move || {
    power.with(|d| {
      d.as_ref()
        .filter(|d| d.present)
        .map(|d| d.percent as f32 / 100.0)
    })
  };
  let bar = |value: Box<dyn Fn() -> f32>, color: Color, glyph: &'static str| {
    let value = std::rc::Rc::new(value);
    Column::new()
      .align(Align::Center)
      .gap(10)
      .child(
        Stack::new()
          .style(
            Style::new()
              .width(10.0)
              .height(BAR_H)
              .radius(5.0)
              .background(TRACK),
          )
          .child(Row::new().style(move || {
            let v = value().clamp(0.0, 1.0);
            Style::new()
              .left(0.0)
              .bottom(0.0)
              .width(10.0)
              .height((BAR_H * v).max(10.0))
              .radius(5.0)
              .background(color)
              .transition(Transition::new(500))
          })),
      )
      .child(icon(glyph, 16, color))
  };
  Row::new()
    .justify(Justify::Center)
    .align(Align::Center)
    .gap(move || if battery().is_some() { 12 } else { 18 })
    .style(CARD_STYLE.width(108.0).height(247.0))
    .child(bar(
      Box::new(move || stats.with(|s| s.cpu)),
      ACCENT,
      "computer-symbolic",
    ))
    .child(bar(Box::new(memory), UMBER, "media-flash-symbolic"))
    .child(bar(
      Box::new(move || disk().unwrap_or(0.0)),
      OLIVE,
      "drive-harddisk-symbolic",
    ))
    .child(
      bar(
        Box::new(move || battery().unwrap_or(0.0)),
        ACCENT_DEEP,
        "battery-symbolic",
      )
      .visible(move || battery().is_some()),
    )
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

pub fn art(
  cx: &Cx,
  player: Memo<Option<Player>>,
) -> impl Fn() -> std::path::PathBuf + Copy + use<> {
  let cover = cx
    .cover_art(move || player.with(|p| p.as_ref().map(|p| p.art_url.clone()).unwrap_or_default()));
  move || cover.get().unwrap_or_default()
}

fn fmt_time(d: Duration) -> String {
  let s = d.as_secs();
  format!("{}:{:02}", s / 60, s % 60)
}

/// The position from 0 to 1, ticking each second only while playing.
fn progress(cx: &Cx, player: Memo<Option<Player>>) -> Memo<(f32, Duration, Duration)> {
  let at = cx
    .mpris()
    .position(move || player.with(|p| p.as_ref().map(|p| p.id.clone())));
  cx.memo(move || {
    let at = at.get();
    let len = player.with(|p| p.as_ref().and_then(|p| p.length).unwrap_or_default());
    let frac = if len.is_zero() {
      0.0
    } else {
      (at.as_secs_f32() / len.as_secs_f32()).clamp(0.0, 1.0)
    };
    (frac, at, len)
  })
}

fn album_art(art: impl Fn() -> std::path::PathBuf + Copy + 'static, size: u32) -> Stack {
  let half = size as f32 / 2.0;
  Stack::new()
    .style(
      Style::new()
        .width(size as f32)
        .height(size as f32)
        .radius(half)
        .background(CARD)
        .clip(true),
    )
    .child(
      icon("folder-music-symbolic", size / 3, FAINT).style(
        Style::new()
          .align_self(Align::Center)
          .justify_self(Align::Center),
      ),
    )
    .child(
      Image::new(art)
        .width(size)
        .height(size)
        .fit(Fit::Cover)
        .transition(ImageTransition::crossfade(Transition::new(300)))
        .style(Style::new().radius(half).clip(true)),
    )
}

fn transport(player: Memo<Option<Player>>, big: bool) -> Row {
  let id = move || player.with(|p| p.as_ref().map(|p| p.id.clone()).unwrap_or_default());
  let playing = move || {
    player.with(|p| {
      p.as_ref()
        .is_some_and(|p| p.status == PlaybackStatus::Playing)
    })
  };
  let small = |glyph: &'static str, name: &'static str, f: fn(&Cx, &str)| {
    Button::new(icon(glyph, if big { 24 } else { 20 }, INK))
      .accessible_name(name)
      .style(Style::new().padding(6, 6).radius(18.0))
      .hover_style(Style::new().background(HOVER))
      .on_click(move |cx| f(cx, &id()))
  };
  let play_glyph = move || {
    named(if playing() {
      "media-playback-pause-symbolic"
    } else {
      "media-playback-start-symbolic"
    })
  };
  let play = if big {
    Button::new(Icon::new(play_glyph).size(22).tint(ON_ACCENT))
      .style(
        Style::new()
          .width(46.0)
          .height(46.0)
          .radius(23.0)
          .background(ACCENT)
          .transition(FADE),
      )
      .hover_style(Style::new().background(ACCENT_DEEP))
  } else {
    Button::new(Icon::new(play_glyph).size(20).tint(INK))
      .style(Style::new().padding(6, 6).radius(18.0))
      .hover_style(Style::new().background(HOVER))
  };
  Row::new()
    .align(Align::Center)
    .gap(if big { 18 } else { 10 })
    .child(small(
      "media-skip-backward-symbolic",
      "Previous",
      |cx, id| cx.mpris().previous(id),
    ))
    .child(
      play
        .accessible_name("Play or pause")
        .on_click(move |cx| cx.mpris().play_pause(&id())),
    )
    .child(small("media-skip-forward-symbolic", "Next", |cx, id| {
      cx.mpris().next(id)
    }))
}

fn media_card(cx: &Cx) -> Column {
  let player = player(cx);
  let art = art(cx, player);
  let progress = progress(cx, player);
  let ring = Canvas::new(move |pen| {
    let size = pen.size();
    let c = Point::new(size.width / 2.0, size.height / 2.0);
    let r = size.width / 2.0 - 3.0;
    pen.stroke(&Path::circle(c, r), &Stroke::new(3.0, TRACK));
    let f = progress.get().0;
    if f > 0.0 {
      pen.stroke(
        &Path::new().arc(c, r, -90.0, f * 360.0),
        &Stroke::new(3.0, ACCENT).cap(Cap::Round),
      );
    }
  })
  .style(Style::new().width(132.0).height(132.0));
  let text = |f: fn(&Player) -> String, style: Style| {
    Text::new(move || player.with(|p| p.as_ref().map(f).unwrap_or_default()))
      .elide(Elide::End)
      .style(style.max_width(160.0).text_align(TextAlign::Center))
  };
  Column::new()
    .align(Align::Center)
    .padding(16, 12)
    .gap(4)
    .style(CARD_STYLE.width(187.0).height(364.0))
    .child(
      Stack::new()
        .style(Style::new().width(132.0).height(132.0))
        .child(ring)
        .child(
          album_art(art, 112).style(
            Style::new()
              .align_self(Align::Center)
              .justify_self(Align::Center)
              .width(112.0)
              .height(112.0)
              .radius(56.0)
              .background(CARD)
              .clip(true),
          ),
        ),
    )
    .child(Row::new().style(Style::new().height(8.0)))
    .child(
      Text::new(move || {
        player.with(|p| {
          p.as_ref()
            .map_or_else(|| "Nothing playing".into(), |p| p.title.clone())
        })
      })
      .elide(Elide::End)
      .style(Style::new().font(sans(16.0)).color(ACCENT).max_width(160.0)),
    )
    .child(text(
      |p| p.album.clone(),
      Style::new().font(sans(14.0)).color(MUTED),
    ))
    .child(text(
      |p| p.artists.join(", "),
      Style::new().font(sans(15.0)).color(INK),
    ))
    .child(transport(player, false))
    .child(Spacer::new())
    .child(seal("音", 46.0))
    .child(Row::new().style(Style::new().height(8.0)))
}

/// A cinnabar name seal, the stamp an ink painting is signed with.
pub fn seal(glyph: &'static str, size: f32) -> Stack {
  let inset = (size * 0.08).round();
  Stack::new()
    .style(
      Style::new()
        .width(size)
        .height(size)
        .radius(size * 0.14)
        .background(ACCENT)
        .rotate(-4.0)
        .shadow(Shadow::new(
          0.0,
          2.0,
          6.0,
          Color::rgba(0x5c, 0x34, 0x31, 0x40),
        )),
    )
    .child(
      Row::new().style(
        Style::new()
          .left(inset)
          .top(inset)
          .width(size - 2.0 * inset)
          .height(size - 2.0 * inset)
          .radius(size * 0.08)
          .border((size / 48.0).max(1.0), ON_ACCENT.with_alpha(0.55)),
      ),
    )
    .child(
      Text::new(glyph).style(
        Style::new()
          .font(Font::new("Noto Serif CJK JP", size * 0.58).weight(700))
          .color(ON_ACCENT)
          .align_self(Align::Center)
          .justify_self(Align::Center),
      ),
    )
}

fn media_page(cx: &Cx) -> Row {
  let player = player(cx);
  let art = art(cx, player);
  let progress = progress(cx, player);
  let playing = cx.memo(move || {
    player.with(|p| {
      p.as_ref()
        .is_some_and(|p| p.status == PlaybackStatus::Playing)
    })
  });
  let sink = cx.audio().default_sink();
  // Half the ring's bars, mirrored, so the bass meets at the top.
  let levels = cx.audio().spectrum(
    move || {
      if playing.get() {
        sink.with(|s| s.as_ref().map(|s| PeakTarget::Sink(s.name.clone())))
      } else {
        None
      }
    },
    28,
  );
  let ring = Canvas::new(move |pen| {
    let size = pen.size();
    let c = Point::new(size.width / 2.0, size.height / 2.0);
    levels.with(|bands| {
      let n = 2 * bands.len();
      for i in 0..n {
        let band = if i < n / 2 { i } else { n - 1 - i };
        let lv = bands[band].clamp(0.0, 1.0);
        let a = (i as f32 + 0.5) / n as f32 * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
        let (r0, r1) = (82.0, 88.0 + 36.0 * lv);
        let p0 = Point::new(c.x + r0 * a.cos(), c.y + r0 * a.sin());
        let p1 = Point::new(c.x + r1 * a.cos(), c.y + r1 * a.sin());
        pen.stroke(
          &Path::new().move_to(p0).line_to(p1),
          &Stroke::new(5.0, ACCENT).cap(Cap::Round),
        );
      }
    });
  })
  .style(Style::new().width(250.0).height(250.0));
  let line = |f: fn(&Player) -> String, style: Style| {
    Text::new(move || player.with(|p| p.as_ref().map(f).unwrap_or_default()))
      .elide(Elide::End)
      .style(style.max_width(226.0))
  };
  let slider_value = cx.signal(0.0_f32);
  let dragging = cx.signal(false);
  cx.effect(move || {
    let f = progress.get().0;
    if !dragging.get_untracked() {
      slider_value.set(f);
    }
  });
  let seek_to = cx.clone();
  cx.effect(move || {
    if !dragging.get() {
      return;
    }
    let v = slider_value.get();
    untrack(|| {
      player.with(|p| {
        if let Some(p) = p.as_ref().filter(|p| p.can_seek) {
          let len = p.length.unwrap_or_default();
          seek_to.mpris().set_position(&p.id, len.mul_f32(v));
        }
      })
    });
  });
  Row::new()
    .align(Align::Center)
    .style(Style::new().width(768.0).height(310.0))
    .child(Row::new().style(Style::new().width(16.0)))
    .child(
      Stack::new()
        .style(Style::new().width(250.0).height(250.0))
        .child(ring)
        .child(
          album_art(art, 140).style(
            Style::new()
              .align_self(Align::Center)
              .justify_self(Align::Center)
              .width(140.0)
              .height(140.0)
              .radius(70.0)
              .background(CARD)
              .clip(true)
              .border(4.0, SURFACE),
          ),
        ),
    )
    .child(Row::new().style(Style::new().width(30.0)))
    .child(
      Column::new()
        .align(Align::Center)
        .gap(6)
        .style(Style::new().width(236.0))
        .child(
          Text::new(move || {
            player.with(|p| {
              p.as_ref()
                .map_or_else(|| "Nothing playing".into(), |p| p.title.clone())
            })
          })
          .elide(Elide::End)
          .style(Style::new().font(medium(17.0)).color(INK).max_width(226.0)),
        )
        .child(line(
          |p| p.album.clone(),
          Style::new().font(sans(14.0)).color(MUTED),
        ))
        .child(line(
          |p| p.artists.join(", "),
          Style::new().font(sans(14.0)).color(ACCENT),
        ))
        .child(Row::new().style(Style::new().height(10.0)))
        .child(transport(player, true))
        .child(Row::new().style(Style::new().height(8.0)))
        .child(
          Slider::new(slider_value)
            .dragging(dragging)
            .enabled(move || player.with(|p| p.as_ref().is_some_and(|p| p.can_seek)))
            .style(
              Style::new()
                .width(210.0)
                .height(4.0)
                .radius(2.0)
                .background(TRACK),
            )
            .fill_style(Style::new().radius(2.0).background(ACCENT))
            .handle_style(
              Style::new()
                .width(4.0)
                .height(18.0)
                .radius(2.0)
                .background(ACCENT),
            ),
        )
        .child(
          Row::new()
            .style(Style::new().width(210.0).font(sans(13.0)).color(MUTED))
            .child(Text::new(move || fmt_time(progress.get().1)))
            .child(Spacer::new())
            .child(Text::new(move || fmt_time(progress.get().2))),
        )
        .child(
          Row::new()
            .align(Align::Center)
            .gap(6)
            .padding(5, 12)
            .style(Style::new().background(CARD).radius(14.0))
            .child(icon("multimedia-player-symbolic", 14, ACCENT))
            .child(
              Text::new(move || {
                player.with(|p| {
                  p.as_ref()
                    .map_or_else(|| "No player".into(), |p| p.identity.clone())
                })
              })
              .style(Style::new().font(sans(13.0)).color(INK)),
            ),
        ),
    )
    .child(Spacer::new())
    .child(
      Column::new()
        .align(Align::Center)
        .gap(18)
        .child(seal("音", 100.0))
        .child(
          Text::new(move || {
            if playing.get() {
              "now playing"
            } else {
              "quiet"
            }
            .to_owned()
          })
          .style(
            Style::new()
              .font(sans(14.0).letter_spacing(2.0))
              .color(MUTED),
          ),
        ),
    )
    .child(Row::new().style(Style::new().width(28.0)))
}

// -------------------------------------------------------------- performance

fn gauge(
  value: impl Fn() -> f32 + 'static,
  big: impl Fn() -> String + 'static,
  label: &'static str,
  side: impl Fn() -> String + 'static,
  side_label: &'static str,
  radius: f32,
) -> Stack {
  let d = radius * 2.0 + 16.0;
  let arc = Canvas::new(move |pen| {
    let s = pen.size();
    let c = Point::new(s.width / 2.0, s.height / 2.0);
    // A 270° dial with its opening on the right, as a C.
    let (start, sweep) = (35.0, 290.0);
    pen.stroke(
      &Path::new().arc(c, radius, start, sweep),
      &Stroke::new(8.0, TRACK).cap(Cap::Round),
    );
    let v = value().clamp(0.0, 1.0);
    if v > 0.003 {
      pen.stroke(
        &Path::new().arc(c, radius, start, sweep * v),
        &Stroke::new(8.0, ACCENT).cap(Cap::Round),
      );
    }
  })
  .style(Style::new().width(d).height(d));
  let fs = if radius > 100.0 { 38.0 } else { 34.0 };
  Stack::new()
    .style(Style::new().width(d + 40.0).height(d))
    .child(arc.style(Style::new().left(0.0).top(0.0).width(d).height(d)))
    .child(
      Column::new()
        .align(Align::Center)
        .style(Style::new().left(0.0).top(d / 2.0 - fs * 0.85).width(d))
        .child(Text::new(big).style(Style::new().font(sans(fs)).color(INK)))
        .child(Text::new(label).style(Style::new().font(sans(16.0)).color(MUTED))),
    )
    .child(
      Column::new()
        .align(Align::Center)
        .style(Style::new().left(d - 30.0).top(d / 2.0 + 8.0).width(70.0))
        .child(Text::new(side).style(Style::new().font(sans(16.0)).color(INK)))
        .child(Text::new(side_label).style(Style::new().font(sans(14.0)).color(MUTED))),
    )
}

fn performance(cx: &Cx) -> Row {
  let stats = cx.system_stats(Duration::from_secs(2));
  let disk = disk(stats);
  let gpus = cx.gpu_stats(Duration::from_secs(2));
  let gpu = cx.memo(move || {
    gpus.with(|all| {
      let g = all.first()?;
      Some((g.temperature?, g.load.unwrap_or(0.0)))
    })
  });
  let cpu_temp = cx.memo(move || stats.with(|s| s.cpu_temp));
  let mem = cx.memo(move || {
    stats.with(|s| {
      (
        s.memory_total.saturating_sub(s.memory_available),
        s.memory_total,
      )
    })
  });
  let gib = |b: u64| b as f32 / 1024f32.powi(3);
  let deg = |v: Option<f32>| v.map_or("—".into(), |c| format!("{c:.0}°C"));
  Row::new()
    .justify(Justify::SpaceEvenly)
    .align(Align::Center)
    .style(Style::new().width(768.0).height(278.0))
    .child(gauge(
      move || gpu.get().map_or(0.0, |g| g.0 / 100.0),
      move || deg(gpu.get().map(|g| g.0)),
      "GPU temp",
      move || {
        gpu
          .get()
          .map_or("—".into(), |g| format!("{:.0}%", g.1 * 100.0))
      },
      "Usage",
      86.0,
    ))
    .child(gauge(
      move || cpu_temp.get().map_or(0.0, |c| c / 100.0),
      move || deg(cpu_temp.get()),
      "CPU temp",
      move || format!("{:.0}%", stats.with(|s| s.cpu) * 100.0),
      "Usage",
      108.0,
    ))
    .child(gauge(
      move || {
        let (used, total) = mem.get();
        if total == 0 {
          0.0
        } else {
          used as f32 / total as f32
        }
      },
      move || format!("{:.1}GiB", gib(mem.get().0)),
      "Memory",
      move || disk().map_or("—".into(), |d| format!("{:.0}%", d * 100.0)),
      "Storage",
      86.0,
    ))
}

#[cfg(test)]
mod tests {
  use super::*;
  use crabshell::jiff::civil::date;

  #[test]
  fn month_starts_on_monday_and_marks_today() {
    // 1 December 2026 is a Tuesday.
    let cells = month_cells(date(2026, 12, 4));
    assert_eq!(cells.len(), 42);
    assert_eq!(cells[0], (30, false, false));
    assert_eq!(cells[1], (1, true, false));
    assert_eq!(cells[4], (4, true, true));
    assert_eq!(cells.iter().filter(|c| c.2).count(), 1);
  }

  #[test]
  fn weather_location_treats_blank_and_unset_as_none() {
    assert_eq!(weather_place("UNSET"), None);
    assert_eq!(weather_place("  unset "), None);
    assert_eq!(weather_place(""), None);
    assert_eq!(weather_place("   "), None);
    assert_eq!(weather_place("  Tokyo  "), Some("Tokyo".into()));
    assert_eq!(normalize_weather_location(""), "UNSET");
    assert_eq!(normalize_weather_location("unset"), "UNSET");
    assert_eq!(normalize_weather_location(" Tel Aviv "), "Tel Aviv");
  }
}
