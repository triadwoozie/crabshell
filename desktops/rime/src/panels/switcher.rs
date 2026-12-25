//! Centered Alt-Tab window switcher with variable width and live window
//! previews (`ScreencopyView`), ordered most-recently-focused first.
//!
//! Triggered by:
//!   Alt+Tab / Alt+Shift+Tab   `crabshell ipc shell switcher next|prev` (or
//!                             `crabshell ipc switcher next|prev`)
//!
//! While open: Tab/Shift+Tab, arrows or hjkl cycle; 1-9 jump directly;
//! releasing Alt, Enter/Space or click focuses; Delete/Backspace/x or middle-click closes;
//! Escape cancels.

use crabshell::prelude::*;
use crabshell::serde_json::Value;

use crate::components::{app_icon, glyph};
use crate::services::{Compositor, Services};
use crate::theme::{self, Theme};
use crate::ui::{Panel, Ui};

const THUMB_W: f32 = 340.0;
const THUMB_H: f32 = 191.0;
const CARD_PAD: f32 = 8.0;
const CARD_W: f32 = THUMB_W + CARD_PAD * 2.0;
const CARD_H: f32 = THUMB_H + CARD_PAD * 2.0;
const GAP: u32 = 12;
const COLS: usize = 4;
const MAX_VISIBLE_ROWS: usize = 2;

/// Step direction from a Sway `binding` event (`nop rime-tab next|prev`).
fn parse_sway_binding_step(data: &str) -> Option<isize> {
  let json: Value = crabshell::serde_json::from_str(data).ok()?;
  if json.get("change")?.as_str()? != "run" {
    return None;
  }
  match json.get("binding")?.get("command")?.as_str()?.trim() {
    "nop rime-tab next" => Some(1),
    "nop rime-tab prev" => Some(-1),
    _ => None,
  }
}

