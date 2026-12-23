//! System stats from procfs and sysfs, whose files
//! change without an inotify event, so they are sampled on a timer that
//! lives only while a config shows them. The reads run on a thread of
//! their own, as some sensors take 100 ms to answer.

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fmt::Display;
use std::io::{ErrorKind, PipeReader, Read};
use std::os::fd::AsFd;
use std::os::unix::process::CommandExt;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::{Arc, Mutex, Once, PoisonError, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use calloop::timer::TimeoutAction;
use calloop::{Interest, RegistrationToken};
use crabshell_reactive::{ReadSignal, Signal, untrack};
use crabshell_ui::Cx;
use rustix::process::{Pid, PidfdFlags, Signal as Kill, kill_process_group, pidfd_open};

use crate::file::{FileError, FileErrorKind, open_file};
use crate::lines::panic_message;
use crate::spawn;
use crate::{Shared, set_changed};

/// The shortest period, so stats can't keep the shell busy.
const MIN_PERIOD: Duration = Duration::from_millis(250);
/// The longest period, as `cx.interval`'s, so adding it to now can't
/// overflow.
const MAX_PERIOD: Duration = Duration::from_secs(u32::MAX as u64);
const MAX_CPUS: usize = 256;
const MAX_TEMPERATURES: usize = 64;
const MAX_INTERFACES: usize = 256;
const MAX_GPUS: usize = 32;
const MAX_DISKS: usize = 64;
/// The most read from one file.
const MAX_READ: u64 = 64 * 1024;
/// The most entries looked at in one sysfs directory.
const MAX_LISTED: usize = 1024;

/// The system's load, from `cx.system_stats(period)`.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct SystemStats {
  /// Whether a sample arrived: `false` only in the empty stats a signal
  /// starts with, before the first read comes back.
  pub sampled: bool,
  /// The share of time every CPU was busy over the last period, from 0
  /// to 1; 0 until the second sample.
  pub cpu: f32,
  /// Each online CPU's share, as `cpu`, in CPU number order, up to 256
  /// CPUs. A CPU that came online since the last sample shows 0.
  pub cpus: Vec<f32>,
  /// Memory in bytes.
  pub memory_total: u64,
  /// Memory a program could take without swapping, in bytes.
  pub memory_available: u64,
  /// Swap in bytes.
  pub swap_total: u64,
  /// Swap free, in bytes.
  pub swap_free: u64,
  /// Each hwmon sensor's temperature, up to 64, except those of a chip
  /// whose device sleeps. Hot-added chips and sensors appear on the next
  /// sample without re-reading unchanged chips' labels.
  pub temperatures: Vec<Temperature>,
  /// The CPU package's temperature in degrees Celsius, from the sensor its
  /// driver reports it on: k10temp's or zenpower's `Tdie`, else `Tctl`,
  /// coretemp's `Package id 0`, or `cpu_thermal` on ARM boards. `None`
  /// with none of those.
  pub cpu_temp: Option<f32>,
  /// Per-interface traffic rates, in interface name order, up to 256.
  pub network: Vec<NetworkThroughput>,
  /// Mounted block-device filesystems in mount point order, up to 64.
  pub disks: Vec<DiskUsage>,
}

/// One mounted filesystem's space, from [`SystemStats::disks`]. Each
/// filesystem is listed once, at its shortest mount point, so `/` and
/// `/home` on one btrfs volume are one entry at `/`.
#[derive(Clone, Debug, PartialEq)]
pub struct DiskUsage {
  /// Where it is mounted, such as `/`.
  pub mount_point: String,
  /// The block device, such as `/dev/nvme0n1p2`.
  pub device: String,
  /// The filesystem type, such as `btrfs`.
  pub filesystem: String,
  /// Its size in bytes.
  pub total: u64,
  /// Free bytes, counting those reserved for root.
  pub free: u64,
  /// Bytes a normal user can still write.
  pub available: u64,
}

/// A temperature sensor's reading, from [`SystemStats::temperatures`].
#[derive(Clone, Debug, PartialEq)]
pub struct Temperature {
  /// The chip's name and the sensor's label, such as `coretemp Core 0`,
  /// or its number, such as `acpitz temp1`, when it has no label.
  pub name: String,
  /// The reading in degrees Celsius.
  pub celsius: f32,
}

/// One network interface's throughput between samples.
#[derive(Clone, Debug, PartialEq)]
pub struct NetworkThroughput {
  /// The interface name, such as `wlan0`.
  pub interface: String,
  /// Received bytes per second. `None` until two samples are available
  /// or if the counter went backwards.
  pub rx_bytes_per_second: Option<f64>,
  /// Transmitted bytes per second, with the same rules as receive rate.
  pub tx_bytes_per_second: Option<f64>,
}

/// One DRM card, from `cx.gpu_stats(period)`. Its readings are `None`
/// while it sleeps or when its driver doesn't give them; AMD's and
/// Intel's come from sysfs, NVIDIA's from `nvidia-smi`.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct GpuStats {
  /// The DRM card name, such as `card0`.
  pub card: String,
  /// Its model, such as `NVIDIA GeForce RTX 3080 Ti`: from NVIDIA's
  /// driver, amdgpu's `product_name`, or else the PCI id database, which
  /// names a chip, such as `Navi 21 [Radeon RX 6800/6800 XT / 6900 XT]`.
  pub model: Option<String>,
  /// Its temperature in degrees Celsius, from its first hwmon sensor.
  pub temperature: Option<f32>,
  /// The busy share, from 0 to 1.
  pub load: Option<f32>,
  /// VRAM in use, in bytes.
  pub vram_used: Option<u64>,
  /// VRAM capacity, in bytes.
  pub vram_total: Option<u64>,
}

/// What `cx.system_stats` needs from the shell: the loop and the roots,
/// and the one thread that samples while any context shows stats.
pub(crate) struct Service {
  shared: Rc<Shared>,
  /// Each live call's signal, with its sampler while no read runs.
  live: RefCell<HashMap<u64, Live>>,
  next: Cell<u64>,
  worker: RefCell<Option<Worker>>,
  /// The one `nvidia-smi` while a `cx.gpu_stats` lives on a machine with
  /// NVIDIA's driver.
  nvidia: RefCell<Option<Nvidia>>,
  /// Whether `nvidia-smi` failed to start, which is logged once.
  nvidia_failed: Cell<bool>,
  /// How many samples were asked for, for the tests.
  #[cfg(test)]
  requests: Cell<usize>,
  /// The last worker's thread, once stopped, for the tests to join.
  #[cfg(test)]
  ended: RefCell<Option<JoinHandle<()>>>,
}

struct Live {
  stats: Target,
  period: Duration,
  active: bool,
  /// Whether an in-flight read is stale and must be followed by a fresh read
  /// once it returns (rapid hide/show or an `nvidia-smi` first line mid-read).
  resample: bool,
  /// `None` while the worker reads with it.
  sampler: Option<Sampler>,
  /// In the event loop only while `active`.
  timer: Option<RegistrationToken>,
}

