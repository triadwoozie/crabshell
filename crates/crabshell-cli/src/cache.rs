//! Content-hashed binary cache for built configs, kept in
//! `$XDG_CACHE_HOME/crabshell/bins/<sha256>/<program>`. Switching back to a
//! config already built (with `crabshell use`, `--restore`, or a revert)
//! reuses the cached binary instead of running Cargo again. Any config whose
//! build inputs can't be verified to stay inside the config directory (such as
//! one with a `build.rs`, an external path dependency, or no `Cargo.lock`)
//! bypasses the cache.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use crate::build::PROFILE;
use crate::{log, watch};

/// Cache layout tag included in every key; bump if key inputs change.
const FORMAT_VERSION: &[u8] = b"crabshell-bin-cache-v1";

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

/// Looks up a cached binary for `config` beside `target`. Returns `None` on
/// miss, when caching is disabled, or when the config isn't safely cacheable.
pub(crate) fn lookup(config: &Path, target: &Path) -> Option<Cached> {
  if max_entries() == 0 {
    return None;
  }
  let key = key(config)?;
  let entry = bins_dir(target).join(&key);
  let program = find_executable(&entry)?;
  // Update mtime so LRU eviction keeps recently used configs.
  let _ = File::open(&entry).and_then(|dir| dir.set_modified(SystemTime::now()));
  Some(Cached { program, key })
}

/// Stores `program`, built from `config`, in the binary cache beside `target`
/// and prunes entries past the configured LRU limit. Returns the cache key
/// when stored or already present.
pub(crate) fn store(config: &Path, target: &Path, program: &Path) -> Option<String> {
  let limit = max_entries();
  if limit == 0 {
    return None;
  }
  let key = key(config)?;
  let name = program.file_name()?;
  let dir = bins_dir(target);
  let entry = dir.join(&key);
  if entry.join(name).is_file() {
    let _ = File::open(&entry).and_then(|d| d.set_modified(SystemTime::now()));
    prune(&dir, limit);
    return Some(key);
  }
  if let Err(error) = write_entry(&dir, &entry, program, name) {
    log(&format!("can't cache built binary: {error}"));
    return None;
  }
  prune(&dir, limit);
  Some(key)
}

fn write_entry(dir: &Path, entry: &Path, program: &Path, name: &OsStr) -> std::io::Result<()> {
  static SEQ: AtomicU64 = AtomicU64::new(0);
  std::fs::DirBuilder::new()
    .recursive(true)
    .mode(0o700)
    .create(dir)?;
  let seq = SEQ.fetch_add(1, Ordering::Relaxed);
  let tmp = dir.join(format!(".tmp-{}-{seq}", std::process::id()));
  let _ = std::fs::remove_dir_all(&tmp);
  std::fs::DirBuilder::new().mode(0o700).create(&tmp)?;
  let dst = tmp.join(name);
  let copied = std::fs::copy(program, &dst).and_then(|_| {
    // Read + execute only so nothing accidentally mutates a cached binary.
    std::fs::set_permissions(&dst, std::fs::Permissions::from_mode(0o555))
  });
  if let Err(error) = copied {
    let _ = std::fs::remove_dir_all(&tmp);
    return Err(error);
  }
  if let Err(error) = std::fs::rename(&tmp, entry) {
    let _ = std::fs::remove_dir_all(&tmp);
    if !entry.join(name).is_file() {
      return Err(error);
    }
  }
  Ok(())
}

/// Removes the oldest cache entries in `dir` past `limit`.
pub(crate) fn prune(dir: &Path, limit: usize) {
  let Ok(entries) = std::fs::read_dir(dir) else {
    return;
  };
  let mut kept: Vec<(SystemTime, PathBuf)> = entries
    .flatten()
    .filter_map(|entry| {
      let name = entry.file_name();
      let text = name.to_str()?;
      if !is_cache_key(text) {
        return None;
      }
      let data = entry.metadata().ok()?;
      if !data.is_dir() {
        return None;
      }
      let changed = data.modified().unwrap_or(SystemTime::UNIX_EPOCH);
      Some((changed, entry.path()))
    })
    .collect();
  if kept.len() <= limit {
    return;
  }
  kept.sort_by_key(|(changed, _)| std::cmp::Reverse(*changed));
  for (_, old) in kept.into_iter().skip(limit) {
    // Files inside are 0o555; make the directory writable before removal.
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
    if meta.is_file() && meta.permissions().mode() & 0o111 != 0 {
      if found.is_some() {
        return None;
      }
      found = Some(item.path());
    }
  }
  found
}

