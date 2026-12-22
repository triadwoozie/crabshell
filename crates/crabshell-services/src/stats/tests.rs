use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use calloop::timer::{TimeoutAction, Timer};
use crabshell_reactive::Runtime;

use super::{NvidiaSmi, Sampler, Service, SystemStats, Temperature, cpu_temp};
use crate::testing::{Harness, TempDir, capture_logs, offline};
use crate::{Config, ServicesExt};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

fn write(root: &Path, path: &str, text: &str) {
  let path = root.join(path);
  std::fs::create_dir_all(path.parent().unwrap()).unwrap();
  std::fs::write(path, text).unwrap();
}

/// A `/proc/stat` with every CPU's and two CPUs' counters: user, nice,
/// system, idle, iowait, irq, softirq, steal, guest, guest_nice. Guest
/// time is counted in user time too, as the kernel does.
fn stat(all: [u64; 4], cpu0: [u64; 4], cpu1: [u64; 4]) -> String {
  let line = |label: &str, [user, system, idle, iowait]: [u64; 4]| {
    format!("{label} {user} 0 {system} {idle} {iowait} 0 0 0 {user} 0\n")
  };
  line("cpu ", all) + &line("cpu0", cpu0) + &line("cpu1", cpu1) + "intr 1 2 3\nctxt 99\n"
}

fn sampler(dir: &TempDir) -> Sampler {
  let path = |name| dir.path().join(name);
  Sampler::new(&path("proc"), &path("sys"), &path("root"))
}

#[test]
fn cpu_use_is_the_busy_share_since_the_last_sample() {
  let dir = TempDir::new();
  let proc = dir.path().join("proc");
  write(
    &proc,
    "stat",
    &stat([100, 0, 800, 100], [50, 0, 400, 50], [50, 0, 400, 50]),
  );
  let mut sampler = sampler(&dir);
  let first = sampler.sample();
  assert_eq!(
    (first.cpu, first.cpus.as_slice()),
    (0.0, [0.0, 0.0].as_slice())
  );
  // 100 busy ticks of 400 overall; cpu0 all busy, cpu1 all idle or
  // waiting, which counts as idle.
  write(
    &proc,
    "stat",
    &stat([150, 50, 1000, 200], [150, 50, 400, 50], [50, 0, 600, 150]),
  );
  let second = sampler.sample();
  assert_eq!(second.cpu, 0.25);
  assert_eq!(second.cpus, [1.0, 0.0]);
  // No time passed: no share, not a division by zero.
  assert_eq!(sampler.sample().cpu, 0.0);
}

#[test]
fn memory_is_in_bytes() {
  let dir = TempDir::new();
  let meminfo = "MemTotal:       16000 kB\nMemFree:  1 kB\nMemAvailable:    8000 kB\n\
    SwapTotal:  4000 kB\nSwapFree:  3000 kB\nHugePages_Total:       0\n";
  write(&dir.path().join("proc"), "meminfo", meminfo);
  let stats = sampler(&dir).sample();
  assert_eq!(
    (
      stats.memory_total,
      stats.memory_available,
      stats.swap_total,
      stats.swap_free
    ),
    (16000 * 1024, 8000 * 1024, 4000 * 1024, 3000 * 1024)
  );
}

#[test]
fn network_rates_use_elapsed_time_and_reset_with_their_interfaces() {
  let dir = TempDir::new();
  let proc = dir.path().join("proc");
  let mut sampler = sampler(&dir);
  let start = Instant::now();
  let mut sample = |seconds, counters: &[(&str, u64, u64)]| {
    let mut text = String::from("Inter-| Receive | Transmit\n face |bytes|bytes\n");
    for (name, rx, tx) in counters {
      text.push_str(&format!(" {name}: {rx} 0 0 0 0 0 0 0 {tx} 0 0 0 0 0 0 0\n"));
    }
    write(&proc, "net/dev", &text);
    let mut stats = SystemStats::default();
    sampler.network(&mut stats, start + Duration::from_secs(seconds));
    stats.network
  };

  let first = sample(0, &[("wlan0", 200, 100), ("eth0", 50, 50)]);
  assert_eq!(first[0].interface, "eth0");
  assert_eq!(first[1].rx_bytes_per_second, None);
  assert_eq!(first[1].tx_bytes_per_second, None);

  let next = sample(2, &[("wlan0", 300, 120), ("eth0", 30, 50), ("lo", 40, 40)]);
  assert_eq!(next[0].rx_bytes_per_second, None, "reset counter");
  assert_eq!(next[0].tx_bytes_per_second, Some(0.0));
  assert_eq!(next[1].rx_bytes_per_second, None, "new interface");
  assert_eq!(next[2].rx_bytes_per_second, Some(50.0));
  assert_eq!(next[2].tx_bytes_per_second, Some(10.0));

  sample(3, &[("lo", 41, 41)]);
  let returned = sample(5, &[("eth0", 40, 60), ("lo", 45, 45)]);
  assert_eq!(returned[0].rx_bytes_per_second, None, "interface returned");
  assert_eq!(returned[0].tx_bytes_per_second, None);
  assert_eq!(returned[1].rx_bytes_per_second, Some(2.0));
}

#[test]
fn gpu_stats_leave_sleeping_cards_unread_and_report_available_metrics() {
  let dir = TempDir::new();
  write(dir.path(), "proc/sys/kernel/osrelease", "6.18.2-test\n");
  let drm = dir.path().join("sys/class/drm");
  for card in ["card0", "card1", "card3", "card4-DP-1"] {
    write(
      &drm,
      &format!("{card}/device/power/runtime_status"),
      "active\n",
    );
  }
  write(&drm, "card1/device/power/runtime_status", "suspended\n");
  write(&drm, "card1/device/gpu_busy_percent", "asleep\n");
  write(&drm, "card0/device/gpu_busy_percent", "42\n");
  write(&drm, "card0/device/mem_info_vram_used", "1024\n");
  write(&drm, "card0/device/mem_info_vram_total", "4096\n");
  write(&drm, "card3/device/mem_info_vram_total", "invalid\n");
  let mut sampler = sampler(&dir);
  let logs = capture_logs(|| {
    let gpus = sampler.sample_gpus();
    assert_eq!(
      gpus.iter().map(|gpu| gpu.card.as_str()).collect::<Vec<_>>(),
      ["card0", "card1", "card3"]
    );
    assert_eq!(gpus[0].load, Some(0.42));
    assert_eq!(gpus[0].vram_used, Some(1024));
    assert_eq!(gpus[0].vram_total, Some(4096));
    assert_eq!(gpus[1].load, None);
    assert_eq!(gpus[1].vram_used, None);
    assert_eq!(gpus[2].load, None);
    assert_eq!(gpus[2].vram_total, None);
  });
  assert!(!logs.contains("card1/device/gpu_busy_percent"), "{logs}");
  assert!(logs.contains("card3/device/mem_info_vram_total"), "{logs}");

  write(&drm, "card1/device/power/runtime_status", "active\n");
  write(&drm, "card1/device/gpu_busy_percent", "15\n");
  assert_eq!(sampler.sample_gpus()[1].load, Some(0.15));
}

