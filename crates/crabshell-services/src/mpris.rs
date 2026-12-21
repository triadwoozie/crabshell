//! Media players over MPRIS: every program on the session bus that owns
//! an `org.mpris.MediaPlayer2.*` name, such as a music player or a
//! browser playing a video.
//!
//! The players are listed with `ListNames` and followed through the
//! bus's `NameOwnerChanged`. Each is read whole when it appears, then
//! kept up to date from its `PropertiesChanged` and `Seeked`. MPRIS never
//! says when the position moves, so it is read again when a player
//! starts, stops, changes speed or changes track, and
//! [`Player::position_at`] works out the rest.
//!
//! Everything runs on the services' executor, on the main thread. One
//! stream reads every message the bus sends this connection, so a quiet
//! bus leaves the shell asleep.

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::future::poll_fn;
use std::panic::Location;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Once;
use std::time::{Duration, Instant};

use calloop::RegistrationToken;
use calloop::timer::TimeoutAction;
use crabshell_reactive::{Owner, ReadSignal, Signal};
use crabshell_ui::{Cx, IntoProp, OnScreen};
use zbus::export::futures_core::Stream;
use zbus::message::Type as Kind;
use zbus::{
  Connection, DynamicType, Message, MessageStream, OwnedObjectPath, OwnedVariant, Variant,
};

use crate::Shared;
use crate::dbus::{self, BUS, BUS_PATH, CALL_TIMEOUT, PROPERTIES, Props, set_changed};

/// What every player's bus name starts with.
const PREFIX: &str = "org.mpris.MediaPlayer2.";
/// playerctld mirrors whichever player was active last, so showing it
/// would show that player twice.
const PLAYERCTLD: &str = "org.mpris.MediaPlayer2.playerctld";
const PATH: &str = "/org/mpris/MediaPlayer2";
/// The interface with the player's name and `Raise`.
const ROOT: &str = "org.mpris.MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";

const MAX_PLAYERS: usize = 32;
const MAX_ARTISTS: usize = 32;
/// The longest text kept, in bytes.
const MAX_TEXT: usize = 4096;

/// The properties this service reads, by interface: any other is dropped
/// on receipt so a player's extra fields or blobs aren't kept in RAM.
fn read_prop(interface: &str, name: &str) -> bool {
  match interface {
    ROOT => matches!(name, "Identity" | "DesktopEntry"),
    PLAYER => matches!(
      name,
      "PlaybackStatus"
        | "Metadata"
        | "CanPlay"
        | "CanPause"
        | "CanGoNext"
        | "CanGoPrevious"
        | "CanSeek"
        | "CanControl"
        | "Volume"
        | "Shuffle"
        | "LoopStatus"
        | "Rate"
    ),
    _ => false,
  }
}

/// Whether a player plays, from MPRIS's `PlaybackStatus`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PlaybackStatus {
  /// Playing.
  Playing,
  /// Paused, to go on from where it is.
  Paused,
  /// Stopped, or a status this list doesn't know.
  Stopped,
}

/// What a player does at the end, from MPRIS's `LoopStatus`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum LoopStatus {
  /// Stops at the end of the playlist.
  None,
  /// Plays the track again.
  Track,
  /// Plays the playlist again.
  Playlist,
}

impl LoopStatus {
  fn parse(name: &str) -> Option<LoopStatus> {
    match name {
      "None" => Some(LoopStatus::None),
      "Track" => Some(LoopStatus::Track),
      "Playlist" => Some(LoopStatus::Playlist),
      _ => None,
    }
  }

  fn name(self) -> &'static str {
    match self {
      LoopStatus::None => "None",
      LoopStatus::Track => "Track",
      LoopStatus::Playlist => "Playlist",
    }
  }
}

/// A media player and its track, as MPRIS describes them. Text is cut to
/// 4 KiB.
#[derive(Clone, Debug, PartialEq)]
pub struct Player {
  /// Its bus name, such as `org.mpris.MediaPlayer2.vlc`, unique while it
  /// runs. The key to give `children_keyed`, and what
  /// [`Mpris::play_pause`] and the rest take.
  pub id: String,
  /// Its name for people, such as `VLC media player`.
  pub identity: String,
  /// Its desktop file's name without `.desktop`, such as `vlc`, or `""`.
  pub desktop_entry: String,
  /// Whether it plays.
  pub status: PlaybackStatus,
  /// The track's title. Without one, the last part of its `file://` or
  /// `http(s)://` URL, such as `Sinnerman.flac`, or `""`.
  pub title: String,
  /// The track's artists, at most 32.
  pub artists: Vec<String>,
  /// The track's album, or `""`.
  pub album: String,
  /// Where the track's cover art is, such as a `file://` URL, or `""`.
  pub art_url: String,
  /// How long the track is, if the player says.
  pub length: Option<Duration>,
  /// Whether [`Mpris::play`] would do anything.
  pub can_play: bool,
  /// Whether [`Mpris::pause`] would do anything.
  pub can_pause: bool,
  /// Whether [`Mpris::next`] would do anything.
  pub can_go_next: bool,
  /// Whether [`Mpris::previous`] would do anything.
  pub can_go_previous: bool,
  /// Whether [`Mpris::seek`] and [`Mpris::set_position`] would do
  /// anything.
  pub can_seek: bool,
  /// Whether it can be controlled at all.
  pub can_control: bool,
  /// Its volume, 1.0 for full, if it has one.
  pub volume: Option<f64>,
  /// Whether it shuffles, if it can.
  pub shuffle: Option<bool>,
  /// What it does at the end, if it can loop.
  pub loop_status: Option<LoopStatus>,
  /// How fast it plays, 1.0 for normal speed.
  pub rate: f64,
  /// Where playback was at [`position_known_at`](Self::position_known_at).
  pub position: Duration,
  /// When [`position`](Self::position) was read.
  pub position_known_at: Instant,
}

