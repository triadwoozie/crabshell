//! Panels that drop from the bar. Each exists only while open or closing, in
//! a child context, so a closed panel costs nothing.

use crate::bar;
use crate::cc;
use crate::controls::{self, Panel};
use crate::notifs;
use crate::pixel;
use crate::sys;
use crate::theme::*;
use crate::walls::{self, WALLS};
use crabshell::jiff::civil::Date;
use crabshell::prelude::*;
use std::time::Duration;

/// Panels sit this far below the top edge: the bar and a gap on each side.
pub const TOP: i32 = (bar::GAP * 2 + bar::HEIGHT) as i32;
pub const EDGE: i32 = bar::GAP as i32;

/// Pixel-art motion: a panel drops out from behind the bar in four jumps 40
/// ms apart, like sprite frames, and goes back up in four jumps 30 ms apart.
pub const DROP: Reveal = Reveal::slide(Edge::Top)
  .enter(Transition::new(160).easing(Easing::Steps(4)))
  .exit(Transition::new(120).easing(Easing::Steps(4)));

type Build = fn(&Cx, &Output, Signal<bool>) -> PanelWindow;

/// Each panel exists only while open or closing, so a closed panel costs
/// nothing. Escape and, on Hyprland, a click outside close it.
pub fn host(cx: &Cx) {
  let shell = controls::shell(cx);
  let panels: [(Panel, Build); 9] = [
    (Panel::Launcher, launcher),
    (Panel::Actions, cc::actions),
    (Panel::System, system),
    (Panel::Music, music),
    (Panel::Calendar, calendar),
    (Panel::Wallpaper, wallpaper),
    (Panel::Notifs, notifs::center),
    (Panel::Clipboard, clipboard),
    (Panel::Dashboard, dashboard),
  ];
  for (which, build) in panels {
    let open = shell.panel(which);
    cx.popover(open, DROP, move |cx, output| build(cx, output, open));
  }
  switcher(cx);
}

/// The window every panel shares, on the overlay layer.
pub fn window(
  output: &Output,
  anchors: Anchors,
  margins: Margins,
  content: impl Widget + 'static,
) -> PanelWindow {
  PanelWindow::new(output)
    .anchors(anchors)
    .margins(margins)
    .fit_content(true)
    .layer(Layer::Overlay)
    .exclusive_zone(-1)
    .namespace("zenities-panel")
    .style(Style::new().font(BODY).color(TEXT))
    .child(content)
}

/// A panel under the bar's right end.
fn right(output: &Output, content: impl Widget + 'static) -> PanelWindow {
  window(
    output,
    Edge::Top | Edge::Right,
    Margins::new(TOP, EDGE, 0, 0),
    content,
  )
}

// ---------------------------------------------------------------- launcher

/// The launcher shows this many apps at a time and scrolls the rest.
const LAUNCHER_ROWS: u32 = 6;
const ROW: u32 = px(20);

/// Palette for the inline calculator's pixel keycap icon.
static CALC_KEYCAP: &[(char, Color)] = &[('#', CARD_BG), ('.', TILE), ('=', PEACH)];

#[derive(Clone, PartialEq)]
enum LaunchItem {
  Calc(Calculation),
  App { id: String, name: String },
}

fn launcher_items(query: &str, apps: Vec<DesktopEntry>) -> Vec<LaunchItem> {
  let mut items = Vec::with_capacity(apps.len() + 1);
  if let Some(calc) = Calculation::parse(query) {
    items.push(LaunchItem::Calc(calc));
  }
  items.extend(apps.into_iter().map(|entry| LaunchItem::App {
    id: entry.id,
    name: entry.name,
  }));
  items
}

fn format_calc(calc: &Calculation) -> String {
  match &calc.hex {
    Some(hex) => format!("= {} ({hex})", calc.text),
    None => format!("= {}", calc.text),
  }
}

fn launcher(cx: &Cx, output: &Output, open: Signal<bool>) -> PanelWindow {
  let entries = cx.desktop_entries();
  let query = cx.signal(String::new());
  let shown = cx.memo(move || {
    let query = query.get();
    launcher_items(&query, entries.search(&query))
  });
  search_panel(
    cx,
    output,
    query,
    "search apps",
    shown,
    |item| match item {
      LaunchItem::Calc(_) => String::from("\0calc"),
      LaunchItem::App { id, .. } => id.clone(),
    },
    |cx, item| {
      let app = cx.clone();
      let icon = move || {
        item.with(|item| match item {
          LaunchItem::Calc(_) => IconSource::pixels(pixel::CALC, CALC_KEYCAP),
          LaunchItem::App { id, .. } => app
            .app_icon(id, px(16))
            .unwrap_or(IconSource::Name("application-x-executable".into())),
        })
      };
      (
        Icon::new(icon).size(px(16)),
        Box::new(move || {
          item.with(|item| match item {
            LaunchItem::Calc(calc) => format_calc(calc),
            LaunchItem::App { name, .. } => name.clone(),
          })
        }),
      )
    },
    move |cx, item| {
      match item {
        LaunchItem::Calc(calc) => cx.clipboard().set_text(calc.text),
        LaunchItem::App { id, .. } => cx.desktop_entries().launch(&id),
      }
      open.set(false);
    },
  )
}

