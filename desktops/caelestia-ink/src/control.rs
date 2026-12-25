//! The control center: a drawer out of the bar beside its status pill,
//! with the network, Bluetooth, volume, brightness and power profile.

use crate::shape::BAR;
use crate::theme::*;
use crate::{Motion, State};
use crabshell::prelude::*;
use std::collections::HashSet;

/// The drawer's width beside the bar.
pub const BODY: f32 = 340.0;
/// How far the drawer's bottom sits above the screen's: level with the
/// bottom of the bar's status pill.
pub const BOTTOM: f32 = 64.0;
const PAD: f32 = 14.0;
/// The page scrolls past this height, which keeps the drawer on a 1080 px
/// screen.
const MAX_H: f32 = 940.0;
const INNER: f32 = BODY - 2.0 * PAD;
const ROW: f32 = 48.0;
const WIFI_SHOWN: usize = 4;
const BT_SHOWN: usize = 3;
/// New devices a Bluetooth scan lists.
const FOUND_SHOWN: usize = 4;
const CLEAR: Color = Color::rgba(0, 0, 0, 0);

/// The box stays put beside the bar and the page slides out of the bar
/// inside it, its bottom held still while the box changes height.
pub fn drawer(cx: &Cx, s: State, m: Motion, size: Signal<Size>) -> Button {
  let alive = cx.memo(move || s.cc.get() || m.cc.get() > 0.001);
  Button::new(
    Column::new()
      .style(move || {
        let p = m.cc.get();
        // The button centers the page; this keeps its bottom on the box's.
        let dy = (m.cc_h.get() - height(size.get())) / 2.0;
        Style::new()
          .width(BODY)
          .shrink(0.0)
          .translate(-(1.0 - p) * BODY, dy)
          .opacity((p * 1.4 - 0.2).clamp(0.0, 1.0))
      })
      .child_when(move || alive.get(), move |cx| page(cx, s, size, alive)),
  )
  .cursor(CursorShape::Default)
  .style(move || {
    let (_, h) = m.size.get();
    let ch = m.cc_h.get();
    Style::new()
      .left(BAR)
      .top(h - BOTTOM - ch)
      .width(BODY)
      .height(ch)
      .clip(true)
  })
  .visible(move || alive.get())
}

/// The drawer's height for a page of `size`.
pub fn height(size: Size) -> f32 {
  size.height.min(MAX_H)
}

fn page(cx: &Cx, s: State, size: Signal<Size>, alive: Memo<bool>) -> ScrollView {
  ScrollView::new(
    Column::new()
      .gap(12)
      .padding(PAD as u32, PAD as u32)
      .style(Style::new().width(BODY))
      .measured(size)
      .child(network(cx))
      .child(bluetooth(cx, s))
      .child(divider())
      .child(volume(cx))
      .child(outputs(cx))
      .child(microphone(cx))
      .child(apps(cx))
      .child(brightness(cx))
      .child(profiles(cx))
      .child(divider())
      .child(screenshot(s, alive)),
  )
  .style(move || Style::new().width(BODY).height(height(size.get())))
}

fn divider() -> Row {
  Row::new().style(Style::new().width(INNER).height(1.0).background(DIVIDER))
}

fn header(title: &'static str, extra: impl Widget + 'static) -> Row {
  Row::new()
    .align(Align::Center)
    .style(Style::new().width(INNER).height(28.0))
    .child(Text::new(title).style(Style::new().grow(1.0).font(medium(15.0)).color(INK)))
    .child(extra)
}

