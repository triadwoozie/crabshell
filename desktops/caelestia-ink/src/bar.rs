//! The slim bar along the left edge. It is drawn inside the frame's paper,
//! so it has no background of its own.

use crate::shape::BAR;
use crate::theme::*;
use crate::{State, Tab};
use crabshell::prelude::*;

const SLOT: Style = Style::new().width(28.0).height(28.0);
const PILL_STYLE: Style = Style::new().background(PILL).radius(20.0).width(40.0);

pub fn bar(cx: &Cx, s: State, size: Memo<(f32, f32)>) -> Column {
  Column::new()
    .align(Align::Center)
    .padding(14, 0)
    .style(move || {
      Style::new()
        .left(0.0)
        .top(0.0)
        .width(BAR)
        .height(size.get().1)
    })
    .child(logo())
    .child(gap(14.0))
    .child(workspaces(cx))
    .child(Spacer::new())
    .child(time(cx))
    .child(now_playing(cx, s))
    .child(Spacer::new())
    .child(tray(cx))
    .child(gap(14.0))
    .child(layout(cx))
    .child(
      Button::new(icon("x-office-calendar-symbolic", 18, INK))
        .accessible_name("Dashboard")
        .style(Style::new().padding(4, 4).radius(10.0))
        .hover_style(Style::new().background(HOVER))
        .on_click(move |_| s.only(s.dashboard, !s.dashboard.get_untracked())),
    )
    .child(gap(6.0))
    .child(date(cx))
    .child(gap(12.0))
    .child(status(cx, s))
    .child(gap(10.0))
    .child(
      Button::new(icon("system-shutdown-symbolic", 18, ACCENT))
        .accessible_name("Session")
        .style(PILL_STYLE.padding(11, 11))
        .hover_style(Style::new().background(BLUSH))
        .on_click(move |_| {
          let open = !s.session.get_untracked();
          s.close_all();
          s.session.set(open);
        }),
    )
}

fn gap(px: f32) -> Row {
  Row::new().style(Style::new().height(px).shrink(0.0))
}

fn logo() -> Icon {
  Icon::new(std::path::Path::new("/usr/share/icons/cachyos.svg"))
    .fallback("distributor-logo-symbolic")
    .size(22)
    .tint(ACCENT)
}

#[derive(Clone, PartialEq)]
struct Slot {
  id: i64,
  focused: bool,
  windows: u32,
  icon: String,
  /// Symbolic icons take the ink tint; full-color ones keep their colors.
  tint: bool,
}

/// Five workspaces at least. The focused one is an ink dot carrying the
/// icon of its window, occupied ones show their window's icon, and empty
/// ones are small dots.
fn workspaces(cx: &Cx) -> Button {
  let hypr = cx.hyprland();
  let (spaces, windows) = (hypr.workspaces(), hypr.toplevels());
  let entries = cx.desktop_entries();
  let themes = cx.clone();
  let slots = cx.memo(move || {
    let spaces = spaces.get();
    let windows = windows.get();
    let focused = spaces
      .iter()
      .find(|w| w.focused)
      .and_then(|w| w.number())
      .unwrap_or(1);
    let highest = spaces.iter().filter_map(|w| w.number()).max().unwrap_or(1);
    (1..=highest.clamp(5, 10))
      .map(|id| {
        let ws = spaces.iter().find(|w| w.number() == Some(id));
        let class = windows
          .iter()
          .filter(|t| t.workspace == id.to_string())
          .max_by_key(|t| t.focused)
          .map(|t| t.class.clone())
          .unwrap_or_default();
        let mut icon = if class.is_empty() {
          String::new()
        } else {
          entries
            .lookup(&class)
            .map_or_else(|| class.to_lowercase(), |e| e.icon)
        };
        let mut tint = icon.ends_with("-symbolic");
        if !tint && !icon.is_empty() && !icon.starts_with('/') {
          let symbolic = format!("{icon}-symbolic");
          if themes.icon_path(&symbolic, 18).is_some() {
            icon = symbolic;
            tint = true;
          }
        }
        Slot {
          id,
          focused: id == focused,
          windows: ws.map_or(0, |w| w.windows),
          icon,
          tint,
        }
      })
      .collect::<Vec<_>>()
  });
  let column = Column::new()
    .gap(3)
    .padding(6, 6)
    .align(Align::Center)
    .style(PILL_STYLE)
    .children_keyed(move || slots.get(), |slot: &Slot| slot.id, ws_slot);
  Button::new(column)
    .cursor(CursorShape::Default)
    .on_scroll(move |cx, steps| {
      cx.hyprland()
        .focus_relative_workspace(if steps > 0 { -1 } else { 1 })
    })
}

