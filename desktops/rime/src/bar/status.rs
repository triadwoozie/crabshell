//! Tray drawer, keyboard layout, Wi-Fi, bluetooth, volume, battery.
//! Click for the control center; scroll for volume; the layout chip switches
//! layouts; the drawer glyph reveals tray icons.

use std::rc::Rc;

use crabshell::prelude::*;

use crate::components::{Grow, Island, glyph, hit_area, label, text_style};
use crate::services::Services;
use crate::theme::{self, Theme};
use crate::ui::{Panel, Ui};

pub fn island(cx: &Cx, output: &Output) -> Memo<Option<Rect>> {
  let (t, ui, s) = (Theme::get(cx), Ui::get(cx), Services::get(cx));
  let tray_open = cx.signal(false);
  let audio = s.audio;
  Island::new(Grow::Right)
    .side(Edge::Right, || theme::GAP)
    .spacing(10)
    .lit(move || ui.is_open(Panel::Cc))
    .on_click(move |_| ui.toggle(Panel::Cc))
    .on_scroll(move |cx, steps| audio.step(cx, if steps > 0 { 0.05 } else { -0.05 }))
    .build(cx, output, move |cx, _| {
      let p = move || t.pal.get();
      let drawer = Stack::new()
        .child(glyph(cx, 0xF01D8, theme::GLYPH_SIZE, move || {
          if tray_open.get() { p().blue } else { p().comment }
        }))
        .child(hit_area().on_click(move |_| tray_open.update(|open| *open = !*open)));
      let kbd = s.kbd;
      let chip = Button::new(label(
        move || kbd.layout.get(),
        move || text_style(t, 11.5, p().blue).font(theme::font(11.5).weight(theme::DEMI_BOLD)),
      ))
      .style(move || {
        Style::new()
          .min_width(30.0)
          .padding(0, 6)
          .height(19.0)
          .radius(5.0)
          .background(p().accent_soft)
          .transition(t.canim())
      })
      .on_click(move |cx| kbd.next(cx));
      let (net, bt, bat) = (s.net, s.bt, s.battery);
      let dim = move |on: bool| if on { p().fg } else { p().comment };
      Row::new()
        .child(drawer)
        .child(tray(cx, t, tray_open))
        .child(chip)
        .child(glyph(
          cx,
          move || net.glyph(),
          theme::GLYPH_SIZE,
          move || dim(net.connected.get()),
        ))
        .child(Row::new().visible(move || bt.available.get()).child(glyph(
          cx,
          move || bt.glyph(),
          theme::GLYPH_SIZE,
          move || dim(bt.enabled.get()),
        )))
        .child(
          Row::new()
            .gap(7)
            .align(Align::Center)
            .child(glyph(
              cx,
              move || audio.glyph(),
              theme::GLYPH_SIZE,
              move || dim(!audio.muted.get()),
            ))
            .child(label(
              move || format!("{}%", audio.percent.get()),
              move || text_style(t, theme::FONT_SIZE, dim(!audio.muted.get())),
            )),
        )
        .child_when(
          move || bat.available.get(),
          move |cx| {
            let bat_color = move || {
              let p = p();
              if bat.low.get() {
                p.red
              } else if bat.charging.get() {
                p.green
              } else {
                p.fg
              }
            };
            Row::new()
              .gap(5)
              .align(Align::Center)
              .child(glyph(cx, move || bat.glyph(), theme::GLYPH_SIZE, bat_color))
              .child(label(
                move || format!("{}%", bat.percent.get()),
                move || text_style(t, theme::FONT_SIZE, bat_color()),
              ))
          },
        )
    })
    .0
}

const TRAY_ICON_SIZE: u32 = 18;
const TRAY_BUTTON_SIZE: f32 = 26.0;
const TRAY_GAP: f32 = 6.0;

fn tray_target_width(open: bool, count: usize) -> f32 {
  if !open || count == 0 {
    0.0
  } else {
    (count as f32) * TRAY_BUTTON_SIZE + ((count - 1) as f32) * TRAY_GAP
  }
}

