//! Control center, on the right under the status island, which opens it (and
//! the Copilot key; ui.open == Cc). Header with uptime and lock, quick
//! toggles, volume and brightness, wallpaper / screenshot pills and the
//! session row, where log out, suspend, reboot and power off need a second
//! click within 2.5 s.

mod drawers;
mod slider;

use std::rc::Rc;
use std::time::Duration;

use crabshell::prelude::*;

use crate::components::{PanelShell, Panels, Shell, boxed, glyph, label, rise, screen_size, text_style};
use crate::services::{KELVIN, Services, session};
use crate::theme::{self, Palette, Theme};
use crate::ui::{Panel, Ui};
use drawers::Drawer;
use slider::{ValueSlider, slider_row};

pub(crate) const WIDTH: u32 = 376;
const INNER: f32 = WIDTH as f32 - 28.0;

/// A control center child that rises into place when the panel opens: it
/// hides, waits its turn (`order` × 26 ms), then fades in and moves up 10 px
/// with the panel spring, like the mockup's stagger.
fn staged(cx: &Cx, shell: Shell, order: u32, child: impl Widget) -> Column {
  let t = Theme::get(cx);
  let enter = rise(
    cx,
    move || shell.opened.get(),
    true,
    move || t.ms(30 + order * 26),
    move || t.panel(),
  );
  Column::new()
    .style(move || {
      Style::new()
        .opacity(enter().min(1.0))
        .translate(0.0, (1.0 - enter()) * 10.0)
    })
    .child(child)
}

fn uptime_text(seconds: u64) -> String {
  let (h, m) = (seconds / 3600, (seconds % 3600) / 60);
  if h > 0 {
    format!("{h} h {m:02} min")
  } else {
    format!("{m} min")
  }
}

pub fn control_center(cx: &Cx, output: &Output, panels: Panels) {
  let ui = Ui::get(cx);
  let screen = screen_size(cx, output);
  // Reserve full available vertical height on the layer surface so animating
  // drawers open/closed never sends Wayland surface resize round trips.
  let surface_cap = cx.memo(move || (screen.get().1 - theme::BAR_ZONE as f32 - theme::GAP as f32 * 2.0).max(600.0));
  // Dynamic drawer list cap so CC + drawer stays within `surface_cap` even on 768p.
  let max_drawer_h = cx.memo(move || {
    let avail = screen.get().1 - theme::BAR_ZONE as f32 - theme::GAP as f32 * 3.0;
    (avail - 660.0).clamp(84.0, 240.0)
  });
  // the session button waiting for its confirming click
  let armed = cx.signal(None::<&'static str>);
  let disarm = cx.after(Duration::from_millis(2500), move || armed.set(None)).stopped();
  let drawer = cx.signal(Drawer::None);
  // a screenshot waiting for the panel's surface to leave the screen
  let shoot = cx.signal(false);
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
    side: Some((Edge::Right, theme::GAP)),
    max_height: Some(surface_cap),
    on_key: Some(keys),
    ..PanelShell::new(Panel::Cc, WIDTH)
  };
  let opened = shell.build(cx, output, panels, move |cx, shell| {
    // Reset synchronously before tiles/sliders initialize their chevron animations
    // so the previously open drawer's chevron never starts at 180° and flips back.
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
    Column::new()
      .gap(12)
      .style(Style::new().width(INNER))
      .child(staged(cx, shell, 0, header(cx)))
      .child(tiles(cx, shell, drawer, max_drawer_h, wifi_asking, wifi_password))
      .child(staged(cx, shell, 7, sliders(cx, drawer, max_drawer_h)))
      .child(staged(cx, shell, 8, pills(cx, shoot)))
      .child(staged(cx, shell, 9, session_row(cx, armed, disarm)))
  });
  let root = cx.clone();
  cx.effect(move || {
    if shoot.get() && !opened.surface.get() {
      shoot.set(false);
      session::screenshot(&root, false);
    }
  });
  cx.effect(move || {
    if !opened.shown.get() {
      armed.set(None);
      disarm.stop();
      wifi_asking.set(None);
      wifi_password.set(String::new());
    }
  });
  let _ = ui;
}

