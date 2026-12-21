//! `crabshell`, the command that creates, checks and runs a Crabshell
//! config: a Cargo project in `$XDG_CONFIG_HOME/crabshell` (by default
//! `~/.config/crabshell`), built into `$XDG_CACHE_HOME/crabshell/target`
//! (by default `~/.cache/crabshell/target`) so the config directory stays
//! small. `crabshell ipc` calls the running shell's `cx.ipc` handlers.
//! See the [command table](https://w0x7y.dev/crabshell/docs/cli.html#commands)
//! for config switching, preview and measurement.

#![forbid(unsafe_code)]

mod build;
mod cache;
mod ipc;
mod measure;
mod notify;
mod policy;
mod preview;
mod session;
mod setup;
mod supervise;
mod switch;
mod tidy;
mod watch;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "usage: crabshell <command>

commands:
  init [--template NAME] [--path DIR]
                     create a config in ~/.config/crabshell from a template
                     (sway, hyprland, niri, minimal; default sway). With --path,
                     it builds against the Crabshell checkout at DIR instead of
                     crates.io
  check              run cargo check on the config and print its errors
  run                build the config and run it, starting it again if it
                     crashes
  ipc                list the functions the running shell offers
  ipc TARGET FUNCTION [ARGS...]
                     call one of them and print what it says
  use DIR            back up the config, put the config crate at DIR in its
                     place (only what it builds from: Cargo.toml, Cargo.lock,
                     build.rs, src, assets and what those name), and wait for
                     `crabshell run` to reload it
  use --restore      put the newest backup back the same way
  use --list         list the backups, oldest first
  cleanup [--prune]  show backup sizes, or remove older backups and keep the newest
  preview [DIR] [--output PATH] [--size WxH] [--scale S]
          [--ipc TARGET FN [ARGS...]]...
                     build the config (or the one at DIR), run it in a
                     private headless compositor and save a screenshot to
                     PATH (default crabshell-preview.png), and one more after
                     each IPC call, whose arguments run up to the next --
                     option. Needs grim, and sway or labwc with wlr-randr;
                     Hyprland can't run headless
  measure [DIR] [--seconds N]
                     build the config (or the one at DIR), run it in a
                     private headless compositor as preview does, and report
                     its first frame, its wakeups over N idle seconds
                     (default 60) and its memory
  setup lock         as root: write /etc/pam.d/crabshell, the PAM rules the
                     lock screen's cx.pam(\"crabshell\") checks passwords with
  setup greeter [--group NAME]
                     as root through sudo: make /var/cache/crabshell-greeter,
                     yours and readable by the greeter's group (default
                     greeter), where cx.share_wallpaper leaves the wallpaper
                     for the greeter
  version, --version, -V
                     show the crabshell-cli version
  help               show this
";

/// The template's manifest and the bars it starts with. The default (`sway`)
/// is the design doc's "Writing a config", word for word.
const TEMPLATE_MANIFEST: &str = include_str!("../template/Cargo.toml.template");
const TEMPLATE_SWAY: &str = include_str!("../template/sway.rs");
const TEMPLATE_HYPRLAND: &str = include_str!("../template/hyprland.rs");
const TEMPLATE_NIRI: &str = include_str!("../template/niri.rs");
const TEMPLATE_MINIMAL: &str = include_str!("../template/minimal.rs");

/// Which starter bar `crabshell init` writes to `src/main.rs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Template {
  Sway,
  Hyprland,
  Niri,
  Minimal,
}

impl Template {
  fn parse(name: &str) -> Result<Template, String> {
    match name {
      "sway" => Ok(Template::Sway),
      "hyprland" => Ok(Template::Hyprland),
      "niri" => Ok(Template::Niri),
      "minimal" => Ok(Template::Minimal),
      _ => Err(format!(
        "unknown template `{name}`; choose one of: sway, hyprland, niri, minimal"
      )),
    }
  }