/// The tray icons, in a drawer that slides open.
fn tray(cx: &Cx, t: Theme, open: Signal<bool>) -> Row {
  let items = cx.tray().items();
  let width = cx.animate(
    move || tray_target_width(open.get(), items.with(Vec::len)),
    move || t.ease(320),
  );
  Row::new()
    .visible(move || (open.get() && !items.with(Vec::is_empty)) || width.get() > 0.0)
    .style(move || Style::new().width(width.get()).clip(true))
    .child(
      Row::new()
        .gap(TRAY_GAP as u32)
        .align(Align::Center)
        .style(Style::new().shrink(0.0))
        .children_keyed(
          move || items.get(),
          |item: &TrayItem| item.id.clone(),
          move |cx, item| {
            let hovered = cx.signal(false);
            let id = move || item.get_untracked().id;
            let (right, middle, scroll_id) = (id, id, id);
            let pill = Row::new()
              .align(Align::Center)
              .justify(Justify::Center)
              .style(move || {
                let bg = if hovered.get() {
                  t.pal.get().card2
                } else {
                  Color::rgba(0, 0, 0, 0)
                };
                Style::new()
                  .width(TRAY_BUTTON_SIZE)
                  .height(TRAY_BUTTON_SIZE)
                  .radius(7.0)
                  .background(bg)
              })
              .child(
                Icon::new(move || {
                  item
                    .with(|item| item.icon(TRAY_ICON_SIZE * 2))
                    .unwrap_or_else(|| IconSource::Name(String::new()))
                })
                .size(TRAY_ICON_SIZE),
              );
            // as tall as the island, so the menu opens below the glass
            Button::new(pill)
              .style(
                Style::new()
                  .width(TRAY_BUTTON_SIZE)
                  .height(theme::ISLAND_HEIGHT as f32)
                  .shrink(0.0),
              )
              .hovered(hovered)
              .cursor(CursorShape::Pointer)
              .on_click(move |cx| {
                let snapshot = item.get_untracked();
                if snapshot.item_is_menu || !snapshot.menu.is_empty() {
                  menu(cx, t, &snapshot.id);
                } else {
                  cx.tray().activate(&snapshot.id);
                }
              })
              .on_right_click(move |cx| menu(cx, t, &right()))
              .on_middle_click(move |cx| {
                let snapshot = item.get_untracked();
                if !snapshot.item_is_menu && !snapshot.menu.is_empty() {
                  cx.tray().activate(&middle());
                } else {
                  cx.tray().secondary_activate(&middle());
                }
              })
              .on_scroll(move |cx, steps| cx.tray().scroll(&scroll_id(), steps))
          },
        ),
    )
}

fn menu(cx: &Cx, t: Theme, id: &str) {
  let tray = cx.tray();
  tray.open_menu(id);
  let open = tray.menu();
  let id: Rc<str> = Rc::from(id);
  cx.open_popup(move |_| {
    let p = t.pal.get();
    let box_style = Style::new()
      .background(p.glass_strong.with_alpha(1.0))
      .border(1.0, p.highlight)
      .radius(theme::CARD_RADIUS)
      .padding(6, 6)
      .color(p.fg)
      .font(theme::font(theme::FONT_SMALL));
    let shown = {
      let id = Rc::clone(&id);
      move || open.with(|m| m.as_ref().is_some_and(|m| *m.item == *id))
    };
    let entries = {
      let id = Rc::clone(&id);
      move || {
        open.with(|m| {
          m.as_ref()
            .filter(|m| *m.item == *id)
            .map(|m| m.entries.clone())
            .unwrap_or_default()
        })
      }
    };
    let activate_id = Rc::clone(&id);
    let host = tray.clone();
    PopupWindow::new()
      .on_close(move || host.close_menu())
      .edges(Edge::Bottom | Edge::Right)
      .gravity(Edge::Bottom | Edge::Left)
      .child(
        Menu::new(entries)
          .style(move || if shown() { box_style } else { Style::new() })
          .item_style(Style::new().padding(6, 10).radius(6.0))
          .hover_style(Style::new().background(p.card2))
          .separator_style(Style::new().background(p.line).padding(1, 0))
          .on_activate(move |cx, entry| {
            cx.tray().menu_event(&activate_id, entry);
            cx.close_popup();
          })
          .on_open_submenu(|cx, entry| cx.tray().open_submenu(entry)),
      )
  });
}

#[cfg(test)]
mod tests {
  use super::tray_target_width;

  #[test]
  fn tray_width_matches_item_count() {
    assert_eq!(tray_target_width(false, 3), 0.0);
    assert_eq!(tray_target_width(true, 0), 0.0);
    assert_eq!(tray_target_width(true, 1), 26.0);
    assert_eq!(tray_target_width(true, 3), 90.0);
  }
}