/// Square glyph button on a card background (the header's lock button).
fn card_button(cx: &Cx, code: u32) -> Button {
  let t = Theme::get(cx);
  let (hovered, held) = (cx.signal(false), cx.signal(false));
  let scale = cx.animate(move || if held.get() { 0.92 } else { 1.0 }, move || t.bouncy());
  let p = move || t.pal.get();
  Button::new(
    Row::new()
      .align(Align::Center)
      .justify(Justify::Center)
      .style(move || {
        let bg = if hovered.get() { p().card2 } else { p().card };
        Style::new()
          .width(38.0)
          .height(38.0)
          .radius(10.0)
          .background(bg)
          .scale(scale.get())
          .transition(t.canim())
          .transition_for(Property::Transform, Transition::new(0))
      })
      .child(glyph(cx, code, 19.0, move || {
        if hovered.get() { p().fg_bright } else { p().fg }
      })),
  )
  .hovered(hovered)
  .pressed(held)
}

fn header(cx: &Cx) -> Row {
  let (t, ui) = (Theme::get(cx), Ui::get(cx));
  let (info, clock) = (cx.system_info(), cx.clock(Precision::Minute));
  let uptime = move || {
    let boot = info.with(|i| i.boot_time)?;
    u64::try_from(clock.get().timestamp().as_second() - boot.as_second()).ok()
  };
  let p = move || t.pal.get();
  let user = std::env::var("USER").unwrap_or_default();
  Row::new()
    .align(Align::Center)
    .gap(14)
    .style(Style::new().height(52.0).padding(0, 4))
    .child(
      Row::new()
        .align(Align::Center)
        .justify(Justify::Center)
        .style(move || {
          Style::new()
            .width(46.0)
            .height(46.0)
            .radius(14.0)
            .background(p().accent_soft)
            .transition(t.canim())
        })
        .child(glyph(cx, 0xF0004, 24.0, move || p().blue)),
    )
    .child(
      Column::new()
        .style(Style::new().grow(1.0))
        .child(boxed(
          23.0,
          label(user, move || {
            text_style(t, 16.0, p().fg_bright).font(theme::font(16.0).weight(theme::DEMI_BOLD))
          }),
        ))
        .child(boxed(
          19.0,
          label(
            move || {
              let os = info.with(|i| {
                if i.os_name.is_empty() {
                  "linux".to_owned()
                } else {
                  i.os_name.to_lowercase()
                }
              });
              match uptime() {
                Some(s) => format!("{os} · up {}", uptime_text(s)),
                None => os,
              }
            },
            move || text_style(t, 13.0, p().muted),
          ),
        )),
    )
    .child(card_button(cx, 0xF033E).on_click(move |_| ui.lock()))
}

fn toggle_drawer(drawer: Signal<Drawer>, target: Drawer) {
  drawer.update(|d| *d = if *d == target { Drawer::None } else { target });
}

