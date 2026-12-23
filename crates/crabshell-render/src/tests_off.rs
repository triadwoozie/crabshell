//! A renderer built without its optional decoders, which
//! `cargo test -p crabshell-render --no-default-features` runs.

use crabshell_ui::{Fit, ImageFilters};

use crate::images::{Encoded, filtered};

#[test]
fn a_format_left_out_is_refused_and_says_which_feature_reads_it() {
  let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/");
  let load = |name: &str| {
    let source = Encoded::File(format!("{fixtures}{name}").into());
    filtered(&source, (8, 8), Fit::Fill, &ImageFilters::new(), 1.0)
  };
  for (name, feature) in [
    ("shapes.svg", "svg"),
    ("stripes.webp", "webp"),
    ("stripes.gif", "gif"),
    ("stripes.jpg", "jpeg"),
  ] {
    let error = load(name).expect_err(name);
    assert!(error.contains(&format!("`{feature}` feature")), "{error}");
  }
  assert!(load("stripes.png").is_ok(), "a PNG always draws");
}
