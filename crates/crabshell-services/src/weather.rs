//! The weather from Open-Meteo, fetched through the system's `curl` while
//! a context shows it, and cached so a restart shows the last reply.

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Read;
use std::panic::{self, AssertUnwindSafe, Location as PanicLocation};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use calloop::RegistrationToken;
use calloop::timer::TimeoutAction;
use crabshell_reactive::{Owner, ReadSignal, Signal, untrack};
use crabshell_ui::{Cx, IntoProp, Prop};
use jiff::Timestamp;
use jiff::civil::{Date, DateTime};
use serde::{Deserialize, Serialize};

use crate::Shared;
use crate::http::{self, Fetch, Sink};
use crate::lines::panic_message;

/// How often a forecast is fetched again while shown, and how long a
/// cached one counts as new.
const PERIOD: Duration = if cfg!(test) {
  Duration::from_secs(2)
} else {
  Duration::from_secs(30 * 60)
};
/// How long the first try after a failure waits; each next one waits
/// twice as long, up to [`PERIOD`].
const RETRY: Duration = if cfg!(test) {
  Duration::from_millis(50)
} else {
  Duration::from_secs(60)
};
/// The largest forecast and geocoding replies, and cache file, read.
const MAX_FORECAST: u64 = 1024 * 1024;
const MAX_GEOCODING: u64 = 64 * 1024;
/// The most hours and days kept, Open-Meteo's own limits.
const MAX_HOURS: usize = 16 * 24;
const MAX_DAYS: usize = 16;
/// The longest place name looked up, and kept, in bytes.
const MAX_PLACE: usize = 256;

/// Where to forecast for, from `cx.weather(location, units)`.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Location {
  /// Latitude and longitude in degrees, north and east positive.
  Coordinates {
    /// From -90 to 90.
    latitude: f64,
    /// From -180 to 180.
    longitude: f64,
  },
  /// A place name, such as `Berlin` or `Paris, France`, looked up once
  /// with Open-Meteo's geocoding.
  Place(String),
}

/// The units a forecast is in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Units {
  /// °C and km/h.
  #[default]
  Metric,
  /// °F and mph.
  Imperial,
  /// °C and m/s, as many European forecasts give wind.
  MetricMs,
}

/// The weather for one place, from `cx.weather`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Weather {
  /// The conditions now; `None` until a forecast arrived.
  pub current: Option<CurrentWeather>,
  /// The hours from this one on, up to a day.
  pub hourly: Vec<HourlyWeather>,
  /// The days from today on, up to a week.
  pub daily: Vec<DailyWeather>,
  /// The place geocoding found, such as `Berlin, Germany`; `None` for
  /// coordinates.
  pub place: Option<String>,
  /// When this forecast was fetched, so a card can say how old it is.
  pub fetched: Option<Timestamp>,
  /// Why the last fetch failed, which keeps the forecast before it.
  /// A fetch that works clears it.
  pub error: Option<String>,
}

/// The conditions now. Times are the place's own.
#[derive(Clone, Debug, PartialEq)]
pub struct CurrentWeather {
  /// When it was measured.
  pub time: DateTime,
  /// In °C, or °F for [`Units::Imperial`].
  pub temperature: f64,
  /// What the temperature feels like, with wind and humidity.
  pub apparent_temperature: f64,
  /// Relative humidity in percent.
  pub humidity: f64,
  /// At 10 m, in km/h, mph for [`Units::Imperial`] or m/s for
  /// [`Units::MetricMs`].
  pub wind_speed: f64,
  /// What the weather is like.
  pub condition: Condition,
  /// Whether the sun is up.
  pub is_day: bool,
}

/// One hour's forecast.
#[derive(Clone, Debug, PartialEq)]
pub struct HourlyWeather {
  /// The hour's start.
  pub time: DateTime,
  /// As [`CurrentWeather::temperature`].
  pub temperature: f64,
  /// What the weather is like.
  pub condition: Condition,
  /// The chance of rain or snow in percent, when the model gives one.
  pub precipitation_probability: Option<f64>,
  /// Whether the sun is up.
  pub is_day: bool,
}

/// One day's forecast.
#[derive(Clone, Debug, PartialEq)]
pub struct DailyWeather {
  /// The day.
  pub date: Date,
  /// The day's worst weather.
  pub condition: Condition,
  /// The day's highest and lowest, as [`CurrentWeather::temperature`].
  pub temperature_max: f64,
  /// See `temperature_max`.
  pub temperature_min: f64,
  /// The highest chance of rain or snow in percent, when given.
  pub precipitation_probability: Option<f64>,
  /// When the sun rises and sets, if it does.
  pub sunrise: Option<DateTime>,
  /// See `sunrise`.
  pub sunset: Option<DateTime>,
}