impl Player {
  /// Where playback is at `now`: [`position`](Self::position), moved on
  /// at [`rate`](Self::rate) since it was read while the player plays,
  /// and never past the track's length. A bar that shows it ticking
  /// calls this from a clock of its own.
  pub fn position_at(&self, now: Instant) -> Duration {
    let mut position = self.position;
    if self.status == PlaybackStatus::Playing {
      let elapsed = now.saturating_duration_since(self.position_known_at);
      let moved = position.as_secs_f64() + elapsed.as_secs_f64() * self.rate;
      position = Duration::try_from_secs_f64(moved.max(0.0)).unwrap_or(position);
    }
    self.length.map_or(position, |length| position.min(length))
  }

  fn from_props(id: String, props: &PlayerProps, position: Duration, at: Instant) -> Player {
    Player {
      id,
      identity: props.identity.clone(),
      desktop_entry: props.desktop_entry.clone(),
      status: props.status,
      title: props.track.title.clone(),
      artists: props.track.artists.clone(),
      album: props.track.album.clone(),
      art_url: props.track.art_url.clone(),
      length: props.track.length,
      can_play: props.can_play,
      can_pause: props.can_pause,
      can_go_next: props.can_go_next,
      can_go_previous: props.can_go_previous,
      can_seek: props.can_seek,
      can_control: props.can_control,
      volume: props.volume,
      shuffle: props.shuffle,
      loop_status: props.loop_status,
      rate: props.rate,
      position,
      position_known_at: at,
    }
  }
}

/// The bounded subset of `Metadata` fields this service reads.
#[derive(Default)]
struct TrackMeta {
  track_id: Option<OwnedObjectPath>,
  title: String,
  artists: Vec<String>,
  album: String,
  art_url: String,
  length: Option<Duration>,
}

impl TrackMeta {
  fn from_variant(value: &OwnedVariant) -> TrackMeta {
    let Variant::Dict(dict) = &**value else {
      return TrackMeta::default();
    };
    let mut track = TrackMeta::default();
    let mut title = None;
    let mut url = None;
    for (key, value) in dict.iter() {
      let (Variant::Str(key), Variant::Variant(value)) = (key, value) else {
        continue;
      };
      match key.as_str() {
        // A cut object path or URL would point elsewhere.
        "mpris:trackid" => {
          if let Variant::ObjectPath(path) = &**value
            && path.len() <= MAX_TEXT
          {
            track.track_id = Some(OwnedObjectPath::from(path.to_owned()));
          }
        }
        // Some players say 0 for a stream.
        "mpris:length" => {
          track.length = micros(value).filter(|length| !length.is_zero());
        }
        "mpris:artUrl" => {
          if let Variant::Str(art) = &**value
            && art.len() <= MAX_TEXT
          {
            track.art_url = art.as_str().to_owned();
          }
        }
        "xesam:title" => {
          if let Variant::Str(text) = &**value {
            title = Some(cut(text.as_str()));
          }
        }
        "xesam:url" => {
          if let Variant::Str(text) = &**value {
            url = Some(text.as_str());
          }
        }
        "xesam:artist" => {
          if let Variant::Array(artists) = &**value {
            track.artists = artists
              .inner()
              .iter()
              .filter_map(|name| <&str>::try_from(name).ok())
              .take(MAX_ARTISTS)
              .map(cut)
              .collect();
          }
        }
        "xesam:album" => {
          if let Variant::Str(album) = &**value {
            track.album = cut(album.as_str());
          }
        }
        _ => {}
      }
    }
    track.title = title
      .filter(|title| !title.trim().is_empty())
      .unwrap_or_else(|| title_from_url(url.unwrap_or_default()));
    track
  }
}

/// Only the `org.mpris.MediaPlayer2` and `Player` properties this service
/// reads, already parsed and capped, so raw D-Bus variants aren't kept.
struct PlayerProps {
  identity: String,
  desktop_entry: String,
  status: PlaybackStatus,
  track: TrackMeta,
  can_play: bool,
  can_pause: bool,
  can_go_next: bool,
  can_go_previous: bool,
  can_seek: bool,
  can_control: bool,
  volume: Option<f64>,
  shuffle: Option<bool>,
  loop_status: Option<LoopStatus>,
  rate: f64,
}

