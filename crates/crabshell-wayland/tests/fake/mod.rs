//! A fake compositor for tests: the smallest server the platform can run
//! a panel on, in a thread of the test, over a socket pair. It needs no
//! Sway, GPU, root or session.
//!
//! It offers `wl_compositor` 4, `wl_shm`, `xdg_wm_base`, layer-shell and
//! one output, `FAKE-1`, at the scale it is started with, and each extra
//! global a test asks for: a second output described a read later, a seat
//! with touch or a pointer, the background effect manager, workspaces,
//! another program's window, or activation
//! tokens. Each layer surface is configured at its first
//! commit, at the size it asked for or the output's, and each frame
//! callback is answered at the next commit, so windows draw freely, or
//! at the next of a test's vblanks. The
//! requests a test checks are written to a log as short lines, such as
//! `blur 0,0,200,30` or `deactivate two`. Drags are in `dnd.rs`.

mod dnd;

use std::os::unix::net::UnixStream;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use wayland_protocols::ext::background_effect::v1::server::{
  ext_background_effect_manager_v1::{self, Capability, ExtBackgroundEffectManagerV1},
  ext_background_effect_surface_v1::{self, ExtBackgroundEffectSurfaceV1},
};
use wayland_protocols::ext::session_lock::v1::server::{
  ext_session_lock_manager_v1::{self, ExtSessionLockManagerV1},
  ext_session_lock_surface_v1::{self, ExtSessionLockSurfaceV1},
  ext_session_lock_v1::{self, ExtSessionLockV1},
};
use wayland_protocols::ext::workspace::v1::server::{
  ext_workspace_group_handle_v1::{ExtWorkspaceGroupHandleV1, GroupCapabilities},
  ext_workspace_handle_v1::{self, ExtWorkspaceHandleV1, WorkspaceCapabilities},
  ext_workspace_manager_v1::{self, ExtWorkspaceManagerV1},
};
use wayland_protocols::wp::pointer_gestures::zv1::server::{
  zwp_pointer_gesture_pinch_v1::ZwpPointerGesturePinchV1,
  zwp_pointer_gestures_v1::{self, ZwpPointerGesturesV1},
};
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::server::zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1;
use wayland_protocols::xdg::activation::v1::server::{
  xdg_activation_token_v1::{self, XdgActivationTokenV1},
  xdg_activation_v1::{self, XdgActivationV1},
};
use wayland_protocols::xdg::shell::server::{
  xdg_popup::XdgPopup,
  xdg_positioner::{self, XdgPositioner},
  xdg_surface::{self, XdgSurface},
  xdg_toplevel::XdgToplevel,
  xdg_wm_base::{self, XdgWmBase},
};
use wayland_protocols_wlr::layer_shell::v1::server::{
  zwlr_layer_shell_v1::{self, ZwlrLayerShellV1},
  zwlr_layer_surface_v1::{self, ZwlrLayerSurfaceV1},
};
use wayland_server::backend::{ClientData, ClientId, DisconnectReason, GlobalId};
use wayland_server::protocol::{
  wl_buffer::WlBuffer,
  wl_callback::WlCallback,
  wl_compositor::{self, WlCompositor},
  wl_data_device_manager::WlDataDeviceManager,
  wl_output::{self, WlOutput},
  wl_pointer::{self, WlPointer},
  wl_region::{self, WlRegion},
  wl_seat::{self, WlSeat},
  wl_shm::{self, WlShm},
  wl_shm_pool::{self, WlShmPool},
  wl_surface::{self, WlSurface},
  wl_touch::WlTouch,
};
use wayland_server::{
  Client, DataInit, Dispatch, Display, DisplayHandle, GlobalDispatch, New, Resource,
};

/// The output's size in logical pixels.
pub const OUTPUT: (i32, i32) = (640, 480);