/// The clipboard history, newest first, text and images. Type to filter
/// the text; Enter or a click copies an entry back.
fn clipboard(cx: &Cx, output: &Output, open: Signal<bool>) -> PanelWindow {
  let history = cx.clipboard().history();
  let query = cx.signal(String::new());
  let shown = cx.memo(move || {
    let query = query.get().to_lowercase();
    history.with(|all| {
      all
        .iter()
        .filter(|e| match &e.content {
          ClipboardContent::Text(text) => text.to_lowercase().contains(&query),
          ClipboardContent::Image(_) => query.is_empty(),
          _ => false,
        })
        .cloned()
        .collect()
    })
  });
  search_panel(
    cx,
    output,
    query,
    "search clipboard",
    shown,
    |e| e.id,
    |_cx, entry| {
      let image = entry.with_untracked(|e| match &e.content {
        ClipboardContent::Image(path) => Some(path.clone()),
        _ => None,
      });
      let label: Label = match image {
        Some(_) => Box::new(|| "image".into()),
        None => Box::new(move || {
          entry.with(|e| match &e.content {
            ClipboardContent::Text(text) => text.split_whitespace().collect::<Vec<_>>().join(" "),
            _ => String::new(),
          })
        }),
      };
      let thumb = Image::new(image.clone().unwrap_or_default())
        .width(px(28))
        .height(px(16))
        .fit(Fit::Cover)
        .decode_size((px(28), px(16)))
        .visible(image.is_some());
      (thumb, label)
    },
    move |cx, entry| {
      cx.clipboard().copy(entry.id);
      open.set(false);
    },
  )
}

/// A row's line of text.
type Label = Box<dyn Fn() -> String>;

/// The launcher's card: a search field over a list whose rows are an icon
/// and a line of text. Up and Down move the pick, Enter or a click takes it.
#[allow(clippy::too_many_arguments)]
fn search_panel<T, K, W>(
  cx: &Cx,
  output: &Output,
  query: Signal<String>,
  placeholder: &'static str,
  shown: Memo<Vec<T>>,
  key: fn(&T) -> K,
  row: fn(&Cx, Memo<T>) -> (W, Label),
  take: impl Fn(&Cx, T) + Copy + 'static,
) -> PanelWindow
where
  T: Clone + PartialEq + 'static,
  K: Eq + std::hash::Hash + 'static,
  W: Widget + 'static,
{
  let picked = cx.signal(0_usize);
  cx.effect(move || {
    shown.with(|_| ());
    picked.set(0);
  });
  let accept = move |cx: &Cx, index: usize| {
    if let Some(item) = shown.with_untracked(|s| s.get(index).cloned()) {
      take(cx, item);
    }
  };

  let list = ListView::new(
    move || shown.get(),
    key,
    move |cx, item| {
      let id = item.with_untracked(key);
      let index = cx.memo(move || shown.with(|s| s.iter().position(|e| key(e) == id)));
      let current = move || index.get() == Some(picked.get());
      let (icon, label) = row(cx, item);
      Button::new(
        Row::new()
          .style(Style::new().width(pxf(168.0)))
          .gap(px(6))
          .align(Align::Center)
          .child(icon)
          .child(
            Text::new(label)
              .elide(Elide::End)
              .style(move || ink(if current() { INK } else { TEXT_SOFT })),
          ),
      )
      .style(move || {
        let base = Style::new().padding(px(2), px(5)).radius(TILE_RADIUS);
        if current() {
          base.background(TEAL)
        } else {
          base
        }
      })
      .hover_style(PLAIN_HOVER)
      .on_click(move |cx| {
        if let Some(index) = index.get_untracked() {
          accept(cx, index);
        }
      })
    },
  )
  .row_height(ROW)
  .height(LAUNCHER_ROWS * ROW)
  .current(move || Some(picked.get()));

  let card = Column::new()
    .style(CARD.width(pxf(190.0)))
    .padding(px(6), px(6))
    .gap(px(5))
    .child(
      Row::new()
        .gap(px(5))
        .align(Align::Center)
        .style(TILE_BOX.padding(px(3), px(5)))
        .child(pixel::fixed(pixel::SEARCH, pxf(1.0), TEAL))
        .child(
          TextInput::new(query)
            .placeholder(placeholder)
            .focus(true)
            .selection_color(TEAL.with_alpha(0.4))
            .on_accept(move |cx, _| accept(cx, picked.get_untracked()))
            .style(Style::new().grow(1.0).color(TEXT)),
        ),
    )
    .child(list);
  window(
    output,
    Edge::Top | Edge::Left,
    Margins::new(TOP, 0, 0, EDGE),
    card,
  )
  .on_key(move |_cx, event| {
    let count = shown.with(Vec::len);
    match event.key {
      Key::Down if picked.get_untracked() + 1 < count => picked.update(|n| *n += 1),
      Key::Up if picked.get_untracked() > 0 => picked.update(|n| *n -= 1),
      Key::Up | Key::Down => {}
      _ => return false,
    }
    true
  })
}

// -------------------------------------------------------------- system info