/// Where a sampler's reads go.
#[derive(Clone, Copy)]
enum Target {
  System(Signal<SystemStats>),
  Gpus(Signal<Vec<GpuStats>>),
}

/// What one read gave, for the target its sampler reads for.
pub(crate) enum Sample {
  System(SystemStats),
  Gpus(Vec<GpuStats>),
}

/// A finished sample: whose it is, its sampler back, and what it read.
pub(crate) type Answer = (u64, Sampler, Sample);

/// The thread that reads, and the channel it answers on.
struct Worker {
  requests: mpsc::Sender<(u64, Sampler)>,
  token: RegistrationToken,
  /// Detached outside tests, which join it.
  #[cfg_attr(not(test), allow(dead_code))]
  thread: JoinHandle<()>,
}

impl Service {
  pub(crate) fn new(shared: Rc<Shared>) -> Service {
    Service {
      shared,
      live: RefCell::default(),
      next: Cell::new(0),
      worker: RefCell::new(None),
      nvidia: RefCell::new(None),
      nvidia_failed: Cell::new(false),
      #[cfg(test)]
      requests: Cell::new(0),
      #[cfg(test)]
      ended: RefCell::new(None),
    }
  }

  /// Hands sampler `id` to the worker, starting it if none runs. A
  /// sampler still reading is skipped, not queued.
  fn request(self: &Rc<Self>, id: u64) -> bool {
    let mut sampler = {
      let mut live_map = self.live.borrow_mut();
      let Some(live) = live_map.get_mut(&id).filter(|live| live.active) else {
        return false;
      };
      let Some(sampler) = live.sampler.take() else {
        return true;
      };
      sampler
    };
    if sampler.gpus {
      sampler.nvidia = self
        .nvidia
        .borrow()
        .as_ref()
        .map(|nvidia| Arc::clone(&nvidia.smi));
    }
    #[cfg(test)]
    self.requests.set(self.requests.get() + 1);
    if self.worker.borrow().is_none() {
      let Some(worker) = self.start() else {
        if let Some(live) = self.live.borrow_mut().get_mut(&id) {
          live.sampler = Some(sampler);
        }
        return false;
      };
      self.worker.replace(Some(worker));
    }
    let worker = self.worker.borrow();
    let Some(worker) = worker.as_ref() else {
      if let Some(live) = self.live.borrow_mut().get_mut(&id) {
        live.sampler = Some(sampler);
      }
      return false;
    };
    match worker.requests.send((id, sampler)) {
      Ok(()) => true,
      Err(err) => {
        if let Some(live) = self.live.borrow_mut().get_mut(&id) {
          live.sampler = Some(err.0.1);
        }
        false
      }
    }
  }

  /// The worker, answering on a channel in the loop. `None`, logged, if
  /// either couldn't start.
  fn start(self: &Rc<Self>) -> Option<Worker> {
    let (answers, channel) = calloop::channel::channel::<Answer>();
    let weak = Rc::downgrade(self);
    let answered = Box::new(move |(id, sampler, stats)| {
      if let Some(service) = weak.upgrade() {
        service.answered(id, sampler, stats);
      }
    });
    let event_loop = self.shared.event_loop()?;
    let token = event_loop.insert_stats_channel(channel, answered)?;
    let (requests, received) = mpsc::channel::<(u64, Sampler)>();
    let spawned = std::thread::Builder::new()
      .name(String::from("crabshell-stats"))
      .spawn(move || {
        // Ends once the requests' sender or the loop's channel is gone.
        for (id, mut sampler) in received {
          let stats = sample_caught(&mut sampler);
          if answers.send((id, sampler, stats)).is_err() {
            break;
          }
        }
      });
    match spawned {
      Ok(thread) => Some(Worker {
        requests,
        token,
        thread,
      }),
      Err(error) => {
        tracing::warn!(%error, "couldn't start the stats' thread; sampling stopped");
        event_loop.remove(token);
        None
      }
    }
  }

  fn answered(self: &Rc<Self>, id: u64, mut sampler: Sampler, sample: Sample) {
    enum Action {
      Drop,
      Resample,
      Publish(Target),
    }
    let action = {
      let mut live = self.live.borrow_mut();
      let Some(live) = live.get_mut(&id) else {
        return;
      };
      let action = if !live.active {
        sampler.nvidia = None;
        Action::Drop
      } else if std::mem::take(&mut live.resample) {
        Action::Resample
      } else {
        Action::Publish(live.stats)
      };
      live.sampler = Some(sampler);
      action
    };
    match action {
      Action::Drop => self.maybe_stop_resources(),
      Action::Resample => {
        let _ = self.request(id);
      }
      Action::Publish(Target::System(signal)) => {
        let Sample::System(stats) = sample else {
          unreachable!("invariant: a sampler reads for its own target");
        };
        set_changed(signal, stats);
      }
      Action::Publish(Target::Gpus(signal)) => {
        let Sample::Gpus(gpus) = sample else {
          unreachable!("invariant: a sampler reads for its own target");
        };
        set_changed(signal, gpus);
      }
    }
  }

  /// Starts the shell's one `nvidia-smi` at `period` when none runs and
  /// NVIDIA's driver is loaded. A failure to start is logged once.
  fn ensure_nvidia(self: &Rc<Self>, period: Duration) {
    if self.nvidia.borrow().is_some() {
      return;
    }
    let config = &self.shared.config;
    if !config.proc.join("driver/nvidia/gpus").is_dir() {
      return;
    }
    let Some(event_loop) = self.shared.event_loop() else {
      return;
    };
    let mut command = Command::new(&config.nvidia_smi);
    command.args([
      NVIDIA_QUERY,
      "--format=csv,noheader,nounits",
      "-lms",
      &period.as_millis().to_string(),
    ]);
    let started = std::io::pipe().and_then(|(out, theirs)| {
      rustix::io::ioctl_fionbio(&out, true)?;
      spawn::untune(&mut command);
      let child = command
        .stdin(Stdio::null())
        .stdout(theirs)
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
      Ok((child, out))
    });
    // Its end of the pipe goes with it, so the output ends with the child.
    drop(command);
    let (child, out) = match started {
      Ok(started) => started,
      Err(error) => {
        if !self.nvidia_failed.replace(true) {
          let program = config.nvidia_smi.display();
          tracing::warn!(%error, %program, "can't start nvidia-smi, so NVIDIA GPUs show only their model");
        }
        return;
      }
    };
    let weak = Rc::downgrade(self);
    let first = out.as_fd().try_clone_to_owned().ok().and_then(|fd| {
      let ready = Box::new(move || {
        if let Some(service) = weak.upgrade() {
          service.first_nvidia_line();
        }
      });
      event_loop.insert_fd(fd, Interest::READ, ready)
    });
    let exit = match pidfd_open(Pid::from_child(&child), PidfdFlags::NONBLOCK) {
      Ok(fd) => {
        let weak = Rc::downgrade(self);
        let ended = Box::new(move || {
          if let Some(service) = weak.upgrade() {
            service.nvidia_exited();
          }
        });
        let token = event_loop.insert_fd(fd, Interest::READ, ended);
        if token.is_none() {
          tracing::warn!(
            "can't watch nvidia-smi in the event loop, so it stays a zombie if it exits early"
          );
        }
        token
      }
      Err(error) => {
        tracing::warn!(
          %error,
          "can't watch nvidia-smi, so it stays a zombie if it exits early"
        );
        None
      }
    };
    let smi = Arc::new(Mutex::new(NvidiaSmi {
      out,
      partial: Vec::new(),
      gpus: HashMap::new(),
    }));
    let nvidia = Nvidia {
      child: Some(child),
      smi,
      first,
      exit,
    };
    self.nvidia.replace(Some(nvidia));
  }