/// A quick-settings tile: a 38 px icon square, a label and an elided status
/// line. When on it fills with the accent and its text turns onAccent.
/// Pressing it squashes it with the bouncy spring. Tiles with `expand` also
/// get a chevron button (and right-click) to open their inline drawer.
#[allow(clippy::too_many_arguments)]
fn tile(
  cx: &Cx,
  shell: Shell,
  order: u32,
  name: &'static str,
  on: impl Fn() -> bool + 'static,
  available: impl Fn() -> bool + 'static,
  code: impl Fn() -> u32 + 'static,
  status: impl Fn() -> String + 'static,
  click: impl Fn(&Cx) + 'static,
  expand: Option<(Signal<Drawer>, Drawer)>,
) -> Column {
  let t = Theme::get(cx);
  let p = move || t.pal.get();
  let (hovered, held) = (cx.signal(false), cx.signal(false));
  let scale = cx.animate(move || if held.get() { 0.94 } else { 1.0 }, move || t.bouncy());
  let on = Rc::new(on);
  let available = Rc::new(available);
  // the mockup's white 20% veil, from palette colors that are near-white in both variants
  let veil = move |p: &Palette| (if p.dark { p.bright } else { p.mantle }).with_alpha(0.2);
  let (o1, o2, o3, o4, o5, o6) = (on.clone(), on.clone(), on.clone(), on.clone(), on.clone(), on.clone());
  let tile_w = (INNER - 10.0) / 2.0;
  let face = Row::new()
    .align(Align::Center)
    .gap(10)
    .child(
      Row::new()
        .align(Align::Center)
        .justify(Justify::Center)
        .style(move || {
          let p = p();
          let bg = if o1() { veil(&p) } else { p.card2 };
          Style::new()
            .width(32.0)
            .height(32.0)
            .radius(9.0)
            .shrink(0.0)
            .background(bg)
            .transition(t.canim())
        })
        .child(glyph(cx, code, 16.5, move || if o2() { p().on_accent } else { p().fg })),
    )
    .child(
      Column::new()
        .style(Style::new().grow(1.0).shrink(1.0).min_width(0.0))
        .child(boxed(
          18.0,
          label(name, move || {
            let ink = if o3() { p().on_accent } else { p().fg_bright };
            text_style(t, 12.5, ink).font(theme::font(12.5).weight(theme::DEMI_BOLD))
          }),
        ))
        .child(boxed(
          15.0,
          label(status, move || {
            let on = o4();
            text_style(t, 11.0, if on { p().on_accent } else { p().muted }).opacity(if on { 0.85 } else { 1.0 })
          }),
        )),
    );
  let a = available.clone();
  let mut main_btn = Button::new(face.style(move || {
    let bg = if o5() {
      p().blue
    } else if hovered.get() {
      p().card2
    } else {
      p().card
    };
    Style::new()
      .width(tile_w)
      .height(54.0)
      .padding_left(12)
      .padding_right(if expand.is_some() { 30 } else { 12 })
      .radius(theme::CARD_RADIUS)
      .background(bg)
      .opacity(if a() { 1.0 } else { 0.45 })
      .scale(scale.get())
      .transition(t.canim())
      .transition_for(Property::Transform, Transition::new(0))
  }))
  .enabled(move || available())
  .hovered(hovered)
  .pressed(held)
  .on_click(click);

  if let Some((drawer, target)) = expand {
    main_btn = main_btn.on_right_click(move |_| toggle_drawer(drawer, target));
    let (chev_hover, chev_held) = (cx.signal(false), cx.signal(false));
    let open = move || drawer.get() == target;
    let rot = cx.animate(move || if open() { 180.0 } else { 0.0 }, move || t.snap());
    let chev_scale = cx.animate(move || if chev_held.get() { 0.88 } else { 1.0 }, move || t.bouncy());
    let o7 = o6.clone();
    let chev = Button::new(
      Row::new()
        .align(Align::Center)
        .justify(Justify::Center)
        .style(move || Style::new().rotate(rot.get()))
        .child(glyph(cx, 0xF0140, 16.0, move || {
          if o6() {
            p().on_accent
          } else if open() || chev_hover.get() {
            p().blue
          } else {
            p().muted
          }
        })),
    )
    .style(move || {
      let bg = if chev_hover.get() || open() {
        if o7() { veil(&p()) } else { p().card2 }
      } else {
        Color::rgba(0, 0, 0, 0)
      };
      Style::new()
        .left(tile_w - 30.0)
        .top(15.0)
        .width(24.0)
        .height(32.0)
        .radius(7.0)
        .scale(chev_scale.get())
        .background(bg)
        .transition(t.canim())
    })
    .hovered(chev_hover)
    .pressed(chev_held)
    .on_click(move |_| toggle_drawer(drawer, target));
    staged(cx, shell, order, Stack::new().child(main_btn).child(chev))
  } else {
    staged(cx, shell, order, main_btn)
  }
}

