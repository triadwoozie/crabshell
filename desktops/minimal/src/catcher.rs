//! Click-outside catcher for open panels (leaves the top bar clickable).

use crabshell::prelude::*;

use crate::components::screen_size;
use crate::theme;
use crate::ui::{Panel, Ui};

pub fn catcher(cx: &Cx, output: &Output) {
  let ui = Ui::get(cx);
  let visible = move || !ui.is_open(Panel::None);
  let size = screen_size(cx, output);
  let output = output.clone();
  cx.lazy_window(visible, move |_| {
    let output = &output;
    PanelWindow::new(output)
      .anchors(Edge::Top | Edge::Bottom | Edge::Left | Edge::Right)
      .exclusive_zone(-1)
      .layer(Layer::Top)
      .namespace("minimal-catcher")
      .mask(move || match ui.open.get() {
        Panel::None => Some(Region::empty()),
        Panel::Launcher | Panel::Switcher | Panel::Picker => None,
        _ => Some(Region::rect(0, theme::BAR_ZONE, u32::MAX / 2, u32::MAX / 2)),
      })
      .child(
        Button::new(Row::new().style(move || {
          Style::new()
            .width(size.get().0)
            .height(size.get().1)
            .background(Color::rgba(0, 0, 0, 0))
        }))
        .cursor(CursorShape::Default)
        .enabled(move || !ui.is_open(Panel::None))
        .on_any_press(move |_, _| ui.close()),
      )
  });
}
