//! The watcher, the items it knows and what an item's properties read as.

use super::*;

/// [`sample`] as the tray shows it, at `id`.
fn sample_item(id: &str) -> TrayItem {
  TrayItem {
    id: id.to_owned(),
    app_id: "test-app".into(),
    title: "Test".into(),
    status: TrayStatus::NeedsAttention,
    icon_name: "network-wireless".into(),
    icon_pixmaps: vec![IconPixels::new(
      2,
      1,
      Rc::from(&[255, 1, 2, 3, 255, 4, 5, 6][..]),
    )],
    attention_icon_name: "dialog-warning".into(),
    icon_theme_path: "/nonexistent".into(),
    tooltip: "Connected".into(),
    item_is_menu: true,
    menu: MENU_PATH.into(),
    category: TrayCategory::Hardware,
  }
}

#[test]
fn the_shell_runs_the_watcher_and_shows_an_item_registered_by_name() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let items = shell.cx.tray().items();
  let name = item_name();
  let app = FakeItem::start(&mut shell, &bus, &[name], ITEM_PATH, Some(sample()));
  app.register(&mut shell, name);
  wait_for(&mut shell, "the item", || !items.get_untracked().is_empty());
  let id = format!("{name}{ITEM_PATH}");
  assert_eq!(items.get_untracked(), [sample_item(&id)]);

  // Another host sees it through the watcher, and the watcher describes
  // itself to apps that look first.
  let other = shell.block_on(bus.connect(&[]));
  assert_eq!(registered(&mut shell, &other), [id]);
  let host = watcher_property(&mut shell, &other, "IsStatusNotifierHostRegistered");
  assert_eq!(bool::try_from(host), Ok(true));
  let version = watcher_property(&mut shell, &other, "ProtocolVersion");
  assert_eq!(i32::try_from(version), Ok(0));
  let xml: String = shell
    .block_on(async move {
      let introspect = "org.freedesktop.DBus.Introspectable";
      let call = other.call_method(
        Some(WATCHER),
        WATCHER_PATH,
        Some(introspect),
        "Introspect",
        &(),
      );
      call.await?.body().deserialize::<String>()
    })
    .expect("the watcher's introspection");
  assert!(
    xml.contains(r#"<method name="RegisterStatusNotifierItem">"#),
    "{xml}"
  );
}

#[test]
fn an_item_registered_by_path_is_found_at_its_sender() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let items = shell.cx.tray().items();
  let path = "/org/ayatana/NotificationItem/test";
  let app = FakeItem::start(&mut shell, &bus, &[], path, Some(sample()));
  app.register(&mut shell, path);
  wait_for(&mut shell, "the item", || !items.get_untracked().is_empty());
  let sender = app.connection.unique_name().expect("a unique name");
  assert_eq!(items.get_untracked()[0].id, format!("{sender}{path}"));
}

#[test]
fn a_change_signal_reads_the_item_again_and_only_from_its_app() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let items = shell.cx.tray().items();
  let name = item_name();
  let app = FakeItem::start(&mut shell, &bus, &[name], ITEM_PATH, Some(sample()));
  app.register(&mut shell, name);
  wait_for(&mut shell, "the item", || !items.get_untracked().is_empty());

  if let Some(properties) = app.properties.borrow_mut().as_mut() {
    properties.title = Some("Renamed".into());
  }
  app.emit(&mut shell, "NewTitle");
  let title = || items.get_untracked()[0].title.clone();
  wait_for(&mut shell, "the new title", || title() == "Renamed");
  let reads = app.calls().len();

  // The same signal from another app, at the same path, reads nothing.
  let stranger = shell.block_on(bus.connect(&[]));
  emit_from(&mut shell, &stranger, ITEM_PATH, "NewIcon");
  shell.run_until(Instant::now() + Duration::from_millis(300));
  assert_eq!(app.calls().len(), reads, "{:?}", app.calls());
}

