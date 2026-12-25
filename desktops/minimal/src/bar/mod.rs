//! Minimal top bar: full-width flush 36px strip on the top edge with a
//! 1px bottom hairline, full-height flush workspace segments, and far-left
//! notification state (`-` none / `*` unread / `!` urgent) with no separator.

use std::rc::Rc;

use crabshell::prelude::*;

use crate::components::{label, text_style};
use crate::services::{Services, session};
use crate::theme::{self, Theme};
use crate::ui::{Panel, Ui};

const TRAY_MAX_CHARS: usize = 10;

fn tray_label(item: &TrayItem) -> String {
  let raw = if !item.title.trim().is_empty() {
    item.title.trim()
  } else if !item.app_id.trim().is_empty() {
    item.app_id.trim()
  } else {
    return String::from("TRAY");
  };
  let base = raw.split(" - ").next().unwrap_or(raw).trim();
  let word = base.split_whitespace().next().unwrap_or(base);
  let short = word.rsplit('.').next().unwrap_or(word);
  let upper = short.to_ascii_uppercase();
  if upper.chars().count() <= TRAY_MAX_CHARS {
    upper
  } else {
    upper.chars().take(TRAY_MAX_CHARS).collect()
  }
}

fn hypr_ws_num(w: &HyprlandWorkspace) -> Option<u32> {
  w.number().map(|n| n as u32)
}

fn sway_ws_num(name: &str) -> Option<u32> {
  let end = name
    .find(|c: char| !c.is_ascii_digit())
    .unwrap_or(name.len());
  name[..end].parse::<u32>().ok().filter(|&n| n > 0)
}

