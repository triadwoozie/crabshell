//! Keeping the build cache small. Cargo keeps every artifact it ever
//! built, so each Crabshell release, toolchain update and config switched
//! in adds gigabytes. After each build and each check, what neither the
//! newest build nor the newest check uses is removed: other versions of
//! dependencies, other configs' programs, and their incremental caches.

use std::collections::{HashMap, HashSet};
use std::fs::{DirEntry, File};
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::log;

/// What used a cache: each kind's newest use is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
  Build,
  Check,
}

impl Kind {
  /// The file in the profile directory that lists what this kind used last.
  fn file(self) -> &'static str {
    match self {
      Kind::Build => ".crabshell-build",
      Kind::Check => ".crabshell-check",
    }
  }

  fn other(self) -> Kind {
    match self {
      Kind::Build => Kind::Check,
      Kind::Check => Kind::Build,
    }
  }
}

/// What a build used, by the names cargo and rustc give the entries of a
/// profile directory such as `target/debug`.
#[derive(Debug, Default, PartialEq)]
struct Keep {
  /// The 16-digit hashes in `deps/libfoo-<hash>.rlib`,
  /// `.fingerprint/foo-<hash>` and `build/foo-<hash>`.
  hashes: HashSet<String>,
  /// Crate names, for rustc's `incremental/<crate>-<id>`.
  crates: HashSet<String>,
  /// Files cargo copied to the profile directory itself, such as the
  /// program, by their name up to the first dot.
  top: HashSet<String>,
}

/// After a successful build or check into `target` that `used` the
/// files and directories its messages named, removes what no kept use
/// needs. It skips the cache while another cargo holds it, and removes
/// nothing until a build has said what it uses, so a check never takes
/// the program `crabshell run` runs.
pub(crate) fn tidy(target: &Path, kind: Kind, used: &[PathBuf]) {
  if let Some((profile, _lock)) = lock(target, used) {
    tidy_locked(&profile, kind, used);
  }
}

/// Runs [`tidy`] for a build and [`warn_if_large`] on a thread of their own,
/// so the reload doesn't wait for gigabytes to be removed and counted. The
/// lock is taken first: a build started meanwhile waits for it, rather than
/// have its new files removed.
pub(crate) fn tidy_behind(target: &Path, used: Vec<PathBuf>) {
  let locked = lock(target, &used);
  let target = target.to_owned();
  let spawned = std::thread::Builder::new().spawn(move || {
    if let Some((profile, _lock)) = locked {
      tidy_locked(&profile, Kind::Build, &used);
    }
    warn_if_large(&target);
  });
  if let Err(error) = spawned {
    log(&format!("can't tidy the build cache: {error}"));
  }
}

/// Cargo's lock on a profile directory. Unlocked by name: closing the file
/// isn't enough while a program another thread is starting has a copy of it,
/// which lasts until its exec.
pub(crate) struct Lock(pub(crate) File);

impl Drop for Lock {
  fn drop(&mut self) {
    let _ = rustix::fs::flock(&self.0, rustix::fs::FlockOperation::Unlock);
  }
}

/// The profile directory `used` is in and cargo's own lock on it. `None`
/// while another build or check holds that.
pub(crate) fn lock(target: &Path, used: &[PathBuf]) -> Option<(PathBuf, Lock)> {
  let profile = profile_dir(target, used)?;
  let locked = || -> std::io::Result<Option<Lock>> {
    let lock = File::options()
      .read(true)
      .write(true)
      .create(true)
      .truncate(false)
      .open(profile.join(".cargo-lock"))?;
    match rustix::fs::flock(&lock, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
      Ok(()) => Ok(Some(Lock(lock))),
      Err(rustix::io::Errno::WOULDBLOCK) => Ok(None),
      Err(error) => Err(error.into()),
    }
  };
  match locked() {
    Ok(lock) => lock.map(|lock| (profile, lock)),
    Err(error) => {
      log(&format!("can't tidy {}: {error}", profile.display()));
      None
    }
  }
}

/// Tidies `profile`, whose [`lock`] the caller holds.
fn tidy_locked(profile: &Path, kind: Kind, used: &[PathBuf]) {
  match tidy_profile(profile, kind, used) {
    Ok(0) => {}
    Ok(freed) => log(&format!(
      "removed {} MiB of builds nothing uses from {}",
      freed.div_ceil(1 << 20),
      profile.display()
    )),
    Err(error) => log(&format!("can't tidy {}: {error}", profile.display())),
  }
}