/// Animated drawer slot directly beneath Row 1 (Wi-Fi / Bluetooth). Unfolds
/// smoothly in place between Row 1 and Row 2 with a sliding accent indicator
/// under the active tile, while dropping active scan/discovery guards at t = 0.
fn net_bt_drawer_slot(
  cx: &Cx,
  shell: Shell,
  drawer: Signal<Drawer>,
  max_drawer_h: Memo<f32>,
  wifi_asking: Signal<Option<WifiNetwork>>,
  wifi_password: Signal<String>,
) -> Column {
  let t = Theme::get(cx);
  let p = move || t.pal.get();
  let tile_w = (INNER - 10.0) / 2.0;
  let open = cx.memo(move || matches!(drawer.get(), Drawer::Wifi | Drawer::Bluetooth));
  let bt_active = cx.memo(move || shell.shown.get() && drawer.get() == Drawer::Bluetooth);
  // Remember which drawer is folding shut so its content stays visible while collapsing.
  let shown = cx.signal(None::<Drawer>);
  // Separate persistent tab memory so `pill_x` never animates back to Wi-Fi after close.
  let last_tab = cx.signal(Drawer::Wifi);
  let pill_slide = cx.signal(false);
  let inner_rect = cx.signal(Rect::new(0.0, 0.0, 0.0, 0.0));
  let bt_scanning = cx.signal(false);
  let pw_animating = cx.signal(false);
  cx.effect(move || {
    if !bt_active.get() && bt_scanning.get_untracked() {
      bt_scanning.set(false);
    }
  });

  let height = cx.animate(
    move || {
      if open.get() { inner_rect.get().height } else { 0.0 }
    },
    move || {
      if !open.get_untracked() {
        t.exit()
      } else if pw_animating.get_untracked() {
        // Track the inline Wi-Fi password reveal 1:1 without restarting a 457 ms spring.
        Transition::new(0)
      } else {
        t.panel()
      }
    },
  );
  let fade = cx.animate(
    move || if open.get() { 1.0 } else { 0.0 },
    move || {
      if open.get_untracked() { t.ease(220) } else { t.exit() }
    },
  );

  cx.effect(move || {
    if let d @ (Drawer::Wifi | Drawer::Bluetooth) = drawer.get() {
      // Only animate the indicator pill when switching directly between Wi-Fi and Bluetooth.
      pill_slide.set(shown.with_untracked(|prev| prev.is_some_and(|p| p != d)));
      last_tab.set(d);
      shown.set(Some(d));
    }
  });
  cx.effect(move || {
    if !open.get() && height.get() <= 0.5 && shown.with_untracked(Option::is_some) {
      shown.set(None);
    }
  });

  // Indicator pill snaps into place on first open and glides smoothly on Wi-Fi <-> Bluetooth.
  let pill_x = cx.animate(
    move || {
      if last_tab.get() == Drawer::Bluetooth {
        tile_w + 10.0 + tile_w / 2.0 - 24.0
      } else {
        tile_w / 2.0 - 24.0
      }
    },
    move || {
      if pill_slide.get_untracked() {
        t.snap()
      } else {
        Transition::new(0)
      }
    },
  );

  // Immediate scan/discovery guards: drop at t = 0 when drawer switches OR CC starts closing.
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

  let body = Column::new()
    .geometry(inner_rect)
    .style(move || {
      let f = fade.get();
      Style::new()
        .shrink(0.0)
        .padding_top(8)
        .opacity((f * 1.4).min(1.0))
        .translate(0.0, (1.0 - f) * -8.0)
    })
    .child(
      Row::new()
        .style(Style::new().height(6.0).width(INNER))
        .child(Row::new().style(move || {
          Style::new()
            .width(48.0)
            .height(3.0)
            .radius(1.5)
            .background(p().blue.with_alpha(0.85))
            .translate(pill_x.get(), 0.0)
            .transition(t.canim())
        })),
    )
    .child(Column::new().children_keyed(
      move || shown.get().into_iter().collect::<Vec<_>>(),
      |d: &Drawer| *d as u8,
      move |cx, d| match d.get_untracked() {
        Drawer::Wifi => drawers::wifi_drawer(cx, INNER, max_drawer_h, wifi_asking, wifi_password, pw_animating),
        _ => drawers::bluetooth_drawer(cx, INNER, max_drawer_h, bt_scanning, bt_active),
      },
    ));

  Column::new().child(guards).child(
    Column::new()
      .visible(move || open.get() || height.get() > 0.5)
      .style(move || Style::new().height(height.get().max(0.0)).clip(true))
      .child(body),
  )
}

