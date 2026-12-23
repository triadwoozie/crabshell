//! `crabshell run`: builds the config, starts the shell and starts it again
//! when it crashes, falling back to `last-good` when a new build keeps
//! crashing. An edit to the config, or `cx.reload()`, rebuilds it and
//! swaps the shell: the old one saves and runs on beside the new one
//! until that one is ready, so no frame goes without a bar. One thread,
//! on a calloop loop that sleeps until a shell exits or talks, a file
//! changes or a timer is due. `crabshell use` asks it over the same
//! socket how the next build went.

use std::ffi::OsString;
use std::io::{ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::fd::AsFd;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use calloop::futures::Scheduler;
use calloop::generic::Generic;
use calloop::signals::{Signal, Signals};
use calloop::timer::{TimeoutAction, Timer};
use calloop::{Dispatcher, EventLoop, Interest, LoopHandle, Mode, PostAction, RegistrationToken};
use rustix::process::{Pid, PidfdFlags};

use crate::build::{self, Built};
use crate::cache;
use crate::policy::{Binary, Exit, HEALTHY_AFTER, Next, Policy};
use crate::watch::Watcher;
use crate::{log, notify, tidy};

/// The variable that names the control socket for the shell.
const CONTROL: &str = "CRABSHELL_CONTROL";

/// The variable set to `1` on a shell started beside the old one of a
/// reload, which waits for `alone` before it takes what only one process
/// can hold.
const BESIDE: &str = "CRABSHELL_BESIDE";

/// The signals that stop `crabshell run`, and the shell with it.
const STOP_SIGNALS: [Signal; 2] = [Signal::SIGINT, Signal::SIGTERM];

/// How long the files must be quiet after an edit before a rebuild, so a
/// save that writes several files builds once.
const DEBOUNCE: Duration = Duration::from_millis(300);

/// How long the old shell gets to save, and to exit once told, before
/// it is killed.
const SAVE_LIMIT: Duration = Duration::from_secs(5);

/// The notification's title when the config doesn't build.
const DIDNT_BUILD: &str = "Your Crabshell config didn't build";

/// How long a new shell started beside the old one gets to say `ready`
/// before it is killed and the old one stays.
const READY_LIMIT: Duration = Duration::from_secs(10);

/// The notification's title when a new shell ends before it is ready.
const DIDNT_START: &str = "Your Crabshell config didn't start";

/// Why the supervisor ends a new shell that runs beside the old one.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ending {
  /// It wasn't ready within [`READY_LIMIT`].
  Late,
  /// A newer build starts in its place.
  Replaced,
  /// The old shell locked the session before this one was ready.
  Deferred,
}

/// The shell a reload replaces, running beside the new one until that
/// one is ready.
struct Old {
  child: Child,
  started: Instant,
  binary: Binary,
  control: Option<UnixStream>,
  /// When it said `saved`.
  saved: Instant,
  /// When it would have counted as healthy, had no reload come.
  healthy_due: Option<Instant>,
  /// It was told to exit, since the new shell is ready; the timer kills
  /// it if it takes too long.
  exiting: Option<Option<RegistrationToken>>,
  /// Its control connection closed after it was told to exit: its
  /// descriptors are closed, though the kernel may take tens of ms more
  /// to end the process.
  hung_up: bool,
  /// It holds a session lock: exiting now would leave the compositor locked.
  locked: bool,
  /// The new shell is already ready and waits for this one to unlock
  /// before telling it to exit.
  exit_when_unlocked: bool,
}

/// A `cargo build` running on the loop while a shell is up, so a crash, a
/// lock or a signal meanwhile is handled at once.
struct RunningBuild {
  child: Child,
  started: Instant,
  /// The shell asked for the reload, through `cx.reload()`.
  asked: bool,
  /// The binary cache's key for the files as they were when it started.
  key: Option<String>,
  stdout: Vec<u8>,
  pipe: Option<ChildStdout>,
  stdout_token: Option<RegistrationToken>,
}

/// The longest line read from the shell; a longer one is cut.
const MAX_LINE: usize = 256;

/// What the supervisor knows while it runs.
struct Supervisor {
  handle: LoopHandle<'static, Supervisor>,
  /// Runs the notifications' D-Bus calls on the loop.
  scheduler: Scheduler<()>,
  /// The stop signals, which `start` unblocks around each spawn.
  signals: Dispatcher<'static, Signals, Supervisor>,
  /// The program the config built; `None` if the first build failed and
  /// `last-good` runs instead.
  build: Option<PathBuf>,
  /// Content hash of the running build, when stored or hit in `bins/`.
  build_key: Option<String>,
  /// The key of the files cargo started from, for the newest build.
  built_from: Option<String>,
  /// Extra dep-info `.d` files for the running build (for deferred caching).
  build_deps: Vec<PathBuf>,
  /// The running build came from a live-edit Cargo build and hasn't been
  /// stored in `bins/` yet; cached if it reaches `healthy` or before `use`.
  build_uncached: bool,
  /// The previous build failed, so a subsequent matching cache hit still
  /// reloads (matching Cargo's rebuild after fixing a broken edit).
  last_build_failed: bool,
  config: PathBuf,
  target: PathBuf,
  last_good: PathBuf,
  socket: PathBuf,
  policy: Policy,
  /// The config's file watches; `None` if inotify failed.
  watcher: Option<Watcher>,
  /// The running shell and when it started.
  shell: Option<(Child, Instant)>,
  /// Which binary `shell` is running.
  shell_binary: Binary,
  /// The build that runs now, if one does.
  building: Option<RunningBuild>,
  /// An edit or `cx.reload()` arrived while `building` ran; `true` if the
  /// shell asked for a reload.
  pending_rebuild: Option<bool>,
  /// `crabshell use` clients that asked `report-build` while a build ran or
  /// was due, held until none is left.
  waiting_to_report: Vec<UnixStream>,
  /// The running shell's end of the control socket, once it connects.
  control: Option<UnixStream>,
  /// The running shell said `can-hand-off`, so a reload asks it to save
  /// and run on; one that didn't is ended without saving.
  can_hand_off: bool,
  /// The running shell was told `alone`.
  told_alone: bool,
  /// The running shell holds a session lock: reloads wait until it unlocks.
  locked: bool,
  /// The shell being replaced, while the new one starts.
  old: Option<Old>,
  /// An edit or `cx.reload()` came while a new shell started beside the
  /// old one: another reload follows.
  reload_again: bool,
  /// The timer that marks the running shell healthy, and when.
  healthy_timer: Option<RegistrationToken>,
  healthy_due: Option<Instant>,
  /// The timer that ends a new shell beside the old one that isn't ready
  /// within [`READY_LIMIT`].
  ready_deadline: Option<RegistrationToken>,
  /// Why the new shell beside the old one is being ended: it was late,
  /// or a newer build replaces it.
  ending: Option<Ending>,
  /// The timer that starts the shell again after a crash.
  restart_timer: Option<RegistrationToken>,
  /// The timer that rebuilds once the files are quiet.
  debounce_timer: Option<RegistrationToken>,
  /// A new build waits for the old shell to save, or to end when it
  /// can't hand off; the timer kills it if it takes too long.
  reloading: Option<RegistrationToken>,
  /// When the old shell ended in a reload, until the new one is ready.
  reload_gap: Option<Instant>,
  /// Connections from `crabshell use` waiting for the next build's
  /// outcome.
  asking: Vec<UnixStream>,
  /// Those whose build is starting: they hear whether its shell was ready.
  starting_for: Vec<UnixStream>,
  /// SIGINT or SIGTERM came: the shell's exit ends `run`.
  stopping: bool,
  /// Set when `run` is done.
  result: Option<Result<(), String>>,
}

impl Drop for Supervisor {
  /// `run` is ending with the shell still up, as after a loop error: the
  /// shell goes too, rather than run on unsupervised.
  fn drop(&mut self) {
    if let Some(mut build) = self.building.take() {
      let _ = build.child.kill();
      let _ = build.child.wait();
    }
    let old = self.old.take().map(|old| old.child);
    for mut child in self
      .shell
      .take()
      .map(|(child, _)| child)
      .into_iter()
      .chain(old)
    {
      let _ = child.kill();
      let _ = child.wait();
    }
  }
}