  /// Reaps `nvidia-smi` as soon as it exits on its own so it never stays a
  /// zombie while GPU stats live.
  fn nvidia_exited(&self) {
    let tokens = {
      let mut slot = self.nvidia.borrow_mut();
      let Some(nvidia) = slot.as_mut() else {
        return;
      };
      match nvidia.child.as_mut().map(Child::try_wait) {
        Some(Ok(Some(status))) => {
          tracing::debug!(%status, "nvidia-smi ended");
          nvidia.child = None;
        }
        Some(Ok(None)) | None => return,
        Some(Err(error)) => {
          tracing::warn!(%error, "couldn't reap nvidia-smi");
          nvidia.child = None;
        }
      }
      [nvidia.exit.take(), nvidia.first.take()]
    };
    if let Some(event_loop) = self.shared.event_loop() {
      for token in tokens.into_iter().flatten() {
        event_loop.remove(token);
      }
    }
  }

  /// Samples the GPUs as soon as `nvidia-smi` prints its first line, not a
  /// period after they start. Later lines wait for the period.
  fn first_nvidia_line(self: &Rc<Self>) {
    let first = self
      .nvidia
      .borrow_mut()
      .as_mut()
      .and_then(|nvidia| nvidia.first.take());
    if let (Some(first), Some(event_loop)) = (first, self.shared.event_loop()) {
      event_loop.remove(first);
    }
    let mut gpus = Vec::new();
    for (&id, live) in self.live.borrow_mut().iter_mut() {
      if live.active && matches!(live.stats, Target::Gpus(_)) {
        if live.sampler.is_none() {
          live.resample = true;
        } else {
          gpus.push(id);
        }
      }
    }
    for id in gpus {
      self.request(id);
    }
  }

  /// Ends `nvidia-smi`, and its process group, once no active GPU stats live.
  fn stop_nvidia(&self) {
    if let Some(Nvidia {
      child, first, exit, ..
    }) = self.nvidia.take()
    {
      if let Some(event_loop) = self.shared.event_loop() {
        for token in [first, exit].into_iter().flatten() {
          event_loop.remove(token);
        }
      }
      if let Some(child) = child {
        let _ = kill_process_group(Pid::from_child(&child), Kill::TERM);
        spawn::reap(&self.shared, child, String::from("nvidia-smi"));
      }
    }
  }

  /// Pauses or resumes sampler `id` as its scope moves off or onto the screen.
  fn set_active(self: &Rc<Self>, id: u64, active: bool) {
    let (period, is_gpu, old_timer) = {
      let mut live_map = self.live.borrow_mut();
      let Some(live) = live_map.get_mut(&id) else {
        return;
      };
      if live.active == active {
        return;
      }
      live.active = active;
      let old_timer = if !active {
        live.resample = false;
        if let Some(sampler) = live.sampler.as_mut() {
          sampler.nvidia = None;
        }
        live.timer.take()
      } else {
        if live.sampler.is_none() {
          live.resample = true;
        }
        None
      };
      (
        live.period,
        matches!(live.stats, Target::Gpus(_)),
        old_timer,
      )
    };

    if active {
      if is_gpu {
        self.ensure_nvidia(period);
      }
      if !self.request(id) {
        if let Some(live) = self.live.borrow_mut().get_mut(&id) {
          live.active = false;
        }
        self.maybe_stop_resources();
        return;
      }
      let Some(event_loop) = self.shared.event_loop() else {
        return;
      };
      let weak = Rc::downgrade(self);
      let tick = Box::new(move || {
        let Some(service) = weak.upgrade() else {
          return TimeoutAction::Drop;
        };
        if service.request(id) {
          TimeoutAction::ToDuration(period)
        } else {
          TimeoutAction::Drop
        }
      });
      let timer = event_loop.insert_timer(Instant::now() + period, tick);
      if let Some(live) = self.live.borrow_mut().get_mut(&id)
        && live.active
      {
        live.timer = timer;
      } else if let Some(timer) = timer {
        event_loop.remove(timer);
      }
    } else {
      if let (Some(timer), Some(event_loop)) = (old_timer, self.shared.event_loop()) {
        event_loop.remove(timer);
      }
      self.maybe_stop_resources();
    }
  }

  /// Stops `nvidia-smi` when no GPU sampler is active, and stops the worker
  /// thread once no sampler is active or waiting on an in-flight read.
  fn maybe_stop_resources(&self) {
    let (any_active_gpu, stop_worker) = {
      let live = self.live.borrow();
      let any_active_gpu = live
        .values()
        .any(|live| live.active && matches!(live.stats, Target::Gpus(_)));
      let stop_worker = live.is_empty()
        || live
          .values()
          .all(|live| !live.active && live.sampler.is_some());
      (any_active_gpu, stop_worker)
    };
    if !any_active_gpu {
      self.stop_nvidia();
    }
    if stop_worker {
      self.stop();
    }
  }

  /// Takes the worker out of the loop. Its thread ends once a read it is
  /// in finishes.
  fn stop(&self) {
    let Some(worker) = self.worker.take() else {
      return;
    };
    if let Some(event_loop) = self.shared.event_loop() {
      event_loop.remove(worker.token);
    }
    drop(worker.requests);
    #[cfg(test)]
    self.ended.replace(Some(worker.thread));
  }
}

/// Stops `nvidia-smi`, called before the shell exits since
/// `std::process::exit` skips the drops that would stop it.
pub(crate) fn stop_all(cx: &Cx) {
  let Some(service) = cx.service::<Service>() else {
    return;
  };
  service.stop_nvidia();
}

/// `cx.system_stats(period)`.
pub(crate) fn system_stats(cx: &Cx, period: Duration) -> ReadSignal<SystemStats> {
  let stats = cx.signal(SystemStats::default());
  sample_every(cx, period, Target::System(stats));
  stats.read_only()
}

/// `cx.gpu_stats(period)`.
pub(crate) fn gpu_stats(cx: &Cx, period: Duration) -> ReadSignal<Vec<GpuStats>> {
  let gpus = cx.signal(Vec::new());
  sample_every(cx, period, Target::Gpus(gpus));
  gpus.read_only()
}