/// A workspace's slot. Switching crossfades it: the cinnabar disc and the
/// light face fade and grow in on the new workspace while the ink face
/// fades back on the old one. Nothing moves once the fade lands.
fn ws_slot(cx: &Cx, slot: Memo<Slot>) -> Button {
  let on = cx.animate(
    move || if slot.with(|s| s.focused) { 1.0 } else { 0.0 },
    SWITCH,
  );
  // An empty name draws nothing; the dot shows instead.
  let glyph = move |slot: &Slot| IconSource::parse(&slot.icon).unwrap_or_else(|| named(""));
  let centered = Style::new()
    .align_self(Align::Center)
    .justify_self(Align::Center);
  // One face of the slot: the app's icon, or a dot on an empty workspace.
  let face = move |focused: bool| {
    let (size, dot) = if focused { (16, 8.0) } else { (18, 6.0) };
    Stack::new()
      .style(move || {
        let o = if focused { on.get() } else { 1.0 - on.get() };
        SLOT.opacity(o)
      })
      .child(
        Icon::new(move || slot.with(glyph))
          .size(size)
          .tint(move || slot.with(|s| s.tint.then_some(if focused { ON_ACCENT } else { INK })))
          .style(centered)
          .visible(move || slot.with(|s| !s.icon.is_empty())),
      )
      .child(
        Row::new()
          .style(move || {
            centered
              .width(dot)
              .height(dot)
              .radius(dot / 2.0)
              .background(if focused {
                ON_ACCENT
              } else if slot.with(|s| s.windows > 0) {
                MUTED
              } else {
                FAINT
              })
          })
          .visible(move || slot.with(|s| s.icon.is_empty())),
      )
  };
  let disc = Row::new().style(move || {
    Style::new()
      .left(0.0)
      .top(0.0)
      .width(28.0)
      .height(28.0)
      .radius(14.0)
      .background(ACCENT)
      .opacity(on.get())
      .scale(0.6 + 0.4 * on.get())
  });
  Button::new(
    Stack::new()
      .style(SLOT)
      .child(disc)
      .child(face(false))
      .child(face(true)),
  )
  .accessible_name(move || format!("Workspace {}", slot.with(|s| s.id)))
  .on_click(move |cx| {
    cx.hyprland()
      .focus_workspace(&slot.with(|s| s.id).to_string())
  })
}

/// The time, stacked hour over minute down the vertical bar.
fn time(cx: &Cx) -> Column {
  let now = cx.clock(Precision::Minute);
  let digit = Style::new()
    .width(40.0)
    .text_align(TextAlign::Center)
    .font(mono(16.0).features(&[FontFeature::TABULAR_NUMBERS]));
  Column::new()
    .align(Align::Center)
    .gap(2)
    .child(
      icon("preferences-system-time-symbolic", 18, ACCENT_DEEP)
        .style(Style::new().padding_bottom(4)),
    )
    .child(Text::new(move || now.get().strftime("%H").to_string()).style(digit.color(INK)))
    .child(Text::new(move || now.get().strftime("%M").to_string()).style(digit.color(MUTED)))
}

