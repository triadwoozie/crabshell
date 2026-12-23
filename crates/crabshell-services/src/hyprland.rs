//! Hyprland's workspaces, monitors and windows, over its two IPC sockets
//! in `$XDG_RUNTIME_DIR/hypr/$HYPRLAND_INSTANCE_SIGNATURE/`:
//! `.socket.sock` takes one request per connection, such as
//! `j/workspaces`, answers and closes, and `.socket2.sock` sends events
//! as lines of `NAME>>DATA`.

#[cfg(test)]
mod tests;

use std::cell::{RefCell, RefMut};
use std::collections::{HashSet, VecDeque};
use std::io::{ErrorKind, Read};
use std::net::Shutdown;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::panic::{self, AssertUnwindSafe, Location};
use std::path::Path;
use std::rc::Rc;
use std::sync::Once;
use std::time::{Duration, Instant};

use calloop::timer::TimeoutAction;
use calloop::{Interest, RegistrationToken};
use crabshell_reactive::{Memo, Owner, ReadSignal, Signal};
use crabshell_ui::Cx;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};

use crate::Shared;
use crate::lines::{Lines, panic_message};
use crate::set_changed;
use crate::unix::{open, send};

/// The largest reply read from one request; a larger one is dropped.
pub(crate) const MAX_REPLY: usize = 8 * 1024 * 1024;

/// The longest request sent; a dispatch past it is refused.
pub(crate) const MAX_REQUEST: usize = 8 * 1024;

/// The most dispatches waiting to be sent or answered; one past it is
/// refused, so a config dispatching in a loop can't grow the queue.
const MAX_DISPATCHES: usize = 64;

/// The most requests out at once. Hyprland's listen backlog holds 10, and
/// a connect to a full one would block the loop.
const MAX_IN_FLIGHT: usize = 8;

/// How long a request another program's full backlog holds up waits
/// before it tries again, when none of the shell's requests is out to
/// end and make it try sooner: first [`RETRY`], twice as long after
/// each try that fails, up to [`MAX_RETRY`], and [`RETRY`] again once
/// a send gets out.
const RETRY: Duration = Duration::from_millis(100);
const MAX_RETRY: Duration = Duration::from_secs(2);

/// The longest text kept, cut at a character.
pub(crate) const MAX_TEXT: usize = 4 * 1024;

/// The most workspaces, monitors or windows kept; the rest are left out.
pub(crate) const MAX_LIST: usize = 4096;

/// One of Hyprland's workspaces, as `j/workspaces` describes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HyprlandWorkspace {
  /// Its number. Named and special workspaces have none from Hyprland
  /// 0.57 on, and a number below zero before it.
  pub id: Option<i64>,
  /// Its name, such as `1`, `web` or `special:magic`: the key to give
  /// `children_keyed`.
  pub name: String,
  /// The name of the monitor it is on, such as `DP-1`.
  pub monitor: String,
  /// How many windows it holds.
  pub windows: u32,
  /// Whether it is shown on the focused monitor.
  pub focused: bool,
  /// Whether it is shown on its monitor, focused or not.
  pub active: bool,
  /// Whether a window on it asks for attention.
  pub urgent: bool,
}

impl HyprlandWorkspace {
  /// Its number, such as 2 for workspace `2`: its id while above zero.
  /// Named and special workspaces have none, as Hyprland before 0.57
  /// numbers them below zero and later ones not at all.
  pub fn number(&self) -> Option<i64> {
    self.id.filter(|id| *id > 0)
  }

  /// Whether it is a special workspace, a scratchpad named
  /// `special:<name>`.
  pub fn is_special(&self) -> bool {
    self.name.starts_with("special:")
  }
}

/// The main keyboard's layouts, from `j/devices`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct HyprlandKeyboardLayouts {
  /// The keyboard's name, such as `at-translated-set-2-keyboard`.
  pub keyboard: String,
  /// Each layout's XKB code, such as `us` or `il`, in the config's order.
  pub layouts: Vec<String>,
  /// Which of `layouts` is in use. `None` on a Hyprland that doesn't say,
  /// as before about 0.51; `current_name` names it there too.
  pub current_idx: Option<u32>,
  /// The layout in use, as XKB names it, such as `English (US)`.
  pub current_name: String,
}

/// One of Hyprland's monitors, as `j/monitors` describes it.
#[derive(Clone, Debug, PartialEq)]
pub struct HyprlandMonitor {
  /// Hyprland's number for it.
  pub id: i64,
  /// Its name, such as `DP-1`, as the output's name.
  pub name: String,
  /// Its make, model and serial, as Hyprland puts them.
  pub description: String,
  /// Whether it has the focus.
  pub focused: bool,
  /// The name of the workspace it shows.
  pub active_workspace: String,
  /// Where its left edge is, in the layout's logical pixels.
  pub x: i32,
  /// Where its top edge is, in the layout's logical pixels.
  pub y: i32,
  /// Its mode's width, in pixels before scaling.
  pub width: i32,
  /// Its mode's height, in pixels before scaling.
  pub height: i32,
  /// Its scale, such as 1.5.
  pub scale: f64,
}

/// One of Hyprland's windows, as `j/clients` describes it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct HyprlandToplevel {
  /// Its address, such as `0x55d4c8a3b0c0`: the key to give
  /// `children_keyed`, and what a dispatcher names it by, as
  /// `address:0x55d4c8a3b0c0`.
  pub address: String,
  /// The matching `ext-foreign-toplevel-list-v1` identifier, if supplied.
  pub stable_id: Option<String>,
  /// The window's global x and y in logical pixels, if supplied.
  pub at: Option<[i32; 2]>,
  /// The window's width and height in logical pixels, if supplied.
  pub size: Option<[i32; 2]>,
  /// Its class, the app id.
  pub class: String,
  /// Its title.
  pub title: String,
  /// The name of the workspace it is on.
  pub workspace: String,
  /// The name of the monitor it is on, or `""` while Hyprland doesn't
  /// list that monitor.
  pub monitor: String,
  /// Whether it floats.
  pub floating: bool,
  /// Whether it is fullscreen; a maximized window isn't, except on
  /// Hyprland 0.41 and older, which say only that it covers the screen.
  pub fullscreen: bool,
  /// Whether it has the keyboard focus.
  pub focused: bool,
  /// Whether it asks for attention: from its `urgent` event until it is
  /// focused.
  pub urgent: bool,
  /// Its place in Hyprland's focus history, 0 for the window focused
  /// last. `None` for one Hyprland has no place for.
  pub focus_history_id: Option<u32>,
  /// Whether Hyprland hides it, as a group's tab behind the one shown.
  pub hidden: bool,
}

/// One line from Hyprland's event socket, such as `workspacev2>>2,2`,
/// as Quickshell's `HyprlandEvent`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HyprlandEvent {
  /// What happened, such as `workspacev2` or `submap`.
  pub name: String,
  /// What Hyprland sent with it, such as `2,2`: its fields joined by
  /// commas.
  pub data: String,
}

impl HyprlandEvent {
  /// The data split into at most `fields` fields, as Quickshell's
  /// `parse(n)`: the last keeps its commas, as a window title in
  /// `windowtitlev2>>5a1,vim, the editor` does.
  pub fn parse(&self, fields: usize) -> Vec<&str> {
    self.data.splitn(fields, ',').collect()
  }
}

/// The Hyprland service, from `cx.hyprland()`. A clone is cheap and
/// shares the one connection.
#[derive(Clone)]
pub struct Hyprland {
  /// `None` when the shell provided no services.
  service: Option<Rc<Service>>,
  /// The asking context's owner, which [`on_event`](Self::on_event)'s
  /// handlers go with.
  owner: Owner,
  workspaces: ReadSignal<Vec<HyprlandWorkspace>>,
  monitors: ReadSignal<Vec<HyprlandMonitor>>,
  toplevels: ReadSignal<Vec<HyprlandToplevel>>,
  submap: ReadSignal<Option<String>>,
  keyboard_layouts: ReadSignal<Option<HyprlandKeyboardLayouts>>,
}