/// An on/off switch for a section's header.
pub fn switch(
  name: &'static str,
  on: impl Fn() -> bool + Copy + 'static,
  flip: impl Fn(&Cx, bool) + 'static,
) -> Button {
  Button::new(Row::new().style(move || {
    Style::new()
      .width(16.0)
      .height(16.0)
      .radius(8.0)
      .background(if on() { ON_ACCENT } else { MUTED })
      .translate(if on() { 9.0 } else { -9.0 }, 0.0)
      .transition(FADE)
  }))
  .accessible_name(name)
  .style(move || {
    Style::new()
      .width(44.0)
      .height(24.0)
      .radius(12.0)
      .background(if on() { ACCENT } else { PILL })
      .transition(FADE)
  })
  .on_click(move |cx| flip(cx, !on()))
}

/// A network or device: its icon, name and state, tinted while in use.
fn entry(
  glyph: impl Fn() -> &'static str + 'static,
  title: impl Fn() -> String + 'static,
  detail: impl Fn() -> String + 'static,
  on: impl Fn() -> bool + Copy + 'static,
) -> Button {
  const TEXT_W: f32 = INNER - 20.0 - 20.0 - 12.0;
  Button::new(
    Row::new()
      .align(Align::Center)
      .gap(12)
      .style(Style::new().width(INNER - 20.0))
      .child(
        Icon::new(move || named(glyph()))
          .size(20)
          .tint(move || Some(if on() { ACCENT } else { INK })),
      )
      .child(
        Column::new()
          .gap(1)
          .child(
            Text::new(title)
              .elide(Elide::End)
              .style(Style::new().font(sans(14.0)).color(INK).max_width(TEXT_W)),
          )
          .child(
            Text::new(detail)
              .elide(Elide::End)
              .style(Style::new().font(sans(12.0)).color(MUTED).max_width(TEXT_W)),
          ),
      ),
  )
  .style(move || {
    Style::new()
      .height(ROW)
      .padding(0, 10)
      .radius(16.0)
      .background(if on() { SELECTED } else { CLEAR })
      .transition(FADE)
  })
  .hover_style(Style::new().background(CARD))
}

// ------------------------------------------------------------------ network

fn wired_detail(d: &NetworkDevice) -> String {
  match d.state {
    NetworkState::Connected if d.link_speed > 0 => format!("Connected · {} Mb/s", d.link_speed),
    NetworkState::Connected => "Connected".into(),
    NetworkState::Connecting => "Connecting…".into(),
    NetworkState::Disconnecting => "Disconnecting…".into(),
    _ if !d.has_link => "Cable unplugged".into(),
    _ => "Disconnected".into(),
  }
}

fn strength(w: &WifiNetwork) -> &'static str {
  match w.strength {
    75.. => "network-wireless-signal-excellent-symbolic",
    50.. => "network-wireless-signal-good-symbolic",
    25.. => "network-wireless-signal-ok-symbolic",
    _ => "network-wireless-signal-weak-symbolic",
  }
}

