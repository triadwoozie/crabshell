use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crabshell_reactive::Runtime;

use super::{
  Condition, Location, MAX_HOURS, Units, Weather, forecast_url, geocoding_url, parse_forecast,
  parse_place,
};
use crate::testing::{Harness, TempDir, capture_logs, offline, write_program};
use crate::{Config, ServicesExt};

/// A forecast as Open-Meteo writes one, with a null here and there.
const FORECAST: &str = r#"{"latitude":52.52,"longitude":13.42,
"current":{"time":"2026-12-04T13:00","temperature_2m":4.5,"apparent_temperature":1.2,
  "relative_humidity_2m":80,"wind_speed_10m":12.3,"weather_code":61,"is_day":1},
"hourly":{"time":["2026-12-04T13:00","2026-12-04T14:00","2026-12-04T15:00"],
  "temperature_2m":[4.5,null,3.9],"weather_code":[61,3,0],
  "precipitation_probability":[70,null,null],"is_day":[1,1,0]},
"daily":{"time":["2026-12-04","2026-12-05"],"weather_code":[61,95],
  "temperature_2m_max":[6.0,8.1],"temperature_2m_min":[1.0,null],
  "precipitation_probability_max":[80,null],"sunrise":["2026-12-04T07:59",null],
  "sunset":["2026-12-04T15:54",null]}}"#;

const BERLIN: &str = r#"{"results":[{"id":2950159,"name":"Berlin","latitude":52.52437,
"longitude":13.41053,"country":"Germany"}],"generationtime_ms":0.5}"#;

#[test]
fn wmo_codes_map_to_conditions_and_icons() {
  let mapped = [0, 1, 2, 3, 48, 56, 67, 82, 77, 86, 96, 4].map(Condition::from_wmo);
  use Condition::*;
  assert_eq!(
    mapped,
    [
      Clear,
      PartlyCloudy,
      PartlyCloudy,
      Overcast,
      Fog,
      Drizzle,
      Rain,
      Rain,
      Snow,
      Snow,
      Thunderstorm,
      Unknown
    ]
  );
  assert_eq!(Clear.icon_name(false), "weather-clear-night");
  assert_eq!(PartlyCloudy.icon_name(true), "weather-few-clouds");
  assert_eq!(Rain.icon_name(false), "weather-showers");
}

#[test]
fn a_forecast_parses_and_leaves_out_what_misses_a_value() {
  let (current, hourly, daily) = parse_forecast(FORECAST).expect("a forecast");
  let current = current.expect("conditions now");
  assert_eq!(current.time.to_string(), "2026-12-04T13:00:00");
  assert_eq!((current.temperature, current.humidity), (4.5, 80.0));
  assert_eq!((current.condition, current.is_day), (Condition::Rain, true));
  assert_eq!(hourly.len(), 2);
  assert_eq!(hourly[1].condition, Condition::Clear);
  assert_eq!(
    (
      hourly[0].precipitation_probability,
      hourly[1].precipitation_probability
    ),
    (Some(70.0), None)
  );
  assert!(!hourly[1].is_day);
  assert_eq!(daily.len(), 1);
  assert_eq!(daily[0].date.to_string(), "2026-12-04");
  assert_eq!(
    daily[0].sunset.map(|t| t.to_string()).as_deref(),
    Some("2026-12-04T15:54:00")
  );
  assert!(parse_forecast("not json").is_err());
  assert_eq!(parse_forecast("{}"), Ok((None, Vec::new(), Vec::new())));
}

#[test]
fn hours_and_days_are_capped() {
  let n = MAX_HOURS + 10;
  let column = |value: &str| vec![value; n].join(",");
  let body = format!(
    r#"{{"hourly":{{"time":[{}],"temperature_2m":[{}],"weather_code":[{}]}},"daily":{{"time":[{}],"weather_code":[{}],"temperature_2m_max":[{}],"temperature_2m_min":[{}]}}}}"#,
    column("\"2026-12-04T13:00\""),
    column("1"),
    column("0"),
    column("\"2026-12-04\""),
    column("0"),
    column("1"),
    column("1"),
  );
  let (_, hourly, daily) = parse_forecast(&body).expect("a forecast");
  assert_eq!((hourly.len(), daily.len()), (MAX_HOURS, 16));
}

#[test]
fn urls_carry_the_units_and_an_escaped_place() {
  let metric = forecast_url("https://x/f", 52.52437, -13.4, Units::Metric);
  assert!(
    metric.starts_with("https://x/f?latitude=52.5244&longitude=-13.4000&current="),
    "{metric}"
  );
  assert!(metric.contains("&daily=weather_code,") && metric.contains("&timezone=auto"));
  assert!(!metric.contains("fahrenheit"));
  let imperial = forecast_url("https://x/f", 0.0, 0.0, Units::Imperial);
  assert!(
    imperial.ends_with("&temperature_unit=fahrenheit&wind_speed_unit=mph"),
    "{imperial}"
  );
  let metric_ms = forecast_url("https://x/f", 0.0, 0.0, Units::MetricMs);
  assert!(metric_ms.ends_with("&wind_speed_unit=ms"), "{metric_ms}");
  assert!(!metric_ms.contains("fahrenheit"));
  assert_eq!(
    geocoding_url("https://x/s", " Zürich, CH&x=1 "),
    "https://x/s?name=Z%C3%BCrich%2C%20CH%26x%3D1&count=1&language=en&format=json"
  );
}

