//! Spectrum meters: how loud each band of frequencies is in what a sink,
//! a source or an app's stream plays, as cava draws it. Each is a record
//! stream like a peak meter's, but mono at [`RATE`], and each reading's
//! samples go through a Hann-windowed real FFT.

use std::f64::consts::PI;
use std::panic::Location;
use std::rc::Rc;
use std::sync::Once;
use std::time::{Duration, Instant};

use calloop::timer::TimeoutAction;
use crabshell_reactive::ReadSignal;
use crabshell_ui::IntoProp;

use super::peaks::Meter;
use super::{Audio, AudioService, PeakTarget, Pulse};
use crate::set_changed;

/// Samples a second: enough to hear 10 kHz, the top band.
pub(super) const RATE: u32 = 24_000;

/// Readings a second, each a fragment of the stream and an FFT.
pub(super) const UPDATES: u32 = 40;

/// The samples each FFT reads, the last 85 ms, so its bins are 11.7 Hz
/// apart and the bands near 50 Hz have one each.
const SIZE: usize = 2048;
const HALF: usize = SIZE / 2;

/// The lowest band's bottom and the highest band's top, in Hz.
const LOW: f64 = 50.0;
const HIGH: f64 = 10_000.0;

/// How far below a full-scale sine a band still shows above 0, in dB.
const RANGE_DB: f32 = 60.0;

/// How much of the way up to a louder level a band goes each reading.
const ATTACK: f32 = 0.5;

/// How far a band falls each reading, so a full bar empties in 0.6 s.
pub(super) const FALL: f32 = 1.0 / 24.0;

/// The most bands a meter has.
const MAX_BANDS: usize = 256;

impl Audio {
  /// A spectrum meter, as cava draws: `bands` levels from 0 to 1, low
  /// frequencies first, spaced evenly in pitch from 50 Hz to 10 kHz. A
  /// level rises quickly and falls by a full bar in 0.6 s; 0 is 60 dB
  /// below a full-scale sine and 1 is a full-scale sine. All 0 while
  /// there is no target or nothing plays. At most 256 bands.
  ///
  /// `target` takes a [`PeakTarget`] or a closure returning an `Option` of
  /// one, as [`peaks`](Self::peaks) does; a sink is heard through its
  /// monitor, with its channels mixed to one. A panic in the closure is
  /// logged and stops the meter until the next change.
  ///
  /// While its target plays, the shell wakes 40 times a second to read
  /// it; the signal is set only when a level changes. Once a sink or
  /// stream stops playing, the bars fall to 0 and nothing wakes; a
  /// source's spectrum records all the time, as its peaks do. It stops
  /// when the context that asked goes.
  ///
  /// ```no_run
  /// use crabshell_services::{PeakTarget, ServicesExt};
  /// use crabshell_ui::{Align, Color, Cx, Row, Style};
  ///
  /// const BAR: Style = Style::new().background(Color::rgb(0x89, 0xb4, 0xfa)).width(4.0);
  ///
  /// fn visualizer(cx: &Cx) -> Row {
  ///   let audio = cx.audio();
  ///   let sink = audio.default_sink();
  ///   let levels = audio.spectrum(move || sink.get().map(|sink| PeakTarget::Sink(sink.name)), 16);
  ///   (0..16).fold(Row::new().gap(2).align(Align::End), |row, band| {
  ///     row.child(Row::new().style(move || BAR.height(2.0 + 22.0 * levels.get()[band])))
  ///   })
  /// }
  /// ```
  #[track_caller]
  pub fn spectrum(
    &self,
    target: impl IntoProp<Option<PeakTarget>>,
    bands: usize,
  ) -> ReadSignal<Vec<f32>> {
    let at = Location::caller();
    if self.owner.is_disposed() {
      return self.no_peaks;
    }
    if bands > MAX_BANDS {
      tracing::warn!("cx.audio().spectrum (called at {at}) asked for {bands} bands; it gets 256");
    }
    let bands = bands.min(MAX_BANDS);
    let levels = self.owner.signal(vec![0.0; bands]);
    if bands > 0 {
      self.hold_meter("spectrum", at, target.into_prop(), Some(bands), levels);
    }
    levels.read_only()
  }
}

