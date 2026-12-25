//! Alt+Tab: the open windows as live preview tiles in last-used order, each
//! with its app name, the pick ringed in white and marked with a red dot.
//! Crabshell's window switcher keeps the order and the pick, steps on each
//! Alt+Tab or Tab, and focuses the pick when Alt comes up; this draws the tiles
//! only while the switcher is open so idle wakeups stay zero.

use crate::launcher::{app_glyph, glyph_picture};
use crate::theme::*;
use crabshell::prelude::*;

const THUMB_W: f32 = 224.0;
const THUMB_H: f32 = 126.0;
const FOOTER_H: f32 = 24.0;
const CARD_PAD: f32 = 8.0;
const CARD_BORDER: f32 = 2.0;
const CARD_W: f32 = THUMB_W + (CARD_PAD + CARD_BORDER) * 2.0;
const CARD_H: f32 = THUMB_H + FOOTER_H + (CARD_PAD + CARD_BORDER) * 2.0;
const CELL: f32 = CARD_W + 12.0;
const GLYPH: u32 = 36;
/// The frame's padding, vertical and horizontal; each cell's 6 px margin
/// around its card makes the sides match the top and bottom.
pub const PAD: (u32, u32) = (16, 10);
pub const HEIGHT: f32 = CARD_H + 2.0 * PAD.0 as f32;
/// Tiles shown at once; a longer row scrolls to keep the pick in view.
const SHOWN: usize = 4;

pub fn width(sw: WindowSwitcher) -> f32 {
  sw.windows().with(Vec::len).clamp(1, SHOWN) as f32 * CELL + 2.0 * PAD.1 as f32
}

fn tile(cx: &Cx, sw: WindowSwitcher, id: u64) -> Button {
  let windows = sw.windows();
  let on = move || sw.picked().get() == Some(id);
  let icons = cx.clone();
  let app_id = cx.memo(move || {
    windows.with(|all| {
      all
        .iter()
        .find(|w| w.id == id)
        .map(|w| w.app_id.clone())
        .unwrap_or_default()
    })
  });
  let glyph = cx.memo(move || app_glyph(&icons, &app_id.get(), GLYPH));
  let preview = Stack::new()
    .style(
      Style::new()
        .width(THUMB_W)
        .height(THUMB_H)
        .radius(14.0)
        .clip(true)
        .background(BLACK),
    )
    .child(
      ScreencopyView::new(CaptureSource::Toplevel(id))
        .live(true)
        .fit(Fit::Contain)
        .style(Style::new().width(THUMB_W).height(THUMB_H))
        // Gone once the picture shows, so it never shines through a
        // translucent window.
        .fallback(
          cx,
          glyph_picture(move || glyph.get(), GLYPH as f32, GLYPH).style(
            Style::new()
              .left((THUMB_W - GLYPH as f32) / 2.0)
              .top((THUMB_H - GLYPH as f32) / 2.0),
          ),
        ),
    );
  let entries = cx.desktop_entries();
  let label = Text::new(move || {
    let app = app_id.get();
    entries.lookup(&app).map_or(app, |e| e.name)
  })
  .elide(Elide::End)
  .style(move || {
    Style::new()
      .font(sans(13.0))
      .color(if on() { INK } else { MUTED })
      .grow(1.0)
      .basis(0.0)
      .min_width(0.0)
  });
  let dot = Row::new().style(move || {
    Style::new()
      .width(6.0)
      .height(6.0)
      .radius(3.0)
      .shrink(0.0)
      .background(if on() { RED } else { FAINT })
      .transition(FADE)
  });
  let footer = Row::new()
    .align(Align::Center)
    .gap(8)
    .style(Style::new().width(THUMB_W).height(24.0).padding_top(6))
    .child(dot)
    .child(label);
  let card = Column::new()
    .style(move || {
      Style::new()
        .width(CARD_W)
        .height(CARD_H)
        .padding(CARD_PAD as u32, CARD_PAD as u32)
        .radius(20.0)
        .background(RAISED)
        .border(2.0, if on() { INK } else { RAISED })
        .transition(FADE)
    })
    .child(preview)
    .child(footer);
  Button::new(card)
    .accessible_name("Window")
    .style(Style::new().width(CELL).height(CARD_H))
    .on_hover(move |_| sw.picked().set(Some(id)))
    .on_click(move |_| {
      sw.picked().set(Some(id));
      sw.accept();
    })
    .on_middle_click(move |cx| cx.toplevels().close(id))
}

pub fn panel(cx: &Cx, sw: WindowSwitcher) -> ScrollView {
  let windows = sw.windows();
  // Keyed on ids only so window title changes never rebuild live previews.
  let ids = cx.memo(move || windows.with(|all| all.iter().map(|w| w.id).collect::<Vec<_>>()));
  let picked = move || {
    let id = sw.picked().get()?;
    let at = ids.with(|all| all.iter().position(|x| *x == id))?;
    Some(Rect::new(at as f32 * CELL, 0.0, CELL, CARD_H))
  };
  ScrollView::new(Row::new().children_keyed(
    move || ids.get(),
    |id: &u64| *id,
    move |cx, id| tile(cx, sw, id.get_untracked()),
  ))
  .horizontal(true)
  .ensure_visible(picked)
  .style(move || {
    Style::new()
      .width(ids.with(Vec::len).clamp(1, SHOWN) as f32 * CELL)
      .height(CARD_H)
  })
}