#[test]
fn an_item_that_leaves_the_bus_is_dropped_and_unregistered() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let other = shell.block_on(bus.connect(&[]));
  let heard = listen_to_the_watcher(&mut shell, &other);
  let items = shell.cx.tray().items();
  let name = item_name();
  let app = FakeItem::start(&mut shell, &bus, &[name], ITEM_PATH, Some(sample()));
  app.register(&mut shell, name);
  wait_for(&mut shell, "the item", || !items.get_untracked().is_empty());

  let connection = app.connection.clone();
  shell
    .block_on(connection.close())
    .expect("the app leaves the bus");
  wait_for(&mut shell, "the item to go", || {
    items.get_untracked().is_empty()
  });
  assert_eq!(registered(&mut shell, &other), Vec::<String>::new());
  // Other hosts heard the shell's watcher start, and the item come and go.
  let id = format!("{name}{ITEM_PATH}");
  wait_for(&mut shell, "three signals", || heard.borrow().len() == 3);
  assert_eq!(
    *heard.borrow(),
    [
      "StatusNotifierHostRegistered".to_owned(),
      format!("StatusNotifierItemRegistered {id}"),
      format!("StatusNotifierItemUnregistered {id}"),
    ]
  );
}

/// Every signal the watcher sends, as `listener` hears it: the name, and
/// the item's id if there is one.
fn listen_to_the_watcher(shell: &mut Harness, listener: &Connection) -> Rc<RefCell<Vec<String>>> {
  let heard: Rc<RefCell<Vec<String>>> = Rc::default();
  let rule = zbus::MatchRule::builder()
    .msg_type(Kind::Signal)
    .interface(WATCHER)
    .build()
    .expect("a match rule for the watcher");
  let listener = listener.clone();
  let mut messages = shell
    .block_on(async move { MessageStream::for_match_rule(rule, &listener, None).await })
    .expect("a match on the private bus");
  let sink = Rc::clone(&heard);
  shell.spawn(async move {
    while let Some(Ok(signal)) = poll_fn(|cx| Pin::new(&mut messages).poll_next(cx)).await {
      let member = signal.header().member().map(|member| member.to_string());
      let id = signal.body().deserialize::<String>().ok();
      let line = [member, id]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
      sink.borrow_mut().push(line);
    }
  });
  heard
}

#[test]
fn clicks_and_scrolls_reach_the_item() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let tray = shell.cx.tray();
  let items = tray.items();
  let name = item_name();
  let app = FakeItem::start(&mut shell, &bus, &[name], ITEM_PATH, Some(sample()));
  app.register(&mut shell, name);
  wait_for(&mut shell, "the item", || !items.get_untracked().is_empty());

  let id = items.get_untracked()[0].id.clone();
  tray.activate(&id);
  tray.secondary_activate(&id);
  tray.scroll(&id, -2);
  let calls = || app.calls()[1..].to_vec();
  wait_for(&mut shell, "three calls", || calls().len() == 3);
  assert_eq!(
    calls(),
    [
      "Activate(0, 0)",
      "SecondaryActivate(0, 0)",
      r#"Scroll(-2, "vertical")"#
    ]
  );

  let logs = capture_logs(|| tray.activate("no-such-item"));
  assert!(logs.contains("no such tray item"), "{logs}");
}

/// A watcher another program runs: it lists `items`, writes down each
/// host that registers, and leaves on drop of its connection.
fn fake_watcher(
  shell: &mut Harness,
  bus: &PrivateBus,
  items: Vec<String>,
) -> (Connection, Rc<RefCell<Vec<String>>>) {
  let connection = shell.block_on(bus.connect(&[WATCHER]));
  let hosts: Rc<RefCell<Vec<String>>> = Rc::default();
  let (answering, registered) = (connection.clone(), Rc::clone(&hosts));
  shell.spawn(async move {
    let mut messages = MessageStream::from(&answering);
    while let Some(Ok(call)) = poll_fn(|cx| Pin::new(&mut messages).poll_next(cx)).await {
      let header = call.header();
      if header.message_type() != Kind::MethodCall {
        continue;
      }
      let sent = match header.member().map_or("", |member| member.as_str()) {
        "RegisterStatusNotifierHost" => {
          registered
            .borrow_mut()
            .push(call.body().deserialize().expect("a host name"));
          answering.reply(&header, &()).await
        }
        "Get" => {
          answering
            .reply(&header, &Variant::from(items.clone()))
            .await
        }
        _ => continue,
      };
      sent.expect("the fake watcher's reply");
    }
  });
  (connection, hosts)
}

