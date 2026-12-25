//! Quick settings' drawers, opened by the chevrons: the Wi-Fi networks with a
//! password field, the Bluetooth devices with discovery, and the sound's
//! outputs, microphone and apps. Each lists rows in a scrolling column;
//! scanning and discovery run only while its drawer is open.

use crate::data;
use crate::quick::level;
use crate::theme::*;
use crabshell::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drawer {
  Wifi,
  Bluetooth,
  Audio,
}

const ROW: f32 = 50.0;
/// The tallest a drawer's list grows before it scrolls.
const LIST_MAX: f32 = 5.0 * ROW;

/// One row: a leading mark, a title and a caption. `on` turns it white.
fn row(
  lead: impl Widget,
  title: impl Fn() -> String + 'static,
  sub: impl Fn() -> String + 'static,
  on: impl Fn() -> bool + Copy + 'static,
  width: f32,
  click: impl Fn(&Cx) + 'static,
) -> Button {
  Button::new(
    Row::new()
      .align(Align::Center)
      .gap(12)
      .style(Style::new().width(width - 28.0))
      .child(lead)
      .child(Text::new(title).elide(Elide::End).style(move || {
        Style::new()
          .grow(1.0)
          .basis(0.0)
          .min_width(0.0)
          .font(medium(14.0))
          .color(if on() { BLACK } else { INK })
      }))
      .child(Text::new(sub).style(move || {
        Style::new()
          .shrink(0.0)
          .font(caps(9.5, 1.4))
          .color(if on() { FAINT } else { MUTED })
      })),
  )
  .style(move || {
    Style::new()
      .width(width)
      .height(ROW - 6.0)
      .radius((ROW - 6.0) / 2.0)
      .padding(0, 14)
      .background(if on() { INK } else { RAISED.with_alpha(0.0) })
      .transition(FADE)
  })
  .hover_style(Style::new().background(LINE))
  .on_click(click)
}

/// A drawer's frame: a caption, a note and its rows, scrolling once tall.
fn frame(
  title: &'static str,
  note: impl Fn() -> Option<String> + Copy + 'static,
  count: Memo<usize>,
  rows: Column,
  width: f32,
) -> Column {
  Column::new()
    .gap(6)
    .style(
      Style::new()
        .width(width)
        .padding(12, 6)
        .radius(24.0)
        .background(BLACK),
    )
    .child(Text::new(title).style(LABEL.font(caps(10.0, 2.0)).padding(4, 10)))
    .child(
      Text::new(move || note().unwrap_or_default())
        .visible(move || note().is_some())
        .style(Style::new().font(caps(10.0, 1.6)).color(RED).padding(2, 10)),
    )
    .child(
      ScrollView::new(rows)
        .overshoot(false)
        .visible(move || count.get() > 0)
        .style(move || {
          Style::new()
            .width(width - 12.0)
            .height((count.get() as f32 * ROW - 6.0).min(LIST_MAX))
        }),
    )
}

// ------------------------------------------------------------------- Wi-Fi

/// Signal strength as four dots, lit from the left.
fn bars(strength: impl Fn() -> u8 + 'static, on: impl Fn() -> bool + 'static) -> Canvas {
  Canvas::new(move |pen| {
    let lit = (strength() as usize + 12) / 25;
    for i in 0..4 {
      let at = Point::new(3.0 + i as f32 * 6.0, 9.0);
      let color = match (i < lit, on()) {
        (true, true) => BLACK,
        (true, false) => INK,
        _ => FAINT,
      };
      pen.fill(&Path::circle(at, 2.2), color);
    }
  })
  .style(Style::new().width(24.0).height(18.0).shrink(0.0))
}

