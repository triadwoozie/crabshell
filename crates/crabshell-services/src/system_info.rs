//! What a fetch-style card shows about the machine, read once per shell
//! on a thread of its own: the OS from os-release, the kernel, host,
//! user, CPU, GPUs, memory, boot time and how many packages are
//! installed.

#[cfg(test)]
mod tests;

use std::cell::OnceCell;
use std::fs::File;
use std::future::poll_fn;
use std::io::{BufRead, BufReader, Read};
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Poll, Waker};

use crabshell_reactive::{ReadSignal, Signal};
use crabshell_ui::Cx;

#[cfg(feature = "dbus")]
use crate::dbus;
use crate::file::open_file;
use crate::lines::panic_message;
use crate::{Shared, cut};

/// The most read from os-release, cpuinfo and meminfo.
const MAX_READ: u64 = 64 * 1024;
/// The most read from `/proc/stat`, whose `intr` line grows with the
/// interrupts, and from a package database file.
const MAX_DATABASE: u64 = 64 * 1024 * 1024;
const MAX_STAT: u64 = 1024 * 1024;
/// The most entries counted in one package directory.
const MAX_ENTRIES: u32 = 100_000;
/// The most GPUs named.
const MAX_GPUS: usize = 32;
/// The most power supplies checked for laptop fallback detection.
const MAX_POWER_SUPPLIES: usize = 64;
/// The most kept of one text, in bytes, cut at a character.
const MAX_TEXT: usize = 256;

/// The machine, from `cx.system_info()`.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct SystemInfo {
  /// os-release's `NAME`, such as `Arch Linux`; `Linux` when unset.
  pub os_name: String,
  /// os-release's `PRETTY_NAME`, such as `Debian GNU/Linux 13 (trixie)`;
  /// `Linux` when unset.
  pub os_pretty_name: String,
  /// os-release's `ID`, such as `arch`, for picking a logo; `linux` when
  /// unset.
  pub os_id: String,
  /// os-release's `VERSION_ID`, such as `13`; a rolling release has none.
  pub os_version_id: Option<String>,
  /// The kernel release, such as `6.18.1-arch1-1`.
  pub kernel: String,
  /// The host name.
  pub hostname: String,
  /// The user the shell runs as, through NSS.
  pub user: Option<String>,
  /// The user's picture: `~/.face`, else `~/.face.icon`, else the one
  /// AccountsService names while it runs, else the one it keeps in
  /// `/var/lib/AccountsService/icons`, the first that is a file.
  pub face: Option<PathBuf>,
  /// The desktop the session runs, such as `Hyprland`, from
  /// `XDG_CURRENT_DESKTOP`, else `XDG_SESSION_DESKTOP`; a colon list such
  /// as `ubuntu:GNOME` stays whole.
  pub desktop: Option<String>,
  /// The first CPU's `model name` in `/proc/cpuinfo`. Many ARM kernels
  /// give none.
  pub cpu: Option<String>,
  /// Memory in bytes.
  pub memory_total: u64,
  /// When the machine booted, from `btime` in `/proc/stat`. Uptime is a
  /// clock's time minus this, so nothing polls for it.
  pub boot_time: Option<jiff::Timestamp>,
  /// How many packages pacman, dpkg, portage, apk or xbps has installed,
  /// the first of them found; `None` with none of them.
  pub packages: Option<u32>,
  /// Each GPU's model, in DRM card order, such as `NVIDIA GeForce RTX
  /// 3080 Ti`: NVIDIA's driver's name, amdgpu's `product_name` or the PCI
  /// id database's, else the vendor and the ids, such as `AMD 1002:73bf`.
  /// Read once, without waking a card or starting a program.
  pub gpus: Vec<String>,
  /// Whether the machine is a laptop, from `/sys/class/dmi/id/chassis_type`
  /// (SMBIOS portable, laptop, notebook, sub-notebook, convertible or
  /// detachable), falling back to a system battery in
  /// `/sys/class/power_supply` when the chassis type is missing or unknown.
  pub is_laptop: bool,
}

