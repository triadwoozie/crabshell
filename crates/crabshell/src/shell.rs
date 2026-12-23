//! The shell: the platform's event loop, the root context and its
//! services, and what `cx` can ask of the shell.

mod ext;
mod handles;

pub use ext::ShellExt;
pub(crate) use ext::{ipc_at, per_output_at, show_window};
pub use handles::{Toplevels, WindowManager};

use std::cell::{Cell, OnceCell, RefCell};
use std::os::unix::net::UnixStream;
use std::panic::{self, AssertUnwindSafe};
use std::rc::Rc;
use std::time::{Duration, Instant};

use calloop::generic::Generic;
use calloop::{Interest, Mode};
use crabshell_reactive::{Owner, ReadSignal, Runtime, Signal};
use crabshell_services::Sway;
use crabshell_ui::{Cx, Window};
use crabshell_wayland::{
  Event, EventLoop, LoopSignal, OutputInfo, Platform, RenderBackend, WindowId,
};
use tracing::level_filters::LevelFilter;

use crate::clipboard::Clipboard;
use crate::colors::Handle;
use crate::control;
use crate::icon_theme;
use crate::ipc::Ipc;
use crate::per_output::{self, Host, PerOutput};
use crate::persist::{self, Persisted, Stored};
use crate::switch_log::SwitchLog;
use crate::switcher::WindowSwitcher;

/// The exit status when the config is broken: the root closure panicked,
/// or every `per_output` closure panicked at startup and no other window
/// was made, so nothing shows.
pub const EXIT_ROOT_PANICKED: i32 = 1;

/// The exit status when the compositor can't be reached, or the connection
/// to it is lost, as at logout.
pub const EXIT_NO_COMPOSITOR: i32 = 2;

/// The variable the supervisor sets to `1` on a shell it starts beside the
/// old shell of a reload: it waits for `alone` before it takes what only
/// one process can hold.
const BESIDE: &str = "CRABSHELL_BESIDE";

/// Starts the shell: connects to the compositor, calls `root` with the
/// root context, usually to call [`ShellExt::per_output`], and runs the
/// event loop. It never returns. The process exits with:
///
/// - [`EXIT_ROOT_PANICKED`] (1) if `root` panics, or if every
///   [`per_output`](ShellExt::per_output) closure panics for the outputs
///   there at startup and no other window was made;
/// - [`EXIT_NO_COMPOSITOR`] (2) if there is no compositor, it lacks a
///   protocol the shell needs, or the connection is lost later.
///
/// Started without the supervisor on glibc, `run` first starts the program
/// again with `GLIBC_TUNABLES` set, so code in `main` before `run` runs
/// twice. Keep `main` to the `run` call.
///
/// Logs go to stderr at the level `CRABSHELL_LOG` names (`info` if unset).
/// Under the supervisor, `CRABSHELL_CONTROL` names its control socket, used
/// for `ready`, for saving [`session_state`](ShellExt::session_state) values on
/// a reload, which runs the new shell beside this one until it has drawn,
/// and for [`reload`](ShellExt::reload). [`ipc`](ShellExt::ipc) handlers are served at
/// `$XDG_RUNTIME_DIR/crabshell/ipc-<display>.sock`. The design doc's
/// [Writing a config](https://github.com/w0x7y/crabshell/blob/main/docs/design.md#writing-a-config)
/// section has the details.
pub fn run(root: impl FnOnce(&Cx)) -> ! {
  let started = Instant::now();
  #[cfg(target_env = "gnu")]
  let restart_failed = crate::tuned::start_again_tuned(started);
  init_logging();
  #[cfg(target_env = "gnu")]
  if let Some(problem) = restart_failed {
    tracing::warn!("{problem}");
  }
  #[cfg(target_env = "gnu")]
  let started = crate::tuned::first_start().unwrap_or(started);
  let mut event_loop = match EventLoop::connect() {
    Ok(event_loop) => event_loop,
    Err(error) => {
      tracing::error!(%error, "the shell couldn't start");
      exit_process(EXIT_NO_COMPOSITOR);
    }
  };
  // Before root, whose own `set_icon_theme` lands later and wins.
  let config = icon_theme::xdg_home(
    std::env::var_os("XDG_CONFIG_HOME"),
    std::env::var_os("HOME"),
    ".config",
  );
  let cache = icon_theme::xdg_home(
    std::env::var_os("XDG_CACHE_HOME"),
    std::env::var_os("HOME"),
    ".cache",
  );
  event_loop.platform().set_cache_home(cache);
  if let Some(theme) = config.as_deref().and_then(icon_theme::gtk_icon_theme) {
    event_loop.platform().set_icon_theme(theme);
  }
  let file = persist::state_file();
  let saved = file.as_deref().map(persist::load).unwrap_or_default();
  let stored = persist::stored_file(
    std::env::var_os("XDG_STATE_HOME"),
    std::env::var_os("HOME"),
    std::env::args_os().next(),
  );
  let runtime = persist::runtime_file(
    std::env::var_os("XDG_RUNTIME_DIR"),
    std::env::args_os().next(),
  );
  let ipc = crate::ipc::socket_path(
    std::env::var_os("XDG_RUNTIME_DIR").as_deref(),
    std::env::var_os("WAYLAND_DISPLAY").as_deref(),
  );
  // The supervisor started this one beside the old shell of a reload.
  let beside = std::env::var_os(BESIDE).is_some_and(|value| value == "1");
  let (renderer_override, renderer_problem) =
    renderer_backend(std::env::var("CRABSHELL_RENDERER").ok().as_deref());
  if let Some(problem) = renderer_problem {
    tracing::warn!("{problem}");
  }
  let built = Shell::build(
    event_loop,
    saved,
    [stored, runtime],
    ipc,
    beside,
    renderer_override,
    root,
  );
  let mut shell = match built {
    Ok(shell) => shell,
    Err(error) => {
      tracing::error!(%error, "the shell couldn't start");
      exit_process(EXIT_ROOT_PANICKED);
    }
  };
  shell.started = started;
  if let Some(stream) = control::connect() {
    shell.follow_supervisor(stream, file);
  }
  shell.follow_signals();
  shell.accessibility = true;
  shell.run()
}

