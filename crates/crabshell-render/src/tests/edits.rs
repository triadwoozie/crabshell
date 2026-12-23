//! Typing in a field repaints only what an edit moved, and leaves the
//! buffer as a whole redraw would.

use crabshell_ui::{Color, Column, Font, Key, KeyEvent, Modifiers, Style, TextArea, Window};

use super::{Buffer, Scene};
use crate::DamageHistory;

fn press(window: &Window, key: Key, shift: bool) {
  window.key(&KeyEvent {
    text: match key {
      Key::Character(letter) => Some(letter.to_string()),
      _ => None,
    },
    key,
    modifiers: Modifiers {
      shift,
      ..Modifiers::default()
    },
    repeat: false,
  });
}

#[test]
fn a_field_repainted_in_parts_matches_a_whole_draw() {
  let keys = [
    (Key::Left, false),
    (Key::Up, false),
    (Key::Home, false),
    (Key::Right, true),
    (Key::Right, true),
    (Key::Right, false),
    (Key::Character('f'), false),
    (Key::Enter, false),
    (Key::Up, false),
    (Key::Backspace, false),
    (Key::Down, false),
    (Key::Left, false),
    (Key::End, false),
    (Key::Character('j'), false),
  ];
  for (turn, zoom) in [(0.0, 1.0), (20.0, 0.9)] {
    for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
      let mut scene = Scene::new();
      let text = scene.cx.signal(String::from("offices by the fjord\nlast"));
      let area = TextArea::new(text)
        .focus(true)
        .selected_text_color(Color::rgb(200, 0, 0))
        .style(
          Style::new()
            .width(90.0)
            .font(Font::new("sans-serif", 13.0).italic())
            .rotate(turn)
            .scale(zoom)
            .color(Color::rgb(20, 20, 30)),
        );
      let panel = scene
        .panel()
        .style(
          Style::new()
            .background(Color::rgb(235, 235, 240))
            .padding(20, 20),
        )
        .child(Column::new().child(area));
      let window = scene.window(panel, 160.0, 140.0);
      window.keyboard_enter();
      let mut history = DamageHistory::new();
      let mut buffer = Buffer::new(&window, scale);
      scene.draw(&window, &mut history, &mut buffer);
      for (step, (key, shift)) in keys.clone().into_iter().enumerate() {
        let before = buffer.pixels.clone();
        press(&window, key, shift);
        scene.frame(&window);
        scene.draw(&window, &mut history, &mut buffer);
        assert_ne!(buffer.pixels, before, "step {step} at {scale} shows");
        let whole = scene.full(&window, scale);
        assert_eq!(buffer.pixels, whole.pixels, "step {step} at {scale}");
      }
    }
  }
}