fn tiles(
  cx: &Cx,
  shell: Shell,
  drawer: Signal<Drawer>,
  max_drawer_h: Memo<f32>,
  wifi_asking: Signal<Option<WifiNetwork>>,
  wifi_password: Signal<String>,
) -> Column {
  let s = Services::get(cx);
  let (net, bt, notifs) = (s.net, s.bt, s.notifs);
  let night = s.night;

  let row1 = Row::new()
    .gap(10)
    .child(tile(
      cx,
      shell,
      1,
      "Wi-Fi",
      move || net.wifi_enabled.get(),
      || true,
      // md-wifi_off, md-wifi_strength_outline (no network), md-wifi_strength_1..4
      move || {
        let strength = net.strength();
        if !net.wifi_enabled.get() {
          0xF05AA
        } else if net.network.with(Option::is_none) {
          0xF092F
        } else if strength > 0.75 {
          0xF0928
        } else if strength > 0.5 {
          0xF0925
        } else if strength > 0.25 {
          0xF0922
        } else {
          0xF091F
        }
      },
      move || {
        if !net.wifi_enabled.get() {
          return "Off".into();
        }
        let ssid = net.ssid();
        if ssid.is_empty() {
          "On · not connected".into()
        } else {
          ssid
        }
      },
      move |cx| net.set_wifi(cx, !net.wifi_enabled.get_untracked()),
      Some((drawer, Drawer::Wifi)),
    ))
    .child(tile(
      cx,
      shell,
      2,
      "Bluetooth",
      move || bt.enabled.get(),
      move || bt.available.get(),
      move || bt.glyph(),
      move || {
        if bt.available.get() {
          bt.summary()
        } else {
          "Unavailable".into()
        }
      },
      move |cx| bt.set_enabled(cx, !bt.enabled.get_untracked()),
      Some((drawer, Drawer::Bluetooth)),
    ));

  let row2 = Row::new()
    .gap(10)
    .child(tile(
      cx,
      shell,
      3,
      "Do not disturb",
      move || notifs.dnd.get(),
      || true,
      move || if notifs.dnd.get() { 0xF009B } else { 0xF009A },
      move || {
        if notifs.dnd.get() {
          "On · notifications wait".into()
        } else {
          "Off".into()
        }
      },
      move |_| notifs.dnd.update(|on| *on = !*on),
      None,
    ))
    .child(tile(
      cx,
      shell,
      4,
      "Night light",
      move || night.get(),
      || true,
      || 0xF0594,
      move || {
        if night.get() {
          format!("On · {KELVIN} K")
        } else {
          "Off".into()
        }
      },
      move |_| night.update(|on| *on = !*on),
      None,
    ));

  Column::new()
    .gap(10)
    .child(Column::new().child(row1).child(net_bt_drawer_slot(
      cx,
      shell,
      drawer,
      max_drawer_h,
      wifi_asking,
      wifi_password,
    )))
    .child(row2)
}

