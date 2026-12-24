//! The command line and the template, without running anything.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::build::{Built, Report, read};
use super::ipc::{self, Ask};
use super::notify::escape;
use super::policy::{Binary, Exit, Next, Policy};
use super::session::Compositor;
use super::tidy::{Kind, forget_unused, hashed, tidy, tidy_behind};
use super::watch::{Watcher, relevant};
use super::{TEMPLATE_DEP, TEMPLATE_MANIFEST, Task, Template, parse, toml_string};

fn args(line: &str) -> Vec<String> {
  line.split_whitespace().map(String::from).collect()
}

#[test]
fn commands_parse_and_anything_else_is_refused() {
  assert_eq!(
    parse(&args("init")),
    Ok(Task::Init {
      path: None,
      template: Template::Sway,
    })
  );
  assert_eq!(
    parse(&args("init --path /src/crabshell")),
    Ok(Task::Init {
      path: Some(PathBuf::from("/src/crabshell")),
      template: Template::Sway,
    })
  );
  assert_eq!(
    parse(&args("init --template hyprland")),
    Ok(Task::Init {
      path: None,
      template: Template::Hyprland,
    })
  );
  assert_eq!(
    parse(&args("init --template niri --path /src/crabshell")),
    Ok(Task::Init {
      path: Some(PathBuf::from("/src/crabshell")),
      template: Template::Niri,
    })
  );
  assert_eq!(
    parse(&args("init --path /src/crabshell --template minimal")),
    Ok(Task::Init {
      path: Some(PathBuf::from("/src/crabshell")),
      template: Template::Minimal,
    })
  );
  assert!(
    parse(&args("init --template river"))
      .expect_err("unknown template")
      .contains("sway, hyprland, niri, minimal")
  );
  assert!(parse(&args("init --path /a --path /b")).is_err());
  assert!(parse(&args("init --template sway --template niri")).is_err());
  assert_eq!(parse(&args("check")), Ok(Task::Check));
  assert_eq!(parse(&args("run")), Ok(Task::Run));
  assert_eq!(
    parse(&args("run now")),
    Err(String::from("can't make sense of `run now`"))
  );
  assert_eq!(parse(&args("--help")), Ok(Task::Help));
  assert_eq!(
    parse(&args("help init")),
    Err(String::from("can't make sense of `help init`"))
  );
  assert_eq!(parse(&args("version")), Ok(Task::Version));
  assert_eq!(parse(&args("--version")), Ok(Task::Version));
  assert_eq!(parse(&args("-V")), Ok(Task::Version));
  assert_eq!(
    parse(&args("--version extra")),
    Err(String::from("can't make sense of `--version extra`"))
  );
  assert_eq!(parse(&args("")), Err(String::from("no command given")));
  assert_eq!(
    parse(&args("init --force")),
    Err(String::from("can't make sense of `init --force`"))
  );
  assert_eq!(
    parse(&args("build")),
    Err(String::from("unknown command `build`"))
  );
}

