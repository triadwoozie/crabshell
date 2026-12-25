//! Inline expandable drawers inside the Control Center: Wi-Fi networks,
//! Bluetooth devices, and Audio outputs / mic / per-app streams.
//!
//! Scanning for Wi-Fi networks (`Network::scanner`) and Bluetooth devices
//! (`Bluetooth::discovery`) belongs to separate guards, so it stops the instant
//! a drawer closes.
//! Bluetooth pairing prompts are handled globally by `panels::bt_agent`.

use std::rc::Rc;

use crabshell::prelude::*;

use super::slider::{ValueSlider, slider_row};
use crate::components::{boxed, glyph, label, text_style};
use crate::services::Services;
use crate::theme::{self, Theme};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Drawer {
  None,
  Wifi,
  Bluetooth,
  Audio,
}

/// Zero-size guard that keeps `Network::scanner()` alive only while the Wi-Fi
/// drawer is actively open.
pub fn wifi_scan_guard(cx: &Cx) -> Row {
  let _scanner = cx.network().scanner();
  Row::new()
}

/// Zero-size guard that keeps `Bluetooth::discovery()` alive only while the
/// user is scanning inside the open Bluetooth drawer.
pub fn bt_scan_guard(cx: &Cx) -> Row {
  let _guard = cx.bluetooth().discovery();
  Row::new()
}