pub fn wifi(cx: &Cx, width: f32, open: impl Fn() -> bool + 'static) -> Column {
  let net = cx.network();
  let (enabled, devices, networks, saved) = (
    net.wifi_enabled(),
    net.devices(),
    net.wifi_networks(),
    net.saved_connections(),
  );
  // Networks are scanned for only while the drawer shows them.
  let asking = cx.signal(None::<WifiNetwork>);
  let password = cx.signal(String::new());
  // Each open starts without a half-typed password.
  data::while_on(cx, open, move |cx| {
    cx.network().scanner();
    asking.set(None);
    password.set(String::new());
  });
  let has_wifi = move || devices.with(|d| d.iter().any(|d| d.kind == NetworkKind::Wifi));
  let note = move || {
    if !has_wifi() {
      return Some("NO WI-FI DEVICE".into());
    }
    if !enabled.get() {
      return Some("WI-FI IS OFF".into());
    }
    let reason = devices.with(|d| {
      d.iter()
        .find(|d| d.kind == NetworkKind::Wifi)
        .and_then(|d| d.fail_reason)
    })?;
    Some(
      match reason {
        ConnectionFailReason::NoSecrets => "A PASSWORD IS NEEDED",
        ConnectionFailReason::WifiAuthTimeout => "WRONG PASSWORD?",
        ConnectionFailReason::WifiNetworkLost => "THE NETWORK WENT OUT OF RANGE",
        ConnectionFailReason::WifiClientFailed | ConnectionFailReason::WifiClientDisconnected => {
          "THE CONNECTION FAILED"
        }
        _ => "COULDN'T CONNECT",
      }
      .into(),
    )
  };
  let list = cx.memo(move || {
    if !enabled.get() {
      return Vec::new();
    }
    let mut all = networks.get();
    all.sort_by(|a, b| {
      b.connected
        .cmp(&a.connected)
        .then(b.strength.cmp(&a.strength))
    });
    all.dedup_by(|a, b| a.ssid == b.ssid);
    all
  });
  let count = cx.memo(move || list.with(Vec::len));
  let rows = Column::new().gap(6).children_keyed(
    move || list.get(),
    |w: &WifiNetwork| w.ssid.clone(),
    move |_, w| {
      let on = move || w.with(|w| w.connected);
      row(
        bars(move || w.with(|w| w.strength), on),
        move || w.with(|w| w.ssid.clone()),
        move || {
          w.with(|w| match (w.connected, w.secured) {
            (true, _) => "CONNECTED".into(),
            (false, true) => "LOCKED".into(),
            (false, false) => "OPEN".into(),
          })
        },
        on,
        width - 12.0,
        move |cx| {
          let w = w.get_untracked();
          let known =
            saved.with_untracked(|s| s.iter().any(|c| c.ssid.as_deref() == Some(w.ssid.as_str())));
          if w.connected {
            cx.network().disconnect(&w.device);
          } else if w.secured && !known {
            password.set(String::new());
            asking.set(Some(w));
          } else {
            asking.set(None);
            cx.network().connect(&w, None);
          }
        },
      )
    },
  );
  let ask = TextInput::new(password)
    .password(true)
    .placeholder(move || {
      asking.with(|a| {
        a.as_ref()
          .map(|w| format!("Password for {}", w.ssid))
          .unwrap_or_default()
      })
    })
    .focus(move || asking.with(Option::is_some))
    .on_accept(move |cx, text| {
      if let Some(w) = asking.get_untracked()
        && !text.is_empty()
      {
        cx.network().connect(&w, Some(text));
        password.set(String::new());
        asking.set(None);
      }
    })
    .visible(move || asking.with(Option::is_some))
    .selection_color(RED.with_alpha(0.4))
    .style(
      Style::new()
        .width(width - 12.0)
        .height(44.0)
        .radius(22.0)
        .padding(0, 16)
        .background(RAISED)
        .font(sans(14.0))
        .color(INK),
    );
  frame("NETWORKS", note, count, rows, width).child(ask)
}

// --------------------------------------------------------------- Bluetooth

pub fn bluetooth(cx: &Cx, width: f32, open: impl Fn() -> bool + 'static) -> Column {
  let bt = cx.bluetooth();
  let (adapters, devices) = (bt.adapters(), bt.devices());
  let adapter = move || {
    adapters.with(|a| {
      a.iter()
        .find(|a| a.powered)
        .map(|a| (a.path.clone(), a.discovering))
    })
  };
  // New devices are looked for only while the drawer is open.
  data::while_on(cx, open, |cx| {
    cx.bluetooth().discovery();
  });
  let note = move || {
    if adapters.with(Vec::is_empty) {
      Some("NO ADAPTER".into())
    } else if adapter().is_none() {
      Some("BLUETOOTH IS OFF".into())
    } else {
      None
    }
  };
  let list = cx.memo(move || {
    if adapter().is_none() {
      return Vec::new();
    }
    let mut all = devices.get();
    all.sort_by(|a, b| {
      b.connected
        .cmp(&a.connected)
        .then(b.paired.cmp(&a.paired))
        .then(a.name.cmp(&b.name))
    });
    all
  });
  let count = cx.memo(move || list.with(Vec::len));
  let rows = Column::new().gap(6).children_keyed(
    move || list.get(),
    |d: &BluetoothDevice| d.path.clone(),
    move |_, d| {
      let on = move || d.with(|d| d.connected);
      row(
        Icon::new(move || {
          named(if d.with(|d| d.icon.starts_with("audio")) {
            "audio-headphones-symbolic"
          } else {
            "bluetooth-symbolic"
          })
        })
        .size(16)
        .tint(move || Some(if on() { BLACK } else { INK }))
        .style(Style::new().shrink(0.0)),
        move || d.with(|d| d.name.clone()),
        move || {
          d.with(|d| {
            let what = match d.state {
              BluetoothDeviceState::Connecting => "CONNECTING",
              BluetoothDeviceState::Disconnecting => "LEAVING",
              _ if d.connected => "CONNECTED",
              _ if d.paired => "PAIRED",
              _ => "PAIR",
            };
            match d.battery {
              Some(b) => format!("{what} · {b}%"),
              None => what.into(),
            }
          })
        },
        on,
        width - 12.0,
        move |cx| {
          let d = d.get_untracked();
          let bt = cx.bluetooth();
          if d.connected {
            bt.disconnect(&d.path);
          } else if d.paired {
            bt.connect(&d.path);
          } else {
            // The pairing dialog answers what BlueZ asks.
            bt.pair(&d.path);
          }
        },
      )
    },
  );
  frame("DEVICES", note, count, rows, width)
}