/// Removes the control socket when `run` ends, however it ends.
struct SocketFile(PathBuf);

impl Drop for SocketFile {
  fn drop(&mut self) {
    let _ = std::fs::remove_file(&self.0);
  }
}

/// Runs the config in `config`, built into `target`, until the shell exits
/// on purpose, loses its compositor, or the supervisor is told to stop.
pub(crate) fn run(config: &Path, target: &Path) -> Result<(), String> {
  let runtime = std::env::var_os("XDG_RUNTIME_DIR")
    .map(PathBuf::from)
    .filter(|dir| dir.is_absolute())
    .ok_or("XDG_RUNTIME_DIR isn't set, so there is no session to run a shell in")?
    .join("crabshell");
  private_dir(&runtime)?;
  let socket = runtime.join(format!("control-{}.sock", std::process::id()));
  // One left by an earlier supervisor with this process id.
  let _ = std::fs::remove_file(&socket);
  let listener = UnixListener::bind(&socket)
    .map_err(|error| format!("can't listen on {}: {error}", socket.display()))?;
  let _socket_file = SocketFile(socket.clone());
  listener
    .set_nonblocking(true)
    .map_err(|error| format!("can't listen on {}: {error}", socket.display()))?;

  // Before the first build, so an edit saved while it runs is seen.
  let mut watcher = Watcher::new(config);

  // After the socket, so a session problem shows before a long build.
  let last_good = target.with_file_name("last-good");
  let has_last_good = last_good.is_file();
  let (build, build_key, built_from, build_deps, binary) = if has_last_good {
    log("last-good exists; starting it while the config builds");
    (None, None, None, Vec::new(), Binary::LastGood)
  } else {
    let started = Instant::now();
    let built = build::build(config, target, true, || {
      if let Ok(watcher) = &mut watcher {
        watcher.lock_settled();
      }
    });
    log_build(started, built.as_ref().is_ok_and(|built| built.cached));
    match built {
      Ok(built) => (
        Some(built.program),
        built.key,
        built.built_from,
        built.dep_files,
        Binary::Build,
      ),
      Err(problem) => return Err(format!("the config didn't build: {problem}")),
    }
  };
  if let Ok(watcher) = &mut watcher {
    watcher.watch_inputs();
  }

  let mut event_loop: EventLoop<'static, Supervisor> =
    EventLoop::try_new().map_err(|error| format!("can't make the event loop: {error}"))?;
  let handle = event_loop.handle();
  let accepting = handle.clone();
  handle
    .insert_source(
      Generic::new(listener, Interest::READ, Mode::Level),
      move |_, listener, supervisor| {
        loop {
          match listener.accept() {
            Ok((stream, _)) => listen(&accepting, supervisor, stream),
            Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok(PostAction::Continue),
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => {
              log(&format!("can't accept the shell's connection: {error}"));
              return Ok(PostAction::Continue);
            }
          }
        }
      },
    )
    .map_err(|error| format!("can't listen for the shell: {}", error.error))?;
  let signals =
    Signals::new(&STOP_SIGNALS).map_err(|error| format!("can't watch for signals: {error}"))?;
  let signals = Dispatcher::new(signals, |_, _, supervisor: &mut Supervisor| {
    supervisor.stop()
  });
  handle
    .register_dispatcher(signals.clone())
    .map_err(|error| format!("can't watch for signals: {error}"))?;

  let (executor, scheduler) =
    calloop::futures::executor().map_err(|error| format!("can't make the executor: {error}"))?;
  handle
    .insert_source(executor, |(), _, _| {})
    .map_err(|error| format!("can't make the executor: {}", error.error))?;
  let watcher = match watcher {
    Ok(watcher) => watcher
      .fd()
      .map_err(|error| error.to_string())
      .and_then(|fd| {
        // A copy of the descriptor wakes the loop; the watcher itself
        // stays in the state, where reading it needs `&mut`.
        handle
          .insert_source(
            Generic::new(fd, Interest::READ, Mode::Level),
            |_, _, supervisor| {
              supervisor.files_changed();
              Ok(PostAction::Continue)
            },
          )
          .map_err(|error| error.error.to_string())
      })
      .map(|_| watcher),
    Err(error) => Err(error.to_string()),
  };
  let watcher = watcher
    .map_err(|error| {
      log(&format!(
        "can't watch the config ({error}); edits won't reload it"
      ))
    })
    .ok();

  let build_uncached = build.is_some() && build_key.is_none();
  let mut supervisor = Supervisor {
    handle,
    scheduler,
    signals,
    build,
    build_key,
    built_from,
    build_deps,
    build_uncached,
    last_build_failed: false,
    config: config.to_owned(),
    target: target.to_owned(),
    last_good,
    socket,
    policy: Policy::new(binary),
    watcher,
    shell: None,
    shell_binary: binary,
    building: None,
    pending_rebuild: None,
    waiting_to_report: Vec::new(),
    control: None,
    can_hand_off: false,
    told_alone: false,
    locked: false,
    old: None,
    reload_again: false,
    healthy_timer: None,
    healthy_due: None,
    ready_deadline: None,
    ending: None,
    restart_timer: None,
    debounce_timer: None,
    reloading: None,
    reload_gap: None,
    asking: Vec::new(),
    starting_for: Vec::new(),
    stopping: false,
    result: None,
  };
  supervisor.start();
  if has_last_good {
    supervisor.build_now(false);
  } else {
    // A first build that wrote `Cargo.lock` had no key to store it under.
    // An edit made meanwhile is seen first, and keeps it out.
    supervisor.files_changed();
    supervisor.cache_running_build(true);
  }
  loop {
    if let Some(result) = supervisor.result.take() {
      return result;
    }
    event_loop
      .dispatch(None, &mut supervisor)
      .map_err(|error| format!("the event loop failed: {error}"))?;
  }
}

impl Supervisor {
  /// Starts the binary the policy picks, and watches for its exit.
  fn start(&mut self) {
    let program = match self.policy.binary {
      Binary::Build => self
        .build
        .clone()
        .expect("the policy picks the build only when there is one"),
      Binary::LastGood => self.last_good.clone(),
    };
    let now = Instant::now();
    self.policy.started();
    self.told_alone = false;
    self.ending = None;
    let mut command = Command::new(&program);
    // The shell names its state directory after argv[0], so last-good
    // runs under the build's name.
    if self.policy.binary == Binary::LastGood
      && let Some(name) = self.build_name()
    {
      command.arg0(name);
    }
    if self.old.is_some() {
      command.env(BESIDE, "1");
    }
    for (name, value) in gpu_env() {
      command.env(name, value);
    }
    command
      .env(CONTROL, &self.socket)
      .env(
        "GLIBC_TUNABLES",
        tunables(std::env::var_os("GLIBC_TUNABLES")),
      )
      .stdin(Stdio::null());
    // A child inherits the blocked signals signalfd needs, so they are
    // unblocked while it starts; one arriving just then ends the
    // supervisor as if it had no handler, so nothing else belongs in between.
    if let Err(error) = self.signals.as_source_mut().remove_signals(&STOP_SIGNALS) {
      log(&format!("can't unblock signals for the shell: {error}"));
    }
    let spawned = command.spawn();
    if let Err(error) = self.signals.as_source_mut().add_signals(&STOP_SIGNALS) {
      log(&format!("can't watch for signals again: {error}"));
    }
    let mut child = match spawned {
      Ok(child) => child,
      Err(error) => {
        let how = format!("{} didn't start: {error}", program.display());
        // An old shell told to exit can't take over again.
        if self.old.as_ref().is_some_and(|old| old.exiting.is_none()) {
          return self.failed_reload(&how);
        }
        return self.ended(Exit::Crashed, &how);
      }
    };
    let pid = child.id();
    // A pidfd turns readable when the process exits, so the loop sleeps
    // until then. It can't name another process: the child isn't reaped
    // until `exited`.
    let watched = rustix::process::pidfd_open(Pid::from_child(&child), PidfdFlags::empty())
      .map_err(|error| error.to_string())
      .and_then(|pidfd| {
        self
          .handle
          .insert_source(
            Generic::new(pidfd, Interest::READ, Mode::Level),
            move |_, _, supervisor| {
              supervisor.exited(pid);
              Ok(PostAction::Remove)
            },
          )
          .map_err(|error| error.error.to_string())
      });
    if let Err(error) = watched {
      let _ = child.kill();
      let _ = child.wait();
      self.result = Some(Err(format!(
        "can't watch the shell ({error}); crabshell run needs Linux 5.3 or later"
      )));
      return;
    }
    self.shell = Some((child, now));
    self.shell_binary = self.policy.binary;
  }