#[test]
fn a_path_becomes_a_toml_string() {
  let quoted = |path: &str| toml_string(Path::new(path)).expect("UTF-8");
  assert_eq!(quoted("/home/a b/x"), r#""/home/a b/x""#);
  assert_eq!(quoted(r#"/odd"\name"#), r#""/odd\"\\name""#);
  assert_eq!(quoted("/new\nline\ttab"), "\"/new\\u000Aline\ttab\"");
  use std::os::unix::ffi::OsStrExt;
  let not_utf8 = Path::new(std::ffi::OsStr::from_bytes(b"/src/\xff"));
  assert_eq!(toml_string(not_utf8), None);
}

#[test]
fn the_template_has_the_line_init_replaces() {
  assert_eq!(TEMPLATE_MANIFEST.matches(TEMPLATE_DEP).count(), 1);
}

fn secs(secs: u64) -> Duration {
  Duration::from_secs(secs)
}

fn restart(after: u64, binary: Binary) -> Next {
  Next::Restart {
    after: secs(after),
    binary,
  }
}

#[test]
fn a_status_reads_as_an_exit() {
  assert_eq!(Exit::from_code(Some(0)), Exit::Clean);
  assert_eq!(Exit::from_code(Some(2)), Exit::NoCompositor);
  assert_eq!(Exit::from_code(Some(1)), Exit::Crashed);
  assert_eq!(Exit::from_code(Some(101)), Exit::Crashed);
  assert_eq!(Exit::from_code(None), Exit::Crashed, "a signal");
}

#[test]
fn a_clean_exit_or_a_lost_compositor_stops() {
  for exit in [Exit::Clean, Exit::NoCompositor] {
    let mut policy = Policy::new(Binary::Build);
    policy.started();
    assert_eq!(policy.exited(exit, true), Next::Stop);
  }
}

#[test]
fn crashes_wait_longer_each_time_up_to_30_s_and_health_resets_the_wait() {
  // On last-good, so the build's fallback never steps in.
  let mut policy = Policy::new(Binary::LastGood);
  let mut waits = Vec::new();
  for _ in 0..7 {
    policy.started();
    match policy.exited(Exit::Crashed, true) {
      Next::Restart { after, binary } => {
        assert_eq!(binary, Binary::LastGood);
        waits.push(after.as_secs());
      }
      Next::Stop => panic!("a crash restarts"),
    }
  }
  assert_eq!(waits, [1, 2, 4, 8, 16, 30, 30]);
  policy.healthy();
  assert_eq!(
    policy.exited(Exit::Crashed, true),
    restart(1, Binary::LastGood)
  );
}

#[test]
fn three_quick_crashes_of_a_new_build_fall_back_to_last_good() {
  let mut policy = Policy::new(Binary::Build);
  policy.started();
  assert_eq!(
    policy.exited(Exit::Crashed, true),
    restart(1, Binary::Build)
  );
  policy.started();
  assert_eq!(
    policy.exited(Exit::Crashed, true),
    restart(2, Binary::Build)
  );
  policy.started();
  assert_eq!(
    policy.exited(Exit::Crashed, true),
    restart(1, Binary::LastGood)
  );
  assert_eq!(policy.binary, Binary::LastGood);
  // last-good crashing gets the same waits, and stays last-good.
  policy.started();
  assert_eq!(
    policy.exited(Exit::Crashed, true),
    restart(1, Binary::LastGood)
  );
}

#[test]
fn without_last_good_the_build_keeps_restarting() {
  let mut policy = Policy::new(Binary::Build);
  for wait in [1, 2, 4, 8] {
    policy.started();
    assert_eq!(
      policy.exited(Exit::Crashed, false),
      restart(wait, Binary::Build)
    );
  }
}

#[test]
fn only_a_healthy_run_forgets_a_builds_crashes() {
  let mut policy = Policy::new(Binary::Build);
  policy.started();
  policy.exited(Exit::Crashed, true);
  policy.exited(Exit::Crashed, true);
  policy.healthy();
  assert_eq!(
    policy.exited(Exit::Crashed, true),
    restart(1, Binary::Build)
  );
  // However long each start ran, two more without a healthy one fall back.
  policy.exited(Exit::Crashed, true);
  assert_eq!(
    policy.exited(Exit::Crashed, true),
    restart(1, Binary::LastGood)
  );
}

#[test]
fn cargos_messages_name_the_one_program_built() {
  let library =
    r#"{"reason":"compiler-artifact","target":{"kind":["lib"]},"executable":null,"fresh":true}"#;
  let program = r#"{"reason":"compiler-artifact","target":{"kind":["bin"]},"executable":"/t/debug/my-shell","fresh":false}"#;
  let other = r#"{"reason":"compiler-artifact","target":{"kind":["bin"]},"executable":"/t/debug/second","fresh":true}"#;
  let script =
    r#"{"reason":"compiler-artifact","target":{"kind":["custom-build"]},"executable":null}"#;
  let finished = r#"{"reason":"build-finished","success":true}"#;
  let messages = [library, script, "not json", program, finished].join("\n");
  assert_eq!(
    read(&messages).built,
    Ok(Built {
      program: PathBuf::from("/t/debug/my-shell"),
      fresh: false,
      cached: false,
      key: None,
      built_from: None,
      dep_files: Vec::new(),
    })
  );
  assert_eq!(
    read(other).built,
    Ok(Built {
      program: PathBuf::from("/t/debug/second"),
      fresh: true,
      cached: false,
      key: None,
      built_from: None,
      dep_files: Vec::new(),
    })
  );
  assert_eq!(
    read(&[library, finished].join("\n")).built,
    Err(String::from("the config built no program"))
  );
  assert!(read(&[program, other].join("\n")).built.is_err());
}

#[test]
fn the_first_error_is_kept_for_the_notification() {
  let warning = r#"{"reason":"compiler-message","message":{"level":"warning","message":"unused variable: `x`","rendered":"warning: unused variable: `x`\n"}}"#;
  let error = r#"{"reason":"compiler-message","message":{"level":"error","message":"expected `;`, found `}`","rendered":"error: expected `;`, found `}`\n"}}"#;
  let aborting = r#"{"reason":"compiler-message","message":{"level":"error","message":"aborting due to 1 previous error","rendered":"error: aborting due to 1 previous error\n"}}"#;
  let report = read(&[warning, error, aborting].join("\n"));
  assert_eq!(
    report,
    Report {
      rendered: String::from(
        "warning: unused variable: `x`\nerror: expected `;`, found `}`\nerror: aborting due to 1 previous error\n"
      ),
      first_error: Some(String::from("expected `;`, found `}`")),
      built: Err(String::from("the config built no program")),
      used: Vec::new(),
    }
  );
}

#[test]
fn a_shell_is_healthy_60_s_after_it_says_ready_once_per_start() {
  let start = Instant::now();
  let mut policy = Policy::new(Binary::Build);
  policy.started();
  // Counted from `ready`, not from the start: a shell that never says it
  // is never due.
  assert_eq!(policy.ready(start + secs(5)), Some(start + secs(65)));
  assert_eq!(policy.ready(start + secs(6)), None, "said already");
  policy.exited(Exit::Crashed, true);
  policy.started();
  assert_eq!(policy.ready(start + secs(9)), Some(start + secs(69)));
}

#[test]
fn a_new_build_starts_over() {
  let mut policy = Policy::new(Binary::Build);
  for _ in 0..3 {
    policy.started();
    policy.exited(Exit::Crashed, true);
  }
  assert_eq!(policy.binary, Binary::LastGood);
  policy.new_build();
  assert_eq!(policy.binary, Binary::Build);
  policy.started();
  assert_eq!(
    policy.exited(Exit::Crashed, true),
    restart(1, Binary::Build),
    "no crashes counted from before"
  );
}

#[test]
fn an_older_shells_crash_isnt_the_new_builds() {
  let mut policy = Policy::new(Binary::Build);
  policy.started();
  policy.new_build();
  // The shell from before the build runs on, then crashes.
  policy.exited(Exit::Crashed, true);
  for wait in [2, 4] {
    policy.started();
    assert_eq!(
      policy.exited(Exit::Crashed, true),
      restart(wait, Binary::Build)
    );
  }
  policy.started();
  assert_eq!(
    policy.exited(Exit::Crashed, true),
    restart(1, Binary::LastGood)
  );
}

#[test]
fn a_notification_body_escapes_markup() {
  assert_eq!(
    escape("expected `Option<u32>`, found `&str`"),
    "expected `Option&lt;u32&gt;`, found `&amp;str`"
  );
}

#[test]
fn editors_scratch_files_dont_count_as_edits() {
  use std::ffi::OsStr;
  for name in ["main.rs", "bar.rs", "#", "a#"] {
    assert!(relevant(OsStr::new(name)), "{name}");
  }
  for name in [".main.rs.swp", "main.rs~", "4913", "#main.rs#", ".#main.rs"] {
    assert!(!relevant(OsStr::new(name)), "{name}");
  }
}

/// Whether `watcher` sees a change within 5 s. A program another test is
/// starting may hold a file just written open until its exec, and the event
/// comes only once it is closed.
fn sees_change(watcher: &mut Watcher) -> bool {
  let deadline = Instant::now() + secs(5);
  while Instant::now() < deadline {
    if watcher.changed(false) {
      return true;
    }
    std::thread::sleep(Duration::from_millis(2));
  }
  false
}

#[test]
fn the_watcher_sees_every_file_a_build_reads() {
  let home = Root::new("watch-inputs");
  let config = home.0.join("config");
  let write = |file: &str| {
    let path = config.join(file);
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
    std::fs::write(path, "x").expect("written");
  };
  write("src/main.rs");
  write("Cargo.lock");
  // A link's target is watched too, as dotfile managers link configs.
  write("../dotfiles/Cargo.toml");
  std::os::unix::fs::symlink("../dotfiles/Cargo.toml", config.join("Cargo.toml")).expect("linked");
  let mut watcher = Watcher::new(&config).expect("inotify");
  assert!(!watcher.changed(false), "nothing yet");
  for file in [
    "../dotfiles/Cargo.toml",
    "build.rs",
    "rust-toolchain",
    "rust-toolchain.toml",
    // Directories that weren't there when it started.
    "assets/logo.png",
    "assets/fonts/a.ttf",
    ".cargo/config.toml",
    "src/bar.rs",
  ] {
    write(file);
    assert!(sees_change(&mut watcher), "{file}");
    write(file);
    assert!(sees_change(&mut watcher), "{file} again");
  }
  // Replaced by a rename, as `sed -i` does, then written in place.
  write("../dotfiles/draft");
  std::fs::rename(
    home.0.join("dotfiles/draft"),
    home.0.join("dotfiles/Cargo.toml"),
  )
  .expect("replaced");
  assert!(sees_change(&mut watcher), "a link's target replaced");
  write("../dotfiles/Cargo.toml");
  assert!(sees_change(&mut watcher), "and written again");
  // Gone for a moment, and back by the end of the build that started.
  std::fs::remove_file(home.0.join("dotfiles/Cargo.toml")).expect("removed");
  assert!(sees_change(&mut watcher), "a link's target removed");
  write("../dotfiles/Cargo.toml");
  watcher.watch_inputs();
  write("../dotfiles/Cargo.toml");
  assert!(sees_change(&mut watcher), "watched again");
  write("notes.txt");
  write("target/debug/shell");
  write("src/.bar.rs.swp");
  assert!(!watcher.changed(false), "not the build's");
}

#[test]
fn the_watcher_tells_cargos_lockfile_writes_from_edits() {
  let home = Root::new("watch-lock");
  let config = home.0.join("config");
  std::fs::create_dir_all(config.join("src")).expect("a config");
  let mut watcher = Watcher::new(&config).expect("inotify");
  let lock = config.join("Cargo.lock");
  std::fs::write(&lock, "cargo's").expect("written");
  assert!(!watcher.changed(true), "read while cargo resolves");
  std::fs::write(&lock, "cargo's again").expect("written");
  watcher.lock_settled();
  assert!(!watcher.changed(false), "read once it compiles");
  std::fs::write(&lock, "cargo update's").expect("written");
  assert!(sees_change(&mut watcher), "an edit");
}

#[test]
fn the_watcher_stops_16_levels_down() {
  let home = Root::new("watch-deep");
  let config = home.0.join("config");
  // `src` is the first level.
  let edge = config.join("src").join(["d"; 15].join("/"));
  std::fs::create_dir_all(edge.join("deeper")).expect("directories");
  let mut watcher = Watcher::new(&config).expect("inotify");
  std::fs::write(edge.join("deeper/a.rs"), "").expect("written");
  assert!(!watcher.changed(false), "past the cap");
  std::fs::write(edge.join("a.rs"), "").expect("written");
  assert!(watcher.changed(false), "at the cap");
}

/// What the shell's tests read, in crates/crabshell/src/tests/ipc.rs.
const CALL: &str = "{\"args\":[\"a\",\"b\"],\"function\":\"toggle\",\"target\":\"launcher\"}\n";
const LIST: &str = "{\"list\":true}\n";

fn call(target: &str, function: &str, args: &[&str]) -> Ask {
  Ask::Call {
    target: target.to_owned(),
    function: function.to_owned(),
    args: args.iter().map(|arg| (*arg).to_owned()).collect(),
  }
}

#[test]
fn ipc_lists_or_calls_and_needs_a_function_to_call() {
  assert_eq!(parse(&args("ipc")), Ok(Task::Ipc(Ask::List)));
  assert_eq!(
    parse(&args("ipc launcher toggle a b")),
    Ok(Task::Ipc(call("launcher", "toggle", &["a", "b"])))
  );
  assert_eq!(
    parse(&args("ipc bar hide")),
    Ok(Task::Ipc(call("bar", "hide", &[])))
  );
  assert_eq!(
    parse(&args("ipc launcher")),
    Err(String::from("can't make sense of `ipc launcher`"))
  );
}

#[test]
fn ipc_speaks_the_shells_lines() {
  assert_eq!(ipc::request(&call("launcher", "toggle", &["a", "b"])), CALL);
  assert_eq!(ipc::request(&Ask::List), LIST);
  // What the shell's `reply` writes.
  assert_eq!(
    ipc::read_reply(b"{\"ok\":\"on\\n\"}\n"),
    Ok(String::from("on\n"))
  );
  assert_eq!(
    ipc::read_reply(b"{\"error\":\"no\"}\n"),
    Err(String::from("no"))
  );
  assert_eq!(
    ipc::read_reply(b""),
    Err(String::from("the shell hung up without answering"))
  );
  let junk = ipc::read_reply(b"junk\n").expect_err("not JSON");
  assert!(
    junk.starts_with("the shell's reply doesn't parse"),
    "{junk}"
  );
  assert!(ipc::read_reply(b"{\"ok\":1}\n").is_err());
  // Printed with one newline at the end, and nothing for nothing.
  assert_eq!(ipc::shown("on"), "on\n");
  assert_eq!(ipc::shown("a\nb\n"), "a\nb\n");
  assert_eq!(ipc::shown(""), "");
}

#[test]
fn ipc_finds_the_socket_as_the_shell_names_it() {
  let path = |dir: Option<&str>, display: Option<&str>| {
    ipc::socket_path(dir.map(AsRef::as_ref), display.map(AsRef::as_ref))
  };
  let at = |name: &str| Some(PathBuf::from(format!("/run/user/7/crabshell/{name}")));
  assert_eq!(
    path(Some("/run/user/7"), Some("wayland-1")),
    at("ipc-wayland-1.sock")
  );
  assert_eq!(path(Some("/run/user/7"), None), at("ipc-wayland-0.sock"));
  assert_eq!(
    path(Some("/run/user/7"), Some("/tmp/sway/wayland-5")),
    at("ipc-wayland-5.sock")
  );
  assert_eq!(path(None, Some("wayland-1")), None);
  assert_eq!(path(Some("run/7"), Some("wayland-1")), None, "relative");
}

#[test]
fn ipc_gives_up_on_a_shell_that_never_answers() {
  let dir = std::env::temp_dir().join(format!("crabshell-cli-ipc-{}", std::process::id()));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).expect("a test directory");
  let socket = dir.join("ipc.sock");
  // Bound and never accepting: the connection waits in its backlog.
  let listener = std::os::unix::net::UnixListener::bind(&socket).expect("listening");
  let started = Instant::now();
  let given_up = ipc::ask(&socket, String::from(LIST), Duration::from_millis(200));
  assert!(started.elapsed() < Duration::from_secs(2));
  assert_eq!(
    given_up,
    Err(format!(
      "the shell at {} didn't answer within 0.2 s",
      socket.display()
    ))
  );
  drop(listener);
  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ipc_keeps_a_reply_the_shell_sent_before_resetting_the_connection() {
  use std::io::Write;
  let dir = std::env::temp_dir().join(format!("crabshell-cli-reset-{}", std::process::id()));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).expect("a test directory");
  let socket = dir.join("ipc.sock");
  let listener = std::os::unix::net::UnixListener::bind(&socket).expect("listening");
  // A shell refusing a 17th connection: it answers without reading the
  // request, then closes, which resets the connection.
  let shell = std::thread::spawn(move || {
    let (mut stream, _) = listener.accept().expect("a client");
    std::thread::sleep(Duration::from_millis(100));
    stream
      .write_all(b"{\"error\":\"the shell has 16 IPC connections open already\"}\n")
      .expect("the reply");
  });
  let answer = ipc::ask(&socket, String::from(LIST), Duration::from_secs(2));
  shell.join().expect("the fake shell");
  assert_eq!(
    answer,
    Err(String::from(
      "the shell has 16 IPC connections open already"
    ))
  );
  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_shell_gets_a_fixed_mmap_threshold_added_to_the_users_tunables() {
  use crate::supervise::{TUNABLE, tunables};
  assert_eq!(tunables(None), TUNABLE);
  assert_eq!(tunables(Some("".into())), TUNABLE);
  assert_eq!(
    tunables(Some("glibc.malloc.arena_max=4".into())),
    "glibc.malloc.arena_max=4:glibc.malloc.mmap_threshold=131072"
  );
  assert_eq!(
    tunables(Some("glibc.malloc.mmap_threshold=65536".into())),
    "glibc.malloc.mmap_threshold=65536:glibc.malloc.arena_max=2"
  );
  let own = "glibc.malloc.mmap_threshold=65536:glibc.malloc.arena_max=4";
  assert_eq!(tunables(Some(own.into())), own, "the user's own wins");
  // What a shell started without the supervisor gives itself.
  for old in [
    None,
    Some(""),
    Some("glibc.malloc.arena_max=4"),
    Some("glibc.malloc.mmap_threshold=65536"),
    Some(own),
  ] {
    let old = old.map(std::ffi::OsString::from);
    let own = crabshell_services::shell_tunables(old.clone()).or(old.clone());
    assert_eq!(Some(tunables(old)), own);
  }
  assert_eq!(
    crate::supervise::gpu_env(),
    crabshell_services::shell_gpu_env()
  );
}

#[test]
fn a_kept_build_keeps_its_name_for_the_state_directory() {
  use crate::supervise::{keep, key_file, matches_last_good, name_file, stamp_file};

  let dir = std::env::temp_dir().join(format!("crabshell-cli-keep-{}", std::process::id()));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).expect("made");
  let program = dir.join("my-shell");
  std::fs::write(&program, "binary").expect("written");
  let last_good = dir.join("last-good");
  let key = "a".repeat(64);
  keep(&program, &last_good, Some("my-shell".into()), Some(&key)).expect("kept");
  assert_eq!(std::fs::read(&last_good).expect("copied"), b"binary");
  assert_eq!(
    std::fs::read(name_file(&last_good)).expect("named"),
    b"my-shell"
  );
  assert_eq!(
    std::fs::read_to_string(key_file(&last_good)).expect("keyed"),
    key
  );
  assert!(matches_last_good(&program, None, &last_good));
  assert!(matches_last_good(&program, Some(&key), &last_good));
  // Replacing the program with a new file invalidates the inode match, while
  // matching the recorded cache key still matches in O(1).
  let replacement = dir.join("my-shell.new");
  std::fs::write(&replacement, "binary").expect("written");
  std::fs::rename(&replacement, &program).expect("replaced");
  assert!(!matches_last_good(&program, None, &last_good));
  assert!(matches_last_good(&program, Some(&key), &last_good));
  assert!(!matches_last_good(
    &program,
    Some(&"b".repeat(64)),
    &last_good
  ));
  // Missing stamp never matches, even with a matching key.
  keep(&program, &last_good, Some("my-shell".into()), Some(&key)).expect("kept");
  std::fs::remove_file(stamp_file(&last_good)).expect("removed");
  assert!(!matches_last_good(&program, None, &last_good));
  assert!(!matches_last_good(&program, Some(&key), &last_good));
  // Keeping without a key clears any stale last-good.key.
  keep(&program, &last_good, Some("my-shell".into()), None).expect("kept without key");
  assert!(!key_file(&last_good).exists());
  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn use_parses_a_directory_restore_or_list() {
  use super::switch::Use;
  assert_eq!(
    parse(&args("use /a/b")),
    Ok(Task::Use(Use::Dir(PathBuf::from("/a/b"))))
  );
  assert_eq!(parse(&args("use --restore")), Ok(Task::Use(Use::Restore)));
  assert_eq!(parse(&args("use --list")), Ok(Task::Use(Use::List)));
  for line in ["use", "use a b", "use --list a", "use --force"] {
    assert!(parse(&args(line)).is_err(), "{line}");
  }
}

#[test]
fn backups_are_named_for_the_utc_time() {
  use super::switch::stamp;
  assert_eq!(stamp(0), "19700101-000000");
  assert_eq!(stamp(951_782_400), "20000229-000000");
  assert_eq!(stamp(1_764_806_399), "20251203-235959");
}

#[test]
fn a_backup_is_compared_entry_by_entry() {
  use super::switch::same_tree;
  let home = Root::new("same-tree");
  let make = |name: &str, big: &[u8]| {
    let dir = home.0.join(name);
    std::fs::create_dir_all(dir.join("src")).expect("a tree");
    std::fs::write(dir.join("src/main.rs"), "fn main() {}").expect("written");
    std::fs::write(dir.join("wall.png"), big).expect("written");
    std::os::unix::fs::symlink("wall.png", dir.join("link")).expect("linked");
    dir
  };
  // More than one read's worth, so the end is compared too.
  let big = vec![7_u8; 200_000];
  let mut last_byte = big.clone();
  *last_byte.last_mut().expect("bytes") = 8;
  let original = make("original", &big);
  std::fs::create_dir(original.join("target")).expect("build output");
  let same = |copy: &Path| same_tree(&original, copy, true).expect("compared");
  assert!(same(&make("equal", &big)), "target is skipped");
  assert!(!same(&make("last-byte", &last_byte)));
  assert!(!same(&make("shorter", &big[..150_000])));
  let missing = make("missing", &big);
  std::fs::remove_file(missing.join("src/main.rs")).expect("removed");
  assert!(!same(&missing));
  let relinked = make("relinked", &big);
  std::fs::remove_file(relinked.join("link")).expect("removed");
  std::os::unix::fs::symlink("src", relinked.join("link")).expect("linked");
  assert!(!same(&relinked));
  let unlinked = make("unlinked", &big);
  std::fs::remove_file(unlinked.join("link")).expect("removed");
  std::fs::write(unlinked.join("link"), &big).expect("written");
  assert!(!same(&unlinked), "a file isn't the link to its twin");
}

#[test]
fn a_rollback_puts_back_all_it_can() {
  use super::switch::put_back;
  use std::os::unix::fs::PermissionsExt;
  let home = Root::new("put-back");
  let dir = |name: &str| {
    let dir = home.0.join(name);
    std::fs::create_dir_all(&dir).expect("a directory");
    dir
  };
  let (config, staged, parked) = (dir("config"), dir("staged"), dir("parked"));
  // First by name, and read-only, so it can't move.
  let stuck = dir("parked/assets");
  let mode = |mode| {
    std::fs::set_permissions(&stuck, std::fs::Permissions::from_mode(mode)).expect("its mode");
  };
  std::fs::write(parked.join("notes.txt"), "mine").expect("written");
  mode(0o555);
  let done = put_back(&config, &staged, &parked, &[]);
  mode(0o755);
  assert!(done.is_err(), "assets stayed");
  assert!(config.join("notes.txt").is_file(), "the rest is back");
  assert!(stuck.is_dir(), "and nothing is removed");
}

#[test]
fn a_config_is_a_manifest_that_depends_on_crabshell() {
  use super::switch::depends_on_crabshell;
  for manifest in [
    "[dependencies]\ncrabshell = \"0.13\"\n",
    "[dependencies]\n  crabshell= { path = \"/src\" }\n",
    "[dependencies]\ncrabshell.workspace = true\n",
    "[dependencies.crabshell]\nversion = \"0.13\"\n",
  ] {
    assert!(depends_on_crabshell(manifest), "{manifest}");
  }
  for manifest in [
    "[dependencies]\ncrabshell-services = \"0.13\"\n",
    "# crabshell = \"0.13\"\n",
    "[package]\nname = \"crabshell\"\n",
  ] {
    assert!(!depends_on_crabshell(manifest), "{manifest}");
  }
}

#[test]
fn preview_parses_its_options_and_refuses_bad_ones() {
  use super::preview::{Ask, numbered};
  assert_eq!(
    parse(&args("preview")),
    Ok(Task::Preview(Ask {
      dir: None,
      output: PathBuf::from("crabshell-preview.png"),
      size: (1920, 1080),
      scale: 1.0,
      calls: Vec::new(),
    }))
  );
  assert_eq!(
    parse(&args(
      "preview /src/aether --size 800x600 --scale 1.5 --output /tmp/a.png --ipc panel open music -5 --ipc bar close --size 800x600"
    )),
    Ok(Task::Preview(Ask {
      dir: Some(PathBuf::from("/src/aether")),
      output: PathBuf::from("/tmp/a.png"),
      size: (800, 600),
      scale: 1.5,
      calls: vec![
        (
          String::from("panel"),
          String::from("open"),
          vec![String::from("music"), String::from("-5")],
        ),
        (String::from("bar"), String::from("close"), Vec::new()),
      ],
    }))
  );
  for line in [
    "preview --size 800",
    "preview --size 0x600",
    "preview --scale 0",
    "preview --scale nan",
    "preview --ipc bar",
    "preview --ipc bar --size 800x600",
    "preview --output",
    "preview a b",
    "preview --size 800x600 dir",
    "preview --force",
  ] {
    assert!(parse(&args(line)).is_err(), "{line}");
  }
  assert_eq!(
    numbered(Path::new("/tmp/a.png"), 2),
    PathBuf::from("/tmp/a-2.png")
  );
  assert_eq!(numbered(Path::new("shot"), 1), PathBuf::from("shot-1"));
}

#[test]
fn measure_parses_a_directory_and_seconds() {
  use super::measure::Ask;
  assert_eq!(
    parse(&args("measure")),
    Ok(Task::Measure(Ask {
      dir: None,
      seconds: 60,
    }))
  );
  assert_eq!(
    parse(&args("measure /src/aether --seconds 5")),
    Ok(Task::Measure(Ask {
      dir: Some(PathBuf::from("/src/aether")),
      seconds: 5,
    }))
  );
  for line in [
    "measure --seconds 0",
    "measure --seconds 3601",
    "measure --seconds",
    "measure a b",
    "measure --seconds 5 dir",
    "measure --size 800x600",
  ] {
    assert!(parse(&args(line)).is_err(), "{line}");
  }
}

#[test]
fn measure_reports_one_wakeup_in_the_singular() {
  use super::measure::report;
  let one = report(
    Some(6.5),
    None,
    &[(0.1, 2)],
    60,
    7572,
    Duration::from_secs(121),
  );
  assert!(
    one.contains("idle: 1 wakeup (2 context switches) in 60 s"),
    "{one}"
  );
  assert!(one.contains("  at 0.1 s past the minute"), "{one}");
  let none = report(None, None, &[], 60, 7572, Duration::from_secs(121));
  assert!(
    none.contains("idle: 0 wakeups (0 context switches)"),
    "{none}"
  );
}

#[test]
fn measure_reads_the_shells_log_and_threads() {
  use super::measure::{first_frame_ms, new_switches, switches};
  let log = "2026-12-05T14:17:51Z  INFO crabshell::shell: first frame committed 42.5 ms after the shell started\n";
  assert_eq!(first_frame_ms(&format!("starting\n{log}")), Some(42.5));
  assert_eq!(first_frame_ms("starting\n"), None);
  let status = "Name:\tbar\nvoluntary_ctxt_switches:\t12\nnonvoluntary_ctxt_switches:\t3\n";
  assert_eq!(switches(status), 15);
  let threads = |pairs: &[(&str, u64)]| -> std::collections::HashMap<String, u64> {
    pairs
      .iter()
      .map(|(id, count)| ((*id).to_owned(), *count))
      .collect()
  };
  // A new thread's switches all count; one that exited drops out.
  assert_eq!(
    new_switches(
      &threads(&[("1", 10), ("2", 5)]),
      &threads(&[("1", 12), ("3", 4)])
    ),
    6
  );
}

#[test]
fn setup_parses_and_anything_else_is_refused() {
  use super::setup::Setup;
  assert_eq!(parse(&args("setup lock")), Ok(Task::Setup(Setup::Lock)));
  assert_eq!(
    parse(&args("setup greeter")),
    Ok(Task::Setup(Setup::Greeter {
      group: String::from("greeter"),
    }))
  );
  assert_eq!(
    parse(&args("setup greeter --group lightdm")),
    Ok(Task::Setup(Setup::Greeter {
      group: String::from("lightdm"),
    }))
  );
  for line in [
    "setup",
    "setup greeter --group",
    "setup lock now",
    "setup pam",
  ] {
    assert!(parse(&args(line)).is_err(), "{line}");
  }
}

/// A root of the test's own with the folders `setup` writes in, and a
/// `login` service for the lock's rules to include.
struct Root(PathBuf);

impl Root {
  fn new(name: &str) -> Root {
    let root = std::env::temp_dir().join(format!("crabshell-setup-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["etc/pam.d", "var/cache"] {
      std::fs::create_dir_all(root.join(dir)).expect("a folder");
    }
    std::fs::write(
      root.join("etc/pam.d/login"),
      "auth include system-local-login\n",
    )
    .expect("login");
    Root(root)
  }

  fn host<'a>(&'a self, is_root: bool, sudo_user: Option<&'a str>) -> super::setup::Host<'a> {
    super::setup::Host {
      root: &self.0,
      is_root,
      sudo_user,
    }
  }
}

impl Drop for Root {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.0);
  }
}

#[test]
fn setup_lock_writes_the_rules_once_as_root_and_keeps_other_rules() {
  use super::setup::{PAM_SERVICE, Setup, run};
  use std::os::unix::fs::PermissionsExt;
  let root = Root::new("lock");
  let target = root.0.join("etc/pam.d/crabshell");
  let refused = run(&Setup::Lock, &root.host(false, None)).expect_err("refused");
  assert!(refused.contains("sudo crabshell setup lock"), "{refused}");
  assert!(!target.exists());

  run(&Setup::Lock, &root.host(true, None)).expect("written");
  assert_eq!(
    std::fs::read_to_string(&target).expect("written"),
    PAM_SERVICE
  );
  let mode = std::fs::metadata(&target)
    .expect("written")
    .permissions()
    .mode();
  assert_eq!(mode & 0o777, 0o644);
  assert!(PAM_SERVICE.contains("auth      include   login"));
  assert!(PAM_SERVICE.contains("account   include   login"));
  // Again changes nothing.
  run(&Setup::Lock, &root.host(true, None)).expect("in place");

  std::fs::write(&target, "auth required pam_unix.so\n").expect("edited");
  let kept = run(&Setup::Lock, &root.host(true, None)).expect_err("kept");
  assert!(kept.contains("other rules"), "{kept}");
  assert_eq!(
    std::fs::read_to_string(&target).expect("kept"),
    "auth required pam_unix.so\n"
  );

  // Without a `login` to include, nothing is written.
  std::fs::remove_file(&target).expect("removed");
  std::fs::remove_file(root.0.join("etc/pam.d/login")).expect("removed");
  let missing = run(&Setup::Lock, &root.host(true, None)).expect_err("no login");
  assert!(missing.contains("/etc/pam.d/login"), "{missing}");
  assert!(!target.exists());
  std::fs::create_dir_all(root.0.join("usr/lib/pam.d")).expect("the vendor folder");
  std::fs::write(root.0.join("usr/lib/pam.d/login"), "").expect("login");
  run(&Setup::Lock, &root.host(true, None)).expect("written");
}

#[test]
fn setup_greeter_makes_the_users_folder_readable_by_the_group() {
  use super::setup::{Setup, run};
  use std::os::unix::fs::{MetadataExt, PermissionsExt};
  let root = Root::new("greeter");
  let folder = root.0.join("var/cache/crabshell-greeter");
  // The test's own user and group stand in for the sudo user and greeter.
  let uid = nix::unistd::getuid();
  let gid = nix::unistd::getgid();
  let user = nix::unistd::User::from_uid(uid)
    .ok()
    .flatten()
    .expect("a user")
    .name;
  let group = nix::unistd::Group::from_gid(gid)
    .ok()
    .flatten()
    .expect("a group")
    .name;
  let setup = Setup::Greeter {
    group: group.clone(),
  };

  let refused = run(&setup, &root.host(false, Some(&user))).expect_err("refused");
  assert!(
    refused.contains("sudo crabshell setup greeter"),
    "{refused}"
  );
  for who in [None, Some("root"), Some("")] {
    let refused = run(&setup, &root.host(true, who)).expect_err("no user");
    assert!(
      refused.contains("sudo crabshell setup greeter"),
      "{refused}"
    );
  }
  assert!(!folder.exists());

  run(&setup, &root.host(true, Some(&user))).expect("made");
  let meta = std::fs::metadata(&folder).expect("made");
  assert!(meta.is_dir());
  assert_eq!((meta.uid(), meta.gid()), (uid.as_raw(), gid.as_raw()));
  assert_eq!(meta.permissions().mode() & 0o7777, 0o2750);
  // Again sets the mode back.
  std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).expect("changed");
  run(&setup, &root.host(true, Some(&user))).expect("again");
  let mode = std::fs::metadata(&folder)
    .expect("there")
    .permissions()
    .mode();
  assert_eq!(mode & 0o7777, 0o2750);

  let unknown = Setup::Greeter {
    group: String::from("no-such-group-crabshell"),
  };
  let refused = run(&unknown, &root.host(true, Some(&user))).expect_err("no group");
  assert!(refused.contains("--group"), "{refused}");

  std::fs::remove_dir(&folder).expect("removed");
  std::os::unix::fs::symlink(&root.0, &folder).expect("a link");
  let refused = run(&setup, &root.host(true, Some(&user))).expect_err("a link");
  assert!(refused.contains("isn't a folder"), "{refused}");
}

/// A build cache in a directory of its own, removed on drop.
struct Cache(PathBuf);

impl Cache {
  fn new(name: &str) -> Cache {
    let dir = std::env::temp_dir().join(format!("crabshell-tidy-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    Cache(dir)
  }

  fn profile(&self) -> PathBuf {
    self.0.join("debug")
  }

  /// Makes each of `paths` in the profile directory: a file, or a
  /// directory with a file in it when it ends in `/`.
  fn make(&self, paths: &[&str]) {
    for path in paths {
      let path = self.profile().join(path);
      let file = if path.to_string_lossy().ends_with('/') {
        path.join("output")
      } else {
        path
      };
      std::fs::create_dir_all(file.parent().expect("a parent")).expect("a directory");
      std::fs::write(&file, b"built").expect("a file");
    }
  }

  fn has(&self, path: &str) -> bool {
    self.profile().join(path).exists()
  }

  fn used(&self, paths: &[&str]) -> Vec<PathBuf> {
    paths.iter().map(|path| self.profile().join(path)).collect()
  }
}

impl Drop for Cache {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.0);
  }
}

const OLD: &str = "0123456789abcdef";
const NEW: &str = "fedcba9876543210";
const PROGRAM: &str = "00000000aaaaaaaa";

#[test]
fn a_unit_name_splits_into_name_and_hash() {
  assert_eq!(
    hashed("libserde_json-67298e6214bfbf4c.rlib"),
    Some(("libserde_json", "67298e6214bfbf4c"))
  );
  assert_eq!(
    hashed("crabshell-render-0123456789abcdef"),
    Some(("crabshell-render", OLD))
  );
  assert_eq!(hashed("my-shell"), None);
  assert_eq!(hashed("my_shell-2dpukzhzfdsu7"), None);
  assert_eq!(hashed("serde-0123456789ABCDEF.d"), None);
}

#[test]
fn a_build_keeps_what_it_used_and_removes_the_rest() {
  let cache = Cache::new("build");
  cache.make(&[
    &format!("deps/libserde-{OLD}.rlib"),
    &format!("deps/libserde-{NEW}.rlib"),
    &format!("deps/libserde-{NEW}.rmeta"),
    &format!("deps/serde-{NEW}.d"),
    &format!("deps/my_shell-{NEW}"),
    &format!("deps/old_shell-{OLD}"),
    &format!(".fingerprint/serde-{OLD}/"),
    &format!(".fingerprint/serde-{NEW}/"),
    &format!(".fingerprint/my-shell-{NEW}/"),
    &format!("build/serde-{OLD}/"),
    &format!("build/serde-{NEW}/"),
    "incremental/my_shell-aaaa/",
    "incremental/my_shell-bbbb/",
    "incremental/my_shell-cccc/",
    "incremental/old_shell-dddd/",
    "old-shell",
    "old-shell.d",
    "my-shell.d",
    "build/no-hash/",
  ]);
  // The program, hard-linked from deps as cargo does.
  std::fs::hard_link(
    cache.profile().join(format!("deps/my_shell-{NEW}")),
    cache.profile().join("my-shell"),
  )
  .expect("linked");
  // The oldest incremental directory of the config.
  let old = std::time::SystemTime::now() - Duration::from_secs(3600);
  std::fs::File::open(cache.profile().join("incremental/my_shell-aaaa"))
    .and_then(|dir| dir.set_modified(old))
    .expect("aged");
  let used = cache.used(&[
    &format!("deps/libserde-{NEW}.rlib"),
    &format!("deps/libserde-{NEW}.rmeta"),
    &format!("build/serde-{NEW}/out"),
    "my-shell",
  ]);
  tidy(&cache.0, Kind::Build, &used);
  for kept in [
    format!("deps/libserde-{NEW}.rlib"),
    format!("deps/serde-{NEW}.d"),
    format!("deps/my_shell-{NEW}"),
    format!(".fingerprint/serde-{NEW}"),
    format!(".fingerprint/my-shell-{NEW}"),
    format!("build/serde-{NEW}"),
    String::from("incremental/my_shell-bbbb"),
    String::from("incremental/my_shell-cccc"),
    String::from("my-shell"),
    String::from("my-shell.d"),
    String::from("build/no-hash"),
    String::from(".crabshell-build"),
  ] {
    assert!(cache.has(&kept), "{kept} kept");
  }
  for removed in [
    format!("deps/libserde-{OLD}.rlib"),
    format!("deps/old_shell-{OLD}"),
    format!(".fingerprint/serde-{OLD}"),
    format!("build/serde-{OLD}"),
    String::from("incremental/my_shell-aaaa"),
    String::from("incremental/old_shell-dddd"),
    String::from("old-shell"),
    String::from("old-shell.d"),
  ] {
    assert!(!cache.has(&removed), "{removed} removed");
  }
}

#[test]
fn a_check_keeps_the_builds_files_and_removes_nothing_before_a_build() {
  let cache = Cache::new("check");
  cache.make(&[
    &format!("deps/libserde-{OLD}.rmeta"),
    &format!("deps/libserde-{NEW}.rmeta"),
    &format!("deps/my_shell-{PROGRAM}"),
    "my-shell",
  ]);
  let checked = cache.used(&[&format!("deps/libserde-{NEW}.rmeta")]);
  tidy(&cache.0, Kind::Check, &checked);
  assert!(cache.has(&format!("deps/libserde-{OLD}.rmeta")));
  assert!(cache.has("my-shell"), "the program run may be running");

  // Once a build said what it uses, a check keeps that and its own.
  let built = cache.used(&[&format!("deps/my_shell-{PROGRAM}"), "my-shell"]);
  tidy(&cache.0, Kind::Build, &built);
  assert!(
    cache.has(&format!("deps/libserde-{NEW}.rmeta")),
    "the check's"
  );
  tidy(&cache.0, Kind::Check, &checked);
  assert!(cache.has(&format!("deps/my_shell-{PROGRAM}")));
  assert!(cache.has("my-shell"));
  assert!(cache.has(&format!("deps/libserde-{NEW}.rmeta")));
  assert!(!cache.has(&format!("deps/libserde-{OLD}.rmeta")));
}

#[test]
fn a_cache_another_cargo_holds_is_left_alone() {
  let cache = Cache::new("locked");
  cache.make(&[&format!("deps/libserde-{OLD}.rlib"), ".cargo-lock"]);
  let lock = std::fs::File::open(cache.profile().join(".cargo-lock")).expect("the lock");
  rustix::fs::flock(&lock, rustix::fs::FlockOperation::LockExclusive).expect("locked");
  let used = cache.used(&[&format!("deps/libserde-{NEW}.rlib")]);
  tidy(&cache.0, Kind::Build, &used);
  assert!(cache.has(&format!("deps/libserde-{OLD}.rlib")));
  // Not just closed: see `tidy::Lock`.
  rustix::fs::flock(&lock, rustix::fs::FlockOperation::Unlock).expect("unlocked");
  tidy(&cache.0, Kind::Build, &used);
  assert!(!cache.has(&format!("deps/libserde-{OLD}.rlib")));
}

#[test]
fn a_copy_of_the_tidy_lock_in_a_starting_program_doesnt_hold_it() {
  let cache = Cache::new("lock-copy");
  cache.make(&[&format!("deps/libserde-{NEW}.rlib")]);
  let used = cache.used(&[&format!("deps/libserde-{NEW}.rlib")]);
  let (_, lock) = super::tidy::lock(&cache.0, &used).expect("free");
  // What a fork gets: another descriptor of the same open file.
  let _copy = lock.0.try_clone().expect("a copy");
  assert!(super::tidy::lock(&cache.0, &used).is_none(), "held");
  drop(lock);
  assert!(super::tidy::lock(&cache.0, &used).is_some(), "released");
}

#[test]
fn a_build_started_after_tidying_behind_a_reload_waits_for_it() {
  let cache = Cache::new("behind");
  cache.make(&[&format!("deps/libserde-{OLD}.rlib"), ".cargo-lock"]);
  let used = cache.used(&[&format!("deps/libserde-{NEW}.rlib")]);
  tidy_behind(&cache.0, used);
  // As the next cargo does.
  let lock = std::fs::File::open(cache.profile().join(".cargo-lock")).expect("the lock");
  rustix::fs::flock(&lock, rustix::fs::FlockOperation::LockExclusive).expect("locked");
  assert!(!cache.has(&format!("deps/libserde-{OLD}.rlib")));
}

#[test]
fn a_cache_unused_for_a_month_is_removed() {
  let cache = Cache::new("unused");
  cache.make(&[&format!("deps/libserde-{OLD}.rlib"), ".crabshell-build"]);
  let month = Duration::from_secs(30 * 86_400);
  forget_unused(&cache.0, month);
  assert!(cache.0.exists(), "used today");
  let old = std::time::SystemTime::now() - month - Duration::from_secs(86_400);
  for path in [".crabshell-build", "deps"] {
    std::fs::File::open(cache.profile().join(path))
      .and_then(|file| file.set_modified(old))
      .expect("aged");
  }
  forget_unused(&cache.0, month);
  assert!(!cache.0.exists(), "unused for 31 days");
}

#[test]
fn preview_prefers_sway_then_labwc_with_wlr_randr() {
  use std::os::unix::fs::PermissionsExt;
  let cache = Cache::new("compositors");
  let (first, second) = (cache.0.join("first"), cache.0.join("second"));
  let program = |path: PathBuf, mode: u32| {
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
    std::fs::write(&path, "#!/bin/sh\n").expect("written");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).expect("its mode");
    path
  };
  let path = std::env::join_paths([&first, &second]).expect("a PATH");
  let labwc = program(first.join("labwc"), 0o755);
  assert_eq!(Compositor::find(&path), None, "labwc needs wlr-randr");
  let randr = program(second.join("wlr-randr"), 0o755);
  let found = Compositor::find(&path);
  assert_eq!(
    found,
    Some(Compositor::Labwc {
      labwc,
      randr: randr.clone()
    })
  );
  // A file that isn't a program doesn't count.
  program(first.join("sway"), 0o644);
  assert_eq!(Compositor::find(&path), found);
  let sway = program(second.join("sway"), 0o755);
  assert_eq!(Compositor::find(&path), Some(Compositor::Sway(sway)));
}