/// Logs to stderr at the level `CRABSHELL_LOG` names. Does nothing if the
/// program set up `tracing` itself. A stderr that fails, such as a closed
/// pipe, drops log lines instead of panicking.
fn init_logging() {
  let (level, problem) = log_level(std::env::var("CRABSHELL_LOG").ok().as_deref());
  let _ = tracing_subscriber::fmt()
    .with_writer(std::io::stderr)
    .with_max_level(level)
    .log_internal_errors(false)
    .try_init();
  if let Some(problem) = problem {
    tracing::warn!("{problem}");
  }
}

/// The level `CRABSHELL_LOG` names, and what is wrong with it, if anything.
/// Unset or empty is `info`.
pub(crate) fn log_level(value: Option<&str>) -> (LevelFilter, Option<String>) {
  match value.map(str::trim).filter(|value| !value.is_empty()) {
    None => (LevelFilter::INFO, None),
    Some(value) => match value.parse::<LevelFilter>() {
      Ok(level) => (level, None),
      Err(_) => (
        LevelFilter::INFO,
        Some(format!(
          "CRABSHELL_LOG={value:?} isn't a level (error, warn, info, debug, trace or off); logging at info"
        )),
      ),
    },
  }
}

/// The renderer `CRABSHELL_RENDERER` names (`cpu` or `gpu`), and what is
/// wrong with it, if anything. Unset or empty leaves the default.
pub(crate) fn renderer_backend(value: Option<&str>) -> (Option<RenderBackend>, Option<String>) {
  match value.map(str::trim).filter(|value| !value.is_empty()) {
    None => (None, None),
    Some(value) if value.eq_ignore_ascii_case("cpu") => (Some(RenderBackend::Cpu), None),
    Some(value) if value.eq_ignore_ascii_case("gpu") => (Some(RenderBackend::Gpu), None),
    Some(value) => (
      None,
      Some(format!(
        "CRABSHELL_RENDERER={value:?} isn't a renderer (cpu or gpu); keeping the default"
      )),
    ),
  }
}

/// Why the shell couldn't start.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
  /// The root closure panicked; nothing would be shown.
  RootPanicked(String),
}

impl std::fmt::Display for Error {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Error::RootPanicked(message) => write!(f, "the root closure panicked: {message}"),
    }
  }
}

impl std::error::Error for Error {}