/// Reports how much space the target uses after a build or check.
pub(crate) fn warn_if_large(target: &Path) {
  const MIB: u64 = 1 << 20;
  const DEFAULT_LIMIT: u64 = 10 * 1024;
  const SETTING: &str = "CRABSHELL_CACHE_WARN_MIB";

  let limit = match std::env::var_os(SETTING) {
    None => DEFAULT_LIMIT,
    Some(value) => match value.to_str().and_then(|text| text.parse::<u64>().ok()) {
      Some(limit) => limit,
      None => {
        log(&format!(
          "warning: {SETTING} takes a whole number in MiB, using {DEFAULT_LIMIT}"
        ));
        DEFAULT_LIMIT
      }
    },
  };
  if limit == 0 {
    return;
  }
  let bytes = allocated_bytes(target);
  if bytes > limit.saturating_mul(MIB) {
    log(&format!(
      "warning: build cache {} uses {} MiB, above the {limit} MiB limit ({SETTING})",
      target.display(),
      bytes.div_ceil(MIB)
    ));
  }
}

/// Follow a relocated target, but never follow symlinks inside it.
fn allocated_bytes(target: &Path) -> u64 {
  let mut blocks = target.metadata().map_or(0, |data| data.blocks());
  let mut links = HashSet::new();
  // Finish each directory before opening another, even for deeply nested build output.
  let mut pending = vec![target.to_owned()];
  while let Some(dir) = pending.pop() {
    let Ok(entries) = std::fs::read_dir(dir) else {
      continue;
    };
    for entry in entries.flatten() {
      let Ok(data) = entry.metadata() else {
        continue;
      };
      if data.is_dir() {
        pending.push(entry.path());
      } else if data.nlink() > 1 && !links.insert((data.dev(), data.ino())) {
        // Cargo gives one artifact multiple names.
        continue;
      }
      blocks += data.blocks();
    }
  }
  blocks * 512
}

/// The profile directory, such as `target/debug`, that the build's
/// `deps` or `build` directory is in.
fn profile_dir(target: &Path, used: &[PathBuf]) -> Option<PathBuf> {
  used.iter().find_map(|path| {
    path
      .ancestors()
      .take_while(|dir| dir.starts_with(target) && *dir != target)
      .find(|dir| dir.ends_with("deps") || dir.ends_with("build"))
      .and_then(Path::parent)
      .filter(|profile| *profile != target)
      .map(Path::to_owned)
  })
}

fn tidy_profile(profile: &Path, kind: Kind, used: &[PathBuf]) -> std::io::Result<u64> {
  let mine = keep_from(profile, used);
  if mine.hashes.is_empty() {
    return Ok(0);
  }
  std::fs::write(profile.join(kind.file()), write_keep(&mine))?;
  let other = match std::fs::read_to_string(profile.join(kind.other().file())) {
    Ok(text) => read_keep(&text),
    // Without a build's list, the program `run` runs may be anywhere.
    Err(error) if error.kind() == ErrorKind::NotFound && kind == Kind::Check => return Ok(0),
    Err(error) if error.kind() == ErrorKind::NotFound => Keep::default(),
    Err(error) => return Err(error),
  };
  let keep = Keep {
    hashes: &mine.hashes | &other.hashes,
    crates: &mine.crates | &other.crates,
    top: &mine.top | &other.top,
  };
  Ok(remove_unkept(profile, &keep))
}

/// What `used`, the paths a build's messages named, keeps in `profile`.
fn keep_from(profile: &Path, used: &[PathBuf]) -> Keep {
  let mut keep = Keep::default();
  let mut add = |name: &str| {
    if let Some((name, hash)) = hashed(name) {
      keep.hashes.insert(hash.to_owned());
      keep.crates.insert(name.to_owned());
      if let Some(library) = name.strip_prefix("lib") {
        keep.crates.insert(library.to_owned());
      }
    }
  };
  for path in used {
    let Ok(inside) = path.strip_prefix(profile) else {
      continue;
    };
    let mut parts = inside.iter().map(|part| part.to_string_lossy());
    match (parts.next(), parts.next()) {
      (Some(dir), Some(name)) if dir == "deps" || dir == "build" => add(&name),
      (Some(name), None) => {
        keep.top.insert(stem(&name).to_owned());
        // Cargo hard-links the program from `deps`, where its hash is.
        if let Some(name) = same_file_in(&profile.join("deps"), path) {
          add(&name);
        }
      }
      _ => {}
    }
  }
  keep
}