/// Ethernet devices, then the nearest Wi-Fi networks, the connected one
/// first. A click connects or disconnects.
fn network(cx: &Cx) -> Column {
  let net = cx.network();
  // Scans every 10 s while the drawer is open.
  net.scanner();
  let (devices, wifi, enabled) = (net.devices(), net.wifi_networks(), net.wifi_enabled());
  let saved = net.saved_connections();
  let has_wifi = cx.memo(move || devices.with(|d| d.iter().any(|d| d.kind == NetworkKind::Wifi)));
  let wired = cx.memo(move || {
    devices.with(|d| {
      d.iter()
        .filter(|d| d.kind == NetworkKind::Ethernet)
        .cloned()
        .collect::<Vec<_>>()
    })
  });
  let nearby = cx.memo(move || {
    if !enabled.get() {
      return vec![];
    }
    let mut seen = HashSet::new();
    let mut all: Vec<WifiNetwork> = wifi.with(|w| {
      w.iter()
        .filter(|n| !n.ssid.is_empty() && seen.insert(n.ssid.clone()))
        .cloned()
        .collect()
    });
    all.sort_by_key(|n| !n.connected);
    all.truncate(WIFI_SHOWN);
    all
  });
  let known = move |ssid: &str| saved.with(|s| s.iter().any(|c| c.ssid.as_deref() == Some(ssid)));
  // The network whose password pill is open, and the one last joined.
  let asking = cx.signal(None::<String>);
  let tried = cx.signal(None::<String>);
  // Why joining `w` failed, while it is the one last tried.
  let failure = move |w: &WifiNetwork| {
    if w.connected || tried.with(|t| t.as_deref() != Some(w.ssid.as_str())) {
      return None;
    }
    devices.with(|d| {
      d.iter()
        .find(|d| d.path == w.device)
        .and_then(|d| d.fail_reason)
    })
  };
  Column::new()
    .gap(4)
    .child(header(
      "Network",
      switch(
        "Wi-Fi",
        move || enabled.get(),
        |cx, on| cx.network().set_wifi_enabled(on),
      )
      .visible(move || has_wifi.get()),
    ))
    .children_keyed(
      move || wired.get(),
      |d: &NetworkDevice| d.path.clone(),
      |_cx, dev| {
        let on = move || dev.with(|d| d.state == NetworkState::Connected);
        entry(
          || "network-wired-symbolic",
          move || dev.with(|d| format!("Ethernet · {}", d.interface)),
          move || dev.with(wired_detail),
          on,
        )
        .on_click(move |cx| {
          let d = dev.get();
          if matches!(d.state, NetworkState::Connected | NetworkState::Connecting) {
            cx.network().disconnect(&d.path);
          } else {
            cx.network().connect_device(&d.path);
          }
        })
      },
    )
    .children_keyed(
      move || nearby.get(),
      |w: &WifiNetwork| w.ssid.clone(),
      move |cx, net| {
        let on = move || net.with(|w| w.connected);
        let password = cx.signal(String::new());
        let open = move || net.with(|w| asking.with(|a| a.as_deref() == Some(w.ssid.as_str())));
        let join = move |cx: &Cx, pw: Option<&str>| {
          let w = net.get();
          tried.set(Some(w.ssid.clone()));
          asking.set(None);
          password.set(String::new());
          cx.network().connect(&w, pw);
        };
        let row = entry(
          move || net.with(strength),
          move || net.with(|w| w.ssid.clone()),
          move || {
            net.with(|w| match failure(w) {
              Some(reason) => fail_text(reason).into(),
              None if w.connected => "Connected".into(),
              None if known(&w.ssid) => "Saved".into(),
              None if w.secured => "Secured".into(),
              None => "Open".into(),
            })
          },
          on,
        )
        .on_click(move |cx| {
          let w = net.get();
          let wrong = matches!(
            failure(&w),
            Some(ConnectionFailReason::NoSecrets | ConnectionFailReason::WifiAuthTimeout)
          );
          if w.connected {
            cx.network().disconnect(&w.device);
          } else if w.secured && (!known(&w.ssid) || wrong) {
            // A secured network with no saved password, or a wrong
            // one, asks for it.
            asking.set((!open()).then_some(w.ssid));
          } else {
            join(cx, None);
          }
        });
        let pill = Row::new()
          .align(Align::Center)
          .gap(8)
          .padding(0, 14)
          .style(
            Style::new()
              .width(INNER)
              .height(38.0)
              .radius(19.0)
              .background(CARD),
          )
          .child(icon("dialog-password-symbolic", 16, MUTED))
          .child(
            TextInput::new(password)
              .password(true)
              .max_length(Some(63))
              .placeholder("Password")
              .focus(open)
              .on_accept(move |cx, pw| {
                if !pw.is_empty() {
                  join(cx, Some(pw));
                }
              })
              .style(Style::new().grow(1.0).font(sans(14.0)).color(INK)),
          )
          .visible(open);
        Column::new().gap(4).child(row).child(pill)
      },
    )
}

