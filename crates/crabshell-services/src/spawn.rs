//! Starting programs the shell doesn't wait on, such as an app a launcher
//! opens.

use std::cell::Cell;
use std::ffi::{OsStr, OsString};
use std::io::{self, Read};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::OnceLock;

use calloop::Interest;
use rustix::process::{Pid, PidfdFlags};

use crate::Shared;
use crate::dbus::CALL_TIMEOUT;

/// The systemd user manager on the session bus, for transient app scopes.
const SYSTEMD: &str = "org.freedesktop.systemd1";
const SYSTEMD_PATH: &str = "/org/freedesktop/systemd1";
const SYSTEMD_MANAGER: &str = "org.freedesktop.systemd1.Manager";

/// Starts `command` apart from the shell and returns its process id. It
/// reads nothing, its output goes nowhere, and it leads a process group
/// of its own, so a signal to the shell's group misses it. When it exits,
/// a pidfd in the loop wakes the shell to reap it, so it leaves no zombie
/// and nothing polls. A failure to start is logged with the program's
/// name.
pub(crate) fn spawn(shared: &Rc<Shared>, command: &mut Command) -> io::Result<u32> {
  let program = command.get_program().to_string_lossy().into_owned();
  untune(command);
  let child = command
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .process_group(0)
    .spawn()
    .inspect_err(|error| tracing::warn!(%error, program, "couldn't start a program"))?;
  let pid = child.id();
  reap(shared, child, program);
  Ok(pid)
}

/// Moves `pid` into a transient systemd user scope under `app.slice` when
/// systemd is running on the session bus, so restarting the shell's service
/// doesn't kill launched applications or bill their memory to the service.
pub(crate) fn move_to_systemd_scope(shared: &Rc<Shared>, pid: u32, label: &str, description: &str) {
  let Some(address) = shared.config.session_bus.clone() else {
    return;
  };
  let unit = scope_unit_name(label, pid);
  let description = if description.is_empty() {
    label.to_owned()
  } else {
    description.to_owned()
  };
  let shared = Rc::clone(shared);
  Rc::clone(&shared).spawn(async move {
    match start_transient_scope(&shared, address, &unit, pid, &description).await {
      Ok(()) => tracing::debug!(pid, unit, "placed launched program in a systemd user scope"),
      Err(error) if systemd_absent_or_exited(&error) => {
        tracing::debug!(pid, unit, %error, "didn't place launched program in a systemd scope");
      }
      Err(error) => {
        tracing::warn!(pid, unit, %error, "couldn't place launched program in a systemd scope");
      }
    }
  });
}

