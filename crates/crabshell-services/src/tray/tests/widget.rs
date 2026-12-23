//! The `Tray` widget: its buttons, menus and icon filters.

use super::*;

/// The rectangle of the button whose text is `label`, anywhere in `window`.
fn labeled(window: &Window, label: &str) -> Option<Rect> {
  fn find(node: NodeView<'_>, label: &str, button: Option<Rect>) -> Option<Rect> {
    let button = if node.name() == "Button" {
      Some(node.rect())
    } else {
      button
    };
    if let Content::Text(text) = node.content()
      && text.content() == label
    {
      return button;
    }
    node.children().find_map(|child| find(child, label, button))
  }
  find(window.view().root(), label, None)
}

fn press(window: &Window, at: Rect, button: PointerButton) {
  window.pointer_motion(Point::new(at.x + at.width / 2.0, at.y + at.height / 2.0));
  window.pointer_button(button, true);
  window.pointer_button(button, false);
}

#[test]
fn the_tray_shows_each_item_and_passes_its_clicks_on() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let mut text = TextSystem::new();
  let window = tray_bar(&mut shell, &mut text);
  assert!(tray_buttons(&window).is_empty());

  // An app that isn't only a menu, so a left click activates it.
  let items = shell.cx.tray().items();
  let name = item_name();
  let properties = Properties {
    item_is_menu: Some(false),
    ..sample()
  };
  let app = FakeItem::start(&mut shell, &bus, &[name], ITEM_PATH, Some(properties));
  app.register(&mut shell, name);
  wait_for(&mut shell, "the item", || !items.get_untracked().is_empty());
  frame(&window, &mut text);
  let buttons = tray_buttons(&window);
  assert_eq!(buttons.len(), 1);
  let item = shell.cx.tray().items().get_untracked().remove(0);
  assert_eq!(buttons[0].1, item.icon(32), "the item's icon");

  let at = buttons[0].0;
  press(&window, at, PointerButton::Left);
  press(&window, at, PointerButton::Middle);
  window.pointer_scroll(Wheel {
    source: ScrollSource::Wheel,
    x: WheelAxis::default(),
    y: WheelAxis {
      pixels: -15.0,
      notches: -1.0,
      stop: false,
    },
  });
  let calls = || app.calls()[1..].to_vec();
  wait_for(&mut shell, "three calls", || calls().len() == 3);
  assert_eq!(
    calls(),
    [
      "Activate(0, 0)",
      "SecondaryActivate(0, 0)",
      r#"Scroll(1, "vertical")"#
    ]
  );
  assert!(
    window.take_popups().is_empty(),
    "the item isn't only a menu"
  );

  // The item leaves, and its button goes.
  let connection = app.connection.clone();
  shell
    .block_on(connection.close())
    .expect("the app leaves the bus");
  wait_for(&mut shell, "the item to go", || {
    items.get_untracked().is_empty()
  });
  frame(&window, &mut text);
  assert!(tray_buttons(&window).is_empty());
}

