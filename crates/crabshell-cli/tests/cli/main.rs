//! The `crabshell` binary, run against a config directory of its own.

#[path = "../common/mod.rs"]
mod common;

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use common::{Home, PrivateBus, alive, checkout, is_compiler_error, switches, text, write_program};

mod builds;
mod commands;
mod crashes;
mod locked;
mod reloads;
mod reports;
mod switching;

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
