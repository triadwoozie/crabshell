//! Quick settings at the right: the time, the two connection pills, eight
//! round toggles, a level slider and the volume, power profiles, the player
//! and the latest notifications.

use crate::drawers::{self, Drawer};
use crate::home::{art_disc, play_button, skip};
use crate::theme::*;
use crate::{Panel, Shared, State, bar, dots};
use crabshell::prelude::*;
use std::time::{Duration, SystemTime};

pub const W: f32 = 400.0;
pub const FRAME: Style = Style::new()
  .right(10.0)
  .top(crate::bar::HEIGHT + 8.0)
  .width(W)
  .padding(18, 18)
  .radius(32.0)
  .background(CARD)
  .border(1.0, RAISED);
const INNER: f32 = W - 36.0;
/// The gap between the two connection pills.
const PAIR_GAP: f32 = 10.0;

fn round(size: f32, bg: Color) -> Style {
  Style::new()
    .width(size)
    .height(size)
    .radius(size / 2.0)
    .background(bg)
    .transition(FADE)
}

// ------------------------------------------------------------------ header

fn header(cx: &Cx, s: State) -> Row {
  let now = cx.clock(Precision::Minute);
  let circle = |glyph: &'static str, name: &'static str, run: fn(State)| {
    Button::new(icon(glyph, 16, INK))
      .accessible_name(name)
      .style(round(38.0, RAISED))
      .hover_style(Style::new().background(LINE))
      .on_click(move |_| run(s))
  };
  Row::new()
    .align(Align::Center)
    .gap(12)
    .child(dots::clock_text(cx, now, 28.0, INK))
    .child(
      Text::new(move || now.get().strftime("%a %-d %b").to_string().to_uppercase()).style(
        Style::new()
          .font(caps(11.0, 2.2))
          .color(MUTED)
          .padding_top(3),
      ),
    )
    .child(Spacer::new())
    .child(circle("emblem-system-symbolic", "Settings", |s| {
      s.query.set("settings".into());
      s.open(Panel::Launcher);
    }))
    .child(circle("system-shutdown-symbolic", "Power", |s| {
      s.open(Panel::Power)
    }))
}

// ------------------------------------------------------------------- pills

/// Opens `mine` under its pill or slider, or closes it.
fn chevron(
  drawer: Signal<Option<Drawer>>,
  mine: Drawer,
  on: impl Fn() -> bool + 'static,
) -> Button {
  Button::new(
    Icon::new(move || {
      named(if drawer.get() == Some(mine) {
        "pan-up-symbolic"
      } else {
        "pan-down-symbolic"
      })
    })
    .size(12)
    .tint(move || Some(if on() { BLACK } else { MUTED })),
  )
  .accessible_name("More")
  .hover_style(Style::new().background(LINE))
  .on_click(move |_| drawer.update(|d| *d = if *d == Some(mine) { None } else { Some(mine) }))
}

fn pill(
  glyph: impl Fn() -> &'static str + 'static,
  title: impl Fn() -> String + 'static,
  sub: impl Fn() -> String + 'static,
  on: impl Fn() -> bool + Copy + 'static,
  click: impl Fn(&Cx) + 'static,
  drawer: Signal<Option<Drawer>>,
  mine: Drawer,
) -> Button {
  const PILL: f32 = (INNER - PAIR_GAP) / 2.0;
  Button::new(
    Row::new()
      .align(Align::Center)
      .gap(8)
      .style(Style::new().width(PILL - 20.0))
      .child(
        // Never squeezed: a long connection name used to narrow this
        // disc and cut the network glyph inside it.
        Stack::new()
          .style(move || round(42.0, if on() { BLACK } else { CARD }).shrink(0.0))
          .child(
            Icon::new(move || named(glyph()))
              .size(16)
              .tint(INK)
              .style(Style::new().left(13.0).top(13.0)),
          ),
      )
      .child(
        Column::new()
          .gap(1)
          .style(Style::new().grow(1.0).basis(0.0).min_width(0.0))
          .child(Text::new(title).elide(Elide::End).style(move || {
            Style::new()
              .font(medium(15.0))
              .color(if on() { BLACK } else { INK })
          }))
          .child(Text::new(sub).elide(Elide::End).style(move || {
            Style::new()
              .font(caps(9.5, 1.4))
              .color(if on() { FAINT } else { MUTED })
          })),
      )
      // The chevron opens this pill's drawer; the rest of the pill toggles.
      .child(
        chevron(drawer, mine, on).style(
          Style::new()
            .width(20.0)
            .height(28.0)
            .radius(10.0)
            .shrink(0.0),
        ),
      ),
  )
  .style(move || {
    Style::new()
      .width(PILL)
      .height(62.0)
      .radius(31.0)
      .padding(0, 10)
      .background(if on() { INK } else { RAISED })
      .transition(FADE)
  })
  .on_click(click)
}