/// Removes each entry of `profile` that `keep` doesn't keep, and returns
/// about how many bytes that freed.
fn remove_unkept(profile: &Path, keep: &Keep) -> u64 {
  let mut freed = 0;
  for dir in ["deps", ".fingerprint", "build"] {
    for entry in entries(&profile.join(dir)) {
      let name = entry.file_name();
      if hashed(&name.to_string_lossy()).is_some_and(|(_, hash)| !keep.hashes.contains(hash)) {
        freed += remove(&entry.path());
      }
    }
  }
  // rustc names these for the crate and an id of its own, so of each
  // crate kept, the two newest stay: the build's and the check's.
  let mut kept: HashMap<String, Vec<(SystemTime, PathBuf)>> = HashMap::new();
  for entry in entries(&profile.join("incremental")) {
    let name = entry.file_name().to_string_lossy().into_owned();
    let Some((krate, _)) = name.rsplit_once('-') else {
      continue;
    };
    if keep.crates.contains(krate) {
      let changed = entry.metadata().and_then(|data| data.modified());
      kept
        .entry(krate.to_owned())
        .or_default()
        .push((changed.unwrap_or(SystemTime::UNIX_EPOCH), entry.path()));
    } else {
      freed += remove(&entry.path());
    }
  }
  for mut dirs in kept.into_values() {
    dirs.sort_by_key(|(changed, _)| std::cmp::Reverse(*changed));
    for (_, dir) in dirs.into_iter().skip(2) {
      freed += remove(&dir);
    }
  }
  for entry in entries(profile) {
    let name = entry.file_name().to_string_lossy().into_owned();
    let file = entry.file_type().is_ok_and(|kind| kind.is_file());
    if file && !name.starts_with('.') && !keep.top.contains(stem(&name)) {
      freed += remove(&entry.path());
    }
  }
  freed
}

/// Removes `cache`, a target directory, when nothing has built in it for
/// `unused_for`, as a preview of another config leaves.
pub(crate) fn forget_unused(cache: &Path, unused_for: Duration) {
  let profile = cache.join("debug");
  let last_use = [Kind::Build.file(), Kind::Check.file(), "deps"]
    .into_iter()
    .filter_map(|name| std::fs::metadata(profile.join(name)).ok()?.modified().ok())
    .max();
  let Some(last_use) = last_use else {
    return;
  };
  if SystemTime::now()
    .duration_since(last_use)
    .is_ok_and(|age| age > unused_for)
  {
    let lock = File::options()
      .write(true)
      .create(true)
      .truncate(false)
      .open(profile.join(".cargo-lock"));
    let free = lock.is_ok_and(|lock| {
      rustix::fs::flock(&lock, rustix::fs::FlockOperation::NonBlockingLockExclusive).is_ok()
    });
    if free {
      let freed = remove(cache);
      log(&format!(
        "removed {}, unused for {} days: {} MiB",
        cache.display(),
        unused_for.as_secs() / 86_400,
        freed.div_ceil(1 << 20)
      ));
    }
  }
}

/// `name` as cargo names a unit's file or directory: what comes before
/// the first dot, split into a name and a 16-digit lowercase hex hash.
pub(crate) fn hashed(name: &str) -> Option<(&str, &str)> {
  let (name, hash) = stem(name).rsplit_once('-')?;
  let hex = |c: char| c.is_ascii_digit() || ('a'..='f').contains(&c);
  (hash.len() == 16 && hash.chars().all(hex)).then_some((name, hash))
}

/// `name` up to its first dot.
fn stem(name: &str) -> &str {
  name.split('.').next().unwrap_or(name)
}

/// The name of the file in `dir` that is `path`, by device and inode.
fn same_file_in(dir: &Path, path: &Path) -> Option<String> {
  let wanted = std::fs::metadata(path).ok()?;
  entries(dir)
    .into_iter()
    .find(|entry| {
      entry
        .metadata()
        .is_ok_and(|data| data.ino() == wanted.ino() && data.dev() == wanted.dev())
    })
    .map(|entry| entry.file_name().to_string_lossy().into_owned())
}

fn entries(dir: &Path) -> Vec<DirEntry> {
  std::fs::read_dir(dir)
    .map(|entries| entries.flatten().collect())
    .unwrap_or_default()
}

/// Removes `path`, never following a symlink, and returns about how many
/// bytes it held.
fn remove(path: &Path) -> u64 {
  let size = size(path);
  let removed = if path.is_symlink() || !path.is_dir() {
    std::fs::remove_file(path)
  } else {
    std::fs::remove_dir_all(path)
  };
  removed.map_or(0, |()| size)
}

pub(crate) fn size(path: &Path) -> u64 {
  let Ok(data) = path.symlink_metadata() else {
    return 0;
  };
  if data.is_dir() {
    entries(path).iter().map(|entry| size(&entry.path())).sum()
  } else {
    data.len()
  }
}

/// `keep` as lines: `h <hash>`, `c <crate>` and `t <top-level name>`.
fn write_keep(keep: &Keep) -> String {
  let mut lines: Vec<String> = keep
    .hashes
    .iter()
    .map(|hash| format!("h {hash}"))
    .chain(keep.crates.iter().map(|name| format!("c {name}")))
    .chain(keep.top.iter().map(|name| format!("t {name}")))
    .collect();
  lines.sort();
  lines.iter().map(|line| format!("{line}\n")).collect()
}

fn read_keep(text: &str) -> Keep {
  let mut keep = Keep::default();
  for line in text.lines() {
    match line.split_once(' ') {
      Some(("h", hash)) => keep.hashes.insert(hash.to_owned()),
      Some(("c", name)) => keep.crates.insert(name.to_owned()),
      Some(("t", name)) => keep.top.insert(name.to_owned()),
      _ => false,
    };
  }
  keep
}