/// A shell on an event loop of its own, which the caller drives. [`run`]
/// is the usual way to start one; this is for tests and for programs that
/// run the loop themselves. Dropping it frees everything it made: every
/// reactive node under the root context, its windows and its connection.
pub struct Shell {
  event_loop: EventLoop,
  pub(crate) started: Instant,
  first_frame: bool,
  switches: SwitchLog,
  /// The shell has told the supervisor it is ready.
  said_ready: bool,
  /// What the shell last told the supervisor about its session lock.
  session_locked: bool,
  /// Whether the config showed anything at startup.
  pub(crate) startup: Startup,
  /// Follow the accessibility status once the first frame is shown, so
  /// the session bus never delays it.
  accessibility: bool,
  cx: Cx,
}

/// The startup judgment: whether every `per_output` closure panicked for
/// the outputs there at startup, and nothing else was made to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Startup {
  /// No output yet.
  Waiting,
  /// An output came, and the compositor is asked to answer after the
  /// rest it announced with it: then every builder has run for them.
  Syncing(u64),
  /// Something was shown, or nothing failed.
  Passed,
  /// Every `per_output` closure panicked, and there is no other window.
  NothingToShow,
}

impl Shell {
  /// Sets up the shell on `event_loop` and calls `root` with the root
  /// context, which hands out the services through
  /// [`ServicesExt`](crabshell_services::ServicesExt). Nothing is shown
  /// before the first [`dispatch`](Self::dispatch).
  ///
  /// # Errors
  ///
  /// If `root` panics. The panic is logged too.
  pub fn new(event_loop: EventLoop, root: impl FnOnce(&Cx)) -> Result<Shell, Error> {
    Shell::build(
      event_loop,
      serde_json::Map::new(),
      [None, None],
      None,
      false,
      None,
      root,
    )
  }