#[derive(Clone, Copy, PartialEq, Default)]
struct Reading {
  cpu: Option<f32>,
  temp: Option<f32>,
  mem: Option<f32>,
  disk: Option<f32>,
  fifth: Option<f32>,
}

/// Meters are 8 blocks of 3 px, 2 px apart, before the zoom.
const METER_BLOCKS: usize = 8;
const STATS_PERIOD: Duration = Duration::from_secs(2);

fn read(s: &SystemStats, battery: Option<f32>) -> Reading {
  let pct = |used: u64, total: u64| (total > 0).then(|| used as f32 * 100.0 / total as f32);
  let swap = pct(s.swap_total.saturating_sub(s.swap_free), s.swap_total);
  let disk = s
    .disks
    .iter()
    .find(|d| d.mount_point == "/")
    .and_then(|d| pct(d.total.saturating_sub(d.available), d.total));
  Reading {
    cpu: s.sampled.then_some(s.cpu * 100.0),
    temp: s.cpu_temp,
    mem: pct(
      s.memory_total.saturating_sub(s.memory_available),
      s.memory_total,
    ),
    disk,
    fifth: battery.or(swap),
  }
}

/// Meters and facts about the machine. Everything here, the 2 s sampler
/// included, exists only while the panel is open.
fn system(cx: &Cx, output: &Output, _open: Signal<bool>) -> PanelWindow {
  right(output, system_card(cx))
}

fn system_card(cx: &Cx) -> Column {
  let info = cx.system_info();
  let stats = cx.system_stats(STATS_PERIOD);
  let clock = cx.clock(Precision::Minute);
  let battery = cx.upower().display_device();
  let has_battery = cx.memo(move || battery.with(|b| b.as_ref().is_some_and(|b| b.present)));
  let reading = cx.memo(move || {
    let battery = battery.with(|b| b.as_ref().filter(|b| b.present).map(|b| b.percent as f32));
    stats.with(|s| read(s, battery))
  });

  let meter = move |name: Box<dyn Fn() -> String>,
                    unit: &'static str,
                    color: Color,
                    pick: fn(&Reading) -> Option<f32>| {
    let value = cx.memo(move || reading.with(pick));
    let lit = cx.memo(move || {
      let v = value.get().unwrap_or(0.0).clamp(0.0, 100.0);
      (v / 100.0 * METER_BLOCKS as f32).ceil() as usize
    });
    Column::new()
      .align(Align::Center)
      .style(Style::new().width(pxf(28.0)))
      .child(Text::new(name).style(ink(TAN)))
      .child(
        Canvas::new(move |pen| {
          let lit = lit.get();
          for block in 0..METER_BLOCKS {
            let paint = if block < lit { color } else { TRACK_DARK };
            let y = (METER_BLOCKS - 1 - block) as f32 * pxf(5.0);
            pen.fill(&Path::rect(Rect::new(0.0, y, pxf(22.0), pxf(3.0))), paint);
          }
        })
        .style(
          Style::new()
            .width(pxf(22.0))
            .height(pxf(METER_BLOCKS as f32 * 5.0 - 2.0)),
        ),
      )
      .child(Text::new(move || {
        value
          .get()
          .map_or("--".to_owned(), |v| format!("{v:.0}{unit}"))
      }))
  };

  let line = |name: &'static str, value: Box<dyn Fn() -> String>| {
    Row::new()
      .child(Text::new(name).style(ink(TAN).width(pxf(50.0))))
      .child(
        Text::new(value)
          .elide(Elide::End)
          .style(ink(TEXT_SOFT).max_width(pxf(126.0))),
      )
  };
  let gib = |bytes: u64| bytes as f64 / (1024.0 * 1024.0 * 1024.0);

  Column::new()
    .style(CARD.width(pxf(190.0)))
    .padding(px(6), px(6))
    .gap(px(5))
    .child(
      Row::new()
        .justify(Justify::SpaceBetween)
        .child(meter(Box::new(|| "CPU".into()), "%", TEAL, |r| r.cpu))
        .child(meter(Box::new(|| "TMP".into()), "°", PEACH, |r| r.temp))
        .child(meter(Box::new(|| "MEM".into()), "%", MIST, |r| r.mem))
        .child(meter(Box::new(|| "DSK".into()), "%", TEAL, |r| r.disk))
        .child(meter(
          Box::new(move || if has_battery.get() { "BAT" } else { "SWP" }.into()),
          "%",
          SAGE,
          |r| r.fifth,
        )),
    )
    .child(Row::new().style(Style::new().height(pxf(1.0)).background(TILE)))
    .child(
      Column::new()
        .child(line(
          "host",
          Box::new(move || info.with(|i| i.hostname.clone())),
        ))
        .child(line(
          "os",
          Box::new(move || info.with(|i| i.os_name.clone())),
        ))
        .child(line(
          "kernel",
          Box::new(move || info.with(|i| i.kernel.clone())),
        ))
        .child(line(
          "uptime",
          Box::new(move || {
            let boot = info.with(|i| i.boot_time);
            let now = clock.get().timestamp();
            let secs = boot.map_or(0, |b| now.duration_since(b).as_secs());
            sys::format_uptime(secs.max(0) as u64)
          }),
        ))
        .child(line(
          "cpu",
          Box::new(move || {
            info.with(|i| i.cpu.as_deref().map_or("unknown".into(), sys::short_cpu))
          }),
        ))
        .child(line(
          "memory",
          Box::new(move || {
            stats.with(|s| {
              if s.memory_total == 0 {
                "--".into()
              } else {
                let used = s.memory_total.saturating_sub(s.memory_available);
                format!("{:.1}/{:.1} GiB", gib(used), gib(s.memory_total))
              }
            })
          }),
        ))
        .child(line(
          "disk /",
          Box::new(move || {
            stats.with(|s| {
              s.disks
                .iter()
                .find(|d| d.mount_point == "/")
                .map_or("--".into(), |d| {
                  let used = d.total.saturating_sub(d.available);
                  format!("{:.0}/{:.0} GiB", gib(used), gib(d.total))
                })
            })
          }),
        )),
    )
}