#[test]
fn another_watcher_is_used_and_taken_over_when_it_leaves() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let (first, second) = (item_name(), item_name());
  let _apps = [first, second]
    .map(|name| FakeItem::start(&mut shell, &bus, &[name], ITEM_PATH, Some(sample())));
  let (first, second) = (
    format!("{first}{ITEM_PATH}"),
    format!("{second}{ITEM_PATH}"),
  );
  let (watcher, hosts) = fake_watcher(&mut shell, &bus, vec![first.clone()]);

  let items = shell.cx.tray().items();
  let ids = || -> Vec<String> {
    items
      .get_untracked()
      .into_iter()
      .map(|item| item.id)
      .collect()
  };
  wait_for(&mut shell, "the listed item", || ids() == [first.clone()]);
  let host = format!("org.kde.StatusNotifierHost-{}", std::process::id());
  assert_eq!(*hosts.borrow(), std::slice::from_ref(&host));

  // Another app can address the watcher's signals to the shell, but they
  // don't count.
  let stranger = shell.block_on(bus.connect(&[]));
  let spoofed = first.clone();
  let logs = capture_logs(|| {
    shell
      .block_on(async move {
        let ask = stranger.call_method(Some(BUS), BUS_PATH, Some(BUS), "GetNameOwner", &host);
        let shell: String = ask.await?.body().deserialize()?;
        let unregistered = "StatusNotifierItemUnregistered";
        let emit = stranger.emit_signal(
          Some(shell.as_str()),
          WATCHER_PATH,
          WATCHER,
          unregistered,
          &spoofed,
        );
        emit.await
      })
      .expect("a signal addressed to the shell");
    shell.run_until(Instant::now() + Duration::from_millis(200));
  });
  assert_eq!(ids(), std::slice::from_ref(&first), "{logs}");

  let announce = |shell: &mut Harness, signal: &'static str, id: &str| {
    let (watcher, id) = (watcher.clone(), id.to_owned());
    shell
      .block_on(async move {
        let emit = watcher.emit_signal(None::<&str>, WATCHER_PATH, WATCHER, signal, &id);
        emit.await
      })
      .expect("a signal from the fake watcher");
  };
  announce(&mut shell, "StatusNotifierItemRegistered", &second);
  wait_for(&mut shell, "the second item", || ids().len() == 2);
  announce(&mut shell, "StatusNotifierItemUnregistered", &first);
  wait_for(&mut shell, "the first item to go", || {
    ids() == [second.clone()]
  });

  // The watcher leaves, and the shell takes its name and keeps the items.
  shell
    .block_on(watcher.clone().close())
    .expect("the fake watcher leaves");
  let other = shell.block_on(bus.connect(&[]));
  let listed = eventually(&mut shell, "the shell's watcher", || {
    let other = other.clone();
    async move {
      let get = (WATCHER, "RegisteredStatusNotifierItems");
      let call = other.call_method(Some(WATCHER), WATCHER_PATH, Some(PROPERTIES), "Get", &get);
      let value = call.await.ok()?.body().deserialize::<OwnedVariant>().ok()?;
      Vec::<String>::try_from(value).ok()
    }
  });
  assert_eq!(listed, std::slice::from_ref(&second));
  assert_eq!(ids(), [second]);
}