#[test]
fn sha256_matches_nist_vectors() {
  use super::cache::Sha256;
  let hash = |input: &[u8]| {
    let mut h = Sha256::new();
    h.update(input);
    h.finish_hex()
  };
  assert_eq!(
    hash(b""),
    "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
  );
  assert_eq!(
    hash(b"abc"),
    "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
  );
  assert_eq!(
    hash(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
    "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
  );
  // Multi-block streaming check (1,000,000 × 'a').
  let mut h = Sha256::new();
  let chunk = [b'a'; 1000];
  for _ in 0..1000 {
    h.update(&chunk);
  }
  assert_eq!(
    h.finish_hex(),
    "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
  );
}

#[test]
fn the_cache_asks_the_rustc_beside_cargo() {
  use super::cache::rustc_beside;
  let dir = std::env::temp_dir().join(format!("crabshell-rustc-beside-{}", std::process::id()));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).expect("bin");
  let cargo = dir.join("cargo");
  // No rustc there, so the one on `PATH`.
  assert_eq!(rustc_beside(&cargo), "rustc");
  std::fs::write(dir.join("rustc"), "").expect("rustc");
  assert_eq!(rustc_beside(&cargo), dir.join("rustc"));
  // A bare `cargo` comes from `PATH`, and so does its rustc.
  assert_eq!(rustc_beside(Path::new("cargo")), "rustc");
  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cache_key_tracks_build_inputs_and_ignores_unrelated_files() {
  use super::cache;
  let dir = std::env::temp_dir().join(format!("crabshell-cache-key-{}", std::process::id()));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(dir.join("src")).expect("src");
  std::fs::create_dir_all(dir.join("assets")).expect("assets");
  std::fs::write(
    dir.join("Cargo.toml"),
    "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\
     [features]\nbuild = []\n",
  )
  .expect("manifest");
  std::fs::write(dir.join("Cargo.lock"), "version = 4\n").expect("lock");
  std::fs::write(dir.join("src/main.rs"), "fn main() {}\n").expect("main");
  std::fs::write(dir.join("assets/café.png"), "v1").expect("wall");

  let k0 = cache::key(&dir).expect("cacheable with [features] build = []");
  assert_eq!(k0.len(), 64);
  assert_eq!(cache::key(&dir), Some(k0.clone()), "deterministic");

  // Unrelated files, empty dirs, editor swaps, and un-embedded assets keep the key.
  std::fs::write(dir.join("notes.txt"), "hi").expect("notes");
  std::fs::create_dir(dir.join("src/empty")).expect("empty");
  std::fs::write(dir.join("src/.main.rs.swp"), "swap").expect("swap");
  std::fs::write(dir.join("assets/café.png"), "v2").expect("wall v2");
  assert_eq!(cache::key(&dir), Some(k0.clone()));

  // Editing source or Cargo.lock changes the key.
  std::fs::write(dir.join("src/main.rs"), "fn main() { /* café */ }\n").expect("edit");
  let k1 = cache::key(&dir).expect("cacheable with non-ASCII comment");
  assert_ne!(k1, k0);
  std::fs::write(dir.join("Cargo.lock"), "version = 4\n# changed\n").expect("lock edit");
  let k2 = cache::key(&dir).expect("cacheable");
  assert_ne!(k2, k1);

  // Once src/ embeds an asset (including UTF-8 filenames), changing assets/ changes the key.
  std::fs::write(
    dir.join("src/main.rs"),
    "const W: &[u8] = include_bytes!(concat!(\"../assets/\", \"café.png\"));\nfn main() {}\n",
  )
  .expect("include");
  let k3 = cache::key(&dir).expect("cacheable with UTF-8 concat include");
  std::fs::write(dir.join("assets/café.png"), "v3").expect("wall v3");
  let k4 = cache::key(&dir).expect("cacheable after asset edit");
  assert_ne!(k4, k3);

  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cache_key_bypasses_unverifiable_configs() {
  use super::cache;
  let root = std::env::temp_dir().join(format!("crabshell-cache-bypass-{}", std::process::id()));
  let _ = std::fs::remove_dir_all(&root);
  let make = |name: &str| {
    let dir = root.join(name);
    std::fs::create_dir_all(dir.join("src")).expect("src");
    std::fs::write(
      dir.join("Cargo.toml"),
      "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .expect("manifest");
    std::fs::write(dir.join("Cargo.lock"), "version = 4\n").expect("lock");
    std::fs::write(dir.join("src/main.rs"), "fn main() {}\n").expect("main");
    dir
  };

  // Missing Cargo.lock.
  let no_lock = make("no-lock");
  std::fs::remove_file(no_lock.join("Cargo.lock")).expect("rm");
  assert_eq!(cache::key(&no_lock), None);

  // build.rs present unless `[package]` sets `build = false`.
  let with_build_rs = make("build-rs");
  std::fs::write(with_build_rs.join("build.rs"), "fn main() {}").expect("build.rs");
  assert_eq!(cache::key(&with_build_rs), None);
  // `[package.metadata] build = false` must NOT hide a real build.rs.
  std::fs::write(
    with_build_rs.join("Cargo.toml"),
    "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n[package.metadata]\nbuild = false\n",
  )
  .expect("metadata build = false");
  assert_eq!(cache::key(&with_build_rs), None);
  std::fs::write(
    with_build_rs.join("Cargo.toml"),
    "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nbuild = false\n",
  )
  .expect("build = false");
  assert!(cache::key(&with_build_rs).is_some());

  // Path dependency in Cargo.toml or Cargo.lock, or `[patch]`.
  let ext_path = make("ext-path");
  std::fs::write(
    ext_path.join("Cargo.toml"),
    "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\
     [dependencies]\ncrabshell = { path = \"../external-dep\" }\n",
  )
  .expect("ext dep");
  assert_eq!(cache::key(&ext_path), None);

  let lock_path = make("lock-path");
  std::fs::write(
    lock_path.join("Cargo.lock"),
    "version = 4\n\n[[package]]\nname = \"demo\"\nversion = \"0.1.0\"\n\n\
     [[package]]\nname = \"local-dep\"\nversion = \"0.1.0\"\n",
  )
  .expect("lock path dep");
  assert_eq!(cache::key(&lock_path), None);

  let patched = make("patched");
  std::fs::write(
    patched.join("Cargo.toml"),
    "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\
     [patch.crates-io]\ncrabshell = { git = \"https://example.invalid/r\" }\n",
  )
  .expect("patch");
  assert_eq!(cache::key(&patched), None);

  // Non-literal env! argument bypasses cache, while commented env! does not.
  let dyn_env = make("dyn-env");
  std::fs::write(
    dyn_env.join("src/main.rs"),
    "const X: &str = env!(NAME);\nfn main() {}\n",
  )
  .expect("dyn env");
  assert_eq!(cache::key(&dyn_env), None);

  let commented = make("commented");
  std::fs::write(
    commented.join("src/main.rs"),
    "// env!(NAME)\nfn main() {}\n",
  )
  .expect("comment");
  assert!(cache::key(&commented).is_some());

  // Symlink loop under src/.
  let sym_loop = make("sym-loop");
  std::os::unix::fs::symlink(sym_loop.join("src"), sym_loop.join("src/loop")).expect("symlink");
  assert_eq!(cache::key(&sym_loop), None);

  let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cache_store_verifies_dep_info_and_prunes_lru_and_dead_tmps() {
  use super::cache;
  use std::os::unix::fs::PermissionsExt;

  let root = std::env::temp_dir().join(format!("crabshell-cache-lru-{}", std::process::id()));
  let _ = std::fs::remove_dir_all(&root);
  let target = root.join("target");
  let bins = cache::bins_dir(&target);
  let config = root.join("config");
  std::fs::create_dir_all(config.join("src")).expect("src");
  std::fs::create_dir_all(config.join("assets")).expect("assets");
  std::fs::write(
    config.join("Cargo.toml"),
    "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
  )
  .expect("manifest");
  std::fs::write(config.join("Cargo.lock"), "version = 4\n").expect("lock");
  std::fs::write(
    config.join("src/main.rs"),
    "const W: &[u8] = include_bytes!(\"../assets/café.png\");\nfn main() {}\n",
  )
  .expect("main");
  std::fs::write(config.join("assets/café.png"), "img").expect("asset");
  let outside = root.join("outside.bin");
  std::fs::write(&outside, "secret").expect("outside");

  let bin = root.join("demo");
  let dep = root.join("demo.d");
  std::fs::write(&bin, "#!/bin/sh\necho ok\n").expect("bin");
  std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).expect("mode");

  let before = cache::lookup(&config, &target).expect_err("not built yet");
  assert!(before.is_some(), "cacheable");
  // Missing `.d` file refuses to store.
  assert_eq!(
    cache::store(&config, &target, &bin, &[], before.as_deref(), false),
    None
  );

  // `.d` listing any unhashed file outside the config refuses to store.
  std::fs::write(
    &dep,
    format!(
      "{}: {} {}\n",
      bin.display(),
      config.join("src/main.rs").display(),
      outside.display()
    ),
  )
  .expect("bad dep");
  assert_eq!(
    cache::store(&config, &target, &bin, &[], before.as_deref(), false),
    None
  );

  // `.d` listing only hashed files (including non-ASCII assets) stores with mode 0o500.
  std::fs::write(
    &dep,
    format!(
      "{}: {} {}\n",
      bin.display(),
      config.join("src/main.rs").display(),
      config.join("assets/café.png").display()
    ),
  )
  .expect("good dep");
  // Built from files edited meanwhile, the program isn't theirs, however
  // much later it is stored.
  for deferred in [false, true] {
    assert_eq!(
      cache::store(
        &config,
        &target,
        &bin,
        &[],
        Some("an earlier key"),
        deferred
      ),
      None
    );
  }
  assert_eq!(cache::lookup(&config, &target), Err(before.clone()));
  let key = cache::store(&config, &target, &bin, &[], before.as_deref(), false).expect("stored");
  let hit = cache::lookup(&config, &target).expect("hit");
  assert_eq!(hit.key, key);
  assert_eq!(
    hit.program.file_name().and_then(|n| n.to_str()),
    Some("demo")
  );
  assert_eq!(
    std::fs::metadata(&hit.program)
      .expect("meta")
      .permissions()
      .mode()
      & 0o777,
    0o500
  );

  // Deferred store (`require_not_newer = true`) refuses when a source file is newer than `bin`.
  let future = std::time::SystemTime::now() + Duration::from_secs(60);
  std::fs::File::open(config.join("src/main.rs"))
    .and_then(|f| f.set_modified(future))
    .expect("bump mtime");
  assert_eq!(cache::store(&config, &target, &bin, &[], None, true), None);

  // Orphaned dead-PID `.tmp-*` dir is removed and prune keeps the 2 newest entries.
  let stale_tmp = bins.join(".tmp-99999999-0");
  std::fs::create_dir_all(&stale_tmp).expect("stale tmp");
  let oldest = bins.join("0".repeat(64));
  let middle = bins.join("1".repeat(64));
  std::fs::create_dir_all(&oldest).expect("oldest");
  std::fs::create_dir_all(&middle).expect("middle");
  let now = std::time::SystemTime::now();
  std::fs::File::open(&oldest)
    .and_then(|f| f.set_modified(now - Duration::from_secs(7200)))
    .expect("age oldest");
  std::fs::File::open(&middle)
    .and_then(|f| f.set_modified(now - Duration::from_secs(3600)))
    .expect("age middle");
  cache::prune(&bins, 2);
  assert!(!stale_tmp.exists(), "dead-PID tmp cleaned");
  assert!(!oldest.exists(), "oldest evicted");
  assert!(middle.exists(), "middle kept");
  assert!(bins.join(&key).exists(), "newest kept");

  let _ = std::fs::remove_dir_all(&root);
}