impl Default for PlayerProps {
  fn default() -> PlayerProps {
    PlayerProps {
      identity: String::new(),
      desktop_entry: String::new(),
      status: PlaybackStatus::Stopped,
      track: TrackMeta::default(),
      can_play: false,
      can_pause: false,
      can_go_next: false,
      can_go_previous: false,
      can_seek: false,
      can_control: false,
      volume: None,
      shuffle: None,
      loop_status: None,
      rate: 1.0,
    }
  }
}

impl PlayerProps {
  fn from_dbus(root: &Props, player: &Props) -> PlayerProps {
    let mut props = PlayerProps::default();
    props.apply_root(root, &[]);
    props.apply_player(player, &[]);
    props
  }

  fn apply_root(&mut self, changed: &Props, dropped: &[String]) {
    for name in dropped {
      match name.as_str() {
        "Identity" => self.identity.clear(),
        "DesktopEntry" => self.desktop_entry.clear(),
        _ => {}
      }
    }
    for (name, value) in changed {
      match name.as_str() {
        "Identity" => self.identity = text_value(value),
        "DesktopEntry" => self.desktop_entry = text_value(value),
        _ => {}
      }
    }
  }

  fn apply_player(&mut self, changed: &Props, dropped: &[String]) {
    for name in dropped {
      match name.as_str() {
        "PlaybackStatus" => self.status = PlaybackStatus::Stopped,
        "Metadata" => self.track = TrackMeta::default(),
        "CanPlay" => self.can_play = false,
        "CanPause" => self.can_pause = false,
        "CanGoNext" => self.can_go_next = false,
        "CanGoPrevious" => self.can_go_previous = false,
        "CanSeek" => self.can_seek = false,
        "CanControl" => self.can_control = false,
        "Volume" => self.volume = None,
        "Shuffle" => self.shuffle = None,
        "LoopStatus" => self.loop_status = None,
        "Rate" => self.rate = 1.0,
        _ => {}
      }
    }
    for (name, value) in changed {
      match name.as_str() {
        "PlaybackStatus" => {
          self.status = match <&str>::try_from(value).ok() {
            Some("Playing") => PlaybackStatus::Playing,
            Some("Paused") => PlaybackStatus::Paused,
            _ => PlaybackStatus::Stopped,
          };
        }
        "Metadata" => self.track = TrackMeta::from_variant(value),
        "CanPlay" => self.can_play = bool::try_from(value).unwrap_or(false),
        "CanPause" => self.can_pause = bool::try_from(value).unwrap_or(false),
        "CanGoNext" => self.can_go_next = bool::try_from(value).unwrap_or(false),
        "CanGoPrevious" => self.can_go_previous = bool::try_from(value).unwrap_or(false),
        "CanSeek" => self.can_seek = bool::try_from(value).unwrap_or(false),
        "CanControl" => self.can_control = bool::try_from(value).unwrap_or(false),
        "Volume" => self.volume = f64::try_from(value).ok().filter(|v| v.is_finite()),
        "Shuffle" => self.shuffle = bool::try_from(value).ok(),
        "LoopStatus" => {
          self.loop_status = <&str>::try_from(value).ok().and_then(LoopStatus::parse);
        }
        "Rate" => {
          self.rate = f64::try_from(value)
            .ok()
            .filter(|rate| rate.is_finite())
            .unwrap_or(1.0);
        }
        _ => {}
      }
    }
  }
}

/// `value` as a string cut to [`MAX_TEXT`], or `""`.
fn text_value(value: &OwnedVariant) -> String {
  cut(<&str>::try_from(value).unwrap_or_default())
}

/// A title for a track that has none, as VLC sends a file without tags:
/// the last part of its `file://` or `http(s)://` URL, decoded, with its
/// extension, as file managers show a file's name. `""` for another URL,
/// one with no path after its host, or one that ends in `/`.
fn title_from_url(url: &str) -> String {
  let Some((scheme, rest)) = url.split_once("://") else {
    return String::new();
  };
  if !matches!(
    scheme.to_ascii_lowercase().as_str(),
    "file" | "http" | "https"
  ) {
    return String::new();
  }
  let rest = rest.split(['?', '#']).next().unwrap_or_default();
  let Some((_host, path)) = rest.split_once('/') else {
    return String::new();
  };
  let name = path.rsplit('/').next().unwrap_or_default();
  let mut bytes = Vec::with_capacity(name.len().min(MAX_TEXT));
  let mut rest = name.as_bytes();
  while let Some((&byte, after)) = rest.split_first() {
    // Up to 3 extra bytes so a multi-byte UTF-8 char at the cap isn't split.
    if bytes.len() >= MAX_TEXT + 3 {
      break;
    }
    let hex = after
      .get(..2)
      .filter(|hex| hex.iter().all(u8::is_ascii_hexdigit));
    let decoded = hex.and_then(|hex| u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok());
    match decoded {
      Some(decoded) if byte == b'%' => {
        bytes.push(decoded);
        rest = &after[2..];
      }
      // A stray `%` stays as written.
      _ => {
        bytes.push(byte);
        rest = after;
      }
    }
  }
  cut(&String::from_utf8_lossy(&bytes))
}

