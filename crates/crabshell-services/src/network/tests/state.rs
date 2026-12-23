//! What the network shows: devices, networks, connections and scans.

use super::*;

/// A device whose path sorts before the others as text, but after them
/// by number.
const DOCK: &str = "/org/freedesktop/NetworkManager/Devices/10";

const VPN_CONNECTION: &str = "/org/freedesktop/NetworkManager/ActiveConnection/3";

const WG_CONNECTION: &str = "/org/freedesktop/NetworkManager/ActiveConnection/4";

const WG: &str = "/org/freedesktop/NetworkManager/Devices/5";

const ATTIC: &str = "/org/freedesktop/NetworkManager/AccessPoint/6";

fn eth() -> NetworkDevice {
  NetworkDevice {
    path: ETH.into(),
    interface: "eth0".into(),
    kind: NetworkKind::Ethernet,
    state: NetworkState::Unavailable,
    connection: "".into(),
    connection_uuid: "".into(),
    hw_address: "52:54:00:12:34:56".into(),
    ipv4_address: "".into(),
    fail_reason: None,
    wifi_mode: WifiMode::Unknown,
    link_speed: 0,
    has_link: false,
  }
}

#[test]
fn devices_show_without_loopback_or_unmanaged_ones() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let _nm = fake_nm(&mut shell, &bus);
  let network = shell.cx.network();
  let devices = network.devices();
  wait_for(&mut shell, "the devices", || {
    !devices.get_untracked().is_empty()
  });
  assert_eq!(devices.get_untracked(), [wlan(), eth()]);
  assert!(network.wifi_enabled().get_untracked());
  assert_eq!(network.connectivity().get_untracked(), Connectivity::Full);
}

#[test]
fn networks_are_one_per_ssid_strongest_first() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let _nm = fake_nm(&mut shell, &bus);
  let networks = shell.cx.network().wifi_networks();
  wait_for(&mut shell, "the networks", || {
    !networks.get_untracked().is_empty()
  });
  assert_eq!(networks.get_untracked(), [library(), home(), cafe()]);
}

#[test]
fn objects_come_and_go_as_networkmanager_says() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let nm = fake_nm(&mut shell, &bus);
  let network = shell.cx.network();
  let (devices, networks) = (network.devices(), network.wifi_networks());
  wait_for(&mut shell, "the networks", || {
    networks.get_untracked().len() == 3
  });

  let attic = access_point(b"attic", 30, WPA2);
  added(&nm, &mut shell, ATTIC, vec![(ACCESS_POINT, attic)]);
  let listed = paths(&[HOME, HOME_FAR, LIBRARY, HIDDEN, CAFE, ATTIC]);
  nm.set(&mut shell, WLAN, WIRELESS, &[("AccessPoints", listed)]);
  wait_for(&mut shell, "the attic", || {
    networks.get_untracked().len() == 4
  });
  assert_eq!(
    networks.get_untracked()[3].access_point,
    ATTIC,
    "the weakest"
  );

  let dock = device("enp0s13f0u1", 1, 30, "/");
  let wired = "org.freedesktop.NetworkManager.Device.Wired";
  added(
    &nm,
    &mut shell,
    DOCK,
    vec![(DEVICE, dock), (wired, Vec::new())],
  );
  wait_for(&mut shell, "the dock", || {
    devices.get_untracked().len() == 3
  });
  let last = devices.get_untracked()[2].clone();
  assert_eq!(last.path, DOCK, "in NetworkManager's numbering");
  assert_eq!(last.state, NetworkState::Disconnected);

  removed(&nm, &mut shell, LIBRARY, vec![ACCESS_POINT]);
  wait_for(&mut shell, "no library", || {
    networks.get_untracked().len() == 3
  });
  assert_eq!(networks.get_untracked()[0], home(), "the rest stays");
  removed(&nm, &mut shell, DOCK, vec![DEVICE, wired]);
  wait_for(&mut shell, "no dock", || {
    devices.get_untracked() == [wlan(), eth()]
  });
}