/// What went wrong joining a network, in a few words.
fn fail_text(reason: ConnectionFailReason) -> &'static str {
  match reason {
    ConnectionFailReason::NoSecrets => "Needs a password",
    ConnectionFailReason::WifiAuthTimeout => "Wrong password?",
    ConnectionFailReason::WifiNetworkLost => "Out of range",
    ConnectionFailReason::WifiClientDisconnected => "Dropped while joining",
    _ => "Couldn't connect",
  }
}

// ---------------------------------------------------------------- bluetooth

/// The adapter's power and its paired devices, connected first, and a scan
/// that lists new devices to pair. Hidden without an adapter.
fn bluetooth(cx: &Cx, s: State) -> Column {
  let bt = cx.bluetooth();
  let (adapters, devices) = (bt.adapters(), bt.devices());
  let adapter = cx.memo(move || adapters.with(|a| a.first().cloned()));
  let powered = move || adapter.with(|a| a.as_ref().is_some_and(|a| a.powered));
  let scanning = cx.signal(false);
  let paired = cx.memo(move || {
    if !powered() {
      return vec![];
    }
    let mut all: Vec<BluetoothDevice> =
      devices.with(|d| d.iter().filter(|d| d.paired).cloned().collect());
    all.sort_by_key(|d| !d.connected);
    all.truncate(BT_SHOWN);
    all
  });
  let discovering = move || adapter.with(|a| a.as_ref().is_some_and(|a| a.discovering));
  let found = cx.memo(move || {
    if !powered() || !(scanning.get() || discovering()) {
      return vec![];
    }
    devices.with(|d| {
      d.iter()
        .filter(|d| !d.paired && !d.name.is_empty())
        .take(FOUND_SHOWN)
        .cloned()
        .collect::<Vec<_>>()
    })
  });
  let scan = Button::new(
    Icon::new("system-search-symbolic")
      .size(16)
      .tint(move || Some(if scanning.get() { ACCENT } else { INK })),
  )
  .accessible_name("Find devices")
  .style(move || {
    Style::new()
      .padding(4, 4)
      .radius(12.0)
      .background(if scanning.get() { BLUSH } else { CLEAR })
      .transition(FADE)
  })
  .hover_style(Style::new().background(HOVER))
  .visible(powered)
  .on_click(move |_| scanning.update(|on| *on = !*on));
  let top = Stack::new()
    .child(header(
      "Bluetooth",
      Row::new()
        .gap(8)
        .align(Align::Center)
        .child(scan)
        .child(switch("Bluetooth", powered, move |cx, on| {
          if !on {
            scanning.set(false);
          }
          if let Some(a) = adapter.get_untracked() {
            cx.bluetooth().set_powered(&a.path, on);
          }
        })),
    ))
    // Scoped discovery stops automatically when toggled off or when the drawer closes.
    .child_when(
      move || s.cc.get() && scanning.get() && powered(),
      |cx| {
        cx.bluetooth().discovery();
        Row::new()
      },
    );
  Column::new()
    .gap(4)
    .visible(move || adapter.with(Option::is_some))
    .child(top)
    .children_keyed(
      move || paired.get(),
      |d: &BluetoothDevice| d.path.clone(),
      |_cx, dev| {
        let on = move || dev.with(|d| d.connected);
        entry(
          || "bluetooth-symbolic",
          move || dev.with(|d| d.name.clone()),
          move || {
            dev.with(|d| match (d.connected, d.battery) {
              (true, Some(b)) => format!("Connected · {b}%"),
              (true, None) => "Connected".into(),
              _ => "Paired".into(),
            })
          },
          on,
        )
        .on_click(move |cx| {
          let d = dev.get();
          if d.connected {
            cx.bluetooth().disconnect(&d.path);
          } else {
            cx.bluetooth().connect(&d.path);
          }
        })
      },
    )
    .children_keyed(
      move || found.get(),
      |d: &BluetoothDevice| d.path.clone(),
      |_cx, dev| {
        entry(
          || "bluetooth-symbolic",
          move || dev.with(|d| d.name.clone()),
          || "New · click to pair".into(),
          || false,
        )
        .on_click(move |cx| cx.bluetooth().pair(&dev.with(|d| d.path.clone())))
      },
    )
}

