//! Notification center, on the left under the Gentoo icon (ui.open ==
//! Notifs; Super+N or a click on the Gentoo icon). Every notification in the
//! history, newest first, scrolling once it is taller than the screen
//! allows; a do-not-disturb toggle and "Clear all" in the header.

use std::time::{Duration, SystemTime};

use crabshell::prelude::*;

use crate::components::{PanelShell, Panels, app_icon, boxed, glyph, label, screen_size, text_style};
use crate::panels::dash::{IconButton, icon_button, paint};
use crate::services::{Services, notifs::focus_app};
use crate::theme::{self, Palette, Theme};
use crate::ui::{Panel, Ui};

const WIDTH: u32 = 370;
const PAD: f32 = 14.0;

fn ago(received: SystemTime, now: SystemTime) -> String {
  let m = (now.duration_since(received).unwrap_or_default().as_secs_f64() / 60.0).round() as u64;
  if m < 1 {
    "now".into()
  } else if m < 60 {
    format!("{m} min")
  } else {
    format!("{} h", (m as f64 / 60.0).round())
  }
}

/// Glyph + palette slot by app name; anything unknown gets a bell in a
/// color picked from the name, so one app keeps one color.
fn style_for(n: &Notification) -> (u32, fn(&Palette) -> Color) {
  if n.urgency == Urgency::Critical {
    return (0xF0026, |p| p.red); // md-alert
  }
  let a = n.app_name.to_lowercase();
  let any = |names: &[&str]| names.iter().any(|name| a.contains(name));
  let table: [(&[&str], u32, fn(&Palette) -> Color); 10] = [
    (
      &["portage", "emerge", "eix", "pacman", "yay", "paru", "cachy"],
      0xF03D6,
      |p| p.violet,
    ), // md-package_variant
    (&["screenshot", "grim", "satty", "swappy"], 0xF0E51, |p| p.blue), // md-monitor_screenshot
    (&["weather"], 0xF0597, |p| p.cyan),                               // md-weather_rainy
    (&["batter", "power", "upower"], 0xF12A3, |p| p.yellow),           // md-battery_high
    (&["librewolf", "firefox", "browser"], 0xF0239, |p| p.green),      // md-firefox
    (&["thunar", "dolphin", "files", "nautilus"], 0xF024B, |p| p.yellow), // md-folder
    (&["mail", "thunderbird"], 0xF01EE, |p| p.blue),                   // md-email
    (&["telegram", "signal", "discord", "chat", "message"], 0xF0369, |p| {
      p.cyan
    }), // md-message_text
    (&["music", "spotify", "mpv", "player"], 0xF0387, |p| p.pink),     // md-music_note
    (&["ghostty", "terminal", "foot", "kitty"], 0xF018D, |p| p.slate), // md-console
  ];
  if let Some((_, g, c)) = table.iter().find(|(names, _, _)| any(names)) {
    return (*g, *c);
  }
  const SLOTS: [fn(&Palette) -> Color; 6] = [
    |p| p.blue,
    |p| p.violet,
    |p| p.cyan,
    |p| p.green,
    |p| p.yellow,
    |p| p.pink,
  ];
  let h = a
    .encode_utf16()
    .fold(0_u32, |h, c| h.wrapping_mul(31).wrapping_add(c as u32));
  (0xF009A, SLOTS[h as usize % SLOTS.len()]) // md-bell
}