/// The globals a test adds to the base ones.
#[derive(Clone, Default)]
pub struct Globals {
  /// A pair of ext toplevels with identical names but different capture
  /// IDs; see `capture.rs`.
  pub capture_toplevels: bool,
  /// The output's whole scale; 0 counts as 1.
  pub scale: i32,
  /// A second output, `FAKE-2`, whose description is sent 100 ms after
  /// the first's, in a read of its own, as a slow compositor's may be.
  pub late_output: bool,
  /// `FAKE-2`'s whole scale; 0 counts as `FAKE-1`'s.
  pub late_scale: i32,
  /// A seat with a touchscreen.
  pub touch: bool,
  /// A seat with a pointer.
  pub pointer: bool,
  /// `zwp_pointer_gestures_v1` for touchpad pinch gestures.
  pub pointer_gestures: bool,
  /// `ext_background_effect_manager_v1`, and whether it says it can blur
  /// as soon as it is bound.
  pub effects: Option<bool>,
  /// `ext_workspace_manager_v1`, with one group of these workspaces: a
  /// name and what it takes.
  pub workspaces: Option<Vec<(&'static str, WorkspaceCapabilities)>>,
  /// `xdg_activation_v1`, which logs each token's request at its commit,
  /// as `token <app id> serial <serial> on <panel|other|none>`, answers
  /// it with `token-<n>`, and logs `token destroyed`.
  pub activation: bool,
  /// `wl_data_device_manager` 3, for drags.
  pub data_device: bool,
  /// `zwlr_foreign_toplevel_manager_v1` 3 listing one window, `editor`,
  /// and those a test opens; see `foreign.rs`. The layer surfaces then log
  /// `keyboard <interactivity>`, `layer commit` and `layer destroyed`, and
  /// every surface `input <rects>`, or `input all`, for each input region set.
  pub toplevels: bool,
  /// Hyprland's `hyprland_toplevel_mapping_manager_v1` beside them.
  pub toplevel_mapping: bool,
  /// `zwlr_gamma_control_manager_v1`, and whether it refuses every
  /// control; see `gamma.rs`.
  pub gamma: Option<bool>,
  /// Answers frame callbacks only at vblanks this far apart, as a screen
  /// does, instead of at the next commit. Each commit with a frame
  /// callback then logs `frame <n>`, `n` the vblank whose answer it drew
  /// from.
  pub vblank: Option<Duration>,
  /// `ext_session_lock_manager_v1`, logging lock requests, acks and
  /// lock-surface commits.
  pub session_lock: bool,
  /// Log `layer output <index>` on each `get_layer_surface`.
  pub log_outputs: bool,
  /// A seat, and `zwp_keyboard_shortcuts_inhibit_manager_v1`; see
  /// `inhibit.rs`.
  pub shortcuts_inhibit: bool,
  /// `hyprland_global_shortcuts_manager_v1`, logging `shortcut <name>` for
  /// each one registered; see `shortcuts.rs`.
  pub global_shortcuts: bool,
  /// `hyprland_focus_grab_manager_v1`; see `focus_grab.rs`.
  pub focus_grab: bool,
}

/// Something the test runs on the fake's thread, with its state.
type Command = Box<dyn FnOnce(&mut State) + Send>;

/// A running fake. Dropping it stops the thread.
pub struct Fake {
  log: Arc<Mutex<Vec<String>>>,
  vblanks: Arc<Mutex<Vec<Instant>>>,
  commands: Option<Sender<Command>>,
  thread: Option<JoinHandle<()>>,
}

impl Fake {
  /// Starts a fake with `globals`, and returns it with the client's end
  /// of its socket.
  pub fn start(globals: Globals) -> (Fake, UnixStream) {
    let (ours, theirs) = UnixStream::pair().expect("a socket pair");
    let log = Arc::new(Mutex::new(Vec::new()));
    let vblanks = Arc::new(Mutex::new(Vec::new()));
    let (commands, received) = mpsc::channel();
    let state = State {
      log: Arc::clone(&log),
      vblanks: Arc::clone(&vblanks),
      held: Vec::new(),
      answered: None,
      globals,
      display: None,
      output_globals: Vec::new(),
      next_output_id: 0,
      outputs: Vec::new(),
      late: Vec::new(),
      surfaces: Vec::new(),
      popups: Vec::new(),
      toplevels: Vec::new(),
      locks: Vec::new(),
      hold_locked: false,
      lock_surfaces: Vec::new(),
      touches: Vec::new(),
      pointers: Vec::new(),
      pinches: Vec::new(),
      effects: Vec::new(),
      serial: 0,
      copying: false,
      tokens: 0,
      dnd: dnd::Dnd::default(),
      foreign: foreign::Foreign::default(),
      seats: Vec::new(),
      inhibitors: Vec::new(),
      shortcuts: Vec::new(),
    };
    let thread = std::thread::spawn(move || serve(ours, state, received));
    let fake = Fake {
      log,
      vblanks,
      commands: Some(commands),
      thread: Some(thread),
    };
    (fake, theirs)
  }

  /// The lines logged so far.
  pub fn log(&self) -> Vec<String> {
    self.log.lock().expect("the log").clone()
  }

  /// When each vblank's turn began, oldest first: the callbacks it
  /// answered went after, and each commit sent before was held for it.
  pub fn vblanks(&self) -> Vec<Instant> {
    self.vblanks.lock().expect("the vblanks").clone()
  }

  /// Empties the log.
  pub fn clear(&self) {
    self.log.lock().expect("the log").clear();
  }

