//! App launcher, inline calculator, color preview, and native clipboard picker
//! (Super+Space / Super+V; replaces rofi drun and cliphist). `ui.open == Launcher`
//! opens it and `ui.launcher_mode` picks apps or clipboard. Fuzzy search over
//! desktop entries or `cx.clipboard().history()` with real image thumbnails,
//! color swatches, and an inline math evaluator; one highlight slides between rows.

mod calc;
mod fuzzy;

use std::rc::Rc;
use std::time::Duration;

use crabshell::prelude::*;

use crate::components::{PanelShell, Panels, app_icon, glyph, label, rise, text_style};
use crate::theme::{self, Theme};
use crate::ui::{LauncherMode, Panel, Ui};
use calc::{CalcResult, ColorInfo};
use fuzzy::ClipKind;

const WIDTH: u32 = 460;
const ROW: f32 = 48.0;
const MAX_ROWS: usize = 8;

#[derive(Clone, PartialEq)]
#[allow(clippy::large_enum_variant, reason = "a few hundred rows at most")]
enum Item {
  Calc(CalcResult),
  Color(ColorInfo),
  App(DesktopEntry),
  Clip(ClipboardEntry),
}

impl Item {
  fn key(&self) -> String {
    match self {
      Item::Calc(_) => "calc".into(),
      Item::Color(c) => format!("color {}", c.hex),
      Item::App(e) => format!("app {}", e.id),
      Item::Clip(e) => format!("clip {}", e.id),
    }
  }
}