  /// Builds the config, for a shell that asked for the reload with
  /// `asked`: from the binary cache at once when it matches, or with cargo
  /// on the loop, which goes on in [`build_exited`](Self::build_exited).
  fn build_now(&mut self, asked: bool) {
    let started = Instant::now();
    let key = match cache::lookup(&self.config, &self.target) {
      Ok(hit) => {
        log_build(started, true);
        return self.built(Ok(hit.into()), asked);
      }
      Err(key) => key,
    };
    match self.spawn_build(started, asked, key) {
      Ok(running) => self.building = Some(running),
      Err(problem) => self.built(Err(problem), asked),
    }
  }

  /// Starts `cargo build` and watches its output and its exit.
  fn spawn_build(
    &mut self,
    started: Instant,
    asked: bool,
    key: Option<String>,
  ) -> Result<RunningBuild, String> {
    if let Err(error) = self.signals.as_source_mut().remove_signals(&STOP_SIGNALS) {
      log(&format!("can't unblock signals for cargo: {error}"));
    }
    let spawned = build::spawn(&self.config, &self.target);
    if let Err(error) = self.signals.as_source_mut().add_signals(&STOP_SIGNALS) {
      log(&format!("can't watch for signals again: {error}"));
    }
    let mut child = spawned?;
    let pipe = child.stdout.take().expect("spawn piped cargo stdout");
    let watched = rustix::io::ioctl_fionbio(&pipe, true)
      .map_err(|error| error.to_string())
      .and_then(|()| {
        pipe
          .as_fd()
          .try_clone_to_owned()
          .map_err(|error| error.to_string())
      })
      .and_then(|stdout_fd| {
        let stdout_token = self
          .handle
          .insert_source(
            Generic::new(stdout_fd, Interest::READ, Mode::Level),
            |_, _, supervisor| Ok(supervisor.read_build_stdout()),
          )
          .map_err(|error| error.error.to_string())?;
        let pidfd = rustix::process::pidfd_open(Pid::from_child(&child), PidfdFlags::empty())
          .map_err(|error| error.to_string())
          .and_then(|pidfd| {
            self
              .handle
              .insert_source(
                Generic::new(pidfd, Interest::READ, Mode::Level),
                |_, _, supervisor| {
                  supervisor.build_exited();
                  Ok(PostAction::Remove)
                },
              )
              .map_err(|error| error.error.to_string())
          });
        match pidfd {
          Ok(_) => Ok(stdout_token),
          Err(error) => {
            self.handle.remove(stdout_token);
            Err(error)
          }
        }
      });
    match watched {
      Ok(stdout_token) => Ok(RunningBuild {
        child,
        started,
        asked,
        key,
        stdout: Vec::new(),
        pipe: Some(pipe),
        stdout_token: Some(stdout_token),
      }),
      Err(error) => {
        let _ = child.kill();
        let _ = child.wait();
        Err(format!("can't watch cargo: {error}"))
      }
    }
  }

  /// Drains cargo's JSON messages as they arrive from the running
  /// build.
  fn read_build_stdout(&mut self) -> PostAction {
    let Some(running) = self.building.as_mut() else {
      return PostAction::Remove;
    };
    let Some(pipe) = running.pipe.as_mut() else {
      running.stdout_token = None;
      return PostAction::Remove;
    };
    let resolving = running.stdout.is_empty();
    let ended = drain_pipe(pipe, &mut running.stdout);
    if ended {
      running.pipe = None;
      running.stdout_token = None;
    }
    if resolving
      && !running.stdout.is_empty()
      && let Some(watcher) = &mut self.watcher
    {
      watcher.lock_settled();
    }
    if ended {
      PostAction::Remove
    } else {
      PostAction::Continue
    }
  }

  /// The running build ended: what it made is used, then whatever was
  /// edited meanwhile is built.
  fn build_exited(&mut self) {
    let Some(mut running) = self.building.take() else {
      return;
    };
    if let Some(token) = running.stdout_token.take() {
      self.handle.remove(token);
    }
    let resolving = running.stdout.is_empty();
    if let Some(mut pipe) = running.pipe.take() {
      drain_pipe(&mut pipe, &mut running.stdout);
    }
    let status = running.child.wait();
    if let Some(watcher) = &mut self.watcher {
      watcher.watch_inputs();
      if resolving {
        watcher.lock_settled();
      }
    }
    if self.stopping {
      return;
    }
    log_build(running.started, false);
    // Only the first build and one for `crabshell use` go into `bins/` at
    // once; a live edit's stays out until `healthy` or the next `use`, so
    // editing one theme never evicts other switched themes.
    let store = !self.asking.is_empty() || self.build.is_none();
    let (result, used) = match status {
      Ok(status) => build::finish(
        &self.config,
        &self.target,
        status,
        &running.stdout,
        running.key,
        store,
      ),
      Err(error) => (
        Err(format!("can't read how cargo ended: {error}")),
        Vec::new(),
      ),
    };
    tidy::tidy_behind(&self.target, used);
    self.built(result, running.asked);
    if let Some(asked) = self.pending_rebuild.take() {
      self.rebuild(asked);
    }
    self.answer_waiting();
  }

  /// Whether a build runs, or an edit waits to be built.
  fn busy(&mut self) -> bool {
    // Reads an edit saved a moment ago, which the loop hasn't seen.
    self.files_changed();
    self.building.is_some() || self.debounce_timer.is_some()
  }

  /// Answers the `crabshell use` clients that waited, once no build is left.
  fn answer_waiting(&mut self) {
    if self.waiting_to_report.is_empty() || self.busy() {
      return;
    }
    for stream in std::mem::take(&mut self.waiting_to_report) {
      self.agree_to_report(stream);
    }
  }

  /// Tells `stream`, a `crabshell use`, that it will hear the next build's
  /// outcome. It switches the files then, so an uncached running build is
  /// saved into `bins/` first, and switching back later hits the cache.
  fn agree_to_report(&mut self, mut stream: UnixStream) {
    self.cache_running_build(false);
    if stream.write_all(b"waiting\n").is_ok() {
      self.asking.push(stream);
    }
  }

  /// Stores the currently running live-edit build into `bins/` when its
  /// source files haven't changed since compilation (called before a
  /// `crabshell use` switch and when a build reaches `healthy`).
  fn cache_running_build(&mut self, prune_now: bool) {
    if !self.build_uncached
      || self.last_build_failed
      // Cargo may be writing the program right now.
      || self.building.is_some()
      || self.debounce_timer.is_some()
      || self.shell_binary != Binary::Build
    {
      return;
    }
    let Some(program) = self.build.as_deref() else {
      return;
    };
    self.build_uncached = false;
    if let Some(key) = cache::store(
      &self.config,
      &self.target,
      program,
      &self.build_deps,
      self.built_from.as_deref(),
      true,
    ) {
      self.build_key = Some(key);
      if prune_now {
        cache::prune(&cache::bins_dir(&self.target), cache::max_entries());
      }
    }
  }