impl Hyprland {
  /// Switches to the workspace `target`, as Hyprland names it: a number
  /// such as `2`, or `name:web`. Hyprland reads a dispatch as Lua when its
  /// config is Lua, as `hyprland.lua` can be from 0.55 on and always is
  /// from 0.57 on, and as `workspace 2` otherwise. So the first call asks
  /// Hyprland's status, and switches wait for its answer. Under Lua
  /// `target` goes as a quoted Lua string, so no name runs as code; in the
  /// old syntax it goes as it is, so a target with whitespace or a control
  /// character is logged and not sent. Hyprland's refusal is logged.
  pub fn focus_workspace(&self, target: &str) {
    self.typed(Typed::Focus(target.to_owned()));
  }

  /// Switches to the open workspace `delta` places on by number, on any
  /// monitor, as Hyprland's `e+1` and `e-1` do: 1 is the next, -1 the one
  /// before. 0 does nothing.
  pub fn focus_relative_workspace(&self, delta: i32) {
    if delta != 0 {
      self.typed(Typed::Focus(format!("e{delta:+}")));
    }
  }

  /// Runs `command` through Hyprland's `exec`, which hands it to a shell,
  /// so the compositor's window rules apply to what it opens. It is sent as [`focus_workspace`](Self::focus_workspace)'s
  /// target is: as a Lua string under Lua, and as it is in the old
  /// syntax, where a control character is logged and not sent.
  pub fn exec(&self, command: &str) {
    self.typed(Typed::Exec(command.to_owned()));
  }

  /// Ends the Hyprland session.
  pub fn exit(&self) {
    self.typed(Typed::Exit);
  }

  /// Closes the focused window, as `killactive` does.
  pub fn close_window(&self) {
    self.typed(Typed::CloseWindow);
  }

  /// Moves the focused window to the workspace `target`, named as
  /// [`focus_workspace`](Self::focus_workspace) takes it, and follows it.
  pub fn move_to_workspace(&self, target: &str) {
    self.typed(Typed::MoveToWorkspace(target.to_owned()));
  }

  /// Shows or hides the special workspace `name`, such as `magic`,
  /// without its `special:` prefix; `None` is the unnamed one,
  /// `special:special`.
  pub fn toggle_special_workspace(&self, name: Option<&str>) {
    self.typed(Typed::ToggleSpecial(name.map(str::to_owned)));
  }

  /// Makes the focused window fullscreen, or ends its fullscreen.
  pub fn toggle_fullscreen(&self) {
    self.typed(Typed::Fullscreen);
  }

  /// Floats the focused window, or tiles it again.
  pub fn toggle_floating(&self) {
    self.typed(Typed::Floating);
  }

  /// Focuses the window at `address`, a [`HyprlandToplevel::address`]
  /// such as `0x55d1c0a3b2f0`, switching to its workspace, as a window
  /// switcher does. Anything but `0x` and 1 to 16 hex digits is logged
  /// and not sent, so no address says more than a window. It speaks to
  /// Hyprland alone; [`Niri::focus_window`](crate::Niri::focus_window)
  /// takes niri's ids, and elsewhere, Sway included, a config focuses a
  /// window from `cx.toplevels()` with its `activate(id)`.
  ///
  /// Hyprland refuses the focus while a layer surface holds the keyboard
  /// exclusively and gives it back to the old window once that surface
  /// lets go. This goes over Hyprland's socket, which can be read before
  /// the shell's Wayland requests, so a switcher holding the keyboard
  /// focuses its pick with `cx.toplevels().activate(id)` instead, which
  /// waits for the switcher to let go.
  pub fn focus_window(&self, address: &str) {
    let hex = address.strip_prefix("0x").unwrap_or_default();
    if !(1..=16).contains(&hex.len()) || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
      return tracing::warn!(
        address,
        "this isn't a Hyprland window address, so it isn't focused"
      );
    }
    self.typed(Typed::FocusWindow(address.to_owned()));
  }

  fn typed(&self, command: Typed) {
    match &self.service {
      Some(service) => service.typed(command),
      None => tracing::warn!(?command, "no Hyprland to dispatch to"),
    }
  }

  /// Sends Hyprland `dispatch command`, as `hyprctl dispatch` does, on a
  /// connection of its own, and never waits for it. Hyprland's refusal is
  /// logged, and so is a command over 8 KiB, which isn't sent.
  ///
  /// The text goes unchanged, so it must be in the syntax this Hyprland
  /// reads. When its config is Lua, as `hyprland.lua` can be from 0.55 on
  /// and always is from 0.57 on, `command` is a Lua expression that
  /// Hyprland runs inside the compositor, such as
  /// `hl.dsp.focus({ workspace = "2" })`. Otherwise it is a dispatcher and
  /// its arguments, such as `workspace 2`. Either way, never put outside
  /// text, such as a window's title or class or a workspace's name, into
  /// it: under Lua what it says would run. The typed helpers, such as
  /// [`focus_workspace`](Self::focus_workspace) and [`exec`](Self::exec),
  /// are the portable way: they speak whichever syntax Hyprland reads and
  /// quote what they are given.
  pub fn dispatch(&self, command: &str) {
    match &self.service {
      Some(service) => service.dispatch(command),
      None => tracing::warn!(command, "no Hyprland to dispatch to"),
    }
  }

  /// Calls `handler` with every event Hyprland sends, as Quickshell's
  /// `rawEvent`, until the context `cx.hyprland()` was called on goes.
  /// The lists follow once Hyprland answers the reads an event starts,
  /// after `handler` runs.
  ///
  /// It runs on the main thread. If it panics, that is logged with the
  /// event and where `on_event` was called, and it isn't called again.
  ///
  /// Called on a handle whose context went, it logs that and does
  /// nothing.
  #[track_caller]
  pub fn on_event(&self, handler: impl Fn(&HyprlandEvent) + 'static) {
    let at = Location::caller();
    if self.owner.is_disposed() {
      return tracing::warn!(
        "Hyprland on_event (called at {at}) on a context that is gone does nothing"
      );
    }
    if let Some(service) = &self.service {
      let id = service.add_handler(Rc::new(handler), at);
      self.owner.signal(Unregister(Rc::clone(service), id));
    }
  }
  /// Every workspace, numbered ones by number after the named ones.
  /// Empty while Hyprland isn't connected.
  pub fn workspaces(&self) -> ReadSignal<Vec<HyprlandWorkspace>> {
    self.workspaces
  }

  /// The workspaces on the monitor `monitor`, such as `DP-1`, special ones
  /// included, in [`workspaces`](Self::workspaces)' order, for a bar on
  /// that output. It lives as long as the context `cx.hyprland()` was
  /// called on.
  pub fn workspaces_on(&self, monitor: &str) -> Memo<Vec<HyprlandWorkspace>> {
    let (workspaces, monitor) = (self.workspaces, monitor.to_owned());
    self.owner.memo(move || {
      let all = workspaces.get();
      all
        .into_iter()
        .filter(|workspace| workspace.monitor == monitor)
        .collect()
    })
  }

  /// The main keyboard's layouts, read from `j/devices` on the first call
  /// and again on each `activelayout` and `configreloaded` event. `None`
  /// until Hyprland answers, and with no keyboard.
  pub fn keyboard_layouts(&self) -> ReadSignal<Option<HyprlandKeyboardLayouts>> {
    if let Some(service) = &self.service {
      let mut state = service.state.borrow_mut();
      if let Some(state) = state.as_mut()
        && state.devices_version.is_none()
      {
        state.devices_version = Some(0);
        service.read_devices(state);
      }
    }
    self.keyboard_layouts
  }

  /// Switches the main keyboard to its next layout, after the last to the
  /// first, as `hyprctl switchxkblayout current next` does. Hyprland's
  /// refusal is logged.
  pub fn next_keyboard_layout(&self) {
    self.request(String::from("switchxkblayout current next"));
  }

  /// Switches the main keyboard to the layout at `index` in
  /// [`HyprlandKeyboardLayouts::layouts`]. Hyprland refuses one out of
  /// range, and that is logged.
  pub fn set_keyboard_layout(&self, index: u32) {
    self.request(format!("switchxkblayout current {index}"));
  }

  fn request(&self, request: String) {
    match &self.service {
      Some(service) => service.command(request),
      None => tracing::warn!(request, "no Hyprland to send it to"),
    }
  }

  /// Every monitor, in Hyprland's order.
  pub fn monitors(&self) -> ReadSignal<Vec<HyprlandMonitor>> {
    self.monitors
  }

  /// Every mapped window, in Hyprland's order.
  pub fn toplevels(&self) -> ReadSignal<Vec<HyprlandToplevel>> {
    self.toplevels
  }

  /// Reads the window list again, as Quickshell's
  /// `Hyprland.refreshToplevels()`: Hyprland sends no event when a window
  /// is resized or moved, so [`toplevels`](Self::toplevels) and the
  /// `rect`s of `cx.toplevels()` keep the last sizes they read until a
  /// refresh or another event. The answer shows once it comes; asked
  /// while a read is out, the list is read once more after it.
  pub fn refresh_toplevels(&self) {
    if let Some(service) = &self.service {
      service.refresh(Query::Clients);
    }
  }

  /// The current named keybind submap. `None` is the default submap or
  /// an unknown state. Older Hyprland versions may only report changes.
  pub fn submap(&self) -> ReadSignal<Option<String>> {
    if let Some(service) = &self.service {
      let mut state = service.state.borrow_mut();
      if let Some(state) = state.as_mut()
        && state.submap_version.is_none()
      {
        state.submap_version = Some(0);
        service.read_submap(state);
      }
    }
    self.submap
  }
}

