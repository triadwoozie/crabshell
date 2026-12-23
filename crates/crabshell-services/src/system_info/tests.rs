use std::path::Path;
use std::time::{Duration, Instant};

use crabshell_reactive::Runtime;

use super::{SystemInfo, desktop, face, gpus, is_laptop, os_release, packages, read};
use crate::testing::{Harness, TempDir, capture_logs, offline};
use crate::{Config, ServicesExt};

fn write(root: &Path, path: &str, text: &str) {
  let path = root.join(path);
  std::fs::create_dir_all(path.parent().unwrap()).unwrap();
  std::fs::write(path, text).unwrap();
}

fn mkdir(root: &Path, path: &str) {
  std::fs::create_dir_all(root.join(path)).unwrap();
}

#[test]
fn os_release_values_are_unquoted_and_unescaped() {
  let text = "# a comment\nNAME=Gentoo\nPRETTY_NAME=\"Debian \\\"13\\\" \\$x\"\nID='a\\b'\nbad line\nVERSION_ID = 13 \n";
  let fields = os_release(text);
  let get = |key: &str| {
    fields
      .iter()
      .find(|(k, _)| k == key)
      .map(|(_, v)| v.as_str())
  };
  assert_eq!(get("NAME"), Some("Gentoo"));
  assert_eq!(get("PRETTY_NAME"), Some("Debian \"13\" $x"));
  assert_eq!(get("ID"), Some("a\\b"));
  assert_eq!(get("VERSION_ID"), Some("13"));
  assert_eq!(fields.len(), 4);
}

#[test]
fn everything_is_read_from_its_file() {
  let dir = TempDir::new();
  let root = dir.path();
  write(
    root,
    "etc/os-release",
    "NAME=\"Arch Linux\"\nPRETTY_NAME=\"Arch Linux\"\nID=arch\n",
  );
  write(
    root,
    "proc/cpuinfo",
    "processor\t: 0\nmodel name\t: AMD Ryzen 7 7840U\nprocessor\t: 1\nmodel name\t: other\n",
  );
  write(
    root,
    "proc/meminfo",
    "MemTotal:       16318060 kB\nMemFree: 1 kB\n",
  );
  write(root, "proc/stat", "cpu 1 2 3\nintr 1 2\nbtime 1764800000\n");
  let info = read(root, None, &root.join("proc"), &root.join("sys"));
  assert_eq!(info.os_name, "Arch Linux");
  assert_eq!(info.os_id, "arch");
  assert_eq!(info.os_version_id, None);
  assert_eq!(info.cpu.as_deref(), Some("AMD Ryzen 7 7840U"));
  assert_eq!(info.memory_total, 16318060 * 1024);
  assert_eq!(info.boot_time.map(|t| t.as_second()), Some(1764800000));
  assert!(!info.kernel.is_empty());
  assert!(!info.hostname.is_empty());
  assert_eq!(info.packages, None);
}

#[test]
fn the_face_is_the_homes_then_accountsservices() {
  let dir = TempDir::new();
  let (root, home) = (dir.path(), dir.path().join("home/me"));
  mkdir(root, "home/me");
  assert_eq!(face(root, Some(&home), Some("me")), None, "none yet");
  write(root, "var/lib/AccountsService/icons/me", "png");
  let accounts = root.join("var/lib/AccountsService/icons/me");
  assert_eq!(face(root, Some(&home), Some("me")), Some(accounts.clone()));
  assert_eq!(
    face(root, Some(&home), Some("../icons/me")),
    None,
    "no path in a name"
  );
  assert_eq!(face(root, Some(&home), None), None);
  write(root, "home/me/.face.icon", "png");
  assert_eq!(
    face(root, Some(&home), Some("me")),
    Some(home.join(".face.icon"))
  );
  mkdir(root, "home/me/.face");
  assert_eq!(
    face(root, Some(&home), Some("me")),
    Some(home.join(".face.icon")),
    "a directory isn't a face"
  );
  std::fs::remove_dir(home.join(".face")).unwrap();
  write(root, "home/me/.face", "png");
  assert_eq!(
    face(root, Some(&home), Some("me")),
    Some(home.join(".face"))
  );
  assert_eq!(face(root, None, Some("me")), Some(accounts), "without HOME");
}

