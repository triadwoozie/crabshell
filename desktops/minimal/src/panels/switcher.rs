//! Minimal Window Switcher (`Alt+Tab`): centered compact pure-text list
//! matching the top bar clock width (`164`px), showing only each window's app
//! name truncated with `...` when longer than the box.

use crabshell::prelude::*;
use crabshell::serde_json::{self, Value};

use crate::components::{label, surface, text_style};
use crate::services::session;
use crate::theme::{self, Theme};
use crate::ui::{Panel, Ui};

const WIDTH: f32 = 164.0;
const ROW_H: f32 = 40.0;
const MAX_VISIBLE: usize = 10;
// 164px - 2px left bar - 24px horizontal padding = 138px (~17 chars at 16px IosevkaTerm)
const MAX_CHARS: usize = 17;

fn short_app(app_id: &str) -> String {
  let clean = app_id.trim();
  if clean.is_empty() {
    return "window".into();
  }
  clean.rsplit('.').next().unwrap_or(clean).to_owned()
}

fn truncate_app(name: &str, max_chars: usize) -> String {
  if name.chars().count() <= max_chars {
    return name.to_owned();
  }
  let keep = max_chars.saturating_sub(3);
  let mut out: String = name.chars().take(keep).collect();
  out.push_str("...");
  out
}

fn binding_step(json: &str) -> Option<isize> {
  let event: Value = serde_json::from_str(json).ok()?;
  if event["change"] != "run" {
    return None;
  }
  match event["binding"]["command"].as_str()? {
    "nop rime-tab next" => Some(1),
    "nop rime-tab prev" => Some(-1),
    _ => None,
  }
}

pub fn provide(cx: &Cx) {
  let (ui, ws) = (Ui::get(cx), cx.window_switcher());
  if session::is_sway() {
    cx.sway().on_event(&[SwayEventKind::Binding], move |ev| {
      if let Some(dir) = binding_step(&ev.data) {
        ws.step(dir);
      }
    });
  }
  let open = ws.open();
  cx.effect(move || {
    if open.get() {
      ui.show(Panel::Switcher);
      if ui.open.get_untracked() != Panel::Switcher {
        ws.cancel();
      }
    } else if ui.open.get_untracked() == Panel::Switcher {
      ui.close();
    }
  });
  cx.effect(move || {
    if ui.open.get() != Panel::Switcher {
      ws.cancel();
    }
  });
}

pub fn switcher(cx: &Cx, output: &Output) {
  let (t, ui, ws) = (Theme::get(cx), Ui::get(cx), cx.window_switcher());
  let shown = cx.memo(move || ui.is_open(Panel::Switcher));
  let windows = ws.windows();
  let ids = cx.memo(move || windows.with(|all| all.iter().map(|w| w.id).collect::<Vec<_>>()));
  let count = cx.memo(move || ids.with(Vec::len));

  let output = output.clone();
  cx.lazy_window(
    move || shown.get() && count.get() > 0,
    move |cx| {
      let output = &output;
      let scroll_y = cx.signal(0.0_f32);
      let list_h = cx.memo(move || (count.get().min(MAX_VISIBLE) as f32 * ROW_H).max(ROW_H));
      let total_h = move || list_h.get().ceil() as u32;

      cx.effect(move || {
        let picked = ws.picked().get();
        let at = ids
          .with_untracked(|all| picked.and_then(|id| all.iter().position(|x| *x == id)))
          .unwrap_or(0);
        let top = at as f32 * ROW_H;
        let bot = top + ROW_H;
        let cur = scroll_y.get_untracked();
        let vis = list_h.get_untracked();
        if top < cur {
          scroll_y.set(top);
        } else if bot > cur + vis {
          scroll_y.set((bot - vis).max(0.0));
        }
      });

      let rows = Column::new().children_keyed(
        move || ids.get(),
        |id: &u64| *id,
        move |cx, id| row(cx, t, ws, windows, id.get_untracked()),
      );

      PanelWindow::new(output)
        .width(WIDTH as u32)
        .height(total_h)
        .exclusive_zone(-1)
        .layer(Layer::Overlay)
        .namespace("minimal-panel")
        .keyboard_focus(move || {
          if shown.get() {
            KeyboardFocus::Exclusive
          } else {
            KeyboardFocus::None
          }
        })
        .mask_content(true)
        .on_key(move |cx, event| {
          let pick = |at: usize| ids.with_untracked(|all| all.get(at).copied());
          match event.key {
            Key::Down | Key::Character('j' | 'l') => ws.step(1),
            Key::Up | Key::Character('k' | 'h') => ws.step(-1),
            Key::Character(' ') => {
              ws.accept();
            }
            Key::Delete | Key::Backspace | Key::Character('x') => {
              if let Some(id) = ws.picked().get_untracked() {
                cx.toplevels().close(id);
              }
            }
            Key::Character(d) if ('1'..='9').contains(&d) => {
              if let Some(id) = pick((d as u8 - b'1') as usize) {
                ws.picked().set(Some(id));
                ws.accept();
              }
            }
            _ => return ws.key(event),
          }
          true
        })
        .child(
          Column::new()
            .style(move || surface(t, true, false).clip(true).width(WIDTH))
            .child(
              ScrollView::new(rows)
                .offset(scroll_y)
                .overshoot(false)
                .style(move || Style::new().width(WIDTH).height(list_h.get())),
            ),
        )
    },
  );
}