#[test]
fn property_changes_show() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let nm = fake_nm(&mut shell, &bus);
  let network = shell.cx.network();
  let (enabled, devices, networks) = (
    network.wifi_enabled(),
    network.devices(),
    network.wifi_networks(),
  );
  wait_for(&mut shell, "the networks", || {
    networks.get_untracked().len() == 3
  });

  nm.set(
    &mut shell,
    NM_PATH,
    NM,
    &[("WirelessEnabled", Variant::from(false))],
  );
  wait_for(&mut shell, "Wi-Fi off", || !enabled.get_untracked());
  let portal = [("Connectivity", Variant::from(2u32))];
  nm.set(&mut shell, NM_PATH, NM, &portal);
  let connectivity = network.connectivity();
  wait_for(&mut shell, "a captive portal", || {
    connectivity.get_untracked() == Connectivity::Portal
  });

  nm.set(
    &mut shell,
    LIBRARY,
    ACCESS_POINT,
    &[("Strength", Variant::from(60u8))],
  );
  wait_for(&mut shell, "a weaker library", || {
    networks.get_untracked()[1].strength == 60
  });
  assert_eq!(networks.get_untracked()[0], home(), "now the strongest");

  nm.set(&mut shell, WLAN, DEVICE, &[("State", Variant::from(70u32))]);
  wait_for(&mut shell, "connecting", || {
    devices.get_untracked()[0].state == NetworkState::Connecting
  });
  assert!(!networks.get_untracked()[0].connected, "not yet");

  nm.set(
    &mut shell,
    HOME_CONNECTION,
    ACTIVE,
    &[("Id", Variant::from("home 2"))],
  );
  wait_for(&mut shell, "the new name", || {
    devices.get_untracked()[0].connection == "home 2"
  });

  let hotspot = [("Mode", Variant::from(3u32))];
  nm.set(&mut shell, WLAN, WIRELESS, &hotspot);
  wait_for(&mut shell, "a hotspot", || {
    devices.get_untracked()[0].wifi_mode == WifiMode::AccessPoint
  });
  let plugged = [
    ("Carrier", Variant::from(true)),
    ("Speed", Variant::from(1000u32)),
  ];
  nm.set(&mut shell, ETH, WIRED, &plugged);
  wait_for(&mut shell, "a cable in", || {
    devices.get_untracked()[1].has_link
  });
  assert_eq!(devices.get_untracked()[1].link_speed, 1000);

  nm.set(
    &mut shell,
    WLAN,
    DEVICE,
    &[("State", Variant::from(110u32))],
  );
  wait_for(&mut shell, "disconnecting", || {
    devices.get_untracked()[0].state == NetworkState::Disconnecting
  });

  nm.set(
    &mut shell,
    WLAN,
    DEVICE,
    &[
      ("State", Variant::from(30u32)),
      ("ActiveConnection", path("/")),
    ],
  );
  wait_for(&mut shell, "disconnected", || {
    devices.get_untracked()[0].state == NetworkState::Disconnected
  });
  assert_eq!(devices.get_untracked()[0].connection, "");
  let eth = NetworkDevice {
    link_speed: 1000,
    has_link: true,
    ..eth()
  };
  assert_eq!(devices.get_untracked()[1], eth, "the rest stays");
}

fn home_active() -> ActiveConnection {
  ActiveConnection {
    id: "home".into(),
    uuid: HOME_UUID.into(),
    kind: "802-11-wireless".into(),
    state: NetworkState::Connected,
    vpn: false,
  }
}

#[test]
fn active_connections_vpns_and_the_primary_interface_follow_networkmanager() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let nm = fake_nm(&mut shell, &bus);
  let network = shell.cx.network();
  let (active, vpn, primary) = (
    network.active_connections(),
    network.vpn_active(),
    network.primary_interface(),
  );
  wait_for(&mut shell, "the active connections", || {
    !active.get_untracked().is_empty()
  });
  assert_eq!(active.get_untracked(), [home_active()], "without loopback");
  assert!(!vpn.get_untracked());
  assert_eq!(primary.get_untracked().as_deref(), Some("wlan0"));

  // A VPN plugin's connection, on its way up over Wi-Fi.
  let work = vec![
    ("Id", Variant::from("work")),
    ("Uuid", Variant::from(VPN_UUID)),
    ("Type", Variant::from("vpn")),
    ("Vpn", Variant::from(true)),
    ("State", Variant::from(1u32)),
    ("Devices", paths(&[WLAN])),
  ];
  added(&nm, &mut shell, VPN_CONNECTION, vec![(ACTIVE, work)]);
  let up = paths(&[LO_CONNECTION, HOME_CONNECTION, VPN_CONNECTION]);
  nm.set(&mut shell, NM_PATH, NM, &[("ActiveConnections", up)]);
  wait_for(&mut shell, "the VPN", || active.get_untracked().len() == 2);
  assert_eq!(active.get_untracked()[1].state, NetworkState::Connecting);
  assert!(active.get_untracked()[1].vpn);
  assert!(!vpn.get_untracked(), "not up yet");
  let state = |state: u32| [("State", Variant::from(state))];
  nm.set(&mut shell, VPN_CONNECTION, ACTIVE, &state(2));
  wait_for(&mut shell, "the VPN up", || vpn.get_untracked());
  nm.set(&mut shell, VPN_CONNECTION, ACTIVE, &state(4));
  wait_for(&mut shell, "the VPN down", || !vpn.get_untracked());

  // WireGuard, which NetworkManager doesn't mark `Vpn`, takes the
  // default route.
  added(
    &nm,
    &mut shell,
    WG,
    vec![(DEVICE, device("wg0", 29, 100, WG_CONNECTION))],
  );
  let wireguard = vec![
    ("Id", Variant::from("wg")),
    ("Type", Variant::from("wireguard")),
    ("Vpn", Variant::from(false)),
    ("State", Variant::from(2u32)),
    ("Devices", paths(&[WG])),
  ];
  added(&nm, &mut shell, WG_CONNECTION, vec![(ACTIVE, wireguard)]);
  let up = paths(&[LO_CONNECTION, HOME_CONNECTION, WG_CONNECTION]);
  let primary_wg = [
    ("ActiveConnections", up),
    ("PrimaryConnection", path(WG_CONNECTION)),
  ];
  nm.set(&mut shell, NM_PATH, NM, &primary_wg);
  wait_for(&mut shell, "WireGuard first", || {
    primary.get_untracked().as_deref() == Some("wg0")
  });
  assert!(vpn.get_untracked());
  let kinds = active.get_untracked().into_iter().map(|c| c.kind);
  assert_eq!(kinds.collect::<Vec<_>>(), ["802-11-wireless", "wireguard"]);

  let offline = [("PrimaryConnection", path("/"))];
  nm.set(&mut shell, NM_PATH, NM, &offline);
  wait_for(&mut shell, "no default route", || {
    primary.get_untracked().is_none()
  });

  // A tunnel another program runs, as Tailscale and Mullvad do, which
  // NetworkManager shows as `tun` and doesn't mark `Vpn`.
  let tunnel = [
    ("Id", Variant::from("tailscale0")),
    ("Type", Variant::from("tun")),
  ];
  nm.set(&mut shell, WG_CONNECTION, ACTIVE, &tunnel);
  wait_for(&mut shell, "the tunnel", || {
    active.get_untracked()[1].kind == "tun"
  });
  assert!(active.get_untracked()[1].vpn);
  assert!(vpn.get_untracked());
}