/// The kinds of weather, from a WMO weather code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Condition {
  /// WMO 0.
  Clear,
  /// WMO 1 and 2, mainly clear and partly cloudy.
  PartlyCloudy,
  /// WMO 3.
  Overcast,
  /// WMO 45 and 48.
  Fog,
  /// WMO 51 to 57, freezing drizzle too.
  Drizzle,
  /// WMO 61 to 67 and showers, 80 to 82.
  Rain,
  /// WMO 71 to 77 and snow showers, 85 and 86.
  Snow,
  /// WMO 95 to 99.
  Thunderstorm,
  /// A code the WMO table doesn't list.
  Unknown,
}

impl Condition {
  /// The condition a WMO weather code names, as Open-Meteo's table
  /// lists them; freezing drizzle and rain count as drizzle and rain,
  /// showers as rain or snow.
  pub fn from_wmo(code: u16) -> Condition {
    match code {
      0 => Condition::Clear,
      1 | 2 => Condition::PartlyCloudy,
      3 => Condition::Overcast,
      45 | 48 => Condition::Fog,
      51..=57 => Condition::Drizzle,
      61..=67 | 80..=82 => Condition::Rain,
      71..=77 | 85 | 86 => Condition::Snow,
      95..=99 => Condition::Thunderstorm,
      _ => Condition::Unknown,
    }
  }

  /// The freedesktop icon for it, by day or night, such as
  /// `weather-clear-night`; add `-symbolic` for a symbolic theme's.
  pub fn icon_name(self, is_day: bool) -> &'static str {
    match (self, is_day) {
      (Condition::Clear, true) => "weather-clear",
      (Condition::Clear, false) => "weather-clear-night",
      (Condition::PartlyCloudy, true) => "weather-few-clouds",
      (Condition::PartlyCloudy, false) => "weather-few-clouds-night",
      (Condition::Overcast, _) => "weather-overcast",
      (Condition::Fog, _) => "weather-fog",
      (Condition::Drizzle, _) => "weather-showers-scattered",
      (Condition::Rain, _) => "weather-showers",
      (Condition::Snow, _) => "weather-snow",
      (Condition::Thunderstorm, _) => "weather-storm",
      (Condition::Unknown, _) => "weather-severe-alert",
    }
  }
}

/// Every forecast shown, by location and units, and where they go.
pub(crate) struct Service {
  shared: Rc<Shared>,
  http: Option<Rc<http::Service>>,
  shown: RefCell<HashMap<String, Rc<RefCell<Forecast>>>>,
}

impl Service {
  pub(crate) fn new(shared: Rc<Shared>, http: Option<Rc<http::Service>>) -> Service {
    let shown = RefCell::default();
    Service {
      shared,
      http,
      shown,
    }
  }
}

/// One location's forecast, while a context shows it.
struct Forecast {
  shared: Rc<Shared>,
  http: Option<Rc<http::Service>>,
  /// Holds `signal`, under the root, disposed with the last user.
  owner: Owner,
  signal: Signal<Weather>,
  location: Location,
  units: Units,
  /// The coordinates, given or once geocoding found them.
  coordinates: Option<(f64, f64)>,
  cache: Option<PathBuf>,
  /// The contexts that asked for it and are still there.
  users: usize,
  timer: Option<RegistrationToken>,
  fetch: Option<Fetch>,
  /// How long the next try waits after a failure.
  retry: Duration,
}

/// Counts a user gone when its context goes.
struct Release(Rc<Service>, String);

impl Drop for Release {
  fn drop(&mut self) {
    let Release(service, key) = self;
    let mut shown = service.shown.borrow_mut();
    let Some(forecast) = shown.get(key.as_str()) else {
      return;
    };
    let mut state = forecast.borrow_mut();
    state.users -= 1;
    if state.users > 0 {
      return;
    }
    // Stopped: no timer, no curl, no signal.
    let (timer, fetch, owner) = (state.timer.take(), state.fetch.take(), state.owner);
    drop(state);
    shown.remove(key.as_str());
    drop(shown);
    if let (Some(timer), Some(event_loop)) = (timer, service.shared.event_loop()) {
      event_loop.remove(timer);
    }
    drop(fetch);
    owner.dispose();
  }
}

