//! Night light's gamma tables.

use super::*;

/// A loop on a fake with gamma control, refusing it if `refuse`, and a
/// second output described later, once `FAKE-1` is listed.
fn gamma_fake(refuse: bool) -> (Fake, EventLoop) {
  let (fake, mut event_loop) = connect(Globals {
    gamma: Some(refuse),
    late_output: true,
    ..Globals::default()
  });
  wait(&mut event_loop, "FAKE-1", |event_loop| {
    event_loop.platform().outputs().count() >= 1
  });
  (fake, event_loop)
}

/// The fake's gamma lines.
fn gamma_log(fake: &Fake) -> Vec<String> {
  let log = fake.log().into_iter();
  log.filter(|line| line.starts_with("gamma")).collect()
}

#[test]
fn night_light_tints_each_output_once_and_gives_its_gamma_back_when_off() {
  let (fake, mut event_loop) = gamma_fake(false);
  run_for(&mut event_loop, Duration::from_millis(50));
  assert_eq!(
    gamma_log(&fake),
    Vec::<String>::new(),
    "nothing until asked"
  );
  event_loop.platform().set_night_light(Some(4500));
  wait(&mut event_loop, "both outputs tinted", |event_loop| {
    event_loop.platform().night_light_outputs() == 2
  });
  run_for(&mut event_loop, Duration::from_millis(200));
  let log = gamma_log(&fake);
  assert_eq!(
    log.len(),
    4,
    "a control and one set each, then nothing: {log:?}"
  );
  assert!(log.contains(&String::from("gamma control FAKE-1")));
  assert!(
    log.contains(&String::from("gamma control FAKE-2")),
    "the later output too"
  );
  let set: Vec<&String> = log.iter().filter(|line| line.contains("set")).collect();
  for line in &set {
    let rgb: Vec<u16> = line
      .split(' ')
      .skip(3)
      .map(|n| n.parse().expect("a number"))
      .collect();
    assert_eq!(rgb[0], 65535, "red stays: {line}");
    assert!(
      rgb[2] < rgb[1] && rgb[1] < 65535,
      "less blue than green: {line}"
    );
  }
  fake.clear();
  event_loop.platform().set_night_light(Some(4500));
  run_for(&mut event_loop, Duration::from_millis(50));
  assert_eq!(
    gamma_log(&fake),
    Vec::<String>::new(),
    "the same temperature sends nothing"
  );
  event_loop.platform().set_night_light(None);
  run_for(&mut event_loop, Duration::from_millis(50));
  let mut log = gamma_log(&fake);
  log.sort();
  assert_eq!(log, ["gamma destroyed FAKE-1", "gamma destroyed FAKE-2"]);
  assert_eq!(event_loop.platform().night_light_outputs(), 0);
}

#[test]
fn a_refused_gamma_control_is_logged_and_not_asked_for_again_until_turned_on_again() {
  let (fake, mut event_loop) = gamma_fake(true);
  wait(&mut event_loop, "FAKE-2", |event_loop| {
    event_loop.platform().outputs().count() == 2
  });
  let logs = capture_logs(|| {
    event_loop.platform().set_night_light(Some(4000));
    run_for(&mut event_loop, Duration::from_millis(100));
    event_loop.platform().set_night_light(Some(3000));
    run_for(&mut event_loop, Duration::from_millis(100));
  });
  assert!(
    logs.contains("the compositor refused FAKE-1's gamma"),
    "{logs}"
  );
  let controls = gamma_log(&fake)
    .into_iter()
    .filter(|line| line.contains("control"));
  assert_eq!(controls.count(), 2, "one ask per output");
  assert_eq!(event_loop.platform().night_light_outputs(), 0);
  event_loop.platform().set_night_light(None);
  event_loop.platform().set_night_light(Some(3000));
  run_for(&mut event_loop, Duration::from_millis(100));
  let controls = gamma_log(&fake)
    .into_iter()
    .filter(|line| line.contains("control"));
  assert_eq!(controls.count(), 4, "off and on asks again");
}

#[test]
fn without_gamma_control_night_light_is_logged_once() {
  let (_fake, mut event_loop) = connect(Globals::default());
  let logs = capture_logs(|| {
    event_loop.platform().set_night_light(Some(4000));
    event_loop.platform().set_night_light(None);
    event_loop.platform().set_night_light(Some(4000));
  });
  assert_eq!(logs.matches("lacks wlr-gamma-control").count(), 1, "{logs}");
}

#[test]
fn night_light_waits_until_the_shell_runs_alone() {
  let (fake, mut event_loop) = gamma_fake(false);
  event_loop.platform().set_alone(false);
  event_loop.platform().set_night_light(Some(5000));
  run_for(&mut event_loop, Duration::from_millis(100));
  assert_eq!(
    gamma_log(&fake),
    Vec::<String>::new(),
    "the old shell may hold it"
  );
  event_loop.platform().set_alone(true);
  wait(&mut event_loop, "the outputs tinted", |event_loop| {
    event_loop.platform().night_light_outputs() == 2
  });
}
