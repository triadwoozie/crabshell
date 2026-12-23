//! What stands in for `svg.rs` without the `svg` feature: every SVG is
//! refused.

use tiny_skia::{Pixmap, Size, Transform};

/// An SVG, which this build never has.
pub(crate) enum Tree {}

impl Tree {
  pub(crate) fn size(&self) -> Size {
    match *self {}
  }
}

pub(crate) fn render(tree: &Tree, _: Transform, _: &mut Pixmap) {
  match *tree {}
}

pub(crate) fn svg_tree(_: &[u8]) -> Result<Tree, String> {
  crate::images::off("SVG", "svg")
}