  /// Runs `command` on the fake's thread, soon.
  pub fn run(&self, command: impl FnOnce(&mut State) + Send + 'static) {
    let commands = self.commands.as_ref().expect("the fake runs");
    commands.send(Box::new(command)).expect("the fake runs");
  }
}

impl Drop for Fake {
  fn drop(&mut self) {
    // The thread stops once its channel closes.
    self.commands.take();
    if let Some(thread) = self.thread.take() {
      let _ = thread.join();
    }
  }
}

/// Dispatches the client and runs the test's commands until the test
/// drops its [`Fake`] or the client goes.
fn serve(stream: UnixStream, mut state: State, commands: Receiver<Command>) {
  let mut display: Display<State> = Display::new().expect("a display");
  let mut handle = display.handle();
  state.display = Some(handle.clone());
  let scale = state.globals.scale.max(1);
  let late_scale = match state.globals.late_scale {
    0 => scale,
    late => late,
  };
  handle.create_global::<State, WlCompositor, ()>(4, ());
  handle.create_global::<State, WlShm, ()>(1, ());
  handle.create_global::<State, XdgWmBase, ()>(1, ());
  handle.create_global::<State, ZwlrLayerShellV1, ()>(4, ());
  let first_output = handle.create_global::<State, WlOutput, (i32, bool)>(4, (scale, false));
  state.output_globals.push(first_output);
  if state.globals.late_output {
    let late = handle.create_global::<State, WlOutput, (i32, bool)>(4, (late_scale, true));
    state.output_globals.push(late);
  }
  if state.globals.session_lock {
    handle.create_global::<State, ExtSessionLockManagerV1, ()>(1, ());
  }
  if state.globals.touch || state.globals.pointer {
    handle.create_global::<State, WlSeat, ()>(7, ());
  }
  if state.globals.global_shortcuts {
    shortcuts::globals(&handle);
  }
  if state.globals.focus_grab {
    focus_grab::globals(&handle);
  }
  if state.globals.shortcuts_inhibit {
    inhibit::globals(&handle);
    state.add_seat();
  }
  if state.globals.pointer_gestures {
    handle.create_global::<State, ZwpPointerGesturesV1, ()>(3, ());
  }
  if let Some(now) = state.globals.effects {
    handle.create_global::<State, ExtBackgroundEffectManagerV1, bool>(1, now);
  }
  if state.globals.workspaces.is_some() {
    handle.create_global::<State, ExtWorkspaceManagerV1, ()>(1, ());
  }
  if state.globals.activation {
    handle.create_global::<State, XdgActivationV1, ()>(1, ());
  }
  if state.globals.data_device {
    handle.create_global::<State, WlDataDeviceManager, ()>(3, ());
  }
  if state.globals.capture_toplevels {
    capture::globals(&handle);
  }
  if state.globals.toplevels {
    foreign::globals(&handle, state.globals.toplevel_mapping);
  }
  if let Some(refuse) = state.globals.gamma {
    gamma::globals(&handle, refuse);
  }
  handle
    .insert_client(stream, Arc::new(Gone))
    .expect("the client");
  let mut next_vblank = Instant::now();
  loop {
    loop {
      match commands.try_recv() {
        Ok(command) => command(&mut state),
        Err(mpsc::TryRecvError::Empty) => break,
        Err(mpsc::TryRecvError::Disconnected) => return,
      }
    }
    // Before the client's requests, so a sync it sent meanwhile is done
    // after this description.
    for output in std::mem::take(&mut state.late) {
      describe(&output, late_scale, "FAKE-2");
      state.outputs.push(output);
    }
    let dispatched = Instant::now();
    if display.dispatch_clients(&mut state).is_err() {
      return;
    }
    if let Some(period) = state.globals.vblank
      && Instant::now() >= next_vblank
    {
      next_vblank += period;
      let mut vblanks = state.vblanks.lock().expect("the vblanks");
      if !state.held.is_empty() {
        state.answered = Some(vblanks.len());
      }
      vblanks.push(dispatched);
      drop(vblanks);
      for callback in std::mem::take(&mut state.held) {
        callback.done(0);
      }
    }
    let _ = display.flush_clients();
    let pause = if state.late.is_empty() { 1 } else { 100 };
    std::thread::sleep(Duration::from_millis(pause));
  }
}

/// The client's data, which nothing reads.
struct Gone;

impl ClientData for Gone {
  fn disconnected(&self, _: ClientId, _: DisconnectReason) {}
}

/// What the fake keeps of the client's objects.
pub struct State {
  log: Arc<Mutex<Vec<String>>>,
  vblanks: Arc<Mutex<Vec<Instant>>>,
  /// Frame callbacks waiting for the next vblank.
  held: Vec<WlCallback>,
  /// The last vblank that answered a callback.
  answered: Option<usize>,
  globals: Globals,
  display: Option<DisplayHandle>,
  output_globals: Vec<GlobalId>,
  next_output_id: usize,
  outputs: Vec<WlOutput>,
  /// `FAKE-2`, bound and not described yet.
  late: Vec<WlOutput>,
  /// Every surface, in the order made.
  surfaces: Vec<WlSurface>,
  popups: Vec<(XdgSurface, XdgPopup, (i32, i32))>,
  toplevels: Vec<(XdgSurface, XdgToplevel)>,
  locks: Vec<ExtSessionLockV1>,
  /// Leave new locks unanswered until `answer_lock`.
  pub hold_locked: bool,
  lock_surfaces: Vec<ExtSessionLockSurfaceV1>,
  touches: Vec<WlTouch>,
  pointers: Vec<WlPointer>,
  pinches: Vec<ZwpPointerGesturePinchV1>,
  effects: Vec<ExtBackgroundEffectManagerV1>,
  serial: u32,
  /// Whether a buffer is released as soon as it is committed, as a
  /// compositor that copies it does; otherwise at the next commit.
  copying: bool,
  /// The activation tokens handed out.
  tokens: u32,
  dnd: dnd::Dnd,
  foreign: foreign::Foreign,
  /// The seats `add_seat` made, and what the client bound each as.
  seats: Vec<(GlobalId, Option<WlSeat>)>,
  /// Each inhibitor held, and its seat's index.
  inhibitors: Vec<(ZwpKeyboardShortcutsInhibitorV1, usize)>,
  shortcuts: shortcuts::Registered,
}

impl State {
  fn log(&self, line: String) {
    self.log.lock().expect("the log").push(line);
  }

  fn serial(&mut self) -> u32 {
    self.serial += 1;
    self.serial
  }

  /// The first surface with a layer surface, the panel's.
  fn panel(&self) -> WlSurface {
    self.layer(0)
  }

  /// The surface of the layer surface made `index`th.
  fn layer(&self, index: usize) -> WlSurface {
    let mut layers = self.surfaces.iter().filter(|surface| {
      let data = surface.data::<Mutex<Surface>>().expect("a surface's data");
      data.lock().expect("a surface").layer.is_some()
    });
    layers.nth(index).expect("a panel").clone()
  }

  /// How many times the client bound an output.
  pub fn outputs_bound(&self) -> usize {
    self.outputs.len()
  }

  /// Configures the layer surface made `index`th at `width` by `height`,
  /// as a compositor does when another layer's exclusive zone changes.
  pub fn configure_layer(&mut self, index: usize, width: u32, height: u32) {
    let surface = self.layer(index);
    let data = surface.data::<Mutex<Surface>>().expect("a surface's data");
    let layer = data.lock().expect("a surface").layer.clone();
    let serial = self.serial();
    layer
      .expect("a layer surface")
      .configure(serial, width, height);
  }

