//! What the targets in `fuzz/` call, and the test that runs their seeds.
//! Built only for tests and under cargo-fuzz's `--cfg fuzzing`.

use crabshell_ui::Fit;

use crate::images::{decode_as, halvings, sniff};

/// Whether `data` parses as an SVG.
pub fn svg(data: &[u8]) -> bool {
  crate::icons::svg_tree(data).is_ok()
}

/// Whether `data` decodes as an image drawn at 64 by 64 pixels.
pub fn image(data: &[u8]) -> bool {
  let halvings = |width, height| halvings((width, height), (64, 64), Fit::Contain);
  sniff(data).is_some_and(|format| decode_as(format, data, halvings).is_ok())
}

#[cfg(test)]
#[path = "../../../fuzz/seeds.rs"]
mod seeds;

#[test]
fn svg_seeds() {
  seeds::check("svg", svg);
}

#[test]
fn image_seeds() {
  seeds::check("image", image);
}