/// `cx.hyprland()`.
pub(crate) fn hyprland(cx: &Cx) -> Hyprland {
  let Some(service) = cx.service::<Service>() else {
    static LOGGED: Once = Once::new();
    LOGGED.call_once(|| {
      tracing::warn!("cx.hyprland() needs the services the shell provides; it shows nothing");
    });
    return Hyprland {
      service: None,
      owner: cx.owner(),
      workspaces: cx.signal(Vec::new()).read_only(),
      monitors: cx.signal(Vec::new()).read_only(),
      toplevels: cx.signal(Vec::new()).read_only(),
      submap: cx.signal(None).read_only(),
      keyboard_layouts: cx.signal(None).read_only(),
    };
  };
  service.start();
  let (workspaces, monitors, toplevels, submap, keyboard_layouts) = {
    let state = service.state.borrow();
    let state = state.as_ref().expect("invariant: started above");
    (
      state.workspaces,
      state.monitors,
      state.toplevels,
      state.submap,
      state.keyboard_layouts,
    )
  };
  Hyprland {
    service: Some(service),
    owner: cx.owner(),
    workspaces: workspaces.read_only(),
    monitors: monitors.read_only(),
    toplevels: toplevels.read_only(),
    submap: submap.read_only(),
    keyboard_layouts: keyboard_layouts.read_only(),
  }
}

/// A list read whole with one request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Query {
  Workspaces,
  Monitors,
  Clients,
  ActiveWindow,
}

impl Query {
  const ALL: [Query; 4] = [
    Query::Workspaces,
    Query::Monitors,
    Query::Clients,
    Query::ActiveWindow,
  ];

  fn command(self) -> &'static str {
    match self {
      Query::Workspaces => "j/workspaces",
      Query::Monitors => "j/monitors",
      Query::Clients => "j/clients",
      Query::ActiveWindow => "j/activewindow",
    }
  }

  /// What reads again after the event `name`. Hyprland sends an event's
  /// two versions together, and both count, for a Hyprland that lacks
  /// one.
  fn after(name: &str) -> &'static [Query] {
    use Query::{ActiveWindow, Clients, Monitors, Workspaces};
    match name.strip_suffix("v2").unwrap_or(name) {
      "workspace" | "focusedmon" | "createworkspace" | "destroyworkspace" | "activespecial" => {
        &[Workspaces, Monitors]
      }
      // Windows name their workspace and monitor too.
      "moveworkspace" | "renameworkspace" | "changeworkspaceid" | "monitoradded"
      | "monitorremoved" | "configreloaded" => &[Workspaces, Monitors, Clients],
      "openwindow" | "closewindow" | "movewindow" => &[Workspaces, Clients],
      // A group's change hides or shows its tabs.
      "windowtitle" | "changefloatingmode" | "fullscreen" | "togglegroup" | "moveintogroup"
      | "moveoutofgroup" => &[Clients],
      // A focused window's new class comes only as `activewindow`.
      "activewindow" => &[Clients, ActiveWindow],
      _ => &[],
    }
  }
}

/// Where the reading of one list stands.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reading {
  Idle,
  Busy,
  /// Busy, and an event came meanwhile, which the answer may predate, so
  /// it reads again when done.
  Stale,
}

/// The one Hyprland connection of a shell, started on first use.
pub(crate) struct Service {
  shared: Rc<Shared>,
  state: RefCell<Option<State>>,
}

struct State {
  workspaces: Signal<Vec<HyprlandWorkspace>>,
  monitors: Signal<Vec<HyprlandMonitor>>,
  toplevels: Signal<Vec<HyprlandToplevel>>,
  submap: Signal<Option<String>>,
  /// Starts with the first watch. An event invalidates earlier replies.
  submap_version: Option<u64>,
  keyboard_layouts: Signal<Option<HyprlandKeyboardLayouts>>,
  /// Starts with the first `keyboard_layouts()`; each read takes the next,
  /// so only the latest read's reply shows.
  devices_version: Option<u64>,
  /// The event socket, while it is open.
  events: Option<Events>,
  /// By [`Query`].
  reading: [Reading; 4],
  /// By [`Query`], the burst a list's read in flight was started for, if
  /// one was: a show waits for the rest of it. A read again after a later
  /// event belongs to none, so no list that keeps reading holds the others.
  burst_of: [Option<u64>; 4],
  /// The bursts whose reads aren't all answered.
  bursts: Vec<Burst>,
  next_burst: u64,
  /// Requests waiting for their reply.
  requests: Vec<Request>,
  next_request: u64,
  /// Whether a request that couldn't connect was logged, so a missing
  /// request socket logs once.
  request_failure_logged: bool,
  raw: Raw,
  /// The windows that asked for attention since they were last focused,
  /// by address, as only events say.
  urgent: HashSet<String>,
  /// What `on_event` was given, in the order it was.
  handlers: Vec<Handler>,
  next_handler: u64,
  /// Whether Hyprland reads a dispatch as Lua, as it does when its config
  /// is, once `j/status` said.
  lua: Option<bool>,
  /// Whether `j/status` was asked and not answered yet.
  status_asked: bool,
  /// The typed commands given before the syntax was known.
  waiting: Vec<Typed>,
  /// Requests waiting for fewer than [`MAX_IN_FLIGHT`] to be out.
  queued: VecDeque<(Asked, String)>,
  /// The timer that tries the queue again, while another program's
  /// backlog holds it up and none of the shell's requests is out.
  retry: Option<RegistrationToken>,
  /// How long the next retry waits.
  retry_wait: Duration,
  /// The urgent windows from before the event socket was connected
  /// again, which the events Hyprland dropped may have focused or closed.
  recheck: Option<Recheck>,
  /// Whether the event socket was connected again since its last event.
  reconnected: bool,
}

/// The reads one batch of events, or a connect, started.
struct Burst {
  id: u64,
  started: usize,
  /// How many aren't answered yet.
  out: usize,
}

/// Urgency to check against the first window list and focused window
/// read after a reconnect.
struct Recheck {
  urgent: HashSet<String>,
  /// The first request sent after the reconnect: earlier ones' answers
  /// predate it.
  from: u64,
  windows: bool,
  active: bool,
}