  /// Describes `FAKE-1` again, unchanged, as a compositor may after any
  /// change to it.
  pub fn describe_again(&mut self) {
    describe(&self.outputs[0], self.globals.scale.max(1), "FAKE-1");
  }

  /// Releases every buffer shown, and from now on each as it is
  /// committed, as a compositor that copies them does.
  pub fn copy_buffers(&mut self) {
    self.copying = true;
    for surface in &self.surfaces {
      let data = surface.data::<Mutex<Surface>>().expect("a surface's data");
      if let Some(shown) = data.lock().expect("a surface").shown.take() {
        shown.release();
      }
    }
  }

  /// Says the compositor can blur now.
  pub fn blur_on(&mut self) {
    for manager in &self.effects {
      manager.capabilities(Capability::Blur);
    }
  }

  /// A left click at `x`, `y` on the panel, its press's serial logged
  /// as `press <serial>`.
  pub fn click(&mut self, (x, y): (f64, f64)) {
    // Linux's BTN_LEFT.
    const LEFT: u32 = 0x110;
    let surface = self.panel();
    let (enter, press, release) = (self.serial(), self.serial(), self.serial());
    self.log(format!("press {press}"));
    for pointer in &self.pointers {
      pointer.enter(enter, &surface, x, y);
      pointer.frame();
      pointer.button(press, 1, LEFT, wl_pointer::ButtonState::Pressed);
      pointer.frame();
      pointer.button(release, 2, LEFT, wl_pointer::ButtonState::Released);
      pointer.frame();
    }
  }

  /// A two-finger pinch at `x`, `y` on the panel: enters, begins, updates
  /// with `(dx, dy, scale, rotation)`, and ends (or cancels).
  pub fn pinch(
    &mut self,
    (x, y): (f64, f64),
    (dx, dy, scale, rotation): (f64, f64, f64, f64),
    cancelled: bool,
  ) {
    let surface = self.panel();
    let (enter, begin, end) = (self.serial(), self.serial(), self.serial());
    for pointer in &self.pointers {
      pointer.enter(enter, &surface, x, y);
      pointer.frame();
    }
    for pinch in &self.pinches {
      pinch.begin(begin, 1, &surface, 2);
      pinch.update(2, dx, dy, scale, rotation);
      pinch.end(end, 3, i32::from(cancelled));
    }
  }

  /// One finger down at `x`, `y` on the panel, moved by `dx`, then lifted,
  /// or cancelled instead if `cancel`.
  pub fn tap(&mut self, (x, y): (f64, f64), dx: f64, cancel: bool) {
    let surface = self.panel();
    let (down, up) = (self.serial(), self.serial());
    self.log(format!("down {down}"));
    for touch in &self.touches {
      touch.down(down, 1, &surface, 0, x, y);
      touch.frame();
      touch.motion(2, 0, x + dx, y);
      touch.frame();
      if cancel {
        touch.cancel();
      } else {
        touch.up(up, 3, 0);
        touch.frame();
      }
    }
  }

  /// Configures every pending popup at its requested positioner size.
  pub fn configure_popups(&mut self) {
    let pending = std::mem::take(&mut self.popups);
    for (xdg_surface, popup, (width, height)) in pending {
      popup.configure(0, 0, width, height);
      let serial = self.serial();
      xdg_surface.configure(serial);
    }
  }

  /// Answers the frame callbacks held for the next vblank.
  pub fn answer_frames(&mut self) {
    for callback in self.held.drain(..) {
      callback.done(0);
    }
  }

  /// Sends a configure event on the latest lock surface.
  pub fn configure_lock_surface(&mut self, width: u32, height: u32) {
    let lock_surface = self.lock_surfaces.last().expect("a lock surface").clone();
    let serial = self.serial();
    lock_surface.configure(serial, width, height);
  }

  /// Sends the `locked` that `hold_locked` held back.
  pub fn answer_lock(&mut self) {
    self.locks.last().expect("a lock").locked();
  }

  /// Configures every pending toplevel with size (0, 0), leaving the size
  /// to the client.
  pub fn configure_toplevels(&mut self) {
    let pending = std::mem::take(&mut self.toplevels);
    for (xdg_surface, toplevel) in pending {
      if let Some(wl_surface) = xdg_surface.data::<WlSurface>() {
        wl_surface
          .data::<Mutex<Surface>>()
          .expect("a surface's data")
          .lock()
          .expect("a surface")
          .configured = true;
      }
      toplevel.configure(0, 0, Vec::new());
      let serial = self.serial();
      xdg_surface.configure(serial);
    }
  }

  /// Announces a new `FAKE-1` output global while keeping the previous one.
  pub fn reannounce_output(&mut self) {
    let scale = self.globals.scale.max(1);
    let handle = self.display.as_ref().expect("display handle");
    let id = handle.create_global::<State, WlOutput, (i32, bool)>(4, (scale, false));
    self.output_globals.push(id);
  }