/// One spectrum meter's samples and levels.
pub(super) struct Analyzer {
  /// The last [`SIZE`] samples, oldest first.
  samples: Vec<f32>,
  window: Vec<f32>,
  /// e^(-2πik/SIZE) for each k below [`HALF`].
  twiddles: Vec<(f32, f32)>,
  /// The FFT's working halves: even samples in `re`, odd in `im`.
  re: Vec<f32>,
  im: Vec<f32>,
  /// Each band's first and last bin.
  bins: Vec<(usize, usize)>,
  /// What shows, smoothed.
  pub(super) levels: Vec<f32>,
}

impl Analyzer {
  pub(super) fn new(bands: usize) -> Analyzer {
    let turn = |k: usize| 2.0 * PI * k as f64 / SIZE as f64;
    let window = (0..SIZE).map(|n| (0.5 - 0.5 * turn(n).cos()) as f32);
    let twiddles = (0..HALF).map(|k| (turn(k).cos() as f32, -turn(k).sin() as f32));
    let bin = f64::from(RATE) / SIZE as f64;
    let ratio = (HIGH / LOW).powf(1.0 / bands as f64);
    let bins = (0..bands).map(|band| {
      let low = LOW * ratio.powi(band as i32);
      let high = low * ratio;
      // The bins whose centers fall in the band, or the nearest one to a
      // band narrower than a bin.
      let first = (low / bin).ceil() as usize;
      let last = ((high / bin).ceil() as usize).saturating_sub(1);
      let nearest = ((low * high).sqrt() / bin).round() as usize;
      let (first, last) = if last < first {
        (nearest, nearest)
      } else {
        (first, last)
      };
      (first.min(HALF - 1), last.min(HALF - 1))
    });
    Analyzer {
      samples: vec![0.0; SIZE],
      window: window.collect(),
      twiddles: twiddles.collect(),
      re: vec![0.0; HALF],
      im: vec![0.0; HALF],
      bins: bins.collect(),
      levels: vec![0.0; bands],
    }
  }

  /// Keeps the newest of the 32-bit float samples in `bytes`. One that
  /// isn't a finite number counts as silence, logged once.
  pub(super) fn push(&mut self, bytes: &[u8]) {
    let new = bytes.as_chunks::<4>().0;
    let new = &new[new.len().saturating_sub(SIZE)..];
    self.samples.copy_within(new.len().., 0);
    let start = SIZE - new.len();
    for (kept, sample) in self.samples[start..].iter_mut().zip(new) {
      let sample = f32::from_ne_bytes(*sample);
      *kept = if sample.is_finite() {
        sample
      } else {
        static LOGGED: Once = Once::new();
        LOGGED.call_once(|| tracing::warn!("the audio server sent a spectrum meter a sample that isn't a number; it counts as silence"));
        0.0
      };
    }
  }

  /// Measures each band in the last [`SIZE`] samples, its loudest bin,
  /// and moves its level toward that.
  pub(super) fn update(&mut self) {
    for k in 0..HALF {
      self.re[k] = self.samples[2 * k] * self.window[2 * k];
      self.im[k] = self.samples[2 * k + 1] * self.window[2 * k + 1];
    }
    fft(&mut self.re, &mut self.im, &self.twiddles);
    for (band, &(first, last)) in self.bins.iter().enumerate() {
      let loudest = (first..=last)
        .map(|k| self.magnitude(k))
        .fold(0.0, f32::max);
      // A Hann window halves a sine's bin, and a real sine's bin holds
      // half its amplitude.
      let amplitude = loudest * 4.0 / SIZE as f32;
      let level = (1.0 + 20.0 * amplitude.log10() / RANGE_DB).clamp(0.0, 1.0);
      let shown = &mut self.levels[band];
      *shown = if level > *shown {
        *shown + (level - *shown) * ATTACK
      } else {
        (*shown - FALL).max(level)
      };
    }
  }

