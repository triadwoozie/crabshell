//! Shared minimal TUI primitives: flat surfaces, 1px hairlines, section headers,
//! flat meters, and zero-motion panel shells.

mod panel_shell;

pub use panel_shell::PanelShell;

use crabshell::prelude::*;

use crate::theme::{self, Theme};

/// A Nerd Font glyph by codepoint.
pub fn glyph(
  code: impl IntoProp<u32>,
  size: impl IntoProp<f32>,
  color: impl IntoProp<Color>,
) -> Text {
  let (code, size, color) = (
    code.into_prop().shared(),
    size.into_prop().shared(),
    color.into_prop().shared(),
  );
  let text = {
    let code = code.clone();
    move || char::from_u32(code()).map(String::from).unwrap_or_default()
  };
  Text::new(text)
    .trim(Trim::Ink)
    .style(move || Style::new().font(theme::font(size())).color(color()))
}

/// Body text in the shell's font, elided at the right.
pub fn label(text: impl IntoProp<String>, style: impl Fn() -> Style + 'static) -> Text {
  Text::new(text).elide(Elide::End).style(style)
}

/// Holds `child` vertically centered in a box `height` tall.
pub fn boxed(height: f32, child: impl Widget) -> Row {
  Row::new()
    .align(Align::Center)
    .style(Style::new().height(height))
    .child(child)
}

/// A label's style: the shell's font at `size` in `color`.
pub fn text_style(size: f32, color: Color) -> Style {
  Style::new().font(theme::font(size)).color(color)
}

/// Flat opaque surface with 0px corners and a crisp 1px border.
pub fn surface(t: Theme, strong: bool, lit: bool) -> Style {
  let p = t.pal.get();
  Style::new()
    .radius(0.0)
    .background(if strong { p.mantle } else { p.base })
    .border(1.0, if lit { p.blue } else { p.line })
}

/// TUI section header row (`[SECTION]` on the left, optional meta on the right).
pub fn section_header(t: Theme, title: impl IntoProp<String>, meta: impl IntoProp<String>) -> Row {
  let title = title.into_prop().shared();
  let meta = meta.into_prop().shared();
  Row::new()
    .align(Align::Center)
    .justify(Justify::SpaceBetween)
    .style(Style::new().height(36.0).padding(0, 14).shrink(0.0))
    .child(label(
      move || title(),
      move || text_style(theme::FONT_SIZE, t.pal.get().blue),
    ))
    .child(label(
      move || meta(),
      move || text_style(theme::FONT_SMALL, t.pal.get().comment),
    ))
}

/// Flat 0px horizontal progress / meter bar.
pub fn flat_meter(
  t: Theme,
  width: f32,
  height: f32,
  frac: impl Fn() -> f32 + 'static,
  color: impl Fn() -> Color + 'static,
) -> Row {
  Row::new()
    .align(Align::Center)
    .style(move || {
      Style::new()
        .width(width)
        .height(height)
        .shrink(0.0)
        .radius(0.0)
        .background(t.pal.get().overlay)
    })
    .child(Row::new().style(move || {
      let f = frac().clamp(0.0, 1.0);
      Style::new()
        .width((width * f).round())
        .height(height)
        .radius(0.0)
        .background(color())
    }))
}

/// Text-only flat action button (zero hover box or capsule chrome).
pub fn tui_button(text: impl IntoProp<String>, fg: impl Fn(bool) -> Color + 'static) -> Button {
  Button::new(label(text, move || {
    text_style(theme::FONT_SMALL, fg(false))
  }))
  .style(Style::new().height(30.0).padding(0, 10).radius(0.0))
  .cursor(CursorShape::Pointer)
}

/// The logical size of `output`, 1920 by 1080 until the compositor says.
pub fn screen_size(cx: &Cx, output: &Output) -> Memo<(f32, f32)> {
  let info = cx.output_info(output.name());
  cx.memo(move || {
    info.with(|o| {
      o.as_ref()
        .map_or((1920.0, 1080.0), |o| (o.width as f32, o.height as f32))
    })
  })
}