/// The playing track's title, written down the bar under a note, while a
/// track plays. A click opens the dashboard's Media tab.
fn now_playing(cx: &Cx, s: State) -> Column {
  let player = crate::dashboard::player(cx);
  let playing = move || {
    player.with(|p| {
      p.as_ref()
        .is_some_and(|p| p.status == PlaybackStatus::Playing && !p.title.is_empty())
    })
  };
  let button = Button::new(
    Column::new()
      .align(Align::Center)
      .gap(8)
      .child(icon("folder-music-symbolic", 16, ACCENT))
      .child(
        Text::new(move || {
          player
            .with(|p| p.as_ref().map(|p| p.title.clone()))
            .unwrap_or_default()
        })
        .elide(Elide::End)
        .style(
          Style::new()
            .width(150.0)
            .height(20.0)
            .text_align(TextAlign::Center)
            .font(sans(13.0))
            .color(MUTED)
            .rotate_layout(Quarter::Clockwise),
        ),
      ),
  )
  .accessible_name("Now playing")
  .style(Style::new().padding(6, 4).radius(14.0))
  .hover_style(Style::new().background(HOVER))
  .on_click(move |_| {
    s.tab.set(Tab::Media);
    s.only(s.dashboard, true);
  });
  Column::new()
    .style(Style::new().padding_top(18))
    .visible(playing)
    .child(button)
}

/// The keyboard layout's code, such as `US`, when Hyprland has more than
/// one. A click switches to the next.
fn layout(cx: &Cx) -> Column {
  let layouts = cx.hyprland().keyboard_layouts();
  let code = move || {
    layouts.with(|l| {
      l.as_ref().map_or_else(String::new, |l| {
        let i = l.current_idx.unwrap_or(0) as usize;
        l.layouts
          .get(i)
          .cloned()
          .unwrap_or_else(|| l.current_name.chars().take(2).collect())
          .to_uppercase()
      })
    })
  };
  Column::new()
    .style(Style::new().padding_bottom(14))
    .visible(move || layouts.with(|l| l.as_ref().is_some_and(|l| l.layouts.len() > 1)))
    .child(
      Button::new(Text::new(code).style(Style::new().font(mono(13.0)).color(INK)))
        .accessible_name("Keyboard layout")
        .style(PILL_STYLE.height(30.0))
        .hover_style(Style::new().background(BLUSH))
        .on_click(|cx| cx.hyprland().next_keyboard_layout()),
    )
}

/// Tray items in their own colors. A click activates an item, or opens its
/// menu when the item is only a menu, and a right click opens the menu.
fn tray(cx: &Cx) -> Column {
  let tray = cx.tray();
  let items = tray.items();
  Column::new().gap(8).align(Align::Center).children_keyed(
    move || items.get(),
    |item: &TrayItem| item.id.clone(),
    |cx, item| {
      let scale = cx.scale();
      Button::new(
        Icon::new(move || {
          item
            .with(|i| i.icon((18.0 * scale.get()).round() as u32))
            .unwrap_or_else(|| named("application-x-executable-symbolic"))
        })
        .size(18),
      )
      .accessible_name(move || item.get().title)
      .style(Style::new().padding(3, 3).radius(8.0))
      .hover_style(Style::new().background(HOVER))
      .on_click(move |cx| {
        let item = item.get();
        if item.item_is_menu {
          open_tray_menu(cx, item.id);
        } else {
          cx.tray().activate(&item.id);
        }
      })
      .on_middle_click(move |cx| cx.tray().secondary_activate(&item.get().id))
      .on_right_click(move |cx| open_tray_menu(cx, item.get().id))
    },
  )
}

/// The menu of tray item `id`, next to its icon.
fn open_tray_menu(cx: &Cx, id: String) {
  cx.tray().open_menu(&id);
  cx.open_popup(move |cx| {
    let id = id.clone();
    let menu = cx.tray().menu();
    PopupWindow::new().renderer(RenderBackend::Gpu).child(
      Menu::new(move || menu.get().map(|m| m.entries).unwrap_or_default())
        // On the menu, not the popup, so its submenus get it too.
        .style(
          Style::new()
            .background(SURFACE)
            .radius(14.0)
            .padding(6, 6)
            .color(INK)
            .font(sans(14.0)),
        )
        .item_style(Style::new().padding(6, 10).radius(8.0))
        .hover_style(Style::new().background(HOVER))
        .separator_style(Style::new().background(DIVIDER).height(1.0))
        .on_open_submenu(|cx, entry| cx.tray().open_submenu(entry))
        .on_activate(move |cx, entry| cx.tray().menu_event(&id, entry)),
    )
  });
}