// -------------------------------------------------------------------- music

/// 16 bars of 6 px, 3 apart, across the 152 px column, before the zoom.
const EQ_BANDS: usize = 16;
const EQ_BLOCKS: usize = 5;
const TEXT_W: f32 = pxf(152.0);
const ART: f32 = pxf(80.0);

fn clock_text(secs: u64) -> String {
  format!("{}:{:02}", secs / 60, secs % 60)
}

fn music(cx: &Cx, output: &Output, _open: Signal<bool>) -> PanelWindow {
  right(output, music_card(cx))
}

fn music_card(cx: &Cx) -> Row {
  let player = controls::player(cx);
  let art = controls::art(cx, player);
  let has_art = cx.memo(move || art.with(Option::is_some));
  let playing = cx.memo(move || {
    player.with(|p| {
      p.as_ref()
        .is_some_and(|p| p.status == PlaybackStatus::Playing)
    })
  });
  let field = move |f: fn(&Player) -> String, empty: &'static str| {
    cx.memo(move || {
      player.with(|p| {
        p.as_ref()
          .map(f)
          .filter(|s| !s.is_empty())
          .unwrap_or_else(|| empty.into())
      })
    })
  };
  let title = field(|p| p.title.clone(), "nothing playing");
  let artist = field(|p| p.artists.join(", "), "start a player");
  let source = field(|p| p.identity.clone(), "no player");

  // Ticks once a second only while a track plays and this panel is shown.
  let position = cx
    .mpris()
    .position(move || player.with(|p| p.as_ref().map(|p| p.id.clone())));
  let times = cx.memo(move || {
    let length = player.with(|p| p.as_ref().and_then(|p| p.length));
    (position.get().as_secs(), length.map_or(0, |l| l.as_secs()))
  });

  // A block equalizer from the output's spectrum, 40 frames a second
  // only while a track plays and this panel is open.
  let sink = cx.audio().default_sink();
  let levels = cx.audio().spectrum(
    move || {
      if playing.get() {
        sink.with(|s| s.as_ref().map(|s| PeakTarget::Sink(s.name.clone())))
      } else {
        None
      }
    },
    EQ_BANDS,
  );
  let eq = Canvas::new(move |pen| {
    levels.with(|bands| {
      for (band, level) in bands.iter().enumerate() {
        let lit = (level.clamp(0.0, 1.0) * EQ_BLOCKS as f32).round() as usize;
        for block in 0..EQ_BLOCKS {
          let color = match block {
            b if b >= lit => TRACK_DARK,
            b if b + 1 == lit => PEACH,
            _ => TEAL,
          };
          let rect = Rect::new(
            band as f32 * pxf(9.0),
            (EQ_BLOCKS - 1 - block) as f32 * pxf(3.0),
            pxf(6.0),
            pxf(2.0),
          );
          pen.fill(&Path::rect(rect), color);
        }
      }
    });
  })
  .style(
    Style::new()
      .width(pxf(EQ_BANDS as f32 * 9.0 - 3.0))
      .height(pxf(EQ_BLOCKS as f32 * 3.0 - 1.0)),
  );

  let control = |bitmap: Box<dyn Fn() -> pixel::Bitmap>, act: fn(&Cx, &str)| {
    controls::tile(
      bitmap,
      || true,
      pxf(28.0),
      pxf(16.0),
      move |cx| {
        if let Some(id) = controls::player(cx).get_untracked().map(|p| p.id) {
          act(cx, &id);
        }
      },
    )
  };

  Row::new()
    .style(CARD)
    .padding(px(6), px(6))
    .gap(px(8))
    .child(
      Stack::new()
        .style(
          Style::new()
            .width(ART)
            .height(ART)
            .radius(TILE_RADIUS)
            .clip(true)
            .background(TILE),
        )
        .child(
          Column::new()
            .align(Align::Center)
            .justify(Justify::Center)
            .child(pixel::fixed(pixel::NOTE, pxf(3.0), OFF)),
        )
        .child(
          Image::new(move || art.get().unwrap_or_default())
            .width(ART as u32)
            .height(ART as u32)
            .fit(Fit::Cover)
            // 20 blocks a side.
            .pixelate(pxf(4.0))
            .visible(move || has_art.get()),
        ),
    )
    .child(
      Column::new()
        .style(Style::new().width(TEXT_W))
        .gap(px(1))
        .child(
          Row::new()
            .child(
              Text::new(move || title.get())
                .elide(Elide::End)
                .style(ink(PEACH).max_width(TEXT_W - pxf(46.0))),
            )
            .child(Spacer::new())
            .child(
              Text::new(move || source.get())
                .elide(Elide::End)
                .style(ink(MUTED).max_width(pxf(42.0))),
            ),
        )
        .child(
          Text::new(move || artist.get())
            .elide(Elide::End)
            .style(ink(TEAL).max_width(TEXT_W)),
        )
        .child(Spacer::new())
        .child(eq)
        .child(Row::new().style(Style::new().height(pxf(1.0))))
        .child(
          Row::new()
            .style(
              Style::new()
                .width(TEXT_W)
                .height(pxf(2.0))
                .background(TRACK_DARK),
            )
            .child(Row::new().style(move || {
              let (at, len) = times.get();
              let f = if len > 0 {
                (at as f32 / len as f32).clamp(0.0, 1.0)
              } else {
                0.0
              };
              Style::new()
                .width((TEXT_W * f).round())
                .height(pxf(2.0))
                .background(MIST)
            })),
        )
        .child(
          Row::new()
            .align(Align::Center)
            .gap(px(4))
            .child(Text::new(move || clock_text(times.get().0)).style(ink(MUTED)))
            .child(Spacer::new())
            .child(control(Box::new(|| pixel::PREV), |cx, id| {
              cx.mpris().previous(id)
            }))
            .child(control(
              Box::new(move || {
                if playing.get() {
                  pixel::PAUSE
                } else {
                  pixel::PLAY
                }
              }),
              |cx, id| cx.mpris().play_pause(id),
            ))
            .child(control(Box::new(|| pixel::NEXT), |cx, id| {
              cx.mpris().next(id)
            }))
            .child(Spacer::new())
            .child(Text::new(move || clock_text(times.get().1)).style(ink(MUTED))),
        ),
    )
}