pub fn bar(cx: &Cx, output: &Output) -> PanelWindow {
  let (t, ui, s) = (Theme::get(cx), Ui::get(cx), Services::get(cx));
  let p = move || t.pal.get();
  let strip_h = (theme::ISLAND_HEIGHT - 1) as f32;

  // ---- far-left: notifications (- none / * unread / ! urgent) ----
  let notifs = s.notifs;
  let has_unread = cx.memo(move || notifs.has_unread());
  let has_critical = cx.memo(move || notifs.has_unread_critical());
  let toggle_dnd = move |_: &Cx| notifs.dnd.update(|d| *d = !*d);

  let notif_btn = Button::new(label(
    move || {
      if has_critical.get() {
        String::from("!")
      } else if has_unread.get() {
        String::from("*")
      } else {
        String::from("-")
      }
    },
    move || {
      let c = if has_critical.get() || notifs.dnd.get() {
        p().red
      } else if has_unread.get() {
        p().blue
      } else {
        p().comment
      };
      text_style(theme::FONT_SIZE, c)
    },
  ))
  .style(Style::new().height(strip_h).padding(0, 12).radius(0.0))
  .cursor(CursorShape::Pointer)
  .on_click(move |_| ui.toggle(Panel::Notifs))
  .on_right_click(toggle_dnd)
  .on_middle_click(toggle_dnd);

  // ---- left: full-height flush workspaces ----
  let (occupied_nums, focused) = if session::is_sway() {
    let sway = cx.sway();
    let workspaces = sway.workspaces();
    let occupied = sway.occupied_workspaces();
    let occupied_nums = cx.memo(move || {
      occupied.with(|all| {
        all
          .iter()
          .filter_map(|name| sway_ws_num(name))
          .collect::<Vec<_>>()
      })
    });
    let focused = cx.memo(move || {
      workspaces.with(|all| {
        all
          .iter()
          .find(|w| w.focused)
          .and_then(|w| sway_ws_num(&w.name))
      })
    });
    (occupied_nums, focused)
  } else {
    let workspaces = cx.hyprland().workspaces();
    let occupied_nums = cx.memo(move || {
      workspaces.with(|all| {
        all
          .iter()
          .filter(|w| w.windows > 0)
          .filter_map(hypr_ws_num)
          .collect::<Vec<_>>()
      })
    });
    let focused =
      cx.memo(move || workspaces.with(|all| all.iter().find(|w| w.focused).and_then(hypr_ws_num)));
    (occupied_nums, focused)
  };
  let count = cx.memo(move || {
    occupied_nums
      .with(|n| n.iter().copied().max().unwrap_or(0))
      .max(focused.get().unwrap_or(0))
      .clamp(5, 10)
  });

  let ws_row = Row::new().align(Align::Center).children_keyed(
    move || (1..=count.get()).collect::<Vec<u32>>(),
    |n| *n,
    move |_cx, num| {
      let num = num.get_untracked();
      Button::new(label(
        move || num.to_string(),
        move || {
          let on = focused.get() == Some(num);
          let full = occupied_nums.with(|n| n.contains(&num));
          let color = if on {
            p().on_accent
          } else if full {
            p().fg_bright
          } else {
            p().comment
          };
          let mut st = text_style(theme::FONT_SIZE, color);
          if on {
            st = st.font(theme::font(theme::FONT_SIZE).weight(theme::DEMI_BOLD));
          }
          st
        },
      ))
      .style(move || {
        let on = focused.get() == Some(num);
        let bg = if on {
          p().blue
        } else {
          Color::rgba(0, 0, 0, 0)
        };
        Style::new()
          .min_width(34.0)
          .height(strip_h)
          .padding(0, 12)
          .radius(0.0)
          .background(bg)
      })
      .cursor(CursorShape::Pointer)
      .on_click(move |cx| {
        if session::is_sway() {
          cx.sway().dispatch(&format!("workspace number {num}"));
        } else {
          cx.hyprland().focus_workspace(&num.to_string());
        }
      })
    },
  );

  // ---- center: date and time ----
  let clock = cx.clock(Precision::Minute);
  let center = Button::new(
    Row::new()
      .gap(10)
      .align(Align::Center)
      .child(label(
        move || clock.get().strftime("%a %-d %b").to_string(),
        move || text_style(theme::FONT_SIZE, p().muted),
      ))
      .child(label(
        move || clock.get().strftime("%H:%M").to_string(),
        move || text_style(theme::FONT_SIZE, p().fg_bright),
      )),
  )
  .style(Style::new().height(strip_h).padding(0, 16).radius(0.0))
  .cursor(CursorShape::Pointer)
  .on_click(move |_| ui.toggle(Panel::Dash));

  // ---- right: tray + kbd + net + vol (+ bat on laptops) ----
  let tray_row = tray(cx, t, strip_h);
  let kbd = s.kbd;
  let kbd_btn = Button::new(label(
    move || kbd.layout.get(),
    move || text_style(theme::FONT_SIZE, p().blue),
  ))
  .style(Style::new().height(strip_h).padding(0, 10).radius(0.0))
  .cursor(CursorShape::Pointer)
  .on_click(move |cx| kbd.next(cx));

  let net = s.net;
  let audio = s.audio;
  let bat = s.battery;
  let cc_btn = Button::new(
    Row::new()
      .gap(14)
      .align(Align::Center)
      .child(label(
        move || {
          if net.wired.get() {
            String::from("ETH")
          } else if net.connected.get() {
            String::from("WIFI")
          } else {
            String::from("OFF")
          }
        },
        move || {
          let c = if net.connected.get() {
            p().fg
          } else {
            p().comment
          };
          text_style(theme::FONT_SIZE, c)
        },
      ))
      .child(label(
        move || {
          if audio.muted.get() {
            String::from("MUTE")
          } else {
            format!("VOL {}%", audio.percent.get())
          }
        },
        move || {
          let c = if audio.muted.get() {
            p().comment
          } else {
            p().fg
          };
          text_style(theme::FONT_SIZE, c)
        },
      ))
      .child_when(
        move || bat.available.get(),
        move |_cx| {
          label(
            move || {
              if bat.charging.get() {
                format!("[+{}]", bat.percent.get())
              } else {
                format!("[{}]", bat.percent.get())
              }
            },
            move || {
              let c = if bat.low.get() {
                p().red
              } else if bat.charging.get() {
                p().green
              } else {
                p().fg
              };
              text_style(theme::FONT_SIZE, c)
            },
          )
        },
      ),
  )
  .style(Style::new().height(strip_h).padding(0, 14).radius(0.0))
  .cursor(CursorShape::Pointer)
  .on_click(move |_| ui.toggle(Panel::Cc))
  .on_scroll(move |cx, steps| audio.step(cx, if steps > 0 { 0.05 } else { -0.05 }));

  let strip = Row::new()
    .align(Align::Center)
    .style(Style::new().grow(1.0).height(strip_h))
    .child(
      Row::new()
        .align(Align::Center)
        .justify(Justify::Start)
        .style(Style::new().grow(1.0).basis(0.0).height(strip_h))
        .child(notif_btn)
        .child(ws_row),
    )
    .child(center)
    .child(
      Row::new()
        .align(Align::Center)
        .justify(Justify::End)
        .style(Style::new().grow(1.0).basis(0.0).height(strip_h))
        .child(tray_row)
        .child(kbd_btn)
        .child(cc_btn),
    );

  // 35px flush strip + 1px bottom hairline = 36px top bar
  let content = Column::new()
    .style(move || {
      Style::new()
        .grow(1.0)
        .height(theme::ISLAND_HEIGHT as f32)
        .background(p().mantle)
    })
    .child(strip)
    .child(Row::new().style(move || Style::new().height(1.0).shrink(0.0).background(p().line)));

  PanelWindow::new(output)
    .anchors(Edge::Top | Edge::Left | Edge::Right)
    .height(theme::ISLAND_HEIGHT)
    .exclusive_zone(theme::BAR_ZONE)
    .layer(Layer::Top)
    .namespace("minimal-bar")
    .child(content)
}