/// Computes the content hash of `config`'s build inputs, or `None` if the
/// config cannot be safely cached.
pub(crate) fn key(config: &Path) -> Option<String> {
  let manifest_path = config.join("Cargo.toml");
  let lock_path = config.join("Cargo.lock");
  if !manifest_path.is_file() || !lock_path.is_file() {
    return None;
  }
  let canon = config.canonicalize().ok()?;
  let manifest = std::fs::read_to_string(&manifest_path).ok()?;
  if has_build_script(&canon, &manifest) {
    return None;
  }
  let rustc_version = rustc_version()?;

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

  let mut extra_tops: Vec<OsString> = Vec::new();
  if !scan_manifest(&manifest, &canon, &canon, &mut extra_tops) {
    return None;
  }

  let mut initial_tops: Vec<OsString> = [
    "Cargo.toml",
    "Cargo.lock",
    ".cargo",
    "rust-toolchain",
    "rust-toolchain.toml",
    "src",
  ]
  .into_iter()
  .map(OsString::from)
  .collect();
  for top in extra_tops.drain(..) {
    if !initial_tops.contains(&top) {
      initial_tops.push(top);
    }
  }
  initial_tops.sort();

  let mut hashed_tops: HashSet<OsString> = HashSet::new();
  let mut has_includes = false;
  let mut env_vars: Vec<String> = Vec::new();
  let mut next_tops: Vec<OsString> = Vec::new();

  for top in initial_tops {
    let path = canon.join(&top);
    if path.symlink_metadata().is_err() {
      continue;
    }
    hashed_tops.insert(top.clone());
    let inside_src = top == OsStr::new("src");
    let mut visited = HashSet::new();
    if !hash_tree(
      &path,
      Path::new(&top),
      &canon,
      inside_src,
      &mut visited,
      &mut hasher,
      &mut next_tops,
      &mut env_vars,
      &mut has_includes,
    ) {
      return None;
    }
  }

  // Only hash `assets/` (and any other included top-level dirs) when source
  // files actually contain `include_bytes!`/`include_str!`/`include!`. That
  // avoids reading tens of MiB of runtime-only wallpapers when nothing embeds
  // them, while staying sound for configs using `include_bytes!(concat!(...))`.
  if has_includes {
    let assets = OsString::from("assets");
    if !next_tops.contains(&assets) {
      next_tops.push(assets);
    }
  }
  while !next_tops.is_empty() {
    let mut batch: Vec<OsString> = next_tops
      .drain(..)
      .filter(|top| !hashed_tops.contains(top))
      .collect();
    batch.sort();
    batch.dedup();
    for top in batch {
      let path = canon.join(&top);
      if path.symlink_metadata().is_err() {
        continue;
      }
      hashed_tops.insert(top.clone());
      let mut visited = HashSet::new();
      if !hash_tree(
        &path,
        Path::new(&top),
        &canon,
        false,
        &mut visited,
        &mut hasher,
        &mut next_tops,
        &mut env_vars,
        &mut has_includes,
      ) {
        return None;
      }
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

  Some(hasher.finish_hex())
}

fn rustc_version() -> Option<Vec<u8>> {
  let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| OsString::from("rustc"));
  let out = Command::new(rustc)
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
      let Some(key) = k.to_str() else {
        return false;
      };
      matches!(
        key,
        "CARGO"
          | "RUSTFLAGS"
          | "CARGO_ENCODED_RUSTFLAGS"
          | "RUSTC"
          | "RUSTC_WRAPPER"
          | "RUSTC_WORKSPACE_WRAPPER"
      ) || key.starts_with("CARGO_BUILD_")
        || key.starts_with("CARGO_PROFILE_")
        || key.starts_with("CARGO_TARGET_")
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

/// Whether `config` has a Cargo build script.
fn has_build_script(canon: &Path, manifest: &str) -> bool {
  let mut disabled = false;
  for line in manifest.lines() {
    let trimmed = line.split('#').next().unwrap_or("").trim();
    if let Some(rest) = trimmed.strip_prefix("build") {
      let rest = rest.trim_start();
      if let Some(value) = rest.strip_prefix('=') {
        let value = value.trim();
        if value == "false" {
          disabled = true;
        } else {
          return true;
        }
      }
    }
  }
  !disabled && canon.join("build.rs").symlink_metadata().is_ok()
}

/// Verifies every `path = "..."` in a `Cargo.toml` stays inside `canon_config`,
/// adding its top-level component to `extra_tops`.
fn scan_manifest(
  manifest: &str,
  manifest_dir: &Path,
  canon_config: &Path,
  extra_tops: &mut Vec<OsString>,
) -> bool {
  for line in manifest.lines() {
    let code = line.split('#').next().unwrap_or("");
    for (at, _) in code.match_indices("path") {
      if at > 0 && is_ident(code.as_bytes()[at - 1]) {
        continue;
      }
      let rest = code[at + 4..].trim_start();
      let Some(rest) = rest.strip_prefix('=') else {
        continue;
      };
      let rest = rest.trim_start();
      let Some(rest) = rest.strip_prefix('"') else {
        return false;
      };
      let Some((rel, _)) = rest.split_once('"') else {
        return false;
      };
      let Some(top) = contained_top(&manifest_dir.join(rel), canon_config) else {
        return false;
      };
      if !extra_tops.contains(&top) {
        extra_tops.push(top);
      }
    }
  }
  true
}

#[allow(clippy::too_many_arguments)]
fn hash_tree(
  path: &Path,
  rel: &Path,
  canon_config: &Path,
  inside_src: bool,
  visited: &mut HashSet<(u64, u64)>,
  hasher: &mut Sha256,
  extra_tops: &mut Vec<OsString>,
  env_vars: &mut Vec<String>,
  has_includes: &mut bool,
) -> bool {
  let Ok(meta) = std::fs::metadata(path) else {
    return false;
  };
  if meta.is_dir() {
    if !visited.insert((meta.dev(), meta.ino())) {
      // Symlink loop.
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
        canon_config,
        inside_src,
        visited,
        hasher,
        extra_tops,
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
  hasher.field(b"file");
  hasher.field(rel.as_os_str().as_bytes());
  if !hash_file(path, hasher) {
    return false;
  }
  if path.file_name() == Some(OsStr::new("Cargo.toml")) && rel != Path::new("Cargo.toml") {
    let Ok(text) = std::fs::read_to_string(path) else {
      return false;
    };
    let Some(dir) = path.parent() else {
      return false;
    };
    if has_build_script(dir, &text) || !scan_manifest(&text, dir, canon_config, extra_tops) {
      return false;
    }
  } else if path.extension() == Some(OsStr::new("rs")) {
    let Ok(text) = std::fs::read_to_string(path) else {
      return false;
    };
    let Some(dir) = path.parent() else {
      return false;
    };
    if !scan_rust_source(&text, dir, canon_config, extra_tops, env_vars, has_includes) {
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

/// Checks `include_bytes!`, `include_str!`, `include!`, `#[path = ...]`,
/// `env!`, and `option_env!` in Rust source so no external file or untracked
/// environment variable can make a cached binary stale.
fn scan_rust_source(
  text: &str,
  file_dir: &Path,
  canon_config: &Path,
  extra_tops: &mut Vec<OsString>,
  env_vars: &mut Vec<String>,
  has_includes: &mut bool,
) -> bool {
  let code = strip_line_comments(text);
  for macro_name in ["include_bytes!", "include_str!", "include!"] {
    for rest in macro_calls(&code, macro_name) {
      *has_includes = true;
      let Some((args, _)) = balanced_group(rest) else {
        return false;
      };
      if !check_include_args(args.trim(), file_dir, canon_config, extra_tops) {
        return false;
      }
    }
  }
  for macro_name in ["env!", "option_env!"] {
    for rest in macro_calls(&code, macro_name) {
      let Some((args, _)) = balanced_group(rest) else {
        return false;
      };
      let Some(var) = first_string_literal(args.trim()) else {
        return false;
      };
      if !var.starts_with("CARGO_") {
        env_vars.push(var.to_owned());
      }
    }
  }
  for (at, _) in code.match_indices("#[") {
    let rest = &code[at + 2..];
    let Some(end) = rest.find(']') else {
      continue;
    };
    let inner = rest[..end].trim();
    if let Some(after) = inner.strip_prefix("path") {
      let after = after.trim_start();
      if let Some(val) = after.strip_prefix('=') {
        let Some(rel) = first_string_literal(val.trim()) else {
          return false;
        };
        let Some(top) = contained_top(&file_dir.join(rel), canon_config) else {
          return false;
        };
        if !extra_tops.contains(&top) {
          extra_tops.push(top);
        }
      }
    }
  }
  true
}

fn check_include_args(
  args: &str,
  file_dir: &Path,
  canon_config: &Path,
  extra_tops: &mut Vec<OsString>,
) -> bool {
  // Plain string literal: `include_bytes!("../assets/font.ttf")`.
  if let Some(rel) = exact_string_literal(args) {
    let Some(top) = contained_top(&file_dir.join(rel), canon_config) else {
      return false;
    };
    if !extra_tops.contains(&top) {
      extra_tops.push(top);
    }
    return true;
  }
  // `concat!("prefix/", $var)` as used by desktop presets for wallpaper tables.
  if let Some(rest) = args.strip_prefix("concat!") {
    let Some((inner, trailing)) = balanced_group(rest.trim_start()) else {
      return false;
    };
    if !trailing.trim().is_empty() {
      return false;
    }
    return check_concat_path(inner.trim(), file_dir, canon_config, extra_tops);
  }
  false
}

fn check_concat_path(
  inner: &str,
  file_dir: &Path,
  canon_config: &Path,
  extra_tops: &mut Vec<OsString>,
) -> bool {
  let parts: Vec<&str> = inner
    .split(',')
    .map(str::trim)
    .filter(|p| !p.is_empty())
    .collect();
  if parts.is_empty() {
    return false;
  }
  let (base, rest) = if parts[0] == r#"env!("CARGO_MANIFEST_DIR")"# {
    (canon_config.to_path_buf(), &parts[1..])
  } else {
    (file_dir.to_path_buf(), parts.as_slice())
  };
  let Some(first) = rest.first().and_then(|p| exact_string_literal(p)) else {
    return false;
  };
  let first = first.trim_start_matches('/');
  if parts[0] != r#"env!("CARGO_MANIFEST_DIR")"# && rest[0].starts_with("\"/") {
    return false;
  }
  let mut joined = base.join(first);
  // Every subsequent part must be a macro variable (`$x`), identifier, or
  // string literal without `..`.
  for part in &rest[1..] {
    if let Some(lit) = exact_string_literal(part) {
      if lit.contains("..") {
        return false;
      }
      joined.push(lit.trim_start_matches('/'));
    } else if part.starts_with('$') && part.len() > 1 && part[1..].bytes().all(is_ident) {
      // Macro metavariable substituted from the same file; cannot escape if the
      // prefix directory itself is inside `canon_config`.
    } else {
      return false;
    }
  }
  let Some(top) = contained_top_normalized(&joined, canon_config) else {
    return false;
  };
  if !extra_tops.contains(&top) {
    extra_tops.push(top);
  }
  true
}

/// Strips `//` comments outside plain `"..."` string literals so comments don't
/// trigger false cache bypasses.
fn strip_line_comments(text: &str) -> String {
  let mut out = String::with_capacity(text.len());
  for line in text.lines() {
    let bytes = line.as_bytes();
    let mut i = 0;
    let mut in_string = false;
    while i < bytes.len() {
      if in_string {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
          out.push(bytes[i] as char);
          out.push(bytes[i + 1] as char);
          i += 2;
          continue;
        }
        if bytes[i] == b'"' {
          in_string = false;
        }
        out.push(bytes[i] as char);
        i += 1;
      } else if bytes[i] == b'"' {
        in_string = true;
        out.push('"');
        i += 1;
      } else if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
        break;
      } else {
        out.push(bytes[i] as char);
        i += 1;
      }
    }
    out.push('\n');
  }
  out
}

fn macro_calls<'a>(code: &'a str, name: &'a str) -> Vec<&'a str> {
  code
    .match_indices(name)
    .filter_map(|(at, _)| {
      if at > 0 && is_ident(code.as_bytes()[at - 1]) {
        return None;
      }
      Some(code[at + name.len()..].trim_start())
    })
    .collect()
}

fn balanced_group(s: &str) -> Option<(&str, &str)> {
  let bytes = s.as_bytes();
  let (open, close) = match *bytes.first()? {
    b'(' => (b'(', b')'),
    b'[' => (b'[', b']'),
    b'{' => (b'{', b'}'),
    _ => return None,
  };
  let mut depth = 0usize;
  let mut in_string = false;
  let mut i = 0;
  while i < bytes.len() {
    let b = bytes[i];
    if in_string {
      if b == b'\\' {
        i += 2;
        continue;
      }
      if b == b'"' {
        in_string = false;
      }
    } else if b == b'"' {
      in_string = true;
    } else if b == open {
      depth += 1;
    } else if b == close {
      depth -= 1;
      if depth == 0 {
        return Some((&s[1..i], &s[i + 1..]));
      }
    }
    i += 1;
  }
  None
}

fn exact_string_literal(s: &str) -> Option<&str> {
  let rest = s.strip_prefix('"')?;
  let end = find_string_end(rest)?;
  rest[end + 1..].trim().is_empty().then_some(&rest[..end])
}

fn first_string_literal(s: &str) -> Option<&str> {
  let rest = s.strip_prefix('"')?;
  let end = find_string_end(rest)?;
  let after = rest[end + 1..].trim_start();
  (after.is_empty() || after.starts_with(',')).then_some(&rest[..end])
}

fn find_string_end(s: &str) -> Option<usize> {
  let bytes = s.as_bytes();
  let mut i = 0;
  while i < bytes.len() {
    if bytes[i] == b'\\' {
      i += 2;
      continue;
    }
    if bytes[i] == b'"' {
      return Some(i);
    }
    i += 1;
  }
  None
}

fn is_ident(b: u8) -> bool {
  b.is_ascii_alphanumeric() || b == b'_'
}

/// Resolves `path` through canonicalize and returns its top-level entry under
/// `canon_config`, or `None` if it doesn't exist or escapes `canon_config`.
fn contained_top(path: &Path, canon_config: &Path) -> Option<OsString> {
  let canon = path.canonicalize().ok()?;
  let inside = canon.strip_prefix(canon_config).ok()?;
  inside.components().next().map(|c| c.as_os_str().to_owned())
}

/// Normalizes lexical `.`/`..` components of `path` (which may be a directory
/// prefix from `concat!`) and verifies it stays inside `canon_config`.
fn contained_top_normalized(path: &Path, canon_config: &Path) -> Option<OsString> {
  let mut norm = PathBuf::new();
  for comp in path.components() {
    match comp {
      Component::CurDir => {}
      Component::ParentDir => {
        if !norm.pop() {
          return None;
        }
      }
      other => norm.push(other),
    }
  }
  let inside = norm.strip_prefix(canon_config).ok()?;
  let top = inside.components().next()?.as_os_str().to_owned();
  // Also canonicalize the existing prefix so a symlink can't escape.
  let top_path = canon_config.join(&top);
  if top_path.symlink_metadata().is_ok() {
    let canon = top_path.canonicalize().ok()?;
    if !canon.starts_with(canon_config) {
      return None;
    }
  }
  Some(top)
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

  /// Hashes a length-prefixed field so adjacent fields can't collide.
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
