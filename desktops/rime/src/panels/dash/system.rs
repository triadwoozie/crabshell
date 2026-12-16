//! cpu / mem / bat / temp rings, sampled only while the dashboard is open.

use std::time::Duration;

use crabshell::prelude::*;

use super::card::{PAD_X, dash_card};
use crate::components::{Shell, boxed, glyph, label, text_style};
use crate::services::Services;
use crate::theme::{self, Palette, Theme};

pub fn card(cx: &Cx, shell: Shell, order: u32, width: f32) -> Column {
  let (t, bat) = (Theme::get(cx), Services::get(cx).battery);
  let stats = cx.system_stats(Duration::from_secs(2));
  let cpu = cx.memo(move || stats.with(|s| s.cpu));
  let mem = cx.memo(move || {
    stats.with(|s| {
      if s.memory_total > 0 {
        1.0 - s.memory_available as f32 / s.memory_total as f32
      } else {
        0.0
      }
    })
  });
  // coretemp (Intel) or k10temp (AMD), fallback to first sensor
  let temp = cx.memo(move || {
    stats.with(|s| {
      let cpu_sensor = s
        .temperatures
        .iter()
        .find(|t| t.name.contains("coretemp") || t.name.contains("k10temp"));
      cpu_sensor.or(s.temperatures.first()).map_or(0.0, |t| t.celsius)
    })
  });
  let cell = move || {
    let n = if bat.available.get() { 4.0 } else { 3.0 };
    (width - 2.0 * PAD_X as f32 - 8.0 * (n - 1.0)) / n
  };
  let rings = Row::new()
    .gap(8)
    .child(ring(
      cx,
      shell,
      cell,
      move || cpu.get(),
      |p| p.blue,
      move || format!("{}%", (cpu.get() * 100.0).round()),
      || 0xF061A,
      "cpu",
    ))
    .child(ring(
      cx,
      shell,
      cell,
      move || mem.get(),
      |p| p.violet,
      move || format!("{}%", (mem.get() * 100.0).round()),
      || 0xF035B,
      "mem",
    ))
    .child_when(
      move || bat.available.get(),
      move |cx| {
        ring(
          cx,
          shell,
          cell,
          move || bat.percent.get() as f32 / 100.0,
          move |p| if bat.low.get() { p.red } else { p.green },
          move || format!("{}%", bat.percent.get()),
          move || bat.glyph(),
          "bat",
        )
      },
    )
    .child(ring(
      cx,
      shell,
      cell,
      move || temp.get() / 95.0,
      |p| p.yellow,
      move || format!("{}°", temp.get().round()),
      || 0xF050F,
      "temp",
    ));
  let content = Column::new()
    .gap(10)
    .child(boxed(
      17.0,
      label("SYSTEM", move || {
        text_style(t, 12.0, t.pal.get().comment).font(theme::font(12.0).letter_spacing(0.96))
      }),
    ))
    .child(rings);
  dash_card(cx, shell, order, width, content)
}

/// One system ring: a track circle with a colored arc swept to `value`
/// (0..1), the reading in the middle and a glyph + label below.
#[allow(clippy::too_many_arguments)]
fn ring(
  cx: &Cx,
  shell: Shell,
  width: impl Fn() -> f32 + 'static,
  value: impl Fn() -> f32 + 'static,
  color: impl Fn(&Palette) -> Color + 'static,
  text: impl Fn() -> String + 'static,
  code: impl Fn() -> u32 + 'static,
  name: &'static str,
) -> Column {
  let t = Theme::get(cx);
  const STROKE: f32 = 5.5;
  let radius = 31.0 - STROKE / 2.0;
  // the arc grows from 0 on each open, and sweeps back on close
  let live = shell.shown;
  let sweep = cx.animate_from(
    0.0,
    move || {
      if live.get() { value().clamp(0.0, 1.0) } else { 0.0 }
    },
    move || t.spring(Spring::new(125.0, 0.68)),
  );
  let dial = Canvas::new(move |pen| {
    let p = t.pal.get();
    let center = Point::new(31.0, 31.0);
    pen.stroke(
      &Path::circle(center, radius),
      &Stroke::new(STROKE, p.track).cap(Cap::Butt),
    );
    let swept = 360.0 * sweep.get().max(0.0);
    if swept > 0.0 {
      pen.stroke(
        &Path::new().arc(center, radius, -90.0, swept),
        &Stroke::new(STROKE, color(&p)).cap(Cap::Butt),
      );
    }
  })
  .style(Style::new().width(62.0).height(62.0));
  Column::new()
    .align(Align::Center)
    .style(move || Style::new().width(width()))
    .child(
      Stack::new()
        .child(dial)
        .child(
          Row::new()
            .align(Align::Center)
            .justify(Justify::Center)
            .child(Text::new(text).style(move || {
              let font = theme::font(13.0)
                .weight(theme::DEMI_BOLD)
                .features(&[FontFeature::TABULAR_NUMBERS]);
              Style::new().font(font).color(t.pal.get().fg_bright)
            })),
        ),
    )
    .child(Row::new().style(Style::new().height(6.0)))
    .child(
      Row::new()
        .gap(5)
        .align(Align::Center)
        .style(Style::new().height(17.0))
        .child(glyph(cx, code, 12.0, move || t.pal.get().comment))
        .child(label(name, move || text_style(t, 12.0, t.pal.get().comment))),
    )
}