pub fn notif_center(cx: &Cx, output: &Output, panels: Panels) {
  let notifs = Services::get(cx).notifs;
  let screen = screen_size(cx, output);
  let shell = PanelShell {
    side: Some((Edge::Left, theme::GAP)),
    ..PanelShell::new(Panel::Notifs, WIDTH)
  };
  shell.build(cx, output, panels, move |cx, shell| {
    let t = Theme::get(cx);
    let p = move || t.pal.get();
    let history = notifs.history;
    let count = cx.memo(move || history.with(Vec::len));
    let now = cx.signal(SystemTime::now());
    let offset = cx.signal(0.0_f32);
    // the toasts are all in the list now
    let opened = shell.opened;
    let server = cx.notifications();
    let popups = notifs.popups;
    cx.effect(move || {
      opened.get();
      now.set(SystemTime::now());
      offset.set(0.0);
      for id in popups.with_untracked(|all| all.iter().map(|n| n.id).collect::<Vec<_>>()) {
        server.hide_popup(id);
      }
    });
    cx.interval(Duration::from_secs(20), move || now.set(SystemTime::now()));
    // rows built with the panel are there already; later ones pop in
    let built = cx.signal(false);
    // Clear all: each row slides out a little after the one above it
    let clearing = cx.signal(false);
    cx.effect(move || {
      if count.get() > 0 {
        clearing.set(false);
      }
    });

    let dnd = notifs.dnd;
    let dnd_button = IconButton {
      glyph_size: 17.0,
      fg: paint(move |p| if dnd.get() { p.blue } else { p.muted }),
      bg: paint(move |p| {
        if dnd.get() {
          p.accent_soft
        } else {
          Color::rgba(0, 0, 0, 0)
        }
      }),
      ..IconButton::default()
    };
    let (clear_hovered, clear_held) = (cx.signal(false), cx.signal(false));
    let clear_scale = cx.animate(move || if clear_held.get() { 0.94 } else { 1.0 }, move || t.bouncy());
    let enabled = move || count.get() > 0;
    let clear_fade = cx.animate(
      move || if enabled() { 1.0 } else { 0.45 },
      move || Transition::new(t.ms(160)).easing(Easing::Linear),
    );
    let root = cx
      .service::<crate::Root>()
      .expect("the root closure provides its context")
      .0
      .clone();
    let clear = Button::new(
      Row::new()
        .align(Align::Center)
        .justify(Justify::Center)
        .style(move || {
          let bg = if clear_hovered.get() {
            p().card2
          } else {
            p().card2.with_alpha(0.0)
          };
          Style::new()
            .height(30.0)
            .padding(0, 8)
            .radius(8.0)
            .background(bg)
            .transition(t.canim())
            .scale(clear_scale.get())
        })
        .child(label("Clear all", move || {
          text_style(t, 13.0, if clear_hovered.get() { p().fg_bright } else { p().muted })
        })),
    )
    .style(move || Style::new().opacity(clear_fade.get()))
    .enabled(enabled)
    .hovered(clear_hovered)
    .pressed(clear_held)
    .on_click(move |_| {
      clearing.set(true);
      // the rows slide out one after another, then the history goes
      let rows = count.get_untracked() as u64;
      let server = root.notifications();
      root.after(Duration::from_millis(160 + rows * 40), move || server.clear());
    });

    let header = Row::new()
      .align(Align::Center)
      .style(Style::new().height(34.0))
      .child(
        Row::new()
          .gap(10)
          .align(Align::Center)
          .style(Style::new().padding_left(4))
          .child(label("Notifications", move || {
            text_style(t, 16.0, p().fg_bright).font(theme::font(16.0).weight(theme::DEMI_BOLD))
          }))
          .child(
            Row::new()
              .align(Align::Center)
              .justify(Justify::Center)
              .visible(enabled)
              .style(move || {
                Style::new()
                  .min_width(22.0)
                  .height(20.0)
                  .padding(0, 6)
                  .radius(10.0)
                  .background(p().accent_soft)
                  .transition(t.canim())
              })
              .child(Text::new(move || count.get().to_string()).style(move || {
                let font = theme::font(12.0)
                  .weight(theme::DEMI_BOLD)
                  .features(&[FontFeature::TABULAR_NUMBERS]);
                Style::new().font(font).color(p().blue)
              })),
          ),
      )
      .child(Spacer::new())
      .child(
        Row::new()
          .gap(6)
          .align(Align::Center)
          .child(
            icon_button(cx, dnd_button, move || notifs.glyph(), || true).on_click(move |_| dnd.update(|on| *on = !*on)),
          )
          .child(clear),
      );

    // the list scrolls past this: the screen below the bar, less the header
    let max_list = move || screen.get().1 - theme::BAR_ZONE as f32 - theme::GAP as f32 * 3.0 - PAD * 2.0 - 34.0 - 12.0;
    let list_rect = cx.signal(Rect::new(0.0, 0.0, 0.0, 0.0));
    let list_h = cx.animate(
      move || {
        if count.get() > 0 {
          list_rect.get().height.min(max_list())
        } else {
          86.0
        }
      },
      move || t.snap(),
    );
    let list = Column::new()
      .gap(8)
      .geometry(list_rect)
      .style(Style::new().shrink(0.0))
      .children_keyed(
        move || history.with(|all| all.iter().rev().cloned().collect::<Vec<_>>()),
        |n: &Notification| n.id,
        move |cx, n| row(cx, n, now, built, clearing, history),
      )
      .exit(Duration::from_millis(400))
      .displaced(move || t.snap());
    let empty_fade = cx.animate(
      move || if enabled() { 0.0 } else { 1.0 },
      move || Transition::new(t.ms(220)).easing(Easing::Linear),
    );
    let empty = Column::new()
      .gap(8)
      .align(Align::Center)
      .justify(Justify::Center)
      .visible(move || empty_fade.get() > 0.0)
      .style(move || Style::new().opacity(empty_fade.get()))
      .child(glyph(
        cx,
        move || if dnd.get() { 0xF009B } else { 0xF00A0 },
        26.0,
        move || p().comment,
      ))
      .child(label(
        move || {
          if dnd.get() {
            "Do not disturb is on.".into()
          } else {
            "You're all caught up.".into()
          }
        },
        move || text_style(t, theme::FONT_SIZE, p().comment),
      ));
    built.set(true);
    Column::new().gap(12).child(header).child(
      Stack::new()
        .style(move || Style::new().height(list_h.get()))
        .child(
          ScrollView::new(list)
            .offset(offset)
            .overshoot(false)
            .style(move || Style::new().height(list_h.get())),
        )
        .child(empty),
    )
  });
}