pub fn launcher(cx: &Cx, output: &Output, panels: Panels) {
  let (t, ui) = (Theme::get(cx), Ui::get(cx));
  let mode = cx.memo(move || ui.launcher_mode.get());
  let text = cx.signal(String::new());
  let query = cx.memo(move || text.with(|t| t.trim().to_owned()));

  let clipboard = cx.clipboard();
  let clip_history = clipboard.history();
  let apps = cx.desktop_entries();
  let results = cx.memo(move || {
    let q = query.get();
    match mode.get() {
      LauncherMode::Clip => clip_history
        .with(|all| fuzzy::rank_entries(all, &q))
        .into_iter()
        .map(Item::Clip)
        .collect(),
      LauncherMode::Apps => {
        let mut out = Vec::new();
        if let Some(res) = calc::eval_query(&q) {
          out.push(Item::Calc(res));
        }
        if let Some(color) = calc::parse_color(&q) {
          out.push(Item::Color(color));
        }
        // best first, or most launched first for an empty query
        out.extend(apps.search(&q).into_iter().map(Item::App));
        out
      }
    }
  });
  let count = cx.memo(move || results.with(Vec::len));
  let picked = cx.signal(0_usize);
  // the selection slides on navigation and jumps on resets
  let slide = cx.signal(true);
  // entrance stagger: bumping the epoch replays it on existing rows, rows
  // created while `staggering` play it too
  let epoch = cx.signal(0_u32);
  let staggering = cx.after(Duration::from_millis(500), || {}).stopped();
  let stagger_in = move || {
    epoch.update(|e| *e += 1);
    staggering.restart();
  };
  let reset = move || {
    slide.set(false);
    picked.set(0);
  };

  let shown = cx.memo(move || ui.is_open(Panel::Launcher));
  cx.effect(move || {
    if shown.get() {
      text.set(String::new());
      stagger_in();
      reset();
    }
  });
  cx.on_change(move || Some(mode.get()), move |_, _| {
    if shown.get_untracked() {
      stagger_in();
      reset();
    }
  });
  cx.effect(move || {
    query.get();
    reset();
  });
  // Keep `picked` inside bounds when clipboard entries are removed.
  cx.effect(move || {
    let n = count.get();
    if n == 0 {
      picked.set(0);
    } else if picked.get_untracked() >= n {
      picked.set(n - 1);
    }
  });

  let activate = Rc::new(move |cx: &Cx, i: usize| {
    let Some(item) = results.with_untracked(|r| r.get(i).cloned()) else {
      return;
    };
    match item {
      Item::Calc(res) => cx.clipboard().set_text(res.copy),
      Item::Color(c) => cx.clipboard().set_text(c.hex),
      Item::Clip(entry) => cx.clipboard().copy(entry.id),
      Item::App(entry) => {
        if entry.terminal {
          let mut command = std::process::Command::new("kitty");
          command.arg("-e").args(&entry.command);
          if let Some(dir) = &entry.working_dir {
            command.current_dir(dir);
          }
          cx.exec_detached(command);
        } else {
          cx.desktop_entries().launch(&entry.id);
        }
      }
    }
    ui.close();
  });
  let step = move |d: isize| {
    let n = count.get_untracked() as isize;
    if n == 0 {
      return;
    }
    slide.set(true);
    picked.update(|i| *i = ((*i as isize + d) % n + n) as usize % n as usize);
  };
  let keys: Rc<dyn Fn(&Cx, &KeyEvent) -> bool> = Rc::new(move |cx, event| {
    let ctrl = event.modifiers.ctrl;
    match event.key {
      Key::Down => step(1),
      Key::Character('j') if ctrl => step(1),
      Key::Up => step(-1),
      Key::Character('k') if ctrl => step(-1),
      // Delete with the caret at the end, or Ctrl+D, removes the highlighted clipboard history entry.
      Key::Delete | Key::Character('d' | 'D')
        if (ctrl || event.key == Key::Delete) && mode.get_untracked() == LauncherMode::Clip =>
      {
        let i = picked.get_untracked();
        if let Some(Item::Clip(entry)) = results.with_untracked(|r| r.get(i).cloned()) {
          cx.clipboard().remove(entry.id);
        }
      }
      _ => return false,
    }
    true
  });

  let shell = PanelShell {
    pad: 12,
    center_y: true,
    grab_keyboard: true,
    on_key: Some(keys),
    ..PanelShell::new(Panel::Launcher, WIDTH)
  };
  shell.build(cx, output, panels, move |cx, shell| {
    let p = move || t.pal.get();
    let accept = activate.clone();
    let field = Stack::new().style(Style::new().grow(1.0)).child(
      TextInput::new(text)
        .focus(move || shell.shown.get())
        .selection_color(move || Some(p().blue.with_alpha(0.32)))
        .selected_text_color(move || Some(p().fg_bright))
        .on_accept(move |cx, _| accept(cx, picked.get_untracked()))
        .style(move || {
          Style::new()
            .font(theme::font(15.0))
            .color(p().fg_bright)
            .clip(true)
            .transition(t.canim())
        }),
    );
    let search = Row::new()
      .align(Align::Center)
      .gap(12)
      .style(move || {
        Style::new()
          .height(46.0)
          .padding_left(14)
          .padding_right(14)
          .radius(theme::CARD_RADIUS)
          .background(p().card)
          .transition(t.canim())
      })
      .child(glyph(cx, 0xF0349, 18.0, move || p().comment)) // md-magnify
      .child(field);

    let empty_h = cx.measure_text("x", theme::font(theme::FONT_SIZE)).height + 44.0;
    let area_h = cx.animate(
      move || {
        10.0
          + if count.get() > 0 {
            count.get().min(MAX_ROWS) as f32 * ROW
          } else {
            empty_h
          }
      },
      // the list height springs only once the panel has unfolded
      move || {
        if shell.moving.get_untracked() {
          Transition::new(0)
        } else {
          t.snap()
        }
      },
    );
    let activate = activate.clone();
    let list = ListView::new(
      move || results.get(),
      Item::key,
      move |cx, item| {
        row(
          cx,
          item,
          query,
          results,
          picked,
          slide,
          epoch,
          staggering,
          activate.clone(),
        )
      },
    )
    .row_height(ROW as u32)
    .height(move || (count.get().min(MAX_ROWS) as f32 * ROW) as u32)
    .current(move || (count.get() > 0).then(|| picked.get()))
    .highlight(move || {
      let tr = if slide.get() { t.snap() } else { Transition::new(0) };
      Some(Style::new().radius(10.0).background(p().accent_soft).transition(tr))
    })
    .visible(move || count.get() > 0);
    let empty = label(
      move || {
        let q = query.get();
        if !q.is_empty() {
          format!("Nothing matches “{q}”.")
        } else if mode.get() == LauncherMode::Clip {
          "Clipboard history is empty.".into()
        } else {
          "No applications found.".into()
        }
      },
      move || {
        text_style(t, theme::FONT_SIZE, p().comment)
          .text_align(TextAlign::Center)
          .height(empty_h)
      },
    )
    .visible(move || count.get() == 0);
    Column::new().child(search).child(
      Column::new()
        .style(move || Style::new().height(area_h.get()).padding_top(10).clip(true))
        .child(list)
        .child(empty),
    )
  });
}

