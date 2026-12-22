//! [`Video`], a widget that plays local video files (`.mp4`, `.webm`, `.mkv`,
//! `.mov`, `.gif`) through an external `ffmpeg` process.
//!
//! Nothing starts until a `Video` widget is mounted with a non-empty path,
//! `playing` is `true`, the widget is visible, and it has a non-zero target
//! size. Pausing, hiding, clearing the source, or disposing the widget's owner
//! stops `ffmpeg` immediately, so a paused or hidden video wakes nothing.

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::ffi::OsString;
use std::io::{ErrorKind, PipeReader, Read};
use std::os::fd::AsFd;
use std::panic::{self, AssertUnwindSafe, Location};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::rc::{Rc, Weak};
use std::sync::Once;

use calloop::{Interest, RegistrationToken};
use crabshell_reactive::{Memo, Signal, untrack};
use crabshell_ui::{
  Align, Capture, CaptureFrame, Cx, Element, Fit, IntoProp, Prop, Rect, Region, Row,
  ScreencopyView, Style, Widget,
};
use rustix::process::{Pid, PidfdFlags, Signal as Kill, kill_process_group, pidfd_open};

use crate::lines::panic_message;
use crate::{Shared, spawn};

/// The default frame rate cap in frames per second.
const DEFAULT_FPS: u32 = 30;

/// The highest frame rate cap accepted.
const MAX_FPS: u32 = 60;

/// The largest decoded frame side in pixels.
const MAX_SIDE: u32 = 4096;

/// The largest decoded frame area in pixels (16 MiB as RGBA). Fits 1920x1080
/// and 2560x1440 at full resolution and scales larger requests down while
/// keeping aspect ratio.
const MAX_FRAME_PIXELS: u64 = 4 * 1024 * 1024;

/// The most bytes of `ffmpeg`'s standard error read for logging.
const MAX_STDERR: usize = 4 * 1024;

/// The most bytes drained from `ffmpeg`'s standard error in one event-loop
/// dispatch, so a runaway decoder cannot starve the loop.
const MAX_STDERR_DRAIN: usize = 256 * 1024;

type SharedProp<T> = Rc<dyn Fn() -> T>;

/// What every [`Video`] widget shares with the shell: the event loop, the
/// `ffmpeg` path, and the running decoders so they stop on shell exit.
pub(crate) struct Service {
  shared: Rc<Shared>,
  live: RefCell<Vec<Weak<RefCell<Run>>>>,
}

impl Service {
  pub(crate) fn new(shared: Rc<Shared>) -> Service {
    Service {
      shared,
      live: RefCell::default(),
    }
  }
}

/// Stops every `ffmpeg` process started by [`Video`], called before the shell
/// exits since `std::process::exit` skips drops.
pub(crate) fn stop_all(cx: &Cx) {
  let Some(service) = cx.service::<Service>() else {
    return;
  };
  let live: Vec<Rc<RefCell<Run>>> = service
    .live
    .borrow()
    .iter()
    .filter_map(Weak::upgrade)
    .collect();
  for run in live {
    run.borrow_mut().stop();
  }
}

/// Plays a local video file (`.mp4`, `.webm`, `.mkv`, and anything else the
/// installed `ffmpeg` decodes) in a widget box, backed by an external `ffmpeg`
/// process.
///
/// The widget draws nothing until the first frame arrives. Setting
/// [`playing`](Self::playing) or [`visible`](Self::visible) to `false`, or
/// hiding the panel inside `cx.per_output`, stops `ffmpeg` immediately (zero
/// wakeups while paused or off screen) and keeps the last decoded frame until
/// playback resumes or the source changes. Setting the source to an empty path
/// stops `ffmpeg` and clears the frame.
///
/// If `ffmpeg` is not installed or cannot decode the file, the failure is
/// logged once and the shell keeps running.
///
/// Every frame is decoded by `ffmpeg` and copied into the shell. A 24 fps
/// 1080p loop took about 90% of a CPU core across the shell and `ffmpeg`,
/// which held 540 MiB, so play short clips in small boxes and use a still
/// picture for a wallpaper.
///
/// ```
/// use crabshell_services::Video;
/// use crabshell_ui::{Fit, Style};
///
/// let preview = Video::new("/path/to/clip.mp4")
///     .width(320)
///     .height(180)
///     .fit(Fit::Cover)
///     .fps(30)
///     .style(Style::new().radius(8.0));
/// ```
pub struct Video {
  source: Prop<PathBuf>,
  at: &'static Location<'static>,
  width: Option<Prop<u32>>,
  height: Option<Prop<u32>>,
  fit: Option<Prop<Fit>>,
  playing: Option<Prop<bool>>,
  looping: Option<Prop<bool>>,
  fps: Option<Prop<u32>>,
  decode_size: Option<Prop<Option<(u32, u32)>>>,
  /// Each `.style()` call's, laid over the ones before.
  style: Vec<Prop<Style>>,
  visible: Option<Prop<bool>>,
  geometry: Option<Signal<Rect>>,
  mapped_geometry: Option<Signal<Rect>>,
  accessible_name: Option<Prop<String>>,
  mask_region: Option<Prop<Option<Region>>>,
}