/// The day of the month over the month's short name.
fn date(cx: &Cx) -> Column {
  let today = cx.clock(Precision::Day);
  let part = move |fmt: &'static str, font: Font| {
    Text::new(move || today.get().strftime(fmt).to_string())
      .style(Style::new().font(font).color(MUTED))
  };
  Column::new()
    .align(Align::Center)
    .child(part(
      "%d",
      mono(15.0).features(&[FontFeature::TABULAR_NUMBERS]),
    ))
    .child(part("%b", sans(13.0)))
}

/// Network, Bluetooth, the volume, the battery and the power profile in one
/// pill, which opens the control center.
fn status(cx: &Cx, s: State) -> Button {
  let net = cx.network();
  let (devices, wifi) = (net.devices(), net.wifi_networks());
  let network = move || {
    if let Some(w) = wifi.with(|all| all.iter().find(|w| w.connected).map(|w| w.strength)) {
      return match w {
        75.. => "network-wireless-signal-excellent-symbolic",
        50.. => "network-wireless-signal-good-symbolic",
        25.. => "network-wireless-signal-ok-symbolic",
        _ => "network-wireless-signal-weak-symbolic",
      };
    }
    let wired = devices.with(|all| {
      all
        .iter()
        .any(|d| d.kind == NetworkKind::Ethernet && d.state == NetworkState::Connected)
    });
    if wired {
      "network-wired-symbolic"
    } else {
      "network-offline-symbolic"
    }
  };
  let bt = cx.bluetooth();
  let (adapters, bt_devices) = (bt.adapters(), bt.devices());
  let bluetooth = move || {
    let powered = adapters.with(|a| a.iter().any(|a| a.powered));
    let connected = bt_devices.with(|d| d.iter().any(|d| d.connected));
    match (powered, connected) {
      (_, true) => "bluetooth-active-symbolic",
      (true, false) => "bluetooth-symbolic",
      _ => "bluetooth-disabled-symbolic",
    }
  };
  let profile = cx.power_profiles().active();
  let power = move || match profile.get() {
    Some(PowerProfile::Performance) => "power-profile-performance-symbolic",
    Some(PowerProfile::PowerSaver) => "power-profile-power-saver-symbolic",
    _ => "power-profile-balanced-symbolic",
  };
  let sink = cx.audio().default_sink();
  let volume = move || {
    sink.with(|s| match s {
      None => "audio-volume-muted-symbolic",
      Some(s) if s.muted || s.volume_percent == 0 => "audio-volume-muted-symbolic",
      Some(s) if s.volume_percent < 34 => "audio-volume-low-symbolic",
      Some(s) if s.volume_percent < 67 => "audio-volume-medium-symbolic",
      Some(_) => "audio-volume-high-symbolic",
    })
  };
  let battery = cx.upower().display_device();
  let open = move || {
    let open = !s.cc.get_untracked();
    s.close_all();
    s.cc.set(open);
  };
  Button::new(
    Column::new()
      .gap(12)
      .padding(12, 0)
      .align(Align::Center)
      .child(Icon::new(move || named(network())).size(18).tint(INK))
      .child(Icon::new(move || named(bluetooth())).size(18).tint(INK))
      // Scroll for the volume, middle-click to mute.
      .child(
        Button::new(Icon::new(move || named(volume())).size(18).tint(INK))
          .accessible_name("Volume")
          .on_scroll(|cx, steps| cx.audio().change_volume(steps * 5))
          .on_middle_click(|cx| cx.audio().toggle_mute())
          .on_click(move |_| open()),
      )
      .child(
        Icon::new(move || {
          battery.with(|b| {
            b.as_ref()
              .map_or_else(|| named("battery-symbolic"), |b| named(&b.icon_name))
          })
        })
        .size(18)
        .tint(INK)
        .visible(move || battery.with(|b| b.as_ref().is_some_and(|b| b.present))),
      )
      .child(Icon::new(move || named(power())).size(18).tint(INK)),
  )
  .accessible_name("Control center")
  .style(PILL_STYLE)
  .hover_style(Style::new().background(BLUSH))
  .on_click(move |_| open())
}
