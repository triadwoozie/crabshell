//! An item's menu over D-Bus.

use super::*;

/// [`sample_menu`] with its first entry called `label`.
fn renamed_menu(label: &str) -> Layout {
  let mut layout = sample_menu();
  layout.2[0].0.1.label = Some(label.into());
  layout
}

/// [`sample_menu`] as the tray shows it.
fn sample_entries() -> Vec<MenuEntry> {
  let entry = |id, label: &str| MenuEntry {
    id,
    label: label.into(),
    separator: false,
    enabled: true,
    toggle: None,
    checked: false,
    submenu: false,
    children: Vec::new(),
  };
  vec![
    entry(1, "Connect"),
    MenuEntry {
      separator: true,
      ..entry(2, "")
    },
    MenuEntry {
      toggle: Some(MenuToggle::Checkmark),
      checked: true,
      ..entry(3, "Wi-Fi")
    },
    MenuEntry {
      enabled: false,
      submenu: true,
      children: vec![MenuEntry {
        toggle: Some(MenuToggle::Radio),
        ..entry(6, "A_B")
      }],
      ..entry(5, "More")
    },
    MenuEntry {
      submenu: true,
      ..entry(7, "Later")
    },
  ]
}

#[test]
fn a_menu_opens_after_about_to_show_and_reads_the_layout() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let (app, id) = one_item(&mut shell, &bus);
  let tray = shell.cx.tray();
  let menu = tray.menu();
  assert_eq!(menu.get_untracked(), None);

  tray.open_menu(&id);
  wait_for(&mut shell, "the menu", || menu.get_untracked().is_some());
  let expected = TrayMenu {
    item: id,
    entries: sample_entries(),
  };
  assert_eq!(menu.get_untracked(), Some(expected));
  let names =
    r#"["type", "label", "enabled", "visible", "toggle-type", "toggle-state", "children-display"]"#;
  assert_eq!(
    app.calls()[1..],
    [
      "AboutToShow(0)".to_owned(),
      format!("GetLayout(0, -1, {names})")
    ]
  );

  // An open menu wakes nothing while nothing changes.
  shell.run_until(Instant::now() + Duration::from_millis(100));
  let wakeups = shell.run_until(Instant::now() + Duration::from_secs(1));
  assert_eq!(wakeups, 1);
}

#[test]
fn an_open_menu_follows_its_app_until_it_closes() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let (app, id) = one_item(&mut shell, &bus);
  let tray = shell.cx.tray();
  let menu = tray.menu();
  tray.open_menu(&id);
  wait_for(&mut shell, "the menu", || menu.get_untracked().is_some());

  let renamed = renamed_menu;
  let first = || {
    menu
      .get_untracked()
      .map(|menu| menu.entries[0].label.clone())
  };
  *app.layout.borrow_mut() = Some(renamed("Disconnect"));
  FakeItem::menu_changed(&mut shell, &app.connection, None);
  wait_for(&mut shell, "the new label", || {
    first().as_deref() == Some("Disconnect")
  });

  // Another app saying so reads nothing, even addressed to the shell, and
  // neither does the app once the menu is closed.
  let reads = || {
    app
      .calls()
      .iter()
      .filter(|call| call.starts_with("GetLayout"))
      .count()
  };
  let before = reads();
  let stranger = shell.block_on(bus.connect(&[]));
  let asking = stranger.clone();
  let host = format!("org.kde.StatusNotifierHost-{}", std::process::id());
  let shell_name: String = shell
    .block_on(async move {
      let ask = asking.call_method(Some(BUS), BUS_PATH, Some(BUS), "GetNameOwner", &host);
      ask.await?.body().deserialize::<String>()
    })
    .expect("the shell's unique name");
  FakeItem::menu_changed(&mut shell, &stranger, None);
  FakeItem::menu_changed(&mut shell, &stranger, Some(shell_name));
  shell.run_until(Instant::now() + Duration::from_millis(200));
  assert_eq!(reads(), before);
  tray.close_menu();
  assert_eq!(menu.get_untracked(), None);
  FakeItem::menu_changed(&mut shell, &app.connection, None);
  shell.run_until(Instant::now() + Duration::from_millis(200));
  assert_eq!(reads(), before);
  assert_eq!(menu.get_untracked(), None);
}

#[test]
fn clicking_a_menu_entry_sends_an_event() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let (app, id) = one_item(&mut shell, &bus);
  shell.cx.tray().menu_event(&id, 3);
  let events = || {
    app
      .calls()
      .into_iter()
      .filter(|call| call.starts_with("Event"))
      .collect::<Vec<_>>()
  };
  wait_for(&mut shell, "the event", || !events().is_empty());
  assert_eq!(events(), [r#"Event(3, "clicked")"#]);
}

#[test]
fn a_bad_menu_is_logged_and_stays_closed() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let (app, id) = one_item(&mut shell, &bus);
  let tray = shell.cx.tray();
  *app.layout.borrow_mut() = None;
  let logs = capture_logs(|| {
    tray.open_menu(&id);
    let read = || app.calls().iter().any(|call| call.starts_with("GetLayout"));
    wait_for(&mut shell, "a read", read);
    shell.run_until(Instant::now() + Duration::from_millis(100));
  });
  assert!(logs.contains("can't read a tray item's menu"), "{logs}");
  assert_eq!(tray.menu().get_untracked(), None);

  let logs = capture_logs(|| tray.open_menu("no-such-item"));
  assert!(logs.contains("this tray item has no menu"), "{logs}");
}