/// What became of a request [`Service::send`] tried.
enum Sent {
  Out,
  /// Hyprland's backlog is full, so it waits.
  Full,
  Failed,
}

/// What a request asks Hyprland.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Asked {
  List(Query),
  Submap(u64),
  Devices(u64),
  Status,
  Dispatch,
}

/// A config's raw-event handler.
#[derive(Clone)]
struct Handler {
  id: u64,
  /// Where `on_event` was called, for the log if it panics.
  at: &'static Location<'static>,
  handler: Rc<dyn Fn(&HyprlandEvent)>,
}

/// Drops a handler when the context it was given in goes.
struct Unregister(Rc<Service>, u64);

impl Drop for Unregister {
  fn drop(&mut self) {
    let handler = self.0.remove_handler(self.1);
    // Dropped outside the borrow: the handler may hold a `Hyprland`.
    drop(handler);
  }
}

/// What Hyprland last said, the lists are built from.
#[derive(Default)]
struct Raw {
  workspaces: Vec<RawWorkspace>,
  monitors: Vec<RawMonitor>,
  windows: Vec<RawWindow>,
  /// The focused window's address.
  active: Option<String>,
}

struct Events {
  stream: UnixStream,
  reader: RegistrationToken,
  lines: Lines,
}

struct Request {
  id: u64,
  asked: Asked,
  stream: UnixStream,
  reader: RegistrationToken,
  reply: Vec<u8>,
}

impl Service {
  pub(crate) fn new(shared: Rc<Shared>) -> Service {
    Service {
      shared,
      state: RefCell::new(None),
    }
  }

  /// Connects to Hyprland on the first ask.
  fn start(self: &Rc<Self>) {
    if self.state.borrow().is_none() {
      let root = &self.shared.root;
      *self.state.borrow_mut() = Some(State {
        workspaces: root.signal(Vec::new()),
        monitors: root.signal(Vec::new()),
        toplevels: root.signal(Vec::new()),
        submap: root.signal(None),
        submap_version: None,
        keyboard_layouts: root.signal(None),
        devices_version: None,
        events: None,
        reading: [Reading::Idle; 4],
        burst_of: [None; 4],
        bursts: Vec::new(),
        next_burst: 0,
        requests: Vec::new(),
        next_request: 0,
        request_failure_logged: false,
        raw: Raw::default(),
        urgent: HashSet::new(),
        handlers: Vec::new(),
        next_handler: 0,
        lua: None,
        status_asked: false,
        waiting: Vec::new(),
        queued: VecDeque::new(),
        retry: None,
        retry_wait: RETRY,
        reconnected: false,
        recheck: None,
      });
      match &self.shared.config.hyprland {
        None => tracing::info!(
          "HYPRLAND_INSTANCE_SIGNATURE or XDG_RUNTIME_DIR is unset, so there is no Hyprland to show"
        ),
        Some(dir) => {
          self.connect(dir);
        }
      }
    }
  }

  /// Opens the event socket, then reads every list, so no change between
  /// the two goes unseen. A failure is logged and never retried, so a
  /// stale signature never wakes the shell. `false` if it failed.
  fn connect(self: &Rc<Self>, dir: &Path) -> bool {
    let Some(event_loop) = self.shared.event_loop() else {
      return false;
    };
    let path = dir.join(".socket2.sock");
    let opened = open(&path).and_then(|stream| {
      let fd = stream.as_fd().try_clone_to_owned()?;
      Ok((stream, fd))
    });
    let (stream, fd) = match opened {
      Ok(opened) => opened,
      Err(error) => {
        let path = path.display();
        tracing::warn!(%path, %error, "can't connect to Hyprland, so its lists stay empty");
        return false;
      }
    };
    let service = Rc::clone(self);
    let read = Box::new(move || service.on_events());
    let Some(reader) = event_loop.insert_fd(fd, Interest::READ, read) else {
      return false;
    };
    let mut state = self.state.borrow_mut();
    let state = state
      .as_mut()
      .expect("invariant: started before connecting");
    state.events = Some(Events {
      stream,
      reader,
      lines: Lines::default(),
    });
    let burst = state.burst();
    for query in Query::ALL {
      self.read(state, query, burst);
    }
    self.read_submap(state);
    self.read_devices(state);
    true
  }

  /// Reads `j/devices` again for the keyboard layouts, once watched,
  /// dropping a read of it still queued.
  fn read_devices(self: &Rc<Self>, state: &mut State) {
    if let Some(version) = &mut state.devices_version
      && state.events.is_some()
    {
      *version += 1;
      let asked = Asked::Devices(*version);
      state
        .queued
        .retain(|(asked, _)| !matches!(asked, Asked::Devices(_)));
      self.request(state, "j/devices", asked);
    }
  }

  fn read_submap(self: &Rc<Self>, state: &mut State) {
    if let Some(version) = &mut state.submap_version
      && state.events.is_some()
    {
      *version += 1;
      let asked = Asked::Submap(*version);
      state
        .queued
        .retain(|(asked, _)| !matches!(asked, Asked::Submap(_)));
      self.request(state, "submap", asked);
    }
  }

  /// Reads `query`'s list, or once more after the read under way.
  fn read(self: &Rc<Self>, state: &mut State, query: Query, burst: u64) {
    let reading = &mut state.reading[query as usize];
    if *reading != Reading::Idle {
      *reading = Reading::Stale;
      return;
    }
    *reading = Reading::Busy;
    state.burst_of[query as usize] = Some(burst);
    match state.bursts.iter_mut().find(|open| open.id == burst) {
      Some(open) => {
        open.started += 1;
        open.out += 1;
      }
      None => state.bursts.push(Burst {
        id: burst,
        started: 1,
        out: 1,
      }),
    }
    self.request(state, query.command(), Asked::List(query));
  }

  /// Reads `query`'s list again, as an event that changes it does.
  fn refresh(self: &Rc<Self>, query: Query) {
    let mut state = self.state.borrow_mut();
    let state = state.as_mut().expect("invariant: started by cx.hyprland()");
    let burst = state.burst();
    self.read(state, query, burst);
  }

  fn dispatch(self: &Rc<Self>, command: &str) {
    self.command(format!("dispatch {command}"));
  }

  /// Sends `request`, such as `dispatch exit`, sharing the queue of
  /// [`MAX_DISPATCHES`], and logs any reply but `ok`.
  fn command(self: &Rc<Self>, request: String) {
    let command = request.as_str();
    if request.len() > MAX_REQUEST {
      return tracing::warn!("a request over 8 KiB is too long to send");
    }
    let mut state = self.state.borrow_mut();
    let state = state.as_mut().expect("invariant: started by cx.hyprland()");
    let sent = state.requests.iter().map(|request| request.asked);
    let waiting = sent.chain(state.queued.iter().map(|(asked, _)| *asked));
    if waiting.filter(|asked| *asked == Asked::Dispatch).count() >= MAX_DISPATCHES {
      return tracing::warn!(
        command,
        "64 dispatches wait for Hyprland, so this one isn't sent"
      );
    }
    if self.shared.config.hyprland.is_none() {
      return tracing::warn!(command, "no Hyprland to dispatch to");
    }
    self.request(state, &request, Asked::Dispatch);
  }

  fn typed(self: &Rc<Self>, command: Typed) {
    if self.shared.config.hyprland.is_none() {
      return tracing::warn!(?command, "no Hyprland to dispatch to");
    }
    let mut guard = self.state.borrow_mut();
    let state = guard.as_mut().expect("invariant: started by cx.hyprland()");
    if let Some(lua) = state.lua {
      drop(guard);
      return self.send_typed(lua, &command);
    }
    if state.waiting.len() >= MAX_DISPATCHES {
      return tracing::warn!(
        ?command,
        "64 commands wait for Hyprland's status, so this one isn't sent"
      );
    }
    state.waiting.push(command);
    if !state.status_asked {
      state.status_asked = true;
      self.request(state, "j/status", Asked::Status);
    }
  }