#[test]
fn bad_registrations_and_unknown_calls_get_errors() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  shell.cx.tray();
  let app = shell.block_on(bus.connect(&[]));
  let call = |member: &'static str, arg: &'static str| {
    let app = app.clone();
    async move {
      let call = app.call_method(Some(WATCHER), WATCHER_PATH, Some(WATCHER), member, &arg);
      call.await.err().map(|error| error.to_string())
    }
  };
  let refused = eventually(&mut shell, "a refusal from the watcher", || {
    let refusal = call("RegisterStatusNotifierItem", "not a name!");
    async move {
      refusal
        .await
        .filter(|error| !error.contains("ServiceUnknown"))
    }
  });
  assert!(refused.contains("InvalidArgs"), "{refused}");
  let unknown = shell.block_on(call("Frobnicate", "")).expect("an error");
  assert!(unknown.contains("UnknownMethod"), "{unknown}");
}

#[test]
fn an_item_with_wrongly_typed_properties_is_logged_and_not_shown() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let items = shell.cx.tray().items();
  let name = item_name();
  let app = FakeItem::start(&mut shell, &bus, &[name], ITEM_PATH, None);
  let logs = capture_logs(|| {
    app.register(&mut shell, name);
    wait_for(&mut shell, "a read", || !app.calls().is_empty());
    shell.run_until(Instant::now() + Duration::from_millis(100));
  });
  assert!(logs.contains("can't read a tray item"), "{logs}");
  assert_eq!(items.get_untracked(), []);

  // It shows once it sends good properties and says so.
  *app.properties.borrow_mut() = Some(sample());
  app.emit(&mut shell, "NewIcon");
  wait_for(&mut shell, "the item", || items.get_untracked().len() == 1);
}

#[test]
fn a_category_reads_as_the_spec_names_it_and_anything_else_as_application_status() {
  let category = |sent: Option<&str>| {
    let properties = Properties {
      category: sent.map(str::to_owned),
      ..sample()
    };
    properties.into_item("x".into()).category
  };
  assert_eq!(
    category(Some("ApplicationStatus")),
    TrayCategory::ApplicationStatus
  );
  assert_eq!(
    category(Some("Communications")),
    TrayCategory::Communications
  );
  assert_eq!(
    category(Some("SystemServices")),
    TrayCategory::SystemServices
  );
  assert_eq!(category(Some("Hardware")), TrayCategory::Hardware);
  assert_eq!(category(None), TrayCategory::ApplicationStatus);
  let logs = capture_logs_from(tracing::Level::DEBUG, || {
    assert_eq!(category(Some("hardware")), TrayCategory::ApplicationStatus);
  });
  assert!(logs.contains("a tray item's category is unknown"), "{logs}");
}

#[test]
fn bad_pixmaps_are_skipped() {
  let raw = vec![
    (1, 1, vec![255, 0, 0, 0]),
    (2, 2, vec![0; 15]),
    (513, 1, vec![0; 513 * 4]),
    (0, 0, Vec::new()),
    (-1, -1, vec![0; 4]),
  ];
  let kept = super::super::pixmaps("test", raw);
  assert_eq!(kept.len(), 1);
  assert_eq!((kept[0].width, kept[0].height), (1, 1));
}

#[test]
fn registrations_parse_as_the_spec_and_watchers_write_them() {
  use super::super::parse_service;
  let pair = |bus: &str, path: &str| Some((bus.to_owned(), path.to_owned()));
  assert_eq!(
    parse_service("org.kde.StatusNotifierItem-1-1", None),
    pair("org.kde.StatusNotifierItem-1-1", ITEM_PATH)
  );
  assert_eq!(
    parse_service("/org/ayatana/NotificationItem/nm", Some(":1.7")),
    pair(":1.7", "/org/ayatana/NotificationItem/nm")
  );
  assert_eq!(
    parse_service(":1.7/org/ayatana/NotificationItem/nm", None),
    pair(":1.7", "/org/ayatana/NotificationItem/nm")
  );
  assert_eq!(parse_service("/StatusNotifierItem", None), None);
  assert_eq!(parse_service("not a name", None), None);
  assert_eq!(parse_service(":1.7/bad path", None), None);
}