impl IntoProp<Option<Location>> for Location {
  fn into_prop(self) -> Prop<Option<Location>> {
    Some(self).into_prop()
  }
}

impl IntoProp<Units> for Units {
  fn into_prop(self) -> Prop<Units> {
    // Only `crabshell-ui` can make a plain value of a type it doesn't know.
    (move || self).into_prop()
  }
}

/// `cx.weather(location, units)`.
pub(crate) fn weather(
  cx: &Cx,
  location: Prop<Option<Location>>,
  units: Prop<Units>,
  at: &'static PanicLocation<'static>,
) -> ReadSignal<Weather> {
  let weather = cx.signal(Weather::default());
  let Some(service) = cx.service::<Service>() else {
    tracing::warn!("the weather asked for outside a shell stays empty");
    return weather.read_only();
  };
  let (location, units) = (location.shared(), units.shared());
  // A memo, so a closure that reads other signals fetches again only for
  // another place or other units.
  let wanted = cx.memo(move || {
    panic::catch_unwind(AssertUnwindSafe(|| {
      location().map(|location| (location, units()))
    }))
    .unwrap_or_else(|payload| {
      let message = panic_message(payload.as_ref());
      tracing::error!("cx.weather (called at {at}) panicked choosing its place: {message}");
      None
    })
  });
  // The scope counts as a user of the forecast shown, so another place or
  // the owner going lets the old one stop.
  let owner = cx.owner();
  let mut held: Option<(Option<(Location, Units)>, Owner)> = None;
  let mut follow = move || {
    let wanted = wanted.get();
    if held.as_ref().is_some_and(|(held, _)| *held == wanted) {
      return;
    }
    if let Some((_, old)) = held.take() {
      old.dispose();
    }
    let scope = owner.child();
    if let Some((location, units)) = wanted.clone() {
      let forecast = untrack(|| shown(&service, scope, location, units));
      let show = move || {
        let now = forecast.get();
        update(weather, |weather| *weather = now);
      };
      untrack(show);
      scope.effect(show);
    } else {
      update(weather, |weather| *weather = Weather::default());
    }
    held = Some((wanted, scope));
  };
  // Now, so a cached forecast shows at once, and then on each change.
  untrack(&mut follow);
  cx.effect(follow);
  weather.read_only()
}

/// The forecast for `location` in `units`, shared by all who ask for it
/// and fetched while the owner of one of them lives.
fn shown(
  service: &Rc<Service>,
  owner: Owner,
  location: Location,
  units: Units,
) -> ReadSignal<Weather> {
  let key = format!("{location:?} {units:?}");
  owner.signal(Release(Rc::clone(service), key.clone()));
  if let Some(forecast) = service.shown.borrow().get(&key) {
    let mut state = forecast.borrow_mut();
    state.users += 1;
    return state.signal.read_only();
  }
  let owner = service.shared.root.child();
  let cache = service
    .shared
    .config
    .weather_cache
    .as_ref()
    .map(|dir| dir.join(format!("weather-{}.json", http::art::key(&key))));
  let cached = cache.as_deref().and_then(read_cache);
  let mut weather = Weather::default();
  let mut coordinates = match &location {
    Location::Coordinates {
      latitude,
      longitude,
    } => Some((*latitude, *longitude)),
    Location::Place(_) => None,
  };
  let mut wait = Duration::ZERO;
  if let Some(cached) = cached {
    // A fresh cache, as after a reload, waits for its age to run out.
    let age = Timestamp::now().duration_since(cached.weather.fetched.unwrap_or_default());
    wait = PERIOD.saturating_sub(age.try_into().unwrap_or(PERIOD));
    coordinates = coordinates.or(cached.coordinates);
    weather = cached.weather;
  }
  let signal = owner.signal(weather);
  let forecast = Rc::new(RefCell::new(Forecast {
    shared: Rc::clone(&service.shared),
    http: service.http.clone(),
    owner,
    signal,
    location,
    units,
    coordinates,
    cache,
    users: 1,
    timer: None,
    fetch: None,
    retry: RETRY,
  }));
  service.shown.borrow_mut().insert(key, Rc::clone(&forecast));
  let checked = check(&forecast.borrow().location);
  match checked {
    Ok(()) => schedule(&forecast, wait),
    Err(why) => failed(&forecast, why),
  }
  signal.read_only()
}