  /// Removes the oldest announced output global.
  pub fn remove_first_output(&mut self) {
    let id = self.output_globals.remove(0);
    self
      .display
      .as_ref()
      .expect("display handle")
      .remove_global::<State>(id);
  }
}

/// What a surface holds between commits.
#[derive(Default)]
struct Surface {
  buffer: Option<WlBuffer>,
  buffer_size: Option<(i32, i32)>,
  shown: Option<WlBuffer>,
  shown_size: Option<(i32, i32)>,
  callbacks: Vec<WlCallback>,
  layer: Option<ZwlrLayerSurfaceV1>,
  toplevel: Option<XdgToplevel>,
  lock: bool,
  configured: bool,
}

/// No requests to answer, or none the tests need.
macro_rules! ignore {
  ($($interface:ty: $data:ty),* $(,)?) => {$(
    impl Dispatch<$interface, $data> for State {
      fn request(
        _: &mut State,
        _: &Client,
        _: &$interface,
        _: <$interface as Resource>::Request,
        _: &$data,
        _: &DisplayHandle,
        _: &mut DataInit<'_, State>,
      ) {
      }
    }
  )*};
}

ignore!(
  WlCallback: (),
  WlBuffer: (i32, i32),
  XdgPopup: (),
  XdgToplevel: (),
  WlOutput: usize,
  WlTouch: (),
  WlPointer: (),
  ZwpPointerGesturePinchV1: (),
  ExtWorkspaceGroupHandleV1: (),
);

impl Dispatch<XdgWmBase, ()> for State {
  fn request(
    _: &mut State,
    _: &Client,
    _: &XdgWmBase,
    request: xdg_wm_base::Request,
    _: &(),
    _: &DisplayHandle,
    init: &mut DataInit<'_, State>,
  ) {
    match request {
      xdg_wm_base::Request::CreatePositioner { id } => {
        init.init(id, Mutex::new((1_i32, 1_i32)));
      }
      xdg_wm_base::Request::GetXdgSurface { id, surface } => {
        init.init(id, surface);
      }
      _ => {}
    }
  }
}

impl Dispatch<XdgPositioner, Mutex<(i32, i32)>> for State {
  fn request(
    _: &mut State,
    _: &Client,
    _: &XdgPositioner,
    request: xdg_positioner::Request,
    size: &Mutex<(i32, i32)>,
    _: &DisplayHandle,
    _: &mut DataInit<'_, State>,
  ) {
    if let xdg_positioner::Request::SetSize { width, height } = request {
      *size.lock().expect("a size") = (width, height);
    }
  }
}

impl Dispatch<XdgSurface, WlSurface> for State {
  fn request(
    state: &mut State,
    _: &Client,
    xdg_surface: &XdgSurface,
    request: xdg_surface::Request,
    wl_surface: &WlSurface,
    _: &DisplayHandle,
    init: &mut DataInit<'_, State>,
  ) {
    match request {
      xdg_surface::Request::GetPopup { id, positioner, .. } => {
        let popup = init.init(id, ());
        let size = positioner
          .data::<Mutex<(i32, i32)>>()
          .map(|s| *s.lock().expect("a size"))
          .unwrap_or((1, 1));
        state.popups.push((xdg_surface.clone(), popup, size));
        state.log(String::from("popup"));
      }
      xdg_surface::Request::GetToplevel { id } => {
        let toplevel = init.init(id, ());
        wl_surface
          .data::<Mutex<Surface>>()
          .expect("a surface's data")
          .lock()
          .expect("a surface")
          .toplevel = Some(toplevel.clone());
        state.toplevels.push((xdg_surface.clone(), toplevel));
        state.log(String::from("toplevel created"));
      }
      _ => {}
    }
  }
}

/// Binds a global with no events to send, giving it `()` as its data.
macro_rules! plain_global {
  ($($interface:ty),*) => {$(
    impl GlobalDispatch<$interface, ()> for State {
      fn bind(
        _: &mut State,
        _: &DisplayHandle,
        _: &Client,
        resource: New<$interface>,
        _: &(),
        init: &mut DataInit<'_, State>,
      ) {
        init.init(resource, ());
      }
    }
  )*};
}

plain_global!(
  WlCompositor,
  XdgWmBase,
  ZwlrLayerShellV1,
  XdgActivationV1,
  WlDataDeviceManager,
  ZwpPointerGesturesV1,
  ExtSessionLockManagerV1
);

impl Dispatch<ExtSessionLockManagerV1, ()> for State {
  fn request(
    state: &mut State,
    _: &Client,
    _: &ExtSessionLockManagerV1,
    request: ext_session_lock_manager_v1::Request,
    _: &(),
    _: &DisplayHandle,
    init: &mut DataInit<'_, State>,
  ) {
    if let ext_session_lock_manager_v1::Request::Lock { id } = request {
      let lock = init.init(id, ());
      state.locks.push(lock.clone());
      state.log(format!("lock {}", state.locks.len()));
      if !state.hold_locked {
        lock.locked();
      }
    }
  }
}

impl Dispatch<ExtSessionLockV1, ()> for State {
  fn request(
    state: &mut State,
    _: &Client,
    _: &ExtSessionLockV1,
    request: ext_session_lock_v1::Request,
    _: &(),
    _: &DisplayHandle,
    init: &mut DataInit<'_, State>,
  ) {
    if let ext_session_lock_v1::Request::GetLockSurface { id, surface, .. } = request {
      let data = surface.data::<Mutex<Surface>>().expect("a surface's data");
      data.lock().expect("a surface").lock = true;
      state.lock_surfaces.push(init.init(id, ()));
      state.configure_lock_surface(OUTPUT.0 as u32, OUTPUT.1 as u32);
    }
  }
}

impl Dispatch<ExtSessionLockSurfaceV1, ()> for State {
  fn request(
    state: &mut State,
    _: &Client,
    _: &ExtSessionLockSurfaceV1,
    request: ext_session_lock_surface_v1::Request,
    _: &(),
    _: &DisplayHandle,
    _: &mut DataInit<'_, State>,
  ) {
    if let ext_session_lock_surface_v1::Request::AckConfigure { serial } = request {
      state.log(format!("lock ack {serial}"));
    }
  }
}

mod capture;
mod focus_grab;
mod foreign;
pub mod gamma;
mod inhibit;
mod shortcuts;

impl GlobalDispatch<WlShm, ()> for State {
  fn bind(
    _: &mut State,
    _: &DisplayHandle,
    _: &Client,
    resource: New<WlShm>,
    _: &(),
    init: &mut DataInit<'_, State>,
  ) {
    let shm = init.init(resource, ());
    shm.format(wl_shm::Format::Argb8888);
    shm.format(wl_shm::Format::Xrgb8888);
  }
}

impl Dispatch<WlShm, ()> for State {
  fn request(
    _: &mut State,
    _: &Client,
    _: &WlShm,
    request: wl_shm::Request,
    _: &(),
    _: &DisplayHandle,
    init: &mut DataInit<'_, State>,
  ) {
    if let wl_shm::Request::CreatePool { id, .. } = request {
      // The pixels are never read, so the memory is let go at once.
      init.init(id, ());
    }
  }
}

impl Dispatch<WlShmPool, ()> for State {
  fn request(
    _: &mut State,
    _: &Client,
    _: &WlShmPool,
    request: wl_shm_pool::Request,
    _: &(),
    _: &DisplayHandle,
    init: &mut DataInit<'_, State>,
  ) {
    if let wl_shm_pool::Request::CreateBuffer {
      id, width, height, ..
    } = request
    {
      init.init(id, (width, height));
    }
  }
}

/// An output's scale, and whether it is `FAKE-2`, described a turn later.
impl GlobalDispatch<WlOutput, (i32, bool)> for State {
  fn bind(
    state: &mut State,
    _: &DisplayHandle,
    _: &Client,
    resource: New<WlOutput>,
    &(scale, late): &(i32, bool),
    init: &mut DataInit<'_, State>,
  ) {
    let index = state.next_output_id;
    state.next_output_id += 1;
    let output = init.init(resource, index);
    if late {
      state.late.push(output);
    } else {
      describe(&output, scale, "FAKE-1");
      state.outputs.push(output);
    }
  }
}

/// Sends `output`'s description, named `name`.
fn describe(output: &WlOutput, scale: i32, name: &str) {
  let (width, height) = OUTPUT;
  output.geometry(
    0,
    0,
    0,
    0,
    wl_output::Subpixel::Unknown,
    String::from("Fake"),
    String::from("Fake"),
    wl_output::Transform::Normal,
  );
  output.mode(
    wl_output::Mode::Current,
    width * scale,
    height * scale,
    60_000,
  );
  output.scale(scale);
  output.name(String::from(name));
  output.done();
}

impl Dispatch<WlCompositor, ()> for State {
  fn request(
    state: &mut State,
    _: &Client,
    _: &WlCompositor,
    request: wl_compositor::Request,
    _: &(),
    _: &DisplayHandle,
    init: &mut DataInit<'_, State>,
  ) {
    match request {
      wl_compositor::Request::CreateSurface { id } => {
        let surface = init.init(id, Mutex::new(Surface::default()));
        state.surfaces.push(surface);
      }
      wl_compositor::Request::CreateRegion { id } => {
        init.init(id, Mutex::new(Vec::<[i32; 4]>::new()));
      }
      _ => {}
    }
  }
}

impl Dispatch<WlRegion, Mutex<Vec<[i32; 4]>>> for State {
  fn request(
    _: &mut State,
    _: &Client,
    _: &WlRegion,
    request: wl_region::Request,
    rects: &Mutex<Vec<[i32; 4]>>,
    _: &DisplayHandle,
    _: &mut DataInit<'_, State>,
  ) {
    if let wl_region::Request::Add {
      x,
      y,
      width,
      height,
    } = request
    {
      rects.lock().expect("a region").push([x, y, width, height]);
    }
  }
}

impl Dispatch<WlSurface, Mutex<Surface>> for State {
  fn request(
    state: &mut State,
    _: &Client,
    surface: &WlSurface,
    request: wl_surface::Request,
    data: &Mutex<Surface>,
    _: &DisplayHandle,
    init: &mut DataInit<'_, State>,
  ) {
    let mut ours = data.lock().expect("a surface");
    match request {
      wl_surface::Request::Attach { buffer, .. } => {
        ours.buffer_size = buffer
          .as_ref()
          .and_then(|buffer| buffer.data::<(i32, i32)>().copied());
        ours.buffer = buffer;
      }
      wl_surface::Request::SetInputRegion { region } if state.globals.toplevels => {
        let line = match region {
          None => String::from("input all"),
          Some(region) => {
            let rects = region.data::<Mutex<Vec<[i32; 4]>>>();
            let rects = rects.expect("a region's rects").lock();
            format!("input {:?}", *rects.expect("a region"))
          }
        };
        state.log(line);
      }
      wl_surface::Request::Frame { callback } => {
        let callback = init.init(callback, ());
        ours.callbacks.push(callback);
      }
      wl_surface::Request::Commit => {
        if state.globals.toplevels && ours.layer.is_some() {
          state.log(String::from("layer commit"));
        }
        if ours.toplevel.is_some() && ours.buffer.is_some() {
          if ours.configured {
            state.log(String::from("toplevel buffer"));
          } else {
            state.log(String::from("unconfigured_buffer"));
          }
        }
        if ours.lock {
          let size = ours.buffer_size.or(ours.shown_size);
          let label = match size {
            Some((width, height)) => format!("{width}x{height}"),
            None => String::from("null"),
          };
          state.log(format!("lock commit {label}"));
        }
        if let Some(layer) = ours.layer.clone()
          && !std::mem::replace(&mut ours.configured, true)
        {
          let size = layer
            .data::<Mutex<(u32, u32)>>()
            .map(|size| *size.lock().expect("a size"))
            .unwrap_or_default();
          let (width, height) = OUTPUT;
          let width = if size.0 == 0 { width as u32 } else { size.0 };
          let height = if size.1 == 0 { height as u32 } else { size.1 };
          for output in &state.outputs {
            surface.enter(output);
          }
          layer.configure(state.serial(), width, height);
        }
        if let Some(buffer) = ours.buffer.take() {
          ours.shown_size = ours.buffer_size.take();
          if let Some(old) = ours.shown.replace(buffer) {
            old.release();
          }
        }
        if state.copying
          && let Some(copied) = ours.shown.take()
        {
          copied.release();
        }
        if state.globals.vblank.is_some() && !ours.callbacks.is_empty() {
          let answered = state
            .answered
            .map_or(String::from("none"), |n| n.to_string());
          state.log(format!("frame {answered}"));
          state.held.append(&mut ours.callbacks);
        }
        for callback in ours.callbacks.drain(..) {
          callback.done(0);
        }
      }
      _ => {}
    }
  }
}

impl Dispatch<ZwlrLayerShellV1, ()> for State {
  fn request(
    state: &mut State,
    _: &Client,
    _: &ZwlrLayerShellV1,
    request: zwlr_layer_shell_v1::Request,
    _: &(),
    _: &DisplayHandle,
    init: &mut DataInit<'_, State>,
  ) {
    if let zwlr_layer_shell_v1::Request::GetLayerSurface {
      id,
      surface,
      output,
      ..
    } = request
    {
      if state.globals.log_outputs
        && let Some(index) = output.as_ref().and_then(|output| output.data::<usize>())
      {
        state.log(format!("layer output {index}"));
      }
      let layer = init.init(id, Mutex::new((0_u32, 0_u32)));
      let data = surface.data::<Mutex<Surface>>().expect("a surface's data");
      data.lock().expect("a surface").layer = Some(layer);
    }
  }
}

impl Dispatch<ZwlrLayerSurfaceV1, Mutex<(u32, u32)>> for State {
  fn request(
    state: &mut State,
    _: &Client,
    _: &ZwlrLayerSurfaceV1,
    request: zwlr_layer_surface_v1::Request,
    size: &Mutex<(u32, u32)>,
    _: &DisplayHandle,
    _: &mut DataInit<'_, State>,
  ) {
    match request {
      zwlr_layer_surface_v1::Request::SetSize { width, height } => {
        *size.lock().expect("a size") = (width, height);
      }
      zwlr_layer_surface_v1::Request::SetKeyboardInteractivity {
        keyboard_interactivity,
      } if state.globals.toplevels => {
        state.log(format!("keyboard {keyboard_interactivity:?}"));
      }
      zwlr_layer_surface_v1::Request::Destroy if state.globals.toplevels => {
        state.log(String::from("layer destroyed"));
      }
      _ => {}
    }
  }
}

impl GlobalDispatch<WlSeat, ()> for State {
  fn bind(
    state: &mut State,
    _: &DisplayHandle,
    _: &Client,
    resource: New<WlSeat>,
    _: &(),
    init: &mut DataInit<'_, State>,
  ) {
    let seat = init.init(resource, ());
    let mut can = wl_seat::Capability::empty();
    if state.globals.touch {
      can |= wl_seat::Capability::Touch;
    }
    if state.globals.pointer {
      can |= wl_seat::Capability::Pointer;
    }
    seat.capabilities(can);
    seat.name(String::from("seat0"));
  }
}

impl Dispatch<WlSeat, ()> for State {
  fn request(
    state: &mut State,
    _: &Client,
    _: &WlSeat,
    request: wl_seat::Request,
    _: &(),
    _: &DisplayHandle,
    init: &mut DataInit<'_, State>,
  ) {
    match request {
      wl_seat::Request::GetTouch { id } => state.touches.push(init.init(id, ())),
      wl_seat::Request::GetPointer { id } => state.pointers.push(init.init(id, ())),
      _ => {}
    }
  }
}

impl GlobalDispatch<ExtBackgroundEffectManagerV1, bool> for State {
  fn bind(
    state: &mut State,
    _: &DisplayHandle,
    _: &Client,
    resource: New<ExtBackgroundEffectManagerV1>,
    now: &bool,
    init: &mut DataInit<'_, State>,
  ) {
    let manager = init.init(resource, ());
    let can = if *now {
      Capability::Blur
    } else {
      Capability::empty()
    };
    manager.capabilities(can);
    state.effects.push(manager);
  }
}

impl Dispatch<ExtBackgroundEffectManagerV1, ()> for State {
  fn request(
    _: &mut State,
    _: &Client,
    _: &ExtBackgroundEffectManagerV1,
    request: ext_background_effect_manager_v1::Request,
    _: &(),
    _: &DisplayHandle,
    init: &mut DataInit<'_, State>,
  ) {
    if let ext_background_effect_manager_v1::Request::GetBackgroundEffect { id, .. } = request {
      init.init(id, ());
    }
  }
}

impl Dispatch<ExtBackgroundEffectSurfaceV1, ()> for State {
  fn request(
    state: &mut State,
    _: &Client,
    _: &ExtBackgroundEffectSurfaceV1,
    request: ext_background_effect_surface_v1::Request,
    _: &(),
    _: &DisplayHandle,
    _: &mut DataInit<'_, State>,
  ) {
    if let ext_background_effect_surface_v1::Request::SetBlurRegion { region } = request {
      let rects = region.map(|region| {
        let rects = region.data::<Mutex<Vec<[i32; 4]>>>().expect("a region");
        let rects = rects.lock().expect("a region");
        let rects = rects
          .iter()
          .map(|rect| rect.map(|n| n.to_string()).join(","));
        rects.collect::<Vec<_>>().join(" ")
      });
      state.log(format!("blur {}", rects.as_deref().unwrap_or("none")));
    }
  }
}

impl GlobalDispatch<ExtWorkspaceManagerV1, ()> for State {
  fn bind(
    state: &mut State,
    handle: &DisplayHandle,
    client: &Client,
    resource: New<ExtWorkspaceManagerV1>,
    _: &(),
    init: &mut DataInit<'_, State>,
  ) {
    let manager = init.init(resource, ());
    let group = client
      .create_resource::<ExtWorkspaceGroupHandleV1, (), State>(handle, 1, ())
      .expect("a group");
    manager.workspace_group(&group);
    group.capabilities(GroupCapabilities::empty());
    for (name, can) in state.globals.workspaces.clone().unwrap_or_default() {
      let workspace = client
        .create_resource::<ExtWorkspaceHandleV1, &'static str, State>(handle, 1, name)
        .expect("a workspace");
      manager.workspace(&workspace);
      workspace.name(name.to_owned());
      workspace.capabilities(can);
      workspace.state(ext_workspace_handle_v1::State::empty());
      group.workspace_enter(&workspace);
    }
    manager.done();
  }
}

impl Dispatch<ExtWorkspaceManagerV1, ()> for State {
  fn request(
    state: &mut State,
    _: &Client,
    _: &ExtWorkspaceManagerV1,
    request: ext_workspace_manager_v1::Request,
    _: &(),
    _: &DisplayHandle,
    _: &mut DataInit<'_, State>,
  ) {
    if let ext_workspace_manager_v1::Request::Commit = request {
      state.log(String::from("commit"));
    }
  }
}

impl Dispatch<ExtWorkspaceHandleV1, &'static str> for State {
  fn request(
    state: &mut State,
    _: &Client,
    _: &ExtWorkspaceHandleV1,
    request: ext_workspace_handle_v1::Request,
    name: &&'static str,
    _: &DisplayHandle,
    _: &mut DataInit<'_, State>,
  ) {
    let what = match request {
      ext_workspace_handle_v1::Request::Activate => "activate",
      ext_workspace_handle_v1::Request::Deactivate => "deactivate",
      ext_workspace_handle_v1::Request::Remove => "remove",
      ext_workspace_handle_v1::Request::Assign { .. } => "assign",
      _ => return,
    };
    state.log(format!("{what} {name}"));
  }
}

