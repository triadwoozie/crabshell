use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use zbus::{ObjectPath, Variant};

use super::{
  ADAPTER, BATTERY, BLUEZ, BluetoothAdapter, BluetoothAdapterState, BluetoothDevice,
  BluetoothDeviceState, DEVICE,
};
use crate::dbus::OBJECT_MANAGER;
use crate::testing::{
  FakeService, Harness, PrivateBus, capture_logs, capture_logs_from, offline, reply, watch_logs,
};
use crate::{Config, ServicesExt};

const HCI0: &str = "/org/bluez/hci0";
const HCI1: &str = "/org/bluez/hci1";
const HEADSET: &str = "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_01";
const MOUSE: &str = "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_02";
/// A device whose path sorts before the others.
const KEYBOARD: &str = "/org/bluez/hci0/dev_00_11_22_33_44_55";

type Props = Vec<(&'static str, Variant<'static>)>;

fn online(bus: &PrivateBus) -> Config {
  Config {
    system_bus: Some(bus.address.parse().expect("dbus-daemon's address")),
    ..offline()
  }
}

fn path(path: &'static str) -> Variant<'static> {
  Variant::from(ObjectPath::try_from(path).expect("a path"))
}

/// A device on hci0, paired and not connected.
fn device(address: &'static str, alias: Option<&'static str>, name: Option<&'static str>) -> Props {
  let mut props = vec![
    ("Address", Variant::from(address)),
    ("Icon", Variant::from("input-mouse")),
    ("Adapter", path(HCI0)),
    ("Connected", Variant::from(false)),
    ("Paired", Variant::from(true)),
    ("Trusted", Variant::from(false)),
    ("RSSI", Variant::from(-60i16)),
  ];
  props.extend(alias.map(|alias| ("Alias", Variant::from(alias))));
  props.extend(name.map(|name| ("Name", Variant::from(name))));
  props
}

/// BlueZ with one adapter, a headset with a battery and a mouse, the way
/// bluetoothd exports them, with objects of its own beside them.
fn fake_bluez(shell: &mut Harness, bus: &PrivateBus) -> FakeService {
  let bluez = FakeService::start(shell, bus, BLUEZ);
  bluez.add("/org/bluez", "org.bluez.AgentManager1", &[]);
  bluez.add(
    HCI0,
    ADAPTER,
    &[
      ("Address", Variant::from("00:1A:7D:DA:71:13")),
      ("Alias", Variant::from("laptop")),
      ("Name", Variant::from("BlueZ 5.79")),
      ("Powered", Variant::from(true)),
      ("Discovering", Variant::from(false)),
    ],
  );
  let headset = device("AA:BB:CC:DD:EE:01", Some("headset"), Some("WH-1000XM4"));
  bluez.add(HEADSET, DEVICE, &headset);
  bluez.add(HEADSET, BATTERY, &[("Percentage", Variant::from(80u8))]);
  let service = format!("{HEADSET}/service0001");
  bluez.add(&service, "org.bluez.GattService1", &[]);
  bluez.add(
    MOUSE,
    DEVICE,
    &device("AA:BB:CC:DD:EE:02", None, Some("mouse")),
  );
  bluez.own(shell);
  bluez
}

/// What `fake_bluez`'s devices show as.
fn headset() -> BluetoothDevice {
  BluetoothDevice {
    path: HEADSET.into(),
    adapter: HCI0.into(),
    address: "AA:BB:CC:DD:EE:01".into(),
    name: "headset".into(),
    icon: "input-mouse".into(),
    connected: false,
    state: BluetoothDeviceState::Disconnected,
    paired: true,
    trusted: false,
    battery: Some(80),
  }
}

fn mouse() -> BluetoothDevice {
  BluetoothDevice {
    path: MOUSE.into(),
    address: "AA:BB:CC:DD:EE:02".into(),
    name: "mouse".into(),
    battery: None,
    ..headset()
  }
}

/// BlueZ's `InterfacesAdded` for `path`, which says it now has
/// `interfaces`.
fn added(
  bluez: &FakeService,
  shell: &mut Harness,
  at: &'static str,
  interfaces: Vec<(&'static str, Props)>,
) {
  let interfaces = interfaces
    .into_iter()
    .map(|(interface, props)| (interface, props.into_iter().collect::<HashMap<_, _>>()))
    .collect::<HashMap<_, _>>();
  let body = (ObjectPath::try_from(at).expect("a path"), interfaces);
  bluez.emit(shell, "/", OBJECT_MANAGER, "InterfacesAdded", body);
}

/// BlueZ's `InterfacesRemoved` for `path`.
fn removed(
  bluez: &FakeService,
  shell: &mut Harness,
  at: &'static str,
  interfaces: Vec<&'static str>,
) {
  let body = (ObjectPath::try_from(at).expect("a path"), interfaces);
  bluez.emit(shell, "/", OBJECT_MANAGER, "InterfacesRemoved", body);
}

fn wait_for(shell: &mut Harness, what: &str, done: impl Fn() -> bool) {
  shell.retry_until(what, done, |_| {});
}

#[test]
fn adapters_and_devices_show_in_path_order() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let _bluez = fake_bluez(&mut shell, &bus);
  let bluetooth = shell.cx.bluetooth();
  let (adapters, devices) = (bluetooth.adapters(), bluetooth.devices());
  wait_for(&mut shell, "the devices", || {
    devices.get_untracked().len() == 2
  });
  assert_eq!(
    adapters.get_untracked(),
    [BluetoothAdapter {
      path: HCI0.into(),
      name: "laptop".into(),
      address: "00:1A:7D:DA:71:13".into(),
      powered: true,
      state: BluetoothAdapterState::Enabled,
      discovering: false,
    }]
  );
  assert_eq!(devices.get_untracked(), [headset(), mouse()]);
}

#[test]
fn devices_come_and_go_as_bluez_says() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let bluez = fake_bluez(&mut shell, &bus);
  let devices = shell.cx.bluetooth().devices();
  wait_for(&mut shell, "the devices", || {
    devices.get_untracked().len() == 2
  });

  let keyboard = device("00:11:22:33:44:55", None, None);
  added(&bluez, &mut shell, KEYBOARD, vec![(DEVICE, keyboard)]);
  wait_for(&mut shell, "the keyboard", || {
    devices.get_untracked().len() == 3
  });
  let first = devices.get_untracked()[0].clone();
  assert_eq!(first.path, KEYBOARD, "in path order");
  assert_eq!(first.name, "00:11:22:33:44:55", "no alias or name");

  let battery = vec![("Percentage", Variant::from(40u8))];
  added(&bluez, &mut shell, MOUSE, vec![(BATTERY, battery)]);
  wait_for(&mut shell, "the mouse's battery", || {
    devices.get_untracked()[2].battery == Some(40)
  });
  removed(&bluez, &mut shell, MOUSE, vec![BATTERY]);
  wait_for(&mut shell, "no battery", || {
    devices.get_untracked()[2].battery.is_none()
  });
  assert_eq!(devices.get_untracked()[2].name, "mouse", "the mouse stays");

  removed(&bluez, &mut shell, KEYBOARD, vec![DEVICE]);
  wait_for(&mut shell, "no keyboard", || {
    devices.get_untracked() == [headset(), mouse()]
  });
}