/// Why `location` can't be forecast, if it can't.
fn check(location: &Location) -> Result<(), String> {
  match location {
    Location::Coordinates {
      latitude,
      longitude,
    } if !((-90.0..=90.0).contains(latitude) && (-180.0..=180.0).contains(longitude)) => {
      Err(format!("no place at {latitude}, {longitude}"))
    }
    Location::Place(name) if !(2..=MAX_PLACE).contains(&name.trim().len()) => {
      Err(String::from("a place name must be 2 to 256 bytes"))
    }
    _ => Ok(()),
  }
}

/// Fetches again after `wait`, on the loop's turn.
fn schedule(forecast: &Rc<RefCell<Forecast>>, wait: Duration) {
  let weak = Rc::downgrade(forecast);
  let tick = Box::new(move || {
    if let Some(forecast) = Weak::upgrade(&weak) {
      forecast.borrow_mut().timer = None;
      refresh(&forecast);
    }
    TimeoutAction::Drop
  });
  let mut state = forecast.borrow_mut();
  state.timer = state
    .shared
    .event_loop()
    .and_then(|event_loop| event_loop.insert_timer(Instant::now() + wait, tick));
}

/// Starts curl for the place's coordinates, or the forecast.
fn refresh(forecast: &Rc<RefCell<Forecast>>) {
  let mut state = forecast.borrow_mut();
  let (url, cap, geocoding) = match (&state.location, state.coordinates) {
    (_, Some((latitude, longitude))) => (
      forecast_url(
        &state.shared.config.forecast_api,
        latitude,
        longitude,
        state.units,
      ),
      MAX_FORECAST,
      false,
    ),
    (Location::Place(name), None) => (
      geocoding_url(&state.shared.config.geocoding_api, name),
      MAX_GEOCODING,
      true,
    ),
    (Location::Coordinates { .. }, None) => unreachable!("coordinates are given"),
  };
  let Some(service) = state.http.clone() else {
    drop(state);
    return failed(forecast, String::from("no HTTP service"));
  };
  let weak = Rc::downgrade(forecast);
  let done = move |result: Result<Sink, http::HttpError>| {
    if let Some(forecast) = Weak::upgrade(&weak) {
      forecast.borrow_mut().fetch = None;
      let body = result
        .map_err(|error| error.message)
        .and_then(|sink| match sink {
          Sink::Memory(body) => String::from_utf8(body).map_err(|_| "not UTF-8".to_owned()),
          Sink::File(_) => Err(String::from("no body")),
        });
      answered(&forecast, geocoding, body);
    }
  };
  match http::fetch(
    &service,
    &url,
    cap,
    http::TIMEOUT,
    Sink::Memory(Vec::new()),
    done,
  ) {
    Ok(fetch) => state.fetch = Some(fetch),
    Err(error) => {
      drop(state);
      failed(forecast, error.message);
    }
  }
}

/// Acts on a geocoding or forecast reply.
fn answered(forecast: &Rc<RefCell<Forecast>>, geocoding: bool, body: Result<String, String>) {
  if geocoding {
    match body.and_then(|body| parse_place(&body)) {
      Ok((coordinates, place)) => {
        let mut state = forecast.borrow_mut();
        state.coordinates = Some(coordinates);
        update(state.signal, |weather| weather.place = Some(place));
        drop(state);
        refresh(forecast);
      }
      Err(why) => failed(forecast, why),
    }
    return;
  }
  let parsed = body.and_then(|body| parse_forecast(&body).map(|parsed| (parsed, body)));
  let ((current, hourly, daily), body) = match parsed {
    Ok(parsed) => parsed,
    Err(why) => return failed(forecast, why),
  };
  let now = Timestamp::now();
  let mut state = forecast.borrow_mut();
  update(state.signal, |weather| {
    weather.current = current;
    weather.hourly = hourly;
    weather.daily = daily;
    weather.fetched = Some(now);
    weather.error = None;
  });
  state.retry = RETRY;
  if let (Some(path), Some(coordinates)) = (&state.cache, state.coordinates) {
    let place = untrack(|| state.signal.with(|weather| weather.place.clone()));
    write_cache(path, coordinates, place, now, body);
  }
  drop(state);
  schedule(forecast, PERIOD);
}