// ----------------------------------------------------------------- calendar

fn calendar(cx: &Cx, output: &Output, _open: Signal<bool>) -> PanelWindow {
  let shift = cx.signal(0_i32);
  right(output, calendar_card(cx, shift)).on_key(month_keys(shift))
}

/// ← and → change the month `shift` counts from today's.
fn month_keys(shift: Signal<i32>) -> impl Fn(&Cx, &KeyEvent) -> bool {
  move |_cx, event| {
    match event.key {
      Key::Left => shift.update(|s| *s -= 1),
      Key::Right => shift.update(|s| *s += 1),
      _ => return false,
    }
    true
  }
}

/// The time and date, then the month `shift` months from today's.
fn calendar_card(cx: &Cx, shift: Signal<i32>) -> Column {
  let clock = cx.clock(Precision::Minute);
  let today = cx.memo(move || clock.with(|z| z.date()));
  let month = cx.memo(move || sys::shift_month(today.get(), shift.get()));

  let arrow = |bitmap: pixel::Bitmap, step: i32| {
    Button::new(pixel::fixed(bitmap, pxf(1.0), TAN))
      .style(Style::new().padding(px(3), px(5)).radius(TILE_RADIUS))
      .hover_style(PLAIN_HOVER)
      .on_click(move |_| shift.update(|s| *s += step))
  };

  Column::new()
    .style(CARD)
    .padding(px(6), px(6))
    .child(
      Row::new()
        .align(Align::Center)
        .child(Text::new(move || clock.get().strftime("%H:%M").to_string()).style(ink(PEACH)))
        .child(Spacer::new())
        .child(Text::new(move || clock.get().strftime("%a %d %b").to_string()).style(ink(TEAL))),
    )
    .child(
      Row::new()
        .align(Align::Center)
        .child(arrow(pixel::LEFT, -1))
        .child(Spacer::new())
        .child(
          Button::new(Text::new(move || month.get().strftime("%B %Y").to_string()).style(ink(TAN)))
            .style(Style::new().padding(0, px(4)).radius(TILE_RADIUS))
            .hover_style(PLAIN_HOVER)
            .on_click(move |_| shift.set(0)),
        )
        .child(Spacer::new())
        .child(arrow(pixel::RIGHT, 1)),
    )
    .child(Column::new().children_keyed(
      move || vec![(month.get(), today.get())],
      |key| *key,
      |_cx, key| {
        let (month, today) = key.get_untracked();
        let mark =
          (month.year() == today.year() && month.month() == today.month()).then(|| today.day());
        month_grid(month, mark)
      },
    ))
}

const CELL_W: f32 = pxf(24.0);
const CELL_H: f32 = pxf(16.0);