#[test]
fn property_changes_show() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let bluez = fake_bluez(&mut shell, &bus);
  let bluetooth = shell.cx.bluetooth();
  let (adapters, devices) = (bluetooth.adapters(), bluetooth.devices());
  wait_for(&mut shell, "the devices", || {
    devices.get_untracked().len() == 2
  });

  bluez.set(
    &mut shell,
    HEADSET,
    DEVICE,
    &[("Connected", Variant::from(true))],
  );
  wait_for(&mut shell, "a connected headset", || {
    devices.get_untracked()[0].connected
  });
  bluez.set(
    &mut shell,
    HEADSET,
    BATTERY,
    &[("Percentage", Variant::from(75u8))],
  );
  wait_for(&mut shell, "the new battery level", || {
    devices.get_untracked()[0].battery == Some(75)
  });
  bluez.set(
    &mut shell,
    HCI0,
    ADAPTER,
    &[("Discovering", Variant::from(true))],
  );
  wait_for(&mut shell, "discovering", || {
    adapters.get_untracked()[0].discovering
  });
  let expected = BluetoothDevice {
    connected: true,
    state: BluetoothDeviceState::Connected,
    battery: Some(75),
    ..headset()
  };
  assert_eq!(
    devices.get_untracked(),
    [expected, mouse()],
    "the rest stays"
  );
}

#[test]
fn an_adapters_state_is_its_power_state_or_else_whether_it_is_powered() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let bluez = fake_bluez(&mut shell, &bus);
  let adapters = shell.cx.bluetooth().adapters();
  let state = || {
    adapters
      .get_untracked()
      .first()
      .map(|adapter| adapter.state)
  };
  // As an older BlueZ, which has no PowerState.
  wait_for(&mut shell, "the adapter", || {
    state() == Some(BluetoothAdapterState::Enabled)
  });
  bluez.set(
    &mut shell,
    HCI0,
    ADAPTER,
    &[("Powered", Variant::from(false))],
  );
  wait_for(&mut shell, "disabled", || {
    state() == Some(BluetoothAdapterState::Disabled)
  });

  for (sent, read) in [
    ("off-enabling", BluetoothAdapterState::Enabling),
    ("on", BluetoothAdapterState::Enabled),
    ("on-disabling", BluetoothAdapterState::Disabling),
    ("off-blocked", BluetoothAdapterState::Blocked),
    ("off", BluetoothAdapterState::Disabled),
  ] {
    let power_state = [("PowerState", Variant::from(sent))];
    bluez.set(&mut shell, HCI0, ADAPTER, &power_state);
    wait_for(&mut shell, sent, || state() == Some(read));
  }
  // One BlueZ may add later reads as whether it is powered.
  let logs = capture_logs_from(tracing::Level::DEBUG, || {
    let changed = [
      ("PowerState", Variant::from("on-sleeping")),
      ("Powered", Variant::from(true)),
    ];
    bluez.set(&mut shell, HCI0, ADAPTER, &changed);
    wait_for(&mut shell, "enabled", || {
      state() == Some(BluetoothAdapterState::Enabled)
    });
  });
  assert!(logs.contains("an unknown power state"), "{logs}");
}