impl Video {
  /// A video of the file at `source`: a path (`&str`, `String`, `&Path`, or
  /// `PathBuf`) or a closure that returns one. Plays and loops by default at
  /// up to 30 fps.
  #[track_caller]
  pub fn new(source: impl IntoProp<PathBuf>) -> Video {
    Video {
      source: source.into_prop(),
      at: Location::caller(),
      width: None,
      height: None,
      fit: None,
      playing: None,
      looping: None,
      fps: None,
      decode_size: None,
      style: Vec::new(),
      visible: None,
      geometry: None,
      mapped_geometry: None,
      accessible_name: None,
      mask_region: None,
    }
  }

  /// Sets the width in logical pixels.
  pub fn width(mut self, width: impl IntoProp<u32>) -> Video {
    self.width = Some(width.into_prop());
    self
  }

  /// Sets the height in logical pixels.
  pub fn height(mut self, height: impl IntoProp<u32>) -> Video {
    self.height = Some(height.into_prop());
    self
  }

  /// Sets how the video fills its box when their shapes differ. Defaults to
  /// [`Fit::Fill`], matching [`Image`](crabshell_ui::Image).
  pub fn fit(mut self, fit: impl IntoProp<Fit>) -> Video {
    self.fit = Some(fit.into_prop());
    self
  }

  /// Whether playback runs. `true` by default. Setting this to `false` stops
  /// `ffmpeg` immediately, keeping the last frame shown and waking nothing.
  pub fn playing(mut self, playing: impl IntoProp<bool>) -> Video {
    self.playing = Some(playing.into_prop());
    self
  }

  /// Whether playback loops when it reaches the end. `true` by default. When
  /// `false`, `ffmpeg` exits after the last frame and wakes nothing.
  pub fn looping(mut self, looping: impl IntoProp<bool>) -> Video {
    self.looping = Some(looping.into_prop());
    self
  }

  /// Caps the decoded frame rate in frames per second. Defaults to 30 and is
  /// clamped to `1..=60`.
  pub fn fps(mut self, fps: impl IntoProp<u32>) -> Video {
    self.fps = Some(fps.into_prop());
    self
  }

  /// Decodes frames at `width` by `height` pixels instead of the widget's
  /// laid-out box size. `None`, the default, uses the box size. Clamped to at
  /// most 4096 a side and 16 MiB per frame.
  pub fn decode_size(mut self, size: impl IntoProp<Option<(u32, u32)>>) -> Video {
    self.decode_size = Some(size.into_prop());
    self
  }

  /// Sets the widget's style, laid over any an earlier call set: each
  /// field this one sets wins. Rounded corners clip the video frame unless
  /// `clip` is explicitly set to `false`.
  pub fn style(mut self, style: impl IntoProp<Style>) -> Video {
    self.style.push(style.into_prop());
    self
  }

  /// Shows or hides the video, as [`Row::visible`] does. Hiding it also stops
  /// `ffmpeg` until it is shown again.
  pub fn visible(mut self, visible: impl IntoProp<bool>) -> Video {
    self.visible = Some(visible.into_prop());
    self
  }

  /// Shares where the video is after each layout that moves it, as
  /// [`Row::geometry`] does.
  pub fn geometry(mut self, geometry: Signal<Rect>) -> Video {
    self.geometry = Some(geometry);
    self
  }

