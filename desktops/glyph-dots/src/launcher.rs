//! The launcher: a search pill with five modes, a row of recent apps, and
//! every app as a dotted icon in a round tile, with an A–Z rail. CLIP lists
//! the clipboard's history as rows instead.

use crate::dots;
use crate::theme::*;
use crate::{Mode, State};
use crabshell::prelude::*;

pub const W: f32 = 592.0;
pub const H: f32 = 534.0;
/// Centered across the screen by the panels window.
pub const FRAME: Style = Style::new()
  .top(170.0)
  .width(W)
  .height(H)
  .radius(29.0)
  .background(CARD)
  .border(1.0, RAISED);

const COLS: usize = 6;
const CELL_W: f32 = 90.0;
const CELL_H: f32 = 90.0;
const TILE: f32 = 58.0;
const GLYPH: u32 = 32;
const GRID_ROWS: f32 = 3.0;
const CLIP_ROW: f32 = 45.0;
/// The grid's height and the recent row's, which CLIP doesn't show.
const CLIP_LIST: f32 = CELL_H * GRID_ROWS + 112.0;

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
  App,
  Run,
  Window(u64),
  Calc(String),
  Clip(u64),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
  pub key: String,
  pub name: String,
  pub icon: IconSource,
  pub kind: Kind,
}

/// Evaluates `query` with Crabshell's calculator. In APPS mode (`force = false`)
/// normal app names like `firefox` or `2048` return `None`; in CALC mode
/// (`force = true`) bare constants and numbers like `pi` or `255` evaluate too.
pub fn calculate(query: &str, force: bool) -> Option<Calculation> {
  let q = query.trim();
  if q.is_empty() {
    return None;
  }
  Calculation::parse(q).or_else(|| {
    (force && !q.starts_with('='))
      .then(|| Calculation::parse(&format!("={q}")))
      .flatten()
  })
}

/// What the launcher lists: `recent` apps or an inline `calc` result above
/// `all`, which is everything that matches in the current mode.
#[derive(Clone, Copy)]
pub struct Lists {
  pub recent: Memo<Vec<Item>>,
  pub calc: Memo<Option<Calculation>>,
  pub all: Memo<Vec<Item>>,
  pub total: Memo<usize>,
  launched: Signal<Vec<String>>,
}

impl Lists {
  pub fn has_calc(self) -> bool {
    self.calc.with(Option::is_some)
  }
  pub fn lead(self) -> usize {
    self.recent.with(Vec::len) + self.has_calc() as usize
  }
  pub fn len(self) -> usize {
    self.lead() + self.all.with(Vec::len)
  }
  pub fn get(self, i: usize) -> Option<Item> {
    let r = self.recent.with(Vec::len);
    if i < r {
      return self.recent.with(|v| v.get(i).cloned());
    }
    if let Some(c) = self.calc.get() {
      if i == r {
        return Some(Item {
          key: "calc".into(),
          name: c.text.clone(),
          icon: named("accessories-calculator-symbolic"),
          kind: Kind::Calc(c.text),
        });
      }
      return self.all.with(|v| v.get(i - r - 1).cloned());
    }
    self.all.with(|v| v.get(i - r).cloned())
  }
}

/// An app's icon as Crabshell can draw it, or a generic one.
pub fn app_glyph(cx: &Cx, app: &str, size: u32) -> IconSource {
  cx.app_icon(app, size)
    .unwrap_or_else(|| named("application-x-executable-symbolic"))
}

/// A glyph as dots, centered in a `tile` disc. Symbolic glyphs take white
/// dots; the glyph can change kind, so both are built.
pub fn glyph_picture(
  glyph: impl Fn() -> IconSource + Copy + 'static,
  tile: f32,
  side: u32,
) -> Stack {
  let symbolic = move || matches!(glyph(), IconSource::Name(n) if n.ends_with("-symbolic"));
  let at = Style::new()
    .left((tile - side as f32) / 2.0)
    .top((tile - side as f32) / 2.0)
    .width(side as f32)
    .height(side as f32);
  let picture = |tint| dots::picture(move || Some(glyph()), side, false, tint).style(at);
  Stack::new()
    .child(picture(None).visible(move || !symbolic()))
    .child(picture(Some(INK)).visible(symbolic))
}