  /// The compositor binds the template's window switcher needs, which
  /// `init` prints.
  fn binds(self) -> Option<&'static str> {
    match self {
      Template::Sway => Some(
        "bind Alt+Tab in ~/.config/sway/config for the window switcher:\n  \
         bindsym Mod1+Tab exec crabshell ipc switcher next\n  \
         bindsym Mod1+Shift+Tab exec crabshell ipc switcher prev",
      ),
      Template::Hyprland => Some(
        "bind Alt+Tab in ~/.config/hypr/hyprland.lua for the window switcher:\n  \
         hl.bind(\"ALT + Tab\", hl.dsp.exec_cmd(\"crabshell ipc switcher next\"))\n  \
         hl.bind(\"ALT + SHIFT + Tab\", hl.dsp.exec_cmd(\"crabshell ipc switcher prev\"))\n\
         or before Hyprland 0.57 in ~/.config/hypr/hyprland.conf:\n  \
         bind = ALT, Tab, exec, crabshell ipc switcher next\n  \
         bind = ALT SHIFT, Tab, exec, crabshell ipc switcher prev\n\
         and keep Hyprland from animating the shell's windows on top of their own\n\
         animations, in ~/.config/hypr/hyprland.lua:\n  \
         hl.layer_rule({ name = \"crabshell\", match = { namespace = \"^crabshell\" }, no_anim = true })",
      ),
      Template::Niri => Some(
        "bind Alt+Tab in ~/.config/niri/config.kdl for the window switcher:\n  \
         binds {\n    \
         Alt+Tab { spawn \"crabshell\" \"ipc\" \"switcher\" \"next\"; }\n    \
         Alt+Shift+Tab { spawn \"crabshell\" \"ipc\" \"switcher\" \"prev\"; }\n  \
         }",
      ),
      Template::Minimal => None,
    }
  }

  fn source(self) -> &'static str {
    match self {
      Template::Sway => TEMPLATE_SWAY,
      Template::Hyprland => TEMPLATE_HYPRLAND,
      Template::Niri => TEMPLATE_NIRI,
      Template::Minimal => TEMPLATE_MINIMAL,
    }
  }
}

/// The placeholder dependency line in the template manifest, replaced by
/// `FROM_CRATES_IO` (or a local path with `--path`) during `crabshell init`.
const TEMPLATE_DEP: &str = "crabshell = \"1.x\"";

/// The crates.io dependency line `crabshell init` writes for this release.
const FROM_CRATES_IO: &str = concat!(
  "crabshell = \"",
  env!("CARGO_PKG_VERSION_MAJOR"),
  ".",
  env!("CARGO_PKG_VERSION_MINOR"),
  "\""
);

/// What the command line asks for.
#[derive(Debug, PartialEq)]
enum Task {
  Init {
    path: Option<PathBuf>,
    template: Template,
  },
  Check,
  Run,
  Ipc(ipc::Ask),
  Use(switch::Use),
  Cleanup {
    prune: bool,
  },
  Preview(preview::Ask),
  Measure(measure::Ask),
  Setup(setup::Setup),
  Version,
  Help,
}

fn main() -> ExitCode {
  let args: Option<Vec<String>> = std::env::args_os()
    .skip(1)
    .map(|arg| arg.into_string().ok())
    .collect();
  let task = match args.ok_or_else(|| String::from("an argument isn't UTF-8")) {
    Ok(args) => parse(&args),
    Err(problem) => Err(problem),
  };
  let task = match task {
    Ok(task) => task,
    Err(problem) => {
      eprintln!("crabshell: {problem}\n\n{USAGE}");
      return ExitCode::from(2);
    }
  };
  let done = match task {
    Task::Init { path, template } => init(path.as_deref(), template).map(|()| ExitCode::SUCCESS),
    Task::Check => check(),
    Task::Run => run(),
    Task::Ipc(ask) => ipc::run(&ask),
    Task::Use(what) => use_config(&what),
    Task::Cleanup { prune } => backups_dir().and_then(|backups| switch::cleanup(&backups, prune)),
    Task::Preview(ask) => show_preview(&ask),
    Task::Measure(ask) => measure_config(&ask),
    Task::Setup(what) => set_up(&what),
    Task::Version => {
      println!("crabshell {}", env!("CARGO_PKG_VERSION"));
      Ok(ExitCode::SUCCESS)
    }
    Task::Help => {
      print!("{USAGE}");
      Ok(ExitCode::SUCCESS)
    }
  };
  done.unwrap_or_else(|problem| {
    eprintln!("crabshell: {problem}");
    ExitCode::FAILURE
  })
}

