//! Minimal Control Center: compact TUI list anchored flush to the
//! top-right beneath the top bar, hairline-separated rows, inline Wi-Fi /
//! Bluetooth / Audio drawers, flat slider, and armed text power actions.

mod drawers;
mod slider;

use std::rc::Rc;
use std::time::Duration;

use crabshell::prelude::*;

use crate::components::{PanelShell, label, screen_size, text_style};
use crate::services::{Services, power, session};
use crate::settings::NIGHT_LIGHT;
use crate::theme::{self, Theme};
use crate::ui::{Panel, Ui};
use drawers::Drawer;
use slider::{ValueSlider, tui_slider_row};

pub(crate) const WIDTH: u32 = 320;
const INNER: f32 = WIDTH as f32;

fn toggle_drawer(drawer: Signal<Drawer>, target: Drawer) {
  drawer.update(|d| *d = if *d == target { Drawer::None } else { target });
}

pub fn control_center(cx: &Cx, output: &Output) {
  let screen = screen_size(cx, output);
  let max_drawer_h = cx.memo(move || {
    let avail = screen.get().1 - theme::BAR_ZONE as f32 - 480.0;
    avail.clamp(120.0, 280.0)
  });
  let armed = cx.signal(None::<&'static str>);
  let disarm = cx
    .after(Duration::from_millis(2500), move || armed.set(None))
    .stopped();
  let drawer = cx.signal(Drawer::None);
  let wifi_asking: Signal<Option<WifiNetwork>> = cx.signal(None);
  let wifi_password = cx.signal(String::new());

  cx.effect(move || {
    if drawer.get() != Drawer::Wifi && wifi_asking.with_untracked(Option::is_some) {
      wifi_asking.set(None);
      wifi_password.set(String::new());
    }
  });

  let keys: Rc<dyn Fn(&Cx, &KeyEvent) -> bool> = Rc::new(move |_, event| {
    if event.key == Key::Escape {
      if wifi_asking.with_untracked(Option::is_some) {
        wifi_password.set(String::new());
        wifi_asking.set(None);
        return true;
      }
      if drawer.get_untracked() != Drawer::None {
        drawer.set(Drawer::None);
        return true;
      }
    }
    false
  });

  let shell = PanelShell {
    side: Some(Edge::Right),
    on_key: Some(keys),
    ..PanelShell::new(Panel::Cc, WIDTH)
  };

  let opened = shell.build(cx, output, move |cx, shell| {
    let (t, ui, s) = (Theme::get(cx), Ui::get(cx), Services::get(cx));
    let p = move || t.pal.get();
    drawer.set(Drawer::None);
    wifi_asking.set(None);
    wifi_password.set(String::new());
    let opened = shell.opened;
    cx.effect(move || {
      opened.get();
      drawer.set(Drawer::None);
      wifi_asking.set(None);
      wifi_password.set(String::new());
    });

    let (net, bt, notifs, night, audio, p_svc) = (s.net, s.bt, s.notifs, s.night, s.audio, s.power);
    let bt_scanning = cx.signal(false);
    let bt_active = cx.memo(move || shell.shown.get() && drawer.get() == Drawer::Bluetooth);
    cx.effect(move || {
      if !bt_active.get() && bt_scanning.get_untracked() {
        bt_scanning.set(false);
      }
    });

    let guards = Row::new().children_keyed(
      move || {
        if !shell.shown.get() {
          return vec![];
        }
        match drawer.get() {
          Drawer::Wifi => vec![1_u8],
          Drawer::Bluetooth if bt_scanning.get() => vec![2_u8],
          _ => vec![],
        }
      },
      |k: &u8| *k,
      move |cx, k| match k.get_untracked() {
        1 => drawers::wifi_scan_guard(cx),
        _ => drawers::bt_scan_guard(cx),
      },
    );

    let wifi_drawer_slot = Column::new()
      .visible(move || drawer.get() == Drawer::Wifi)
      .children_keyed(
        move || {
          if drawer.get() == Drawer::Wifi {
            vec![()]
          } else {
            vec![]
          }
        },
        |()| 0_u8,
        move |cx, _| drawers::wifi_drawer(cx, INNER, max_drawer_h, wifi_asking, wifi_password),
      );

    let bt_drawer_slot = Column::new()
      .visible(move || drawer.get() == Drawer::Bluetooth)
      .children_keyed(
        move || {
          if drawer.get() == Drawer::Bluetooth {
            vec![()]
          } else {
            vec![]
          }
        },
        |()| 0_u8,
        move |cx, _| drawers::bluetooth_drawer(cx, INNER, max_drawer_h, bt_scanning, bt_active),
      );

    let audio_drawer_slot = Column::new()
      .visible(move || drawer.get() == Drawer::Audio)
      .children_keyed(
        move || {
          if drawer.get() == Drawer::Audio {
            vec![()]
          } else {
            vec![]
          }
        },
        |()| 0_u8,
        move |cx, _| drawers::audio_drawer(cx, INNER, max_drawer_h),
      );

    let volume = ValueSlider {
      value: Rc::new(move || audio.percent.get() as f32),
      dim: Rc::new(move || audio.muted.get()),
      moved: Rc::new(move |cx, v| audio.set_volume(cx, v / 100.0)),
    };

    let vol_row = Row::new()
      .align(Align::Center)
      .style(Style::new().height(40.0))
      .child(
        Column::new()
          .style(Style::new().grow(1.0).padding(0, 14))
          .child(tui_slider_row(
            cx,
            "VOL",
            volume,
            Some(Rc::new(move |cx: &Cx| audio.toggle_mute(cx))),
          )),
      )
      .child(drawer_chevron(t, drawer, Drawer::Audio));

    let actions_row = Row::new()
      .align(Align::Center)
      .style(Style::new().height(40.0))
      .child(
        flush_button("WALLPAPER", move |h| if h { p().blue } else { p().fg })
          .on_click(move |_| ui.show(Panel::Picker)),
      )
      .child(
        flush_button("SCREENSHOT", move |h| if h { p().blue } else { p().fg }).on_click(
          move |cx| {
            ui.close();
            cx.after_hidden(shell.surface, session::screenshot);
          },
        ),
      );

    Column::new()
      .style(Style::new().width(INNER))
      .child(guards)
      .child(menu_row(
        t,
        "WIFI",
        move || {
          if !net.wifi_enabled.get() {
            String::new()
          } else {
            let ssid = net.ssid();
            if ssid.is_empty() {
              "disconnected".into()
            } else {
              ssid
            }
          }
        },
        move || {
          if net.wifi_enabled.get() {
            "[ON]"
          } else {
            "[OFF]"
          }
          .into()
        },
        move || net.wifi_enabled.get(),
        || true,
        move |cx| net.set_wifi(cx, !net.wifi_enabled.get_untracked()),
        Some((drawer, Drawer::Wifi)),
      ))
      .child(wifi_drawer_slot)
      .child(menu_row(
        t,
        "BT",
        String::new,
        move || if bt.enabled.get() { "[ON]" } else { "[OFF]" }.into(),
        move || bt.enabled.get(),
        move || bt.available.get(),
        move |cx| bt.set_enabled(cx, !bt.enabled.get_untracked()),
        Some((drawer, Drawer::Bluetooth)),
      ))
      .child(bt_drawer_slot)
      .child(menu_row(
        t,
        "DND",
        String::new,
        move || if notifs.dnd.get() { "[ON]" } else { "[OFF]" }.into(),
        move || notifs.dnd.get(),
        || true,
        move |_| notifs.dnd.update(|on| *on = !*on),
        None,
      ))
      .child(menu_row(
        t,
        "NIGHT",
        move || {
          if night.get() {
            format!("{NIGHT_LIGHT}K")
          } else {
            String::new()
          }
        },
        move || if night.get() { "[ON]" } else { "[OFF]" }.into(),
        move || night.get(),
        || true,
        move |_| night.update(|on| *on = !*on),
        None,
      ))
      .child(menu_row(
        t,
        "THEME",
        String::new,
        move || if p().dark { "[DARK]" } else { "[LIGHT]" }.into(),
        move || p().dark,
        || true,
        move |_| t.toggle(),
        None,
      ))
      .child_when(
        move || p_svc.available.get(),
        move |_| power_plan_row(t, p_svc),
      )
      .child(vol_row)
      .child(audio_drawer_slot)
      .child(actions_row)
      .child(power_row(cx, t, armed, disarm))
  });

  cx.effect(move || {
    if !opened.shown.get() {
      armed.set(None);
      disarm.stop();
      wifi_asking.set(None);
      wifi_password.set(String::new());
    }
  });
}

#[allow(clippy::too_many_arguments)]
fn menu_row(
  t: Theme,
  key: &'static str,
  detail: impl Fn() -> String + 'static,
  state_tag: impl Fn() -> String + 'static,
  active: impl Fn() -> bool + 'static,
  available: impl Fn() -> bool + 'static,
  on_toggle: impl Fn(&Cx) + 'static,
  expand: Option<(Signal<Drawer>, Drawer)>,
) -> Row {
  let p = move || t.pal.get();
  let active = Rc::new(active);
  let avail = Rc::new(available);
  let a1 = active.clone();
  let av1 = avail.clone();

  let main = Button::new(
    Row::new()
      .align(Align::Center)
      .gap(10)
      .style(move || {
        Style::new()
          .grow(1.0)
          .height(40.0)
          .padding(0, 14)
          .opacity(if av1() { 1.0 } else { 0.45 })
      })
      .child(label(key, move || {
        text_style(theme::FONT_SIZE, p().muted).width(58.0)
      }))
      .child(label(detail, move || {
        text_style(theme::FONT_SIZE, p().fg)
          .grow(1.0)
          .max_width(120.0)
      }))
      .child(label(state_tag, move || {
        text_style(theme::FONT_SIZE, if a1() { p().blue } else { p().comment })
      })),
  )
  .style(Style::new().grow(1.0))
  .enabled(move || avail())
  .cursor(CursorShape::Pointer)
  .on_click(on_toggle);

  if let Some((drawer, target)) = expand {
    let main = main.on_right_click(move |_| toggle_drawer(drawer, target));
    Row::new()
      .align(Align::Center)
      .child(main)
      .child(drawer_chevron(t, drawer, target))
  } else {
    Row::new().align(Align::Center).child(main)
  }
}

fn drawer_chevron(t: Theme, drawer: Signal<Drawer>, target: Drawer) -> Button {
  let p = move || t.pal.get();
  let open = move || drawer.get() == target;
  Button::new(label(
    move || String::from(if open() { "v" } else { ">" }),
    move || {
      text_style(
        theme::FONT_SIZE,
        if open() { p().blue } else { p().comment },
      )
    },
  ))
  .style(Style::new().width(36.0).height(40.0))
  .cursor(CursorShape::Pointer)
  .on_click(move |_| toggle_drawer(drawer, target))
}

fn power_plan_row(t: Theme, p_svc: power::Power) -> Row {
  let p = move || t.pal.get();
  let profiles = p_svc.profiles;
  let active = p_svc.active;

  Row::new()
    .align(Align::Center)
    .style(Style::new().height(40.0).padding_left(14).padding_right(6))
    .child(label("POWER", move || {
      text_style(theme::FONT_SIZE, p().muted).width(58.0)
    }))
    .child(
      Row::new()
        .align(Align::Center)
        .style(Style::new().grow(1.0))
        .children_keyed(
          move || profiles.get(),
          |prof| match prof {
            PowerProfile::PowerSaver => 0_u8,
            PowerProfile::Balanced => 1_u8,
            PowerProfile::Performance => 2_u8,
            _ => 3_u8,
          },
          move |_cx, prof| {
            let prof = prof.get_untracked();
            let is_on = move || active.get() == Some(prof);
            let name = power::label_for(prof);
            Button::new(label(
              move || {
                if is_on() {
                  format!("[{name}]")
                } else {
                  name.to_owned()
                }
              },
              move || {
                let color = if is_on() {
                  match prof {
                    PowerProfile::PowerSaver => p().green,
                    PowerProfile::Performance => p().yellow,
                    _ => p().blue,
                  }
                } else {
                  p().comment
                };
                let mut st = text_style(theme::FONT_SMALL, color);
                if is_on() {
                  st = st.font(theme::font(theme::FONT_SMALL).weight(theme::DEMI_BOLD));
                }
                st
              },
            ))
            .style(Style::new().grow(1.0).basis(0.0).height(40.0).radius(0.0))
            .cursor(CursorShape::Pointer)
            .on_click(move |cx| p_svc.set(cx, prof))
          },
        ),
    )
}

fn power_row(cx: &Cx, t: Theme, armed: Signal<Option<&'static str>>, disarm: Timer) -> Row {
  let ui = Ui::get(cx);
  let p = move || t.pal.get();
  let run = move |cx: &Cx, kind: &'static str| {
    if armed.get_untracked() != Some(kind) {
      armed.set(Some(kind));
      disarm.restart();
      return;
    }
    armed.set(None);
    disarm.stop();
    ui.close();
    match kind {
      "logout" => session::logout(cx),
      "reboot" => session::reboot(cx),
      _ => session::poweroff(cx),
    }
  };

  let items = [
    ("logout", "OUT", false),
    ("reboot", "REB", true),
    ("off", "OFF", true),
  ];

  items.into_iter().fold(
    Row::new()
      .align(Align::Center)
      .style(Style::new().height(40.0)),
    |row, (kind, name, danger)| {
      let is_armed = move || armed.get() == Some(kind);
      row.child(
        flush_button(
          move || if is_armed() { "AGAIN?" } else { name }.to_owned(),
          move |_| {
            if is_armed() {
              p().red
            } else if danger {
              p().red.with_alpha(0.8)
            } else {
              p().muted
            }
          },
        )
        .on_click(move |cx| run(cx, kind)),
      )
    },
  )
}

fn flush_button(text: impl IntoProp<String>, fg: impl Fn(bool) -> Color + 'static) -> Button {
  Button::new(label(text, move || {
    text_style(theme::FONT_SMALL, fg(false))
  }))
  .style(Style::new().grow(1.0).basis(0.0).height(40.0).radius(0.0))
  .cursor(CursorShape::Pointer)
}
