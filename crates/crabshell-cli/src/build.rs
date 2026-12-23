//! Building the config with cargo, and finding the shell it made.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::{cache, tidy};

/// The cargo to run: `CARGO` when set, as under `cargo run`, else the one
/// on `PATH`.
pub(crate) fn cargo() -> OsString {
  std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into())
}

/// What every build and check adds to the config's own profile, so a
/// config needs none: the config crate itself builds at `opt-level = 0`,
/// `codegen-units = 16`, and `debug = "line-tables-only"` so full rebuilds
/// stay fast, while dependencies build at `opt-level = "s"` with no debug
/// assertions or overflow checks, and the hot CPU rasterization,
/// image-decoding, and glyph crates build at `opt-level = 3` so pixel loops
/// keep SIMD auto-vectorization. Cargo lets these beat the same keys in the
/// config's `Cargo.toml`; a `[profile.dev.package.<name>]` there still wins
/// for that package.
pub(crate) const PROFILE: [&str; 20] = [
  "profile.dev.opt-level=0",
  "profile.dev.codegen-units=16",
  "profile.dev.debug=\"line-tables-only\"",
  "profile.dev.package.\"*\".opt-level=\"s\"",
  "profile.dev.package.\"*\".debug-assertions=false",
  "profile.dev.package.\"*\".overflow-checks=false",
  "profile.dev.package.\"*\".debug=\"line-tables-only\"",
  "profile.dev.package.\"tiny-skia\".opt-level=3",
  "profile.dev.package.\"tiny-skia-path\".opt-level=3",
  "profile.dev.package.\"png\".opt-level=3",
  "profile.dev.package.\"fdeflate\".opt-level=3",
  "profile.dev.package.\"flate2\".opt-level=3",
  "profile.dev.package.\"miniz_oxide\".opt-level=3",
  "profile.dev.package.\"zune-jpeg\".opt-level=3",
  "profile.dev.package.\"image-webp\".opt-level=3",
  "profile.dev.package.\"gif\".opt-level=3",
  "profile.dev.package.\"swash\".opt-level=3",
  "profile.dev.package.\"resvg\".opt-level=3",
  "profile.dev.package.\"crabshell-render\".opt-level=3",
  "profile.dev.package.\"vello_encoding\".opt-level=3",
];

/// `cargo <subcommand>` on the config in `config`, built into `target`
/// with [`PROFILE`]. It runs from the config's directory, so another
/// project's `.cargo/config.toml` or `rust-toolchain.toml` doesn't apply.
pub(crate) fn cargo_in(config: &Path, target: &Path, subcommand: &str) -> Command {
  let mut command = Command::new(cargo());
  command.current_dir(config);
  for setting in PROFILE {
    command.args(["--config", setting]);
  }
  command
    .args([subcommand, "--manifest-path"])
    .arg(config.join("Cargo.toml"))
    .env("CARGO_TARGET_DIR", target);
  command
}

/// The program a build made.
#[derive(Debug, PartialEq)]
pub(crate) struct Built {
  pub(crate) program: PathBuf,
  /// Nothing changed since the last build, so the program is the same.
  pub(crate) fresh: bool,
  /// Served from the content-hashed binary cache without invoking Cargo.
  pub(crate) cached: bool,
  /// Content hash of the config's build inputs, when stored or hit in `bins/`.
  pub(crate) key: Option<String>,
  /// The cache's key for the files cargo started from, which a later store
  /// checks: they may have been edited while it ran.
  pub(crate) built_from: Option<String>,
  /// Extra dep-info `.d` files produced for the config's own package (such as
  /// a sibling `lib.rs` artifact alongside the binary's `<program>.d`).
  pub(crate) dep_files: Vec<PathBuf>,
}

impl From<cache::Cached> for Built {
  fn from(hit: cache::Cached) -> Built {
    Built {
      program: hit.program,
      fresh: true,
      cached: true,
      key: Some(hit.key),
      built_from: None,
      dep_files: Vec::new(),
    }
  }
}

/// What cargo's JSON messages say about a build.
#[derive(Debug, PartialEq)]
pub(crate) struct Report {
  /// The compiler's warnings and errors, as it would print them.
  pub(crate) rendered: String,
  /// The first error's one-line message.
  pub(crate) first_error: Option<String>,
  /// The one program built.
  pub(crate) built: Result<Built, String>,
  /// Every file and directory the build made or found fresh, which
  /// [`tidy`](crate::tidy) keeps.
  pub(crate) used: Vec<PathBuf>,
}

/// Builds the config in `config` into `target`, then removes what no
/// current build uses from it. Reuses a matching cached binary when one
/// exists, and stores a new build in `bins/` when `store_cache` is true.
/// Cargo's progress goes to stderr as it runs, the compiler's messages once
/// it ends. An error is one line, short enough for a notification.
/// `compiling` is called at cargo's first message, once it has read and
/// written `Cargo.lock`.
pub(crate) fn build(
  config: &Path,
  target: &Path,
  store_cache: bool,
  compiling: impl FnOnce(),
) -> Result<Built, String> {
  match cache::lookup(config, target) {
    Ok(hit) => Ok(hit.into()),
    Err(key) => build_with_cargo(config, target, key, store_cache, compiling),
  }
}

/// Builds `config` into `target` through Cargo without consulting or writing
/// `bins/` (used when `preview`/`measure` build an external config in
/// `preview-target`).
fn build_uncached(config: &Path, target: &Path) -> Result<Built, String> {
  build_with_cargo(config, target, None, false, || {})
}