#[test]
fn a_device_connects_and_disconnects_while_its_call_is_out() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let bluez = fake_bluez(&mut shell, &bus);
  for member in ["Connect", "Disconnect"] {
    bluez.on(member, |call| reply(call, &()));
  }
  let bluetooth = shell.cx.bluetooth();
  let devices = bluetooth.devices();
  wait_for(&mut shell, "the devices", || {
    devices.get_untracked().len() == 2
  });
  let state = || devices.get_untracked()[0].state;

  // A connect that BlueZ answers without connecting.
  bluez.hold();
  bluetooth.connect(HEADSET);
  assert_eq!(state(), BluetoothDeviceState::Connecting, "at once");
  wait_for(&mut shell, "the call", || bluez.held() == 1);
  assert_eq!(state(), BluetoothDeviceState::Connecting);
  bluez.release(&mut shell);
  wait_for(&mut shell, "the answer", || {
    state() == BluetoothDeviceState::Disconnected
  });

  // One that connects before BlueZ answers.
  bluez.hold();
  bluetooth.connect(HEADSET);
  wait_for(&mut shell, "the call", || bluez.held() == 1);
  let connected = [("Connected", Variant::from(true))];
  bluez.set(&mut shell, HEADSET, DEVICE, &connected);
  wait_for(&mut shell, "connected", || {
    state() == BluetoothDeviceState::Connected
  });
  bluez.release(&mut shell);
  shell.run_until(Instant::now() + Duration::from_millis(100));
  assert_eq!(state(), BluetoothDeviceState::Connected);

  // A disconnect over a connect: the connect's answer leaves it
  // disconnecting.
  bluez.hold();
  bluetooth.connect(HEADSET);
  bluetooth.disconnect(HEADSET);
  assert_eq!(state(), BluetoothDeviceState::Disconnecting);
  wait_for(&mut shell, "both calls", || bluez.held() == 2);
  bluez.release_first(&mut shell);
  shell.run_until(Instant::now() + Duration::from_millis(100));
  assert_eq!(state(), BluetoothDeviceState::Disconnecting);
  let disconnected = [("Connected", Variant::from(false))];
  bluez.set(&mut shell, HEADSET, DEVICE, &disconnected);
  wait_for(&mut shell, "disconnected", || {
    state() == BluetoothDeviceState::Disconnected
  });
  bluez.release(&mut shell);
  shell.run_until(Instant::now() + Duration::from_millis(100));
  assert_eq!(state(), BluetoothDeviceState::Disconnected);
  assert!(!devices.get_untracked()[0].connected);

  // BlueZ leaving ends the call that was out.
  bluez.hold();
  bluetooth.connect(HEADSET);
  wait_for(&mut shell, "the call", || bluez.held() == 1);
  bluez.leave(&mut shell);
  wait_for(&mut shell, "no devices", || {
    devices.get_untracked().is_empty()
  });
  let _again = fake_bluez(&mut shell, &bus);
  wait_for(&mut shell, "the devices again", || {
    devices.get_untracked().len() == 2
  });
  assert_eq!(state(), BluetoothDeviceState::Disconnected);
}

#[test]
fn a_change_the_other_way_leaves_the_call_out() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let bluez = fake_bluez(&mut shell, &bus);
  for member in ["Connect", "Disconnect"] {
    bluez.on(member, |call| reply(call, &()));
  }
  let bluetooth = shell.cx.bluetooth();
  let devices = bluetooth.devices();
  wait_for(&mut shell, "the devices", || {
    devices.get_untracked().len() == 2
  });
  let state = || devices.get_untracked()[0].state;
  let connected = |shell: &mut Harness, connected: bool| {
    let changed = [("Connected", Variant::from(connected))];
    bluez.set(shell, HEADSET, DEVICE, &changed);
    wait_for(shell, "the change", || {
      devices.get_untracked()[0].connected == connected
    });
  };

  // The connect lands while the disconnect after it is out.
  bluez.hold();
  bluetooth.connect(HEADSET);
  bluetooth.disconnect(HEADSET);
  wait_for(&mut shell, "both calls", || bluez.held() == 2);
  connected(&mut shell, true);
  assert_eq!(state(), BluetoothDeviceState::Disconnecting);
  connected(&mut shell, false);
  assert_eq!(state(), BluetoothDeviceState::Disconnected);
  bluez.release(&mut shell);

  // And the other way round.
  connected(&mut shell, true);
  bluez.hold();
  bluetooth.disconnect(HEADSET);
  bluetooth.connect(HEADSET);
  wait_for(&mut shell, "both calls", || bluez.held() == 2);
  connected(&mut shell, false);
  assert_eq!(state(), BluetoothDeviceState::Connecting);
  // The connect's answer ends it, even with no change to where it went.
  bluez.release(&mut shell);
  wait_for(&mut shell, "the answers", || {
    state() == BluetoothDeviceState::Disconnected
  });
}

#[test]
fn an_effect_that_connects_sends_one_call() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let bluez = fake_bluez(&mut shell, &bus);
  bluez.on("Connect", |call| reply(call, &()));
  let bluetooth = shell.cx.bluetooth();
  let devices = bluetooth.devices();
  wait_for(&mut shell, "the devices", || {
    devices.get_untracked().len() == 2
  });
  let wanted = shell.cx.signal(false);
  let runs = Rc::new(Cell::new(0));
  let counted = Rc::clone(&runs);
  let auto = bluetooth.clone();
  // The connect shows at once, but the effect reads none of it.
  shell.cx.effect(move || {
    counted.set(counted.get() + 1);
    if wanted.get() {
      auto.connect(HEADSET);
    }
  });
  shell.run_until(Instant::now() + Duration::from_millis(50));
  wanted.set(true);
  // The loop flushes after it wakes, so the effect runs at the end of this.
  shell.run_until(Instant::now() + Duration::from_millis(10));
  shell.run_until(Instant::now() + Duration::from_millis(500));
  let calls = bluez.calls.borrow();
  let connects = calls.iter().filter(|call| call.starts_with("Connect"));
  assert_eq!(connects.count(), 1, "{calls:?}");
  assert_eq!(runs.get(), 2, "once at first and once for `wanted`");
}

