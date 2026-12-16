//! Rime / rime frost palette, metrics and motion for the whole shell.
//! The variant follows ~/.local/state/rime/variant (written by
//! ~/.config/sway/scripts/theme.sh), so a theme switch recolors the shell live.

use crabshell::prelude::*;

/// ~/.local/state/rime, where theme.sh and power-mode.sh keep their state.
pub fn state_dir() -> std::path::PathBuf {
  home().join(".local/state/rime")
}

pub fn home() -> std::path::PathBuf {
  std::env::var_os("HOME").map(Into::into).unwrap_or_default()
}

/// Every color the shell uses, for one variant and power mode.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Palette {
  pub dark: bool,
  pub solid: bool,
  // base16
  pub base: Color,
  pub mantle: Color,
  pub surface: Color,
  pub overlay: Color,
  pub line: Color,
  pub comment: Color,
  pub muted: Color,
  pub fg: Color,
  pub fg_bright: Color,
  pub bright: Color,
  pub red: Color,
  pub pink: Color,
  pub yellow: Color,
  pub green: Color,
  pub cyan: Color,
  pub blue: Color,
  pub violet: Color,
  pub slate: Color,
  // surfaces (SwayFX blurs whatever is behind these). ghostty's
  // background-opacity in ~/.config/ghostty/themes/rime{,-frost} matches the
  // glass alpha (0.62 / 0.66): change them together
  pub glass: Color,
  pub glass_strong: Color,
  pub highlight: Color,
  pub card: Color,
  pub card2: Color,
  pub track: Color,
  pub accent_soft: Color,
  pub on_accent: Color,
  pub scrim: Color,
}

const fn rgba(r: u8, g: u8, b: u8, a: f32) -> Color {
  Color::rgb(r, g, b).with_alpha(a)
}

impl Palette {
  pub fn new(dark: bool, solid: bool) -> Palette {
    let pick = |d: &str, l: &str| if dark { Color::hex(d) } else { Color::hex(l) };
    let blue = pick("#7aa4e4", "#2e62c0");
    let glass_a = if solid {
      1.0
    } else if dark {
      0.62
    } else {
      0.66
    };
    let strong_a = if solid {
      1.0
    } else if dark {
      0.80
    } else {
      0.84
    };
    Palette {
      dark,
      solid,
      base: pick("#23272e", "#eef1f5"),
      mantle: pick("#1d2026", "#f7f8fa"),
      surface: pick("#2b3038", "#e3e7ee"),
      overlay: pick("#3a404b", "#d2d8e2"),
      line: pick("#333842", "#dbe0e8"),
      comment: pick("#6b768c", "#7f899b"),
      muted: pick("#9aa4b6", "#566073"),
      fg: pick("#c3ccd9", "#363d4a"),
      fg_bright: pick("#dce2eb", "#272d37"),
      bright: pick("#f0f3f8", "#181c23"),
      red: pick("#d98a9c", "#b83d63"),
      pink: pick("#e8a8cc", "#a34396"),
      yellow: pick("#e4d098", "#866405"),
      green: pick("#9ad8ac", "#267b4f"),
      cyan: pick("#7cc4d0", "#0f7480"),
      blue,
      violet: pick("#bb98d6", "#7650c4"),
      slate: pick("#7987a1", "#5f7090"),
      glass: if dark {
        rgba(35, 39, 46, glass_a)
      } else {
        rgba(238, 241, 245, glass_a)
      },
      glass_strong: if dark {
        rgba(35, 39, 46, strong_a)
      } else {
        rgba(242, 244, 247, strong_a)
      },
      highlight: if dark {
        rgba(220, 226, 235, 0.08)
      } else {
        rgba(255, 255, 255, 0.72)
      },
      card: if dark {
        rgba(58, 64, 75, 0.42)
      } else {
        rgba(255, 255, 255, 0.58)
      },
      card2: if dark {
        rgba(58, 64, 75, 0.58)
      } else {
        rgba(210, 216, 226, 0.55)
      },
      track: if dark {
        rgba(220, 226, 235, 0.10)
      } else {
        rgba(54, 61, 74, 0.12)
      },
      accent_soft: blue.with_alpha(if dark { 0.16 } else { 0.13 }),
      on_accent: pick("#1d2026", "#f7f8fa"),
      scrim: if dark {
        rgba(10, 12, 15, 0.35)
      } else {
        rgba(24, 28, 35, 0.12)
      },
    }
  }
}

