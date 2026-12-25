//! The notification server: popups under the bar's right end, and the
//! notification center, which keeps the history.

use crate::controls::{self, Panel};
use crate::panels::{self, EDGE, TOP};
use crate::pixel;
use crate::theme::*;
use crabshell::prelude::*;
use std::time::Duration;

const MAX_POPUPS: usize = 3;
const WIDTH: f32 = pxf(170.0);
/// The text inside a card's padding.
const TEXT_W: f32 = WIDTH - pxf(10.0);
/// A popup slides in from the right in four jumps, as the panels drop.
const SLIDE: Transition = Transition::new(160).easing(Easing::Steps(4));
const SLIDE_MS: Duration = Duration::from_millis(160);

/// Becomes the notification server. A popup is skipped while Do Not
/// Disturb is on, unless it is critical, and while the center is open,
/// since the center lists it.
pub fn serve(cx: &Cx) {
  let shell = controls::shell(cx);
  let server = cx.notifications();
  server.set_default_timeout(Duration::from_secs(6));
  let quiet = server.clone();
  server.on_notification(move |n| {
    let silenced = shell.dnd.get_untracked() && n.urgency != Urgency::Critical;
    if silenced || shell.panel(Panel::Notifs).get_untracked() {
      quiet.hide_popup(n.id);
    }
  });
  let popups = server.popups();
  cx.effect(move || {
    // Newest first: the oldest beyond three leave.
    let extra: Vec<u32> = popups.with(|all| all.iter().skip(MAX_POPUPS).map(|n| n.id).collect());
    for id in extra {
      server.hide_popup(id);
    }
  });
}

/// The popups, newest on top. The window exists only while one shows.
pub fn toasts(cx: &Cx, output: &Output) -> PanelWindow {
  let popups = cx.notifications().popups();
  PanelWindow::new(output)
    .visible(move || !popups.with(Vec::is_empty))
    .exit(SLIDE_MS)
    .anchors(Edge::Top | Edge::Right)
    .margins(Margins::new(TOP, EDGE, 0, 0))
    .layer(Layer::Overlay)
    .exclusive_zone(-1)
    .namespace("zenities-toast")
    .fit_content(true)
    .mask_content(true)
    .style(Style::new().font(BODY).color(TEXT))
    .child(
      Column::new()
        .gap(px(4))
        .children_keyed(move || popups.get(), |n| n.id, toast)
        .exit(SLIDE_MS),
    )
}

/// One popup. The pointer on it holds its countdown.
fn toast(cx: &Cx, n: Memo<Notification>) -> Button {
  let id = n.get_untracked().id;
  let leaving = cx.leaving();
  let x = cx.animate_from(
    WIDTH,
    move || if leaving.get() { WIDTH } else { 0.0 },
    SLIDE,
  );
  let hovered = cx.signal(false);
  let server = cx.notifications();
  cx.effect(move || server.hold_popup(id, hovered.get()));
  card(n)
    .style(move || {
      CARD
        .width(WIDTH)
        .padding(px(4), px(5))
        .translate(x.get().round(), 0.0)
    })
    .hovered(hovered)
}