  /// Dispatches `command` in the syntax Hyprland reads.
  fn send_typed(self: &Rc<Self>, lua: bool, command: &Typed) {
    if let Some(text) = command.text(lua) {
      self.dispatch(&text);
    }
  }

  /// Sends `command` on a connection of its own, after what waits. At
  /// most [`MAX_IN_FLIGHT`] are out, and a connect never waits: while
  /// Hyprland's backlog is full, the rest wait for a request to end or
  /// another to be made.
  fn request(self: &Rc<Self>, state: &mut State, command: &str, asked: Asked) {
    state.queued.push_back((asked, command.to_owned()));
    self.send_queued(state);
  }

  /// Sends what waits, while fewer than [`MAX_IN_FLIGHT`] requests are
  /// out and Hyprland's backlog has room.
  fn send_queued(self: &Rc<Self>, state: &mut State) {
    while state.requests.len() < MAX_IN_FLIGHT {
      let Some((asked, command)) = state.queued.pop_front() else {
        return;
      };
      match self.send(state, &command, asked) {
        Sent::Out => state.retry_wait = RETRY,
        Sent::Full => {
          state.queued.push_front((asked, command));
          return self.retry_later(state);
        }
        Sent::Failed => match asked {
          Asked::List(query) => {
            state.reading[query as usize] = Reading::Idle;
            state.answered(query);
          }
          Asked::Status => {
            // The commands waiting for it go, as a dispatch would.
            state.status_asked = false;
            state.waiting.clear();
          }
          Asked::Dispatch | Asked::Submap(_) | Asked::Devices(_) => {}
        },
      }
    }
  }

  /// Tries the queue again after [`RETRY`], on a one-shot timer, when no
  /// request of the shell's is out to end and try it sooner.
  fn retry_later(self: &Rc<Self>, state: &mut State) {
    if !state.requests.is_empty() || state.retry.is_some() {
      return;
    }
    let Some(event_loop) = self.shared.event_loop() else {
      return;
    };
    let service = Rc::clone(self);
    let retry = Box::new(move || {
      // Gone with this call, so nothing removes it again.
      if let Some(state) = service.state.borrow_mut().as_mut() {
        state.retry = None;
      }
      if !service.alive() {
        service.close();
      } else if let Some(state) = service.state.borrow_mut().as_mut() {
        service.send_queued(state);
      }
      TimeoutAction::Drop
    });
    state.retry = event_loop.insert_timer(Instant::now() + state.retry_wait, retry);
    state.retry_wait = (state.retry_wait * 2).min(MAX_RETRY);
  }

  /// Connects and sends `command`. `Failed`, logged once, if Hyprland
  /// can't be reached.
  fn send(self: &Rc<Self>, state: &mut State, command: &str, asked: Asked) -> Sent {
    let (Some(dir), Some(event_loop)) = (&self.shared.config.hyprland, self.shared.event_loop())
    else {
      return Sent::Failed;
    };
    let path = dir.join(".socket.sock");
    let command = command.as_bytes();
    let opened = open(&path).and_then(|mut stream| {
      // One write: Hyprland takes what has arrived as the whole request.
      send(&mut stream, command)?;
      // Hyprland 0.56 and older read until a short read or the end.
      stream.shutdown(Shutdown::Write)?;
      let fd = stream.as_fd().try_clone_to_owned()?;
      Ok((stream, fd))
    });
    let (stream, fd) = match opened {
      Ok(opened) => opened,
      Err(error) if error.kind() == ErrorKind::WouldBlock => return Sent::Full,
      Err(error) => {
        if !std::mem::replace(&mut state.request_failure_logged, true) {
          let path = path.display();
          tracing::warn!(%path, %error, "can't send Hyprland a request");
        }
        return Sent::Failed;
      }
    };
    state.request_failure_logged = false;
    let id = state.next_request;
    state.next_request += 1;
    let service = Rc::clone(self);
    let read = Box::new(move || service.on_reply(id));
    let Some(reader) = event_loop.insert_fd(fd, Interest::READ, read) else {
      return Sent::Failed;
    };
    state.requests.push(Request {
      id,
      asked,
      stream,
      reader,
      reply: Vec::new(),
    });
    Sent::Out
  }

  /// Whether the lists are still there: their owner, the root, isn't
  /// disposed.
  fn alive(&self) -> bool {
    let state = self.state.borrow();
    let alive = state
      .as_ref()
      .and_then(|state| state.workspaces.try_with(|_| ()));
    alive.is_some()
  }

  /// Reads what came on the event socket, and reads again what the
  /// events changed.
  fn on_events(self: &Rc<Self>) {
    if !self.alive() {
      return self.close();
    }
    let mut chunk = [0; 64 * 1024];
    let mut guard = self.state.borrow_mut();
    let state = guard
      .as_mut()
      .expect("invariant: started before connecting");
    let Some(events) = state.events.as_mut() else {
      return;
    };
    let lines = match events.stream.read(&mut chunk) {
      Ok(0) => return self.closed(guard, "Hyprland closed its event socket"),
      Ok(read) => events
        .lines
        .push(&chunk[..read], &"Hyprland's event socket"),
      Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {
        return;
      }
      Err(error) => return self.closed(guard, &error.to_string()),
    };
    if !lines.is_empty() {
      state.reconnected = false;
    }
    // A burst of events reads each list once.
    let mut stale = [false; 4];
    let mut events = Vec::new();
    let mut urgency = false;
    for line in lines {
      let Some((name, data)) = line.split_once(">>") else {
        let line = cut(line);
        tracing::warn!(line, "a line from Hyprland's event socket without `>>`");
        continue;
      };
      for &query in Query::after(name) {
        stale[query as usize] = true;
      }
      if matches!(name, "activelayout" | "configreloaded") {
        self.read_devices(state);
      }
      if name == "submap" {
        if data.chars().any(char::is_control) {
          tracing::warn!("Hyprland's submap event contains a control character");
        } else {
          if let Some(version) = &mut state.submap_version {
            *version += 1;
          }
          let submap = (!data.is_empty()).then(|| cut(data.to_owned()));
          set_changed(state.submap, submap);
        }
      }
      // Events name a window without JSON's `0x`.
      let address = || format!("0x{data}");
      urgency |= match name {
        "urgent" => state.urgent.len() < MAX_LIST && state.urgent.insert(address()),
        // Focus ends a window's urgency, as in Hyprland.
        "activewindowv2" | "closewindow" => state.urgent.remove(&address()),
        _ => false,
      };
      events.push(HyprlandEvent {
        name: cut(name.to_owned()),
        data: cut(data.to_owned()),
      });
    }
    if urgency {
      state.show();
    }
    let burst = state.burst();
    for query in Query::ALL
      .into_iter()
      .filter(|&query| stale[query as usize])
    {
      self.read(state, query, burst);
    }
    drop(guard);
    for event in events {
      self.deliver(&event);
    }
  }

  /// Calls each raw-event handler with `event`, with nothing borrowed.
  fn deliver(&self, event: &HyprlandEvent) {
    let handlers = match self.state.borrow().as_ref() {
      Some(state) => state.handlers.clone(),
      None => return,
    };
    for Handler { id, at, handler } in handlers {
      let registered = self
        .state
        .borrow()
        .as_ref()
        .is_some_and(|state| state.handlers.iter().any(|handler| handler.id == id));
      if !registered {
        // An earlier handler's context went.
        continue;
      }
      if let Err(payload) = panic::catch_unwind(AssertUnwindSafe(|| handler(event))) {
        let message = panic_message(payload.as_ref());
        let name = &event.name;
        tracing::error!("Hyprland on_event (called at {at}) panicked on {name}: {message}");
        drop(self.remove_handler(id));
      }
    }
  }