/// `text` cut to [`MAX_TEXT`] bytes, at a char boundary.
fn cut(text: &str) -> String {
  text[..text.floor_char_boundary(MAX_TEXT)].to_owned()
}

/// A time in microseconds, as MPRIS gives them, of any integer type.
/// `None` for a negative one or another type.
fn micros(value: &Variant<'_>) -> Option<Duration> {
  let micros = match *value {
    Variant::I64(n) => u64::try_from(n).ok()?,
    Variant::U64(n) => n,
    Variant::I32(n) => u64::try_from(n).ok()?,
    Variant::U32(n) => n.into(),
    Variant::I16(n) => u64::try_from(n).ok()?,
    Variant::U16(n) => n.into(),
    Variant::U8(n) => n.into(),
    _ => return None,
  };
  Some(Duration::from_micros(micros))
}

/// The media players, from `cx.mpris()`. A clone is cheap and shares the
/// one connection.
#[derive(Clone)]
pub struct Mpris {
  /// `None` when the shell provided no services.
  service: Option<Rc<Service>>,
  players: ReadSignal<Vec<Player>>,
  /// The asking context's owner, which [`position`](Self::position)'s
  /// signal and timer go with.
  owner: Owner,
  /// Whether a window of the asking context's scope is on the screen.
  on_screen: OnScreen,
}

impl Mpris {
  /// Every player, in the order they appeared on the bus. Empty while
  /// there is no session bus. A player shows once it is read.
  pub fn players(&self) -> ReadSignal<Vec<Player>> {
    self.players
  }

  /// Where player `id` is, an id or a closure giving one, moved on at
  /// each whole second of playback while it plays, and at once when it
  /// seeks, stops or changes track. Paused, stopped, at the track's end or
  /// with no such player, nothing wakes the shell; `None` or an unknown
  /// id gives zero. The ticks go with the context `cx.mpris()` was called
  /// on, so ask inside the window that shows it. A panic in the closure is
  /// logged with where `position` was called, and the value stays.
  #[track_caller]
  pub fn position(&self, id: impl IntoProp<Option<String>>) -> ReadSignal<Duration> {
    let at = Location::caller();
    let shown = self.owner.signal(Duration::ZERO);
    let Some(event_loop) = self.service.as_ref().and_then(|s| s.shared.event_loop()) else {
      return shown.read_only();
    };
    let timer: Rc<Cell<Option<RegistrationToken>>> = Rc::default();
    let held = Rc::clone(&timer);
    let stop: Rc<dyn Fn()> = Rc::new(move || {
      if let Some(token) = held.take() {
        event_loop.remove(token);
      }
    });
    self.owner.signal(Stop(Rc::clone(&stop)));
    let (players, id, on_screen) = (self.players, id.into_prop().shared(), self.on_screen);
    let Some(event_loop) = self.service.as_ref().and_then(|s| s.shared.event_loop()) else {
      return shown.read_only();
    };
    let effect = self.owner.effect(move || {
      let player = id().and_then(|id| {
        let all = |all: &Vec<Player>| all.iter().find(|player| player.id == id).cloned();
        players.with(all)
      });
      stop();
      let now = Instant::now();
      set_changed(
        shown,
        player
          .as_ref()
          .map_or(Duration::ZERO, |p| p.position_at(now)),
      );
      // No window shows it, so only a change the player tells moves it.
      if !on_screen.get() {
        return;
      }
      let Some((player, first)) = player.and_then(|p| next_tick(&p, now).map(|at| (p, at))) else {
        return;
      };
      let tick = Box::new(move || {
        let now = Instant::now();
        let next = next_tick(&player, now);
        match next {
          Some(next) if shown.try_set(player.position_at(now)) => TimeoutAction::ToInstant(next),
          _ => {
            shown.try_set(player.position_at(now));
            TimeoutAction::Drop
          }
        }
      });
      timer.set(event_loop.insert_timer(first, tick));
    });
    effect.named(format!("cx.mpris().position (called at {at})"));
    shown.read_only()
  }

  /// Tells player `id` to play if it is paused, and to pause if it
  /// plays. A refusal or an unknown `id` is logged, as for every method
  /// here.
  pub fn play_pause(&self, id: &str) {
    self.call(id, PLAYER, "PlayPause", ());
  }

  /// Tells player `id` to play.
  pub fn play(&self, id: &str) {
    self.call(id, PLAYER, "Play", ());
  }

  /// Tells player `id` to pause.
  pub fn pause(&self, id: &str) {
    self.call(id, PLAYER, "Pause", ());
  }

  /// Tells player `id` to stop.
  pub fn stop(&self, id: &str) {
    self.call(id, PLAYER, "Stop", ());
  }

  /// Tells player `id` to go to the next track.
  pub fn next(&self, id: &str) {
    self.call(id, PLAYER, "Next", ());
  }

  /// Tells player `id` to go to the previous track.
  pub fn previous(&self, id: &str) {
    self.call(id, PLAYER, "Previous", ());
  }

