use std::cell::RefCell;
use std::collections::HashMap;
use std::future::poll_fn;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crabshell_reactive::Runtime;
use crabshell_ui::{
  Color, Content, Cx, Dither, Fit, IconPixels, IconSource, ImageFilters, NodeView, Output,
  PanelWindow, Point, PointerButton, Rect, ScrollSource, Size, Style, TextSystem, Wheel, WheelAxis,
  Window,
};
use zbus::export::futures_core::Stream;
use zbus::message::Type as Kind;
use zbus::{Connection, MessageStream, OwnedVariant, Variant};

use super::menu::{Child, DBUSMENU, Layout, Props, entries, without_access_keys};
use super::{
  BUS, BUS_PATH, ITEM, ITEM_PATH, MenuEntry, MenuToggle, PROPERTIES, Properties, Tray,
  TrayCategory, TrayItem, TrayMenu, TrayStatus, WATCHER, WATCHER_PATH,
};
use crate::testing::{Harness, PrivateBus, capture_logs, capture_logs_from, offline};
use crate::{Config, ServicesExt};

mod items;
mod menus;
mod widget;

fn online(bus: &PrivateBus) -> Config {
  Config {
    session_bus: Some(bus.address.parse().expect("dbus-daemon's address")),
    ..offline()
  }
}

/// What a test app sends: a title, an icon name, one 2×1 pixmap and a
/// tooltip.
fn sample() -> Properties {
  Properties {
    id: Some("test-app".into()),
    title: Some("Test".into()),
    status: Some("NeedsAttention".into()),
    icon_name: Some("network-wireless".into()),
    icon_pixmap: Some(vec![(2, 1, vec![255, 1, 2, 3, 255, 4, 5, 6])]),
    attention_icon_name: Some("dialog-warning".into()),
    icon_theme_path: Some("/nonexistent".into()),
    tool_tip: Some((
      String::new(),
      Vec::new(),
      "Connected".into(),
      "Wi-Fi".into(),
    )),
    item_is_menu: Some(true),
    menu: Some(MENU_PATH.try_into().expect("an object path")),
    category: Some("Hardware".into()),
  }
}

const MENU_PATH: &str = "/MenuBar";

/// The test app's menu: an entry with an access key, a separator, a
/// checked checkmark, a hidden entry, a disabled submenu, and a submenu
/// the app fills only when it opens.
fn sample_menu() -> Layout {
  let node =
    |id, props, children: Vec<Layout>| Layout(id, props, children.into_iter().map(Child).collect());
  let label = |label: &str| Props {
    label: Some(label.into()),
    ..Props::default()
  };
  let separator = Props {
    kind: Some("separator".into()),
    ..Props::default()
  };
  let checked = Props {
    toggle_type: Some("checkmark".into()),
    toggle_state: Some(1),
    ..label("Wi-Fi")
  };
  let hidden = Props {
    visible: Some(false),
    ..label("Hidden")
  };
  let disabled = Props {
    enabled: Some(false),
    ..label("More")
  };
  let later = Props {
    children_display: Some("submenu".into()),
    ..label("Later")
  };
  let radio = Props {
    toggle_type: Some("radio".into()),
    toggle_state: Some(0),
    ..label("A__B")
  };
  node(
    0,
    Props::default(),
    vec![
      node(1, label("_Connect"), vec![]),
      node(2, separator, vec![]),
      node(3, checked, vec![]),
      node(4, hidden, vec![]),
      node(5, disabled, vec![node(6, radio, vec![])]),
      node(7, later, vec![]),
    ],
  )
}

/// An app's tray item on the private bus. It answers `GetAll` with
/// `properties`, or with a wrongly typed title while that is `None`, and
/// writes down every call it gets. Its menu at [`MENU_PATH`] answers
/// `GetLayout` with `layout`, or with a wrongly typed label while that is
/// `None`.
struct FakeItem {
  connection: Connection,
  path: &'static str,
  properties: Rc<RefCell<Option<Properties>>>,
  calls: Rc<RefCell<Vec<String>>>,
  /// While `Some`, each `GetAll` and `GetLayout` waits here for the test
  /// to answer it.
  held: Rc<RefCell<Option<Vec<zbus::Message>>>>,
  layout: Rc<RefCell<Option<Layout>>>,
}

