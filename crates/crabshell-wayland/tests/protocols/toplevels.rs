//! The windows of other programs: their order and Hyprland's addresses.

use super::*;

/// What a toplevel watch last heard: each window's title and Hyprland
/// address, and the titles of those focused since, the last one first.
type Windows = Rc<RefCell<(Vec<(String, Option<String>)>, Vec<String>)>>;

fn watch_windows(event_loop: &mut EventLoop) -> Windows {
  let heard = Windows::default();
  let log = Rc::clone(&heard);
  event_loop.platform().watch_toplevels(move |list, recent| {
    let title = |id: &u64| {
      let toplevel = list.iter().find(|toplevel| toplevel.id == *id);
      toplevel.map_or_else(String::new, |toplevel| toplevel.title.clone())
    };
    let windows = list
      .iter()
      .map(|toplevel| (toplevel.title.clone(), toplevel.hyprland_address.clone()));
    *log.borrow_mut() = (windows.collect(), recent.iter().map(title).collect());
  });
  heard
}

/// The windows activated since the watch started come first, the last
/// one first; a window that closed leaves the list.
#[test]
fn recent_toplevels_put_the_last_focused_first_and_drop_closed_ones() {
  let (fake, mut event_loop) = connect(Globals {
    toplevels: true,
    ..Globals::default()
  });
  let heard = watch_windows(&mut event_loop);
  wait(&mut event_loop, "the editor", |_| {
    heard.borrow().0.len() == 1
  });
  fake.run(|state| {
    state.open_toplevel("files");
    state.open_toplevel("term");
  });
  wait(&mut event_loop, "three windows", |_| {
    heard.borrow().0.len() == 3
  });
  assert!(heard.borrow().1.is_empty(), "none focused yet");
  let mut focus = |name: &'static str, want: &[&str]| {
    fake.run(move |state| state.focus_toplevel(name));
    wait(&mut event_loop, name, |_| heard.borrow().1 == want);
  };
  focus("files", &["files"]);
  focus("term", &["term", "files"]);
  focus("files", &["files", "term"]);
  fake.run(|state| state.close_toplevel("files"));
  wait(&mut event_loop, "the close", |_| {
    heard.borrow().0.len() == 2
  });
  assert_eq!(heard.borrow().1, ["term"]);
}

/// Hyprland's mapping gives each window its address, as its IPC writes
/// it; one it fails to map has none.
#[test]
fn hyprland_addresses_come_from_the_toplevel_mapping() {
  let (fake, mut event_loop) = connect(Globals {
    toplevels: true,
    toplevel_mapping: true,
    ..Globals::default()
  });
  let heard = watch_windows(&mut event_loop);
  wait(&mut event_loop, "the editor", |_| {
    heard.borrow().0.len() == 1
  });
  fake.run(|state| {
    state.open_toplevel("unmapped");
    state.open_toplevel("files");
  });
  // Hyprland answers in order, so the failure came before the last.
  wait(&mut event_loop, "the addresses", |_| {
    heard
      .borrow()
      .0
      .last()
      .is_some_and(|(_, address)| address.is_some())
  });
  assert_eq!(
    heard.borrow().0,
    [
      ("editor".into(), Some("0x55550000a000".into())),
      ("unmapped".into(), None),
      ("files".into(), Some("0x55550000a002".into())),
    ]
  );
}