#[test]
fn methods_reach_bluez_and_a_refusal_is_logged() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let bluez = fake_bluez(&mut shell, &bus);
  for member in ["StartDiscovery", "StopDiscovery", "Connect", "Disconnect"] {
    bluez.on(member, |call| reply(call, &()));
  }
  bluez.on("Pair", |call| {
    let error = zbus::Message::error(&call.header(), "org.bluez.Error.AuthenticationFailed");
    Some(error.build(&("Authentication Failed",)))
  });
  let forgotten = Rc::new(RefCell::new(Vec::new()));
  let sink = Rc::clone(&forgotten);
  bluez.on("RemoveDevice", move |call| {
    let device: zbus::OwnedObjectPath = call.body().deserialize().ok()?;
    sink.borrow_mut().push(device.to_string());
    reply(call, &())
  });
  let bluetooth = shell.cx.bluetooth();
  let (adapters, devices) = (bluetooth.adapters(), bluetooth.devices());
  wait_for(&mut shell, "the devices", || {
    devices.get_untracked().len() == 2
  });

  let logs = capture_logs(|| {
    bluetooth.set_powered(HCI0, false);
    bluetooth.start_discovery(HCI0);
    bluetooth.stop_discovery(HCI0);
    bluetooth.connect(HEADSET);
    bluetooth.disconnect(HEADSET);
    bluetooth.pair(MOUSE);
    bluetooth.set_trusted(MOUSE, true);
    bluetooth.forget(MOUSE);
    let calls = Rc::clone(&bluez.calls);
    wait_for(&mut shell, "every call", || calls.borrow().len() == 8);
    wait_for(&mut shell, "the adapter off and the mouse trusted", || {
      !adapters.get_untracked()[0].powered && devices.get_untracked()[1].trusted
    });
    // The refusal's reply, after the call.
    shell.run_until(Instant::now() + Duration::from_millis(100));
  });
  let mut calls = bluez.calls.borrow().clone();
  calls.sort();
  assert_eq!(
    calls,
    [
      format!("Connect {HEADSET}"),
      format!("Disconnect {HEADSET}"),
      format!("Pair {MOUSE}"),
      format!("RemoveDevice {HCI0}"),
      format!("Set {HCI0} Powered"),
      format!("Set {MOUSE} Trusted"),
      format!("StartDiscovery {HCI0}"),
      format!("StopDiscovery {HCI0}"),
    ]
  );
  assert_eq!(*forgotten.borrow(), [MOUSE]);
  assert!(logs.contains("AuthenticationFailed"), "{logs}");
  assert_eq!(logs.matches("refused").count(), 1, "{logs}");
}

#[test]
fn bluez_leaving_empties_the_lists_and_coming_back_fills_them() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let bluez = fake_bluez(&mut shell, &bus);
  let bluetooth = shell.cx.bluetooth();
  let (adapters, devices) = (bluetooth.adapters(), bluetooth.devices());
  wait_for(&mut shell, "the devices", || {
    devices.get_untracked().len() == 2
  });

  bluez.leave(&mut shell);
  wait_for(&mut shell, "empty lists", || {
    devices.get_untracked().is_empty() && adapters.get_untracked().is_empty()
  });

  let _again = fake_bluez(&mut shell, &bus);
  wait_for(&mut shell, "the devices again", || {
    devices.get_untracked() == [headset(), mouse()] && adapters.get_untracked().len() == 1
  });
}

#[test]
fn signals_from_another_program_are_ignored() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let _bluez = fake_bluez(&mut shell, &bus);
  let devices = shell.cx.bluetooth().devices();
  wait_for(&mut shell, "the devices", || {
    devices.get_untracked().len() == 2
  });
  // Not BlueZ, but saying a device came and one connected, aimed at every
  // connection on the bus, the shell's too, which no match rule filters.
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
      let connected =
        crate::dbus::Props::from([("Connected".to_owned(), Variant::from(true).try_to_owned()?)]);
      let keyboard = HashMap::from([(DEVICE, connected.clone())]);
      let keyboard = (ObjectPath::try_from(KEYBOARD)?, keyboard);
      for name in names.iter().filter(|name| name.starts_with(':')) {
        let destination = Some(name.as_str());
        let changed = (DEVICE, &connected, Vec::<String>::new());
        let properties = crate::dbus::PROPERTIES;
        impostor
          .emit_signal(
            destination,
            HEADSET,
            properties,
            "PropertiesChanged",
            &changed,
          )
          .await?;
        impostor
          .emit_signal(
            destination,
            "/",
            OBJECT_MANAGER,
            "InterfacesAdded",
            &keyboard,
          )
          .await?;
      }
      zbus::Result::Ok(())
    })
    .expect("the impostor's signals");
  shell.run_until(Instant::now() + Duration::from_millis(200));
  assert_eq!(devices.get_untracked(), [headset(), mouse()]);
}

