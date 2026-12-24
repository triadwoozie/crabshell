//! Typing in a field repaints only what an edit moved, and leaves the
//! buffer as a whole redraw would.

use crabshell_ui::{Color, Column, Font, Key, KeyEvent, Modifiers, Style, Text, TextArea, Window};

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

/// A window 640 by 320 with `lines` lines of `line` from its top.
fn page(scene: &mut Scene, line: &str, lines: usize, style: Style) -> Window {
  let text = Text::new(vec![line; lines].join("\n"))
    .max_lines(lines as u32)
    .style(style);
  let panel = scene
    .panel()
    .style(Style::new().background(Color::rgb(235, 235, 240)))
    .child(Column::new().child(text));
  scene.window(panel, 640.0, 320.0)
}

#[test]
fn a_long_text_costs_what_shows_of_it() {
  let steps = |lines| {
    let mut scene = Scene::new();
    let window = page(&mut scene, "The quick brown fox", lines, Style::new());
    scene.full(&window, 1.0);
    scene.renderer.text_steps()
  };
  let (short, long) = (steps(40), steps(400));
  assert_eq!(short, long, "lines below the window cost nothing");
  // About 17 lines of 19 glyphs show. Each is near two rows of tiles and
  // two columns at most, not all ten.
  assert!(short < 17 * 19 * 6, "{short} steps for a short line");
}

#[test]
fn glyphs_that_reach_past_a_tile_are_whole() {
  for size in [9.0, 32.0, 90.0] {
    for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
      let mut scene = Scene::new();
      let font = Font::new("sans-serif", size).italic().weight(700);
      let line = "fjord WÅgj שלום 🚀 offices fjord WÅgj שלום 🚀";
      let window = page(&mut scene, line, 9, Style::new().font(font));
      let tiles = scene.full(&window, scale);
      let side = crate::draw::TILE_SIDE.replace(4096);
      let whole = scene.full(&window, scale);
      crate::draw::TILE_SIDE.set(side);
      assert!(tiles.pixels == whole.pixels, "{size} px at {scale}");
    }
  }
}
