//! Set WALLPAPER to a local picture. Try `crabshell ipc drawer toggle`
//! and `crabshell ipc details toggle` in a separate test session.
use crabshell::prelude::*;
use std::path::PathBuf;
use std::time::Duration;

const DIM: ImageFilters = ImageFilters::new()
  .blur(10.0)
  .saturation(0.85)
  .wash(Color::rgba(18, 16, 24, 120));

fn main() {
  crabshell::run(|cx| {
    let image = std::env::var_os("WALLPAPER").map(PathBuf::from);
    let open = cx.signal(false);
    let details = cx.signal(false);
    cx.ipc_toggle("drawer", open);
    cx.ipc_toggle("details", details);
    cx.per_output(move |cx, output| {
      let status = cx.signal(ImageStatus::Empty);
      let background = Wallpaper::from_source(image.clone().map(IconSource::File))
        .filters(move || if open.get() { DIM } else { ImageFilters::new() })
        .status(status)
        .window(cx, output);
      let info = cx.output_info(output.name());
      let width = cx.memo(move || info.with(|o| o.as_ref().map_or(1, |o| o.width.clamp(1, 360))));
      let rows = Column::new()
        .gap(8)
        .children_keyed(
          move || {
            let mut items = vec![(1, "Wallpaper"), (3, "Details")];
            if details.get() {
              items.insert(1, (2, "Blur and color wash"));
              items[2].1 = "Hide details";
            }
            items
          },
          |item| item.0,
          |cx, item| {
            let leaving = cx.leaving();
            let alpha = cx.animate_from(
              0.0,
              move || if leaving.get() { 0.0 } else { 1.0 },
              Transition::new(160),
            );
            Text::new(move || item.get().1.to_owned())
              .style(move || Style::new().opacity(alpha.get()))
          },
        )
        .exit(Duration::from_millis(180))
        .displaced(Transition::new(180));
      let panel = PanelWindow::new(output)
        .anchors(Edge::Top)
        .exclusive_zone(-1)
        .width(move || width.get())
        .height(180)
        .visible(move || open.get())
        .style(
          Style::new()
            .background(Color::rgb(24, 24, 32))
            .color(Color::rgb(245, 245, 250)),
        )
        .child(
          Column::new()
            .padding(12, 12)
            .gap(10)
            .child(rows)
            .child(Text::new(move || format!("Image: {:?}", status.get())))
            .child(
              Button::new(Text::new("Toggle details"))
                .on_click(move |_| details.set(!details.get_untracked())),
            ),
        );
      vec![background, panel]
    });
  });
}