#[test]
fn wrong_types_read_as_defaults() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let bluez = fake_bluez(&mut shell, &bus);
  bluez.add(
    HCI0,
    ADAPTER,
    &[
      ("Alias", Variant::from(7u32)),
      ("Powered", Variant::from("yes")),
    ],
  );
  bluez.add(
    HEADSET,
    DEVICE,
    &[
      ("Address", Variant::from("AA:BB:CC:DD:EE:01")),
      ("Alias", Variant::from(7u32)),
      ("Adapter", Variant::from(HCI0)),
      ("Connected", Variant::from(1u32)),
    ],
  );
  bluez.add(HEADSET, BATTERY, &[("Percentage", Variant::from(150u8))]);
  bluez.add(MOUSE, BATTERY, &[("Percentage", Variant::from("full"))]);
  let bluetooth = shell.cx.bluetooth();
  let (adapters, devices) = (bluetooth.adapters(), bluetooth.devices());
  wait_for(&mut shell, "the devices", || {
    devices.get_untracked().len() == 2
  });
  let adapter = adapters.get_untracked()[0].clone();
  assert_eq!((adapter.name.as_str(), adapter.powered), ("", false));
  let headset = devices.get_untracked()[0].clone();
  assert_eq!(headset.name, "AA:BB:CC:DD:EE:01");
  assert_eq!(headset.adapter, "", "a string, not an object path");
  assert!(!headset.connected);
  assert_eq!(headset.state, BluetoothDeviceState::Disconnected);
  assert_eq!(headset.battery, Some(100), "clamped");
  assert_eq!(devices.get_untracked()[1].battery, None);
}

#[test]
fn at_most_16_adapters_and_256_devices_are_kept() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let bluez = FakeService::start(&mut shell, &bus, BLUEZ);
  for n in 0..20 {
    bluez.add(&format!("/org/bluez/hci{n:02}"), ADAPTER, &[]);
  }
  for n in 0..300 {
    let at = format!("{HCI0}/dev_{n:03}");
    bluez.add(&at, DEVICE, &[("Address", Variant::from(format!("{n}")))]);
  }
  bluez.own(&mut shell);
  let bluetooth = shell.cx.bluetooth();
  let (adapters, devices) = (bluetooth.adapters(), bluetooth.devices());
  wait_for(&mut shell, "the devices", || {
    !devices.get_untracked().is_empty()
  });
  assert_eq!(adapters.get_untracked().len(), 16);
  assert_eq!(adapters.get_untracked()[15].path, "/org/bluez/hci15");
  assert_eq!(devices.get_untracked().len(), 256);
  assert_eq!(
    devices.get_untracked()[255].address,
    "255",
    "the first in path order"
  );

  // A device past the cap shows when it sorts earlier, and a connected
  // one shows first, whatever its path.
  added(&bluez, &mut shell, KEYBOARD, vec![(DEVICE, Vec::new())]);
  wait_for(&mut shell, "the keyboard", || {
    devices
      .get_untracked()
      .iter()
      .any(|device| device.path == KEYBOARD)
  });
  assert_eq!(devices.get_untracked().len(), 256);
  let far = "/org/bluez/hci0/dev_299";
  bluez.set(
    &mut shell,
    far,
    DEVICE,
    &[("Connected", Variant::from(true))],
  );
  wait_for(&mut shell, "the far device, connected", || {
    devices
      .get_untracked()
      .iter()
      .any(|device| device.path == far)
  });
  assert_eq!(devices.get_untracked().len(), 256);
}

#[test]
fn only_what_adapters_and_devices_are_is_asked_of_the_bus() {
  use crate::dbus::Daemon;

  // Every rule names BlueZ and either the object manager or one of the
  // three interfaces read, so its media, GATT values and other
  // programs' notifications never reach the shell.
  let rules = super::BluetoothService::rules();
  assert_eq!(rules.len(), 4, "{rules:?}");
  assert!(rules.iter().all(|rule| rule.contains("sender='org.bluez'")));
  assert!(rules[0].contains("interface='org.freedesktop.DBus.ObjectManager'"));
  for (rule, interface) in rules[1..]
    .iter()
    .zip([ADAPTER, DEVICE, "org.bluez.Battery1"])
  {
    assert!(rule.contains("member='PropertiesChanged'"), "{rule}");
    assert!(rule.contains(&format!("arg0='{interface}'")), "{rule}");
  }
}

#[test]
fn an_idle_bluez_wakes_nothing_and_none_at_all_is_quiet() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let _bluez = fake_bluez(&mut shell, &bus);
  let devices = shell.cx.bluetooth().devices();
  wait_for(&mut shell, "the devices", || {
    devices.get_untracked().len() == 2
  });
  shell.run_until(Instant::now() + Duration::from_millis(200));
  assert_eq!(
    shell.run_until(Instant::now() + Duration::from_millis(500)),
    1
  );

  // A system bus with no BlueZ on it.
  let quiet = PrivateBus::start();
  let mut shell = Harness::new(online(&quiet));
  let devices = shell.cx.bluetooth().devices();
  shell.run_until(Instant::now() + Duration::from_millis(200));
  assert_eq!(devices.get_untracked(), []);
  assert_eq!(
    shell.run_until(Instant::now() + Duration::from_millis(500)),
    1
  );

  let mut shell = Harness::new(offline());
  let logs = capture_logs(|| {
    let bluetooth = shell.cx.bluetooth();
    bluetooth.connect(HEADSET);
    assert_eq!(
      shell.run_until(Instant::now() + Duration::from_millis(200)),
      1
    );
    assert_eq!(bluetooth.adapters().get_untracked(), []);
  });
  assert!(logs.contains("no system bus"), "{logs}");
}

fn adapter_props(powered: bool, discovering: bool) -> Props {
  vec![
    ("Address", Variant::from("00:1A:7D:DA:71:14")),
    ("Alias", Variant::from("dongle")),
    ("Powered", Variant::from(powered)),
    ("Discovering", Variant::from(discovering)),
  ]
}

fn calls_to(bluez: &FakeService, method: &str, path: &str) -> usize {
  let target = format!("{method} {path}");
  bluez
    .calls
    .borrow()
    .iter()
    .filter(|entry| *entry == &target)
    .count()
}