  /// Shares where the video is drawn, through every transform, as
  /// [`Row::mapped_geometry`] does.
  pub fn mapped_geometry(mut self, geometry: Signal<Rect>) -> Video {
    self.mapped_geometry = Some(geometry);
    self
  }

  /// Sets the screen reader label, as [`Row::accessible_name`] does.
  pub fn accessible_name(mut self, name: impl IntoProp<String>) -> Video {
    self.accessible_name = Some(name.into_prop());
    self
  }

  /// Cuts what the video draws to `region`, as [`Row::mask_region`] does.
  pub fn mask_region(mut self, region: impl IntoProp<Option<Region>>) -> Video {
    self.mask_region = Some(region.into_prop());
    self
  }
}

impl Widget for Video {
  fn into_element(self: Box<Self>) -> Element {
    let at = self.at;
    let source = self.source.shared();
    let fit: SharedProp<Fit> = self.fit.map_or_else(|| Rc::new(Fit::default), Prop::shared);
    let playing: SharedProp<bool> = self.playing.map_or_else(|| Rc::new(|| true), Prop::shared);
    let looping: SharedProp<bool> = self.looping.map_or_else(|| Rc::new(|| true), Prop::shared);
    let fps: SharedProp<u32> = self
      .fps
      .map_or_else(|| Rc::new(|| DEFAULT_FPS), Prop::shared);
    let decode_size: SharedProp<Option<(u32, u32)>> = self
      .decode_size
      .map_or_else(|| Rc::new(|| None), Prop::shared);
    let visible: Option<SharedProp<bool>> = self.visible.map(Prop::shared);

    let outer_visible = visible.clone();
    let styles: Vec<SharedProp<Style>> = self.style.into_iter().map(Prop::shared).collect();
    let width_prop = self.width.map(Prop::shared);
    let height_prop = self.height.map(Prop::shared);

    let mut outer = Row::new().align(Align::Stretch);
    if !styles.is_empty() || width_prop.is_some() || height_prop.is_some() {
      outer = outer.style(move || {
        let mut style = styles
          .iter()
          .fold(Style::new(), |style, prop| style.merge(prop()));
        if let Some(width) = &width_prop {
          style.width = Some(width() as f32);
        }
        if let Some(height) = &height_prop {
          style.height = Some(height() as f32);
        }
        if style.radius.is_some() && style.clip.is_none() {
          style.clip = Some(true);
        }
        style
      });
    }
    if let Some(visible) = outer_visible {
      outer = outer.visible(move || visible());
    }
    if let Some(geometry) = self.geometry {
      outer = outer.geometry(geometry);
    }
    if let Some(geometry) = self.mapped_geometry {
      outer = outer.mapped_geometry(geometry);
    }
    if let Some(name) = self.accessible_name {
      outer = outer.accessible_name(name);
    }
    if let Some(region) = self.mask_region {
      outer = outer.mask_region(region);
    }

    // `cx.service::<Service>()` and an owner for the decoder lifecycle come
    // from a single keyed child, the same pattern `Tray` uses.
    outer = outer.children_keyed(
      || vec![()],
      |_| (),
      move |cx, _| {
        let capture = Capture::external(cx);
        let box_rect = cx.signal(Rect::default());
        let service = cx.service::<Service>();
        if service.is_none() {
          static LOGGED: Once = Once::new();
          LOGGED.call_once(|| {
            tracing::warn!("Video needs the services the shell provides; nothing plays");
          });
        }
        let inner = Rc::new(Inner {
          service,
          capture,
          at,
          state: RefCell::new(State {
            playback: None,
            last_error: None,
          }),
        });
        let _keep = cx.signal(Keep(Rc::clone(&inner)));

        let on_screen = cx.on_screen();
        let desired: Memo<Desired> = {
          let source = Rc::clone(&source);
          let fit = Rc::clone(&fit);
          let playing = Rc::clone(&playing);
          let looping = Rc::clone(&looping);
          let fps = Rc::clone(&fps);
          let decode_size = Rc::clone(&decode_size);
          let visible = visible.clone();
          cx.memo(move || {
            let Some(path) = eval_prop(at, "source", || source()) else {
              return Desired::Empty;
            };
            if path.as_os_str().is_empty() {
              return Desired::Empty;
            }
            if !on_screen.get() {
              return Desired::Paused;
            }
            if let Some(visible) = &visible
              && !eval_prop(at, "visible", || visible()).unwrap_or(false)
            {
              return Desired::Paused;
            }
            if !eval_prop(at, "playing", || playing()).unwrap_or(false) {
              return Desired::Paused;
            }
            let raw_size = match eval_prop(at, "decode_size", || decode_size()) {
              Some(Some((w, h))) => (w, h),
              Some(None) => {
                let rect = box_rect.get();
                if rect.width.is_finite()
                  && rect.height.is_finite()
                  && rect.width > 0.0
                  && rect.height > 0.0
                {
                  (rect.width.round() as u32, rect.height.round() as u32)
                } else {
                  (0, 0)
                }
              }
              None => return Desired::Paused,
            };
            let Some((width, height)) = clamp_frame_size(raw_size.0, raw_size.1) else {
              return Desired::Paused;
            };
            let fit = eval_prop(at, "fit", || fit()).unwrap_or_default();
            let looping = eval_prop(at, "looping", || looping()).unwrap_or(true);
            let fps = eval_prop(at, "fps", || fps())
              .unwrap_or(DEFAULT_FPS)
              .clamp(1, MAX_FPS);
            Desired::Play(Spec {
              path,
              width,
              height,
              fit,
              looping,
              fps,
            })
          })
        };

        let weak = Rc::downgrade(&inner);
        cx.effect(move || {
          let desired = desired.get();
          if let Some(inner) = weak.upgrade() {
            untrack(|| inner.apply(desired));
          }
        });

        let view_fit = Rc::clone(&fit);
        ScreencopyView::of(capture)
          .fit(move || eval_prop(at, "fit", || view_fit()).unwrap_or_default())
          .style(Style::new().grow(1.0).align_self(Align::Stretch))
          .geometry(box_rect)
      },
    );

    Box::new(outer).into_element()
  }
}

