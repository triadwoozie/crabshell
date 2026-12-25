//! The window every panel opens in: flat, opaque and without motion, under the
//! bar or in the middle of the screen.

use std::rc::Rc;

use crabshell::prelude::*;

use super::surface;
use crate::theme::{self, Theme};
use crate::ui::{Panel, Ui};

#[derive(Clone, Copy)]
pub struct Shell {
  pub shown: Memo<bool>,
  /// Goes up each time the panel opens.
  pub opened: ReadSignal<u32>,
  /// Whether the panel's window is on the screen.
  pub surface: ReadSignal<bool>,
}

pub struct PanelShell {
  pub name: Panel,
  pub width: u32,
  /// The screen edge it touches; `None` centers it.
  pub side: Option<Edge>,
  /// In the middle of the screen rather than under the bar.
  pub center_y: bool,
  pub grab_keyboard: bool,
  pub on_key: Option<Rc<dyn Fn(&Cx, &KeyEvent) -> bool>>,
}

impl PanelShell {
  pub fn new(name: Panel, width: u32) -> PanelShell {
    PanelShell {
      name,
      width,
      side: None,
      center_y: false,
      grab_keyboard: false,
      on_key: None,
    }
  }

  pub fn build<W: Widget>(
    self,
    cx: &Cx,
    output: &Output,
    body: impl Fn(&Cx, Shell) -> W + 'static,
  ) -> Shell {
    let (t, ui) = (Theme::get(cx), Ui::get(cx));
    let PanelShell {
      name,
      width,
      side,
      center_y,
      grab_keyboard,
      on_key,
    } = self;
    let shown = cx.memo(move || ui.open.get() == name);
    let opened = cx.signal(0_u32);
    cx.effect(move || {
      if shown.get() {
        opened.update(|n| *n += 1);
      }
    });
    let on_screen = cx.signal(false);
    let shell = Shell {
      shown,
      opened: opened.read_only(),
      surface: on_screen.read_only(),
    };
    let body_rect = cx.signal(Rect::new(0.0, 0.0, 0.0, 0.0));
    let output = output.clone();
    cx.lazy_window(
      move || shown.get(),
      move |cx| {
        let on_key = on_key.clone();
        let mut anchors = if center_y {
          Anchors::default()
        } else {
          Anchors::from(Edge::Top)
        };
        if let Some(edge) = side {
          anchors = anchors | edge;
        }
        let content = Column::new()
          .geometry(body_rect)
          .style(Style::new().width(width as f32).shrink(0.0))
          .child(body(cx, shell));
        PanelWindow::new(&output)
          .anchors(anchors)
          // One pixel up, so its top border covers the bar's hairline.
          .margins(Margins::new(
            if center_y { 0 } else { theme::BAR_ZONE - 1 },
            0,
            0,
            0,
          ))
          .width(width)
          .height(move || body_rect.get().height.max(1.0).ceil() as u32)
          .exclusive_zone(-1)
          .layer(Layer::Overlay)
          .namespace("minimal-panel")
          .shown(on_screen)
          .keyboard_focus(move || match (shown.get(), grab_keyboard) {
            (false, _) => KeyboardFocus::None,
            (true, true) => KeyboardFocus::Exclusive,
            (true, false) => KeyboardFocus::OnDemand,
          })
          .mask_content(true)
          .on_key(move |cx, event| {
            if on_key.as_ref().is_some_and(|f| f(cx, event)) {
              return true;
            }
            if event.key == Key::Escape {
              ui.close();
              return true;
            }
            false
          })
          .child(
            Column::new().child(
              Column::new()
                .style(move || surface(t, true, false).clip(true).width(width as f32))
                .child(content),
            ),
          )
      },
    );
    shell
  }
}
