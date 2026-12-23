//! The keyboard layouts, against the fake Sway.

use super::*;
use crate::sway::SwayKeyboardLayouts;
use crate::sway::ipc::GET_INPUTS;

const INPUT_EVENT: u32 = 0x8000_0015;

/// A `GET_INPUTS` reply as Sway writes it, with fields the service
/// ignores: a pointer, a power button with one layout, a keyboard whose
/// index names no layout, and one with two, the one at `current` in use.
fn inputs(current: u32) -> String {
  format!(
    r#"[{{"identifier":"1:1:mouse","name":"mouse","type":"pointer","libinput":{{}}}},{{"identifier":"0:1:Power_Button","type":"keyboard","xkb_layout_names":["English (US)"],"xkb_active_layout_index":0,"xkb_active_layout_name":"English (US)"}},{{"type":"keyboard","xkb_layout_names":["A","B"],"xkb_active_layout_index":2}},{{"type":"keyboard","repeat_rate":25,"xkb_layout_names":["English (US)","Hebrew"],"xkb_active_layout_index":{current}}}]"#
  )
}

fn layouts(names: &[&str], current_idx: u32) -> Option<SwayKeyboardLayouts> {
  Some(SwayKeyboardLayouts {
    names: names.iter().map(|&name| name.to_owned()).collect(),
    current_idx,
  })
}

#[test]
fn the_layouts_are_asked_for_on_first_use_and_again_on_each_input_event() {
  let fake = FakeSway::new();
  let (mut shell, mut peer) = Harness::connect(&fake);
  let sway = shell.cx.sway();
  peer.read_nothing();

  let shown = sway.keyboard_layouts();
  assert_eq!(peer.read(), (SUBSCRIBE, r#"["input"]"#.to_owned()));
  assert_eq!(peer.read(), (GET_INPUTS, String::new()));
  assert_eq!(shown.get_untracked(), None);
  peer.send(SUBSCRIBE, r#"{"success":true}"#);
  peer.send(GET_INPUTS, &inputs(0));
  shell.turn();
  let both = ["English (US)", "Hebrew"];
  assert_eq!(shown.get_untracked(), layouts(&both, 0));
  assert_eq!(shell.cx.child().sway().keyboard_layouts(), shown, "one");

  // Two events read together ask once.
  peer.send(INPUT_EVENT, r#"{"change":"xkb_layout","input":{}}"#);
  peer.send(INPUT_EVENT, r#"{"change":"xkb_layout","input":{}}"#);
  shell.turn();
  assert_eq!(peer.read(), (GET_INPUTS, String::new()));
  peer.read_nothing();
  peer.send(GET_INPUTS, &inputs(1));
  shell.turn();
  assert_eq!(shown.get_untracked(), layouts(&both, 1));

  let one = r#"[{"type":"keyboard","xkb_layout_names":["Greek"],"xkb_active_layout_index":0}]"#;
  for (reply, expected) in [(one, layouts(&["Greek"], 0)), ("[]", None)] {
    peer.send(GET_INPUTS, reply);
    shell.turn();
    assert_eq!(shown.get_untracked(), expected);
  }
}

#[test]
fn a_reconnect_asks_for_the_layouts_again_and_a_bad_reply_is_skipped() {
  let fake = FakeSway::new();
  let (mut shell, mut peer) = Harness::connect(&fake);
  let shown = shell.cx.sway().keyboard_layouts();
  peer.read();
  peer.read();
  peer.send(GET_INPUTS, &inputs(0));
  shell.turn();
  let logs = capture_logs(|| {
    peer.send(GET_INPUTS, r#"{"not":"a list"}"#);
    shell.turn();
  });
  assert!(logs.contains("a bad input list from Sway"), "{logs}");
  assert!(shown.get_untracked().is_some(), "the last one stays");

  drop(peer);
  shell.turn();
  assert_eq!(shown.get_untracked(), None, "none while Sway is away");
  shell.run_for(RETRY + RETRY / 2);
  let mut peer = fake.accept();
  let subscribe = r#"["workspace","input"]"#.to_owned();
  assert_eq!(peer.read(), (SUBSCRIBE, subscribe));
  assert_eq!(peer.read(), (GET_WORKSPACES, String::new()));
  assert_eq!(peer.read(), (GET_INPUTS, String::new()));
}
