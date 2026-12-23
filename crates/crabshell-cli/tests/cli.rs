//! The `crabshell` binary, run against a config directory of its own.

mod common;

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use common::{Home, PrivateBus, alive, checkout, is_compiler_error, switches, text, write_program};

/// The fenced block of `language` after `heading` in the design doc.
fn doc_block(heading: &str, language: &str) -> String {
  let doc = std::fs::read_to_string(checkout().join("docs/design.md")).expect("the design doc");
  let after = &doc[doc.find(heading).expect("the heading")..];
  let fence = format!("```{language}\n");
  let start = after.find(&fence).expect("the block") + fence.len();
  let end = start + after[start..].find("```").expect("the block's end");
  after[start..end].to_owned()
}

#[test]
fn version_prints_the_package_version() {
  let home = Home::new("version");
  let expected = format!("crabshell {}\n", env!("CARGO_PKG_VERSION"));
  for flag in ["--version", "-V", "version"] {
    let done = home.run(&[flag]);
    assert!(done.status.success(), "{flag}: {}", text(&done.stderr));
    assert_eq!(text(&done.stdout), expected, "{flag}");
    assert!(done.stderr.is_empty(), "{flag}: {}", text(&done.stderr));
  }
}

#[test]
fn the_template_is_the_design_docs_config() {
  let manifest = std::fs::read_to_string(
    Path::new(env!("CARGO_MANIFEST_DIR")).join("template/Cargo.toml.template"),
  )
  .expect("the template's manifest");
  let main =
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("template/sway.rs"))
      .expect("the template's bar");
  assert_eq!(manifest, doc_block("## Writing a config", "toml"));
  assert_eq!(
    main,
    doc_block("The whole v0.1 bar as a user writes it,", "rust")
  );
}

#[test]
fn init_writes_the_template_once_and_never_overwrites() {
  let home = Home::new("init");
  let done = home.run(&["init"]);
  assert!(done.status.success(), "{}", text(&done.stderr));
  assert!(text(&done.stdout).contains("created a config in"));
  // Published on crates.io, so the plain init has nothing to warn about.
  assert!(done.stderr.is_empty(), "{}", text(&done.stderr));
  let manifest = std::fs::read_to_string(home.config().join("Cargo.toml")).expect("written");
  let release = concat!(
    "crabshell = \"",
    env!("CARGO_PKG_VERSION_MAJOR"),
    ".",
    env!("CARGO_PKG_VERSION_MINOR"),
    "\""
  );
  assert!(manifest.contains(release), "{manifest}");
  // The CLI gives cargo the profile, so the config carries none.
  assert!(!manifest.contains("[profile"), "{manifest}");
  let main = std::fs::read_to_string(home.config().join("src/main.rs")).expect("written");
  assert!(main.contains("cx.per_output(bar);"));

  std::fs::write(home.config().join("src/main.rs"), "// mine").expect("edited");
  let again = home.run(&["init"]);
  assert_eq!(again.status.code(), Some(1));
  assert!(
    text(&again.stderr).contains("already exists"),
    "{}",
    text(&again.stderr)
  );
  let main = std::fs::read_to_string(home.config().join("src/main.rs")).expect("still there");
  assert_eq!(main, "// mine", "nothing overwritten");
}

#[test]
fn init_with_a_path_builds_against_that_checkout() {
  let home = Home::new("path");
  let checkout = checkout().canonicalize().expect("the checkout");
  let done = home.run(&["init", "--path", checkout.to_str().expect("UTF-8")]);
  assert!(done.status.success(), "{}", text(&done.stderr));
  let manifest = std::fs::read_to_string(home.config().join("Cargo.toml")).expect("written");
  let line = format!(
    "crabshell = {{ path = \"{}\" }}",
    checkout.join("crates/crabshell").display()
  );
  assert!(manifest.contains(&line), "{manifest}");

  // A directory with a crates/crabshell that has no Cargo.toml in it.
  let elsewhere = Home::new("not-a-checkout");
  let fake = elsewhere.0.join("fake");
  std::fs::create_dir_all(fake.join("crates/crabshell")).expect("a fake checkout");
  let refused = elsewhere.run(&["init", "--path", fake.to_str().expect("UTF-8")]);
  assert_eq!(refused.status.code(), Some(1));
  assert!(text(&refused.stderr).contains("isn't a Crabshell checkout"));
  assert!(!elsewhere.config().exists(), "nothing created");
}

#[test]
fn init_with_a_template_picks_that_compositors_bar() {
  // The Alt+Tab binds each template's switcher needs, written in it and
  // printed by init.
  let sway = "bindsym Mod1+Tab exec crabshell ipc switcher next";
  let hyprland = "hl.bind(\"ALT + Tab\", hl.dsp.exec_cmd(\"crabshell ipc switcher next\"))";
  let niri = "Alt+Tab { spawn \"crabshell\" \"ipc\" \"switcher\" \"next\"; }";
  for (name, needle, binds) in [
    ("sway", "cx.sway()", Some(sway)),
    ("hyprland", "cx.hyprland()", Some(hyprland)),
    ("niri", "cx.niri()", Some(niri)),
    ("minimal", "clicked", None),
  ] {
    let home = Home::new(&format!("template-{name}"));
    let done = home.run(&["init", "--template", name]);
    assert!(done.status.success(), "{name}: {}", text(&done.stderr));
    let main = std::fs::read_to_string(home.config().join("src/main.rs")).expect("written");
    assert!(main.contains(needle), "{name} missing `{needle}`:\n{main}");
    let printed = text(&done.stdout);
    match binds {
      Some(binds) => {
        assert!(main.contains("cx.window_switcher()"), "{name}:\n{main}");
        assert!(
          main.contains(binds),
          "{name} doesn't say `{binds}`:\n{main}"
        );
        assert!(
          printed.contains(binds),
          "{name} doesn't print `{binds}`:\n{printed}"
        );
      }
      None => assert!(!printed.contains("switcher"), "{name}:\n{printed}"),
    }
    // Hyprland animates layer surfaces on its own unless a rule says not.
    let rule = "match = { namespace = \"^crabshell\" }";
    let ruled = name == "hyprland";
    assert_eq!(
      main.contains(rule) && main.contains("no_anim = true"),
      ruled,
      "{name}:\n{main}"
    );
    assert_eq!(printed.contains(rule), ruled, "{name}:\n{printed}");
  }

  let bad = Home::new("template-bad");
  let refused = bad.run(&["init", "--template", "unknown"]);
  assert_eq!(refused.status.code(), Some(2));
  assert!(text(&refused.stderr).contains("sway, hyprland, niri, minimal"));
  assert!(!bad.config().exists(), "nothing created");
}

#[test]
fn a_relative_xdg_config_home_is_ignored_for_home() {
  let home = Home::new("relative");
  let done = home.run_with(&["init"], "relative/config");
  assert!(done.status.success(), "{}", text(&done.stderr));
  assert!(home.0.join(".config/crabshell/Cargo.toml").is_file());
}

#[test]
fn check_without_a_config_says_how_to_make_one() {
  let home = Home::new("no-config");
  let done = home.run(&["check"]);
  assert_eq!(done.status.code(), Some(1));
  assert!(text(&done.stderr).contains("create one with `crabshell init`"));
}

/// A config needs no profile of its own: `check`, like every build, asks
/// cargo for optimized dependencies and an unoptimized config crate.
#[test]
fn check_builds_dependencies_optimized_without_a_profile_in_the_config() {
  let home = Home::new("check-profile");
  std::fs::create_dir_all(home.config()).expect("a config");
  std::fs::write(home.config().join("Cargo.toml"), "[package]\n").expect("written");
  let cargo = home.0.join("cargo");
  let said = home.0.join("said");
  write_program(
    &cargo,
    &format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n", said.display()),
  );
  let config = home.0.join("config");
  let done = home
    .command(&["check"], config.to_str().expect("UTF-8"))
    .env("CARGO", &cargo)
    .output()
    .expect("runs");
  assert!(done.status.success(), "{}", text(&done.stderr));
  let said = std::fs::read_to_string(&said).expect("cargo ran");
  for setting in [
    "profile.dev.opt-level=0",
    "profile.dev.codegen-units=16",
    "profile.dev.debug=\"line-tables-only\"",
    "profile.dev.package.\"*\".opt-level=\"s\"",
    "profile.dev.package.\"*\".debug-assertions=false",
    "profile.dev.package.\"*\".overflow-checks=false",
    "profile.dev.package.\"*\".debug=\"line-tables-only\"",
    "profile.dev.package.\"tiny-skia\".opt-level=3",
    "profile.dev.package.\"png\".opt-level=3",
    "profile.dev.package.\"crabshell-render\".opt-level=3",
  ] {
    assert!(
      said.contains(&format!("--config\n{setting}\n")),
      "{setting} in {said}"
    );
  }
  assert!(said.contains("check\n--manifest-path\n"), "{said}");
}

#[test]
fn cache_warning_uses_the_configured_limit_and_keeps_the_files() {
  let home = Home::new("cache-warning");
  std::fs::create_dir_all(home.config()).expect("a config");
  std::fs::write(home.config().join("Cargo.toml"), "[package]\n").expect("a manifest");
  let target = home.0.join("cache/crabshell/target");
  let nested = target.join("out/".repeat(64));
  std::fs::create_dir_all(&nested).expect("nested build output");
  std::fs::File::create(target.join("sparse"))
    .expect("a sparse file")
    .set_len(16 << 20)
    .expect("a large file with no allocated data");
  let artifact = nested.join("artifact");
  // Repeated bytes take very little space on a compressed filesystem.
  let mut cached = vec![0; 3 << 20];
  std::fs::File::open("/dev/urandom")
    .expect("random data")
    .read_exact(&mut cached)
    .expect("incompressible bytes");
  std::fs::write(&artifact, &cached).expect("an artifact");
  let alias = nested.join("hardlink");
  std::fs::hard_link(&artifact, &alias).expect("Cargo's second name for the artifact");
  let outside = home.0.join("outside");
  std::fs::write(&outside, &cached).expect("a file outside the cache");
  let link = target.join("symlink");
  std::os::unix::fs::symlink(&outside, &link).expect("a symlink out of the cache");

  let cargo = home.0.join("cargo");
  write_program(
    &cargo,
    "#!/bin/sh\nwhile [ \"$1\" = --config ]; do shift 2; done\n[ \"$1\" = check ] && exit 0\nexit 42\n",
  );
  let config = home.0.join("config");
  let run = |command, limit| {
    home
      .command(&[command], config.to_str().expect("UTF-8"))
      .env("CARGO", &cargo)
      .env("CRABSHELL_CACHE_WARN_MIB", limit)
      .output()
      .expect("crabshell runs")
  };
  for (limit, warn) in [("4", false), ("2", true), ("0", false)] {
    let done = run("check", limit);
    let log = text(&done.stderr);
    assert!(done.status.success(), "{log}");
    assert_eq!(
      log.contains("warning: build cache"),
      warn,
      "limit {limit}: {log}"
    );
    if warn {
      assert!(log.contains(target.to_str().expect("UTF-8")), "{log}");
      assert!(log.contains("2 MiB"), "{log}");
    }
  }
  let relocated = home.0.join("relocated");
  std::fs::rename(&target, &relocated).expect("move the cache");
  std::os::unix::fs::symlink(&relocated, &target).expect("link to the cache's new location");
  let failed = run("run", "2");
  let log = text(&failed.stderr);
  assert_eq!(failed.status.code(), Some(1), "{log}");
  assert!(log.contains("warning: build cache"), "{log}");
  assert_eq!(std::fs::read(artifact).expect("artifact kept"), cached);
  assert!(alias.is_file() && link.is_symlink() && outside.is_file());
}

#[test]
fn a_bad_command_line_shows_the_usage() {
  let home = Home::new("usage");
  for line in [
    &[][..],
    &["build"][..],
    &["init", "--force"][..],
    &["ipc", "launcher"][..],
  ] {
    let done = home.run(line);
    assert_eq!(done.status.code(), Some(2), "{line:?}");
    assert!(text(&done.stderr).contains("usage: crabshell"), "{line:?}");
  }
  // An argument that isn't UTF-8 gets the usage too, not a panic.
  use std::os::unix::ffi::OsStrExt;
  let odd = Command::new(env!("CARGO_BIN_EXE_crabshell"))
    .current_dir(&home.0)
    .args(["init", "--path"])
    .arg(std::ffi::OsStr::from_bytes(b"/src/\xff"))
    .output()
    .expect("runs");
  assert_eq!(odd.status.code(), Some(2));
  assert!(text(&odd.stderr).contains("usage: crabshell"));
  let help = home.run(&["help"]);
  assert!(help.status.success());
  assert!(text(&help.stdout).contains("usage: crabshell"));
}

/// A shell's IPC socket in `home`'s runtime directory, on a thread: it
/// answers each connection with `reply` and hands back the line it read.
fn fake_shell(home: &Home, reply: &'static str) -> std::sync::mpsc::Receiver<String> {
  use std::io::{BufRead, Write};

  let dir = home.0.join("run").join("crabshell");
  std::fs::create_dir_all(&dir).expect("the runtime directory");
  let listener =
    std::os::unix::net::UnixListener::bind(dir.join("ipc-wayland-0.sock")).expect("listening");
  let (sender, lines) = std::sync::mpsc::channel();
  std::thread::spawn(move || {
    for stream in listener.incoming() {
      let Ok(mut stream) = stream else { break };
      let mut line = String::new();
      let _ = std::io::BufReader::new(&stream).read_line(&mut line);
      let _ = stream.write_all(reply.as_bytes());
      if sender.send(line).is_err() {
        break;
      }
    }
  });
  lines
}

#[test]
fn ipc_calls_the_shell_and_prints_what_it_says() {
  let home = Home::new("ipc");
  let lines = fake_shell(&home, "{\"ok\":\"shown\"}\n");
  let done = home.run(&["ipc", "launcher", "toggle", "a", "b"]);
  assert_eq!(done.status.code(), Some(0), "{}", text(&done.stderr));
  assert_eq!(text(&done.stdout), "shown\n");
  let line = lines
    .recv_timeout(Duration::from_secs(5))
    .expect("a request");
  // What the shell's tests read, in crates/crabshell/src/tests/ipc.rs.
  assert_eq!(
    line,
    "{\"args\":[\"a\",\"b\"],\"function\":\"toggle\",\"target\":\"launcher\"}\n"
  );
}

#[test]
fn ipc_says_why_when_the_shell_refuses_or_isnt_there() {
  let home = Home::new("ipc-error");
  let socket = home.0.join("run/crabshell/ipc-wayland-0.sock");
  let done = home.run(&["ipc"]);
  assert_eq!(done.status.code(), Some(1));
  assert_eq!(
    text(&done.stderr),
    format!("crabshell: no shell is listening at {}\n", socket.display())
  );

  let _lines = fake_shell(&home, "{\"error\":\"no IPC handler bar.show\"}\n");
  let done = home.run(&["ipc", "bar", "show"]);
  assert_eq!(done.status.code(), Some(1));
  assert_eq!(text(&done.stderr), "crabshell: no IPC handler bar.show\n");
  assert!(done.stdout.is_empty());
}

