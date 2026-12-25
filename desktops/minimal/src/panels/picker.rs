//! Minimal Wallpaper Picker: same centered wide hairline command palette
//! as the app launcher and clipboard picker, without an image preview pane.
//! Marks the active wallpaper with `*`.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use crabshell::prelude::*;

use crate::components::{PanelShell, label, text_style};
use crate::services::Services;
use crate::theme::{self, Theme};
use crate::ui::{Panel, Ui};

const WIDTH: u32 = 440;
const ROW: f32 = 40.0;
const MAX_ROWS: usize = 10;

fn display_name(path: &Path) -> String {
  path
    .file_stem()
    .and_then(|s| s.to_str())
    .or_else(|| path.file_name().and_then(|s| s.to_str()))
    .unwrap_or_default()
    .to_owned()
}

fn filter_walls(all: &[PathBuf], query: &str) -> Vec<PathBuf> {
  let q = query.trim().to_ascii_lowercase();
  if q.is_empty() {
    return all.to_vec();
  }
  all
    .iter()
    .filter(|p| display_name(p).to_ascii_lowercase().contains(&q))
    .cloned()
    .collect()
}

pub fn picker(cx: &Cx, output: &Output) {
  let (t, ui, walls) = (Theme::get(cx), Ui::get(cx), Services::get(cx).walls);
  let all = walls.list;
  let text = cx.signal(String::new());
  let query = cx.memo(move || text.with(|s| s.trim().to_owned()));
  let results = cx.memo(move || {
    let q = query.get();
    all.with(|items| filter_walls(items, &q))
  });
  let count = cx.memo(move || results.with(Vec::len));
  let picked = cx.signal(0_usize);
  let shown = cx.memo(move || ui.is_open(Panel::Picker));

  // Reset filter and focus the currently active wallpaper on open.
  cx.effect(move || {
    if shown.get() {
      text.set(String::new());
      let cur = walls.current.get_untracked();
      let idx = all.with_untracked(|items| items.iter().position(|p| **p == cur).unwrap_or(0));
      picked.set(idx);
    }
  });
  cx.effect(move || {
    if !query.get().is_empty() {
      picked.set(0);
    }
  });
  cx.effect(move || {
    let n = count.get();
    if n == 0 {
      picked.set(0);
    } else if picked.get_untracked() >= n {
      picked.set(n - 1);
    }
  });

  let apply_index = Rc::new(move |i: usize| {
    if let Some(path) = results.with_untracked(|r| r.get(i).cloned()) {
      walls.set(path);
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

  let keys: Rc<dyn Fn(&Cx, &KeyEvent) -> bool> = Rc::new(move |_, event| {
    let ctrl = event.modifiers.ctrl;
    match event.key {
      Key::Down => step(1),
      Key::Character('j' | 'n') if ctrl => step(1),
      Key::Up => step(-1),
      Key::Character('k' | 'p') if ctrl => step(-1),
      _ => return false,
    }
    true
  });

  let shell = PanelShell {
    center_y: true,
    grab_keyboard: true,
    on_key: Some(keys),
    ..PanelShell::new(Panel::Picker, WIDTH)
  };

  shell.build(cx, output, move |_cx, shell| {
    let p = move || t.pal.get();
    let accept = apply_index.clone();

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
          .placeholder("filter wallpapers...")
          .selection_color(move || Some(p().blue.with_alpha(0.32)))
          .selected_text_color(move || Some(p().fg_bright))
          .on_accept(move |_, _| accept(picked.get_untracked()))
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

    let apply = apply_index.clone();
    let list = ListView::new(
      move || results.get(),
      |p: &PathBuf| p.to_string_lossy().into_owned(),
      move |cx, path| {
        let p_key = path.get_untracked();
        let index = cx.memo({
          let p_key = p_key.clone();
          move || results.with(|r| r.iter().position(|x| x == &p_key).unwrap_or(0))
        });
        let selected = move || picked.get() == index.get();
        let active = {
          let p_key = p_key.clone();
          move || walls.current.with(|c| *c == p_key)
        };
        let ext = p_key
          .extension()
          .and_then(|e| e.to_str())
          .unwrap_or("img")
          .to_ascii_lowercase();
        let name = display_name(&p_key);
        let apply = apply.clone();

        Button::new(
          Row::new()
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
                .style(Style::new().grow(1.0).padding(0, 16))
                .child(label(
                  move || name.clone(),
                  move || {
                    text_style(
                      theme::FONT_SIZE,
                      if selected() { p().fg_bright } else { p().fg },
                    )
                    .grow(1.0)
                    .shrink(1.0)
                    .min_width(0.0)
                  },
                ))
                .child(
                  label("*", move || {
                    text_style(18.0, p().blue).font(theme::font(18.0).weight(theme::DEMI_BOLD))
                  })
                  .visible(active),
                )
                .child(label(
                  move || ext.clone(),
                  move || text_style(theme::FONT_SMALL, p().comment),
                )),
            ),
        )
        .cursor(CursorShape::Pointer)
        .on_click(move |_| apply(index.get_untracked()))
      },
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
      .child(label("-- no wallpapers found --", move || {
        text_style(theme::FONT_SMALL, p().comment)
      }));

    Column::new()
      .style(Style::new().width(WIDTH as f32))
      .child(prompt)
      .child(Stack::new().child(list).child(empty))
  });
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn filters_wallpapers_case_insensitively() {
    let items = vec![
      PathBuf::from("/walls/dots.png"),
      PathBuf::from("/walls/grid.png"),
      PathBuf::from("/walls/steps.png"),
    ];
    assert_eq!(filter_walls(&items, "").len(), 3);
    assert_eq!(filter_walls(&items, "GRID"), vec![items[1].clone()]);
    assert!(filter_walls(&items, "missing").is_empty());
  }
}