/// What `cx.system_info()` shares: the one signal, made on the first call.
pub(crate) struct Service {
  shared: Rc<Shared>,
  shown: OnceCell<Signal<SystemInfo>>,
}

impl Service {
  pub(crate) fn new(shared: Rc<Shared>) -> Service {
    Service {
      shared,
      shown: OnceCell::new(),
    }
  }
}

/// `cx.system_info()`.
pub(crate) fn system_info(cx: &Cx) -> ReadSignal<SystemInfo> {
  let Some(service) = cx.service::<Service>() else {
    tracing::warn!("system info asked for outside a shell, so it stays empty");
    return cx.signal(SystemInfo::default()).read_only();
  };
  let signal = *service.shown.get_or_init(|| {
    let signal = service.shared.root.signal(SystemInfo::default());
    start(&service.shared, signal);
    signal
  });
  signal.read_only()
}

/// What the thread read, once it is done, and who waits for it.
type Answer = (Option<SystemInfo>, Option<Waker>);

/// Reads on a thread of its own, since NSS may ask the network for the
/// user and a package database can be megabytes, and sets `signal`.
fn start(shared: &Rc<Shared>, signal: Signal<SystemInfo>) {
  let config = &shared.config;
  let (root, proc, sys) = (config.root.clone(), config.proc.clone(), config.sys.clone());
  let home = config.home.clone();
  let answer: Arc<Mutex<Answer>> = Arc::default();
  let filled = Arc::clone(&answer);
  let spawned = std::thread::Builder::new()
    .name(String::from("crabshell-sysinfo"))
    .spawn(move || {
      let info = panic::catch_unwind(AssertUnwindSafe(|| {
        read(&root, home.as_deref(), &proc, &sys)
      }))
      .unwrap_or_else(|payload| {
        let why = panic_message(payload.as_ref());
        tracing::error!(why, "reading the system info panicked");
        SystemInfo::default()
      });
      let mut answer = filled.lock().unwrap_or_else(PoisonError::into_inner);
      answer.0 = Some(info);
      if let Some(waker) = answer.1.take() {
        waker.wake();
      }
    });
  if let Err(error) = spawned {
    return tracing::warn!(%error, "couldn't read the system info");
  }
  #[cfg(feature = "dbus")]
  let asking = Rc::clone(shared);
  shared.spawn(async move {
    let info = poll_fn(|context| {
      let mut answer = answer.lock().unwrap_or_else(PoisonError::into_inner);
      match answer.0.take() {
        Some(info) => Poll::Ready(info),
        None => {
          answer.1 = Some(context.waker().clone());
          Poll::Pending
        }
      }
    })
    .await;
    #[cfg(feature = "dbus")]
    let found = info.face.clone();
    signal.try_set(info);
    #[cfg(feature = "dbus")]
    if let Some(face) = account_face(&asking, found.as_deref()).await {
      signal.try_update(|info| info.face = Some(face));
    }
  });
}

/// The picture AccountsService names for the user the shell runs as, over
/// D-Bus, since only root can read where it keeps that. `None` while the
/// service isn't running, which this doesn't start, and when the picture
/// `found` is in the user's home, which comes first.
#[cfg(feature = "dbus")]
async fn account_face(shared: &Shared, found: Option<&Path>) -> Option<PathBuf> {
  const ACCOUNTS: &str = "org.freedesktop.Accounts";
  let home = shared.config.home.as_deref();
  if found
    .zip(home)
    .is_some_and(|(found, home)| found.starts_with(home))
  {
    return None;
  }
  let bus = shared.config.system_bus.clone()?;
  let ask = async {
    let connection = zbus::connection::Builder::address(bus).build().await?;
    let Some(service) = dbus::owner(&connection, ACCOUNTS).await else {
      return Ok(None);
    };
    let user = i64::from(rustix::process::getuid().as_raw());
    let path = "/org/freedesktop/Accounts";
    let call = connection.call_method(Some(&*service), path, Some(ACCOUNTS), "FindUserById", &user);
    let reply = shared.timeout(dbus::CALL_TIMEOUT, call).await?;
    let path: zbus::OwnedObjectPath = reply.body().deserialize()?;
    let user = "org.freedesktop.Accounts.User";
    let props = dbus::get_all(shared, &connection, &service, path.as_str(), user).await?;
    let icon = props.get("IconFile");
    zbus::Result::Ok(icon.and_then(|icon| icon.downcast_ref::<String>().ok()))
  };
  let icon = ask
    .await
    .inspect_err(|error| tracing::debug!(%error, "couldn't ask AccountsService for the picture"))
    .ok()??;
  Some(PathBuf::from(icon)).filter(|icon| icon.is_absolute() && icon.is_file())
}