/// Samples for `target` at once and every `period` while `cx` lives and is on
/// the screen.
fn sample_every(cx: &Cx, period: Duration, target: Target) {
  let Some(service) = cx.service::<Service>() else {
    static LOGGED: Once = Once::new();
    LOGGED.call_once(|| {
      tracing::warn!("system and GPU stats need the services the shell provides; they stand still");
    });
    return;
  };
  if service.shared.event_loop().is_none() {
    return;
  }
  let id = service.next.get();
  service.next.set(id + 1);
  let config = &service.shared.config;
  let period = period.clamp(MIN_PERIOD, MAX_PERIOD);
  let mut sampler = Sampler::new(&config.proc, &config.sys, &config.root);
  sampler.gpus = matches!(target, Target::Gpus(_));
  #[cfg(test)]
  {
    sampler.delay = config.stats_delay;
    sampler.panic_once = config.stats_panic;
  }
  let live = Live {
    stats: target,
    period,
    active: false,
    resample: false,
    sampler: Some(sampler),
    timer: None,
  };
  service.live.borrow_mut().insert(id, live);
  cx.owner().signal(Unschedule {
    service: Rc::clone(&service),
    id,
  });
  let on_screen = cx.on_screen();
  let weak = Rc::downgrade(&service);
  let follow = move || {
    let on = on_screen.get();
    if let Some(service) = weak.upgrade() {
      service.set_active(id, on);
    }
  };
  untrack(follow.clone());
  cx.effect(follow);
}

/// Reads a sample. A bug in the reading gives an empty one, logged once,
/// rather than taking the sampler and freezing the stats.
fn sample_caught(sampler: &mut Sampler) -> Sample {
  let gpus = sampler.gpus;
  panic::catch_unwind(AssertUnwindSafe(|| sampler.take_sample())).unwrap_or_else(|payload| {
    static LOGGED: Once = Once::new();
    let message = panic_message(payload.as_ref());
    LOGGED.call_once(|| tracing::error!("reading the system stats panicked: {message}"));
    match gpus {
      true => Sample::Gpus(Vec::new()),
      false => Sample::System(SystemStats::default()),
    }
  })
}

/// Takes a call's timer out of the loop when its context goes, and stops
/// `nvidia-smi` or the worker with the last active one.
struct Unschedule {
  service: Rc<Service>,
  id: u64,
}

impl Drop for Unschedule {
  fn drop(&mut self) {
    let timer = self
      .service
      .live
      .borrow_mut()
      .remove(&self.id)
      .and_then(|live| live.timer);
    if let (Some(timer), Some(event_loop)) = (timer, self.service.shared.event_loop()) {
      event_loop.remove(timer);
    }
    self.service.maybe_stop_resources();
  }
}

/// A CPU's time counters, in clock ticks since boot.
#[derive(Clone, Copy, Default)]
struct Times {
  busy: u64,
  total: u64,
}

/// A hwmon chip's temperature sensors, cached by hwmon number.
struct Chip {
  number: u32,
  dir: PathBuf,
  name: String,
  /// The chip's device's power state, `suspended` while it sleeps.
  runtime_status: PathBuf,
  /// Each sensor's number, display name and input file, in number order.
  sensors: Vec<(u32, String, PathBuf)>,
}

type NetworkCounters = HashMap<String, (u64, u64)>;

/// Keeps the last counters for the next sample's rates. It moves to the
/// worker for each read and back with the result.
pub(crate) struct Sampler {
  proc: PathBuf,
  sys: PathBuf,
  /// Where the system's files are, for the PCI id database.
  root: PathBuf,
  /// Whether it reads the GPUs, for `cx.gpu_stats`, rather than the rest.
  gpus: bool,
  /// Each card's model by card number, looked up once.
  models: HashMap<u32, Option<String>>,
  /// `nvidia-smi`'s output, for a GPU sampler on a machine with NVIDIA's
  /// driver.
  nvidia: Option<Arc<Mutex<NvidiaSmi>>>,
  /// Every CPU's counters at the last sample, then each CPU's by number.
  last: Option<(Times, Vec<(u32, Times)>)>,
  last_network: Option<(Instant, NetworkCounters)>,
  non_waking_gpu_load: Option<bool>,
  /// Known hwmon chips in number order; updated in place when chips or
  /// awake sensors are added or removed.
  chips: Vec<Chip>,
  /// The problems logged already, by kind or by file.
  logged: HashSet<String>,
  /// A pause before each read, so a test's sensors can be slow.
  #[cfg(test)]
  delay: Duration,
  /// Whether the next read panics, as a bug would.
  #[cfg(test)]
  panic_once: bool,
}

impl Sampler {
  fn new(proc: &Path, sys: &Path, root: &Path) -> Sampler {
    Sampler {
      proc: proc.to_owned(),
      sys: sys.to_owned(),
      root: root.to_owned(),
      gpus: false,
      models: HashMap::new(),
      nvidia: None,
      last: None,
      last_network: None,
      non_waking_gpu_load: None,
      chips: Vec::new(),
      logged: HashSet::new(),
      #[cfg(test)]
      delay: Duration::ZERO,
      #[cfg(test)]
      panic_once: false,
    }
  }

  /// One read for the target this sampler reads for.
  fn take_sample(&mut self) -> Sample {
    #[cfg(test)]
    {
      std::thread::sleep(self.delay);
      assert!(
        !std::mem::take(&mut self.panic_once),
        "a test's sensor panicked"
      );
    }
    match self.gpus {
      true => Sample::Gpus(self.sample_gpus()),
      false => Sample::System(self.sample()),
    }
  }

  fn sample(&mut self) -> SystemStats {
    let mut stats = SystemStats {
      sampled: true,
      ..SystemStats::default()
    };
    self.cpu(&mut stats);
    self.memory(&mut stats);
    self.temperatures(&mut stats);
    stats.cpu_temp = cpu_temp(&stats.temperatures);
    self.network(&mut stats, Instant::now());
    self.disks(&mut stats);
    stats
  }

  /// Logs a problem the first time it comes.
  fn once(&mut self, key: impl Into<String>, detail: impl Display) {
    if self.logged.insert(key.into()) {
      tracing::info!("system stats: {detail}; it is skipped");
    }
  }

  fn read(&mut self, path: &Path) -> Option<String> {
    self.read_file(path, false)
  }

  fn read_file(&mut self, path: &Path, optional: bool) -> Option<String> {
    match read_capped(path) {
      Ok(text) => Some(text),
      Err(error) if optional && error.kind == FileErrorKind::NotFound => None,
      Err(error) => {
        let path = path.display().to_string();
        let detail = format!("can't read {path}: {}", error.message);
        self.once(path, detail);
        None
      }
    }
  }

