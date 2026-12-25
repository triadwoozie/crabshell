//! Minimal App Launcher & Clipboard History: centered wide hairline
//! command palette (`> query` prompt + compact text-only rows with a 2px blue
//! left bar on the active selection, zero icon boxes or nested cards).

mod calc;
mod fuzzy;

use std::rc::Rc;

use crabshell::prelude::*;

use crate::components::{PanelShell, label, text_style};
use crate::services::session;
use crate::theme::{self, Theme};
use crate::ui::{LauncherMode, Panel, Ui};
use calc::{CalcResult, ColorInfo};
use fuzzy::ClipKind;

const WIDTH: u32 = 440;
const ROW: f32 = 40.0;
const MAX_ROWS: usize = 10;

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

pub fn launcher(cx: &Cx, output: &Output) {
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
        out.extend(apps.search(&q).into_iter().map(Item::App));
        out
      }
    }
  });
  let count = cx.memo(move || results.with(Vec::len));
  let picked = cx.signal(0_usize);

  let shown = cx.memo(move || ui.is_open(Panel::Launcher));
  cx.effect(move || {
    if shown.get() {
      text.set(String::new());
      picked.set(0);
    }
  });
  cx.effect(move || {
    query.get();
    mode.get();
    picked.set(0);
  });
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
        session::launch(cx, &entry);
      }
    }
    ui.close();
  });

  let step = move |d: isize| {
    let n = count.get_untracked() as isize;
    if n == 0 {
      return;
    }
    picked.update(|i| *i = ((*i as isize + d) % n + n) as usize % n as usize);
  };

  let keys: Rc<dyn Fn(&Cx, &KeyEvent) -> bool> = Rc::new(move |cx, event| {
    let ctrl = event.modifiers.ctrl;
    match event.key {
      Key::Down => step(1),
      Key::Character('j' | 'n') if ctrl => step(1),
      Key::Up => step(-1),
      Key::Character('k' | 'p') if ctrl => step(-1),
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
    center_y: true,
    grab_keyboard: true,
    on_key: Some(keys),
    ..PanelShell::new(Panel::Launcher, WIDTH)
  };

  shell.build(cx, output, move |_cx, shell| {
    let p = move || t.pal.get();
    let accept = activate.clone();

    let prompt = Row::new()
      .align(Align::Center)
      .gap(12)
      .style(Style::new().height(48.0).padding(0, 16))
      .child(label(">", move || {
        text_style(18.0, p().blue).font(theme::font(18.0).weight(theme::DEMI_BOLD))
      }))
      .child(
        TextInput::new(text)
          .focus(move || shell.shown.get())
          .placeholder("type to filter...")
          .selection_color(move || Some(p().blue.with_alpha(0.32)))
          .selected_text_color(move || Some(p().fg_bright))
          .on_accept(move |cx, _| accept(cx, picked.get_untracked()))
          .style(move || {
            Style::new()
              .grow(1.0)
              .font(theme::font(theme::FONT_SIZE))
              .color(p().fg_bright)
              .clip(true)
          }),
      );

    let list_h = move || {
      if count.get() > 0 {
        (count.get().min(MAX_ROWS) as f32 * ROW) as u32
      } else {
        64
      }
    };

    let activate = activate.clone();
    let list = ListView::new(
      move || results.get(),
      Item::key,
      move |cx, item| row(cx, item, query, results, picked, activate.clone()),
    )
    .row_height(ROW as u32)
    .height(list_h)
    .current(move || (count.get() > 0).then(|| picked.get()))
    .highlight(|| None)
    .visible(move || count.get() > 0);

    let empty = Row::new()
      .align(Align::Center)
      .justify(Justify::Center)
      .visible(move || count.get() == 0)
      .style(Style::new().height(64.0))
      .child(label(
        move || {
          let q = query.get();
          if !q.is_empty() {
            format!("-- no matches for \"{q}\" --")
          } else if mode.get() == LauncherMode::Clip {
            "-- clipboard empty --".into()
          } else {
            "-- no apps --".into()
          }
        },
        move || text_style(theme::FONT_SMALL, p().comment),
      ));

    Column::new()
      .style(Style::new().width(WIDTH as f32))
      .child(prompt)
      .child(Stack::new().child(list).child(empty))
  });
}

fn row(
  cx: &Cx,
  item: Memo<Item>,
  query: Memo<String>,
  results: Memo<Vec<Item>>,
  picked: Signal<usize>,
  activate: Rc<dyn Fn(&Cx, usize)>,
) -> Button {
  let t = Theme::get(cx);
  let p = move || t.pal.get();
  let key = item.get_untracked().key();
  let index = cx.memo(move || results.with(|r| r.iter().position(|i| i.key() == key).unwrap_or(0)));
  let selected = move || picked.get() == index.get();

  let clip_info = cx.memo(move || match item.get() {
    Item::Clip(entry) => Some(fuzzy::entry_info(&entry)),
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

  let tag = cx.memo(move || match item.get() {
    Item::Calc(_) => Some("CALC"),
    Item::Color(_) => Some("COL"),
    Item::App(_) => None,
    Item::Clip(_) => Some(match clip_info.get().map(|c| c.0) {
      Some(ClipKind::Image) => "IMG",
      Some(ClipKind::Link) => "URL",
      Some(ClipKind::Color) => "COL",
      Some(ClipKind::Path) => "PTH",
      _ => "TXT",
    }),
  });

  let tag_color = move || match item.get() {
    Item::Calc(_) => p().green,
    Item::Color(_) => p().cyan,
    Item::App(_) => p().blue,
    Item::Clip(_) => match clip_info.get().map(|c| c.0) {
      Some(ClipKind::Image) => p().violet,
      Some(ClipKind::Link) => p().cyan,
      Some(ClipKind::Color) => p().blue,
      Some(ClipKind::Path) => p().yellow,
      _ => p().comment,
    },
  };

  let title = cx.memo(move || match item.get() {
    Item::Calc(c) => c.title,
    Item::Color(c) => c.hex,
    Item::Clip(_) => clip_info.get().map(|c| c.1).unwrap_or_default(),
    Item::App(e) => e.name,
  });
  let desc = cx.memo(move || match item.get() {
    Item::Calc(c) => c.detail,
    Item::Color(c) => c.rgb,
    Item::Clip(_) => clip_info.get().map(|c| c.2).unwrap_or_default(),
    Item::App(_) => String::new(),
  });
  let matched = move || Span::default().bold().color(p().blue);

  let body = Row::new()
    .align(Align::Center)
    .style(move || {
      Style::new()
        .width(WIDTH as f32)
        .height(ROW)
        .background(if selected() {
          p().surface
        } else {
          Color::rgba(0, 0, 0, 0)
        })
    })
    .child(Row::new().style(move || {
      Style::new()
        .width(2.0)
        .height(ROW)
        .shrink(0.0)
        .background(if selected() {
          p().blue
        } else {
          Color::rgba(0, 0, 0, 0)
        })
    }))
    .child(
      Row::new()
        .align(Align::Center)
        .gap(12)
        .style(Style::new().grow(1.0).padding(0, 14))
        .child(
          Row::new()
            .visible(move || swatch_color.with(Option::is_some))
            .style(move || {
              Style::new()
                .width(12.0)
                .height(12.0)
                .shrink(0.0)
                .background(swatch_color.get().unwrap_or(p().blue))
                .border(1.0, p().line)
            }),
        )
        .child(
          label(
            move || tag.get().map(|s| format!("[{s}]")).unwrap_or_default(),
            move || text_style(theme::FONT_SMALL, tag_color()).shrink(0.0),
          )
          .visible(move || tag.with(Option::is_some)),
        )
        .child(
          Text::rich(move || match item.get() {
            Item::Calc(_) | Item::Color(_) => fuzzy::mark(&title.get(), None, p().blue),
            Item::App(_) => DesktopEntries::highlighted(&query.get(), &title.get(), matched()),
            Item::Clip(_) => fuzzy::highlight(&title.get(), &query.get(), p().blue),
          })
          .elide(Elide::End)
          .style(move || {
            text_style(
              theme::FONT_SIZE,
              if selected() { p().fg_bright } else { p().fg },
            )
            .grow(1.0)
            .shrink(1.0)
            .min_width(0.0)
          }),
        )
        .child(
          label(
            move || desc.get(),
            move || {
              text_style(theme::FONT_SMALL, p().comment)
                .max_width(140.0)
                .shrink(0.0)
            },
          )
          .visible(move || !desc.get().is_empty()),
        ),
    );

  Button::new(body)
    .cursor(CursorShape::Pointer)
    .on_click(move |cx| activate(cx, index.get_untracked()))
}