/// Renders the Wi-Fi networks drawer.
pub fn wifi_drawer(
  cx: &Cx,
  width: f32,
  max_list_h: Memo<f32>,
  asking: Signal<Option<WifiNetwork>>,
  password: Signal<String>,
) -> Column {
  let (t, s) = (Theme::get(cx), Services::get(cx));
  let p = move || t.pal.get();
  let net = cx.network();
  let networks = net.wifi_networks();
  let saved = net.saved_connections();
  let devices = net.devices();
  let wifi_on = s.net.wifi_enabled;

  let wifi_dev =
    cx.memo(move || devices.with(|all| all.iter().find(|d| d.kind == NetworkKind::Wifi).cloned()));
  let fail_msg = cx.memo(move || {
    wifi_dev.with(|d| match d.as_ref().and_then(|d| d.fail_reason) {
      Some(ConnectionFailReason::NoSecrets) => Some("Password required"),
      Some(ConnectionFailReason::WifiAuthTimeout) => Some("Timed out. Check the password"),
      Some(ConnectionFailReason::WifiNetworkLost) => Some("Network went out of range"),
      Some(
        ConnectionFailReason::WifiClientFailed | ConnectionFailReason::WifiClientDisconnected,
      ) => Some("Wi-Fi connection failed"),
      Some(_) => Some("Could not connect"),
      None => None,
    })
  });

  let sorted = cx.memo(move || {
    let mut list = networks.get();
    list.sort_by(|a, b| {
      b.connected
        .cmp(&a.connected)
        .then(b.strength.cmp(&a.strength))
    });
    list
  });

  let header = Row::new()
    .align(Align::Center)
    .gap(8)
    .style(Style::new().height(32.0))
    .child(label("WI-FI NETWORKS", move || {
      text_style(theme::FONT_SMALL, p().comment)
        .font(theme::font(theme::FONT_SMALL).letter_spacing(0.96))
    }))
    .child(Spacer::new())
    .child(
      label(
        move || {
          wifi_dev.with(|d| {
            d.as_ref()
              .map(|d| d.ipv4_address.clone())
              .unwrap_or_default()
          })
        },
        move || text_style(theme::FONT_TINY, p().comment),
      )
      .visible(move || wifi_dev.with(|d| d.as_ref().is_some_and(|d| !d.ipv4_address.is_empty()))),
    )
    .child(small_pill(cx, "Scan", move |cx| {
      if let Some(path) = wifi_dev.with_untracked(|d| d.as_ref().map(|d| d.path.clone())) {
        cx.network().scan(&path);
      }
    }));

  let rows = Column::new().gap(6).children_keyed(
    move || {
      if wifi_on.get() {
        sorted.get()
      } else {
        Vec::new()
      }
    },
    |w: &WifiNetwork| format!("{}:{}", w.device, w.ssid),
    move |cx, item| wifi_row(cx, t, item, saved, asking, password),
  );

  let off_notice = Row::new()
    .align(Align::Center)
    .justify(Justify::SpaceBetween)
    .visible(move || !wifi_on.get())
    .style(Style::new().padding(6, 4))
    .child(label("Wi-Fi is turned off", move || {
      text_style(theme::FONT_SMALL, p().comment)
    }))
    .child(small_pill(cx, "Turn on", move |cx| {
      cx.network().set_wifi_enabled(true)
    }));

  let empty_notice = Row::new()
    .visible(move || wifi_on.get() && sorted.with(Vec::is_empty))
    .style(Style::new().padding(6, 4))
    .child(label("Scanning for networks…", move || {
      text_style(theme::FONT_SMALL, p().comment)
    }));

  let submit_pw = move |cx: &Cx| {
    let Some(target) = asking.get_untracked() else {
      return;
    };
    let pw = password.get_untracked();
    if pw.is_empty() {
      return;
    }
    cx.network().connect(&target, Some(&pw));
    password.set(String::new());
    asking.set(None);
  };

  let pw_open = move || asking.with(Option::is_some);
  let last_ssid = cx.signal(String::new());
  cx.effect(move || {
    asking.with(|a| {
      if let Some(w) = a.as_ref() {
        last_ssid.set(w.ssid.clone());
      }
    });
  });
  let pw_rect = cx.signal(Rect::new(0.0, 0.0, 0.0, 0.0));
  let pw_box = Column::new().visible(pw_open).child(
    Column::new()
      .geometry(pw_rect)
      .style(Style::new().shrink(0.0).padding_top(8))
      .child(
        Column::new()
          .gap(8)
          .style(move || {
            Style::new()
              .padding(10, 12)
              .radius(0.0)
              .background(p().card2)
              .border(1.0, p().blue.with_alpha(0.6))
          })
          .child(label(
            move || {
              let ssid = last_ssid.get();
              if ssid.is_empty() {
                String::new()
              } else {
                format!("Password for “{ssid}”")
              }
            },
            move || {
              text_style(theme::FONT_TINY, p().fg_bright)
                .font(theme::font(theme::FONT_TINY).weight(theme::DEMI_BOLD))
            },
          ))
          .child(
            Row::new()
              .gap(8)
              .align(Align::Center)
              .child(
                Row::new()
                  .align(Align::Center)
                  .style(move || {
                    Style::new()
                      .grow(1.0)
                      .height(34.0)
                      .padding(0, 10)
                      .radius(0.0)
                      .background(p().card)
                  })
                  .child(
                    TextInput::new(password)
                      .password(true)
                      .placeholder("Wi-Fi password")
                      .focus(pw_open)
                      .on_accept(move |cx, _| submit_pw(cx))
                      .style(move || {
                        Style::new()
                          .grow(1.0)
                          .font(theme::font(theme::FONT_SMALL))
                          .color(p().fg_bright)
                          .clip(true)
                      }),
                  ),
              )
              .child(small_pill(cx, "Join", move |cx| submit_pw(cx)))
              .child(small_pill(cx, "Cancel", move |_| {
                password.set(String::new());
                asking.set(None);
              })),
          ),
      ),
  );

  let err_bar = label(
    move || fail_msg.get().unwrap_or("").to_owned(),
    move || text_style(theme::FONT_TINY, p().red),
  )
  .visible(move || fail_msg.with(Option::is_some));

  drawer_shell(width)
    .child(Column::new().child(header).child(pw_box))
    .child(err_bar)
    .child(off_notice)
    .child(empty_notice)
    .child(
      ScrollView::new(rows)
        .overshoot(false)
        .visible(move || wifi_on.get() && !sorted.with(Vec::is_empty))
        .style(move || {
          let asking = if pw_open() { pw_rect.get().height } else { 0.0 };
          Style::new().max_height((max_list_h.get() - asking).max(84.0))
        }),
    )
}

