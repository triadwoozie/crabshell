use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::time::{Duration, Instant};

use crabshell_reactive::Runtime;
use zbus::{ObjectPath, OwnedObjectPath, OwnedVariant, Variant};

use super::saved::{SAVED, SETTINGS, SETTINGS_PATH};
use super::{
  ACCESS_POINT, ACTIVE, ActiveConnection, ConnectionFailReason, Connectivity, DEVICE, IP4, NM,
  NM_PATH, NetworkDevice, NetworkKind, NetworkState, SavedConnection, WIRED, WIRELESS, WifiMode,
  WifiNetwork, WifiSecurity,
};
use crate::dbus::OBJECT_MANAGER;
use crate::testing::{
  FakeService, Harness, PrivateBus, capture_logs, capture_logs_from, offline, reply, watch_logs,
};
use crate::{Config, ServicesExt};

mod connecting;
mod saved;
mod state;

/// Where NetworkManager's object manager is.
const ROOT: &str = "/org/freedesktop";

const LO: &str = "/org/freedesktop/NetworkManager/Devices/1";

const WLAN: &str = "/org/freedesktop/NetworkManager/Devices/2";

const ETH: &str = "/org/freedesktop/NetworkManager/Devices/3";

const BRIDGE: &str = "/org/freedesktop/NetworkManager/Devices/4";

const LO_CONNECTION: &str = "/org/freedesktop/NetworkManager/ActiveConnection/1";

const HOME_CONNECTION: &str = "/org/freedesktop/NetworkManager/ActiveConnection/2";

const HOME: &str = "/org/freedesktop/NetworkManager/AccessPoint/1";

const HOME_FAR: &str = "/org/freedesktop/NetworkManager/AccessPoint/2";

const LIBRARY: &str = "/org/freedesktop/NetworkManager/AccessPoint/3";

const HIDDEN: &str = "/org/freedesktop/NetworkManager/AccessPoint/4";

const CAFE: &str = "/org/freedesktop/NetworkManager/AccessPoint/5";

const WLAN_IP4: &str = "/org/freedesktop/NetworkManager/IP4Config/1";

type Props = Vec<(&'static str, Variant<'static>)>;

fn online(bus: &PrivateBus) -> Config {
  Config {
    system_bus: Some(bus.address.parse().expect("dbus-daemon's address")),
    ..offline()
  }
}

fn path(path: &str) -> Variant<'static> {
  Variant::from(ObjectPath::try_from(path.to_owned()).expect("a path"))
}

fn paths(paths: &[&str]) -> Variant<'static> {
  let paths = paths.iter().map(|at| ObjectPath::try_from(at.to_string()));
  Variant::from(paths.collect::<Result<Vec<_>, _>>().expect("paths"))
}

fn device(interface: &'static str, kind: u32, state: u32, active: &str) -> Props {
  vec![
    ("Interface", Variant::from(interface)),
    ("DeviceType", Variant::from(kind)),
    ("State", Variant::from(state)),
    ("StateReason", Variant::from((state, 0u32))),
    ("ActiveConnection", path(active)),
    ("Managed", Variant::from(state != 10)),
    ("Ip4Config", path("/")),
    ("HwAddress", Variant::from("52:54:00:12:34:56")),
  ]
}

/// An IPv4 config's addresses, as `AddressData` gives them, and the
/// old `Addresses` beside them.
fn ip4(addresses: &[&str]) -> Props {
  let data = addresses.iter().map(|address| {
    let address = Variant::from(address.to_string());
    HashMap::from([("address", address), ("prefix", Variant::from(24u32))])
  });
  vec![
    ("AddressData", Variant::from(data.collect::<Vec<_>>())),
    ("Addresses", Variant::from(vec![vec![1u32, 24, 0]])),
    ("Gateway", Variant::from("192.168.1.1")),
  ]
}

/// An access point with `Flags`, `WpaFlags` and `RsnFlags`.
fn access_point(ssid: &[u8], strength: u8, (flags, wpa, rsn): (u32, u32, u32)) -> Props {
  vec![
    ("Ssid", Variant::from(ssid.to_vec())),
    ("Strength", Variant::from(strength)),
    ("Flags", Variant::from(flags)),
    ("WpaFlags", Variant::from(wpa)),
    ("RsnFlags", Variant::from(rsn)),
    ("Frequency", Variant::from(2412u32)),
    ("LastSeen", Variant::from(1000i32)),
  ]
}