  fn cpu(&mut self, stats: &mut SystemStats) {
    let Some(text) = self.read(&self.proc.join("stat")) else {
      return;
    };
    let mut all = None;
    let mut cpus = Vec::new();
    for line in text.lines() {
      let mut words = line.split_ascii_whitespace();
      let Some(label) = words.next().filter(|label| label.starts_with("cpu")) else {
        continue;
      };
      let number = label[3..].parse::<u32>();
      let Some(times) = parse_times(words).filter(|_| label == "cpu" || number.is_ok()) else {
        let detail = format!("a CPU line doesn't parse: {line:.80}");
        self.once("cpu line", detail);
        continue;
      };
      match number {
        Err(_) => all = Some(times),
        Ok(_) if cpus.len() == MAX_CPUS => {
          self.once("cpus", "there are over 256 CPUs; the rest are left out");
        }
        Ok(number) => cpus.push((number, times)),
      }
    }
    cpus.sort_unstable_by_key(|(number, _)| *number);
    let all = all.unwrap_or_default();
    let last = self.last.take();
    stats.cpu = last.as_ref().map_or(0.0, |(then, _)| share(*then, all));
    // A CPU that came online since starts from 0.
    stats.cpus = cpus
      .iter()
      .map(|(number, now)| {
        let then = last.as_ref().and_then(|(_, then)| {
          let at = then.binary_search_by_key(number, |(number, _)| *number);
          at.ok().map(|at| then[at].1)
        });
        then.map_or(0.0, |then| share(then, *now))
      })
      .collect();
    self.last = Some((all, cpus));
  }

  fn memory(&mut self, stats: &mut SystemStats) {
    let Some(text) = self.read(&self.proc.join("meminfo")) else {
      return;
    };
    for line in text.lines() {
      let Some((key, value)) = line.split_once(':') else {
        continue;
      };
      let field = match key {
        "MemTotal" => &mut stats.memory_total,
        "MemAvailable" => &mut stats.memory_available,
        "SwapTotal" => &mut stats.swap_total,
        "SwapFree" => &mut stats.swap_free,
        _ => continue,
      };
      match parse_bytes(value) {
        Some(bytes) => *field = bytes,
        None => self.once(
          "meminfo line",
          format_args!("a meminfo line doesn't parse: {line:.80}"),
        ),
      }
    }
  }

  fn network(&mut self, stats: &mut SystemStats, now: Instant) {
    let previous = self.last_network.take();
    let Some(text) = self.read_file(&self.proc.join("net/dev"), true) else {
      return;
    };
    let mut current = HashMap::new();
    for line in text.lines().skip(2) {
      let Some((name, rx, tx)) = network_counters(line) else {
        self.once(
          "network line",
          format_args!("a network line doesn't parse: {line:.80}"),
        );
        continue;
      };
      if current.len() == MAX_INTERFACES {
        self.once(
          "network interfaces",
          "there are over 256 network interfaces",
        );
        break;
      }
      current.insert(name.to_owned(), (rx, tx));
    }
    for (interface, &(rx, tx)) in &current {
      let (rx_rate, tx_rate) = previous
        .as_ref()
        .and_then(|(then, counters)| {
          let &(last_rx, last_tx) = counters.get(interface)?;
          let seconds = now.checked_duration_since(*then)?.as_secs_f64();
          (seconds > 0.0).then(|| {
            (
              rx.checked_sub(last_rx).map(|delta| delta as f64 / seconds),
              tx.checked_sub(last_tx).map(|delta| delta as f64 / seconds),
            )
          })
        })
        .unwrap_or_default();
      stats.network.push(NetworkThroughput {
        interface: interface.clone(),
        rx_bytes_per_second: rx_rate,
        tx_bytes_per_second: tx_rate,
      });
    }
    stats
      .network
      .sort_unstable_by(|a, b| a.interface.cmp(&b.interface));
    self.last_network = Some((now, current));
  }

  fn sample_gpus(&mut self) -> Vec<GpuStats> {
    let mut gpus = Vec::new();
    let class = self.sys.join("class/drm");
    let Some(mut cards) = self.numbered(&class, "card", "") else {
      return gpus;
    };
    cards.sort_unstable();
    if cards.len() > MAX_GPUS {
      self.once("gpu cards", "there are over 32 DRM cards");
    }
    let nvidia = self.nvidia_readings();
    for (number, dir) in cards.into_iter().take(MAX_GPUS) {
      let device = dir.join("device");
      let active = self
        .read_file(&device.join("power/runtime_status"), true)
        .is_some_and(|status| status.trim() == "active");
      let model = match self.models.get(&number) {
        Some(model) => model.clone(),
        None => {
          let model = gpu_model(&self.root, &self.proc, &device);
          self.models.insert(number, model.clone());
          model
        }
      };
      let mut gpu = GpuStats {
        card: format!("card{number}"),
        model,
        temperature: None,
        load: None,
        vram_used: None,
        vram_total: None,
      };
      if active {
        // AMDGPU before Linux 6.13 could resume a card to read its load.
        let non_waking = *self.non_waking_gpu_load.get_or_insert_with(|| {
          read_capped(&self.proc.join("sys/kernel/osrelease"))
            .is_ok_and(|release| kernel_has_non_waking_gpu_load(&release))
        });
        if non_waking
          || self
            .read_file(&device.join("power/control"), true)
            .is_some_and(|setting| setting.trim() == "on")
        {
          gpu.load = self
            .gpu_metric(&device.join("gpu_busy_percent"), 100)
            .map(|percent| percent as f32 / 100.0);
        }
        gpu.vram_used = self.gpu_metric(&device.join("mem_info_vram_used"), u64::MAX);
        gpu.vram_total = self.gpu_metric(&device.join("mem_info_vram_total"), u64::MAX);
        gpu.temperature = self.gpu_temperature(&device);
      }
      // NVIDIA's driver gives no readings in sysfs; nvidia-smi does.
      if let Some(reading) = pci_address_of(&device).and_then(|at| nvidia.get(&at)) {
        gpu.load = gpu.load.or(reading.load);
        gpu.vram_used = gpu.vram_used.or(reading.vram_used);
        gpu.vram_total = gpu.vram_total.or(reading.vram_total);
        gpu.temperature = gpu.temperature.or(reading.temperature);
      }
      gpus.push(gpu);
    }
    gpus
  }

  /// What `nvidia-smi` printed since the last sample, read without
  /// waiting, and its latest readings by PCI address.
  fn nvidia_readings(&mut self) -> HashMap<String, NvidiaReading> {
    let Some(smi) = self.nvidia.clone() else {
      return HashMap::new();
    };
    let mut smi = smi.lock().unwrap_or_else(PoisonError::into_inner);
    let mut chunk = [0; 4096];
    loop {
      match smi.out.read(&mut chunk) {
        // It ended: what it said last is no longer true.
        Ok(0) => {
          smi.gpus.clear();
          break;
        }
        Ok(read) => {
          smi.partial.extend_from_slice(&chunk[..read]);
          // Whole lines go at once, so only an unfinished one counts.
          if let Some(end) = smi.partial.iter().rposition(|byte| *byte == b'\n') {
            let lines: Vec<u8> = smi.partial.drain(..=end).collect();
            self.nvidia_lines(&mut smi.gpus, &lines);
          }
          if smi.partial.len() > MAX_NVIDIA_PENDING {
            smi.partial.clear();
            self.once("nvidia-smi long", "nvidia-smi wrote a line over 64 KiB");
          }
        }
        Err(error) if error.kind() == ErrorKind::Interrupted => {}
        Err(error) if error.kind() == ErrorKind::WouldBlock => break,
        Err(error) => {
          self.once(
            "nvidia-smi read",
            format_args!("can't read nvidia-smi: {error}"),
          );
          break;
        }
      }
    }
    smi.gpus.clone()
  }