#[test]
fn a_devices_own_network_follows_networkmanager() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let nm = fake_nm(&mut shell, &bus);
  let devices = shell.cx.network().devices();
  wait_for(&mut shell, "the devices", || {
    !devices.get_untracked().is_empty()
  });
  assert_eq!(devices.get_untracked(), [wlan(), eth()]);

  // A cable in, and the dock's saved connection up on it.
  let (dock, dock_ip4) = (
    "/org/freedesktop/NetworkManager/ActiveConnection/3",
    "/org/freedesktop/NetworkManager/IP4Config/2",
  );
  let active = vec![
    ("Id", Variant::from("dock")),
    ("Uuid", Variant::from(DOCK_UUID)),
  ];
  added(&nm, &mut shell, dock, vec![(ACTIVE, active)]);
  added(&nm, &mut shell, dock_ip4, vec![(IP4, ip4(&["10.0.0.7"]))]);
  let up = [
    ("State", Variant::from(100u32)),
    ("ActiveConnection", path(dock)),
    ("Ip4Config", path(dock_ip4)),
  ];
  nm.set(&mut shell, ETH, DEVICE, &up);
  let plugged = NetworkDevice {
    state: NetworkState::Connected,
    connection: "dock".into(),
    connection_uuid: DOCK_UUID.into(),
    ipv4_address: "10.0.0.7".into(),
    ..eth()
  };
  wait_for(&mut shell, "the dock's network", || {
    devices.get_untracked()[1] == plugged
  });

  // A new lease, a new hardware address and a new name.
  nm.set(&mut shell, dock_ip4, IP4, &ip4(&["10.0.0.8"])[..1]);
  nm.set(
    &mut shell,
    ETH,
    DEVICE,
    &[("HwAddress", Variant::from("52:54:00:aa:bb:cc"))],
  );
  nm.set(&mut shell, dock, ACTIVE, &[("Uuid", Variant::from("d0c2"))]);
  wait_for(&mut shell, "the new lease", || {
    let eth = &devices.get_untracked()[1];
    eth.ipv4_address == "10.0.0.8"
      && eth.hw_address == "52:54:00:aa:bb:cc"
      && eth.connection_uuid == "d0c2"
  });

  // No addresses yet, then no config at all.
  nm.set(&mut shell, dock_ip4, IP4, &ip4(&[])[..1]);
  wait_for(&mut shell, "no address", || {
    devices.get_untracked()[1].ipv4_address.is_empty()
  });
  nm.set(&mut shell, dock_ip4, IP4, &ip4(&["10.0.0.9"])[..1]);
  nm.set(&mut shell, ETH, DEVICE, &[("Ip4Config", path("/"))]);
  shell.run_until(Instant::now() + Duration::from_millis(100));
  assert_eq!(devices.get_untracked()[1].ipv4_address, "");
  removed(&nm, &mut shell, dock_ip4, vec![IP4]);
  nm.set(&mut shell, ETH, DEVICE, &[("Ip4Config", path(dock_ip4))]);
  shell.run_until(Instant::now() + Duration::from_millis(100));
  assert_eq!(devices.get_untracked()[1].ipv4_address, "", "gone");
}

#[test]
fn a_change_nothing_shows_sets_nothing() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let nm = fake_nm(&mut shell, &bus);
  let network = shell.cx.network();
  let (enabled, devices, networks) = (
    network.wifi_enabled(),
    network.devices(),
    network.wifi_networks(),
  );
  wait_for(&mut shell, "the networks", || {
    networks.get_untracked().len() == 3
  });
  let runs = Rc::new(Cell::new(0));
  let counted = Rc::clone(&runs);
  shell.cx.effect(move || {
    enabled.with(|_| ());
    devices.with(|_| ());
    networks.with(|_| ());
    counted.set(counted.get() + 1);
  });
  shell.run_until(Instant::now() + Duration::from_millis(50));
  let ran = runs.get();

  // What a scan changes, and what nothing here reads.
  let seen = [("LastSeen", Variant::from(2000i32))];
  nm.set(&mut shell, HOME, ACCESS_POINT, &seen);
  let weaker = [("Strength", Variant::from(45u8))];
  nm.set(&mut shell, HOME_FAR, ACCESS_POINT, &weaker);
  let scanned = [("LastScan", Variant::from(2000i64))];
  nm.set(&mut shell, WLAN, WIRELESS, &scanned);
  let version = [("Version", Variant::from("1.52.1"))];
  nm.set(&mut shell, NM_PATH, NM, &version);
  let address = [("HwAddress", Variant::from("52:54:00:12:34:57"))];
  nm.set(&mut shell, ETH, WIRED, &address);
  let gateway = [("Gateway", Variant::from("192.168.1.254"))];
  nm.set(&mut shell, WLAN_IP4, IP4, &gateway);
  // Then one that shows, sent after them, so they have arrived.
  let fainter = [("Strength", Variant::from(50u8))];
  nm.set(&mut shell, CAFE, ACCESS_POINT, &fainter);
  wait_for(&mut shell, "a fainter café", || {
    networks.get_untracked()[2].strength == 50
  });
  assert_eq!(runs.get(), ran + 1, "only the café's change ran it");
}