fn wait_for_calls(
  shell: &mut Harness,
  bluez: &FakeService,
  method: &str,
  path: &str,
  count: usize,
) {
  let target = format!("{method} {path}");
  let calls = Rc::clone(&bluez.calls);
  wait_for(shell, &format!("{count}x {target}"), || {
    calls
      .borrow()
      .iter()
      .filter(|entry| *entry == &target)
      .count()
      == count
  });
}

fn allow_discovery(bluez: &FakeService) {
  for member in ["StartDiscovery", "StopDiscovery"] {
    bluez.on(member, |call| reply(call, &()));
  }
}

#[test]
fn discoveries_share_one_session_that_stops_with_the_last_context() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let bluez = FakeService::start(&mut shell, &bus, BLUEZ);
  bluez.add(HCI0, ADAPTER, &adapter_props(true, false));
  bluez.add(HCI1, ADAPTER, &adapter_props(true, false));
  allow_discovery(&bluez);
  bluez.own(&mut shell);

  let adapters = shell.cx.bluetooth().adapters();
  wait_for(&mut shell, "both adapters", || {
    adapters.get_untracked().len() == 2
  });
  shell.settle();
  assert_eq!(calls_to(&bluez, "StartDiscovery", HCI0), 0);

  let before_nodes = crabshell_reactive::Runtime::current().node_count();
  let (menu, panel) = (shell.cx.child(), shell.cx.child());
  let _first: super::BluetoothDiscovery = menu.bluetooth().discovery();
  let _second = panel.bluetooth().discovery();

  wait_for_calls(&mut shell, &bluez, "StartDiscovery", HCI0, 1);
  shell.settle();
  assert_eq!(calls_to(&bluez, "StartDiscovery", HCI0), 1);
  assert_eq!(calls_to(&bluez, "StartDiscovery", HCI1), 0);
  assert_eq!(calls_to(&bluez, "StopDiscovery", HCI0), 0);

  menu.owner().dispose();
  shell.settle();
  assert_eq!(
    calls_to(&bluez, "StopDiscovery", HCI0),
    0,
    "panel's discovery still lives"
  );

  panel.owner().dispose();
  wait_for_calls(&mut shell, &bluez, "StopDiscovery", HCI0, 1);
  shell.settle();
  assert_eq!(calls_to(&bluez, "StartDiscovery", HCI0), 1);
  assert_eq!(calls_to(&bluez, "StopDiscovery", HCI0), 1);
  assert_eq!(
    crabshell_reactive::Runtime::current().node_count(),
    before_nodes,
    "disposing both contexts frees their discovery guards"
  );
  assert_eq!(
    shell.run_until(Instant::now() + Duration::from_millis(300)),
    1,
    "nothing wakes once the last discovery goes"
  );
}

#[test]
fn discovery_leaves_external_discovery_alone_and_takes_over_when_it_ends() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let bluez = FakeService::start(&mut shell, &bus, BLUEZ);
  // Another program, such as bluetoothctl, already started discovery.
  bluez.add(HCI0, ADAPTER, &adapter_props(true, true));
  allow_discovery(&bluez);
  bluez.own(&mut shell);

  let adapters = shell.cx.bluetooth().adapters();
  wait_for(&mut shell, "the discovering adapter", || {
    adapters
      .get_untracked()
      .first()
      .is_some_and(|a| a.discovering)
  });

  let drawer = shell.cx.child();
  drawer.bluetooth().discovery();
  shell.settle();
  assert_eq!(calls_to(&bluez, "StartDiscovery", HCI0), 0);
  assert_eq!(calls_to(&bluez, "StopDiscovery", HCI0), 0);

  drawer.owner().dispose();
  shell.settle();
  assert_eq!(
    calls_to(&bluez, "StopDiscovery", HCI0),
    0,
    "never stops a discovery another program started"
  );

  // If the other program stops while a guard still lives, this shell takes over.
  let second = shell.cx.child();
  second.bluetooth().discovery();
  shell.settle();
  assert_eq!(calls_to(&bluez, "StartDiscovery", HCI0), 0);

  bluez.set(
    &mut shell,
    HCI0,
    ADAPTER,
    &[("Discovering", Variant::from(false))],
  );
  wait_for_calls(&mut shell, &bluez, "StartDiscovery", HCI0, 1);

  second.owner().dispose();
  wait_for_calls(&mut shell, &bluez, "StopDiscovery", HCI0, 1);
  assert_eq!(calls_to(&bluez, "StartDiscovery", HCI0), 1);
  assert_eq!(calls_to(&bluez, "StopDiscovery", HCI0), 1);
}