#[test]
fn the_icon_is_the_attention_name_the_name_or_the_closest_pixmap() {
  let pixels = |side: u32| IconPixels::new(side, side, vec![0; (side * side * 4) as usize].into());
  let mut item = sample_item("x");
  item.icon_theme_path.clear();
  let name = |name: &str| Some(IconSource::Name(name.into()));
  // A name comes before pixmaps.
  assert_eq!(item.icon(16), name("dialog-warning"));
  item.status = TrayStatus::Active;
  assert_eq!(item.icon(16), name("network-wireless"));

  // The app's own directory comes first. Where that lacks the name, the
  // name is the app's own, so its pixmaps come next.
  let dir = std::env::temp_dir().join(format!("crabshell-tray-{}", std::process::id()));
  std::fs::create_dir_all(&dir).expect("a temporary directory");
  let file = dir.join("network-wireless.png");
  std::fs::write(&file, b"").expect("an icon file");
  item.icon_theme_path = dir.display().to_string();
  assert_eq!(item.icon(16), Some(IconSource::File(file)));
  item.icon_name = "../network-wireless".into();
  let sent = item.icon_pixmaps[0].clone();
  assert_eq!(item.icon(16), Some(IconSource::Pixels(sent)));
  item.icon_pixmaps.clear();
  assert_eq!(item.icon(16), name("../network-wireless"));
  std::fs::remove_dir_all(&dir).expect("the directory removed");

  item.icon_name.clear();
  item.icon_pixmaps = vec![pixels(16), pixels(22), pixels(48)];
  assert_eq!(item.icon(24), Some(IconSource::Pixels(pixels(22))));
  assert_eq!(item.icon(40), Some(IconSource::Pixels(pixels(48))));
  // The widget's own pick is never made larger if one covers the size.
  assert_eq!(item.icon_covering(22), Some(IconSource::Pixels(pixels(22))));
  assert_eq!(item.icon_covering(24), Some(IconSource::Pixels(pixels(48))));
  assert_eq!(item.icon_covering(64), Some(IconSource::Pixels(pixels(48))));
  item.icon_pixmaps.clear();
  assert_eq!(item.icon(24), None);
}

#[test]
fn the_tray_picks_each_pixmap_for_the_windows_scale() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let mut text = TextSystem::new();
  let items = shell.cx.tray().items();
  let pixmap = |side: i32| (side, side, vec![255; (side * side * 4) as usize]);
  let properties = Properties {
    status: Some("Active".into()),
    icon_name: None,
    icon_theme_path: None,
    attention_icon_name: None,
    icon_pixmap: Some([16, 24, 32, 64].map(pixmap).into()),
    ..sample()
  };
  let name = item_name();
  let app = FakeItem::start(&mut shell, &bus, &[name], ITEM_PATH, Some(properties));
  app.register(&mut shell, name);
  wait_for(&mut shell, "the item", || !items.get_untracked().is_empty());

  // 16 logical pixels, plain and through filters.
  let plain = tray_bar(&mut shell, &mut text);
  let tray = Tray::new()
    .icon_size(16)
    .icon_filters(ImageFilters::new().saturation(0.0));
  let filtered = Window::new(
    &shell.cx,
    PanelWindow::new(&Output::new("DP-1")).child(tray),
  );
  for (scale, side) in [(1.0, 16), (1.25, 24), (1.5, 24), (1.75, 32), (2.0, 32)] {
    for window in [&plain, &filtered] {
      window.set_scale(scale);
      frame(window, &mut text);
    }
    let shown = [
      tray_buttons(&plain)[0].1.clone(),
      Some(tray_images(&filtered)[0].2.clone()),
    ];
    for source in shown {
      let Some(IconSource::Pixels(pixels)) = source else {
        panic!("expected pixels at scale {scale}: {source:?}");
      };
      assert_eq!(pixels.width, side, "at scale {scale}");
    }
  }
}