pub fn lists(cx: &Cx, s: State) -> Lists {
  let entries = cx.desktop_entries();
  let apps = entries.applications();
  let windows = cx.toplevels().list();
  // Asked for at startup: the history keeps copies from its first call.
  let clips = cx.clipboard().history();
  let launched = cx.saved_state("recent apps", Vec::<String>::new());
  let icons = cx.clone();
  let shown = cx.memo(move || {
    let mut v: Vec<DesktopEntry> =
      apps.with(|a| a.iter().filter(|e| !e.no_display).cloned().collect());
    v.dedup_by(|a, b| a.name == b.name);
    v.into_iter()
      .map(|e| Item {
        icon: app_glyph(&icons, &e.icon, GLYPH),
        key: e.id,
        name: e.name,
        kind: Kind::App,
      })
      .collect::<Vec<_>>()
  });
  let icons = cx.clone();
  let total = cx.memo(move || shown.with(Vec::len));
  let recent = cx.memo(move || {
    if s.mode.get() != Mode::Apps || !s.query.with(|q| q.trim().is_empty()) {
      return Vec::new();
    }
    // What was launched lately, filled up with familiar apps.
    const USUAL: [&str; 10] = [
      "firefox", "zen", "kitty", "code", "nautilus", "steam", "discord", "obsidian", "spotify",
      "t3",
    ];
    shown.with(|all| {
      let mut out: Vec<Item> = launched
        .get()
        .iter()
        .filter_map(|id| all.iter().find(|e| &e.key == id).cloned())
        .collect();
      for word in USUAL {
        if out.len() >= COLS {
          break;
        }
        if let Some(e) = all
          .iter()
          .find(|e| e.key.to_lowercase().contains(word) && !out.iter().any(|i| i.key == e.key))
        {
          out.push(e.clone());
        }
      }
      for e in all {
        if out.len() >= COLS {
          break;
        }
        if !out.iter().any(|i| i.key == e.key) {
          out.push(e.clone());
        }
      }
      out.truncate(COLS);
      out
    })
  });
  let calc = cx.memo(move || match s.mode.get() {
    Mode::Apps => s.query.with(|q| calculate(q, false)),
    Mode::Calc => s.query.with(|q| calculate(q, true)),
    _ => None,
  });
  let all = cx.memo(move || {
    let q = s.query.get();
    let q = q.trim();
    let hit = |text: &str| DesktopEntries::matched(q, text).is_some();
    match s.mode.get() {
      // Empty, the grid is alphabetical under the A–Z rail.
      Mode::Apps if q.is_empty() => shown.get(),
      Mode::Apps => shown.with(|all| {
        entries
          .search(q)
          .iter()
          .filter_map(|e| all.iter().find(|i| i.key == e.id).cloned())
          .collect()
      }),
      Mode::Run => vec![Item {
        key: "run".into(),
        name: if q.is_empty() {
          "Type a command".into()
        } else {
          q.to_owned()
        },
        icon: named("utilities-terminal-symbolic"),
        kind: Kind::Run,
      }],
      Mode::Windows => windows.with(|all| {
        all
          .iter()
          .filter(|t| hit(&t.title) || hit(&t.app_id))
          .map(|t| Item {
            key: t.id.to_string(),
            name: if t.title.is_empty() {
              t.app_id.clone()
            } else {
              t.title.clone()
            },
            icon: app_glyph(&icons, &t.app_id, GLYPH),
            kind: Kind::Window(t.id),
          })
          .collect()
      }),
      Mode::Calc => Vec::new(),
      Mode::Clip => {
        let q = q.to_lowercase();
        clips.with(|all| {
          all
            .iter()
            .filter_map(|e| {
              let (name, icon) = match &e.content {
                ClipboardContent::Text(t) => {
                  // One line, and no more than a row shows.
                  let head: String = t.chars().take(400).collect();
                  let line = head.split_whitespace().collect::<Vec<_>>().join(" ");
                  if !line.to_lowercase().contains(&q) {
                    return None;
                  }
                  (line, named("edit-paste-symbolic"))
                }
                ClipboardContent::Image(p) if q.is_empty() => {
                  ("Image".into(), IconSource::File(p.clone()))
                }
                _ => return None,
              };
              Some(Item {
                key: format!("clip:{}", e.id),
                name,
                icon,
                kind: Kind::Clip(e.id),
              })
            })
            .collect()
        })
      }
    }
  });
  Lists {
    recent,
    calc,
    all,
    total,
    launched,
  }
}