#[test]
fn the_desktop_is_the_current_one_else_the_sessions() {
  assert_eq!(
    desktop(Some("Hyprland".into()), Some("hyprland".into())).as_deref(),
    Some("Hyprland")
  );
  assert_eq!(
    desktop(Some("ubuntu:GNOME".into()), None).as_deref(),
    Some("ubuntu:GNOME")
  );
  assert_eq!(
    desktop(Some("".into()), Some("sway".into())).as_deref(),
    Some("sway")
  );
  assert_eq!(desktop(None, None), None);
  assert_eq!(
    desktop(Some("x".repeat(500)), None).map(|d| d.len()),
    Some(256),
    "capped"
  );
}

#[test]
fn a_missing_os_release_falls_back_then_defaults() {
  let dir = TempDir::new();
  let root = dir.path();
  let proc = root.join("proc");
  let info = read(root, None, &proc, &root.join("sys"));
  assert_eq!(
    (
      info.os_name.as_str(),
      info.os_pretty_name.as_str(),
      info.os_id.as_str()
    ),
    ("Linux", "Linux", "linux")
  );
  assert_eq!(
    (info.cpu, info.memory_total, info.boot_time),
    (None, 0, None)
  );
  write(root, "usr/lib/os-release", "ID=fedora\nVERSION_ID=43\n");
  let info = read(root, None, &proc, &root.join("sys"));
  assert_eq!(info.os_id, "fedora");
  assert_eq!(info.os_version_id.as_deref(), Some("43"));
}

#[test]
fn reads_are_capped() {
  let dir = TempDir::new();
  let root = dir.path();
  // A value past 64 KiB is never read, and a long one is cut to 256 bytes.
  let long = "é".repeat(200);
  let text = format!("NAME={long}\n{}\nID=late\n", "#".repeat(64 * 1024));
  write(root, "etc/os-release", &text);
  let info = read(root, None, &root.join("proc"), &root.join("sys"));
  assert_eq!(info.os_name.len(), 256);
  assert_eq!(info.os_id, "linux");
}

#[test]
fn each_package_manager_is_counted() {
  let dir = TempDir::new();
  let root = dir.path();
  assert_eq!(packages(root), None);

  write(
    root,
    "var/db/xbps/pkgdb-0.38.plist",
    "<dict>\n\t<string>installed</string>\n\t<string>installed</string>\n\t<string>half-unpacked</string>\n",
  );
  assert_eq!(packages(root), Some(2));

  write(
    root,
    "lib/apk/db/installed",
    "C:Q1x\nP:musl\nV:1\n\nC:Q1y\nP:busybox\n",
  );
  assert_eq!(packages(root), Some(2));

  mkdir(root, "var/db/pkg/sys-apps/portage-3.0");
  mkdir(root, "var/db/pkg/sys-apps/-MERGING-sed-4.9");
  mkdir(root, "var/db/pkg/dev-lang/rust-1.91");
  mkdir(root, "var/db/pkg/dev-lang/python-3.13");
  assert_eq!(packages(root), Some(3));

  write(
    root,
    "var/lib/dpkg/status",
    "Package: a\nStatus: install ok installed\n\nPackage: b\nStatus: deinstall ok config-files\n\nPackage: c\nStatus: install ok installed",
  );
  assert_eq!(packages(root), Some(2));

  mkdir(root, "var/lib/pacman/local/linux-6.18-1");
  mkdir(root, "var/lib/pacman/local/glibc-2.43-1");
  write(root, "var/lib/pacman/local/ALPM_DB_VERSION", "9\n");
  assert_eq!(packages(root), Some(2));
}

/// A DRM card whose `device` links to a PCI device with these ids.
fn card(root: &Path, card: &str, address: &str, ids: Option<(&str, &str)>) {
  let pci = root.join("sys/devices/pci0000:00").join(address);
  std::fs::create_dir_all(&pci).unwrap();
  if let Some((vendor, device)) = ids {
    write(&pci, "vendor", &format!("{vendor}\n"));
    write(&pci, "device", &format!("{device}\n"));
  }
  let drm = root.join("sys/class/drm").join(card);
  std::fs::create_dir_all(&drm).unwrap();
  std::os::unix::fs::symlink(&pci, drm.join("device")).unwrap();
}