/// A Monday-first month grid. `today` marks one day.
fn month_grid(month: Date, today: Option<i8>) -> Grid {
  let (blanks, days) = sys::month_cells(month);
  let mut grid = Grid::new().columns(7).row_gap(0).column_gap(0);
  for name in ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"] {
    grid = grid.child(
      Text::new(name).style(
        ink(TAN)
          .width(CELL_W)
          .height(CELL_H)
          .text_align(TextAlign::Center),
      ),
    );
  }
  if blanks > 0 {
    grid = grid.child(Row::new().style(Style::new().span(blanks as u32, 1).height(CELL_H)));
  }
  for day in 1..=days {
    let is_today = today == Some(day as i8);
    grid = grid.child(
      Column::new()
        .align(Align::Center)
        .justify(Justify::Center)
        .style(Style::new().width(CELL_W).height(CELL_H))
        .child(
          Column::new()
            .align(Align::Center)
            .justify(Justify::Center)
            .style(if is_today {
              Style::new()
                .width(pxf(20.0))
                .height(pxf(14.0))
                .radius(TILE_RADIUS)
                .background(TEAL_DEEP)
            } else {
              Style::new()
            })
            .child(Text::new(day.to_string()).style(ink(PEACH))),
        ),
    );
  }
  grid
}

// ---------------------------------------------------------------- dashboard

/// The music, system and calendar cards side by side, with the weather.
/// The forecast is fetched only when a location is set and this panel is open,
/// and the stats are sampled only while it is open.
fn dashboard(cx: &Cx, output: &Output, _open: Signal<bool>) -> PanelWindow {
  let shift = cx.signal(0_i32);
  let content = Row::new()
    .gap(px(4))
    .align(Align::Start)
    .child(
      Column::new()
        .gap(px(4))
        .align(Align::End)
        .child(music_card(cx))
        .child(system_card(cx)),
    )
    .child(
      Column::new()
        .gap(px(4))
        .child(calendar_card(cx, shift))
        .child(weather_card(cx)),
    );
  right(output, content).on_key(month_keys(shift))
}

fn condition(c: Condition) -> &'static str {
  match c {
    Condition::Clear => "clear",
    Condition::PartlyCloudy => "some clouds",
    Condition::Overcast => "overcast",
    Condition::Fog => "fog",
    Condition::Drizzle => "drizzle",
    Condition::Rain => "rain",
    Condition::Snow => "snow",
    Condition::Thunderstorm => "storm",
    _ => "",
  }
}

/// The weather card, as wide as the month grid. Fetches nothing until a
/// location is set.
fn weather_card(cx: &Cx) -> Column {
  let saved = controls::shell(cx).weather_location;
  let place = cx.memo(move || controls::weather_place(&saved.get()));
  let editing = cx.signal(false);
  let draft = cx.signal(String::new());
  let start_edit = move |_: &Cx| {
    draft.set(place.get_untracked().unwrap_or_default());
    editing.set(true);
  };
  let save = move || {
    saved.set(controls::normalize_weather_location(&draft.get_untracked()));
    editing.set(false);
  };

  let header = Column::new()
    .child(
      Row::new()
        .align(Align::Center)
        .gap(px(4))
        .visible(move || !editing.get())
        .child(
          Button::new(
            Text::new(move || {
              place
                .get()
                .map_or_else(|| "weather: unset".into(), |p| p.to_lowercase())
            })
            .elide(Elide::End)
            .style(move || {
              ink(if place.with(Option::is_some) {
                TAN
              } else {
                MUTED
              })
              .max_width(pxf(124.0))
            }),
          )
          .style(Style::new().padding(px(1), px(3)).radius(TILE_RADIUS))
          .hover_style(PLAIN_HOVER)
          .accessible_name("Edit weather location")
          .on_click(start_edit),
        )
        .child(Spacer::new())
        .child(
          Button::new(Text::new("set").style(ink(TEAL)))
            .style(TILE_BOX.padding(px(1), px(4)))
            .hover_style(TILE_HOVER_STYLE)
            .visible(move || place.with(Option::is_none))
            .on_click(start_edit),
        )
        .child(
          Button::new(pixel::fixed(pixel::CLOSE, pxf(1.0), MUTED))
            .style(Style::new().padding(px(2), px(2)).radius(TILE_RADIUS))
            .hover_style(PLAIN_HOVER)
            .accessible_name("Clear weather location")
            .visible(move || place.with(Option::is_some))
            .on_click(move |_| saved.set(controls::WEATHER_UNSET.into())),
        ),
    )
    .child_when(
      move || editing.get(),
      move |_cx| {
        Row::new()
          .align(Align::Center)
          .gap(px(3))
          .child(
            TextInput::new(draft)
              .placeholder("city or UNSET")
              .focus(true)
              .selection_color(TEAL.with_alpha(0.4))
              .on_accept(move |_, _| save())
              .style(
                TILE_BOX
                  .padding(px(2), px(4))
                  .width(pxf(40.0))
                  .grow(1.0)
                  .color(TEXT),
              ),
          )
          .child(
            Button::new(Text::new("ok").style(ink(INK)))
              .style(TILE_BOX.padding(px(2), px(4)).background(TEAL))
              .on_click(move |_| save()),
          )
          .child(
            Button::new(pixel::fixed(pixel::CLOSE, pxf(1.0), MUTED))
              .style(Style::new().padding(px(2), px(2)).radius(TILE_RADIUS))
              .hover_style(PLAIN_HOVER)
              .accessible_name("Cancel")
              .on_click(move |_| editing.set(false)),
          )
      },
    );

  Column::new()
    .style(CARD.width(CELL_W * 7.0 + pxf(12.0)))
    .padding(px(6), px(6))
    .gap(px(2))
    .child(header)
    .child(
      Column::new()
        .child(weather_forecast(cx, place).visible(move || place.with(Option::is_some)))
        .child(
          Text::new("set a place for forecast")
            .style(ink(MUTED))
            .visible(move || place.with(Option::is_none)),
        ),
    )
}

