//! Saved connections and their secrets.

use super::*;

/// What `home_saved` shows as.
fn home_shown() -> SavedConnection {
  SavedConnection {
    uuid: HOME_UUID.into(),
    id: "home".into(),
    kind: "802-11-wireless".into(),
    ssid: Some("home".into()),
    settings: serde_json::json!({
      "connection": { "id": "home", "uuid": HOME_UUID, "type": "802-11-wireless" },
      "802-11-wireless": { "ssid": [104, 111, 109, 101], "mode": "infrastructure", "hidden": false },
      "802-11-wireless-security": { "key-mgmt": "wpa-psk" },
      "ipv4": {
        "method": "manual",
        "address-data": [{ "address": "192.168.1.5", "prefix": 24 }],
        "route-metric": -1,
      },
    }),
  }
}

fn vpn_shown() -> SavedConnection {
  SavedConnection {
    uuid: VPN_UUID.into(),
    id: "work".into(),
    kind: "vpn".into(),
    ssid: None,
    settings: serde_json::json!({
      "connection": { "id": "work", "uuid": VPN_UUID, "type": "vpn" },
      "vpn": { "data": { "gateway": "vpn.example.org" } },
    }),
  }
}

fn dock_shown() -> SavedConnection {
  SavedConnection {
    uuid: DOCK_UUID.into(),
    id: "dock".into(),
    kind: "802-3-ethernet".into(),
    ssid: None,
    settings: serde_json::json!({
      "connection": { "id": "dock", "uuid": DOCK_UUID, "type": "802-3-ethernet" },
    }),
  }
}

#[test]
fn saved_connections_are_read_on_the_first_ask_without_secrets() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let nm = fake_nm(&mut shell, &bus);
  let _saved = saved(&nm);
  let network = shell.cx.network();
  let devices = network.devices();
  wait_for(&mut shell, "the devices", || {
    !devices.get_untracked().is_empty()
  });
  shell.run_until(Instant::now() + Duration::from_millis(100));
  assert_eq!(calls_to(&nm, "ListConnections"), 0, "not asked yet");

  let list = network.saved_connections();
  let logs = capture_logs_from(tracing::Level::TRACE, || {
    wait_for(&mut shell, "the saved connections", || {
      list.get_untracked().len() == 3
    });
    let again = shell.cx.network().saved_connections();
    shell.run_until(Instant::now() + Duration::from_millis(100));
    assert_eq!(again.get_untracked().len(), 3);
  });
  assert_eq!(
    list.get_untracked(),
    [home_shown(), vpn_shown(), dock_shown()],
    "in NetworkManager's numbering"
  );
  assert_eq!(calls_to(&nm, "ListConnections"), 1, "read once");
  assert!(!logs.contains(SECRET), "{logs}");
  assert!(!format!("{:?}", list.get_untracked()).contains(SECRET));
  assert_eq!(calls_to(&nm, "GetSecrets"), 0, "secrets never asked for");
}

#[test]
fn saved_connections_follow_networkmanager() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let nm = fake_nm(&mut shell, &bus);
  let saved = saved(&nm);
  let list = shell.cx.network().saved_connections();
  wait_for(&mut shell, "the saved connections", || {
    list.get_untracked().len() == 3
  });

  saved
    .borrow_mut()
    .insert(HOME_SAVED.to_owned(), home_saved_renamed());
  nm.emit(&mut shell, HOME_SAVED, SAVED, "Updated", ());
  wait_for(&mut shell, "the new name", || {
    list.get_untracked()[0].id == "home 5G"
  });

  let attic = "/org/freedesktop/NetworkManager/Settings/11";
  let attic_saved = settings(vec![about("attic", "a77c", "802-11-wireless")]);
  saved.borrow_mut().insert(attic.to_owned(), attic_saved);
  let path = ObjectPath::try_from(attic).expect("a path");
  nm.emit(
    &mut shell,
    SETTINGS_PATH,
    SETTINGS,
    "NewConnection",
    (path,),
  );
  wait_for(&mut shell, "the attic", || list.get_untracked().len() == 4);
  assert_eq!(list.get_untracked()[3].id, "attic");

  saved.borrow_mut().remove(VPN_SAVED);
  let path = ObjectPath::try_from(VPN_SAVED).expect("a path");
  let removed = "ConnectionRemoved";
  nm.emit(&mut shell, SETTINGS_PATH, SETTINGS, removed, (path,));
  wait_for(&mut shell, "no VPN", || list.get_untracked().len() == 3);
  assert!(
    list
      .get_untracked()
      .iter()
      .all(|saved| saved.uuid != VPN_UUID)
  );

  nm.leave(&mut shell);
  wait_for(&mut shell, "nothing", || list.get_untracked().is_empty());
  let _again = fake_nm_with(&mut shell, &bus, |nm| drop(self::saved(nm)));
  wait_for(&mut shell, "everything again", || {
    list.get_untracked() == [home_shown(), vpn_shown(), dock_shown()]
  });
}