/// A card at `addr`, `device` a link to its PCI device as in sysfs.
fn card(dir: &TempDir, card: &str, addr: &str, vendor: &str, device: &str, status: &str) {
  let pci = dir.path().join("sys/devices/pci0000:00").join(addr);
  write(&pci, "vendor", &format!("{vendor}\n"));
  write(&pci, "device", &format!("{device}\n"));
  write(&pci, "power/runtime_status", &format!("{status}\n"));
  let drm = dir.path().join("sys/class/drm").join(card);
  std::fs::create_dir_all(&drm).unwrap();
  std::os::unix::fs::symlink(&pci, drm.join("device")).unwrap();
}

const PCI_IDS: &str = "# pci.ids\n\
  1002  Advanced Micro Devices, Inc. [AMD/ATI]\n\
  \t73bf  Navi 21 [Radeon RX 6800/6800 XT / 6900 XT]\n\
  \t\t1002 0e3a  Radeon RX 6900 XT\n\
  \t1681  Rembrandt [Radeon 680M]\n\
  10de  NVIDIA Corporation\n\
  \t1681  Not an AMD card\n\
  \t46a6  Not an Intel card\n";

#[test]
fn a_gpu_is_named_by_its_driver_or_pci_ids_and_its_temperature_read_while_awake() {
  let dir = TempDir::new();
  write(dir.path(), "proc/sys/kernel/osrelease", "6.18.2-test\n");
  write(dir.path(), "root/usr/share/hwdata/pci.ids", PCI_IDS);
  card(&dir, "card0", "0000:01:00.0", "0x10de", "0x2208", "active");
  write(
    dir.path(),
    "proc/driver/nvidia/gpus/0000:01:00.0/information",
    "Model: \t\t NVIDIA GeForce RTX 3080 Ti\nIRQ:   140\n",
  );
  card(&dir, "card1", "0000:03:00.0", "0x1002", "0x73bf", "active");
  write(
    dir.path(),
    "sys/devices/pci0000:00/0000:03:00.0/hwmon/hwmon4/temp1_input",
    "47000\n",
  );
  card(
    &dir,
    "card2",
    "0000:05:00.0",
    "0x1002",
    "0x1681",
    "suspended",
  );
  write(
    dir.path(),
    "sys/devices/pci0000:00/0000:05:00.0/hwmon/hwmon5/temp1_input",
    "asleep\n",
  );
  card(&dir, "card3", "0000:07:00.0", "0x1002", "0x7480", "active");
  write(
    dir.path(),
    "sys/devices/pci0000:00/0000:07:00.0/product_name",
    "AMD Radeon RX 7600\n",
  );
  card(&dir, "card4", "0000:09:00.0", "0x8086", "0x46a6", "active");
  // The same chip number under another vendor.
  card(&dir, "card5", "0000:0b:00.0", "0x10de", "0x1681", "active");
  let mut sampler = sampler(&dir);
  let logs = capture_logs(|| {
    let gpus = sampler.sample_gpus();
    let models: Vec<_> = gpus.iter().map(|gpu| gpu.model.as_deref()).collect();
    assert_eq!(
      models,
      [
        Some("NVIDIA GeForce RTX 3080 Ti"),
        Some("Navi 21 [Radeon RX 6800/6800 XT / 6900 XT]"),
        Some("Rembrandt [Radeon 680M]"),
        Some("AMD Radeon RX 7600"),
        None,
        Some("Not an AMD card"),
      ]
    );
    let temperatures: Vec<_> = gpus.iter().map(|gpu| gpu.temperature).collect();
    assert_eq!(temperatures, [None, Some(47.0), None, None, None, None]);
  });
  assert!(!logs.contains("asleep"), "{logs}");
}

#[test]
fn old_kernels_only_read_gpu_load_when_runtime_suspend_is_disabled() {
  let dir = TempDir::new();
  write(dir.path(), "proc/sys/kernel/osrelease", "6.12.14-test\n");
  let device = dir.path().join("sys/class/drm/card0/device");
  write(&device, "power/runtime_status", "active\n");
  write(&device, "power/control", "auto\n");
  write(&device, "gpu_busy_percent", "50\n");
  write(&device, "mem_info_vram_used", "1024\n");
  let mut sampler = sampler(&dir);
  let gpus = sampler.sample_gpus();
  assert_eq!(gpus[0].load, None);
  assert_eq!(gpus[0].vram_used, Some(1024));
  write(&device, "power/control", "on\n");
  assert_eq!(sampler.sample_gpus()[0].load, Some(0.5));
}

#[test]
fn temperatures_are_named_by_chip_and_label_or_number() {
  let dir = TempDir::new();
  let sys = dir.path().join("sys/class/hwmon");
  write(&sys, "hwmon10/name", "late\n");
  write(&sys, "hwmon10/temp1_input", "20000\n");
  write(&sys, "hwmon2/name", "coretemp\n");
  write(&sys, "hwmon2/temp10_input", "51500\n");
  write(&sys, "hwmon2/temp10_label", "Core 8\n");
  write(&sys, "hwmon2/temp2_input", "-1000\n");
  write(&sys, "hwmon2/temp2_label", "Core 0\n");
  write(&sys, "hwmon2/fan1_input", "1200\n");
  write(&sys, "hwmon3/name", "acpitz\n");
  write(&sys, "hwmon3/temp1_input", "45000\n");
  write(&sys, "hwmon4/temp1_input", "30000\n");
  write(&sys, "not-hwmon/temp1_input", "1\n");
  let temperature = |name: &str, celsius: f32| Temperature {
    name: name.to_owned(),
    celsius,
  };
  assert_eq!(
    sampler(&dir).sample().temperatures,
    [
      temperature("coretemp Core 0", -1.0),
      temperature("coretemp Core 8", 51.5),
      temperature("acpitz temp1", 45.0),
      temperature("hwmon4 temp1", 30.0),
      temperature("late temp1", 20.0),
    ]
  );
}

