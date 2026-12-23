//! Peak meters: how loud a sink, a source or an app's stream is now. Each
//! meter is a record stream the server fills with one peak per channel
//! [`RATE`] times a second, open only while a config holds the meter.

use std::panic::{self, AssertUnwindSafe, Location};
use std::rc::Rc;
use std::sync::Arc;

use calloop::channel::Sender;
use crabshell_reactive::{ReadSignal, Signal, untrack};
use crabshell_ui::{IntoProp, Prop};
use libpulse_binding::channelmap::Map;
use libpulse_binding::context::{self, Context};
use libpulse_binding::def::BufferAttr;
use libpulse_binding::sample::{Format, Spec};
use libpulse_binding::stream::{FlagSet, PeekResult, State, Stream};

use super::spectrum::{self, Analyzer};
use super::{Audio, AudioService, Event, Locked, Message, Nodes, Pulse, on_pa_thread};
use crate::lines::panic_message;
use crate::set_changed;

/// Peaks a second, as pavucontrol reads them: smooth on a level bar, and
/// each one wakes the shell, so no more than that.
const RATE: u32 = 25;

/// What a peak meter listens to, for [`Audio::peaks`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PeakTarget {
  /// The sink called this, through its monitor: what it plays.
  Sink(String),
  /// The source called this, such as a microphone or a sink's monitor.
  Source(String),
  /// The stream numbered this: what that app plays.
  Stream(u32),
}

/// A target that stays.
impl IntoProp<Option<PeakTarget>> for PeakTarget {
  fn into_prop(self) -> Prop<Option<PeakTarget>> {
    // A closure that reads no signal runs once.
    (move || Some(self.clone())).into_prop()
  }
}

impl Audio {
  /// A peak meter, as Quickshell's `PwNodePeakMonitor`: each channel's
  /// loudest sample over the last 1/25 s, from 0 to 1, in the order of the
  /// target's `channels`. Empty while there is no target; all 0 while
  /// nothing plays.
  ///
  /// `target` takes a [`PeakTarget`] or a closure returning an `Option` of
  /// one; `None` stops the meter. A panic in the closure is logged and stops
  /// the meter until the next change.
  ///
  /// While it records, the shell wakes 25 times a second, but the signal is
  /// set only when a peak changes. A sink's or stream's meter records only
  /// while something plays, and holds no stream on the server otherwise; a
  /// source's records all the time. It stops when
  /// the context that asked goes.
  #[track_caller]
  pub fn peaks(&self, target: impl IntoProp<Option<PeakTarget>>) -> ReadSignal<Vec<f32>> {
    if self.service.is_none() || self.owner.is_disposed() {
      return self.no_peaks;
    }
    let peaks = self.owner.signal(Vec::new());
    self.hold_meter("peaks", Location::caller(), target.into_prop(), None, peaks);
    peaks.read_only()
  }

  /// Holds a meter on `target` while the asking context lives: a spectrum
  /// of `bands` if given, peaks otherwise, shown in `shown`. `what` and
  /// `at` name it in the log.
  pub(super) fn hold_meter(
    &self,
    what: &'static str,
    at: &'static Location<'static>,
    target: Prop<Option<PeakTarget>>,
    bands: Option<usize>,
    shown: Signal<Vec<f32>>,
  ) {
    let Some(service) = self.service.clone() else {
      return;
    };
    let target = target.shared();
    // A memo, so a closure that reads a sink's volume moves the meter only
    // when the target itself changes.
    let target = self.owner.memo(move || {
      let chosen = panic::catch_unwind(AssertUnwindSafe(|| target()));
      chosen.unwrap_or_else(|payload| {
        let message = panic_message(payload.as_ref());
        tracing::error!(
          "cx.audio().{what} (called at {at}) panicked choosing its target: {message}"
        );
        None
      })
    });
    // Each run's scope holds the meter it opened, so a new target, the
    // owner going or the last window that shows it going off the screen
    // closes it.
    let on_screen = self.on_screen;
    self.owner.effect_scoped(move |scope| {
      if on_screen.get()
        && let Some(target) = target.get()
      {
        let id = service.meter(target, bands, shown);
        scope.signal(Unmeter(Rc::clone(&service), id));
      }
    });
  }
}

/// A meter a config holds: what it listens to, and where its peaks go.
pub(super) struct Wanted {
  id: u64,
  target: PeakTarget,
  /// A spectrum's band count, or `None` for peaks.
  bands: Option<usize>,
  pub(super) peaks: Signal<Vec<f32>>,
}