/// Everything, from the system under `root`, the user's `home`, procfs at
/// `proc` and sysfs at `sys`. A file that can't be read is logged and
/// leaves its fields empty.
pub(crate) fn read(root: &Path, home: Option<&Path>, proc: &Path, sys: &Path) -> SystemInfo {
  let os = read_text(&root.join("etc/os-release"))
    .or_else(|| read_text(&root.join("usr/lib/os-release")))
    .map(|text| os_release(&text))
    .unwrap_or_default();
  let field = |key: &str, default: &str| {
    os.iter()
      .find(|(name, _)| name == key)
      .map_or_else(|| default.to_owned(), |(_, value)| value.clone())
  };
  let uname = rustix::system::uname();
  let text = |value: &std::ffi::CStr| cut(&value.to_string_lossy(), MAX_TEXT);
  let user = crate::user_name(rustix::process::getuid().as_raw()).map(|name| cut(&name, MAX_TEXT));
  SystemInfo {
    os_name: field("NAME", "Linux"),
    os_pretty_name: field("PRETTY_NAME", "Linux"),
    os_id: field("ID", "linux"),
    os_version_id: Some(field("VERSION_ID", "")).filter(|id| !id.is_empty()),
    kernel: text(uname.release()),
    hostname: text(uname.nodename()),
    face: face(root, home, user.as_deref()),
    desktop: desktop(
      std::env::var("XDG_CURRENT_DESKTOP").ok(),
      std::env::var("XDG_SESSION_DESKTOP").ok(),
    ),
    user,
    cpu: read_text(&proc.join("cpuinfo")).and_then(|text| {
      text
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(key, _)| key.trim() == "model name")
        .map(|(_, model)| cut(model.trim(), MAX_TEXT))
    }),
    memory_total: read_text(&proc.join("meminfo"))
      .and_then(|text| {
        let value = text
          .lines()
          .find_map(|line| line.strip_prefix("MemTotal:"))?;
        value.trim().strip_suffix("kB")?.trim().parse::<u64>().ok()
      })
      .map_or(0, |kib| kib.saturating_mul(1024)),
    boot_time: boot_time(&proc.join("stat")),
    packages: packages(root),
    gpus: gpus(root, proc, sys),
    is_laptop: is_laptop(sys),
  }
}

/// Whether the machine under `sys` is a laptop: SMBIOS DMI `chassis_type`
/// (8 Portable, 9 Laptop, 10 Notebook, 14 Sub Notebook, 31 Convertible,
/// 32 Detachable), falling back to a system battery under
/// `class/power_supply` when the chassis type is missing, Other (1) or
/// Unknown (2).
pub(crate) fn is_laptop(sys: &Path) -> bool {
  if let Some(code) = read_text(&sys.join("class/dmi/id/chassis_type"))
    .and_then(|text| text.trim().parse::<u32>().ok())
  {
    match code {
      8 | 9 | 10 | 14 | 31 | 32 => return true,
      1 | 2 => {}
      _ => return false,
    }
  }
  let Ok(entries) = std::fs::read_dir(sys.join("class/power_supply")) else {
    return false;
  };
  entries
    .take(MAX_POWER_SUPPLIES)
    .filter_map(Result::ok)
    .any(|entry| {
      let dir = entry.path();
      let is_battery = read_text(&dir.join("type")).is_some_and(|t| t.trim() == "Battery");
      if !is_battery {
        return false;
      }
      // Peripheral batteries (mice, keyboards, headsets) report scope "Device".
      let is_peripheral = read_text(&dir.join("scope")).is_some_and(|s| s.trim() == "Device");
      !is_peripheral
    })
}

