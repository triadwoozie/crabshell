//! Notification popups (replaces mako): a stack in the top-right corner under
//! the bar (layer_effects "rime-toast": blur), pushed left while the control
//! center is open. Source: the server's popups, newest first, at most 3. A
//! toast that leaves fades out first and is removed afterwards.

use std::time::Duration;

use crabshell::prelude::*;

use crate::components::{glyph, label, surface, text_style};
use crate::services::{Services, notifs::focus_app};
use crate::theme::{self, Theme};
use crate::ui::{Panel, Ui};

const WIDTH: f32 = 340.0;

pub fn toasts(cx: &Cx, output: &Output) -> PanelWindow {
  let (t, ui, notifs) = (Theme::get(cx), Ui::get(cx), Services::get(cx).notifs);
  let popups = notifs.popups;
  let right = cx.animate(
    move || {
      if ui.is_open(Panel::Cc) {
        super::cc::WIDTH as f32 + (theme::GAP * 3) as f32
      } else {
        theme::GAP as f32
      }
    },
    move || t.panel(),
  );
  PanelWindow::new(output)
    // kept up while the last toast fades out
    .visible(move || !popups.with(Vec::is_empty))
    .exit(Duration::from_millis(400))
    .anchors(Edge::Top | Edge::Right)
    .layer(Layer::Overlay)
    .exclusive_zone(-1)
    .namespace("rime-toast")
    .margins(move || Margins::new(theme::BAR_ZONE + theme::GAP, right.get().round() as i32, 0, 0))
    .width(WIDTH as u32)
    .fit_content(true)
    .mask_content(true)
    .child(
      Column::new()
        .gap(10)
        .children_keyed(
          move || popups.get(),
          |n: &Notification| n.id,
          move |cx, n| toast(cx, t, n),
        )
        .exit(Duration::from_millis(400))
        .displaced(move || t.panel()),
    )
}

/// What fills the tile: the notification's image (pixels, a file or a theme
/// icon name), or an app_icon given as a picture file (screenshot tools pass
/// the shot).
fn image_source(n: &Notification) -> Option<IconSource> {
  n.image.clone().or_else(|| {
    let a = n.app_icon.strip_prefix("file://").unwrap_or(&n.app_icon);
    let lower = a.to_lowercase();
    let picture = [".png", ".jpg", ".jpeg", ".webp"].iter().any(|e| lower.ends_with(e));
    (a.starts_with('/') && picture).then(|| IconSource::File(a.into()))
  })
}

/// Otherwise the app icon, drawn icon-sized on the tinted tile.
fn icon_source(cx: &Cx, n: &Notification) -> Option<IconSource> {
  let i = n.app_icon.strip_prefix("file://").unwrap_or(&n.app_icon);
  if i.is_empty() {
    None
  } else if i.starts_with('/') {
    Some(IconSource::File(i.into()))
  } else {
    cx.icon_path(i, 24).map(|_| IconSource::Name(i.to_owned()))
  }
}