impl Dispatch<XdgActivationV1, ()> for State {
  fn request(
    _: &mut State,
    _: &Client,
    _: &XdgActivationV1,
    request: xdg_activation_v1::Request,
    _: &(),
    _: &DisplayHandle,
    init: &mut DataInit<'_, State>,
  ) {
    if let xdg_activation_v1::Request::GetActivationToken { id } = request {
      init.init(id, Mutex::new(Token::default()));
    }
  }
}

/// What a token's request was given before its commit.
#[derive(Default)]
struct Token {
  app_id: Option<String>,
  serial: Option<u32>,
  surface: Option<WlSurface>,
}

impl Dispatch<XdgActivationTokenV1, Mutex<Token>> for State {
  fn request(
    state: &mut State,
    _: &Client,
    token: &XdgActivationTokenV1,
    request: xdg_activation_token_v1::Request,
    data: &Mutex<Token>,
    _: &DisplayHandle,
    _: &mut DataInit<'_, State>,
  ) {
    let mut ours = data.lock().expect("a token");
    match request {
      xdg_activation_token_v1::Request::SetAppId { app_id } => ours.app_id = Some(app_id),
      xdg_activation_token_v1::Request::SetSerial { serial, .. } => ours.serial = Some(serial),
      xdg_activation_token_v1::Request::SetSurface { surface } => ours.surface = Some(surface),
      xdg_activation_token_v1::Request::Commit => {
        let panel = |surface: &WlSurface| {
          let data = surface.data::<Mutex<Surface>>().expect("a surface's data");
          data.lock().expect("a surface").layer.is_some()
        };
        let on = match &ours.surface {
          None => "none",
          Some(surface) if panel(surface) => "panel",
          Some(_) => "other",
        };
        let serial = ours.serial.map_or(String::from("none"), |n| n.to_string());
        let app_id = ours.app_id.as_deref().unwrap_or("none");
        state.log(format!("token {app_id} serial {serial} on {on}"));
        state.tokens += 1;
        token.done(format!("token-{}", state.tokens));
      }
      xdg_activation_token_v1::Request::Destroy => state.log(String::from("token destroyed")),
      _ => {}
    }
  }
}

impl Dispatch<ZwpPointerGesturesV1, ()> for State {
  fn request(
    state: &mut State,
    _: &Client,
    _: &ZwpPointerGesturesV1,
    request: zwp_pointer_gestures_v1::Request,
    _: &(),
    _: &DisplayHandle,
    init: &mut DataInit<'_, State>,
  ) {
    if let zwp_pointer_gestures_v1::Request::GetPinchGesture { id, .. } = request {
      state.pinches.push(init.init(id, ()));
    }
  }
}
