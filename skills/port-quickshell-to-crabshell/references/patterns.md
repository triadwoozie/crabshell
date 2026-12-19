# Common QML-to-Crabshell conversion patterns

Use these patterns when translating idiomatic QML/JS constructs into idiomatic Rust.

## 1. Qt anchors -> Taffy flexbox (`Row` / `Column` / `Stack` / `Spacer`)

QML bars commonly pin left, center, and right groups with `anchors.left`, `anchors.centerIn`, and `anchors.right`.

- **Left + right split:** use `Row::new().child(left).child(Spacer::new()).child(right)`.
- **True centered middle group** (so a wide left group doesn't push the center off-center): use `Stack::new()` with a full-width `Row` (`left` + `Spacer` + `right`) underneath and a second `Row::new().justify(Justify::Center)` for the center group, or equal-width `Style::grow(1.0)` left and right containers.
- **Badges / overlays on an icon:** wrap both in `Stack::new()` and position the badge with `align_self`/`justify_self` or `.top(0.0).right(0.0)` on `Style`.

## 2. `Repeater` and `ListView` -> `children_keyed` and `ListView`

Use `.children_keyed` to keep each workspace button while its key stays in the list. This example uses Sway. For niri and Hyprland, use the [corresponding row and lookup](https://w0x7y.dev/crabshell/docs/first-bar.html#workspaces).

```rust
Row::new().gap(4).children_keyed(
  move || workspaces.get(),
  |ws: &Workspace| ws.id,
  |_cx, ws| {
    Button::new(Text::new(move || ws.get().name))
      .style(move || if ws.get().focused { WS_FOCUSED } else { WS })
      .on_click(move |cx| cx.sway().focus_workspace(&ws.get_untracked().name))
  },
)
```

Try [the responsive drawer](wallpaper-motion.rs) in an isolated config with Crabshell 1.3 or a checkout containing `Wallpaper::filters` and `Wallpaper::status`. For a solid tint use `ImageFilters::tint` inside the group. A translucent wash preserves detail. Set `WALLPAPER` to an absolute path. Toggle the drawer and details via IPC during a transition. Read each item's memo in its binding. Watch the retained row change label and move as its neighbor leaves. Resize the test output and check the crop. Use discrete wallpaper filters and animate panel transforms to avoid decoding on each frame.

For large lists (launchers with hundreds of apps, clipboard history, wallpaper grids), use virtualized `ListView` or `GridView` instead of `ScrollView` + `children_keyed`.

## 3. `Loader` / `LazyLoader` + `PopupWindow` -> `cx.popover` or `.child_when`

Do not keep hidden panels alive with background timers or polling.

- **Dropdown / drawer / launcher panel:** use `cx.popover(open, Reveal::slide(Edge::Top), move |cx, output| ...)` + `cx.ipc_toggle("launcher", open)`. The panel and its context stay alive through the exit transition. When it finishes, disposal stops timers and stats sampling created inside the builder. See [popovers](https://w0x7y.dev/crabshell/docs/windows.html#popovers).
- **Mutually exclusive drawers (control center, calendar, launcher):** use `let [control, calendar, launcher] = cx.popover_group(["control", "calendar", "launcher"]);` so opening one closes the others and registers IPC toggles for all three.
- **Conditional subtree inside an always-open panel:** use `.child_when(move || expanded.get(), |cx| ...)`.

## 4. `Process` polling -> native services (or scoped `cx.process`)

Check [the API map](mapping.md) before porting a QML `Process` and `Timer`. The [programs guide](https://w0x7y.dev/crabshell/docs/system.html#process) shows how to start, stop and read a custom process.

- `pactl` / `wpctl` -> `cx.audio()`
- `playerctl` -> `cx.mpris()`
- `nmcli` -> `cx.network()`
- `bluetoothctl` -> `cx.bluetooth()`
- `brightnessctl` -> `cx.brightness()`
- `upower` / `/sys/class/power_supply` -> `cx.upower()`
- `hyprctl` / `swaymsg` / `niri msg` -> `cx.hyprland()` / `cx.sway()` / `cx.niri()`
- `date` -> `cx.clock(Precision::Minute)`

When a genuinely custom command has no native service:

- Prefer a streaming command with `cx.process(|| [...]).on_line(...)` over polling.
- For one-shot actions on click (e.g. screenshot), chain `.stopped()` and call `proc.restart()` inside `.on_click(...)`.
- For unavoidable polling, put `cx.interval(...)` inside a `cx.popover` or `.child_when(...)` context so it stops when hidden. For a long-lived owner on Crabshell 1.3 or a checkout with `Timer::when`, attach `.when(move || shown.get())` to the timer and `.shown(shown)` to the panel. Combine flags in one closure because the last `when` replaces earlier conditions. Use a separate signal to control `visible`. A guard inside a callback still wakes the event loop. For a single panel across outputs, read `cx.primary_output(preferred)` inside a visibility binding and test unplugging and reconnecting the preferred monitor.

## 5. `IpcHandler` -> `cx.ipc` and `cx.ipc_toggle`

QML `IpcHandler { target: "bar"; function toggle() { ... } }` becomes:

```rust
// For simple open/close/toggle booleans:
cx.ipc_toggle("launcher", open); // registers toggle, open, close

// For custom functions with arguments:
cx.ipc("wallpaper", "set", move |args| {
  let path = args.first().ok_or("missing path")?;
  wallpaper.set(path.into());
  Ok(format!("set {path}"))
});
```

Remind the user to update their compositor keybinds from `qs ipc call <target> <fn>` to `crabshell ipc <target> <fn>`.

## 6. `QtObject` theme singletons -> `const Style` or live `cx.json_file`

- **Static theme (zero runtime cost, fastest):** put palette `Color`s and `const Style` values in `src/theme.rs`. Derive variants by chaining methods on base constants (`const WS_FOCUSED: Style = WS.background(SURFACE);`).
- **Dynamic / hot-swappable theme (Matugen, Pywal, Wallust, JSON config):** define a `#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]` struct holding `Color`s and font names, load it with `cx.json_file(path, Theme::default())`, and read it inside `.style(move || ...)` closures using `Font::named(...)`. Changes on disk update live with zero rebuild.

## 7. QML `Qt.rgba` / hex colors -> `Color`

- `#1e1e2e` -> `Color::hex("#1e1e2e")` or `Color::rgb(0x1e, 0x1e, 0x2e)` (both `const fn`).
- `#801e1e2e` (Qt `#AARRGGBB`) -> `Color::hex("#1e1e2e80")` or `Color::rgba(0x1e, 0x1e, 0x2e, 0x80)` (watch byte order: Qt puts alpha first in 8-digit hex; Crabshell puts alpha last in `#RRGGBBAA` and `Color::rgba(r, g, b, a)`).
- `Color::parse(&str)` returns `Option<Color>` for runtime parsing.

## 8. Shared state across outputs

Create shared signals (`let open = cx.signal(false);`) and services (`let audio = cx.audio();`) in the root closure before `cx.per_output(...)`, then move those `Copy` handles into each output's closure. Keep per-output state (hover, local menus, output-filtered workspaces) inside `per_output`.

<a id="workspace-probe"></a>

**Check a workspace strip before porting the desktop**

In a separate test session, put [workspace-probe.rs](workspace-probe.rs) in a fresh Crabshell 1.2 or later template as `src/main.rs`. Keep its config root separate from the port. Set `PORT_COMPOSITOR` to the value below when running it. See the [exact commands](https://w0x7y.dev/crabshell/docs/from-quickshell.html#workspace-probe).

| Target     | Exercise                                                                       | Expected result                                                                                                   |
| ---------- | ------------------------------------------------------------------------------ | ----------------------------------------------------------------------------------------------------------------- |
| `sway`     | Rename a workspace, then switch away and click it while it still has a window. | The ID stays the key. The label and focus command use its current name.                                           |
| `niri`     | On stock niri, reorder workspaces and move one to another output.              | Buttons follow the index order on each output. Focus follows the ID. Each output highlights its active workspace. |
| `hyprland` | Switch between a numbered and a named workspace and open a special workspace.  | The regular strip omits special workspaces. A named button focuses by `name:…`.                                   |

- **No bar** — Check the test session's Wayland display and layer rules for `crabshell-workspace-probe`. A bar with output dimensions but no buttons means the surface exists. Check the selected compositor's IPC environment and output names.
- **Wrong size** — Compare the reported logical size with the mode divided by the scale, allowing for rotation and rounding. Create `let info = cx.output_info(output.name());` once per output. Read `info.with(...)` inside the label binding so scale changes update the existing memo. Remove and reattach the test output and check for duplicate bars.
- **Stale button** — A keyed child is built once per key. Keep `ws.get()` in the label, style and click closures. A snapshot taken while building the child can outlive a rename. Add `.displaced(Transition::new(180))` to animate changes in position once the order is correct.

**Capture fallback**

Check the target dependency version before using new APIs. With Crabshell 1.3 or a checkout containing `cx.capture_capabilities()`, check output and window support separately. Keep a sized `ScreencopyView` mounted and attach `.fallback(cx, widget)` once. The placeholder disappears after the first presentation for that source and stays hidden during refreshes. For shared captures inspect `capture.status()`. For files check `ImageStatus::Ready` before hiding a placeholder. Exercise missing protocols, failed decoding, repeated titles and refresh during capture. Never infer a Wayland identifier from an IPC number.

<a id="niri-overview"></a>

**Stock niri Overview**

1. Let niri draw and animate its own Overview. To show a companion panel, read `cx.niri().overview_open()` in `cx.lazy_window`. Use a separate niri session for testing. Headless Sway preview cannot exercise niri IPC.
2. Try [the standalone diagnostic](niri-overview.rs) in a fresh niri template using Crabshell 1.2.0 or later. Open Overview with the normal binding. Check the bracketed workspace on each output, switch workspaces, then close and reopen. The panel lists up to two windows. Check duplicate titles and fractional scales.
3. Key workspace buttons by `NiriWorkspace.id` and filter by output. Use `NiriWindow.workspace_id` for membership and `NiriWindow.id` for focus and tile bounds. The bounds include borders. Negative coordinates are valid. Missing positions have no map entry. Avoid matching titles or passing IPC IDs to Wayland capture.
4. Stock niri 26.04 lacked the [window capture protocols](https://w0x7y.dev/crabshell/docs/compositors.html#screencopy) in a nested test. Keep its native window pictures. Never use screenshot actions for automatic previews, as they overwrite the clipboard. Where capture is supported, `ScreencopyView` takes one frame by default. Use `.live(true)` only for changing pictures or share `cx.capture` and call `refresh()` on demand.
5. Match panel namespaces to layer rules and compare transparency, blur, wallpaper crop and scale on the same output. Keep animation coordinates fractional and check quick reversals. Verify output removal, idle wakeups after closing and memory across repeated opens.
