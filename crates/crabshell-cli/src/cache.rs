//! Content-hashed binary cache for built configs, kept in
//! `$XDG_CACHE_HOME/crabshell/bins/<sha256>/<program>`. Switching back to a
//! config already built (with `crabshell use`, `--restore`, or a revert)
//! reuses the cached binary instead of running Cargo again. Soundness is
//! verified on `store` against rustc's own `.d` dep-info files: if compilation
//! read any file outside the hashed inputs (or the config has a build script,
//! a path dependency, or no `Cargo.lock`), nothing is stored.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use crate::build::PROFILE;
use crate::{log, watch};

/// Cache layout tag included in every key; bump if key inputs change.
const FORMAT_VERSION: &[u8] = b"crabshell-bin-cache-v2";

/// Default number of cached config binaries kept in `bins/`.
pub(crate) const DEFAULT_MAX_ENTRIES: usize = 6;

/// Environment variable overriding the number of cached binaries (`0` disables).
const MAX_ENV: &str = "CRABSHELL_BIN_CACHE_MAX";

/// A cached executable and its content hash.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Cached {
  pub(crate) program: PathBuf,
  pub(crate) key: String,
}

struct Key {
  hex: String,
  hashed_files: HashSet<PathBuf>,
  canon: PathBuf,
}

/// Where cached binaries live beside `target`: `$XDG_CACHE_HOME/crabshell/bins`.
pub(crate) fn bins_dir(target: &Path) -> PathBuf {
  target.with_file_name("bins")
}

/// Configured maximum number of cached binaries (`0` disables the cache).
pub(crate) fn max_entries() -> usize {
  match std::env::var_os(MAX_ENV) {
    None => DEFAULT_MAX_ENTRIES,
    Some(value) => match value.to_str().and_then(|text| text.parse::<usize>().ok()) {
      Some(limit) => limit,
      None => {
        log(&format!(
          "warning: {MAX_ENV} takes a whole number, using {DEFAULT_MAX_ENTRIES}"
        ));
        DEFAULT_MAX_ENTRIES
      }
    },
  }
}

/// Looks up a cached binary for `config` beside `target`. Without one, the
/// error is the key to [`store`] what is built from these files under, if
/// they can be cached.
pub(crate) fn lookup(config: &Path, target: &Path) -> Result<Cached, Option<String>> {
  let limit = max_entries();
  if limit == 0 {
    return Err(None);
  }
  let computed = compute_key(config).ok_or(None)?;
  let dir = bins_dir(target);
  let entry = dir.join(&computed.hex);
  let Some(program) = find_executable(&entry) else {
    return Err(Some(computed.hex));
  };
  let _ = File::open(&entry).and_then(|dir| dir.set_modified(SystemTime::now()));
  prune(&dir, limit);
  Ok(Cached {
    program,
    key: computed.hex,
  })
}

/// Stores `program` in `bins/` beside `target` once every file named in
/// `<program>.d` and `dep_files` is verified to be in the hashed config tree.
/// `built_from` is the key [`lookup`] gave before the build: if the files were
/// edited while it ran, `program` isn't theirs and nothing is stored. It is
/// `None` when there was no key yet, as before cargo wrote a `Cargo.lock`.
/// When `deferred` is true (saving an outgoing build before `crabshell use`
/// swaps files), refuses if any input is newer than `program` and skips
/// pruning until the incoming build's lookup/store runs so we never evict the
/// theme being switched to.
pub(crate) fn store(
  config: &Path,
  target: &Path,
  program: &Path,
  dep_files: &[PathBuf],
  built_from: Option<&str>,
  deferred: bool,
) -> Option<String> {
  let limit = max_entries();
  if limit == 0 {
    return None;
  }
  let computed = compute_key(config)?;
  if built_from.is_some_and(|key| key != computed.hex)
    || !verify_deps(&computed, program, dep_files, deferred)
  {
    return None;
  }
  let name = program.file_name()?;
  let dir = bins_dir(target);
  let entry = dir.join(&computed.hex);
  if entry.join(name).is_file() {
    let _ = File::open(&entry).and_then(|d| d.set_modified(SystemTime::now()));
    if !deferred {
      prune(&dir, limit);
    }
    return Some(computed.hex);
  }
  if let Err(error) = write_entry(&dir, &entry, program, name) {
    log(&format!("can't cache built binary: {error}"));
    return None;
  }
  if !deferred {
    prune(&dir, limit);
  }
  Some(computed.hex)
}