fn sliders(cx: &Cx, drawer: Signal<Drawer>, max_drawer_h: Memo<f32>) -> Column {
  let (t, s) = (Theme::get(cx), Services::get(cx));
  let p = move || t.pal.get();
  let audio = s.audio;
  let volume = ValueSlider {
    value: Rc::new(move || audio.percent.get() as f32),
    dim: Rc::new(move || audio.muted.get()),
    moved: Rc::new(move |cx, v| audio.set_volume(cx, v / 100.0)),
  };
  let audio_open = cx.memo(move || drawer.get() == Drawer::Audio);
  let (audio_hover, audio_held) = (cx.signal(false), cx.signal(false));
  let rot = cx.animate(move || if audio_open.get() { 180.0 } else { 0.0 }, move || t.snap());
  let btn_scale = cx.animate(move || if audio_held.get() { 0.88 } else { 1.0 }, move || t.bouncy());
  let mixer_btn = Button::new(
    Row::new()
      .align(Align::Center)
      .justify(Justify::Center)
      .style(move || Style::new().rotate(rot.get()))
      .child(glyph(cx, 0xF0140, 16.0, move || {
        if audio_open.get() || audio_hover.get() {
          p().blue
        } else {
          p().muted
        }
      })),
  )
  .style(move || {
    Style::new()
      .width(24.0)
      .height(24.0)
      .radius(7.0)
      .shrink(0.0)
      .scale(btn_scale.get())
      .background(if audio_open.get() || audio_hover.get() {
        p().card2
      } else {
        Color::rgba(0, 0, 0, 0)
      })
      .transition(t.canim())
  })
  .hovered(audio_hover)
  .pressed(audio_held)
  .on_click(move |_| toggle_drawer(drawer, Drawer::Audio));

  // Animated Audio mixer slot nested directly under Volume, above Brightness.
  let audio_rect = cx.signal(Rect::new(0.0, 0.0, 0.0, 0.0));
  let audio_h = cx.animate(
    move || {
      if audio_open.get() { audio_rect.get().height } else { 0.0 }
    },
    move || {
      if audio_open.get_untracked() {
        t.panel()
      } else {
        t.exit()
      }
    },
  );
  let audio_fade = cx.animate(
    move || if audio_open.get() { 1.0 } else { 0.0 },
    move || {
      if audio_open.get_untracked() {
        t.ease(220)
      } else {
        t.exit()
      }
    },
  );
  let audio_mounted = cx.memo(move || audio_open.get() || audio_h.get() > 0.5);
  let audio_slot = Column::new()
    .visible(move || audio_mounted.get())
    .style(move || Style::new().height(audio_h.get().max(0.0)).clip(true))
    .child(
      Column::new()
        .geometry(audio_rect)
        .style(move || {
          let f = audio_fade.get();
          Style::new()
            .shrink(0.0)
            .padding_top(12)
            .opacity((f * 1.4).min(1.0))
            .translate(0.0, (1.0 - f) * -8.0)
        })
        .children_keyed(
          move || {
            if audio_mounted.get() { vec![()] } else { vec![] }
          },
          |()| 0_u8,
          move |cx, _| drawers::audio_drawer(cx, INNER - 36.0, max_drawer_h),
        ),
    );

  let light = s.brightness;
  Column::new()
    .gap(14)
    .style(move || {
      Style::new()
        .padding(16, 18)
        .radius(theme::CARD_RADIUS)
        .background(t.pal.get().card)
        .transition(t.canim())
    })
    .child(
      Column::new()
        .child(
          Row::new()
            .gap(6)
            .align(Align::Center)
            .child(Column::new().style(Style::new().grow(1.0)).child(slider_row(
              cx,
              move || audio.glyph(),
              volume,
              Some(Rc::new(move |cx: &Cx| audio.toggle_mute(cx))),
            )))
            .child(mixer_btn),
        )
        .child(audio_slot),
    )
    .child_when(
      move || light.available.get(),
      move |cx| {
        let brightness = ValueSlider {
          value: Rc::new(move || light.percent.get() as f32),
          dim: Rc::new(|| false),
          moved: Rc::new(move |cx, v| light.set_percent(cx, v)),
        };
        Row::new()
          .gap(6)
          .align(Align::Center)
          .child(Column::new().style(Style::new().grow(1.0)).child(slider_row(
            cx,
            move || light.glyph(),
            brightness,
            None,
          )))
          .child(Row::new().style(Style::new().width(24.0).shrink(0.0)))
      },
    )
}

/// Wide glyph + text button (Wallpapers, Screenshot, Theme).
fn pill(cx: &Cx, code: u32, text: impl Fn() -> String + 'static, click: impl Fn(&Cx) + 'static) -> Button {
  let t = Theme::get(cx);
  let p = move || t.pal.get();
  let (hovered, held) = (cx.signal(false), cx.signal(false));
  let scale = cx.animate(move || if held.get() { 0.95 } else { 1.0 }, move || t.bouncy());
  let ink = move || if hovered.get() { p().fg_bright } else { p().fg };
  Button::new(
    Row::new()
      .gap(10)
      .align(Align::Center)
      .justify(Justify::Center)
      .style(move || {
        let bg = if hovered.get() { p().card2 } else { p().card };
        Style::new()
          .width((INNER - 20.0) / 3.0)
          .height(36.0)
          .radius(theme::CARD_RADIUS)
          .background(bg)
          .scale(scale.get())
          .transition(t.canim())
          .transition_for(Property::Transform, Transition::new(0))
      })
      .child(glyph(cx, code, 16.0, ink))
      .child(label(text, move || text_style(t, 12.5, ink()))),
  )
  .hovered(hovered)
  .pressed(held)
  .on_click(click)
}