#[test]
fn cpu_temp_is_the_cpus_own_sensor_whatever_the_chip() {
  let temperatures = |names: &[&str]| -> Vec<Temperature> {
    let celsius = (1..).map(|n| n as f32);
    let pairs = names.iter().zip(celsius);
    pairs
      .map(|(name, celsius)| Temperature {
        name: (*name).to_owned(),
        celsius,
      })
      .collect()
  };
  let cases: &[(&[&str], Option<f32>)] = &[
    (&["coretemp Core 0", "coretemp Package id 0"], Some(2.0)),
    (
      &["nvme Composite", "k10temp Tctl", "k10temp Tccd1"],
      Some(2.0),
    ),
    // Tctl may carry an offset; Tdie, where given, doesn't.
    (&["k10temp Tctl", "k10temp Tdie"], Some(2.0)),
    (&["zenpower Tdie", "zenpower Tctl"], Some(1.0)),
    (&["cpu_thermal temp1", "gpu_thermal temp1"], Some(1.0)),
    (&["acpitz temp1", "nvme Composite", "amdgpu edge"], None),
  ];
  for (names, expected) in cases {
    assert_eq!(cpu_temp(&temperatures(names)), *expected, "{names:?}");
  }
}

#[test]
fn a_sample_says_it_arrived_and_carries_the_cpu_temperature() {
  let dir = TempDir::new();
  let sys = dir.path().join("sys/class/hwmon");
  write(
    &sys,
    "hwmon1/name",
    "k10temp
",
  );
  write(
    &sys,
    "hwmon1/temp1_input",
    "61250
",
  );
  write(
    &sys,
    "hwmon1/temp1_label",
    "Tctl
",
  );
  assert!(!SystemStats::default().sampled);
  let stats = sampler(&dir).sample();
  assert!(stats.sampled);
  assert_eq!(stats.cpu_temp, Some(61.25));
}

#[test]
fn bad_lines_are_skipped_and_logged_once() {
  let dir = TempDir::new();
  let proc = dir.path().join("proc");
  let stat = "cpu  10 0 10 80\ncpu0 x 0 10 80\ncpu1 1 2\ncpuX 1 2 3 4\ncpu2 10 0 10 80\n";
  write(&proc, "stat", stat);
  write(
    &proc,
    "meminfo",
    "MemTotal: lots kB\nMemAvailable: 5 MB\nSwapTotal: 7 kB\n",
  );
  write(
    &dir.path().join("sys/class/hwmon"),
    "hwmon0/temp1_input",
    "hot\n",
  );
  let mut sampler = sampler(&dir);
  let logs = capture_logs(|| {
    for _ in 0..2 {
      let stats = sampler.sample();
      assert_eq!(stats.cpus.len(), 1);
      assert_eq!((stats.memory_total, stats.swap_total), (0, 7 * 1024));
      assert!(stats.temperatures.is_empty());
    }
  });
  for problem in ["CPU line", "meminfo line", "doesn't hold a temperature"] {
    assert_eq!(logs.matches(problem).count(), 1, "{problem}: {logs}");
  }
}

#[test]
fn cpus_and_temperatures_are_capped() {
  let dir = TempDir::new();
  let mut stat = String::from("cpu 1 0 1 1\n");
  for n in 0..300 {
    stat += &format!("cpu{n} 1 0 1 1\n");
  }
  write(&dir.path().join("proc"), "stat", &stat);
  let sys = dir.path().join("sys/class/hwmon");
  for n in 0..70 {
    write(&sys, &format!("hwmon0/temp{n}_input"), "1000");
  }
  let mut sampler = sampler(&dir);
  let logs = capture_logs(|| {
    for _ in 0..2 {
      let stats = sampler.sample();
      assert_eq!((stats.cpus.len(), stats.temperatures.len()), (256, 64));
    }
  });
  assert_eq!(logs.matches("over 256 CPUs").count(), 1, "{logs}");
  assert_eq!(logs.matches("over 64 temperatures").count(), 1, "{logs}");
}

#[test]
fn a_file_is_read_up_to_64_kib() {
  let dir = TempDir::new();
  let filler = "x".repeat(70 * 1024);
  write(
    &dir.path().join("proc"),
    "meminfo",
    &format!("{filler}\nMemTotal: 1 kB\n"),
  );
  assert_eq!(sampler(&dir).sample().memory_total, 0);
}

/// A `/proc/self/mountinfo` line for a mount of `source` at `at`.
fn mount(dev: &str, at: &Path, filesystem: &str, source: &str) -> String {
  let at = at.display().to_string().replace(' ', "\\040");
  format!("36 25 {dev} / {at} rw,relatime shared:1 - {filesystem} {source} rw\n")
}

#[test]
fn disks_are_block_devices_once_each_at_their_shortest_mount_point() {
  let dir = TempDir::new();
  let root = dir.path().join("root");
  let spaced = dir.path().join("my disk");
  for at in [root.join("home"), dir.path().join("efi"), spaced.clone()] {
    std::fs::create_dir_all(at).unwrap();
  }
  let text = [
    // Two btrfs subvolumes of one volume, the deeper one first.
    mount("0:27", &root.join("home"), "btrfs", "/dev/nvme0n1p2"),
    mount("0:27", &root, "btrfs", "/dev/nvme0n1p2"),
    mount("259:1", &dir.path().join("efi"), "vfat", "/dev/nvme0n1p1"),
    mount("8:17", &spaced, "ext4", "/dev/sdb1"),
    mount("0:22", dir.path(), "proc", "proc"),
    mount("0:23", dir.path(), "tmpfs", "tmpfs"),
    mount("0:24", dir.path(), "overlay", "overlay"),
    mount("7:0", dir.path(), "squashfs", "/dev/loop0"),
    mount("0:50", dir.path(), "nfs4", "server:/export"),
    String::from("junk line\n"),
  ]
  .concat();
  write(dir.path(), "proc/self/mountinfo", &text);
  let disks = sampler(&dir).sample().disks;
  let listed: Vec<_> = disks
    .iter()
    .map(|disk| {
      (
        disk.mount_point.as_str(),
        disk.device.as_str(),
        disk.filesystem.as_str(),
      )
    })
    .collect();
  let (efi, spaced, root) = (
    dir.path().join("efi").display().to_string(),
    spaced.display().to_string(),
    root.display().to_string(),
  );
  assert_eq!(
    listed,
    [
      (efi.as_str(), "/dev/nvme0n1p1", "vfat"),
      (spaced.as_str(), "/dev/sdb1", "ext4"),
      (root.as_str(), "/dev/nvme0n1p2", "btrfs"),
    ]
  );
  let fs = rustix::fs::statvfs(dir.path()).unwrap();
  let disk = &disks[0];
  assert_eq!(disk.total, fs.f_blocks * fs.f_frsize);
  assert!(disk.available <= disk.free && disk.free <= disk.total && disk.total > 0);
}