// ------------------------------------------------------------------- levels

/// A percentage slider with an icon button before it. It follows the outside
/// value and sends only real changes back, as the volume OSD does.
fn level(
  cx: &Cx,
  name: &'static str,
  value: impl Fn() -> Option<u32> + Copy + 'static,
  send: impl Fn(&Cx, u32) + 'static,
  glyph: impl Fn(u32) -> IconSource + 'static,
  press: impl Fn(&Cx) + 'static,
) -> Row {
  let v = cx.signal(value().unwrap_or(0) as f32);
  cx.effect(move || v.set(value().unwrap_or(0) as f32));
  let source = cx.memo(move || glyph(v.get().round() as u32));
  let out = cx.clone();
  cx.effect(move || {
    let now = v.get().round() as u32;
    if untrack(value).is_some_and(|cur| cur != now) {
      send(&out, now);
    }
  });
  Row::new()
    .align(Align::Center)
    .gap(10)
    .style(Style::new().width(INNER).height(36.0))
    .child(
      Button::new(
        Icon::new(move || source.get())
          .size(18)
          // A program's own icon keeps its colors.
          .tint(move || {
            source
              .with(|g| matches!(g, IconSource::Name(n) if n.ends_with("-symbolic")))
              .then_some(INK)
          }),
      )
      .accessible_name(name)
      .style(Style::new().padding(7, 7).radius(14.0).background(PILL))
      .hover_style(Style::new().background(BLUSH))
      .on_click(press),
    )
    .child(
      Slider::new(v)
        .range(0.0, 100.0)
        .step(1.0)
        .wheel_step(5.0)
        .style(
          Style::new()
            .grow(1.0)
            .height(12.0)
            .radius(6.0)
            .background(PILL),
        )
        .fill_style(Style::new().radius(6.0).background(UMBER))
        .handle_style(
          Style::new()
            .width(20.0)
            .height(20.0)
            .radius(10.0)
            .background(ACCENT_DEEP),
        ),
    )
    .child(
      Text::new(move || format!("{}%", v.get().round())).style(
        Style::new()
          .width(40.0)
          .text_align(TextAlign::End)
          .font(mono(13.0))
          .color(MUTED),
      ),
    )
}

fn volume(cx: &Cx) -> Row {
  let sink = cx.audio().default_sink();
  let muted = move || sink.with(|s| s.as_ref().is_some_and(|s| s.muted));
  level(
    cx,
    "Mute",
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
    move |p| named(speaker(muted(), p)),
    |cx| cx.audio().toggle_mute(),
  )
}

fn speaker(muted: bool, percent: u32) -> &'static str {
  match (muted, percent) {
    (true, _) | (_, 0) => "audio-volume-muted-symbolic",
    (_, ..34) => "audio-volume-low-symbolic",
    (_, ..67) => "audio-volume-medium-symbolic",
    _ => "audio-volume-high-symbolic",
  }
}