#[test]
fn the_first_place_found_is_used() {
  let ((latitude, _), name) = parse_place(BERLIN).expect("a place");
  assert_eq!((latitude, name.as_str()), (52.52437, "Berlin, Germany"));
  assert_eq!(
    parse_place(r#"{"generationtime_ms":0.1}"#),
    Err("no such place".into())
  );
  assert!(parse_place("[").is_err());
}

/// A `curl` that logs each URL to `calls` and prints the `geocoding` or
/// `forecast` file beside it, failing while that is missing.
fn fake(dir: &TempDir) -> Config {
  let root = dir.path();
  let curl = root.join("curl");
  let root = root.display();
  write_program(
    &curl,
    &format!(
      "#!/bin/sh\nwhile [ \"$#\" -gt 0 ] && [ \"$1\" != --url ]; do shift; done\n\
       echo \"$2\" >> '{root}/calls'\n\
       case \"$2\" in *geocoding*) exec cat '{root}/geocoding' ;; *) exec cat '{root}/forecast' ;; esac\n"
    ),
  );
  std::fs::write(dir.path().join("geocoding"), BERLIN).unwrap();
  std::fs::write(dir.path().join("forecast"), FORECAST).unwrap();
  Config {
    curl,
    weather_cache: Some(dir.path().join("cache")),
    forecast_api: String::from("https://api.test/v1/forecast"),
    geocoding_api: String::from("https://geocoding.test/v1/search"),
    ..offline()
  }
}

fn calls(dir: &TempDir) -> Vec<String> {
  let calls = std::fs::read_to_string(dir.path().join("calls")).unwrap_or_default();
  calls.lines().map(str::to_owned).collect()
}

fn run(shell: &mut Harness, ms: u64) -> usize {
  shell.run_until(Instant::now() + Duration::from_millis(ms))
}

fn cache_files(dir: &Path) -> Vec<PathBuf> {
  std::fs::read_dir(dir).map_or_else(
    |_| Vec::new(),
    |entries| entries.map(|entry| entry.unwrap().path()).collect(),
  )
}

fn berlin() -> Location {
  Location::Place(String::from("Berlin"))
}

#[test]
fn a_place_is_looked_up_once_and_its_forecast_fetched_while_shown() {
  let dir = TempDir::new();
  let mut shell = Harness::new(fake(&dir));
  let nodes = Runtime::current().node_count();
  let (first, second) = (shell.cx.child(), shell.cx.child());
  let weather = first.weather(berlin(), Units::Metric);
  let shared = second.weather(berlin(), Units::Metric);
  assert_eq!(weather.get_untracked(), Weather::default());
  shell.retry_until(
    "a forecast",
    || weather.get_untracked().current.is_some(),
    |_| {},
  );
  let shown = weather.get_untracked();
  assert_eq!(shared.get_untracked(), shown, "one forecast for both");
  assert_eq!(shown.place.as_deref(), Some("Berlin, Germany"));
  assert_eq!(
    (shown.hourly.len(), shown.daily.len(), shown.error),
    (2, 1, None)
  );
  assert!(shown.fetched.is_some());
  let made = calls(&dir);
  assert_eq!(made.len(), 2, "{made:?}");
  assert!(made[0].starts_with("https://geocoding.test/v1/search?name=Berlin&"));
  assert!(made[1].starts_with("https://api.test/v1/forecast?latitude=52.5244&longitude=13.4105&"));
  let cached = cache_files(&dir.path().join("cache"));
  assert_eq!(cached.len(), 1);
  let mode = std::os::unix::fs::PermissionsExt::mode(&cached[0].metadata().unwrap().permissions());
  assert_eq!(mode & 0o777, 0o600, "the location stays private");

  // Again a period later, with no second lookup.
  shell.retry_until("a second fetch", || calls(&dir).len() == 3, |_| {});
  assert!(calls(&dir)[2].starts_with("https://api.test/"));

  // A failure keeps the forecast, says why and tries again soon.
  std::fs::remove_file(dir.path().join("forecast")).unwrap();
  shell.retry_until(
    "an error",
    || weather.get_untracked().error.is_some(),
    |_| {},
  );
  assert!(weather.get_untracked().current.is_some());
  let failed = calls(&dir).len();
  shell.retry_until("a retry", || calls(&dir).len() > failed, |_| {});
  std::fs::write(dir.path().join("forecast"), FORECAST).unwrap();
  shell.retry_until(
    "a recovery",
    || weather.get_untracked().error.is_none(),
    |_| {},
  );

  // With one context left it still fetches; with none it stops.
  let fetched = weather.get_untracked().fetched;
  first.owner().dispose();
  Runtime::current().flush();
  // Its curl ends first, so only the timer is left to stop.
  shell.wait_until("a fetch for the second", || {
    shared.get_untracked().fetched != fetched
  });
  second.owner().dispose();
  Runtime::current().flush();
  assert_eq!(Runtime::current().node_count(), nodes);
  let after = calls(&dir).len();
  assert_eq!(run(&mut shell, 2500), 1, "nothing wakes the shell");
  assert_eq!(calls(&dir).len(), after);
}

#[test]
fn a_restart_shows_the_cached_forecast_at_once_and_waits_out_its_age() {
  let dir = TempDir::new();
  let at = Location::Coordinates {
    latitude: 52.52,
    longitude: 13.41,
  };
  {
    let mut shell = Harness::new(fake(&dir));
    let weather = shell.cx.weather(at.clone(), Units::Imperial);
    shell.retry_until(
      "a forecast",
      || weather.get_untracked().current.is_some(),
      |_| {},
    );
    assert!(calls(&dir)[0].contains("fahrenheit"));
  }
  let fetches = calls(&dir).len();
  let mut shell = Harness::new(fake(&dir));
  let weather = shell.cx.weather(at.clone(), Units::Imperial);
  let shown = weather.get_untracked();
  assert!(
    shown.current.is_some() && shown.fetched.is_some(),
    "at once"
  );
  run(&mut shell, 200);
  assert_eq!(
    calls(&dir).len(),
    fetches,
    "a new cache isn't fetched again"
  );
  shell.retry_until(
    "a fetch once it is old",
    || calls(&dir).len() > fetches,
    |_| {},
  );

  // Other units are another forecast, with nothing cached.
  let metric = shell.cx.weather(at, Units::Metric);
  assert_eq!(metric.get_untracked(), Weather::default());
}

#[test]
fn a_bound_place_is_followed_and_none_fetches_nothing() {
  let dir = TempDir::new();
  let mut shell = Harness::new(fake(&dir));
  let nodes = Runtime::current().node_count();
  let cx = shell.cx.child();
  let (place, other) = (cx.signal(None::<Location>), cx.signal(0));
  let weather = cx.weather(
    move || {
      other.get();
      place.get()
    },
    Units::Metric,
  );
  run(&mut shell, 100);
  assert_eq!(weather.get_untracked(), Weather::default());
  assert!(calls(&dir).is_empty(), "no place, no fetch");

  place.set(Some(berlin()));
  shell.retry_until(
    "a forecast",
    || weather.get_untracked().current.is_some(),
    |_| {},
  );
  let made = calls(&dir).len();
  other.set(1);
  Runtime::current().flush();
  assert!(weather.get_untracked().current.is_some());
  assert_eq!(calls(&dir).len(), made, "the same place isn't asked again");

  place.set(None);
  Runtime::current().flush();
  assert_eq!(weather.get_untracked(), Weather::default());
  run(&mut shell, 300);
  let made = calls(&dir).len();
  run(&mut shell, 2500);
  assert_eq!(calls(&dir).len(), made, "its timer stopped");
  cx.owner().dispose();
  assert_eq!(Runtime::current().node_count(), nodes);
}

#[test]
fn a_panicking_place_is_logged_with_its_call_and_the_shell_goes_on() {
  let dir = TempDir::new();
  let mut shell = Harness::new(fake(&dir));
  let broken = shell.cx.signal(true);
  let place = move || {
    assert!(!broken.get(), "place failure");
    Some(berlin())
  };
  let mut weather = None;
  let logs = capture_logs(|| weather = Some(shell.cx.weather(place, Units::Metric)));
  assert!(
    logs.contains("place failure") && logs.contains("weather/tests.rs"),
    "{logs}"
  );
  let weather = weather.expect("a signal");
  assert_eq!(weather.get_untracked(), Weather::default());
  broken.set(false);
  shell.retry_until(
    "a forecast",
    || weather.get_untracked().current.is_some(),
    |_| {},
  );
}

#[test]
fn a_location_that_cant_be_is_refused_without_fetching() {
  let dir = TempDir::new();
  let mut shell = Harness::new(fake(&dir));
  for location in [
    Location::Coordinates {
      latitude: 91.0,
      longitude: 0.0,
    },
    Location::Coordinates {
      latitude: f64::NAN,
      longitude: 0.0,
    },
    Location::Place(String::from("x")),
  ] {
    let weather = shell.cx.weather(location, Units::Metric);
    assert!(weather.get_untracked().error.is_some());
  }
  assert_eq!(run(&mut shell, 300), 1);
  assert!(calls(&dir).is_empty());
}