  /// Takes the readings of `nvidia-smi`'s whole `lines` into `gpus`.
  fn nvidia_lines(&mut self, gpus: &mut HashMap<String, NvidiaReading>, lines: &[u8]) {
    for line in String::from_utf8_lossy(lines).lines() {
      match parse_nvidia(line) {
        Some((at, reading)) if gpus.len() < MAX_GPUS || gpus.contains_key(&at) => {
          gpus.insert(at, reading);
        }
        Some(_) => {}
        None => self.once(
          "nvidia-smi line",
          format_args!("an nvidia-smi line doesn't parse: {line:.80}"),
        ),
      }
    }
  }

  /// The first temperature of the card's hwmon chip, as amdgpu's `edge`.
  fn gpu_temperature(&mut self, device: &Path) -> Option<f32> {
    let mut chips: Vec<_> = std::fs::read_dir(device.join("hwmon"))
      .ok()?
      .take(MAX_LISTED)
      .filter_map(|entry| Some(entry.ok()?.path()))
      .collect();
    chips.sort_unstable();
    let input = chips.first()?.join("temp1_input");
    let text = self.read_file(&input, true)?;
    match text.trim().parse::<i64>() {
      Ok(millidegrees) => Some(millidegrees as f32 / 1000.0),
      Err(_) => {
        let path = input.display().to_string();
        let detail = format!("{path} doesn't hold a temperature");
        self.once(path, detail);
        None
      }
    }
  }

  /// Mounts whose source is a `/dev` node, except read-only images, one
  /// per device number. `statvfs` may block on a hung device, but this
  /// runs on the stats thread, never the loop's.
  fn disks(&mut self, stats: &mut SystemStats) {
    let Some(text) = self.read_file(&self.proc.join("self/mountinfo"), true) else {
      return;
    };
    // A read cut at the cap ends inside a line, which is dropped.
    let whole = &text[..text.rfind('\n').map_or(0, |end| end + 1)];
    if whole.len() < text.len() {
      self.once(
        "mountinfo",
        "mountinfo is over 64 KiB; later mounts are left out",
      );
    }
    let mut by_device: HashMap<&str, (String, &str, String)> = HashMap::new();
    for line in whole.lines() {
      let Some((device, mount_point, filesystem, source)) = parse_mount(line) else {
        continue;
      };
      if !source.starts_with("/dev/") || matches!(filesystem, "squashfs" | "erofs") {
        continue;
      }
      let shorter = by_device
        .get(device)
        .is_none_or(|(known, _, _)| (mount_point.len(), &mount_point) < (known.len(), known));
      if shorter {
        by_device.insert(device, (mount_point, filesystem, source));
      }
    }
    let mut mounts: Vec<_> = by_device.into_values().collect();
    mounts.sort_unstable();
    if mounts.len() > MAX_DISKS {
      self.once("disks", "there are over 64 disks; the rest are left out");
    }
    for (mount_point, filesystem, device) in mounts.into_iter().take(MAX_DISKS) {
      let fs = match rustix::fs::statvfs(mount_point.as_str()) {
        Ok(fs) => fs,
        Err(error) => {
          let detail = format!("can't read the space on {mount_point}: {error}");
          self.once(format!("statvfs {mount_point}"), detail);
          continue;
        }
      };
      if fs.f_blocks == 0 {
        continue;
      }
      let bytes = |blocks: u64| blocks.saturating_mul(fs.f_frsize);
      stats.disks.push(DiskUsage {
        mount_point,
        device,
        filesystem: filesystem.to_owned(),
        total: bytes(fs.f_blocks),
        free: bytes(fs.f_bfree),
        available: bytes(fs.f_bavail),
      });
    }
  }

  fn gpu_metric(&mut self, path: &Path, max: u64) -> Option<u64> {
    let text = self.read_file(path, true)?;
    let value = text
      .trim()
      .parse::<u64>()
      .ok()
      .filter(|&value| value <= max);
    if value.is_none() {
      let path = path.display().to_string();
      self.once(
        &path,
        format_args!("{path} doesn't hold a valid GPU reading"),
      );
    }
    value
  }

  /// Reads each sensor, except a sleeping chip's, so a sampled dGPU isn't
  /// woken. Hot-added chips and sensors on awake chips are picked up on the
  /// next sample without re-reading unchanged chips' names or labels.
  fn temperatures(&mut self, stats: &mut SystemStats) {
    let mut chips = std::mem::take(&mut self.chips);
    self.sync_chips(&mut chips);
    for chip in &mut chips {
      let asleep =
        read_capped(&chip.runtime_status).is_ok_and(|status| status.trim() == "suspended");
      if asleep {
        continue;
      }
      let mut gone = Vec::new();
      for (index, (_, name, input)) in chip.sensors.iter().enumerate() {
        let text = match read_capped(input) {
          Ok(text) => text,
          Err(error) if error.kind == FileErrorKind::NotFound => {
            gone.push(index);
            continue;
          }
          Err(error) => {
            let path = input.display().to_string();
            let detail = format!("can't read {path}: {}", error.message);
            self.once(path, detail);
            continue;
          }
        };
        match text.trim().parse::<i64>() {
          Ok(millidegrees) => stats.temperatures.push(Temperature {
            name: name.clone(),
            celsius: millidegrees as f32 / 1000.0,
          }),
          Err(_) => {
            let path = input.display().to_string();
            let detail = format!("{path} doesn't hold a temperature");
            self.once(path, detail);
          }
        }
      }
      for index in gone.into_iter().rev() {
        chip.sensors.remove(index);
      }
    }
    self.chips = chips;
  }