  /// The shell has run for [`HEALTHY_AFTER`] since it said `ready`: a
  /// build is kept as `last-good` (and cached in `bins/` if not already).
  fn healthy(&mut self) {
    self.healthy_timer = None;
    self.healthy_due = None;
    self.policy.healthy();
    if self.shell_binary != Binary::Build {
      return;
    }
    let Some((child, _)) = &self.shell else {
      return;
    };
    // The program that ran, which a newer build at the same path may
    // have replaced on disk.
    let ran = PathBuf::from(format!("/proc/{}/exe", child.id()));
    // After a reload that failed, the newest build isn't the one that ran,
    // so its key would name the wrong program.
    let newest = self.build.as_deref().and_then(file_stamp) == file_stamp(&ran);
    if newest {
      self.cache_running_build(true);
    }
    match keep(
      &ran,
      &self.last_good,
      self.build_name(),
      self.build_key.as_deref().filter(|_| newest),
    ) {
      Ok(()) => log(&format!(
        "the shell ran {} s after it said ready, so its build is kept as {}",
        HEALTHY_AFTER.as_secs(),
        self.last_good.display()
      )),
      Err(error) => log(&format!(
        "can't keep the build as {}: {error}",
        self.last_good.display()
      )),
    }
  }

  /// The build's file name, or the one kept beside `last-good` when the
  /// first build failed.
  fn build_name(&self) -> Option<OsString> {
    match &self.build {
      Some(build) => build.file_name().map(OsString::from),
      None => std::fs::read(name_file(&self.last_good))
        .ok()
        .map(OsString::from_vec),
    }
  }

  /// Whether `pid`, a connection's shell, is the running shell.
  fn is_current(&self, pid: Option<u32>) -> bool {
    let running = self.shell.as_ref().map(|(child, _)| child.id());
    pid.is_some() && running == pid
  }

  /// Shell `pid`'s pidfd turned readable: it exited.
  fn exited(&mut self, pid: u32) {
    if self.old.as_ref().is_some_and(|old| old.child.id() == pid) {
      return self.old_exited();
    }
    let Some((mut child, _)) = self.shell.take_if(|(child, _)| child.id() == pid) else {
      return;
    };
    // Meant for this shell, the new one beside the old.
    let ending = self.ending.take();
    if let Some(timer) = self.healthy_timer.take() {
      self.handle.remove(timer);
    }
    self.healthy_due = None;
    self.control = None;
    self.can_hand_off = false;
    self.locked = false;
    let waited = child.wait();
    let status = waited
      .as_ref()
      .map_or_else(|error| error.to_string(), |status| status.to_string());
    if let Some(timer) = self.reloading.take() {
      self.handle.remove(timer);
      log(&format!(
        "the old shell ended ({status}); starting the new build"
      ));
      if self.stopping {
        self.result = Some(Ok(()));
      } else {
        self.reload_gap = Some(Instant::now());
        self.start();
      }
      return;
    }
    if self.stopping {
      if self.old.is_none() {
        self.result = Some(Ok(()));
      }
      return;
    }
    if self.old.as_ref().is_some_and(|old| old.exiting.is_none()) {
      return match ending {
        Some(Ending::Replaced) => {
          // It read the saved state, so the old shell saves again.
          log("the new shell ended for a newer build; the old one saves again");
          self.restore_old();
          self.reload();
        }
        Some(Ending::Deferred) => {
          self.restore_old();
          if std::mem::take(&mut self.reload_again) {
            self.reload();
          }
        }
        Some(Ending::Late) => self.failed_reload(&format!(
          "the new shell wasn't ready within {} s",
          READY_LIMIT.as_secs()
        )),
        None => self.failed_reload(&format!("the new shell ended ({status})")),
      };
    }
    if matches!(ending, Some(Ending::Replaced | Ending::Deferred)) {
      // The old shell went first: nothing is left to save, so the newest
      // build simply starts. Not a crash.
      if let Some(timer) = self.ready_deadline.take() {
        self.handle.remove(timer);
      }
      log("the new shell ended for a newer build, which starts now");
      return self.start();
    }
    // A new build that ended before `ready` didn't reload.
    self.reload_gap = None;
    if self.old.is_none() {
      self.reload_again = false;
    }
    match waited {
      Ok(status) => self.ended(
        Exit::from_code(status.code()),
        &format!("the shell ended ({status})"),
      ),
      Err(error) => self.ended(
        Exit::Crashed,
        &format!("can't read how the shell ended: {error}"),
      ),
    }
  }

  /// The shell a reload replaced exited.
  fn old_exited(&mut self) {
    let Some(mut old) = self.old.take() else {
      return;
    };
    // The new shell is the only one now, however long it takes, unless
    // it is being replaced or deferred: then its kill stays due.
    if !matches!(self.ending, Some(Ending::Replaced | Ending::Deferred))
      && let Some(timer) = self.ready_deadline.take()
    {
      self.handle.remove(timer);
    }
    if let Some(Some(timer)) = old.exiting {
      self.handle.remove(timer);
    }
    let status = old
      .child
      .wait()
      .map_or_else(|error| error.to_string(), |status| status.to_string());
    log(&format!("the old shell ended ({status})"));
    // Told to exit since the new shell was ready.
    if old.exiting.is_some() {
      report(&mut self.starting_for, "reloaded\n");
    }
    self.tell_alone();
    if self.stopping {
      if self.shell.is_none() {
        self.result = Some(Ok(()));
      }
    } else if std::mem::take(&mut self.reload_again) {
      self.reload();
    }
  }

  /// The new shell ended, or didn't start, before it was ready, as `how`
  /// says: the old one runs on, as after a build that failed.
  fn failed_reload(&mut self, how: &str) {
    if !self.restore_old() {
      return;
    }
    log(&format!(
      "{how} before it was ready, so the old shell stays"
    ));
    report(
      &mut self.starting_for,
      &format!("didnt-start\n{how} before it was ready\n"),
    );
    notify::send(
      &self.handle,
      &self.scheduler,
      DIDNT_START,
      &format!("{how} before it was ready; the shell before it runs on"),
    );
    if std::mem::take(&mut self.reload_again) {
      self.reload();
    }
  }

  /// Makes the old shell of a reload the running one again, as it was
  /// before it saved. Returns whether there was one.
  fn restore_old(&mut self) -> bool {
    let Some(old) = self.old.take() else {
      return false;
    };
    if let Some(timer) = self.ready_deadline.take() {
      self.handle.remove(timer);
    }
    self.shell = Some((old.child, old.started));
    self.shell_binary = old.binary;
    self.control = old.control;
    self.can_hand_off = true;
    // It held everything all along.
    self.told_alone = true;
    self.locked = old.locked;
    if let Some(due) = old.healthy_due {
      self.time_healthy(due);
    }
    // Its next crash starts the newest build afresh, whose crashes then
    // count toward last-good.
    self.policy.new_build();
    true
  }

  /// The shell ended as `exit`, described by `how`: stop, or start it
  /// again when the policy says.
  fn ended(&mut self, exit: Exit, how: &str) {
    if self.stopping {
      self.result = Some(Ok(()));
      return;
    }
    let was = self.policy.binary;
    // A build kept as last-good has nothing to fall back to but itself.
    let has_last_good = self.last_good.is_file()
      && !self
        .build
        .as_deref()
        .is_some_and(|build| matches_last_good(build, self.build_key.as_deref(), &self.last_good));
    match self.policy.exited(exit, has_last_good) {
      Next::Stop => {
        log(&format!("{how}; stopping"));
        self.result = Some(Ok(()));
      }
      Next::Restart { after, binary } => {
        if binary != was {
          log(&format!(
            "{how}; the new build keeps crashing, so last-good starts in {} s",
            after.as_secs()
          ));
          report(&mut self.starting_for, &format!("fell-back\n{how}\n"));
          notify::send(
            &self.handle,
            &self.scheduler,
            "Your Crabshell config keeps crashing",
            "It crashed three times without running for a minute, so the last config that worked runs instead.",
          );
        } else {
          log(&format!(
            "{how}; starting it again in {} s",
            after.as_secs()
          ));
        }
        let inserted =
          self
            .handle
            .insert_source(Timer::from_duration(after), |_, _, supervisor| {
              supervisor.restart_timer = None;
              if !supervisor.stopping {
                supervisor.start();
              }
              TimeoutAction::Drop
            });
        match inserted {
          Ok(timer) => self.restart_timer = Some(timer),
          Err(error) => self.result = Some(Err(format!("can't wait to restart: {}", error.error))),
        }
      }
    }
  }