#[test]
fn an_unreadable_mount_is_skipped_and_logged_once() {
  let dir = TempDir::new();
  let text = mount("8:1", &dir.path().join("gone"), "ext4", "/dev/sda1")
    + &mount("8:2", dir.path(), "ext4", "/dev/sda2");
  write(dir.path(), "proc/self/mountinfo", &text);
  let mut sampler = sampler(&dir);
  let logs = capture_logs(|| {
    for _ in 0..2 {
      let disks = sampler.sample().disks;
      assert_eq!(disks.len(), 1);
      assert_eq!(disks[0].device, "/dev/sda2");
    }
  });
  assert_eq!(logs.matches("gone").count(), 1, "{logs}");
}

#[test]
fn disks_are_capped_and_a_cut_mountinfo_line_is_dropped() {
  let dir = TempDir::new();
  let mut text = String::new();
  for n in 0..70 {
    text += &mount(
      &format!("8:{n}"),
      dir.path(),
      "ext4",
      &format!("/dev/sd{n}"),
    );
  }
  let mut sampler = sampler(&dir);
  write(dir.path(), "proc/self/mountinfo", &text);
  let logs = capture_logs(|| assert_eq!(sampler.sample().disks.len(), 64));
  assert_eq!(logs.matches("over 64 disks").count(), 1, "{logs}");

  // The 64 KiB read ends inside the last line's source.
  let last = mount("9:9", dir.path(), "ext4", "/dev/sdz9");
  let cut = last.find("/dev/sd").unwrap() + "/dev/sd".len();
  let filler = mount("0:1", dir.path(), "proc", "proc");
  let room = 64 * 1024 - cut;
  let mut text = filler.repeat((room - 1) / filler.len());
  text += &" ".repeat(room - text.len() - 1);
  text += "\n";
  text += &last;
  write(dir.path(), "proc/self/mountinfo", &text);
  assert!(sampler.sample().disks.is_empty());
}

fn fake(dir: &TempDir) -> Config {
  let proc = dir.path().join("proc");
  write(
    &proc,
    "stat",
    &stat([1, 0, 1, 0], [1, 0, 1, 0], [0, 0, 0, 0]),
  );
  write(&proc, "meminfo", "MemTotal: 2 kB\n");
  Config {
    proc,
    sys: dir.path().join("sys"),
    ..offline()
  }
}

fn run(shell: &mut Harness, ms: u64) -> usize {
  shell.run_until(Instant::now() + Duration::from_millis(ms))
}

fn requests(shell: &Harness) -> usize {
  let service = shell.cx.service::<Service>().expect("the stats service");
  service.requests.get()
}

fn slow(dir: &TempDir, delay: Duration) -> Config {
  Config {
    stats_delay: delay,
    ..fake(dir)
  }
}

#[test]
fn stats_are_sampled_at_once_then_every_period_until_the_context_goes() {
  let dir = TempDir::new();
  let mut shell = Harness::new(fake(&dir));
  let nodes = Runtime::current().node_count();
  let child = shell.cx.child();
  let stats = child.system_stats(Duration::from_millis(300));
  assert_eq!(stats.get_untracked(), SystemStats::default());
  run(&mut shell, 100);
  assert_eq!(stats.get_untracked().memory_total, 2048);
  write(&dir.path().join("proc"), "meminfo", "MemTotal: 3 kB\n");
  // The tick, its answer and the run's deadline.
  assert_eq!(run(&mut shell, 300), 3);
  assert_eq!(stats.get_untracked().memory_total, 3072);

  child.owner().dispose();
  Runtime::current().flush();
  assert_eq!(Runtime::current().node_count(), nodes);
  assert_eq!(run(&mut shell, 700), 1);
}

#[test]
fn a_slow_sensor_never_holds_up_the_loop() {
  let dir = TempDir::new();
  let mut shell = Harness::new(slow(&dir, Duration::from_millis(300)));
  // A loop timer every 20 ms, to see how long the loop is ever held.
  let ticks: Rc<RefCell<Vec<Instant>>> = Rc::default();
  let seen = Rc::clone(&ticks);
  let step = Duration::from_millis(20);
  shell
    .event_loop
    .handle()
    .insert_source(Timer::from_duration(step), move |_, _, ()| {
      seen.borrow_mut().push(Instant::now());
      TimeoutAction::ToDuration(step)
    })
    .expect("a timer");
  let asked = Instant::now();
  let stats = shell.cx.system_stats(Duration::from_millis(250));
  assert!(
    asked.elapsed() < Duration::from_millis(100),
    "{:?}",
    asked.elapsed()
  );
  assert_eq!(stats.get_untracked(), SystemStats::default());
  run(&mut shell, 1000);
  assert_eq!(stats.get_untracked().memory_total, 2048);
  let ticks = ticks.borrow();
  let longest = ticks
    .windows(2)
    .map(|pair| pair[1] - pair[0])
    .max()
    .expect("ticks");
  assert!(
    longest < Duration::from_millis(200),
    "the loop was held {longest:?}"
  );
}

#[test]
fn a_panic_while_reading_gives_an_empty_sample_and_the_next_reads() {
  let dir = TempDir::new();
  let config = Config {
    stats_panic: true,
    ..fake(&dir)
  };
  let mut shell = Harness::new(config);
  let stats = shell.cx.system_stats(Duration::from_millis(250));
  run(&mut shell, 100);
  assert_eq!(stats.get_untracked(), SystemStats::default());
  assert_eq!(requests(&shell), 1);
  run(&mut shell, 300);
  assert_eq!(stats.get_untracked().memory_total, 2048);
}

#[test]
fn a_tick_while_a_read_runs_is_skipped() {
  let dir = TempDir::new();
  let mut shell = Harness::new(slow(&dir, Duration::from_millis(600)));
  let _stats = shell.cx.system_stats(Duration::from_millis(250));
  // Asked at once and at the first tick after the answer, near 750 ms;
  // the ticks at 250, 500, 1000 and 1250 ms find a read running.
  run(&mut shell, 1300);
  assert_eq!(requests(&shell), 2);
}