#[test]
fn a_click_opens_the_menu_and_an_entry_tells_the_app() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let mut text = TextSystem::new();
  let window = tray_bar(&mut shell, &mut text);
  let (app, _) = one_item(&mut shell, &bus);
  frame(&window, &mut text);
  let menu = shell.cx.tray().menu();
  Runtime::current().flush();
  let nodes = Runtime::current().node_count();

  // The sample item is only a menu, so a left click opens it, as a right
  // click does.
  press(&window, tray_buttons(&window)[0].0, PointerButton::Left);
  let popup = window.take_popups().pop().expect("the popup opens at once");
  frame(&popup, &mut text);
  assert_eq!(
    popup.size(),
    Size::new(1.0, 1.0),
    "empty until the layout comes"
  );
  let background = |popup: &Window| {
    let view = popup.view();
    let menu = view.root().children().next().expect("the menu");
    menu.style().background
  };
  assert_eq!(background(&popup), None, "and clear");

  wait_for(&mut shell, "the menu", || menu.get_untracked().is_some());
  frame(&popup, &mut text);
  assert!(popup.size().height > 20.0, "{:?}", popup.size());
  assert!(background(&popup).is_some(), "styled once it shows");
  let connect = labeled(&popup, "Connect").expect("the Connect entry");
  press(&popup, connect, PointerButton::Left);
  let events = || {
    let calls = app.calls().into_iter();
    calls
      .filter(|call| call.starts_with("Event"))
      .collect::<Vec<_>>()
  };
  wait_for(&mut shell, "the event", || !events().is_empty());
  assert_eq!(events(), [r#"Event(1, "clicked")"#]);
  assert!(popup.wants_close());

  // The platform drops the closed popup, and the tray stops following the
  // app's menu.
  drop(popup);
  Runtime::current().flush();
  assert_eq!(
    Runtime::current().node_count(),
    nodes,
    "the popup's nodes went"
  );
  assert_eq!(menu.get_untracked(), None);
  let service = shell.cx.tray().service.expect("the shell's tray");
  assert!(!service.is_open(|_| true), "no menu is followed");
}

#[test]
fn a_menu_opened_again_outlives_the_popup_it_replaced() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let mut text = TextSystem::new();
  let window = tray_bar(&mut shell, &mut text);
  one_item(&mut shell, &bus);
  frame(&window, &mut text);
  let menu = shell.cx.tray().menu();
  let at = tray_buttons(&window)[0].0;

  press(&window, at, PointerButton::Right);
  let first = window.take_popups().pop().expect("a popup");
  press(&window, at, PointerButton::Right);
  let second = window.take_popups().pop().expect("another popup");
  wait_for(&mut shell, "the menu", || menu.get_untracked().is_some());
  // The platform drops the first popup for the second.
  drop(first);
  assert!(menu.get_untracked().is_some(), "the second opening stays");
  drop(second);
  assert_eq!(menu.get_untracked(), None);
}

#[test]
fn a_menu_the_app_can_no_longer_give_closes_its_popup() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let mut text = TextSystem::new();
  let window = tray_bar(&mut shell, &mut text);
  let (app, _) = one_item(&mut shell, &bus);
  frame(&window, &mut text);
  let menu = shell.cx.tray().menu();

  press(&window, tray_buttons(&window)[0].0, PointerButton::Right);
  let popup = window.take_popups().pop().expect("a popup");
  wait_for(&mut shell, "the menu", || menu.get_untracked().is_some());
  frame(&popup, &mut text);
  assert!(!popup.wants_close());
  // The app stays, but its menu can't be read any more.
  *app.layout.borrow_mut() = None;
  FakeItem::menu_changed(&mut shell, &app.connection, None);
  wait_for(&mut shell, "the popup to close", || popup.wants_close());
  assert_eq!(tray_buttons(&window).len(), 1, "the item stays");
}

#[test]
fn a_panicking_icon_size_or_menu_style_is_logged_and_the_tray_runs_on() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let mut text = TextSystem::new();
  let (_app, _) = one_item(&mut shell, &bus);
  let tray = Tray::new()
    .icon_size(|| -> u32 { panic!("no size") })
    .menu_style(|| -> Style { panic!("no style") });
  let window = Window::new(
    &shell.cx,
    PanelWindow::new(&Output::new("DP-1")).child(tray),
  );
  window.set_size(Size::new(400.0, 30.0));
  let logs = capture_logs(|| frame(&window, &mut text));
  assert!(
    logs.contains("PanelWindow[DP-1]/Row/Row[0]/Button[0]/Icon.size panicked"),
    "{logs}"
  );
  assert_eq!(tray_buttons(&window).len(), 1, "the button is there");

  let menu = shell.cx.tray().menu();
  press(&window, tray_buttons(&window)[0].0, PointerButton::Right);
  let popup = window.take_popups().pop().expect("a popup");
  let logs = capture_logs(|| {
    wait_for(&mut shell, "the menu", || menu.get_untracked().is_some());
    frame(&popup, &mut text);
  });
  assert!(
    logs.contains("PanelWindow[DP-1]/Row/Row[0]/Button[0]/PopupWindow/Menu.style panicked"),
    "{logs}"
  );
  assert!(labeled(&popup, "Connect").is_some(), "the menu shows");
}