/// A cable's `Speed` in Mb/s and its `Carrier`.
fn wired(speed: u32, carrier: bool) -> Props {
  vec![
    ("Speed", Variant::from(speed)),
    ("Carrier", Variant::from(carrier)),
  ]
}

/// WPA2 with a pre-shared key, as `RsnFlags` says it.
const WPA2: (u32, u32, u32) = (1, 0, 0x188);

/// NetworkManager with loopback, Wi-Fi on a home network, an unplugged
/// cable, an unmanaged bridge, and five access points in range, the way
/// it exports them, with objects of its own beside them.
fn fake_nm(shell: &mut Harness, bus: &PrivateBus) -> FakeService {
  fake_nm_with(shell, bus, |_| {})
}

/// [`fake_nm`], with `ready` run on it before it takes its name, as
/// NetworkManager has everything ready by then.
fn fake_nm_with(
  shell: &mut Harness,
  bus: &PrivateBus,
  ready: impl FnOnce(&FakeService),
) -> FakeService {
  let nm = FakeService::start(shell, bus, NM);
  nm.add(
    NM_PATH,
    NM,
    &[
      ("WirelessEnabled", Variant::from(true)),
      ("WwanEnabled", Variant::from(true)),
      ("Connectivity", Variant::from(4u32)),
      ("Version", Variant::from("1.52.0")),
      (
        "ActiveConnections",
        paths(&[LO_CONNECTION, HOME_CONNECTION]),
      ),
      ("PrimaryConnection", path(HOME_CONNECTION)),
    ],
  );
  let settings = format!("{NM_PATH}/Settings");
  nm.add(&settings, "org.freedesktop.NetworkManager.Settings", &[]);
  nm.add(LO, DEVICE, &device("lo", 32, 100, LO_CONNECTION));
  let lo = [
    ("Id", Variant::from("lo")),
    ("Type", Variant::from("loopback")),
    ("State", Variant::from(2u32)),
    ("Devices", paths(&[LO])),
  ];
  nm.add(LO_CONNECTION, ACTIVE, &lo);
  let mut wlan = device("wlan0", 2, 100, HOME_CONNECTION);
  wlan[6].1 = path(WLAN_IP4);
  wlan[7].1 = Variant::from("a0:b1:c2:d3:e4:f5");
  nm.add(WLAN, DEVICE, &wlan);
  nm.add(WLAN_IP4, IP4, &ip4(&["192.168.1.5", "192.168.1.6"]));
  nm.add(
    WLAN,
    WIRELESS,
    &[
      (
        "AccessPoints",
        paths(&[HOME, HOME_FAR, LIBRARY, HIDDEN, CAFE]),
      ),
      ("ActiveAccessPoint", path(HOME)),
      ("Mode", Variant::from(2u32)),
      ("LastScan", Variant::from(1000i64)),
    ],
  );
  let home = [
    ("Id", Variant::from("home")),
    ("Uuid", Variant::from(HOME_UUID)),
    ("Type", Variant::from("802-11-wireless")),
    ("State", Variant::from(2u32)),
    ("Vpn", Variant::from(false)),
    ("Devices", paths(&[WLAN])),
  ];
  nm.add(HOME_CONNECTION, ACTIVE, &home);
  nm.add(ETH, DEVICE, &device("eth0", 1, 20, "/"));
  nm.add(ETH, WIRED, &wired(0, false));
  nm.add(BRIDGE, DEVICE, &device("virbr0", 13, 10, "/"));
  nm.add(HOME, ACCESS_POINT, &access_point(b"home", 70, WPA2));
  nm.add(HOME_FAR, ACCESS_POINT, &access_point(b"home", 40, WPA2));
  nm.add(
    LIBRARY,
    ACCESS_POINT,
    &access_point(b"library", 85, (0, 0, 0)),
  );
  // Hidden, its name's length in NUL bytes.
  nm.add(HIDDEN, ACCESS_POINT, &access_point(&[0; 6], 90, WPA2));
  // Latin-1, as an old router may name itself, and WEP.
  nm.add(CAFE, ACCESS_POINT, &access_point(b"caf\xe9", 55, (1, 0, 0)));
  ready(&nm);
  nm.own(shell);
  nm
}

