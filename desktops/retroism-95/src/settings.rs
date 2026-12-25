//! Settings: a monitor preview, color schemes, the desktop choice, and an About page.

use crabshell::prelude::*;

use crate::frame;
use crate::theme::{self, BIG, Bevel, TEAL};
use crate::{Dialog, Prefs, Ui, Win, icons};

const W: f32 = 520.0;
/// Both pages share one height so the window keeps its size across tabs.
const PAGE_H: f32 = 196.0;

/// A labelled etched frame, the label sitting on the top edge.
fn group(ui: Ui, label: &'static str, child: impl Widget) -> Stack {
  Stack::new()
    .child(
      Column::new()
        .style(Style::new().padding_top(7))
        .child(theme::bevel_fill(
          move || ui.pal(),
          || Bevel::Etched,
          move || ui.pal().face,
          (10, 8),
          child,
        )),
    )
    .child(Text::new(label).style(move || {
      Style::new()
        .left(8.0)
        .top(0.0)
        .padding(0, 3)
        .background(ui.pal().face)
    }))
}

fn radio(
  ui: Ui,
  on: impl Fn() -> bool + Copy + 'static,
  label: &'static str,
  extra: Row,
  pick: impl Fn() + 'static,
) -> Button {
  Button::new(
    Row::new()
      .gap(6)
      .align(Align::Center)
      .style(Style::new().height(20.0).grow(1.0))
      .child(icons::icon_dyn(
        move || if on() { "radio-on" } else { "radio-off" },
        1,
      ))
      .child(Text::new(label))
      .child(Spacer::new())
      .child(extra),
  )
  .cursor(CursorShape::Default)
  .focus_style(
    Style::new()
      .border(1.0, ui.pal().dark)
      .border_dash(1.0, 1.0),
  )
  .on_click(move |_| pick())
}

fn swatch(color: Color, dark: Color) -> Row {
  Row::new().style(
    Style::new()
      .width(12.0)
      .height(12.0)
      .background(color)
      .border(1.0, dark),
  )
}

/// A little monitor showing the chosen desktop and a window in the chosen colors.
fn preview(ui: Ui, pending: Signal<Prefs>) -> Stack {
  let pal = move || pending.with(|p| theme::palette(&p.theme));
  let teal = move || pending.with(|p| p.desktop == "teal");
  let body = Canvas::new(move |pen| {
    let p = ui.pal();
    let fill = |pen: &mut Pen, x: f32, y: f32, w: f32, h: f32, c: Color| {
      pen.fill(&Path::rect(Rect::new(x, y, w, h)), c)
    };
    let raised = |pen: &mut Pen, x: f32, y: f32, w: f32, h: f32| {
      fill(pen, x, y, w, h, p.dark);
      fill(pen, x, y, w - 1.0, h - 1.0, p.hilite);
      fill(pen, x + 1.0, y + 1.0, w - 2.0, h - 2.0, p.shadow);
      fill(pen, x + 1.0, y + 1.0, w - 3.0, h - 3.0, p.light);
      fill(pen, x + 2.0, y + 2.0, w - 4.0, h - 4.0, p.face);
    };
    raised(pen, 0.0, 0.0, 200.0, 128.0);
    // The screen's sunken bezel.
    fill(pen, 16.0, 12.0, 168.0, 98.0, p.hilite);
    fill(pen, 16.0, 12.0, 167.0, 97.0, p.shadow);
    fill(pen, 17.0, 13.0, 166.0, 96.0, p.dark);
    fill(pen, 172.0, 116.0, 8.0, 3.0, Color::hex("#00a000"));
    raised(pen, 84.0, 128.0, 32.0, 8.0);
    raised(pen, 52.0, 136.0, 96.0, 12.0);
  })
  .style(Style::new().width(200.0).height(148.0));
  let screen = Canvas::new(move |pen| {
    let p = pal();
    let fill = |pen: &mut Pen, x: f32, y: f32, w: f32, h: f32, c: Color| {
      pen.fill(&Path::rect(Rect::new(x, y, w, h)), c)
    };
    if teal() {
      fill(pen, 0.0, 0.0, 160.0, 90.0, TEAL);
    }
    // A window.
    fill(pen, 22.0, 12.0, 74.0, 50.0, p.dark);
    fill(pen, 22.0, 12.0, 73.0, 49.0, p.hilite);
    fill(pen, 23.0, 13.0, 71.0, 47.0, p.face);
    pen.fill(
      &Path::rect(Rect::new(24.0, 14.0, 69.0, 6.0)),
      Gradient::linear(90.0, p.title_a, p.title_b),
    );
    fill(pen, 26.0, 23.0, 26.0, 26.0, p.shadow);
    fill(pen, 27.0, 24.0, 25.0, 25.0, p.field);
    for i in 0..4 {
      fill(
        pen,
        56.0,
        25.0 + i as f32 * 6.0,
        32.0 - i as f32 * 5.0,
        2.0,
        p.text,
      );
    }
    fill(pen, 56.0, 52.0, 16.0, 6.0, p.shadow);
    fill(pen, 72.0, 52.0, 16.0, 6.0, p.select);
    // The taskbar.
    fill(pen, 0.0, 83.0, 160.0, 7.0, p.face);
    fill(pen, 0.0, 83.0, 160.0, 1.0, p.hilite);
    fill(pen, 2.0, 85.0, 16.0, 4.0, p.dark);
    fill(pen, 2.0, 85.0, 15.0, 3.0, p.hilite);
    fill(pen, 3.0, 86.0, 14.0, 2.0, p.face);
    fill(pen, 132.0, 85.0, 26.0, 4.0, p.shadow);
  })
  .style(Style::new().left(19.0).top(15.0).width(160.0).height(90.0));
  Stack::new()
    .style(Style::new().width(200.0).height(148.0))
    .child(body)
    .child(
      Image::from_source(IconSource::Bytes(crate::WALLPAPER))
        .width(160)
        .height(90)
        .fit(Fit::Cover)
        .visible(move || !teal())
        .style(Style::new().left(19.0).top(15.0)),
    )
    .child(screen)
}