  /// Lowers every level by [`FALL`], as silence does. Whether any is
  /// still above 0.
  pub(super) fn fall(&mut self) -> bool {
    for level in &mut self.levels {
      *level = (*level - FALL).max(0.0);
    }
    self.showing()
  }

  /// Whether any level is above 0.
  pub(super) fn showing(&self) -> bool {
    self.levels.iter().any(|&level| level > 0.0)
  }

  /// Bin `k` of the whole real FFT, from the half-size complex FFT of
  /// the even and odd samples.
  fn magnitude(&self, k: usize) -> f32 {
    let j = (HALF - k) % HALF;
    let (zr, zi, cr, ci) = (self.re[k], self.im[k], self.re[j], -self.im[j]);
    // The evens' spectrum, (Z[k] + conj Z[-k]) / 2, and the odds',
    // (Z[k] - conj Z[-k]) / 2i.
    let (er, ei) = ((zr + cr) * 0.5, (zi + ci) * 0.5);
    let (or, oi) = ((zi - ci) * 0.5, (cr - zr) * 0.5);
    let (wr, wi) = self.twiddles[k];
    (er + wr * or - wi * oi).hypot(ei + wr * oi + wi * or)
  }
}

/// An in-place radix-2 FFT of `re` and `im`, whose length is a power of
/// two and half that of the table `twiddles` was made for.
fn fft(re: &mut [f32], im: &mut [f32], twiddles: &[(f32, f32)]) {
  let size = re.len();
  let bits = size.trailing_zeros();
  for i in 0..size {
    let j = i.reverse_bits() >> (usize::BITS - bits);
    if j > i {
      re.swap(i, j);
      im.swap(i, j);
    }
  }
  let mut len = 2;
  while len <= size {
    // e^(-2πij/len) is the table's entry j·2·size/len.
    let stride = 2 * size / len;
    for start in (0..size).step_by(len) {
      for j in 0..len / 2 {
        let (wr, wi) = twiddles[j * stride];
        let (a, b) = (start + j, start + j + len / 2);
        let (br, bi) = (re[b] * wr - im[b] * wi, re[b] * wi + im[b] * wr);
        (re[b], im[b]) = (re[a] - br, im[a] - bi);
        re[a] += br;
        im[a] += bi;
      }
    }
    len *= 2;
  }
}

impl AudioService {
  /// Lowers the bands of spectrums gone quiet to 0, [`UPDATES`] times a
  /// second, on one timer that goes once they are all at 0.
  pub(super) fn fall_quiet(self: &Rc<Self>, pulse: &Pulse) {
    if self.falling.get() || !pulse.meters.iter().any(Meter::falls) {
      return;
    }
    let Some(event_loop) = self.shared.event_loop() else {
      return;
    };
    self.falling.set(true);
    let tick = Duration::from_secs(1) / UPDATES;
    let service = Rc::clone(self);
    let fall = move || {
      let mut pulse = service.pulse.borrow_mut();
      let meters = pulse
        .as_mut()
        .map_or(&mut [][..], |pulse| &mut pulse.meters);
      let mut falling = false;
      for meter in meters.iter_mut().filter(|meter| meter.falls()) {
        let analyzer = meter
          .analyzer
          .as_mut()
          .expect("a falling meter is a spectrum");
        falling |= analyzer.fall();
        set_changed(meter.peaks, analyzer.levels.clone());
      }
      if falling {
        return TimeoutAction::ToDuration(tick);
      }
      service.falling.set(false);
      TimeoutAction::Drop
    };
    event_loop.insert_timer(Instant::now() + tick, Box::new(fall));
  }
}

impl Meter {
  /// Whether it is a quiet spectrum with a band above 0.
  fn falls(&self) -> bool {
    self.quiet && self.analyzer.as_ref().is_some_and(Analyzer::showing)
  }
}