#[test]
fn an_item_that_leaves_closes_its_menu() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let (app, id) = one_item(&mut shell, &bus);
  let tray = shell.cx.tray();
  let menu = tray.menu();
  tray.open_menu(&id);
  wait_for(&mut shell, "the menu", || menu.get_untracked().is_some());
  let connection = app.connection.clone();
  shell
    .block_on(connection.close())
    .expect("the app leaves the bus");
  wait_for(&mut shell, "the menu to close", || {
    menu.get_untracked().is_none()
  });
}

#[test]
fn labels_lose_their_access_key_underscores() {
  assert_eq!(without_access_keys("_File"), "File");
  assert_eq!(without_access_keys("Save _As"), "Save As");
  assert_eq!(without_access_keys("snake__case"), "snake_case");
  assert_eq!(without_access_keys("trailing_"), "trailing");
  assert_eq!(without_access_keys(""), "");
}

#[test]
fn a_no_menu_path_means_no_menu() {
  let none = Properties {
    menu: Some("/NO_DBUSMENU".try_into().expect("an object path")),
    ..sample()
  };
  assert_eq!(none.into_item("x".into()).menu, "");
  assert_eq!(sample().into_item("x".into()).menu, MENU_PATH);
}

#[test]
fn a_menu_closed_while_its_layout_is_read_stays_closed() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let (app, id) = one_item(&mut shell, &bus);
  let tray = shell.cx.tray();
  *app.held.borrow_mut() = Some(Vec::new());
  tray.open_menu(&id);
  let held = || app.held.borrow().as_ref().map_or(0, Vec::len);
  wait_for(&mut shell, "the layout read", || held() == 1);
  tray.close_menu();
  let call = app.held.borrow().as_ref().expect("held calls")[0].clone();
  let connection = app.connection.clone();
  shell
    .block_on(async move {
      connection
        .reply(&call.header(), &(1u32, sample_menu()))
        .await
    })
    .expect("the late layout");
  shell.run_until(Instant::now() + Duration::from_millis(200));
  assert_eq!(tray.menu().get_untracked(), None);
}

/// Every `AddMatch` and `RemoveMatch` any connection sends the bus, as a
/// monitor sees them: the method, a space and the rule.
fn match_calls(shell: &mut Harness, bus: &PrivateBus) -> Rc<RefCell<Vec<String>>> {
  let monitor = shell.block_on(bus.connect(&[]));
  let mut messages = MessageStream::from(&monitor);
  let becoming = monitor.clone();
  shell
    .block_on(async move {
      let monitoring = "org.freedesktop.DBus.Monitoring";
      let rules = (Vec::<&str>::new(), 0u32);
      let call = becoming.call_method(
        Some(BUS),
        BUS_PATH,
        Some(monitoring),
        "BecomeMonitor",
        &rules,
      );
      call.await
    })
    .expect("a monitor on the private bus");
  let seen: Rc<RefCell<Vec<String>>> = Rc::default();
  let sink = Rc::clone(&seen);
  shell.spawn(async move {
    let _monitor = monitor;
    while let Some(Ok(message)) = poll_fn(|cx| Pin::new(&mut messages).poll_next(cx)).await {
      let header = message.header();
      let member = member_of(&header);
      if header.message_type() == Kind::MethodCall
        && matches!(member.as_str(), "AddMatch" | "RemoveMatch")
        && let Ok(rule) = message.body().deserialize::<String>()
      {
        sink.borrow_mut().push(format!("{member} {rule}"));
      }
    }
  });
  seen
}

#[test]
fn a_menu_follows_its_app_only_while_open() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let matches = match_calls(&mut shell, &bus);
  let (app, id) = one_item(&mut shell, &bus);
  let tray = shell.cx.tray();
  let menu = tray.menu();
  let sender = app
    .connection
    .unique_name()
    .expect("a unique name")
    .to_string();
  let rule = format!("type='signal',sender='{sender}',path='{MENU_PATH}',interface='{DBUSMENU}'");
  let count = |call: &str| {
    let line = format!("{call} {rule}");
    matches
      .borrow()
      .iter()
      .filter(|seen| **seen == line)
      .count()
  };

  tray.open_menu(&id);
  wait_for(&mut shell, "the menu", || menu.get_untracked().is_some());
  tray.close_menu();
  wait_for(&mut shell, "the match removed", || {
    count("RemoveMatch") == 1
  });
  assert_eq!(count("AddMatch"), 1);

  // A menu that can't be read closes, and its match goes too.
  *app.layout.borrow_mut() = None;
  tray.open_menu(&id);
  wait_for(&mut shell, "the second match removed", || {
    count("RemoveMatch") == 2
  });
  assert_eq!(count("AddMatch"), 2);
  assert_eq!(menu.get_untracked(), None);
}