#[test]
fn a_menu_whose_first_read_fails_closes_its_popup() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let mut text = TextSystem::new();
  let window = tray_bar(&mut shell, &mut text);
  let (app, _) = one_item(&mut shell, &bus);
  frame(&window, &mut text);
  *app.layout.borrow_mut() = None;
  press(&window, tray_buttons(&window)[0].0, PointerButton::Right);
  let popup = window.take_popups().pop().expect("a popup");
  frame(&popup, &mut text);
  assert!(!popup.wants_close());
  // Clear and empty, it would hold the pointer grab until a click outside.
  wait_for(&mut shell, "the popup to close", || popup.wants_close());
}

#[test]
fn a_submenu_has_the_menus_style() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let mut text = TextSystem::new();
  let window = tray_bar(&mut shell, &mut text);
  one_item(&mut shell, &bus);
  frame(&window, &mut text);
  let menu = shell.cx.tray().menu();
  press(&window, tray_buttons(&window)[0].0, PointerButton::Right);
  let popup = window.take_popups().pop().expect("a popup");
  wait_for(&mut shell, "the menu", || menu.get_untracked().is_some());
  frame(&popup, &mut text);
  let later = labeled(&popup, "Later").expect("the Later submenu entry");
  press(&popup, later, PointerButton::Left);
  let submenu = popup.take_popups().pop().expect("the submenu opens");
  frame(&submenu, &mut text);
  let view = submenu.view();
  let column = view.root().children().next().expect("the submenu's menu");
  assert_eq!(
    column.style().background,
    Some(Color::rgb(0x2b, 0x2b, 0x2b))
  );
}

#[test]
fn a_call_that_ends_leaves_no_timer_and_one_that_hangs_times_out() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  one_item(&mut shell, &bus);
  let shared = Rc::clone(&shell.cx.tray().service.expect("the shell's tray").shared);
  let limit = Duration::from_millis(300);

  let answered = {
    let shared = Rc::clone(&shared);
    shell.block_on(async move { shared.timeout(limit, async { Ok(7) }).await })
  };
  assert_eq!(answered.expect("answered in time"), 7);
  // Nothing wakes the loop when the limit would have ended.
  let wakeups = shell.run_until(Instant::now() + limit * 2);
  assert_eq!(wakeups, 1, "only the wait itself ends");

  let hung = shell.block_on(async move {
    let never = std::future::pending::<zbus::Result<()>>();
    shared.timeout(limit, never).await
  });
  let error = hung.expect_err("no answer");
  assert!(error.to_string().contains("no answer in time"), "{error}");
}

#[test]
fn a_tray_hides_and_shares_its_rectangle_as_every_widget_does() {
  let cx = Cx::new(Runtime::current().new_owner());
  let shown = cx.signal(true);
  let geometry = cx.signal(Rect::default());
  let mapped = cx.signal(Rect::default());
  let row = crabshell_ui::Row::new()
    .gap(4)
    .child(crabshell_ui::Icon::new("before").size(10))
    .child(
      Tray::new()
        .visible(move || shown.get())
        .geometry(geometry)
        .mapped_geometry(mapped),
    );
  let window = Window::new(&cx, PanelWindow::new(&Output::new("DP-1")).child(row));
  window.set_size(Size::new(200.0, 30.0));
  let mut text = TextSystem::new();
  frame(&window, &mut text);
  assert_eq!(geometry.get_untracked(), Rect::new(14.0, 0.0, 0.0, 30.0));
  assert_eq!(mapped.get_untracked(), Rect::new(14.0, 0.0, 0.0, 30.0));
  let shown_children = || {
    let view = window.view();
    let row = view.root().children().next().expect("the row");
    row.children().count()
  };
  assert_eq!(shown_children(), 2);
  shown.set(false);
  frame(&window, &mut text);
  assert_eq!(shown_children(), 1);
  cx.owner().dispose();
}

