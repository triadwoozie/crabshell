//! Minimal volume OSD: flush flat bar docked directly beneath the
//! top bar with zero gap and zero animations.

use std::time::Duration;

use crabshell::prelude::*;

use crate::components::{flat_meter, surface, text_style};
use crate::services::Services;
use crate::theme::{self, Theme};
use crate::ui::{Panel, Ui};

const WIDTH: f32 = 340.0;
const HEIGHT: f32 = 40.0;

#[derive(Clone, Copy)]
pub struct Osd {
  open: Signal<bool>,
}

pub fn provide(cx: &Cx) {
  let (ui, s) = (Ui::get(cx), Services::get(cx));
  let open = cx.signal(false);
  let hide = cx
    .after(Duration::from_millis(1200), move || open.set(false))
    .stopped();
  let show = move || {
    hide.restart();
    open.set(true);
  };

  let audio = s.audio;
  cx.on_change(
    move || {
      audio
        .ready
        .get()
        .then(|| (audio.percent.get(), audio.muted.get()))
    },
    move |_, _| {
      if ui.open.get_untracked() != Panel::Cc {
        show();
      }
    },
  );
  cx.ipc("osd", "volume", move |_| {
    show();
    Ok(String::new())
  });
  cx.provide(Osd { open });
}

pub fn osd(cx: &Cx, output: &Output) -> PanelWindow {
  let osd = *cx
    .service::<Osd>()
    .expect("the root closure provides the OSD");
  let (t, s) = (Theme::get(cx), Services::get(cx));
  let audio = s.audio;
  let value = move || audio.percent.get();
  let dim = move || audio.muted.get();
  let p = move || t.pal.get();

  let row = Row::new()
    .gap(12)
    .align(Align::Center)
    .style(Style::new().width(WIDTH - 28.0))
    .child(
      Text::new(move || String::from(if dim() { "MUTE" } else { "VOL" })).style(move || {
        text_style(theme::FONT_SIZE, if dim() { p().comment } else { p().blue }).width(46.0)
      }),
    )
    .child(flat_meter(
      t,
      192.0,
      8.0,
      move || value() as f32 / 100.0,
      move || if dim() { p().comment } else { p().blue },
    ))
    .child(
      Text::new(move || format!("{:>3}%", value())).style(move || {
        let font = theme::font(theme::FONT_SIZE).features(&[FontFeature::TABULAR_NUMBERS]);
        text_style(
          theme::FONT_SIZE,
          if dim() { p().comment } else { p().fg_bright },
        )
        .font(font)
        .width(50.0)
        .text_align(TextAlign::End)
      }),
    );

  PanelWindow::new(output)
    .visible(move || osd.open.get())
    .anchors(Edge::Top)
    .margins(Margins::new(theme::BAR_ZONE - 1, 0, 0, 0))
    .width(WIDTH as u32)
    .height(HEIGHT as u32)
    .exclusive_zone(-1)
    .layer(Layer::Overlay)
    .namespace("minimal-osd")
    .mask(Some(Region::empty()))
    .child(
      Row::new()
        .align(Align::Center)
        .justify(Justify::Center)
        .style(move || surface(t, true, false).width(WIDTH).height(HEIGHT))
        .child(row),
    )
}