#[test]
fn the_thread_ends_with_the_last_context_showing_stats() {
  let dir = TempDir::new();
  let mut shell = Harness::new(slow(&dir, Duration::from_millis(200)));
  let (first, second) = (shell.cx.child(), shell.cx.child());
  let _a = first.system_stats(Duration::from_millis(250));
  let _b = second.system_stats(Duration::from_millis(250));
  run(&mut shell, 50);
  let service = shell.cx.service::<Service>().expect("the stats service");
  first.owner().dispose();
  assert!(service.worker.borrow().is_some());
  // Gone while a read runs: the thread ends once the read does.
  second.owner().dispose();
  assert!(service.worker.borrow().is_none());
  let thread = service.ended.take().expect("the stopped thread");
  let give_up = Instant::now() + Duration::from_secs(2);
  while !thread.is_finished() {
    assert!(Instant::now() < give_up, "the stats' thread still runs");
    std::thread::sleep(Duration::from_millis(10));
  }
  assert_eq!(run(&mut shell, 500), 1);
}

#[test]
fn gpu_stats_sample_only_the_cards_until_their_context_goes() {
  let dir = TempDir::new();
  write(dir.path(), "proc/sys/kernel/osrelease", "6.18.2-test\n");
  card(&dir, "card0", "0000:03:00.0", "0x1002", "0x73bf", "active");
  write(
    dir.path(),
    "sys/devices/pci0000:00/0000:03:00.0/mem_info_vram_used",
    "1024\n",
  );
  let mut shell = Harness::new(fake(&dir));
  let nodes = Runtime::current().node_count();
  let child = shell.cx.child();
  let gpus = child.gpu_stats(Duration::from_millis(300));
  assert!(gpus.get_untracked().is_empty());
  run(&mut shell, 100);
  assert_eq!(gpus.get_untracked()[0].vram_used, Some(1024));
  write(
    dir.path(),
    "sys/devices/pci0000:00/0000:03:00.0/mem_info_vram_used",
    "2048\n",
  );
  // The tick, its answer and the run's deadline.
  assert_eq!(run(&mut shell, 300), 3);
  assert_eq!(gpus.get_untracked()[0].vram_used, Some(2048));

  child.owner().dispose();
  Runtime::current().flush();
  assert_eq!(Runtime::current().node_count(), nodes);
  assert_eq!(run(&mut shell, 700), 1);
}

/// A stand-in `nvidia-smi` in `dir` that notes its arguments and process
/// id, then prints one GPU's readings every 50 ms, as `-lms` does.
fn fake_nvidia_smi(dir: &TempDir, line: &str) -> std::path::PathBuf {
  let program = dir.path().join("nvidia-smi");
  let notes = dir.path().display();
  crate::testing::write_program(
    &program,
    &format!(
      "#!/bin/sh\necho \"$@\" > {notes}/args\necho $$ > {notes}/pid\n\
       while :; do echo '{line}' || exit; sleep 0.05; done\n"
    ),
  );
  program
}

fn nvidia_card(dir: &TempDir) {
  card(dir, "card0", "0000:01:00.0", "0x10de", "0x2208", "active");
  write(
    dir.path(),
    "proc/driver/nvidia/gpus/0000:01:00.0/information",
    "Model: \t\t NVIDIA GeForce RTX 3080 Ti\n",
  );
}

#[test]
fn nvidia_readings_come_from_one_nvidia_smi_while_gpu_stats_live() {
  let dir = TempDir::new();
  nvidia_card(&dir);
  // NVIDIA's 2026 driver gives the temperature in hundredths.
  let line = "00000000:01:00.0, NVIDIA GeForce RTX 3080 Ti, 7, 1234, 12288, 45.69";
  let config = Config {
    nvidia_smi: fake_nvidia_smi(&dir, line),
    ..fake(&dir)
  };
  let mut shell = Harness::new(config);
  let (first, second) = (shell.cx.child(), shell.cx.child());
  let gpus = first.gpu_stats(Duration::from_millis(300));
  let _also = second.gpu_stats(Duration::from_millis(250));
  let read = || {
    gpus
      .get_untracked()
      .first()
      .and_then(|gpu| gpu.load)
      .is_some()
  };
  shell.retry_until("nvidia-smi's readings", read, |_| {});
  let gpu = gpus.get_untracked()[0].clone();
  assert_eq!(gpu.model.as_deref(), Some("NVIDIA GeForce RTX 3080 Ti"));
  assert_eq!(gpu.load, Some(0.07));
  assert_eq!(gpu.vram_used, Some(1234 << 20));
  assert_eq!(gpu.vram_total, Some(12288 << 20));
  assert_eq!(gpu.temperature, Some(45.69));
  let args = std::fs::read_to_string(dir.path().join("args")).unwrap();
  assert_eq!(
    args.trim(),
    "--query-gpu=pci.bus_id,name,utilization.gpu,memory.used,memory.total,temperature.gpu \
     --format=csv,noheader,nounits -lms 300",
    "one child, at the first's period"
  );
  let pid: i32 = std::fs::read_to_string(dir.path().join("pid"))
    .unwrap()
    .trim()
    .parse()
    .unwrap();
  let pid = rustix::process::Pid::from_raw(pid).unwrap();

  first.owner().dispose();
  run(&mut shell, 100);
  assert!(
    rustix::process::test_kill_process(pid).is_ok(),
    "one still lives"
  );
  second.owner().dispose();
  let gone = || rustix::process::test_kill_process(pid).is_err();
  shell.retry_until("nvidia-smi stopped and reaped", gone, |_| {});
  assert_eq!(run(&mut shell, 500), 1, "nothing wakes once it is gone");
}

#[test]
fn without_nvidias_driver_no_nvidia_smi_runs() {
  let dir = TempDir::new();
  card(&dir, "card0", "0000:03:00.0", "0x1002", "0x73bf", "active");
  let config = Config {
    nvidia_smi: fake_nvidia_smi(&dir, "x"),
    ..fake(&dir)
  };
  let mut shell = Harness::new(config);
  let gpus = shell.cx.gpu_stats(Duration::from_millis(250));
  run(&mut shell, 400);
  assert_eq!(gpus.get_untracked().len(), 1);
  assert!(!dir.path().join("args").exists());
}

