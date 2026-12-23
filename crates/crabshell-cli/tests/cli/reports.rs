//! What a build report says.

use super::*;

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