/// Calls `org.freedesktop.systemd1.Manager.StartTransientUnit` on a one-shot
/// session-bus connection to place `pid` in `unit` under `app.slice`.
async fn start_transient_scope(
  shared: &Shared,
  address: zbus::Address,
  unit: &str,
  pid: u32,
  description: &str,
) -> zbus::Result<()> {
  let connection = zbus::connection::Builder::address(address).build().await?;
  let mut properties: Vec<(&str, zbus::Variant<'_>)> = vec![
    ("PIDs", zbus::Variant::from(vec![pid])),
    ("CollectMode", zbus::Variant::from("inactive-or-failed")),
    ("Slice", zbus::Variant::from("app.slice")),
  ];
  if !description.is_empty() {
    properties.push(("Description", zbus::Variant::from(description)));
  }
  let aux: Vec<(&str, Vec<(&str, zbus::Variant<'_>)>)> = Vec::new();
  let body = (unit, "fail", properties, aux);
  let call = connection.call_method(
    Some(SYSTEMD),
    SYSTEMD_PATH,
    Some(SYSTEMD_MANAGER),
    "StartTransientUnit",
    &body,
  );
  shared.timeout(CALL_TIMEOUT, call).await.map(drop)
}

/// Whether `error` says systemd isn't running on the session bus or the
/// launched process already exited before systemd could move it.
fn systemd_absent_or_exited(error: &zbus::Error) -> bool {
  const EXPECTED: [&str; 5] = [
    "org.freedesktop.DBus.Error.ServiceUnknown",
    "org.freedesktop.DBus.Error.NameHasNoOwner",
    "org.freedesktop.DBus.Error.UnknownObject",
    "org.freedesktop.DBus.Error.UnknownMethod",
    "org.freedesktop.systemd1.NoSuchProcess",
  ];
  match error {
    zbus::Error::MethodError(name, _, _) => EXPECTED.contains(&name.as_str()),
    zbus::Error::FDO(error) => matches!(
      **error,
      zbus::fdo::Error::ServiceUnknown(_)
        | zbus::fdo::Error::NameHasNoOwner(_)
        | zbus::fdo::Error::UnknownObject(_)
        | zbus::fdo::Error::UnknownMethod(_)
    ),
    _ => false,
  }
}

/// The XDG systemd transient scope unit name for `label` and `pid`,
/// escaped as systemd requires and bounded to 255 bytes.
pub(crate) fn scope_unit_name(label: &str, pid: u32) -> String {
  const PREFIX: &str = "app-crabshell-";
  const MAX_UNIT_BYTES: usize = 255;
  let suffix = format!("-{pid}.scope");
  let budget = MAX_UNIT_BYTES.saturating_sub(PREFIX.len() + suffix.len());
  let mut escaped = String::new();
  for (index, byte) in label.bytes().enumerate() {
    let plain = (byte.is_ascii_alphanumeric() || matches!(byte, b':' | b'_' | b'.'))
      && !(index == 0 && byte == b'.');
    if plain {
      if escaped.len() + 1 > budget {
        break;
      }
      escaped.push(byte as char);
    } else {
      if escaped.len() + 4 > budget {
        break;
      }
      use std::fmt::Write;
      let _ = write!(&mut escaped, "\\x{byte:02x}");
    }
  }
  if escaped.is_empty() {
    escaped.push_str("app");
  }
  format!("{PREFIX}{escaped}{suffix}")
}

/// glibc's tunable that keeps its threshold for using `mmap` where it is.
/// By default the threshold rises to the size of each large block freed,
/// so after a wallpaper is decoded the next one's buffers come from the
/// heap and stay there: tens of MiB for a 4K image. Kept in step with
/// crabshell-cli's `supervise::TUNABLE`, which a test there checks.
const TUNABLE: &str = "glibc.malloc.mmap_threshold=131072";

/// Where a shell `crabshell::run` starts again leaves the time it first
/// started, so its first frame is counted from then. Not passed on to
/// the programs the shell starts.
#[doc(hidden)]
pub const FIRST_START: &str = "CRABSHELL_STARTED";

/// `GLIBC_TUNABLES` for the shell: `old` with the shell's fixed `mmap`
/// threshold added, or `None` if it sets that threshold already.
/// `crabshell::run` starts the shell again with it when the supervisor
/// didn't, and [`spawn`] keeps it from the programs the shell starts.
#[doc(hidden)]
pub fn shell_tunables(old: Option<OsString>) -> Option<OsString> {
  match old {
    Some(old)
      if old
        .to_string_lossy()
        .contains("glibc.malloc.mmap_threshold") =>
    {
      None
    }
    Some(mut old) if !old.is_empty() => {
      old.push(":");
      old.push(TUNABLE);
      Some(old)
    }
    _ => Some(TUNABLE.into()),
  }
}

/// Environment overrides that keep Vulkan probing from loading software
/// ICDs (such as Mesa Lavapipe and its `NODELETE` `libLLVM.so`) or Mesa EGL
/// when a hardware Vulkan driver is installed. Returns only variables the
/// user hasn't already set. Kept in step with `crabshell-cli`'s
/// `supervise::gpu_env`, which a test there checks.
#[doc(hidden)]
pub fn shell_gpu_env() -> Vec<(&'static str, OsString)> {
  let has = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
  let mut out = Vec::new();
  for (name, value) in computed_gpu_env() {
    let user_set = match *name {
      "VK_DRIVER_FILES" => has("VK_DRIVER_FILES") || has("VK_ICD_FILENAMES"),
      "__EGL_VENDOR_LIBRARY_FILENAMES" => {
        has("__EGL_VENDOR_LIBRARY_FILENAMES") || has("__EGL_VENDOR_LIBRARY_DIRS")
      }
      _ => has(name),
    };
    if !user_set {
      out.push((*name, value.clone()));
    }
  }
  out
}

/// The GPU environment overrides computed from the system's ICD directories,
/// cached once so spawning child programs never rescans the filesystem.
fn computed_gpu_env() -> &'static [(&'static str, OsString)] {
  static CACHED: OnceLock<Vec<(&'static str, OsString)>> = OnceLock::new();
  CACHED.get_or_init(|| gpu_env_in(&vulkan_icd_dirs(), &egl_vendor_dirs()))
}

/// Computes `VK_DRIVER_FILES` and `__EGL_VENDOR_LIBRARY_FILENAMES` from
/// `vulkan_dirs` and `egl_dirs`. Only emits a variable when both a skipped
/// software/Mesa manifest and at least one hardware manifest exist.
fn gpu_env_in(vulkan_dirs: &[PathBuf], egl_dirs: &[PathBuf]) -> Vec<(&'static str, OsString)> {
  let mut out = Vec::new();
  let mut hardware = Vec::new();
  let mut saw_software = false;
  let mut has_nvidia = false;
  for path in json_files(vulkan_dirs) {
    let name = file_name_lower(&path);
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
    && let Ok(joined) = std::env::join_paths(&hardware)
  {
    out.push(("VK_DRIVER_FILES", joined));
  }
  if has_nvidia {
    let mut non_mesa = Vec::new();
    let mut saw_mesa = false;
    for path in json_files(egl_dirs) {
      let name = file_name_lower(&path);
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

/// Khronos Vulkan Loader Linux ICD search directories, deduplicated.
fn vulkan_icd_dirs() -> Vec<PathBuf> {
  let mut dirs = Vec::new();
  let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
  if let Some(config) = var("XDG_CONFIG_HOME")
    .map(PathBuf::from)
    .filter(|dir| dir.is_absolute())
    .or_else(|| var("HOME").map(|home| PathBuf::from(home).join(".config")))
  {
    push_unique(&mut dirs, config.join("vulkan/icd.d"));
  }
  let config_dirs = var("XDG_CONFIG_DIRS").unwrap_or_else(|| OsString::from("/etc/xdg"));
  for dir in std::env::split_paths(&config_dirs).filter(|dir| dir.is_absolute()) {
    push_unique(&mut dirs, dir.join("vulkan/icd.d"));
  }
  push_unique(&mut dirs, PathBuf::from("/etc/vulkan/icd.d"));
  if let Some(data) = var("XDG_DATA_HOME")
    .map(PathBuf::from)
    .filter(|dir| dir.is_absolute())
    .or_else(|| var("HOME").map(|home| PathBuf::from(home).join(".local/share")))
  {
    push_unique(&mut dirs, data.join("vulkan/icd.d"));
  }
  let data_dirs =
    var("XDG_DATA_DIRS").unwrap_or_else(|| OsString::from("/usr/local/share:/usr/share"));
  for dir in std::env::split_paths(&data_dirs).filter(|dir| dir.is_absolute()) {
    push_unique(&mut dirs, dir.join("vulkan/icd.d"));
  }
  dirs
}

/// libglvnd Linux EGL vendor search directories, deduplicated.
fn egl_vendor_dirs() -> Vec<PathBuf> {
  let mut dirs = Vec::new();
  let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
  if let Some(config) = var("XDG_CONFIG_HOME")
    .map(PathBuf::from)
    .filter(|dir| dir.is_absolute())
    .or_else(|| var("HOME").map(|home| PathBuf::from(home).join(".config")))
  {
    push_unique(&mut dirs, config.join("glvnd/egl_vendor.d"));
  }
  push_unique(&mut dirs, PathBuf::from("/etc/glvnd/egl_vendor.d"));
  if let Some(data) = var("XDG_DATA_HOME")
    .map(PathBuf::from)
    .filter(|dir| dir.is_absolute())
    .or_else(|| var("HOME").map(|home| PathBuf::from(home).join(".local/share")))
  {
    push_unique(&mut dirs, data.join("glvnd/egl_vendor.d"));
  }
  push_unique(&mut dirs, PathBuf::from("/usr/share/glvnd/egl_vendor.d"));
  dirs
}

fn push_unique(dirs: &mut Vec<PathBuf>, dir: PathBuf) {
  if !dirs.contains(&dir) {
    dirs.push(dir);
  }
}

/// Every regular `.json` file in `dirs`, sorted per directory.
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

fn file_name_lower(path: &Path) -> String {
  path
    .file_name()
    .map(|name| name.to_string_lossy().to_ascii_lowercase())
    .unwrap_or_default()
}

/// Reads `ICD.library_path` from a small JSON manifest, capped at 64 KiB.
fn icd_library_path(path: &Path) -> Option<String> {
  const MAX_MANIFEST: u64 = 64 * 1024;
  let file = std::fs::File::open(path).ok()?;
  let mut raw = Vec::new();
  file.take(MAX_MANIFEST).read_to_end(&mut raw).ok()?;
  let json: serde_json::Value = serde_json::from_slice(&raw).ok()?;
  json
    .get("ICD")?
    .get("library_path")?
    .as_str()
    .map(str::to_owned)
}

/// Takes what is the shell's own out of what `command` inherits, so the
/// programs it starts run as they would anywhere else: the supervisor's
/// socket, which a crabshell started from a launched terminal would
/// otherwise take for its own, the shell's glibc tunable, GPU ICD filters,
/// the time it first started, and the activation token the shell was
/// started with, unless `command` was given one of its own.
pub(crate) fn untune(command: &mut Command) {
  untune_from(
    command,
    std::env::var_os("GLIBC_TUNABLES"),
    computed_gpu_env(),
    |name| std::env::var_os(name),
  );
}

/// [`untune`], given the shell's `GLIBC_TUNABLES` and computed GPU overrides.
fn untune_from(
  command: &mut Command,
  ours: Option<OsString>,
  gpu: &[(&'static str, OsString)],
  env: impl Fn(&OsStr) -> Option<OsString>,
) {
  command.env_remove("CRABSHELL_CONTROL");
  command.env_remove("CRABSHELL_BESIDE");
  command.env_remove(FIRST_START);
  // A token is spent on the window it was given for, the shell's here.
  for name in ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"] {
    if !command.get_envs().any(|(set, _)| set == name) {
      command.env_remove(name);
    }
  }
  if ours.is_some_and(|value| value == TUNABLE) {
    command.env_remove("GLIBC_TUNABLES");
  }
  for (name, value) in gpu {
    if env(OsStr::new(name)).as_ref() == Some(value) {
      command.env_remove(name);
    }
  }
}

/// Waits for `child` to end without blocking, through a pidfd in the loop
/// that goes once it is reaped, so it leaves no zombie and nothing polls.
pub(crate) fn reap(shared: &Rc<Shared>, mut child: Child, program: String) {
  // It can't name another process: the child isn't reaped until it turns
  // readable.
  let pidfd = match rustix::process::pidfd_open(Pid::from_child(&child), PidfdFlags::empty()) {
    Ok(pidfd) => pidfd,
    Err(error) => {
      tracing::warn!(%error, program, "can't watch a program, so it stays a zombie once it exits");
      return;
    }
  };
  let token = Rc::new(Cell::new(None));
  let reap = {
    let (shared, token) = (Rc::clone(shared), Rc::clone(&token));
    Box::new(move || {
      // Readable means it exited, so this returns at once.
      match child.wait() {
        Ok(status) => tracing::debug!(program, %status, "a program ended"),
        Err(error) => tracing::warn!(%error, program, "couldn't reap a program"),
      }
      if let (Some(token), Some(event_loop)) = (token.take(), shared.event_loop()) {
        event_loop.remove(token);
      }
    })
  };
  if let Some(event_loop) = shared.event_loop() {
    token.set(event_loop.insert_fd(pidfd, Interest::READ, reap));
  }
}

#[cfg(test)]
mod tests {
  use std::process::Command;
  use std::rc::Rc;
  use std::time::{Duration, Instant};

  use super::spawn;
  use crate::Shared;
  use crate::testing::{GIVE_UP, Harness, capture_logs, offline};

  fn shared(shell: &Harness) -> Rc<Shared> {
    Rc::new(Shared::new(
      shell.cx.owner(),
      &shell.event_loop.handle(),
      offline(),
    ))
  }

  #[test]
  fn a_program_runs_apart_and_is_reaped_when_it_exits() {
    let mut shell = Harness::new(offline());
    let shared = shared(&shell);
    let pid = spawn(&shared, Command::new("sleep").arg("0.3")).expect("sleep starts");

    let proc = format!("/proc/{pid}");
    let stat = std::fs::read_to_string(format!("{proc}/stat")).expect("it runs");
    // After the name in parentheses: the state, the parent, the group.
    let fields: Vec<&str> = stat
      .rsplit_once(')')
      .expect("a stat line")
      .1
      .split_whitespace()
      .collect();
    assert_eq!(fields[2], pid.to_string(), "its own process group: {stat}");
    for fd in 0..3 {
      let target = std::fs::read_link(format!("{proc}/fd/{fd}")).expect("an fd");
      assert_eq!(target, std::path::Path::new("/dev/null"), "fd {fd}");
    }

    // Asleep until its exit, which wakes the loop once to reap it: no
    // polling, however late a busy machine ends it.
    let give_up = Instant::now() + GIVE_UP;
    let mut wakeups = 0;
    while std::path::Path::new(&proc).exists() {
      let left = give_up.saturating_duration_since(Instant::now());
      assert!(!left.is_zero(), "not reaped after {GIVE_UP:?}");
      shell
        .event_loop
        .dispatch(Some(left), &mut ())
        .expect("the loop runs");
      wakeups += 1;
    }
    assert_eq!(wakeups, 1, "one wakeup, its exit's");
    // Its pidfd left the loop, or it would wake the loop over and over.
    let wakeups = shell.run_until(Instant::now() + Duration::from_millis(200));
    assert_eq!(wakeups, 1);
  }

  #[test]
  fn a_program_that_cant_start_is_logged_and_returned() {
    let shell = Harness::new(offline());
    let shared = shared(&shell);
    let logs = capture_logs(|| {
      let started = spawn(&shared, &mut Command::new("/nonexistent/crabshell-program"));
      assert!(started.is_err());
    });
    assert!(logs.contains("couldn't start"), "{logs}");
    assert!(logs.contains("/nonexistent/crabshell-program"), "{logs}");
  }

  #[test]
  fn the_shell_gets_a_fixed_mmap_threshold_added_to_the_users_tunables() {
    use super::{TUNABLE, shell_tunables};
    let tunables = |old: Option<&str>| shell_tunables(old.map(Into::into));
    assert_eq!(tunables(None), Some(TUNABLE.into()));
    assert_eq!(tunables(Some("")), Some(TUNABLE.into()));
    assert_eq!(
      tunables(Some("glibc.malloc.arena_max=2")),
      Some(format!("glibc.malloc.arena_max=2:{TUNABLE}").into())
    );
    let own = "glibc.malloc.mmap_threshold=65536";
    assert_eq!(tunables(Some(own)), None, "the user's own wins");
  }

  #[test]
  fn the_shells_own_glibc_tunable_isnt_passed_on() {
    use std::ffi::OsStr;
    let removed = |ours: Option<&str>| {
      let mut command = Command::new("true");
      super::untune_from(&mut command, ours.map(Into::into), &[], |_| None);
      command
        .get_envs()
        .any(|(name, value)| name == OsStr::new("GLIBC_TUNABLES") && value.is_none())
    };
    assert!(removed(Some(super::TUNABLE)));
    assert!(!removed(Some("glibc.malloc.arena_max=2")), "the user's own");
    assert!(!removed(None));
    let mut command = Command::new("true");
    let gpu = vec![(
      "VK_DRIVER_FILES",
      std::ffi::OsString::from("/usr/share/vulkan/icd.d/nvidia_icd.json"),
    )];
    super::untune_from(&mut command, None, &gpu, |name| {
      (name == OsStr::new("VK_DRIVER_FILES")).then(|| gpu[0].1.clone())
    });
    let control = command
      .get_envs()
      .any(|(name, value)| name == OsStr::new("CRABSHELL_CONTROL") && value.is_none());
    assert!(control, "the supervisor's socket isn't passed on");
    let beside = command
      .get_envs()
      .any(|(name, value)| name == OsStr::new("CRABSHELL_BESIDE") && value.is_none());
    assert!(beside, "a reload's overlap isn't passed on");
    let started = command
      .get_envs()
      .any(|(name, value)| name == OsStr::new(super::FIRST_START) && value.is_none());
    assert!(started, "the shell's first start isn't passed on");
    let vk = command
      .get_envs()
      .any(|(name, value)| name == OsStr::new("VK_DRIVER_FILES") && value.is_none());
    assert!(vk, "crabshell's VK_DRIVER_FILES isn't passed on");
  }

  #[test]
  fn gpu_env_filters_software_vulkan_icds_and_mesa_egl_when_hardware_exists() {
    let dir = crate::testing::TempDir::new();
    let vk = dir.path().join("vulkan");
    let egl = dir.path().join("egl");
    std::fs::create_dir_all(&vk).expect("vk dir");
    std::fs::create_dir_all(&egl).expect("egl dir");

    // Only Lavapipe present -> emits nothing so CI/software-only still works.
    let lvp = vk.join("lvp_icd.json");
    std::fs::write(&lvp, r#"{"ICD":{"library_path":"libvulkan_lvp.so"}}"#).expect("lvp");
    let check = || super::gpu_env_in(std::slice::from_ref(&vk), std::slice::from_ref(&egl));
    assert!(check().is_empty());

    // Add NVIDIA hardware ICD + Mesa & NVIDIA EGL vendors -> filters both.
    let nvidia = vk.join("nvidia_icd.json");
    std::fs::write(&nvidia, r#"{"ICD":{"library_path":"libGLX_nvidia.so.0"}}"#).expect("nv");
    let egl_nv = egl.join("10_nvidia.json");
    let egl_mesa = egl.join("50_mesa.json");
    std::fs::write(&egl_nv, r#"{"ICD":{"library_path":"libEGL_nvidia.so.0"}}"#).expect("egl nv");
    std::fs::write(&egl_mesa, r#"{"ICD":{"library_path":"libEGL_mesa.so.0"}}"#).expect("egl mesa");

    assert_eq!(
      check(),
      vec![
        ("VK_DRIVER_FILES", nvidia.as_os_str().to_owned()),
        (
          "__EGL_VENDOR_LIBRARY_FILENAMES",
          egl_nv.as_os_str().to_owned()
        ),
      ]
    );

    // Without Lavapipe, VK_DRIVER_FILES isn't emitted, while NVIDIA+Mesa EGL
    // still filters Mesa EGL.
    std::fs::remove_file(&lvp).expect("remove lvp");
    assert_eq!(
      check(),
      vec![(
        "__EGL_VENDOR_LIBRARY_FILENAMES",
        egl_nv.as_os_str().to_owned()
      )]
    );

    // Non-NVIDIA hardware (e.g. AMD RADV) + Lavapipe filters only Vulkan.
    std::fs::remove_file(&nvidia).expect("remove nv");
    std::fs::write(&lvp, r#"{"ICD":{"library_path":"libvulkan_lvp.so"}}"#).expect("lvp");
    let radv = vk.join("radeon_icd.x86_64.json");
    std::fs::write(&radv, r#"{"ICD":{"library_path":"libvulkan_radeon.so"}}"#).expect("radv");
    assert_eq!(
      check(),
      vec![("VK_DRIVER_FILES", radv.as_os_str().to_owned())]
    );
  }

  #[test]
  fn the_shells_activation_token_isnt_passed_on_but_one_set_is() {
    use std::ffi::OsStr;
    let token = |command: &Command, name: &str| {
      let set = command.get_envs().find(|(set, _)| *set == OsStr::new(name));
      set.map(|(_, value)| value.map(OsStr::to_owned))
    };
    let mut command = Command::new("true");
    super::untune_from(&mut command, None, &[], |_| None);
    for name in ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"] {
      assert_eq!(token(&command, name), Some(None), "{name} removed");
    }
    let mut command = Command::new("true");
    crate::activation::set_env(&mut command, "ours");
    super::untune_from(&mut command, None, &[], |_| None);
    for name in ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"] {
      assert_eq!(
        token(&command, name),
        Some(Some("ours".into())),
        "{name} kept"
      );
    }
  }
}
