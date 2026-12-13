//! Building the config with cargo, and finding the shell it made.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::tidy;

/// The cargo to run: `CARGO` when set, as under `cargo run`, else the one
/// on `PATH`.
pub(crate) fn cargo() -> OsString {
  std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into())
}

/// What every build and check adds to the config's own profile, so a
/// config needs none: dependencies and the config itself built with
/// `opt-level = "s"`, `codegen-units = 16`, and `debug = "line-tables-only"`,
/// plus no debug assertions or overflow checks on dependencies, while keeping
/// `opt-level = 3` on the hot CPU rasterization, image-decoding, and glyph
/// crates whose pixel loops rely on SIMD auto-vectorization. That cuts
/// resident `.text` and binary size substantially compared to `opt-level = 3`
/// across the whole graph while matching `opt-level = 3` frame and decode
/// speed and keeping incremental reloads around a second. Cargo lets these
/// beat the same keys in the config's `Cargo.toml`; a
/// `[profile.dev.package.<name>]` there still wins for that package.
pub(crate) const PROFILE: [&str; 20] = [
  "profile.dev.opt-level=\"s\"",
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
/// current build uses from it. Cargo's progress goes to stderr as it runs,
/// the compiler's messages once it ends. An error is one line, short
/// enough for a notification.
pub(crate) fn build(config: &Path, target: &Path) -> Result<Built, String> {
  let output = cargo_in(config, target, "build")
    .arg("--message-format=json")
    .stdin(Stdio::null())
    .stderr(Stdio::inherit())
    .output()
    .map_err(|error| format!("can't run cargo ({error}); is Rust installed?"))?;
  finish(target, output.status, &output.stdout)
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

/// Interprets a finished `cargo build` from its `status` and JSON `stdout`,
/// prints any compiler diagnostics, and tidies `target` on success.
pub(crate) fn finish(
  target: &Path,
  status: std::process::ExitStatus,
  stdout: &[u8],
) -> Result<Built, String> {
  let report = read(&String::from_utf8_lossy(stdout));
  // Not `eprint!`, which panics when stderr is closed.
  let _ = std::io::Write::write_all(&mut std::io::stderr(), report.rendered.as_bytes());
  if status.success() && report.built.is_ok() {
    tidy::tidy(target, tidy::Kind::Build, &report.used);
  }
  tidy::warn_if_large(target);
  if !status.success() {
    return Err(
      report
        .first_error
        .unwrap_or_else(|| String::from("cargo failed; its message is above")),
    );
  }
  report.built
}

/// Builds the config in `dir` for `preview` or `measure`: the user's own
/// config, in `config`, into `target`; any other into `apart`, so its
/// program never replaces the one `crabshell run` runs, which may have
/// the same name.
pub(crate) fn build_apart(
  dir: &Path,
  config: &Path,
  target: &Path,
  apart: &Path,
) -> Result<Built, String> {
  let same = dir.canonicalize().ok() == config.canonicalize().ok();
  build(dir, if same { target } else { apart })
    .map_err(|problem| format!("the config didn't build: {problem}"))
}

/// Reads cargo's JSON `messages`.
pub(crate) fn read(messages: &str) -> Report {
  let mut rendered = String::new();
  let mut first_error = None;
  let mut built = Vec::new();
  let mut used = Vec::new();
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
        let files = message["filenames"].as_array().into_iter().flatten();
        used.extend(files.filter_map(|file| file.as_str()).map(PathBuf::from));
        if let Some(path) = message["executable"].as_str() {
          built.push(Built {
            program: PathBuf::from(path),
            fresh: message["fresh"] == true,
          });
        }
      }
      Some("build-script-executed") => {
        used.extend(message["out_dir"].as_str().map(PathBuf::from));
      }
      _ => {}
    }
  }
  let built = match built.len() {
    1 => Ok(built.remove(0)),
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