/// What `fake_nm`'s devices and networks show as.
fn wlan() -> NetworkDevice {
  NetworkDevice {
    path: WLAN.into(),
    interface: "wlan0".into(),
    kind: NetworkKind::Wifi,
    state: NetworkState::Connected,
    connection: "home".into(),
    connection_uuid: HOME_UUID.into(),
    hw_address: "a0:b1:c2:d3:e4:f5".into(),
    ipv4_address: "192.168.1.5".into(),
    fail_reason: None,
    wifi_mode: WifiMode::Station,
    link_speed: 0,
    has_link: false,
  }
}

fn home() -> WifiNetwork {
  WifiNetwork {
    ssid: "home".into(),
    strength: 70,
    secured: true,
    security: WifiSecurity::Wpa2Psk,
    connected: true,
    device: WLAN.into(),
    access_point: HOME.into(),
  }
}

fn library() -> WifiNetwork {
  WifiNetwork {
    ssid: "library".into(),
    strength: 85,
    secured: false,
    security: WifiSecurity::Open,
    connected: false,
    access_point: LIBRARY.into(),
    ..home()
  }
}

fn cafe() -> WifiNetwork {
  WifiNetwork {
    ssid: "caf\u{fffd}".into(),
    strength: 55,
    security: WifiSecurity::Wep,
    connected: false,
    access_point: CAFE.into(),
    ..home()
  }
}

/// NetworkManager's `InterfacesAdded` for `at`, which says it now has
/// `interfaces`.
fn added(nm: &FakeService, shell: &mut Harness, at: &str, interfaces: Vec<(&str, Props)>) {
  let interfaces = interfaces
    .into_iter()
    .map(|(interface, props)| {
      let props = props.into_iter().collect::<HashMap<_, _>>();
      (interface.to_owned(), props)
    })
    .collect::<HashMap<_, _>>();
  let body = (
    ObjectPath::try_from(at.to_owned()).expect("a path"),
    interfaces,
  );
  nm.emit(shell, ROOT, OBJECT_MANAGER, "InterfacesAdded", body);
}

/// NetworkManager's `InterfacesRemoved` for `at`.
fn removed(nm: &FakeService, shell: &mut Harness, at: &str, interfaces: Vec<&'static str>) {
  let body = (
    ObjectPath::try_from(at.to_owned()).expect("a path"),
    interfaces,
  );
  nm.emit(shell, ROOT, OBJECT_MANAGER, "InterfacesRemoved", body);
}

/// A call's interface and member, such as
/// `org.freedesktop.NetworkManager.Device.Disconnect`.
fn named(call: &zbus::Message) -> String {
  let header = call.header();
  let interface = header
    .interface()
    .map_or("", |interface| interface.as_str());
  let member = header.member().map_or("", |member| member.as_str());
  format!("{interface}.{member}")
}

fn wait_for(shell: &mut Harness, what: &str, done: impl Fn() -> bool) {
  shell.retry_until(what, done, |_| {});
}

/// The saved connections a fake NetworkManager lists and reads: each
/// one's settings, by path.
type Saved = Rc<RefCell<BTreeMap<String, HashMap<String, crate::dbus::Props>>>>;

const HOME_SAVED: &str = "/org/freedesktop/NetworkManager/Settings/1";

const VPN_SAVED: &str = "/org/freedesktop/NetworkManager/Settings/2";

/// One whose path sorts before the others as text, but after them by
/// number.
const DOCK_SAVED: &str = "/org/freedesktop/NetworkManager/Settings/10";

const HOME_UUID: &str = "6b9c1f0e-2a4d-4c55-9a43-1f3e5d8b7c21";

const VPN_UUID: &str = "0d7f4b62-9e1a-4f0c-8b3d-5a6c7e8f9012";

const DOCK_UUID: &str = "c3a1e5f7-1b2d-4e6f-a8c0-9d1e2f3a4b5c";

/// Settings as NetworkManager sends them, by group.
fn settings(groups: Vec<(&str, Props)>) -> HashMap<String, crate::dbus::Props> {
  let group = |props: Props| {
    let owned = props.into_iter().map(|(name, value)| {
      let value = value.try_to_owned().expect("an owned value");
      (name.to_owned(), value)
    });
    owned.collect()
  };
  groups
    .into_iter()
    .map(|(name, props)| (name.to_owned(), group(props)))
    .collect()
}

