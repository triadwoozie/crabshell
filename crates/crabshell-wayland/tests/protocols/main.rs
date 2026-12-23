//! The platform against a fake compositor, for protocols no compositor
//! here offers or lets a test drive: blur behind windows, touch,
//! workspace requests Sway and labwc refuse, and what an activation
//! token is asked with. They run by default.

#[path = "../fake/mod.rs"]
mod fake;

use std::cell::{Cell, RefCell};
use std::io;
use std::process::Command;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crabshell_reactive::Runtime;
use crabshell_ui::{
  Button, Color, Cx, DragContent, DragPhase, Edge, Icon, Image, ImageStatus, KeyboardFocus, Lock,
  Output, PanelWindow, PopupWindow, Rect, Region, Row, ScrollView, SessionLock, Stack, Style, Text,
  TextInput, Window,
};
use crabshell_wayland::{Event, EventLoop, OutputInfo, RenderBackend, WindowId, Windowset};
use fake::{Fake, Globals, State};
use smithay_client_toolkit::reexports::client::Connection;
use wayland_protocols::ext::workspace::v1::server::ext_workspace_handle_v1::WorkspaceCapabilities as Can;

mod activation;
mod captures;
mod drags;
mod input;
mod locks;
mod night_light;
mod panels;
mod renderers;
mod surfaces;
mod toplevels;

/// A loop connected to a new fake with `globals`.
fn connect(globals: Globals) -> (Fake, EventLoop) {
  let (fake, stream) = Fake::start(globals);
  let connection = Connection::from_socket(stream).expect("a connection");
  let event_loop = EventLoop::with_connection(connection).expect("the platform starts");
  (fake, event_loop)
}

/// Dispatches until `done`, for at most 5 s.
fn wait(event_loop: &mut EventLoop, what: &str, mut done: impl FnMut(&mut EventLoop) -> bool) {
  let deadline = Instant::now() + Duration::from_secs(5);
  while !done(event_loop) {
    assert!(Instant::now() < deadline, "timed out waiting for {what}");
    event_loop
      .dispatch(Some(Duration::from_millis(5)))
      .expect("the connection works");
  }
}

/// Dispatches for `time`, whatever comes.
fn run_for(event_loop: &mut EventLoop, time: Duration) {
  let until = Instant::now() + time;
  while Instant::now() < until {
    event_loop
      .dispatch(Some(Duration::from_millis(5)))
      .expect("the connection works");
  }
}

/// Dispatches until window `id` has committed `n` more frames than now.
fn frames(event_loop: &mut EventLoop, id: WindowId, n: u64) {
  let commits = |event_loop: &mut EventLoop| {
    let info = event_loop.platform().window_info(id);
    info.map_or(0, |info| info.commits)
  };
  let start = commits(event_loop);
  wait(event_loop, "the window's frames", |event_loop| {
    commits(event_loop) >= start + n
  });
}

/// The region the bars blur.
fn bar() -> Region {
  Region::rect(10, 0, 100, 30)
}

/// A window over the whole 640x480 output at scale 2, 4.7 MiB a buffer,
/// whose background `tint` sets, and how many buffers hold memory.
fn full_window(cx: &Cx, event_loop: &mut EventLoop) -> (crabshell_reactive::Signal<u8>, WindowId) {
  let tint = cx.signal(0_u8);
  let window = PanelWindow::new(&Output::new("FAKE-1"))
    .anchors(Edge::Top | Edge::Bottom | Edge::Left | Edge::Right)
    .style(move || Style::new().background(Color::rgb(tint.get(), 0, 0)));
  let window = event_loop.platform().add_window(Window::new(cx, window));
  frames(event_loop, window, 1);
  (tint, window)
}

/// How many of window `id`'s buffers hold memory.
fn buffers(event_loop: &mut EventLoop, id: WindowId) -> usize {
  let info = event_loop.platform().window_info(id);
  info.expect("the window").buffers
}

/// A bar with one button, 100 by 30 at its left, that counts its clicks.
fn tapped() -> (Fake, EventLoop, crabshell_reactive::Signal<u32>, Cx) {
  let (fake, mut event_loop) = connect(Globals {
    touch: true,
    pointer: true,
    activation: true,
    ..Globals::default()
  });
  let cx = Cx::new(Runtime::current().new_owner());
  let clicks = cx.signal(0_u32);
  let bar = PanelWindow::new(&Output::new("FAKE-1"))
    .anchors(Edge::Top | Edge::Left | Edge::Right)
    .height(30)
    .child(
      Button::new(Text::new("tap"))
        .style(Style::new().width(100.0).height(30.0))
        .on_click(move |_| clicks.update(|n| *n += 1)),
    );
  let bar = event_loop.platform().add_window(Window::new(&cx, bar));
  frames(&mut event_loop, bar, 1);
  (fake, event_loop, clicks, cx)
}