// ---- type ----
pub const FONT: &str = "Maple Mono NF";
pub const FONT_SIZE: f32 = 13.0; // bar and body
pub const FONT_SMALL: f32 = 11.5; // meta
pub const FONT_TINY: f32 = 10.5;
pub const GLYPH_SIZE: f32 = 16.0; // Material Design glyphs
pub const DEMI_BOLD: u16 = 600;

pub const fn font(size: f32) -> Font {
  Font::new(FONT, size)
}

// ---- metrics ----
pub const GAP: i32 = 5; // screen edge and between islands
pub const ISLAND_HEIGHT: u32 = 34;
pub const ISLAND_RADIUS: f32 = 9.0;
pub const PANEL_RADIUS: f32 = 12.0;
pub const CARD_RADIUS: f32 = 9.0;
pub const BAR_ZONE: i32 = GAP + ISLAND_HEIGHT as i32; // space windows leave for the bar

// ---- motion: damped springs (the mockup's overshoot and timing) ----
// bouncy: zeta .48, 18% overshoot  -> workspace pill, toggles, OSD, toasts
// panel:  zeta .68,  5% overshoot  -> dashboard, control center, launcher
// snap:   zeta .82,  1% overshoot  -> hover, list selection, presses
const BOUNCY: Spring = Spring::new(527.0, 0.48);
const PANEL: Spring = Spring::new(483.0, 0.68);
const SNAP: Spring = Spring::new(665.0, 0.82);

/// The theme every part of the shell reads: a Copy handle, provided once.
#[derive(Clone, Copy)]
pub struct Theme {
  pub pal: Memo<Palette>,
  // the power-saver profile (~/.local/state/rime/power: saver, written by
  // power-mode.sh): the glass turns solid, since nothing is blurred behind it
  // then, and nothing animates
  pub solid: Memo<bool>,
}

impl Theme {
  pub fn provide(cx: &Cx) -> Theme {
    let variant = cx.file_view(state_dir().join("variant")).text();
    let dark = cx.memo(move || variant.with(|v| v.as_deref().map(str::trim) != Some("rime-frost")));
    let power = cx.file_view(state_dir().join("power")).text();
    let solid = cx.memo(move || power.with(|v| v.as_deref().map(str::trim) == Some("saver")));
    let pal = cx.memo(move || Palette::new(dark.get(), solid.get()));
    let theme = Theme { pal, solid };
    cx.provide(theme);
    theme
  }

  pub fn get(cx: &Cx) -> Theme {
    *cx.service::<Theme>().expect("the root closure provides the theme")
  }

  /// Every animation duration in the shell goes through this: in power saver
  /// (solid) nothing animates, things just appear and disappear.
  pub fn ms(self, ms: u32) -> u32 {
    if self.solid.get() { 0 } else { ms }
  }
  /// A spring, or nothing in power saver, as `ms`.
  pub fn spring(self, spring: Spring) -> Transition {
    if self.solid.get() {
      Transition::new(0)
    } else {
      Transition::spring(spring)
    }
  }
  pub fn bouncy(self) -> Transition {
    self.spring(BOUNCY)
  }
  pub fn panel(self) -> Transition {
    self.spring(PANEL)
  }
  pub fn snap(self) -> Transition {
    self.spring(SNAP)
  }
  /// Quick ease-in for things leaving, so nothing lingers.
  pub fn exit(self) -> Transition {
    Transition::new(self.ms(140)).easing(Easing::InCubic)
  }
  /// Color fade used on theme switches and state changes.
  pub fn canim(self) -> Transition {
    Transition::new(self.ms(260)).easing(Easing::OutCubic)
  }
  pub fn ease(self, ms: u32) -> Transition {
    Transition::new(self.ms(ms)).easing(Easing::OutCubic)
  }
}
