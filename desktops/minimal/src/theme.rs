//! The dark and light palettes, text sizes and metrics.

use crabshell::prelude::*;

use crate::services::session::run_hook;
use crate::settings;

/// Every color the shell uses, flat and fully opaque.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Palette {
  pub dark: bool,
  pub base: Color,
  pub mantle: Color,
  pub surface: Color,
  pub overlay: Color,
  pub line: Color,
  pub comment: Color,
  pub muted: Color,
  pub fg: Color,
  pub fg_bright: Color,
  pub red: Color,
  pub yellow: Color,
  pub green: Color,
  pub cyan: Color,
  pub blue: Color,
  pub violet: Color,
  pub card: Color,
  pub card2: Color,
  pub accent_soft: Color,
  pub on_accent: Color,
}

impl Palette {
  pub fn new(dark: bool) -> Palette {
    let pick = |d: &str, l: &str| if dark { Color::hex(d) } else { Color::hex(l) };
    let base = pick("#23272e", "#eef1f5");
    let mantle = pick("#1d2026", "#f7f8fa");
    let surface = pick("#2b3038", "#e3e7ee");
    let overlay = pick("#3a404b", "#d2d8e2");
    let line = pick("#333842", "#dbe0e8");
    let blue = pick("#7aa4e4", "#2e62c0");
    Palette {
      dark,
      base,
      mantle,
      surface,
      overlay,
      line,
      comment: pick("#6b768c", "#7f899b"),
      muted: pick("#9aa4b6", "#566073"),
      fg: pick("#c3ccd9", "#363d4a"),
      fg_bright: pick("#dce2eb", "#272d37"),
      red: pick("#d98a9c", "#b83d63"),
      yellow: pick("#e4d098", "#866405"),
      green: pick("#9ad8ac", "#267b4f"),
      cyan: pick("#7cc4d0", "#0f7480"),
      blue,
      violet: pick("#bb98d6", "#7650c4"),
      card: surface,
      card2: overlay,
      accent_soft: pick("#2c384b", "#d7e2f4"),
      on_accent: mantle,
    }
  }
}

// ---- type ----
pub const FONT_SIZE: f32 = 16.0; // bar and body
pub const FONT_SMALL: f32 = 14.0; // meta
pub const FONT_TINY: f32 = 13.0;
pub const DEMI_BOLD: u16 = 600;

pub const fn font(size: f32) -> Font {
  Font::new(settings::FONT, size)
}

// ---- metrics ----
pub const ISLAND_HEIGHT: u32 = 36;
pub const BAR_ZONE: i32 = ISLAND_HEIGHT as i32;

/// The theme every part of the shell reads: a Copy handle, provided once.
#[derive(Clone, Copy)]
pub struct Theme {
  pub pal: Memo<Palette>,
  pub dark: Signal<bool>,
}

impl Theme {
  pub fn provide(cx: &Cx) -> Theme {
    let dark = cx.saved_state("dark theme", true);
    let pal = cx.memo(move || Palette::new(dark.get()));
    cx.on_change(
      move || Some(dark.get()),
      |cx, dark| run_hook(cx, settings::ON_THEME, if *dark { "dark" } else { "light" }),
    );
    let theme = Theme { pal, dark };
    cx.provide(theme);
    theme
  }

  pub fn get(cx: &Cx) -> Theme {
    *cx
      .service::<Theme>()
      .expect("the root closure provides the theme")
  }

  pub fn toggle(self) {
    self.dark.update(|dark| *dark = !*dark);
  }
}