/// What a test logs, as text.
#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl Logs {
  fn text(&self) -> String {
    String::from_utf8_lossy(&self.0.lock().expect("the logs")).into_owned()
  }
}

impl io::Write for Logs {
  fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
    self.0.lock().expect("the logs").extend_from_slice(bytes);
    Ok(bytes.len())
  }

  fn flush(&mut self) -> io::Result<()> {
    Ok(())
  }
}

/// Two bars on `FAKE-1`, along the top and the bottom, 30 high, each
/// holding a 100 by 30 button `build` makes.
fn dnd_bars(build: impl FnOnce(&Cx) -> (Button, Button)) -> (Fake, EventLoop, Cx) {
  let (fake, mut event_loop) = connect(Globals {
    pointer: true,
    touch: true,
    data_device: true,
    ..Globals::default()
  });
  let cx = Cx::new(Runtime::current().new_owner());
  let (top, bottom) = build(&cx);
  let size = Style::new().width(100.0).height(30.0);
  for (edge, button) in [(Edge::Top, top), (Edge::Bottom, bottom)] {
    let bar = PanelWindow::new(&Output::new("FAKE-1"))
      .anchors(edge | Edge::Left | Edge::Right)
      .height(30)
      .child(Row::new().child(button.style(size)));
    let bar = event_loop.platform().add_window(Window::new(&cx, bar));
    frames(&mut event_loop, bar, 1);
  }
  (fake, event_loop, cx)
}

/// Waits for the fake to log `line`.
fn logged(fake: &Fake, event_loop: &mut EventLoop, line: &str) {
  wait(event_loop, line, |_| fake.log().iter().any(|l| l == line));
}

/// After a drag, once its frames are drawn, nothing wakes the loop: no
/// timer, pipe or callback is left in it.
fn asleep_after(event_loop: &mut EventLoop) {
  run_for(event_loop, Duration::from_millis(50));
  let (start, iterations) = (Instant::now(), event_loop.platform().stats().iterations);
  event_loop
    .dispatch(Some(Duration::from_millis(300)))
    .expect("the connection works");
  assert!(start.elapsed() >= Duration::from_millis(300), "woken early");
  assert_eq!(event_loop.platform().stats().iterations, iterations + 1);
}

/// Dispatches until windows `ids` have each committed a frame.
fn drawn(event_loop: &mut EventLoop, ids: &[WindowId]) {
  wait(event_loop, "the first frames", |event_loop| {
    ids.iter().all(|&id| drawn_with(event_loop, id).1 > 0)
  });
}

/// What window `id` asked to be drawn with, and the frames it committed.
fn drawn_with(event_loop: &mut EventLoop, id: WindowId) -> (Option<RenderBackend>, u64) {
  let info = event_loop.platform().window_info(id).expect("the window");
  (info.renderer, info.commits)
}

/// Dispatches until no helper thread opens the GPU device, which takes
/// seconds on a busy machine.
fn settled(event_loop: &mut EventLoop) {
  let deadline = Instant::now() + Duration::from_secs(30);
  while event_loop.platform().gpu_opening() {
    assert!(Instant::now() < deadline, "the GPU device never opened");
    event_loop
      .dispatch(Some(Duration::from_millis(5)))
      .expect("the connection works");
  }
}

/// Runs `f` and returns what it logged.
fn capture_logs(f: impl FnOnce()) -> String {
  let logs = Logs::default();
  let writer = logs.clone();
  let subscriber = tracing_subscriber::fmt()
    .with_writer(move || writer.clone())
    .finish();
  tracing::subscriber::with_default(subscriber, f);
  logs.text()
}

/// A panel on `output` in `layer` with a solid background.
fn layer_panel(cx: &Cx, output: &str, layer: crabshell_ui::Layer, height: u32) -> Window {
  let panel = PanelWindow::new(&Output::new(output))
    .anchors(Edge::Top | Edge::Left | Edge::Right)
    .layer(layer)
    .height(height)
    .style(Style::new().background(Color::rgb(0x20, 0x20, 0x20)));
  Window::new(cx, panel)
}