#[test]
fn the_first_nvidia_reading_shows_once_nvidia_smi_prints_it() {
  let dir = TempDir::new();
  nvidia_card(&dir);
  let line = "00000000:01:00.0, NVIDIA GeForce RTX 3080 Ti, 7, 1234, 12288, 45";
  let config = Config {
    nvidia_smi: fake_nvidia_smi(&dir, line),
    ..fake(&dir)
  };
  let mut shell = Harness::new(config);
  // Far longer than `retry_until` waits, so only nvidia-smi's line can bring it.
  let gpus = shell.cx.gpu_stats(Duration::from_secs(60));
  let read = || {
    gpus
      .get_untracked()
      .first()
      .and_then(|gpu| gpu.load)
      .is_some()
  };
  shell.retry_until("the first reading", read, |_| {});
  let asked = requests(&shell);
  // It prints every 50 ms, yet only the run's deadline wakes the loop.
  assert_eq!(run(&mut shell, 500), 1, "later lines wait for the period");
  assert_eq!(requests(&shell), asked);
}

#[test]
fn nvidia_smi_lines_are_read_whole_and_bad_ones_skipped() {
  use std::io::Write;

  let dir = TempDir::new();
  nvidia_card(&dir);
  let (out, mut theirs) = std::io::pipe().unwrap();
  rustix::io::ioctl_fionbio(&out, true).unwrap();
  let mut sampler = sampler(&dir);
  sampler.nvidia = Some(Arc::new(Mutex::new(NvidiaSmi {
    out,
    partial: Vec::new(),
    gpus: HashMap::new(),
  })));
  let logs = capture_logs(|| {
    // Half a line waits for the rest; `[N/A]` is no reading.
    theirs
      .write_all(b"bad line\n00000000:01:00.0, NVIDIA GeForce RTX 3080 Ti, [N/A], 1, 2, 4")
      .unwrap();
    assert_eq!(sampler.sample_gpus()[0].temperature, None);
    theirs.write_all(b"0\nworse\n").unwrap();
    let gpu = &sampler.sample_gpus()[0];
    assert_eq!(
      (gpu.load, gpu.vram_used, gpu.temperature),
      (None, Some(1 << 20), Some(40.0))
    );
    // Once it ends, what it said last goes. Another test's child may hold
    // the pipe open until it execs.
    drop(theirs);
    let give_up = Instant::now() + Duration::from_secs(5);
    while sampler.sample_gpus()[0].vram_used.is_some() {
      assert!(Instant::now() < give_up, "the end never came");
      std::thread::sleep(Duration::from_millis(10));
    }
  });
  assert_eq!(logs.matches("doesn't parse").count(), 1, "{logs}");
}

#[test]
fn a_long_backlog_of_nvidia_smi_lines_keeps_the_last() {
  use std::io::Write;

  let dir = TempDir::new();
  nvidia_card(&dir);
  let (out, mut theirs) = std::io::pipe().unwrap();
  rustix::io::ioctl_fionbio(&out, true).unwrap();
  let mut sampler = sampler(&dir);
  sampler.nvidia = Some(Arc::new(Mutex::new(NvidiaSmi {
    out,
    partial: Vec::new(),
    gpus: HashMap::new(),
  })));
  // Over twice a pipe's 64 KiB, so a read can't take it in one go.
  let writer = std::thread::spawn(move || {
    let old = "00000000:01:00.0, NVIDIA GeForce RTX 3080 Ti, 1, 1, 2, 40\n";
    for _ in 0..3000 {
      theirs.write_all(old.as_bytes()).unwrap();
    }
    let new = "00000000:01:00.0, NVIDIA GeForce RTX 3080 Ti, 1, 9, 2, 40\n";
    theirs.write_all(new.as_bytes()).unwrap();
    theirs
  });
  let logs = capture_logs(|| {
    let give_up = Instant::now() + Duration::from_secs(5);
    while sampler.sample_gpus()[0].vram_used != Some(9 << 20) {
      assert!(Instant::now() < give_up, "the last line never came");
    }
  });
  drop(writer.join().unwrap());
  assert!(!logs.contains("nvidia-smi"), "{logs}");
}

#[test]
fn a_missing_nvidia_smi_is_logged_and_the_rest_still_reads() {
  let dir = TempDir::new();
  nvidia_card(&dir);
  let config = Config {
    nvidia_smi: dir.path().join("no-such-nvidia-smi"),
    ..fake(&dir)
  };
  let mut shell = Harness::new(config);
  let logs = capture_logs(|| {
    let gpus = shell.cx.gpu_stats(Duration::from_millis(250));
    run(&mut shell, 300);
    assert_eq!(
      gpus.get_untracked()[0].model.as_deref(),
      Some("NVIDIA GeForce RTX 3080 Ti")
    );
  });
  assert!(logs.contains("nvidia-smi"), "{logs}");
}

#[test]
fn a_period_under_250_ms_is_250_ms() {
  let dir = TempDir::new();
  let mut shell = Harness::new(fake(&dir));
  let _stats = shell.cx.system_stats(Duration::from_millis(1));
  // At once, then at 250, 500 and 750 ms.
  run(&mut shell, 900);
  let asked = requests(&shell);
  assert!((3..=4).contains(&asked), "{asked} samples");
}

#[test]
fn a_huge_period_is_the_longest_a_timer_takes() {
  let dir = TempDir::new();
  let mut shell = Harness::new(fake(&dir));
  let stats = shell.cx.system_stats(Duration::MAX);
  run(&mut shell, 100);
  assert_eq!(stats.get_untracked().memory_total, 2048);
  assert_eq!(requests(&shell), 1);
}

#[test]
fn cpus_are_matched_by_number_when_one_goes_offline() {
  let dir = TempDir::new();
  let proc = dir.path().join("proc");
  let line = |label: &str, busy: u64, idle: u64| format!("{label} {busy} 0 0 {idle}\n");
  write(
    &proc,
    "stat",
    &(line("cpu ", 0, 0) + &line("cpu0", 0, 100) + &line("cpu1", 0, 100) + &line("cpu2", 100, 0)),
  );
  let mut sampler = sampler(&dir);
  sampler.sample();
  // cpu1 went offline: cpu2 is compared with cpu2, not cpu1.
  write(
    &proc,
    "stat",
    &(line("cpu ", 0, 0) + &line("cpu0", 0, 200) + &line("cpu2", 200, 0)),
  );
  assert_eq!(sampler.sample().cpus, [0.0, 1.0]);
  // Back online, it starts from 0.
  write(
    &proc,
    "stat",
    &(line("cpu ", 0, 0) + &line("cpu0", 0, 300) + &line("cpu1", 50, 150) + &line("cpu2", 300, 0)),
  );
  assert_eq!(sampler.sample().cpus, [0.0, 0.0, 1.0]);
}