#[test]
fn a_screen_reader_reads_a_tray_button_by_its_items_title() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let access = shell.cx.provide(crabshell_ui::Accessibility::default());
  let mut text = TextSystem::new();
  let window = tray_bar(&mut shell, &mut text);
  let _app = one_item(&mut shell, &bus);
  frame(&window, &mut text);
  let mut names = Vec::new();
  let mut todo = access.windows();
  while let Some(id) = todo.pop() {
    let node = access.node(id).expect("a node");
    names.push(node.name);
    todo.extend(node.children);
  }
  assert!(names.iter().any(|name| name == "Test"), "{names:?}");
}

#[test]
fn a_tray_takes_a_mask_region_as_a_value_or_binding() {
  let cx = Cx::new(Runtime::current().new_owner());
  let cut = cx.signal(Some(crabshell_ui::Region::rect(0, 0, 12, 12)));
  let row = crabshell_ui::Row::new()
    .child(Tray::new().mask_region(crabshell_ui::Region::rect(1, 2, 10, 10)))
    .child(Tray::new().mask_region(move || cut.get()));
  let window = Window::new(&cx, PanelWindow::new(&Output::new("DP-1")).child(row));
  window.set_size(Size::new(200.0, 30.0));
  let mut text = TextSystem::new();
  frame(&window, &mut text);
  let masks = || {
    let view = window.view();
    let row = view.root().children().next().expect("the row");
    row
      .children()
      .map(|child| child.mask_region().cloned())
      .collect::<Vec<_>>()
  };
  assert_eq!(
    masks(),
    vec![
      Some(crabshell_ui::Region::rect(1, 2, 10, 10)),
      Some(crabshell_ui::Region::rect(0, 0, 12, 12)),
    ]
  );
  cut.set(None);
  frame(&window, &mut text);
  assert_eq!(
    masks(),
    vec![Some(crabshell_ui::Region::rect(1, 2, 10, 10)), None]
  );
  cx.owner().dispose();
}

#[test]
fn a_panicking_tray_mask_region_is_logged_and_keeps_the_shell_running() {
  let cx = Cx::new(Runtime::current().new_owner());
  let boom = cx.signal(false);
  let tray = Tray::new().mask_region(move || {
    if boom.get() {
      panic!("bad tray mask");
    }
    Some(crabshell_ui::Region::rect(0, 0, 12, 12))
  });
  let window = Window::new(&cx, PanelWindow::new(&Output::new("DP-1")).child(tray));
  window.set_size(Size::new(200.0, 30.0));
  let mut text = TextSystem::new();
  frame(&window, &mut text);
  let logs = capture_logs(|| {
    boom.set(true);
    frame(&window, &mut text);
  });
  assert!(
    logs.contains("PanelWindow[DP-1]/Row.mask_region") && logs.contains("bad tray mask"),
    "expected widget path and panic message in logs: {logs}"
  );
  // Clearing the panic recovers cleanly.
  boom.set(false);
  frame(&window, &mut text);
  let view = window.view();
  let tray_row = view.root().children().next().expect("the tray row");
  assert_eq!(
    tray_row.mask_region(),
    Some(&crabshell_ui::Region::rect(0, 0, 12, 12))
  );
  cx.owner().dispose();
}

