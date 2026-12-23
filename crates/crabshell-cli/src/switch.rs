//! `crabshell use`: switches the config `crabshell run` supervises to
//! another config crate. The supervisor watches one directory and can't be
//! told to watch another, so the new config's files are moved into it,
//! after a verified backup, and the supervisor's own rebuild and reload
//! pick them up. It tells `use` over its control socket how that went.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, SystemTime};

use crate::ipc;

/// What `crabshell use` is asked to do.
#[derive(Debug, PartialEq)]
pub(crate) enum Use {
  Dir(PathBuf),
  Restore,
  List,
}

/// Entries at the top of a config that are never copied, backed up or
/// replaced: build output, and the user's own repository.
const KEPT: [&str; 2] = ["target", ".git"];

/// Entries at the top of a config crate that `use` always copies: what
/// cargo builds from, and the usual place for pictures and fonts a config
/// builds in or reads beside itself.
const BUILT: [&str; 5] = ["Cargo.toml", "Cargo.lock", "build.rs", "src", "assets"];

/// Where a switch stages the new config and parks the old one, inside the
/// config directory so the renames stay on one filesystem. Hidden, so the
/// supervisor's watcher ignores them.
const STAGED: &str = ".crabshell-use-new";
const PARKED: &str = ".crabshell-use-old";

/// How long the supervisor gets to agree to report the build: one older
/// than 0.16 never does, and one building answers once it is done.
const ANSWER: Duration = Duration::from_secs(30);

/// The longest a rebuild and reload may take.
const LIMIT: Duration = Duration::from_secs(20 * 60);

pub(crate) fn run(what: &Use, config: &Path, backups: &Path) -> Result<ExitCode, String> {
  let (source, lock) = match what {
    Use::List => {
      let all = list(backups)?;
      if all.is_empty() {
        crate::log(&format!("there are no backups in {}", backups.display()));
      }
      for backup in all {
        println!("{}", backup.display());
      }
      return Ok(ExitCode::SUCCESS);
    }
    Use::Restore => {
      let empty = || format!("there are no backups in {}", backups.display());
      let lock = lock_backups(backups)?.ok_or_else(empty)?;
      let latest = list(backups)?.pop().ok_or_else(empty)?;
      (latest, lock)
    }
    Use::Dir(dir) => {
      // Even two first switches would share the same staging names.
      std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(backups)
        .map_err(|error| format!("can't create {}: {error}", backups.display()))?;
      let lock =
        lock_backups(backups)?.ok_or_else(|| format!("{} disappeared", backups.display()))?;
      (dir.clone(), lock)
    }
  };
  check_separate(config, backups)?;
  // A backup, by --restore or by its path, is put back as it was, config
  // crate or not; a config crate brings only what it builds from.
  let whole = matches!(what, Use::Restore) || is_backup(&source, backups);
  let source = check_source(&source, config, !whole)?;
  // Asked before the files move, so the build they start is the one told.
  let supervisor = match supervisor() {
    Some((pid, stream)) => Some((pid, ask(stream)?)),
    None => None,
  };
  let only = match whole {
    false => {
      let only = built_from(&source);
      let left: Vec<String> = sorted_names(&source)
        .unwrap_or_default()
        .into_iter()
        .filter(|name| !skipped(name) && !only.contains(name))
        .map(|name| name.to_string_lossy().into_owned())
        .collect();
      if !left.is_empty() {
        crate::log(&format!(
          "left out {}; `crabshell use` copies only what the config builds from",
          left.join(", ")
        ));
      }
      Some(only)
    }
    true => None,
  };
  let backup = back_up(config, backups)?;
  let saved = match &backup {
    Some(backup) => format!("; the config you had is in {}", backup.display()),
    None => String::new(),
  };
  put_in_place(&source, config, only.as_deref())
    .map_err(|error| format!("can't put {} in place: {error}{saved}", source.display()))?;
  drop(lock);
  let Some((pid, stream)) = supervisor else {
    crate::log(&format!("switched to {}{saved}", source.display()));
    crate::log("no `crabshell run` is running, so the next one builds it");
    return Ok(ExitCode::SUCCESS);
  };
  crate::log(&format!(
    "switched to {}{saved}; waiting for `crabshell run` (process {pid}) to build it and reload",
    source.display()
  ));
  let how = outcome(stream).map_err(|problem| {
    format!(
      "{problem}\n`crabshell check` shows any errors, and `crabshell use --restore` goes back"
    )
  })?;
  crate::log(&format!("switched to {}; {how}", source.display()));
  Ok(ExitCode::SUCCESS)
}