fn run(cx: &Cx, s: State, l: Lists, item: &Item) {
  let q = s.query.get_untracked().trim().to_owned();
  match &item.kind {
    Kind::App => {
      cx.desktop_entries().launch(&item.key);
      l.launched.update(|v| {
        v.retain(|k| k != &item.key);
        v.insert(0, item.key.clone());
        v.truncate(COLS);
      });
    }
    Kind::Run if !q.is_empty() => cx.exec_detached(["sh", "-c", q.as_str()]),
    Kind::Run => return,
    Kind::Window(id) => cx.toplevels().activate(*id),
    Kind::Calc(text) => cx.clipboard().set_text(text.clone()),
    Kind::Clip(id) => cx.clipboard().copy(*id),
  }
  s.close();
  s.query.set(String::new());
}

pub fn key(cx: &Cx, s: State, l: Lists, event: &KeyEvent) -> bool {
  let n = l.len();
  let at = s.picked.get_untracked();
  // CLIP is one column of rows.
  let row = if s.mode.get_untracked() == Mode::Clip {
    1
  } else {
    COLS as isize
  };
  let step = |d: isize| {
    if n > 0 {
      s.picked
        .set((at as isize + d).clamp(0, n as isize - 1) as usize);
    }
  };
  let has_calc = l.has_calc();
  match event.key {
    Key::Right => step(1),
    Key::Left => step(-1),
    Key::Down => {
      if has_calc && at == 0 && n > 1 {
        s.picked.set(1);
      } else {
        step(row);
      }
    }
    Key::Up => {
      if has_calc && at > 0 && at <= COLS {
        s.picked.set(0);
      } else {
        step(-row);
      }
    }
    Key::Tab => {
      let i = Mode::ALL
        .iter()
        .position(|m| *m == s.mode.get_untracked())
        .unwrap_or(0);
      s.mode.set(Mode::ALL[(i + 1) % Mode::ALL.len()]);
    }
    Key::Enter => {
      if let Some(item) = l.get(at) {
        run(cx, s, l, &item);
      }
    }
    _ => return false,
  }
  true
}

// ------------------------------------------------------------------- views

fn tile(
  s: State,
  l: Lists,
  item: Memo<Item>,
  index: impl Fn() -> usize + Copy + 'static,
) -> Button {
  let on = move || s.picked.get() == index();
  let face = Stack::new()
    .style(move || {
      Style::new()
        .width(TILE)
        .height(TILE)
        .radius(TILE / 2.0)
        .background(if on() { INK } else { RAISED })
        .transition(FADE)
    })
    .child(glyph_picture(move || item.with(|i| i.icon.clone()), TILE, GLYPH).visible(move || !on()))
    .child(
      Icon::new(move || item.with(|i| i.icon.clone()))
        .size(29)
        .tint(BLACK)
        .visible(on)
        .style(Style::new().left(14.5).top(14.5)),
    );
  let label = Text::new(move || item.with(|i| i.name.clone()))
    .elide(Elide::End)
    .style(move || {
      Style::new()
        .font(sans(11.0))
        .color(if on() { INK } else { MUTED })
        .text_align(TextAlign::Center)
        .width(CELL_W - 5.0)
        .padding_top(6)
    });
  Button::new(Column::new().align(Align::Center).child(face).child(label))
    .accessible_name(item.with_untracked(|i| i.name.clone()))
    .style(Style::new().width(CELL_W).height(CELL_H))
    .on_click(move |cx| {
      s.picked.set(index());
      run(cx, s, l, &item.get_untracked());
    })
}