fn connections(cx: &Cx, drawer: Signal<Option<Drawer>>) -> Row {
  let net = cx.network();
  let (enabled, devices, wifi) = (net.wifi_enabled(), net.devices(), net.wifi_networks());
  let ssid = move || wifi.with(|w| w.iter().find(|w| w.connected).map(|w| w.ssid.clone()));
  let wired = move || {
    devices.with(|d| {
      d.iter()
        .find(|d| d.kind == NetworkKind::Ethernet && d.state == NetworkState::Connected)
        .map(|d| {
          if d.connection.is_empty() {
            d.interface.clone()
          } else {
            d.connection.clone()
          }
        })
    })
  };
  // On a wired desktop with no Wi-Fi link, the first pill is the cable.
  let cable = move || ssid().is_none() && wired().is_some();
  let net_icon = bar::network_icon(cx);
  let first = pill(
    net_icon,
    move || {
      if cable() {
        "Ethernet".into()
      } else {
        "Wi-Fi".into()
      }
    },
    move || {
      if let Some(name) = ssid() {
        name.to_uppercase()
      } else if let Some(w) = wired() {
        w.to_uppercase()
      } else if enabled.get() {
        "ON".into()
      } else {
        "OFF".into()
      }
    },
    move || ssid().is_some() || cable() || enabled.get(),
    move |cx| {
      if !cable() {
        cx.network().set_wifi_enabled(!enabled.get_untracked());
      }
    },
    drawer,
    Drawer::Wifi,
  );
  let bt = cx.bluetooth();
  let (adapters, bt_devices) = (bt.adapters(), bt.devices());
  let powered = move || adapters.with(|a| a.iter().any(|a| a.powered));
  let bt_icon = bar::bluetooth_icon(cx);
  let second = pill(
    bt_icon,
    || "Bluetooth".into(),
    move || {
      if !adapters.with(|a| !a.is_empty()) {
        return "NO ADAPTER".into();
      }
      bt_devices
        .with(|d| {
          d.iter()
            .find(|d| d.connected)
            .map(|d| d.name.to_uppercase())
        })
        .unwrap_or_else(|| if powered() { "ON".into() } else { "OFF".into() })
    },
    powered,
    move |cx| {
      let on = powered();
      if let Some(path) = adapters.with_untracked(|a| a.first().map(|a| a.path.clone())) {
        cx.bluetooth().set_powered(&path, !on);
      }
    },
    drawer,
    Drawer::Bluetooth,
  );
  Row::new().gap(PAIR_GAP as u32).child(first).child(second)
}

// ----------------------------------------------------------------- toggles

fn toggle(
  label: &'static str,
  glyph: impl Fn() -> &'static str + 'static,
  on: impl Fn() -> bool + Copy + 'static,
  works: bool,
  click: impl Fn(&Cx) + 'static,
) -> Column {
  Column::new()
    .align(Align::Center)
    .gap(6)
    .style(Style::new().width(INNER / 4.0))
    .child(
      Button::new(Icon::new(move || named(glyph())).size(18).tint(move || {
        Some(if on() {
          BLACK
        } else if works {
          INK
        } else {
          FAINT
        })
      }))
      .accessible_name(label)
      .enabled(works)
      .style(move || round(54.0, if on() { INK } else { RAISED }))
      .hover_style(Style::new().background(LINE))
      .on_click(click),
    )
    .child(Text::new(label).style(Style::new().font(caps(9.5, 1.6)).color(MUTED)))
}