  /// [`new`](Self::new), with `cx.session_state` values starting from
  /// `saved`, `cx.saved_state` and `cx.runtime_state` values kept in
  /// `files`, `cx.ipc` handlers served at `ipc`, `beside` the old shell of a reload until the
  /// supervisor says `alone`, and an optional environment
  /// `renderer_override` from `CRABSHELL_RENDERER`.
  pub(crate) fn build(
    mut event_loop: EventLoop,
    mut saved: serde_json::Map<String, serde_json::Value>,
    files: [Option<std::path::PathBuf>; 2],
    ipc: Option<std::path::PathBuf>,
    beside: bool,
    renderer_override: Option<RenderBackend>,
    root: impl FnOnce(&Cx),
  ) -> Result<Shell, Error> {
    event_loop.platform().force_renderer(renderer_override);
    crate::clipboard::sweep_orphans();
    let runtime = Runtime::current();
    let cx = Cx::new(runtime.new_owner().named("root"));
    // Nothing starts here: each service connects when root first asks.
    crabshell_services::provide(&cx, &event_loop.handle());
    if let Some(state) = saved.remove(persist::SERVICES_KEY) {
      crabshell_services::restore_state(&cx, state);
    }
    if event_loop.platform().offers_activation() {
      let (idle, signal) = (idle_inserter(&event_loop), event_loop.signal());
      crabshell_services::provide_activation_tokens(&cx, move |app_id, done| {
        let app_id = app_id.map(str::to_owned);
        schedule(
          &idle,
          &signal,
          "an activation token's request",
          move |platform| {
            platform.request_activation_token(app_id.as_deref(), done);
          },
        );
      });
    }
    // `cx.measure_text` and `cx.add_font` use the fonts windows lay out with.
    cx.provide(event_loop.platform().text_system().clone());
    // `cx.icon_path` finds icons as windows draw them.
    cx.provide(event_loop.platform().icon_lookup());
    cx.provide(event_loop.platform().capture_capabilities());
    // Every window registers its tree, for a screen reader to read.
    cx.provide(crabshell_ui::Accessibility::default());
    let state = Rc::new(RefCell::new(PerOutput::new()));
    let outputs = cx.signal(event_loop.platform().outputs().cloned().collect::<Vec<_>>());
    let [stored_file, runtime_file] = files;
    let stored = |call, file| {
      let (idle, signal) = (idle_inserter(&event_loop), event_loop.signal());
      Stored::new(cx.owner(), call, file, move |write| {
        schedule(&idle, &signal, "a saved state's write", move |_| write());
      })
    };
    let service = cx.provide(Service {
      outputs: outputs.read_only(),
      persisted: Rc::new(Persisted::new(cx.owner(), saved)),
      stored: stored("cx.saved_state", stored_file),
      runtime: stored("cx.runtime_state", runtime_file),
      per_output: Rc::clone(&state),
      scopes: Rc::default(),
      idle: idle_inserter(&event_loop),
      handle: {
        let weak = event_loop.handle().downgrade();
        Rc::new(move || weak.upgrade())
      },
      signal: event_loop.signal(),
      ipc: Ipc::new(&event_loop.handle(), ipc),
      root: cx.owner(),
      toplevels: Cell::new(None),
      window_manager: Cell::new(None),
      window_switcher: Cell::new(None),
      clipboard: Cell::new(None),
      control: OnceCell::new(),
      locked: Cell::new(false),
      screen_locked: cx.signal(false),
      alone: Cell::new(!beside),
      until_alone: RefCell::default(),
    });
    // Weak, so the services don't keep the shell's own service alive.
    let kept = Rc::downgrade(&service);
    crabshell_services::provide_launch_counts(&cx, move || {
      let counts = kept
        .upgrade()?
        .stored
        .signal(persist::LAUNCHES_KEY, Default::default());
      counts.ok()
    });
    if beside {
      event_loop.platform().set_alone(false);
      crabshell_services::set_alone(&cx, false);
      if let Some(service) = cx.service::<Service>() {
        service.ipc.set_alone(false);
      }
    }
    event_loop.platform().on_event(move |platform, event| {
      // First, so a per_output closure finds its output listed.
      set_if_changed(outputs, &platform.outputs().cloned().collect::<Vec<_>>());
      match event {
        Event::OutputAdded(output) => {
          per_output::added(&state, &mut Shown(platform), &output.name);
        }
        Event::OutputRemoved(output) => {
          // Another output of the same name may be announced
          // already, before this one's removal arrived.
          let announced: Vec<String> = platform
            .outputs()
            .map(|output| output.name.clone())
            .collect();
          per_output::removed(&state, &mut Shown(platform), &output.name, &announced);
        }
        Event::OutputChanged(_) => {}
        Event::WindowClosed(window) => {
          per_output::closed(&state, &mut Shown(platform), *window);
        }
        _ => {}
      }
    });
    let mut shell = Shell {
      event_loop,
      started: Instant::now(),
      first_frame: false,
      switches: SwitchLog::default(),
      said_ready: false,
      session_locked: false,
      startup: Startup::Waiting,
      accessibility: false,
      cx,
    };
    if let Err(payload) = panic::catch_unwind(AssertUnwindSafe(|| root(&shell.cx))) {
      let message = panic_message(payload.as_ref());
      tracing::error!("the root closure panicked: {message}");
      // Dropping the shell frees whatever root made before it panicked.
      drop(shell);
      return Err(Error::RootPanicked(message));
    }
    shell.started = Instant::now();
    Ok(shell)
  }

  /// Runs one iteration of the event loop, waiting up to `timeout`
  /// (forever if `None`) for something to happen.
  ///
  /// # Errors
  ///
  /// If the connection to the compositor failed.
  pub fn dispatch(&mut self, timeout: Option<Duration>) -> Result<(), crabshell_wayland::Error> {
    let commits = self.event_loop.platform().stats().commits;
    self.event_loop.dispatch(timeout)?;
    if !self.first_frame && self.event_loop.platform().stats().commits > 0 {
      self.first_frame = true;
      let elapsed = self.started.elapsed();
      tracing::info!(
        ms = elapsed.as_secs_f64() * 1000.0,
        "first frame committed {:.1} ms after the shell started",
        elapsed.as_secs_f64() * 1000.0
      );
      if self.accessibility {
        crabshell_services::follow_accessibility(&self.cx);
      }
    }
    self.judge_startup();
    self.log_switch(commits);
    self.tell_ready();
    self.tell_locked();
    Ok(())
  }

