//! The commands that run no shell: `init`, `check`, `ipc` and usage errors.

use super::*;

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