pub(crate) fn cleanup(backups: &Path, prune: bool) -> Result<ExitCode, String> {
  let lock = if prune {
    if backups.is_symlink() {
      return Err(format!("{} is a symlink", backups.display()));
    }
    lock_backups(backups)?
  } else {
    None
  };
  let all = if prune && lock.is_none() {
    Vec::new()
  } else {
    list(backups)?
  };
  let Some((latest, older)) = all.split_last() else {
    crate::log(&format!("there are no backups in {}", backups.display()));
    return Ok(ExitCode::SUCCESS);
  };
  for backup in older {
    println!("{} bytes\t{}", crate::tidy::size(backup), backup.display());
  }
  println!(
    "{} bytes\t{} (kept)",
    crate::tidy::size(latest),
    latest.display()
  );
  if prune {
    if !older.is_empty() {
      check_separate(&crate::config_dir()?, backups)?;
    }
    for backup in older {
      std::fs::remove_dir_all(backup)
        .map_err(|error| format!("can't remove {}: {error}", backup.display()))?;
    }
    crate::log(&format!("removed {} older backups", older.len()));
  }
  Ok(ExitCode::SUCCESS)
}

/// Never copy the store into itself or prune a user's live config.
fn check_separate(config: &Path, backups: &Path) -> Result<(), String> {
  let config = match config.canonicalize() {
    Ok(path) => path,
    Err(error) if error.kind() == ErrorKind::NotFound && !config.is_symlink() => return Ok(()),
    Err(error) => return Err(format!("can't resolve {}: {error}", config.display())),
  };
  let store = backups
    .canonicalize()
    .map_err(|error| format!("can't resolve {}: {error}", backups.display()))?;
  if config.starts_with(&store) || store.starts_with(&config) {
    return Err(format!(
      "backup directory {} overlaps the active config {}",
      store.display(),
      config.display()
    ));
  }
  Ok(())
}

/// Excludes pruning while a switch is copying its source.
fn lock_backups(backups: &Path) -> Result<Option<File>, String> {
  let file = match File::options()
    .read(true)
    .custom_flags(rustix::fs::OFlags::DIRECTORY.bits() as i32)
    .open(backups)
  {
    Ok(file) => file,
    Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
    Err(error) => return Err(format!("can't read {}: {error}", backups.display())),
  };
  rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive).map_err(
    |error| {
      format!(
        "can't lock {}; try again after the other command ends ({error})",
        backups.display()
      )
    },
  )?;
  Ok(Some(file))
}

/// Whether `dir` is one of the backups in `backups`.
fn is_backup(dir: &Path, backups: &Path) -> bool {
  let (Ok(dir), Ok(backups)) = (dir.canonicalize(), backups.canonicalize()) else {
    return false;
  };
  dir.parent() == Some(backups.as_path())
}

/// Completed backups, oldest first, including the numeric order within a second.
fn list(backups: &Path) -> Result<Vec<PathBuf>, String> {
  let collect = || -> std::io::Result<Vec<PathBuf>> {
    let entries = match std::fs::read_dir(backups) {
      Ok(entries) => entries,
      Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
      Err(error) => return Err(error),
    };
    let mut found = Vec::new();
    for entry in entries {
      let entry = entry?;
      let path = entry.path();
      if let Some(order) = backup_order(&path)
        && entry.file_type()?.is_dir()
      {
        found.push((order, path));
      }
    }
    found.sort_unstable_by_key(|(order, _)| *order);
    Ok(found.into_iter().map(|(_, path)| path).collect())
  };
  collect().map_err(|error| format!("can't read backups in {}: {error}", backups.display()))
}

/// Prune only names that `back_up` could have written.
fn backup_order(path: &Path) -> Option<(u32, u32, u64)> {
  let (date, rest) = path.file_name()?.to_str()?.split_once('-')?;
  let (time, suffix) = match rest.split_once('-') {
    None => (rest, 1),
    Some((time, digits)) => {
      let suffix = digits.parse::<u64>().ok()?;
      if suffix < 2 || digits.starts_with(['0', '+']) {
        return None;
      }
      (time, suffix)
    }
  };
  if date.len() != 8
    || time.len() != 6
    || !date.bytes().chain(time.bytes()).all(|b| b.is_ascii_digit())
  {
    return None;
  }
  let date = date.parse::<u32>().ok()?;
  let time = time.parse::<u32>().ok()?;
  let year = date / 10000;
  let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
  let days = match date / 100 % 100 {
    2 => {
      if leap {
        29
      } else {
        28
      }
    }
    4 | 6 | 9 | 11 => 30,
    1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
    _ => return None,
  };
  (year >= 1970
    && (1..=days).contains(&(date % 100))
    && time / 10000 < 24
    && time / 100 % 100 < 60
    && time % 100 < 60)
    .then_some((date, time, suffix))
}