/// Closes a meter when the scope that opened it drops this.
struct Unmeter(Rc<AudioService>, u64);

impl Drop for Unmeter {
  fn drop(&mut self) {
    self.0.unmeter(self.1);
  }
}

impl AudioService {
  /// Adds a meter for `target`, recording at once if the server has it.
  fn meter(&self, target: PeakTarget, bands: Option<usize>, peaks: Signal<Vec<f32>>) -> u64 {
    let id = self.next_meter.get();
    self.next_meter.set(id + 1);
    let wanted = Wanted {
      id,
      target,
      bands,
      peaks,
    };
    self.meters.borrow_mut().push(wanted);
    self.sync_meters();
    id
  }

  fn unmeter(&self, id: u64) {
    self.meters.borrow_mut().retain(|meter| meter.id != id);
    self.sync_meters();
  }

  /// Opens and closes record streams to match the meters. Untracked: a
  /// meter's effect calls this, and must not come to depend on the peaks
  /// it sets.
  fn sync_meters(&self) {
    untrack(|| {
      let wanted = self.meters.borrow();
      if let Some(pulse) = self.pulse.borrow_mut().as_mut() {
        pulse.sync_meters(&wanted);
      }
    });
  }
}

/// Where a meter records from.
#[derive(Clone, PartialEq)]
pub(super) struct Source {
  /// The source's name, a sink's monitor for a sink or a stream.
  name: String,
  map: Map,
  /// The stream to keep to, of those its sink plays.
  stream: Option<u32>,
  /// Records only while something else keeps the sink playing, so a
  /// meter alone never wakes a device. A source's meter isn't: a
  /// microphone's level shows with nothing else recording.
  passive: bool,
}

impl Nodes {
  /// Where a meter for `target` records from, as last read, and whether
  /// it is quiet: its sink idle or its stream paused, which sends nothing,
  /// so the last peaks would stay. `None` while the server doesn't have
  /// the target.
  fn source_of(&self, target: &PeakTarget) -> Option<(Source, bool)> {
    let (name, map, stream, quiet) = match target {
      PeakTarget::Sink(name) => {
        let sink = self.sinks.iter().find(|sink| sink.name == *name)?;
        (sink.monitor_source.clone()?, sink.map, None, !sink.running)
      }
      PeakTarget::Source(name) => {
        let source = self.sources.iter().find(|source| source.name == *name)?;
        (source.name.clone(), source.map, None, false)
      }
      PeakTarget::Stream(index) => {
        let stream = self.streams.iter().find(|stream| stream.index == *index)?;
        let sink = self.sinks.iter().find(|sink| sink.index == stream.sink)?;
        let quiet = stream.corked || !sink.running;
        let name = sink.monitor_source.clone()?;
        (name, stream.map, Some(*index), quiet)
      }
    };
    let passive = !matches!(target, PeakTarget::Source(_));
    let source = Source {
      name,
      map,
      stream,
      passive,
    };
    Some((source, quiet))
  }
}

/// A meter's record stream.
pub(super) struct Meter {
  id: u64,
  pub(super) peaks: Signal<Vec<f32>>,
  source: Source,
  /// Open only while the meter isn't quiet: pipewire-pulse never finishes
  /// making a stream on a suspended sink, and libpulse can't close one
  /// it's still making. `None` also once the server ended it, or if it
  /// didn't open; it is tried again when the meter next leaves quiet.
  pub(super) stream: Option<Recording>,
  /// While quiet, it has no stream, and its peaks are 0 or its bands fall.
  pub(super) quiet: bool,
  /// A spectrum's samples and levels; `None` for peaks.
  pub(super) analyzer: Option<Analyzer>,
}

impl Meter {
  /// What it shows with nothing to hear: no peaks, or every band at 0.
  fn blank(&self) -> Vec<f32> {
    let bands = self.analyzer.as_ref().map_or(0, |a| a.levels.len());
    vec![0.0; bands]
  }
}

/// A record stream whose callbacks are cleared before it drops: libpulse
/// calls them again as a stream ends, and from its context while the
/// server is still making one. Dropped under the mainloop's lock, or with
/// libpulse's thread stopped.
pub(super) struct Recording(Stream);

impl Drop for Recording {
  fn drop(&mut self) {
    self.0.set_read_callback(None);
    self.0.set_state_callback(None);
  }
}