#[test]
fn pixmaps_past_the_budget_are_dropped_largest_first() {
  let square = |side: i32| (side, side, vec![0; (side * side * 4) as usize]);
  let sides = |kept: Vec<IconPixels>| kept.iter().map(|pixels| pixels.width).collect::<Vec<_>>();
  let kept = super::super::pixmaps("test", vec![square(512), square(16), square(256)]);
  assert_eq!(sides(kept), [16, 256]);
  let kept = super::super::pixmaps("test", vec![square(512)]);
  assert_eq!(sides(kept), [512]);
  let many = super::super::pixmaps("test", (0..64).map(|_| square(512)).collect());
  assert_eq!(many.len(), 1);
}

#[test]
fn a_slow_read_never_overwrites_a_newer_one() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let items = shell.cx.tray().items();
  let name = item_name();
  let app = FakeItem::start(&mut shell, &bus, &[name], ITEM_PATH, Some(sample()));
  app.register(&mut shell, name);
  wait_for(&mut shell, "the item", || !items.get_untracked().is_empty());

  *app.held.borrow_mut() = Some(Vec::new());
  app.emit(&mut shell, "NewTitle");
  app.emit(&mut shell, "NewTitle");
  let held = || app.held.borrow().as_ref().map_or(0, Vec::len);
  wait_for(&mut shell, "two reads", || held() == 2);
  app.answer_held(&mut shell, 1, "Newer");
  let title = || items.get_untracked()[0].title.clone();
  wait_for(&mut shell, "the newer title", || title() == "Newer");
  app.answer_held(&mut shell, 0, "Older");
  shell.run_until(Instant::now() + Duration::from_millis(200));
  assert_eq!(title(), "Newer");
}

#[test]
fn an_item_name_taken_by_another_app_is_read_from_it() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let items = shell.cx.tray().items();
  let name = item_name();
  let first = FakeItem::start(&mut shell, &bus, &[name], ITEM_PATH, Some(sample()));
  first.register(&mut shell, name);
  wait_for(&mut shell, "the item", || !items.get_untracked().is_empty());

  let tray = shell.cx.tray();
  tray.open_menu(&items.get_untracked()[0].id);
  let menu = tray.menu();
  wait_for(&mut shell, "the menu", || menu.get_untracked().is_some());

  // A restarted app takes the name over before it registers again.
  let renamed = Properties {
    title: Some("Second".into()),
    ..sample()
  };
  let second = FakeItem::start(&mut shell, &bus, &[name], ITEM_PATH, Some(renamed));
  let title = || items.get_untracked()[0].title.clone();
  wait_for(&mut shell, "the second app's title", || title() == "Second");
  // The first app's menu closed with it.
  assert_eq!(menu.get_untracked(), None);
  // Its signals count now, and the first app's don't.
  if let Some(properties) = second.properties.borrow_mut().as_mut() {
    properties.title = Some("Third".into());
  }
  let reads = first.calls().len();
  first.emit(&mut shell, "NewTitle");
  second.emit(&mut shell, "NewTitle");
  wait_for(&mut shell, "the third title", || title() == "Third");
  assert_eq!(first.calls().len(), reads);
}

#[test]
fn a_registration_that_wants_no_reply_still_counts() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let items = shell.cx.tray().items();
  let name = item_name();
  let app = FakeItem::start(&mut shell, &bus, &[name], ITEM_PATH, Some(sample()));
  let connection = app.connection.clone();
  eventually(&mut shell, "the shell's watcher", move || {
    let connection = connection.clone();
    async move {
      let ask = connection.call_method(Some(BUS), BUS_PATH, Some(BUS), "GetNameOwner", &WATCHER);
      ask.await.ok()
    }
  });
  let connection = app.connection.clone();
  shell
    .block_on(async move {
      let call = zbus::Message::method_call(WATCHER_PATH, "RegisterStatusNotifierItem")
        .destination(WATCHER)
        .interface(WATCHER)
        .with_flags(zbus::message::Flags::NO_REPLY_EXPECTED)
        .build(&name)?;
      connection.send(&call).await
    })
    .expect("a call that wants no reply");
  wait_for(&mut shell, "the item", || !items.get_untracked().is_empty());
}

