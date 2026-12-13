//! A private headless compositor with a private session bus, and a shell
//! started on it, for `crabshell preview` and `crabshell measure`. What it
//! starts never sees the desktop's compositor, buses or audio, and it
//! stops all of it when dropped, after an error or a SIGINT or SIGTERM.

use std::ffi::OsStr;
use std::io::{ErrorKind, Read};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use calloop::signals::{Signal, Signals};
use calloop::{Dispatcher, EventLoop};

use crate::supervise;

/// What to install when no headless compositor is.
pub(crate) const INSTALL: &str =
  "install sway, or labwc and wlr-randr. Hyprland can't run headless, so it can't be used";

/// A compositor that runs headless on wlroots and offers layer-shell and
/// screencopy, as a shell and grim need.
#[derive(Debug, PartialEq)]
pub(crate) enum Compositor {
  Sway(PathBuf),
  /// labwc has no output settings of its own, so wlr-randr sets the size.
  Labwc {
    labwc: PathBuf,
    randr: PathBuf,
  },
}

impl Compositor {
  /// The first one installed in `path`, a `PATH` value: Sway, else labwc.
  pub(crate) fn find(path: &OsStr) -> Option<Compositor> {
    let find = |name: &str| find_in(path, name);
    find("sway").map(Compositor::Sway).or_else(|| {
      Some(Compositor::Labwc {
        labwc: find("labwc")?,
        randr: find("wlr-randr")?,
      })
    })
  }
}

/// The program `name` in `path`, a `PATH` value.
pub(crate) fn find_in(path: &OsStr, name: &str) -> Option<PathBuf> {
  std::env::split_paths(path)
    .map(|dir| dir.join(name))
    .find(|path| {
      std::fs::metadata(path)
        .is_ok_and(|data| data.is_file() && data.permissions().mode() & 0o111 != 0)
    })
}

/// `name` on `PATH`.
pub(crate) fn find(name: &str) -> Option<PathBuf> {
  find_in(&std::env::var_os("PATH")?, name)
}

/// The signals that stop a session early.
const STOP_SIGNALS: [Signal; 2] = [Signal::SIGINT, Signal::SIGTERM];

/// How long the shell gets to say `ready`, and the compositor to start.
const START_LIMIT: Duration = Duration::from_secs(30);

/// Sway's config: no wallpaper or nag programs, no Xwayland, no borders,
/// and one output of the asked size.
fn sway_config(size: (u32, u32), scale: f64) -> String {
  format!(
    "swaybg_command -\nswaynag_command -\nxwayland disable\ndefault_border none\n\
     output HEADLESS-1 mode {}x{} scale {scale}\n",
    size.0, size.1
  )
}

/// A session bus that starts no services.
fn bus_config(dir: &Path) -> String {
  format!(
    "<busconfig><type>session</type><listen>unix:path={}</listen>\
     <policy context=\"default\"><allow send_destination=\"*\" eavesdrop=\"true\"/>\
     <allow eavesdrop=\"true\"/><allow own=\"*\"/></policy></busconfig>",
    dir.join("bus").display()
  )
}

/// The private compositor, bus and shell, and their directory, all
/// removed on drop.
pub(crate) struct Session {
  pub(crate) dir: PathBuf,
  pub(crate) display: String,
  /// Sway's IPC socket; labwc has none.
  swaysock: Option<PathBuf>,
  /// The bus, the compositor, then the shell; stopped in reverse.
  children: Vec<Child>,
  event_loop: EventLoop<'static, bool>,
  signals: Dispatcher<'static, Signals, bool>,
  stopped: bool,
  /// The shell's control connection, kept open so it doesn't run alone.
  control: Option<UnixStream>,
}