/// Ends `recording`, under the mainloop's lock. Dropping one disconnects
/// it, but libpulse refuses that while the server is still making it
/// (`pa_stream_disconnect` needs the channel the server's reply gives),
/// and the server would then record with nothing reading. So that one
/// waits in `closing` until the server answers.
fn end(
  mut recording: Recording,
  closing: &mut Vec<Recording>,
  sender: &Arc<Sender<Message>>,
  generation: u32,
) {
  if recording.0.get_state() != State::Creating {
    return;
  }
  recording.0.set_read_callback(None);
  let sender = Arc::clone(sender);
  let on_state = on_pa_thread(move || {
    let _ = sender.send((generation, Event::Closing));
  });
  recording.0.set_state_callback(Some(Box::new(on_state)));
  closing.push(recording);
}

impl Pulse {
  /// Closes each meter no longer wanted or whose source changed, and
  /// opens each wanted one the server has.
  pub(super) fn sync_meters(&mut self, wanted: &[Wanted]) {
    let next: Vec<_> = wanted
      .iter()
      .map(|meter| {
        let found = self.nodes.source_of(&meter.target);
        (meter.id, meter.bands, meter.peaks, found)
      })
      .collect();
    let _lock = Locked::new(&mut self.mainloop);
    let (closing, sender, generation) = (&mut self.closing, &self.sender, self.generation);
    self.meters.retain_mut(|meter| {
      let same = |(id, _, _, found): &(u64, _, _, Option<(Source, bool)>)| {
        *id == meter.id
          && found
            .as_ref()
            .is_some_and(|(source, _)| *source == meter.source)
      };
      let kept = next.iter().any(same);
      if !kept {
        if let Some(recording) = meter.stream.take() {
          end(recording, closing, sender, generation);
        }
        set_changed(meter.peaks, meter.blank());
      }
      kept
    });
    let ready = |c: &&mut Context| c.get_state() == context::State::Ready;
    let Some(context) = self.context.as_mut().filter(ready) else {
      return;
    };
    for (id, bands, peaks, found) in next {
      let Some((source, quiet)) = found else {
        continue;
      };
      let meter = match self.meters.iter_mut().find(|meter| meter.id == id) {
        Some(meter) => meter,
        None => {
          // Counted quiet until now, so one that plays opens below.
          self.meters.push(Meter {
            id,
            peaks,
            source,
            stream: None,
            quiet: true,
            analyzer: bands.map(Analyzer::new),
          });
          self.meters.last_mut().expect("the meter just pushed")
        }
      };
      let was_quiet = std::mem::replace(&mut meter.quiet, quiet);
      if quiet {
        if let Some(recording) = meter.stream.take() {
          end(recording, closing, sender, generation);
        }
        // A spectrum's bands fall on the service's timer instead.
        if meter.analyzer.is_none() {
          let channels = usize::from(meter.source.map.len());
          set_changed(meter.peaks, vec![0.0; channels]);
        }
      } else if was_quiet {
        let spectrum = meter.analyzer.is_some();
        meter.stream = open(context, &meter.source, spectrum, id, sender, generation);
      }
    }
  }

  /// Shows what meter `id`'s stream has read since the last time: for
  /// each channel, the loudest, or each band of the newest samples.
  pub(super) fn read_peaks(&mut self, id: u64) {
    let _lock = Locked::new(&mut self.mainloop);
    let Some(meter) = self.meters.iter_mut().find(|meter| meter.id == id) else {
      return;
    };
    let channels = usize::from(meter.source.map.len());
    let Some(Recording(stream)) = meter.stream.as_mut() else {
      return;
    };
    let mut peaks = None;
    let mut heard = false;
    loop {
      match stream.peek() {
        Ok(PeekResult::Data(bytes)) => match meter.analyzer.as_mut() {
          Some(analyzer) => {
            analyzer.push(bytes);
            heard = true;
          }
          None => louder(peaks.get_or_insert(vec![0.0; channels]), bytes),
        },
        Ok(PeekResult::Hole(_)) => {}
        Ok(PeekResult::Empty) | Err(_) => break,
      }
      if stream.discard().is_err() {
        break;
      }
    }
    // Quiet, a late reading from before would stay.
    if meter.quiet {
      return;
    }
    if let Some(analyzer) = meter.analyzer.as_mut().filter(|_| heard) {
      analyzer.update();
      set_changed(meter.peaks, analyzer.levels.clone());
    } else if let Some(peaks) = peaks {
      set_changed(meter.peaks, peaks);
    }
  }