/// Builds a new config end to end, which compiles every dependency once,
/// so it takes minutes and is ignored by default.
#[test]
#[ignore = "compiles the whole template: minutes"]
fn a_new_config_checks_clean_and_a_mistake_fails_the_check() {
  let home = Home::new("check");
  let checkout = checkout().canonicalize().expect("the checkout");
  let done = home.run(&["init", "--path", checkout.to_str().expect("UTF-8")]);
  assert!(done.status.success(), "{}", text(&done.stderr));
  let checked = home.run(&["check"]);
  assert!(checked.status.success(), "{}", text(&checked.stderr));
  assert!(
    home.0.join("cache/crabshell/target").is_dir(),
    "built in the cache"
  );

  let main = home.config().join("src/main.rs");
  let code = std::fs::read_to_string(&main).expect("the bar");
  std::fs::write(&main, code.replace(".height(30)", ".height(\"tall\")")).expect("broken");
  let failed = home.run(&["check"]);
  assert!(!failed.status.success());
  assert!(
    text(&failed.stderr).contains("error"),
    "{}",
    text(&failed.stderr)
  );
}

/// A config with no dependencies that builds in a moment. Each start
/// appends `build` or `last-good`, its process id and the time it said
/// `ready` in milliseconds to `starts`. The word in `mode` picks
/// what it does next: `crash` exits 1, `logout` exits 2 as with no
/// compositor, `deaf` stays up and ignores the supervisor, `late` says
/// `ready` only once a file `go` appears and then stays up, and anything
/// else stays up and follows the supervisor. Told `handoff`, it appends
/// its process id to `saves` and says `saved`; told `exit`, it appends its
/// process id and the time to `exits` and exits 0. `mute` never says
/// `can-hand-off` and ignores `handoff`. `reload` asks for a
/// reload on its first start. Told `alone`, it appends its process id
/// and the time to `alones`. `stray` starts a copy of itself that
/// connects and says `ready` in its place, and stays quiet itself. Beside
/// an old shell, it waits 300 ms before `ready` when a file `slow` is
/// there. With `FAKE_RECORDS` set, the records go in that directory.
const FAKE_SHELL: &str = r#"
use std::io::Write;

fn now() -> u128 {
  std::time::SystemTime::now()
    .duration_since(std::time::UNIX_EPOCH)
    .expect("after 1970")
    .as_millis()
}

/// When this process forked, in ms since boot: the 22nd field of its
/// stat, in USER_HZ ticks, 100 a second on Linux.
fn forked() -> u128 {
  let stat = std::fs::read_to_string("/proc/self/stat").expect("its stat");
  let (_, fields) = stat.rsplit_once(')').expect("a stat line");
  let ticks = fields.split_whitespace().nth(19).and_then(|ticks| ticks.parse::<u128>().ok());
  ticks.expect("ticks") * 10
}

fn append(path: std::path::PathBuf, line: String) {
  let mut file = std::fs::OpenOptions::new()
    .append(true)
    .create(true)
    .open(path)
    .expect("a record");
  // One write, so a reader never sees half a line.
  file.write_all(line.as_bytes()).expect("written");
}

fn main() {
  let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
  // Where it writes what it did: FAKE_RECORDS, or beside its inputs.
  let records = std::env::var_os("FAKE_RECORDS").map_or(dir.to_path_buf(), Into::into);
  let exe = std::env::current_exe().expect("a path");
  let name = if exe.ends_with("last-good") { "last-good" } else { "build" };
  let mode = std::fs::read_to_string(dir.join("mode")).unwrap_or_default();
  let first = !records.join("starts").exists();
  if mode.trim() == "stray" && std::env::var_os("STRAY").is_none() {
    // Not the shell: a program it started, which outlives a few seconds.
    std::process::Command::new(&exe).env("STRAY", "1").spawn().expect("the copy");
    std::thread::sleep(std::time::Duration::from_secs(3600));
  }
  let mut control = std::env::var_os("CRABSHELL_CONTROL").map(|path| {
    std::os::unix::net::UnixStream::connect(path).expect("the supervisor")
  });
  let say = |control: &mut Option<std::os::unix::net::UnixStream>, line: &[u8]| {
    control.iter_mut().for_each(|stream| stream.write_all(line).expect("said"));
  };
  if mode.trim() != "mute" {
    say(&mut control, b"can-hand-off\n");
  }
  let beside = std::env::var_os("CRABSHELL_BESIDE").is_some_and(|value| value == "1");
  if beside && dir.join("slow").exists() {
    std::thread::sleep(std::time::Duration::from_millis(300));
  }
  // Stamped before `ready`, as the old shell may exit before this one
  // writes its start.
  let started = now();
  if mode.trim() != "late" {
    say(&mut control, b"ready\n");
  }
  if std::env::var_os("STRAY").is_some() {
    std::thread::sleep(std::time::Duration::from_secs(3));
    std::process::exit(0);
  }
  // Before its start, so the start's fork is there when the start is.
  append(records.join("forks"), format!("{}\n", forked()));
  // After connecting, so a test that sees the start can reload it.
  append(records.join("starts"), format!("{name} {} {started}\n", std::process::id()));
  if beside {
    append(records.join("besides"), format!("{}\n", std::process::id()));
  }
  match mode.trim() {
    "crash" => {
      // In ms since boot, the clock a process's start in /proc counts.
      let uptime = std::fs::read_to_string("/proc/uptime").expect("the uptime");
      let seconds: f64 = uptime.split(' ').next().and_then(|s| s.parse().ok()).expect("seconds");
      append(records.join("crashes"), format!("{}\n", (seconds * 1000.0) as u128));
      std::process::exit(1)
    }
    "logout" => std::process::exit(2),
    "deaf" => {}
    "late" => {
      while !dir.join("go").exists() {
        std::thread::sleep(std::time::Duration::from_millis(50));
      }
      say(&mut control, b"ready\n");
    }
    _ => {
      use std::io::BufRead;
      if mode.trim() == "reload" && first {
        say(&mut control, b"reload\n");
      }
      if mode.trim() == "lock" {
        let dir = dir.to_path_buf();
        let mut watch = control.as_ref().map(|stream| stream.try_clone().expect("a writer"));
        std::thread::spawn(move || {
          let mut was = false;
          loop {
            let now = dir.join("lock").exists();
            if now != was {
              was = now;
              if now && dir.join("silent-lock").exists() {
                // Simulates locking while the supervisor was blocked in a build.
              } else {
                let line: &[u8] = if now { b"locked\n" } else { b"unlocked\n" };
                if let Some(stream) = watch.as_mut() {
                  let _ = stream.write_all(line);
                }
              }
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
          }
        });
      }
      let reader = control.as_ref().map(|stream| stream.try_clone().expect("a reader"));
      for line in reader.iter().flat_map(|stream| std::io::BufReader::new(stream).lines()) {
        let pid = std::process::id();
        let locked = mode.trim() == "lock" && dir.join("lock").exists();
        match line.as_deref().unwrap_or_default() {
          "handoff" if locked => {
            say(&mut control, b"locked\n");
          }
          "handoff" if mode.trim() != "mute" => {
            append(records.join("saves"), format!("{pid}\n"));
            say(&mut control, b"saved\n");
          }
          "exit" if locked => {
            say(&mut control, b"locked\n");
          }
          "exit" => {
            append(records.join("exits"), format!("{pid} {}\n", now()));
            std::process::exit(0);
          }
          "alone" => append(records.join("alones"), format!("{pid} {}\n", now())),
          _ => {}
        }
      }
    }
  }
  std::thread::sleep(std::time::Duration::from_secs(3600));
}
"#;

impl Home {
  /// Writes the fake shell as the config, in `mode`.
  fn fake_config(&self, mode: &str) {
    let config = self.config();
    std::fs::create_dir_all(config.join("src")).expect("a config");
    std::fs::write(
      config.join("Cargo.toml"),
      "[package]\nname = \"fake-shell\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n",
    )
    .expect("written");
    std::fs::write(config.join("src/main.rs"), FAKE_SHELL).expect("written");
    std::fs::write(config.join("mode"), mode).expect("written");
  }

  /// A `last-good` that records its start like the fake, then stays up.
  fn fake_last_good(&self) {
    let path = self.0.join("cache/crabshell/last-good");
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("the cache");
    let starts = self.config().join("starts");
    let script = format!(
      "#!/bin/sh\necho \"last-good $$ $(date +%s%3N)\" >> '{}'\nexec sleep 3600\n",
      starts.display()
    );
    write_program(&path, &script);
  }

  /// Each start in `dir`: which binary, its process id and when, in ms.
  fn starts_in(&self, dir: &Path) -> Vec<(String, u32, u128)> {
    let text = std::fs::read_to_string(dir.join("starts")).unwrap_or_default();
    text
      .lines()
      .map(|line| {
        let words: Vec<&str> = line.split(' ').collect();
        (
          words[0].to_owned(),
          words[1].parse().expect("a pid"),
          words[2].parse().expect("a time"),
        )
      })
      .collect()
  }

  /// Each start: which binary, its process id and when, in ms.
  fn starts(&self) -> Vec<(String, u32, u128)> {
    self.starts_in(&self.config())
  }

  /// When each fake of the build forked, in ms since boot.
  fn forks(&self) -> Vec<u128> {
    let text = std::fs::read_to_string(self.config().join("forks")).unwrap_or_default();
    text
      .lines()
      .map(|line| line.parse().expect("a time"))
      .collect()
  }

  /// When each crashing fake ended, in ms since boot.
  fn crashes(&self) -> Vec<u128> {
    let text = std::fs::read_to_string(self.config().join("crashes")).unwrap_or_default();
    text
      .lines()
      .map(|line| line.parse().expect("a time"))
      .collect()
  }

  /// Waits up to `limit` for `count` starts in `dir`.
  fn wait_for_starts_in(
    &self,
    dir: &Path,
    count: usize,
    limit: Duration,
  ) -> Vec<(String, u32, u128)> {
    let deadline = Instant::now() + limit;
    loop {
      let starts = self.starts_in(dir);
      if starts.len() >= count || Instant::now() > deadline {
        return starts;
      }
      std::thread::sleep(Duration::from_millis(50));
    }
  }

  /// Has the config's build wait for [`let_the_build_end`](Self::let_the_build_end).
  fn build_waits(&self) {
    let script = "fn main() {\n  println!(\"cargo::rerun-if-changed=build.rs\");\n  \
       while !std::path::Path::new(\"build-may-end\").exists() {\n    \
       std::thread::sleep(std::time::Duration::from_millis(20));\n  }\n}\n";
    std::fs::write(self.config().join("build.rs"), script).expect("a build script");
  }

  fn let_the_build_end(&self) {
    std::fs::write(self.config().join("build-may-end"), "").expect("written");
  }

  /// Waits up to `limit` for `count` starts.
  fn wait_for_starts(&self, count: usize, limit: Duration) -> Vec<(String, u32, u128)> {
    self.wait_for_starts_in(&self.config(), count, limit)
  }
}

#[test]
fn run_without_a_config_says_how_to_make_one() {
  let home = Home::new("run-no-config");
  let done = home.run(&["run"]);
  assert_eq!(done.status.code(), Some(1));
  assert!(text(&done.stderr).contains("create one with `crabshell init`"));
}

#[test]
fn run_stops_when_the_shell_loses_its_compositor() {
  let home = Home::new("run-logout");
  home.fake_config("logout");
  let (code, log) = home.supervise().wait(Duration::from_secs(60));
  assert_eq!(code, Some(0), "{log}");
  assert!(log.contains("exit status: 2); stopping"), "{log}");
  assert_eq!(home.starts().len(), 1, "never restarted");
  assert!(
    std::fs::read_dir(home.0.join("run/crabshell"))
      .expect("the runtime dir")
      .next()
      .is_none(),
    "the socket is removed"
  );
}

#[test]
fn a_crashing_shell_restarts_after_1_s_then_2_s() {
  let home = Home::new("run-crash");
  home.fake_config("crash");
  let supervised = home.supervise();
  let starts = home.wait_for_starts(3, Duration::from_secs(60));
  assert_eq!(starts.len(), 3, "{starts:?}");
  assert!(
    starts.iter().all(|(name, ..)| name == "build"),
    "{starts:?}"
  );
  // From each crash to the next fork, not to the next start's first
  // line, which a busy machine runs late. Both clocks tick every 10 ms.
  let (forks, crashes) = (home.forks(), home.crashes());
  let first = forks[1] - crashes[0];
  let second = forks[2] - crashes[1];
  assert!((990..2000).contains(&first), "{first} ms");
  assert!((1990..3000).contains(&second), "{second} ms");
  // Told to stop while it waits to restart, it stops at once.
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(2));
  assert_eq!(code, Some(0), "{log}");
  assert!(log.contains("starting it again in 2 s"), "{log}");
}

#[test]
fn three_quick_crashes_fall_back_to_last_good() {
  let home = Home::new("run-fallback");
  home.fake_config("crash");
  home.fake_last_good();
  let bus = PrivateBus::start(&home);
  let supervised = home.supervise_on(Some(&bus));
  let starts = home.wait_for_starts(5, Duration::from_secs(60));
  let names: Vec<&str> = starts.iter().map(|(name, ..)| name.as_str()).collect();
  assert_eq!(names, ["last-good", "build", "build", "build", "last-good"]);
  let last_good = starts[4].1;
  // From the third crash to last-good's fork, not to its first line,
  // which a busy machine runs late. Both clocks tick every 10 ms.
  let fallback = forked_at(last_good) - home.crashes()[2];
  assert!((990..2000).contains(&fallback), "{fallback} ms");
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(log.contains("keeps crashing, so last-good starts"), "{log}");
  assert!(!alive(last_good), "the shell is ended with the supervisor");
  let notes = bus.notifications();
  assert_eq!(notes.len(), 1, "{notes:?}");
  assert_eq!(notes[0].0, "Your Crabshell config keeps crashing");
}

#[test]
fn a_config_that_doesnt_build_runs_last_good_or_fails() {
  let home = Home::new("run-broken");
  home.fake_config("stay");
  std::fs::write(home.config().join("src/main.rs"), "fn main() {").expect("broken");
  let (code, log) = home.supervise().wait(Duration::from_secs(60));
  assert_eq!(code, Some(1), "{log}");
  assert!(
    log.contains("crabshell: the config didn't build: "),
    "{log}"
  );

  home.fake_last_good();
  let bus = PrivateBus::start(&home);
  let supervised = home.supervise_on(Some(&bus));
  let starts = home.wait_for_starts(1, Duration::from_secs(60));
  assert_eq!(starts.len(), 1);
  assert_eq!(starts[0].0, "last-good");
  let notes = bus.wait_for(1, Duration::from_secs(5));
  supervised.signal("-INT");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(log.contains("; last-good stays"), "{log}");
  assert_eq!(notes.len(), 1, "{notes:?}");
  assert_eq!(notes[0].0, "Your Crabshell config didn't build");
  let problem = notes[0]
    .1
    .strip_suffix("; the last config that worked runs instead")
    .expect("it says last-good runs");
  assert!(is_compiler_error(&log, problem), "{notes:?}\n{log}");
}

