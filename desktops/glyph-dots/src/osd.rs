//! The volume and brightness OSD: a dotted pill near the bottom that shows
//! for 1.5 s after a change, unless quick settings shows the slider itself.

use crate::theme::*;
use crate::{Panel, State, dots};
use crabshell::prelude::*;
use std::time::Duration;

const W: f32 = 340.0;
const H: f32 = 64.0;

#[derive(Clone, Copy, PartialEq)]
enum Shows {
  Volume,
  Brightness,
}

pub fn window(cx: &Cx, o: &Output, s: State) -> PanelWindow {
  let sink = cx.audio().default_sink();
  let lights = cx.brightness().devices();
  let shows = cx.signal(Shows::Volume);
  let hide = cx.after(Duration::from_millis(1500), || {}).stopped();
  let volume = move || sink.with(|s| s.as_ref().map(|s| (s.volume_percent, s.muted)));
  let light = move || {
    lights.with(|b| {
      b.first()
        .map(|b| (b.brightness as u64 * 100 / b.max_brightness.max(1) as u64) as u32)
    })
  };
  let show = move |what| {
    if !s.is(Panel::Quick) {
      shows.set(what);
      hide.restart();
    }
  };
  cx.on_change(volume, move |_, _| show(Shows::Volume));
  cx.on_change(light, move |_, _| show(Shows::Brightness));
  let shown = move || hide.running() && !s.is(Panel::Quick);
  let v = cx.animation(
    move || if shown() { 1.0 } else { 0.0 },
    move || if shown() { OPEN } else { CLOSE },
  );
  let value = move || match shows.get() {
    Shows::Volume => volume().map_or(0, |(p, muted)| if muted { 0 } else { p }),
    Shows::Brightness => light().unwrap_or(0),
  };
  let glyph = move || match shows.get() {
    Shows::Brightness => "display-brightness-symbolic",
    Shows::Volume => match value() {
      0 => "audio-volume-muted-symbolic",
      1..34 => "audio-volume-low-symbolic",
      34..67 => "audio-volume-medium-symbolic",
      _ => "audio-volume-high-symbolic",
    },
  };
  PanelWindow::new(o)
    .visible(shown)
    .exit(Duration::from_millis(220))
    .anchors(Edge::Bottom)
    .layer(Layer::Overlay)
    .exclusive_zone(-1)
    .margins(Margins::new(0, 0, 64, 0))
    .width(W as u32)
    .height(H as u32)
    .namespace("glyph-dots-osd")
    .mask(Some(Region::empty()))
    .style(ROOT)
    .child(
      Row::new()
        .align(Align::Center)
        .gap(16)
        .style(move || {
          let k = v.value().get();
          Style::new()
            .width(W)
            .height(H)
            .padding(0, 22)
            .radius(H / 2.0)
            .background(CARD)
            .border(1.0, RAISED)
            .opacity(k.min(1.0))
            .translate(0.0, 16.0 * (1.0 - k))
        })
        .child(Icon::new(move || named(glyph())).size(18).tint(INK))
        .child(
          dots::line(move || value().min(100) as f32 / 100.0, 10.0, INK, LINE)
            .style(Style::new().grow(1.0).height(20.0)),
        )
        .child(
          Text::new(move || value().to_string()).style(
            Style::new()
              .font(doto(24.0))
              .color(INK)
              .width(44.0)
              .text_align(TextAlign::End),
          ),
        ),
    )
}
