//! The OSD: the volume or the screen brightness in blocks near the bottom
//! of the focused output, for 1.5 s after it changes.

use crate::controls::{self, Panel};
use crate::pixel::{self, Bitmap};
use crate::theme::*;
use crabshell::prelude::*;
use std::time::Duration;

const HIDE: Duration = Duration::from_millis(1500);
const BLOCKS: usize = 16;

#[derive(Clone, Copy, PartialEq)]
enum Level {
  Volume,
  Brightness,
}

/// Shows on a change after startup, unless the control center, whose
/// sliders show the same, is open. Its window exists only while it shows.
pub fn setup(cx: &Cx) {
  let cc = controls::shell(cx).panel(Panel::Actions);
  let sink = cx.audio().default_sink();
  let backlights = cx.brightness().devices();
  let volume = cx.memo(move || {
    sink.with(|s| {
      s.as_ref().map(|s| {
        if s.muted {
          None
        } else {
          Some(s.volume_percent)
        }
      })
    })
  });
  let brightness = cx.memo(move || backlights.with(|all| controls::backlight_percent(all)));
  let showing = cx.signal(Level::Volume);
  let hide = cx.after(HIDE, || {}).stopped();
  let show = move |level| {
    if !cc.get_untracked() {
      showing.set(level);
      hide.restart();
    }
  };
  cx.on_change(move || volume.get(), move |_, _| show(Level::Volume));
  cx.on_change(
    move || brightness.get(),
    move |_, _| show(Level::Brightness),
  );
  let shown = cx.memo(move || hide.running() && !cc.get());
  let focused = cx.focused_output();
  cx.per_output(move |cx, output| {
    let name = output.name();
    let here = cx.memo(move || focused.with(|f| f.as_deref().is_none_or(|f| f == name)));
    let at = output.clone();
    cx.lazy_window(
      move || shown.get() && here.get(),
      move |_| {
        let value = move || match showing.get() {
          Level::Volume => volume.get().unwrap_or_default(),
          Level::Brightness => brightness.get(),
        };
        window(&at, showing, value)
      },
    );
    Vec::<PanelWindow>::new()
  });
}

fn window(
  output: &Output,
  showing: Signal<Level>,
  value: impl Fn() -> Option<u32> + Copy + 'static,
) -> PanelWindow {
  let icon = move || -> Bitmap {
    match showing.get() {
      Level::Brightness => pixel::SUN,
      Level::Volume if value().is_none() => pixel::MUTED,
      Level::Volume => pixel::VOLUME,
    }
  };
  let lit = move || (value().unwrap_or(0).min(100) as usize * BLOCKS).div_ceil(100);
  let meter = Canvas::new(move |pen| {
    let lit = lit();
    for block in 0..BLOCKS {
      let paint = match block {
        b if b >= lit => TRACK_DARK,
        b if b + 1 == lit => PEACH,
        _ => TEAL,
      };
      let rect = Rect::new(block as f32 * pxf(6.0), 0.0, pxf(4.0), pxf(7.0));
      pen.fill(&Path::rect(rect), paint);
    }
  })
  .style(
    Style::new()
      .width(pxf(BLOCKS as f32 * 6.0 - 2.0))
      .height(pxf(7.0)),
  );
  PanelWindow::new(output)
    .anchors(Edge::Bottom)
    .margins(Margins::new(0, 0, px(40) as i32, 0))
    .layer(Layer::Overlay)
    .exclusive_zone(-1)
    .keyboard_focus(KeyboardFocus::None)
    .fit_content(true)
    .namespace("zenities-osd")
    .style(Style::new().font(BODY).color(TEXT))
    .child(
      Row::new()
        .style(CARD)
        .padding(px(5), px(6))
        .gap(px(6))
        .align(Align::Center)
        .child(pixel::icon(icon, pxf(1.0), || TEXT))
        .child(meter)
        .child(
          Text::new(move || value().map_or("off".into(), |v| v.to_string()))
            .style(ink(TEXT_SOFT).width(pxf(20.0)).text_align(TextAlign::End)),
        ),
    )
}