/// The live forecast for `place`, empty while there is none.
fn weather_forecast(cx: &Cx, place: Memo<Option<String>>) -> Column {
  let weather = cx.weather(move || place.get().map(Location::Place), Units::Metric);
  let now = cx.memo(move || weather.with(|w| w.current.clone()));
  let days = cx.memo(move || weather.with(|w| w.daily.iter().take(5).cloned().collect::<Vec<_>>()));
  let deg = |t: f64| format!("{t:.0}°");
  Column::new()
    .gap(px(2))
    .child(
      Row::new()
        .gap(px(6))
        .align(Align::Center)
        .child(
          Text::new(move || now.get().map_or("--°".into(), |n| deg(n.temperature)))
            .style(Style::new().font(Font::new(FAMILY, pxf(22.0))).color(PEACH)),
        )
        .child(
          Column::new()
            .child(
              Text::new(move || {
                now
                  .get()
                  .map_or(String::new(), |n| condition(n.condition).into())
              })
              .style(ink(TEAL))
              .visible(move || now.with(Option::is_some)),
            )
            .child(
              Text::new(move || {
                now.get().map_or_else(
                  || {
                    weather.with(|w| {
                      w.error
                        .as_ref()
                        .map_or("fetching…", |_| "no forecast")
                        .into()
                    })
                  },
                  |n| format!("feels {}  {:.0}%", deg(n.apparent_temperature), n.humidity),
                )
              })
              .style(ink(TEXT_SOFT)),
            ),
        ),
    )
    .child(Row::new().children_keyed(
      move || days.get(),
      |d| d.date,
      move |_cx, day| {
        Column::new()
          .align(Align::Center)
          .style(Style::new().width(CELL_W * 7.0 / 5.0))
          .child(
            Text::new(move || day.with(|d| d.date.strftime("%a").to_string().to_lowercase()))
              .style(ink(TAN)),
          )
          .child(Text::new(move || day.with(|d| deg(d.temperature_max))).style(ink(PEACH)))
          .child(Text::new(move || day.with(|d| deg(d.temperature_min))).style(ink(MUTED)))
      },
    ))
}

// ---------------------------------------------------------------- wallpaper

/// Thumbnails are 80 x 45 before the zoom, three to a row, decoded at that size.
const THUMB_W: u32 = px(80);
const THUMB_H: u32 = px(45);
const THUMB_COLUMNS: usize = 3;

/// The wallpapers as pixelated thumbnails. A teal frame is the cursor and a
/// peach diamond marks the one showing; no text.
fn wallpaper(cx: &Cx, output: &Output, _open: Signal<bool>) -> PanelWindow {
  let chosen = controls::shell(cx).wallpaper;
  let cursor = cx.signal(chosen.with_untracked(|w| walls::find(w)));
  let apply = move |at: usize| {
    cursor.set(at);
    chosen.set(WALLS[at].to_owned());
  };

  let mut grid = Grid::new().columns(THUMB_COLUMNS as u32).gap(px(4));
  for (at, file) in WALLS.into_iter().enumerate() {
    let showing = move || chosen.with(|w| walls::find(w)) == at;
    grid = grid.child(
      Button::new(
        Stack::new()
          .child(
            Image::new(walls::path(at))
              .width(THUMB_W)
              .height(THUMB_H)
              .fit(Fit::Cover)
              .decode_size((THUMB_W, THUMB_H))
              .pixelate(pxf(2.0)),
          )
          .child(
            pixel::icon(
              || pixel::DIAMOND,
              pxf(1.0),
              move || {
                if showing() {
                  PEACH
                } else {
                  Color::rgba(0, 0, 0, 0)
                }
              },
            )
            .style(Style::new().left(pxf(3.0)).top(pxf(3.0))),
          ),
      )
      .style(move || {
        let frame = if cursor.get() == at { TEAL } else { TILE };
        Style::new()
          .border(pxf(2.0), frame)
          .radius(TILE_RADIUS)
          .clip(true)
      })
      .accessible_name(file)
      .on_click(move |_| apply(at)),
    );
  }
  let card = Column::new().style(CARD).padding(px(6), px(6)).child(grid);
  let count = WALLS.len();
  window(
    output,
    Edge::Top | Edge::Right,
    Margins::new(TOP, EDGE, 0, 0),
    card,
  )
  .on_key(move |_cx, event| {
    let step = |by: usize| cursor.update(|c| *c = (*c + by) % count);
    match event.key {
      Key::Right => step(1),
      Key::Left => step(count - 1),
      Key::Down => step(THUMB_COLUMNS),
      Key::Up => step(count - THUMB_COLUMNS),
      Key::Enter => apply(cursor.get_untracked()),
      _ => return false,
    }
    true
  })
}

