//! Centered system info panel: flat horizontal TUI meters for CPU, RAM,
//! temperature, and root disk usage (no uptime or section dividers).

use std::time::Duration;

use crabshell::prelude::*;

use crate::components::{flat_meter, label, text_style};
use crate::theme::{self, Palette, Theme};

const TNUM: &[FontFeature] = &[FontFeature::TABULAR_NUMBERS];

pub fn section(cx: &Cx, width: f32) -> Column {
  let t = Theme::get(cx);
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
  let temp = cx.memo(move || {
    stats.with(|s| {
      let first = s.temperatures.first().map(|t| t.celsius);
      s.cpu_temp.or(first).unwrap_or(0.0)
    })
  });
  let disk = cx.memo(move || {
    stats.with(|s| {
      let root = s
        .disks
        .iter()
        .find(|d| d.mount_point == "/")
        .or(s.disks.first());
      root.map_or(0.0, |d| {
        if d.total > 0 {
          1.0 - d.available as f32 / d.total as f32
        } else {
          0.0
        }
      })
    })
  });

  // width - horizontal padding (44) - label (46) - value (62) - gaps (24)
  let meter_w = (width - 176.0).max(140.0);

  Column::new()
    .gap(16)
    .align(Align::Center)
    .justify(Justify::Center)
    .style(Style::new().width(width).padding(20, 22).shrink(0.0))
    .child(meter_row(
      t,
      "CPU",
      meter_w,
      move || cpu.get(),
      |p| p.blue,
      move || format!("{:>3}%", (cpu.get() * 100.0).round()),
    ))
    .child(meter_row(
      t,
      "RAM",
      meter_w,
      move || mem.get(),
      |p| p.green,
      move || format!("{:>3}%", (mem.get() * 100.0).round()),
    ))
    .child(meter_row(
      t,
      "TMP",
      meter_w,
      move || (temp.get() / 95.0).clamp(0.0, 1.0),
      |p| p.yellow,
      move || format!("{:>2}°C", temp.get().round()),
    ))
    .child(meter_row(
      t,
      "DSK",
      meter_w,
      move || disk.get(),
      |p| p.cyan,
      move || format!("{:>3}%", (disk.get() * 100.0).round()),
    ))
}

fn meter_row(
  t: Theme,
  name: &'static str,
  meter_w: f32,
  value: impl Fn() -> f32 + 'static,
  color: fn(&Palette) -> Color,
  text: impl Fn() -> String + 'static,
) -> Row {
  let p = move || t.pal.get();
  Row::new()
    .gap(12)
    .align(Align::Center)
    .child(label(name, move || {
      text_style(theme::FONT_SIZE, p().muted).width(46.0)
    }))
    .child(flat_meter(t, meter_w, 10.0, value, move || color(&p())))
    .child(label(text, move || {
      text_style(theme::FONT_SIZE, p().fg_bright)
        .font(theme::font(theme::FONT_SIZE).features(TNUM))
        .width(62.0)
        .text_align(TextAlign::End)
    }))
}