#[test]
fn a_supervisor_with_a_shell_up_sleeps_and_stops_on_sigterm() {
  let home = Home::new("run-idle");
  home.fake_config("stay");
  let supervised = home.supervise();
  let starts = home.wait_for_starts(1, Duration::from_secs(60));
  assert_eq!(starts.len(), 1);
  // Let it read `ready` and settle.
  std::thread::sleep(Duration::from_secs(1));
  let before = switches(supervised.pid());
  std::thread::sleep(Duration::from_secs(3));
  assert_eq!(switches(supervised.pid()), before, "it woke while idle");
  let shell = starts[0].1;
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(log.contains("the shell is ready"), "{log}");
  assert!(!alive(shell), "the shell is ended with the supervisor");
}

#[test]
fn run_without_a_session_refuses_before_building() {
  let home = Home::new("run-no-session");
  home.fake_config("stay");
  std::fs::write(home.config().join("src/main.rs"), "fn main() {").expect("broken");
  let config_home = home.0.join("config");
  let done = home
    .command(&["run"], config_home.to_str().expect("UTF-8"))
    .env_remove("XDG_RUNTIME_DIR")
    .output()
    .expect("runs");
  assert_eq!(done.status.code(), Some(1));
  let log = text(&done.stderr);
  assert!(log.contains("XDG_RUNTIME_DIR isn't set"), "{log}");
  assert!(!log.contains("Compiling"), "it didn't build: {log}");
}

#[test]
fn a_program_that_cant_start_counts_as_a_crash() {
  let home = Home::new("run-cant-start");
  home.fake_config("stay");
  std::fs::write(home.config().join("src/main.rs"), "fn main() {").expect("broken");
  home.fake_last_good();
  use std::os::unix::fs::PermissionsExt;
  let last_good = home.0.join("cache/crabshell/last-good");
  std::fs::set_permissions(&last_good, std::fs::Permissions::from_mode(0o644))
    .expect("not executable");
  let supervised = home.supervise();
  // The first try and the one after 1 s, however long cargo takes.
  wait_in_log(
    &supervised,
    "starting it again in 2 s",
    Duration::from_secs(60),
  );
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(log.contains("didn't start"), "{log}");
  assert!(log.contains("starting it again in 1 s"), "{log}");
  assert!(log.contains("starting it again in 2 s"), "{log}");
  assert!(home.starts().is_empty());
}

/// Waits a minute for the shell to count as healthy.
#[test]
#[ignore = "waits 60 s"]
fn a_shell_that_runs_60_s_is_kept_as_last_good() {
  let home = Home::new("run-healthy");
  home.fake_config("stay");
  let supervised = home.supervise();
  let last_good = home.0.join("cache/crabshell/last-good");
  let deadline = Instant::now() + Duration::from_secs(90);
  while !last_good.exists() && Instant::now() < deadline {
    std::thread::sleep(Duration::from_millis(200));
  }
  let program = home.0.join("cache/crabshell/target/debug/fake-shell");
  assert_eq!(
    std::fs::read(&last_good).expect("kept"),
    std::fs::read(&program).expect("built"),
  );
  // Kept, it restarts as itself: last-good is the same program.
  for start in 1..=3 {
    let pid = home.starts()[start - 1].1;
    let killed = Command::new("kill")
      .args(["-KILL", &pid.to_string()])
      .status();
    assert!(killed.expect("kill runs").success());
    let starts = home.wait_for_starts(start + 1, Duration::from_secs(20));
    assert_eq!(starts[start].0, "build", "{starts:?}");
  }
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(log.contains("its build is kept as"), "{log}");
}

/// Stays up 62 s without `ready`, then says it: only 60 s after that is
/// the build kept.
#[test]
#[ignore = "waits 2 minutes"]
fn a_shell_is_kept_as_last_good_60_s_after_ready_not_after_its_start() {
  let home = Home::new("run-late-ready");
  home.fake_config("late");
  let supervised = home.supervise();
  home.wait_for_starts(1, Duration::from_secs(60));
  let last_good = home.0.join("cache/crabshell/last-good");
  std::thread::sleep(Duration::from_secs(62));
  assert!(!last_good.exists(), "kept before it said ready");
  std::fs::write(home.config().join("go"), "").expect("written");
  let ready = Instant::now();
  let deadline = ready + Duration::from_secs(90);
  while !last_good.exists() && Instant::now() < deadline {
    std::thread::sleep(Duration::from_millis(200));
  }
  let kept = ready.elapsed();
  assert!(last_good.exists(), "never kept");
  assert!(kept >= Duration::from_secs(59), "kept {kept:?} after ready");
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(log.contains("the shell is ready"), "{log}");
}

/// The old shell turns healthy after a reload that failed: `last-good` is
/// that shell and isn't taken for the newest build, which falls back to it.
#[test]
#[ignore = "waits 60 s"]
fn an_old_shell_kept_after_a_failed_reload_is_a_fallback_for_the_new_build() {
  let home = Home::new("run-healthy-old");
  home.fake_config("stay");
  let supervised = home.supervise();
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  let crash = "fn main() {\n  std::process::exit(3);";
  home.edit(|code| code.replacen("fn main() {", crash, 1));
  wait_in_log(
    &supervised,
    "so the old shell stays",
    Duration::from_secs(60),
  );
  wait_in_log(&supervised, "its build is kept as", Duration::from_secs(90));
  assert!(!home.0.join("cache/crabshell/last-good.key").exists());
  let killed = Command::new("kill")
    .args(["-KILL", &first.to_string()])
    .status();
  assert!(killed.expect("kill runs").success());
  let starts = home.wait_for_starts(2, Duration::from_secs(20));
  assert_eq!(starts.last().expect("a start").0, "last-good", "{starts:?}");
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  // The old shell's crash, then two of the new build's three.
  assert_eq!(log.matches("starting it again in").count(), 3, "{log}");
}

/// Crashes for over a minute, so a timer left from an earlier start would
/// have fired by then.
#[test]
#[ignore = "waits 65 s"]
fn a_shell_that_keeps_crashing_is_never_kept_as_last_good() {
  let home = Home::new("run-never-good");
  home.fake_config("crash");
  let supervised = home.supervise();
  std::thread::sleep(Duration::from_secs(65));
  assert!(home.starts().len() >= 6, "{:?}", home.starts());
  assert!(!home.0.join("cache/crabshell/last-good").exists());
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
}

impl Home {
  /// Edits the config's `src/main.rs`.
  fn edit(&self, change: impl FnOnce(String) -> String) {
    let main = self.config().join("src/main.rs");
    let code = std::fs::read_to_string(&main).expect("the fake");
    // Atomic rename so cargo never sees a 0-byte truncated main.rs mid-write.
    let tmp = self.config().join("src/.main.rs.tmp");
    std::fs::write(&tmp, change(code)).expect("edited");
    std::fs::rename(&tmp, &main).expect("renamed");
  }

  /// The process ids the fake wrote when told to save.
  fn saves(&self) -> Vec<u32> {
    let text = std::fs::read_to_string(self.config().join("saves")).unwrap_or_default();
    text
      .lines()
      .map(|line| line.parse().expect("a pid"))
      .collect()
  }

  /// The process ids of the fakes started beside an old shell.
  fn besides(&self) -> Vec<u32> {
    let text = std::fs::read_to_string(self.config().join("besides")).unwrap_or_default();
    text
      .lines()
      .map(|line| line.parse().expect("a pid"))
      .collect()
  }

  /// Each `alone` the fakes heard: the process id and the time in ms.
  fn alones(&self) -> Vec<(u32, u128)> {
    let text = std::fs::read_to_string(self.config().join("alones")).unwrap_or_default();
    let line = |line: &str| {
      let (pid, at) = line.split_once(' ').expect("a pid and a time");
      (pid.parse().expect("a pid"), at.parse().expect("a time"))
    };
    text.lines().map(line).collect()
  }

  /// Waits up to `limit` for the fake told to exit to write its process
  /// id and the time in ms.
  fn wait_for_exit(&self, limit: Duration) -> (u32, u128) {
    let deadline = Instant::now() + limit;
    loop {
      let text = std::fs::read_to_string(self.config().join("exits")).unwrap_or_default();
      if let Some(line) = text.lines().next() {
        let (pid, at) = line.split_once(' ').expect("a pid and a time");
        return (pid.parse().expect("a pid"), at.parse().expect("a time"));
      }
      assert!(Instant::now() < deadline, "no exit within {limit:?}");
      std::thread::sleep(Duration::from_millis(20));
    }
  }
}

#[test]
fn an_edit_starts_the_new_build_beside_the_old_shell_until_it_is_ready() {
  let home = Home::new("reload");
  home.fake_config("stay");
  // An old shell told to exit before the new one is ready exits first.
  std::fs::write(home.config().join("slow"), "").expect("written");
  let supervised = home.supervise();
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  // Two saves close together build once.
  home.edit(|code| code + "// an edit\n");
  std::thread::sleep(Duration::from_millis(50));
  home.edit(|code| code + "// another\n");
  let starts = home.wait_for_starts(2, Duration::from_secs(60));
  assert_eq!(starts.len(), 2, "{starts:?}");
  assert_eq!(starts[1].0, "build");
  let (exited, at) = home.wait_for_exit(Duration::from_secs(5));
  assert_eq!((home.saves(), exited), (vec![first], first));
  assert!(
    at >= starts[1].2,
    "the old shell ran until the new one started"
  );
  let deadline = Instant::now() + Duration::from_secs(5);
  while alive(first) || home.alones().len() < 2 {
    assert!(Instant::now() < deadline, "{:?}", home.alones());
    std::thread::sleep(Duration::from_millis(20));
  }
  let alones = home.alones();
  assert_eq!(alones.len(), 2, "{alones:?}");
  assert_eq!(alones[0].0, first, "alone at once, with no old shell");
  assert_eq!(alones[1].0, starts[1].1);
  assert!(alones[1].1 >= at, "alone once the old shell exited");
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(
    log.contains("asking the shell to save for a reload"),
    "{log}"
  );
  assert_eq!(log.matches("the build took").count(), 2, "{log}");
  assert!(log.contains("reloaded with no gap"), "{log}");
  assert!(
    log.contains("the old shell ended (exit status: 0)"),
    "{log}"
  );
}

#[test]
fn a_shell_that_cant_hand_off_is_ended_without_saving() {
  let home = Home::new("reload-mute");
  home.fake_config("mute");
  let supervised = home.supervise();
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  home.edit(|code| code + "// an edit\n");
  let starts = home.wait_for_starts(2, Duration::from_secs(60));
  assert_eq!(starts.len(), 2, "{starts:?}");
  assert!(home.saves().is_empty(), "nothing saved");
  assert!(!alive(first));
  std::thread::sleep(Duration::from_millis(300));
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(
    log.contains("the shell can't hand off, so it ends without saving"),
    "{log}"
  );
  assert!(log.contains("reloaded with"), "{log}");
  assert!(!log.contains("reloaded with no gap"), "{log}");
}

#[test]
fn a_reload_the_shell_asks_for_starts_the_same_build_again() {
  let home = Home::new("asked-reload");
  home.fake_config("reload");
  let supervised = home.supervise();
  let starts = home.wait_for_starts(2, Duration::from_secs(60));
  assert_eq!(starts.len(), 2, "{starts:?}");
  let (exited, _) = home.wait_for_exit(Duration::from_secs(5));
  assert_eq!((home.saves(), exited), (vec![starts[0].1], starts[0].1));
  std::thread::sleep(Duration::from_millis(300));
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(log.contains("the shell asked for a reload"), "{log}");
  assert!(
    log.contains("nothing in the build changed; starting it again"),
    "{log}"
  );
  assert!(log.contains("reloaded with no gap"), "{log}");
  assert_eq!(home.starts().len(), 2, "asked once");
}

#[test]
fn a_broken_edit_keeps_the_shell_and_says_why() {
  let home = Home::new("broken-edit");
  home.fake_config("stay");
  let bus = PrivateBus::start(&home);
  let supervised = home.supervise_on(Some(&bus));
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  home.edit(|code| code + "fn broken() {\n");
  let notes = bus.wait_for(1, Duration::from_secs(60));
  assert_eq!(notes.len(), 1, "{notes:?}");
  assert_eq!(notes[0].0, "Your Crabshell config didn't build");
  let problem = notes[0].1.clone();
  assert!(alive(first), "the old shell runs on");
  assert_eq!(home.starts().len(), 1);
  // Sending it left nothing that wakes the supervisor.
  std::thread::sleep(Duration::from_millis(500));
  let before = switches(supervised.pid());
  std::thread::sleep(Duration::from_secs(2));
  assert_eq!(switches(supervised.pid()), before, "it woke while idle");

  home.edit(|code| code.replace("fn broken() {\n", ""));
  let starts = home.wait_for_starts(2, Duration::from_secs(60));
  assert_eq!(starts.len(), 2, "fixing it reloads");
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(log.contains("the running shell stays"), "{log}");
  assert!(is_compiler_error(&log, &problem), "{problem:?}\n{log}");
}

#[test]
fn edits_that_change_nothing_dont_reload() {
  let home = Home::new("no-change");
  home.fake_config("stay");
  let supervised = home.supervise();
  home.wait_for_starts(1, Duration::from_secs(60));
  // Not the config's sources: no build at all.
  std::fs::write(home.config().join("notes.txt"), "mine").expect("written");
  std::fs::write(home.config().join("src/.main.rs.swp"), "vim").expect("written");
  std::thread::sleep(Duration::from_secs(1));
  // A new directory builds, and so does a file in it once that build is
  // done, but the program stays the same.
  std::fs::create_dir(home.config().join("src/more")).expect("a directory");
  let same = "nothing in the build changed";
  wait_in_log_times(&supervised, same, 1, Duration::from_secs(60));
  std::fs::write(home.config().join("src/more/unused.rs"), "// mine").expect("written");
  wait_in_log_times(&supervised, same, 2, Duration::from_secs(60));
  // Time for a third build, which mustn't come.
  std::thread::sleep(Duration::from_secs(1));
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert_eq!(
    log.matches("the config changed; building it").count(),
    2,
    "{log}"
  );
  assert_eq!(
    log.matches("nothing in the build changed").count(),
    2,
    "{log}"
  );
  assert_eq!(home.starts().len(), 1);
}

#[test]
fn a_shell_that_ignores_save_is_killed_after_5_s() {
  let home = Home::new("deaf");
  home.fake_config("deaf");
  let supervised = home.supervise();
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  home.edit(|code| code + "// an edit\n");
  // Asked after `asked_after` and by `asked_by`, however long the build
  // took.
  let deadline = Instant::now() + Duration::from_secs(60);
  let mut asked_after = Instant::now();
  loop {
    let looked = Instant::now();
    if supervised.log().contains("asking the shell to save") {
      break;
    }
    asked_after = looked;
    assert!(Instant::now() < deadline, "{}", supervised.log());
    std::thread::sleep(Duration::from_millis(10));
  }
  let asked_by = Instant::now();
  // A second edit while the reload waits doesn't put off the kill.
  std::thread::sleep(Duration::from_millis(2500));
  home.edit(|code| code + "// another\n");
  // Killed after `last_alive` and by `dead_by`.
  let mut last_alive = Instant::now();
  loop {
    let looked = Instant::now();
    if !alive(first) {
      break;
    }
    last_alive = looked;
    assert!(Instant::now() < deadline, "{}", supervised.log());
    std::thread::sleep(Duration::from_millis(10));
  }
  let dead_by = Instant::now();
  // The longest and shortest the wait could have been, so a late look
  // can't fail it.
  let longest = dead_by - asked_after;
  let shortest = last_alive.saturating_duration_since(asked_by);
  assert!(longest >= Duration::from_secs(5), "{longest:?}");
  assert!(shortest < Duration::from_millis(7500), "{shortest:?}");
  let starts = home.wait_for_starts(2, Duration::from_secs(60));
  assert_eq!(starts.len(), 2, "{starts:?}");
  assert!(home.saves().is_empty());
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(log.contains("didn't end within 5 s; killing it"), "{log}");
  assert_eq!(log.matches("asking the shell to save").count(), 1, "{log}");
  assert_eq!(log.matches("the build took").count(), 3, "{log}");
}