fn build_with_cargo(
  config: &Path,
  target: &Path,
  built_from: Option<String>,
  store_cache: bool,
  compiling: impl FnOnce(),
) -> Result<Built, String> {
  let mut child = spawn(config, target)?;
  let mut pipe = BufReader::new(child.stdout.take().expect("spawn piped cargo stdout"));
  let mut stdout = Vec::new();
  let read = pipe.read_until(b'\n', &mut stdout).and_then(|_| {
    compiling();
    pipe.read_to_end(&mut stdout)
  });
  drop(pipe);
  let status = child.wait();
  let status = read
    .and(status)
    .map_err(|error| format!("can't read how cargo ended: {error}"))?;
  let (built, used) = finish(config, target, status, &stdout, built_from, store_cache);
  tidy::tidy(target, tidy::Kind::Build, &used);
  tidy::warn_if_large(target);
  built
}

/// Starts `cargo build` for `config` into `target` with its JSON messages
/// piped on stdout, so the supervisor can keep running while it builds.
pub(crate) fn spawn(config: &Path, target: &Path) -> Result<std::process::Child, String> {
  cargo_in(config, target, "build")
    .arg("--message-format=json")
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::inherit())
    .spawn()
    .map_err(|error| format!("can't run cargo ({error}); is Rust installed?"))
}

/// Interprets a finished `cargo build` from its `status` and JSON `stdout`
/// and prints any compiler diagnostics. With `store_cache`, stores the program
/// in the binary cache if `built_from`, the key its files had before the
/// build, still holds and its `.d` dep-info verifies every input is hashed.
/// Also returns the files a good build used, for the caller to tidy `target`.
pub(crate) fn finish(
  config: &Path,
  target: &Path,
  status: std::process::ExitStatus,
  stdout: &[u8],
  built_from: Option<String>,
  store_cache: bool,
) -> (Result<Built, String>, Vec<PathBuf>) {
  let report = read(&String::from_utf8_lossy(stdout));
  // Not `eprint!`, which panics when stderr is closed.
  let _ = std::io::Write::write_all(&mut std::io::stderr(), report.rendered.as_bytes());
  if !status.success() {
    let problem = report
      .first_error
      .unwrap_or_else(|| String::from("cargo failed; its message is above"));
    return (Err(problem), Vec::new());
  }
  let mut built = match report.built {
    Ok(built) => built,
    Err(error) => return (Err(error), Vec::new()),
  };
  built.built_from = built_from;
  if store_cache && let Some(from) = &built.built_from {
    let deps = &built.dep_files;
    built.key = cache::store(config, target, &built.program, deps, Some(from), false);
  }
  (Ok(built), report.used)
}

/// Builds the config in `dir` for `preview` or `measure`: the user's own
/// config, in `config`, into `target`; any other into `apart`, so its
/// program never replaces the one `crabshell run` runs, which may have
/// the same name, and never evicts the user's cached binaries.
pub(crate) fn build_apart(
  dir: &Path,
  config: &Path,
  target: &Path,
  apart: &Path,
) -> Result<Built, String> {
  let same = dir.canonicalize().ok() == config.canonicalize().ok();
  let result = if same {
    build(dir, target, false, || {})
  } else {
    build_uncached(dir, apart)
  };
  result.map_err(|problem| format!("the config didn't build: {problem}"))
}

/// Reads cargo's JSON `messages`.
pub(crate) fn read(messages: &str) -> Report {
  let mut rendered = String::new();
  let mut first_error = None;
  let mut built = Vec::new();
  let mut used = Vec::new();
  let mut lib_deps: Vec<(String, PathBuf)> = Vec::new();
  for line in messages.lines() {
    let Ok(message) = serde_json::from_str::<serde_json::Value>(line) else {
      continue;
    };
    match message["reason"].as_str() {
      Some("compiler-message") => {
        let diagnostic = &message["message"];
        rendered.push_str(diagnostic["rendered"].as_str().unwrap_or_default());
        if diagnostic["level"] == "error" && first_error.is_none() {
          first_error = diagnostic["message"].as_str().map(String::from);
        }
      }
      // Libraries and build scripts have no `executable`.
      Some("compiler-artifact") => {
        let manifest = message["manifest_path"].as_str().map(String::from);
        let files = message["filenames"].as_array().into_iter().flatten();
        for file in files.filter_map(|file| file.as_str()).map(PathBuf::from) {
          if let Some(manifest) = &manifest
            && file.extension().is_some_and(|ext| ext == "rlib")
          {
            lib_deps.push((manifest.clone(), file.with_extension("d")));
          }
          used.push(file);
        }
        if let Some(path) = message["executable"].as_str() {
          built.push((
            manifest,
            Built {
              program: PathBuf::from(path),
              fresh: message["fresh"] == true,
              cached: false,
              key: None,
              built_from: None,
              dep_files: Vec::new(),
            },
          ));
        }
      }
      Some("build-script-executed") => {
        used.extend(message["out_dir"].as_str().map(PathBuf::from));
      }
      _ => {}
    }
  }
  let built = match built.len() {
    1 => {
      let (manifest, mut one) = built.remove(0);
      if let Some(config_dir) = manifest.as_deref().and_then(|m| Path::new(m).parent()) {
        for (art_manifest, dep) in lib_deps {
          if Path::new(&art_manifest).starts_with(config_dir) && dep.is_file() {
            one.dep_files.push(dep);
          }
        }
      }
      Ok(one)
    }
    0 => Err(String::from("the config built no program")),
    _ => Err(String::from(
      "the config builds more than one program; keep one, in src/main.rs",
    )),
  };
  Report {
    rendered,
    first_error,
    built,
    used,
  }
}