/// `dir`, made absolute, if it isn't `config`, inside it or around it, and
/// with `crate_only`, if it is a config crate.
fn check_source(dir: &Path, config: &Path, crate_only: bool) -> Result<PathBuf, String> {
  let dir = dir
    .canonicalize()
    .map_err(|error| format!("can't read {}: {error}", dir.display()))?;
  if let Ok(config) = config.canonicalize()
    && (dir.starts_with(&config) || config.starts_with(&dir))
  {
    return Err(format!(
      "{} is the config directory, or inside it or around it",
      dir.display()
    ));
  }
  let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap_or_default();
  if crate_only && (!depends_on_crabshell(&manifest) || !dir.join("src/main.rs").is_file()) {
    return Err(format!(
      "{} isn't a Crabshell config: it needs a Cargo.toml that depends on crabshell, and a \
       src/main.rs",
      dir.display()
    ));
  }
  Ok(dir)
}

/// Whether a `Cargo.toml` names `crabshell` as a dependency. A line scan,
/// not a TOML parser: a key `crabshell` or a `[dependencies.crabshell]`
/// table.
pub(crate) fn depends_on_crabshell(manifest: &str) -> bool {
  manifest.lines().map(str::trim).any(|line| {
    line == "[dependencies.crabshell]"
      || line
        .strip_prefix("crabshell")
        .is_some_and(|rest| rest.trim_start().starts_with(['=', '.']))
  })
}

/// The running `crabshell run` and a connection to it, found by its control
/// socket's name, `control-<pid>.sock`: the one on this session's display,
/// else any, as from an SSH login. A socket left by one that died refuses
/// the connection and is skipped.
fn supervisor() -> Option<(u32, UnixStream)> {
  let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
  let dir = runtime.join("crabshell");
  let mut pids: Vec<u32> = sorted_names(&dir)
    .ok()?
    .iter()
    .filter_map(|name| {
      let pid = name.to_str()?.strip_prefix("control-")?;
      pid.strip_suffix(".sock")?.parse().ok()
    })
    .collect();
  // Compared as `crabshell ipc` finds a shell, so a path and a name match.
  let shell = |display: Option<&OsStr>| ipc::socket_path(Some(runtime.as_os_str()), display);
  let ours = shell(std::env::var_os("WAYLAND_DISPLAY").as_deref());
  pids.sort_by_cached_key(|&pid| shell(display_of(pid).as_deref()) != ours);
  pids.into_iter().find_map(|pid| {
    let socket = dir.join(format!("control-{pid}.sock"));
    Some((pid, UnixStream::connect(socket).ok()?))
  })
}

/// The `WAYLAND_DISPLAY` process `pid` was started with.
fn display_of(pid: u32) -> Option<OsString> {
  let environment = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
  environment
    .split(|&byte| byte == 0)
    .find_map(|variable| variable.strip_prefix(b"WAYLAND_DISPLAY="))
    .map(|display| OsStr::from_bytes(display).to_owned())
}

/// Asks the supervisor on `stream` to report the next build, and waits for
/// it to agree.
fn ask(mut stream: UnixStream) -> Result<UnixStream, String> {
  let failed = |error: std::io::Error| format!("can't ask `crabshell run`: {error}");
  stream.write_all(b"report-build\n").map_err(failed)?;
  stream.set_read_timeout(Some(ANSWER)).map_err(failed)?;
  let mut answer = [0; 8];
  match stream.read_exact(&mut answer) {
    Ok(()) if &answer == b"waiting\n" => Ok(stream),
    Ok(()) => Err(String::from(
      "`crabshell run` answered something unknown; nothing was switched",
    )),
    Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
      Err(format!(
        "`crabshell run` didn't answer within {} s: it is still building, or it is older than \
         this crabshell and needs restarting; nothing was switched",
        ANSWER.as_secs()
      ))
    }
    Err(error) if error.kind() == ErrorKind::UnexpectedEof => {
      Err(String::from("`crabshell run` ended; nothing was switched"))
    }
    Err(error) => Err(failed(error)),
  }
}