  /// Moves player `id` `seconds` on from where it is, or back for a
  /// negative number. One that isn't finite isn't sent.
  pub fn seek(&self, id: &str, seconds: f64) {
    if !seconds.is_finite() {
      return tracing::warn!(id, seconds, "a seek by no finite time; not sent");
    }
    let offset = (seconds * 1e6).round() as i64;
    self.call(id, PLAYER, "Seek", offset);
  }

  /// Moves player `id` to `position` in its track. A player that names
  /// no track can't be moved this way, which is logged.
  pub fn set_position(&self, id: &str, position: Duration) {
    let track = self.service.as_ref().and_then(|service| service.track(id));
    let Some(track) = track else {
      return tracing::warn!(id, "the media player names no track; no position set");
    };
    let at = i64::try_from(position.as_micros()).unwrap_or(i64::MAX);
    self.call(id, PLAYER, "SetPosition", (track, at));
  }

  /// Sets player `id`'s volume, 1.0 for full. One that isn't finite
  /// isn't sent.
  pub fn set_volume(&self, id: &str, volume: f64) {
    if !volume.is_finite() {
      return tracing::warn!(id, volume, "a volume that isn't finite; not sent");
    }
    self.set(id, "Volume", Variant::from(volume));
  }

  /// Turns player `id`'s shuffle on or off.
  pub fn set_shuffle(&self, id: &str, shuffle: bool) {
    self.set(id, "Shuffle", Variant::from(shuffle));
  }

  /// Sets what player `id` does at the end.
  pub fn set_loop(&self, id: &str, status: LoopStatus) {
    self.set(id, "LoopStatus", Variant::from(status.name()));
  }

  /// Asks player `id` to show its window.
  pub fn raise(&self, id: &str) {
    self.call(id, ROOT, "Raise", ());
  }

  /// The service and its connection, if player `id` is on the bus. An
  /// unknown `id` is logged.
  fn target(&self, id: &str, method: &str) -> Option<(Rc<Shared>, Connection)> {
    let service = self.service.as_ref()?;
    let state = service.state.borrow();
    let target = state
      .as_ref()
      .filter(|state| state.entries.iter().any(|entry| entry.id == id))
      .and_then(|state| state.connection.clone());
    if target.is_none() {
      tracing::warn!(id, method, "no such media player");
    }
    Some((Rc::clone(&service.shared), target?))
  }

  /// Calls `method` on player `id`, without waiting for the answer.
  fn call<B>(&self, id: &str, interface: &'static str, method: &'static str, body: B)
  where
    B: serde::Serialize + DynamicType + 'static,
  {
    let Some((shared, connection)) = self.target(id, method) else {
      return;
    };
    let id = id.to_owned();
    let spawner = Rc::clone(&shared);
    spawner.spawn(async move {
      let call = connection.call_method(Some(id.as_str()), PATH, Some(interface), method, &body);
      if let Err(error) = shared.timeout(CALL_TIMEOUT, call).await {
        tracing::info!(id, method, %error, "the media player refused");
      }
    });
  }

  /// Sets player `id`'s property `name`, without waiting for the answer.
  fn set(&self, id: &str, name: &'static str, value: Variant<'static>) {
    let Some((shared, connection)) = self.target(id, name) else {
      return;
    };
    let id = id.to_owned();
    let spawner = Rc::clone(&shared);
    spawner.spawn(async move {
      let set = dbus::set(&shared, &connection, &id, (PATH, PLAYER), name, value);
      if let Err(error) = set.await {
        tracing::info!(id, name, %error, "the media player refused");
      }
    });
  }
}

/// `cx.mpris()`.
pub(crate) fn mpris(cx: &Cx) -> Mpris {
  let Some(service) = cx.service::<Service>() else {
    static LOGGED: Once = Once::new();
    LOGGED.call_once(|| {
      tracing::warn!("cx.mpris() needs the services the shell provides; it stays empty");
    });
    return Mpris {
      service: None,
      players: cx.signal(Vec::new()).read_only(),
      owner: cx.owner(),
      on_screen: cx.on_screen(),
    };
  };
  let players = service.start();
  Mpris {
    service: Some(service),
    players,
    owner: cx.owner(),
    on_screen: cx.on_screen(),
  }
}

/// When `player`'s position, seen at `now`, next reaches a whole second:
/// `None` while it isn't playing forward or that second is past the
/// track's end.
pub(crate) fn next_tick(player: &Player, now: Instant) -> Option<Instant> {
  let rate = player.rate;
  if player.status != PlaybackStatus::Playing || !rate.is_finite() || rate <= 0.0 {
    return None;
  }
  let position = player.position_at(now).as_secs_f64();
  let next = position.floor() + 1.0;
  if player
    .length
    .is_some_and(|length| next > length.as_secs_f64())
  {
    return None;
  }
  let wait = Duration::try_from_secs_f64((next - position) / rate).ok()?;
  now.checked_add(wait.max(Duration::from_millis(1)))
}

/// Runs its closure when the owner keeping it goes: stops a position's
/// timer.
struct Stop(Rc<dyn Fn()>);

impl Drop for Stop {
  fn drop(&mut self) {
    (self.0)();
  }
}