fn wifi_row(
  cx: &Cx,
  t: Theme,
  item: Memo<WifiNetwork>,
  saved: ReadSignal<Vec<SavedConnection>>,
  asking: Signal<Option<WifiNetwork>>,
  password: Signal<String>,
) -> Row {
  let p = move || t.pal.get();
  let held = cx.signal(false);
  let saved_uuid = cx.memo(move || {
    let ssid = item.with(|w| w.ssid.clone());
    saved.with(|all| {
      all
        .iter()
        .find(|c| c.ssid.as_deref() == Some(ssid.as_str()))
        .map(|c| c.uuid.clone())
    })
  });
  let is_connected = move || item.with(|w| w.connected);
  let strength_glyph = move || {
    let s = item.with(|w| w.strength);
    if s > 75 {
      0xF0928
    } else if s > 50 {
      0xF0925
    } else if s > 25 {
      0xF0922
    } else {
      0xF091F
    }
  };

  let main = Button::new(
    Row::new()
      .gap(10)
      .align(Align::Center)
      .style(Style::new().grow(1.0).height(38.0).padding(0, 10))
      .child(glyph(strength_glyph, 16.0, move || {
        if is_connected() { p().blue } else { p().fg }
      }))
      .child(
        Column::new()
          .style(Style::new().grow(1.0).shrink(1.0).min_width(0.0))
          .child(label(
            move || item.with(|w| w.ssid.clone()),
            move || {
              text_style(
                theme::FONT_SMALL,
                if is_connected() {
                  p().blue
                } else {
                  p().fg_bright
                },
              )
              .font(theme::font(theme::FONT_SMALL).weight(if is_connected() {
                theme::DEMI_BOLD
              } else {
                400
              }))
            },
          ))
          .child(label(
            move || {
              if is_connected() {
                "Connected".into()
              } else if saved_uuid.with(Option::is_some) {
                "Saved".into()
              } else if item.with(|w| w.secured) {
                "Secured".into()
              } else {
                "Open".into()
              }
            },
            move || text_style(theme::FONT_TINY, p().comment),
          )),
      )
      .child(
        glyph(0xF033E, 15.0, move || p().comment)
          .visible(move || item.with(|w| w.secured) && !is_connected()),
      ),
  )
  .style(Style::new().grow(1.0).shrink(1.0).min_width(0.0))
  .pressed(held)
  .on_click(move |cx| {
    let w = item.get_untracked();
    if w.connected {
      cx.network().disconnect(&w.device);
    } else if !w.secured || saved_uuid.with_untracked(Option::is_some) {
      asking.set(None);
      cx.network().connect(&w, None);
    } else {
      password.set(String::new());
      asking.set(Some(w));
    }
  });

  let forget_btn = small_icon_btn(
    0xF0156,
    move || p().comment,
    move |cx| {
      if let Some(uuid) = saved_uuid.get_untracked() {
        cx.network().forget(&uuid);
      }
    },
  )
  .visible(move || saved_uuid.with(Option::is_some));

  Row::new()
    .align(Align::Center)
    .gap(4)
    .style(move || {
      Style::new()
        .radius(0.0)
        .padding_right(4)
        .scale(if held.get() { 0.97 } else { 1.0 })
        .background(if is_connected() {
          p().accent_soft
        } else {
          Color::rgba(0, 0, 0, 0)
        })
    })
    .child(main)
    .child(forget_btn)
}

