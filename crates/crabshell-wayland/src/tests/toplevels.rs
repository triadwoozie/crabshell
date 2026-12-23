//! Floating windows' limits and edges, and popups' placement, as the
//! protocol takes them.

use crabshell_ui::{Adjust, Anchors, Edge, FloatingConfig};
use wayland_protocols::xdg::shell::client::xdg_positioner::{
  Anchor, ConstraintAdjustment, Gravity,
};
use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;

use crate::popups::{adjustment, corner};
use crate::surface::{MAX_STRING, namespace};
use crate::toplevels::{app_id, limits, resize_edge, title, unfitted};

#[test]
fn size_limits_never_send_a_protocol_error() {
  assert_eq!(limits((0, 0), (0, 0)), (None, None));
  assert_eq!(
    limits((100, 50), (800, 0)),
    (Some((100, 50)), Some((800, 0)))
  );
  // A maximum below the minimum is raised to it, side by side.
  let logs = super::capture_logs(|| {
    assert_eq!(limits((400, 0), (300, 0)), (Some((400, 0)), Some((400, 0))));
  });
  assert!(logs.contains("maximum size is below its minimum"), "{logs}");
  // Huge sides are capped.
  assert_eq!(
    limits((u32::MAX, 1), (u32::MAX, 0)),
    (Some((16_384, 1)), Some((16_384, 0)))
  );
}

#[test]
fn edges_map_to_the_protocols_corners_and_opposites_cancel() {
  assert_eq!(
    corner(Edge::Top | Edge::Left),
    (Anchor::TopLeft, Gravity::TopLeft)
  );
  assert_eq!(
    corner(Edge::Bottom.into()),
    (Anchor::Bottom, Gravity::Bottom)
  );
  assert_eq!(
    corner(Edge::Top | Edge::Bottom | Edge::Right),
    (Anchor::Right, Gravity::Right)
  );
  assert_eq!(corner(Anchors::NONE), (Anchor::None, Gravity::None));
  assert_eq!(
    resize_edge(Edge::Bottom | Edge::Right),
    ResizeEdge::BottomRight
  );
  assert_eq!(resize_edge(Edge::Left.into()), ResizeEdge::Left);
  assert_eq!(resize_edge(Edge::Left | Edge::Right), ResizeEdge::None);
}

#[test]
fn adjustments_map_flag_by_flag() {
  assert_eq!(adjustment(Adjust::NONE), ConstraintAdjustment::None);
  assert_eq!(
    adjustment(Adjust::FLIP | Adjust::SLIDE_Y),
    ConstraintAdjustment::FlipX | ConstraintAdjustment::FlipY | ConstraintAdjustment::SlideY
  );
  assert_eq!(adjustment(Adjust::RESIZE_X), ConstraintAdjustment::ResizeX);
  assert_eq!(adjustment(Adjust::RESIZE_Y), ConstraintAdjustment::ResizeY);
  assert_eq!(adjustment(Adjust::ALL), ConstraintAdjustment::all());
}

#[test]
fn an_app_id_with_a_nul_byte_falls_back_to_the_default() {
  assert_eq!(app_id("shell.dialog"), "shell.dialog");
  assert_eq!(app_id("shell\0dialog"), "crabshell");
  assert_eq!(app_id(&"x".repeat(MAX_STRING + 1)), "crabshell");
  assert_eq!(namespace("bar"), "bar");
  assert_eq!(namespace(&"x".repeat(MAX_STRING + 1)), "crabshell");
}

#[test]
fn a_title_is_cut_to_what_a_message_holds() {
  assert_eq!(title("a\0 title"), "a title");
  let long = "é".repeat(MAX_STRING);
  assert_eq!(title(&long).len(), MAX_STRING);
  assert_eq!(title(&format!("x{long}")).len(), MAX_STRING - 1);
}

#[test]
fn a_side_fitted_to_the_content_ignores_the_compositors_size() {
  let config = |fits| FloatingConfig {
    title: String::new(),
    width: 120,
    height: 60,
    min_size: (0, 0),
    max_size: (0, 0),
    maximized: false,
    fullscreen: false,
    shown: true,
    title_bar: false,
    app_id: String::new(),
    fits,
  };
  assert_eq!(unfitted((800, 600), &config((false, false))), (800, 600));
  assert_eq!(unfitted((800, 600), &config((false, true))), (800, 0));
  assert_eq!(unfitted((800, 600), &config((true, true))), (0, 0));
}