/// Shows why a fetch failed, keeping the forecast, and tries again later.
fn failed(forecast: &Rc<RefCell<Forecast>>, why: String) {
  let mut state = forecast.borrow_mut();
  if untrack(|| {
    state
      .signal
      .with(|weather| weather.error.as_ref() != Some(&why))
  }) {
    tracing::info!(why, location = ?state.location, "no new weather");
  }
  update(state.signal, |weather| weather.error = Some(why));
  // A location that can never work isn't tried again.
  if check(&state.location).is_err() {
    return;
  }
  let wait = state.retry;
  state.retry = (wait * 2).min(PERIOD);
  drop(state);
  schedule(forecast, wait);
}

/// Changes what `signal` shows, reading it untracked.
fn update(signal: Signal<Weather>, change: impl FnOnce(&mut Weather)) {
  let mut weather = untrack(|| signal.get());
  change(&mut weather);
  signal.try_set(weather);
}

/// The forecast URL, as Open-Meteo's docs name each variable.
pub(crate) fn forecast_url(base: &str, latitude: f64, longitude: f64, units: Units) -> String {
  let units = match units {
    Units::Metric => "",
    Units::Imperial => "&temperature_unit=fahrenheit&wind_speed_unit=mph",
    Units::MetricMs => "&wind_speed_unit=ms",
  };
  format!(
    "{base}?latitude={latitude:.4}&longitude={longitude:.4}\
     &current=temperature_2m,apparent_temperature,relative_humidity_2m,wind_speed_10m,weather_code,is_day\
     &hourly=temperature_2m,weather_code,precipitation_probability,is_day\
     &daily=weather_code,temperature_2m_max,temperature_2m_min,precipitation_probability_max,sunrise,sunset\
     &timezone=auto&forecast_days=7&forecast_hours=24{units}"
  )
}

/// The geocoding URL for the first place called `name`.
pub(crate) fn geocoding_url(base: &str, name: &str) -> String {
  let mut encoded = String::new();
  for byte in name.trim().bytes() {
    match byte {
      b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
        encoded.push(char::from(byte));
      }
      _ => encoded.push_str(&format!("%{byte:02X}")),
    }
  }
  format!("{base}?name={encoded}&count=1&language=en&format=json")
}

/// The first place in a geocoding reply, with its name and country.
pub(crate) fn parse_place(body: &str) -> Result<((f64, f64), String), String> {
  #[derive(Deserialize)]
  struct Reply {
    #[serde(default)]
    results: Vec<Place>,
  }
  #[derive(Deserialize)]
  struct Place {
    name: String,
    latitude: f64,
    longitude: f64,
    country: Option<String>,
  }
  let reply: Reply = serde_json::from_str(body).map_err(|error| error.to_string())?;
  let place = reply.results.into_iter().next().ok_or("no such place")?;
  let name = match place.country {
    Some(country) => format!("{}, {country}", place.name),
    None => place.name,
  };
  Ok(((place.latitude, place.longitude), cut(name)))
}

/// Open-Meteo's columns, hourly or daily: a list of times and a list of
/// each variable, any value of which may be null.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Columns {
  time: Vec<String>,
  temperature_2m: Vec<Option<f64>>,
  weather_code: Vec<Option<f64>>,
  precipitation_probability: Vec<Option<f64>>,
  is_day: Vec<Option<f64>>,
  temperature_2m_max: Vec<Option<f64>>,
  temperature_2m_min: Vec<Option<f64>>,
  precipitation_probability_max: Vec<Option<f64>>,
  sunrise: Vec<Option<String>>,
  sunset: Vec<Option<String>>,
}

type Parsed = (
  Option<CurrentWeather>,
  Vec<HourlyWeather>,
  Vec<DailyWeather>,
);