#[test]
fn an_edit_replaces_a_crashing_shell_at_once() {
  let home = Home::new("fix-crash");
  home.fake_config("crash");
  let supervised = home.supervise();
  let starts = home.wait_for_starts(3, Duration::from_secs(60));
  assert_eq!(starts.len(), 3, "{starts:?}");
  // The next restart is due 4 s after the third start. The fix ignores
  // the mode, so its build stays up.
  home.edit(|code| code.replace("\"crash\" =>", "\"crashes\" =>"));
  let starts = home.wait_for_starts(4, Duration::from_secs(60));
  assert_eq!(starts.len(), 4, "{starts:?}");
  let gap = starts[3].2 - starts[2].2;
  // The restart that was due doesn't start another.
  std::thread::sleep(Duration::from_millis(4500 - gap.min(4500) as u64 + 500));
  assert_eq!(home.starts().len(), 4, "{:?}", home.starts());
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
}

/// Reloads just before the old shell turns 60 s old, so its healthy
/// timer fires after the new build replaced it on disk.
#[test]
#[ignore = "waits 60 s"]
fn a_reload_never_keeps_the_new_build_before_it_runs() {
  let home = Home::new("reload-at-60");
  home.fake_config("deaf");
  let supervised = home.supervise();
  home.wait_for_starts(1, Duration::from_secs(60));
  let program = home.0.join("cache/crabshell/target/debug/fake-shell");
  let old = std::fs::read(&program).expect("built");
  std::thread::sleep(Duration::from_secs(57));
  // A change to the program's bytes, which a comment wouldn't make.
  home.edit(|code| code.replace("expect(\"a record\")", "expect(\"the record\")"));
  let starts = home.wait_for_starts(2, Duration::from_secs(60));
  assert_eq!(starts.len(), 2, "{starts:?}");
  let kept = std::fs::read(home.0.join("cache/crabshell/last-good")).expect("kept");
  assert!(kept == old, "last-good is the program that ran 60 s");
  assert!(kept != std::fs::read(&program).expect("rebuilt"));
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
}

#[test]
fn stopping_during_a_reload_ends_both() {
  let home = Home::new("stop-reload");
  home.fake_config("deaf");
  let supervised = home.supervise();
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  home.edit(|code| code + "// an edit\n");
  // The build is done and the reload waits on a shell that won't save.
  wait_in_log(
    &supervised,
    "asking the shell to save",
    Duration::from_secs(60),
  );
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(60));
  assert_eq!(code, Some(0), "{log}");
  // Ended by SIGTERM, before a 5 s kill.
  assert!(!log.contains("killing it"), "{log}");
  assert!(!alive(first));
  assert_eq!(home.starts().len(), 1, "the new build never started");
}

#[test]
fn a_write_through_a_symlink_rebuilds() {
  let home = Home::new("symlink");
  home.fake_config("stay");
  let elsewhere = home.0.join("elsewhere");
  std::fs::create_dir(&elsewhere).expect("a directory");
  std::fs::write(elsewhere.join("linked.rs"), "// mine").expect("written");
  std::os::unix::fs::symlink(
    elsewhere.join("linked.rs"),
    home.config().join("src/linked.rs"),
  )
  .expect("a link");
  let supervised = home.supervise();
  home.wait_for_starts(1, Duration::from_secs(60));
  std::fs::write(elsewhere.join("linked.rs"), "// changed").expect("written");
  std::thread::sleep(Duration::from_millis(1500));
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert_eq!(
    log.matches("the config changed; building it").count(),
    1,
    "{log}"
  );
}

#[test]
fn an_edit_during_the_first_build_rebuilds() {
  let home = Home::new("edit-while-building");
  home.fake_config("stay");
  // A build script that holds the first build up for 3 s.
  std::fs::write(
    home.config().join("build.rs"),
    "fn main() {\n  println!(\"cargo::rerun-if-changed=build.rs\");\n  \
     std::thread::sleep(std::time::Duration::from_secs(3));\n}\n",
  )
  .expect("written");
  let supervised = home.supervise();
  std::thread::sleep(Duration::from_millis(1500));
  home.edit(|code| code + "// an edit\n");
  let starts = home.wait_for_starts(1, Duration::from_secs(60));
  assert_eq!(starts.len(), 1);
  std::thread::sleep(Duration::from_millis(1500));
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(
    log.contains("the config changed; building it"),
    "the edit was missed: {log}"
  );
}

#[test]
fn a_new_build_that_crashes_before_ready_leaves_the_old_shell_running() {
  let home = Home::new("crash-before-ready");
  home.fake_config("stay");
  let bus = PrivateBus::start(&home);
  let supervised = home.supervise_on(Some(&bus));
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  let crash = "fn main() {\n  std::process::exit(3);";
  home.edit(|code| code.replacen("fn main() {", crash, 1));
  let notes = bus.wait_for(1, Duration::from_secs(60));
  assert_eq!(notes.len(), 1, "{notes:?}");
  assert_eq!(notes[0].0, "Your Crabshell config didn't start");
  assert!(notes[0].1.contains("exit status: 3"), "{notes:?}");
  assert!(alive(first), "the old shell runs on");
  assert_eq!(home.saves(), [first]);
  // The fix reloads the old shell, which was still the running one.
  home.edit(|code| code.replacen(crash, "fn main() {", 1));
  let starts = home.wait_for_starts(2, Duration::from_secs(60));
  assert_eq!(starts.len(), 2, "{starts:?}");
  assert_eq!(home.wait_for_exit(Duration::from_secs(5)).0, first);
  std::thread::sleep(Duration::from_millis(300));
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(log.contains("so the old shell stays"), "{log}");
  assert_eq!(log.matches("reloaded with no gap").count(), 1, "{log}");
}

#[test]
fn stopping_while_the_new_shell_starts_ends_both() {
  let home = Home::new("stop-swap");
  home.fake_config("stay");
  let supervised = home.supervise();
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  // The new build never says ready, so the old one stays beside it.
  let hang = "fn main() {\n  std::thread::sleep(std::time::Duration::from_secs(3600));";
  home.edit(|code| code.replacen("fn main() {", hang, 1));
  let deadline = Instant::now() + Duration::from_secs(60);
  while home.saves().is_empty() {
    assert!(Instant::now() < deadline, "no save");
    std::thread::sleep(Duration::from_millis(50));
  }
  std::thread::sleep(Duration::from_millis(300));
  let pid = supervised.pid();
  let children = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"))
    .expect("the supervisor's children");
  let children: Vec<u32> = children
    .split_whitespace()
    .map(|child| child.parse().expect("a pid"))
    .collect();
  assert_eq!(children.len(), 2, "both shells run: {children:?}");
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(!alive(first), "{log}");
  assert!(children.iter().all(|&child| !alive(child)), "{log}");
}

/// When process `pid` was forked, in ms since boot.
fn forked_at(pid: u32) -> u128 {
  let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).expect("its stat");
  let (_, fields) = stat.rsplit_once(')').expect("a stat line");
  // The 22nd field, in USER_HZ ticks: 100 a second on Linux.
  let ticks: u128 = fields
    .split_whitespace()
    .nth(19)
    .expect("a start")
    .parse()
    .expect("ticks");
  ticks * 10
}

/// Waits for `pid` to end. After an edit the new shell records its start
/// while the old one is still exiting.
fn wait_until_gone(pid: u32) {
  let deadline = Instant::now() + Duration::from_secs(10);
  while alive(pid) {
    assert!(Instant::now() < deadline, "{pid} still runs");
    std::thread::sleep(Duration::from_millis(20));
  }
}

/// Waits up to `limit` for `needle` in the supervisor's log.
fn wait_in_log(supervised: &common::Supervised, needle: &str, limit: Duration) {
  wait_in_log_times(supervised, needle, 1, limit);
}

/// Waits up to `limit` for `needle` to be in the log `times` times.
fn wait_in_log_times(supervised: &common::Supervised, needle: &str, times: usize, limit: Duration) {
  let deadline = Instant::now() + limit;
  while plain(&supervised.log()).matches(needle).count() < times {
    assert!(
      Instant::now() < deadline,
      "no {needle:?} {times} times: {}",
      supervised.log()
    );
    std::thread::sleep(Duration::from_millis(50));
  }
}

/// `log` without terminal color codes, which cargo writes when CI sets
/// `CARGO_TERM_COLOR=always`.
fn plain(log: &str) -> String {
  let mut out = String::with_capacity(log.len());
  let mut chars = log.chars();
  while let Some(c) = chars.next() {
    if c == '\x1b' {
      // An escape runs to its final letter, as in `ESC [ 1 ; 92 m`.
      for c in chars.by_ref() {
        if c.is_ascii_alphabetic() {
          break;
        }
      }
    } else {
      out.push(c);
    }
  }
  out
}

/// A `main` that sleeps before it connects, so the build never says ready.
const HANG: &str = "fn main() {\n  std::thread::sleep(std::time::Duration::from_secs(3600));";

#[test]
fn a_new_build_never_ready_is_killed_after_10_s_and_the_old_shell_stays() {
  let home = Home::new("never-ready");
  home.fake_config("stay");
  let bus = PrivateBus::start(&home);
  let supervised = home.supervise_on(Some(&bus));
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  home.edit(|code| code.replacen("fn main() {", HANG, 1));
  wait_in_log(
    &supervised,
    "starting the new build beside it",
    Duration::from_secs(60),
  );
  let started = Instant::now();
  let notes = bus.wait_for(1, Duration::from_secs(30));
  let waited = started.elapsed();
  assert!(
    (Duration::from_secs(9)..Duration::from_secs(13)).contains(&waited),
    "{waited:?}"
  );
  assert_eq!(notes[0].0, "Your Crabshell config didn't start");
  assert!(notes[0].1.contains("wasn't ready within 10 s"), "{notes:?}");
  assert!(alive(first), "the old shell runs on");
  // A fix reloads it as usual.
  home.edit(|code| code.replacen(HANG, "fn main() {", 1));
  let starts = home.wait_for_starts(2, Duration::from_secs(60));
  assert_eq!(starts.len(), 2, "{starts:?}");
  assert_eq!(home.wait_for_exit(Duration::from_secs(5)).0, first);
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(log.contains("killing it"), "{log}");
}

#[test]
fn an_edit_while_the_new_shell_starts_replaces_it_beside_the_old_one() {
  let home = Home::new("replace-starting");
  home.fake_config("stay");
  let supervised = home.supervise();
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  home.edit(|code| code.replacen("fn main() {", HANG, 1));
  wait_in_log(
    &supervised,
    "starting the new build beside it",
    Duration::from_secs(60),
  );
  home.edit(|code| code.replacen(HANG, "fn main() {", 1));
  let starts = home.wait_for_starts(2, Duration::from_secs(60));
  assert_eq!(starts.len(), 2, "{starts:?}");
  assert_eq!(home.wait_for_exit(Duration::from_secs(5)).0, first);
  std::thread::sleep(Duration::from_millis(300));
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(
    log.contains("ending the new shell, which isn't ready yet"),
    "{log}"
  );
  assert!(log.contains("ended for a newer build"), "{log}");
  assert!(!log.contains("so the old shell stays"), "{log}");
  // The ended shell read what it saved, so it saved again for the next.
  assert_eq!(home.saves(), [first, first]);
  assert_eq!(home.besides(), [starts[1].1], "started beside the old one");
}

/// A program the shell started connects and says `ready` in its place:
/// the kernel says who connected, so it doesn't count.
#[test]
fn a_connection_from_another_process_isnt_the_shells() {
  let home = Home::new("stray");
  home.fake_config("stray");
  let supervised = home.supervise();
  wait_in_log(&supervised, "the build took", Duration::from_secs(60));
  std::thread::sleep(Duration::from_millis(1500));
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(!log.contains("the shell is ready"), "{log}");
}

#[test]
fn a_new_build_that_dies_right_after_connecting_leaves_the_old_shell() {
  let home = Home::new("dies-connected");
  home.fake_config("stay");
  let supervised = home.supervise();
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  let late = "  if mode.trim() != \"late\" {";
  let dies = "  std::process::exit(4);\n  if mode.trim() != \"late\" {";
  home.edit(|code| code.replacen(late, dies, 1));
  wait_in_log(
    &supervised,
    "so the old shell stays",
    Duration::from_secs(60),
  );
  assert!(alive(first), "the old shell runs on");
  // The old shell's connection is still its own: a fix reloads it.
  home.edit(|code| code.replacen(dies, late, 1));
  let starts = home.wait_for_starts(2, Duration::from_secs(60));
  assert_eq!(starts.len(), 2, "{starts:?}");
  assert_eq!(home.wait_for_exit(Duration::from_secs(5)).0, first);
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(log.contains("exit status: 4"), "{log}");
}

/// The supervisor's children: the shells running.
fn shells(supervised: &common::Supervised) -> Vec<u32> {
  let pid = supervised.pid();
  let children = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"))
    .expect("the supervisor's children");
  children
    .split_whitespace()
    .map(|child| child.parse().expect("a pid"))
    .collect()
}

/// The old shell crashes while the new one starts slowly: the new one is
/// the only shell then, and isn't killed for being late.
#[test]
fn a_new_shell_left_alone_by_a_crash_is_never_late() {
  let home = Home::new("old-crashes");
  home.fake_config("stay");
  let supervised = home.supervise();
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  home.edit(|code| code.replacen("fn main() {", HANG, 1));
  wait_in_log(
    &supervised,
    "starting the new build beside it",
    Duration::from_secs(60),
  );
  std::thread::sleep(Duration::from_millis(300));
  let new: Vec<u32> = shells(&supervised)
    .into_iter()
    .filter(|&pid| pid != first)
    .collect();
  assert_eq!(new.len(), 1, "{new:?}");
  let killed = std::process::Command::new("kill")
    .args(["-KILL", &first.to_string()])
    .status()
    .expect("kill runs");
  assert!(killed.success());
  std::thread::sleep(Duration::from_secs(12));
  assert!(alive(new[0]), "the new shell runs on");
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(log.contains("the old shell ended"), "{log}");
  assert!(!log.contains("wasn't ready"), "{log}");
}