  /// Syncs `chips` with `sys/class/hwmon`: drops removed chips, adds new
  /// chips, and picks up newly added `temp*_input` files on awake chips
  /// while keeping cached names and labels intact up to [`MAX_TEMPERATURES`].
  fn sync_chips(&mut self, chips: &mut Vec<Chip>) {
    let class = self.sys.join("class/hwmon");
    let Some(mut numbered) = self.numbered(&class, "hwmon", "") else {
      chips.clear();
      return;
    };
    numbered.sort_unstable();
    let present: HashSet<u32> = numbered.iter().map(|(number, _)| *number).collect();
    chips.retain(|chip| present.contains(&chip.number));
    let mut count: usize = chips.iter().map(|chip| chip.sensors.len()).sum();
    for (number, dir) in numbered {
      if let Some(chip) = chips.iter_mut().find(|chip| chip.number == number) {
        let asleep =
          read_capped(&chip.runtime_status).is_ok_and(|status| status.trim() == "suspended");
        if asleep {
          continue;
        }
        let Some(mut inputs) = self.numbered(&chip.dir, "temp", "_input") else {
          continue;
        };
        inputs.sort_unstable();
        let present_sensors: HashSet<u32> = inputs.iter().map(|(sensor, _)| *sensor).collect();
        let before = chip.sensors.len();
        chip
          .sensors
          .retain(|(sensor, _, _)| present_sensors.contains(sensor));
        count -= before - chip.sensors.len();
        for (sensor, input) in inputs {
          if chip.sensors.iter().any(|(known, _, _)| *known == sensor) {
            continue;
          }
          if count >= MAX_TEMPERATURES {
            self.once(
              "temperatures",
              "there are over 64 temperatures; the rest are left out",
            );
            break;
          }
          let label = sensor_label(&chip.dir, sensor);
          chip
            .sensors
            .push((sensor, format!("{} {label}", chip.name), input));
          count += 1;
        }
        chip.sensors.sort_unstable_by_key(|(sensor, _, _)| *sensor);
      } else {
        let name = read_capped(&dir.join("name"))
          .ok()
          .map(|name| name.trim().to_owned())
          .filter(|name| !name.is_empty())
          .unwrap_or_else(|| format!("hwmon{number}"));
        let Some(mut inputs) = self.numbered(&dir, "temp", "_input") else {
          continue;
        };
        inputs.sort_unstable();
        let mut sensors = Vec::new();
        for (sensor, input) in inputs {
          if count >= MAX_TEMPERATURES {
            self.once(
              "temperatures",
              "there are over 64 temperatures; the rest are left out",
            );
            break;
          }
          let label = sensor_label(&dir, sensor);
          sensors.push((sensor, format!("{name} {label}"), input));
          count += 1;
        }
        chips.push(Chip {
          number,
          runtime_status: dir.join("device/power/runtime_status"),
          dir,
          name,
          sensors,
        });
      }
    }
    chips.sort_unstable_by_key(|chip| chip.number);
  }

  /// The entries in `dir` named `<prefix><number><suffix>`, with their
  /// numbers, among its first [`MAX_LISTED`].
  fn numbered(&mut self, dir: &Path, prefix: &str, suffix: &str) -> Option<Vec<(u32, PathBuf)>> {
    let entries = match std::fs::read_dir(dir) {
      Ok(entries) => entries,
      Err(error) => {
        self.once(
          "list",
          format_args!("can't list {}: {error}", dir.display()),
        );
        return None;
      }
    };
    let numbered = entries
      .take(MAX_LISTED)
      .filter_map(|entry| {
        let entry = entry.ok()?;
        let name = entry.file_name();
        let number = name.to_str()?.strip_prefix(prefix)?.strip_suffix(suffix)?;
        Some((number.parse().ok()?, entry.path()))
      })
      .collect();
    Some(numbered)
  }
}

/// A `/proc/stat` CPU line's counters after its label: user, nice,
/// system, idle, then optionally iowait, irq, softirq and steal. Guest
/// time is in user's already, so it is left out.
fn parse_times<'a>(words: impl Iterator<Item = &'a str>) -> Option<Times> {
  let counters: Vec<u64> = words
    .take(8)
    .map(str::parse)
    .collect::<Result<_, _>>()
    .ok()?;
  let idle = counters.get(3)? + counters.get(4).unwrap_or(&0);
  let total = counters
    .iter()
    .try_fold(0_u64, |sum, n| sum.checked_add(*n))?;
  Some(Times {
    busy: total.checked_sub(idle)?,
    total,
  })
}

/// `/proc/net/dev` has eight receive columns followed by eight transmit columns.
fn network_counters(line: &str) -> Option<(&str, u64, u64)> {
  let (name, counters) = line.rsplit_once(':')?;
  let name = name.trim();
  let mut words = counters.split_ascii_whitespace();
  let rx = words.next()?.parse().ok()?;
  let tx = words.nth(7)?.parse().ok()?;
  (!name.is_empty() && name.len() < 16).then_some((name, rx, tx))
}

/// A `/proc/self/mountinfo` line's device number, mount point, filesystem
/// type and source. The fields after the optional ones follow a `-`.
fn parse_mount(line: &str) -> Option<(&str, String, &str, String)> {
  let mut words = line.split(' ');
  let device = words.nth(2)?;
  let mount_point = unescape(words.nth(1)?);
  let mut after = words.skip(1).skip_while(|word| *word != "-").skip(1);
  let filesystem = after.next().filter(|word| !word.is_empty())?;
  let source = unescape(after.next()?);
  Some((device, mount_point, filesystem, source))
}

/// Undoes the kernel's octal escapes, such as `\040` for a space.
fn unescape(field: &str) -> String {
  let bytes = field.as_bytes();
  let mut out = Vec::with_capacity(bytes.len());
  let mut at = 0;
  while at < bytes.len() {
    let octal = bytes.get(at + 1..at + 4).filter(|digits| {
      bytes[at] == b'\\' && digits.iter().all(|digit| (b'0'..=b'7').contains(digit))
    });
    match octal {
      Some(digits) => {
        out.push(
          digits
            .iter()
            .fold(0_u8, |n, d| n.wrapping_mul(8).wrapping_add(d - b'0')),
        );
        at += 4;
      }
      _ => {
        out.push(bytes[at]);
        at += 1;
      }
    }
  }
  String::from_utf8_lossy(&out).into_owned()
}

fn kernel_has_non_waking_gpu_load(release: &str) -> bool {
  let mut parts = release.trim().split(['.', '-']);
  let major = parts.next().and_then(|part| part.parse::<u32>().ok());
  let minor = parts.next().and_then(|part| part.parse::<u32>().ok());
  major.zip(minor).is_some_and(|version| version >= (6, 13))
}

/// The share of `now`'s time since `then` that was busy, from 0 to 1.
fn share(then: Times, now: Times) -> f32 {
  let total = now.total.saturating_sub(then.total);
  if total == 0 {
    return 0.0;
  }
  // iowait may go back, so busy may move more than total.
  (now.busy.saturating_sub(then.busy) as f64 / total as f64).clamp(0.0, 1.0) as f32
}

/// A meminfo value, such as `  16318060 kB`, in bytes.
fn parse_bytes(value: &str) -> Option<u64> {
  let mut words = value.split_ascii_whitespace();
  let number: u64 = words.next()?.parse().ok()?;
  match (words.next(), words.next()) {
    (Some("kB"), None) => number.checked_mul(1024),
    (None, None) => Some(number),
    _ => None,
  }
}