  /// Moves the startup judgment on: when the first output is listed, asks
  /// for a sync, and when it is answered, judges. Popups don't count as
  /// something to show; they open from a window.
  fn judge_startup(&mut self) {
    let platform = self.event_loop.platform();
    self.startup = match self.startup {
      Startup::Waiting if platform.outputs().next().is_some() => Startup::Syncing(platform.sync()),
      Startup::Syncing(ticket) if platform.synced(ticket) => {
        let windows = platform.windows().any(|(_, window)| !window.is_popup());
        let only_panicked = self
          .cx
          .service::<Service>()
          .is_some_and(|service| service.per_output.borrow().only_panicked());
        if only_panicked && !windows {
          Startup::NothingToShow
        } else {
          Startup::Passed
        }
      }
      startup => startup,
    };
  }

  /// Follows the supervisor on `stream`: tells it when the shell is
  /// ready, and on `handoff` writes the `cx.session_state` values to
  /// `file` and runs on until told `exit`, when it exits with 0.
  pub(crate) fn follow_supervisor(&mut self, stream: UnixStream, file: Option<std::path::PathBuf>) {
    let Some(service) = self.cx.service::<Service>() else {
      return;
    };
    match stream.try_clone() {
      Ok(writer) => {
        control::send(&writer, "can-hand-off");
        let _ = service.control.set(writer);
      }
      Err(error) => tracing::warn!(%error, "can't answer the supervisor"),
    }
    let cx = self.cx.clone();
    let save = move |cx: &Cx| {
      // The new shell reads the state file as it starts.
      service.stored.finish();
      service.runtime.finish();
      let mut values = service.persisted.save();
      if let Some(state) = crabshell_services::save_state(cx) {
        values.insert(persist::SERVICES_KEY.to_owned(), state);
      }
      if let Some(file) = &file
        && let Err(error) = persist::write(file, &values)
      {
        tracing::error!(path = %file.display(), %error, "can't save the cx.session_state values");
      }
    };
    control::listen(&self.event_loop.handle(), stream, move |command| {
      match command {
        control::Command::Handoff => {
          if cx
            .service::<Service>()
            .is_some_and(|service| service.locked.get())
          {
            if let Some(service) = cx.service::<Service>()
              && let Some(writer) = service.control.get()
            {
              control::send(writer, "locked");
            }
            tracing::info!("the session is locked; deferring the reload until it unlocks");
            return;
          }
          save(&cx);
          if let Some(service) = cx.service::<Service>()
            && let Some(writer) = service.control.get()
          {
            control::send(writer, "saved");
          }
          tracing::info!("saved for a reload; running on until the new shell is ready");
          return;
        }
        control::Command::Alone => {
          if let Some(service) = cx.service::<Service>() {
            service.go_alone(&cx);
          }
          return;
        }
        control::Command::Exit => {
          if cx
            .service::<Service>()
            .is_some_and(|service| service.locked.get())
          {
            if let Some(service) = cx.service::<Service>()
              && let Some(writer) = service.control.get()
            {
              control::send(writer, "locked");
            }
            tracing::info!("the session is locked; deferring exit until it unlocks");
            return;
          }
          stop_services(&cx);
          tracing::info!("the new shell is ready; exiting");
        }
      }
      exit_process(0);
    });
  }

  /// On SIGTERM or SIGINT, stops the programs the config started and
  /// removes the IPC socket, as an exit for a reload does, then ends by
  /// that signal, as the shell did before. The handler only writes to a
  /// pipe the loop reads; no signal is blocked, since the programs the
  /// shell starts would inherit that.
  fn follow_signals(&mut self) {
    use signal_hook::consts::{SIGINT, SIGTERM};
    for signal in [SIGTERM, SIGINT] {
      let pipe = std::os::unix::net::UnixStream::pair().and_then(|(read, write)| {
        read.set_nonblocking(true)?;
        signal_hook::low_level::pipe::register(signal, write)?;
        Ok(read)
      });
      let read = match pipe {
        Ok(read) => read,
        Err(error) => {
          tracing::warn!(%error, signal, "can't follow a signal, so it ends the shell at once");
          continue;
        }
      };
      let cx = self.cx.clone();
      let source = Generic::new(read, Interest::READ, Mode::Level);
      let added = self
        .event_loop
        .handle()
        .insert_source(source, move |_, _, _| {
          tracing::info!(
            signal,
            "told to end by a signal; stopping the config's programs"
          );
          if let Some(service) = cx.service::<Service>() {
            service.ipc.remove_socket();
          }
          crabshell_services::stop_programs(&cx);
          remove_clipboard_files(&cx);
          if let Err(error) = signal_hook::low_level::emulate_default_handler(signal) {
            tracing::error!(%error, "couldn't end by the signal");
          }
          exit_process(128 + signal);
        });
      if let Err(error) = added {
        tracing::warn!(%error, signal, "can't follow a signal, so it ends the shell at once");
      }
    }
  }