/// Each DRM card's model under `sys`, `card0` but not its connectors such
/// as `card0-DP-1`, in card order. A card with neither a model nor PCI
/// ids, such as a platform device's, is skipped.
pub(crate) fn gpus(root: &Path, proc: &Path, sys: &Path) -> Vec<String> {
  let Ok(entries) = std::fs::read_dir(sys.join("class/drm")) else {
    return Vec::new();
  };
  let mut cards: Vec<(u32, PathBuf)> = entries
    .take(MAX_ENTRIES as usize)
    .filter_map(|entry| {
      let entry = entry.ok()?;
      let number = entry
        .file_name()
        .to_str()?
        .strip_prefix("card")?
        .parse()
        .ok()?;
      Some((number, entry.path().join("device")))
    })
    .collect();
  cards.sort_unstable();
  let name = |device: &Path| {
    crate::stats::gpu_model(root, proc, device).or_else(|| {
      let (vendor, chip) = crate::stats::pci_ids(device)?;
      let ids = format!("{vendor:04x}:{chip:04x}");
      Some(match vendor {
        0x1002 => format!("AMD {ids}"),
        0x10de => format!("NVIDIA {ids}"),
        0x8086 => format!("Intel {ids}"),
        _ => ids,
      })
    })
  };
  cards
    .iter()
    .take(MAX_GPUS)
    .filter_map(|(_, device)| name(device).map(|model| cut(&model, MAX_TEXT)))
    .collect()
}

/// The user's picture under `root`: `home`'s `.face` or `.face.icon`, else
/// AccountsService's own copy for `user`, the first that is a file. A
/// relative `home` and a user name holding a `/` are skipped.
pub(crate) fn face(root: &Path, home: Option<&Path>, user: Option<&str>) -> Option<PathBuf> {
  let home = home.filter(|home| home.is_absolute());
  let own = home
    .into_iter()
    .flat_map(|home| [home.join(".face"), home.join(".face.icon")]);
  let accounts = user
    .filter(|user| !user.is_empty() && !user.contains('/') && *user != "..")
    .map(|user| root.join("var/lib/AccountsService/icons").join(user));
  own.chain(accounts).find(|path| path.is_file())
}

/// The session's desktop: `current`, from `XDG_CURRENT_DESKTOP`, else
/// `session`, from `XDG_SESSION_DESKTOP`, cut to 256 bytes.
pub(crate) fn desktop(current: Option<String>, session: Option<String>) -> Option<String> {
  [current, session]
    .into_iter()
    .flatten()
    .find(|desktop| !desktop.is_empty())
    .map(|desktop| cut(&desktop, MAX_TEXT))
}

/// os-release's assignments, unquoted as os-release(5) says: a value may
/// be in single or double quotes, and a backslash escapes the next
/// character. Comments and lines without `=` are skipped.
pub(crate) fn os_release(text: &str) -> Vec<(String, String)> {
  text
    .lines()
    .filter(|line| !line.trim_start().starts_with('#'))
    .filter_map(|line| line.split_once('='))
    .map(|(key, value)| {
      let value = value.trim();
      let quoted = value.len() >= 2
        && (value.starts_with('"') && value.ends_with('"')
          || value.starts_with('\'') && value.ends_with('\''));
      let inner = if quoted {
        &value[1..value.len() - 1]
      } else {
        value
      };
      let mut unescaped = String::with_capacity(inner.len());
      let mut chars = inner.chars();
      while let Some(c) = chars.next() {
        // Single quotes keep backslashes, as a shell does.
        if c == '\\' && !value.starts_with('\'') {
          unescaped.extend(chars.next());
        } else {
          unescaped.push(c);
        }
      }
      (key.trim().to_owned(), cut(&unescaped, MAX_TEXT))
    })
    .collect()
}

/// `btime`, the boot time in seconds since the epoch, from `/proc/stat`.
fn boot_time(path: &Path) -> Option<jiff::Timestamp> {
  let file = open(path)?;
  let mut lines = BufReader::new(file.take(MAX_STAT)).lines();
  let seconds = lines.find_map(|line| {
    let line = line.ok()?;
    line.strip_prefix("btime ")?.trim().parse::<i64>().ok()
  });
  if seconds.is_none() {
    tracing::warn!(path = %path.display(), "no boot time");
  }
  jiff::Timestamp::from_second(seconds?).ok()
}