/// The media players of one shell, followed from the first ask.
pub(crate) struct Service {
  shared: Rc<Shared>,
  state: RefCell<Option<State>>,
}

struct State {
  players: Signal<Vec<Player>>,
  /// The session bus, once joined.
  connection: Option<Connection>,
  /// Every player on the bus, in the order they appeared, read or not.
  entries: Vec<Entry>,
  /// Monotonic counter so a slow reply from a gone or replaced entry never
  /// matches a newer read.
  next_read: u64,
}

/// Where a player's whole read stands.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reading {
  Idle,
  Busy,
  /// Busy, and `PropertiesChanged` came meanwhile, which the read may have
  /// missed, so read again once it finishes.
  Stale,
}

struct Entry {
  /// Its bus name.
  id: String,
  /// The unique name that owns it, which its signals come from. `None`
  /// until the bus or a read says.
  owner: Option<String>,
  /// The active whole read's generation, so a slow reply never overwrites a
  /// newer read.
  read: u64,
  /// Whether a whole read is in flight, and whether a property change came
  /// during it.
  reading: Reading,
  /// Counts position updates (whole reads, position reads and `Seeked`), so an
  /// older reply never overwrites a newer position without cancelling a whole
  /// read.
  positions: u64,
  /// Its filtered `org.mpris.MediaPlayer2` and `Player` properties. `None`
  /// until a read works.
  props: Option<PlayerProps>,
  /// The position as last read, and when.
  position: (Duration, Instant),
}

impl Service {
  pub(crate) fn new(shared: Rc<Shared>) -> Service {
    Service {
      shared,
      state: RefCell::new(None),
    }
  }

  /// The list, joining the bus if this is the first ask.
  fn start(self: &Rc<Self>) -> ReadSignal<Vec<Player>> {
    if let Some(state) = &*self.state.borrow() {
      return state.players.read_only();
    }
    let players = self.shared.root.signal(Vec::new());
    *self.state.borrow_mut() = Some(State {
      players,
      connection: None,
      entries: Vec::new(),
      next_read: 0,
    });
    match self.shared.config.session_bus.clone() {
      Some(address) => self.shared.spawn(run(Rc::clone(self), address)),
      None => tracing::info!("no session bus, so there are no media players"),
    }
    players.read_only()
  }

  /// Whether the list is still there: its owner, the root, isn't disposed.
  fn alive(&self) -> bool {
    let state = self.state.borrow();
    let alive = state
      .as_ref()
      .and_then(|state| state.players.try_with(|_| ()));
    alive.is_some()
  }

  fn with_entry<R>(&self, id: &str, f: impl FnOnce(&mut Entry) -> R) -> Option<R> {
    let mut state = self.state.borrow_mut();
    let entry = state
      .as_mut()?
      .entries
      .iter_mut()
      .find(|entry| entry.id == id)?;
    Some(f(entry))
  }

  /// The track player `id` plays, for `SetPosition`.
  fn track(&self, id: &str) -> Option<OwnedObjectPath> {
    self
      .with_entry(id, |entry| entry.props.as_ref()?.track.track_id.clone())
      .flatten()
  }

  /// Subscribes to the players' names and signals, then reads every
  /// player already on the bus.
  async fn join(self: &Rc<Self>, connection: &Connection) -> zbus::Result<()> {
    let names = format!(
      "type='signal',sender='{BUS}',interface='{BUS}',member='NameOwnerChanged',\
       arg0namespace='{ROOT}'"
    );
    // From any sender: `on_signal` keeps the players' own.
    let signals = format!("type='signal',path='{PATH}'");
    for rule in [names, signals] {
      dbus::bus_call(connection, "AddMatch", &rule).await?;
    }
    let call = connection.call_method(Some(BUS), BUS_PATH, Some(BUS), "ListNames", &());
    let names: Vec<String> = call.await?.body().deserialize()?;
    // Each read asks for its owner. Awaiting them here would leave the
    // bus's messages unread, and zbus stops reading at 64.
    for name in names.into_iter().filter(|name| is_player(name)) {
      self.appeared(connection, name, None);
    }
    Ok(())
  }

  /// Player `id` is on the bus, newly or under a new `owner`.
  fn appeared(self: &Rc<Self>, connection: &Connection, id: String, owner: Option<String>) {
    {
      let mut state = self.state.borrow_mut();
      let Some(state) = state.as_mut() else {
        return;
      };
      let full = state.entries.len() >= MAX_PLAYERS;
      match state.entries.iter_mut().find(|entry| entry.id == id) {
        Some(entry) if entry.owner == owner => return,
        Some(entry) => entry.owner = owner,
        None if full => {
          return tracing::warn!(id, "too many media players; leaving one out");
        }
        None => state.entries.push(Entry {
          id: id.clone(),
          owner,
          read: 0,
          reading: Reading::Idle,
          positions: 0,
          props: None,
          position: (Duration::ZERO, Instant::now()),
        }),
      }
    }
    self.read(connection, id);
  }