#[test]
fn each_gpu_is_named_by_its_driver_or_pci_ids_else_its_vendor_and_ids() {
  let dir = TempDir::new();
  let root = dir.path();
  card(root, "card0", "0000:01:00.0", Some(("0x10de", "0x2208")));
  write(
    root,
    "proc/driver/nvidia/gpus/0000:01:00.0/information",
    "Model: \t\t NVIDIA GeForce RTX 3080 Ti\nIRQ:   140\n",
  );
  // A connector is no card.
  mkdir(root, "sys/class/drm/card0-DP-1");
  card(root, "card1", "0000:03:00.0", Some(("0x1002", "0x73bf")));
  write(
    root,
    "usr/share/misc/pci.ids",
    "1002  Advanced Micro Devices, Inc. [AMD/ATI]\n\t73bf  Navi 21\n",
  );
  card(root, "card10", "0000:07:00.0", Some(("0x8086", "0x46a6")));
  card(root, "card2", "0000:05:00.0", Some(("0x1002", "0x1681")));
  card(root, "card3", "0000:09:00.0", Some(("0x1af4", "0x1050")));
  // No ids to name it by, and ids that aren't hex.
  card(root, "card4", "0000:0b:00.0", None);
  card(root, "card5", "0000:0d:00.0", Some(("0xzz", "0x1")));
  let (proc, sys) = (root.join("proc"), root.join("sys"));
  assert_eq!(
    gpus(root, &proc, &sys),
    [
      "NVIDIA GeForce RTX 3080 Ti",
      "Navi 21",
      "AMD 1002:1681",
      "1af4:1050",
      "Intel 8086:46a6",
    ]
  );
  assert_eq!(read(root, None, &proc, &sys).gpus.len(), 5);
  assert!(gpus(root, &proc, &root.join("missing")).is_empty());
}

#[test]
fn laptop_detection_checks_dmi_chassis_then_system_batteries() {
  let dir = TempDir::new();
  let sys = dir.path().join("sys");

  // Missing sysfs defaults to false.
  assert!(!is_laptop(&sys));

  // Known desktop chassis types return false, even if a power supply exists.
  write(&sys, "class/dmi/id/chassis_type", "3\n");
  write(&sys, "class/power_supply/BAT0/type", "Battery\n");
  assert!(!is_laptop(&sys));
  assert!(!read(dir.path(), None, &dir.path().join("proc"), &sys).is_laptop);

  // Known laptop/portable chassis types return true.
  for code in [8, 9, 10, 14, 31, 32] {
    write(&sys, "class/dmi/id/chassis_type", &format!("{code}\n"));
    assert!(is_laptop(&sys), "chassis_type {code} should be a laptop");
  }
  assert!(read(dir.path(), None, &dir.path().join("proc"), &sys).is_laptop);

  // Unknown (2) or Other (1) chassis falls back to /sys/class/power_supply.
  let fallback = TempDir::new();
  let fsys = fallback.path().join("sys");
  write(&fsys, "class/dmi/id/chassis_type", "2\n");
  // A peripheral battery (scope=Device) does not make a desktop a laptop.
  write(
    &fsys,
    "class/power_supply/hidpp_battery_0/type",
    "Battery\n",
  );
  write(
    &fsys,
    "class/power_supply/hidpp_battery_0/scope",
    "Device\n",
  );
  // Line power alone is not a battery.
  write(&fsys, "class/power_supply/AC/type", "Mains\n");
  assert!(!is_laptop(&fsys));

  // A system battery (no scope or scope=System) marks it as a laptop.
  write(&fsys, "class/power_supply/BAT0/type", "Battery\n");
  assert!(is_laptop(&fsys));

  // Same when chassis_type is absent (e.g. ARM/Device Tree laptops) and scope is System.
  std::fs::remove_file(fsys.join("class/dmi/id/chassis_type")).unwrap();
  write(&fsys, "class/power_supply/BAT0/scope", "System\n");
  assert!(is_laptop(&fsys));
}

