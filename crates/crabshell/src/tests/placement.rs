//! What `cx.toplevels()` adds from Hyprland's and Sway's IPC.

use crabshell_reactive::Runtime;
use crabshell_services::{HyprlandToplevel, NiriWindow, SwayWindow};
use crabshell_ui::Rect;
use crabshell_wayland::Toplevel;

use crate::placement::Placement;

fn toplevel(id: u64, title: &str, address: Option<&str>) -> Toplevel {
  let mut toplevel = Toplevel::default();
  toplevel.id = id;
  toplevel.title = title.to_owned();
  toplevel.app_id = String::from("app");
  toplevel.hyprland_address = address.map(str::to_owned);
  toplevel
}

fn hyprland(
  address: &str,
  workspace: &str,
  x: i32,
  focus_history_id: Option<u32>,
) -> HyprlandToplevel {
  let mut toplevel = HyprlandToplevel::default();
  toplevel.address = address.to_owned();
  toplevel.at = Some([x, 30]);
  toplevel.size = Some([800, 600]);
  toplevel.class = String::from("app");
  toplevel.workspace = workspace.to_owned();
  toplevel.monitor = String::from("DP-1");
  toplevel.focus_history_id = focus_history_id;
  toplevel.hidden = address == "0xc";
  toplevel
}

fn sway(id: i64, title: &str, workspace: &str, x: f32) -> SwayWindow {
  SwayWindow {
    id,
    app_id: String::from("app"),
    title: title.to_owned(),
    workspace: workspace.to_owned(),
    rect: Rect::new(x, 0.0, 100.0, 100.0),
  }
}

fn niri(id: u64, title: Option<&str>, workspace_id: Option<u64>) -> NiriWindow {
  NiriWindow {
    id,
    title: title.map(str::to_owned),
    app_id: Some(String::from("app")),
    workspace_id,
    is_focused: false,
    is_urgent: false,
  }
}

/// The workspace and rectangle of each, and the order.
fn placed(list: &[Toplevel]) -> Vec<(u64, Option<String>, Option<Rect>)> {
  let placed = list.iter().map(|t| (t.id, t.workspace.clone(), t.rect));
  placed.collect()
}

/// The ids of those hidden.
fn hidden(list: &[Toplevel]) -> Vec<u64> {
  let hidden = list.iter().filter(|t| t.hidden).map(|t| t.id);
  hidden.collect()
}

#[test]
fn hyprland_places_windows_by_address_and_orders_the_unfocused_by_its_history() {
  let owner = Runtime::current().new_owner();
  let windows = owner.signal(vec![
    hyprland("0xa", "1", 0, Some(2)),
    hyprland("0xb", "web", 900, Some(0)),
    hyprland("0xc", "1", 0, None),
    hyprland("0xd", "2", 0, Some(1)),
  ]);
  let list = [
    toplevel(1, "a", Some("0xa")),
    toplevel(2, "b", Some("0xb")),
    toplevel(3, "c", Some("0xc")),
    toplevel(4, "d", Some("0xd")),
    toplevel(5, "unmapped", None),
  ];
  let (list, recent) = Placement::Hyprland(windows.read_only()).apply(&list, &[3], &[]);
  let rect = |x| Some(Rect::new(x, 30.0, 800.0, 600.0));
  assert_eq!(
    placed(&list),
    [
      (1, Some("1".into()), rect(0.0)),
      (2, Some("web".into()), rect(900.0)),
      (3, Some("1".into()), rect(0.0)),
      (4, Some("2".into()), rect(0.0)),
      (5, None, None),
    ]
  );
  // 0xc is a group's tab behind the one shown.
  assert_eq!(hidden(&list), [3]);
  // 3 was focused since the start; the rest by Hyprland's history, then
  // those it doesn't rank in list order.
  assert_eq!(recent, [3, 2, 4, 1, 5]);
  owner.dispose();
}

#[test]
fn sway_pairs_windows_by_app_id_and_title_and_orders_the_unfocused_by_the_list() {
  let owner = Runtime::current().new_owner();
  let windows = owner.signal(vec![
    sway(10, "same", "1", 0.0),
    sway(11, "other", "2", 50.0),
    sway(12, "same", "3", 100.0),
    sway(13, "notes", "__i3_scratch", 0.0),
  ]);
  let list = [
    toplevel(1, "same", None),
    toplevel(2, "gone", None),
    toplevel(3, "same", None),
    toplevel(4, "other", None),
    toplevel(5, "notes", None),
  ];
  let (list, recent) = Placement::Sway(windows.read_only()).apply(&list, &[4, 3], &[]);
  let rect = |x| Some(Rect::new(x, 0.0, 100.0, 100.0));
  assert_eq!(
    placed(&list),
    [
      (1, Some("1".into()), rect(0.0)),
      (2, None, None),
      (3, Some("3".into()), rect(100.0)),
      (4, Some("2".into()), rect(50.0)),
      (5, Some("__i3_scratch".into()), rect(0.0)),
    ]
  );
  // A window in the scratchpad is hidden.
  assert_eq!(hidden(&list), [5]);
  assert_eq!(recent, [4, 3, 1, 2, 5]);
  owner.dispose();
}