  /// Shell `pid` said `ready`: it counts as healthy [`HEALTHY_AFTER`]
  /// from now, and the shell it replaces is told to exit.
  fn ready(&mut self, pid: Option<u32>) {
    // One being ended doesn't replace the old shell.
    if !self.is_current(pid) || self.ending.is_some() {
      return;
    }
    if let Some(timer) = self.ready_deadline.take() {
      self.handle.remove(timer);
    }
    let Some((_, started)) = &self.shell else {
      return;
    };
    log(&format!(
      "the shell is ready, {} ms after it started",
      started.elapsed().as_millis()
    ));
    // With an old shell, the reload is done once that one has gone.
    if self.old.is_none() {
      report(&mut self.starting_for, "reloaded\n");
    }
    if let Some(ended) = self.reload_gap.take() {
      log(&format!(
        "reloaded with {} ms between the old shell's exit and the new one's ready",
        ended.elapsed().as_millis()
      ));
    }
    if let Some(old) = self
      .old
      .as_mut()
      .filter(|old| old.exiting.is_none() && !old.exit_when_unlocked)
    {
      if old.locked {
        log(&format!(
          "the new shell was ready {} ms after the old one saved, \
           but the session is locked; waiting for it to unlock",
          old.saved.elapsed().as_millis()
        ));
        old.exit_when_unlocked = true;
      } else {
        log(&format!(
          "reloaded with no gap: the new shell was ready {} ms after the old one saved; \
           telling the old one to exit",
          old.saved.elapsed().as_millis()
        ));
        self.tell_old_to_exit();
      }
    }
    let Some(due) = self.policy.ready(Instant::now()) else {
      return;
    };
    self.time_healthy(due);
  }

  /// Tells the old shell of a reload to exit, killing it if it takes
  /// longer than [`SAVE_LIMIT`].
  fn tell_old_to_exit(&mut self) {
    let Some(old) = self.old.as_mut().filter(|old| old.exiting.is_none()) else {
      return;
    };
    let told = old
      .control
      .as_mut()
      .is_some_and(|stream| stream.write_all(b"exit\n").is_ok());
    if !told {
      let pid = Pid::from_child(&old.child);
      let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
    }
    let timer = Timer::from_duration(SAVE_LIMIT);
    let timer = self.handle.insert_source(timer, |_, _, supervisor| {
      if let Some(old) = supervisor.old.as_mut() {
        log(&format!(
          "the old shell didn't exit within {} s; killing it",
          SAVE_LIMIT.as_secs()
        ));
        old.exiting = Some(None);
        let _ = old.child.kill();
      }
      TimeoutAction::Drop
    });
    old.exiting = Some(timer.ok());
  }

  /// Ends a new shell that started beside the old one before it was
  /// ready, sending SIGTERM and killing it after [`SAVE_LIMIT`].
  fn end_new_shell(&mut self, reason: Ending) {
    let Some((child, _)) = &self.shell else {
      return;
    };
    self.ending = Some(reason);
    let _ = rustix::process::kill_process(Pid::from_child(child), rustix::process::Signal::TERM);
    // In place of the ready deadline, which would call it late.
    if let Some(timer) = self.ready_deadline.take() {
      self.handle.remove(timer);
    }
    let timer = Timer::from_duration(SAVE_LIMIT);
    self.ready_deadline = self
      .handle
      .insert_source(timer, |_, _, supervisor| {
        supervisor.ready_deadline = None;
        if matches!(supervisor.ending, Some(Ending::Replaced | Ending::Deferred))
          && let Some((child, _)) = supervisor.shell.as_mut()
        {
          let _ = child.kill();
        }
        TimeoutAction::Drop
      })
      .ok();
  }

  /// Counts the running shell healthy at `due`.
  fn time_healthy(&mut self, due: Instant) {
    self.healthy_due = Some(due);
    self.healthy_timer = self
      .handle
      .insert_source(Timer::from_deadline(due), |_, _, supervisor| {
        supervisor.healthy();
        TimeoutAction::Drop
      })
      .map_err(|error| log(&format!("can't time the shell: {}", error.error)))
      .ok();
  }

  /// Tells the running shell it is alone, so it takes what only one
  /// process can hold: once the old shell of a reload is gone, or at once
  /// when there is none.
  fn tell_alone(&mut self) {
    let old_gone = self.old.as_ref().is_none_or(|old| old.hung_up);
    if self.told_alone || !self.can_hand_off || !old_gone {
      return;
    }
    let Some(stream) = self.control.as_mut() else {
      return;
    };
    self.told_alone = true;
    if let Err(error) = stream.write_all(b"alone\n") {
      log(&format!("can't tell the shell it runs alone: {error}"));
    }
  }

  /// Shell `pid` closed its control connection. The old shell of a
  /// reload, told to exit, has closed what it held, so the new one can
  /// take it: its bar's zone at once, without waiting for the kernel to
  /// end the process.
  fn hung_up(&mut self, pid: Option<u32>) {
    let old = self.old.as_mut().filter(|old| Some(old.child.id()) == pid);
    if let Some(old) = old.filter(|old| old.exiting.is_some()) {
      old.hung_up = true;
      self.tell_alone();
    }
  }

  /// Starts the newest build beside the old shell, and ends it if it
  /// isn't ready within [`READY_LIMIT`].
  fn start_beside(&mut self) {
    self.start();
    // A program that didn't start restored the old shell.
    if self.old.is_none() {
      return;
    }
    let timer = Timer::from_duration(READY_LIMIT);
    self.ready_deadline = self
      .handle
      .insert_source(timer, |_, _, supervisor| {
        supervisor.ready_deadline = None;
        if let Some((child, _)) = supervisor.shell.as_mut() {
          log(&format!(
            "the new shell wasn't ready within {} s; killing it",
            READY_LIMIT.as_secs()
          ));
          supervisor.ending = Some(Ending::Late);
          let _ = child.kill();
        }
        TimeoutAction::Drop
      })
      .map_err(|error| log(&format!("can't time the new shell: {}", error.error)))
      .ok();
  }

  /// The watcher woke the loop: rebuild once the files are quiet for
  /// [`DEBOUNCE`].
  fn files_changed(&mut self) {
    let Some(watcher) = self.watcher.as_mut() else {
      return;
    };
    let resolving = (self.building.as_ref()).is_some_and(|build| build.stdout.is_empty());
    if !watcher.changed(resolving) {
      return;
    }
    if let Some(timer) = self.debounce_timer.take() {
      self.handle.remove(timer);
    }
    self.debounce_timer = self
      .handle
      .insert_source(Timer::from_duration(DEBOUNCE), |_, _, supervisor| {
        supervisor.debounce_timer = None;
        supervisor.rebuild(false);
        supervisor.answer_waiting();
        TimeoutAction::Drop
      })
      .map_err(|error| {
        log(&format!(
          "can't wait for the edits to settle: {}",
          error.error
        ))
      })
      .ok();
  }

  /// Shell `pid` asked for a reload, through `cx.reload()`.
  fn asked_reload(&mut self, pid: Option<u32>) {
    if self.is_current(pid) {
      self.rebuild(true);
    }
  }

  /// Builds the edited config, or with `asked`, the config the shell asked
  /// to reload, once the build that runs now has ended.
  fn rebuild(&mut self, asked: bool) {
    if self.stopping {
      return;
    }
    if self.building.is_some() {
      self.pending_rebuild = Some(self.pending_rebuild.unwrap_or(false) || asked);
      return;
    }
    log(if asked {
      "the shell asked for a reload; building the config"
    } else {
      "the config changed; building it"
    });
    self.build_now(asked);
  }