/// `home_saved`, renamed.
fn home_saved_renamed() -> HashMap<String, crate::dbus::Props> {
  let mut home = home_saved();
  let id = Variant::from("home 5G").try_to_owned().expect("owned");
  home
    .get_mut("connection")
    .expect("a connection group")
    .insert("id".to_owned(), id);
  home
}

#[test]
fn forget_and_clear_secrets_find_the_connection_by_its_uuid() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let nm = fake_nm(&mut shell, &bus);
  let _saved = saved(&nm);
  let network = shell.cx.network();
  let devices = network.devices();
  wait_for(&mut shell, "the devices", || {
    !devices.get_untracked().is_empty()
  });

  let logs = capture_logs(|| {
    network.forget(HOME_UUID);
    network.clear_secrets(VPN_UUID);
    network.forget("no-such-uuid");
    let calls = Rc::clone(&nm.calls);
    wait_for(&mut shell, "every call", || calls.borrow().len() == 5);
    shell.run_until(Instant::now() + Duration::from_millis(100));
  });
  let mut calls = nm.calls.borrow().clone();
  calls.sort();
  assert_eq!(
    calls,
    [
      format!("ClearSecrets {VPN_SAVED}"),
      format!("Delete {HOME_SAVED}"),
      format!("GetConnectionByUuid {SETTINGS_PATH}"),
      format!("GetConnectionByUuid {SETTINGS_PATH}"),
      format!("GetConnectionByUuid {SETTINGS_PATH}"),
    ]
  );
  assert!(logs.contains("InvalidConnection"), "{logs}");
  assert_eq!(logs.matches("refused").count(), 1, "{logs}");
}

#[test]
fn added_and_updated_settings_reach_networkmanager_typed_and_secrets_are_never_logged() {
  type Settings = HashMap<String, HashMap<String, OwnedVariant>>;
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let nm = fake_nm(&mut shell, &bus);
  let _saved = saved(&nm);
  let bodies = Rc::new(RefCell::new(Vec::new()));
  // What came, as the psk and the SSID's type, never kept past the test.
  let note = |sink: &Rc<RefCell<Vec<String>>>, call: &zbus::Message| {
    let settings: Settings = call.body().deserialize().ok()?;
    let psk = settings.get("802-11-wireless-security")?.get("psk")?;
    let ssid = settings.get("802-11-wireless")?.get("ssid")?;
    let (path, signature) = (call.header().path()?.to_string(), ssid.value_signature());
    let psk = <&str>::try_from(&**psk).ok()?;
    sink
      .borrow_mut()
      .push(format!("{} {path} {psk} {signature}", named(call)));
    Some(())
  };
  let sink = Rc::clone(&bodies);
  nm.on("AddConnection", move |call| {
    note(&sink, call)?;
    reply(
      call,
      &ObjectPath::try_from("/org/freedesktop/NetworkManager/Settings/12").ok()?,
    )
  });
  let sink = Rc::clone(&bodies);
  nm.on("Update", move |call| {
    note(&sink, call)?;
    let name = "org.freedesktop.NetworkManager.Settings.Connection.InvalidProperty";
    let error = zbus::Message::error(&call.header(), name);
    Some(error.build(&("802-11-wireless-security.psk: property is invalid",)))
  });
  let network = shell.cx.network();
  let devices = network.devices();
  wait_for(&mut shell, "the devices", || {
    !devices.get_untracked().is_empty()
  });
  let cafe = serde_json::json!({
    "connection": { "id": "cafe", "type": "802-11-wireless" },
    "802-11-wireless": { "ssid": [99, 97, 102, 233] },
    "802-11-wireless-security": { "key-mgmt": "wpa-psk", "psk": SECRET },
  });
  let mut wrong = cafe.clone();
  wrong["ipv4"] = serde_json::json!({ "dns": [-1] });

  let logs = capture_logs_from(tracing::Level::TRACE, || {
    network.add_connection(&cafe);
    network.update_connection(HOME_UUID, &cafe);
    network.add_connection(&wrong);
    network.update_connection(HOME_UUID, &serde_json::json!([SECRET]));
    let calls = Rc::clone(&nm.calls);
    wait_for(&mut shell, "every call", || calls.borrow().len() == 3);
    // The refusal's reply, after the call.
    shell.run_until(Instant::now() + Duration::from_millis(100));
  });
  let mut calls = nm.calls.borrow().clone();
  calls.sort();
  assert_eq!(
    calls,
    [
      format!("AddConnection {SETTINGS_PATH}"),
      format!("GetConnectionByUuid {SETTINGS_PATH}"),
      format!("Update {HOME_SAVED}"),
    ]
  );
  assert_eq!(
    *bodies.borrow(),
    [
      format!("{SETTINGS}.AddConnection {SETTINGS_PATH} {SECRET} ay"),
      format!("{SAVED}.Update {HOME_SAVED} {SECRET} ay"),
    ]
  );
  assert!(logs.contains("InvalidProperty"), "{logs}");
  assert!(
    logs.contains("ipv4.dns: an array with an item of another type"),
    "{logs}"
  );
  assert!(
    logs.contains("settings aren't an object of groups"),
    "{logs}"
  );
  assert_eq!(logs.matches("nothing sent").count(), 2, "{logs}");
  assert!(!logs.contains(SECRET), "{logs}");
}

