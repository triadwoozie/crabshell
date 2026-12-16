//! Notification bell (opens the notification center; right-click toggles
//! Do Not Disturb) + workspace dots: empty = ring, occupied = filled,
//! focused = a blue pill that stretches in with a spring.

use crabshell::prelude::*;

use crate::components::{Grow, Island, glyph, hit_area};
use crate::services::{Compositor, Services};
use crate::theme::{self, Theme};
use crate::ui::{Panel, Ui};

/// A numbered Hyprland workspace's number; `None` for named and special ones.
fn ws_num(w: &HyprlandWorkspace) -> Option<u32> {
  w.number().map(|n| n as u32)
}

/// Leading positive workspace number from a Sway workspace name (`"1"`, `"3:web"`).
fn parse_sway_ws_num(name: &str) -> Option<u32> {
  let digits: String = name.chars().take_while(|c| c.is_ascii_digit()).collect();
  if digits.is_empty() {
    return None;
  }
  digits.parse::<u32>().ok().filter(|&n| n > 0)
}

pub fn island(cx: &Cx, output: &Output) -> (Memo<Option<Rect>>, Memo<f32>) {
  let (t, ui, compositor) = (Theme::get(cx), Ui::get(cx), Services::get(cx).compositor);
  let (occupied_nums, focused) = match compositor {
    Compositor::Sway => {
      let sway = cx.sway();
      let workspaces = sway.workspaces();
      let occupied = sway.occupied_workspaces();
      let occupied_nums =
        cx.memo(move || occupied.with(|names| names.iter().filter_map(|n| parse_sway_ws_num(n)).collect::<Vec<_>>()));
      let focused =
        cx.memo(move || workspaces.with(|all| all.iter().find(|w| w.focused).and_then(|w| parse_sway_ws_num(&w.name))));
      (occupied_nums, focused)
    }
    Compositor::Hyprland => {
      let workspaces = cx.hyprland().workspaces();
      let occupied_nums = cx.memo(move || {
        workspaces.with(|all| {
          all
            .iter()
            .filter(|w| w.windows > 0)
            .filter_map(ws_num)
            .collect::<Vec<_>>()
        })
      });
      let focused = cx.memo(move || workspaces.with(|all| all.iter().find(|w| w.focused).and_then(ws_num)));
      (occupied_nums, focused)
    }
  };
  let count = cx.memo(move || {
    occupied_nums
      .with(|n| n.iter().copied().max().unwrap_or(0))
      .max(focused.get().unwrap_or(0))
      .clamp(5, 10)
  });

  Island::new(Grow::Left)
    .side(Edge::Left, || theme::GAP)
    .padding(10.0)
    .spacing(6)
    .lit(move || ui.is_open(Panel::Notifs))
    .build(cx, output, move |cx, _| {
      Row::new()
        .child(notif_bell(cx, ui))
        .child(Row::new().align(Align::Center).children_keyed(
          move || (1..=count.get()).collect::<Vec<u32>>(),
          |n| *n,
          move |cx, num| {
            let num = num.get_untracked();
            slot(
              cx,
              t,
              compositor,
              num,
              move || focused.get() == Some(num),
              move || occupied_nums.with(|n| n.contains(&num)),
            )
          },
        ))
    })
}

fn notif_bell(cx: &Cx, ui: Ui) -> Stack {
  let (t, notifs) = (Theme::get(cx), Services::get(cx).notifs);
  let hovered = cx.signal(false);
  let turn = cx.animate(move || if hovered.get() { -14.0 } else { 0.0 }, move || t.bouncy());
  let grow = cx.animate(move || if hovered.get() { 1.15 } else { 1.0 }, move || t.bouncy());
  let has_unread = cx.memo(move || notifs.has_unread());
  let has_critical = cx.memo(move || notifs.has_unread_critical());
  let icon = move || {
    if notifs.dnd.get() {
      0xF009B // md-bell_off
    } else if has_unread.get() {
      0xF116B // md-bell_badge
    } else {
      0xF009A // md-bell
    }
  };
  let color = move || {
    let p = t.pal.get();
    if notifs.dnd.get() {
      p.comment
    } else if has_critical.get() {
      p.red
    } else if has_unread.get() || ui.is_open(Panel::Notifs) || hovered.get() {
      p.violet
    } else {
      p.muted
    }
  };
  let toggle_dnd = move |_: &Cx| notifs.dnd.update(|d| *d = !*d);
  Stack::new()
    .child(
      Row::new()
        .style(move || Style::new().rotate(turn.get()).scale(grow.get()))
        .child(glyph(cx, icon, 18.0, color)),
    )
    // the hit area reaches 6 px past the glyph
    .child(
      hit_area()
        .hovered(hovered)
        .on_click(move |_| ui.toggle(Panel::Notifs))
        .on_right_click(toggle_dnd)
        .on_middle_click(toggle_dnd),
    )
}

fn slot(
  cx: &Cx,
  t: Theme,
  compositor: Compositor,
  num: u32,
  active: impl Fn() -> bool + 'static,
  occupied: impl Fn() -> bool + 'static,
) -> Button {
  let active = std::rc::Rc::new(active);
  let hovered = cx.signal(false);
  let a = active.clone();
  // a gentle spring (5 % overshoot); Bouncy felt like too much
  let width = cx.animate(move || if a() { 24.0 } else { 7.5 }, move || t.panel());
  let a = active.clone();
  let scale = cx.animate(move || if hovered.get() && !a() { 1.35 } else { 1.0 }, move || t.snap());
  let a = active.clone();
  Button::new(Row::new().style(move || {
    let p = t.pal.get();
    let (on, full) = (a(), occupied());
    let style = Style::new()
      .width(width.get())
      .height(7.5)
      .radius(3.75)
      .scale(scale.get())
      .transition(t.canim())
      .transition_for(Property::Transform, Transition::new(0));
    let clear = Color::rgba(0, 0, 0, 0);
    let fill = if on {
      p.blue
    } else if full {
      p.muted
    } else {
      clear
    };
    style
      .background(fill)
      .border(if on || full { 0.0 } else { 1.4 }, p.comment)
  }))
  .style(move || Style::new().width(width.get() + 6.0).height(22.0))
  .hovered(hovered)
  .on_click(move |cx| match compositor {
    Compositor::Sway => cx.sway().dispatch(&format!("workspace number {num}")),
    Compositor::Hyprland => cx.hyprland().focus_workspace(&num.to_string()),
  })
}

#[cfg(test)]
mod tests {
  use super::parse_sway_ws_num;

  #[test]
  fn parses_leading_sway_workspace_numbers() {
    assert_eq!(parse_sway_ws_num("1"), Some(1));
    assert_eq!(parse_sway_ws_num("3:web"), Some(3));
    assert_eq!(parse_sway_ws_num("10:term"), Some(10));
    assert_eq!(parse_sway_ws_num("web"), None);
    assert_eq!(parse_sway_ws_num("0"), None);
    assert_eq!(parse_sway_ws_num(""), None);
  }
}