fn pills(cx: &Cx, shoot: Signal<bool>) -> Row {
  let (t, ui) = (Theme::get(cx), Ui::get(cx));
  Row::new()
    .gap(10)
    .child(pill(
      cx,
      0xF0E09,
      || "Wallpapers".into(),
      move |_| ui.show(Panel::Picker),
    ))
    .child(pill(
      cx,
      0xF0E51,
      || "Screenshot".into(),
      move |_| {
        shoot.set(true);
        ui.close();
      },
    ))
    .child(pill(
      cx,
      0xF050E,
      move || {
        if t.pal.get().dark {
          "Frost".into()
        } else {
          "Dark".into()
        }
      },
      session::toggle_theme,
    ))
}

/// One session action: a 46 px rounded square with a label under it. It
/// lifts on hover (danger ones tint red). `armed` is the "click again to
/// confirm" state: red fill, "again?" and a bouncy pop.
fn power_button(
  cx: &Cx,
  code: u32,
  name: &'static str,
  danger: bool,
  armed: impl Fn() -> bool + Copy + 'static,
  width: f32,
) -> Button {
  let t = Theme::get(cx);
  let p = move || t.pal.get();
  let (hot, held) = (cx.signal(false), cx.signal(false));
  let lift = cx.animate(move || if hot.get() { -3.0 } else { 0.0 }, move || t.bouncy());
  let squash = cx.animate(move || if held.get() { 0.92 } else { 1.0 }, move || t.bouncy());
  let armed_now = cx.memo(armed);
  let pop = cx.sequence(
    1.0,
    move || armed_now.get(),
    move || {
      if armed_now.get_untracked() {
        vec![Step::to(0.85, Transition::new(0)), Step::to(1.0, t.bouncy())]
      } else {
        vec![]
      }
    },
  );
  let square = Row::new()
    .align(Align::Center)
    .justify(Justify::Center)
    .style(move || {
      let bg = if armed() {
        p().red
      } else if danger && hot.get() {
        p().red.with_alpha(0.22)
      } else {
        p().card2
      };
      Style::new()
        .width(46.0)
        .height(46.0)
        .radius(12.0)
        .background(bg)
        .scale(pop.value().get())
        .transition(Transition::new(t.ms(200)).easing(Easing::OutCubic))
    })
    .child(glyph(cx, code, 20.0, move || {
      if armed() {
        p().on_accent
      } else if danger && hot.get() {
        p().red
      } else {
        p().fg
      }
    }));
  Button::new(
    Column::new()
      .align(Align::Center)
      .style(Style::new().width(width).height(46.0 + 6.0 + 18.0))
      .child(
        Row::new()
          .style(move || Style::new().translate(0.0, lift.get()).scale(squash.get()))
          .child(square),
      )
      .child(Row::new().style(Style::new().height(6.0)))
      .child(boxed(
        18.0,
        label(
          move || {
            if armed() { "again?".into() } else { name.to_owned() }
          },
          move || {
            let color = if armed() {
              p().red
            } else if hot.get() {
              p().fg
            } else {
              p().muted
            };
            text_style(t, 12.0, color)
          },
        ),
      )),
  )
  .hovered(hot)
  .pressed(held)
}

fn session_row(cx: &Cx, armed: Signal<Option<&'static str>>, disarm: Timer) -> Row {
  let (t, ui) = (Theme::get(cx), Ui::get(cx));
  let session = move |cx: &Cx, kind: &'static str| {
    if kind == "lock" {
      ui.lock();
      return;
    }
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
      "suspend" => session::suspend(cx),
      "reboot" => session::reboot(cx),
      _ => session::poweroff(cx),
    }
  };
  let width = (INNER - 20.0 - 4.0 * 8.0) / 5.0;
  [
    ("lock", 0xF033E, "lock", false),
    ("logout", 0xF0343, "log out", false),
    ("suspend", 0xF0904, "suspend", false),
    ("reboot", 0xF0709, "reboot", true),
    ("off", 0xF0425, "power off", true),
  ]
  .into_iter()
  .fold(
    Row::new().gap(8).style(move || {
      Style::new()
        .padding_top(12)
        .padding_bottom(10)
        .padding_left(10)
        .padding_right(10)
        .radius(theme::CARD_RADIUS)
        .background(t.pal.get().card)
        .transition(t.canim())
    }),
    |row, (kind, code, name, danger)| {
      row.child(
        power_button(cx, code, name, danger, move || armed.get() == Some(kind), width)
          .on_click(move |cx| session(cx, kind)),
      )
    },
  )
}
