//! [`ShellExt`], the shell-level methods available on every [`Cx`].

use std::cell::Cell;
use std::panic::{self, AssertUnwindSafe, Location};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use crabshell_reactive::{Memo, ReadSignal, Signal, untrack};
use crabshell_render::IconLookup;
use crabshell_services::ServicesExt;
#[cfg(feature = "dbus")]
use crabshell_services::{DesktopEntry, Notification};
use crabshell_ui::{
  Color, Cx, FloatingWindow, IconSource, IntoProp, Lock, Output, Reveal, SessionLock, Window,
};
use crabshell_wayland::{OutputInfo, Platform, RenderBackend};
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::{
  OnDispose, Service, Shown, Toplevels, WindowManager, exit_process, remove_clipboard_files,
  schedule, set_if_changed,
};
use crate::apps;
use crate::clipboard::{Clipboard, History};
use crate::colors;
use crate::control;
use crate::lazy::IntoWindows;
use crate::per_output::{self, IntoPanels};
use crate::placement::Placement;
use crate::popover::Popover;
use crate::switcher::{self, WindowSwitcher};
#[cfg(doc)]
use crate::{EXIT_ROOT_PANICKED, run};

/// What a context can ask of the shell. In the prelude, so `cx.per_output`
/// works with no other import.
pub trait ShellExt {
  /// Calls `f` for every output there is now and every one that appears
  /// later, and shows the windows it returns on it.
  ///
  /// Each output's call runs under a child owner of this context: when
  /// the output goes, that owner is disposed, so its windows and
  /// everything `f` created are dropped. If the compositor closes one of
  /// them, the rest go too, and nothing is built for that output until it
  /// is announced again. When this context's own owner is disposed, the
  /// call ends and every window it built goes. A panic in `f` is logged
  /// with its path, such as `per_output[DP-1] (called at src/main.rs:4)`,
  /// and the other outputs carry on. If every closure panics for the
  /// outputs there at startup and no other window was made, [`run`] exits
  /// with [`EXIT_ROOT_PANICKED`].
  ///
  /// Call it from the root closure, or from inside another `per_output`'s
  /// `f`. Called from an effect, it would start another set of windows
  /// each time the effect runs.
  #[track_caller]
  fn per_output<W: IntoPanels>(&self, f: impl Fn(&Cx, &Output) -> W + 'static);

  /// Every output the compositor announced, in the order they came, as
  /// Quickshell's `Quickshell.screens`: each one's name, description,
  /// make and model, place and size in logical pixels, scale, physical
  /// size and transform. It changes as an output comes, goes or tells
  /// something new, such as a scale the user set, so a binding that reads
  /// it follows. An output is listed before `per_output` builds for it.
  /// Every caller shares one list, which lives as long as the shell.
  ///
  /// ```no_run
  /// use crabshell::prelude::*;
  ///
  /// fn bar(cx: &Cx, output: &Output) -> PanelWindow {
  ///     let outputs = cx.outputs();
  ///     let name = output.name();
  ///     PanelWindow::new(output).child(Text::new(move || {
  ///         outputs.with(|all| match all.iter().find(|info| info.name == name) {
  ///             Some(info) => format!("{} at {}", info.model, info.fractional_scale),
  ///             None => String::new(),
  ///         })
  ///     }))
  /// }
  /// ```
  fn outputs(&self) -> ReadSignal<Vec<OutputInfo>>;

  /// Reads the preferred output or the first connected output, if any.
  /// Call inside a binding to follow hotplug and changes to the preferred name.
  /// This is a config preference, independent of compositor focus.
  fn primary_output(&self, preferred: &str) -> Option<OutputInfo> {
    self.outputs().with(|all| {
      all
        .iter()
        .find(|o| o.name == preferred)
        .or_else(|| all.first())
        .cloned()
    })
  }

  /// One output of [`outputs`](Self::outputs) by name, a value or a
  /// closure: its size, place and scale in logical pixels, or `None`
  /// while there is no such output. The memo goes with this context.
  ///
  /// ```no_run
  /// use crabshell::prelude::*;
  ///
  /// fn bar(cx: &Cx, output: &Output) -> PanelWindow {
  ///     let info = cx.output_info(output.name());
  ///     let width = move || info.with(|info| info.as_ref().map_or(1920, |info| info.width));
  ///     PanelWindow::new(output).child(Text::new(move || format!("{} px wide", width())))
  /// }
  /// ```
  #[track_caller]
  fn output_info(&self, name: impl IntoProp<String>) -> Memo<Option<OutputInfo>>;

  /// The logical size of an output's work area, named by a value or a
  /// closure: what other layers' exclusive zones, such as a bar's, leave
  /// of it. `None` until the compositor says and while there is no such
  /// output. No protocol gives its position, but a window anchored to all
  /// four edges is placed in it, so size content with this and let the
  /// anchors place it. While any of these lives, each output holds an
  /// unmapped layer surface the compositor configures only when the work
  /// area may change, so it wakes nothing at rest; the last one going
  /// destroys them. The memo goes with this context.
  ///
  /// ```no_run
  /// use crabshell::prelude::*;
  ///
  /// fn overlay(cx: &Cx, output: &Output) -> PanelWindow {
  ///     let area = cx.work_area(output.name());
  ///     let side = move || area.get().map_or(400.0, |(w, h)| w.min(h) as f32 / 2.0);
  ///     PanelWindow::new(output)
  ///         .anchors(Edge::Top | Edge::Bottom | Edge::Left | Edge::Right)
  ///         .child(Column::new().style(move || Style::new().width(side()).height(side())))
  /// }
  /// ```
  #[track_caller]
  fn work_area(&self, output: impl IntoProp<String>) -> Memo<Option<(u32, u32)>>;

  /// The name of the output that has the keyboard focus, where a dialog
  /// or an OSD shows: the focused monitor on Hyprland, the focused
  /// workspace's output on niri and Sway, read from the compositor's IPC,
  /// and elsewhere the first output of the window
  /// `wlr-foreign-toplevel-management` says is focused. `None` until the
  /// compositor says, and while no window has the focus elsewhere.
  ///
  /// ```no_run
  /// use crabshell::prelude::*;
  ///
  /// crabshell::run(|cx| {
  ///     let focused = cx.focused_output();
  ///     cx.per_output(move |_cx, output| {
  ///         let name = output.name();
  ///         let here = move || focused.get().as_deref() == Some(name.as_str());
  ///         PanelWindow::new(output).child(Text::new("focused").visible(here))
  ///     });
  /// });
  /// ```
  fn focused_output(&self) -> Memo<Option<String>>;

  /// Shows `window`, a floating window, for as long as this context
  /// lives: when its owner is disposed, the window goes. Its `visible`
  /// shows and hides it meanwhile.
  fn floating(&self, window: FloatingWindow);

  /// Shows the panels `build` gives for each output while `open` is true,
  /// as [popovers](crabshell_ui::PanelWindow::popover) that move in and
  /// out as `reveal` says, and frees them, with everything `build` made,
  /// once they have moved out after `open` turns false: after the exit
  /// transition's [`duration`](crabshell_ui::Transition::duration) and
  /// delay, or at once for `Transition::new(0)`.
  /// Nothing of them exists while closed, so a closed popover costs
  /// nothing. Escape closes it, and so does a click elsewhere where the
  /// compositor has `hyprland-focus-grab-v1`, through the popover's own
  /// grab; closing, it lets go of the keyboard, the grab and every click
  /// by itself. A button on a bar toggles it without a grab on the bar; on
  /// Hyprland 0.57 a bar given `.focus_grab(open)` closed the popover as it
  /// opened. A panic in `build` is logged as
  /// [`per_output`](Self::per_output)'s are.
  ///
  /// The [`Popover`] it gives says whether the panels are there, for
  /// content that must stay until they have moved out, and takes an
  /// `on_close` that runs once they are freed.
  ///
  /// ```no_run
  /// use crabshell::prelude::*;
  ///
  /// crabshell::run(|cx| {
  ///     let open = cx.signal(false);
  ///     let query = cx.signal(String::new());
  ///     cx.ipc_toggle("dashboard", open);
  ///     let reveal = Reveal::slide(Edge::Top).exit(Transition::new(0));
  ///     cx.popover(open, reveal, |_cx, output| {
  ///         PanelWindow::new(output)
  ///             .anchors(Edge::Top)
  ///             .width(400)
  ///             .height(300)
  ///             .child(Text::new("dashboard"))
  ///     })
  ///     .on_close(move |_| query.set(String::new()));
  ///     cx.per_output(move |_cx, output| {
  ///         let toggle = move |_: &Cx| open.update(|open| *open = !*open);
  ///         PanelWindow::new(output)
  ///             .anchors(Edge::Top | Edge::Left | Edge::Right)
  ///             .height(30)
  ///             .child(Button::new(Text::new("dashboard")).on_click(toggle))
  ///     });
  /// });
  /// ```
  #[track_caller]
  fn popover<W: IntoPanels>(
    &self,
    open: Signal<bool>,
    reveal: impl IntoProp<Reveal>,
    build: impl Fn(&Cx, &Output) -> W + 'static,
  ) -> Popover;

  /// Builds the windows `build` gives only while `active`, a value or a
  /// closure, is true, as Quickshell's `LazyLoader`: each time it turns
  /// true, `build` runs under a child owner of this context, and when it
  /// turns false that owner is disposed, so the windows and everything
  /// `build` made go, timers and services included. `build` returns a
  /// [`PanelWindow`](crabshell_ui::PanelWindow), several, a
  /// [`FloatingWindow`], a [`SessionLock`], or `()` after calling
  /// [`per_output`](Self::per_output), [`popover`](Self::popover) or
  /// [`floating`](Self::floating) itself. Called inside a `per_output`
  /// builder, a panel on that output goes with it and comes back with it.
  /// A panic in `build` is logged as
  /// `cx.lazy_window at <file:line> panicked`, and nothing shows until
  /// `active` turns true again; one in `active` is logged by its memo and
  /// counts as false.
  ///
  /// ```no_run
  /// use crabshell::prelude::*;
  ///
  /// crabshell::run(|cx| {
  ///     let osd = cx.signal(false);
  ///     cx.ipc_toggle("osd", osd);
  ///     cx.per_output(move |cx, output| {
  ///         let here = output.clone();
  ///         cx.lazy_window(move || osd.get(), move |_cx| {
  ///             PanelWindow::new(&here).anchors(Edge::Bottom).height(60).child(Text::new("volume"))
  ///         });
  ///         PanelWindow::new(output).anchors(Edge::Top | Edge::Left | Edge::Right).height(30)
  ///     });
  /// });
  /// ```
  #[track_caller]
  fn lazy_window<W: IntoWindows>(
    &self,
    active: impl IntoProp<bool>,
    build: impl Fn(&Cx) -> W + 'static,
  );

  /// One `open` signal per name, for popovers of which at most one is
  /// open: setting one `true` sets the others `false`, so each closes as
  /// it would on Escape. Each is registered as
  /// [`ipc_toggle`](Self::ipc_toggle) does under its name, so
  /// `crabshell ipc launcher open` closes the dashboard. Each member is a
  /// popover of its own, with its own windows, so the part of the screen
  /// that takes clicks is the open member's panels and nothing else.
  ///
  /// ```no_run
  /// use crabshell::prelude::*;
  ///
  /// crabshell::run(|cx| {
  ///     let [dashboard, launcher] = cx.popover_group(["dashboard", "launcher"]);
  ///     cx.popover(dashboard, Reveal::slide(Edge::Top), |_cx, output| {
  ///         PanelWindow::new(output).anchors(Edge::Top).width(400).height(300)
  ///     });
  ///     cx.popover(launcher, Reveal::pop(), |_cx, output| {
  ///         PanelWindow::new(output).width(600).height(400)
  ///     });
  /// });
  /// ```
  #[track_caller]
  fn popover_group<const N: usize>(&self, names: [&str; N]) -> [Signal<bool>; N];

  /// Runs `f` once after `shown` turns false and the compositor has since
  /// presented a frame without the hidden panel, so a screen capture such
  /// as `grim` started from a button inside the panel doesn't catch it.
  ///
  /// `shown` is `true` while the panel is still showing and `false` once
  /// it is gone: a `Signal<bool>`, `ReadSignal<bool>`, `Memo<bool>`,
  /// [`Popover`], `bool`, or closure returning `bool`. Passing the
  /// `Signal<bool>` that drives a [`popover`](Self::popover) waits out
  /// that popover's exit transition too, not just for the signal to turn
  /// `false`. Called from inside a `popover` or `lazy_window` (such as a
  /// button's `on_click`), the wait attaches to its enclosing parent
  /// context so it survives the panel closing and passes that live context
  /// to `f`.
  ///
  /// Once `shown` is false and every destroy and pending draw in that turn
  /// has committed, the shell requests `wl_surface.frame` on one staying
  /// mapped surface per output (highest layer first) and runs `f` when all
  /// answer; if no staying mapped surface exists, it falls back to
  /// `wl_display.sync` after the destroying commit, which proves the
  /// compositor processed the unmap or destroy but can't prove a later
  /// scanout. If `shown` turns true again before that frame arrives, the
  /// wait cancels and arms again on the next hide. If the shell exits or
  /// the attaching context's owner is disposed first, `f` never runs and
  /// leaks nothing. A panic in `shown` or `f` is logged with the call site
  /// and widget path and the shell keeps running.
  ///
  /// ```no_run
  /// use crabshell::prelude::*;
  ///
  /// fn screenshot_button(open: Signal<bool>) -> Button {
  ///     Button::new(Text::new("Screenshot")).on_click(move |cx| {
  ///         open.set(false);
  ///         cx.after_hidden(open, |cx| {
  ///             cx.exec_detached(["grim", "/tmp/shot.png"]);
  ///         });
  ///     })
  /// }
  /// ```
  #[track_caller]
  fn after_hidden(&self, shown: impl crate::IntoHidden, f: impl FnOnce(&Cx) + 'static);

  /// Lets `crabshell ipc <target> toggle`, `open` and `close` set `open`,
  /// as a popover's. Each sets it only when that changes it.
  #[track_caller]
  fn ipc_toggle(&self, target: &str, open: Signal<bool>);

  /// Whether the user has been idle for `timeout`: `true` once no key,
  /// pointer or touch input came for that long, and `false` again as soon
  /// as one does. The compositor says when, so nothing wakes the shell
  /// meanwhile, and windows that inhibit idle, such as a playing video or
  /// a bar's `inhibit_idle`, hold it off. The watch ends when this
  /// context's owner goes. Without `ext-idle-notify-v1` it stays `false`,
  /// and that is logged.
  fn idle_monitor(&self, timeout: Duration) -> ReadSignal<bool>;

  /// Tints every output toward `kelvin`, a value or a closure, while it
  /// gives `Some`: 6500 shows colors as they are and lower is warmer, from
  /// 1000, as `wlsunset -t 4500` gives a constant 4500 K. `None`, or this
  /// context going, gives the outputs back their own colors. It changes
  /// the gamma only when the value does, so it wakes nothing at rest. The
  /// compositor lets one program hold an output's gamma: one it refuses,
  /// as while wlsunset runs, is logged and skipped, and a shell a reload
  /// starts waits until the old one is gone. One night light at a time;
  /// the last value set wins. Without `wlr-gamma-control-unstable-v1`
  /// nothing changes, and that is logged once.
  ///
  /// ```no_run
  /// use crabshell::prelude::*;
  ///
  /// crabshell::run(|cx| {
  ///     let night = cx.saved_state("night", false);
  ///     cx.night_light(move || night.get().then_some(4500));
  ///     cx.ipc("night", "toggle", move |_| {
  ///         night.update(|on| *on = !*on);
  ///         Ok(String::new())
  ///     });
  /// });
  /// ```
  fn night_light(&self, kelvin: impl IntoProp<Option<u32>>);

  /// Whether the user holds the compositor's binding for `app_id`'s
  /// global shortcut `name`: `true` from press to release, and a press
  /// shows for at least one flush. On Hyprland,
  /// `bind = SUPER, D, global, crabshell:launcher` binds it. Calls with the
  /// same app id and name share one registration, with the first one's
  /// description. If another program registers the same pair, Hyprland ends
  /// the connection of whichever comes second, so pick an app id of the
  /// config's own. The watch ends with this context's owner. Without
  /// `hyprland-global-shortcuts-v1`, or with a NUL byte or more than 4000
  /// bytes in the strings, it stays `false` and that is logged.
  ///
  /// ```no_run
  /// use crabshell::prelude::*;
  ///
  /// crabshell::run(|cx| {
  ///     let held = cx.global_shortcut("crabshell", "launcher", "Show the launcher");
  ///     let open = cx.signal(false);
  ///     cx.effect(move || {
  ///         if held.get() {
  ///             open.update(|open| *open = !*open);
  ///         }
  ///     });
  ///     cx.floating(
  ///         FloatingWindow::new()
  ///             .visible(move || open.get())
  ///             .child(Text::new("launcher")),
  ///     );
  /// });
  /// ```
  fn global_shortcut(&self, app_id: &str, name: &str, description: &str) -> ReadSignal<bool>;

  /// Locks the session while `lock`'s `locked` is true, and gives `true`
  /// while the compositor says it is locked. Every output gets a surface
  /// built by `lock`'s `surface`. A refusal, as when another program holds
  /// the lock, is logged, written to `lock`'s
  /// [`refused`](SessionLock::refused) signal, and retried the next time
  /// `locked` turns true. Without `ext-session-lock-v1` it never locks,
  /// and that is logged once.
  ///
  /// If this context goes, or the shell exits or crashes, while locked, the
  /// session stays locked, as the protocol wants. So keep `locked` in a file
  /// under `$XDG_RUNTIME_DIR` with
  /// [`json_file`](crabshell_services::ServicesExt::json_file), and the next
  /// shell locks again. [`session_state`](Self::session_state) covers a reload only.
  ///
  /// ```no_run
  /// use crabshell::prelude::*;
  ///
  /// crabshell::run(|cx| {
  ///     let dir = std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_default();
  ///     let locked = cx.json_file(std::path::Path::new(&dir).join("lock.json"), false);
  ///     // `crabshell ipc lock on`, as from an idle daemon.
  ///     cx.ipc("lock", "on", move |_| {
  ///         locked.set(true);
  ///         Ok(String::new())
  ///     });
  ///     cx.session_lock(
  ///         SessionLock::new()
  ///             .locked(move || locked.get())
  ///             .surface(move |_, output| {
  ///                 Button::new(Text::new(format!("unlock {}", output.name())))
  ///                     .on_click(move |_| locked.set(false))
  ///             }),
  ///     );
  /// });
  /// ```
  fn session_lock(&self, lock: SessionLock) -> ReadSignal<bool>;

  /// The main colors of the image file at `path`, most common first, as
  /// for a theme taken from a wallpaper: up to 2^`depth` of them, with
  /// `depth` clamped to 0..=8. The file is read as [`Image`] reads it,
  /// halved until its longer side is at most 128 pixels, and cut by
  /// median cut; see [`crabshell_render::quantize_colors`].
  ///
  /// It starts empty and fills once the colors are found, on a thread of
  /// its own, so a large image doesn't hold up the shell. A closure path
  /// is followed: when it changes, the colors are found again and
  /// replace the old ones, and an older path's never land after a newer
  /// one's. A file that can't be read is logged with its path and gives
  /// an empty list. Nothing is set once this context's owner goes.
  ///
  /// [`Image`]: crabshell_ui::Image
  #[track_caller]
  fn quantize_colors(&self, path: impl IntoProp<PathBuf>, depth: u8) -> ReadSignal<Vec<Color>>;

  /// Shares the wallpaper at `path`, a value or a closure, with the
  /// greeter: copies it into `/var/cache/crabshell-greeter`, the folder
  /// `sudo crabshell setup greeter` makes, where the greeter reads it with
  /// [`shared_wallpaper`](Self::shared_wallpaper). It copies when the path
  /// changes, and at the start only when the folder doesn't hold that
  /// picture yet, on a thread of its own; nothing runs in between. The
  /// copy is readable by the folder's group. A PNG, JPEG, WebP, GIF or SVG
  /// file by its extension, up to 32 MiB, is copied; anything else, an
  /// empty path, and a missing folder are logged and skipped. A panic in
  /// the closure is logged as `cx.share_wallpaper (called at <file:line>)`
  /// and stops the sharing.
  ///
  /// ```no_run
  /// use std::path::PathBuf;
  ///
  /// use crabshell::prelude::*;
  ///
  /// fn wallpaper(cx: &Cx) {
  ///     let wall = cx.saved_state("wallpaper", PathBuf::from("/usr/share/backgrounds/default.png"));
  ///     cx.share_wallpaper(move || wall.get());
  /// }
  /// ```
  #[track_caller]
  fn share_wallpaper(&self, path: impl IntoProp<PathBuf>);

  /// Shares the wallpaper in `source` with the greeter, as
  /// [`share_wallpaper`](Self::share_wallpaper) does for a path, so a
  /// wallpaper compiled in with `include_bytes!` and shown with
  /// [`Wallpaper::from_source`](crate::Wallpaper::from_source) needs no
  /// temporary file. Takes an [`IconSource`], an `Option` of one, or a
  /// closure returning `Option<IconSource>`, matching
  /// `Wallpaper::from_source`.
  ///
  /// `IconSource::File` follows the same rules as `share_wallpaper`.
  /// `IconSource::Bytes` checks the format by its first bytes (PNG, JPEG,
  /// WebP, GIF or SVG) and the 32 MiB cap, and writes it as
  /// `wallpaper.<hash>.<extension>` (the 16-digit FNV-1a hash of the
  /// bytes), mode 640, through a partial file renamed into place, then
  /// points `wallpaper` at it and removes older pictures. At the next
  /// start, a matching link and file size skip the write without
  /// rereading the folder. `None` and an empty file path do nothing;
  /// `IconSource::Name`, `IconSource::Pixels`, unrecognized bytes, files
  /// past 32 MiB and a missing folder are logged and skipped. A panic in
  /// the closure is logged as
  /// `cx.share_wallpaper_source (called at <file:line>)` and stops the
  /// sharing.
  ///
  /// ```no_run
  /// use crabshell::prelude::*;
  ///
  /// const WALL: &[u8] = b"\x89PNG\r\n\x1a\n";
  ///
  /// fn wallpaper(cx: &Cx) {
  ///     cx.share_wallpaper_source(IconSource::Bytes(WALL));
  /// }
  /// ```
  #[track_caller]
  fn share_wallpaper_source(&self, source: impl IntoProp<Option<IconSource>>);

  /// The wallpaper a user's shell shared with
  /// [`share_wallpaper`](Self::share_wallpaper), for a greeter to show, or
  /// `None` when there is none: the folder is missing, which is logged
  /// with the setup command, nothing was shared yet, or the shared file
  /// isn't a picture of up to 32 MiB inside the folder, which is logged.
  fn shared_wallpaper(&self) -> Option<PathBuf>;
  /// Every program's windows, with their titles, app ids, outputs and
  /// states, and requests to focus, close, maximize, minimize and
  /// fullscreen them. Every caller shares one list, started on the first
  /// call, which lives as long as the shell and wakes it only when the
  /// compositor says a window changed. Without
  /// `wlr-foreign-toplevel-management` it stays empty, and that is logged.
  fn toplevels(&self) -> Toplevels;

  /// The window in [`toplevels`](Self::toplevels) that `notification`
  /// most likely came from, for a click that brings its app forward with
  /// [`Toplevels::activate`], or `None`. The first rule that matches any
  /// window decides, and among the windows it matches the focused one
  /// wins, else the first listed:
  ///
  /// 1. The window's app id and the notification's `desktop_entry` or
  ///    `app_name` lead to the same desktop entry, as
  ///    [`DesktopEntries::lookup`] finds one, or as an entry's name equals
  ///    the app name ignoring ASCII case. Visual Studio Code's "Visual
  ///    Studio Code" finds its `code` window this way.
  /// 2. The app id equals the desktop entry hint, with or without
  ///    `.desktop`, or the app name, counting only letters and digits and
  ///    ignoring case, so `Telegram Desktop` matches `TelegramDesktop` and
  ///    `Google Chrome` matches `google-chrome`. A reverse-DNS app id's
  ///    last part counts too, so `Firefox` matches `org.mozilla.firefox`,
  ///    and the hint's last part counts against a whole app id, but two
  ///    last parts never match each other, since the `desktop` in
  ///    `org.telegram.desktop` says nothing.
  /// 3. The window's title holds the app name, at least three characters,
  ///    as a whole word ignoring case: an Electron app whose app id says
  ///    nothing, or a terminal program such as `aerc` in a terminal titled
  ///    after it.
  ///
  /// A notification with neither field matches nothing, as does
  /// `notify-send` from a shell, which has no window. It reads the
  /// windows and the desktop entries as a binding does, and starts
  /// [`cx.desktop_entries()`](crabshell_services::ServicesExt::desktop_entries)
  /// on the first call.
  ///
  /// [`DesktopEntries::lookup`]: crabshell_services::DesktopEntries::lookup
  ///
  /// ```no_run
  /// use crabshell::prelude::*;
  ///
  /// fn open_app(cx: &Cx, notification: &Notification) {
  ///   if let Some(id) = cx.notification_toplevel(notification) {
  ///     cx.toplevels().activate(id);
  ///   }
  /// }
  /// ```
  #[cfg(feature = "dbus")]
  fn notification_toplevel(&self, notification: &Notification) -> Option<u64>;

  /// The Alt+Tab window switcher's state, shared by every caller: whether
  /// it is open, the windows it offers in focus order and the one picked,
  /// so a config only draws the tiles. The first call registers
  /// `crabshell ipc switcher next`, `prev`, `toggle`, `accept` and
  /// `close`, which a compositor's Alt+Tab and Alt+Shift+Tab binds call,
  /// and accepts when Alt is let go in any of the shell's windows, so show
  /// the switcher in one that takes the keyboard, as `cx.popover` does.
  /// It lives as long as the shell.
  ///
  /// ```no_run
  /// use crabshell::prelude::*;
  ///
  /// const TILE: Style = Style::new().padding(8, 12).radius(6.0);
  /// const PICKED: Style = TILE.background(Color::rgb(0x45, 0x47, 0x5a));
  ///
  /// crabshell::run(|cx| {
  ///     let switcher = cx.window_switcher();
  ///     cx.popover(switcher.open(), Reveal::pop(), move |_cx, output| {
  ///         PanelWindow::new(output)
  ///             .fit_content(true)
  ///             .on_key(move |_cx, key| switcher.key(key))
  ///             .child(Row::new().children_keyed(
  ///                 move || switcher.windows().get(),
  ///                 |window| window.id,
  ///                 move |_cx, window| {
  ///                     let id = window.get_untracked().id;
  ///                     let picked = move || switcher.picked().get() == Some(id);
  ///                     Button::new(Text::new(move || window.get().title))
  ///                         .style(move || if picked() { PICKED } else { TILE })
  ///                         .on_click(move |_| {
  ///                             switcher.picked().set(Some(id));
  ///                             switcher.accept();
  ///                         })
  ///                 },
  ///             ))
  ///     });
  /// });
  /// ```
  #[track_caller]
  fn window_switcher(&self) -> WindowSwitcher;

  /// The compositor's workspaces through `ext-workspace-v1`, as
  /// Quickshell's `WindowManager`: windowsets, the projections they are
  /// shown in, and requests to activate, deactivate, remove, move and
  /// create them. Every caller shares one list, started on the first
  /// call, which lives as long as the shell and wakes it only when the
  /// compositor says a workspace changed. Without `ext-workspace-v1` it
  /// stays empty, and that is logged.
  ///
  /// ```no_run
  /// use crabshell::prelude::*;
  ///
  /// fn workspaces(cx: &Cx, output: &Output) -> Row {
  ///     let manager = cx.window_manager();
  ///     let name = output.name();
  ///     Row::new().children_keyed(
  ///         move || manager.windowsets_on(&name),
  ///         |set| set.id,
  ///         move |_, set| {
  ///             Button::new(Text::new(move || set.get().name))
  ///                 .on_click(move |_| manager.activate(set.get().id))
  ///         },
  ///     )
  /// }
  /// ```
  fn window_manager(&self) -> WindowManager;

  /// The clipboard: its text, a history of what was copied, and setting
  /// it. Through `ext-data-control-v1` it follows every copy, from any
  /// program, whether or not a shell window has the keyboard; without it,
  /// only while one has, and that is logged. The first call starts
  /// following it, so a config that never asks binds nothing.
  ///
  /// ```no_run
  /// use crabshell::prelude::*;
  ///
  /// fn last_copied(cx: &Cx) -> Text {
  ///     let text = cx.clipboard().text();
  ///     Text::new(move || text.get().unwrap_or_default())
  /// }
  /// ```
  fn clipboard(&self) -> Clipboard;

  /// Ends the shell with exit status `code`, as Quickshell's `Qt.quit()`:
  /// the programs the config started are stopped and the IPC socket
  /// removed first, then the shell exits. Under `crabshell run`, 0 ends
  /// the supervisor too, and any status but 0 and 2 starts the shell
  /// again. A greeter calls it once its session starts.
  fn exit(&self, code: i32) -> !;

  /// Asks `crabshell run` for a reload, as Quickshell's
  /// `Quickshell.reload`: it rebuilds the config if its sources changed,
  /// and starts the shell again either way, with this one running until
  /// the new one has drawn. Without the supervisor it is logged and
  /// nothing happens.
  fn reload(&self);

  /// Looks icon names up in `theme`, such as `"Adwaita"`. Without it, a
  /// shell from [`run`] uses GTK's `gtk-icon-theme-name` from
  /// `$XDG_CONFIG_HOME/gtk-3.0/settings.ini`, else `gtk-4.0`'s, else
  /// `hicolor`. Every window is repainted.
  fn set_icon_theme(&self, theme: impl Into<String>);

  /// Sets what windows draw with unless they ask for their own with
  /// `renderer`, as [`PanelWindow::renderer`](crabshell_ui::PanelWindow::renderer)
  /// does. [`RenderBackend::Cpu`] is the default; [`RenderBackend::Gpu`]
  /// draws through `vello` on `wgpu` when `crabshell` is built with the
  /// `gpu` feature and a compatible GPU adapter is present, falling back to
  /// CPU with a warning otherwise. `CRABSHELL_RENDERER=cpu|gpu` in the
  /// environment beats this call and every window's own. Each window it
  /// moves is repainted whole.
  ///
  /// The GPU device opens on a helper thread when the first window drawn on
  /// the GPU is drawn, which draws on the CPU until it is ready, and closes
  /// once no shown window is, so a GPU picker costs its memory while open.
  /// With NVIDIA's driver an open device held 350–490 MiB and woke the
  /// shell about 4 times a second. Keep the default and give the GPU only
  /// to a window whose frames are too slow on the CPU, such as a
  /// full-screen `WallPicker`.
  fn set_renderer(&self, backend: RenderBackend);

  /// Sets the default text hinting mode for fonts that don't specify one.
  /// [`TextHinting::Normal`](crabshell_ui::TextHinting::Normal) snaps glyph
  /// positions to whole pixels for sharper 1x text.
  fn set_text_hinting(&self, hinting: crabshell_ui::TextHinting);

  /// Sets the subpixel antialiasing layout for 1x CPU text on opaque
  /// backgrounds. [`SubpixelOrder::Auto`](crabshell_ui::SubpixelOrder::Auto)
  /// follows each output's `wl_output` subpixel geometry.
  fn set_subpixel_order(&self, order: crabshell_ui::SubpixelOrder);

  /// The file the icon theme resolves `name` to at `size` logical pixels,
  /// through the themes it inherits and `hicolor`, as an [`Icon`](crabshell_ui::Icon) finds
  /// it; `.is_some()` says the theme has the icon. An absolute path or a
  /// local `file://` URI gives that file if it is one. A file `Icon` would
  /// refuse, such as an SVG with a filter, gives `None` either way. It sees a
  /// [`set_icon_theme`](ShellExt::set_icon_theme) at once, but isn't
  /// reactive itself: keep the theme's name in a signal, call
  /// `set_icon_theme` before setting it, and read it in the binding that
  /// calls this. `None` without the shell [`run`] starts.
  fn icon_path(&self, name: &str, size: u32) -> Option<PathBuf>;

  /// The icon to draw for an app at `size` logical pixels: a window's
  /// app id or X11 class, a desktop entry's ID, a notification's
  /// `app_icon` or `desktop_entry`, or any icon name, path or `file://`
  /// URI. The first of these that is there wins:
  ///
  /// 1. A path or a local `file://` URI, `%xx` escapes undone, gives that
  ///    file if it is one, else `None`.
  /// 2. The desktop entry [`DesktopEntries::lookup`] finds: its icon file,
  ///    or its icon name in the theme.
  /// 3. `name` itself, then lowercased, as an X11 class such as `Spotify`
  ///    names its icon `spotify`, in the theme.
  /// 4. Each of those names with `-symbolic`, in the theme.
  ///
  /// `None` otherwise, so a config picks its own fallback:
  /// `.unwrap_or(IconSource::Name("application-x-executable".into()))`.
  /// Every file is checked as [`icon_path`](Self::icon_path) checks it,
  /// so a file an `Icon` would refuse counts as missing, a path or an
  /// entry's file as much as a theme's. A call in a binding runs again when the
  /// desktop entries change, so an icon found from the app id alone
  /// before the entries finish loading, a moment after the first frame,
  /// turns into the entry's once they do. The theme isn't followed:
  /// after [`set_icon_theme`](Self::set_icon_theme), read the theme's
  /// name in the binding as for `icon_path`. A name, as opposed to a path,
  /// starts [`cx.desktop_entries()`](crabshell_services::ServicesExt::desktop_entries)
  /// on the first call.
  ///
  /// [`DesktopEntries::lookup`]: crabshell_services::DesktopEntries::lookup
  ///
  /// ```no_run
  /// use crabshell::prelude::*;
  ///
  /// fn window_icon(cx: &Cx, window: Memo<Toplevel>) -> Icon {
  ///   let cx = cx.clone();
  ///   Icon::new(move || {
  ///     let found = cx.app_icon(&window.get().app_id, 24);
  ///     found.unwrap_or(IconSource::Name("application-x-executable".into()))
  ///   })
  ///   .size(24)
  /// }
  /// ```
  fn app_icon(&self, name: &str, size: u32) -> Option<IconSource>;

  /// A signal whose value survives a reload, but not a restart, logout or
  /// crash; [`saved_state`](Self::saved_state) keeps a setting on disk for
  /// those. `key` names it: asking again with the same key gives the same
  /// signal, which lives as long as the shell, not this context, so it
  /// outlasts an output unplugged and plugged back in. On a reload the
  /// shell saves it, and the next shell starts from the saved value. If
  /// that no longer fits `T`, as after an edit changed the type, `default`
  /// is used and that is logged once.
  ///
  /// ```no_run
  /// use crabshell::prelude::*;
  ///
  /// fn counter(cx: &Cx) -> Button {
  ///     let clicks = cx.session_state("clicks", 0_u32);
  ///     Button::new(Text::new(move || clicks.get().to_string()))
  ///         .on_click(move |_| clicks.update(|clicks| *clicks += 1))
  /// }
  /// ```
  fn session_state<T>(&self, key: &str, default: T) -> Signal<T>
  where
    T: Serialize + DeserializeOwned + 'static;

  /// A signal whose value survives restarts as well as reloads, kept in
  /// `$XDG_STATE_HOME/<name>/state.json` (`~/.local/state` without it),
  /// where `<name>` is the shell program's file name, the config crate's
  /// name. It starts from the saved value, or `default` when there is none
  /// or it no longer fits `T`. After a flush that changed any of these
  /// values, they are all written on a thread of their own, through a new
  /// file that replaces the old one. A file that doesn't parse or is over
  /// 1 MiB is logged once, moved to `state.json.bad`, and the defaults are
  /// used. The same key gives the same signal, which lives as long as the
  /// shell; the same key with another type is logged and gets a signal of
  /// this context that isn't kept. Its keys are apart from
  /// [`session_state`](Self::session_state)'s.
  ///
  /// ```no_run
  /// use crabshell::prelude::*;
  ///
  /// fn dark_toggle(cx: &Cx) -> Button {
  ///     let dark = cx.saved_state("dark", true);
  ///     Button::new(Text::new(move || if dark.get() { "dark" } else { "light" }.to_string()))
  ///         .on_click(move |_| dark.update(|dark| *dark = !*dark))
  /// }
  /// ```
  fn saved_state<T>(&self, key: &str, default: T) -> Signal<T>
  where
    T: Serialize + DeserializeOwned + 'static;

  /// A signal whose value survives a reload and a crash but not a reboot,
  /// such as whether the screen is locked, kept in
  /// `$XDG_RUNTIME_DIR/crabshell/runtime-<name>.json`, where `<name>` is
  /// the shell program's file name. In all else it is as
  /// [`saved_state`](Self::saved_state), with keys of its own.
  ///
  /// ```no_run
  /// use crabshell::prelude::*;
  ///
  /// fn lock_on_ipc(cx: &Cx) -> Signal<bool> {
  ///     let locked = cx.runtime_state("locked", false);
  ///     cx.ipc("lock", "on", move |_| {
  ///         locked.set(true);
  ///         Ok(String::new())
  ///     });
  ///     locked
  /// }
  /// ```
  fn runtime_state<T>(&self, key: &str, default: T) -> Signal<T>
  where
    T: Serialize + DeserializeOwned + 'static,
  {
    // `Cx` has its own. A body keeps another type's implementation of
    // this trait, from before 1.4, compiling.
    self.session_state(key, default)
  }

  /// Whether the desktop on `output`, such as `DP-1`, shows: `true` while
  /// its shown workspace holds no window, the user has given input in the
  /// last 5 minutes, as [`idle_monitor`](Self::idle_monitor) tells, and no
  /// session lock of this shell holds the screen. A desktop widget pauses
  /// its meters and animations while it is `false`.
  ///
  /// Windows come from Hyprland's, niri's or Sway's IPC when the shell runs
  /// under one, told by `HYPRLAND_INSTANCE_SIGNATURE`, `NIRI_SOCKET` or
  /// `SWAYSOCK`, and elsewhere from wlr-foreign-toplevel-management: any
  /// window on the output that isn't minimized covers it, so a compositor
  /// that keeps a hidden workspace's windows on its output counts them.
  /// Everything it follows is told by the compositor, so nothing wakes the
  /// shell while nothing changes. It lasts as long as this context. A lock
  /// another program holds isn't seen.
  ///
  /// ```no_run
  /// use crabshell::prelude::*;
  ///
  /// fn clock(cx: &Cx, output: &Output) -> Text {
  ///     let shown = cx.desktop_visible(&output.name());
  ///     let frames = cx.frames(move || shown.get());
  ///     Text::new(move || format!("{:.0}", frames.get().as_secs_f32()))
  /// }
  /// ```
  fn desktop_visible(&self, output: &str) -> ReadSignal<bool>;

  /// Lets the command line call `handler` as `crabshell ipc <target>
  /// <function> [args...]`, for as long as this context lives. It gets the
  /// arguments, and its `Ok` text is printed or its `Err` text reported
  /// as an error. `crabshell ipc` alone lists every target and function.
  ///
  /// Names are 1 to 64 ASCII letters, digits, `_`, `-` and `.`; others are
  /// refused and logged. Registering the same pair again replaces the
  /// older handler. It runs on the loop's thread, so the signals it sets
  /// show at once, and a slow one holds the whole shell up. A panic in it
  /// is logged, such as `ipc launcher.toggle (registered at
  /// src/main.rs:12:8) panicked`, and disables it. The socket is opened when
  /// the first handler registers.
  #[track_caller]
  fn ipc(
    &self,
    target: &str,
    function: &str,
    handler: impl Fn(&[String]) -> Result<String, String> + 'static,
  );
}

/// [`ShellExt::per_output`], with `at` for the call site its log lines
/// name.
pub(crate) fn per_output_at<W: IntoPanels>(
  cx: &Cx,
  f: impl Fn(&Cx, &Output) -> W + 'static,
  at: &'static Location<'static>,
) {
  let Some(service) = cx.service::<Service>() else {
    tracing::error!(
      "cx.per_output at {at} needs the shell crabshell::run starts; nothing is built"
    );
    return;
  };
  // When this context's owner goes, the builder's windows are removed
  // soon after, without waiting for an output to come or go.
  let on_dead = {
    let state = Rc::clone(&service.per_output);
    let (idle, signal) = (Rc::clone(&service.idle), service.signal.clone());
    Box::new(move || {
      schedule(&idle, &signal, "per_output's cleanup", move |platform| {
        per_output::sweep(&state, &mut Shown(platform));
      });
    })
  };
  let builder = service.per_output.borrow_mut().register(
    cx.clone(),
    Rc::new(move |cx: &Cx, output: &Output| f(cx, output).into_panels()),
    at,
    on_dead,
  );
  // The outputs there already are built for once the loop runs; the
  // ones announced later, when they are.
  let state = Rc::clone(&service.per_output);
  service.with_platform("per_output", move |platform| {
    let outputs: Vec<String> = platform
      .outputs()
      .map(|output| output.name.clone())
      .collect();
    per_output::existing(&state, &mut Shown(platform), builder, &outputs);
  });
}

/// [`ShellExt::ipc`], with `at` for the call site its log lines name.
pub(crate) fn ipc_at(
  cx: &Cx,
  target: &str,
  function: &str,
  handler: impl Fn(&[String]) -> Result<String, String> + 'static,
  at: &'static Location<'static>,
) {
  let Some(service) = cx.service::<Service>() else {
    return tracing::error!(
      "cx.ipc at {at} needs the shell crabshell::run starts; nothing is registered"
    );
  };
  service
    .ipc
    .register(cx, target, function, Box::new(handler), at);
}

impl ShellExt for Cx {
  #[track_caller]
  fn per_output<W: IntoPanels>(&self, f: impl Fn(&Cx, &Output) -> W + 'static) {
    per_output_at(self, f, Location::caller());
  }

  #[track_caller]
  fn popover<W: IntoPanels>(
    &self,
    open: Signal<bool>,
    reveal: impl IntoProp<Reveal>,
    build: impl Fn(&Cx, &Output) -> W + 'static,
  ) -> Popover {
    crate::popover::show(self, open, reveal.into_prop(), build, Location::caller())
  }

  #[track_caller]
  fn lazy_window<W: IntoWindows>(
    &self,
    active: impl IntoProp<bool>,
    build: impl Fn(&Cx) -> W + 'static,
  ) {
    crate::lazy::lazy_window(self, active.into_prop(), build, Location::caller());
  }

  #[track_caller]
  fn popover_group<const N: usize>(&self, names: [&str; N]) -> [Signal<bool>; N] {
    crate::popover::group(self, names, Location::caller())
  }

  #[track_caller]
  fn after_hidden(&self, shown: impl crate::IntoHidden, f: impl FnOnce(&Cx) + 'static) {
    crate::hidden::after_hidden(self, shown.into_hidden(), f, Location::caller());
  }

  #[track_caller]
  fn ipc_toggle(&self, target: &str, open: Signal<bool>) {
    crate::popover::ipc_toggle(self, target, open, Location::caller());
  }

  fn outputs(&self) -> ReadSignal<Vec<OutputInfo>> {
    match self.service::<Service>() {
      Some(service) => service.outputs,
      None => {
        tracing::error!("cx.outputs needs the shell crabshell::run starts; the list stays empty");
        self.signal(Vec::new()).read_only()
      }
    }
  }

  #[track_caller]
  fn output_info(&self, name: impl IntoProp<String>) -> Memo<Option<OutputInfo>> {
    let at = Location::caller();
    let (outputs, name) = (self.outputs(), name.into_prop().shared());
    let info = self.memo(move || {
      let name = name();
      outputs.with(|all| all.iter().find(|info| info.name == name).cloned())
    });
    info.named(format!("cx.output_info (called at {at})"))
  }

  #[track_caller]
  fn work_area(&self, output: impl IntoProp<String>) -> Memo<Option<(u32, u32)>> {
    let at = Location::caller();
    if self.service::<Service>().is_some() {
      // The flag goes unread: it ends the watch with this context.
      watch_flag(
        self,
        false,
        ["cx.work_area", "cx.work_area's cleanup"],
        |platform, _| Some(platform.watch_work_areas()),
        Platform::unwatch_work_areas,
      );
    }
    let (outputs, name) = (self.outputs(), output.into_prop().shared());
    let area = self.memo(move || {
      let name = name();
      outputs.with(|all| {
        let output = all.iter().find(|info| info.name == name);
        output.and_then(|info| info.work_area)
      })
    });
    area.named(format!("cx.work_area (called at {at})"))
  }

  fn focused_output(&self) -> Memo<Option<String>> {
    crate::desktop::focused_output(self, crate::desktop::Ipc::from_env())
  }

  fn floating(&self, window: FloatingWindow) {
    let names = ["cx.floating", "cx.floating's cleanup"];
    show_window(self, names, || Window::floating(self, window));
  }

  fn idle_monitor(&self, timeout: Duration) -> ReadSignal<bool> {
    watch_flag(
      self,
      false,
      ["cx.idle_monitor", "cx.idle_monitor's cleanup"],
      move |platform, idle| {
        platform.watch_idle(timeout, move |now| {
          idle.try_set(now);
        })
      },
      Platform::unwatch_idle,
    )
  }

  fn night_light(&self, kelvin: impl IntoProp<Option<u32>>) {
    let Some(service) = self.service::<Service>() else {
      tracing::error!("cx.night_light needs the shell crabshell::run starts; it does nothing");
      return;
    };
    let (idle, signal) = (Rc::clone(&service.idle), service.signal.clone());
    let gone = OnDispose(Some(Box::new(move || {
      schedule(&idle, &signal, "cx.night_light's cleanup", |platform| {
        platform.set_night_light(None);
      });
    })));
    self.owner().signal(gone);
    let (idle, signal) = (Rc::clone(&service.idle), service.signal.clone());
    let kelvin = kelvin.into_prop().shared();
    let effect = self.effect(move || {
      let kelvin = kelvin();
      schedule(&idle, &signal, "cx.night_light", move |platform| {
        platform.set_night_light(kelvin);
      });
    });
    effect.named("cx.night_light");
  }

  fn global_shortcut(&self, app_id: &str, name: &str, description: &str) -> ReadSignal<bool> {
    let [app_id, name, description] = [app_id, name, description].map(str::to_owned);
    // Hyprland ends the connection of a second program registering one.
    watch_flag(
      self,
      true,
      ["cx.global_shortcut", "cx.global_shortcut's cleanup"],
      move |platform, held| {
        platform.watch_shortcut(&app_id, &name, &description, move |now| {
          held.try_set(now);
        })
      },
      Platform::unwatch_shortcut,
    )
  }

  fn session_lock(&self, lock: SessionLock) -> ReadSignal<bool> {
    let Some(service) = self.service::<Service>() else {
      tracing::error!("cx.session_lock needs the shell crabshell::run starts; it never locks");
      return self.signal(false).read_only();
    };
    let lock = Lock::new(self, lock);
    let locked = lock.locked();
    let id = Rc::new(Cell::new(None));
    // Removed soon after this context's owner goes, which also frees it.
    let (idle, signal, held) = (
      Rc::clone(&service.idle),
      service.signal.clone(),
      Rc::clone(&id),
    );
    let gone = OnDispose(Some(Box::new(move || {
      schedule(
        &idle,
        &signal,
        "cx.session_lock's cleanup",
        move |platform| {
          if let Some(id) = held.take() {
            platform.remove_session_lock(id);
          }
        },
      );
    })));
    // The lock above was made, so the owner is there.
    self.owner().signal(gone);
    service.with_platform("cx.session_lock", move |platform| {
      id.set(Some(platform.add_session_lock(lock)));
    });
    locked
  }

  #[track_caller]
  fn quantize_colors(&self, path: impl IntoProp<PathBuf>, depth: u8) -> ReadSignal<Vec<Color>> {
    let Some(service) = self.service::<Service>() else {
      tracing::error!("cx.quantize_colors needs the shell crabshell::run starts; it stays empty");
      return self.signal(Vec::new()).read_only();
    };
    colors::follow(
      self,
      Rc::clone(&service.handle),
      path.into_prop(),
      colors::quantizer(depth),
    )
  }

  #[track_caller]
  fn share_wallpaper(&self, path: impl IntoProp<PathBuf>) {
    let at = Location::caller();
    crate::greeter::share(self, crate::greeter::folder(), path.into_prop(), at);
  }

  #[track_caller]
  fn share_wallpaper_source(&self, source: impl IntoProp<Option<IconSource>>) {
    let at = Location::caller();
    crate::greeter::share_source(self, crate::greeter::folder(), source.into_prop(), at);
  }

  fn shared_wallpaper(&self) -> Option<PathBuf> {
    crate::greeter::shared(&crate::greeter::folder())
  }

  #[cfg(feature = "dbus")]
  fn notification_toplevel(&self, notification: &Notification) -> Option<u64> {
    let entries = self.desktop_entries();
    let applications = entries.applications();
    let named = |name: &str| {
      let named = |apps: &Vec<DesktopEntry>| {
        let found = apps.iter().find(|app| app.name.eq_ignore_ascii_case(name));
        found.map(|app| app.id.clone())
      };
      applications.try_with(named).flatten()
    };
    let entry_of = |key: &str| {
      entries
        .lookup(key)
        .map(|entry| entry.id)
        .or_else(|| named(key))
    };
    let list = self.toplevels().list().get();
    let Notification {
      desktop_entry,
      app_name,
      ..
    } = notification;
    apps::notification_toplevel(&list, desktop_entry, app_name, entry_of)
  }

  fn toplevels(&self) -> Toplevels {
    let Some(service) = self.service::<Service>() else {
      tracing::error!("cx.toplevels needs the shell crabshell::run starts; the list stays empty");
      return Toplevels {
        list: self.signal(Vec::new()).read_only(),
        recent: self.signal(Vec::new()).read_only(),
        requests: None,
      };
    };
    if let Some(toplevels) = service.toplevels.get() {
      return toplevels;
    }
    // Under the root owner, so every caller can share them.
    let root = &service.root;
    let heard = root.signal((Vec::new(), Vec::new()));
    let (list, recent) = (root.signal(Vec::new()), root.signal(Vec::new()));
    let toplevels = Toplevels {
      list: list.read_only(),
      recent: recent.read_only(),
      requests: Some(service.requests()),
    };
    service.toplevels.set(Some(toplevels));
    let placement = Placement::new(self);
    root.effect(move || {
      let previous = list.get_untracked();
      let (now, order) = heard.with(|(now, focused)| placement.apply(now, focused, &previous));
      untrack(|| {
        set_if_changed(list, &now);
        set_if_changed(recent, &order);
      });
    });
    service.with_platform("cx.toplevels", move |platform| {
      platform.watch_toplevels(move |now, focused| {
        heard.try_set((now.to_vec(), focused.to_vec()));
      });
    });
    toplevels
  }

  #[track_caller]
  fn window_switcher(&self) -> WindowSwitcher {
    let toplevels = self.toplevels();
    let Some(service) = self.service::<Service>() else {
      // `toplevels` logged why there is no shell.
      return WindowSwitcher::new(self, toplevels);
    };
    if let Some(switcher) = service.window_switcher.get() {
      return switcher;
    }
    // Under the root owner, so every caller can share it.
    let root = Cx::new(service.root);
    let switcher = WindowSwitcher::new(&root, toplevels);
    service.window_switcher.set(Some(switcher));
    let at = Location::caller();
    for function in switcher::COMMANDS {
      let handler = Box::new(move |_: &[String]| switcher.command(function));
      service
        .ipc
        .register(&root, "switcher", function, handler, at);
    }
    service.with_platform("cx.window_switcher", move |platform| {
      platform.watch_key_releases(move |event| switcher.key_released(event));
    });
    switcher
  }

  fn window_manager(&self) -> WindowManager {
    let Some(service) = self.service::<Service>() else {
      tracing::error!(
        "cx.window_manager needs the shell crabshell::run starts; the lists stay empty"
      );
      return WindowManager {
        windowsets: self.signal(Vec::new()).read_only(),
        projections: self.signal(Vec::new()).read_only(),
        requests: None,
      };
    };
    if let Some(manager) = service.window_manager.get() {
      return manager;
    }
    // Under the root owner, so every caller can share them.
    let windowsets = service.root.signal(Vec::new());
    let projections = service.root.signal(Vec::new());
    let manager = WindowManager {
      windowsets: windowsets.read_only(),
      projections: projections.read_only(),
      requests: Some(service.requests()),
    };
    service.window_manager.set(Some(manager));
    service.with_platform("cx.window_manager", move |platform| {
      platform.watch_windowsets(move |sets, now| {
        set_if_changed(windowsets, sets);
        set_if_changed(projections, now);
      });
    });
    manager
  }

  fn clipboard(&self) -> Clipboard {
    let Some(service) = self.service::<Service>() else {
      tracing::error!("cx.clipboard needs the shell crabshell::run starts; it stays empty");
      return Clipboard {
        text: self.signal(None),
        history: self.signal(Vec::new()),
        store: self.signal(History::new(None)),
        requests: None,
      };
    };
    if let Some(clipboard) = service.clipboard.get() {
      return clipboard;
    }
    // Under the root owner, so every caller can share them.
    let clipboard = Clipboard {
      text: service.root.signal(None),
      history: service.root.signal(Vec::new()),
      store: service.root.signal(History::new(History::default_dir())),
      requests: Some(service.requests()),
    };
    service.clipboard.set(Some(clipboard));
    service.with_platform("cx.clipboard", move |platform| {
      platform.watch_clipboard(move |selection| clipboard.heard(selection));
    });
    clipboard
  }

  fn session_state<T>(&self, key: &str, default: T) -> Signal<T>
  where
    T: Serialize + DeserializeOwned + 'static,
  {
    let Some(service) = self.service::<Service>() else {
      tracing::error!(
        key,
        "cx.session_state needs the shell crabshell::run starts; the value isn't kept"
      );
      return self.signal(default);
    };
    // One that isn't kept is under this context, so it goes with it.
    service
      .persisted
      .signal(key, default)
      .unwrap_or_else(|default| self.signal(default))
  }

  fn saved_state<T>(&self, key: &str, default: T) -> Signal<T>
  where
    T: Serialize + DeserializeOwned + 'static,
  {
    let Some(service) = self.service::<Service>() else {
      tracing::error!(
        key,
        "cx.saved_state needs the shell crabshell::run starts; the value isn't kept"
      );
      return self.signal(default);
    };
    service
      .stored
      .signal(key, default)
      .unwrap_or_else(|default| self.signal(default))
  }

  fn runtime_state<T>(&self, key: &str, default: T) -> Signal<T>
  where
    T: Serialize + DeserializeOwned + 'static,
  {
    let Some(service) = self.service::<Service>() else {
      tracing::error!(
        key,
        "cx.runtime_state needs the shell crabshell::run starts; the value isn't kept"
      );
      return self.signal(default);
    };
    service
      .runtime
      .signal(key, default)
      .unwrap_or_else(|default| self.signal(default))
  }

  fn desktop_visible(&self, output: &str) -> ReadSignal<bool> {
    let Some(service) = self.service::<Service>() else {
      tracing::error!("cx.desktop_visible needs the shell crabshell::run starts; it stays false");
      return self.signal(false).read_only();
    };
    let covered = crate::desktop::covered(self, output);
    let idle = self.idle_monitor(crate::desktop::IDLE);
    crate::desktop::visible(self, covered, idle, service.screen_locked.read_only())
  }

  #[track_caller]
  fn ipc(
    &self,
    target: &str,
    function: &str,
    handler: impl Fn(&[String]) -> Result<String, String> + 'static,
  ) {
    ipc_at(self, target, function, handler, Location::caller());
  }

  fn exit(&self, code: i32) -> ! {
    tracing::info!(code, "the config ends the shell");
    if let Some(service) = self.service::<Service>() {
      service.ipc.remove_socket();
      service.stored.finish();
      service.runtime.finish();
    }
    crabshell_services::stop_programs(self);
    remove_clipboard_files(self);
    exit_process(code)
  }

  fn reload(&self) {
    let service = self.service::<Service>();
    match service.as_ref().and_then(|service| service.control.get()) {
      Some(writer) => {
        tracing::info!("the config asks for a reload");
        control::send(writer, "reload");
      }
      None => tracing::warn!("cx.reload needs crabshell run to reload; nothing happens"),
    }
  }

  fn icon_path(&self, name: &str, size: u32) -> Option<PathBuf> {
    self.service::<IconLookup>()?.find(name, size)
  }

  fn app_icon(&self, name: &str, size: u32) -> Option<IconSource> {
    let entry_icon = |name: &str| self.desktop_entries().lookup(name).map(|entry| entry.icon);
    let lookup = self.service::<IconLookup>();
    apps::app_icon(
      name,
      entry_icon,
      |name| self.icon_path(name, size).is_some(),
      |path| {
        lookup
          .as_ref()
          .is_some_and(|lookup| lookup.file(path).is_some())
      },
    )
  }

  fn set_icon_theme(&self, theme: impl Into<String>) {
    let theme = theme.into();
    let Some(service) = self.service::<Service>() else {
      tracing::error!(
        theme,
        "cx.set_icon_theme needs the shell crabshell::run starts"
      );
      return;
    };
    // At once, so `cx.icon_path` right after finds icons in it; the
    // platform's call then repaints.
    if let Some(lookup) = self.service::<IconLookup>() {
      lookup.set_theme(theme.clone());
    }
    service.with_platform("set_icon_theme", move |platform| {
      platform.set_icon_theme(theme);
    });
  }

  fn set_renderer(&self, backend: RenderBackend) {
    let Some(service) = self.service::<Service>() else {
      tracing::error!(
        ?backend,
        "cx.set_renderer needs the shell crabshell::run starts"
      );
      return;
    };
    service.with_platform("set_renderer", move |platform| {
      platform.set_renderer(backend);
    });
  }

  fn set_text_hinting(&self, hinting: crabshell_ui::TextHinting) {
    if let Some(text) = self.service::<crabshell_ui::TextSystem>() {
      text.set_hinting(hinting);
    }
    let Some(service) = self.service::<Service>() else {
      tracing::error!(
        ?hinting,
        "cx.set_text_hinting needs the shell crabshell::run starts"
      );
      return;
    };
    service.with_platform("set_text_hinting", move |platform| {
      platform.set_text_hinting(hinting);
    });
  }

  fn set_subpixel_order(&self, order: crabshell_ui::SubpixelOrder) {
    let Some(service) = self.service::<Service>() else {
      tracing::error!(
        ?order,
        "cx.set_subpixel_order needs the shell crabshell::run starts"
      );
      return;
    };
    service.with_platform("set_subpixel_order", move |platform| {
      platform.set_subpixel_order(order);
    });
  }
}

/// A signal under `cx`, `false` until the watch `start` makes on the
/// platform writes it, and the watch, ended with `stop` soon after `cx`'s
/// owner goes. `what` names the start and the end in logs.
fn watch_flag<W: 'static>(
  cx: &Cx,
  alone: bool,
  [what, cleanup]: [&'static str; 2],
  start: impl FnOnce(&mut Platform, Signal<bool>) -> Option<W> + 'static,
  stop: fn(&mut Platform, W),
) -> ReadSignal<bool> {
  let flag = cx.signal(false);
  let Some(service) = cx.service::<Service>() else {
    tracing::error!("{what} needs the shell crabshell::run starts; it stays false");
    return flag.read_only();
  };
  let watch = Rc::new(Cell::new(None));
  // Ended soon after this context's owner goes, which also frees it.
  let (queue, signal, held) = (
    Rc::clone(&service.idle),
    service.signal.clone(),
    Rc::clone(&watch),
  );
  let gone = OnDispose(Some(Box::new(move || {
    schedule(&queue, &signal, cleanup, move |platform| {
      if let Some(watch) = held.take() {
        stop(platform, watch);
      }
    });
  })));
  // The signal above was made, so the owner is there.
  cx.owner().signal(gone);
  let begin = move |platform: &mut Platform| {
    // Its context may have gone while it waited to run alone.
    if flag.try_with(|_| ()).is_some() {
      watch.set(start(platform, flag));
    }
  };
  if alone {
    service.when_alone(what, begin);
  } else {
    service.with_platform(what, begin);
  }
  flag.read_only()
}

/// Runs its closure when dropped, as when the owner keeping it is
/// disposed.
/// Shows the window `make` builds under `cx` for as long as `cx`'s owner
/// lives, removing it soon after the owner goes. `names` name the call and
/// its cleanup in log lines.
pub(crate) fn show_window(
  cx: &Cx,
  [what, cleanup]: [&'static str; 2],
  make: impl FnOnce() -> Window,
) {
  let Some(service) = cx.service::<Service>() else {
    return tracing::error!("{what} needs the shell crabshell::run starts; nothing is shown");
  };
  // Building under a context that is gone panics; that is logged here.
  let Ok(window) = panic::catch_unwind(AssertUnwindSafe(make)) else {
    return tracing::warn!("{what} was called with a context that is gone; nothing is shown");
  };
  let id = Rc::new(Cell::new(None));
  // Removed soon after this context's owner goes, which also frees it.
  let (idle, signal, held) = (
    Rc::clone(&service.idle),
    service.signal.clone(),
    Rc::clone(&id),
  );
  let gone = OnDispose(Some(Box::new(move || {
    schedule(&idle, &signal, cleanup, move |platform| {
      if let Some(id) = held.take() {
        platform.remove_window(id);
      }
    });
  })));
  if panic::catch_unwind(AssertUnwindSafe(|| cx.owner().signal(gone))).is_err() {
    return tracing::warn!("{what} was called with a context that is gone; nothing is shown");
  }
  service.with_platform(what, move |platform| {
    id.set(Some(platform.add_window(window)));
  });
}