  /// Says `ready` to the supervisor once every panel shown has drawn a
  /// frame, or, with none shown, once the startup judgment passed.
  fn tell_ready(&mut self) {
    if self.said_ready {
      return;
    }
    let Some(service) = self.cx.service::<Service>() else {
      return;
    };
    let Some(writer) = service.control.get() else {
      return;
    };
    let platform = self.event_loop.platform();
    let panels = platform
      .windows()
      .filter(|(_, window)| !window.is_popup())
      .filter_map(|(id, _)| platform.window_info(id))
      .map(|info| (info.shown, info.commits));
    let taking_over = crabshell_services::taking_over(&self.cx);
    if control::ready(panels, self.startup == Startup::Passed, taking_over) {
      control::send(writer, "ready");
      self.said_ready = true;
    }
  }

  /// Tells the supervisor when a session lock begins or finishes
  /// unlocking, so a reload waits rather than exiting while locked.
  fn tell_locked(&mut self) {
    let locked = self.event_loop.platform().session_locked();
    if locked == self.session_locked {
      return;
    }
    self.session_locked = locked;
    let Some(service) = self.cx.service::<Service>() else {
      return;
    };
    service.locked.set(locked);
    // Set after this dispatch's flush, so a wakeup runs its effects.
    service.screen_locked.set(locked);
    service.signal.wakeup();
    if let Some(writer) = service.control.get() {
      control::send(writer, if locked { "locked" } else { "unlocked" });
    }
  }

  /// Logs how long a workspace switch took to reach the screen, once a
  /// dispatch made the commit that shows it. `commits` is the count from
  /// before this dispatch. A config that never asked for `cx.sway()` has
  /// no switches, and this doesn't connect to Sway to look.
  fn log_switch(&mut self, commits: u64) {
    let changed_at = Sway::started(&self.cx).and_then(|sway| sway.changed_at());
    let platform = self.event_loop.platform();
    let after = platform.stats().commits;
    let drawing = || {
      platform.windows().any(|(id, window)| {
        window.has_damage() && platform.window_info(id).is_some_and(|info| info.configured)
      })
    };
    if let Some(event) = self
      .switches
      .after_dispatch(changed_at, commits, after, drawing)
    {
      let ms = event.elapsed().as_secs_f64() * 1000.0;
      tracing::info!(ms, "workspace switch on screen in {ms:.1} ms");
    }
  }

  /// Runs the event loop until the connection is lost, then logs it and
  /// exits with [`EXIT_NO_COMPOSITOR`].
  ///
  /// When the first output is listed, the shell asks the compositor for a
  /// sync, which it answers after describing every output it announced
  /// with that one. If by then every `per_output` closure panicked and no
  /// other window was made, it logs that the shell has nothing to show
  /// and exits with [`EXIT_ROOT_PANICKED`], so a supervisor can fall back
  /// to a config that works. A closure that panics for an output
  /// announced later is only logged.
  pub fn run(mut self) -> ! {
    loop {
      if let Err(error) = self.dispatch(None) {
        stop_services(&self.cx);
        tracing::error!(%error, "the shell stops");
        exit_process(EXIT_NO_COMPOSITOR);
      }
      if self.startup == Startup::NothingToShow {
        stop_services(&self.cx);
        tracing::error!(
          "every per_output closure panicked at startup, so the shell has nothing to show; exiting"
        );
        exit_process(EXIT_ROOT_PANICKED);
      }
    }
  }

  /// The platform: its outputs, windows and counters. Its
  /// [`on_event`](Platform::on_event) listener is `per_output`'s: setting
  /// another replaces it, and `per_output` stops hearing of outputs.
  pub fn platform(&mut self) -> &mut Platform {
    self.event_loop.platform()
  }

  /// The root context, the one `root` was given.
  pub fn cx(&self) -> &Cx {
    &self.cx
  }
}