fn toggles(cx: &Cx, s: State, shown: Memo<bool>) -> Column {
  let net = cx.network();
  let wifi_on = net.wifi_enabled();
  let source = cx.audio().default_source();
  let mic_muted = move || source.with(|m| m.as_ref().is_some_and(|m| m.muted));
  let vpn_active = net.vpn_active();
  let vpn = move || vpn_active.get();
  let bt = cx.bluetooth().adapters();
  let airplane =
    move || !wifi_on.get() && bt.with(|a| !a.is_empty() && a.iter().all(|a| !a.powered));
  Column::new()
    .gap(12)
    .child(
      Row::new()
        .child(toggle(
          "DND",
          move || {
            if s.dnd.get() {
              "notifications-disabled-symbolic"
            } else {
              "preferences-system-notifications-symbolic"
            }
          },
          move || s.dnd.get(),
          true,
          move |_| s.dnd.update(|d| *d = !*d),
        ))
        .child(toggle(
          "NIGHT",
          || "night-light-symbolic",
          || false,
          false,
          |_| {},
        ))
        .child(toggle(
          "AIRPLANE",
          || "airplane-mode-symbolic",
          airplane,
          true,
          move |cx| {
            let on = !airplane();
            cx.network().set_radios_enabled(!on);
            for a in bt.get_untracked() {
              cx.bluetooth().set_powered(&a.path, !on);
            }
          },
        ))
        .child(toggle(
          "CAFFEINE",
          // The screen stays lit. Adwaita has no cup, and its crossed-out
          // night light read as noise at this size.
          || "display-brightness-symbolic",
          move || s.caffeine.get(),
          true,
          move |_| s.caffeine.update(|c| *c = !*c),
        )),
    )
    .child(
      Row::new()
        .child(toggle(
          "MIC",
          move || {
            if mic_muted() {
              "microphone-disabled-symbolic"
            } else {
              "audio-input-microphone-symbolic"
            }
          },
          mic_muted,
          true,
          move |cx| {
            if let Some((name, muted)) =
              source.with_untracked(|m| m.as_ref().map(|m| (m.name.clone(), m.muted)))
            {
              cx.audio().set_source_mute(&name, !muted);
            }
          },
        ))
        .child(toggle(
          "SHOT",
          || "camera-photo-symbolic",
          || false,
          true,
          move |cx| screenshot(cx, s, shown, false),
        ))
        .child(toggle("VPN", || "network-vpn-symbolic", vpn, false, |_| {}))
        .child(toggle(
          "REGION",
          || "selection-mode-symbolic",
          || false,
          true,
          move |cx| screenshot(cx, s, shown, true),
        )),
    )
}

/// Saves the screen, or a region `slurp` picks, to ~/Pictures/Screenshots
/// with `grim` and copies it with `wl-copy` once quick settings has left the screen.
fn screenshot(cx: &Cx, s: State, shown: Memo<bool>, region: bool) {
  s.close();
  const SHOT: &str = r#"d="$HOME/Pictures/Screenshots"
mkdir -p "$d"
f="$d/$(date +%Y-%m-%d_%H-%M-%S).png"
if [ "$1" = region ]; then
  g=$(slurp) || exit 0
  grim -g "$g" "$f"
else
  grim "$f"
fi && wl-copy --type image/png < "$f""#;
  let how = if region { "region" } else { "screen" };
  cx.after_hidden(shown, move |cx| {
    cx.exec_detached(["sh", "-c", SHOT, "sh", how]);
  });
}

// ----------------------------------------------------------------- sliders