  fn add_handler(
    &self,
    handler: Rc<dyn Fn(&HyprlandEvent)>,
    at: &'static Location<'static>,
  ) -> u64 {
    let mut state = self.state.borrow_mut();
    let state = state.as_mut().expect("invariant: started by cx.hyprland()");
    let id = state.next_handler;
    state.next_handler += 1;
    state.handlers.push(Handler { id, at, handler });
    id
  }

  /// Takes out the handler `id`, for the caller to drop once nothing is
  /// borrowed.
  fn remove_handler(&self, id: u64) -> Option<Handler> {
    let mut state = self.state.borrow_mut();
    let handlers = &mut state.as_mut()?.handlers;
    let at = handlers.iter().position(|handler| handler.id == id)?;
    Some(handlers.remove(at))
  }

  /// Reads what came of a reply, and acts on it once Hyprland closed the
  /// connection.
  fn on_reply(self: &Rc<Self>, id: u64) {
    if !self.alive() {
      return self.close();
    }
    let mut chunk = [0; 64 * 1024];
    let mut guard = self.state.borrow_mut();
    let state = guard.as_mut().expect("invariant: started before reading");
    let Some(at) = state.requests.iter().position(|request| request.id == id) else {
      return;
    };
    let request = &mut state.requests[at];
    let failed = match request.stream.read(&mut chunk) {
      Ok(0) => None,
      Ok(read) if request.reply.len() + read > MAX_REPLY => Some(String::from("over 8 MiB")),
      Ok(read) => return request.reply.extend_from_slice(&chunk[..read]),
      Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {
        return;
      }
      Err(error) => Some(error.to_string()),
    };
    let request = state.requests.remove(at);
    if let Some(event_loop) = self.shared.event_loop() {
      event_loop.remove(request.reader);
    }
    self.send_queued(state);
    let query = match request.asked {
      Asked::List(query) => query,
      Asked::Submap(version) => {
        if state.submap_version != Some(version) {
          return;
        }
        let reply = std::str::from_utf8(&request.reply)
          .ok()
          .map(|text| text.strip_suffix('\n').unwrap_or(text));
        match reply {
          Some(text) if failed.is_none() && !text.chars().any(char::is_control) => {
            if text == "unknown request" {
              tracing::debug!("Hyprland can only report submap changes");
              set_changed(state.submap, None);
            } else {
              let name = (!matches!(text, "" | "default")).then(|| cut(text.to_owned()));
              set_changed(state.submap, name);
            }
          }
          _ => tracing::warn!(failed, "Hyprland's submap reply was dropped"),
        }
        return;
      }
      Asked::Devices(version) => {
        if state.devices_version != Some(version) {
          return;
        }
        match failed.map_or_else(|| keyboard_layouts(&request.reply), Err) {
          Ok(layouts) => set_changed(state.keyboard_layouts, layouts),
          Err(why) => tracing::warn!(why, "Hyprland's keyboard list was dropped"),
        }
        return;
      }
      Asked::Dispatch => {
        let reply = String::from_utf8_lossy(&request.reply);
        if failed.is_some() || reply.trim() != "ok" {
          let reply = cut(reply.into_owned());
          tracing::warn!(reply, failed, "Hyprland refused a command");
        }
        return;
      }
      Asked::Status => {
        state.status_asked = false;
        let lua = failed
          .is_none()
          .then(|| reads_lua(&request.reply))
          .flatten();
        if lua.is_none() {
          let reply = cut(String::from_utf8_lossy(&request.reply).into_owned());
          tracing::warn!(
            reply,
            failed,
            "Hyprland's status names no config; dispatching in the old syntax"
          );
        }
        let lua = lua.unwrap_or(false);
        state.lua = Some(lua);
        let waiting = std::mem::take(&mut state.waiting);
        drop(guard);
        for command in waiting {
          self.send_typed(lua, &command);
        }
        return;
      }
    };
    match failed {
      Some(why) => {
        tracing::warn!(
          command = query.command(),
          why,
          "Hyprland's reply was dropped"
        );
      }
      None => {
        state.raw.apply(query, &request.reply);
        state.recheck(query, request.id);
      }
    }
    state.answered(query);
    if state.reading[query as usize] == Reading::Stale {
      // For a later event, so no show waits for it.
      state.reading[query as usize] = Reading::Busy;
      self.request(state, query.command(), Asked::List(query));
    } else {
      state.reading[query as usize] = Reading::Idle;
    }
    state.show();
  }

  /// The event socket closed for `why`. Hyprland closes a client that
  /// falls 64 events behind and runs on, so while its socket is there,
  /// this connects once again and reads every list, keeping them
  /// meanwhile. A connection that closes again before an event came is
  /// lost.
  fn closed(self: &Rc<Self>, mut guard: RefMut<'_, Option<State>>, why: &str) {
    let state = guard
      .as_mut()
      .expect("invariant: started before connecting");
    let dir = self.shared.config.hyprland.as_deref();
    let Some(dir) = dir.filter(|dir| !state.reconnected && dir.join(".socket2.sock").exists())
    else {
      return self.lost(state, why);
    };
    tracing::warn!(why, "Hyprland closed its event socket; connecting again");
    state.reconnected = true;
    state.recheck = Some(Recheck {
      urgent: state.urgent.clone(),
      from: state.next_request,
      windows: false,
      active: false,
    });
    if let (Some(events), Some(event_loop)) = (state.events.take(), self.shared.event_loop()) {
      event_loop.remove(events.reader);
    }
    drop(guard);
    if !self.connect(dir)
      && let Some(state) = self.state.borrow_mut().as_mut()
    {
      self.lost(state, "Hyprland's event socket can't be reached again");
    }
  }

  /// Drops every connection and empties the lists. Hyprland doesn't
  /// come back under the same signature, so nothing reconnects.
  fn lost(&self, state: &mut State, why: &str) {
    tracing::warn!(why, "lost Hyprland; its lists are empty");
    self.drop_connections(state);
    state.raw = Raw::default();
    state.urgent.clear();
    state.show();
    set_changed(state.submap, None);
    set_changed(state.keyboard_layouts, None);
  }

  /// Closes every connection for good, once the lists are gone.
  fn close(&self) {
    if let Some(state) = self.state.borrow_mut().as_mut() {
      self.drop_connections(state);
    }
  }

  fn drop_connections(&self, state: &mut State) {
    let events = state.events.take();
    let requests = std::mem::take(&mut state.requests);
    state.reading = [Reading::Idle; 4];
    state.burst_of = [None; 4];
    state.bursts.clear();
    state.queued.clear();
    let retry = state.retry.take();
    state.retry_wait = RETRY;
    state.status_asked = false;
    state.waiting.clear();
    let Some(event_loop) = self.shared.event_loop() else {
      return;
    };
    let readers = events.map(|events| events.reader).into_iter().chain(retry);
    for reader in readers.chain(requests.into_iter().map(|request| request.reader)) {
      event_loop.remove(reader);
    }
  }
}

impl State {
  /// After a reconnect, ends the urgency of a window from before it that
  /// `query`'s answer, to the request `id`, says was focused or closed.
  fn recheck(&mut self, query: Query, id: u64) {
    let State {
      recheck,
      urgent,
      raw,
      ..
    } = self;
    let Some(check) = recheck.as_mut().filter(|check| id >= check.from) else {
      return;
    };
    match query {
      Query::Clients => {
        let listed: HashSet<&str> = raw
          .windows
          .iter()
          .map(|window| window.address.as_str())
          .collect();
        for address in check
          .urgent
          .iter()
          .filter(|address| !listed.contains(address.as_str()))
        {
          urgent.remove(address);
        }
        check.windows = true;
      }
      Query::ActiveWindow => {
        if let Some(active) = raw
          .active
          .as_ref()
          .filter(|active| check.urgent.contains(*active))
        {
          urgent.remove(active);
        }
        check.active = true;
      }
      Query::Workspaces | Query::Monitors => return,
    }
    if check.windows && check.active {
      *recheck = None;
    }
  }

