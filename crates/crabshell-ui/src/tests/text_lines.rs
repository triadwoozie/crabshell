//! A plain text shapes only the lines an edit changed, and shows what
//! shaping all of it would.

use crate::text::{Fonts, TextNode};
use crate::{Elide, Font, Span};

const FONT: Font = Font::new("sans-serif", 13.0);

/// A text of many lines, wrapped 120 wide.
fn lines(content: &str, fonts: &mut Fonts) -> TextNode {
  let mut node = TextNode::new();
  node.set_max_lines(u32::MAX);
  node.set_content(content.to_owned());
  lay_out(&mut node, FONT, fonts);
  node
}

fn lay_out(node: &mut TextNode, font: Font, fonts: &mut Fonts) {
  node.prepare(font, fonts);
  node.finish(
    crate::Rect::new(0.0, 0.0, 120.0, 400.0),
    fonts.font_system(),
  );
}

/// Everything drawing and the caret read from `node`.
fn drawn(node: &TextNode) -> Vec<String> {
  let runs = node.runs().map(|run| {
    let glyphs = run.glyphs.iter().map(|g| {
      (
        (g.start, g.end, g.glyph_id, g.font_id),
        (g.x, g.y, g.w, g.metadata),
      )
    });
    let glyphs: Vec<_> = glyphs.collect();
    format!(
      "{} {} {} {} {glyphs:?}",
      run.line_i, run.line_y, run.line_w, run.text
    )
  });
  runs.collect()
}

/// Marks every line, so [`shaped`] finds the ones shaped since.
fn mark(node: &mut TextNode) {
  for line in &mut node.buffer.lines {
    line.set_metadata(1);
  }
}

/// The lines shaped since the last [`mark`].
fn shaped(node: &TextNode) -> Vec<usize> {
  let lines = node.buffer.lines.iter().enumerate();
  lines
    .filter(|(_, line)| line.metadata().is_none())
    .map(|(at, _)| at)
    .collect()
}

#[test]
fn an_edit_shapes_only_the_lines_it_changed() {
  let mut fonts = Fonts::new();
  let mut node = lines("one\ntwo\nthree\nfour", &mut fonts);
  let mut edit = |content: &str| {
    mark(&mut node);
    node.set_content(content.to_owned());
    lay_out(&mut node, FONT, &mut fonts);
    assert_eq!(
      drawn(&node),
      drawn(&lines(content, &mut fonts)),
      "{content:?}"
    );
    shaped(&node)
  };
  assert_eq!(edit("one\ntwo!\nthree\nfour"), [1], "typed in a line");
  assert_eq!(edit("one\ntw\no!\nthree\nfour"), [1, 2], "a line broken");
  assert_eq!(edit("one\ntwo!\nthree\nfour"), [1], "and joined again");
  assert_eq!(edit("one\nfour"), [0_usize; 0], "two lines gone");
  assert_eq!(
    edit("one\nfour\nfive"),
    [1, 2],
    "the last line got an ending"
  );
  assert_eq!(edit("one\nfour\nfive\n"), [2, 3], "an empty line after it");
  assert_eq!(edit("one\r\nfour\nfive\n"), [0], "another line ending");
  assert_eq!(edit("other"), [0], "nothing kept");
}

#[test]
fn edited_text_looks_as_if_it_were_shaped_whole() {
  let mut fonts = Fonts::new();
  let pieces = [
    "a line long enough to wrap across the box\n",
    "\n",
    "\tוזה עברית\n",
    "office fjord\r\n",
    "x\n\r",
    "漢字と\r",
    "last",
    "",
    "👩‍🚀 e\u{301}\n",
  ];
  let mut node = lines("", &mut fonts);
  // A fixed walk through edits: which piece goes in at which end.
  let mut random = 7_u32;
  let mut content: Vec<&str> = Vec::new();
  for step in 0..300 {
    random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    let at = (random >> 16) as usize % (content.len() + 1);
    let piece = pieces[(random >> 8) as usize % pieces.len()];
    if content.len() > 6 || (random >> 28 == 0 && at < content.len()) {
      content.remove(at.min(content.len() - 1));
    } else {
      content.insert(at, piece);
    }
    let whole = content.concat();
    // Another size or weight now and then, with the edit.
    let font = match step / 40 % 3 {
      0 => FONT,
      1 => Font::new("sans-serif", 17.0),
      _ => FONT.weight(700),
    };
    node.set_content(whole.clone());
    lay_out(&mut node, font, &mut fonts);
    let mut fresh = TextNode::new();
    fresh.set_max_lines(u32::MAX);
    fresh.set_content(whole.clone());
    lay_out(&mut fresh, font, &mut fonts);
    assert_eq!(drawn(&node), drawn(&fresh), "step {step}: {whole:?}");
  }
}

#[test]
fn a_kept_line_follows_the_other_settings() {
  let mut fonts = Fonts::new();
  let long = "a line long enough to wrap across the box\nshort\n";
  let mut node = lines(long, &mut fonts);
  let content = format!("{long}more");
  node.set_content(content.clone());
  node.set_max_lines(1);
  node.set_elide(Elide::End);
  lay_out(&mut node, FONT, &mut fonts);
  let mut fresh = TextNode::new();
  fresh.set_content(content.clone());
  fresh.set_elide(Elide::End);
  lay_out(&mut fresh, FONT, &mut fonts);
  assert_eq!(drawn(&node), drawn(&fresh));

  // Rich text's lines hold its spans' styles, so none of them is kept.
  let mut node = lines("", &mut fonts);
  node.set_spans(vec![Span::new("one\n").bold(), Span::new("two\nthree")]);
  lay_out(&mut node, FONT, &mut fonts);
  node.set_spans(Vec::new());
  node.set_content(String::from("one\ntwo\nthree"));
  lay_out(&mut node, FONT, &mut fonts);
  assert_eq!(drawn(&node), drawn(&lines("one\ntwo\nthree", &mut fonts)));
}