/// Keeps Crabshell's window switcher in step with rime's one open panel:
/// opening it closes the others, and opening another closes it.
pub fn provide(cx: &Cx) {
  let (ui, ws) = (Ui::get(cx), cx.window_switcher());
  let open = ws.open();
  cx.effect(move || {
    if open.get() {
      ui.show(Panel::Switcher);
      // a system auth modal keeps it shut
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
  if Services::get(cx).compositor == Compositor::Sway {
    cx.sway().on_event(&[SwayEventKind::Binding], move |event| {
      if let Some(dir) = parse_sway_binding_step(&event.data) {
        ws.step(dir);
      }
    });
  }
}

pub fn switcher(cx: &Cx, output: &Output) {
  let (t, ui, ws) = (Theme::get(cx), Ui::get(cx), cx.window_switcher());
  let shown = cx.memo(move || ui.is_open(Panel::Switcher));

  let progress = cx.animate(
    move || if shown.get() { 1.0 } else { 0.0 },
    move || {
      if shown.get_untracked() {
        t.panel()
      } else {
        Transition::new(t.ms(140)).easing(Easing::InCubic)
      }
    },
  );

  // Ids only, so title changes don't rebuild the grid.
  let windows = ws.windows();
  let ids = cx.memo(move || windows.with(|all| all.iter().map(|t| t.id).collect::<Vec<_>>()));
  let count = cx.memo(move || ids.with(Vec::len));
  let picked_at = move || {
    let picked = ws.picked().get_untracked();
    ids.with_untracked(|all| picked.and_then(|id| all.iter().position(|x| *x == id)))
  };
  let cols = cx.memo(move || count.get().clamp(1, COLS));
  let max_grid_h = (CARD_H * MAX_VISIBLE_ROWS as f32 + GAP as f32 * (MAX_VISIBLE_ROWS - 1) as f32).round();
  let grid_w = cx.memo(move || {
    let c = cols.get();
    (c as f32 * CARD_W + (c.saturating_sub(1) as f32) * GAP as f32).round()
  });
  let grid_h = cx.memo(move || {
    let rows = count.get().div_ceil(COLS).max(1);
    (rows as f32 * CARD_H + (rows.saturating_sub(1) as f32) * GAP as f32)
      .min(max_grid_h)
      .round()
  });

  let output = output.clone();
  cx.lazy_window(
    move || count.get() > 0 && (shown.get() || progress.get() > 0.002),
    move |cx| {
      let output = &output;
      let scroll_y = cx.signal(0.0_f32);
      let row_stride = CARD_H + GAP as f32;

      // Keep the keyboard-selected preview's row scrolled into view when > 8 windows exist.
      cx.effect(move || {
        ws.picked().get();
        let row = (picked_at().unwrap_or(0) / COLS) as f32;
        let row_top = row * row_stride;
        let row_bottom = row_top + CARD_H;
        let cur = scroll_y.get_untracked();
        if row_top < cur {
          scroll_y.set(row_top);
        } else if row_bottom > cur + max_grid_h {
          scroll_y.set((row_bottom - max_grid_h).max(0.0));
        }
      });

      let grid = Column::new().gap(GAP).children_keyed(
        move || (0..count.get().div_ceil(COLS)).collect::<Vec<usize>>(),
        |row_idx: &usize| *row_idx,
        move |_cx, row_idx| {
          let row_i = row_idx.get_untracked();
          Row::new()
            .gap(GAP)
            .justify(Justify::Center)
            .style(move || Style::new().width(grid_w.get()))
            .children_keyed(
              move || ids.with(|all| all.iter().skip(row_i * COLS).take(COLS).copied().collect::<Vec<_>>()),
              |id: &u64| *id,
              move |cx, id| card(cx, t, ws, id.get_untracked()),
            )
        },
      );

      let surf_w = move || (grid_w.get() * 1.06).ceil();
      let surf_h = move || (grid_h.get() * 1.06).ceil();

      // Empty anchors center the layer surface both horizontally and vertically.
      PanelWindow::new(output)
        .width(move || (surf_w() as u32).max(1))
        .height(move || (surf_h() as u32).max(1))
        .exclusive_zone(-1)
        .layer(Layer::Overlay)
        .namespace("rime-panel")
        .keyboard_focus(move || {
          if shown.get() {
            KeyboardFocus::Exclusive
          } else {
            KeyboardFocus::None
          }
        })
        .mask_content(true)
        // Enter, Escape, Tab and the arrows go to `ws.key`; releasing Alt accepts.
        .on_key(move |cx, event| {
          let pick = |at: usize| ids.with_untracked(|all| all.get(at).copied());
          match event.key {
            Key::Down | Key::Character('j') => step_vertical(ws, ids, picked_at(), true),
            Key::Up | Key::Character('k') => step_vertical(ws, ids, picked_at(), false),
            Key::Character('l') => ws.step(1),
            Key::Character('h') => ws.step(-1),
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
          Column::new().align(Align::Center).justify(Justify::Center).child(
            Column::new()
              .style(move || {
                let p = progress.get();
                // the clear background makes the whole grid take clicks
                Style::new()
                  .opacity((p * 1.5).min(1.0))
                  .scale(0.92 + 0.08 * p)
                  .background(Color::rgba(0, 0, 0, 0))
                  .radius(theme::CARD_RADIUS)
              })
              .child(
                ScrollView::new(grid)
                  .offset(scroll_y)
                  .overshoot(false)
                  .style(move || Style::new().width(grid_w.get()).height(grid_h.get())),
              ),
          ),
        )
    },
  );
}

/// Moves the pick one row down or up, staying within the grid.
fn step_vertical(ws: WindowSwitcher, ids: Memo<Vec<u64>>, at: Option<usize>, down: bool) {
  let len = ids.with_untracked(Vec::len);
  if let Some(next) = next_vertical(at.unwrap_or(0), len, COLS, down) {
    ws.picked().set(ids.with_untracked(|all| all.get(next).copied()));
  }
}

fn card(cx: &Cx, t: Theme, ws: WindowSwitcher, id: u64) -> Stack {
  let p = move || t.pal.get();
  let selected = move || ws.picked().get() == Some(id);
  let (hovered, held) = (cx.signal(false), cx.signal(false));
  let scale = cx.animate(move || if held.get() { 0.96 } else { 1.0 }, move || t.bouncy());
  // a window that can't be captured, or not yet, is told by its app's icon
  let (windows, apps) = (ws.windows(), cx.clone());
  let icon = cx.memo(move || {
    windows
      .with(|all| apps.app_icon(&all.iter().find(|w| w.id == id)?.app_id, 48))
      .or_else(|| apps.app_icon("application-x-executable", 48))
  });
  let placeholder = Row::new()
    .align(Align::Center)
    .justify(Justify::Center)
    .style(Style::new().width(THUMB_W).height(THUMB_H))
    .child(app_icon(icon, 48, move || p().slate));
  let thumb = Stack::new()
    .style(move || {
      Style::new()
        .width(THUMB_W)
        .height(THUMB_H)
        .radius(8.0)
        .clip(true)
        .background(p().mantle)
    })
    .child(
      ScreencopyView::new(CaptureSource::Toplevel(id))
        .live(true)
        .fit(Fit::Contain)
        .style(Style::new().width(THUMB_W).height(THUMB_H))
        .fallback(cx, placeholder),
    );

  let body = Button::new(
    Row::new()
      .align(Align::Center)
      .justify(Justify::Center)
      .style(move || {
        let on = selected();
        Style::new()
          .width(CARD_W)
          .height(CARD_H)
          .padding(CARD_PAD as u32, CARD_PAD as u32)
          .radius(theme::CARD_RADIUS)
          .background(if on {
            p().accent_soft
          } else if hovered.get() {
            p().card2
          } else {
            p().card
          })
          .border(if on { 2.0 } else { 1.0 }, if on { p().blue } else { p().highlight })
          .scale(scale.get())
          .transition(t.canim())
          .transition_for(Property::Transform, Transition::new(0))
      })
      .child(thumb),
  )
  .hovered(hovered)
  .pressed(held)
  // only real pointer motion picks, so a layout under a still pointer doesn't
  .on_hover(move |_| ws.picked().set(Some(id)))
  .on_click(move |_| {
    ws.picked().set(Some(id));
    ws.accept();
  })
  .on_middle_click(move |cx| cx.toplevels().close(id));

  let close_hovered = cx.signal(false);
  let close_btn = Button::new(glyph(cx, 0xF0156, 13.0, move || {
    if close_hovered.get() { p().red } else { p().fg }
  }))
  .style(move || {
    Style::new()
      .left(CARD_W - 30.0)
      .top(10.0)
      .width(22.0)
      .height(22.0)
      .radius(7.0)
      .background(p().glass_strong)
      .opacity(if hovered.get() || close_hovered.get() { 1.0 } else { 0.0 })
      .transition(t.canim())
  })
  .enabled(move || hovered.get() || close_hovered.get())
  .hovered(close_hovered)
  .on_click(move |cx| cx.toplevels().close(id));

  Stack::new().child(body).child(close_btn)
}

fn next_vertical(cur: usize, len: usize, max_cols: usize, down: bool) -> Option<usize> {
  if len <= 1 {
    return None;
  }
  let cols = len.min(max_cols).max(1);
  if len <= cols {
    return Some(if down { (cur + 1) % len } else { (cur + len - 1) % len });
  }
  let row = cur / cols;
  let last_row = (len - 1) / cols;
  let next = if down {
    if row < last_row {
      (cur + cols).min(len - 1)
    } else {
      cur % cols
    }
  } else if row > 0 {
    cur - cols
  } else {
    (last_row * cols + (cur % cols)).min(len - 1)
  };
  Some(next)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn vertical_grid_navigation_handles_partial_last_rows() {
    assert_eq!(next_vertical(0, 1, 4, true), None);
    // Single row falls back to horizontal cycling
    assert_eq!(next_vertical(0, 3, 4, true), Some(1));
    assert_eq!(next_vertical(0, 3, 4, false), Some(2));
    // Partial second row (len = 5: row 0 = 0..4, row 1 = 4)
    assert_eq!(next_vertical(1, 5, 4, true), Some(4));
    assert_eq!(next_vertical(3, 5, 4, true), Some(4));
    assert_eq!(next_vertical(4, 5, 4, true), Some(0));
    assert_eq!(next_vertical(3, 5, 4, false), Some(4));
    // 3 rows (len = 9: row 0 = 0..4, row 1 = 4..8, row 2 = 8)
    assert_eq!(next_vertical(5, 9, 4, true), Some(8));
    assert_eq!(next_vertical(8, 9, 4, true), Some(0));
    assert_eq!(next_vertical(8, 9, 4, false), Some(4));
  }

  #[test]
  fn parses_sway_rime_tab_bindings() {
    let next = r#"{"change":"run","binding":{"command":"nop rime-tab next"}}"#;
    let prev = r#"{"change":"run","binding":{"command":"nop rime-tab prev"}}"#;
    let other = r#"{"change":"run","binding":{"command":"focus left"}}"#;
    assert_eq!(parse_sway_binding_step(next), Some(1));
    assert_eq!(parse_sway_binding_step(prev), Some(-1));
    assert_eq!(parse_sway_binding_step(other), None);
  }
}