#[test]
fn a_tray_with_icon_filters_draws_every_icon_through_image_filters() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let mut text = TextSystem::new();
  let items = shell.cx.tray().items();

  // One item with raw pixmaps (sample) and one with a theme icon name.
  let (_pixmap_app, _) = one_item(&mut shell, &bus);
  let named = item_name();
  let named_props = Properties {
    id: Some("named-app".into()),
    title: Some("Named".into()),
    status: Some("Active".into()),
    icon_name: Some("audio-volume-high".into()),
    icon_pixmap: None,
    attention_icon_name: None,
    icon_theme_path: None,
    ..sample()
  };
  let _named_app = FakeItem::start(&mut shell, &bus, &[named], ITEM_PATH, Some(named_props));
  _named_app.register(&mut shell, named);
  wait_for(&mut shell, "both items", || {
    items.get_untracked().len() == 2
  });

  // Plain value and reactive closure both work; a tray without `icon_filters`
  // keeps using `Icon`.
  let plain_window = tray_bar(&mut shell, &mut text);
  assert_eq!(tray_buttons(&plain_window).len(), 2);

  let baseline = Runtime::current().node_count();
  let initial = ImageFilters::new()
    .saturation(0.0)
    .contrast(1.5)
    .halftone(2.0);
  let active_filters = shell.cx.signal(initial);
  let panel = PanelWindow::new(&Output::new("DP-1")).child(
    Tray::new()
      .icon_size(18)
      .icon_filters(move || active_filters.get()),
  );
  let window = Window::new(&shell.cx, panel);
  window.set_size(Size::new(400.0, 30.0));
  frame(&window, &mut text);

  let list = items.get_untracked();
  let drawn = tray_images(&window);
  assert_eq!(drawn.len(), 2);
  assert_eq!(drawn[0].1.width, 18.0);
  assert_eq!(drawn[0].1.height, 18.0);
  assert_eq!(Some(drawn[0].2.clone()), list[0].icon(36));
  assert!(matches!(drawn[0].2, IconSource::Pixels(_)));
  assert_eq!(drawn[0].3, Fit::Contain);
  assert_eq!(drawn[0].4, initial);
  assert!(!drawn[0].5, "tray images never animate");

  assert_eq!(drawn[1].2, IconSource::Name("audio-volume-high".into()));
  assert_eq!(drawn[1].3, Fit::Contain);
  assert_eq!(drawn[1].4, initial);
  assert!(!drawn[1].5);

  // Changing filters repaints only the icons without laying out again.
  window.take_damage();
  let updated = ImageFilters::new()
    .pixelate(2.0)
    .dither(4)
    .dither_mode(Dither::Diffuse);
  active_filters.set(updated);
  Runtime::current().flush();
  assert!(!window.needs_layout());
  assert_eq!(window.take_damage(), vec![drawn[0].1, drawn[1].1]);
  let drawn = tray_images(&window);
  assert_eq!(drawn[0].4, updated);
  assert_eq!(drawn[1].4, updated);

  // Plain value also compiles and applies.
  let static_panel = PanelWindow::new(&Output::new("DP-1"))
    .child(Tray::new().icon_filters(ImageFilters::new().tint(Color::rgb(255, 255, 255))));
  let static_window = Window::new(&shell.cx, static_panel);
  static_window.set_size(Size::new(400.0, 30.0));
  frame(&static_window, &mut text);
  let static_drawn = tray_images(&static_window);
  assert_eq!(
    static_drawn[0].4,
    ImageFilters::new().tint(Color::rgb(255, 255, 255))
  );

  // Clicking a filtered item still opens its menu.
  press(&window, drawn[0].0, PointerButton::Right);
  assert_eq!(window.take_popups().len(), 1);

  drop(static_window);
  drop(window);
  // Drop the extra signal too so node count returns to baseline + 1.
  Runtime::current().flush();
  assert_eq!(Runtime::current().node_count(), baseline + 1);
}

#[test]
fn a_panicking_tray_icon_filters_is_logged_and_keeps_the_tray_running() {
  let bus = PrivateBus::start();
  let mut shell = Harness::new(online(&bus));
  let mut text = TextSystem::new();
  let (_app, _) = one_item(&mut shell, &bus);
  let fail = shell.cx.signal(false);
  let tray = Tray::new().icon_filters(move || {
    assert!(!fail.get(), "bad tray filters");
    ImageFilters::new().halftone(2.0)
  });
  let window = Window::new(
    &shell.cx,
    PanelWindow::new(&Output::new("DP-1")).child(tray),
  );
  window.set_size(Size::new(400.0, 30.0));
  frame(&window, &mut text);
  assert_eq!(tray_images(&window)[0].4.halftone, 2.0);

  let logs = capture_logs(|| {
    fail.set(true);
    frame(&window, &mut text);
  });
  assert!(
    logs.contains("PanelWindow[DP-1]/Row/Row[0]/Button[0]/Image.filters panicked and is disabled")
      && logs.contains("bad tray filters"),
    "{logs}"
  );
  // Keeps its last filters and still responds to clicks.
  let drawn = tray_images(&window);
  assert_eq!(drawn[0].4.halftone, 2.0);
  press(&window, drawn[0].0, PointerButton::Right);
  assert_eq!(window.take_popups().len(), 1);
}