  /// A new burst of reads.
  fn burst(&mut self) -> u64 {
    self.next_burst += 1;
    self.next_burst
  }

  /// `query`'s read for a burst, if it was one, is answered.
  fn answered(&mut self, query: Query) {
    let Some(id) = self.burst_of[query as usize].take() else {
      return;
    };
    if let Some(at) = self.bursts.iter().position(|open| open.id == id) {
      self.bursts[at].out -= 1;
      if self.bursts[at].out == 0 {
        self.bursts.remove(at);
      }
    }
  }

  /// Builds the lists from what Hyprland last said, and sets each that
  /// changed. Nothing shows while a burst has some reads answered and
  /// others not, so a frame never mixes one list's answer to an event
  /// with another's from before it.
  fn show(&self) {
    if self.bursts.iter().any(|open| open.out < open.started) {
      return;
    }
    let raw = &self.raw;
    let focused = raw.monitors.iter().find(|monitor| monitor.focused);
    let urgent: Vec<_> = raw
      .windows
      .iter()
      .filter(|window| self.urgent.contains(&window.address))
      .map(|window| &window.workspace)
      .collect();
    let mut workspaces: Vec<_> = raw
      .workspaces
      .iter()
      .map(|workspace| HyprlandWorkspace {
        id: workspace.at.id,
        name: workspace.at.name.clone(),
        monitor: workspace.monitor.clone(),
        windows: workspace.windows,
        focused: focused.is_some_and(|monitor| monitor.shows(&workspace.at)),
        active: raw
          .monitors
          .iter()
          .any(|monitor| monitor.name == workspace.monitor && monitor.shows(&workspace.at)),
        urgent: urgent.iter().any(|at| at.is(&workspace.at)),
      })
      .collect();
    // Named ones first, as Hyprland before 0.57 numbers them below zero.
    workspaces.sort_by_key(|workspace| workspace.id.unwrap_or(i64::MIN));
    let monitors = raw.monitors.iter().map(|monitor| HyprlandMonitor {
      id: monitor.id,
      name: monitor.name.clone(),
      description: monitor.description.clone(),
      focused: monitor.focused,
      active_workspace: monitor.active.name.clone(),
      x: monitor.x,
      y: monitor.y,
      width: monitor.width,
      height: monitor.height,
      scale: monitor.scale,
    });
    let toplevels = raw.windows.iter().map(|window| HyprlandToplevel {
      address: window.address.clone(),
      stable_id: window.stable_id.clone(),
      at: window.at,
      size: window.size,
      class: window.class.clone(),
      title: window.title.clone(),
      workspace: window.workspace.name.clone(),
      monitor: raw
        .monitors
        .iter()
        .find(|monitor| monitor.id == window.monitor)
        .map_or_else(String::new, |monitor| monitor.name.clone()),
      floating: window.floating,
      fullscreen: window.fullscreen.is_fullscreen(),
      focused: raw.active.as_ref() == Some(&window.address),
      urgent: self.urgent.contains(&window.address),
      focus_history_id: window.focus_history.and_then(|id| u32::try_from(id).ok()),
      hidden: window.hidden,
    });
    set_changed(self.workspaces, workspaces);
    set_changed(self.monitors, monitors.collect());
    set_changed(self.toplevels, toplevels.collect());
  }
}

impl Raw {
  /// Keeps what `reply` says for `query`. A reply that doesn't parse is
  /// logged and the last one kept; an entry that doesn't is left out.
  fn apply(&mut self, query: Query, reply: &[u8]) {
    match query {
      Query::Workspaces => {
        if let Some(list) = list("workspace", reply) {
          self.workspaces = list;
        }
      }
      Query::Monitors => {
        if let Some(list) = list("monitor", reply) {
          self.monitors = list;
        }
      }
      Query::Clients => {
        if let Some(list) = list("window", reply) {
          self.windows = list;
        }
      }
      Query::ActiveWindow => match serde_json::from_slice::<ActiveWindow>(reply) {
        Ok(active) => self.active = active.address,
        Err(error) => tracing::warn!(%error, "a bad focused window from Hyprland"),
      },
    }
  }
}

/// The entries of a JSON list of `what`s, at most [`MAX_LIST`], leaving
/// out those that don't parse. `None`, logged, for a reply that isn't a
/// list.
fn list<T: DeserializeOwned>(what: &str, reply: &[u8]) -> Option<Vec<T>> {
  let entries: Vec<serde_json::Value> = serde_json::from_slice(reply)
    .inspect_err(|error| tracing::warn!(%error, "a bad {what} list from Hyprland"))
    .ok()?;
  if entries.len() > MAX_LIST {
    let listed = entries.len();
    tracing::warn!(
      listed,
      "Hyprland listed more {what}s than the {MAX_LIST} kept"
    );
  }
  let mut bad = 0;
  let list = entries
    .into_iter()
    .take(MAX_LIST)
    .filter_map(|entry| serde_json::from_value(entry).inspect_err(|_| bad += 1).ok())
    .collect();
  if bad > 0 {
    tracing::warn!(
      bad,
      "Hyprland described some {what}s badly; they are left out"
    );
  }
  Some(list)
}

/// A workspace as a monitor or a window names it: by number while it has
/// one, and from Hyprland 0.57 on by address otherwise.
#[derive(Deserialize)]
struct WorkspaceRef {
  id: Option<i64>,
  #[serde(default, deserialize_with = "some_text")]
  address: Option<String>,
  #[serde(deserialize_with = "text")]
  name: String,
}

impl WorkspaceRef {
  fn is(&self, other: &WorkspaceRef) -> bool {
    match (self.id, other.id) {
      (Some(id), Some(other)) => id == other,
      _ => self.address.is_some() && self.address == other.address,
    }
  }
}

#[derive(Deserialize)]
struct RawWorkspace {
  #[serde(flatten)]
  at: WorkspaceRef,
  #[serde(deserialize_with = "text")]
  monitor: String,
  windows: u32,
}

#[derive(Deserialize)]
struct RawMonitor {
  id: i64,
  #[serde(deserialize_with = "text")]
  name: String,
  #[serde(deserialize_with = "text")]
  description: String,
  focused: bool,
  x: i32,
  y: i32,
  width: i32,
  height: i32,
  scale: f64,
  #[serde(rename = "activeWorkspace")]
  active: WorkspaceRef,
  /// The special workspace shown over `active`, which names none as
  /// `{"id":0,"name":""}`, or from 0.57 on with an empty address.
  #[serde(rename = "specialWorkspace", default)]
  special: Option<WorkspaceRef>,
}

impl RawMonitor {
  /// Whether it shows `workspace`, as its active or its special one.
  fn shows(&self, workspace: &WorkspaceRef) -> bool {
    self.active.is(workspace)
      || self
        .special
        .as_ref()
        .is_some_and(|special| special.is(workspace))
  }
}

#[derive(Deserialize)]
struct RawWindow {
  #[serde(deserialize_with = "text")]
  address: String,
  #[serde(default, rename = "stableId", deserialize_with = "stable_id")]
  stable_id: Option<String>,
  at: Option<[i32; 2]>,
  size: Option<[i32; 2]>,
  #[serde(deserialize_with = "text")]
  class: String,
  #[serde(deserialize_with = "text")]
  title: String,
  workspace: WorkspaceRef,
  monitor: i64,
  floating: bool,
  fullscreen: Fullscreen,
  /// -1 for a window that isn't in the history.
  #[serde(default, rename = "focusHistoryID")]
  focus_history: Option<i64>,
  #[serde(default)]
  hidden: bool,
}

/// A window's fullscreen state: a flag in older Hyprland, then its mode,
/// where 1 is maximized and 2 fullscreen.
#[derive(Deserialize)]
#[serde(untagged)]
enum Fullscreen {
  Flag(bool),
  Mode(i64),
}

