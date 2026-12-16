//! Volume and brightness feedback (replaces wob): a small, quiet glass bar near
//! the bottom of the screen. It fades in when volume, mute, or backlight
//! brightness changes (not at startup, not while the control center shows its
//! own sliders) and when keybinds call `osd volume` or `osd brightness [percent]`.

use std::time::Duration;

use crabshell::prelude::*;

use crate::components::{glyph, surface, text_style};
use crate::services::{Services, brightness};
use crate::theme::{self, Theme};
use crate::ui::{Panel, Ui};

const WIDTH: f32 = 236.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum OsdKind {
  Volume,
  Brightness,
}

/// The OSD's state, shared by every output.
#[derive(Clone, Copy)]
pub struct Osd {
  open: Signal<bool>,
  reveal: Animation<f32>,
  kind: Signal<OsdKind>,
  brightness_override: Signal<Option<u32>>,
}

fn parse_percent(arg: &str) -> Result<u32, String> {
  let raw = arg.trim().trim_end_matches('%');
  let n: f32 = raw
    .parse()
    .map_err(|_| format!("invalid brightness percent: {arg:?}"))?;
  if !n.is_finite() {
    return Err(format!("invalid brightness percent: {arg:?}"));
  }
  Ok(n.round().clamp(0.0, 100.0) as u32)
}

pub fn provide(cx: &Cx) {
  let (t, ui, s) = (Theme::get(cx), Ui::get(cx), Services::get(cx));
  let open = cx.signal(false);
  let kind = cx.signal(OsdKind::Volume);
  let brightness_override: Signal<Option<u32>> = cx.signal(None);
  // a short ease, no bounce
  let reveal = cx.animation(
    move || if open.get() { 1.0 } else { 0.0 },
    move || {
      if open.get_untracked() {
        Transition::new(t.ms(200)).easing(Easing::OutCubic)
      } else {
        Transition::new(t.ms(160)).easing(Easing::InCubic)
      }
    },
  );
  let hide = cx.after(Duration::from_millis(1200), move || open.set(false)).stopped();
  let show = move || {
    hide.restart();
    open.set(true);
  };

  // ---- triggers ----
  let audio = s.audio;
  cx.on_change(
    move || audio.ready.get().then(|| (audio.percent.get(), audio.muted.get())),
    move |_, _| {
      if ui.open.get_untracked() != Panel::Cc {
        kind.set(OsdKind::Volume);
        show();
      }
    },
  );
  let light = s.brightness;
  cx.on_change(
    move || light.available.get().then(|| light.percent.get()),
    move |_, _| {
      brightness_override.set(None);
      if ui.open.get_untracked() != Panel::Cc {
        kind.set(OsdKind::Brightness);
        show();
      }
    },
  );
  cx.ipc("osd", "volume", move |_| {
    kind.set(OsdKind::Volume);
    show();
    Ok(String::new())
  });
  cx.ipc("osd", "brightness", move |args| {
    let explicit = match args.first().map(String::as_str) {
      None | Some("") => None,
      Some(raw) => Some(parse_percent(raw)?),
    };
    brightness_override.set(explicit);
    kind.set(OsdKind::Brightness);
    show();
    Ok(String::new())
  });
  cx.provide(Osd {
    open,
    reveal,
    kind,
    brightness_override,
  });
}

pub fn osd(cx: &Cx, output: &Output) -> PanelWindow {
  let osd = *cx.service::<Osd>().expect("the root closure provides the OSD");
  let Osd {
    open,
    reveal,
    kind,
    brightness_override,
  } = osd;
  let (t, s) = (Theme::get(cx), Services::get(cx));
  let (audio, light) = (s.audio, s.brightness);
  let value = move || match kind.get() {
    OsdKind::Volume => audio.percent.get(),
    OsdKind::Brightness => brightness_override.get().unwrap_or_else(|| light.percent.get()),
  };
  let dim = move || match kind.get() {
    OsdKind::Volume => audio.muted.get(),
    OsdKind::Brightness => false,
  };
  let icon = move || match kind.get() {
    OsdKind::Volume => audio.glyph(),
    OsdKind::Brightness => brightness::glyph_for(value()),
  };
  let shown = cx.animate(move || value() as f32, move || t.ease(140));
  let p = move || t.pal.get();
  let r = move || reveal.value().get();
  let track_rect = cx.signal(Rect::new(0.0, 0.0, 0.0, 0.0));
  let glass_w = move || (WIDTH * (0.7 + 0.3 * r())).round();
  let track = Row::new()
    .geometry(track_rect)
    .style(move || {
      Style::new()
        .grow(1.0)
        .height(5.0)
        .radius(2.5)
        .background(p().track)
        .transition(t.canim())
    })
    .child(Row::new().style(move || {
      Style::new()
        .height(5.0)
        .radius(2.5)
        .width(track_rect.get().width * (shown.get() / 100.0).clamp(0.0, 1.0))
        .background(if dim() { p().comment } else { p().blue })
        .transition(t.canim())
    }));
  let row = Row::new()
    .gap(12)
    .align(Align::Center)
    .style(move || Style::new().width(glass_w() - 32.0).opacity(r()))
    .child(
      Row::new()
        .align(Align::Center)
        .justify(Justify::Center)
        .style(Style::new().width(20.0).height(20.0))
        .child(glyph(cx, icon, 18.0, move || if dim() { p().comment } else { p().fg })),
    )
    .child(track)
    .child(Text::new(move || value().to_string()).style(move || {
      let font = theme::font(13.0).features(&[FontFeature::TABULAR_NUMBERS]);
      text_style(t, 13.0, if dim() { p().comment } else { p().fg })
        .font(font)
        .width(32.0)
        .text_align(TextAlign::End)
    }));
  PanelWindow::new(output)
    .visible(move || open.get() || reveal.running().get())
    .anchors(Edge::Bottom)
    .margins(Margins::new(0, 0, 48, 0))
    .width(WIDTH as u32)
    .height(38)
    .exclusive_zone(-1)
    .layer(Layer::Overlay)
    .namespace("rime-osd")
    .mask(Some(Region::empty()))
    .child(
      Row::new().justify(Justify::Center).align(Align::Center).child(
        Row::new()
          .align(Align::Center)
          .justify(Justify::Center)
          .style(move || {
            surface(t, true, false)
              .radius(11.0)
              .clip(true)
              .width(glass_w())
              .height(38.0)
              .opacity(if r() > 0.01 { 1.0 } else { 0.0 })
          })
          .child(row),
      ),
    )
}

#[cfg(test)]
mod tests {
  use super::parse_percent;

  #[test]
  fn parses_explicit_brightness_percent_args() {
    assert_eq!(parse_percent("75"), Ok(75));
    assert_eq!(parse_percent("75%"), Ok(75));
    assert_eq!(parse_percent(" 12.6% "), Ok(13));
    assert_eq!(parse_percent("150"), Ok(100));
    assert_eq!(parse_percent("-5"), Ok(0));
    assert!(parse_percent("abc").is_err());
    assert!(parse_percent("NaN").is_err());
  }
}
