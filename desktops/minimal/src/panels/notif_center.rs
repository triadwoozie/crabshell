//! Minimal Notification Center: compact hairline-separated TUI list
//! anchored flush top-left beneath the far-left bar trigger.

use std::time::{Duration, SystemTime};

use crabshell::prelude::*;

use crate::components::{PanelShell, label, screen_size, text_style, tui_button};
use crate::services::{Services, notifs::focus_app};
use crate::theme::{self, Theme};
use crate::ui::{Panel, Ui};

const WIDTH: u32 = 320;

fn ago(received: SystemTime, now: SystemTime) -> String {
  let m = (now
    .duration_since(received)
    .unwrap_or_default()
    .as_secs_f64()
    / 60.0)
    .round() as u64;
  if m < 1 {
    "now".into()
  } else if m < 60 {
    format!("{m}m")
  } else {
    format!("{}h", (m as f64 / 60.0).round())
  }
}

pub fn notif_center(cx: &Cx, output: &Output) {
  let notifs = Services::get(cx).notifs;
  let screen = screen_size(cx, output);
  let shell = PanelShell {
    side: Some(Edge::Left),
    ..PanelShell::new(Panel::Notifs, WIDTH)
  };

  shell.build(cx, output, move |cx, shell| {
    let t = Theme::get(cx);
    let p = move || t.pal.get();
    let history = notifs.history;
    let count = cx.memo(move || history.with(Vec::len));
    let now = cx.signal(SystemTime::now());
    let offset = cx.signal(0.0_f32);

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

    let dnd = notifs.dnd;
    let has_any = move || count.get() > 0;
    let clear_btn = Button::new(label("CLEAR", move || {
      text_style(theme::FONT_SMALL, p().muted)
    }))
    .visible(has_any)
    .style(Style::new().width(WIDTH as f32).height(38.0).radius(0.0))
    .cursor(CursorShape::Pointer)
    .on_click(move |cx| cx.notifications().clear());

    let max_list = move || (screen.get().1 - theme::BAR_ZONE as f32 - 120.0).clamp(120.0, 520.0);
    let list_rect = cx.signal(Rect::new(0.0, 0.0, 0.0, 0.0));
    let list_h = move || {
      if count.get() > 0 {
        list_rect.get().height.min(max_list()).max(64.0)
      } else {
        72.0
      }
    };

    let list = Column::new()
      .gap(4)
      .geometry(list_rect)
      .style(Style::new().shrink(0.0))
      .children_keyed(
        move || history.with(|all| all.iter().rev().cloned().collect::<Vec<_>>()),
        |n: &Notification| n.id,
        move |cx, n| row(cx, t, n, now),
      );

    let empty = Row::new()
      .align(Align::Center)
      .justify(Justify::Center)
      .visible(move || !has_any())
      .style(Style::new().height(72.0))
      .child(label(
        move || {
          String::from(if dnd.get() {
            "-- do not disturb --"
          } else {
            "-- no notifications --"
          })
        },
        move || text_style(theme::FONT_SMALL, p().comment),
      ));

    Column::new()
      .style(Style::new().width(WIDTH as f32))
      .child(
        Stack::new()
          .style(move || Style::new().height(list_h()))
          .child(
            ScrollView::new(list)
              .offset(offset)
              .overshoot(false)
              .visible(has_any)
              .style(move || Style::new().height(list_h())),
          )
          .child(empty),
      )
      .child(clear_btn)
  });
}

fn row(cx: &Cx, t: Theme, n: Memo<Notification>, now: Signal<SystemTime>) -> Button {
  let ui = Ui::get(cx);
  let p = move || t.pal.get();
  let id = n.get_untracked().id;
  let critical = move || n.with(|n| n.urgency == Urgency::Critical);

  let top_line = Row::new()
    .align(Align::Center)
    .justify(Justify::SpaceBetween)
    .child(label(
      move || {
        let app = n.with(|n| {
          if n.app_name.is_empty() {
            "notify".to_owned()
          } else {
            n.app_name.clone()
          }
        });
        if critical() { format!("! {app}") } else { app }
      },
      move || {
        text_style(
          theme::FONT_SMALL,
          if critical() { p().red } else { p().blue },
        )
      },
    ))
    .child(
      Row::new()
        .gap(8)
        .align(Align::Center)
        .child(label(
          move || ago(n.with(|n| n.received), now.get()),
          move || text_style(theme::FONT_TINY, p().comment),
        ))
        .child(
          tui_button("[x]", move |h| if h { p().red } else { p().comment })
            .on_click(move |cx| cx.notifications().dismiss(id)),
        ),
    );

  let summary = Text::new(move || n.get().summary)
    .max_lines(2)
    .elide(Elide::End)
    .visible(move || n.with(|n| !n.summary.is_empty()))
    .style(move || {
      text_style(theme::FONT_SIZE, p().fg_bright)
        .font(theme::font(theme::FONT_SIZE).weight(theme::DEMI_BOLD))
    });

  let body = Text::new(move || n.with(|n| n.body.split_whitespace().collect::<Vec<_>>().join(" ")))
    .max_lines(3)
    .elide(Elide::End)
    .visible(move || n.with(|n| !n.body.trim().is_empty()))
    .style(move || text_style(theme::FONT_SMALL, p().muted));

  let actions = Row::new()
    .wrap(true)
    .gap(6)
    .style(Style::new().padding_top(4))
    .visible(move || n.with(|n| n.actions.iter().any(|(k, _)| k != "default")))
    .children_keyed(
      move || {
        n.get()
          .actions
          .into_iter()
          .filter(|(k, _)| k != "default")
          .take(3)
          .collect::<Vec<_>>()
      },
      |(k, _): &(String, String)| k.clone(),
      move |_, action| {
        tui_button(
          move || {
            let (k, text) = action.get();
            format!("[{}]", if text.is_empty() { k } else { text })
          },
          move |h| if h { p().blue } else { p().fg },
        )
        .on_click(move |cx| {
          cx.notifications().invoke(id, &action.get_untracked().0);
          ui.close();
        })
      },
    );

  Button::new(
    Column::new()
      .gap(4)
      .style(Style::new().grow(1.0).padding(8, 12))
      .child(top_line)
      .child(summary)
      .child(body)
      .child(actions),
  )
  .cursor(CursorShape::Pointer)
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
  })
}