impl Session {
  /// Starts a bus and `compositor` with one output of `size` pixels at
  /// `scale`, in `/tmp/crabshell-<name>-<pid>`.
  pub(crate) fn start(
    compositor: &Compositor,
    size: (u32, u32),
    scale: f64,
    name: &str,
  ) -> Result<Session, String> {
    let event_loop: EventLoop<'static, bool> =
      EventLoop::try_new().map_err(|error| format!("can't make the event loop: {error}"))?;
    let signals =
      Signals::new(&STOP_SIGNALS).map_err(|error| format!("can't watch for signals: {error}"))?;
    let signals = Dispatcher::new(signals, |_, _, stopped: &mut bool| *stopped = true);
    event_loop
      .handle()
      .register_dispatcher(signals.clone())
      .map_err(|error| format!("can't watch for signals: {error}"))?;
    // Short and under /tmp: a socket's path holds at most 108 bytes.
    let dir = PathBuf::from(format!("/tmp/crabshell-{name}-{}", std::process::id()));
    std::fs::DirBuilder::new()
      .mode(0o700)
      .create(&dir)
      .map_err(|error| format!("can't create {}: {error}", dir.display()))?;
    let mut session = Session {
      dir,
      display: String::new(),
      swaysock: None,
      children: Vec::new(),
      event_loop,
      signals,
      stopped: false,
      control: None,
    };
    session.start_bus()?;
    match compositor {
      Compositor::Sway(sway) => session.start_sway(sway, size, scale)?,
      Compositor::Labwc { labwc, randr } => session.start_labwc(labwc, randr, size, scale)?,
    }
    Ok(session)
  }

  /// Starts `command` with the stop signals unblocked, as a child would
  /// otherwise inherit them blocked and ignore Ctrl-C.
  pub(crate) fn spawn(&mut self, command: &mut Command) -> std::io::Result<Child> {
    let _ = self.signals.as_source_mut().remove_signals(&STOP_SIGNALS);
    let child = command.spawn();
    let _ = self.signals.as_source_mut().add_signals(&STOP_SIGNALS);
    child
  }

  /// Waits for `time`, or fails if a stop signal came.
  pub(crate) fn pause(&mut self, time: Duration) -> Result<(), String> {
    let until = Instant::now() + time;
    loop {
      let left = until.saturating_duration_since(Instant::now());
      let _ = self.event_loop.dispatch(Some(left), &mut self.stopped);
      if self.stopped {
        return Err(String::from("stopped by a signal"));
      }
      if left.is_zero() {
        return Ok(());
      }
    }
  }

  /// A command run on the private compositor, with nothing of the user's
  /// environment but `PATH`.
  pub(crate) fn client(&self, program: &Path) -> Command {
    let mut command = Command::new(program);
    command
      .env_clear()
      .env("PATH", std::env::var_os("PATH").unwrap_or_default())
      .env("XDG_RUNTIME_DIR", &self.dir)
      .env("WAYLAND_DISPLAY", &self.display)
      .stdin(Stdio::null());
    command
  }

  fn start_bus(&mut self) -> Result<(), String> {
    let config = self.dir.join("bus.conf");
    std::fs::write(&config, bus_config(&self.dir))
      .map_err(|error| format!("can't write {}: {error}", config.display()))?;
    let mut child = self
      .spawn(
        Command::new("dbus-daemon")
          .arg(format!("--config-file={}", config.display()))
          .args(["--nofork", "--print-address"])
          .env_clear()
          .stdin(Stdio::null())
          .stdout(Stdio::piped()),
      )
      .map_err(|error| format!("can't start dbus-daemon: {error}"))?;
    let stdout = child.stdout.take();
    self.children.push(child);
    // It prints its address once it listens.
    let mut line = String::new();
    std::io::BufRead::read_line(
      &mut std::io::BufReader::new(stdout.expect("piped")),
      &mut line,
    )
    .map_err(|error| format!("can't read dbus-daemon's address: {error}"))?;
    if line.trim().is_empty() {
      return Err(String::from("dbus-daemon didn't start"));
    }
    Ok(())
  }

  /// `program` with the environment every compositor gets: the private
  /// directory as its home, runtime and config directory, so nothing of
  /// the user's config or autostart runs, the private bus, wlroots'
  /// headless backend, and its output in `compositor.log`.
  fn compositor(&self, program: &Path) -> Result<Command, String> {
    let log = std::fs::File::create(self.dir.join("compositor.log"))
      .map_err(|error| format!("can't create the compositor's log: {error}"))?;
    let log_copy = log
      .try_clone()
      .map_err(|error| format!("can't share the compositor's log: {error}"))?;
    let dir = &self.dir;
    let mut command = Command::new(program);
    command
      .env_clear()
      .env("PATH", std::env::var_os("PATH").unwrap_or_default())
      .env("HOME", dir)
      .env("XDG_RUNTIME_DIR", dir)
      .env("XDG_CONFIG_HOME", dir)
      .env(
        "DBUS_SESSION_BUS_ADDRESS",
        format!("unix:path={}", dir.join("bus").display()),
      )
      .env("WLR_BACKENDS", "headless")
      .env("WLR_LIBINPUT_NO_DEVICES", "1")
      .env("WLR_RENDERER", "pixman")
      .stdin(Stdio::null())
      .stdout(log_copy)
      .stderr(log);
    Ok(command)
  }