/// A clipboard entry: text on one line, or an image as a dotted thumbnail.
fn clip_row(cx: &Cx, s: State, l: Lists, pair: Memo<(usize, Item)>) -> Button {
  let item = cx.memo(move || pair.get().1);
  let on = move || pair.with(|p| p.0) == s.picked.get();
  let image = move || item.with(|i| matches!(i.icon, IconSource::File(_)));
  let thumb = Stack::new()
    .style(
      Style::new()
        .width(58.0)
        .height(32.0)
        .radius(10.0)
        .clip(true)
        .shrink(0.0)
        .background(BLACK),
    )
    .child(
      Image::from_source(move || Some(item.with(|i| i.icon.clone())))
        .decode_size((116, 64))
        .fit(Fit::Cover)
        .saturation(0.0)
        .contrast(1.5)
        .halftone(2.0)
        .width(58)
        .height(32),
    )
    .visible(image);
  let disc = Stack::new()
    .style(move || {
      Style::new()
        .width(32.0)
        .height(32.0)
        .radius(16.0)
        .shrink(0.0)
        .background(if on() { BLACK } else { RAISED })
    })
    .child(icon("edit-paste-symbolic", 13, INK).style(Style::new().left(9.5).top(9.5)))
    .visible(move || !image());
  Button::new(
    Row::new()
      .align(Align::Center)
      .gap(11)
      .style(Style::new().width(CELL_W * COLS as f32 - 20.0))
      .child(thumb)
      .child(disc)
      .child(
        Text::new(move || item.with(|i| i.name.clone()))
          .elide(Elide::End)
          .style(move || {
            Style::new()
              .grow(1.0)
              .basis(0.0)
              .min_width(0.0)
              .font(sans(12.0))
              .color(if on() { BLACK } else { INK })
          }),
      ),
  )
  .style(move || {
    Style::new()
      .width(CELL_W * COLS as f32)
      .height(CLIP_ROW - 5.0)
      .radius((CLIP_ROW - 5.0) / 2.0)
      .padding(0, 5)
      .background(if on() { INK } else { RAISED.with_alpha(0.0) })
      .transition(FADE)
  })
  .hover_style(Style::new().background(LINE))
  .on_click(move |cx| {
    s.picked.set(pair.with_untracked(|p| p.0));
    run(cx, s, l, &item.get_untracked());
  })
}

/// Inline calculator row shown in CALC mode and in APPS mode when the query
/// evaluates to a finite number; click or Enter copies `calc.text`.
fn calc_row(s: State, l: Lists) -> Button {
  let valid = move || l.calc.with(Option::is_some);
  let on = move || valid() && s.picked.get() == 0;
  let disc = Stack::new()
    .style(move || {
      Style::new()
        .width(32.0)
        .height(32.0)
        .radius(16.0)
        .shrink(0.0)
        .background(if on() { BLACK } else { CARD })
    })
    .child(icon("accessories-calculator-symbolic", 13, INK).style(Style::new().left(9.5).top(9.5)));
  let expr = Text::new(move || {
    l.calc.with(|c| match c {
      Some(c) => format!("{} =", c.expression),
      None if s.query.with(|q| q.trim().is_empty()) => {
        "Type an expression, e.g. 2*(3+4) or 0xff+1".into()
      }
      None => "= ?".into(),
    })
  })
  .elide(Elide::End)
  .style(move || {
    Style::new()
      .grow(1.0)
      .basis(0.0)
      .min_width(0.0)
      .font(sans(11.5))
      .color(if on() { FAINT } else { MUTED })
  });
  let hex = Text::new(move || {
    l.calc.with(|c| {
      c.as_ref()
        .and_then(|c| c.hex.as_ref())
        .map(|h| format!("· {h}"))
        .unwrap_or_default()
    })
  })
  .visible(move || l.calc.with(|c| c.as_ref().is_some_and(|c| c.hex.is_some())))
  .style(move || {
    Style::new()
      .shrink(0.0)
      .font(caps(8.5, 1.1))
      .color(if on() { FAINT } else { MUTED })
  });
  let value = Text::new(move || {
    l.calc
      .with(|c| c.as_ref().map(|c| c.text.clone()).unwrap_or_default())
  })
  .visible(valid)
  .style(move || {
    Style::new()
      .shrink(0.0)
      .font(doto(19.0))
      .color(if on() { BLACK } else { INK })
  });
  let hint = Text::new("COPY").visible(valid).style(move || {
    Style::new()
      .shrink(0.0)
      .font(caps(8.0, 1.3))
      .color(if on() { FAINT } else { MUTED })
  });
  Button::new(
    Row::new()
      .align(Align::Center)
      .gap(10)
      .style(Style::new().width(W - 44.0 - 16.0))
      .child(disc)
      .child(expr)
      .child(value)
      .child(hex)
      .child(hint),
  )
  .accessible_name("Calculator result")
  .style(move || {
    Style::new()
      .width(W - 44.0)
      .height(45.0)
      .radius(22.5)
      .padding(0, 8)
      .background(if on() { INK } else { RAISED })
      .transition(FADE)
  })
  .hover_style(Style::new().background(LINE))
  .on_click(move |cx| {
    if let Some(item) = l.get(0).filter(|i| matches!(i.kind, Kind::Calc(_))) {
      s.picked.set(0);
      run(cx, s, l, &item);
    }
  })
}