  /// A build ended as `result`. A failed one leaves the shell running and
  /// says why in a notification; a new program replaces the shell, and so
  /// does the same one when `asked`.
  fn built(&mut self, result: Result<Built, String>, asked: bool) {
    let last_failed = std::mem::replace(&mut self.last_build_failed, false);
    match result {
      Err(problem) => {
        self.last_build_failed = true;
        report(&mut self.asking, &format!("failed\n{problem}\n"));
        let (stays, body) = if self.build.is_some() {
          ("the running shell", problem.clone())
        } else {
          (
            "last-good",
            format!("{problem}; the last config that worked runs instead"),
          )
        };
        log(&format!(
          "the config didn't build: {problem}; {stays} stays"
        ));
        notify::send(&self.handle, &self.scheduler, DIDNT_BUILD, &body);
      }
      Ok(built)
        if (!last_failed
          && built.fresh
          && (self.build.as_ref() == Some(&built.program)
            || (built.key.is_some() && self.build_key == built.key)))
          || (self.build.is_none()
            && self.shell_binary == Binary::LastGood
            && matches_last_good(&built.program, built.key.as_deref(), &self.last_good)) =>
      {
        let from_last_good = self.build.is_none();
        self.built_from = built.built_from;
        if from_last_good {
          self.build = Some(built.program);
          self.build_deps = built.dep_files;
          self.build_uncached = !built.cached && built.key.is_none();
        }
        if built.key.is_some() {
          self.build_key = built.key;
        }
        if asked {
          log("nothing in the build changed; starting it again");
          self.starting_for.append(&mut self.asking);
          if from_last_good {
            self.policy.new_build();
          }
          self.reload();
        } else {
          log(if from_last_good {
            "the build matches last-good; the running shell stays"
          } else {
            "nothing in the build changed; the shell keeps running"
          });
          report(&mut self.asking, "unchanged\n");
        }
      }
      Ok(built) => {
        self.starting_for.append(&mut self.asking);
        self.build_uncached = !built.cached && built.key.is_none();
        self.build = Some(built.program);
        self.build_key = built.key;
        self.built_from = built.built_from;
        self.build_deps = built.dep_files;
        self.policy.new_build();
        self.reload();
      }
    }
  }

  /// Swaps the running shell for the new build: asks it to save, starts
  /// the build beside it once it has, and tells it to exit once the new
  /// one is ready. A shell that never said `can-hand-off` is ended
  /// without saving, and the build starts when it has gone. One waiting
  /// to restart is replaced at once.
  fn reload(&mut self) {
    // Already asked: the newest build starts when the old shell has saved
    // or ended, and the kill stays due when it was.
    if self.reloading.is_some() {
      return;
    }
    if let Some(old) = &self.old {
      if old.exiting.is_some() || old.exit_when_unlocked {
        self.reload_again = true;
      } else if self.shell.is_some() && self.ending.is_none() {
        // Not ready yet: the old shell saves again once it has gone, and
        // the newest build starts in its place.
        log("ending the new shell, which isn't ready yet, for the newer build");
        self.end_new_shell(Ending::Replaced);
      } else if matches!(self.ending, Some(Ending::Late | Ending::Deferred)) {
        // Being ended already: once the old shell is back, this edit
        // reloads it (or waits if still locked).
        self.reload_again = true;
      }
      return;
    }
    if self.locked {
      if !self.reload_again {
        log("the session is locked; deferring the reload until it unlocks");
      }
      self.reload_again = true;
      return;
    }
    let Some((child, _)) = &self.shell else {
      if let Some(timer) = self.restart_timer.take() {
        self.handle.remove(timer);
      }
      return self.start();
    };
    let pid = Pid::from_child(child);
    let asked = self.can_hand_off
      && (self.control.as_mut()).is_some_and(|stream| stream.write_all(b"handoff\n").is_ok());
    if asked {
      log("asking the shell to save for a reload");
    } else {
      log("the shell can't hand off, so it ends without saving");
      let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
    }
    let timer =
      self
        .handle
        .insert_source(Timer::from_duration(SAVE_LIMIT), move |_, _, supervisor| {
          log(&format!(
            "the old shell didn't end within {} s; killing it",
            SAVE_LIMIT.as_secs()
          ));
          if let Some((child, _)) = supervisor.shell.as_mut() {
            let _ = child.kill();
          }
          TimeoutAction::Drop
        });
    match timer {
      Ok(timer) => self.reloading = Some(timer),
      Err(error) => {
        log(&format!("can't time the reload: {}", error.error));
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
      }
    }
  }

  /// The running shell said `saved`: the new build starts beside it.
  fn saved(&mut self, pid: Option<u32>) {
    if !self.is_current(pid) || !self.can_hand_off || self.stopping || self.locked {
      return;
    }
    let Some(timer) = self.reloading.take() else {
      return;
    };
    self.handle.remove(timer);
    if let Some(timer) = self.healthy_timer.take() {
      self.handle.remove(timer);
    }
    let (child, started) = self.shell.take().expect("is_current saw the shell");
    log("the old shell saved; starting the new build beside it");
    self.old = Some(Old {
      child,
      started,
      binary: self.shell_binary,
      control: self.control.take(),
      saved: Instant::now(),
      healthy_due: self.healthy_due.take(),
      exiting: None,
      hung_up: false,
      locked: false,
      exit_when_unlocked: false,
    });
    self.can_hand_off = false;
    self.start_beside();
  }

  /// Shell `pid` holds a session lock: cancel any reload kill timer and
  /// defer swapping or exiting until it says `unlocked`.
  fn locked(&mut self, pid: Option<u32>) {
    if self.is_current(pid) {
      self.locked = true;
      if let Some(timer) = self.reloading.take() {
        self.handle.remove(timer);
        if !self.reload_again {
          log("the session is locked; deferring the reload until it unlocks");
        }
        self.reload_again = true;
      }
      return;
    }
    let is_old = self
      .old
      .as_ref()
      .is_some_and(|old| Some(old.child.id()) == pid);
    if !is_old {
      return;
    }
    let (exiting, exit_when_unlocked) = {
      let old = self.old.as_mut().expect("checked above");
      old.locked = true;
      (old.exiting.take(), old.exit_when_unlocked)
    };
    if let Some(timer) = exiting {
      if let Some(timer) = timer {
        self.handle.remove(timer);
      }
      if let Some(old) = self.old.as_mut() {
        old.exit_when_unlocked = true;
      }
      log("the old shell locked the session; waiting for it to unlock before exiting");
    } else if !exit_when_unlocked {
      self.reload_again = true;
      if self.shell.is_some() && self.ending.is_none() {
        log(
          "the old shell locked the session before the new shell was ready; \
           deferring the reload until it unlocks",
        );
        self.end_new_shell(Ending::Deferred);
      }
    }
  }

  /// Shell `pid` finished unlocking: resume any deferred reload or exit.
  fn unlocked(&mut self, pid: Option<u32>) {
    if self.is_current(pid) {
      self.locked = false;
      if !self.stopping && std::mem::take(&mut self.reload_again) {
        log("the session unlocked; starting the deferred reload");
        self.reload();
      }
      return;
    }
    let should_exit = self
      .old
      .as_mut()
      .filter(|old| Some(old.child.id()) == pid)
      .map(|old| {
        old.locked = false;
        std::mem::take(&mut old.exit_when_unlocked)
      });
    if !self.stopping && should_exit == Some(true) {
      log("the session unlocked; telling the old shell to exit");
      self.tell_old_to_exit();
    }
  }

  /// `crabshell use` asked, on `stream`, for the next build's outcome. It
  /// is told at once that it will hear, as an older supervisor never says,
  /// or once the build that runs now, or that an edit is due, ends.
  fn wants_report(&mut self, stream: std::io::Result<UnixStream>) {
    match stream {
      Ok(stream) if self.busy() => {
        self.waiting_to_report.push(stream);
      }
      Ok(stream) => self.agree_to_report(stream),
      Err(error) => log(&format!("can't answer `crabshell use`: {error}")),
    }
  }