/// A forecast reply's conditions, hours and days. An entry missing a
/// value it needs is left out.
pub(crate) fn parse_forecast(body: &str) -> Result<Parsed, String> {
  #[derive(Deserialize)]
  struct Reply {
    current: Option<RawCurrent>,
    #[serde(default)]
    hourly: Columns,
    #[serde(default)]
    daily: Columns,
  }
  #[derive(Deserialize)]
  struct RawCurrent {
    time: String,
    temperature_2m: Option<f64>,
    apparent_temperature: Option<f64>,
    relative_humidity_2m: Option<f64>,
    wind_speed_10m: Option<f64>,
    weather_code: Option<f64>,
    is_day: Option<f64>,
  }
  let reply: Reply = serde_json::from_str(body).map_err(|error| error.to_string())?;
  let current = reply.current.and_then(|now| {
    Some(CurrentWeather {
      time: now.time.parse().ok()?,
      temperature: now.temperature_2m?,
      apparent_temperature: now.apparent_temperature?,
      humidity: now.relative_humidity_2m?,
      wind_speed: now.wind_speed_10m?,
      condition: condition(now.weather_code?),
      is_day: now.is_day? != 0.0,
    })
  });
  let at = |column: &[Option<f64>], index: usize| column.get(index).copied().flatten();
  let time = |column: &[Option<String>], index: usize| {
    column.get(index)?.as_deref()?.parse::<DateTime>().ok()
  };
  let columns = &reply.hourly;
  let hourly = (0..columns.time.len().min(MAX_HOURS))
    .filter_map(|index| {
      Some(HourlyWeather {
        time: columns.time[index].parse().ok()?,
        temperature: at(&columns.temperature_2m, index)?,
        condition: condition(at(&columns.weather_code, index)?),
        precipitation_probability: at(&columns.precipitation_probability, index),
        is_day: at(&columns.is_day, index).is_none_or(|day| day != 0.0),
      })
    })
    .collect();
  let columns = &reply.daily;
  let daily = (0..columns.time.len().min(MAX_DAYS))
    .filter_map(|index| {
      Some(DailyWeather {
        date: columns.time[index].parse().ok()?,
        condition: condition(at(&columns.weather_code, index)?),
        temperature_max: at(&columns.temperature_2m_max, index)?,
        temperature_min: at(&columns.temperature_2m_min, index)?,
        precipitation_probability: at(&columns.precipitation_probability_max, index),
        sunrise: time(&columns.sunrise, index),
        sunset: time(&columns.sunset, index),
      })
    })
    .collect();
  Ok((current, hourly, daily))
}

fn condition(code: f64) -> Condition {
  // A code past u16 saturates to one the table doesn't list.
  Condition::from_wmo(code as u16)
}

/// What the cache keeps: the last forecast reply, where it was for and
/// when it came.
#[derive(Deserialize, Serialize)]
struct CacheFile {
  latitude: f64,
  longitude: f64,
  place: Option<String>,
  /// Milliseconds since the epoch.
  fetched: i64,
  forecast: String,
}

/// What a cache file held.
struct Cached {
  coordinates: Option<(f64, f64)>,
  weather: Weather,
}

fn read_cache(path: &std::path::Path) -> Option<Cached> {
  // Only a regular file, so a pipe there never blocks the shell.
  let file = crate::file::open_file(path).ok()?;
  let mut bytes = Vec::new();
  file.take(MAX_FORECAST * 2).read_to_end(&mut bytes).ok()?;
  let read = serde_json::from_slice::<CacheFile>(&bytes)
    .map_err(|error| error.to_string())
    .and_then(|file| Ok((parse_forecast(&file.forecast)?, file)));
  let ((current, hourly, daily), file) = read
    .inspect_err(|why| tracing::info!(why, path = %path.display(), "a weather cache was skipped"))
    .ok()?;
  Some(Cached {
    coordinates: Some((file.latitude, file.longitude)),
    weather: Weather {
      current,
      hourly,
      daily,
      place: file.place.map(cut),
      fetched: Timestamp::from_millisecond(file.fetched).ok(),
      error: None,
    },
  })
}

fn write_cache(
  path: &std::path::Path,
  (latitude, longitude): (f64, f64),
  place: Option<String>,
  fetched: Timestamp,
  forecast: String,
) {
  let file = CacheFile {
    latitude,
    longitude,
    place,
    fetched: fetched.as_millisecond(),
    forecast,
  };
  // Made private first, as it holds the location; a rewrite keeps that.
  let private = || {
    use std::os::unix::fs::OpenOptionsExt;
    let dir = path.parent().unwrap_or(path);
    std::fs::create_dir_all(dir)?;
    let made = std::fs::OpenOptions::new()
      .write(true)
      .create_new(true)
      .mode(0o600)
      .open(path);
    match made {
      Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => Err(error),
      _ => Ok(()),
    }
  };
  let written = private().and_then(|()| {
    let bytes = serde_json::to_vec(&file).map_err(std::io::Error::other)?;
    crate::file::write_whole(path, &bytes)
  });
  if let Err(error) = written {
    tracing::info!(%error, path = %path.display(), "the weather couldn't be cached");
  }
}

/// `text` cut to [`MAX_PLACE`] bytes at a character.
fn cut(mut text: String) -> String {
  if text.len() > MAX_PLACE {
    text.truncate(text.floor_char_boundary(MAX_PLACE));
  }
  text
}