#[test]
fn hot_added_and_removed_sensors_are_seen_without_rereading_unchanged_labels() {
  let dir = TempDir::new();
  let sys = dir.path().join("sys/class/hwmon");
  write(&sys, "hwmon0/name", "first\n");
  write(&sys, "hwmon0/temp1_input", "1000\n");
  let mut sampler = sampler(&dir);
  let named = |sampler: &mut Sampler| -> Vec<String> {
    let stats = sampler.sample();
    stats.temperatures.into_iter().map(|t| t.name).collect()
  };
  assert_eq!(named(&mut sampler), ["first temp1"]);
  // Unchanged sensor keeps its cached label; hot-added chip and sensor appear at once.
  write(&sys, "hwmon0/temp1_label", "renamed\n");
  write(&sys, "hwmon0/temp2_label", "Added\n");
  write(&sys, "hwmon0/temp2_input", "1500\n");
  write(&sys, "hwmon1/temp1_input", "2000\n");
  assert_eq!(
    named(&mut sampler),
    ["first temp1", "first Added", "hwmon1 temp1"]
  );
  // A driver unloaded: its chip disappears on the next sample.
  std::fs::remove_dir_all(sys.join("hwmon0")).unwrap();
  assert_eq!(named(&mut sampler), ["hwmon1 temp1"]);
}

#[test]
fn a_sleeping_chip_isnt_read() {
  let dir = TempDir::new();
  let sys = dir.path().join("sys/class/hwmon");
  write(&sys, "hwmon0/name", "amdgpu\n");
  write(&sys, "hwmon0/device/power/runtime_status", "suspended\n");
  // Not a reading: it would be logged if read.
  write(&sys, "hwmon0/temp1_input", "asleep\n");
  write(&sys, "hwmon1/name", "coretemp\n");
  write(&sys, "hwmon1/temp1_input", "40000\n");
  let mut sampler = sampler(&dir);
  let logs = capture_logs(|| {
    let names: Vec<_> = sampler
      .sample()
      .temperatures
      .into_iter()
      .map(|t| t.name)
      .collect();
    assert_eq!(names, ["coretemp temp1"]);
  });
  assert!(!logs.contains("temp1_input"), "{logs}");
  write(&sys, "hwmon0/device/power/runtime_status", "active\n");
  write(&sys, "hwmon0/temp1_input", "50000\n");
  assert_eq!(sampler.sample().temperatures.len(), 2);
}

#[test]
fn each_unreadable_file_is_logged_once() {
  let dir = TempDir::new();
  std::fs::create_dir_all(dir.path().join("sys/class/hwmon")).unwrap();
  let mut sampler = sampler(&dir);
  let logs = capture_logs(|| {
    sampler.sample();
    sampler.sample();
  });
  assert_eq!(logs.matches("can't read").count(), 2, "{logs}");
  assert!(
    logs.contains("proc/stat") && logs.contains("proc/meminfo"),
    "{logs}"
  );
}

fn panel_scope(
  cx: &crabshell_ui::Cx,
) -> (
  crabshell_ui::Cx,
  crabshell_ui::Window,
  crabshell_reactive::Signal<bool>,
) {
  let scope = cx.counting_windows();
  let window = crabshell_ui::Window::new(
    &scope,
    crabshell_ui::PanelWindow::new(&crabshell_ui::Output::new("DP-1")),
  );
  let shown = window.shown_signal().expect("every panel has one");
  (scope, window, shown)
}

#[test]
fn system_stats_pauses_while_off_screen_and_resumes_when_shown() {
  let dir = TempDir::new();
  let mut shell = Harness::new(fake(&dir));
  let nodes = Runtime::current().node_count();
  let service = shell.cx.service::<Service>().expect("the stats service");

  {
    let (scope, _window, shown) = panel_scope(&shell.cx);
    let stats = scope.system_stats(Duration::from_millis(250));
    Runtime::current().flush();

    // Off screen: no timer, no worker, no samples, zero wakeups.
    assert_eq!(run(&mut shell, 400), 1, "off-screen stats wake nothing");
    assert_eq!(requests(&shell), 0);
    assert!(!stats.get_untracked().sampled);
    assert!(service.worker.borrow().is_none());

    // Shown: samples immediately and ticks on its period.
    shown.set(true);
    Runtime::current().flush();
    shell.wait_until("first sample arrived", || {
      stats.get_untracked().memory_total == 2048
    });
    write(&dir.path().join("proc"), "meminfo", "MemTotal: 3 kB\n");
    shell.wait_until("periodic sample arrived", || {
      stats.get_untracked().memory_total == 3072
    });

    // Hidden again: stops timer and worker, wakes nothing.
    shown.set(false);
    Runtime::current().flush();
    assert!(service.worker.borrow().is_none());
    let paused_requests = requests(&shell);
    assert_eq!(run(&mut shell, 500), 1, "hidden stats wake nothing");
    assert_eq!(requests(&shell), paused_requests);

    // Resumed: samples immediately with updated values.
    write(&dir.path().join("proc"), "meminfo", "MemTotal: 4 kB\n");
    shown.set(true);
    Runtime::current().flush();
    shell.wait_until("resumed sample arrived", || {
      stats.get_untracked().memory_total == 4096
    });

    scope.owner().dispose();
    Runtime::current().flush();
  }
  assert_eq!(Runtime::current().node_count(), nodes);
  assert_eq!(run(&mut shell, 400), 1);
}

#[test]
fn system_stats_pausing_mid_read_keeps_sampler_for_resume_and_stops_worker() {
  let dir = TempDir::new();
  let mut shell = Harness::new(slow(&dir, Duration::from_millis(200)));
  let service = shell.cx.service::<Service>().expect("the stats service");
  let (scope, _window, shown) = panel_scope(&shell.cx);
  let stats = scope.system_stats(Duration::from_millis(250));
  Runtime::current().flush();

  // Kick off a slow read, then hide the panel before the read completes.
  shown.set(true);
  Runtime::current().flush();
  run(&mut shell, 50);
  assert_eq!(requests(&shell), 1);

  shown.set(false);
  Runtime::current().flush();
  // Once the in-flight read returns, the worker stops and nothing else wakes.
  shell.wait_until("worker stops after in-flight read", || {
    service.worker.borrow().is_none()
  });
  let paused_requests = requests(&shell);
  assert_eq!(
    run(&mut shell, 400),
    1,
    "idle after in-flight read finishes"
  );
  assert_eq!(requests(&shell), paused_requests);

  // Showing again must still have its sampler and read fresh values.
  write(&dir.path().join("proc"), "meminfo", "MemTotal: 5 kB\n");
  shown.set(true);
  Runtime::current().flush();
  shell.wait_until("resumed sample after mid-read pause", || {
    stats.get_untracked().memory_total == 5120
  });
}