/// How many packages the first package manager found has installed.
pub(crate) fn packages(root: &Path) -> Option<u32> {
  let path = |relative: &str| root.join(relative);
  // Each directory is a package; pacman also keeps a version file there.
  if let Some(count) = count_dirs(&path("var/lib/pacman/local")) {
    return Some(count);
  }
  if let Some(count) = count_lines(&path("var/lib/dpkg/status"), |line| {
    line == b"Status: install ok installed"
  }) {
    return Some(count);
  }
  // Portage keeps `category/name-version`; a merge in progress shows as
  // `-MERGING-name`, which `count_dirs` skips.
  if let Some(categories) = list(&path("var/db/pkg")) {
    let total = categories
      .filter(|dir| dir.is_dir())
      .filter_map(|dir| count_dirs(&dir))
      .fold(0u32, u32::saturating_add);
    return Some(total);
  }
  if let Some(count) = count_lines(&path("lib/apk/db/installed"), |line| {
    line.starts_with(b"P:")
  }) {
    return Some(count);
  }
  // xbps lists every package it knows in one plist, with its state.
  count_lines(&path("var/db/xbps/pkgdb-0.38.plist"), |line| {
    line.trim_ascii() == b"<string>installed</string>"
  })
}

/// The visible subdirectories of `dir`, up to [`MAX_ENTRIES`]. `None` if
/// it isn't there.
fn count_dirs(dir: &Path) -> Option<u32> {
  let count = list(dir)?
    .filter(|entry| {
      let name = entry.file_name().unwrap_or_default().as_encoded_bytes();
      !name.starts_with(b".") && !name.starts_with(b"-") && entry.is_dir()
    })
    .count();
  Some(count as u32)
}

/// The entries of `dir`, up to [`MAX_ENTRIES`], logging when it is cut.
fn list(dir: &Path) -> Option<impl Iterator<Item = PathBuf>> {
  let entries = std::fs::read_dir(dir).ok()?;
  let shown = dir.display().to_string();
  let mut seen = 0;
  Some(entries.filter_map(Result::ok).map_while(move |entry| {
    seen += 1;
    if seen > MAX_ENTRIES {
      tracing::warn!(
        dir = shown,
        "a package directory over 100000 entries was cut"
      );
      return None;
    }
    Some(entry.path())
  }))
}

/// The lines of the file at `path` that `counts`, in its first 64 MiB.
/// `None` if it isn't there.
fn count_lines(path: &Path, counts: impl Fn(&[u8]) -> bool) -> Option<u32> {
  let mut file = BufReader::new(open(path)?.take(MAX_DATABASE));
  let (mut count, mut line) = (0u32, Vec::new());
  loop {
    line.clear();
    match file.read_until(b'\n', &mut line) {
      Ok(0) => return Some(count),
      Ok(_) => count += u32::from(counts(line.strip_suffix(b"\n").unwrap_or(&line))),
      Err(error) => {
        tracing::warn!(path = %path.display(), %error, "a package database couldn't be read");
        return Some(count);
      }
    }
  }
}

/// The file at `path`, if it is a regular file; a missing one is quiet,
/// anything else is logged.
fn open(path: &Path) -> Option<File> {
  open_file(path)
    .inspect_err(|error| {
      if error.kind != crate::FileErrorKind::NotFound {
        let why = &error.message;
        tracing::warn!(path = %path.display(), why, "couldn't read it");
      }
    })
    .ok()
}

/// Up to [`MAX_READ`] of the file at `path`, as text.
fn read_text(path: &Path) -> Option<String> {
  let mut bytes = Vec::new();
  if let Err(error) = open(path)?.take(MAX_READ).read_to_end(&mut bytes) {
    tracing::warn!(path = %path.display(), %error, "couldn't read it");
    return None;
  }
  Some(String::from_utf8_lossy(&bytes).into_owned())
}