fn write_entry(dir: &Path, entry: &Path, program: &Path, name: &OsStr) -> std::io::Result<()> {
  static SEQ: AtomicU64 = AtomicU64::new(0);
  std::fs::DirBuilder::new()
    .recursive(true)
    .mode(0o700)
    .create(dir)?;
  if let Ok(meta) = std::fs::symlink_metadata(dir)
    && meta.is_dir()
    && meta.permissions().mode() & 0o077 != 0
  {
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
  }
  let seq = SEQ.fetch_add(1, Ordering::Relaxed);
  let tmp = dir.join(format!(".tmp-{}-{seq}", std::process::id()));
  let _ = std::fs::remove_dir_all(&tmp);
  std::fs::DirBuilder::new().mode(0o700).create(&tmp)?;
  let dst = tmp.join(name);
  let copied = std::fs::copy(program, &dst).and_then(|_| {
    // Owner read + execute only so nothing accidentally mutates a cached binary.
    std::fs::set_permissions(&dst, std::fs::Permissions::from_mode(0o500))
  });
  if let Err(error) = copied {
    let _ = std::fs::remove_dir_all(&tmp);
    return Err(error);
  }
  // Keep the source binary's metadata stamp so a `last-good.stamp` written from
  // `target/debug/<bin>` matches this cached copy in O(1) without a key file.
  if let Some(stamp) = crate::supervise::file_stamp(program) {
    let _ = std::fs::write(tmp.join(".stamp"), stamp);
  }
  if let Err(error) = std::fs::rename(&tmp, entry) {
    let _ = std::fs::remove_dir_all(&tmp);
    if !entry.join(name).is_file() {
      return Err(error);
    }
  }
  Ok(())
}

/// Removes orphaned `.tmp-*` staging directories left by dead processes and
/// evicts the oldest cache entries in `dir` past `limit`.
pub(crate) fn prune(dir: &Path, limit: usize) {
  let Ok(entries) = std::fs::read_dir(dir) else {
    return;
  };
  let mut kept: Vec<(SystemTime, PathBuf)> = Vec::new();
  for entry in entries.flatten() {
    let name = entry.file_name();
    let Some(text) = name.to_str() else {
      continue;
    };
    if let Some((pid_str, _)) = text.strip_prefix(".tmp-").and_then(|s| s.split_once('-'))
      && let Ok(pid) = pid_str.parse::<u32>()
      && !Path::new(&format!("/proc/{pid}")).exists()
    {
      let _ = std::fs::remove_dir_all(entry.path());
      continue;
    }
    if is_cache_key(text)
      && let Ok(data) = entry.metadata()
      && data.is_dir()
    {
      kept.push((
        data.modified().unwrap_or(SystemTime::UNIX_EPOCH),
        entry.path(),
      ));
    }
  }
  if kept.len() <= limit {
    return;
  }
  kept.sort_by_key(|(changed, _)| std::cmp::Reverse(*changed));
  for (_, old) in kept.into_iter().skip(limit) {
    let _ = std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o700));
    let _ = std::fs::remove_dir_all(&old);
  }
}

