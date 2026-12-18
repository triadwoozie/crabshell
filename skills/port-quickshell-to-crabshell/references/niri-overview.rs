//! Stock niri draws the Overview. This panel lists two tiles on each active workspace.
use crabshell::prelude::*;

fn main() {
  crabshell::run(|cx| {
    let open = cx.niri().overview_open();
    cx.lazy_window(
      move || open.get(),
      |cx| {
        cx.per_output(panel);
      },
    );
  });
}

fn panel(cx: &Cx, output: &Output) -> PanelWindow {
  let workspaces = cx.niri().workspaces();
  let name = output.name();
  let here = cx.memo(move || {
    workspaces.with(|all| {
      let mut local = all
        .iter()
        .filter(|ws| ws.output.as_deref() == Some(name.as_str()))
        .cloned()
        .collect::<Vec<_>>();
      local.sort_by_key(|ws| ws.idx);
      local
    })
  });
  let strip = Row::new().gap(8).children_keyed(
    move || here.get(),
    |ws| ws.id,
    |_, ws| {
      Button::new(Text::new(move || {
        let ws = ws.get();
        if ws.is_active {
          format!("[{}]", ws.idx)
        } else {
          ws.idx.to_string()
        }
      }))
      .on_click(move |cx| cx.niri().focus_workspace(ws.get().id))
    },
  );

  let windows = cx.niri().windows();
  let tiles = cx.niri().tile_rects();
  let entries = Row::new().gap(8).children_keyed(
    move || {
      let active = here.with(|all| all.iter().find(|ws| ws.is_active).map(|ws| ws.id));
      windows.with(|all| {
        all
          .iter()
          .filter(|w| active.is_some() && w.workspace_id == active)
          .take(2)
          .cloned()
          .collect::<Vec<_>>()
      })
    },
    |w| w.id,
    move |_, window| {
      let id = window.get_untracked().id;
      Button::new(
        Column::new()
          .style(Style::new().width(160.0))
          .child(
            Text::new(move || {
              let w = window.get();
              format!("#{id} {}", w.title.or(w.app_id).unwrap_or_default())
            })
            .ellipsis(true),
          )
          .child(Text::new(move || {
            tiles.with(|map| match map.get(&id) {
              Some(r) => format!("{} × {}", r.width, r.height),
              None => "Position unavailable".to_string(),
            })
          })),
      )
      .on_click(move |cx| cx.niri().focus_window(id))
    },
  );

  PanelWindow::new(output)
    .namespace("crabshell-overview-probe")
    .layer(Layer::Overlay)
    .anchors(Edge::Bottom)
    .exclusive_zone(-1)
    .width(352)
    .height(112)
    .style(
      Style::new()
        .background(Color::rgb(24, 24, 30))
        .color(Color::rgb(245, 245, 245)),
    )
    .child(
      Column::new()
        .padding(10, 10)
        .gap(6)
        .child(Text::new("Overview · active workspace in brackets"))
        .child(strip)
        .child(entries),
    )
}
