//! Joining a network or a wired device, and why one failed.

use super::*;

#[test]
fn an_open_network_with_no_saved_connection_gets_a_new_one() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let nm = fake_nm(&mut shell, &bus);
  nm.on("ActivateConnection", |call| {
    let name = "org.freedesktop.NetworkManager.UnknownConnection";
    Some(zbus::Message::error(&call.header(), name).build(&("no connection",)))
  });
  let added = Rc::new(RefCell::new(None));
  let sink = Rc::clone(&added);
  nm.on("AddAndActivateConnection", move |call| {
    type Settings = HashMap<String, HashMap<String, OwnedVariant>>;
    let (settings, _, _): (Settings, OwnedObjectPath, OwnedObjectPath) =
      call.body().deserialize().ok()?;
    let mut groups: Vec<String> = settings.keys().cloned().collect();
    groups.sort();
    *sink.borrow_mut() = Some(groups);
    let made = (
      ObjectPath::try_from(HOME_CONNECTION).ok()?,
      ObjectPath::try_from(HOME_CONNECTION).ok()?,
    );
    reply(call, &made)
  });
  let network = shell.cx.network();
  let networks = network.wifi_networks();
  wait_for(&mut shell, "the networks", || {
    networks.get_untracked().len() == 3
  });
  network.connect(&library(), None);
  wait_for(&mut shell, "a new connection", || added.borrow().is_some());
  assert_eq!(
    added.borrow().clone(),
    Some(vec!["802-11-wireless".to_owned()])
  );

  // A secured one with no saved connection needs its password.
  let logs = capture_logs(|| {
    network.connect(&home(), None);
    shell.run_until(Instant::now() + Duration::from_millis(300));
  });
  assert!(logs.contains("no saved connection"), "{logs}");
}

#[test]
fn a_wired_device_connects_through_a_saved_connection_or_a_new_one() {
  const WIRED: &str = "/org/freedesktop/NetworkManager/Devices/9";
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let nm = fake_nm(&mut shell, &bus);
  let asked = Rc::new(RefCell::new(Vec::new()));
  let sink = Rc::clone(&asked);
  nm.on("ActivateConnection", move |call| {
    let (connection, device, at): (OwnedObjectPath, OwnedObjectPath, OwnedObjectPath) =
      call.body().deserialize().ok()?;
    let mut asked = sink.borrow_mut();
    asked.push(format!("saved {connection} {device} {at}"));
    if asked.len() == 1 {
      return reply(call, &ObjectPath::try_from(HOME_CONNECTION).ok()?);
    }
    let name = "org.freedesktop.NetworkManager.UnknownConnection";
    Some(zbus::Message::error(&call.header(), name).build(&("no connection",)))
  });
  let sink = Rc::clone(&asked);
  nm.on("AddAndActivateConnection", move |call| {
    type Settings = HashMap<String, HashMap<String, OwnedVariant>>;
    let (settings, device, at): (Settings, OwnedObjectPath, OwnedObjectPath) =
      call.body().deserialize().ok()?;
    let line = format!("new {} {device} {at}", settings.len());
    sink.borrow_mut().push(line);
    let made = ObjectPath::try_from(HOME_CONNECTION).ok()?;
    reply(call, &(made.clone(), made))
  });
  let network = shell.cx.network();
  let networks = network.wifi_networks();
  wait_for(&mut shell, "the networks", || {
    networks.get_untracked().len() == 3
  });
  let logs = capture_logs(|| network.connect_device("not a path"));
  assert!(logs.contains("no such network device"), "{logs}");
  network.connect_device(WIRED);
  wait_for(&mut shell, "a call", || asked.borrow().len() == 1);
  network.connect_device(WIRED);
  wait_for(&mut shell, "a new connection", || asked.borrow().len() == 3);
  let saved = format!("saved / {WIRED} /");
  let new = format!("new 0 {WIRED} /");
  assert_eq!(*asked.borrow(), [saved.clone(), saved, new]);
}

