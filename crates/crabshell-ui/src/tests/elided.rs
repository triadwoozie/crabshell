//! The last line of wrapped text that elides, which cosmic-text 0.19
//! starts with the space it broke at: crabshell drops it everywhere it
//! reads the lines.

use crate::select::text_hit;
use crate::style::{Font, TextAlign};
use crate::text::{Fonts, TextNode, TextStyle};
use crate::{Elide, Point, Rect};

const WORDS: &str = "one two three four five six seven eight nine ten";

/// `content` over at most two lines in a box 80 wide at the window's
/// corner, ending in "…" when it doesn't fit, aligned as `align` says.
fn elided(text: &mut Fonts, content: &str, align: Option<TextAlign>) -> TextNode {
  let mut node = TextNode::new();
  node.set_content(String::from(content));
  node.set_max_lines(2);
  node.set_elide(Elide::End);
  let mut style = TextStyle::from(Font::new("sans-serif", 13.0));
  style.align = align;
  node.prepare(style, text);
  node.finish_at(
    Rect::new(0.0, 0.0, 80.0, 40.0),
    Some(80.0),
    text.font_system(),
  );
  node
}

/// The text of each glyph on line `line`, the ellipsis as "".
fn glyph_texts(node: &TextNode, line: usize) -> Vec<String> {
  let run = node.runs().nth(line).expect("that line");
  run
    .glyphs
    .iter()
    .map(|glyph| run.text[glyph.start..glyph.end].to_owned())
    .collect()
}

#[test]
fn an_elided_wrapped_line_starts_at_its_first_word() {
  let mut text = Fonts::new();
  let node = elided(&mut text, WORDS, None);
  // cosmic-text's own layout starts the line with the space.
  let raw = node.buffer.layout_runs().nth(1).expect("a second line");
  assert_eq!(&raw.text[raw.glyphs[0].start..raw.glyphs[0].end], " ");

  let glyphs = glyph_texts(&node, 1);
  assert_eq!(glyphs[0], "t", "{glyphs:?}");
  assert_eq!(glyphs.last().map(String::as_str), Some(""), "ends in …");
  let run = node.runs().nth(1).expect("a second line");
  assert_eq!(run.glyphs[0].x, 0.0);
  let last = run.glyphs.last().expect("glyphs");
  assert!(
    (run.line_w - (last.x + last.w)).abs() < 0.01,
    "{}",
    run.line_w
  );
  // The first line was never wrong.
  assert_eq!(glyph_texts(&node, 0)[0], "o");
}

#[test]
fn a_leading_space_of_the_text_itself_stays() {
  let mut text = Fonts::new();
  let mut node = TextNode::new();
  node.set_content(format!(" {WORDS}"));
  node.set_elide(Elide::End);
  node.prepare(Font::new("sans-serif", 13.0), &mut text);
  node.finish_at(
    Rect::new(0.0, 0.0, 80.0, 20.0),
    Some(80.0),
    text.font_system(),
  );
  assert_eq!(glyph_texts(&node, 0)[0], " ");
}

#[test]
fn a_centered_elided_line_centers_what_is_left() {
  let mut text = Fonts::new();
  let node = elided(&mut text, WORDS, Some(TextAlign::Center));
  let run = node.runs().nth(1).expect("a second line");
  assert_ne!(glyph_texts(&node, 1)[0], " ");
  let first = run.glyphs.first().expect("glyphs");
  let last = run.glyphs.last().expect("glyphs");
  let (left, right) = (first.x, 80.0 - (last.x + last.w));
  assert!((left - right).abs() < 0.5, "{left} and {right}");
}

#[test]
fn an_end_aligned_elided_line_keeps_its_right_edge() {
  let mut text = Fonts::new();
  let node = elided(&mut text, WORDS, Some(TextAlign::End));
  let raw = node.buffer.layout_runs().nth(1).expect("a second line");
  let run = node.runs().nth(1).expect("a second line");
  assert_ne!(glyph_texts(&node, 1)[0], " ");
  let end = |glyphs: &[cosmic_text::LayoutGlyph]| glyphs.last().map(|g| g.x + g.w);
  assert_eq!(end(&run.glyphs), end(raw.glyphs));
}

#[test]
fn a_right_to_left_line_drops_the_space_at_its_right() {
  let mut text = Fonts::new();
  let content = "שלום עולם זה טקסט ארוך מאוד שלא נכנס";
  for align in [None, Some(TextAlign::Center), Some(TextAlign::End)] {
    let node = elided(&mut text, content, align);
    let run = node.runs().nth(1).expect("a second line");
    assert!(run.rtl);
    assert_ne!(glyph_texts(&node, 1)[0], " ");
    let first = run.glyphs.first().expect("glyphs");
    let last = run.glyphs.last().expect("glyphs");
    let (left, right) = (last.x, 80.0 - (first.x + first.w));
    let off = match align {
      None => right,
      Some(TextAlign::Center) => left - right,
      _ => left,
    };
    assert!(off.abs() < 0.5, "{align:?}: {left} and {right}");
    // A click on the right of the second letter goes before it.
    let second = &run.glyphs[1];
    let y = run.line_top + run.line_height / 2.0;
    let at = Point::new(second.x + second.w * 0.75, y);
    assert_eq!(text_hit(&node, at), second.start, "{align:?}");
  }
}

#[test]
fn a_click_on_an_elided_line_hits_the_glyph_drawn_there() {
  let mut text = Fonts::new();
  let node = elided(&mut text, WORDS, None);
  let run = node.runs().nth(1).expect("a second line");
  let (t, h) = (&run.glyphs[0], &run.glyphs[1]);
  assert_eq!(&WORDS[t.start..t.end], "t");
  let y = run.line_top + run.line_height / 2.0;
  // The left half of the "h" puts the caret before it.
  let at = Point::new(h.x + h.w / 4.0, y);
  assert_eq!(text_hit(&node, at), h.start);
  // Left of the line, the caret goes before its first glyph shown.
  assert_eq!(text_hit(&node, Point::new(-2.0, y)), t.start);
}

#[test]
fn a_wrapped_line_that_fits_starts_with_a_letter() {
  let mut text = Fonts::new();
  let content = "A bold toast with a longer body that wraps on two lines";
  for elide in [Elide::End, Elide::None] {
    for lines in 2..=9 {
      for width in 60..=320 {
        let mut node = TextNode::new();
        node.set_content(String::from(content));
        node.set_max_lines(lines);
        node.set_elide(elide);
        node.prepare(TextStyle::from(Font::new("sans-serif", 13.0)), &mut text);
        let width = width as f32;
        let place = Rect::new(0.0, 0.0, width, 200.0);
        node.finish_at(place, Some(width), text.font_system());
        for run in node.runs() {
          let first = run.glyphs.first().expect("a line with letters");
          assert_ne!(
            &run.text[first.start..first.end],
            " ",
            "a line starts with a blank: {lines} lines, {width} wide, {elide:?}"
          );
        }
      }
    }
  }
}