  /// SIGINT or SIGTERM: ends the shells, then `run`.
  fn stop(&mut self) {
    self.stopping = true;
    if let Some(build) = &self.building {
      let _ =
        rustix::process::kill_process(Pid::from_child(&build.child), rustix::process::Signal::TERM);
    }
    if let Some(timer) = self.ready_deadline.take() {
      self.handle.remove(timer);
    }
    // A shell whose loop is stuck never acts on SIGTERM.
    let kill = Timer::from_duration(SAVE_LIMIT);
    let killing = self.handle.insert_source(kill, |_, _, supervisor| {
      log(&format!(
        "a shell didn't end within {} s of SIGTERM; killing it",
        SAVE_LIMIT.as_secs()
      ));
      let old = supervisor.old.as_mut().map(|old| &mut old.child);
      for child in supervisor
        .shell
        .as_mut()
        .map(|(child, _)| child)
        .into_iter()
        .chain(old)
      {
        let _ = child.kill();
      }
      TimeoutAction::Drop
    });
    if let Err(error) = killing {
      log(&format!("can't time the shells' end: {}", error.error));
    }
    let old = self.old.as_ref().map(|old| &old.child);
    let shells: Vec<&Child> = self
      .shell
      .iter()
      .map(|(child, _)| child)
      .chain(old)
      .collect();
    for child in &shells {
      let _ = rustix::process::kill_process(Pid::from_child(child), rustix::process::Signal::TERM);
    }
    // Waiting to restart: nothing to end.
    if shells.is_empty() {
      self.result = Some(Ok(()));
    }
  }
}

/// Reads the shell's lines from `stream` on the loop, and keeps a copy to
/// write to it.
fn listen(
  handle: &LoopHandle<'static, Supervisor>,
  supervisor: &mut Supervisor,
  stream: UnixStream,
) {
  if let Err(error) = stream.set_nonblocking(true) {
    return log(&format!("can't read from the shell: {error}"));
  }
  // Which process connected, as the kernel saw it then, so a shell that
  // died meanwhile, or a program it started, is never taken for another.
  let pid = rustix::net::sockopt::socket_peercred(&stream)
    .ok()
    .and_then(|peer| u32::try_from(peer.pid.as_raw_nonzero().get()).ok());
  let pid = pid.filter(|&pid| supervisor.is_current(Some(pid)));
  match stream.try_clone() {
    Ok(copy) if pid.is_some() => supervisor.control = Some(copy),
    Ok(_) => {}
    Err(error) => log(&format!("can't write to the shell: {error}")),
  }
  let mut line = Vec::new();
  let inserted = handle.insert_source(
    Generic::new(stream, Interest::READ, Mode::Level),
    move |_, stream, supervisor| {
      let mut chunk = [0_u8; 64];
      loop {
        // Through a shared reference: calloop lends the source read-only.
        match (&**stream).read(&mut chunk) {
          Ok(0) => {
            supervisor.hung_up(pid);
            return Ok(PostAction::Remove);
          }
          Ok(read) => {
            for &byte in &chunk[..read] {
              if byte != b'\n' {
                if line.len() < MAX_LINE {
                  line.push(byte);
                }
                continue;
              }
              match line.as_slice() {
                b"ready" => supervisor.ready(pid),
                b"saved" => supervisor.saved(pid),
                b"reload" => supervisor.asked_reload(pid),
                b"locked" => supervisor.locked(pid),
                b"unlocked" => supervisor.unlocked(pid),
                b"can-hand-off" if supervisor.is_current(pid) => {
                  supervisor.can_hand_off = true;
                  supervisor.tell_alone();
                }
                b"can-hand-off" => {}
                b"report-build" => supervisor.wants_report(stream.try_clone()),
                other => log(&format!(
                  "the shell sent something unknown: {}",
                  String::from_utf8_lossy(other)
                )),
              }
              line.clear();
            }
          }
          Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok(PostAction::Continue),
          Err(error) if error.kind() == ErrorKind::Interrupted => {}
          Err(_) => {
            supervisor.hung_up(pid);
            return Ok(PostAction::Remove);
          }
        }
      }
    },
  );
  if let Err(error) = inserted {
    log(&format!("can't read from the shell: {}", error.error));
  }
}

/// Tells each of `clients` a build's `outcome`, a word and any details on
/// the lines after it, and closes the connection: the end is the message's.
fn report(clients: &mut Vec<UnixStream>, outcome: &str) {
  for mut client in clients.drain(..) {
    // One that gave up is gone; nothing else waits on it.
    let _ = client.write_all(outcome.as_bytes());
    let _ = client.shutdown(Shutdown::Both);
  }
}

/// Creates `dir` for this user only. One others can reach is made private;
/// one that is a symlink is refused.
fn private_dir(dir: &Path) -> Result<(), String> {
  let failed = |error: std::io::Error| format!("can't use {}: {error}", dir.display());
  std::fs::DirBuilder::new()
    .recursive(true)
    .mode(0o700)
    .create(dir)
    .map_err(failed)?;
  let meta = std::fs::symlink_metadata(dir).map_err(failed)?;
  if !meta.is_dir() {
    return Err(format!("{} isn't a directory", dir.display()));
  }
  if meta.permissions().mode() & 0o077 != 0 {
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(failed)?;
  }
  Ok(())
}

/// Copies `program` to `last_good` through a file beside it, so a crash
/// mid-copy never leaves half a program there, and keeps its `name`, source
/// file stamp, and optional binary-cache `key`.
pub(crate) fn keep(
  program: &Path,
  last_good: &Path,
  name: Option<OsString>,
  key: Option<&str>,
) -> std::io::Result<()> {
  let stamp = file_stamp(program);
  let partial = last_good.with_file_name("last-good.partial");
  let _ = std::fs::remove_file(&partial);
  std::fs::copy(program, &partial)?;
  std::fs::rename(&partial, last_good)?;
  if let Some(name) = name {
    std::fs::write(name_file(last_good), name.as_bytes())?;
  }
  let key_path = key_file(last_good);
  match key {
    Some(key) => std::fs::write(&key_path, key)?,
    None => {
      let _ = std::fs::remove_file(&key_path);
    }
  }
  match stamp {
    Some(stamp) => std::fs::write(stamp_file(last_good), stamp),
    None => Ok(()),
  }
}

/// Where the name of the build kept as `last_good` is kept.
pub(crate) fn name_file(last_good: &Path) -> PathBuf {
  last_good.with_file_name("last-good.name")
}

/// Where the source file metadata of `last_good` is kept, so a fresh
/// build on startup skips reloading an identical binary.
pub(crate) fn stamp_file(last_good: &Path) -> PathBuf {
  last_good.with_file_name("last-good.stamp")
}

/// Where the binary-cache key of `last_good` is kept, so a startup cache
/// hit matches `last_good` in O(1) without reading the binary.
pub(crate) fn key_file(last_good: &Path) -> PathBuf {
  last_good.with_file_name("last-good.key")
}

/// Whether `program` (with optional cache `key`) matches `last-good`, by
/// inode stamp, by a cached binary's recorded source `.stamp` (for a
/// `last-good.stamp` written from `target/debug/`), or by `last-good.key`.
pub(crate) fn matches_last_good(program: &Path, key: Option<&str>, last_good: &Path) -> bool {
  let Ok(saved_stamp) = std::fs::read_to_string(stamp_file(last_good)) else {
    return false;
  };
  if file_stamp(program).is_some_and(|stamp| stamp == saved_stamp) {
    return true;
  }
  if std::fs::read_to_string(program.with_file_name(".stamp"))
    .ok()
    .as_deref()
    == Some(saved_stamp.as_str())
  {
    return true;
  }
  key.is_some() && std::fs::read_to_string(key_file(last_good)).ok().as_deref() == key
}

pub(crate) fn file_stamp(path: &Path) -> Option<String> {
  let meta = std::fs::metadata(path).ok()?;
  Some(format!(
    "{} {} {} {} {}\n",
    meta.dev(),
    meta.ino(),
    meta.len(),
    meta.mtime(),
    meta.mtime_nsec()
  ))
}