/// The new build can't start, so the old shell stays; nothing ends it 10 s
/// later for a new shell that never came.
#[test]
fn a_new_build_that_cant_start_leaves_the_old_shell_for_good() {
  let home = Home::new("cant-start");
  home.fake_config("stay");
  let bus = PrivateBus::start(&home);
  let supervised = home.supervise_on(Some(&bus));
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  // A linker that writes a program whose interpreter doesn't exist, so
  // starting it fails.
  let linker = home.0.join("bad-linker");
  write_program(
    &linker,
    "#!/bin/sh\nwhile [ $# -gt 0 ]; do [ \"$1\" = -o ] && out=$2; shift; done\n\
     printf '#!/nonexistent/crabshell-test\\n' > \"$out\"\nchmod +x \"$out\"\n",
  );
  std::fs::create_dir_all(home.config().join(".cargo")).expect("a directory");
  std::fs::write(
    home.config().join(".cargo/config.toml"),
    format!(
      "[build]\nrustflags = [\"-C\", \"linker={}\"]\n",
      linker.display()
    ),
  )
  .expect("written");
  home.edit(|code| code + "// an edit\n");
  let notes = bus.wait_for(1, Duration::from_secs(120));
  assert_eq!(notes[0].0, "Your Crabshell config didn't start");
  assert!(notes[0].1.contains("didn't start"), "{notes:?}");
  std::thread::sleep(Duration::from_secs(12));
  assert!(alive(first), "the old shell runs on");
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(!log.contains("wasn't ready"), "{log}");
  assert!(!log.contains("killing it"), "{log}");
}

/// A `main` that becomes a process ignoring SIGTERM, as a shell whose loop
/// is stuck would.
const DEAF_HANG: &str = "fn main() {\n  use std::os::unix::process::CommandExt;\n  \
  let _ = std::process::Command::new(\"sh\").args([\"-c\", \"trap '' TERM; exec sleep 3600\"]).exec();";

/// The old shell crashes while the new one, which ignores SIGTERM, is
/// being replaced: the new one is still killed, and the newest build
/// starts at once, not as a crash's restart.
#[test]
fn a_shell_being_replaced_is_killed_and_the_newest_starts_when_the_old_one_crashes() {
  let home = Home::new("replaced-alone");
  home.fake_config("stay");
  let supervised = home.supervise();
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  home.edit(|code| code.replacen("fn main() {", DEAF_HANG, 1));
  wait_in_log(
    &supervised,
    "starting the new build beside it",
    Duration::from_secs(60),
  );
  home.edit(|code| code.replacen(DEAF_HANG, "fn main() {", 1));
  wait_in_log(
    &supervised,
    "ending the new shell, which isn't ready yet",
    Duration::from_secs(60),
  );
  let killed = std::process::Command::new("kill")
    .args(["-KILL", &first.to_string()])
    .status()
    .expect("kill runs");
  assert!(killed.success());
  let starts = home.wait_for_starts(2, Duration::from_secs(15));
  assert_eq!(starts.len(), 2, "{starts:?}\n{}", supervised.log());
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(log.contains("which starts now"), "{log}");
  assert!(!log.contains("starting it again in"), "not a crash: {log}");
}

/// Told to stop, the supervisor ends a shell that ignores SIGTERM 5 s
/// later, rather than waiting on it.
#[test]
fn a_shell_that_ignores_sigterm_is_killed_when_run_stops() {
  let home = Home::new("deaf-stop");
  home.fake_config("stay");
  home.edit(|code| code.replacen("fn main() {", DEAF_HANG, 1));
  let supervised = home.supervise();
  wait_in_log(&supervised, "the build took", Duration::from_secs(60));
  std::thread::sleep(Duration::from_millis(500));
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(8));
  assert_eq!(code, Some(0), "{log}");
  assert!(log.contains("killing it"), "{log}");
}

/// An edit saved while the shell holds a session lock builds as usual,
/// defers the reload without killing the locked shell, and reloads as
/// soon as the shell unlocks.
#[test]
fn an_edit_while_locked_waits_until_unlocked_to_reload() {
  let home = Home::new("lock-defer");
  home.fake_config("lock");
  let supervised = home.supervise();
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  std::fs::write(home.config().join("lock"), "").expect("locked");
  std::thread::sleep(Duration::from_millis(150));

  home.edit(|code| code + "// edit while locked\n");
  wait_in_log(
    &supervised,
    "deferring the reload until it unlocks",
    Duration::from_secs(60),
  );
  // Still running and untouched past SAVE_LIMIT.
  std::thread::sleep(Duration::from_secs(6));
  assert!(alive(first), "the locked shell stays up");
  assert_eq!(home.starts().len(), 1, "no new shell started while locked");

  std::fs::remove_file(home.config().join("lock")).expect("unlocked");
  let starts = home.wait_for_starts(2, Duration::from_secs(15));
  assert_eq!(starts.len(), 2, "{starts:?}\n{}", supervised.log());
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(log.contains("starting the deferred reload"), "{log}");
  assert!(!log.contains("killing it"), "{log}");
}

/// Locking while the supervisor was blocked in a build (so `handoff`
/// already went out before `locked` was read) cancels the 5 s kill timer
/// and reloads once unlocked.
#[test]
fn locking_during_a_handoff_cancels_the_kill_timer_and_reloads_on_unlock() {
  let home = Home::new("lock-race-handoff");
  home.fake_config("lock");
  let supervised = home.supervise();
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  // Hold back the unsolicited `locked` line so the supervisor still sends
  // `handoff` first; the shell then answers `locked`.
  std::fs::write(home.config().join("silent-lock"), "").expect("silent");
  std::fs::write(home.config().join("lock"), "").expect("locked");
  std::thread::sleep(Duration::from_millis(100));

  home.edit(|code| code + "// edit racing lock\n");
  wait_in_log(
    &supervised,
    "deferring the reload until it unlocks",
    Duration::from_secs(60),
  );
  std::thread::sleep(Duration::from_secs(6));
  assert!(alive(first), "SAVE_LIMIT kill timer was cancelled");
  assert_eq!(home.starts().len(), 1);

  std::fs::remove_file(home.config().join("lock")).expect("unlocked");
  let starts = home.wait_for_starts(2, Duration::from_secs(15));
  assert_eq!(starts.len(), 2, "{starts:?}\n{}", supervised.log());
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(!log.contains("killing it"), "{log}");
}

/// Locking while the new shell is still starting beside the old one ends
/// the unready new shell quietly (no failure notification), restores the
/// old shell, and reloads once it unlocks.
#[test]
fn locking_while_the_new_shell_is_starting_defers_without_notifying() {
  let home = Home::new("lock-mid-start");
  home.fake_config("lock");
  let bus = PrivateBus::start(&home);
  let supervised = home.supervise_on(Some(&bus));
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  // Make the next build wait before saying `ready`.
  std::fs::write(home.config().join("slow"), "").expect("slow");
  home.edit(|code| code.replace("Duration::from_millis(300)", "Duration::from_secs(30)"));
  wait_in_log(
    &supervised,
    "starting the new build beside it",
    Duration::from_secs(60),
  );
  // Lock on the old shell before the new one is ready.
  std::fs::write(home.config().join("lock"), "").expect("locked");
  wait_in_log(
    &supervised,
    "before the new shell was ready; deferring the reload until it unlocks",
    Duration::from_secs(15),
  );
  assert!(alive(first), "the locked old shell stays up");
  // Let the subsequent deferred reload become ready promptly once unlocked.
  std::fs::remove_file(home.config().join("slow")).expect("fast again");
  std::fs::remove_file(home.config().join("lock")).expect("unlocked");
  let starts = home.wait_for_starts(2, Duration::from_secs(15));
  assert_eq!(starts.len(), 2, "{starts:?}\n{}", supervised.log());
  assert!(
    bus.notifications().is_empty(),
    "deferring shouldn't notify as a crash: {:?}",
    bus.notifications()
  );
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(!log.contains("wasn't ready"), "{log}");
}

/// If the old shell locks right as the new shell says `ready` and
/// receives `exit` while locked, the supervisor cancels the 5 s exit
/// kill timer and waits for `unlocked` before asking it to exit again.
#[test]
fn locking_as_the_new_shell_is_ready_holds_exit_until_unlocked() {
  let home = Home::new("lock-race-exit");
  home.fake_config("lock");
  let supervised = home.supervise();
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  std::fs::write(home.config().join("slow"), "").expect("slow");
  std::fs::write(home.config().join("silent-lock"), "").expect("silent");
  home.edit(|code| code + "// edit racing exit\n");
  wait_in_log(
    &supervised,
    "starting the new build beside it",
    Duration::from_secs(60),
  );
  // Lock silently during the 300 ms window before the new shell says `ready`,
  // so the supervisor writes `exit` and the old shell answers `locked`.
  std::fs::write(home.config().join("lock"), "").expect("locked");
  wait_in_log(
    &supervised,
    "waiting for it to unlock before exiting",
    Duration::from_secs(15),
  );
  std::thread::sleep(Duration::from_secs(6));
  assert!(
    alive(first),
    "old shell stays alive while locked past SAVE_LIMIT"
  );
  assert!(
    !home.config().join("alones").exists()
      || std::fs::read_to_string(home.config().join("alones"))
        .unwrap_or_default()
        .lines()
        .count()
        < 2,
    "new shell doesn't go alone before the old shell exits"
  );

  std::fs::remove_file(home.config().join("lock")).expect("unlocked");
  wait_in_log(&supervised, "the old shell ended", Duration::from_secs(10));
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(!log.contains("killing it"), "{log}");
}

/// Asks the supervisor for the next build's outcome, as `crabshell use`
/// does, and checks it agreed to tell.
fn ask_for_the_build(home: &Home, supervised: &common::Supervised) -> UnixStream {
  let socket = (home.0).join(format!("run/crabshell/control-{}.sock", supervised.pid()));
  let mut stream = UnixStream::connect(socket).expect("the supervisor");
  stream.write_all(b"report-build\n").expect("asked");
  stream
    .set_read_timeout(Some(Duration::from_secs(60)))
    .expect("a limit");
  let mut answer = [0; 8];
  stream.read_exact(&mut answer).expect("an answer");
  assert_eq!(&answer, b"waiting\n");
  stream
}

/// The outcome the supervisor reports on `stream`, then closes.
fn outcome(mut stream: UnixStream) -> String {
  let mut said = String::new();
  stream.read_to_string(&mut said).expect("the outcome");
  said
}

#[test]
fn a_build_report_waits_asleep_and_tells_each_outcome() {
  let home = Home::new("report");
  home.fake_config("stay");
  let bus = PrivateBus::start(&home);
  let supervised = home.supervise_on(Some(&bus));
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  let waiting = ask_for_the_build(&home, &supervised);
  // Waiting costs the supervisor nothing: only the build will wake it.
  std::thread::sleep(Duration::from_millis(500));
  let before = switches(supervised.pid());
  std::thread::sleep(Duration::from_secs(2));
  assert_eq!(switches(supervised.pid()), before, "it woke while idle");
  std::fs::create_dir(home.config().join("src/more")).expect("a directory");
  assert_eq!(outcome(waiting), "unchanged\n");

  let waiting = ask_for_the_build(&home, &supervised);
  home.edit(|code| code + "fn broken() {\n");
  let said = outcome(waiting);
  let problem = said.strip_prefix("failed\n").expect("it failed").trim_end();
  assert!(alive(first), "the old shell runs on");

  let waiting = ask_for_the_build(&home, &supervised);
  let crash = "fn main() {\n  std::process::exit(3);";
  home.edit(|code| {
    code
      .replace("fn broken() {\n", "")
      .replacen("fn main() {", crash, 1)
  });
  let said = outcome(waiting);
  let how = said.strip_prefix("didnt-start\n").expect("it didn't start");
  assert!(how.contains("exit status: 3"), "{how}");
  assert!(alive(first), "the old shell runs on");

  let waiting = ask_for_the_build(&home, &supervised);
  home.edit(|code| code.replacen(crash, "fn main() {", 1));
  assert_eq!(outcome(waiting), "reloaded\n");
  // It says `ready` before it records its start.
  let starts = home.wait_for_starts(2, Duration::from_secs(10));
  assert_eq!(starts.len(), 2, "{starts:?}");
  assert!(alive(starts.last().expect("a start").1), "{starts:?}");
  assert!(!alive(first), "replaced");
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(is_compiler_error(&log, problem), "{problem:?}\n{log}");
}

#[test]
fn a_build_report_says_when_last_good_takes_over() {
  let home = Home::new("report-fallback");
  // It can't hand off, so the new build starts once it has gone.
  home.fake_config("mute");
  home.fake_last_good();
  let supervised = home.supervise();
  home.wait_for_starts(2, Duration::from_secs(60));
  let waiting = ask_for_the_build(&home, &supervised);
  home.edit(|code| code.replacen("fn main() {", "fn main() {\n  std::process::exit(1);", 1));
  let said = outcome(waiting);
  let how = said.strip_prefix("fell-back\n").expect("it fell back");
  assert!(how.contains("exit status: 1"), "{how}");
  // Told as it is due, a second before it starts.
  let starts = home.wait_for_starts(3, Duration::from_secs(60));
  let names: Vec<String> = starts.into_iter().map(|(name, ..)| name).collect();
  assert_eq!(
    names.last().map(String::as_str),
    Some("last-good"),
    "{names:?}"
  );
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
}