#[test]
fn the_info_is_read_once_on_a_thread_and_shared() {
  let dir = TempDir::new();
  write(dir.path(), "etc/os-release", "ID=void\n");
  mkdir(dir.path(), "var/lib/pacman/local/a-1");
  let config = Config {
    root: dir.path().to_owned(),
    ..offline()
  };
  let mut shell = Harness::new(config);
  let info = shell.cx.system_info();
  assert_eq!(info.get_untracked(), SystemInfo::default());
  shell.retry_until(
    "system info",
    || info.get_untracked().os_id == "void",
    |_| {},
  );
  assert_eq!(info.get_untracked().packages, Some(1));

  // Shared, and the root's, so a context asking adds and keeps nothing.
  let nodes = Runtime::current().node_count();
  let child = shell.cx.child();
  assert_eq!(child.system_info(), info);
  child.owner().dispose();
  Runtime::current().flush();
  assert_eq!(Runtime::current().node_count(), nodes);
  assert_eq!(info.get_untracked().os_id, "void");
  // Nothing reads it again: the loop only wakes for its deadline.
  let deadline = Instant::now() + Duration::from_millis(300);
  assert_eq!(shell.run_until(deadline), 1);
}

/// AccountsService may name a picture of the system's, which only it knows,
/// while its own folder keeps an older one.
#[cfg(feature = "dbus")]
#[test]
fn the_face_is_the_one_accountsservice_names_unless_the_home_has_one() {
  use crate::testing::{FakeService, PrivateBus, reply};

  const PATH: &str = "/org/freedesktop/Accounts/User1000";
  let dir = TempDir::new();
  let root = dir.path();
  let own = crate::user_name(rustix::process::getuid().as_raw()).expect("a user");
  write(root, "usr/share/pixmaps/faces/cat.jpg", "jpg");
  write(root, &format!("var/lib/AccountsService/icons/{own}"), "old");
  mkdir(root, "home/me");
  let old = root.join("var/lib/AccountsService/icons").join(own);
  let (cat, face) = (
    root.join("usr/share/pixmaps/faces/cat.jpg"),
    root.join("home/me/.face"),
  );
  let gone = root.join("gone.png");
  for (named, running, at_home, want) in [
    (&cat, true, false, &cat),
    (&gone, true, false, &old),
    (&cat, false, false, &old),
    (&cat, true, true, &face),
  ] {
    if at_home {
      write(root, "home/me/.face", "png");
    }
    let bus = PrivateBus::start();
    let mut shell = Harness::new(Config {
      root: root.to_owned(),
      home: Some(root.join("home/me")),
      system_bus: Some(bus.address.parse().expect("dbus-daemon's address")),
      ..offline()
    });
    let accounts = FakeService::start(&mut shell, &bus, "org.freedesktop.Accounts");
    accounts.on("FindUserById", |call| {
      let path = zbus::ObjectPath::try_from(PATH).expect("a path");
      reply(call, &path)
    });
    let named = named.to_str().expect("a path");
    let user = "org.freedesktop.Accounts.User";
    accounts.add(PATH, user, &[("IconFile", zbus::Variant::from(named))]);
    if running {
      accounts.own(&mut shell);
    }
    let info = shell.cx.system_info();
    shell.retry_until(
      "the info",
      || info.with_untracked(|info| info.face.is_some()),
      |_| {},
    );
    shell.run_until(Instant::now() + Duration::from_millis(300));
    assert_eq!(
      info.get_untracked().face.as_ref(),
      Some(want),
      "{named}, {running}, {at_home}"
    );
    let asked = accounts
      .calls
      .borrow()
      .iter()
      .any(|call| call.starts_with("FindUserById"));
    assert_eq!(
      asked,
      running && !at_home,
      "asked only when it could matter"
    );
  }
}

#[test]
fn outside_a_shell_it_stays_empty() {
  let cx = crabshell_ui::Cx::new(Runtime::current().new_owner());
  let logs = capture_logs(|| assert_eq!(cx.system_info().get_untracked(), SystemInfo::default()));
  assert!(logs.contains("outside a shell"), "{logs}");
}