/// A tall pill slider: white fill, a dotted track beyond it, an icon at
/// the start and the value at the end.
/// `more`, a button, sits at the track's right end, past the slider.
pub fn level(
  cx: &Cx,
  width: f32,
  value: impl Fn() -> Option<u32> + Copy + 'static,
  send: impl Fn(&Cx, u32) + 'static,
  glyph: impl Fn(f32) -> &'static str + 'static,
  more: Option<Button>,
) -> Stack {
  const H: f32 = 44.0;
  let room = if more.is_some() { 40.0 } else { 0.0 };
  let v = cx.signal(value().unwrap_or(0) as f32);
  cx.effect(move || v.set(value().unwrap_or(0) as f32));
  // Crabshell shows a set at once and passes over its late echoes, so a
  // drag needs no flag to hold the slider still.
  let out = cx.clone();
  cx.effect(move || {
    let now = v.get().round() as u32;
    if untrack(value).is_some_and(|cur| cur != now) {
      send(&out, now);
    }
  });
  let frac = move || v.get() / 100.0;
  let track = Stack::new()
    .style(
      Style::new()
        .width(width)
        .height(H)
        .radius(H / 2.0)
        .background(RAISED)
        .clip(true),
    )
    .child(
      dots::line(|| 0.0, 12.0, FAINT, FAINT).style(
        Style::new()
          .left(H)
          .top(0.0)
          .width(width - room - H - 48.0)
          .height(H),
      ),
    )
    // The fill ends under a white handle as tall as the track, so the
    // white pill always covers the icon, at zero too.
    .child(
      Slider::new(v)
        .range(0.0, 100.0)
        .step(1.0)
        .wheel_step(5.0)
        .style(Style::new().width(width - room).height(H))
        .fill_style(Style::new().background(INK))
        .handle_style(
          Style::new()
            .width(H)
            .height(H)
            .radius(H / 2.0)
            .background(INK),
        ),
    )
    .child(
      Icon::new(move || named(glyph(frac())))
        .size(16)
        .tint(BLACK)
        .style(Style::new().left(14.0).top(14.0)),
    )
    .child(Text::new(move || format!("{:.0}", v.get())).style(move || {
      let full = frac() > 0.9;
      Style::new()
        .right(10.0 + room)
        .top(11.0)
        .padding(2, 8)
        .radius(11.0)
        .background(if full { BLACK } else { RAISED.with_alpha(0.0) })
        .font(caps(11.0, 1.2))
        .color(if full { INK } else { MUTED })
    }));
  match more {
    Some(b) => track.child(
      b.style(
        Style::new()
          .right(6.0)
          .top(6.0)
          .width(32.0)
          .height(32.0)
          .radius(16.0),
      ),
    ),
    None => track,
  }
}

fn sliders(cx: &Cx, drawer: Signal<Option<Drawer>>) -> Column {
  let backlights = cx.brightness().devices();
  let source = cx.audio().default_source();
  let sink = cx.audio().default_sink();
  let has_light = move || backlights.with(|b| !b.is_empty());
  let first = level(
    cx,
    INNER,
    move || {
      if has_light() {
        backlights.with(|b| {
          b.first()
            .map(|b| (b.brightness as u64 * 100 / b.max_brightness.max(1) as u64) as u32)
        })
      } else {
        source.with(|m| m.as_ref().map(|m| m.volume_percent))
      }
    },
    move |cx, p| {
      if let Some((name, max)) =
        backlights.with_untracked(|b| b.first().map(|b| (b.name.clone(), b.max_brightness)))
      {
        cx.brightness()
          .set(&name, (p as u64 * max as u64 / 100) as u32);
      } else if let Some(name) = cx
        .audio()
        .default_source()
        .with_untracked(|m| m.as_ref().map(|m| m.name.clone()))
      {
        cx.audio().set_source_volume(&name, p);
      }
    },
    move |_| {
      if has_light() {
        "display-brightness-symbolic"
      } else {
        "audio-input-microphone-symbolic"
      }
    },
    None,
  );
  let volume = level(
    cx,
    INNER,
    move || sink.with(|s| s.as_ref().map(|s| s.volume_percent)),
    |cx, p| {
      if let Some(name) = cx
        .audio()
        .default_sink()
        .with_untracked(|s| s.as_ref().map(|s| s.name.clone()))
      {
        cx.audio().set_sink_volume(&name, p);
      }
    },
    |f| match f {
      f if f <= 0.0 => "audio-volume-muted-symbolic",
      f if f < 0.34 => "audio-volume-low-symbolic",
      f if f < 0.67 => "audio-volume-medium-symbolic",
      _ => "audio-volume-high-symbolic",
    },
    Some(chevron(drawer, Drawer::Audio, || false)),
  );
  Column::new().gap(10).child(first).child(volume)
}

// ----------------------------------------------------------------- profile