// ------------------------------------------------------------------- sound

/// A disc, filled when `on`: the output in use.
fn pick(on: impl Fn() -> bool + 'static) -> Canvas {
  Canvas::new(move |pen| {
    let c = Point::new(8.0, 8.0);
    if on() {
      pen.fill(&Path::circle(c, 5.0), BLACK);
    } else {
      pen.fill(&Path::circle(c, 5.0), LINE);
      pen.fill(&Path::circle(c, 3.6), BLACK);
    }
  })
  .style(Style::new().width(16.0).height(16.0).shrink(0.0))
}

fn caption(text: impl IntoProp<String>) -> Text {
  Text::new(text).style(LABEL.font(caps(10.0, 2.0)).padding(4, 10))
}

pub fn audio(cx: &Cx, width: f32) -> Column {
  let audio = cx.audio();
  let (sinks, sink, streams) = (audio.sinks(), audio.default_sink(), audio.streams());
  let (source, backlights) = (audio.default_source(), cx.brightness().devices());
  let inner = width - 12.0;
  let current = move || sink.with(|s| s.as_ref().map(|s| s.name.clone()));
  let muted = move || sink.with(|s| s.as_ref().is_some_and(|s| s.muted));
  let outputs = Column::new().gap(6).children_keyed(
    move || sinks.get(),
    |n: &AudioNode| n.name.clone(),
    move |_, n| {
      let on = move || current() == Some(n.with(|n| n.name.clone()));
      row(
        pick(on),
        move || n.with(|n| n.description.clone()),
        move || if on() { "IN USE".into() } else { String::new() },
        on,
        inner,
        move |cx| {
          cx.audio()
            .set_default_sink(&n.with_untracked(|n| n.name.clone()))
        },
      )
    },
  );
  let mute = row(
    Icon::new(move || {
      named(if muted() {
        "audio-volume-muted-symbolic"
      } else {
        "audio-volume-high-symbolic"
      })
    })
    .size(16)
    .tint(move || Some(if muted() { BLACK } else { INK }))
    .style(Style::new().shrink(0.0)),
    || "Mute".into(),
    move || if muted() { "ON".into() } else { "OFF".into() },
    muted,
    inner,
    |cx| cx.audio().toggle_mute(),
  );
  // Without a backlight, quick settings' first slider is the microphone.
  let lit = move || backlights.with(|b| !b.is_empty());
  let mic = level(
    cx,
    inner,
    move || source.with(|m| m.as_ref().map(|m| m.volume_percent)),
    |cx, p| {
      if let Some(name) = cx
        .audio()
        .default_source()
        .with_untracked(|m| m.as_ref().map(|m| m.name.clone()))
      {
        cx.audio().set_source_volume(&name, p);
      }
    },
    |_| "audio-input-microphone-symbolic",
    None,
  )
  .visible(move || lit() && source.with(Option::is_some));
  let count = cx.memo(move || streams.with(Vec::len));
  let apps = Column::new().gap(8).children_keyed(
    move || streams.with(|v| v.iter().map(|s| s.index).collect::<Vec<_>>()),
    |i: &u32| *i,
    move |cx, i| {
      let index = i.get_untracked();
      let name = move || {
        streams.with(|v| {
          v.iter()
            .find(|s| s.index == index)
            .map(|s| s.app_name.to_uppercase())
            .unwrap_or_default()
        })
      };
      Column::new()
        .gap(4)
        .child(
          Text::new(name).elide(Elide::End).style(
            Style::new()
              .font(caps(9.5, 1.4))
              .color(MUTED)
              .width(inner)
              .padding(0, 10),
          ),
        )
        .child(level(
          cx,
          inner,
          move || {
            streams.with(|v| {
              v.iter()
                .find(|s| s.index == index)
                .map(|s| s.volume_percent)
            })
          },
          move |cx, p| cx.audio().set_stream_volume(index, p),
          |_| "audio-volume-high-symbolic",
          None,
        ))
    },
  );
  Column::new()
    .gap(6)
    .style(
      Style::new()
        .width(width)
        .padding(12, 6)
        .radius(24.0)
        .background(BLACK),
    )
    .child(caption("OUTPUT"))
    .child(outputs)
    .child(mute)
    .child(caption("MICROPHONE").visible(lit))
    .child(mic)
    .child(caption("APPS").visible(move || count.get() > 0))
    .child(
      ScrollView::new(apps)
        .overshoot(false)
        .visible(move || count.get() > 0)
        .style(move || {
          Style::new()
            .width(inner)
            .height((count.get() as f32 * 74.0 - 8.0).min(LIST_MAX))
        }),
    )
}