fn chip(s: State, mode: Mode) -> Button {
  let on = move || s.mode.get() == mode;
  Button::new(Text::new(mode.name()).style(move || {
    Style::new()
      .font(caps(8.0, 1.3))
      .color(if on() { BLACK } else { MUTED })
  }))
  .style(move || {
    Style::new()
      .padding(0, 10)
      .height(24.0)
      .radius(12.0)
      .background(if on() { INK } else { RAISED.with_alpha(0.0) })
      .transition(FADE)
  })
  .hover_style(Style::new().background(LINE))
  .on_click(move |_| s.mode.set(mode))
}

fn letter_of(name: &str) -> char {
  name.chars().next().map_or('#', |c| c.to_ascii_uppercase())
}

pub fn panel(cx: &Cx, s: State, l: Lists) -> Stack {
  // A new search or mode starts at the first result.
  cx.effect(move || {
    s.query.with(|_| ());
    s.mode.get();
    s.picked.set(0);
  });
  cx.effect(move || {
    if s.panel.get() != crate::Panel::Launcher {
      untrack(|| {
        s.query.set(String::new());
        s.mode.set(Mode::Apps);
      });
    }
  });
  let offset = cx.signal(0.0_f32);
  let recent_n = cx.memo(move || l.recent.with(Vec::len));
  let lead = cx.memo(move || l.lead());
  let clip = move || s.mode.get() == Mode::Clip;
  let calc_mode = move || s.mode.get() == Mode::Calc;
  let range = cx.memo(move || {
    let first = (offset.get() / CELL_H).floor().max(0.0) as usize * COLS;
    l.all.with(|all| {
      let a = all.get(first).map(|i| letter_of(&i.name))?;
      let last = (first + COLS * GRID_ROWS as usize)
        .min(all.len())
        .saturating_sub(1);
      let b = all.get(last).map(|i| letter_of(&i.name))?;
      Some((a, b))
    })
  });

  let search = Row::new()
    .align(Align::Center)
    .gap(10)
    .style(
      Style::new()
        .height(42.0)
        .radius(21.0)
        .background(RAISED)
        .padding(0, 9)
        .padding_left(16),
    )
    .child(icon("system-search-symbolic", 13, MUTED))
    .child(
      TextInput::new(s.query)
        .placeholder(move || {
          if clip() {
            "Search the clipboard"
          } else {
            "Search apps, files, commands"
          }
          .to_owned()
        })
        .focus(move || s.panel.get() == crate::Panel::Launcher)
        .selection_color(RED.with_alpha(0.4))
        .style(Style::new().font(sans(13.5)).color(INK).grow(1.0)),
    )
    .child(
      Mode::ALL
        .into_iter()
        .fold(Row::new().gap(3), |r, m| r.child(chip(s, m))),
    );

  let recent = Column::new()
    .gap(10)
    .visible(move || recent_n.get() > 0)
    .child(Text::new("RECENT").style(LABEL.font(caps(8.5, 1.7))))
    .child(Row::new().children_keyed(
      move || l.recent.get().into_iter().enumerate().collect::<Vec<_>>(),
      |(i, item): &(usize, Item)| (*i, item.key.clone()),
      move |cx, pair| {
        let item = cx.memo(move || pair.get().1);
        tile(s, l, item, move || pair.with_untracked(|p| p.0))
      },
    ));

  let calc_bar = Row::new()
    .visible(move || calc_mode() || l.has_calc())
    .style(Style::new().padding_top(13))
    .child(calc_row(s, l));

  let heading = Row::new()
    .align(Align::End)
    .gap(14)
    .child(
      Text::new(move || match range.get() {
        _ if clip() => l.all.with(Vec::len).to_string(),
        _ if calc_mode() || (l.has_calc() && l.all.with(Vec::is_empty)) => "=".into(),
        Some((a, b)) if a != b => format!("{a}–{b}"),
        Some((a, _)) => a.to_string(),
        None => "–".into(),
      })
      .style(Style::new().font(doto(21.0)).color(INK)),
    )
    .child(
      Text::new(move || {
        let q = s.query.get();
        match s.mode.get() {
          Mode::Apps if q.trim().is_empty() => format!("ALL APPS · {}", l.total.get()),
          Mode::Apps if l.has_calc() && l.all.with(Vec::is_empty) => "CALC · ENTER COPIES".into(),
          Mode::Apps => format!("RESULTS · {}", l.all.with(Vec::len)),
          Mode::Windows => format!("WINDOWS · {}", l.all.with(Vec::len)),
          Mode::Run => "RUN · ENTER STARTS IT".into(),
          Mode::Calc => "CALC · ENTER COPIES".into(),
          Mode::Clip => "CLIPBOARD · ENTER COPIES".into(),
        }
      })
      .style(LABEL.font(caps(8.5, 1.7)).padding_bottom(3)),
    );

  let grid = GridView::new(
    move || l.all.get().into_iter().enumerate().collect::<Vec<_>>(),
    |(_, item): &(usize, Item)| item.key.clone(),
    move |cx, pair| {
      let item = cx.memo(move || pair.get().1);
      tile(s, l, item, move || {
        lead.get_untracked() + pair.with_untracked(|p| p.0)
      })
    },
  )
  .cell_size(CELL_W as u32, CELL_H as u32)
  .height((CELL_H * GRID_ROWS) as u32)
  .offset(offset)
  // Keeps the picked tile in view.
  .current(move || s.picked.get().checked_sub(lead.get()))
  .visible(move || !clip() && !calc_mode())
  .style(Style::new().width(CELL_W * COLS as f32));

  let clips = ListView::new(
    move || l.all.get().into_iter().enumerate().collect::<Vec<_>>(),
    |(_, item): &(usize, Item)| item.key.clone(),
    move |cx, pair| clip_row(cx, s, l, pair),
  )
  .row_height(CLIP_ROW as u32)
  .height(CLIP_LIST as u32)
  .current(move || Some(s.picked.get()))
  .visible(clip)
  .style(Style::new().width(CELL_W * COLS as f32));

  // A–Z down the right edge; a letter scrolls to its first app.
  let rail = ('A'..='Z').fold(Column::new().gap(0).align(Align::Center), |col, c| {
    let first = move || {
      l.all
        .with(|all| all.iter().position(|i| letter_of(&i.name) >= c))
    };
    col.child(
      Button::new(Text::new(c.to_string()).style(move || {
        let lit = range.get().is_some_and(|(a, b)| a <= c && c <= b);
        Style::new()
          .font(caps(7.0, 0.0))
          .color(if lit { INK } else { FAINT })
      }))
      .style(Style::new().width(13.0).height(13.0))
      .on_click(move |_| {
        if let Some(i) = first() {
          offset.set((i / COLS) as f32 * CELL_H);
        }
      }),
    )
  });

  Stack::new()
    .child(
      Column::new()
        .gap(0)
        .style(Style::new().left(22.0).top(21.0).width(W - 44.0))
        .child(search)
        .child(calc_bar)
        .child(recent.style(Style::new().padding_top(19)))
        .child(heading.style(Style::new().padding_top(14).padding_bottom(8)))
        .child(grid)
        .child(clips),
    )
    .child(
      rail
        .visible(move || !clip() && !calc_mode())
        .style(Style::new().right(6.0).top(99.0)),
    )
}

#[cfg(test)]
mod tests {
  use super::calculate;

  #[test]
  fn inline_and_calc_mode_evaluation() {
    // Apps mode ignores plain app names and bare numbers.
    assert_eq!(calculate("firefox", false), None);
    assert_eq!(calculate("2048", false), None);
    assert_eq!(
      calculate("2 + 3 * 4", false).map(|c| c.text),
      Some("14".into())
    );
    assert_eq!(
      calculate("=0xff + 1", false).map(|c| (c.text, c.hex)),
      Some(("256".into(), Some("0x100".into())))
    );
    // Calc mode evaluates bare constants and numbers too.
    assert_eq!(calculate("42", true).map(|c| c.text), Some("42".into()));
    assert!(calculate("pi", true).is_some());
    assert_eq!(calculate("1 / 0", true), None);
  }
}