#[test]
fn discovery_starts_when_bluez_an_adapter_or_power_arrives() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let drawer = shell.cx.child();
  let bluetooth = drawer.bluetooth();
  let adapters = bluetooth.adapters();
  // Asked before BlueZ runs at all.
  bluetooth.discovery();
  shell.settle();

  let bluez = FakeService::start(&mut shell, &bus, BLUEZ);
  allow_discovery(&bluez);
  bluez.own(&mut shell);
  shell.settle();
  assert_eq!(calls_to(&bluez, "StartDiscovery", HCI0), 0);

  // An adapter appears powered off: still nothing sent.
  added(
    &bluez,
    &mut shell,
    HCI0,
    vec![(ADAPTER, adapter_props(false, false))],
  );
  wait_for(&mut shell, "unpowered hci0", || {
    adapters.get_untracked().len() == 1
  });
  shell.settle();
  assert_eq!(calls_to(&bluez, "StartDiscovery", HCI0), 0);

  // Powering it on starts discovery.
  bluez.set(
    &mut shell,
    HCI0,
    ADAPTER,
    &[("Powered", Variant::from(true))],
  );
  wait_for_calls(&mut shell, &bluez, "StartDiscovery", HCI0, 1);

  // Powering off clears our discovery without sending StopDiscovery;
  // powering back on starts it again.
  bluez.set(
    &mut shell,
    HCI0,
    ADAPTER,
    &[("Powered", Variant::from(false))],
  );
  wait_for(&mut shell, "hci0 off", || {
    !adapters.get_untracked()[0].powered
  });
  shell.settle();
  assert_eq!(calls_to(&bluez, "StopDiscovery", HCI0), 0);

  bluez.set(
    &mut shell,
    HCI0,
    ADAPTER,
    &[("Powered", Variant::from(true))],
  );
  wait_for_calls(&mut shell, &bluez, "StartDiscovery", HCI0, 2);

  // Removing hci0 and adding a powered hci1 moves discovery to hci1.
  removed(&bluez, &mut shell, HCI0, vec![ADAPTER]);
  wait_for(&mut shell, "hci0 removed", || {
    adapters.get_untracked().is_empty()
  });
  shell.settle();
  assert_eq!(calls_to(&bluez, "StopDiscovery", HCI0), 0);

  added(
    &bluez,
    &mut shell,
    HCI1,
    vec![(ADAPTER, adapter_props(true, false))],
  );
  wait_for_calls(&mut shell, &bluez, "StartDiscovery", HCI1, 1);

  drawer.owner().dispose();
  wait_for_calls(&mut shell, &bluez, "StopDiscovery", HCI1, 1);
  assert_eq!(calls_to(&bluez, "StopDiscovery", HCI0), 0);
  assert_eq!(calls_to(&bluez, "StopDiscovery", HCI1), 1);
}

#[test]
fn discovery_logs_bluez_errors_once_without_retrying_in_a_loop() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let bluez = fake_bluez(&mut shell, &bus);
  let fail = Rc::new(Cell::new(true));
  let should_fail = Rc::clone(&fail);
  bluez.on("StartDiscovery", move |call| {
    if should_fail.get() {
      let error = zbus::Message::error(&call.header(), "org.bluez.Error.NotReady");
      Some(error.build(&("Resource Not Ready",)))
    } else {
      reply(call, &())
    }
  });
  bluez.on("StopDiscovery", |call| reply(call, &()));

  let adapters = shell.cx.bluetooth().adapters();
  wait_for(&mut shell, "the adapter", || {
    adapters.get_untracked().len() == 1
  });

  let drawer = shell.cx.child();
  let second = shell.cx.child();
  let logs = watch_logs(|logs| {
    drawer.bluetooth().discovery();
    wait_for(&mut shell, "the refusal logged", || {
      logs().contains("NotReady")
    });
    // Unrelated updates and a second guard must not retry in a loop.
    second.bluetooth().discovery();
    bluez.set(&mut shell, HCI0, ADAPTER, &[("Alias", Variant::from("bt"))]);
    bluez.set(
      &mut shell,
      HCI0,
      ADAPTER,
      &[("Discovering", Variant::from(false))],
    );
    bluez.set(
      &mut shell,
      HEADSET,
      DEVICE,
      &[("Connected", Variant::from(true))],
    );
    shell.settle();
  });
  assert_eq!(calls_to(&bluez, "StartDiscovery", HCI0), 1);
  assert_eq!(logs.matches("NotReady").count(), 1, "{logs}");

  // Dropping both guards sends no StopDiscovery because StartDiscovery failed.
  drawer.owner().dispose();
  second.owner().dispose();
  shell.settle();
  assert_eq!(calls_to(&bluez, "StopDiscovery", HCI0), 0);

  // A fresh guard after all previous guards went tries again and succeeds.
  fail.set(false);
  let fresh = shell.cx.child();
  fresh.bluetooth().discovery();
  wait_for_calls(&mut shell, &bluez, "StartDiscovery", HCI0, 2);
  fresh.owner().dispose();
  wait_for_calls(&mut shell, &bluez, "StopDiscovery", HCI0, 1);
}

#[test]
fn discovery_in_flight_start_and_stop_settle_in_order() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let bluez = fake_bluez(&mut shell, &bus);
  allow_discovery(&bluez);

  let adapters = shell.cx.bluetooth().adapters();
  wait_for(&mut shell, "the adapter", || {
    adapters.get_untracked().len() == 1
  });

  // Guard goes before StartDiscovery replies: StopDiscovery waits for it.
  bluez.hold();
  let first = shell.cx.child();
  first.bluetooth().discovery();
  wait_for(&mut shell, "StartDiscovery held", || bluez.held() == 1);
  first.owner().dispose();
  shell.settle();
  assert_eq!(
    calls_to(&bluez, "StopDiscovery", HCI0),
    0,
    "waits for StartDiscovery to finish before stopping"
  );
  bluez.release(&mut shell);
  wait_for_calls(&mut shell, &bluez, "StopDiscovery", HCI0, 1);

  // A new guard opens while StopDiscovery is in flight: StartDiscovery
  // runs once StopDiscovery replies.
  let second = shell.cx.child();
  second.bluetooth().discovery();
  wait_for_calls(&mut shell, &bluez, "StartDiscovery", HCI0, 2);
  shell.settle();

  bluez.hold();
  second.owner().dispose();
  wait_for(&mut shell, "StopDiscovery held", || bluez.held() == 1);
  let third = shell.cx.child();
  third.bluetooth().discovery();
  shell.settle();
  assert_eq!(calls_to(&bluez, "StartDiscovery", HCI0), 2);
  bluez.release(&mut shell);
  wait_for_calls(&mut shell, &bluez, "StartDiscovery", HCI0, 3);

  third.owner().dispose();
  wait_for_calls(&mut shell, &bluez, "StopDiscovery", HCI0, 3);
}