/// One launcher result: a calculation, a color preview, an app, or a native
/// clipboard entry (with real image thumbnails and color swatches).
#[allow(clippy::too_many_arguments)]
fn row(
  cx: &Cx,
  item: Memo<Item>,
  query: Memo<String>,
  results: Memo<Vec<Item>>,
  picked: Signal<usize>,
  slide: Signal<bool>,
  epoch: Signal<u32>,
  staggering: Timer,
  activate: Rc<dyn Fn(&Cx, usize)>,
) -> Button {
  let t = Theme::get(cx);
  let p = move || t.pal.get();
  let key = item.get_untracked().key();
  let index = cx.memo(move || results.with(|r| r.iter().position(|i| i.key() == key).unwrap_or(0)));
  let selected = move || picked.get() == index.get();
  // 0 -> 1 entrance: fades the row in and lifts it 10 px
  let enter = rise(
    cx,
    move || epoch.get(),
    staggering.running(),
    move || t.ms(60 + index.get_untracked().min(9) as u32 * 28),
    move || t.panel(),
  );

  let clip_info = cx.memo(move || match item.get() {
    Item::Clip(entry) => Some(fuzzy::entry_info(&entry)),
    _ => None,
  });
  let clip_image = cx.memo(move || match item.get() {
    Item::Clip(ClipboardEntry {
      content: ClipboardContent::Image(path),
      ..
    }) => Some(path),
    _ => None,
  });
  let swatch_color = cx.memo(move || match item.get() {
    Item::Color(c) => Some(c.color),
    Item::Clip(ClipboardEntry {
      content: ClipboardContent::Text(s),
      ..
    }) => calc::parse_color(&s).map(|c| c.color),
    _ => None,
  });
  let title = cx.memo(move || match item.get() {
    Item::Calc(c) => c.title,
    Item::Color(c) => c.hex,
    Item::Clip(_) => clip_info.get().map(|c| c.1).unwrap_or_default(),
    Item::App(e) => e.name,
  });
  let desc = cx.memo(move || match item.get() {
    Item::Calc(c) => c.detail,
    Item::Color(c) => format!("color · {}", c.rgb),
    Item::Clip(_) => clip_info.get().map(|c| c.2).unwrap_or_default(),
    Item::App(e) => {
      if e.generic_name.is_empty() {
        e.comment
      } else {
        e.generic_name
      }
    }
  });
  let is_app = move || matches!(item.get(), Item::App(_));
  let is_calc = move || matches!(item.get(), Item::Calc(_));
  let title_hit = move || !query.get().is_empty() && DesktopEntries::matched(&query.get(), &title.get()).is_some();
  let matched = move || Span::default().bold().color(p().blue);
  let tint = move || match item.get() {
    Item::Calc(_) => p().green,
    Item::Color(c) => c.color,
    Item::App(_) => p().blue,
    Item::Clip(_) => match clip_info.get().map(|c| c.0) {
      Some(ClipKind::Image) => p().violet,
      Some(ClipKind::Link) => p().cyan,
      Some(ClipKind::Color) => p().blue,
      Some(ClipKind::Path) => p().yellow,
      _ => p().slate,
    },
  };
  let icon = cx.memo({
    let cx = cx.clone();
    move || match item.get() {
      Item::App(e) => cx.app_icon(&e.id, 34),
      _ => None,
    }
  });
  let img_status = cx.signal(ImageStatus::Empty);
  let has_thumb = move || clip_image.with(Option::is_some);
  let thumb_ready = move || has_thumb() && img_status.get() == ImageStatus::Ready;
  let show_swatch = move || !has_thumb() && swatch_color.with(Option::is_some);
  let show_icon = move || !has_thumb() && !show_swatch() && icon.with(Option::is_some);
  let show_glyph = move || !thumb_ready() && !show_swatch() && !show_icon();

  let held = cx.signal(false);
  let press = cx.animate(move || if held.get() { 0.92 } else { 1.0 }, move || t.bouncy());
  let icon_box = Stack::new()
    .style(move || {
      Style::new()
        .width(34.0)
        .height(34.0)
        .radius(10.0)
        .clip(true)
        .shrink(0.0)
        .scale(press.get())
    })
    // Real color swatch preview
    .child(Row::new().visible(show_swatch).style(move || {
      Style::new()
        .width(34.0)
        .height(34.0)
        .radius(10.0)
        .background(swatch_color.get().unwrap_or(p().blue))
        .border(1.5, p().highlight)
    }))
    // App icon
    .child(
      app_icon(icon, 34, tint).visible(show_icon),
    )
    // Fallback glyph tile (calc, generic app, text/link/path clip, or image while decoding)
    .child(
      Row::new()
        .align(Align::Center)
        .justify(Justify::Center)
        .visible(show_glyph)
        .style(move || {
          let bg = if is_app() {
            p().accent_soft
          } else {
            tint().with_alpha(0.2)
          };
          Style::new().radius(10.0).background(bg).transition(t.canim())
        })
        .child(glyph(
          cx,
          move || {
            if is_calc() {
              0xF00EC // md-calculator
            } else if is_app() {
              0xF08C6 // md-application
            } else {
              match clip_info.get().map(|c| c.0) {
                Some(ClipKind::Image) => 0xF02E9, // md-image
                Some(ClipKind::Link) => 0xF0339,  // md-link_variant
                Some(ClipKind::Path) => 0xF024B,  // md-folder
                _ => 0xF0A38,                     // md-clipboard_text_outline
              }
            }
          },
          21.0,
          tint,
        )),
    )
    // Real clipboard image preview, loading at 34x34 while the placeholder glyph shows.
    .child(
      Image::new(move || clip_image.get().unwrap_or_default())
        .width(34)
        .height(34)
        .fit(Fit::Cover)
        .status(img_status)
        .visible(has_thumb)
        .preload(move || !thumb_ready()),
    );

  let text = Column::new()
    .gap(1)
    .style(Style::new().grow(1.0).shrink(1.0).min_width(0.0))
    .child(
      Text::rich(move || match item.get() {
        Item::Calc(_) | Item::Color(_) => vec![Span::new(title.get())],
        Item::App(_) | Item::Clip(_) => DesktopEntries::highlighted(&query.get(), &title.get(), matched()),
      })
      .elide(Elide::End)
      .style(move || {
        text_style(t, theme::FONT_SIZE, p().fg_bright).font(theme::font(theme::FONT_SIZE).weight(theme::DEMI_BOLD))
      }),
    )
    .child(
      Text::rich(move || {
        if is_app() && !query.get().is_empty() && !title_hit() {
          DesktopEntries::highlighted(&query.get(), &desc.get(), matched())
        } else {
          vec![Span::new(desc.get())]
        }
      })
      .elide(Elide::End)
      .visible(move || !desc.get().is_empty())
      .style(move || text_style(t, theme::FONT_SMALL, p().muted)),
    );
  let enter_fade = cx.animate(
    move || if selected() { 1.0 } else { 0.0 },
    move || Transition::new(t.ms(150)).easing(Easing::Linear),
  );
  let hint = label(
    move || {
      if is_app() { "↵ open".into() } else { "↵ copy".into() }
    },
    move || {
      text_style(t, theme::FONT_SMALL, p().blue)
        .opacity(enter_fade.get())
        .shrink(0.0)
    },
  );
  Button::new(
    Row::new()
      .gap(14)
      .align(Align::Center)
      .style(move || {
        let e = enter();
        Style::new()
          .width(WIDTH as f32 - 24.0)
          .height(ROW)
          .padding(0, 14)
          .opacity((e * 1.4).min(1.0))
          .translate(0.0, (1.0 - e) * 10.0)
      })
      .child(icon_box)
      .child(text)
      .child(hint),
  )
  .pressed(held)
  // only real pointer motion picks, so a list moving under a still pointer doesn't
  .on_hover(move |_| {
    slide.set(true);
    picked.set(index.get_untracked());
  })
  .on_click(move |cx| activate(cx, index.get_untracked()))
}
