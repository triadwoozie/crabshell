//! The keyboard layout in use, from Sway or Hyprland.

use crabshell::prelude::*;

use crate::services::session;

#[derive(Clone, Copy)]
pub struct Kbd {
  /// Two letters, such as `US`. Empty until the compositor answers.
  pub layout: Memo<String>,
}

/// Two letters for a layout's XKB name: `US` for `English (US)`, `HE` for
/// `Hebrew`.
fn label(name: &str) -> String {
  let variant = name
    .split_once('(')
    .map_or("", |(_, rest)| rest.trim_end_matches(')'));
  let code = if variant.len() == 2 { variant } else { name };
  code.chars().take(2).collect::<String>().to_uppercase()
}

impl Kbd {
  pub fn new(cx: &Cx) -> Kbd {
    let layout = if session::is_sway() {
      let layouts = cx.sway().keyboard_layouts();
      cx.memo(move || {
        layouts.with(|l| {
          let name = l.as_ref().and_then(|l| l.names.get(l.current_idx as usize));
          name.map_or_else(String::new, |name| label(name))
        })
      })
    } else {
      let layouts = cx.hyprland().keyboard_layouts();
      cx.memo(move || {
        layouts.with(|l| {
          l.as_ref()
            .map_or_else(String::new, |l| label(&l.current_name))
        })
      })
    };
    Kbd { layout }
  }

  pub fn next(self, cx: &Cx) {
    if session::is_sway() {
      cx.sway()
        .dispatch("input type:keyboard xkb_switch_layout next");
    } else {
      cx.hyprland().next_keyboard_layout();
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn layouts_get_two_letters() {
    let names = [
      "English (US)",
      "English (UK)",
      "Hebrew",
      "English (Dvorak)",
      "",
    ];
    assert_eq!(names.map(label), ["US", "UK", "HE", "EN", ""]);
  }
}