/// A notification's app, summary, body and action buttons. A click runs
/// its default action, or else dismisses it, and raises its app's window.
fn card(n: Memo<Notification>) -> Button {
  let id = n.get_untracked().id;
  let critical = move || n.with(|n| n.urgency == Urgency::Critical);
  let actions = move || {
    n.with(|n| {
      n.actions
        .iter()
        .filter(|(key, _)| key != "default")
        .take(3)
        .cloned()
        .collect::<Vec<_>>()
    })
  };
  let text = |f: fn(&Notification) -> String| move || n.with(f);
  Button::new(
    Column::new()
      .gap(px(1))
      .style(Style::new().width(TEXT_W))
      .child(
        Row::new()
          .align(Align::Center)
          .child(
            Text::new(text(|n| {
              if n.app_name.is_empty() {
                "notice".into()
              } else {
                n.app_name.to_lowercase()
              }
            }))
            .elide(Elide::End)
            .style(move || ink(if critical() { PEACH } else { TAN }).max_width(TEXT_W - pxf(16.0))),
          )
          .child(Spacer::new())
          .child(
            Button::new(pixel::fixed(pixel::CLOSE, pxf(1.0), MUTED))
              .style(Style::new().padding(px(1), px(1)).radius(TILE_RADIUS))
              .hover_style(TILE_HOVER_STYLE)
              .accessible_name("Dismiss")
              .on_click(move |cx| cx.notifications().dismiss(id)),
          ),
      )
      .child(
        Text::new(text(|n| n.summary.clone()))
          .max_lines(2)
          .elide(Elide::End)
          .style(ink(PEACH).width(TEXT_W))
          .visible(move || n.with(|n| !n.summary.is_empty())),
      )
      .child(
        Text::new(text(|n| n.body.clone()))
          .max_lines(3)
          .elide(Elide::End)
          .style(ink(TEXT_SOFT).width(TEXT_W))
          .visible(move || n.with(|n| !n.body.is_empty())),
      )
      .child(
        Row::new()
          .gap(px(3))
          .wrap(true)
          .style(Style::new().padding_top(px(2)))
          .visible(move || !actions().is_empty())
          .children_keyed(
            actions,
            |(key, _)| key.clone(),
            move |_cx, action| {
              Button::new(
                Text::new(move || {
                  action
                    .with(|(key, label)| if label.is_empty() { key } else { label }.to_lowercase())
                })
                .elide(Elide::End)
                .style(ink(TEXT).max_width(TEXT_W - pxf(10.0))),
              )
              .style(
                Style::new()
                  .background(TRACK_DARK)
                  .radius(TILE_RADIUS)
                  .padding(px(1), px(5)),
              )
              .hover_style(Style::new().background(TEAL_DEEP))
              .on_click(move |cx| cx.notifications().invoke(id, &action.get_untracked().0))
            },
          ),
      ),
  )
  .hover_style(TILE_HOVER_STYLE)
  .on_click(move |cx| {
    let n = n.get_untracked();
    if let Some(window) = cx.notification_toplevel(&n) {
      cx.toplevels().activate(window);
    }
    let server = cx.notifications();
    if n.actions.iter().any(|(key, _)| key == "default") {
      server.invoke(n.id, "default");
    } else {
      server.dismiss(n.id);
    }
  })
}

/// The notification center: the history, newest first, with Do Not
/// Disturb and Clear all.
pub fn center(cx: &Cx, output: &Output, _open: Signal<bool>) -> PanelWindow {
  let dnd = controls::shell(cx).dnd;
  let list = cx.notifications().list();
  let any = move || list.with(|l| !l.is_empty());
  let small = |label: Box<dyn Fn() -> String>, on: Box<dyn Fn() -> bool>| {
    Button::new(Text::new(label).style(move || ink(if on() { PEACH } else { MUTED })))
      .style(TILE_BOX.padding(px(1), px(5)))
      .hover_style(TILE_HOVER_STYLE)
  };
  let card = Column::new()
    .style(CARD.width(WIDTH + pxf(12.0)))
    .padding(px(6), px(6))
    .gap(px(5))
    .child(
      Row::new()
        .align(Align::Center)
        .gap(px(4))
        .child(Text::new("alerts").style(ink(TAN)))
        .child(Spacer::new())
        .child(
          small(Box::new(|| "dnd".into()), Box::new(move || dnd.get()))
            .accessible_name("Do not disturb")
            .on_click(move |_| dnd.update(|on| *on = !*on)),
        )
        .child(
          small(Box::new(|| "clear".into()), Box::new(any))
            .accessible_name("Clear all")
            .enabled(any)
            .on_click(|cx| cx.notifications().clear()),
        ),
    )
    .child(
      ScrollView::new(Column::new().gap(px(4)).children_keyed(
        move || list.with(|l| l.iter().rev().cloned().collect()),
        |n: &Notification| n.id,
        |_cx, n| card(n).style(TILE_BOX.padding(px(4), px(5))),
      ))
      .style(Style::new().max_height(pxf(240.0)))
      .visible(any),
    )
    .child(
      Text::new("all caught up")
        .style(ink(MUTED).padding(px(6), 0))
        .visible(move || !any()),
    );
  panels::window(
    output,
    Edge::Top | Edge::Right,
    Margins::new(TOP, EDGE, 0, 0),
    card,
  )
}