#[test]
fn methods_reach_networkmanager_and_the_password_is_never_logged() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let nm = fake_nm(&mut shell, &bus);
  let bodies = Rc::new(RefCell::new(Vec::new()));
  let sink = Rc::clone(&bodies);
  nm.on("RequestScan", move |call| {
    let options: HashMap<String, OwnedVariant> = call.body().deserialize().ok()?;
    let signature = call.body().signature().to_string();
    let named = named(call);
    sink
      .borrow_mut()
      .push(format!("{named} {signature} {}", options.len()));
    reply(call, &())
  });
  let sink = Rc::clone(&bodies);
  nm.on("Disconnect", move |call| {
    sink.borrow_mut().push(named(call));
    reply(call, &())
  });
  let sink = Rc::clone(&bodies);
  nm.on("ActivateConnection", move |call| {
    let (connection, device, at): (OwnedObjectPath, OwnedObjectPath, OwnedObjectPath) =
      call.body().deserialize().ok()?;
    let named = named(call);
    sink
      .borrow_mut()
      .push(format!("{named} {connection} {device} {at}"));
    reply(call, &ObjectPath::try_from(HOME_CONNECTION).ok()?)
  });
  let sink = Rc::clone(&bodies);
  nm.on("AddAndActivateConnection", move |call| {
    type Settings = HashMap<String, HashMap<String, OwnedVariant>>;
    let (settings, device, at): (Settings, OwnedObjectPath, OwnedObjectPath) =
      call.body().deserialize().ok()?;
    let wireless = &settings["802-11-wireless"];
    let security = settings.get("802-11-wireless-security")?;
    let ssid = Vec::<u8>::try_from(wireless["ssid"].try_clone().ok()?).ok()?;
    let key = |name: &str| {
      <&str>::try_from(security.get(name)?)
        .ok()
        .map(str::to_owned)
    };
    sink.borrow_mut().push(format!(
      "{} {ssid:?} {:?} {:?} {device} {at}",
      named(call),
      key("key-mgmt"),
      key("psk")?
    ));
    let name = "org.freedesktop.NetworkManager.Settings.Connection.InvalidProperty";
    let error = zbus::Message::error(&call.header(), name);
    Some(error.build(&("802-11-wireless-security.psk: property is invalid",)))
  });
  let network = shell.cx.network();
  let (enabled, networks) = (network.wifi_enabled(), network.wifi_networks());
  wait_for(&mut shell, "the networks", || {
    networks.get_untracked().len() == 3
  });

  let logs = capture_logs(|| {
    network.set_wifi_enabled(false);
    network.set_radios_enabled(false);
    network.scan(WLAN);
    network.connect(&home(), None);
    network.connect(&networks.get_untracked()[2], Some("hunter22"));
    network.disconnect(WLAN);
    let calls = Rc::clone(&nm.calls);
    wait_for(&mut shell, "every call", || calls.borrow().len() == 7);
    wait_for(&mut shell, "Wi-Fi off", || !enabled.get_untracked());
    // The refusal's reply, after the call.
    shell.run_until(Instant::now() + Duration::from_millis(100));
  });
  let mut calls = nm.calls.borrow().clone();
  calls.sort();
  assert_eq!(
    calls,
    [
      format!("ActivateConnection {NM_PATH}"),
      format!("AddAndActivateConnection {NM_PATH}"),
      format!("Disconnect {WLAN}"),
      format!("RequestScan {WLAN}"),
      format!("Set {NM_PATH} WirelessEnabled"),
      format!("Set {NM_PATH} WirelessEnabled"),
      format!("Set {NM_PATH} WwanEnabled"),
    ]
  );
  let mut bodies = bodies.borrow().clone();
  bodies.sort();
  assert_eq!(
    bodies,
    [
      format!("{NM}.ActivateConnection / {WLAN} {HOME}"),
      format!("{NM}.AddAndActivateConnection [99, 97, 102, 233] None \"hunter22\" {WLAN} {CAFE}"),
      format!("{DEVICE}.Disconnect"),
      format!("{WIRELESS}.RequestScan a{{sv}} 0"),
    ],
    "the SSID's own bytes, not the shown text's"
  );
  assert!(logs.contains("InvalidProperty"), "{logs}");
  assert_eq!(logs.matches("refused").count(), 1, "{logs}");
  assert!(!logs.contains("hunter22"), "{logs}");
}

