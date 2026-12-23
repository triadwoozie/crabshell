//! `crabshell preview`: builds a config and runs it in a private headless
//! compositor (see [`session`](crate::session)), and saves grim's
//! screenshots of it: one once the shell is ready, and one after each
//! `--ipc` call.

use std::path::{Path, PathBuf};
use std::process::{Child, ExitCode, Stdio};
use std::time::Duration;

use crate::session::{Compositor, INSTALL, Session, find};
use crate::{build, ipc};

/// What `crabshell preview` is asked for.
#[derive(Debug, PartialEq)]
pub(crate) struct Ask {
  /// The config to preview; the user's own without one.
  pub(crate) dir: Option<PathBuf>,
  pub(crate) output: PathBuf,
  /// The output's size in pixels.
  pub(crate) size: (u32, u32),
  pub(crate) scale: f64,
  /// Each `--ipc TARGET FUNCTION [ARGS...]`, called in order.
  pub(crate) calls: Vec<(String, String, Vec<String>)>,
}

/// How long after `ready` or an IPC call the screenshot waits, for the
/// compositor to show the frame and short animations to end.
const SETTLE: Duration = Duration::from_millis(500);

pub(crate) fn run(
  ask: &Ask,
  config: &Path,
  target: &Path,
  preview_target: &Path,
) -> Result<ExitCode, String> {
  let dir = ask.dir.as_deref().unwrap_or(config);
  if !dir.join("Cargo.toml").is_file() {
    return Err(format!("there is no config in {}", dir.display()));
  }
  let path = std::env::var_os("PATH").unwrap_or_default();
  let compositor = Compositor::find(&path).ok_or_else(|| {
    format!(
      "preview runs the config in a private headless compositor, and none is installed: {INSTALL}"
    )
  })?;
  find("grim").ok_or("preview takes its screenshots with grim, which isn't installed")?;
  find("dbus-daemon").ok_or("preview needs dbus-daemon for a private session bus")?;
  let built = build::build_apart(dir, config, target, preview_target)?;
  let mut session = Session::start(&compositor, ask.size, ask.scale, "preview")?;
  session.start_shell(&built.program, Stdio::inherit(), None, None)?;
  capture(&mut session, &ask.output)?;
  for (count, (target, function, args)) in ask.calls.iter().enumerate() {
    let socket = ipc::socket_path(
      Some(session.dir.as_os_str()),
      Some(session.display.as_ref()),
    )
    .expect("the session's directory is absolute");
    let call = ipc::Ask::Call {
      target: target.clone(),
      function: function.clone(),
      args: args.clone(),
    };
    let words = [target, function].into_iter().chain(args);
    let asked = words.map(String::as_str).collect::<Vec<_>>().join(" ");
    let reply = ipc::ask(&socket, ipc::request(&call), ipc::TIMEOUT)
      .map_err(|problem| format!("`{asked}` failed: {problem}"))?;
    println!("{asked}: {}", reply.trim_end());
    capture(&mut session, &numbered(&ask.output, count + 1))?;
  }
  Ok(ExitCode::SUCCESS)
}

/// `shot.png` as `shot-<count>.png`.
pub(crate) fn numbered(output: &Path, count: usize) -> PathBuf {
  let stem = output.file_stem().unwrap_or_default().to_string_lossy();
  let name = match output.extension() {
    Some(extension) => format!("{stem}-{count}.{}", extension.to_string_lossy()),
    None => format!("{stem}-{count}"),
  };
  output.with_file_name(name)
}

/// Saves a screenshot of the session's output at `path`, in pixels.
fn capture(session: &mut Session, path: &Path) -> Result<(), String> {
  session.pause(SETTLE)?;
  session.shell_runs()?;
  let mut grim = session.client(Path::new("grim"));
  grim
    .args(["-o", "HEADLESS-1"])
    .arg(path)
    .stdout(Stdio::null())
    .stderr(Stdio::piped());
  let grim = grim
    .spawn()
    .and_then(Child::wait_with_output)
    .map_err(|error| format!("can't run grim: {error}"))?;
  if !grim.status.success() {
    return Err(format!(
      "grim failed: {}",
      String::from_utf8_lossy(&grim.stderr).trim()
    ));
  }
  println!("saved {}", path.display());
  Ok(())
}