#[test]
fn a_slow_menu_read_never_overwrites_a_newer_one() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let (app, id) = one_item(&mut shell, &bus);
  let tray = shell.cx.tray();
  let menu = tray.menu();
  *app.held.borrow_mut() = Some(Vec::new());
  tray.open_menu(&id);
  let held = || app.held.borrow().as_ref().map_or(0, Vec::len);
  wait_for(&mut shell, "the first read", || held() == 1);
  FakeItem::menu_changed(&mut shell, &app.connection, None);
  wait_for(&mut shell, "the second read", || held() == 2);

  let answer = |shell: &mut Harness, index: usize, layout: Layout| {
    let call = app.held.borrow().as_ref().expect("held calls")[index].clone();
    let connection = app.connection.clone();
    shell
      .block_on(async move { connection.reply(&call.header(), &(1u32, layout)).await })
      .expect("a held layout");
  };
  answer(&mut shell, 1, renamed_menu("Newer"));
  let first = || {
    menu
      .get_untracked()
      .map(|menu| menu.entries[0].label.clone())
  };
  wait_for(&mut shell, "the newer menu", || {
    first().as_deref() == Some("Newer")
  });
  answer(&mut shell, 0, sample_menu());
  shell.run_until(Instant::now() + Duration::from_millis(200));
  assert_eq!(first().as_deref(), Some("Newer"));
}

#[test]
fn an_unchanged_menu_is_not_set_again() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let (app, id) = one_item(&mut shell, &bus);
  let tray = shell.cx.tray();
  let menu = tray.menu();
  tray.open_menu(&id);
  wait_for(&mut shell, "the menu", || menu.get_untracked().is_some());
  let runs = Rc::new(std::cell::Cell::new(0));
  let counting = Rc::clone(&runs);
  shell.cx.effect(move || {
    menu.with(|_| ());
    counting.set(counting.get() + 1);
  });
  Runtime::current().flush();
  let before = runs.get();

  FakeItem::menu_changed(&mut shell, &app.connection, None);
  let reads = || {
    app
      .calls()
      .iter()
      .filter(|call| call.starts_with("GetLayout"))
      .count()
  };
  wait_for(&mut shell, "the second read", || reads() == 2);
  shell.run_until(Instant::now() + Duration::from_millis(200));
  assert_eq!(runs.get(), before);
}

#[test]
fn a_menu_opened_over_another_is_read_once_after_it_is_told() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let (first, first_id) = one_item(&mut shell, &bus);
  let (second, second_id) = one_item(&mut shell, &bus);
  let tray = shell.cx.tray();
  let menu = tray.menu();
  tray.open_menu(&first_id);
  tray.open_menu(&second_id);
  let shown = || menu.get_untracked().map(|menu| menu.item);
  wait_for(&mut shell, "the second menu", || {
    shown() == Some(second_id.clone())
  });
  shell.run_until(Instant::now() + Duration::from_millis(200));
  // The first opening's task, left over, reads neither menu.
  let menu_calls = |app: &FakeItem| {
    let calls = app.calls().into_iter();
    calls
      .filter(|call| !call.starts_with("GetAll"))
      .collect::<Vec<_>>()
  };
  assert!(
    !menu_calls(&first)
      .iter()
      .any(|call| call.starts_with("GetLayout"))
  );
  let second_calls = menu_calls(&second);
  assert_eq!(second_calls.len(), 2, "{second_calls:?}");
  assert_eq!(second_calls[0], "AboutToShow(0)");
}

#[test]
fn opening_a_submenu_asks_the_app_and_reads_what_changed() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let (app, id) = one_item(&mut shell, &bus);
  let tray = shell.cx.tray();
  let menu = tray.menu();
  tray.open_menu(&id);
  wait_for(&mut shell, "the menu", || menu.get_untracked().is_some());
  tray.open_submenu(7);
  let reads = || {
    app
      .calls()
      .iter()
      .filter(|call| call.starts_with("GetLayout"))
      .count()
  };
  wait_for(&mut shell, "a second read", || reads() == 2);
  assert!(app.calls().contains(&"AboutToShow(7)".to_owned()));

  tray.close_menu();
  let logs = capture_logs(|| tray.open_submenu(5));
  assert!(logs.contains("no tray menu is open"), "{logs}");
}

#[test]
fn a_huge_menu_keeps_its_first_entries() {
  let leaf = |id| Child(Layout(id, Props::default(), Vec::new()));
  let mut left = 1024;
  assert_eq!(
    entries((0..1100).map(leaf).collect(), &mut left).len(),
    1024
  );
  let mut left = 1024;
  let nested = vec![Child(Layout(
    0,
    Props::default(),
    (1..1100).map(leaf).collect(),
  ))];
  assert_eq!(entries(nested, &mut left)[0].children.len(), 1023);
}