#[test]
fn scanners_share_one_timer_that_goes_with_the_last_context() {
  super::super::TEST_SCAN_PERIOD.with(|period| period.set(Duration::from_millis(200)));
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  // A second Wi-Fi device, off, which isn't asked.
  let off = "/org/freedesktop/NetworkManager/Devices/5";
  let nm = fake_nm_with(&mut shell, &bus, |nm| {
    nm.add(off, DEVICE, &device("wlan1", 2, 20, "/"));
    nm.add(off, WIRELESS, &[("AccessPoints", paths(&[]))]);
  });
  let answered = Rc::new(Cell::new(0));
  let count = Rc::clone(&answered);
  nm.on("RequestScan", move |call| {
    count.set(count.get() + 1);
    let refused = match count.get() {
      1 => "org.freedesktop.NetworkManager.Device.NotAllowed",
      2 => "org.freedesktop.NetworkManager.PermissionDenied",
      _ => return reply(call, &()),
    };
    let error = zbus::Message::error(&call.header(), refused);
    Some(error.build(&("Scanning not allowed immediately following previous scan",)))
  });
  let (menu, panel) = (shell.cx.child(), shell.cx.child());
  let devices = menu.network().devices();
  wait_for(&mut shell, "the devices", || {
    devices.get_untracked().len() == 3
  });
  assert_eq!(calls_to(&nm, "RequestScan"), 0, "nothing asked yet");

  let logs = watch_logs(|logs| {
    menu.network().scanner();
    panel.network().scanner();
    let answered = Rc::clone(&answered);
    // The refusal is logged once its reply lands, maybe after the third scan.
    wait_for(&mut shell, "three scans and the refusal", || {
      answered.get() >= 3 && logs().contains("refused a scan")
    });
  });
  assert!(!logs.contains("NotAllowed"), "{logs}");
  assert!(logs.contains("PermissionDenied"), "{logs}");
  assert_eq!(logs.matches("refused a scan").count(), 1, "{logs}");
  let calls = nm.calls.borrow().clone();
  let scans = calls.iter().filter(|call| call.starts_with("RequestScan"));
  assert!(
    scans
      .clone()
      .all(|call| *call == format!("RequestScan {WLAN}")),
    "{calls:?}"
  );

  // At once, then each 200 ms in a test, from one timer for both.
  let before = calls_to(&nm, "RequestScan");
  shell.run_until(Instant::now() + Duration::from_secs(1));
  let scanned = calls_to(&nm, "RequestScan") - before;
  assert!((4..=6).contains(&scanned), "{scanned} scans in 1 s");

  menu.owner().dispose();
  let before = calls_to(&nm, "RequestScan");
  shell.run_until(Instant::now() + Duration::from_millis(500));
  assert!(
    calls_to(&nm, "RequestScan") > before,
    "the panel's scanner goes on"
  );

  panel.owner().dispose();
  // A scan asked just before may still be answered.
  shell.settle();
  let before = calls_to(&nm, "RequestScan");
  assert_eq!(
    shell.run_until(Instant::now() + Duration::from_millis(600)),
    1
  );
  assert_eq!(calls_to(&nm, "RequestScan"), before, "no timer left");
}

#[test]
fn a_scanner_made_before_networkmanager_is_read_scans_once_it_is() {
  // NetworkManager's own period of 10 s, past `wait_for`'s 5 s, so only
  // the read can bring the scan.
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let network = shell.cx.network();
  network.scanner();
  shell.run_until(Instant::now() + Duration::from_millis(100));
  let nm = fake_nm_with(&mut shell, &bus, |nm| {
    nm.on("RequestScan", |call| reply(call, &()));
  });
  let calls = Rc::clone(&nm.calls);
  wait_for(&mut shell, "a scan", || {
    calls.borrow().contains(&format!("RequestScan {WLAN}"))
  });
}

#[test]
fn a_scanner_on_a_context_that_is_gone_does_nothing_and_says_so() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let nm = fake_nm(&mut shell, &bus);
  let menu = shell.cx.child();
  let network = menu.network();
  let devices = network.devices();
  wait_for(&mut shell, "the devices", || {
    !devices.get_untracked().is_empty()
  });
  menu.owner().dispose();
  let logs = capture_logs(|| {
    network.scanner();
  });
  assert!(
    logs.contains(
      "Network::scanner (called at crates/crabshell-services/src/network/tests/state.rs:"
    ),
    "{logs}"
  );
  assert!(
    logs.contains("on a context that is gone does nothing"),
    "{logs}"
  );
  assert_eq!(
    shell.run_until(Instant::now() + Duration::from_millis(300)),
    1
  );
  assert_eq!(calls_to(&nm, "RequestScan"), 0);
}