// ----------------------------------------------------------------- switcher

/// Up to five preview tiles show at a time; the row slides to keep the pick in view.
const SHOWN: usize = 5;
const PREVIEW_W: f32 = pxf(128.0);
const PREVIEW_H: f32 = pxf(72.0);
const TILE_W: f32 = PREVIEW_W + pxf(8.0);
const TILE_GAP: f32 = pxf(4.0);
const PITCH: f32 = TILE_W + TILE_GAP;

/// Live window preview tiles, mounted only while the switcher popover lives so
/// idle wakeups stay zero. Keyed by toplevel `id: u64` so title updates never
/// rebuild `ScreencopyView`.
fn switcher(cx: &Cx) {
  let switcher = cx.window_switcher();
  cx.popover(switcher.open(), DROP, move |cx, output| {
    let windows = switcher.windows();
    let picked = switcher.picked();
    let ids = cx.memo(move || windows.with(|all| all.iter().map(|t| t.id).collect::<Vec<_>>()));
    let count = cx.memo(move || ids.with(Vec::len));
    // The pick's tile, for the row to scroll to in four jumps.
    let pick_tile = move || {
      let id = picked.get()?;
      let at = ids.with(|all| all.iter().position(|t| *t == id))?;
      Some(Rect::new(at as f32 * PITCH, 0.0, TILE_W, 1.0))
    };
    let row = Row::new().gap(TILE_GAP as u32).children_keyed(
      move || ids.get(),
      |id: &u64| *id,
      move |cx, tile_id| {
        let id = tile_id.get_untracked();
        let current = move || picked.get() == Some(id);
        let class = windows.with_untracked(|all| {
          all
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.app_id.clone())
            .unwrap_or_default()
        });
        let (app, entries) = (cx.clone(), cx.desktop_entries());
        let icon = move || {
          let found = app.app_icon(&class, px(12));
          found.unwrap_or_else(|| IconSource::Name(class.clone()))
        };
        let label = move || {
          let (app_id, title) = windows.with(|all| {
            all
              .iter()
              .find(|t| t.id == id)
              .map(|t| (t.app_id.clone(), t.title.clone()))
              .unwrap_or_default()
          });
          if !title.is_empty() {
            title
          } else {
            entries.lookup(&app_id).map_or(app_id, |e| e.name)
          }
        };
        let preview = Stack::new()
          .style(
            Style::new()
              .width(PREVIEW_W)
              .height(PREVIEW_H)
              .background(CARD_BG)
              .radius(TILE_RADIUS)
              .clip(true),
          )
          .child(
            ScreencopyView::new(CaptureSource::Toplevel(id))
              .live(true)
              .fit(Fit::Contain)
              .style(Style::new().width(PREVIEW_W).height(PREVIEW_H)),
          );
        Button::new(
          Column::new()
            .gap(px(3))
            .align(Align::Center)
            .child(preview)
            .child(
              Row::new()
                .gap(px(4))
                .align(Align::Center)
                .style(Style::new().width(PREVIEW_W))
                .child(Icon::new(icon).size(px(12)))
                .child(Text::new(label).elide(Elide::End).style(move || {
                  ink(if current() { INK } else { TEXT_SOFT }).max_width(PREVIEW_W - pxf(16.0))
                })),
            ),
        )
        .style(move || {
          Style::new()
            .width(TILE_W)
            .shrink(0.0)
            .padding(px(4), px(4))
            .radius(TILE_RADIUS)
            .background(if current() { TEAL } else { TILE })
        })
        .hover_style(move || {
          if current() {
            Style::new()
          } else {
            TILE_HOVER_STYLE
          }
        })
        .on_click(move |_| {
          picked.set(Some(id));
          switcher.accept();
        })
      },
    );
    let view = ScrollView::new(row)
      .horizontal(true)
      .ensure_visible(pick_tile)
      .scroll_transition(Transition::new(120).easing(Easing::Steps(4)))
      .style(move || {
        let n = count.get().clamp(1, SHOWN) as f32;
        Style::new().width(n * PITCH - TILE_GAP)
      });
    let card = Column::new().style(CARD).padding(px(6), px(6)).child(view);
    window(output, Anchors::default(), Margins::default(), card)
      .on_key(move |_cx, event| switcher.key(event))
  });
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn launcher_prepends_calculator_only_for_math() {
    let items = launcher_items("2*(3+4)", Vec::new());
    assert_eq!(items.len(), 1);
    let LaunchItem::Calc(calc) = &items[0] else {
      panic!("expected calculator row");
    };
    assert_eq!(calc.text, "14");
    assert_eq!(format_calc(calc), "= 14");

    let hex_items = launcher_items("=0xff+1", Vec::new());
    let LaunchItem::Calc(hex_calc) = &hex_items[0] else {
      panic!("expected hex calculator row");
    };
    assert_eq!(hex_calc.text, "256");
    assert_eq!(format_calc(hex_calc), "= 256 (0x100)");

    assert!(launcher_items("firefox", Vec::new()).is_empty());
    assert!(launcher_items("2048", Vec::new()).is_empty());
  }
}