/// Reads what is ready in a non-blocking `pipe` into `out`. Returns `true`
/// once the pipe reached EOF or failed.
fn drain_pipe(pipe: &mut ChildStdout, out: &mut Vec<u8>) -> bool {
  let mut chunk = [0_u8; 64 * 1024];
  loop {
    match pipe.read(&mut chunk) {
      Ok(0) => return true,
      Ok(read) => out.extend_from_slice(&chunk[..read]),
      Err(error) if error.kind() == ErrorKind::WouldBlock => return false,
      Err(error) if error.kind() == ErrorKind::Interrupted => {}
      Err(_) => return true,
    }
  }
}

/// Logs how long a build took.
fn log_build(started: Instant, cached: bool) {
  log(&format!(
    "the build took {:.1} s{}",
    started.elapsed().as_secs_f64(),
    if cached { " (from cache)" } else { "" }
  ));
}

/// glibc tunables for the shell: fix the `mmap` threshold so large decoded
/// pictures don't lift it and stay on the heap, and cap per-thread arenas at
/// 2 so short-lived GPU and decode threads don't scatter freed memory across
/// dozens of 64 MiB arenas on high-core CPUs. The shell's own `spawn` takes
/// it out of what it starts. A shell started without the supervisor starts
/// itself again with crabshell-services' `shell_tunables`, which a test
/// keeps this in step with; set here, the shell skips that.
const MMAP_TUNABLE: &str = "glibc.malloc.mmap_threshold=131072";
const ARENA_TUNABLE: &str = "glibc.malloc.arena_max=2";
#[cfg(test)]
pub(crate) const TUNABLE: &str = "glibc.malloc.mmap_threshold=131072:glibc.malloc.arena_max=2";

/// `GLIBC_TUNABLES` for the shell: `old` with whichever of [`MMAP_TUNABLE`]
/// and [`ARENA_TUNABLE`] it doesn't set already.
pub(crate) fn tunables(old: Option<std::ffi::OsString>) -> std::ffi::OsString {
  let current = old.as_deref().map(|value| value.to_string_lossy());
  let has_mmap = current
    .as_deref()
    .is_some_and(|value| value.contains("glibc.malloc.mmap_threshold"));
  let has_arena = current
    .as_deref()
    .is_some_and(|value| value.contains("glibc.malloc.arena_max"));
  let mut out = old.filter(|value| !value.is_empty()).unwrap_or_default();
  for (present, entry) in [(has_mmap, MMAP_TUNABLE), (has_arena, ARENA_TUNABLE)] {
    if !present {
      if !out.is_empty() {
        out.push(":");
      }
      out.push(entry);
    }
  }
  out
}

/// Environment overrides that keep Vulkan probing from loading software
/// ICDs (Lavapipe / `libLLVM.so`) or Mesa EGL when a hardware driver is
/// installed. Kept in step with crabshell-services' `shell_gpu_env`, which
/// a test checks; set here, a GPU shell skips re-execing at startup.
pub(crate) fn gpu_env() -> Vec<(&'static str, std::ffi::OsString)> {
  let has = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
  let mut out = Vec::new();
  let mut hardware = Vec::new();
  let mut saw_software = false;
  let mut has_nvidia = false;
  for path in json_files(&icd_dirs("vulkan/icd.d", true)) {
    let name = path
      .file_name()
      .map(|n| n.to_string_lossy().to_ascii_lowercase())
      .unwrap_or_default();
    let lib = icd_library_path(&path).map(|s| s.to_ascii_lowercase());
    let is_software = name.starts_with("lvp_icd")
      || name.starts_with("vk_swiftshader")
      || name.starts_with("swiftshader_icd")
      || lib
        .as_deref()
        .is_some_and(|lib| lib.contains("vulkan_lvp") || lib.contains("swiftshader"));
    if is_software {
      saw_software = true;
      continue;
    }
    if name.contains("nvidia") || lib.as_deref().is_some_and(|lib| lib.contains("nvidia")) {
      has_nvidia = true;
    }
    hardware.push(path);
  }
  if saw_software
    && !hardware.is_empty()
    && !(has("VK_DRIVER_FILES") || has("VK_ICD_FILENAMES"))
    && let Ok(joined) = std::env::join_paths(&hardware)
  {
    out.push(("VK_DRIVER_FILES", joined));
  }
  if has_nvidia && !(has("__EGL_VENDOR_LIBRARY_FILENAMES") || has("__EGL_VENDOR_LIBRARY_DIRS")) {
    let mut non_mesa = Vec::new();
    let mut saw_mesa = false;
    for path in json_files(&icd_dirs("glvnd/egl_vendor.d", false)) {
      let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
      let lib = icd_library_path(&path).map(|s| s.to_ascii_lowercase());
      let is_mesa = name.ends_with("mesa.json")
        || lib
          .as_deref()
          .is_some_and(|lib| lib.contains("libegl_mesa"));
      if is_mesa {
        saw_mesa = true;
        continue;
      }
      non_mesa.push(path);
    }
    if saw_mesa
      && !non_mesa.is_empty()
      && let Ok(joined) = std::env::join_paths(&non_mesa)
    {
      out.push(("__EGL_VENDOR_LIBRARY_FILENAMES", joined));
    }
  }
  out
}

fn icd_dirs(sub: &str, with_xdg_lists: bool) -> Vec<PathBuf> {
  let mut dirs = Vec::new();
  let push = |dirs: &mut Vec<PathBuf>, dir: PathBuf| {
    if !dirs.contains(&dir) {
      dirs.push(dir);
    }
  };
  let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
  if let Some(config) = var("XDG_CONFIG_HOME")
    .map(PathBuf::from)
    .filter(|dir| dir.is_absolute())
    .or_else(|| var("HOME").map(|home| PathBuf::from(home).join(".config")))
  {
    push(&mut dirs, config.join(sub));
  }
  if with_xdg_lists {
    let config_dirs =
      var("XDG_CONFIG_DIRS").unwrap_or_else(|| std::ffi::OsString::from("/etc/xdg"));
    for dir in std::env::split_paths(&config_dirs).filter(|dir| dir.is_absolute()) {
      push(&mut dirs, dir.join(sub));
    }
  }
  push(&mut dirs, PathBuf::from("/etc").join(sub));
  if let Some(data) = var("XDG_DATA_HOME")
    .map(PathBuf::from)
    .filter(|dir| dir.is_absolute())
    .or_else(|| var("HOME").map(|home| PathBuf::from(home).join(".local/share")))
  {
    push(&mut dirs, data.join(sub));
  }
  if with_xdg_lists {
    let data_dirs = var("XDG_DATA_DIRS")
      .unwrap_or_else(|| std::ffi::OsString::from("/usr/local/share:/usr/share"));
    for dir in std::env::split_paths(&data_dirs).filter(|dir| dir.is_absolute()) {
      push(&mut dirs, dir.join(sub));
    }
  } else {
    push(&mut dirs, PathBuf::from("/usr/share").join(sub));
  }
  dirs
}

fn json_files(dirs: &[PathBuf]) -> Vec<PathBuf> {
  let mut out = Vec::new();
  for dir in dirs {
    let Ok(entries) = std::fs::read_dir(dir) else {
      continue;
    };
    let mut found: Vec<PathBuf> = entries
      .flatten()
      .map(|entry| entry.path())
      .filter(|path| {
        path
          .extension()
          .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
          && std::fs::metadata(path).is_ok_and(|meta| meta.is_file())
      })
      .collect();
    found.sort();
    out.extend(found);
  }
  out
}

fn icd_library_path(path: &Path) -> Option<String> {
  const MAX_MANIFEST: u64 = 64 * 1024;
  let file = std::fs::File::open(path).ok()?;
  let mut raw = Vec::new();
  std::io::Read::take(file, MAX_MANIFEST)
    .read_to_end(&mut raw)
    .ok()?;
  let json: serde_json::Value = serde_json::from_slice(&raw).ok()?;
  json
    .get("ICD")?
    .get("library_path")?
    .as_str()
    .map(str::to_owned)
}