/// The CPU's temperature among `temperatures`, from the first of the
/// sensors drivers report the whole package on.
fn cpu_temp(temperatures: &[Temperature]) -> Option<f32> {
  const PACKAGE: [&str; 6] = [
    "k10temp Tdie",
    "zenpower Tdie",
    "k10temp Tctl",
    "zenpower Tctl",
    "coretemp Package id 0",
    "cpu_thermal temp1",
  ];
  let find = |name: &&str| temperatures.iter().find(|sensor| sensor.name == *name);
  PACKAGE.iter().find_map(find).map(|sensor| sensor.celsius)
}

/// A sensor's label from `temp<sensor>_label`, or `temp<sensor>`.
fn sensor_label(dir: &Path, sensor: u32) -> String {
  read_capped(&dir.join(format!("temp{sensor}_label")))
    .ok()
    .map(|label| label.trim().to_owned())
    .filter(|label| !label.is_empty())
    .unwrap_or_else(|| format!("temp{sensor}"))
}

/// What `nvidia-smi` is asked, one line per GPU in this order.
const NVIDIA_QUERY: &str =
  "--query-gpu=pci.bus_id,name,utilization.gpu,memory.used,memory.total,temperature.gpu";

/// The most of `nvidia-smi`'s output kept while a line isn't whole.
const MAX_NVIDIA_PENDING: usize = 64 * 1024;

/// The shell's one `nvidia-smi`, which `-lms` keeps printing.
struct Nvidia {
  child: Option<Child>,
  smi: Arc<Mutex<NvidiaSmi>>,
  /// Watches for its first line until it comes.
  first: Option<RegistrationToken>,
  /// Watches for its exit so it is reaped at once if it dies on its own.
  exit: Option<RegistrationToken>,
}

/// `nvidia-smi`'s output, which GPU samplers read on the stats' thread.
pub(crate) struct NvidiaSmi {
  /// Non-blocking, so a read never waits for the next line.
  out: PipeReader,
  /// A line not yet whole.
  partial: Vec<u8>,
  /// The latest readings by PCI address.
  gpus: HashMap<String, NvidiaReading>,
}

/// One GPU's line from `nvidia-smi`.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct NvidiaReading {
  load: Option<f32>,
  vram_used: Option<u64>,
  vram_total: Option<u64>,
  temperature: Option<f32>,
}

/// A line of `NVIDIA_QUERY`'s answer, such as
/// `00000000:01:00.0, NVIDIA GeForce RTX 3080 Ti, 7, 1234, 12288, 45`, by
/// its PCI address. A reading `nvidia-smi` can't give, as `[N/A]`, is
/// `None`.
fn parse_nvidia(line: &str) -> Option<(String, NvidiaReading)> {
  let fields: Vec<&str> = line.split(',').map(str::trim).collect();
  let [address, _name, load, used, total, temperature] = fields[..] else {
    return None;
  };
  let mib = |field: &str| field.parse::<u64>().ok()?.checked_mul(1 << 20);
  let reading = NvidiaReading {
    load: load
      .parse::<f32>()
      .ok()
      .map(|percent| (percent / 100.0).clamp(0.0, 1.0)),
    vram_used: mib(used),
    vram_total: mib(total),
    temperature: temperature.parse().ok(),
  };
  Some((pci_address(address)?, reading))
}

/// A PCI address with its domain as four hex digits, as sysfs writes it:
/// `nvidia-smi` writes `00000000:01:00.0` for `0000:01:00.0`.
fn pci_address(address: &str) -> Option<String> {
  let (domain, rest) = address.split_once(':')?;
  let domain = u32::from_str_radix(domain, 16).ok()?;
  Some(format!("{domain:04x}:{}", rest.to_ascii_lowercase()))
}

/// The PCI address of the device a DRM card's `device` link names.
fn pci_address_of(device: &Path) -> Option<String> {
  let link = std::fs::read_link(device).ok()?;
  pci_address(link.file_name()?.to_str()?)
}

/// A DRM card's model, from its `device` link: NVIDIA's driver's name for
/// it under `proc`, amdgpu's `product_name`, or the PCI id database's
/// name for its chip under `root`. None of them wakes the card.
pub(crate) fn gpu_model(root: &Path, proc: &Path, device: &Path) -> Option<String> {
  let address = std::fs::read_link(device).ok();
  let address = address.as_ref().and_then(|link| link.file_name()?.to_str());
  if let Some(address) = address {
    let information = format!("driver/nvidia/gpus/{address}/information");
    let text = read_capped(&proc.join(information)).ok();
    let line = text.as_deref().into_iter().flat_map(str::lines);
    let model = line.filter_map(|line| line.strip_prefix("Model:")).next();
    if let Some(model) = model.map(str::trim).filter(|model| !model.is_empty()) {
      return Some(model.to_owned());
    }
  }
  let product = read_capped(&device.join("product_name")).ok();
  if let Some(product) = product.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
    return Some(product.to_owned());
  }
  let (vendor, chip) = pci_ids(device)?;
  ["usr/share/hwdata/pci.ids", "usr/share/misc/pci.ids"]
    .iter()
    .find_map(|path| pci_name(&root.join(path), vendor, chip))
}

/// A PCI device's vendor and device ids, from its sysfs `vendor` and
/// `device` files.
pub(crate) fn pci_ids(device: &Path) -> Option<(u16, u16)> {
  let id = |name: &str| {
    let text = read_capped(&device.join(name)).ok()?;
    u16::from_str_radix(text.trim().strip_prefix("0x")?, 16).ok()
  };
  Some((id("vendor")?, id("device")?))
}

/// The most read of the PCI id database, about six times its size in 2026.
const MAX_PCI_IDS: u64 = 8 * 1024 * 1024;

/// The name the PCI id database at `path` gives the chip `device` of
/// `vendor`, such as `Navi 21 [Radeon RX 6800/6800 XT / 6900 XT]`. Its
/// vendors sit at the start of a line, their chips one tab in.
fn pci_name(path: &Path, vendor: u16, device: u16) -> Option<String> {
  use std::io::BufRead;

  let file = open_file(path).ok()?;
  let lines = std::io::BufReader::new(file.take(MAX_PCI_IDS)).split(b'\n');
  let (vendor, device) = (format!("{vendor:04x}  "), format!("\t{device:04x}  "));
  let mut in_vendor = false;
  for line in lines {
    let line = line.ok()?;
    let line = String::from_utf8_lossy(&line);
    if line.starts_with('#') || line.trim().is_empty() {
      continue;
    }
    if !line.starts_with('\t') {
      if in_vendor {
        return None;
      }
      in_vendor = line.starts_with(&vendor);
    } else if in_vendor && let Some(name) = line.strip_prefix(&device) {
      return Some(name.trim().to_owned());
    }
  }
  None
}

/// Up to [`MAX_READ`] of the file at `path`, which must be a regular
/// file, as procfs's and sysfs's are.
fn read_capped(path: &Path) -> Result<String, FileError> {
  let file = open_file(path)?;
  let mut bytes = Vec::new();
  file.take(MAX_READ).read_to_end(&mut bytes)?;
  Ok(String::from_utf8_lossy(&bytes).into_owned())
}
