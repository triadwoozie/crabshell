//! Active keyboard layout (US / HE), from Hyprland or Sway.

use crabshell::prelude::*;

use super::Compositor;

#[derive(Clone, Copy)]
pub struct Kbd {
  compositor: Compositor,
  pub layout: Memo<String>,
}

fn label(name: &str) -> String {
  match name {
    "Hebrew" => "HE".into(),
    "English (US)" => "US".into(),
    "" => "??".into(),
    name => name.chars().take(2).collect::<String>().to_uppercase(),
  }
}

impl Kbd {
  pub fn new(cx: &Cx, compositor: Compositor) -> Kbd {
    match compositor {
      Compositor::Hyprland => {
        let layouts = cx.hyprland().keyboard_layouts();
        Kbd {
          compositor,
          layout: cx.memo(move || layouts.with(|l| l.as_ref().map_or_else(|| "US".into(), |l| label(&l.current_name)))),
        }
      }
      Compositor::Sway => {
        let layouts = cx.sway().keyboard_layouts();
        Kbd {
          compositor,
          layout: cx.memo(move || {
            layouts.with(|l| {
              let current = l.as_ref().and_then(|l| l.names.get(l.current_idx as usize));
              current.map_or_else(|| "US".into(), |name| label(name))
            })
          }),
        }
      }
    }
  }

  pub fn next(self, cx: &Cx) {
    match self.compositor {
      Compositor::Hyprland => cx.hyprland().next_keyboard_layout(),
      Compositor::Sway => cx.sway().dispatch("input type:keyboard xkb_switch_layout next"),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn layout_labels_match_expected_codes() {
    assert_eq!(label("English (US)"), "US");
    assert_eq!(label("Hebrew"), "HE");
    assert_eq!(label("German"), "GE");
    assert_eq!(label(""), "??");
  }
}