/// A config crate for `crabshell use` at `dir`, with `main` as its
/// program. It depends on a stub `crabshell` beside it, so it builds in
/// seconds, and has assets and a `target/` that mustn't be copied.
fn fake_source(dir: &Path, main: &str) {
  std::fs::create_dir_all(dir.join("src")).expect("a source");
  std::fs::create_dir_all(dir.join("crabshell/src")).expect("a stub");
  std::fs::create_dir_all(dir.join("assets")).expect("assets");
  std::fs::create_dir_all(dir.join("target")).expect("a target");
  std::fs::write(
    dir.join("Cargo.toml"),
    "[package]\nname = \"fake-shell\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
     [dependencies]\ncrabshell = { path = \"crabshell\" }\n\n[workspace]\n",
  )
  .expect("written");
  std::fs::write(
    dir.join("crabshell/Cargo.toml"),
    "[package]\nname = \"crabshell\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
  )
  .expect("written");
  std::fs::write(dir.join("crabshell/src/lib.rs"), "").expect("written");
  std::fs::write(dir.join("src/main.rs"), main).expect("written");
  std::fs::write(dir.join("assets/wall.txt"), "a wallpaper").expect("written");
  std::fs::write(dir.join("target/junk"), "build output").expect("written");
}

impl Home {
  /// The backups `crabshell use` made, oldest first.
  fn backups(&self) -> Vec<std::path::PathBuf> {
    let dir = self.0.join(".local/state/crabshell/backups");
    let mut found: Vec<_> = std::fs::read_dir(dir)
      .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
      .unwrap_or_default();
    found.sort();
    found
  }
}

fn read(path: impl AsRef<Path>) -> String {
  std::fs::read_to_string(path.as_ref())
    .unwrap_or_else(|error| panic!("{:?}: {error}", path.as_ref()))
}

#[test]
fn cleanup_ignores_names_a_switch_cannot_make() {
  let home = Home::new("cleanup-names");
  let backups = home.0.join(".local/state/crabshell/backups");
  let valid = backups.join("20240229-235959");
  std::fs::create_dir_all(&valid).expect("leap day");
  for name in [
    "99999999-999999",
    "20250229-000000",
    "20240431-000000",
    "20241201-240000",
    "20241201-006000",
    "20241201-000060",
    "20240229-235959-0",
    "20240229-235959-1",
    "20240229-235959-02",
  ] {
    std::fs::create_dir(backups.join(name)).expect("unrelated directory");
  }
  let prune = home.run(&["cleanup", "--prune"]);
  assert!(prune.status.success(), "{}", text(&prune.stderr));
  assert_eq!(
    text(&prune.stdout),
    format!("0 bytes\t{} (kept)\n", valid.display())
  );
  assert_eq!(std::fs::read_dir(backups).expect("backups").count(), 10);
}

#[test]
fn cleanup_refuses_to_delete_the_live_config_before_removing_any_backup() {
  let home = Home::new("cleanup-live");
  let backups = home.0.join(".local/state/crabshell/backups");
  let oldest = backups.join("20241201-100000");
  let live = backups.join("20241201-110000/config");
  for dir in [&oldest, &live, &backups.join("20241201-120000")] {
    std::fs::create_dir_all(dir).expect("backup");
  }
  std::fs::create_dir_all(home.config().parent().expect("config home")).expect("config home");
  std::os::unix::fs::symlink(&live, home.config()).expect("live config");
  let prune = home.run(&["cleanup", "--prune"]);
  assert_eq!(prune.status.code(), Some(1), "{}", text(&prune.stderr));
  assert!(oldest.is_dir() && home.config().is_dir());
}

#[test]
fn first_switch_refuses_a_backup_store_inside_the_config() {
  let home = Home::new("use-shared-home");
  let source = home.0.join("source");
  fake_source(&source, "fn main() {}");
  let first = home.run_with(
    &["use", source.to_str().expect("UTF-8")],
    home.0.join(".local/state").to_str().expect("UTF-8"),
  );
  assert_eq!(first.status.code(), Some(1));
  assert!(
    text(&first.stderr).contains("overlaps the active config"),
    "{}",
    text(&first.stderr)
  );
}

#[test]
fn first_switch_creates_the_backup_directory_for_locking() {
  let home = Home::new("use-first");
  let source = home.0.join("source");
  fake_source(&source, "fn main() {}");
  let first = home.run(&["use", source.to_str().expect("UTF-8")]);
  assert!(first.status.success(), "{}", text(&first.stderr));
  assert!(home.0.join(".local/state/crabshell/backups").is_dir());
  assert!(home.backups().is_empty());
}

#[test]
fn cleanup_reports_sizes_and_prunes_only_older_backups() {
  let home = Home::new("cleanup");
  let empty = home.run(&["cleanup", "--prune"]);
  assert!(empty.status.success(), "{}", text(&empty.stderr));
  assert!(text(&empty.stderr).contains("no backups"));

  let backups = home.0.join(".local/state/crabshell/backups");
  let old = backups.join("20261204-153012");
  let second = backups.join("20261204-153012-9");
  let latest = backups.join("20261204-153012-10");
  let partial = backups.join("20261204-153013.partial");
  let unrelated = backups.join("notes");
  for dir in [&old, &second, &latest, &partial, &unrelated] {
    std::fs::create_dir_all(dir.join("src")).expect("backup directory");
  }
  std::fs::write(old.join("src/main.rs"), "old").expect("old config");
  std::fs::write(latest.join("src/main.rs"), "latest").expect("latest config");
  let outside = home.0.join("outside");
  std::fs::create_dir(&outside).expect("outside directory");
  std::fs::write(outside.join("keep"), "outside").expect("outside file");
  std::os::unix::fs::symlink(&outside, old.join("link")).expect("link in backup");
  let linked = backups.join("20261204-153014");
  std::os::unix::fs::symlink(&outside, &linked).expect("link beside backups");

  let preview = home.run(&["cleanup"]);
  assert!(preview.status.success(), "{}", text(&preview.stderr));
  let old_size = 3 + old.join("link").symlink_metadata().expect("link").len();
  assert_eq!(
    text(&preview.stdout),
    format!(
      "{old_size} bytes\t{}\n0 bytes\t{}\n6 bytes\t{} (kept)\n",
      old.display(),
      second.display(),
      latest.display()
    )
  );
  assert!(
    old.exists() && second.exists(),
    "preview keeps every backup"
  );

  let lock = std::fs::File::open(&backups).expect("the backup directory");
  rustix::fs::flock(&lock, rustix::fs::FlockOperation::LockExclusive)
    .expect("a switch in progress");
  let busy = home.run(&["cleanup", "--prune"]);
  assert_eq!(busy.status.code(), Some(1), "{}", text(&busy.stderr));
  assert!(
    old.exists() && second.exists(),
    "a busy backup store is left alone"
  );
  drop(lock);

  for _ in 0..2 {
    let prune = home.run(&["cleanup", "--prune"]);
    assert!(prune.status.success(), "{}", text(&prune.stderr));
    assert!(!old.exists() && !second.exists(), "older backups removed");
    assert!(latest.is_dir() && partial.is_dir() && unrelated.is_dir());
    assert!(linked.is_symlink() && outside.join("keep").is_file());
  }
  let restore = home.run(&["use", "--restore"]);
  assert!(restore.status.success(), "{}", text(&restore.stderr));
  assert_eq!(read(home.config().join("src/main.rs")), "latest");
}

#[test]
fn use_refuses_what_isnt_a_config_and_the_config_itself() {
  let home = Home::new("use-refuse");
  std::fs::create_dir_all(home.config().join("src")).expect("a config");
  std::fs::write(home.config().join("Cargo.toml"), "[package]\n").expect("written");
  std::fs::write(home.config().join("src/main.rs"), "// mine").expect("written");
  let plain = home.0.join("plain");
  std::fs::create_dir_all(plain.join("src")).expect("a crate");
  std::fs::write(
    plain.join("Cargo.toml"),
    "[dependencies]\ncrabshell-services = \"0.13\"\n",
  )
  .expect("written");
  std::fs::write(plain.join("src/main.rs"), "fn main() {}").expect("written");
  fake_source(&home.config().join("inside"), "fn main() {}");
  let config = home.config();
  for (dir, why) in [
    (home.0.join("missing"), "can't read"),
    (plain, "isn't a Crabshell config"),
    (config.clone(), "is the config directory"),
    (config.join("inside"), "is the config directory"),
  ] {
    let done = home.run(&["use", dir.to_str().expect("UTF-8")]);
    assert_eq!(done.status.code(), Some(1), "{dir:?}");
    assert!(
      text(&done.stderr).contains(why),
      "{dir:?}: {}",
      text(&done.stderr)
    );
  }
  let restore = home.run(&["use", "--restore"]);
  assert_eq!(restore.status.code(), Some(1));
  assert!(
    text(&restore.stderr).contains("no backups"),
    "{}",
    text(&restore.stderr)
  );
  assert!(home.run(&["use", "--list"]).status.success());
  for line in [
    &["use"][..],
    &["use", "a", "b"][..],
    &["use", "--list", "a"][..],
  ] {
    assert_eq!(home.run(line).status.code(), Some(2), "{line:?}");
  }
  assert!(home.backups().is_empty(), "nothing backed up");
  assert_eq!(
    read(config.join("src/main.rs")),
    "// mine",
    "nothing changed"
  );
}

#[test]
fn use_backs_up_the_config_and_puts_the_new_one_in_its_place() {
  let home = Home::new("use-switch");
  let config = home.config();
  for dir in ["src/deep", "target", ".git"] {
    std::fs::create_dir_all(config.join(dir)).expect("a config");
  }
  std::fs::write(config.join("Cargo.toml"), "[package]\n").expect("written");
  std::fs::write(config.join("src/main.rs"), "// mine").expect("written");
  std::fs::write(config.join("src/deep/x.rs"), "// deep").expect("written");
  std::fs::write(config.join("notes.txt"), "notes").expect("written");
  std::fs::write(config.join("target/kept"), "build output").expect("written");
  std::fs::write(config.join(".git/HEAD"), "mine").expect("written");
  let source = home.0.join("showcase");
  fake_source(&source, "fn main() {}");
  std::fs::create_dir_all(source.join(".git")).expect("a repo");
  std::fs::write(source.join(".git/HEAD"), "the showcase's").expect("written");
  // Built in: a file a source names, and one the build script reads.
  std::fs::create_dir_all(source.join("src/ui")).expect("a module");
  std::fs::write(
    source.join("src/ui/wall.rs"),
    "const WALL: &[u8] = include_bytes! ( \"../../wall.png\" );",
  )
  .expect("written");
  std::fs::write(source.join("wall.png"), "a picture").expect("written");
  std::fs::write(source.join("build.rs"), "fn main() {}").expect("written");
  std::fs::write(source.join("Cargo.lock"), "# locked").expect("written");
  // Not built from: what a showcase keeps beside its config.
  std::fs::create_dir_all(source.join("captures")).expect("captures");
  std::fs::write(source.join("captures/demo.mp4"), "a video").expect("written");
  std::fs::write(source.join("README.md"), "a showcase").expect("written");

  let done = home.run(&["use", source.to_str().expect("UTF-8")]);
  assert!(done.status.success(), "{}", text(&done.stderr));
  let said = text(&done.stderr);
  assert!(
    said.contains("crabshell: left out README.md, captures; "),
    "{said}"
  );
  assert_eq!(read(config.join("wall.png")), "a picture");
  assert_eq!(read(config.join("build.rs")), "fn main() {}");
  assert_eq!(read(config.join("Cargo.lock")), "# locked");
  assert!(config.join("src/ui/wall.rs").is_file());
  assert!(!config.join("captures").exists(), "the videos stay out");
  assert!(!config.join("README.md").exists());
  assert!(said.contains("crabshell: switched to "), "{said}");
  assert!(
    said.contains("\ncrabshell: no `crabshell run` is running"),
    "{said}"
  );
  assert_eq!(
    read(config.join("Cargo.toml")),
    read(source.join("Cargo.toml"))
  );
  assert_eq!(read(config.join("src/main.rs")), "fn main() {}");
  assert_eq!(read(config.join("assets/wall.txt")), "a wallpaper");
  assert!(config.join("crabshell/src/lib.rs").is_file());
  assert!(
    !config.join("notes.txt").exists(),
    "what the new config lacks goes"
  );
  assert!(!config.join("src/deep").exists());
  assert!(!config.join("target/junk").exists(), "target isn't copied");
  assert_eq!(
    read(config.join("target/kept")),
    "build output",
    "nor replaced"
  );
  assert_eq!(read(config.join(".git/HEAD")), "mine", "nor .git");
  let mut left: Vec<String> = std::fs::read_dir(&config)
    .expect("the config")
    .flatten()
    .map(|entry| entry.file_name().to_string_lossy().into_owned())
    .collect();
  left.sort();
  assert_eq!(
    left,
    [
      ".git",
      "Cargo.lock",
      "Cargo.toml",
      "assets",
      "build.rs",
      "crabshell",
      "src",
      "target",
      "wall.png"
    ]
  );

  let backups = home.backups();
  assert_eq!(backups.len(), 1, "{backups:?}");
  assert_eq!(read(backups[0].join("src/main.rs")), "// mine");
  assert_eq!(read(backups[0].join("src/deep/x.rs")), "// deep");
  assert_eq!(read(backups[0].join("notes.txt")), "notes");
  assert!(!backups[0].join("target").exists(), "without target/");
  let list = home.run(&["use", "--list"]);
  assert_eq!(text(&list.stdout), format!("{}\n", backups[0].display()));

  let restored = home.run(&["use", "--restore"]);
  assert!(restored.status.success(), "{}", text(&restored.stderr));
  assert_eq!(read(config.join("src/main.rs")), "// mine");
  assert_eq!(read(config.join("src/deep/x.rs")), "// deep");
  assert_eq!(read(config.join("notes.txt")), "notes");
  assert!(!config.join("assets").exists());
  // What it replaced is backed up too, so a second --restore goes back.
  let backups = home.backups();
  assert_eq!(backups.len(), 2, "{backups:?}");
  assert_eq!(read(backups[1].join("src/main.rs")), "fn main() {}");
}

/// `src` moves last, and a read-only one can't move, so everything else is
/// already swapped when it fails.
#[test]
fn use_puts_the_old_config_back_when_the_swap_fails() {
  use std::os::unix::fs::PermissionsExt;
  let home = Home::new("use-rollback");
  let config = home.config();
  std::fs::create_dir_all(config.join("src")).expect("a config");
  std::fs::write(config.join("Cargo.toml"), "[package]\n").expect("written");
  std::fs::write(config.join("src/main.rs"), "// mine").expect("written");
  std::fs::write(config.join("notes.txt"), "notes").expect("written");
  let mode = |mode| {
    std::fs::set_permissions(config.join("src"), std::fs::Permissions::from_mode(mode))
      .expect("its mode");
  };
  mode(0o555);
  let source = home.0.join("showcase");
  fake_source(&source, "fn main() {}");
  let done = home.run(&["use", source.to_str().expect("UTF-8")]);
  mode(0o755);
  let said = text(&done.stderr);
  assert_eq!(done.status.code(), Some(1), "{said}");
  assert!(said.contains("the config you had is in"), "{said}");
  assert_eq!(read(config.join("Cargo.toml")), "[package]\n");
  assert_eq!(read(config.join("src/main.rs")), "// mine");
  assert_eq!(read(config.join("notes.txt")), "notes");
  let mut left: Vec<_> = std::fs::read_dir(&config)
    .expect("the config")
    .flatten()
    .map(|entry| entry.file_name())
    .collect();
  left.sort();
  assert_eq!(
    left,
    ["Cargo.toml", "notes.txt", "src"],
    "nothing left over"
  );
}

#[test]
fn use_puts_a_backup_named_by_its_path_back_whole() {
  let home = Home::new("use-backup-path");
  let config = home.config();
  fake_source(&config, "// mine");
  std::fs::create_dir_all(config.join("pam")).expect("a folder");
  std::fs::write(config.join("pam/lock"), "auth").expect("written");
  std::fs::write(config.join("rustfmt.toml"), "tab_spaces = 2").expect("written");
  let showcase = home.0.join("showcase");
  fake_source(&showcase, "fn main() {}");
  let done = home.run(&["use", showcase.to_str().expect("UTF-8")]);
  assert!(done.status.success(), "{}", text(&done.stderr));
  assert!(!config.join("pam").exists());

  // As `use`'s own advice names it, not as --restore.
  let backup = home.backups().pop().expect("a backup");
  let back = home.run(&["use", backup.to_str().expect("UTF-8")]);
  assert!(back.status.success(), "{}", text(&back.stderr));
  assert!(
    !text(&back.stderr).contains("left out"),
    "{}",
    text(&back.stderr)
  );
  assert_eq!(read(config.join("pam/lock")), "auth");
  assert_eq!(read(config.join("rustfmt.toml")), "tab_spaces = 2");
}

#[test]
fn use_reloads_the_running_shell_and_says_how_it_went() {
  let home = Home::new("use-reload");
  home.fake_config("stay");
  let supervised = home.supervise();
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  let showcase = home.0.join("showcase");
  fake_source(&showcase, FAKE_SHELL);
  let done = home.run(&["use", showcase.to_str().expect("UTF-8")]);
  assert!(
    done.status.success(),
    "{}\n{}",
    text(&done.stderr),
    supervised.log()
  );
  let said = text(&done.stderr);
  assert!(said.contains("\ncrabshell: switched to "), "{said}");
  assert!(said.contains("; the shell runs it now"), "{said}");
  assert!(!alive(first), "the old shell is gone");
  // The new config's own record, since the old one's went with it.
  let second = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  assert!(alive(second));

  let broken = home.0.join("broken");
  fake_source(&broken, "fn main() {");
  let failed = home.run(&["use", broken.to_str().expect("UTF-8")]);
  assert_eq!(failed.status.code(), Some(1), "{}", text(&failed.stdout));
  let said = text(&failed.stderr);
  let problem = said
    .split_once("the new config didn't build: ")
    .and_then(|(_, rest)| rest.lines().next())
    .expect("it says why");
  assert!(is_compiler_error(&supervised.log(), problem), "{said}");
  assert!(
    text(&failed.stderr).contains("use --restore"),
    "{}",
    text(&failed.stderr)
  );
  assert!(alive(second), "the running shell stays");

  let restored = home.run(&["use", "--restore"]);
  assert!(restored.status.success(), "{}", text(&restored.stderr));
  assert!(!alive(second), "replaced by the restored build");
  assert_eq!(read(home.config().join("src/main.rs")), FAKE_SHELL);
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
}

/// With a supervisor in each of two sessions, `use` asks the one on its own
/// display, and any other when none is.
#[test]
fn use_asks_the_supervisor_on_its_own_display() {
  let home = Home::new("use-two-sessions");
  let source = home.0.join("showcase");
  fake_source(&source, "fn main() {}");
  let sockets = home.0.join("run/crabshell");
  std::fs::create_dir_all(&sockets).expect("a runtime directory");
  // Each stands for a supervisor: its pid names the socket, and its
  // environment says the display.
  let mut sessions: Vec<_> = ["wayland-7", "wayland-8", "wayland-9"]
    .into_iter()
    .map(|display| {
      let sleep = Command::new("sleep")
        .arg("60")
        .env("WAYLAND_DISPLAY", display)
        .spawn()
        .expect("sleep starts");
      // The kernel shows no environment until its exec is over.
      let environment = format!("/proc/{}/environ", sleep.id());
      let deadline = Instant::now() + Duration::from_secs(5);
      while !std::fs::read_to_string(&environment).is_ok_and(|all| all.contains(display)) {
        assert!(Instant::now() < deadline, "sleep has no environment");
        std::thread::sleep(Duration::from_millis(1));
      }
      let socket = sockets.join(format!("control-{}.sock", sleep.id()));
      let listener = std::os::unix::net::UnixListener::bind(socket).expect("listening");
      std::thread::spawn(move || {
        for stream in listener.incoming() {
          let mut stream = stream.expect("a client");
          let _ = stream.read_exact(&mut [0; b"report-build\n".len()]);
          let _ = stream.write_all(b"waiting\nunchanged\n");
        }
      });
      (display, sleep)
    })
    .collect();
  let asked = |display: &str| {
    let config_home = home.0.join("config");
    let mut switch = home.command(
      &["use", source.to_str().expect("UTF-8")],
      config_home.to_str().expect("UTF-8"),
    );
    let done = switch.env("WAYLAND_DISPLAY", display).output();
    let done = done.expect("the crabshell binary runs");
    assert!(done.status.success(), "{}", text(&done.stderr));
    text(&done.stderr)
  };
  let said: Vec<String> = sessions.iter().map(|(display, _)| asked(display)).collect();
  // By its path, as `WAYLAND_DISPLAY` may also give it.
  let by_path = asked("/run/user/7/wayland-8");
  let elsewhere = asked("wayland-1");
  for (_, sleep) in &mut sessions {
    sleep.kill().expect("killed");
    sleep.wait().expect("reaped");
  }
  let process = |at: usize| format!("(process {})", sessions[at].1.id());
  for (at, said) in said.iter().enumerate() {
    assert!(said.contains(&process(at)), "{}: {said}", sessions[at].0);
  }
  assert!(by_path.contains(&process(1)), "{by_path}");
  assert!(elsewhere.contains("(process "), "{elsewhere}");
}

/// `use` asks while the supervisor builds: the answer comes once that
/// build is done, and only then are the files switched.
#[test]
fn use_waits_for_a_build_underway_then_switches() {
  let home = Home::new("use-building");
  home.fake_config("stay");
  std::fs::write(
    home.config().join("build.rs"),
    "fn main() {\n  std::thread::sleep(std::time::Duration::from_secs(5));\n}\n",
  )
  .expect("a slow build");
  // Out of the config, as the shell starts while `use` backs that up.
  let records = home.0.join("records");
  std::fs::create_dir(&records).expect("a records directory");
  let mut run = home.command(&["run"], home.0.join("config").to_str().expect("UTF-8"));
  run.env("FAKE_RECORDS", &records);
  let supervised = home.spawn_supervisor(run);
  wait_in_log(&supervised, "Compiling fake-shell", Duration::from_secs(60));
  let showcase = home.0.join("showcase");
  fake_source(&showcase, FAKE_SHELL);
  let done = home.run(&["use", showcase.to_str().expect("UTF-8")]);
  assert!(
    done.status.success(),
    "{}\n{}",
    text(&done.stderr),
    supervised.log()
  );
  assert!(!home.config().join("build.rs").exists(), "switched");
  let log = supervised.log();
  let built = log.find("the build took").expect("the first build");
  let changed = log.find("the config changed").expect("the switch's build");
  assert!(built < changed, "{log}");
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
}

/// With a saved `last-good`, `crabshell run` starts it immediately instead
/// of waiting for Cargo, then reloads into the new build once Cargo ends.
#[test]
fn last_good_starts_while_the_first_build_runs_and_reloads_when_it_differs() {
  let home = Home::new("run-fast-last-good");
  home.fake_config("stay");
  home.build_waits();
  home.fake_last_good();
  let supervised = home.supervise();
  let first = home.wait_for_starts(1, Duration::from_secs(60));
  assert_eq!(first[0].0, "last-good", "started before the build ended");
  home.let_the_build_end();
  let both = home.wait_for_starts(2, Duration::from_secs(60));
  assert_eq!(both[1].0, "build");
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(log.contains("the build took"), "{log}");
}

/// When `last-good` already matches the binary Cargo produces, the running
/// shell stays up without a redundant reload.
#[test]
fn last_good_stays_running_when_the_first_build_matches_it() {
  use std::os::unix::fs::MetadataExt;

  let home = Home::new("run-matching-last-good");
  home.fake_config("stay");
  let first_run = home.supervise();
  home.wait_for_starts(1, Duration::from_secs(60));
  first_run.signal("-TERM");
  let (code, log) = first_run.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");

  let program = home.0.join("cache/crabshell/target/debug/fake-shell");
  let last_good = home.0.join("cache/crabshell/last-good");
  let meta = std::fs::metadata(&program).expect("the built program");
  std::fs::copy(&program, &last_good).expect("copied to last-good");
  std::fs::write(
    home.0.join("cache/crabshell/last-good.stamp"),
    format!(
      "{} {} {} {} {}\n",
      meta.dev(),
      meta.ino(),
      meta.len(),
      meta.mtime(),
      meta.mtime_nsec()
    ),
  )
  .expect("stamped");
  let _ = std::fs::remove_file(home.config().join("starts"));

  let supervised = home.supervise();
  let starts = home.wait_for_starts(1, Duration::from_secs(10));
  assert_eq!(starts[0].0, "last-good");
  wait_in_log(
    &supervised,
    "the build matches last-good; the running shell stays",
    Duration::from_secs(60),
  );
  std::thread::sleep(Duration::from_millis(500));
  assert_eq!(home.starts().len(), 1, "must not reload an identical build");
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
}

/// An edit saved while the background first build runs is not lost.
#[test]
fn an_edit_during_the_background_first_build_rebuilds() {
  let home = Home::new("run-edit-bg-build");
  home.fake_config("stay");
  home.build_waits();
  home.fake_last_good();
  let supervised = home.supervise();
  let first = home.wait_for_starts(1, Duration::from_secs(60));
  assert_eq!(first[0].0, "last-good");
  std::thread::sleep(Duration::from_millis(800));
  home.edit(|code| code + "// edited during first build\n");
  home.let_the_build_end();
  let both = home.wait_for_starts(2, Duration::from_secs(60));
  assert_eq!(both[1].0, "build");
  // Once the files have settled.
  let rebuilding = "the config changed; building it";
  wait_in_log(&supervised, rebuilding, Duration::from_secs(60));
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
}

/// A running fake whose builds take `seconds` more from now on, and one
/// started by an edit.
fn during_a_slow_rebuild(home: &Home, seconds: u32) -> (common::Supervised, u32) {
  home.fake_config("stay");
  std::fs::write(
    home.config().join("build.rs"),
    format!(
      "fn main() {{\n  println!(\"cargo::rerun-if-changed=src/main.rs\");\n  \
       if std::path::Path::new(\"slow-build\").exists() {{\n    \
       std::thread::sleep(std::time::Duration::from_secs({seconds}));\n  }}\n}}\n"
    ),
  )
  .expect("a build script");
  let supervised = home.supervise();
  let first = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  std::fs::write(home.config().join("slow-build"), "").expect("written");
  home.edit(|code| code + "// one\n");
  wait_in_log(
    &supervised,
    "the config changed; building it",
    Duration::from_secs(10),
  );
  (supervised, first)
}

/// The supervisor stays awake to its shell and to signals while cargo runs.
#[test]
fn a_crash_and_a_stop_during_a_rebuild_dont_wait_for_it() {
  let home = Home::new("crash-while-rebuilding");
  // Longer than a busy machine takes to restart the shell.
  let (supervised, first) = during_a_slow_rebuild(&home, 30);
  let kill = |signal: &str, pid: u32| {
    let sent = Command::new("kill")
      .args([signal, &pid.to_string()])
      .status();
    assert!(sent.expect("kill runs").success());
  };
  kill("-KILL", first);
  let starts = home.wait_for_starts(2, Duration::from_secs(60));
  assert_eq!(starts.len(), 2, "{starts:?}");
  let built = "the build took";
  assert_eq!(supervised.log().matches(built).count(), 1, "still building");
  // A paused shell acts on SIGTERM late, so cargo ends before it.
  kill("-STOP", starts[1].1);
  supervised.signal("-TERM");
  std::thread::sleep(Duration::from_millis(500));
  kill("-CONT", starts[1].1);
  let (code, log) = supervised.wait(Duration::from_secs(2));
  assert_eq!(code, Some(0), "{log}");
  assert_eq!(log.matches(built).count(), 1, "stopped mid-build: {log}");
}

/// An edit saved just before `crabshell use` asks is built first, so its
/// outcome isn't taken for the switch's.
#[test]
fn a_report_asked_right_after_an_edit_is_for_the_build_after_it() {
  let home = Home::new("report-after-edit");
  home.fake_config("stay");
  let supervised = home.supervise();
  home.wait_for_starts(1, Duration::from_secs(60));
  // The first build is cached once the shell is up; an edit before would
  // keep it out.
  let cached = || {
    let bins = std::fs::read_dir(home.0.join("cache/crabshell/bins"));
    bins.is_ok_and(|bins| {
      bins
        .flatten()
        .any(|bin| !bin.file_name().to_string_lossy().starts_with('.'))
    })
  };
  let deadline = Instant::now() + Duration::from_secs(20);
  while !cached() {
    assert!(Instant::now() < deadline, "{}", supervised.log());
    std::thread::sleep(Duration::from_millis(20));
  }
  home.edit(|code| code + "fn broken() {\n");
  let waiting = ask_for_the_build(&home, &supervised);
  let log = supervised.log();
  assert!(log.contains("the running shell stays"), "{log}");
  home.edit(|code| code.replace("fn broken() {\n", "// fixed\n"));
  assert_eq!(outcome(waiting), "reloaded\n");
  // Back to the first build, which the binary cache has: no cargo runs.
  home.edit(|code| code.replace("// fixed\n", ""));
  let waiting = ask_for_the_build(&home, &supervised);
  let log = supervised.log();
  assert!(log.contains("(from cache)"), "{log}");
  drop(waiting);
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
}

/// The stop signals are caught the whole time and never blocked, so one that
/// arrives as a program starts still ends the shell too, and no program
/// inherits them blocked or ignored.
#[test]
fn run_always_catches_its_stop_signals_and_leaves_its_programs_theirs() {
  let home = Home::new("signals");
  home.fake_config("stay");
  let supervised = home.supervise();
  let shell = home.wait_for_starts(1, Duration::from_secs(60))[0].1;
  // SIGINT is signal 2 and SIGTERM 15, each one bit of these masks.
  let stop_signals = 1 << 1 | 1 << 14;
  let mask = |pid: u32, name: &str| {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).expect("it runs");
    let line = status.lines().find_map(|line| line.strip_prefix(name));
    let mask = line.expect("a mask").trim_start_matches(':').trim();
    u64::from_str_radix(mask, 16).expect("hex") & stop_signals
  };
  assert_eq!(mask(supervised.pid(), "SigCgt"), stop_signals, "caught");
  for name in ["SigBlk", "SigIgn"] {
    assert_eq!(mask(supervised.pid(), name), 0, "the supervisor's {name}");
    assert_eq!(mask(shell, name), 0, "the shell's {name}");
  }
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert!(!alive(shell));
}

