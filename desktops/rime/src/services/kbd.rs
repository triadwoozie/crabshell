//! Active keyboard layout (US / HE), from Hyprland or Sway.

use crabshell::prelude::*;
use crabshell::serde_json::Value;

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

/// Active keyboard layout name from a Sway `input` event payload.
fn parse_sway_input_event(data: &str) -> Option<String> {
  let json: Value = crabshell::serde_json::from_str(data).ok()?;
  let input = json.get("input")?;
  if input.get("type")?.as_str()? != "keyboard" {
    return None;
  }
  let name = input.get("xkb_active_layout_name")?.as_str()?;
  (!name.is_empty()).then(|| name.to_owned())
}

/// Active keyboard layout name from `swaymsg -t get_inputs -r`, preferring a
/// keyboard that defines more than one layout.
fn parse_sway_get_inputs(data: &str) -> Option<String> {
  let inputs: Vec<Value> = crabshell::serde_json::from_str(data).ok()?;
  let mut fallback = None;
  for input in &inputs {
    if input.get("type").and_then(Value::as_str) != Some("keyboard") {
      continue;
    }
    let Some(name) = input
      .get("xkb_active_layout_name")
      .and_then(Value::as_str)
      .filter(|s| !s.is_empty())
    else {
      continue;
    };
    let multi = input
      .get("xkb_layout_names")
      .and_then(Value::as_array)
      .is_some_and(|layouts| layouts.len() > 1);
    if multi {
      return Some(name.to_owned());
    }
    if fallback.is_none() {
      fallback = Some(name.to_owned());
    }
  }
  fallback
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
        let current = cx.signal(String::from("English (US)"));
        let seen_event = cx.signal(false);
        cx.sway().on_event(&[SwayEventKind::Input], move |event| {
          if let Some(name) = parse_sway_input_event(&event.data) {
            seen_event.set(true);
            current.set(name);
          }
        });
        let init = cx.process(|| ["swaymsg", "-t", "get_inputs", "-r"]);
        let init_status = init.exit_status();
        let init_out = init.stdout();
        cx.effect(move || {
          if init_status.get().is_some()
            && !seen_event.get_untracked()
            && let Some(name) = init_out.with_untracked(|out| parse_sway_get_inputs(out))
          {
            current.set(name);
          }
        });
        Kbd {
          compositor,
          layout: cx.memo(move || current.with(|name| label(name))),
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

  #[test]
  fn parses_sway_input_event_and_initial_inputs() {
    let event = r#"{"change":"xkb_layout","input":{"type":"keyboard","xkb_active_layout_name":"Hebrew"}}"#;
    assert_eq!(parse_sway_input_event(event).as_deref(), Some("Hebrew"));
    let pointer = r#"{"change":"added","input":{"type":"pointer","xkb_active_layout_name":"Hebrew"}}"#;
    assert_eq!(parse_sway_input_event(pointer), None);

    let list = r#"[
      {"type":"keyboard","xkb_active_layout_name":"English (US)","xkb_layout_names":["English (US)"]},
      {"type":"keyboard","xkb_active_layout_name":"Hebrew","xkb_layout_names":["English (US)","Hebrew"]}
    ]"#;
    assert_eq!(parse_sway_get_inputs(list).as_deref(), Some("Hebrew"));
  }
}