/// An access point's properties as the service keeps them, from
/// `Flags`, `WpaFlags` and `RsnFlags`.
fn point_props(flags: (u32, u32, u32)) -> crate::dbus::Props {
  let point = access_point(b"ap", 60, flags);
  let owned = point
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.try_to_owned()));
  owned.map(|(k, v)| (k, v.expect("owned"))).collect()
}

#[test]
fn security_comes_from_the_strongest_key_management() {
  use WifiSecurity::*;

  let flags = [
    ((0, 0, 0), Open, false),
    ((1, 0, 0), Wep, true),
    // TKIP and PSK on WPA.
    ((1, 0x144, 0), WpaPsk, true),
    ((1, 0x244, 0), WpaEap, true),
    // WPA and WPA2 mixed reads as WPA2.
    ((1, 0x144, 0x188), Wpa2Psk, true),
    ((1, 0, 0x288), Wpa2Eap, true),
    // PSK beside 802.1X: a password will do.
    ((1, 0, 0x388), Wpa2Psk, true),
    ((1, 0, 0x488), Sae, true),
    // WPA2 and WPA3 transition: SAE before PSK.
    ((1, 0, 0x588), Sae, true),
    ((1, 0, 0x2288), Wpa3SuiteB192, true),
    // Enhanced Open, and the open side of its transition mode.
    ((1, 0, 0x888), Owe, false),
    ((0, 0, 0x1000), Owe, false),
    // RSN with no key management known.
    ((1, 0, 0x88), Unknown, false),
  ];
  for (flags, security, secured) in flags {
    let props = point_props(flags);
    assert_eq!(super::super::security(&props), security, "{flags:x?}");
    assert_eq!(super::super::secured(security), secured, "{security:?}");
  }
}

#[test]
fn failure_reasons_follow_networkmanagers_numbers() {
  use ConnectionFailReason::*;

  let reasons = [
    (7, NoSecrets),
    (8, WifiClientDisconnected),
    (9, WifiClientFailed),
    (10, WifiClientFailed),
    (11, WifiAuthTimeout),
    (53, WifiNetworkLost),
    // A DHCP failure, and none given.
    (17, Unknown),
    (0, Unknown),
  ];
  for (reason, expected) in reasons {
    assert_eq!(super::super::fail_reason(reason), expected, "{reason}");
  }
}

#[test]
fn a_failure_shows_until_the_next_try() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let nm = fake_nm(&mut shell, &bus);
  let devices = shell.cx.network().devices();
  wait_for(&mut shell, "the devices", || {
    !devices.get_untracked().is_empty()
  });
  let state = |state: u32, reason: u32| {
    [
      ("State", Variant::from(state)),
      ("StateReason", Variant::from((state, reason))),
    ]
  };
  let wlan = || devices.get_untracked()[0].clone();

  // No password: NetworkManager asks for secrets nobody gives.
  nm.set(&mut shell, WLAN, DEVICE, &state(120, 7));
  wait_for(&mut shell, "the failure", || {
    wlan().fail_reason == Some(ConnectionFailReason::NoSecrets)
  });
  assert_eq!(wlan().state, NetworkState::Disconnected);
  // It moves on to disconnected with no reason, and the failure stays.
  nm.set(&mut shell, WLAN, DEVICE, &state(30, 0));
  nm.set(&mut shell, WLAN, WIRELESS, &[("Mode", Variant::from(0u32))]);
  wait_for(&mut shell, "the later change", || {
    wlan().wifi_mode == WifiMode::Unknown
  });
  assert_eq!(wlan().fail_reason, Some(ConnectionFailReason::NoSecrets));

  nm.set(&mut shell, WLAN, DEVICE, &state(40, 0));
  wait_for(&mut shell, "the next try", || {
    wlan().state == NetworkState::Connecting
  });
  assert_eq!(wlan().fail_reason, None);

  nm.set(&mut shell, WLAN, DEVICE, &state(120, 53));
  wait_for(&mut shell, "a network gone", || {
    wlan().fail_reason == Some(ConnectionFailReason::WifiNetworkLost)
  });
  assert_eq!(devices.get_untracked()[1].fail_reason, None, "only its own");
}