impl Drop for Shell {
  fn drop(&mut self) {
    // The services map holds per_output's state, whose builders hold
    // contexts, which hold the services map: clearing the builders
    // breaks that loop. Then everything under the root context goes.
    if let Some(service) = self.cx.service::<Service>() {
      let cleared = std::mem::replace(&mut *service.per_output.borrow_mut(), PerOutput::new());
      drop(cleared);
    }
    self.cx.owner().dispose();
  }
}

/// A request that waits to run on the platform.
type PlatformCall = Box<dyn FnOnce(&mut Platform)>;

/// What the shell keeps in the root context's services, so `cx` can reach
/// the platform from anywhere.
pub(crate) struct Service {
  /// What `cx.outputs` hands out, kept as the platform's list.
  outputs: ReadSignal<Vec<OutputInfo>>,
  /// What `cx.session_state` hands out, and saves on reload.
  persisted: Rc<Persisted>,
  /// What `cx.saved_state` hands out, and keeps in the config's state file.
  stored: Rc<Stored>,
  /// What `cx.runtime_state` hands out, and keeps until a reboot.
  runtime: Rc<Stored>,
  per_output: Rc<RefCell<PerOutput<WindowId>>>,
  /// Active `cx.popover` and `cx.lazy_window` scopes, for `cx.after_hidden`.
  pub(crate) scopes: Rc<RefCell<crate::hidden::Scopes>>,
  /// Puts a request in an idle callback, which gets the platform, while
  /// the loop is there. It holds the loop weakly, so a context kept
  /// somewhere doesn't keep the loop and its connection.
  pub(crate) idle: Idle,
  /// Wakes the loop so an idle callback runs soon, even if the request
  /// came from an effect, after this iteration's sources.
  pub(crate) signal: LoopSignal,
  /// The loop's handle, for sources added from a context, held weakly as
  /// `idle` holds it.
  handle: Handle<Platform>,
  /// What `cx.ipc` registers, and the socket it is called through.
  ipc: Rc<Ipc<Platform>>,
  /// The root context's owner, which outlasts every other.
  root: Owner,
  /// `cx.toplevels()`, once a config asked.
  toplevels: Cell<Option<Toplevels>>,
  /// `cx.window_manager()`, once a config asked.
  window_manager: Cell<Option<WindowManager>>,
  /// `cx.window_switcher()`, once a config asked.
  window_switcher: Cell<Option<WindowSwitcher>>,
  /// `cx.clipboard()`, once a config asked.
  clipboard: Cell<Option<Clipboard>>,
  /// The supervisor's socket, to write to, under `crabshell run`.
  control: OnceCell<UnixStream>,
  /// Whether any session lock holds the compositor, asked to, or waits
  /// for an unlock to finish.
  locked: Cell<bool>,
  /// `locked` as a signal, for `cx.desktop_visible`.
  screen_locked: Signal<bool>,
  /// False while the shell runs beside the one a reload replaces, until
  /// the supervisor says `alone`.
  alone: Cell<bool>,
  /// What only one process can hold, waiting for that: Hyprland's global
  /// shortcuts.
  until_alone: RefCell<Vec<(&'static str, PlatformCall)>>,
}

impl Service {
  /// Runs `f` with the platform, after the loop's current sources. A
  /// panic in it is logged; it doesn't end the shell.
  fn with_platform(&self, what: &'static str, f: impl FnOnce(&mut Platform) + 'static) {
    schedule(&self.idle, &self.signal, what, f);
  }

  /// [`with_platform`](Self::with_platform), once the shell runs alone.
  fn when_alone(&self, what: &'static str, f: impl FnOnce(&mut Platform) + 'static) {
    if self.alone.get() {
      self.with_platform(what, f);
    } else {
      self.until_alone.borrow_mut().push((what, Box::new(f)));
    }
  }

  /// The supervisor says the old shell is gone: what waited starts.
  fn go_alone(&self, cx: &Cx) {
    if self.alone.replace(true) {
      return;
    }
    tracing::info!("the old shell is gone; running alone");
    self.with_platform("going alone", |platform| platform.set_alone(true));
    crabshell_services::set_alone(cx, true);
    self.ipc.set_alone(true);
    let waiting = self.until_alone.take();
    for (what, f) in waiting {
      self.with_platform(what, f);
    }
  }