/// Waits on `stream` for the supervisor's report of the build, and says
/// how it went.
fn outcome(mut stream: UnixStream) -> Result<&'static str, String> {
  let failed = |error: std::io::Error| format!("can't hear from `crabshell run`: {error}");
  stream.set_read_timeout(Some(LIMIT)).map_err(failed)?;
  let mut said = String::new();
  match stream.read_to_string(&mut said) {
    Ok(_) => {}
    Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
      return Err(String::from(
        "`crabshell run` didn't finish within 20 minutes",
      ));
    }
    Err(error) => return Err(failed(error)),
  }
  let (word, details) = said.split_once('\n').unwrap_or((&said, ""));
  let details = details.trim_end();
  match word {
    "reloaded" => Ok("the shell runs it now"),
    "unchanged" => Ok("it built the program the shell runs already"),
    "failed" => Err(format!(
      "the new config didn't build: {details}\nthe shell you had runs on"
    )),
    "didnt-start" => Err(format!(
      "the new config built, but {details}; the shell you had runs on"
    )),
    "fell-back" => Err(format!(
      "the new config built, but its shell keeps crashing ({details}), so the last config \
       that worked runs instead"
    )),
    "" => Err(String::from("`crabshell run` ended")),
    _ => Err(format!("`crabshell run` said something unknown: {word}")),
  }
}

/// Copies `config` to a new directory under `backups`, named for the time,
/// and checks the copy. `None` when there is no config to back up.
fn back_up(config: &Path, backups: &Path) -> Result<Option<PathBuf>, String> {
  if !config.is_dir() {
    return Ok(None);
  }
  let seconds = SystemTime::now()
    .duration_since(SystemTime::UNIX_EPOCH)
    .map_or(0, |since| since.as_secs());
  let name = stamp(seconds);
  let mut next = list(backups)?
    .iter()
    .rev()
    .find(|path| {
      path
        .file_name()
        .is_some_and(|file| file.to_string_lossy().starts_with(&name))
    })
    .and_then(|path| backup_order(path))
    .map_or(1, |(_, _, suffix)| suffix.saturating_add(1));
  let done = loop {
    let path = if next == 1 {
      backups.join(&name)
    } else {
      backups.join(format!("{name}-{next}"))
    };
    match path.symlink_metadata() {
      Err(error) if error.kind() == ErrorKind::NotFound => break path,
      Err(error) => return Err(format!("can't read {}: {error}", path.display())),
      Ok(_) => {
        next = next
          .checked_add(1)
          .ok_or("too many backups in one second")?
      }
    }
  };
  // Renamed once checked, so a half-made backup is never the newest.
  let partial = backups.join(format!("{name}.partial"));
  let _ = std::fs::remove_dir_all(&partial);
  let checked =
    copy_tree(config, &partial, true, None).and_then(|()| same_tree(config, &partial, true));
  match checked {
    Ok(true) => {}
    Ok(false) => {
      let _ = std::fs::remove_dir_all(&partial);
      return Err(format!(
        "the backup of {} didn't match it; it changed while copied, so nothing was switched",
        config.display()
      ));
    }
    Err(error) => {
      let _ = std::fs::remove_dir_all(&partial);
      return Err(format!(
        "can't back up {} to {}: {error}",
        config.display(),
        partial.display()
      ));
    }
  }
  std::fs::rename(&partial, &done)
    .map_err(|error| format!("can't name the backup {}: {error}", done.display()))?;
  Ok(Some(done))
}