impl Fullscreen {
  fn is_fullscreen(&self) -> bool {
    match *self {
      Fullscreen::Flag(flag) => flag,
      Fullscreen::Mode(mode) => mode & 2 != 0,
    }
  }
}

/// `j/activewindow`'s reply: the focused window, or `{}` for none.
#[derive(Deserialize)]
struct ActiveWindow {
  #[serde(default, deserialize_with = "some_text")]
  address: Option<String>,
}

/// A string from Hyprland, cut to [`MAX_TEXT`].
fn text<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
  String::deserialize(deserializer).map(cut)
}

fn some_text<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
  Ok(Option::<String>::deserialize(deserializer)?.map(cut))
}

fn stable_id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
  let id = Option::<String>::deserialize(deserializer)?;
  Ok(id.filter(|id| {
    !id.is_empty() && id.len() <= MAX_TEXT && id.bytes().all(|byte| byte.is_ascii_hexdigit())
  }))
}

/// `j/devices`' keyboards; only what the layouts need.
#[derive(Deserialize)]
struct Devices {
  #[serde(default)]
  keyboards: Vec<RawKeyboard>,
}

#[derive(Deserialize)]
struct RawKeyboard {
  #[serde(deserialize_with = "text")]
  name: String,
  #[serde(deserialize_with = "text")]
  layout: String,
  #[serde(default)]
  active_layout_index: Option<i64>,
  #[serde(deserialize_with = "text")]
  active_keymap: String,
  #[serde(default)]
  main: bool,
}

/// The most layouts kept; XKB itself has 4 groups.
pub(crate) const MAX_LAYOUTS: usize = 32;

/// The main keyboard's layouts in a `j/devices` reply, or the first
/// keyboard's on a Hyprland that marks none main.
fn keyboard_layouts(reply: &[u8]) -> Result<Option<HyprlandKeyboardLayouts>, String> {
  // Hyprland writes a keyboard without a keymap's index as a bare `none`.
  let reply = String::from_utf8_lossy(reply).replace(
    r#""active_layout_index": none"#,
    r#""active_layout_index": null"#,
  );
  let devices: Devices = serde_json::from_str(&reply).map_err(|error| error.to_string())?;
  let mut keyboards = devices.keyboards;
  let main = keyboards.iter().position(|keyboard| keyboard.main);
  let Some(keyboard) = main.or((!keyboards.is_empty()).then_some(0)) else {
    return Ok(None);
  };
  let keyboard = keyboards.swap_remove(keyboard);
  let layouts: Vec<String> = keyboard
    .layout
    .split(',')
    .filter(|_| !keyboard.layout.is_empty())
    .take(MAX_LAYOUTS)
    .map(|layout| layout.trim().to_owned())
    .collect();
  let current_idx = keyboard
    .active_layout_index
    .and_then(|index| u32::try_from(index).ok())
    .filter(|index| (*index as usize) < layouts.len());
  Ok(Some(HyprlandKeyboardLayouts {
    keyboard: keyboard.name,
    layouts,
    current_idx,
    current_name: keyboard.active_keymap,
  }))
}

/// `text` cut to [`MAX_TEXT`] bytes at a character.
pub(crate) fn cut(mut text: String) -> String {
  if text.len() > MAX_TEXT {
    text.truncate(text.floor_char_boundary(MAX_TEXT));
  }
  text
}

/// A command the typed helpers send, written once Hyprland's status says
/// which syntax it reads. The Lua forms are those of Hyprland 0.57's
/// `hl.dsp` table.
#[derive(Debug)]
enum Typed {
  Focus(String),
  Exec(String),
  Exit,
  CloseWindow,
  MoveToWorkspace(String),
  ToggleSpecial(Option<String>),
  Fullscreen,
  Floating,
  /// A window's address, checked to be `0x` and hex digits.
  FocusWindow(String),
}

impl Typed {
  /// The dispatch in Lua or in the old syntax. `None`, logged, when the
  /// old syntax can't carry its argument: it goes unquoted, so whitespace
  /// would split it and a line break would end it.
  fn text(&self, lua: bool) -> Option<String> {
    if lua {
      return Some(match self {
        Typed::Focus(target) => format!("hl.dsp.focus({{ workspace = {} }})", lua_string(target)),
        Typed::Exec(command) => format!("hl.dsp.exec_cmd({})", lua_string(command)),
        Typed::Exit => String::from("hl.dsp.exit()"),
        Typed::CloseWindow => String::from("hl.dsp.window.close()"),
        Typed::MoveToWorkspace(target) => {
          format!(
            "hl.dsp.window.move({{ workspace = {} }})",
            lua_string(target)
          )
        }
        Typed::ToggleSpecial(name) => format!(
          "hl.dsp.workspace.toggle_special({})",
          name.as_deref().map(lua_string).unwrap_or_default()
        ),
        Typed::Fullscreen => {
          String::from(r#"hl.dsp.window.fullscreen({ mode = "fullscreen", action = "toggle" })"#)
        }
        Typed::Floating => String::from(r#"hl.dsp.window.float({ action = "toggle" })"#),
        Typed::FocusWindow(address) => {
          format!("hl.dsp.focus({{ window = \"address:{address}\" }})")
        }
      });
    }
    let (dispatcher, argument) = match self {
      Typed::Focus(target) => ("workspace", Some(target.as_str())),
      Typed::Exec(command) => ("exec", Some(command.as_str())),
      Typed::Exit => ("exit", None),
      Typed::CloseWindow => ("killactive", None),
      Typed::MoveToWorkspace(target) => ("movetoworkspace", Some(target.as_str())),
      Typed::ToggleSpecial(name) => ("togglespecialworkspace", name.as_deref()),
      Typed::Fullscreen => ("fullscreen", Some("0")),
      Typed::Floating => ("togglefloating", None),
      Typed::FocusWindow(address) => return Some(format!("focuswindow address:{address}")),
    };
    let Some(argument) = argument else {
      return Some(dispatcher.to_owned());
    };
    // A command line has spaces; a workspace name may not.
    let splits = !matches!(self, Typed::Exec(_)) && argument.chars().any(char::is_whitespace);
    if splits || argument.chars().any(char::is_control) {
      if let Typed::Focus(target) = self {
        tracing::warn!(
          target,
          "a workspace with whitespace or a control character in its name goes unquoted to \
           Hyprland's old syntax, so the shell can't switch to it"
        );
      } else {
        tracing::warn!(
          argument,
          "{dispatcher}'s argument goes unquoted to Hyprland's old syntax, so the shell can't send it"
        );
      }
      return None;
    }
    Some(format!("{dispatcher} {argument}"))
  }
}

/// `text` as a Lua string literal: quoted, with backslashes, quotes and
/// control characters escaped, so nothing in it runs.
fn lua_string(text: &str) -> String {
  let mut quoted = String::from("\"");
  for character in text.chars() {
    match character {
      '\\' | '"' => {
        quoted.push('\\');
        quoted.push(character);
      }
      // Three digits, so a digit after it isn't read as part of it.
      control if control.is_ascii_control() => {
        quoted.push_str(&format!("\\{:03}", u32::from(control)));
      }
      other => quoted.push(other),
    }
  }
  quoted.push('"');
  quoted
}

/// What `j/status` says, from Hyprland 0.55 on.
#[derive(Deserialize)]
struct Status {
  /// `lua` or `hyprlang`.
  #[serde(rename = "configProvider")]
  config_provider: String,
}

/// Whether the Hyprland that sent `reply` to `j/status` reads dispatches
/// as Lua, as it does when its config is. Hyprland before 0.55 knows no
/// status and reads the old syntax. `None` when the reply says neither.
fn reads_lua(reply: &[u8]) -> Option<bool> {
  if reply.trim_ascii() == b"unknown request" {
    return Some(false);
  }
  let Status { config_provider } = serde_json::from_slice(reply).ok()?;
  match config_provider.as_str() {
    "lua" => Some(true),
    "hyprlang" => Some(false),
    _ => None,
  }
}