fn toast(cx: &Cx, t: Theme, n: Memo<Notification>) -> Row {
  let id = n.get_untracked().id;
  let notifs = cx.notifications();
  let leaving = cx.leaving();
  let critical = cx.memo(move || n.with(|n| n.urgency == Urgency::Critical));
  let accent = move || {
    if critical.get() {
      t.pal.get().red
    } else {
      t.pal.get().blue
    }
  };
  let wf = cx.animate_from(
    0.4,
    move || if leaving.get() { 0.86 } else { 1.0 },
    move || if leaving.get_untracked() { t.exit() } else { t.ease(300) },
  );
  let opacity = cx.animate_from(
    0.0,
    move || if leaving.get() { 0.0 } else { 1.0 },
    move || if leaving.get_untracked() { t.exit() } else { t.ease(240) },
  );
  let frame_x = move || (WIDTH * (1.0 - wf.get())).round();

  // life: shrinks over the timeout, pauses on hover; in power saver there is
  // no bar, and leaving starts the whole timeout over
  let hovered = cx.signal(false);
  let held = notifs.clone();
  let mut was_hovered = false;
  cx.effect(move || {
    let on = hovered.get();
    if was_hovered && !on && t.solid.get_untracked() {
      held.restart_popup(id);
    }
    was_hovered = on;
    held.hold_popup(id, on);
  });
  let popups = notifs.popups();
  let counting = notifs.clone();
  let time =
    cx.frames(move || !hovered.get() && !t.solid.get() && popups.with(|_| counting.popup_time_left(id).is_some()));
  let timed = notifs.clone();
  let life = cx.memo(move || {
    time.get();
    // a replacement fills the bar again, even while it is held
    popups.with(|_| ());
    timed
      .popup_time_left(id)
      .map(|(left, whole)| left.as_secs_f32() / whole.as_secs_f32())
  });

  let tile_pic = cx.memo(move || n.with(image_source));
  let tile_icon = cx.memo({
    let cx = cx.clone();
    move || n.with(|n| icon_source(&cx, n))
  });
  // a missing or bad picture falls back to the app icon, then the bell
  let pic_status = cx.signal(ImageStatus::Empty);
  let pic_ok = move || pic_status.get() == ImageStatus::Ready;
  let tile = Stack::new()
    .style(move || {
      Style::new()
        .width(38.0)
        .height(38.0)
        .radius(10.0)
        .clip(true)
        .shrink(0.0)
        .background(accent().with_alpha(0.18))
        .transition(t.canim())
    })
    .child(
      Row::new()
        .align(Align::Center)
        .justify(Justify::Center)
        .visible(move || !pic_ok() && tile_icon.with(Option::is_none))
        .child(glyph(cx, 0xF009A, theme::GLYPH_SIZE, accent)),
    )
    .child(
      Row::new()
        .align(Align::Center)
        .justify(Justify::Center)
        .visible(move || !pic_ok() && tile_icon.with(Option::is_some))
        .child(Icon::new(move || tile_icon.get().unwrap_or(IconSource::Name(String::new()))).size(24)),
    )
    .child(
      Image::from_source(move || tile_pic.get())
        .width(38)
        .height(38)
        .fit(Fit::Cover)
        .status(pic_status)
        .preload(move || !pic_ok()),
    );

  let p = move || t.pal.get();
  let meta = Row::new()
    .gap(8)
    .align(Align::Center)
    .style(Style::new().height(17.0))
    .child(label(
      move || {
        n.with(|n| {
          if n.app_name.is_empty() {
            "Notification".into()
          } else {
            n.app_name.clone()
          }
        })
      },
      move || text_style(t, theme::FONT_TINY, p().comment).max_width(222.0 - 40.0),
    ))
    .child(label("now", move || text_style(t, theme::FONT_TINY, p().comment)));
  let summary = Text::new(move || n.get().summary)
    .max_lines(2)
    .elide(Elide::End)
    .visible(move || n.with(|n| !n.summary.is_empty()))
    .style(move || {
      text_style(t, theme::FONT_SIZE, p().fg_bright)
        .font(theme::font(theme::FONT_SIZE).weight(theme::DEMI_BOLD))
        .line_height(22.0 / theme::FONT_SIZE)
    });
  let body = Text::new(move || n.get().body)
    .max_lines(4)
    .elide(Elide::End)
    .visible(move || n.with(|n| !n.body.is_empty()))
    .style(move || {
      text_style(t, theme::FONT_SMALL, p().muted)
        .line_height(19.0 / theme::FONT_SMALL)
        .padding_top(2)
    });
  let notifs2 = notifs.clone();
  let buttons = Row::new()
    .wrap(true)
    .gap(6)
    .style(Style::new().padding_top(10))
    .visible(move || n.with(|n| n.actions.iter().any(|(key, _)| key != "default")))
    .children_keyed(
      move || {
        let actions = n.get().actions;
        actions
          .into_iter()
          .filter(|(key, _)| key != "default")
          .take(3)
          .collect::<Vec<_>>()
      },
      |(key, _): &(String, String)| key.clone(),
      move |cx, action| {
        let notifs = notifs2.clone();
        pill(cx, t, move || {
          let (key, text) = action.get();
          if text.is_empty() { key } else { text }
        })
        .on_click(move |_| {
          notifs.invoke(id, &action.get_untracked().0);
          notifs.hide_popup(id);
        })
      },
    );
  let text = Column::new()
    .style(Style::new().width(222.0).shrink(0.0))
    .child(meta)
    .child(summary)
    .child(body)
    .child(buttons);

  // close: shows on hover
  let close_hovered = cx.signal(false);
  let close_fade = cx.animate(
    move || if hovered.get() { 1.0 } else { 0.0 },
    move || Transition::new(t.ms(150)).easing(Easing::Linear),
  );
  let dismiss = notifs.clone();
  let close = Button::new(glyph(cx, 0xF0156, 15.0, move || {
    if close_hovered.get() {
      p().fg_bright
    } else {
      p().comment
    }
  }))
  .style(move || {
    let bg = if close_hovered.get() {
      p().card2
    } else {
      p().card2.with_alpha(0.0)
    };
    Style::new()
      .left(WIDTH - 14.0 - 26.0)
      .top(10.0)
      .width(26.0)
      .height(26.0)
      .radius(8.0)
      .background(bg)
      .opacity(close_fade.get())
  })
  .enabled(move || hovered.get())
  .hovered(close_hovered)
  .on_click(move |_| dismiss.dismiss(id));

  // in the bottom padding: 6 px above the edge
  let bar = Row::new().style(move || {
    let shown = life.get().is_some() && !t.solid.get();
    Style::new()
      .left(14.0)
      .bottom(6.0)
      .height(2.0)
      .radius(1.0)
      .width((WIDTH - 28.0) * life.get().unwrap_or(1.0))
      .background(p().blue)
      .opacity(if shown { 0.55 } else { 0.0 })
  });

  let content = Column::new()
    .style(move || {
      Style::new()
        .width(WIDTH)
        .shrink(0.0)
        .padding_top(14)
        .padding_bottom(16)
        .translate(-frame_x(), 0.0)
        .opacity(opacity.get())
    })
    .child(
      Row::new()
        .align(Align::Start)
        .gap(12)
        .style(Style::new().padding_left(16).min_height(38.0))
        .child(tile)
        .child(text)
        .child(close),
    )
    .child(bar);

  let click = notifs.clone();
  let frame = Button::new(
    Row::new()
      .style(move || Style::new().width(WIDTH - frame_x()))
      .child(content),
  )
  .style(move || {
    let lit = critical.get();
    surface(t, true, false)
      .radius(12.0)
      .clip(true)
      .width(WIDTH - frame_x())
      .border(
        if lit { 1.5 } else { 1.0 },
        if lit { p().red.with_alpha(0.6) } else { p().highlight },
      )
  })
  .hovered(hovered)
  .on_click(move |cx| {
    let notif = n.get_untracked();
    if notif.actions.iter().any(|(key, _)| key == "default") {
      click.invoke(id, "default");
      focus_app(cx, &notif);
      click.hide_popup(id);
    } else if focus_app(cx, &notif) {
      click.hide_popup(id);
    } else {
      click.dismiss(id);
    }
  });
  Row::new()
    .justify(Justify::End)
    .style(Style::new().width(WIDTH))
    .child(frame)
}

/// A small action button.
fn pill(cx: &Cx, t: Theme, text: impl Fn() -> String + 'static) -> Button {
  let (hovered, held) = (cx.signal(false), cx.signal(false));
  let scale = cx.animate(move || if held.get() { 0.94 } else { 1.0 }, move || t.bouncy());
  let p = move || t.pal.get();
  Button::new(label(text, move || {
    text_style(t, theme::FONT_SMALL, if hovered.get() { p().blue } else { p().fg })
      .text_align(TextAlign::Center)
      .max_width(222.0 - 24.0)
  }))
  .style(move || {
    Style::new()
      .height(26.0)
      .padding(0, 12)
      .radius(13.0)
      .background(if hovered.get() { p().accent_soft } else { p().card2 })
      .scale(scale.get())
  })
  .hovered(hovered)
  .pressed(held)
}