fn is_cache_key(name: &str) -> bool {
  name.len() == 64
    && name
      .bytes()
      .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn find_executable(entry: &Path) -> Option<PathBuf> {
  let mut found = None;
  for item in std::fs::read_dir(entry).ok()?.flatten() {
    let meta = item.metadata().ok()?;
    if meta.is_file() && meta.permissions().mode() & 0o100 != 0 {
      if found.is_some() {
        return None;
      }
      found = Some(item.path());
    }
  }
  found
}

/// Computes the hex content hash of `config`'s build inputs, or `None` if the
/// config cannot be safely cached.
#[cfg(test)]
pub(crate) fn key(config: &Path) -> Option<String> {
  compute_key(config).map(|k| k.hex)
}

fn compute_key(config: &Path) -> Option<Key> {
  let manifest_path = config.join("Cargo.toml");
  let lock_path = config.join("Cargo.lock");
  if !manifest_path.is_file() || !lock_path.is_file() {
    return None;
  }
  let canon = config.canonicalize().ok()?;
  let manifest = std::fs::read_to_string(&manifest_path).ok()?;
  let lock = std::fs::read_to_string(&lock_path).ok()?;
  let internal_tops = scan_manifest_and_lock(&canon, &manifest, &lock)?;
  let rustc_version = rustc_version(&canon)?;

  let mut hasher = Sha256::new();
  hasher.field(FORMAT_VERSION);
  hasher.field(canon.as_os_str().as_bytes());
  hasher.field(&rustc_version);
  for setting in PROFILE {
    hasher.field(setting.as_bytes());
  }
  hash_build_env(&mut hasher);
  if !hash_external_cargo_configs(&canon, &mut hasher) {
    return None;
  }

  let mut tops: Vec<OsString> = [
    ".cargo",
    "Cargo.lock",
    "Cargo.toml",
    "rust-toolchain",
    "rust-toolchain.toml",
    "src",
  ]
  .into_iter()
  .map(OsString::from)
  .collect();
  for top in internal_tops {
    if !tops.contains(&top) {
      tops.push(top);
    }
  }
  tops.sort();

  let mut hashed_files = HashSet::new();
  let mut has_includes = false;
  let mut env_vars = Vec::new();
  for top in tops {
    let path = canon.join(&top);
    if path.symlink_metadata().is_err() {
      continue;
    }
    let mut visited = HashSet::new();
    let scan_rs = top == OsStr::new("src") || path.join("Cargo.toml").is_file();
    if !hash_tree(
      &path,
      Path::new(&top),
      top == OsStr::new("src"),
      scan_rs,
      &mut visited,
      &mut hashed_files,
      &mut hasher,
      &mut env_vars,
      &mut has_includes,
    ) {
      return None;
    }
  }

  // Only hash `assets/` when source files use `include_bytes!`/`include_str!`/`include!`,
  // avoiding tens of MiB of runtime-only wallpapers on configs that don't embed them.
  if has_includes && canon.join("assets").symlink_metadata().is_ok() {
    let mut visited = HashSet::new();
    if !hash_tree(
      &canon.join("assets"),
      Path::new("assets"),
      false,
      false,
      &mut visited,
      &mut hashed_files,
      &mut hasher,
      &mut env_vars,
      &mut has_includes,
    ) {
      return None;
    }
  }

  env_vars.sort();
  env_vars.dedup();
  hasher.field(b"env-macros");
  for var in env_vars {
    hasher.field(var.as_bytes());
    match std::env::var_os(&var) {
      Some(value) => {
        hasher.field(b"1");
        hasher.field(value.as_bytes());
      }
      None => hasher.field(b"0"),
    }
  }

  Some(Key {
    hex: hasher.finish_hex(),
    hashed_files,
    canon,
  })
}

/// Verifies every file in `<program>.d` and `extra_deps` was hashed into `key`.
/// When `require_not_newer` is true, also checks no input file is newer than `program`.
fn verify_deps(key: &Key, program: &Path, extra_deps: &[PathBuf], require_not_newer: bool) -> bool {
  let bin_mtime = if require_not_newer {
    let Ok(mtime) = std::fs::metadata(program).and_then(|m| m.modified()) else {
      return false;
    };
    let not_newer = |p: &Path| {
      std::fs::metadata(p)
        .and_then(|m| m.modified())
        .is_ok_and(|t| t <= mtime)
    };
    if !not_newer(&key.canon.join("Cargo.toml")) || !not_newer(&key.canon.join("Cargo.lock")) {
      return false;
    }
    Some(mtime)
  } else {
    None
  };

  let mut primary = program.as_os_str().to_os_string();
  primary.push(".d");
  let primary = PathBuf::from(primary);
  let mut saw_any = false;
  for dep_file in std::iter::once(&primary).chain(extra_deps.iter().filter(|p| *p != &primary)) {
    let Some(paths) = parse_dep_info(dep_file) else {
      return false;
    };
    for dep in paths {
      let full = if dep.is_absolute() {
        dep
      } else {
        key.canon.join(dep)
      };
      let Ok(canon_dep) = full.canonicalize() else {
        return false;
      };
      if !key.hashed_files.contains(&canon_dep) {
        return false;
      }
      if let Some(limit) = bin_mtime
        && !std::fs::metadata(&canon_dep)
          .and_then(|m| m.modified())
          .is_ok_and(|t| t <= limit)
      {
        return false;
      }
      saw_any = true;
    }
  }
  saw_any
}

/// Parses a rustc/Cargo Make-format `.d` file and returns the dependency paths.
fn parse_dep_info(path: &Path) -> Option<Vec<PathBuf>> {
  let raw = std::fs::read_to_string(path).ok()?;
  let joined = raw.replace("\\\r\n", " ").replace("\\\n", " ");
  let mut deps = Vec::new();
  for line in joined.lines().map(str::trim) {
    if line.is_empty() || line.starts_with('#') {
      continue;
    }
    let mut escaped = false;
    let Some(colon) = line.char_indices().find_map(|(i, ch)| {
      if escaped {
        escaped = false;
        None
      } else if ch == '\\' {
        escaped = true;
        None
      } else {
        (ch == ':').then_some(i)
      }
    }) else {
      continue;
    };
    let mut cur = String::new();
    let mut chars = line[colon + 1..].chars();
    while let Some(ch) = chars.next() {
      if ch == '\\' {
        match chars.next() {
          Some(n @ (' ' | '\\' | ':' | '#' | '\t')) => cur.push(n),
          Some(n) => {
            cur.push('\\');
            cur.push(n);
          }
          None => cur.push('\\'),
        }
      } else if ch.is_whitespace() {
        if !cur.is_empty() {
          deps.push(PathBuf::from(std::mem::take(&mut cur)));
        }
      } else {
        cur.push(ch);
      }
    }
    if !cur.is_empty() {
      deps.push(PathBuf::from(cur));
    }
  }
  Some(deps)
}

/// The rustc `cargo` builds with: the one beside it, as rustup and distros
/// install them, else the one on `PATH`. A service that names only `CARGO`
/// may have another rustc on its `PATH`, or none.
pub(crate) fn rustc_beside(cargo: &Path) -> OsString {
  let beside = cargo.with_file_name("rustc");
  if cargo.is_absolute() && beside.is_file() {
    return beside.into_os_string();
  }
  OsString::from("rustc")
}

/// Asked from `config`, as cargo runs there, so a rustup override for that
/// directory counts.
fn rustc_version(config: &Path) -> Option<Vec<u8>> {
  let rustc =
    std::env::var_os("RUSTC").unwrap_or_else(|| rustc_beside(Path::new(&crate::build::cargo())));
  let out = Command::new(rustc)
    .current_dir(config)
    .arg("-Vv")
    .stdin(Stdio::null())
    .stderr(Stdio::null())
    .output()
    .ok()?;
  out.status.success().then_some(out.stdout)
}

fn hash_build_env(hasher: &mut Sha256) {
  let mut vars: Vec<(OsString, OsString)> = std::env::vars_os()
    .filter(|(k, _)| {
      k.to_str().is_some_and(|key| {
        matches!(
          key,
          "CARGO"
            | "RUSTFLAGS"
            | "CARGO_ENCODED_RUSTFLAGS"
            | "RUSTC"
            | "RUSTC_WRAPPER"
            | "RUSTC_WORKSPACE_WRAPPER"
            | "RUSTC_BOOTSTRAP"
        ) || key.starts_with("CARGO_BUILD_")
          || key.starts_with("CARGO_PROFILE_")
          || key.starts_with("CARGO_TARGET_")
          || key.starts_with("CARGO_PATCH_")
          || key.starts_with("CARGO_UNSTABLE_")
      })
    })
    .collect();
  vars.sort_by(|a, b| a.0.cmp(&b.0));
  hasher.field(b"build-env");
  for (k, v) in vars {
    hasher.field(k.as_bytes());
    hasher.field(v.as_bytes());
  }
}

fn hash_external_cargo_configs(canon_config: &Path, hasher: &mut Sha256) -> bool {
  let mut paths = Vec::new();
  let cargo_home = std::env::var_os("CARGO_HOME")
    .map(PathBuf::from)
    .filter(|p| p.is_absolute())
    .or_else(|| {
      std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .map(|home| home.join(".cargo"))
    });
  if let Some(home) = cargo_home {
    paths.push(home.join("config.toml"));
    paths.push(home.join("config"));
  }
  for ancestor in canon_config.ancestors().skip(1) {
    paths.push(ancestor.join(".cargo/config.toml"));
    paths.push(ancestor.join(".cargo/config"));
  }
  hasher.field(b"cargo-configs");
  for path in paths {
    if path.symlink_metadata().is_err() {
      continue;
    }
    hasher.field(path.as_os_str().as_bytes());
    if !hash_file(&path, hasher) {
      return false;
    }
  }
  true
}

/// Verifies `manifest` and `lock` have no build scripts, `[patch]`/`[replace]`,
/// or external `path` dependencies. Returns top-level directories under `canon`
/// for any internal `path` crates so they are hashed alongside `src/`.
fn scan_manifest_and_lock(canon: &Path, manifest: &str, lock: &str) -> Option<Vec<OsString>> {
  let mut internal_tops = Vec::new();
  let mut internal_crates = HashSet::new();
  let mut pending = vec![(canon.to_path_buf(), manifest.to_owned())];
  while let Some((dir, text)) = pending.pop() {
    let mut section = "";
    let mut build_disabled = false;
    for line in text.lines() {
      let trimmed = strip_toml_comment(line).trim();
      if trimmed.starts_with('[') {
        if trimmed.starts_with("[patch") || trimmed.starts_with("[replace") {
          return None;
        }
        section = trimmed;
        continue;
      }
      if section == "[package]"
        && let Some(rest) = trimmed.strip_prefix("build")
        && let Some(val) = rest.trim_start().strip_prefix('=')
      {
        if val.trim() == "false" {
          build_disabled = true;
        } else {
          return None;
        }
      }
      let dep_section = section.starts_with("[dependencies")
        || section.starts_with("[dev-dependencies")
        || section.starts_with("[build-dependencies")
        || section.starts_with("[workspace.dependencies")
        || section.starts_with("[target.");
      if dep_section {
        for (at, _) in trimmed.match_indices("path") {
          if at > 0 && is_ident(trimmed.as_bytes()[at - 1]) {
            continue;
          }
          let Some(rest) = trimmed[at + 4..].trim_start().strip_prefix('=') else {
            continue;
          };
          let (rel, _) = rest.trim_start().strip_prefix('"')?.split_once('"')?;
          let dep_dir = dir.join(rel).canonicalize().ok()?;
          let inside = dep_dir.strip_prefix(canon).ok()?;
          let top = inside.components().next()?.as_os_str().to_owned();
          if !internal_tops.contains(&top) {
            internal_tops.push(top);
          }
          if internal_crates.insert(dep_dir.clone()) {
            let sub = std::fs::read_to_string(dep_dir.join("Cargo.toml")).ok()?;
            pending.push((dep_dir, sub));
          }
        }
      }
    }
    if !build_disabled && dir.join("build.rs").symlink_metadata().is_ok() {
      return None;
    }
  }
  // In Cargo.lock, only the root package and local path deps lack `source =`.
  let sourceless = lock
    .split("[[package]]")
    .skip(1)
    .filter(|block| {
      !block
        .lines()
        .any(|l| l.trim_start().starts_with("source ="))
    })
    .count();
  if sourceless > 1 + internal_crates.len() {
    return None;
  }
  Some(internal_tops)
}

fn strip_toml_comment(line: &str) -> &str {
  let bytes = line.as_bytes();
  let mut i = 0;
  let mut quote = 0u8;
  while i < bytes.len() {
    let b = bytes[i];
    if quote != 0 {
      if quote == b'"' && b == b'\\' {
        i += 2;
        continue;
      }
      if b == quote {
        quote = 0;
      }
    } else if b == b'"' || b == b'\'' {
      quote = b;
    } else if b == b'#' {
      return &line[..i];
    }
    i += 1;
  }
  line
}

#[allow(clippy::too_many_arguments)]
fn hash_tree(
  path: &Path,
  rel: &Path,
  inside_src: bool,
  scan_rs: bool,
  visited: &mut HashSet<(u64, u64)>,
  hashed_files: &mut HashSet<PathBuf>,
  hasher: &mut Sha256,
  env_vars: &mut Vec<String>,
  has_includes: &mut bool,
) -> bool {
  let Ok(meta) = std::fs::metadata(path) else {
    return false;
  };
  if meta.is_dir() {
    if !visited.insert((meta.dev(), meta.ino())) {
      return false;
    }
    let Ok(read) = std::fs::read_dir(path) else {
      return false;
    };
    let mut children: Vec<OsString> = read.flatten().map(|e| e.file_name()).collect();
    children.sort();
    for name in children {
      if inside_src && !watch::relevant(&name) {
        continue;
      }
      if !hash_tree(
        &path.join(&name),
        &rel.join(&name),
        inside_src,
        scan_rs,
        visited,
        hashed_files,
        hasher,
        env_vars,
        has_includes,
      ) {
        return false;
      }
    }
    visited.remove(&(meta.dev(), meta.ino()));
    return true;
  }
  if !meta.is_file() {
    return false;
  }
  let Ok(canon_file) = path.canonicalize() else {
    return false;
  };
  hasher.field(b"file");
  hasher.field(rel.as_os_str().as_bytes());
  if !hash_file(path, hasher) {
    return false;
  }
  hashed_files.insert(canon_file);
  if scan_rs && path.extension() == Some(OsStr::new("rs")) {
    let Ok(text) = std::fs::read_to_string(path) else {
      return false;
    };
    if text.contains("include_bytes!") || text.contains("include_str!") || text.contains("include!")
    {
      *has_includes = true;
    }
    if !scan_env_macros(&text, env_vars) {
      return false;
    }
  }
  true
}

fn hash_file(path: &Path, hasher: &mut Sha256) -> bool {
  let Ok(mut file) = File::open(path) else {
    return false;
  };
  let Ok(meta) = file.metadata() else {
    return false;
  };
  hasher.update(&meta.len().to_le_bytes());
  let mut buf = [0_u8; 64 * 1024];
  let mut total = 0_u64;
  loop {
    match file.read(&mut buf) {
      Ok(0) => return total == meta.len(),
      Ok(n) => {
        total += n as u64;
        hasher.update(&buf[..n]);
      }
      Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
      Err(_) => return false,
    }
  }
}

/// Collects non-`CARGO_` variable names passed to `env!` / `option_env!`.
/// Returns `false` if a non-literal argument is used.
fn scan_env_macros(text: &str, env_vars: &mut Vec<String>) -> bool {
  for line in text.lines() {
    if line.trim_start().starts_with("//") {
      continue;
    }
    for name in ["option_env!", "env!"] {
      for (at, _) in line.match_indices(name) {
        if at > 0 && is_ident(line.as_bytes()[at - 1]) {
          continue;
        }
        let after = line[at + name.len()..].trim_start();
        let Some(inner) = after.strip_prefix(['(', '[', '{']) else {
          continue;
        };
        let Some((var, rest)) = inner
          .trim_start()
          .strip_prefix('"')
          .and_then(|s| s.split_once('"'))
        else {
          return false;
        };
        let rest = rest.trim_start();
        if var.contains('\\') || (!rest.is_empty() && !rest.starts_with([',', ')', ']', '}'])) {
          return false;
        }
        if !var.starts_with("CARGO_") {
          env_vars.push(var.to_owned());
        }
      }
    }
  }
  true
}

fn is_ident(b: u8) -> bool {
  b.is_ascii_alphanumeric() || b == b'_'
}

/// Minimal FIPS 180-4 SHA-256 hasher (no external crate needed).
pub(crate) struct Sha256 {
  state: [u32; 8],
  buf: [u8; 64],
  buf_len: usize,
  total_len: u64,
}

impl Sha256 {
  const INIT: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
  ];

  #[rustfmt::skip]
  const K: [u32; 64] = [
    0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5,
    0x3956_c25b, 0x59f1_11f1, 0x923f_82a4, 0xab1c_5ed5,
    0xd807_aa98, 0x1283_5b01, 0x2431_85be, 0x550c_7dc3,
    0x72be_5d74, 0x80de_b1fe, 0x9bdc_06a7, 0xc19b_f174,
    0xe49b_69c1, 0xefbe_4786, 0x0fc1_9dc6, 0x240c_a1cc,
    0x2de9_2c6f, 0x4a74_84aa, 0x5cb0_a9dc, 0x76f9_88da,
    0x983e_5152, 0xa831_c66d, 0xb003_27c8, 0xbf59_7fc7,
    0xc6e0_0bf3, 0xd5a7_9147, 0x06ca_6351, 0x1429_2967,
    0x27b7_0a85, 0x2e1b_2138, 0x4d2c_6dfc, 0x5338_0d13,
    0x650a_7354, 0x766a_0abb, 0x81c2_c92e, 0x9272_2c85,
    0xa2bf_e8a1, 0xa81a_664b, 0xc24b_8b70, 0xc76c_51a3,
    0xd192_e819, 0xd699_0624, 0xf40e_3585, 0x106a_a070,
    0x19a4_c116, 0x1e37_6c08, 0x2748_774c, 0x34b0_bcb5,
    0x391c_0cb3, 0x4ed8_aa4a, 0x5b9c_ca4f, 0x682e_6ff3,
    0x748f_82ee, 0x78a5_636f, 0x84c8_7814, 0x8cc7_0208,
    0x90be_fffa, 0xa450_6ceb, 0xbef9_a3f7, 0xc671_78f2,
  ];

  pub(crate) fn new() -> Self {
    Self {
      state: Self::INIT,
      buf: [0; 64],
      buf_len: 0,
      total_len: 0,
    }
  }

  fn field(&mut self, data: &[u8]) {
    self.update(&(data.len() as u64).to_le_bytes());
    self.update(data);
  }

  pub(crate) fn update(&mut self, mut data: &[u8]) {
    self.total_len += data.len() as u64;
    if self.buf_len > 0 {
      let take = (64 - self.buf_len).min(data.len());
      self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
      self.buf_len += take;
      data = &data[take..];
      if self.buf_len == 64 {
        let block = self.buf;
        self.compress(&block);
        self.buf_len = 0;
      }
    }
    while data.len() >= 64 {
      let block: [u8; 64] = data[..64].try_into().expect("64-byte chunk");
      self.compress(&block);
      data = &data[64..];
    }
    if !data.is_empty() {
      self.buf[..data.len()].copy_from_slice(data);
      self.buf_len = data.len();
    }
  }

  pub(crate) fn finish(mut self) -> [u8; 32] {
    let bits = self.total_len.wrapping_mul(8);
    self.update(&[0x80]);
    if self.buf_len > 56 {
      self.buf[self.buf_len..64].fill(0);
      let block = self.buf;
      self.compress(&block);
      self.buf_len = 0;
    }
    self.buf[self.buf_len..56].fill(0);
    self.buf[56..64].copy_from_slice(&bits.to_be_bytes());
    let block = self.buf;
    self.compress(&block);
    let mut out = [0u8; 32];
    for (i, word) in self.state.iter().enumerate() {
      out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
  }

  pub(crate) fn finish_hex(self) -> String {
    let digest = self.finish();
    let mut hex = String::with_capacity(64);
    for byte in digest {
      use std::fmt::Write;
      let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
  }

  fn compress(&mut self, block: &[u8; 64]) {
    let mut w = [0u32; 64];
    for (slot, chunk) in w.iter_mut().zip(block.as_chunks::<4>().0) {
      *slot = u32::from_be_bytes(*chunk);
    }
    for i in 16..64 {
      let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
      let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
      w[i] = w[i - 16]
        .wrapping_add(s0)
        .wrapping_add(w[i - 7])
        .wrapping_add(s1);
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
    for (&k, &word) in Self::K.iter().zip(&w) {
      let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
      let ch = (e & f) ^ ((!e) & g);
      let t1 = h
        .wrapping_add(s1)
        .wrapping_add(ch)
        .wrapping_add(k)
        .wrapping_add(word);
      let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
      let maj = (a & b) ^ (a & c) ^ (b & c);
      let t2 = s0.wrapping_add(maj);
      h = g;
      g = f;
      f = e;
      e = d.wrapping_add(t1);
      d = c;
      c = b;
      b = a;
      a = t1.wrapping_add(t2);
    }
    for (slot, delta) in self.state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
      *slot = slot.wrapping_add(delta);
    }
  }
}