/// A `cargo update` while cargo compiles is an edit, not cargo's own write
/// of `Cargo.lock`: the config is built again, during the first build and
/// a later one alike, and only once each.
#[test]
fn a_lockfile_edited_while_cargo_compiles_rebuilds() {
  let home = Home::new("lock-while-compiling");
  home.fake_config("stay");
  std::fs::write(
    home.config().join("build.rs"),
    "fn main() {\n  println!(\"cargo::rerun-if-changed=src/main.rs\");\n  \
     std::thread::sleep(std::time::Duration::from_secs(3));\n}\n",
  )
  .expect("a slow build");
  // Cargo writes the lock itself in the first build.
  let lock = home.config().join("Cargo.lock");
  let update = || {
    // The build script runs by now, long after cargo read the lock.
    std::thread::sleep(Duration::from_millis(1500));
    let edited = std::fs::read_to_string(&lock).expect("the lock") + "\n# edited\n";
    std::fs::write(&lock, edited).expect("written");
  };
  let (rebuild, built) = ("the config changed; building it", "the build took");
  let limit = Duration::from_secs(60);
  let supervised = home.supervise();
  wait_in_log(&supervised, "Compiling fake-shell", limit);
  update();
  wait_in_log_times(&supervised, rebuild, 1, limit);
  wait_in_log_times(&supervised, built, 2, limit);

  home.edit(|code| code + "// an edit\n");
  wait_in_log_times(&supervised, rebuild, 2, limit);
  update();
  wait_in_log_times(&supervised, rebuild, 3, limit);
  wait_in_log_times(&supervised, built, 4, limit);
  std::thread::sleep(Duration::from_secs(1));
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
  assert_eq!(log.matches(rebuild).count(), 3, "{log}");
}