/// One notification: tinted app tile (the notification's image or app icon
/// when it has one), summary, "app · body", age, a dismiss button, and any
/// action pills. Clicking the row focuses the sending app (and invokes its
/// default action if it registered one).
fn row(
  cx: &Cx,
  n: Memo<Notification>,
  now: Signal<SystemTime>,
  built: Signal<bool>,
  clearing: Signal<bool>,
  history: ReadSignal<Vec<Notification>>,
) -> Column {
  let (t, ui) = (Theme::get(cx), Ui::get(cx));
  let p = move || t.pal.get();
  let id = n.get_untracked().id;
  let style = cx.memo(move || n.with(style_for));
  let tint = move || (style.get().1)(&p());
  let hovered = cx.signal(false);
  // pop in when created
  let appear = built
    .get_untracked()
    .then(|| cx.sequence_now(0.0, vec![Step::to(1.0, t.panel())]).value());
  let appear = move || appear.map_or(1.0, |a| a.get());
  // slide out to the right; Clear all staggers by place in the list
  let index = cx.signal(0_usize);
  cx.effect(move || {
    if let Some(i) = history.with(|all| all.iter().rev().position(|n| n.id == id)) {
      index.set(i);
    }
  });
  let leaving = cx.leaving();
  let out = cx.animate(
    move || if leaving.get() || clearing.get() { 1.0 } else { 0.0 },
    move || {
      let delay = if clearing.get_untracked() {
        40 * index.get_untracked() as u32
      } else {
        0
      };
      Transition::new(t.ms(160)).easing(Easing::InCubic).delay(t.ms(delay))
    },
  );

  let picture = cx.memo(move || n.with(|n| n.image.clone()));
  let icon = cx.memo({
    let cx = cx.clone();
    move || n.with(|n| cx.app_icon(&n.app_icon, 22))
  });
  let picture_status = cx.signal(ImageStatus::Empty);
  let show_image = move || picture.with(Option::is_some) && picture_status.get() != ImageStatus::Failed;
  let show_icon = move || !show_image() && icon.with(Option::is_some);
  let tile = Stack::new()
    .style(move || {
      Style::new()
        .width(34.0)
        .height(34.0)
        .radius(10.0)
        .clip(true)
        .shrink(0.0)
        .background(tint().with_alpha(0.18))
        .transition(t.canim())
    })
    .child(
      Row::new()
        .align(Align::Center)
        .justify(Justify::Center)
        .visible(move || !show_image() && !show_icon())
        .child(glyph(cx, move || style.get().0, 18.0, tint)),
    )
    .child(
      Row::new()
        .align(Align::Center)
        .justify(Justify::Center)
        .visible(show_icon)
        .child(app_icon(icon, 22, tint)),
    )
    .child(
      Image::from_source(move || picture.get())
        .width(34)
        .height(34)
        .fit(Fit::Cover)
        .status(picture_status)
        .visible(show_image),
    );

  let text = Column::new()
    .style(Style::new().grow(1.0).shrink(1.0).min_width(0.0))
    .child(boxed(
      20.0,
      label(
        move || n.get().summary,
        move || text_style(t, 14.0, p().fg_bright).font(theme::font(14.0).weight(theme::DEMI_BOLD)),
      ),
    ))
    .child(boxed(
      19.0,
      label(
        move || {
          n.with(|n| {
            let app = if n.app_name.is_empty() { "notify" } else { &n.app_name };
            let body = n.body.split_whitespace().collect::<Vec<_>>().join(" ");
            if body.is_empty() {
              app.to_owned()
            } else {
              format!("{app} · {body}")
            }
          })
        },
        move || text_style(t, 13.0, p().muted),
      ),
    ));
  let close = IconButton {
    size: 26.0,
    radius: 7.0,
    glyph_size: 14.0,
    fg: paint(|p| p.comment),
    hover_bg: paint(|p| p.card),
    ..IconButton::default()
  };
  let right = Row::new()
    .gap(6)
    .align(Align::Center)
    .child(label(
      move || ago(n.with(|n| n.received), now.get()),
      move || text_style(t, 12.0, p().comment),
    ))
    .child(icon_button(cx, close, || 0xF0156, || true).on_click(move |cx| cx.notifications().dismiss(id)));

  let main = Button::new(
    Row::new()
      .gap(12)
      .align(Align::Center)
      .style(Style::new().grow(1.0).shrink(1.0).min_width(0.0))
      .child(tile)
      .child(text),
  )
  .style(Style::new().grow(1.0).shrink(1.0).min_width(0.0))
  .hovered(hovered)
  .on_click(move |cx| {
    let notif = n.get_untracked();
    let has_default = notif.actions.iter().any(|(k, _)| k == "default");
    if has_default {
      cx.notifications().invoke(id, "default");
    }
    let focused = focus_app(cx, &notif);
    if has_default || focused {
      ui.close();
    }
  });

  let actions = Row::new()
    .wrap(true)
    .gap(6)
    .style(Style::new().padding_left(46).padding_top(6))
    .visible(move || n.with(|n| n.actions.iter().any(|(key, _)| key != "default")))
    .children_keyed(
      move || {
        n.get()
          .actions
          .into_iter()
          .filter(|(key, _)| key != "default")
          .take(3)
          .collect::<Vec<_>>()
      },
      |(key, _): &(String, String)| key.clone(),
      move |cx, action| {
        let (btn_hover, btn_held) = (cx.signal(false), cx.signal(false));
        let scale = cx.animate(move || if btn_held.get() { 0.94 } else { 1.0 }, move || t.bouncy());
        Button::new(label(
          move || {
            let (key, text) = action.get();
            if text.is_empty() { key } else { text }
          },
          move || {
            text_style(t, theme::FONT_TINY, if btn_hover.get() { p().blue } else { p().fg })
              .font(theme::font(theme::FONT_TINY).weight(theme::DEMI_BOLD))
          },
        ))
        .style(move || {
          Style::new()
            .height(24.0)
            .padding(0, 10)
            .radius(8.0)
            .background(if btn_hover.get() { p().accent_soft } else { p().card })
            .scale(scale.get())
            .transition(t.canim())
        })
        .hovered(btn_hover)
        .pressed(btn_held)
        .on_click(move |cx| {
          cx.notifications().invoke(id, &action.get_untracked().0);
          ui.close();
        })
      },
    );

  Column::new()
    .style(move || {
      let a = appear();
      Style::new()
        .min_height(59.0)
        .padding_top(10)
        .padding_bottom(10)
        .padding_left(12)
        .padding_right(8)
        .radius(9.0)
        .background(if hovered.get() { p().card } else { p().card2 })
        .opacity((a * 1.6).min(1.0) * (1.0 - out.get()))
        .scale(0.96 + 0.04 * a)
        .translate(40.0 * out.get(), 0.0)
        .transition(t.canim())
    })
    .child(Row::new().gap(8).align(Align::Center).child(main).child(right))
    .child(actions)
}