  /// Reads player `id` whole and shows it. A failed read is logged, and
  /// the player keeps what it showed.
  fn read(self: &Rc<Self>, connection: &Connection, id: String) {
    let start = {
      let mut state = self.state.borrow_mut();
      let Some(state) = state.as_mut() else {
        return;
      };
      let next = state.next_read + 1;
      let Some(entry) = state.entries.iter_mut().find(|entry| entry.id == id) else {
        return;
      };
      state.next_read = next;
      entry.read = next;
      entry.reading = Reading::Busy;
      entry.positions += 1;
      (next, entry.positions, entry.owner.clone())
    };
    let (read, pos, known_owner) = start;
    let (service, connection) = (Rc::clone(self), connection.clone());
    self.shared.spawn(async move {
      let shared = &service.shared;
      let owner = match known_owner {
        Some(owner) => Some(owner),
        None => {
          let owner = dbus::owner(&connection, &id).await;
          // Keep the owner even if GetAll fails, so later signals match.
          if owner.is_some() {
            service.with_entry(&id, |entry| {
              if entry.read == read && entry.owner.is_none() {
                entry.owner = owner.clone();
              }
            });
          }
          owner
        }
      };
      let all = async {
        let root = dbus::get_all(shared, &connection, &id, PATH, ROOT).await?;
        let props = dbus::get_all(shared, &connection, &id, PATH, PLAYER).await?;
        zbus::Result::Ok((root, props))
      };
      let (publish, retry) = match all.await {
        Ok((root, player)) => {
          let position = player.get("Position").and_then(|at| micros(at));
          let props = PlayerProps::from_dbus(&root, &player);
          service
            .with_entry(&id, |entry| {
              if entry.read != read {
                return (false, false);
              }
              if owner.is_some() {
                entry.owner = owner;
              }
              // A Seeked during the read is newer than GetAll's position.
              if entry.positions == pos {
                entry.position = (position.unwrap_or_default(), Instant::now());
              }
              entry.props = Some(props);
              let stale = entry.reading == Reading::Stale;
              entry.reading = Reading::Idle;
              (true, stale)
            })
            .unwrap_or((false, false))
        }
        Err(error) => {
          tracing::warn!(id, %error, "can't read a media player");
          let retry = service
            .with_entry(&id, |entry| {
              if entry.read != read {
                return false;
              }
              // A signal arrived during the failed read, so the player is live.
              let stale = entry.reading == Reading::Stale
                || (entry.props.is_none() && entry.positions != pos);
              entry.reading = Reading::Idle;
              stale
            })
            .unwrap_or(false);
          (false, retry)
        }
      };
      if publish {
        service.publish();
      }
      if retry {
        service.read(&connection, id);
      }
    });
  }

  /// Reads player `id`'s position, which MPRIS doesn't announce.
  fn read_position(self: &Rc<Self>, connection: &Connection, id: String) {
    let Some((read, pos)) = self.with_entry(&id, |entry| {
      entry.positions += 1;
      (entry.read, entry.positions)
    }) else {
      return;
    };
    let (service, connection) = (Rc::clone(self), connection.clone());
    self.shared.spawn(async move {
      let get = (PLAYER, "Position");
      let call = connection.call_method(Some(id.as_str()), PATH, Some(PROPERTIES), "Get", &get);
      let reply = service.shared.timeout(CALL_TIMEOUT, call).await;
      let position = match reply.and_then(|reply| reply.body().deserialize::<OwnedVariant>()) {
        Ok(position) => micros(&position).unwrap_or_default(),
        Err(error) => return tracing::info!(id, %error, "can't read a media player's position"),
      };
      // A newer read or Seeked brings its own position.
      let newest = service
        .with_entry(&id, |entry| {
          if entry.read == read && entry.positions == pos {
            entry.position = (position, Instant::now());
            true
          } else {
            false
          }
        })
        .unwrap_or(false);
      if newest {
        service.publish();
      }
    });
  }