/// Evaluates a user property closure inside `catch_unwind` with no borrows held.
fn eval_prop<T>(
  at: &'static Location<'static>,
  prop: &'static str,
  f: impl FnOnce() -> T,
) -> Option<T> {
  panic::catch_unwind(AssertUnwindSafe(f))
    .inspect_err(|payload| {
      let message = panic_message(payload.as_ref());
      tracing::error!("Video.{prop} (called at {at}) panicked: {message}");
    })
    .ok()
}

/// Clamps `(width, height)` to at most [`MAX_SIDE`] on each axis and
/// [`MAX_FRAME_PIXELS`] total pixels while preserving aspect ratio. Returns
/// `None` if either side is 0.
fn clamp_frame_size(width: u32, height: u32) -> Option<(u32, u32)> {
  if width == 0 || height == 0 {
    return None;
  }
  let mut w = f64::from(width);
  let mut h = f64::from(height);
  let max_side = f64::from(MAX_SIDE);
  if w > max_side || h > max_side {
    let scale = (max_side / w).min(max_side / h);
    w *= scale;
    h *= scale;
  }
  let pixels = w * h;
  if pixels > MAX_FRAME_PIXELS as f64 {
    let scale = (MAX_FRAME_PIXELS as f64 / pixels).sqrt();
    w *= scale;
    h *= scale;
  }
  Some(((w.floor() as u32).max(1), (h.floor() as u32).max(1)))
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Desired {
  /// Empty path or panicked source: stop and clear the shown frame.
  Empty,
  /// Paused, hidden, or zero target size: stop and keep the last frame.
  Paused,
  /// Run `ffmpeg` with this exact configuration.
  Play(Spec),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Spec {
  path: PathBuf,
  width: u32,
  height: u32,
  fit: Fit,
  looping: bool,
  fps: u32,
}

/// Stops playback when the `Video` widget's owner is disposed.
struct Keep(Rc<Inner>);

impl Drop for Keep {
  fn drop(&mut self) {
    let playback = self.0.state.borrow_mut().playback.take();
    drop(playback);
  }
}

struct Inner {
  service: Option<Rc<Service>>,
  capture: Capture,
  at: &'static Location<'static>,
  state: RefCell<State>,
}

struct State {
  playback: Option<Playback>,
  /// Dedupes repeated identical error logs for this widget.
  last_error: Option<String>,
}

impl Inner {
  fn apply(self: &Rc<Self>, desired: Desired) {
    let old = self.state.borrow_mut().playback.take();
    drop(old);
    let spec = match desired {
      Desired::Empty => {
        self.state.borrow_mut().last_error = None;
        self.capture.set_frame(None);
        return;
      }
      Desired::Paused => return,
      Desired::Play(spec) => spec,
    };
    let Some(service) = self.service.clone() else {
      return;
    };
    let weak = Rc::downgrade(self);
    match start_playback(&service, spec, self.capture, move |error| {
      if let Some(inner) = weak.upgrade() {
        inner.log_error(error);
      }
    }) {
      Ok(playback) => {
        let mut state = self.state.borrow_mut();
        state.playback = Some(playback);
        state.last_error = None;
      }
      Err(error) => self.log_error(error),
    }
  }

  fn log_error(&self, error: String) {
    let mut state = self.state.borrow_mut();
    if state.last_error.as_deref() == Some(error.as_str()) {
      return;
    }
    state.last_error = Some(error.clone());
    drop(state);
    tracing::warn!(at = %self.at, "{error}");
  }
}

/// One running `ffmpeg` process. Dropping it stops the process group and
/// removes its file descriptors from the event loop.
struct Playback(Rc<RefCell<Run>>);

impl Drop for Playback {
  fn drop(&mut self) {
    let on_error = {
      let mut state = self.0.borrow_mut();
      state.stop();
      state.on_error.take()
    };
    drop(on_error);
  }
}

struct Run {
  shared: Rc<Shared>,
  capture: Capture,
  width: u32,
  height: u32,
  frame_len: usize,
  /// Partially read frame bytes from `ffmpeg`'s stdout.
  buf: Vec<u8>,
  child: Option<Child>,
  out: Option<(PipeReader, RegistrationToken)>,
  err: Option<(PipeReader, RegistrationToken)>,
  /// First [`MAX_STDERR`] bytes of `ffmpeg`'s stderr for error reporting.
  stderr: Vec<u8>,
  exit: Option<RegistrationToken>,
  on_error: Option<Box<dyn FnOnce(String)>>,
}

fn filter_graph(spec: &Spec) -> String {
  let (w, h, fps) = (spec.width, spec.height, spec.fps);
  match spec.fit {
    Fit::Fill => format!("fps={fps},scale={w}:{h}"),
    Fit::Cover => {
      format!("fps={fps},scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h}")
    }
    Fit::Contain => format!(
      "fps={fps},scale={w}:{h}:force_original_aspect_ratio=decrease,format=rgba,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:color=black@0"
    ),
    _ => format!("fps={fps},scale={w}:{h}"),
  }
}

fn build_command(ffmpeg: &Path, spec: &Spec) -> Command {
  let mut command = Command::new(ffmpeg);
  command.args([
    "-v",
    "error",
    "-nostdin",
    "-protocol_whitelist",
    "file,pipe",
    "-re",
  ]);
  if spec.looping {
    command.args(["-stream_loop", "-1"]);
  }
  let mut input = OsString::from("file:");
  input.push(&spec.path);
  command.arg("-i").arg(input);
  command.args(["-an", "-sn", "-dn"]);
  command.arg("-vf").arg(filter_graph(spec));
  command.args(["-pix_fmt", "rgba", "-f", "rawvideo", "pipe:1"]);
  command
}

fn start_playback(
  service: &Rc<Service>,
  spec: Spec,
  capture: Capture,
  on_error: impl FnOnce(String) + 'static,
) -> Result<Playback, String> {
  let shared = &service.shared;
  let Some(event_loop) = shared.event_loop() else {
    return Err(String::from("the shell is stopping"));
  };
  let frame_len = (spec.width as usize)
    .checked_mul(spec.height as usize)
    .and_then(|pixels| pixels.checked_mul(4))
    .ok_or_else(|| String::from("video frame dimensions overflow"))?;

  let mut command = build_command(&shared.config.ffmpeg, &spec);
  let spawned = crate::process::spawn_piped(&mut command, false);
  drop(command);
  let (child, out, err, _) = spawned.map_err(|error| match error.kind() {
    ErrorKind::NotFound => format!(
      "couldn't start `{}` (install ffmpeg to play videos): {error}",
      shared.config.ffmpeg.display()
    ),
    _ => format!(
      "couldn't start `{}`: {error}",
      shared.config.ffmpeg.display()
    ),
  })?;

  let pidfd = pidfd_open(Pid::from_child(&child), PidfdFlags::NONBLOCK);
  let run = Rc::new(RefCell::new(Run {
    shared: Rc::clone(shared),
    capture,
    width: spec.width,
    height: spec.height,
    frame_len,
    buf: Vec::with_capacity(frame_len),
    child: Some(child),
    out: None,
    err: None,
    stderr: Vec::new(),
    exit: None,
    on_error: Some(Box::new(on_error)),
  }));
  let playback = Playback(Rc::clone(&run));

  let mut live = service.live.borrow_mut();
  live.retain(|entry| entry.strong_count() > 0);
  live.push(Rc::downgrade(&run));
  drop(live);

  let fd = out.as_fd().try_clone_to_owned();
  let reader = Rc::clone(&run);
  let token = fd
    .ok()
    .and_then(|fd| event_loop.insert_fd(fd, Interest::READ, Box::new(move || on_output(&reader))));
  let err_fd = err.as_fd().try_clone_to_owned();
  let err_reader = Rc::clone(&run);
  let err_token = err_fd.ok().and_then(|fd| {
    event_loop.insert_fd(fd, Interest::READ, Box::new(move || on_stderr(&err_reader)))
  });
  let ended = Rc::clone(&run);
  let exit = pidfd
    .ok()
    .and_then(|fd| event_loop.insert_fd(fd, Interest::READ, Box::new(move || on_exit(&ended))));

  let mut state = run.borrow_mut();
  state.out = token.map(|token| (out, token));
  state.err = err_token.map(|token| (err, token));
  state.exit = exit;
  let followed = state.out.is_some() && state.err.is_some() && state.exit.is_some();
  drop(state);
  if !followed {
    return Err(String::from("couldn't follow ffmpeg in the event loop"));
  }
  Ok(playback)
}

fn on_output(run: &Rc<RefCell<Run>>) {
  let (capture, frame) = {
    let mut state = run.borrow_mut();
    let (frame, eof) = state.drain_frames();
    if eof && let Some((_, token)) = state.out.take() {
      state.remove(token);
    }
    (state.capture, frame)
  };
  if let Some(frame) = frame {
    capture.set_frame(Some(frame));
  }
}

fn on_stderr(run: &Rc<RefCell<Run>>) {
  let mut state = run.borrow_mut();
  if state.drain_stderr()
    && let Some((_, token)) = state.err.take()
  {
    state.remove(token);
  }
}

fn on_exit(run: &Rc<RefCell<Run>>) {
  let (capture, frame, error, on_error) = {
    let mut state = run.borrow_mut();
    let status = match state.child.as_mut().map(Child::try_wait) {
      Some(Ok(Some(status))) => Some(status),
      Some(Ok(None)) | None => return,
      Some(Err(_)) => None,
    };
    state.child = None;
    let (frame, _) = state.drain_frames();
    state.drain_stderr();
    let error = failure_message(status, &String::from_utf8_lossy(&state.stderr));
    state.stop();
    let on_error = state.on_error.take();
    (state.capture, frame, error, on_error)
  };
  if let Some(frame) = frame {
    capture.set_frame(Some(frame));
  }
  if let (Some(message), Some(report)) = (error, on_error) {
    report(message);
  }
}

fn failure_message(status: Option<ExitStatus>, stderr: &str) -> Option<String> {
  if status.is_some_and(|status| status.success()) {
    return None;
  }
  let detail = stderr.trim();
  if !detail.is_empty() {
    return Some(format!("ffmpeg failed: {detail}"));
  }
  match status.and_then(|status| status.code()) {
    Some(code) => Some(format!("ffmpeg exited with status {code}")),
    None => Some(String::from("ffmpeg stopped unexpectedly")),
  }
}

impl Run {
  /// Drains non-blocking chunks from `ffmpeg`'s stdout, returning the newest
  /// complete frame (dropping stale frames if more than one arrived) and
  /// whether EOF was reached.
  fn drain_frames(&mut self) -> (Option<CaptureFrame>, bool) {
    let Some((out, _)) = self.out.as_mut() else {
      return (None, true);
    };
    let budget = self.frame_len.saturating_mul(2).max(256 * 1024);
    let mut total_read = 0usize;
    let mut latest: Option<Vec<u8>> = None;
    let mut eof = false;

    while total_read < budget {
      let need = self.frame_len.saturating_sub(self.buf.len());
      let step = need.min(64 * 1024);
      let start = self.buf.len();
      self.buf.resize(start + step, 0);
      match out.read(&mut self.buf[start..]) {
        Ok(0) => {
          self.buf.truncate(start);
          eof = true;
          break;
        }
        Ok(read) => {
          self.buf.truncate(start + read);
          total_read += read;
          if self.buf.len() == self.frame_len {
            // Reuse an overwritten frame buffer when multiple frames land in
            // one dispatch instead of allocating again.
            let next_buf = match latest.take() {
              Some(mut recycled) => {
                recycled.clear();
                recycled
              }
              None => Vec::with_capacity(self.frame_len),
            };
            let complete = std::mem::replace(&mut self.buf, next_buf);
            latest = Some(complete);
          }
        }
        Err(error) if error.kind() == ErrorKind::Interrupted => {
          self.buf.truncate(start);
        }
        Err(error) if error.kind() == ErrorKind::WouldBlock => {
          self.buf.truncate(start);
          break;
        }
        Err(_) => {
          self.buf.truncate(start);
          eof = true;
          break;
        }
      }
    }

    let frame = latest.map(|mut rgba| {
      premultiply_rgba(&mut rgba);
      CaptureFrame::new(self.width, self.height, Rc::from(rgba))
    });
    (frame, eof)
  }

  /// Drains non-blocking chunks from `ffmpeg`'s stderr, keeping up to
  /// [`MAX_STDERR`] bytes for error reporting and discarding the rest so
  /// `ffmpeg` can never block on a full pipe. Returns whether EOF was reached.
  fn drain_stderr(&mut self) -> bool {
    let Some((err, _)) = self.err.as_mut() else {
      return true;
    };
    let mut chunk = [0u8; 4096];
    let mut total_read = 0usize;
    while total_read < MAX_STDERR_DRAIN {
      match err.read(&mut chunk) {
        Ok(0) => return true,
        Ok(read) => {
          total_read += read;
          let room = MAX_STDERR.saturating_sub(self.stderr.len());
          if room > 0 {
            let keep = read.min(room);
            self.stderr.extend_from_slice(&chunk[..keep]);
          }
        }
        Err(error) if error.kind() == ErrorKind::Interrupted => {}
        Err(error) if error.kind() == ErrorKind::WouldBlock => return false,
        Err(_) => return true,
      }
    }
    false
  }

  fn remove(&self, token: RegistrationToken) {
    if let Some(event_loop) = self.shared.event_loop() {
      event_loop.remove(token);
    }
  }

  fn stop(&mut self) {
    let tokens = [
      self.exit.take(),
      self.out.take().map(|(_, token)| token),
      self.err.take().map(|(_, token)| token),
    ];
    for token in tokens.into_iter().flatten() {
      self.remove(token);
    }
    if let Some(child) = self.child.take() {
      let _ = kill_process_group(Pid::from_child(&child), Kill::TERM);
      spawn::reap(&self.shared, child, String::from("ffmpeg"));
    }
  }
}

/// Converts straight RGBA bytes from `ffmpeg` into premultiplied RGBA for
/// `CaptureFrame`. Opaque pixels (alpha 255) pass through untouched.
fn premultiply_rgba(rgba: &mut [u8]) {
  for pixel in rgba.as_chunks_mut::<4>().0 {
    let a = pixel[3];
    if a == 255 {
      continue;
    }
    if a == 0 {
      pixel[0] = 0;
      pixel[1] = 0;
      pixel[2] = 0;
      continue;
    }
    let a = u16::from(a);
    pixel[0] = ((u16::from(pixel[0]) * a + 127) / 255) as u8;
    pixel[1] = ((u16::from(pixel[1]) * a + 127) / 255) as u8;
    pixel[2] = ((u16::from(pixel[2]) * a + 127) / 255) as u8;
  }
}