#[test]
fn the_carrier_bit_wins_over_the_old_carrier_property() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let nm = fake_nm(&mut shell, &bus);
  let devices = shell.cx.network().devices();
  wait_for(&mut shell, "the devices", || {
    !devices.get_untracked().is_empty()
  });
  let flags = |flags: u32| [("InterfaceFlags", Variant::from(flags))];
  // Up, lower up and carrier, while the old property says no cable.
  nm.set(&mut shell, ETH, DEVICE, &flags(0x10003));
  wait_for(&mut shell, "a cable in", || {
    devices.get_untracked()[1].has_link
  });

  nm.set(&mut shell, ETH, WIRED, &[("Carrier", Variant::from(true))]);
  nm.set(&mut shell, ETH, DEVICE, &flags(0x1));
  wait_for(&mut shell, "no cable", || {
    !devices.get_untracked()[1].has_link
  });
  // Wi-Fi has a carrier too, but no cable.
  nm.set(&mut shell, WLAN, DEVICE, &flags(0x10003));
  nm.set(&mut shell, ETH, DEVICE, &flags(0x10001));
  wait_for(&mut shell, "a cable again", || {
    devices.get_untracked()[1].has_link
  });
  assert!(!devices.get_untracked()[0].has_link);
}

#[test]
fn disposing_the_root_frees_networking_and_ends_both_watches() {
  let runtime = Runtime::current();
  let before = runtime.node_count();
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let nm = fake_nm(&mut shell, &bus);
  let _saved = saved(&nm);
  let query = shell.block_on(bus.connect(&[]));
  // How many connections the bus has, as unique names.
  let connected = Rc::new(Cell::new(0));
  let count = |shell: &mut Harness, connected: &Rc<Cell<usize>>| {
    let query = query.clone();
    let names = shell.block_on(async move {
      let (bus, path) = (crate::dbus::BUS, crate::dbus::BUS_PATH);
      let call = query.call_method(Some(bus), path, Some(bus), "ListNames", &());
      let names: Vec<String> = call.await?.body().deserialize()?;
      zbus::Result::Ok(names)
    });
    let names = names.expect("the bus's names");
    connected.set(names.iter().filter(|name| name.starts_with(':')).count());
  };
  count(&mut shell, &connected);
  let alone = connected.get();
  let network = shell.cx.network();
  let (devices, list) = (network.devices(), network.saved_connections());
  wait_for(&mut shell, "the devices and saved connections", || {
    !devices.get_untracked().is_empty() && !list.get_untracked().is_empty()
  });
  count(&mut shell, &connected);
  assert_eq!(connected.get(), alone + 2, "one for each watch");

  shell.cx.owner().dispose();
  assert_eq!(runtime.node_count(), before);
  // Nothing comes from NetworkManager, yet both watches hang up.
  shell.retry_until(
    "both watches gone",
    || connected.get() == alone,
    |shell| count(shell, &connected),
  );
  assert_eq!(
    shell.run_until(Instant::now() + Duration::from_millis(300)),
    1
  );
}

#[test]
fn networkmanager_leaving_empties_everything_and_coming_back_fills_it() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let nm = fake_nm(&mut shell, &bus);
  let network = shell.cx.network();
  let (enabled, devices, networks) = (
    network.wifi_enabled(),
    network.devices(),
    network.wifi_networks(),
  );
  wait_for(&mut shell, "the networks", || {
    networks.get_untracked().len() == 3
  });

  let connectivity = network.connectivity();
  nm.leave(&mut shell);
  wait_for(&mut shell, "nothing", || {
    devices.get_untracked().is_empty()
      && networks.get_untracked().is_empty()
      && !enabled.get_untracked()
      && connectivity.get_untracked() == Connectivity::Unknown
  });

  let _again = fake_nm(&mut shell, &bus);
  wait_for(&mut shell, "everything again", || {
    devices.get_untracked() == [wlan(), eth()]
      && networks.get_untracked() == [library(), home(), cafe()]
      && enabled.get_untracked()
      && connectivity.get_untracked() == Connectivity::Full
  });
}

#[test]
fn signals_from_another_program_are_ignored() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let _nm = fake_nm(&mut shell, &bus);
  let network = shell.cx.network();
  let (enabled, networks) = (network.wifi_enabled(), network.wifi_networks());
  wait_for(&mut shell, "the networks", || {
    networks.get_untracked().len() == 3
  });
  // Not NetworkManager, but saying Wi-Fi went off and an access point
  // came, aimed at every connection on the bus, the shell's too, which no
  // match rule filters.
  let impostor = shell.block_on(bus.connect(&[]));
  shell
    .block_on(async move {
      let call = impostor.call_method(
        Some(crate::dbus::BUS),
        crate::dbus::BUS_PATH,
        Some(crate::dbus::BUS),
        "ListNames",
        &(),
      );
      let names: Vec<String> = call.await?.body().deserialize()?;
      let off = crate::dbus::Props::from([(
        "WirelessEnabled".to_owned(),
        Variant::from(false).try_to_owned()?,
      )]);
      let strong = crate::dbus::Props::from([
        (
          "Ssid".to_owned(),
          Variant::from(b"evil".to_vec()).try_to_owned()?,
        ),
        ("Strength".to_owned(), Variant::from(100u8).try_to_owned()?),
      ]);
      let added = (
        ObjectPath::try_from(ATTIC)?,
        HashMap::from([(ACCESS_POINT, strong)]),
      );
      for name in names.iter().filter(|name| name.starts_with(':')) {
        let destination = Some(name.as_str());
        let changed = (NM, &off, Vec::<String>::new());
        let properties = crate::dbus::PROPERTIES;
        impostor
          .emit_signal(
            destination,
            NM_PATH,
            properties,
            "PropertiesChanged",
            &changed,
          )
          .await?;
        impostor
          .emit_signal(destination, ROOT, OBJECT_MANAGER, "InterfacesAdded", &added)
          .await?;
      }
      zbus::Result::Ok(())
    })
    .expect("the impostor's signals");
  shell.run_until(Instant::now() + Duration::from_millis(200));
  assert!(enabled.get_untracked());
  assert_eq!(networks.get_untracked(), [library(), home(), cafe()]);
}

