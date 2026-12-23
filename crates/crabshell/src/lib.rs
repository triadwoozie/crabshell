//! Build a Wayland desktop shell in Rust, including bars, launchers,
//! notifications and lock screens.
//!
//! A shell is a program whose `main` calls [`run`] with a root closure.
//! This example builds a bar for every output with
//! [`per_output`](ShellExt::per_output):
//!
//! ```no_run
//! use crabshell::prelude::*;
//!
//! const BAR: Style = Style::new()
//!     .background(Color::rgb(0x1e, 0x1e, 0x2e))
//!     .color(Color::rgb(0xcd, 0xd6, 0xf4));
//!
//! fn main() {
//!     crabshell::run(|cx| cx.per_output(bar));
//! }
//!
//! fn bar(cx: &Cx, output: &Output) -> PanelWindow {
//!     let count = cx.signal(0);
//!     PanelWindow::new(output)
//!         .anchors(Edge::Top | Edge::Left | Edge::Right)
//!         .height(30)
//!         .style(BAR)
//!         .child(
//!             Row::new().padding(4, 8).child(
//!                 Button::new(Text::new(move || format!("clicked {} times", count.get())))
//!                     .on_click(move |_| count.update(|count| *count += 1)),
//!             ),
//!         )
//! }
//! ```
//!
//! Widgets, styles and layout come from `crabshell-ui`, signals and effects
//! from `crabshell-reactive`, services from `crabshell-services` and
//! drawing and display support from `crabshell-render` and
//! `crabshell-wayland`. The [`prelude`] brings the config API into
//! scope. See the [examples](https://w0x7y.dev/crabshell/docs/examples.html)
//! for full configs, including the v0.1 bar with workspaces, tray, volume
//! and clock on each output.
//!
//! # How it works
//!
//! [`run`] gives the root closure a context that carries the shell's
//! services. Services start on first use, so a config that never asks for
//! audio opens no audio connection. Timers and samplers such as
//! [`cx.system_stats()`](crabshell_services::ServicesExt::system_stats)
//! live with the context that asked for them.
//! `per_output` runs its closure under a child owner per output, disposed
//! when the output goes or the compositor closes one of its windows. See
//! [`run`] for exit codes and logging.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod apps;
mod calc;
mod clipboard;
mod colors;
mod control;
mod desktop;
#[cfg(any(test, fuzzing))]
pub mod fuzz;
mod greeter;
mod hidden;
mod icon_theme;
mod ipc;
mod lazy;
mod per_output;
mod persist;
mod placement;
mod popover;
mod shell;
mod switch_log;
mod switcher;
#[cfg(target_env = "gnu")]
mod tuned;
mod wallpaper;

#[cfg(test)]
mod tests;

pub use calc::Calculation;
pub use clipboard::{Clipboard, ClipboardContent, ClipboardEntry};
/// The type of an output's `transform`, from
/// [`cx.outputs()`](ShellExt::outputs). Out of the prelude, beside `Mode`.
pub use crabshell_render::Turn;
/// The type of an output's `mode`, from [`cx.outputs()`](ShellExt::outputs).
/// Out of the prelude, since `Mode` is a common name.
pub use crabshell_wayland::Mode;
/// What a window draws with, passed to [`ShellExt::set_renderer`] and to
/// each window builder's `renderer`.
pub use crabshell_wayland::RenderBackend;
pub use hidden::{Hidden, IntoHidden};
/// The time library behind [`cx.clock()`](crabshell_services::ServicesExt::clock),
/// so a config can name `jiff::Zoned` without its own copy.
pub use jiff;
pub use lazy::IntoWindows;
pub use per_output::IntoPanels;
pub use popover::Popover;
/// The library that saves and reads the values of
/// [`cx.saved_state`](ShellExt::saved_state) and its like, so a config can
/// derive its traits without its own copy.
///
/// ```
/// use crabshell::serde::{Deserialize, Serialize};
///
/// #[derive(Serialize, Deserialize)]
/// #[serde(crate = "crabshell::serde")]
/// struct Settings {
///     dark: bool,
/// }
///
/// let saved = crabshell::serde_json::to_string(&Settings { dark: true });
/// assert_eq!(saved.unwrap(), r#"{"dark":true}"#);
/// ```
pub use serde;
/// The JSON library behind [`Niri::action`](crabshell_services::Niri::action)
/// and `on_event`, so a config can write `serde_json::json!` without its
/// own copy.
pub use serde_json;
pub use shell::{
  EXIT_NO_COMPOSITOR, EXIT_ROOT_PANICKED, Error, Shell, ShellExt, Toplevels, WindowManager, run,
};
pub use switcher::WindowSwitcher;
pub use wallpaper::Wallpaper;