  /// How a handle shared by every caller reaches the loop: under the root
  /// owner, so it goes with the shell.
  fn requests(&self) -> ReadSignal<Requests> {
    let requests = self.root.signal(Requests {
      idle: Rc::clone(&self.idle),
      signal: self.signal.clone(),
    });
    requests.read_only()
  }
}

/// Runs `f` with the platform soon, unless the handle's shell went.
pub(crate) fn request(
  requests: Option<ReadSignal<Requests>>,
  what: &'static str,
  f: impl FnOnce(&mut Platform) + 'static,
) {
  if let Some(requests) = requests {
    requests.try_with(|requests| schedule(&requests.idle, &requests.signal, what, f));
  }
}

/// Removes the IPC socket and stops the programs the config started,
/// before the shell exits.
fn stop_services(cx: &Cx) {
  if let Some(service) = cx.service::<Service>() {
    service.ipc.remove_socket();
    service.stored.finish();
    service.runtime.finish();
  }
  remove_clipboard_files(cx);
  crabshell_services::stop_programs(cx);
}

/// Removes the clipboard history's image files, as the shell exits.
fn remove_clipboard_files(cx: &Cx) {
  if let Some(clipboard) = cx
    .service::<Service>()
    .and_then(|service| service.clipboard.get())
  {
    clipboard.remove_files();
  }
}

/// Sets `list` to `now` only if it differs, so nothing that reads it
/// reruns for the same list.
fn set_if_changed<T: Clone + PartialEq + 'static>(list: Signal<Vec<T>>, now: &[T]) {
  if list.try_with(|old| old.as_slice() != now) == Some(true) {
    list.try_set(now.to_vec());
  }
}

/// How a [`Toplevels`], [`WindowManager`] or [`Clipboard`] reaches the
/// platform: the shell's loop.
pub(crate) struct Requests {
  idle: Idle,
  signal: LoopSignal,
}

/// Inserts an idle callback into the loop, if it is still there.
type Idle = Rc<dyn Fn(Box<dyn FnOnce(&mut Platform)>)>;

/// An [`Idle`] for `event_loop`'s loop, holding it weakly. (calloop
/// doesn't let the weak handle's type be named, so a closure keeps it.)
fn idle_inserter(event_loop: &EventLoop) -> Idle {
  let weak = event_loop.handle().downgrade();
  Rc::new(move |f: Box<dyn FnOnce(&mut Platform)>| {
    if let Some(handle) = weak.upgrade() {
      handle.insert_idle(f);
    }
  })
}

/// Runs `f` with the platform in an idle callback, if the loop is still
/// there, catching a panic in it.
pub(crate) fn schedule(
  idle: &Idle,
  signal: &LoopSignal,
  what: &'static str,
  f: impl FnOnce(&mut Platform) + 'static,
) {
  idle(Box::new(move |platform: &mut Platform| {
    if let Err(payload) = panic::catch_unwind(AssertUnwindSafe(|| f(platform))) {
      tracing::error!("{what} panicked: {}", panic_message(payload.as_ref()));
    }
  }));
  signal.wakeup();
}

/// The platform as `per_output` uses it.
struct Shown<'a>(&'a mut Platform);

impl Host for Shown<'_> {
  type Id = WindowId;

  fn add_window(&mut self, window: Window) -> WindowId {
    self.0.add_window(window)
  }

  fn remove_window(&mut self, id: WindowId) {
    self.0.remove_window(id);
  }
}

pub(crate) struct OnDispose(pub(crate) Option<Box<dyn FnOnce()>>);

impl Drop for OnDispose {
  fn drop(&mut self) {
    if let Some(f) = self.0.take() {
      f();
    }
  }
}

pub(crate) fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
  if let Some(message) = payload.downcast_ref::<&str>() {
    (*message).to_owned()
  } else if let Some(message) = payload.downcast_ref::<String>() {
    message.clone()
  } else {
    String::from("(panic payload is not a string)")
  }
}

/// Exits with `code` once no thread is left opening or closing a GPU
/// device: `std::process::exit` skips drops, and a thread still in the
/// driver while the process exits crashes or hangs the exit.
fn exit_process(code: i32) -> ! {
  crabshell_render::join_gpu_threads();
  std::process::exit(code)
}