#[test]
fn wrong_types_read_as_defaults_and_ssids_are_cut_to_32_bytes() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let nm = fake_nm(&mut shell, &bus);
  nm.add(
    NM_PATH,
    NM,
    &[
      ("WirelessEnabled", Variant::from("yes")),
      ("Connectivity", Variant::from("full")),
    ],
  );
  nm.add(
    ETH,
    DEVICE,
    &[
      ("Interface", Variant::from(7u32)),
      ("DeviceType", Variant::from("ethernet")),
      ("State", Variant::from("up")),
      ("StateReason", Variant::from((120u32, "no-secrets"))),
      ("ActiveConnection", Variant::from(HOME_CONNECTION)),
    ],
  );
  let wired = [
    ("Speed", Variant::from(-1i32)),
    ("Carrier", Variant::from(1u32)),
  ];
  nm.add(ETH, WIRED, &wired);
  nm.add(
    HOME,
    ACCESS_POINT,
    &[
      ("Ssid", Variant::from("home")),
      ("Strength", Variant::from(99u8)),
    ],
  );
  let mut long = access_point(&[b'x'; 40], 85, (0, 0, 0));
  long[1].1 = Variant::from(85u32);
  nm.add(LIBRARY, ACCESS_POINT, &long);
  nm.add(
    CAFE,
    ACCESS_POINT,
    &access_point(b"caf\xe9", 150, (1, 0, 0)),
  );
  let network = shell.cx.network();
  let (enabled, devices, networks) = (
    network.wifi_enabled(),
    network.devices(),
    network.wifi_networks(),
  );
  wait_for(&mut shell, "the networks", || {
    networks.get_untracked().len() == 3
  });
  assert!(!enabled.get_untracked());
  assert_eq!(
    network.connectivity().get_untracked(),
    Connectivity::Unknown
  );
  let expected = NetworkDevice {
    interface: "".into(),
    kind: NetworkKind::Other,
    state: NetworkState::Unavailable,
    connection: "".into(),
    hw_address: "".into(),
    ..eth()
  };
  assert_eq!(devices.get_untracked(), [wlan(), expected]);
  let home = WifiNetwork {
    strength: 40,
    connected: false,
    access_point: HOME_FAR.into(),
    ..home()
  };
  let library = WifiNetwork {
    ssid: "x".repeat(32),
    strength: 0,
    ..library()
  };
  let cafe = WifiNetwork {
    strength: 100,
    ..cafe()
  };
  assert_eq!(networks.get_untracked(), [cafe, home, library]);
}

#[test]
fn at_most_64_devices_connections_and_512_access_points_are_kept() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let nm = FakeService::start(&mut shell, &bus, NM);
  let point = |n: usize| format!("{NM_PATH}/AccessPoint/{n}");
  let points = (1..=600).map(point).collect::<Vec<_>>();
  let listed = points.iter().map(String::as_str).collect::<Vec<_>>();
  for n in 1..=70 {
    let at = format!("{NM_PATH}/Devices/{n}");
    // Each on the connection numbered 6 after it.
    let active = format!("{NM_PATH}/ActiveConnection/{}", n + 6);
    nm.add(&at, DEVICE, &device("wlan", 2, 100, &active));
    let active = format!("{NM_PATH}/ActiveConnection/{n}");
    nm.add(&active, ACTIVE, &[("Id", Variant::from(format!("c{n}")))]);
  }
  nm.add(WLAN, WIRELESS, &[("AccessPoints", paths(&listed))]);
  for (n, at) in points.iter().enumerate() {
    let ssid = format!("ap{n:03}");
    nm.add(at, ACCESS_POINT, &access_point(ssid.as_bytes(), 50, WPA2));
  }
  nm.own(&mut shell);
  let network = shell.cx.network();
  let (devices, networks) = (network.devices(), network.wifi_networks());
  wait_for(&mut shell, "the networks", || {
    !networks.get_untracked().is_empty()
  });
  let devices = devices.get_untracked();
  assert_eq!(devices.len(), 64);
  assert_eq!(
    devices[63].path,
    format!("{NM_PATH}/Devices/64"),
    "the first by number"
  );
  assert_eq!(devices[57].connection, "c64");
  assert_eq!(
    devices[58].connection, "c65",
    "connections aren't capped apart"
  );
  let shown = |networks: &[WifiNetwork], n| networks.iter().any(|w| w.access_point == point(n));
  assert_eq!(networks.get_untracked().len(), 512);
  assert!(shown(&networks.get_untracked(), 512));
  assert!(!shown(&networks.get_untracked(), 513));

  let extra = access_point(b"extra", 100, WPA2);
  added(&nm, &mut shell, &point(601), vec![(ACCESS_POINT, extra)]);
  let mut more = listed.clone();
  let extra = point(601);
  more.push(&extra);
  nm.set(
    &mut shell,
    WLAN,
    WIRELESS,
    &[("AccessPoints", paths(&more))],
  );
  // The strongest shows past the cap, and the faintest makes room.
  wait_for(&mut shell, "the extra, strongest", || {
    networks
      .get_untracked()
      .first()
      .map(|w| w.access_point.clone())
      == Some(point(601))
  });
  assert_eq!(networks.get_untracked().len(), 512);
}