/// A new title reaches the list before Sway's tree has it; the window
/// keeps where it was until the tree catches up.
#[test]
fn a_sway_window_whose_new_title_the_tree_lacks_keeps_its_last_place() {
  let owner = Runtime::current().new_owner();
  let windows = owner.signal(vec![sway(10, "old", "1", 0.0)]);
  let placement = Placement::Sway(windows.read_only());
  let (before, _) = placement.apply(&[toplevel(1, "old", None)], &[], &[]);
  let (after, _) = placement.apply(&[toplevel(1, "new", None)], &[], &before);
  assert_eq!(placed(&after), placed(&before));
  // Hidden too: the scratchpad's window stays hidden.
  windows.set(vec![sway(10, "old", "__i3_scratch", 0.0)]);
  let (before, _) = placement.apply(&[toplevel(1, "old", None)], &[], &[]);
  let (after, _) = placement.apply(&[toplevel(1, "new", None)], &[], &before);
  assert_eq!(hidden(&after), [1]);
  assert_eq!(after[0].title, "new");
  // A window never placed stays unplaced.
  let (other, _) = placement.apply(&[toplevel(2, "new", None)], &[], &before);
  assert_eq!(placed(&other), [(2, None, None)]);
  owner.dispose();
}

#[test]
fn niri_pairs_windows_by_app_id_and_title_and_names_the_workspace_by_its_id() {
  let owner = Runtime::current().new_owner();
  let windows = owner.signal(vec![
    niri(20, Some("same"), Some(3)),
    niri(21, Some("other"), Some(4)),
    niri(22, Some("same"), Some(5)),
    niri(23, None, Some(6)),
    niri(24, Some("floating"), None),
  ]);
  let list = [
    toplevel(1, "same", None),
    toplevel(2, "gone", None),
    toplevel(3, "same", None),
    toplevel(4, "other", None),
    // A window with no title pairs with niri's untitled one.
    toplevel(5, "", None),
    toplevel(6, "floating", None),
  ];
  let placement = Placement::Niri(windows.read_only());
  let (list, recent) = placement.apply(&list, &[4], &[]);
  assert_eq!(
    placed(&list),
    [
      (1, Some("3".into()), None),
      (2, None, None),
      (3, Some("5".into()), None),
      (4, Some("4".into()), None),
      (5, Some("6".into()), None),
      (6, None, None),
    ]
  );
  assert!(hidden(&list).is_empty());
  assert_eq!(recent, [4, 1, 2, 3, 5, 6]);
  // A new title niri hasn't told yet keeps the last workspace.
  let (after, _) = placement.apply(&[toplevel(1, "new", None)], &[], &list);
  assert_eq!(placed(&after), [(1, Some("3".into()), None)]);
  owner.dispose();
}

#[test]
fn elsewhere_nothing_is_placed_and_the_unfocused_follow_in_list_order() {
  let list = [
    toplevel(1, "a", None),
    toplevel(2, "b", None),
    toplevel(3, "c", None),
  ];
  let (placed_list, recent) = Placement::Unknown.apply(&list, &[2], &[]);
  assert_eq!(placed_list, list);
  assert_eq!(recent, [2, 1, 3]);
}

#[test]
fn niri_only_hints_at_a_unique_pair() {
  let owner = Runtime::current().new_owner();
  let a = niri(20, Some("same"), Some(3));
  let b = niri(21, Some("same"), Some(4));
  let windows = owner.signal(vec![a.clone()]);
  let placement = Placement::Niri(windows.read_only());
  let pair = [toplevel(1, "same", None), toplevel(2, "same", None)];
  let (first, _) = placement.apply(&pair[..1], &[], &[]);
  assert_eq!(first[0].niri_window_hint, Some(20));
  let (both, _) = placement.apply(&pair, &[], &first);
  assert!(both.iter().all(|w| w.niri_window_hint.is_none()));
  windows.set(vec![b, a]);
  let (ambiguous, _) = placement.apply(&pair[..1], &[], &first);
  assert_eq!(ambiguous[0].niri_window_hint, None);
  assert_eq!(ambiguous[0].workspace.as_deref(), Some("3"));
  let (again, _) = placement.apply(&pair, &[], &ambiguous);
  assert_eq!(again[0].workspace.as_deref(), Some("3"));
  assert_eq!(again[1].workspace.as_deref(), Some("4"));
  windows.set(vec![niri(20, None, Some(3))]);
  let (missing, _) = placement.apply(&[toplevel(1, "", None)], &[], &[]);
  assert_eq!(missing[0].niri_window_hint, None);
  owner.dispose();
}