#[test]
fn discovery_on_a_disposed_context_does_nothing_and_says_so() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let bluez = fake_bluez(&mut shell, &bus);
  allow_discovery(&bluez);
  let menu = shell.cx.child();
  let bluetooth = menu.bluetooth();
  let adapters = bluetooth.adapters();
  wait_for(&mut shell, "the adapter", || {
    !adapters.get_untracked().is_empty()
  });
  menu.owner().dispose();
  let logs = capture_logs(|| {
    bluetooth.discovery();
  });
  assert!(
    logs.contains(
      "Bluetooth::discovery (called at crates/crabshell-services/src/bluetooth/tests.rs:"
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
  assert_eq!(calls_to(&bluez, "StartDiscovery", HCI0), 0);
}

#[test]
fn discovery_restarts_when_bluez_comes_back_and_skips_stop_if_ended_externally() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let bluez = fake_bluez(&mut shell, &bus);
  allow_discovery(&bluez);
  let adapters = shell.cx.bluetooth().adapters();
  wait_for(&mut shell, "the adapter", || {
    !adapters.get_untracked().is_empty()
  });

  let drawer = shell.cx.child();
  drawer.bluetooth().discovery();
  wait_for_calls(&mut shell, &bluez, "StartDiscovery", HCI0, 1);

  // BlueZ leaves and returns while the guard still lives.
  bluez.leave(&mut shell);
  wait_for(&mut shell, "empty adapters", || {
    adapters.get_untracked().is_empty()
  });
  let again = fake_bluez(&mut shell, &bus);
  allow_discovery(&again);
  wait_for_calls(&mut shell, &again, "StartDiscovery", HCI0, 1);

  // If discovery turns true and then false externally while our guard lives,
  // we neither retry in a loop nor send a failing StopDiscovery on drop.
  again.set(
    &mut shell,
    HCI0,
    ADAPTER,
    &[("Discovering", Variant::from(true))],
  );
  wait_for(&mut shell, "discovering true", || {
    adapters.get_untracked()[0].discovering
  });
  again.set(
    &mut shell,
    HCI0,
    ADAPTER,
    &[("Discovering", Variant::from(false))],
  );
  wait_for(&mut shell, "discovering false", || {
    !adapters.get_untracked()[0].discovering
  });
  shell.settle();
  assert_eq!(calls_to(&again, "StartDiscovery", HCI0), 1);

  drawer.owner().dispose();
  shell.settle();
  assert_eq!(calls_to(&again, "StopDiscovery", HCI0), 0);
}

#[test]
fn unread_bluetooth_properties_are_not_retained() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let bluez = fake_bluez(&mut shell, &bus);
  bluez.add(
    HCI0,
    ADAPTER,
    &[
      ("Alias", Variant::from("host")),
      ("Address", Variant::from("00:11:22:33:44:55")),
      ("Powered", Variant::from(true)),
      ("Modalias", Variant::from("usb:v1D6Bp0246d0548")),
    ],
  );
  bluez.add(
    HEADSET,
    DEVICE,
    &[
      ("Adapter", path(HCI0)),
      ("Address", Variant::from("AA:BB:CC:DD:EE:01")),
      ("Name", Variant::from("Headset")),
      ("RSSI", Variant::from(-55i16)),
      ("TxPower", Variant::from(4i16)),
    ],
  );
  let extra_keys: Vec<String> = (0..500).map(|n| format!("Unused{n}")).collect();
  let mut battery_props: Vec<(&str, Variant<'_>)> = vec![
    ("Percentage", Variant::from(80u8)),
    ("UnusedBattery", Variant::from("blob")),
  ];
  for key in &extra_keys {
    battery_props.push((key.as_str(), Variant::from(1u8)));
  }
  bluez.add(HEADSET, BATTERY, &battery_props);
  let bt = shell.cx.bluetooth();
  let devices = bt.devices();
  wait_for(&mut shell, "the device", || {
    devices.get_untracked().iter().any(|d| d.path == HEADSET)
  });

  // Unread properties arriving via PropertiesChanged are also discarded.
  bluez.set(
    &mut shell,
    HEADSET,
    DEVICE,
    &[
      ("RSSI", Variant::from(-40i16)),
      ("Alias", Variant::from("Pods")),
    ],
  );
  wait_for(&mut shell, "renamed device", || {
    devices
      .get_untracked()
      .iter()
      .any(|d| d.path == HEADSET && d.name == "Pods")
  });

  let service = shell
    .cx
    .service::<super::BluetoothService>()
    .expect("provided");
  let state = service.state.borrow();
  let objects = &state.as_ref().expect("started").objects;
  let adapter = objects[HCI0].adapter.as_ref().expect("adapter");
  assert!(!adapter.contains_key("Modalias"));
  let device = objects[HEADSET].device.as_ref().expect("device");
  assert!(!device.contains_key("RSSI"));
  assert!(!device.contains_key("TxPower"));
  let battery = objects[HEADSET].battery.as_ref().expect("battery");
  assert!(!battery.contains_key("UnusedBattery"));
  assert!(
    battery.capacity() <= 16,
    "backing map should shrink after filtering, got capacity {}",
    battery.capacity()
  );
}