  fn on_signal(self: &Rc<Self>, connection: &Connection, message: &Message) {
    if let Some((name, owner)) = dbus::owner_changed(message) {
      match (is_player(&name), owner.is_empty()) {
        (false, _) => {}
        (true, true) => self.left(&name),
        (true, false) => self.appeared(connection, name, Some(owner)),
      }
      return;
    }
    let header = message.header();
    // Broadcasts from a player's current owner only: any program can
    // send one from that path, or aim one at this connection.
    let (Some(sender), None) = (header.sender(), header.destination()) else {
      return;
    };
    if header.path().map(|path| path.as_str()) != Some(PATH) {
      return;
    }
    let ids: Vec<String> = {
      let state = self.state.borrow();
      let entries = state.as_ref().map(|state| state.entries.as_slice());
      let from = entries
        .unwrap_or_default()
        .iter()
        .filter(|entry| entry.owner.as_deref() == Some(sender.as_str()));
      from.map(|entry| entry.id.clone()).collect()
    };
    if let Some((_, interface, changed, dropped)) = dbus::properties_changed(message) {
      if interface != ROOT && interface != PLAYER {
        return;
      }
      let relevant = changed
        .keys()
        .chain(&dropped)
        .any(|name| read_prop(&interface, name));
      let dropped_read = dropped.iter().any(|name| read_prop(&interface, name));
      let moved = interface == PLAYER
        && ["PlaybackStatus", "Rate", "Metadata"]
          .iter()
          .any(|name| changed.contains_key(*name));
      enum Action {
        None,
        Read,
        Position,
      }
      let mut publish = false;
      for id in ids {
        let action = self
          .with_entry(&id, |entry| {
            // The first read failed before the player exported its object; now
            // that it emits signals, read it whole.
            if entry.props.is_none() {
              if entry.reading != Reading::Idle {
                entry.reading = Reading::Stale;
                return Action::None;
              }
              return Action::Read;
            }
            if !relevant {
              return Action::None;
            }
            // A read under way may have missed this change: read again when it
            // finishes, rather than dropping or overwriting it.
            if entry.reading != Reading::Idle {
              entry.reading = Reading::Stale;
              return Action::None;
            }
            // Where it got to under the old status and rate stands until
            // the new position is read.
            if moved && let Some(props) = &entry.props {
              let (position, at) = entry.position;
              let now = Instant::now();
              let player = Player::from_props(entry.id.clone(), props, position, at);
              entry.position = (player.position_at(now), now);
            }
            let Some(props) = &mut entry.props else {
              return Action::None;
            };
            match interface.as_str() {
              ROOT => props.apply_root(&changed, &dropped),
              PLAYER => props.apply_player(&changed, &dropped),
              _ => return Action::None,
            }
            publish = true;
            // A player that only says a property changed is read whole.
            if dropped_read {
              Action::Read
            } else if moved {
              Action::Position
            } else {
              Action::None
            }
          })
          .unwrap_or(Action::None);
        match action {
          Action::Read => self.read(connection, id),
          Action::Position => self.read_position(connection, id),
          Action::None => {}
        }
      }
      if publish {
        self.publish();
      }
      return;
    }
    let member = header.member().map(|member| member.as_str());
    let seeked = header.interface().map(|interface| interface.as_str()) == Some(PLAYER)
      && member == Some("Seeked");
    if let (true, Ok(at)) = (seeked, message.body().deserialize::<i64>()) {
      let position = micros(&Variant::I64(at)).unwrap_or_default();
      for id in ids {
        let retry = self
          .with_entry(&id, |entry| {
            entry.position = (position, Instant::now());
            // A position read under way is older than this, without cancelling
            // an in-flight whole read.
            entry.positions += 1;
            entry.props.is_none() && entry.reading == Reading::Idle
          })
          .unwrap_or(false);
        if retry {
          self.read(connection, id);
        }
      }
      self.publish();
    }
  }

  /// Player `id` left the bus.
  fn left(&self, id: &str) {
    if let Some(state) = self.state.borrow_mut().as_mut() {
      state.entries.retain(|entry| entry.id != id);
    }
    self.publish();
  }

  /// Sets the list from the players read so far, if it changed.
  fn publish(&self) {
    // Set apart from the borrow, since effects may ask for more.
    let shown = self.state.borrow().as_ref().map(|state| {
      let players = state.entries.iter().filter_map(|entry| {
        let props = entry.props.as_ref()?;
        let (position, at) = entry.position;
        Some(Player::from_props(entry.id.clone(), props, position, at))
      });
      (state.players, players.collect::<Vec<_>>())
    });
    if let Some((signal, players)) = shown {
      set_changed(signal, players);
    }
  }

  /// Empties the list, once the bus is gone.
  fn clear(&self) {
    if let Some(state) = self.state.borrow_mut().as_mut() {
      state.entries.clear();
      state.connection = None;
    }
    self.publish();
  }
}

/// Whether bus name `name` is a player to show.
fn is_player(name: &str) -> bool {
  name.starts_with(PREFIX) && name != PLAYERCTLD
}

/// Joins the session bus at `address` and follows the players, until the
/// bus closes or the list is disposed.
async fn run(service: Rc<Service>, address: zbus::Address) {
  let connection = match zbus::connection::Builder::address(address).build().await {
    Ok(connection) => connection,
    Err(error) => {
      return tracing::info!(%error, "can't reach the session bus, so there are no media players");
    }
  };
  // Made before anything is asked, so no signal is missed.
  let mut messages = MessageStream::from(&connection);
  if let Some(state) = service.state.borrow_mut().as_mut() {
    state.connection = Some(connection.clone());
  }
  if let Err(error) = service.join(&connection).await {
    return tracing::warn!(%error, "couldn't follow the media players on the session bus");
  }
  loop {
    let next = poll_fn(|cx| Pin::new(&mut messages).poll_next(cx)).await;
    if !service.alive() {
      return service.clear();
    }
    match next {
      Some(Ok(message)) if message.header().message_type() == Kind::Signal => {
        service.on_signal(&connection, &message);
      }
      Some(Ok(_)) => {}
      Some(Err(error)) => tracing::warn!(%error, "a bad message on the session bus"),
      None => break,
    }
  }
  tracing::warn!("the session bus closed, so there are no media players");
  service.clear();
}