fn profiles(cx: &Cx) -> Row {
  let pp = cx.power_profiles();
  let (active, available) = (pp.active(), pp.available());
  let seg = move |p: PowerProfile, label: &'static str, glyph: &'static str| {
    let on = move || active.get() == Some(p);
    Button::new(
      Row::new()
        .gap(7)
        .align(Align::Center)
        .child(
          Icon::new(glyph)
            .size(16)
            .tint(move || Some(if on() { BLACK } else { MUTED })),
        )
        .child(Text::new(label).style(move || {
          Style::new()
            .font(caps(10.5, 1.8))
            .color(if on() { BLACK } else { MUTED })
        })),
    )
    .visible(move || available.with(|a| a.contains(&p)))
    .style(move || {
      Style::new()
        .grow(1.0)
        .height(36.0)
        .radius(18.0)
        .background(if on() { INK } else { RAISED.with_alpha(0.0) })
        .transition(FADE)
    })
    .hover_style(Style::new().background(LINE))
    .on_click(move |cx| cx.power_profiles().set(p))
  };
  // Nothing sets a profile without power-profiles-daemon.
  Row::new()
    .visible(move || available.with(|a| !a.is_empty()))
    .gap(4)
    .style(
      Style::new()
        .width(INNER)
        .padding(3, 3)
        .radius(21.0)
        .background(RAISED),
    )
    .child(seg(
      PowerProfile::PowerSaver,
      "ECO",
      "power-profile-power-saver-symbolic",
    ))
    .child(seg(
      PowerProfile::Balanced,
      "BAL",
      "power-profile-balanced-symbolic",
    ))
    .child(seg(
      PowerProfile::Performance,
      "MAX",
      "power-profile-performance-symbolic",
    ))
}

// ------------------------------------------------------------------- media

fn media(sh: Shared) -> Row {
  let p = sh.player;
  Row::new()
    .align(Align::Center)
    .gap(10)
    .style(
      Style::new()
        .width(INNER)
        .height(66.0)
        .radius(24.0)
        .background(RAISED)
        .padding(0, 12),
    )
    .child(art_disc(sh.art, 46.0))
    .child(
      Column::new()
        .style(Style::new().grow(1.0).basis(0.0).min_width(0.0))
        .child(
          Text::new(move || {
            p.with(|p| {
              p.as_ref()
                .map_or("Nothing playing".into(), |p| p.title.clone())
            })
          })
          .elide(Elide::End)
          .style(Style::new().font(medium(14.5)).color(INK)),
        )
        .child(
          Text::new(move || p.with(|p| p.as_ref().map_or(String::new(), |p| p.artists.join(", "))))
            .elide(Elide::End)
            .style(Style::new().font(sans(12.5)).color(MUTED)),
        ),
    )
    .child(skip(p, false))
    .child(play_button(p, 38.0))
    .child(skip(p, true))
}

// ----------------------------------------------------------- notifications

pub fn age(received: SystemTime) -> String {
  let m = SystemTime::now()
    .duration_since(received)
    .unwrap_or(Duration::ZERO)
    .as_secs()
    / 60;
  match m {
    0 => "NOW".into(),
    1..=59 => format!("{m} MIN"),
    60..=1439 => format!("{} H", m / 60),
    _ => format!("{} D", m / 1440),
  }
}

pub fn note_card(cx: &Cx, n: Memo<Notification>) -> Button {
  let tick = cx.clock(Precision::Minute);
  let icons = cx.clone();
  let glyph = move || {
    n.with(|n| icons.app_icon(&n.app_icon, 16))
      .unwrap_or_else(|| named("preferences-system-notifications-symbolic"))
  };
  Button::new(
    Row::new()
      .align(Align::Center)
      .gap(12)
      .style(Style::new().width(INNER - 24.0))
      .child(
        Stack::new().style(round(32.0, CARD).shrink(0.0)).child(
          Icon::new(glyph)
            .size(16)
            .tint(INK)
            .style(Style::new().left(8.0).top(8.0)),
        ),
      )
      .child(
        Column::new()
          .gap(2)
          .style(Style::new().grow(1.0).basis(0.0).min_width(0.0))
          .child(
            Text::new(move || {
              tick.get();
              n.with(|n| format!("{} · {}", n.app_name.to_uppercase(), age(n.received)))
            })
            .elide(Elide::End)
            .style(Style::new().font(caps(9.5, 1.6)).color(MUTED)),
          )
          .child(
            Text::new(move || {
              n.with(|n| {
                if n.body.is_empty() {
                  n.summary.clone()
                } else {
                  n.body.clone()
                }
              })
            })
            .elide(Elide::End)
            .style(Style::new().font(sans(13.5)).color(INK)),
          ),
      ),
  )
  .style(
    Style::new()
      .width(INNER)
      .height(54.0)
      .radius(22.0)
      .background(RAISED)
      .padding(0, 12),
  )
  .hover_style(Style::new().background(LINE))
  .on_click(move |cx| {
    let (id, has_default) =
      n.with_untracked(|n| (n.id, n.actions.iter().any(|(k, _)| k == "default")));
    if has_default {
      cx.notifications().invoke(id, "default");
    } else {
      cx.notifications().dismiss(id);
    }
  })
  .on_middle_click(move |cx| cx.notifications().dismiss(n.with_untracked(|n| n.id)))
}