/// What was built before a lockfile was edited must not be cached for it.
#[test]
fn a_lockfile_edited_during_the_first_build_doesnt_get_its_binary() {
  let home = Home::new("lock-while-building");
  home.fake_config("stay");
  // The wrapper runs cargo, then waits for the edit and touches the program,
  // as if cargo had linked it after the edit. The rebuild the edit causes
  // waits until the test has looked at the cache.
  let lock = home.config().join("Cargo.lock");
  let made = Command::new("cargo")
    .args(["generate-lockfile", "--offline"])
    .current_dir(home.config())
    .status();
  assert!(made.expect("cargo runs").success());
  let cargo = home.0.join("slow-cargo");
  write_program(
    &cargo,
    &format!(
      "#!/bin/sh\nif [ -e '{0}/edited' ]; then\n  \
       while [ ! -e '{0}/checked' ]; do sleep 0.05; done\n  exec cargo \"$@\"\nfi\n\
       cargo \"$@\" || exit\nsleep 0.2\ntouch '{0}/built'\n\
       while [ ! -e '{0}/edited' ]; do sleep 0.05; done\ntouch '{1}'\n",
      home.0.display(),
      home
        .0
        .join("cache/crabshell/target/debug/fake-shell")
        .display()
    ),
  );
  let mut run = home.command(&["run"], home.0.join("config").to_str().expect("UTF-8"));
  run.env("CARGO", &cargo);
  let supervised = home.spawn_supervisor(run);
  let deadline = Instant::now() + Duration::from_secs(60);
  while !home.0.join("built").exists() {
    assert!(Instant::now() < deadline, "{}", supervised.log());
    std::thread::sleep(Duration::from_millis(20));
  }
  let edited = std::fs::read_to_string(&lock).expect("the lock") + "\n# edited\n";
  std::fs::write(&lock, edited).expect("written");
  std::fs::write(home.0.join("edited"), "").expect("written");
  let limit = Duration::from_secs(60);
  home.wait_for_starts(1, limit);
  wait_in_log(&supervised, "the config changed; building it", limit);
  let bins = home.0.join("cache/crabshell/bins");
  assert!(!bins.exists(), "the old program is kept under the new lock");
  std::fs::write(home.0.join("checked"), "").expect("written");
  wait_in_log(&supervised, "nothing in the build changed", limit);
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
}

/// An edit saved, and a `crabshell use` that asks, while a rebuild runs both
/// wait for it: the edit is built next, and the ask answered after that.
#[test]
fn an_edit_and_a_report_during_a_rebuild_wait_for_it() {
  let home = Home::new("edit-while-rebuilding");
  let (supervised, _) = during_a_slow_rebuild(&home, 4);
  home.edit(|code| code + "// two\n");
  let waiting = ask_for_the_build(&home, &supervised);
  let log = supervised.log();
  assert_eq!(
    log.matches("the config changed; building it").count(),
    2,
    "{log}"
  );
  assert_eq!(log.matches("the build took").count(), 3, "{log}");
  std::fs::remove_file(home.config().join("slow-build")).expect("fast again");
  home.edit(|code| code.replacen("fn main() {", "fn main() {\n  // three", 1));
  assert_eq!(outcome(waiting), "reloaded\n");
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
}

/// `crabshell use` connecting while the background first build runs waits
/// for it before switching files.
#[test]
fn use_waits_for_a_background_first_build_then_switches() {
  let home = Home::new("use-bg-building");
  home.fake_config("stay");
  std::fs::write(
    home.config().join("build.rs"),
    "fn main() {\n  std::thread::sleep(std::time::Duration::from_secs(3));\n}\n",
  )
  .expect("a slow build");
  home.fake_last_good();
  let records = home.0.join("records");
  std::fs::create_dir(&records).expect("a records directory");
  let mut run = home.command(&["run"], home.0.join("config").to_str().expect("UTF-8"));
  run.env("FAKE_RECORDS", &records);
  let supervised = home.spawn_supervisor(run);
  wait_in_log(&supervised, "Compiling fake-shell", Duration::from_secs(60));
  let showcase = home.0.join("showcase");
  fake_source(&showcase, FAKE_SHELL);
  let done = home.run(&["use", showcase.to_str().expect("UTF-8")]);
  assert!(
    done.status.success(),
    "{}\n{}",
    text(&done.stderr),
    supervised.log()
  );
  assert!(!home.config().join("build.rs").exists(), "switched");
  let log = supervised.log();
  let built = log.find("the build took").expect("the first build");
  let changed = log.find("the config changed").expect("the switch's build");
  assert!(built < changed, "{log}");
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
}

/// Switching back to a previously built config via `crabshell use` reuses
/// the content-hashed binary cache without invoking Cargo again, and
/// intermediate live edits do not evict other cached themes.
#[test]
fn use_reuses_cached_binary_when_switching_back() {
  let home = Home::new("use-bin-cache");
  home.fake_config("stay");
  let (wrapper, count_file) = cargo_counter(&home);
  let records = home.0.join("records");
  std::fs::create_dir(&records).expect("records dir");
  let config_home = home.0.join("config");
  let mut run = home.command(&["run"], config_home.to_str().expect("UTF-8"));
  run
    .env("CARGO", &wrapper)
    .env("FAKE_RECORDS", &records)
    .env("CRABSHELL_BIN_CACHE_MAX", "2");
  let supervised = home.spawn_supervisor(run);
  let first = home.wait_for_starts_in(&records, 1, Duration::from_secs(60))[0].1;

  // Build two distinct configs A and B with committed Cargo.lock files.
  let theme_a = home.0.join("theme-a");
  let theme_b = home.0.join("theme-b");
  fake_source(&theme_a, &format!("// theme A\n{FAKE_SHELL}"));
  fake_source(&theme_b, &format!("// theme B\n{FAKE_SHELL}"));

  // Switch to A (cache miss -> builds once and caches A).
  let sw_a1 = home.run(&["use", theme_a.to_str().expect("UTF-8")]);
  assert!(
    sw_a1.status.success(),
    "{}\n{}",
    text(&sw_a1.stderr),
    supervised.log()
  );
  let pid_a1 = home.wait_for_starts_in(&records, 2, Duration::from_secs(60))[1].1;
  assert!(!alive(first));
  std::fs::copy(home.config().join("Cargo.lock"), theme_a.join("Cargo.lock")).expect("lock A");

  // Switch to B (cache miss -> builds once and caches B).
  let sw_b1 = home.run(&["use", theme_b.to_str().expect("UTF-8")]);
  assert!(
    sw_b1.status.success(),
    "{}\n{}",
    text(&sw_b1.stderr),
    supervised.log()
  );
  let pid_b1 = home.wait_for_starts_in(&records, 3, Duration::from_secs(60))[2].1;
  assert!(!alive(pid_a1));
  std::fs::copy(home.config().join("Cargo.lock"), theme_b.join("Cargo.lock")).expect("lock B");

  // Two throwaway live edits on B must NOT evict A from the 2-slot cache.
  std::fs::write(
    home.config().join("src/main.rs"),
    format!("// theme B tweak 1\n{FAKE_SHELL}"),
  )
  .expect("edit 1");
  let pid_b_edit1 = home.wait_for_starts_in(&records, 4, Duration::from_secs(60))[3].1;
  wait_until_gone(pid_b1);
  std::fs::write(
    home.config().join("src/main.rs"),
    format!("// theme B tweak 2\n{FAKE_SHELL}"),
  )
  .expect("edit 2");
  let pid_b_edit2 = home.wait_for_starts_in(&records, 5, Duration::from_secs(60))[4].1;
  wait_until_gone(pid_b_edit1);

  let builds_before_cached_switches = count_lines(&count_file);

  // Switch back to A -> MUST still hit binary cache (0 new Cargo invocations)!
  // Meanwhile, `wants_report` caches the final tweaked B before replacing it.
  let sw_a2 = home.run(&["use", theme_a.to_str().expect("UTF-8")]);
  assert!(
    sw_a2.status.success(),
    "{}\n{}",
    text(&sw_a2.stderr),
    supervised.log()
  );
  assert!(
    text(&sw_a2.stderr).contains("the shell runs it now"),
    "{}",
    text(&sw_a2.stderr)
  );
  let pid_a2 = home.wait_for_starts_in(&records, 6, Duration::from_secs(10))[5].1;
  assert!(!alive(pid_b_edit2), "tweaked B replaced by cached theme A");

  // Restore (back to tweaked B) -> MUST also hit binary cache (0 new Cargo invocations)!
  let sw_b2 = home.run(&["use", "--restore"]);
  assert!(
    sw_b2.status.success(),
    "{}\n{}",
    text(&sw_b2.stderr),
    supervised.log()
  );
  assert!(
    text(&sw_b2.stderr).contains("the shell runs it now"),
    "{}",
    text(&sw_b2.stderr)
  );
  let pid_b2 = home.wait_for_starts_in(&records, 7, Duration::from_secs(10))[6].1;
  assert!(!alive(pid_a2), "theme A replaced by cached tweaked B");

  assert_eq!(
    count_lines(&count_file),
    builds_before_cached_switches,
    "cached switches should not invoke cargo:\n{}",
    supervised.log()
  );
  assert!(
    supervised.log().contains("(from cache)"),
    "log should mention cache hit:\n{}",
    supervised.log()
  );
  assert!(alive(pid_b2));

  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
}

/// On startup with `last-good` present, `crabshell run` checks `bins/` before
/// spawning Cargo: it stays on `last-good` in O(1) when `last-good.key` matches,
/// and reloads from the cached binary without Cargo when it differs.
#[test]
fn run_with_last_good_reuses_cached_binary_on_startup() {
  let home = Home::new("startup-bin-cache");
  home.fake_config("stay");
  let (wrapper, count_file) = cargo_counter(&home);
  let records = home.0.join("records");
  std::fs::create_dir(&records).expect("records dir");
  let config_home = home.0.join("config");

  // First run builds and caches the config in `bins/`.
  let mut run1 = home.command(&["run"], config_home.to_str().expect("UTF-8"));
  run1.env("CARGO", &wrapper).env("FAKE_RECORDS", &records);
  let sup1 = home.spawn_supervisor(run1);
  home.wait_for_starts_in(&records, 1, Duration::from_secs(60));
  sup1.signal("-TERM");
  let (code, log) = sup1.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");

  // Find the single cached entry in `bins/` and seed `last-good` with its key.
  let bins = home.0.join("cache/crabshell/bins");
  let entry = std::fs::read_dir(&bins)
    .expect("bins")
    .flatten()
    .find(|e| e.file_name().len() == 64)
    .expect("cached entry");
  let key = entry.file_name().to_string_lossy().into_owned();
  let cached_bin = entry.path().join("fake-shell");
  let last_good = home.0.join("cache/crabshell/last-good");
  std::fs::copy(&cached_bin, &last_good).expect("last-good");
  std::fs::write(
    home.0.join("cache/crabshell/last-good.stamp"),
    "0 0 0 0 0\n",
  )
  .expect("stamp");
  std::fs::write(home.0.join("cache/crabshell/last-good.key"), &key).expect("key");

  let before = count_lines(&count_file);

  // Restart with matching `last-good.key` -> 0 Cargo runs, stays on `last-good`.
  let mut run2 = home.command(&["run"], config_home.to_str().expect("UTF-8"));
  run2.env("CARGO", &wrapper).env("FAKE_RECORDS", &records);
  let sup2 = home.spawn_supervisor(run2);
  wait_in_log(
    &sup2,
    "the build matches last-good; the running shell stays",
    Duration::from_secs(10),
  );
  assert!(sup2.log().contains("(from cache)"), "{}", sup2.log());
  assert_eq!(count_lines(&count_file), before, "no cargo on matching key");
  sup2.signal("-TERM");
  let (code, log) = sup2.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");

  // Change `last-good.key` to a different key -> 0 Cargo runs, reloads to cached binary.
  std::fs::write(home.0.join("cache/crabshell/last-good.key"), "0".repeat(64)).expect("other key");
  let starts_before = home.starts_in(&records).len();
  let mut run3 = home.command(&["run"], config_home.to_str().expect("UTF-8"));
  run3.env("CARGO", &wrapper).env("FAKE_RECORDS", &records);
  let sup3 = home.spawn_supervisor(run3);
  let starts = home.wait_for_starts_in(&records, starts_before + 2, Duration::from_secs(10));
  assert_eq!(starts[starts_before].0, "last-good");
  assert_eq!(starts[starts_before + 1].0, "build");
  assert!(sup3.log().contains("(from cache)"), "{}", sup3.log());
  assert_eq!(
    count_lines(&count_file),
    before,
    "no cargo on cached reload"
  );
  sup3.signal("-TERM");
  let (code, log) = sup3.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
}

/// `CRABSHELL_BIN_CACHE_MAX=0` disables the binary cache so switching back
/// runs Cargo again and writes nothing into `bins/`.
#[test]
fn bin_cache_can_be_disabled_with_env_var() {
  let home = Home::new("use-bin-cache-off");
  home.fake_config("stay");
  let (wrapper, count_file) = cargo_counter(&home);
  let records = home.0.join("records");
  std::fs::create_dir(&records).expect("records dir");
  let config_home = home.0.join("config");
  let mut run = home.command(&["run"], config_home.to_str().expect("UTF-8"));
  run
    .env("CARGO", &wrapper)
    .env("FAKE_RECORDS", &records)
    .env("CRABSHELL_BIN_CACHE_MAX", "0");
  let supervised = home.spawn_supervisor(run);
  home.wait_for_starts_in(&records, 1, Duration::from_secs(60));

  let theme_a = home.0.join("theme-a");
  let theme_b = home.0.join("theme-b");
  fake_source(&theme_a, &format!("// theme A\n{FAKE_SHELL}"));
  fake_source(&theme_b, &format!("// theme B\n{FAKE_SHELL}"));
  assert!(
    home
      .run(&["use", theme_a.to_str().expect("UTF-8")])
      .status
      .success()
  );
  home.wait_for_starts_in(&records, 2, Duration::from_secs(60));
  std::fs::copy(home.config().join("Cargo.lock"), theme_a.join("Cargo.lock")).expect("lock A");
  assert!(
    home
      .run(&["use", theme_b.to_str().expect("UTF-8")])
      .status
      .success()
  );
  home.wait_for_starts_in(&records, 3, Duration::from_secs(60));
  let before = count_lines(&count_file);
  assert!(
    home
      .run(&["use", theme_a.to_str().expect("UTF-8")])
      .status
      .success()
  );
  home.wait_for_starts_in(&records, 4, Duration::from_secs(60));
  assert_eq!(
    count_lines(&count_file),
    before + 1,
    "cargo must run when cache is disabled"
  );
  assert!(
    !home.0.join("cache/crabshell/bins").exists(),
    "no bins dir created"
  );
  supervised.signal("-TERM");
  let (code, log) = supervised.wait(Duration::from_secs(5));
  assert_eq!(code, Some(0), "{log}");
}

fn cargo_counter(home: &Home) -> (std::path::PathBuf, std::path::PathBuf) {
  let count_file = home.0.join("cargo-count");
  let real_cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
  let wrapper = home.0.join("cargo-wrapper");
  write_program(
    &wrapper,
    &format!(
      "#!/bin/sh\nprintf 'x\\n' >> '{}'\nexec '{}' \"$@\"\n",
      count_file.display(),
      Path::new(&real_cargo).display()
    ),
  );
  (wrapper, count_file)
}

fn count_lines(path: &Path) -> usize {
  std::fs::read_to_string(path)
    .unwrap_or_default()
    .lines()
    .count()
}