fn parse(args: &[String]) -> Result<Task, String> {
  let words: Vec<&str> = args.iter().map(String::as_str).collect();
  match words.as_slice() {
    ["init", rest @ ..] => parse_init(rest, args),
    ["check"] => Ok(Task::Check),
    ["run"] => Ok(Task::Run),
    ["ipc"] => Ok(Task::Ipc(ipc::Ask::List)),
    ["ipc", target, function, ..] => Ok(Task::Ipc(ipc::Ask::Call {
      target: (*target).to_owned(),
      function: (*function).to_owned(),
      args: args[3..].to_vec(),
    })),
    ["use", "--restore"] => Ok(Task::Use(switch::Use::Restore)),
    ["use", "--list"] => Ok(Task::Use(switch::Use::List)),
    ["use", dir] if !dir.starts_with('-') => Ok(Task::Use(switch::Use::Dir(PathBuf::from(dir)))),
    ["cleanup"] => Ok(Task::Cleanup { prune: false }),
    ["cleanup", "--prune"] => Ok(Task::Cleanup { prune: true }),
    ["preview", rest @ ..] => parse_preview(rest, args),
    ["measure", rest @ ..] => parse_measure(rest, args),
    ["setup", "lock"] => Ok(Task::Setup(setup::Setup::Lock)),
    ["setup", "greeter"] => Ok(Task::Setup(setup::Setup::Greeter {
      group: setup::GREETER_GROUP.to_owned(),
    })),
    ["setup", "greeter", "--group", group] if !group.is_empty() => {
      Ok(Task::Setup(setup::Setup::Greeter {
        group: (*group).to_owned(),
      }))
    }
    ["version" | "--version" | "-V"] => Ok(Task::Version),
    ["help" | "--help" | "-h"] => Ok(Task::Help),
    [] => Err(String::from("no command given")),
    [
      "check" | "run" | "ipc" | "use" | "setup" | "version" | "--version" | "-V" | "help"
      | "--help" | "-h",
      ..,
    ] => Err(format!("can't make sense of `{}`", args.join(" "))),
    [command, ..] => Err(format!("unknown command `{command}`")),
  }
}

fn parse_init(rest: &[&str], full: &[String]) -> Result<Task, String> {
  let mut path = None;
  let mut template = None;
  let mut i = 0;
  while i < rest.len() {
    match rest[i] {
      "--path" if path.is_none() && i + 1 < rest.len() => {
        path = Some(PathBuf::from(rest[i + 1]));
        i += 2;
      }
      "--template" if template.is_none() && i + 1 < rest.len() => {
        template = Some(Template::parse(rest[i + 1])?);
        i += 2;
      }
      _ => return Err(format!("can't make sense of `{}`", full.join(" "))),
    }
  }
  Ok(Task::Init {
    path,
    template: template.unwrap_or(Template::Sway),
  })
}

fn parse_preview(rest: &[&str], full: &[String]) -> Result<Task, String> {
  let unclear = || format!("can't make sense of `{}`", full.join(" "));
  let mut ask = preview::Ask {
    dir: None,
    output: PathBuf::from("crabshell-preview.png"),
    size: (1920, 1080),
    scale: 1.0,
    calls: Vec::new(),
  };
  let mut i = 0;
  while i < rest.len() {
    match (rest[i], rest.get(i + 1)) {
      ("--output", Some(path)) => ask.output = PathBuf::from(path),
      ("--size", Some(size)) => {
        ask.size = size
          .split_once('x')
          .and_then(|(width, height)| Some((width.parse().ok()?, height.parse().ok()?)))
          .filter(|&(width, height): &(u32, u32)| {
            (1..=16384).contains(&width) && (1..=16384).contains(&height)
          })
          .ok_or_else(|| {
            format!("--size takes WIDTHxHEIGHT in pixels, such as 1920x1080, not `{size}`")
          })?;
      }
      ("--scale", Some(scale)) => {
        ask.scale = scale
          .parse()
          .ok()
          .filter(|scale: &f64| (0.25..=8.0).contains(scale))
          .ok_or_else(|| format!("--scale takes a number from 0.25 to 8, not `{scale}`"))?;
      }
      ("--ipc", Some(target)) => {
        let function = rest.get(i + 2).ok_or_else(unclear)?;
        if target.starts_with("--") || function.starts_with("--") {
          return Err(unclear());
        }
        // Its arguments run up to the next `--` option.
        let args: Vec<String> = rest[i + 3..]
          .iter()
          .take_while(|word| !word.starts_with("--"))
          .map(|word| (*word).to_owned())
          .collect();
        i += 1 + args.len();
        ask
          .calls
          .push(((*target).to_owned(), (*function).to_owned(), args));
      }
      (dir, _) if ask.dir.is_none() && i == 0 && !dir.starts_with('-') => {
        ask.dir = Some(PathBuf::from(dir));
        i += 1;
        continue;
      }
      _ => return Err(unclear()),
    }
    i += 2;
  }
  Ok(Task::Preview(ask))
}