fn notifications(cx: &Cx, s: State) -> Column {
  let list = cx.notifications().list();
  Column::new()
    .gap(8)
    .child(
      Row::new()
        .align(Align::Center)
        .style(Style::new().width(INNER).padding(0, 4))
        // The whole history is in the notification center.
        .child(
          Button::new(
            Text::new(move || format!("NOTIFICATIONS · {} ›", list.with(Vec::len)))
              .style(LABEL.font(caps(10.5, 2.0))),
          )
          .accessible_name("Notification center")
          .on_click(move |_| s.open(Panel::Notifs)),
        )
        .child(Spacer::new())
        .child(
          Button::new(Text::new("CLEAR ALL").style(Style::new().font(caps(10.5, 2.0)).color(INK)))
            .visible(move || list.with(|l| !l.is_empty()))
            .on_click(|cx| cx.notifications().clear()),
        ),
    )
    .child(
      Text::new("Nothing new.")
        .style(Style::new().font(sans(13.5)).color(FAINT).padding(10, 4))
        .visible(move || list.with(Vec::is_empty)),
    )
    .child(
      Column::new()
        .gap(8)
        .children_keyed(
          move || list.with(|l| l.iter().rev().take(3).cloned().collect::<Vec<_>>()),
          |n: &Notification| n.id,
          note_card,
        )
        .exit(Duration::from_millis(200))
        .displaced(Transition::new(220)),
    )
}

const DEMO: [(&str, &str, &str); 3] = [
  ("Messages", "Mika", "on my way"),
  ("Messages", "Mika", "see you at eight"),
  ("Messages", "Ren", "sent a photo"),
];

pub fn demo_notifications(cx: &Cx) {
  for (app, summary, body) in DEMO {
    cx.exec_detached([
      "gdbus",
      "call",
      "--session",
      "--dest",
      "org.freedesktop.Notifications",
      "--object-path",
      "/org/freedesktop/Notifications",
      "--method",
      "org.freedesktop.Notifications.Notify",
      app,
      "0",
      "mail-unread-symbolic",
      summary,
      body,
      "[]",
      "{}",
      "0",
    ]);
  }
}

pub fn clear_demo(cx: &Cx) -> usize {
  let n = cx.notifications();
  let ids: Vec<u32> = n.list().with_untracked(|l| {
    l.iter()
      .filter(|x| {
        DEMO
          .iter()
          .any(|(a, s, b)| x.app_name == *a && x.summary == *s && x.body == *b)
      })
      .map(|x| x.id)
      .collect()
  });
  for id in &ids {
    n.dismiss(*id);
  }
  ids.len()
}

pub fn panel(cx: &Cx, s: State, sh: Shared, shown: Memo<bool>) -> Column {
  let drawer = cx.signal(None::<Drawer>);
  cx.effect(move || {
    if !s.is(Panel::Quick) {
      drawer.set(None);
    }
  });
  let open = move |d| move || s.is(Panel::Quick) && drawer.get() == Some(d);
  Column::new()
    .gap(14)
    .child(header(cx, s))
    .child(connections(cx, drawer))
    .child(drawers::wifi(cx, INNER, open(Drawer::Wifi)).visible(open(Drawer::Wifi)))
    .child(drawers::bluetooth(cx, INNER, open(Drawer::Bluetooth)).visible(open(Drawer::Bluetooth)))
    .child(toggles(cx, s, shown))
    .child(sliders(cx, drawer))
    .child(drawers::audio(cx, INNER).visible(open(Drawer::Audio)))
    .child(profiles(cx))
    .child(media(sh))
    // An open drawer takes the room; the center has them all.
    .child(notifications(cx, s).visible(move || drawer.get().is_none()))
}