/// The outputs to play through, when there is more than one; a click makes
/// one the default.
fn outputs(cx: &Cx) -> Column {
  let audio = cx.audio();
  let (sinks, default) = (audio.sinks(), audio.default_sink());
  Column::new()
    .gap(2)
    .visible(move || sinks.with(|s| s.len() > 1))
    .children_keyed(
      move || sinks.get(),
      |n: &AudioNode| n.name.clone(),
      move |_cx, sink| {
        let on = move || {
          let name = sink.with(|n| n.name.clone());
          default.with(|d| d.as_ref().is_some_and(|d| d.name == name))
        };
        Button::new(
          Row::new()
            .gap(10)
            .align(Align::Center)
            .style(Style::new().width(INNER - 20.0))
            .child(
              Icon::new("audio-speakers-symbolic")
                .size(16)
                .tint(move || Some(if on() { ACCENT } else { MUTED })),
            )
            .child(
              Text::new(move || sink.with(|n| n.description.clone()))
                .elide(Elide::End)
                .style(move || {
                  Style::new()
                    .font(sans(13.0))
                    .color(if on() { INK } else { MUTED })
                    .max_width(INNER - 46.0)
                }),
            ),
        )
        .style(move || {
          Style::new()
            .width(INNER)
            .height(32.0)
            .padding(0, 10)
            .radius(12.0)
            .background(if on() { SELECTED } else { CLEAR })
            .transition(FADE)
        })
        .hover_style(Style::new().background(CARD))
        .on_click(move |cx| cx.audio().set_default_sink(&sink.with(|n| n.name.clone())))
      },
    )
}

/// The default microphone's level; the icon mutes it. Hidden without one.
fn microphone(cx: &Cx) -> Row {
  let source = cx.audio().default_source();
  let muted = move || source.with(|s| s.as_ref().is_some_and(|s| s.muted));
  let name = move || source.with_untracked(|s| s.as_ref().map(|s| s.name.clone()));
  level(
    cx,
    "Mute the microphone",
    move || source.with(|s| s.as_ref().map(|s| s.volume_percent)),
    move |cx, p| {
      if let Some(name) = name() {
        cx.audio().set_source_volume(&name, p);
      }
    },
    move |p| {
      named(if muted() || p == 0 {
        "microphone-sensitivity-muted-symbolic"
      } else {
        "audio-input-microphone-symbolic"
      })
    },
    move |cx| {
      if let Some(name) = name() {
        cx.audio().set_source_mute(&name, !muted());
      }
    },
  )
  .visible(move || source.with(Option::is_some))
}

/// A level for each program playing sound, under its name; its icon mutes it.
fn apps(cx: &Cx) -> Column {
  let streams = cx.audio().streams();
  Column::new()
    .gap(6)
    .visible(move || streams.with(|s| !s.is_empty()))
    .child(header("Apps", Row::new()))
    .children_keyed(
      move || streams.get(),
      |st: &AudioStream| st.index,
      |cx, stream| {
        let index = stream.with_untracked(|st| st.index);
        let muted = move || stream.with(|st| st.muted);
        let icons = cx.clone();
        Column::new()
          .gap(2)
          .child(
            Text::new(move || {
              stream.with(|st| {
                if st.app_name.is_empty() {
                  st.title.clone()
                } else {
                  st.app_name.clone()
                }
              })
            })
            .elide(Elide::End)
            .style(CAPTION.font(sans(12.0)).max_width(INNER)),
          )
          .child(level(
            cx,
            "Mute this program",
            move || stream.with(|st| Some(st.volume_percent)),
            move |cx, p| cx.audio().set_stream_volume(index, p),
            move |p| {
              if muted() || p == 0 {
                return named(speaker(true, p));
              }
              let id = stream.with(|st| {
                if st.icon_name.is_empty() {
                  st.app_name.to_lowercase()
                } else {
                  st.icon_name.clone()
                }
              });
              icons
                .app_icon(&id, 18)
                .unwrap_or_else(|| named("audio-x-generic-symbolic"))
            },
            move |cx| cx.audio().set_stream_mute(index, !muted()),
          ))
      },
    )
}

/// The first backlight, as a percentage. Hidden without one, as on a desktop
/// monitor.
fn brightness(cx: &Cx) -> Row {
  let light = crate::side::backlight(cx);
  level(
    cx,
    "Brightness",
    move || light().map(|l| l.1),
    move |cx, p| {
      if let Some((name, _, max)) = untrack(light) {
        cx.brightness().set(&name, (p * max + 50) / 100);
      }
    },
    |_| named("display-brightness-symbolic"),
    |_| {},
  )
  .visible(move || light().is_some())
}