  /// Starts a copy of `sway`, which has no file capabilities: SwayFX's
  /// `cap_sys_nice` would make it realtime, which some sessions forbid.
  fn start_sway(&mut self, sway: &Path, size: (u32, u32), scale: f64) -> Result<(), String> {
    let copy = self.dir.join("sway");
    std::fs::copy(sway, &copy)
      .map_err(|error| format!("can't copy {}: {error}", sway.display()))?;
    std::fs::write(self.dir.join("config"), sway_config(size, scale))
      .map_err(|error| format!("can't write Sway's config: {error}"))?;
    let swaysock = self.dir.join("sway.sock");
    let mut command = self.compositor(&copy)?;
    command
      .arg("-c")
      .arg(self.dir.join("config"))
      .env("SWAYSOCK", &swaysock);
    self.wait_for_compositor(&mut command, Some(&swaysock))?;
    self.swaysock = Some(swaysock);
    Ok(())
  }

  /// Starts `labwc` with an empty config directory, then sets its output
  /// with wlr-randr.
  fn start_labwc(
    &mut self,
    labwc: &Path,
    randr: &Path,
    size: (u32, u32),
    scale: f64,
  ) -> Result<(), String> {
    let config = self.dir.join("labwc");
    std::fs::create_dir(&config)
      .map_err(|error| format!("can't create {}: {error}", config.display()))?;
    let mut command = self.compositor(labwc)?;
    command.arg("--config-dir").arg(&config);
    self.wait_for_compositor(&mut command, None)?;
    let mut randr = self.client(randr);
    randr
      .args(["--output", "HEADLESS-1", "--custom-mode"])
      .arg(format!("{}x{}", size.0, size.1))
      .arg("--scale")
      .arg(scale.to_string())
      .stdout(Stdio::null())
      .stderr(Stdio::piped());
    let done = self
      .spawn(&mut randr)
      .and_then(Child::wait_with_output)
      .map_err(|error| format!("can't run wlr-randr: {error}"))?;
    if !done.status.success() {
      return Err(format!(
        "wlr-randr couldn't set the private labwc's output: {}",
        String::from_utf8_lossy(&done.stderr).trim()
      ));
    }
    Ok(())
  }

  /// Starts `command`, a compositor, and waits for its Wayland socket,
  /// and for `ipc` to take connections when there is one.
  fn wait_for_compositor(
    &mut self,
    command: &mut Command,
    ipc: Option<&Path>,
  ) -> Result<(), String> {
    let child = self
      .spawn(command)
      .map_err(|error| format!("can't start {:?}: {error}", command.get_program()))?;
    self.children.push(child);
    let deadline = Instant::now() + START_LIMIT;
    loop {
      if let Some(display) = wayland_socket(&self.dir)
        && ipc.is_none_or(|ipc| UnixStream::connect(ipc).is_ok())
      {
        self.display = display;
        return Ok(());
      }
      let exited = self
        .children
        .last_mut()
        .and_then(|compositor| compositor.try_wait().ok().flatten());
      if exited.is_some() || Instant::now() > deadline {
        let log = std::fs::read_to_string(self.dir.join("compositor.log")).unwrap_or_default();
        return Err(format!("the private compositor didn't start:\n{log}"));
      }
      self.pause(Duration::from_millis(20))?;
    }
  }