/// A saved connection's `connection` group.
fn about(id: &str, uuid: &str, kind: &str) -> (&'static str, Props) {
  let props = vec![
    ("id", Variant::from(id.to_owned())),
    ("uuid", Variant::from(uuid.to_owned())),
    ("type", Variant::from(kind.to_owned())),
  ];
  ("connection", props)
}

/// The home Wi-Fi network, saved with its password, which
/// NetworkManager never hands out in settings, and its addresses.
fn home_saved() -> HashMap<String, crate::dbus::Props> {
  let address = HashMap::from([
    ("address", Variant::from("192.168.1.5")),
    ("prefix", Variant::from(24u32)),
  ]);
  settings(vec![
    about("home", HOME_UUID, "802-11-wireless"),
    (
      "802-11-wireless",
      vec![
        ("ssid", Variant::from(b"home".to_vec())),
        ("mode", Variant::from("infrastructure")),
        ("hidden", Variant::from(false)),
      ],
    ),
    (
      "802-11-wireless-security",
      vec![("key-mgmt", Variant::from("wpa-psk"))],
    ),
    (
      "ipv4",
      vec![
        ("method", Variant::from("manual")),
        ("address-data", Variant::from(vec![address])),
        ("route-metric", Variant::from(-1i64)),
      ],
    ),
  ])
}

fn vpn_saved() -> HashMap<String, crate::dbus::Props> {
  let data = HashMap::from([("gateway", "vpn.example.org")]);
  settings(vec![
    about("work", VPN_UUID, "vpn"),
    ("vpn", vec![("data", Variant::from(data))]),
  ])
}

fn dock_saved() -> HashMap<String, crate::dbus::Props> {
  settings(vec![about("dock", DOCK_UUID, "802-3-ethernet")])
}

/// Has `nm` list, read, find, delete and clear the saved connections in
/// `saved`, as NetworkManager's settings service does, and hand out
/// each one's Wi-Fi password, [`SECRET`], as it does to whoever may ask.
fn serve_saved(nm: &FakeService, saved: &Saved) {
  nm.on("GetSecrets", |call| {
    let secrets = settings(vec![(
      "802-11-wireless-security",
      vec![("psk", Variant::from(SECRET))],
    )]);
    reply(call, &secrets)
  });
  let listed = Rc::clone(saved);
  nm.on("ListConnections", move |call| {
    let paths = listed.borrow().keys().cloned().collect::<Vec<_>>();
    let paths = paths.into_iter().map(ObjectPath::try_from);
    reply(call, &paths.collect::<Result<Vec<_>, _>>().ok()?)
  });
  let read = Rc::clone(saved);
  nm.on("GetSettings", move |call| {
    let path = call.header().path()?.to_string();
    reply(call, read.borrow().get(&path)?)
  });
  let found = Rc::clone(saved);
  nm.on("GetConnectionByUuid", move |call| {
    let uuid: String = call.body().deserialize().ok()?;
    let saved = found.borrow();
    let path = saved.iter().find_map(|(path, settings)| {
      let wanted = crate::dbus::text(&settings["connection"], "uuid") == uuid;
      wanted.then(|| path.clone())
    });
    let Some(path) = path else {
      let name = "org.freedesktop.NetworkManager.Settings.InvalidConnection";
      let error = zbus::Message::error(&call.header(), name);
      return Some(error.build(&("no connection with the UUID",)));
    };
    reply(call, &ObjectPath::try_from(path).ok()?)
  });
  for method in ["Delete", "ClearSecrets"] {
    nm.on(method, |call| reply(call, &()));
  }
}

/// The three saved connections, served by `nm`.
fn saved(nm: &FakeService) -> Saved {
  let saved = Rc::new(RefCell::new(BTreeMap::from([
    (HOME_SAVED.to_owned(), home_saved()),
    (VPN_SAVED.to_owned(), vpn_saved()),
    (DOCK_SAVED.to_owned(), dock_saved()),
  ])));
  serve_saved(nm, &saved);
  saved
}

/// How many calls `nm` got to `member`.
fn calls_to(nm: &FakeService, member: &str) -> usize {
  let calls = nm.calls.borrow();
  calls
    .iter()
    .filter(|call| call.split(' ').next() == Some(member))
    .count()
}

/// The Wi-Fi password NetworkManager keeps for each saved connection.
const SECRET: &str = "hunter22-saved";