/// Collapsible text-only StatusNotifierItem tray (`<` / `>` toggle + uppercase
/// app labels).
fn tray(cx: &Cx, t: Theme, strip_h: f32) -> Row {
  let p = move || t.pal.get();
  let items = cx.tray().items();
  let open = cx.signal(false);
  let has_items = move || !items.with(Vec::is_empty);

  let entries = Row::new()
    .gap(6)
    .align(Align::Center)
    .visible(move || open.get() && has_items())
    .style(Style::new().height(strip_h).padding(0, 4).shrink(0.0))
    .children_keyed(
      move || items.get(),
      |item: &TrayItem| item.id.clone(),
      move |_cx, item| {
        let id = move || item.get_untracked().id;
        let (right, middle, scroll_id) = (id, id, id);
        Button::new(label(
          move || item.with(tray_label),
          move || {
            let urgent = item.with(|i| i.status == TrayStatus::NeedsAttention);
            text_style(theme::FONT_SIZE, if urgent { p().blue } else { p().fg })
          },
        ))
        .style(
          Style::new()
            .height(strip_h)
            .padding(0, 8)
            .radius(0.0)
            .shrink(0.0),
        )
        .cursor(CursorShape::Pointer)
        .on_click(move |cx| {
          let snapshot = item.get_untracked();
          if snapshot.item_is_menu || !snapshot.menu.is_empty() {
            tray_menu(cx, t, &snapshot.id);
          } else {
            cx.tray().activate(&snapshot.id);
          }
        })
        .on_right_click(move |cx| tray_menu(cx, t, &right()))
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
    );

  let toggle = Button::new(label(
    move || String::from(if open.get() { ">" } else { "<" }),
    move || {
      text_style(
        theme::FONT_SIZE,
        if open.get() { p().blue } else { p().comment },
      )
    },
  ))
  .style(Style::new().height(strip_h).padding(0, 10).radius(0.0))
  .cursor(CursorShape::Pointer)
  .on_click(move |_| open.update(|v| *v = !*v));

  Row::new()
    .align(Align::Center)
    .visible(has_items)
    .style(Style::new().height(strip_h).shrink(0.0))
    .child(entries)
    .child(toggle)
}

fn tray_menu(cx: &Cx, t: Theme, id: &str) {
  let tray = cx.tray();
  tray.open_menu(id);
  let open = tray.menu();
  let id: Rc<str> = Rc::from(id);
  cx.open_popup(move |_| {
    let p = t.pal.get();
    let box_style = Style::new()
      .background(p.mantle)
      .border(1.0, p.line)
      .radius(0.0)
      .padding(4, 0)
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
          .item_style(Style::new().padding(6, 12).radius(0.0))
          .hover_style(Style::new().color(p.blue))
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
  use super::*;

  #[test]
  fn formats_short_uppercase_tray_labels() {
    let mut item = TrayItem {
      title: "Vesktop".into(),
      ..TrayItem::default()
    };
    item.app_id = "chrome_status_icon_1".into();
    assert_eq!(tray_label(&item), "VESKTOP");

    item.title = "Telegram Desktop - 2".into();
    assert_eq!(tray_label(&item), "TELEGRAM");

    item.title.clear();
    item.app_id = "org.mozilla.firefox".into();
    assert_eq!(tray_label(&item), "FIREFOX");
  }
}