fn parse_measure(rest: &[&str], full: &[String]) -> Result<Task, String> {
  let mut ask = measure::Ask {
    dir: None,
    seconds: 60,
  };
  let mut words = rest;
  if let [dir, after @ ..] = words
    && !dir.starts_with('-')
  {
    ask.dir = Some(PathBuf::from(dir));
    words = after;
  }
  match words {
    [] => {}
    ["--seconds", seconds] => {
      ask.seconds = seconds
        .parse()
        .ok()
        .filter(|seconds| (1..=3600).contains(seconds))
        .ok_or_else(|| format!("--seconds takes a whole number from 1 to 3600, not `{seconds}`"))?;
    }
    _ => return Err(format!("can't make sense of `{}`", full.join(" "))),
  }
  Ok(Task::Measure(ask))
}

/// `$XDG_CONFIG_HOME/crabshell`, or `~/.config/crabshell`.
fn config_dir() -> Result<PathBuf, String> {
  base_dir("XDG_CONFIG_HOME", ".config").map(|dir| dir.join("crabshell"))
}

/// Where configs build: `$XDG_CACHE_HOME/crabshell/target`, or
/// `~/.cache/crabshell/target`.
fn target_dir() -> Result<PathBuf, String> {
  base_dir("XDG_CACHE_HOME", ".cache").map(|dir| dir.join("crabshell").join("target"))
}

/// Where `crabshell use` keeps backups: `$XDG_STATE_HOME/crabshell/backups`,
/// or `~/.local/state/crabshell/backups`.
fn backups_dir() -> Result<PathBuf, String> {
  base_dir("XDG_STATE_HOME", ".local/state").map(|dir| dir.join("crabshell").join("backups"))
}

/// The XDG base directory `variable` names, or `fallback` under `HOME`.
/// The spec says a relative path in the variable is ignored.
fn base_dir(variable: &str, fallback: &str) -> Result<PathBuf, String> {
  let set = |name: &str| {
    std::env::var_os(name)
      .map(PathBuf::from)
      .filter(|path| path.is_absolute())
  };
  set(variable)
    .or_else(|| set("HOME").map(|home| home.join(fallback)))
    .ok_or_else(|| format!("neither ${variable} nor $HOME is set"))
}

/// Creates the config from `template`. Refuses if the directory is
/// there already, so nothing is ever overwritten.
fn init(path: Option<&Path>, template: Template) -> Result<(), String> {
  let dir = config_dir()?;
  if dir.symlink_metadata().is_ok() {
    return Err(format!(
      "{} already exists; init only creates a new config",
      dir.display()
    ));
  }
  let manifest = match path {
    None => TEMPLATE_MANIFEST.replacen(TEMPLATE_DEP, FROM_CRATES_IO, 1),
    Some(checkout) => {
      let crate_dir = checkout.join("crates").join("crabshell");
      let crate_dir = crate_dir
        .canonicalize()
        .ok()
        .filter(|dir| dir.join("Cargo.toml").is_file())
        .ok_or_else(|| format!("{} isn't a Crabshell checkout", checkout.display()))?;
      let path = toml_string(&crate_dir)
        .ok_or_else(|| format!("{} isn't a UTF-8 path", crate_dir.display()))?;
      let line = format!("crabshell = {{ path = {path} }}");
      TEMPLATE_MANIFEST.replacen(TEMPLATE_DEP, &line, 1)
    }
  };
  let parent = dir.parent().unwrap_or(&dir);
  std::fs::create_dir_all(parent)
    .map_err(|error| format!("can't create {}: {error}", parent.display()))?;
  // `create_dir` refuses one that appeared since the check above.
  std::fs::create_dir(&dir).map_err(|error| format!("can't create {}: {error}", dir.display()))?;
  let written = std::fs::create_dir(dir.join("src"))
    .and_then(|()| std::fs::write(dir.join("Cargo.toml"), &manifest))
    .and_then(|()| std::fs::write(dir.join("src").join("main.rs"), template.source()));
  if let Err(error) = written {
    // A half-made config would block the next try.
    let _ = std::fs::remove_dir_all(&dir);
    return Err(format!(
      "can't write the config in {}: {error}",
      dir.display()
    ));
  }
  println!(
    "created a config in {}\nedit src/main.rs there, and check it with `crabshell check`",
    dir.display()
  );
  if let Some(binds) = template.binds() {
    println!("{binds}");
  }
  Ok(())
}