#[test]
fn at_most_256_saved_connections_are_read_the_first_by_number() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let nm = fake_nm(&mut shell, &bus);
  let saved = (1..=260).map(|n| {
    let about = about(&format!("c{n}"), &format!("uuid-{n}"), "vpn");
    (format!("{SETTINGS_PATH}/{n}"), settings(vec![about]))
  });
  let saved = Rc::new(RefCell::new(saved.collect::<BTreeMap<_, _>>()));
  serve_saved(&nm, &saved);
  let list = shell.cx.network().saved_connections();
  wait_for(&mut shell, "the saved connections", || {
    !list.get_untracked().is_empty()
  });
  let list = list.get_untracked();
  assert_eq!(list.len(), 256);
  assert_eq!(list[9].id, "c10");
  assert_eq!(list[255].id, "c256");
  assert_eq!(calls_to(&nm, "GetSettings"), 256);
}

#[test]
fn settings_past_1_mib_kept_and_replies_past_64_kib_are_left_out() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let nm = fake_nm(&mut shell, &bus);
  // Each with a certificate of 8,000 bytes inside, as 802.1X may keep,
  // which takes about 250 KiB once each byte is a JSON number. The
  // third's reply is too big.
  let saved = (1..=21).map(|n| {
    let size = if n == 3 { 70_000 } else { 8_000 };
    let cert = ("ca-cert", Variant::from(vec![b'x'; size]));
    let about = about(&format!("c{n}"), &format!("uuid-{n}"), "802-11-wireless");
    let groups = vec![about, ("802-1x", vec![cert])];
    (format!("{SETTINGS_PATH}/{n}"), settings(groups))
  });
  let saved = Rc::new(RefCell::new(saved.collect::<BTreeMap<_, _>>()));
  serve_saved(&nm, &saved);
  let list = shell.cx.network().saved_connections();
  let logs = capture_logs(|| {
    wait_for(&mut shell, "the saved connections", || {
      !list.get_untracked().is_empty()
    });
  });
  let list = list.get_untracked();
  assert_eq!(list.len(), 20, "the big one left out");
  assert_eq!(list[2].id, "c4");
  assert!(weight(&list) <= 1024 * 1024, "{} bytes kept", weight(&list));
  // Four fit in 1 MiB, and a fifth doesn't.
  let kept = list.iter().take_while(|saved| !saved.settings.is_null());
  assert_eq!(kept.count(), 4, "{logs}");
  assert_eq!(list[3].settings["802-1x"]["ca-cert"][7_999], 120);
  assert!(list[4..].iter().all(|saved| saved.settings.is_null()));
  assert_eq!(list[19].uuid, "uuid-21", "still listed");
  assert!(logs.contains("too big"), "{logs}");
  assert!(logs.contains("past 1 MiB"), "{logs}");
}

