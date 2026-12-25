//! Flat TUI slider: 0px sharp 6px track, accent fill, crisp block handle.

use std::rc::Rc;

use crabshell::prelude::*;

use crate::components::{boxed, glyph, label, text_style};
use crate::theme::{self, Theme};

pub struct ValueSlider {
  pub value: Rc<dyn Fn() -> f32>,
  pub dim: Rc<dyn Fn() -> bool>,
  pub moved: Rc<dyn Fn(&Cx, f32)>,
}

pub fn value_slider(cx: &Cx, s: ValueSlider) -> (Slider, Memo<f32>) {
  let t = Theme::get(cx);
  let ValueSlider { value, dim, moved } = s;
  let current = cx.memo(move || value());
  let level = cx.signal(current.get_untracked());
  cx.effect(move || level.set(current.get()));
  let shell = cx.clone();
  cx.effect(move || {
    let v = level.get();
    if v != current.get_untracked() {
      untrack(|| moved(&shell, v));
    }
  });
  let p = move || t.pal.get();
  let slider = Slider::new(level)
    .range(0.0, 100.0)
    .step(1.0)
    .wheel_step(5.0)
    .transition(move || Transition::new(0))
    .style(move || {
      Style::new()
        .height(8.0)
        .radius(0.0)
        .grow(1.0)
        .background(p().overlay)
    })
    .fill_style(move || {
      Style::new()
        .radius(0.0)
        .background(if dim() { p().comment } else { p().blue })
    })
    .handle_style(move || {
      Style::new()
        .width(8.0)
        .height(18.0)
        .radius(0.0)
        .background(p().fg_bright)
    });
  (slider, current)
}

/// Text-labeled flat slider row (`LABEL  [====---]  65%`) for the TUI Control Center.
pub fn tui_slider_row(
  cx: &Cx,
  tag: &'static str,
  slider: ValueSlider,
  on_tag: Option<Rc<dyn Fn(&Cx)>>,
) -> Row {
  let t = Theme::get(cx);
  let p = move || t.pal.get();
  let dim = slider.dim.clone();
  let clickable = on_tag.is_some();
  let mut tag_btn = Button::new(label(tag, move || {
    let c = if dim() { p().comment } else { p().muted };
    text_style(theme::FONT_SIZE, c).width(44.0)
  }))
  .enabled(clickable)
  .cursor(if clickable {
    CursorShape::Pointer
  } else {
    CursorShape::Default
  });
  if let Some(on_tag) = on_tag {
    tag_btn = tag_btn.on_click(move |cx| on_tag(cx));
  }
  let (slider, current) = value_slider(cx, slider);
  Row::new()
    .gap(12)
    .align(Align::Center)
    .style(Style::new().height(34.0))
    .child(tag_btn)
    .child(slider)
    .child(label(
      move || format!("{:>3}%", current.get().round()),
      move || {
        text_style(theme::FONT_SIZE, p().fg_bright)
          .font(theme::font(theme::FONT_SIZE).features(&[FontFeature::TABULAR_NUMBERS]))
          .width(48.0)
          .text_align(TextAlign::End)
      },
    ))
}

/// Kept for inline audio drawer streams.
pub fn slider_row(
  cx: &Cx,
  code: impl Fn() -> u32 + 'static,
  slider: ValueSlider,
  on_glyph: Option<Rc<dyn Fn(&Cx)>>,
) -> Row {
  let t = Theme::get(cx);
  let p = move || t.pal.get();
  let dim = slider.dim.clone();
  let clickable = on_glyph.is_some();
  let icon = glyph(code, 14.0, move || if dim() { p().comment } else { p().fg });
  let mut area = Button::new(
    Row::new()
      .align(Align::Center)
      .justify(Justify::Center)
      .child(icon),
  )
  .style(Style::new().width(22.0).height(22.0))
  .enabled(clickable);
  if let Some(on_glyph) = on_glyph {
    area = area.on_click(move |cx| on_glyph(cx));
  }
  let (slider, current) = value_slider(cx, slider);
  Row::new()
    .gap(10)
    .align(Align::Center)
    .style(Style::new().height(22.0))
    .child(area)
    .child(slider)
    .child(boxed(
      26.0,
      label(
        move || format!("{}%", current.get().round()),
        move || {
          text_style(theme::FONT_SMALL, p().muted)
            .width(46.0)
            .text_align(TextAlign::End)
        },
      ),
    ))
}