  /// Closes meter `id` if the server ended its stream, as when its source
  /// goes.
  pub(super) fn on_meter_state(&mut self, id: u64) {
    let _lock = Locked::new(&mut self.mainloop);
    let Some(meter) = self.meters.iter_mut().find(|meter| meter.id == id) else {
      return;
    };
    let state = meter
      .stream
      .as_ref()
      .map(|recording| recording.0.get_state());
    if matches!(state, Some(State::Failed | State::Terminated)) {
      let source = &meter.source.name;
      tracing::info!(source, "the audio server ended a peak meter");
      meter.stream = None;
      set_changed(meter.peaks, meter.blank());
    }
  }

  /// Ends each closing stream the server has now made or refused.
  pub(super) fn on_closing(&mut self) {
    let _lock = Locked::new(&mut self.mainloop);
    let made = |recording: &Recording| recording.0.get_state() != State::Creating;
    self.closing.retain(|recording| !made(recording));
  }
}

/// Closes every meter as the connection goes, under the mainloop's lock;
/// the context's streams go with it. Each meter opens again once the next
/// connection's lists have its source.
pub(super) fn close_all(meters: &mut Vec<Meter>, closing: &mut Vec<Recording>) {
  closing.clear();
  for meter in meters.drain(..) {
    set_changed(meter.peaks, meter.blank());
  }
}

/// Starts recording peaks from `source`, or mono samples for a
/// `spectrum`, under the mainloop's lock. `None`, logged, if the server
/// or libpulse refused.
fn open(
  context: &mut Context,
  source: &Source,
  spectrum: bool,
  id: u64,
  sender: &Arc<Sender<Message>>,
  generation: u32,
) -> Option<Recording> {
  let mut mono = Map::default();
  mono.init_mono();
  let (title, map, rate, frames) = match spectrum {
    false => ("Peak meter", source.map, RATE, 1),
    true => {
      let frames = spectrum::RATE / spectrum::UPDATES;
      ("Spectrum meter", mono, spectrum::RATE, frames)
    }
  };
  let spec = Spec {
    format: Format::FLOAT32NE,
    rate,
    channels: map.len(),
  };
  let name = &source.name;
  let Some(mut stream) = Stream::new(context, title, &spec, Some(&map)) else {
    tracing::warn!(name, "libpulse made no stream for a peak meter");
    return None;
  };
  if let Some(index) = source.stream
    && let Err(error) = stream.set_monitor_stream(index)
  {
    tracing::warn!(name, index, %error, "a peak meter couldn't keep to its stream");
    return None;
  }
  // A peak meter's fragment is one frame, so each peak arrives as it is
  // measured; a spectrum's is one reading.
  let attr = BufferAttr {
    maxlength: u32::MAX,
    tlength: u32::MAX,
    prebuf: u32::MAX,
    minreq: u32::MAX,
    fragsize: frames * u32::from(spec.channels) * 4,
  };
  let mut flags = FlagSet::ADJUST_LATENCY | FlagSet::DONT_MOVE;
  if !spectrum {
    flags |= FlagSet::PEAK_DETECT;
  }
  if source.passive {
    flags |= FlagSet::DONT_INHIBIT_AUTO_SUSPEND;
  }
  if let Err(error) = stream.connect_record(Some(name), Some(&attr), flags) {
    tracing::warn!(name, %error, "the audio server refused a peak meter");
    return None;
  }
  // Set under the lock, so neither runs before the stream is kept.
  let read = Arc::clone(sender);
  let on_read = on_pa_thread(move |_| {
    let _ = read.send((generation, Event::Peaks(id)));
  });
  stream.set_read_callback(Some(Box::new(on_read)));
  let state = Arc::clone(sender);
  let on_state = on_pa_thread(move || {
    let _ = state.send((generation, Event::MeterState(id)));
  });
  stream.set_state_callback(Some(Box::new(on_state)));
  Some(Recording(stream))
}

/// Raises each channel's peak to the loudest sample of the frames of
/// 32-bit floats in `bytes`, at most 1. A sample that isn't a number
/// counts as silence.
pub(super) fn louder(peaks: &mut [f32], bytes: &[u8]) {
  if peaks.is_empty() {
    return;
  }
  for frame in bytes.chunks_exact(4 * peaks.len()) {
    for (peak, sample) in peaks.iter_mut().zip(frame.as_chunks::<4>().0) {
      // `max` passes over NaN.
      *peak = peak.max(f32::from_ne_bytes(*sample).abs()).min(1.0);
    }
  }
}
