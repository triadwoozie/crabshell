//! The pieces every island and panel is built from.

mod island;
mod panel_shell;
mod shadow;

pub use island::{Grow, Island};
pub use panel_shell::{PanelShell, Panels, Shell};
pub use shadow::{ShadowLook, panel_shadow};

use std::rc::Rc;

use crabshell::prelude::*;

use crate::theme::{self, Theme};

/// An icon from `cx.app_icon`; a symbolic one, drawn in one color, takes `color`.
pub fn app_icon(source: Memo<Option<IconSource>>, size: u32, color: impl Fn() -> Color + 'static) -> Icon {
  Icon::new(move || source.get().unwrap_or(IconSource::Name(String::new())))
    .size(size)
    .tint(move || {
      let symbolic = source.with(|s| matches!(s, Some(IconSource::Name(n)) if n.ends_with("-symbolic")));
      symbolic.then(&color)
    })
}

/// A Nerd Font glyph by codepoint, e.g. `glyph(cx, 0xF057E, ...)`.
/// Material Design icons in Maple Mono NF advance one cell (11 px at 18 px)
/// but draw up to 18 px wide, so the box is the ink, not the advance.
pub fn glyph(cx: &Cx, code: impl IntoProp<u32>, size: impl IntoProp<f32>, color: impl IntoProp<Color>) -> Text {
  let (code, size, color) = (
    code.into_prop().shared(),
    size.into_prop().shared(),
    color.into_prop().shared(),
  );
  let text = {
    let code = code.clone();
    move || char::from_u32(code()).map(String::from).unwrap_or_default()
  };
  let t = Theme::get(cx);
  Text::new(text).trim(Trim::Ink).style(move || {
    // Optical center for the play triangle, whose ink sits left in the button.
    let nudge = if code() == 0xF040A { size() * 0.09 } else { 0.0 };
    Style::new()
      .font(theme::font(size()))
      .color(color())
      .transition(t.canim())
      .translate(nudge, 0.0)
  })
}

/// Body text in the shell's font, elided at the right.
pub fn label(text: impl IntoProp<String>, style: impl Fn() -> Style + 'static) -> Text {
  Text::new(text).elide(Elide::End).style(style)
}

/// Holds `child` vertically centered in a box `height` tall, as a Qt Label
/// with a fixed height and AlignVCenter.
pub fn boxed(height: f32, child: impl Widget) -> Row {
  Row::new()
    .align(Align::Center)
    .style(Style::new().height(height))
    .child(child)
}

/// A label's style: the shell's font at `size` in `color`, fading as colors do.
pub fn text_style(t: Theme, size: f32, color: Color) -> Style {
  Style::new().font(theme::font(size)).color(color).transition(t.canim())
}

/// Rounded glass with a 1px inner highlight. SwayFX blurs what is behind it
/// (layer_effects) and the shadows surface draws the drop shadow outside.
pub fn surface(t: Theme, strong: bool, lit: bool) -> Style {
  let p = t.pal.get();
  Style::new()
    .radius(theme::ISLAND_RADIUS)
    .background(if strong { p.glass_strong } else { p.glass })
    .border(
      if lit { 1.5 } else { 1.0 },
      if lit { p.blue.with_alpha(0.55) } else { p.highlight },
    )
    .transition(t.canim())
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

/// A click target reaching 6 px past its Stack's other child on every side,
/// as rime's `MouseArea { anchors.margins: -6 }`. Put it after the glyph.
pub fn hit_area() -> Button {
  Button::new(Row::new()).style(Style::new().left(-6.0).top(-6.0).right(-6.0).bottom(-6.0))
}

/// Hides a value, waits `delay` ms, then raises it from 0 to 1 over `transition`.
pub fn rise_steps(delay: u32, transition: Transition) -> Vec<Step<f32>> {
  vec![
    Step::to(0.0, Transition::new(0)),
    Step::hold(delay),
    Step::to(1.0, transition),
  ]
}

/// A value that rises from 0 to 1 over `transition` after `delay` ms: once
/// when built if `play_now` (else it starts at 1), and again each time
/// `opened` changes while it lives, as rime's staggered `enter()` animations
/// restart on each open.
pub fn rise<K: PartialEq + 'static>(
  cx: &Cx,
  opened: impl Fn() -> K + 'static,
  play_now: bool,
  delay: impl Fn() -> u32 + 'static,
  transition: impl Fn() -> Transition + 'static,
) -> impl Fn() -> f32 + Copy + 'static {
  let steps = Rc::new(move || rise_steps(delay(), transition()));
  let first = play_now.then(|| {
    let steps = steps.clone();
    cx.sequence_now(0.0, move || steps())
  });
  let opened = Rc::new(opened);
  let (o1, o2) = (opened.clone(), opened.clone());
  let built_at = untrack(|| o1());
  let replayed = cx.memo(move || o2() != built_at);
  let again = cx.sequence(1.0, move || opened(), move || steps());
  move || {
    if replayed.get() {
      again.value().get()
    } else {
      first.map_or(1.0, |first| first.value().get())
    }
  }
}