/// A TOML basic string holding `path`; `None` if it isn't UTF-8.
fn toml_string(path: &Path) -> Option<String> {
  let mut quoted = String::from("\"");
  for character in path.to_str()?.chars() {
    match character {
      '"' => quoted.push_str("\\\""),
      '\\' => quoted.push_str("\\\\"),
      '\t' => quoted.push('\t'),
      control if control.is_control() => {
        quoted.push_str(&format!("\\u{:04X}", u32::from(control)));
      }
      other => quoted.push(other),
    }
  }
  quoted.push('"');
  Some(quoted)
}

/// The config directory, if it has a `Cargo.toml`.
fn config_with_manifest() -> Result<PathBuf, String> {
  let dir = config_dir()?;
  if !dir.join("Cargo.toml").is_file() {
    return Err(format!(
      "there is no config in {}; create one with `crabshell init`",
      dir.display()
    ));
  }
  Ok(dir)
}

/// How long a preview's cache of another config stays unused before `run`
/// removes it.
const PREVIEW_CACHE_KEPT: std::time::Duration = std::time::Duration::from_secs(30 * 86_400);

/// Builds the config and supervises the shell it makes.
fn run() -> Result<ExitCode, String> {
  let config = config_with_manifest()?;
  let target = target_dir()?;
  tidy::forget_unused(&preview_target(&target), PREVIEW_CACHE_KEPT);
  supervise::run(&config, &target).map(|()| ExitCode::SUCCESS)
}

/// Where a preview of a config other than the user's builds.
fn preview_target(target: &Path) -> PathBuf {
  target.with_file_name("preview-target")
}

/// Runs `crabshell use` on the config, with backups in the state directory.
fn use_config(what: &switch::Use) -> Result<ExitCode, String> {
  switch::run(what, &config_dir()?, &backups_dir()?)
}

/// Runs `crabshell preview`. A config other than the user's builds in a
/// target directory of its own.
fn show_preview(ask: &preview::Ask) -> Result<ExitCode, String> {
  let target = target_dir()?;
  preview::run(ask, &config_dir()?, &target, &preview_target(&target))
}

/// Runs `crabshell measure`, which builds as `preview` does.
fn measure_config(ask: &measure::Ask) -> Result<ExitCode, String> {
  let target = target_dir()?;
  measure::run(ask, &config_dir()?, &target, &preview_target(&target))
}

/// Runs `crabshell setup` on this system, as whoever ran it.
fn set_up(what: &setup::Setup) -> Result<ExitCode, String> {
  let sudo_user = std::env::var("SUDO_USER").ok();
  let host = setup::Host {
    root: Path::new("/"),
    is_root: rustix::process::geteuid().is_root(),
    sudo_user: sudo_user.as_deref(),
  };
  setup::run(what, &host).map(|()| ExitCode::SUCCESS)
}

/// Runs `cargo check` on the config, with cargo's messages on stderr as
/// it prints them, then removes what no current build uses from the
/// cache. The exit status is cargo's.
fn check() -> Result<ExitCode, String> {
  let dir = config_with_manifest()?;
  let target = target_dir()?;
  // Cargo renders the compiler's messages itself; the rest, in JSON on
  // stdout, names what the check used.
  let output = build::cargo_in(&dir, &target, "check")
    .arg("--message-format=json-render-diagnostics")
    .stderr(std::process::Stdio::inherit())
    .output()
    .map_err(|error| format!("can't run cargo ({error}); is Rust installed?"))?;
  let status = output.status;
  if status.success() {
    let used = build::read(&String::from_utf8_lossy(&output.stdout)).used;
    tidy::tidy(&target, tidy::Kind::Check, &used);
  }
  tidy::warn_if_large(&target);
  Ok(match status.code() {
    Some(0) => ExitCode::SUCCESS,
    Some(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
    None => ExitCode::FAILURE,
  })
}

/// Logs `message` to stderr. A closed stderr is ignored rather than a
/// panic, which would leave a supervised shell on its own.
fn log(message: &str) {
  use std::io::Write;
  let _ = writeln!(std::io::stderr(), "crabshell: {message}");
}

#[cfg(test)]
mod tests;