#[test]
fn names_count_toward_the_1_mib_too() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let nm = fake_nm(&mut shell, &bus);
  // Names of 5,000 bytes each, 1.25 MiB of them over 256 connections.
  let saved = (1..=256).map(|n| {
    let id = format!("{n:x<5000}");
    let about = about(&id, &format!("uuid-{n}"), "vpn");
    (format!("{SETTINGS_PATH}/{n}"), settings(vec![about]))
  });
  let saved = Rc::new(RefCell::new(saved.collect::<BTreeMap<_, _>>()));
  serve_saved(&nm, &saved);
  let list = shell.cx.network().saved_connections();
  let logs = capture_logs(|| {
    wait_for(&mut shell, "the saved connections", || {
      !list.get_untracked().is_empty()
    });
  });
  let list = list.get_untracked();
  assert!(weight(&list) <= 1024 * 1024, "{} bytes kept", weight(&list));
  assert!(list.len() < 256, "{}", list.len());
  assert_eq!(list[0].uuid, "uuid-1", "the first kept");
  assert!(logs.contains("left out"), "{logs}");
}

/// About the memory `list` keeps: each connection and its strings, and
/// each JSON value, string and key in its settings.
fn weight(list: &[SavedConnection]) -> usize {
  use serde_json::Value;

  fn json(value: &Value) -> usize {
    let inside = match value {
      Value::String(text) => text.len(),
      Value::Array(items) => items.iter().map(json).sum(),
      Value::Object(entries) => entries
        .iter()
        .map(|(key, value)| size_of::<String>() + key.len() + json(value))
        .sum(),
      _ => 0,
    };
    size_of::<Value>() + inside
  }
  let strings = |saved: &SavedConnection| {
    let ssid = saved.ssid.as_ref().map_or(0, String::len);
    saved.uuid.len() + saved.id.len() + saved.kind.len() + ssid
  };
  let each = |saved| size_of::<SavedConnection>() + strings(saved) + json(&saved.settings);
  list.iter().map(each).sum()
}

#[test]
fn dbus_values_read_as_plain_json() {
  use super::super::saved::json;
  use serde_json::json;

  let nested = Variant::Variant(Box::new(Variant::from(7u32)));
  let path = Variant::from(ObjectPath::try_from("/a/b").expect("a path"));
  let signature = Variant::from(zbus::Signature::try_from("a{sv}").expect("a signature"));
  let numbers = HashMap::from([(1u32, "one")]);
  let structure = Variant::from((1u8, "two", vec![3i16]));
  let values = [
    (Variant::from(1.5f64), json!(1.5)),
    (Variant::from(f64::NAN), json!(null)),
    (Variant::from(u64::MAX), json!(u64::MAX)),
    (Variant::from(i16::MIN), json!(i16::MIN)),
    (nested, json!(7)),
    (path, json!("/a/b")),
    (signature, json!("a{sv}")),
    (Variant::from(numbers), json!({ "1": "one" })),
    (structure, json!([1, "two", [3]])),
  ];
  for (value, expected) in values {
    assert_eq!(json(&value, &mut 0), expected, "{value:?}");
  }

  // What each keeps: a value each, and the bytes of strings and keys.
  let node = size_of::<serde_json::Value>();
  let mut cost = 0;
  json(&Variant::from(HashMap::from([("ab", "xyz")])), &mut cost);
  assert_eq!(cost, 2 * node + size_of::<String>() + 2 + 3);
  let mut cost = 0;
  json(&Variant::Variant(Box::new(Variant::from(7u32))), &mut cost);
  assert_eq!(cost, node, "the variant around it costs nothing");
}

#[test]
fn saved_connections_ask_the_bus_only_for_their_own_signals() {
  use crate::dbus::Daemon;

  let rules = super::super::saved::SavedConnections::rules();
  assert_eq!(
    rules,
    [
      format!("type='signal',sender='{NM}',path='{SETTINGS_PATH}',interface='{SETTINGS}'"),
      format!("type='signal',sender='{NM}',interface='{SAVED}',member='Updated'"),
    ]
  );
}