impl FakeItem {
  fn start(
    shell: &mut Harness,
    bus: &PrivateBus,
    names: &[&'static str],
    path: &'static str,
    properties: Option<Properties>,
  ) -> FakeItem {
    let connection = shell.block_on(bus.connect(&[]));
    let item = FakeItem {
      connection: connection.clone(),
      path,
      properties: Rc::new(RefCell::new(properties)),
      calls: Rc::default(),
      held: Rc::default(),
      layout: Rc::new(RefCell::new(Some(sample_menu()))),
    };
    let (properties, calls) = (Rc::clone(&item.properties), Rc::clone(&item.calls));
    let (held, layout) = (Rc::clone(&item.held), Rc::clone(&item.layout));
    // Before the names, so a call that comes at once isn't missed.
    let mut messages = MessageStream::from(&connection);
    for &name in names {
      let connection = connection.clone();
      shell
        .block_on(async move { connection.request_name(name).await })
        .expect("a name on the private bus");
    }
    shell.spawn(async move {
      while let Some(Ok(call)) = poll_fn(|cx| Pin::new(&mut messages).poll_next(cx)).await {
        let header = call.header();
        let at = header.path().map(|path| path.as_str());
        if header.message_type() != Kind::MethodCall {
          continue;
        }
        // The item's methods at its path, the menu's at the menu's.
        let member = match header.member().map_or("", |member| member.as_str()) {
          "GetAll" | "Activate" | "SecondaryActivate" | "Scroll" if at == Some(path) => {
            member_of(&header)
          }
          "AboutToShow" | "GetLayout" | "Event" if at == Some(MENU_PATH) => member_of(&header),
          _ => continue,
        };
        let member = member.as_str();
        let sent = match member {
          "GetAll" => {
            calls.borrow_mut().push("GetAll".into());
            if let Some(held) = held.borrow_mut().as_mut() {
              held.push(call.clone());
              continue;
            }
            let properties = properties.borrow().clone();
            match properties {
              Some(properties) => connection.reply(&header, &properties).await,
              None => {
                let wrong = HashMap::from([("Title", Variant::from(7u32))]);
                connection.reply(&header, &wrong).await
              }
            }
          }
          "Activate" | "SecondaryActivate" => {
            let at: (i32, i32) = call.body().deserialize().expect("(ii)");
            calls.borrow_mut().push(format!("{member}{at:?}"));
            connection.reply(&header, &()).await
          }
          "Scroll" => {
            let scroll: (i32, String) = call.body().deserialize().expect("(is)");
            calls.borrow_mut().push(format!("{member}{scroll:?}"));
            connection.reply(&header, &()).await
          }
          "AboutToShow" => {
            let id: i32 = call.body().deserialize().expect("i");
            calls.borrow_mut().push(format!("{member}({id})"));
            // A submenu changes as it opens; the root doesn't.
            connection.reply(&header, &(id != 0)).await
          }
          "GetLayout" => {
            let args: (i32, i32, Vec<String>) = call.body().deserialize().expect("(iias)");
            calls.borrow_mut().push(format!("{member}{args:?}"));
            if let Some(held) = held.borrow_mut().as_mut() {
              held.push(call.clone());
              continue;
            }
            let layout = layout.borrow().clone();
            match layout {
              Some(layout) => connection.reply(&header, &(1u32, layout)).await,
              None => {
                let wrong = HashMap::from([("label", Variant::from(7u32))]);
                let root = (0, wrong, Vec::<Variant<'_>>::new());
                connection.reply(&header, &(1u32, root)).await
              }
            }
          }
          "Event" => {
            let (id, event, _, _): (i32, String, OwnedVariant, u32) =
              call.body().deserialize().expect("(isvu)");
            calls
              .borrow_mut()
              .push(format!("{member}({id}, {event:?})"));
            connection.reply(&header, &()).await
          }
          _ => continue,
        };
        sent.expect("the fake item's reply");
      }
    });
    item
  }

  /// Registers with whichever watcher runs, retrying until one does.
  fn register(&self, shell: &mut Harness, service: &'static str) {
    let connection = self.connection.clone();
    eventually(shell, "a watcher to register with", move || {
      let connection = connection.clone();
      async move {
        let method = "RegisterStatusNotifierItem";
        let call =
          connection.call_method(Some(WATCHER), WATCHER_PATH, Some(WATCHER), method, &service);
        call.await.ok()
      }
    });
  }

  fn emit(&self, shell: &mut Harness, signal: &'static str) {
    emit_from(shell, &self.connection, self.path, signal);
  }

  fn calls(&self) -> Vec<String> {
    self.calls.borrow().clone()
  }

  /// Says its menu changed, from `connection`, as `LayoutUpdated` does:
  /// to anyone listening, or only to `to`.
  fn menu_changed(shell: &mut Harness, connection: &Connection, to: Option<String>) {
    let connection = connection.clone();
    shell
      .block_on(async move {
        let signal = "LayoutUpdated";
        let emit = connection.emit_signal(to.as_deref(), MENU_PATH, DBUSMENU, signal, &(2u32, 0));
        emit.await
      })
      .expect("a signal on the private bus");
  }

  /// Answers the held `GetAll` number `index` with `title`.
  fn answer_held(&self, shell: &mut Harness, index: usize, title: &str) {
    let call = self.held.borrow().as_ref().expect("held calls")[index].clone();
    let properties = Properties {
      title: Some(title.into()),
      ..sample()
    };
    let connection = self.connection.clone();
    shell
      .block_on(async move { connection.reply(&call.header(), &properties).await })
      .expect("the held reply");
  }
}

fn emit_from(
  shell: &mut Harness,
  connection: &Connection,
  path: &'static str,
  signal: &'static str,
) {
  let connection = connection.clone();
  shell
    .block_on(async move {
      connection
        .emit_signal(None::<&str>, path, ITEM, signal, &())
        .await
    })
    .expect("a signal on the private bus");
}

/// Runs `attempt` until it gives `Some`, with the loop running between
/// tries. Gives up after 5 s.
fn eventually<T, F>(shell: &mut Harness, what: &str, mut attempt: impl FnMut() -> F) -> T
where
  T: 'static,
  F: Future<Output = Option<T>> + 'static,
{
  let give_up = Instant::now() + Duration::from_secs(5);
  loop {
    if let Some(value) = shell.block_on(attempt()) {
      return value;
    }
    assert!(Instant::now() < give_up, "no {what} after 5 s");
    shell.run_until(Instant::now() + Duration::from_millis(50));
  }
}

/// Runs the loop until `done`. Gives up after 5 s.
fn wait_for(shell: &mut Harness, what: &str, done: impl Fn() -> bool) {
  shell.retry_until(what, done, |_| {});
}

/// The watcher's property `name`, read the way another host reads it.
fn watcher_property(shell: &mut Harness, from: &Connection, name: &'static str) -> OwnedVariant {
  let from = from.clone();
  shell
    .block_on(async move {
      let get = (WATCHER, name);
      let call = from.call_method(Some(WATCHER), WATCHER_PATH, Some(PROPERTIES), "Get", &get);
      call.await?.body().deserialize::<OwnedVariant>()
    })
    .expect("the watcher's property")
}

fn registered(shell: &mut Harness, from: &Connection) -> Vec<String> {
  let value = watcher_property(shell, from, "RegisteredStatusNotifierItems");
  value.try_into().expect("a list of strings")
}

/// Unique well-known names, since every test's apps share the process id.
fn item_name() -> &'static str {
  static NEXT: AtomicUsize = AtomicUsize::new(0);
  let name = format!(
    "org.kde.StatusNotifierItem-{}-{}",
    std::process::id(),
    NEXT.fetch_add(1, Ordering::Relaxed)
  );
  name.leak()
}

fn member_of(header: &zbus::message::Header<'_>) -> String {
  header
    .member()
    .map(|member| member.to_string())
    .unwrap_or_default()
}

/// A shell with one registered, read test app: the app and its item's id.
fn one_item(shell: &mut Harness, bus: &PrivateBus) -> (FakeItem, String) {
  let items = shell.cx.tray().items();
  let name = item_name();
  let app = FakeItem::start(shell, bus, &[name], ITEM_PATH, Some(sample()));
  app.register(shell, name);
  let id = format!("{name}{ITEM_PATH}");
  // This item, not any: another may be shown already.
  wait_for(shell, "the item", || {
    items.get_untracked().iter().any(|item| item.id == id)
  });
  (app, id)
}

/// A 400 by 30 bar holding a tray of 16 px icons, laid out.
fn tray_bar(shell: &mut Harness, text: &mut TextSystem) -> Window {
  let panel = PanelWindow::new(&Output::new("DP-1")).child(Tray::new().icon_size(16));
  let window = Window::new(&shell.cx, panel);
  window.set_size(Size::new(400.0, 30.0));
  frame(&window, text);
  window
}

/// Runs the bindings and lays `window` out if it needs it.
fn frame(window: &Window, text: &mut TextSystem) {
  Runtime::current().flush();
  if window.needs_layout() {
    window.layout(text);
  }
}

/// The tray's item buttons: the bar holds the tray's row, which holds the
/// row of items.
fn tray_buttons(window: &Window) -> Vec<(Rect, Option<IconSource>)> {
  let view = window.view();
  let tray = view.root().children().next().expect("the tray");
  let items = tray.children().next().expect("the tray's row of items");
  items
    .children()
    .map(|button| {
      let icon = button
        .children()
        .next()
        .and_then(|icon| match icon.content() {
          Content::Icon(icon) => Some(icon.source.clone()),
          _ => None,
        });
      (button.rect(), icon)
    })
    .collect()
}

/// Every icon image inside `tray`, paired with its button rect and image rect.
fn tray_images(window: &Window) -> Vec<(Rect, Rect, IconSource, Fit, ImageFilters, bool)> {
  let view = window.view();
  let tray = view.root().children().next().expect("the tray");
  let items = tray.children().next().expect("the tray's row of items");
  items
    .children()
    .map(|button| {
      let child = button.children().next().expect("the button's icon");
      match child.content() {
        Content::Image(image) => (
          button.rect(),
          image.rect,
          image.source.clone(),
          image.fit,
          image.filters,
          image.playing,
        ),
        _ => panic!("expected Content::Image for filtered tray item"),
      }
    })
    .collect()
}