/// Renders the Bluetooth devices drawer.
pub fn bluetooth_drawer(
  cx: &Cx,
  width: f32,
  max_list_h: Memo<f32>,
  bt_scanning: Signal<bool>,
  bt_active: Memo<bool>,
) -> Column {
  let (t, s) = (Theme::get(cx), Services::get(cx));
  let p = move || t.pal.get();
  let bt = cx.bluetooth();
  let adapters = bt.adapters();
  let devices = bt.devices();
  let bt_on = s.bt.enabled;

  let adapter = cx.memo(move || adapters.with(|a| a.first().cloned()));
  let discovering = cx.memo(move || adapter.with(|a| a.as_ref().is_some_and(|a| a.discovering)));

  let sorted = cx.memo(move || {
    let mut list = devices.get();
    list.sort_by(|a, b| {
      b.connected
        .cmp(&a.connected)
        .then(b.paired.cmp(&a.paired))
        .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    list
  });

  let header = Row::new()
    .align(Align::Center)
    .gap(8)
    .style(Style::new().height(32.0))
    .child(label("BLUETOOTH DEVICES", move || {
      text_style(theme::FONT_SMALL, p().comment)
        .font(theme::font(theme::FONT_SMALL).letter_spacing(0.96))
    }))
    .child(Spacer::new())
    .child(
      small_pill(
        cx,
        move || {
          if bt_scanning.get() || discovering.get() {
            "Stop scan"
          } else {
            "Scan"
          }
          .to_owned()
        },
        move |cx| {
          if !bt_active.get_untracked() {
            return;
          }
          if bt_scanning.get_untracked() {
            bt_scanning.set(false);
          } else if discovering.get_untracked() {
            if let Some(a) = adapter.get_untracked() {
              cx.bluetooth().stop_discovery(&a.path);
            }
          } else {
            bt_scanning.set(true);
          }
        },
      )
      .visible(move || bt_on.get()),
    );

  let rows = Column::new().gap(6).children_keyed(
    move || {
      if bt_on.get() {
        sorted.get()
      } else {
        Vec::new()
      }
    },
    |d: &BluetoothDevice| d.path.clone(),
    move |cx, dev| bluetooth_row(cx, t, dev),
  );

  let off_notice = Row::new()
    .align(Align::Center)
    .justify(Justify::SpaceBetween)
    .visible(move || !bt_on.get())
    .style(Style::new().padding(6, 4))
    .child(label("Bluetooth is turned off", move || {
      text_style(theme::FONT_SMALL, p().comment)
    }))
    .child(small_pill(cx, "Turn on", move |cx| {
      s.bt.set_enabled(cx, true)
    }));

  let empty_notice = Row::new()
    .visible(move || bt_on.get() && sorted.with(Vec::is_empty))
    .style(Style::new().padding(6, 4))
    .child(label("No devices found. Press Scan", move || {
      text_style(theme::FONT_SMALL, p().comment)
    }));

  drawer_shell(width)
    .child(header)
    .child(off_notice)
    .child(empty_notice)
    .child(
      ScrollView::new(rows)
        .overshoot(false)
        .visible(move || bt_on.get() && !sorted.with(Vec::is_empty))
        .style(move || Style::new().max_height(max_list_h.get())),
    )
}

fn bt_device_glyph(icon: &str) -> u32 {
  if icon.contains("head") || icon.contains("audio") {
    0xF02CB // md-headphones
  } else if icon.contains("keyboard") {
    0xF030C // md-keyboard
  } else if icon.contains("mouse") {
    0xF037D // md-mouse
  } else if icon.contains("phone") {
    0xF011C // md-cellphone
  } else {
    0xF00AF // md-bluetooth
  }
}

fn bluetooth_row(cx: &Cx, t: Theme, dev: Memo<BluetoothDevice>) -> Row {
  let p = move || t.pal.get();
  let held = cx.signal(false);
  let connected = move || dev.with(|d| d.connected);
  let busy = move || {
    dev.with(|d| {
      matches!(
        d.state,
        BluetoothDeviceState::Connecting | BluetoothDeviceState::Disconnecting
      )
    })
  };

  let main = Button::new(
    Row::new()
      .gap(10)
      .align(Align::Center)
      .style(Style::new().grow(1.0).height(38.0).padding(0, 10))
      .child(glyph(
        move || dev.with(|d| bt_device_glyph(&d.icon)),
        16.0,
        move || if connected() { p().blue } else { p().fg },
      ))
      .child(
        Column::new()
          .style(Style::new().grow(1.0).shrink(1.0).min_width(0.0))
          .child(label(
            move || dev.with(|d| d.name.clone()),
            move || {
              text_style(
                theme::FONT_SMALL,
                if connected() { p().blue } else { p().fg_bright },
              )
              .font(theme::font(theme::FONT_SMALL).weight(if connected() {
                theme::DEMI_BOLD
              } else {
                400
              }))
            },
          ))
          .child(label(
            move || {
              dev.with(|d| {
                let mut status = match d.state {
                  BluetoothDeviceState::Connecting => "Connecting…".to_owned(),
                  BluetoothDeviceState::Disconnecting => "Disconnecting…".to_owned(),
                  BluetoothDeviceState::Connected => "Connected".to_owned(),
                  BluetoothDeviceState::Disconnected if d.paired => "Paired".to_owned(),
                  _ => "Available".to_owned(),
                };
                if let Some(pct) = d.battery {
                  status.push_str(&format!(" · {pct}%"));
                }
                status
              })
            },
            move || text_style(theme::FONT_TINY, p().comment),
          )),
      ),
  )
  .style(Style::new().grow(1.0).shrink(1.0).min_width(0.0))
  .enabled(move || !busy())
  .pressed(held)
  .on_click(move |cx| {
    let d = dev.get_untracked();
    let bt = cx.bluetooth();
    if d.connected {
      bt.disconnect(&d.path);
    } else if d.paired {
      bt.connect(&d.path);
    } else {
      bt.pair(&d.path);
    }
  });

  let forget = small_icon_btn(
    0xF0156,
    move || p().comment,
    move |cx| {
      let path = dev.with_untracked(|d| d.path.clone());
      cx.bluetooth().forget(&path);
    },
  )
  .visible(move || dev.with(|d| d.paired));

  Row::new()
    .align(Align::Center)
    .gap(4)
    .style(move || {
      Style::new()
        .radius(0.0)
        .padding_right(4)
        .scale(if held.get() { 0.97 } else { 1.0 })
        .background(if connected() {
          p().accent_soft
        } else {
          Color::rgba(0, 0, 0, 0)
        })
        .opacity(if busy() { 0.65 } else { 1.0 })
    })
    .child(main)
    .child(forget)
}

/// Renders the Audio mixer drawer nested directly beneath the Volume slider
/// inside the Sliders card (above the Brightness slider).
pub fn audio_drawer(cx: &Cx, width: f32, max_list_h: Memo<f32>) -> Column {
  let t = Theme::get(cx);
  let p = move || t.pal.get();
  let audio = cx.audio();
  let default_sink = audio.default_sink();
  let sinks = audio.sinks();
  let default_source = audio.default_source();
  let sources = audio.sources();
  let streams = audio.streams();

  let sink_rows = Column::new().gap(4).children_keyed(
    move || sinks.get(),
    |s: &AudioNode| s.name.clone(),
    move |cx, sink| {
      let held = cx.signal(false);
      let active = move || {
        let name = sink.with(|s| s.name.clone());
        default_sink.with(|d| d.as_ref().is_some_and(|d| d.name == name))
      };
      Button::new(
        Row::new()
          .gap(10)
          .align(Align::Center)
          .style(Style::new().grow(1.0).height(34.0).padding(0, 10))
          .child(glyph(
            move || if active() { 0xF0134 } else { 0xF0130 },
            15.0,
            move || if active() { p().blue } else { p().comment },
          ))
          .child(label(
            move || sink.with(|s| s.description.clone()),
            move || {
              text_style(
                theme::FONT_SMALL,
                if active() { p().blue } else { p().fg_bright },
              )
              .grow(1.0)
              .shrink(1.0)
              .min_width(0.0)
            },
          )),
      )
      .style(move || {
        Style::new()
          .radius(0.0)
          .scale(if held.get() { 0.97 } else { 1.0 })
          .background(if active() {
            p().accent_soft
          } else {
            Color::rgba(0, 0, 0, 0)
          })
      })
      .pressed(held)
      .on_click(move |cx| {
        cx.audio()
          .set_default_sink(&sink.with_untracked(|s| s.name.clone()))
      })
    },
  );

  let mic_slider = ValueSlider {
    value: Rc::new(move || {
      default_source.with(|s| s.as_ref().map_or(0.0, |s| s.volume_percent as f32))
    }),
    dim: Rc::new(move || default_source.with(|s| s.as_ref().is_some_and(|s| s.muted))),
    moved: Rc::new(move |cx, v| {
      if let Some(name) = default_source.with_untracked(|s| s.as_ref().map(|s| s.name.clone())) {
        cx.audio().set_source_mute(&name, false);
        cx.audio().set_source_volume(&name, v.round() as u32);
      }
    }),
  };
  let mic_row = slider_row(
    cx,
    move || {
      if default_source.with(|s| s.as_ref().is_some_and(|s| s.muted)) {
        0xF036D // md-microphone_off
      } else {
        0xF036C // md-microphone
      }
    },
    mic_slider,
    Some(Rc::new(move |cx: &Cx| {
      if let Some((name, muted)) =
        default_source.with_untracked(|s| s.as_ref().map(|s| (s.name.clone(), s.muted)))
      {
        cx.audio().set_source_mute(&name, !muted);
      }
    })),
  );

  let source_rows = Column::new()
    .gap(4)
    .visible(move || sources.with(|s| s.len() > 1))
    .children_keyed(
      move || sources.get(),
      |s: &AudioNode| s.name.clone(),
      move |cx, src| {
        let held = cx.signal(false);
        let active = move || {
          let name = src.with(|s| s.name.clone());
          default_source.with(|d| d.as_ref().is_some_and(|d| d.name == name))
        };
        Button::new(
          Row::new()
            .gap(10)
            .align(Align::Center)
            .style(Style::new().grow(1.0).height(30.0).padding(0, 10))
            .child(glyph(
              move || if active() { 0xF0134 } else { 0xF0130 },
              14.0,
              move || if active() { p().blue } else { p().comment },
            ))
            .child(label(
              move || src.with(|s| s.description.clone()),
              move || {
                text_style(theme::FONT_TINY, if active() { p().blue } else { p().fg })
                  .grow(1.0)
                  .shrink(1.0)
                  .min_width(0.0)
              },
            )),
        )
        .style(move || {
          Style::new()
            .radius(0.0)
            .scale(if held.get() { 0.97 } else { 1.0 })
            .background(if active() {
              p().accent_soft
            } else {
              Color::rgba(0, 0, 0, 0)
            })
        })
        .pressed(held)
        .on_click(move |cx| {
          cx.audio()
            .set_default_source(&src.with_untracked(|s| s.name.clone()))
        })
      },
    );

  let stream_rows = Column::new().gap(10).children_keyed(
    move || streams.get(),
    |st: &AudioStream| st.index,
    move |cx, stream| {
      let idx = stream.get_untracked().index;
      let slider = ValueSlider {
        value: Rc::new(move || stream.with(|s| s.volume_percent as f32)),
        dim: Rc::new(move || stream.with(|s| s.muted)),
        moved: Rc::new(move |cx, v| {
          cx.audio().set_stream_mute(idx, false);
          cx.audio().set_stream_volume(idx, v.round() as u32);
        }),
      };
      Column::new()
        .gap(4)
        .child(boxed(
          16.0,
          label(
            move || {
              stream.with(|s| {
                if s.title.is_empty() || s.title == s.app_name {
                  s.app_name.clone()
                } else {
                  format!("{} · {}", s.app_name, s.title)
                }
              })
            },
            move || text_style(theme::FONT_TINY, p().muted),
          ),
        ))
        .child(slider_row(
          cx,
          move || {
            if stream.with(|s| s.muted) {
              0xF075F
            } else {
              0xF057E
            }
          },
          slider,
          Some(Rc::new(move |cx: &Cx| {
            let muted = stream.with_untracked(|s| s.muted);
            cx.audio().set_stream_mute(idx, !muted);
          })),
        ))
    },
  );

  let inner = Column::new()
    .gap(10)
    .child(label("OUTPUT", move || {
      text_style(theme::FONT_SMALL, p().comment)
        .font(theme::font(theme::FONT_SMALL).letter_spacing(0.96))
    }))
    .child(sink_rows)
    .child(
      Column::new()
        .gap(6)
        .visible(move || default_source.with(Option::is_some))
        .child(label("MICROPHONE", move || {
          text_style(theme::FONT_SMALL, p().comment)
            .font(theme::font(theme::FONT_SMALL).letter_spacing(0.96))
        }))
        .child(mic_row)
        .child(source_rows),
    )
    .child(
      Column::new()
        .gap(8)
        .visible(move || !streams.with(Vec::is_empty))
        .child(label("APPS", move || {
          text_style(theme::FONT_SMALL, p().comment)
            .font(theme::font(theme::FONT_SMALL).letter_spacing(0.96))
        }))
        .child(stream_rows),
    );

  drawer_shell(width).child(
    ScrollView::new(inner)
      .overshoot(false)
      .style(move || Style::new().max_height(max_list_h.get() + 10.0)),
  )
}

fn drawer_shell(width: f32) -> Column {
  Column::new()
    .gap(8)
    .style(Style::new().width(width).padding(8, 14))
}

fn small_pill(cx: &Cx, text: impl IntoProp<String>, click: impl Fn(&Cx) + 'static) -> Button {
  let t = Theme::get(cx);
  let p = move || t.pal.get();
  let held = cx.signal(false);
  Button::new(label(text, move || {
    text_style(theme::FONT_TINY, p().fg)
      .font(theme::font(theme::FONT_TINY).weight(theme::DEMI_BOLD))
  }))
  .style(move || {
    Style::new()
      .height(30.0)
      .padding(0, 12)
      .radius(0.0)
      .background(p().card2)
      .scale(if held.get() { 0.94 } else { 1.0 })
  })
  .pressed(held)
  .on_click(click)
}

fn small_icon_btn(
  code: u32,
  fg: impl Fn() -> Color + 'static,
  click: impl Fn(&Cx) + 'static,
) -> Button {
  Button::new(glyph(code, 14.0, fg))
    .style(Style::new().width(26.0).height(26.0).radius(0.0))
    .on_click(click)
}