/// The config API, in one `use crabshell::prelude::*`.
pub mod prelude {
  pub use crate::Wallpaper;
  pub use crate::{
    Calculation, Clipboard, ClipboardContent, ClipboardEntry, IntoHidden, IntoPanels, IntoWindows,
    Popover, ShellExt, Toplevels, WindowManager, WindowSwitcher,
  };
  pub use crabshell_reactive::{Effect, Memo, ReadSignal, Signal, untrack};
  pub use crabshell_services::Locale;
  #[cfg(feature = "dbus")]
  pub use crabshell_services::{
    ActiveConnection, AuthRequest, AuthState, Backlight, BatteryState, Bluetooth, BluetoothAdapter,
    BluetoothAdapterState, BluetoothAgent, BluetoothDevice, BluetoothDeviceState,
    BluetoothDiscovery, Brightness, CloseReason, ConnectionFailReason, Connectivity, DeviceKind,
    Logind, LoopStatus, Mpris, Network, NetworkDevice, NetworkKind, NetworkState, Notification,
    Notifications, PairingKind, PairingRequest, PerformanceDegradation, PlaybackStatus, Player,
    PolkitAgent, PowerDevice, PowerProfile, PowerProfiles, SavedConnection, Scanner, Timeout, Tray,
    TrayCategory, TrayHost, TrayItem, TrayMenu, TrayStatus, UPower, Urgency, WifiMode, WifiNetwork,
    WifiSecurity,
  };
  #[cfg(feature = "audio")]
  pub use crabshell_services::{AudioChannel, AudioNode, AudioStream, PeakTarget, Sink};
  pub use crabshell_services::{
    Condition, CurrentWeather, DailyWeather, DesktopAction, DesktopEntries, DesktopEntry,
    DiskUsage, FileError, FileErrorKind, FileView, FolderEntry, FolderView, GpuStats, GreetMessage,
    GreetState, Greetd, HourlyWeather, Http, HttpError, HttpErrorKind, Hyprland, HyprlandEvent,
    HyprlandKeyboardLayouts, HyprlandMonitor, HyprlandToplevel, HyprlandWorkspace, IntoCommand,
    Location, NetworkThroughput, Niri, NiriKeyboardLayouts, NiriWindow, NiriWorkspace, PipeWire,
    Precision, Process, PwLink, PwLinkGroup, PwLinkState, PwNode, ServicesExt, Socket,
    SocketServer, Sway, SwayEvent, SwayEventKind, SwayKeyboardLayouts, SwayOutput, SwayWindow,
    SystemInfo, SystemStats, Temperature, Units, Video, Weather, Workspace,
  };
  #[cfg(feature = "pam")]
  pub use crabshell_services::{Pam, PamError, PamMessage, PamResult, PamState};
  pub use crabshell_ui::{
    Adjust, Align, Anchors, Animate, Animation, AnimationController, Border, BorderSide, Button,
    Canvas, Cap, Capture, CaptureCapabilities, CaptureFrame, CaptureSource, CaptureStatus, Color,
    ColorParseError, Column, CursorShape, Cx, Dither, Drag, DragContent, DragPhase, Easing, Edge,
    Elide, FillRule, Fit, FloatingWindow, Font, FontAxis, FontFeature, Gradient, GradientShape,
    Grid, GridView, HotEdge, Icon, IconPixels, IconSource, Image, ImageFilters, ImageStatus,
    ImageTransition, IntoProp, Join, Justify, Key, KeyEvent, KeyboardFocus, Layer, ListView,
    Margins, Mask, Matrix4, Menu, MenuEntry, MenuToggle, Modifiers, Output, Padding, Paint,
    PanelWindow, Path, PathAnimation, PathView, Pen, Pinch, PinchPhase, Point, PointerButton,
    PopupWindow, Property, Quarter, Radii, Rect, Region, Reveal, Row, ScreenCorners,
    ScreencopyView, ScrollSource, ScrollView, SessionLock, ShaderEffect, Shadow, Size, Slider,
    Spacer, Span, Spring, Stack, Step, Stroke, Style, SubpixelOrder, SwipeView, TableColumn,
    TableView, Text, TextAlign, TextArea, TextHinting, TextInput, TextMetrics, Timer, Transition,
    Trim, WallPicker, WallPickerKeys, WallPickerStyle, Wheel, WheelAxis, Widget, parse_markup,
  };
  pub use crabshell_wayland::{
    OutputInfo, RenderBackend, Toplevel, Windowset, WindowsetProjection,
  };
  /// For [`cx.after`](Cx::after) and [`cx.interval`](Cx::interval).
  pub use std::time::Duration;
}