  /// Starts `program`, the shell, on the private compositor with its
  /// stderr to `stderr`, `CRABSHELL_LOG` set to `log` and `XDG_CACHE_HOME`
  /// to `cache` when given, and waits for its `ready`. Returns its
  /// process id.
  pub(crate) fn start_shell(
    &mut self,
    program: &Path,
    stderr: Stdio,
    log: Option<&str>,
    cache: Option<&Path>,
  ) -> Result<u32, String> {
    let control = self.dir.join("control.sock");
    let listener = UnixListener::bind(&control)
      .and_then(|listener| listener.set_nonblocking(true).map(|()| listener))
      .map_err(|error| format!("can't listen on {}: {error}", control.display()))?;
    let mut command = Command::new(program);
    command.env_clear();
    // What it needs of the user's: programs, files, fonts, icons, locale.
    for name in [
      "PATH",
      "HOME",
      "LANG",
      "LC_ALL",
      "LC_CTYPE",
      "LC_MESSAGES",
      "LC_TIME",
      "XDG_CONFIG_HOME",
      "XDG_DATA_HOME",
      "XDG_DATA_DIRS",
      "XDG_CACHE_HOME",
      "CRABSHELL_LOG",
      "CRABSHELL_RENDERER",
      "RUST_BACKTRACE",
    ] {
      if let Some(value) = std::env::var_os(name) {
        command.env(name, value);
      }
    }
    if let Some(level) = log {
      command.env("CRABSHELL_LOG", level);
    }
    if let Some(cache) = cache {
      command.env("XDG_CACHE_HOME", cache);
    }
    if let Some(swaysock) = &self.swaysock {
      command.env("SWAYSOCK", swaysock);
    }
    let dir = &self.dir;
    command
      .env("XDG_RUNTIME_DIR", dir)
      .env("WAYLAND_DISPLAY", &self.display)
      .env(
        "DBUS_SESSION_BUS_ADDRESS",
        format!("unix:path={}", dir.join("bus").display()),
      )
      // Nowhere, so neither logind nor the desktop's audio hears from it.
      .env(
        "DBUS_SYSTEM_BUS_ADDRESS",
        format!("unix:path={}", dir.join("no-system-bus").display()),
      )
      .env(
        "PULSE_SERVER",
        format!("unix:{}", dir.join("no-pulse-server").display()),
      )
      // A folder never made, so `cx.share_wallpaper` leaves the real greeter's alone.
      .env("CRABSHELL_GREETER_FOLDER", dir.join("greeter"))
      .env("CRABSHELL_CONTROL", &control)
      .env("GLIBC_TUNABLES", supervise::tunables(None))
      .stdin(Stdio::null())
      .stderr(stderr);
    for (name, value) in supervise::gpu_env() {
      command.env(name, value);
    }
    let child = self
      .spawn(&mut command)
      .map_err(|error| format!("can't start {}: {error}", program.display()))?;
    let pid = child.id();
    self.children.push(child);
    let deadline = Instant::now() + START_LIMIT;
    let mut said = Vec::new();
    loop {
      self.shell_runs()?;
      match &mut self.control {
        None => match listener.accept() {
          Ok((stream, _)) => {
            stream
              .set_nonblocking(true)
              .map_err(|error| format!("can't read from the shell: {error}"))?;
            self.control = Some(stream);
          }
          Err(error) if error.kind() == ErrorKind::WouldBlock => {}
          Err(error) => return Err(format!("can't hear from the shell: {error}")),
        },
        Some(stream) => {
          let mut chunk = [0_u8; 256];
          match stream.read(&mut chunk) {
            Ok(read) => said.extend_from_slice(&chunk[..read]),
            Err(error) if error.kind() == ErrorKind::WouldBlock => {}
            Err(error) => return Err(format!("can't read from the shell: {error}")),
          }
          if said
            .split(|&byte| byte == b'\n')
            .any(|line| line == b"ready")
          {
            return Ok(pid);
          }
        }
      }
      if Instant::now() > deadline {
        return Err(format!(
          "the shell didn't say it was ready within {} s",
          START_LIMIT.as_secs()
        ));
      }
      self.pause(Duration::from_millis(20))?;
    }
  }

  /// Fails if the shell has exited.
  pub(crate) fn shell_runs(&mut self) -> Result<(), String> {
    let shell = self.children.last_mut().expect("the shell started");
    match shell.try_wait() {
      Ok(None) => Ok(()),
      Ok(Some(status)) => Err(format!("the shell exited ({status})")),
      Err(error) => Err(format!("can't wait for the shell: {error}")),
    }
  }
}

impl Drop for Session {
  fn drop(&mut self) {
    // The shell first, with SIGTERM so it stops the programs it started.
    for mut child in self.children.drain(..).rev() {
      let pid = rustix::process::Pid::from_child(&child);
      let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
      let deadline = Instant::now() + Duration::from_secs(3);
      while matches!(child.try_wait(), Ok(None)) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
      }
      let _ = child.kill();
      let _ = child.wait();
    }
    let _ = std::fs::remove_dir_all(&self.dir);
  }
}

/// The `wayland-N` socket the compositor made in `dir`.
fn wayland_socket(dir: &Path) -> Option<String> {
  std::fs::read_dir(dir)
    .ok()?
    .flatten()
    .map(|entry| entry.file_name().to_string_lossy().into_owned())
    .find(|name| name.starts_with("wayland-") && !name.ends_with(".lock"))
}