/// `YYYYMMDD-HHMMSS` in UTC for `seconds` since 1970, from Howard
/// Hinnant's `civil_from_days`.
pub(crate) fn stamp(seconds: u64) -> String {
  let days = i64::try_from(seconds / 86_400).unwrap_or(0) + 719_468;
  let (era, day_of_era) = (days.div_euclid(146_097), days.rem_euclid(146_097));
  let year_of_era =
    (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
  let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
  let shifted_month = (5 * day_of_year + 2) / 153;
  let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
  let month = if shifted_month < 10 {
    shifted_month + 3
  } else {
    shifted_month - 9
  };
  let year = year_of_era + era * 400 + i64::from(month <= 2);
  let time = seconds % 86_400;
  format!(
    "{year:04}{month:02}{day:02}-{:02}{:02}{:02}",
    time / 3600,
    time % 3600 / 60,
    time % 60
  )
}

/// Whether a top-level entry stays out of copies: `KEPT`, and a switch's
/// own staging.
fn skipped(name: &OsStr) -> bool {
  KEPT
    .iter()
    .chain(&[STAGED, PARKED])
    .any(|kept| name == *kept)
}

/// Copies the tree at `from` to a new directory `to`, symlinks as
/// symlinks, leaving out [`skipped`] entries at the top, and with `only`,
/// any top entry it doesn't name.
fn copy_tree(from: &Path, to: &Path, top: bool, only: Option<&[OsString]>) -> std::io::Result<()> {
  std::fs::create_dir(to)?;
  for entry in std::fs::read_dir(from)? {
    let entry = entry?;
    let name = entry.file_name();
    if top && (skipped(&name) || only.is_some_and(|only| !only.contains(&name))) {
      continue;
    }
    let (path, copy) = (entry.path(), to.join(&name));
    let kind = entry.file_type()?;
    if kind.is_dir() {
      copy_tree(&path, &copy, false, None)?;
    } else if kind.is_symlink() {
      std::os::unix::fs::symlink(std::fs::read_link(&path)?, &copy)?;
    } else if kind.is_file() {
      std::fs::copy(&path, &copy)?;
    } else {
      return Err(std::io::Error::other(format!(
        "{} isn't a file, directory or symlink",
        path.display()
      )));
    }
  }
  Ok(())
}

/// Whether the trees at `original` and `copy` hold the same entries, but
/// for [`skipped`] ones at the original's top. It reads files a piece at a
/// time, as a config can hold gigabytes of wallpapers.
pub(crate) fn same_tree(original: &Path, copy: &Path, top: bool) -> std::io::Result<bool> {
  let mut names = sorted_names(original)?;
  names.retain(|name| !top || !skipped(name));
  if names != sorted_names(copy)? {
    return Ok(false);
  }
  for name in names {
    let (a, b) = (original.join(&name), copy.join(&name));
    let (kind, copied) = (
      a.symlink_metadata()?.file_type(),
      b.symlink_metadata()?.file_type(),
    );
    let same = kind == copied
      && if kind.is_dir() {
        same_tree(&a, &b, false)?
      } else if kind.is_symlink() {
        std::fs::read_link(&a)? == std::fs::read_link(&b)?
      } else {
        // Opening a pipe would block.
        kind.is_file() && same_file(&a, &b)?
      };
    if !same {
      return Ok(false);
    }
  }
  Ok(true)
}

fn same_file(a: &Path, b: &Path) -> std::io::Result<bool> {
  let open = |path| File::open(path).map(|file| BufReader::with_capacity(64 * 1024, file));
  let (mut a, mut b) = (open(a)?, open(b)?);
  loop {
    let (left, right) = (a.fill_buf()?, b.fill_buf()?);
    let both = left.len().min(right.len());
    if both == 0 {
      return Ok(left.len() == right.len());
    }
    if left[..both] != right[..both] {
      return Ok(false);
    }
    a.consume(both);
    b.consume(both);
  }
}

/// Makes `config` hold what `source` holds, but for [`KEPT`] entries and,
/// with `only`, top entries it doesn't name. The new config is copied in
/// beside the old first, then each entry is renamed into place, `src` and
/// `Cargo.toml` last: the supervisor builds 300 ms after its last change to
/// them, by when the rest has arrived. When a rename fails, the old entries
/// go back.
fn put_in_place(source: &Path, config: &Path, only: Option<&[OsString]>) -> std::io::Result<()> {
  std::fs::create_dir_all(config)?;
  let (staged, parked) = (config.join(STAGED), config.join(PARKED));
  // Left by a switch that was stopped halfway.
  for dir in [&staged, &parked] {
    if dir.symlink_metadata().is_ok() {
      std::fs::remove_dir_all(dir)?;
    }
  }
  copy_tree(source, &staged, true, only)?;
  std::fs::create_dir(&parked)?;
  let mut placed = Vec::new();
  if let Err(error) = swap(config, &staged, &parked, &mut placed) {
    return Err(match put_back(config, &staged, &parked, &placed) {
      Ok(()) => error,
      Err(undoing) => std::io::Error::other(format!(
        "{error}, and putting the old config back failed: {undoing}"
      )),
    });
  }
  std::fs::remove_dir(&staged)?;
  std::fs::remove_dir_all(&parked)
}

/// Parks each entry of `config` that `staged` replaces or lacks, and
/// renames the staged ones into place, adding each to `placed`.
fn swap(
  config: &Path,
  staged: &Path,
  parked: &Path,
  placed: &mut Vec<OsString>,
) -> std::io::Result<()> {
  for entry in std::fs::read_dir(config)? {
    let name = entry?.file_name();
    if !skipped(&name) && staged.join(&name).symlink_metadata().is_err() {
      std::fs::rename(config.join(&name), parked.join(&name))?;
    }
  }
  let mut names = sorted_names(staged)?;
  names.sort_by_key(|name| (name == "src", name == "Cargo.toml"));
  for name in names {
    if config.join(&name).symlink_metadata().is_ok() {
      std::fs::rename(config.join(&name), parked.join(&name))?;
    }
    std::fs::rename(staged.join(&name), config.join(&name))?;
    placed.push(name);
  }
  Ok(())
}

/// Undoes a [`swap`] that stopped partway: every entry that can go back
/// does, and the first that can't is the error. Those stay in `parked` until
/// the next switch, and in the backup.
pub(crate) fn put_back(
  config: &Path,
  staged: &Path,
  parked: &Path,
  placed: &[OsString],
) -> std::io::Result<()> {
  let mut result = Ok(());
  for name in placed {
    result = result.and(std::fs::rename(config.join(name), staged.join(name)));
  }
  for name in sorted_names(parked)? {
    result = result.and(std::fs::rename(parked.join(&name), config.join(&name)));
  }
  result?;
  std::fs::remove_dir(parked)?;
  std::fs::remove_dir_all(staged)
}

/// The names in `dir`, sorted.
fn sorted_names(dir: &Path) -> std::io::Result<Vec<OsString>> {
  let mut names = std::fs::read_dir(dir)?
    .map(|entry| entry.map(|entry| entry.file_name()))
    .collect::<Result<Vec<_>, _>>()?;
  names.sort();
  Ok(names)
}

/// The top entries of the config crate at `dir`, a canonical path, that
/// its build reads: [`BUILT`], and those a `path = "..."` or `build = "..."`
/// in its `Cargo.toml` or a plain string in an `include_bytes!` or
/// `include_str!` under `src` names.
fn built_from(dir: &Path) -> Vec<OsString> {
  let mut named: Vec<PathBuf> = Vec::new();
  let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap_or_default();
  for key in ["path", "build"] {
    named.extend(strings_after(&manifest, key, '=').map(|path| dir.join(path)));
  }
  // Symlinks aren't followed, so a loop can't keep the walk going.
  let mut dirs = vec![dir.join("src")];
  while let Some(at) = dirs.pop() {
    for entry in std::fs::read_dir(&at).into_iter().flatten().flatten() {
      let (path, kind) = (entry.path(), entry.file_type());
      if kind.as_ref().is_ok_and(std::fs::FileType::is_dir) {
        dirs.push(path);
      } else if path.extension() == Some(OsStr::new("rs"))
        && let Ok(text) = std::fs::read_to_string(&path)
      {
        for include in ["include_bytes!", "include_str!"] {
          named.extend(strings_after(&text, include, '(').map(|file| at.join(file)));
        }
      }
    }
  }
  let mut names: Vec<OsString> = BUILT.iter().map(OsString::from).collect();
  for path in named {
    // Canonical, so `..` is resolved; one outside `dir` isn't copied.
    let top = path.canonicalize().ok().and_then(|path| {
      let inside = path.strip_prefix(dir).ok()?;
      inside
        .components()
        .next()
        .map(|top| top.as_os_str().to_owned())
    });
    if let Some(top) = top.filter(|top| !names.contains(top)) {
      names.push(top);
    }
  }
  names
}

/// Each string literal in `text` that follows `word`, spaces and `then`,
/// as in `path = "x"` or `include_bytes!("x")`. A line scan, not a parser.
fn strings_after<'a>(text: &'a str, word: &'a str, then: char) -> impl Iterator<Item = &'a str> {
  text.match_indices(word).filter_map(move |(at, _)| {
    let rest = text[at + word.len()..].trim_start();
    let rest = rest.strip_prefix(then)?.trim_start().strip_prefix('"')?;
    rest.split_once('"').map(|(found, _)| found)
  })
}