fn row(cx: &Cx, t: Theme, ws: WindowSwitcher, windows: Memo<Vec<Toplevel>>, id: u64) -> Button {
  let p = move || t.pal.get();
  let selected = move || ws.picked().get() == Some(id);
  let app = cx.memo(move || {
    windows.with(|all| {
      let name = all
        .iter()
        .find(|w| w.id == id)
        .map(|w| short_app(&w.app_id))
        .unwrap_or_else(|| "window".into());
      truncate_app(&name, MAX_CHARS)
    })
  });

  Button::new(
    Row::new()
      .align(Align::Center)
      .style(move || {
        Style::new()
          .width(WIDTH)
          .height(ROW_H)
          .background(if selected() {
            p().surface
          } else {
            Color::rgba(0, 0, 0, 0)
          })
      })
      .child(Row::new().style(move || {
        Style::new()
          .width(2.0)
          .height(ROW_H)
          .shrink(0.0)
          .background(if selected() {
            p().blue
          } else {
            Color::rgba(0, 0, 0, 0)
          })
      }))
      .child(
        Row::new()
          .align(Align::Center)
          .style(Style::new().grow(1.0).padding(0, 12))
          .child(label(
            move || app.get(),
            move || {
              text_style(
                theme::FONT_SIZE,
                if selected() { p().fg_bright } else { p().fg },
              )
              .max_width(WIDTH - 26.0)
              .grow(1.0)
              .shrink(1.0)
              .min_width(0.0)
            },
          )),
      ),
  )
  .cursor(CursorShape::Pointer)
  .on_click(move |_| {
    ws.picked().set(Some(id));
    ws.accept();
  })
  .on_middle_click(move |cx| cx.toplevels().close(id))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn extracts_short_app_name() {
    assert_eq!(short_app("org.mozilla.firefox"), "firefox");
    assert_eq!(short_app("kitty"), "kitty");
    assert_eq!(short_app(""), "window");
  }

  #[test]
  fn steps_only_on_its_own_bindings() {
    let event = |change: &str, command: &str| {
      format!(
        r#"{{"change":"{change}","binding":{{"command":"{command}","input_type":"keyboard"}}}}"#
      )
    };
    assert_eq!(binding_step(&event("run", "nop rime-tab next")), Some(1));
    assert_eq!(binding_step(&event("run", "nop rime-tab prev")), Some(-1));
    assert_eq!(binding_step(&event("run", "focus left")), None);
    assert_eq!(binding_step(&event("other", "nop rime-tab next")), None);
    assert_eq!(binding_step("not json"), None);
  }

  #[test]
  fn truncates_long_app_names_with_three_dots() {
    assert_eq!(truncate_app("kitty", 17), "kitty");
    assert_eq!(
      truncate_app("org-long-application-name", 17),
      "org-long-appli..."
    );
  }
}