#[test]
fn a_frozen_watcher_leaves_the_shell_answering() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  // It owns the name and never reads a message.
  let _frozen = shell.block_on(bus.connect(&[WATCHER]));
  shell.cx.tray();
  let other = shell.block_on(bus.connect(&[]));
  let host = format!("org.kde.StatusNotifierHost-{}", std::process::id());
  let xml = eventually(&mut shell, "an answer from the shell", move || {
    let (other, host) = (other.clone(), host.clone());
    async move {
      let ask = other.call_method(Some(BUS), BUS_PATH, Some(BUS), "GetNameOwner", &host);
      let shell: String = ask.await.ok()?.body().deserialize().ok()?;
      let introspect = "org.freedesktop.DBus.Introspectable";
      let call = other.call_method(
        Some(shell.as_str()),
        WATCHER_PATH,
        Some(introspect),
        "Introspect",
        &(),
      );
      call.await.ok()?.body().deserialize::<String>().ok()
    }
  });
  assert!(xml.contains("StatusNotifierWatcher"));
}

#[test]
fn a_watcher_that_leaves_while_it_is_asked_is_taken_over_quietly() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  // As the old shell on a reload: it leaves with the call unanswered.
  let leaving = shell.block_on(bus.connect(&[WATCHER]));
  let logs = capture_logs(|| {
    shell.cx.tray();
    shell.run_until(Instant::now() + Duration::from_millis(100));
    shell.block_on(leaving.close()).expect("the watcher leaves");
    shell.run_until(Instant::now() + Duration::from_millis(100));
  });
  assert!(logs.contains("another program runs"), "{logs}");
  assert!(logs.contains("running the tray watcher"), "{logs}");
  assert!(!logs.contains("didn't answer"), "{logs}");
}

#[test]
fn an_idle_tray_wakes_nothing() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let items = shell.cx.tray().items();
  let name = item_name();
  let app = FakeItem::start(&mut shell, &bus, &[name], ITEM_PATH, Some(sample()));
  app.register(&mut shell, name);
  wait_for(&mut shell, "the item", || !items.get_untracked().is_empty());
  shell.run_until(Instant::now() + Duration::from_millis(200));

  let wakeups = shell.run_until(Instant::now() + Duration::from_millis(500));
  // The one that ends the run.
  assert_eq!(wakeups, 1);
}

#[test]
fn without_a_session_bus_the_tray_is_empty_and_quiet() {
  let mut shell = Harness::new(offline());
  let items = shell.cx.tray().items();
  assert_eq!(
    shell.run_until(Instant::now() + Duration::from_millis(200)),
    1
  );
  assert_eq!(items.get_untracked(), []);

  let mut shell = Harness::new(Config {
    session_bus: Some(
      "unix:path=/nonexistent/crabshell-test-bus"
        .parse()
        .expect("an address"),
    ),
    ..offline()
  });
  let logs = capture_logs(|| {
    let items = shell.cx.tray().items();
    shell.run_until(Instant::now() + Duration::from_millis(100));
    assert_eq!(items.get_untracked(), []);
  });
  assert!(logs.contains("can't reach the session bus"), "{logs}");
  assert_eq!(
    shell.run_until(Instant::now() + Duration::from_millis(500)),
    1
  );
}

#[test]
fn every_caller_shares_one_tray() {
  let shell = Harness::new(offline());
  let items = shell.cx.tray().items();
  let output = shell.cx.child();
  assert_eq!(output.tray().items(), items);
  output.owner().dispose();
  assert!(items.try_get().is_some());
}