fn appearance(ui: Ui, pending: Signal<Prefs>) -> Row {
  let mut schemes = Column::new();
  for p in theme::THEMES {
    let name = p.name;
    let on = move || pending.with(|x| x.theme == name);
    let swatches = Row::new()
      .gap(3)
      .child(swatch(p.face, p.dark))
      .child(swatch(p.title_a, p.dark))
      .child(swatch(p.title_b, p.dark));
    schemes = schemes.child(radio(ui, on, name, swatches, move || {
      pending.update(|x| x.theme = name.into())
    }));
  }
  let mut desktops = Column::new();
  for (key, label) in [("picture", "Pixel lake picture"), ("teal", "Classic teal")] {
    let on = move || pending.with(|x| x.desktop == key);
    desktops = desktops.child(radio(ui, on, label, Row::new(), move || {
      pending.update(|x| x.desktop = key.into())
    }));
  }
  Row::new()
    .gap(14)
    .style(Style::new().grow(1.0))
    .child(
      Column::new()
        .justify(Justify::Center)
        .child(preview(ui, pending)),
    )
    .child(
      Column::new()
        .gap(6)
        .style(Style::new().grow(1.0))
        .child(group(ui, "Color scheme", schemes))
        .child(group(ui, "Desktop", desktops)),
    )
}

fn about(ui: Ui) -> Row {
  theme::bevel_fill(
    move || ui.pal(),
    || Bevel::Sunken,
    move || ui.pal().field,
    (12, 16),
    Column::new()
      .gap(4)
      .align(Align::Center)
      .justify(Justify::Center)
      .style(Style::new().grow(1.0))
      .child(
        Row::new()
          .gap(12)
          .align(Align::Center)
          .child(icons::icon("penguin", 2))
          .child(Text::new("Retroism 95").style(Style::new().font(BIG))),
      )
      .child(Row::new().style(Style::new().height(10.0)))
      .child(Text::new(
        "A late-1990s desktop for Hyprland, written with Crabshell.",
      ))
      .child(Text::new(
        "Pixel lake by Xeleph. Ark Pixel font by TakWolf, SIL OFL 1.1.",
      ))
      .child(
        Text::new("Inspired by Linux Retroism ~ diinki")
          .style(move || Style::new().color(ui.pal().muted)),
      ),
  )
}