#[test]
fn rapid_hide_and_show_mid_read_drops_stale_sample_and_resamples_at_once() {
  let dir = TempDir::new();
  let mut shell = Harness::new(slow(&dir, Duration::from_millis(200)));
  let (scope, _window, shown) = panel_scope(&shell.cx);
  // Long period so only the immediate resample after the in-flight read can
  // deliver the updated reading within the wait.
  let stats = scope.system_stats(Duration::from_secs(60));
  let seen: Rc<RefCell<Vec<u64>>> = Rc::default();
  let seen_in = Rc::clone(&seen);
  scope.effect(move || {
    let mem = stats.get().memory_total;
    if mem != 0 {
      seen_in.borrow_mut().push(mem);
    }
  });
  Runtime::current().flush();

  // Start read #1 (2 kB), then rapidly hide and show before it returns.
  shown.set(true);
  Runtime::current().flush();
  run(&mut shell, 40);
  assert_eq!(requests(&shell), 1);

  shown.set(false);
  Runtime::current().flush();
  write(&dir.path().join("proc"), "meminfo", "MemTotal: 6 kB\n");
  shown.set(true);
  Runtime::current().flush();

  shell.wait_until("fresh post-resume sample arrived", || {
    stats.get_untracked().memory_total == 6144
  });
  Runtime::current().flush();
  assert_eq!(
    *seen.borrow(),
    [6144],
    "pre-hide 2 kB read must not be published after hide/show"
  );
  assert_eq!(requests(&shell), 2);
}

#[test]
fn gpu_stats_pauses_nvidia_smi_while_off_screen_and_resumes_when_shown() {
  let dir = TempDir::new();
  nvidia_card(&dir);
  let line = "00000000:01:00.0, NVIDIA GeForce RTX 3080 Ti, 7, 1234, 12288, 45";
  let config = Config {
    nvidia_smi: fake_nvidia_smi(&dir, line),
    ..fake(&dir)
  };
  let mut shell = Harness::new(config);
  let (scope, _window, shown) = panel_scope(&shell.cx);
  let gpus = scope.gpu_stats(Duration::from_millis(300));
  Runtime::current().flush();

  // Off screen: nvidia-smi is never spawned and nothing wakes.
  assert_eq!(
    run(&mut shell, 350),
    1,
    "off-screen gpu_stats wakes nothing"
  );
  assert!(!dir.path().join("args").exists());

  // Shown: nvidia-smi spawns and produces readings.
  shown.set(true);
  Runtime::current().flush();
  shell.wait_until("nvidia-smi readings arrived", || {
    gpus
      .get_untracked()
      .first()
      .and_then(|gpu| gpu.load)
      .is_some()
  });
  let first_pid: u32 = std::fs::read_to_string(dir.path().join("pid"))
    .unwrap()
    .trim()
    .parse()
    .unwrap();

  // Off screen: nvidia-smi is killed and reaped, and nothing wakes.
  shown.set(false);
  Runtime::current().flush();
  shell.wait_until("nvidia-smi stopped when off screen", || {
    !Path::new(&format!("/proc/{first_pid}")).exists()
  });
  assert_eq!(run(&mut shell, 400), 1, "hidden gpu_stats wakes nothing");

  // Shown again: a fresh nvidia-smi starts and delivers readings.
  let _ = std::fs::remove_file(dir.path().join("pid"));
  shown.set(true);
  Runtime::current().flush();
  shell.wait_until("fresh nvidia-smi started", || {
    dir.path().join("pid").exists()
  });
  let second_pid: u32 = std::fs::read_to_string(dir.path().join("pid"))
    .unwrap()
    .trim()
    .parse()
    .unwrap();
  assert_ne!(second_pid, first_pid);
}

#[test]
fn nvidia_smi_is_reaped_when_it_exits_on_its_own() {
  let dir = TempDir::new();
  nvidia_card(&dir);
  let exiting = dir.path().join("exiting-nvidia-smi");
  let notes = dir.path().display();
  crate::testing::write_program(
    &exiting,
    &format!("#!/bin/sh\necho $$ > {notes}/pid\nexit 1\n"),
  );
  let mut shell = Harness::new(Config {
    nvidia_smi: exiting,
    ..fake(&dir)
  });
  let _gpus = shell.cx.gpu_stats(Duration::from_secs(60));
  shell.wait_until("exiting nvidia-smi wrote pid", || {
    dir.path().join("pid").exists()
  });
  let pid: u32 = std::fs::read_to_string(dir.path().join("pid"))
    .unwrap()
    .trim()
    .parse()
    .unwrap();
  // `/proc/<pid>` stays while a child is a zombie; it disappears once reaped.
  let deadline = Instant::now() + Duration::from_secs(5);
  while Path::new(&format!("/proc/{pid}")).exists() {
    assert!(
      Instant::now() < deadline,
      "exited nvidia-smi stayed a zombie while gpu_stats lived"
    );
    run(&mut shell, 20);
  }
  assert_eq!(
    run(&mut shell, 300),
    1,
    "reaped nvidia-smi wakes nothing and does not restart"
  );
}

#[test]
fn stop_programs_stops_nvidia_smi() {
  let dir = TempDir::new();
  nvidia_card(&dir);
  let line = "00000000:01:00.0, NVIDIA GeForce RTX 3080 Ti, 7, 1234, 12288, 45";
  let mut shell = Harness::new(Config {
    nvidia_smi: fake_nvidia_smi(&dir, line),
    ..fake(&dir)
  });
  let _gpus = shell.cx.gpu_stats(Duration::from_secs(60));
  shell.wait_until("running nvidia-smi wrote pid", || {
    dir.path().join("pid").exists()
  });
  let pid: u32 = std::fs::read_to_string(dir.path().join("pid"))
    .unwrap()
    .trim()
    .parse()
    .unwrap();
  assert!(Path::new(&format!("/proc/{pid}")).exists());
  // `stop_programs` sends SIGTERM to the process group and schedules async
  // pidfd reaping (during actual shell exit the loop ends right after SIGTERM).
  crate::stop_programs(&shell.cx);
  let deadline = Instant::now() + Duration::from_secs(5);
  while Path::new(&format!("/proc/{pid}")).exists() {
    assert!(
      Instant::now() < deadline,
      "stop_programs did not stop nvidia-smi"
    );
    run(&mut shell, 20);
  }
}