#[test]
fn without_provide_the_tray_is_empty_under_its_context() {
  let cx = Cx::new(Runtime::current().new_owner());
  let items = cx.tray().items();
  assert_eq!(items.get_untracked(), []);
  cx.owner().dispose();
  assert_eq!(items.try_get(), None);
}

#[test]
fn disposing_the_root_frees_the_tray() {
  let runtime = Runtime::current();
  let before = runtime.node_count();
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let items = shell.cx.tray().items();
  let name = item_name();
  let app = FakeItem::start(&mut shell, &bus, &[name], ITEM_PATH, Some(sample()));
  app.register(&mut shell, name);
  wait_for(&mut shell, "the item", || !items.get_untracked().is_empty());
  shell.cx.owner().dispose();
  assert_eq!(runtime.node_count(), before);
  bus.wait_left(&mut shell, WATCHER);
}

#[test]
fn tray_items_paths_strings_and_menu_labels_are_capped() {
  // Object paths over 4 KiB are refused at registration; 4 KiB fits.
  let fit_path = format!("/{}", "a".repeat(4095));
  let over_path = format!("/{}", "a".repeat(4096));
  assert!(super::super::parse_service(&fit_path, Some(":1.9")).is_some());
  assert!(super::super::parse_service(&over_path, Some(":1.9")).is_none());

  // Tray item strings are cut to 4 KiB at a char boundary; oversized paths are dropped.
  let boundary = format!("{}é", "a".repeat(4095));
  let props = Properties {
    id: Some(boundary.clone()),
    title: Some(boundary.clone()),
    status: Some("Active".into()),
    icon_name: Some(boundary.clone()),
    icon_pixmap: None,
    attention_icon_name: Some(boundary.clone()),
    icon_theme_path: Some(over_path.clone()),
    tool_tip: Some((String::new(), Vec::new(), boundary.clone(), String::new())),
    item_is_menu: Some(false),
    menu: Some(over_path.as_str().try_into().expect("an object path")),
    category: None,
  };
  let item = props.into_item(":1.9/Item".into());
  let expected = "a".repeat(4095);
  assert_eq!(item.app_id, expected);
  assert_eq!(item.title, expected);
  assert_eq!(item.icon_name, expected);
  assert_eq!(item.attention_icon_name, expected);
  assert_eq!(item.tooltip, expected);
  assert_eq!(item.icon_theme_path, "");
  assert_eq!(item.menu, "");

  // Menu entry labels are capped at 4 KiB at a char boundary after access-key stripping.
  let label = without_access_keys(&format!("_{boundary}"));
  assert_eq!(label, expected);
  let long_underscores = without_access_keys(&format!("{}é", "__".repeat(4095)));
  assert_eq!(long_underscores.len(), 4095);
  assert_eq!(without_access_keys(&"__".repeat(5000)).len(), 4096);

  // At most 64 items register on the watcher; the 65th is logged and skipped.
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let _items = shell.cx.tray().items();
  let service = shell
    .cx
    .service::<super::super::Service>()
    .expect("provided");
  wait_for(&mut shell, "the watcher", || service.is_watcher());
  let app = shell.block_on(bus.connect(&[]));
  let logs = capture_logs(|| {
    for n in 0..65 {
      let path = format!("/Item{n}");
      let call = app.clone();
      shell
        .block_on(async move {
          call
            .call_method(
              Some(WATCHER),
              WATCHER_PATH,
              Some(WATCHER),
              "RegisterStatusNotifierItem",
              &path,
            )
            .await
        })
        .expect("watcher replies");
    }
  });
  assert!(logs.contains("too many tray items"), "{logs}");
  let list = registered(&mut shell, &app);
  assert_eq!(list.len(), 64);
  assert!(!list.iter().any(|id| id.ends_with("/Item64")));
}