#[test]
fn an_idle_networkmanager_wakes_nothing_and_none_at_all_is_quiet() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let nm = fake_nm(&mut shell, &bus);
  let _saved = saved(&nm);
  let network = shell.cx.network();
  let (networks, list) = (network.wifi_networks(), network.saved_connections());
  wait_for(&mut shell, "the networks", || {
    networks.get_untracked().len() == 3 && list.get_untracked().len() == 3
  });
  shell.run_until(Instant::now() + Duration::from_millis(200));
  assert_eq!(
    shell.run_until(Instant::now() + Duration::from_millis(500)),
    1
  );

  // A system bus with no NetworkManager on it.
  let quiet = PrivateBus::start();
  let mut shell = Harness::new(online(&quiet));
  let network = shell.cx.network();
  let (devices, list) = (network.devices(), network.saved_connections());
  shell.run_until(Instant::now() + Duration::from_millis(200));
  assert_eq!(devices.get_untracked(), []);
  assert_eq!(list.get_untracked(), []);
  assert_eq!(
    shell.run_until(Instant::now() + Duration::from_millis(500)),
    1
  );

  let mut shell = Harness::new(offline());
  let logs = capture_logs(|| {
    let network = shell.cx.network();
    assert_eq!(network.saved_connections().get_untracked(), []);
    network.forget(HOME_UUID);
    network.disconnect(WLAN);
    assert_eq!(
      shell.run_until(Instant::now() + Duration::from_millis(200)),
      1
    );
    assert_eq!(network.devices().get_untracked(), []);
  });
  assert!(logs.contains("no system bus"), "{logs}");
}

#[test]
fn only_what_networking_reads_is_asked_of_the_bus() {
  use crate::dbus::Daemon;

  let rules = super::super::NetworkService::rules();
  assert_eq!(rules.len(), 8, "{rules:?}");
  assert!(
    rules
      .iter()
      .all(|rule| rule.contains(&format!("sender='{NM}'")))
  );
  assert!(rules[0].contains(&format!("interface='{OBJECT_MANAGER}'")));
  let read = [NM, DEVICE, WIRELESS, WIRED, ACCESS_POINT, ACTIVE, IP4];
  for (rule, interface) in rules[1..].iter().zip(read) {
    assert!(rule.contains(&format!("arg0='{interface}'")), "{rule}");
  }
}

#[test]
fn unread_network_properties_are_not_retained() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let nm = fake_nm(&mut shell, &bus);
  nm.add(
    NM_PATH,
    NM,
    &[
      ("WirelessEnabled", Variant::from(true)),
      ("Connectivity", Variant::from(4u32)),
      ("AllDevices", paths(&[WLAN])),
    ],
  );
  nm.add(
    WLAN,
    DEVICE,
    &[
      ("Interface", Variant::from("wlan0")),
      ("DeviceType", Variant::from(2u32)),
      ("State", Variant::from(100u32)),
      ("Driver", Variant::from("iwlwifi")),
    ],
  );
  let extra_keys: Vec<String> = (0..500).map(|n| format!("Unused{n}")).collect();
  let mut ap_props: Vec<(&str, Variant<'_>)> = vec![
    ("Ssid", Variant::from(b"Home".to_vec())),
    ("Strength", Variant::from(75u8)),
    ("LastSeen", Variant::from(12345i32)),
  ];
  for key in &extra_keys {
    ap_props.push((key.as_str(), Variant::from(1u8)));
  }
  nm.add(HOME, ACCESS_POINT, &ap_props);
  let net = shell.cx.network();
  let devices = net.devices();
  wait_for(&mut shell, "the device", || {
    !devices.get_untracked().is_empty()
  });

  // Unread properties arriving via PropertiesChanged are not stored either.
  nm.set(
    &mut shell,
    HOME,
    ACCESS_POINT,
    &[
      ("LastSeen", Variant::from(99999i32)),
      ("Strength", Variant::from(88u8)),
    ],
  );
  let wifi = net.wifi_networks();
  wait_for(&mut shell, "updated strength", || {
    wifi.get_untracked().iter().any(|n| n.strength == 88)
  });

  let service = shell
    .cx
    .service::<super::super::NetworkService>()
    .expect("provided");
  let state = service.state.borrow();
  let objects = &state.as_ref().expect("started").objects;
  let manager = objects[NM_PATH].manager.as_ref().expect("manager");
  assert!(!manager.contains_key("AllDevices"));
  let dev = objects[WLAN].device.as_ref().expect("device");
  assert!(!dev.contains_key("Driver"));
  let ap = objects[HOME].access_point.as_ref().expect("ap");
  assert!(!ap.contains_key("LastSeen"));
  assert!(
    ap.capacity() <= 16,
    "backing map should shrink after filtering, got capacity {}",
    ap.capacity()
  );
}
