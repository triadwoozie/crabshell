//! Choose PORT_COMPOSITOR=sway, niri or hyprland in a separate test session.
use crabshell::prelude::*;

const ITEM: Style = Style::new().padding(2, 8).radius(5.0);
const ACTIVE: Style = ITEM.background(Color::rgb(76, 83, 125));

fn main() {
  let target = std::env::var("PORT_COMPOSITOR").unwrap_or_default();
  let strip = match target.as_str() {
    "sway" => sway,
    "niri" => niri,
    "hyprland" => hyprland,
    _ => {
      eprintln!("Set PORT_COMPOSITOR to sway, niri or hyprland");
      std::process::exit(2);
    }
  };
  crabshell::run(move |cx| {
    cx.per_output(move |cx, output| {
      let info = cx.output_info(output.name());
      let label = Text::new(move || {
        info.with(|current| match current {
          Some(o) => format!(
            "{}  {}×{}  {}×",
            o.name, o.width, o.height, o.fractional_scale
          ),
          None => "Waiting for output".to_owned(),
        })
      });
      PanelWindow::new(output)
        .namespace("crabshell-workspace-probe")
        .anchors(Edge::Top | Edge::Left | Edge::Right)
        .height(36)
        .exclusive_zone(36)
        .style(
          Style::new()
            .background(Color::rgb(25, 26, 33))
            .color(Color::rgb(245, 245, 250)),
        )
        .child(
          Row::new()
            .padding(4, 8)
            .gap(12)
            .child(label)
            .child(strip(cx, output.name()).displaced(Transition::new(180))),
        )
    });
  });
}

fn sway(cx: &Cx, output: String) -> Row {
  let workspaces = cx.sway().workspaces();
  Row::new().gap(4).children_keyed(
    move || {
      workspaces
        .get()
        .into_iter()
        .filter(|w| w.output == output)
        .collect::<Vec<_>>()
    },
    |w| w.id,
    |_, ws| {
      Button::new(Text::new(move || ws.get().name))
        .style(move || if ws.get().visible { ACTIVE } else { ITEM })
        .on_click(move |cx| cx.sway().focus_workspace(&ws.get().name))
    },
  )
}

fn niri(cx: &Cx, output: String) -> Row {
  let workspaces = cx.niri().workspaces();
  Row::new().gap(4).children_keyed(
    move || {
      let mut local = workspaces
        .get()
        .into_iter()
        .filter(|w| w.output.as_deref() == Some(output.as_str()))
        .collect::<Vec<_>>();
      local.sort_by_key(|w| w.idx);
      local
    },
    |w| w.id,
    |_, ws| {
      Button::new(Text::new(move || {
        let w = ws.get();
        w.name.unwrap_or_else(|| w.idx.to_string())
      }))
      .style(move || if ws.get().is_active { ACTIVE } else { ITEM })
      .on_click(move |cx| cx.niri().focus_workspace(ws.get().id))
    },
  )
}

fn hyprland(cx: &Cx, output: String) -> Row {
  let workspaces = cx.hyprland().workspaces_on(&output);
  Row::new().gap(4).children_keyed(
    move || {
      workspaces
        .get()
        .into_iter()
        .filter(|w| !w.is_special())
        .collect::<Vec<_>>()
    },
    |w| w.name.clone(),
    |_, ws| {
      Button::new(Text::new(move || ws.get().name))
        .style(move || if ws.get().active { ACTIVE } else { ITEM })
        .on_click(move |cx| {
          let w = ws.get();
          let target = match w.number() {
            Some(number) => number.to_string(),
            None => format!("name:{}", w.name),
          };
          cx.hyprland().focus_workspace(&target);
        })
    },
  )
}