// ------------------------------------------------------------ power profile

const PROFILES: [(PowerProfile, &str, &str); 3] = [
  (
    PowerProfile::PowerSaver,
    "power-profile-power-saver-symbolic",
    "Power saver",
  ),
  (
    PowerProfile::Balanced,
    "power-profile-balanced-symbolic",
    "Balanced",
  ),
  (
    PowerProfile::Performance,
    "power-profile-performance-symbolic",
    "Performance",
  ),
];

/// The profiles power-profiles-daemon offers. Hidden without it.
fn profiles(cx: &Cx) -> Column {
  let pp = cx.power_profiles();
  let (active, available) = (pp.active(), pp.available());
  let current = move || {
    PROFILES
      .iter()
      .find(|p| Some(p.0) == active.get())
      .map_or("", |p| p.2)
  };
  let mut row = Row::new().gap(6);
  for (profile, glyph, name) in PROFILES {
    let on = move || active.get() == Some(profile);
    row = row.child(
      Button::new(
        Icon::new(glyph)
          .size(18)
          .tint(move || Some(if on() { ACCENT } else { INK })),
      )
      .accessible_name(name)
      .style(move || {
        Style::new()
          .width((INNER - 12.0) / 3.0)
          .height(36.0)
          .radius(18.0)
          .background(if on() { BLUSH } else { CARD })
          .transition(FADE)
      })
      .hover_style(Style::new().background(HOVER))
      .visible(move || available.with(|a| a.contains(&profile)))
      .on_click(move |cx| cx.power_profiles().set(profile)),
    );
  }
  Column::new()
    .gap(6)
    .visible(move || available.with(|a| !a.is_empty()))
    .child(header(
      "Power profile",
      Text::new(move || current().to_string()).style(CAPTION),
    ))
    .child(row)
}

// --------------------------------------------------------------- screenshot

/// Where screenshots go; each is copied to the clipboard too.
const SHOT: &str = r#"dir="$(xdg-user-dir PICTURES 2>/dev/null || echo "$HOME/Pictures")/Screenshots"
mkdir -p "$dir" && f="$dir/Screenshot_$(date +%Y-%m-%d_%H-%M-%S).png""#;

fn shoot(s: State, alive: Memo<bool>, region: bool) -> impl Fn(&Cx) + 'static {
  move |cx| {
    s.close_all();
    let grab = if region {
      r#"g="$(slurp)" || exit 0; grim -g "$g" "$f""#
    } else {
      r#"grim "$f""#
    };
    let script = format!("{SHOT}\n{grab} && wl-copy --type image/png < \"$f\"");
    cx.after_hidden(alive, move |cx| {
      cx.exec_detached(["sh", "-c", script.as_str()]);
    });
  }
}

/// Full screen or a region picked with slurp, saved under
/// ~/Pictures/Screenshots and copied.
fn screenshot(s: State, alive: Memo<bool>) -> Column {
  let pill = |glyph: &'static str, name: &'static str, region: bool| {
    Button::new(
      Row::new()
        .gap(8)
        .align(Align::Center)
        .child(icon(glyph, 16, INK))
        .child(Text::new(name).style(Style::new().font(sans(13.0)).color(INK))),
    )
    .style(
      Style::new()
        .width((INNER - 6.0) / 2.0)
        .height(36.0)
        .radius(18.0)
        .background(CARD)
        .transition(FADE),
    )
    .hover_style(Style::new().background(HOVER))
    .on_click(shoot(s, alive, region))
  };
  Column::new()
    .gap(6)
    .child(header("Screenshot", Row::new()))
    .child(
      Row::new()
        .gap(6)
        .child(pill("view-fullscreen-symbolic", "Screen", false))
        .child(pill("selection-mode-symbolic", "Region", true)),
    )
}