/// A tab, raised on three sides. The open one is two pixels taller and reaches two pixels
/// down over the page's top edge, so it reads as part of the page.
pub fn tab(ui: Ui, current: Signal<usize>, index: usize, label: &'static str) -> Button {
  let on = move || current.get() == index;
  let pal = move || ui.pal();
  let vline = move |c: fn(&crate::theme::Palette) -> Color| {
    Row::new().style(move || Style::new().width(1.0).background(c(&pal())))
  };
  Button::new(
    Column::new()
      .child(Row::new().style(Style::new().padding(0, 2)).child(
        Row::new().style(move || Style::new().height(1.0).grow(1.0).background(pal().hilite)),
      ))
      .child(
        Row::new()
          .child(vline(|p| p.hilite))
          .child(
            Row::new()
              .style(move || {
                let (top, bottom) = if on() { (3, 5) } else { (2, 2) };
                Style::new()
                  .padding(0, 9)
                  .padding_top(top)
                  .padding_bottom(bottom)
                  .background(pal().face)
              })
              .child(Text::new(label)),
          )
          .child(vline(|p| p.shadow))
          .child(vline(|p| p.dark)),
      ),
  )
  .cursor(CursorShape::Default)
  .style(move || {
    if on() {
      Style::new().translate(0.0, 2.0)
    } else {
      Style::new()
    }
  })
  .on_click(move |_| current.set(index))
}

/// Text that is grayed out the period way: dark gray with a white shadow.
fn label(ui: Ui, text: &'static str, enabled: impl Fn() -> bool + Copy + 'static) -> Text {
  theme::shadowed(
    text,
    move || {
      if enabled() {
        Style::new()
      } else {
        Style::new().color(ui.pal().shadow)
      }
    },
    move || (!enabled()).then(|| ui.pal().hilite),
  )
}

pub fn window(cx: &Cx, ui: Ui) -> FloatingWindow {
  let pending = cx.signal(ui.prefs.get_untracked());
  let pal = move || ui.pal();
  let apply = move || {
    let p = pending.get_untracked();
    if ui.prefs.get_untracked() != p {
      ui.prefs.set(p);
    }
  };
  let changed = move || pending.with(|p| ui.prefs.with(|q| p != q));
  let action = |cx: &Cx, text: &'static str, default: bool, enabled: fn(bool) -> bool| {
    theme::push(
      cx,
      pal,
      || false,
      (0, 0),
      label(ui, text, move || enabled(changed())),
    )
    .style(move || {
      let s = Style::new().width(75.0).height(23.0);
      if default {
        s.border(1.0, pal().dark)
      } else {
        s
      }
    })
  };

  let page = theme::bevel(
    pal,
    || Bevel::Window,
    move || pal().face,
    (10, 10),
    Stack::new()
      .style(Style::new().grow(1.0).height(PAGE_H))
      .child(
        Row::new()
          .visible(move || ui.settings_tab.get() == 0)
          .child(appearance(ui, pending)),
      )
      .child(
        Row::new()
          .visible(move || ui.settings_tab.get() == 1)
          .child(about(ui)),
      ),
  );
  let body = Column::new()
    .padding(8, 8)
    .style(Style::new().width(W))
    .child(
      Row::new()
        .align(Align::End)
        .style(Style::new().padding_left(2).z(1))
        .child(tab(ui, ui.settings_tab, 0, "Appearance"))
        .child(tab(ui, ui.settings_tab, 1, "About")),
    )
    .child(page)
    .child(
      Row::new()
        .gap(6)
        .justify(Justify::End)
        .style(Style::new().padding_top(8))
        .child(action(cx, "OK", true, |_| true).on_click(move |_| {
          apply();
          ui.settings.set(Win::Closed);
        }))
        .child(
          action(cx, "Cancel", false, |_| true).on_click(move |_| ui.settings.set(Win::Closed)),
        )
        .child(
          action(cx, "Apply", false, |changed| changed)
            .enabled(changed)
            .on_click(move |_| apply()),
        ),
    );

  let buttons = Row::new()
    .child(
      frame::caption_button(cx, ui, "btn-help", "About").on_click(move |_| ui.settings_tab.set(1)),
    )
    .child(frame::caption_button(cx, ui, "btn-close", "Close").on_click(|cx| cx.close_window()));
  frame::floating(
    ui,
    Dialog::Settings,
    "Settings",
    frame::title_bar("gear", "Settings", ui, buttons),
    body,
  )
}
