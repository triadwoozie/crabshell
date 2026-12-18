# Changelog

Breaking changes and notable fixes between Crabshell releases.

From 1.0.0 onward, Crabshell follows SemVer: `1.x` minor and patch releases stay backwards-compatible, and Cargo keeps your config's `Cargo.toml` on the `1.x` line until you choose to bump to a new major version. Check the entries below before crossing a major release (or upgrading from `0.x`).

## Unreleased

- Added `cx.niri().tile_rects()` for workspace-relative tile bounds keyed by niri window ID.
- Fixed missing window pictures when the compositor offers only packed `Bgr888` capture buffers.

## 1.1.0

- Added `SystemInfo::is_laptop` in `crabshell-services` (re-exported via `crabshell::prelude::SystemInfo`), reading `/sys/class/dmi/id/chassis_type` and falling back to system batteries in `/sys/class/power_supply` when the chassis type is missing or unknown.
- Updated `desktops/rime` to detect Sway and Hyprland at runtime (workspaces, keyboard layout, Alt+Tab `nop rime-tab` bindings, session logout/scripts, wallpaper symlink, and `~/.local/state/rime/power` saver mode), add a brightness OSD (`osd brightness [percent]` and live `cx.brightness()` updates) plus Control Center brightness slider when a backlight exists, and show a battery ring and status bar indicator automatically on laptops.
- Replaced Rime's Arch mark with a live notification bell and marked notifications seen when the notification center opens.

## 1.0.2

- Keep `opt-level = 3` on hot CPU rasterization, image-decoding, and glyph crates (`tiny-skia`, `png`, `fdeflate`, `flate2`, `zune-jpeg`, `swash`, `resvg`, `crabshell-render`, `vello_encoding`, and peers) while building the rest of the dependency graph at `opt-level = "s"`, restoring full 240 Hz animation and image decode speed while keeping resident `.text` savings.
- Trigger `blank_wait` commit holds only when an image's previously shown or leaving picture was evicted (never for brand-new `Image` widgets), prevent back-to-back 250 ms holds after a timeout, and raise dropped-widget eviction from 64 KiB to 1 MiB so `WallPicker` side thumbnails stay warm across opens.
- Cap glibc per-thread arenas with `glibc.malloc.arena_max=2` and call Linux glibc `malloc_trim(0)` (the single scoped `unsafe` FFI call in `crabshell-render/src/trim.rs`) after `close_gpu()` and idle image eviction so freed Vulkan and decoder heap arenas return to the OS.
- Wrap detached app launches with `systemd-run --user --scope` when a live systemd user manager is present so multi-process apps (such as browsers and Electron) start inside their `app.slice` scope before `exec` instead of leaving early child processes in `crabshell.service`.
- Tighten Rime's notification toast gap beside Control Center and update `serde` off the yanked `1.0.229` release to `1.0.230`.

## 1.0.1

- Evict cached images of 1 MiB or more once the shell settles at idle (and drop pictures of 64 KiB or more when their `Image` widget drops), holding cold redraws until decoding finishes so wallpaper transitions do not flash.
- Exclude software Vulkan ICDs (Lavapipe, SwiftShader) via `VK_DRIVER_FILES` and Mesa EGL via `__EGL_VENDOR_LIBRARY_FILENAMES` when a hardware driver is installed, preventing `libLLVM.so` (`NODELETE`) from staying pinned in RSS after `close_gpu()`. Child spawns strip these overrides.
- Build configs with `opt-level = "s"`, `codegen-units = 16`, and `debug = "line-tables-only"` to shrink resident `.text` and binary size without slowing incremental reloads.
- Place programs launched via `cx.desktop_entries().launch()`, `launch_action()`, and `cx.exec_detached()` into transient systemd user scopes under `app.slice` when systemd is on the session bus, so restarting `crabshell.service` leaves launched apps running.
- Added `crabshell cleanup` / `crabshell cleanup --prune` for older config backups and a build cache size warning (configurable via `CRABSHELL_CACHE_WARN_MIB`).

## 1.0.0

### Upgrade from 0.x

1. In your config's `Cargo.toml`, set the `crabshell` dependency to `"1.0"`. Keep any features you already enabled.
2. Replace affected struct literals with builders such as `Style::new().padding(2, 8)`. In matches on the affected enums, keep the arms for values you handle and add a wildcard arm such as `_ => false` in a key handler.
3. Run `crabshell check` on the config. Follow [the update guide](https://w0x7y.dev/crabshell/docs/install.html#update) to update and restart the supervisor.

### Breaking changes

- Extensible public config, info, and service structs are now `#[non_exhaustive]`: `Style`, `Font`, `Transition`, `Spring`, `ImageFilters`, `IconPixels`, `CaptureFrame`, `TextMetrics`, `OutputInfo`, `Toplevel`, `WindowInfo`, `SystemStats`, `GpuStats`, `SystemInfo`, `DesktopEntry`, `HyprlandToplevel`, `HyprlandKeyboardLayouts`, `SavedConnection`, and `ActiveConnection`. Construct style and config structs with their builders (`Style::new()`, `Font::new()`, `Transition::new()`, `Spring::new()`, `ImageFilters::new()`, `IconPixels::new()`, `CaptureFrame::new()`) instead of struct literals. `Toplevel`, `HyprlandToplevel`, and `FloatingConfig` now derive `Default`.
- User-facing public enums across `crabshell-ui`, `crabshell-wayland`, `crabshell-services`, and `crabshell` (such as `Key`, `Easing`, `IconSource`, `CaptureSource`, `Condition`, `Units`, `PairingKind`, `PamResult`, `ConnectionFailReason`, `BatteryState`, `PowerProfile`, `ClipboardContent`, `Event`, and `Error`) are now `#[non_exhaustive]`, so `match` expressions outside their defining crate need a wildcard arm.

### Changes

- External crate dependencies now use caret requirements (`"x.y.z"`) instead of exact `=x.y.z` pins, avoiding Cargo resolution conflicts in user configs and letting configs pick up upstream patch updates with `cargo update`.
- `crabshell` now supports `--version`, `-V`, and `crabshell version`.
- Added `SECURITY.md`, GitHub issue templates, `--features gpu` and base desktop checks in CI, and split release notes into `CHANGELOG.md` and per-crate settled rules into `docs/crates/`.

## 0.16.3

- At startup, the supervisor starts `last-good` while the config builds. It keeps that shell if the build matches it or fails.
- Fixed a race during session bus activation that could leave the polkit or Bluetooth agent unregistered.
- Published the [documentation site](https://w0x7y.dev/crabshell/docs/) and added the six base desktop configs.

## 0.16.2

- Removed unmounted widgets from the measurement and reveal lists so those lists do not grow after each unmount.

## 0.16.1

- Added `Calculation::parse` for inline calculations in launchers.
- Added `cx.after_hidden` so a screenshot can wait until a drawer leaves the screen.
- Added `ImageFilters` builders, tray icon filters, scoped Bluetooth discovery and wallpaper sharing through `IconSource`.
- Preview and measure now leave the real greeter's wallpaper alone.

## 0.16

### Breaking changes

- `HyprlandToplevel` has the new fields `focus_history_id` and `hidden`, so a struct literal or an exhaustive pattern of it needs them.
- `Toplevel` has the new fields `hyprland_address`, `workspace`, `rect` and `hidden`, so a struct literal or an exhaustive pattern of it needs them.
- The prelude adds `SwayWindow`, so a config that also glob-imports a module with a `SwayWindow` of its own must import the one it means by name.
- On Hyprland, Sway and niri the first `cx.toplevels()` now connects to the compositor's IPC as well, and on Sway reads its tree after each window event that can move a window or change its title.
- `Platform::watch_toplevels` calls its closure with a second argument, the ids of the toplevels activated since the first watch, the last one first.
- `Reveal` is a struct: `Reveal::Slide(edge)` is now `Reveal::slide(edge)` and `Reveal::Pop` is `Reveal::pop()`, and a `match` over it no longer compiles.
- `cx.popover` returns a `Popover` instead of `()`, so a closure that ended with `cx.popover(...)` as its value needs a `;`.
- A panic in a popover's `reveal` closure is logged as `PanelWindow[<output>].reveal` instead of `PanelWindow[<output>]/Stack.style`.
- The prelude adds `Popover`, so a config that also glob-imports a module with a `Popover` of its own must import the one it means by name.
- `Style` has a new public field, `transitions`, so a struct literal without `..Style::new()` no longer builds, and the crate and its prelude export a new `Property` enum, which a glob import can collide with.
- `Transition` has a new public field, `max_fps`, so a struct literal without `..Transition::new(ms)` no longer builds, and `Easing` has a new variant, `Steps(u32)`, so an exhaustive `match` on it needs an arm.
- The prelude adds `WindowSwitcher`, so a config that also glob-imports a module with a `WindowSwitcher` of its own must import the one it means by name.
- The prelude adds `Trim`, so a config that also glob-imports a module with a `Trim` of its own must import the one it means by name.
- A second `.style()` call on a widget used to replace the first; it now lays its fields over it. A field an earlier call sets can no longer be cleared by a later one, so build that widget's style in one call or one closure.
- `Units` has the new variant `MetricMs`, so an exhaustive `match` over it needs an arm for it.
- Struct literals of `SystemStats` need the new `sampled` and `cpu_temp` fields, or `..SystemStats::default()`.
- `SystemStats::gpus` is gone: `cx.gpu_stats(period)` gives the cards, so a config that shows no GPU reads none. Struct literals of `GpuStats` need the new `model` and `temperature` fields.
- The prelude adds `HyprlandKeyboardLayouts` and `ActiveConnection`, so a config that also glob-imports a module with one of its own must import the one it means by name.
- Struct literals of `SavedConnection` need the new `ssid` field.
- A `cx.clock`, `cx.audio().peaks` or `spectrum`, or `cx.mpris().position`, asked in a `per_output` context runs only while one of that context's windows is shown. Shown again, a clock reads the current time at once. In the root context, or outside `per_output`, it runs as before.
- Struct literals of `ImageFilters` need the new `wash`, `thumbnail` and `min_dot` fields, and those of `ImageView` the new `preload` field.
- Delete in a `TextInput` or `TextArea` with nothing selected and the caret at the end now goes on to the window's `on_key`, which used to never see it while a field had the focus.
- Struct literals of `SystemInfo` need the new `face`, `desktop` and `gpus` fields, or `..SystemInfo::default()`.
- The lock example and the docs check passwords with the `crabshell` PAM service instead of `login`, which `sudo crabshell setup lock` installs. Until it's installed, `crabshell` falls back to `login`, so a config that copied them keeps working; a config with its own stack names its own service.
- `cx.saved_state("crabshell::launches", …)` is the shell's own, so a config that kept something under that key gets the launch counts' type or a refusal.
- `Style` has the new public field `rotate_layout`, so a struct literal without `..Style::new()` no longer builds, and the crate and its prelude export `Quarter`, which a glob import can collide with.
- `Border` holds a `BorderSide` a side in `top`, `right`, `bottom` and `left` in place of `width` and `color`, so a struct literal of it or a read of `border.width` no longer builds: use `Border::all(BorderSide::new(width, color))` and `border.top.width`. The crate and its prelude export `BorderSide`, which a glob import can collide with.
- `crabshell run`, `check`, `preview` and `measure` now set the dev profile's `opt-level` and the dependencies' `opt-level`, `debug-assertions`, `overflow-checks` and `debug` themselves, which beats the same keys in a config's `Cargo.toml`. A config that wants other values for one package names it in `[profile.dev.package.<name>]`. The first build after the upgrade builds every dependency again. `crabshell init`'s templates no longer hold `[profile.dev]` and `[profile.dev.package."*"]`; a config made from an older one can drop both, since the CLI's settings win, but a plain `cargo build` of it then builds dependencies unoptimized.
- After each build and check the build cache keeps only what the newest build and check use, so switching back to an older config or Crabshell version builds its dependencies again.
- `CanvasOp` has a new variant, `Shadow`, so an exhaustive `match` over it needs an arm for it.
- Struct literals of `IconPixels` need the new `pixel_art` field.
- Struct literals of `ImageFilters` need the new `dither_mode` field, and the crate and its prelude export a new `Dither` enum, which a glob import can collide with.
- Struct literals of `OutputInfo` need the new `work_area` field.
- The prelude adds `IntoWindows`, so a config that also glob-imports a module with an `IntoWindows` of its own must import the one it means by name.
- `Spring` has the new public fields `mass` and `epsilon`, so a struct literal of it needs them. A spring is solved exactly instead of in implicit Euler steps, which lost energy, so the same `Spring` bounces a little more and settles a little later, and a damping of 0, which never settles, now jumps.
- `Transition` has the new public field `spring`, so a struct literal without `..Transition::new(ms)` no longer builds. `Animate` has two new required methods, `numbers` and `with_numbers`, so a config's own `Animate` type needs them.
- `cx.spring` takes any `Animate` value, not just `f32`, and is `cx.animation` with `Transition::spring`; a spring from a value that isn't finite jumps to its next target instead of landing a tick later.
- A `Slider` in a row too narrow for it now shrinks, down to its handle, as any widget with a width does; it used to keep its track's width and overflow. `left`, `top`, `right` and `bottom` in its `style` now place the slider instead of its track inside it.
- `cx.set_renderer` sets only the default: a window with its own `renderer` keeps it. The GPU device no longer opens at the call; it starts opening on a helper thread when the first window drawn on the GPU is drawn, which draws on the CPU until the device is ready, so the fallback warning comes then, and it closes once no shown window draws on the GPU.
- `Platform::set_renderer` returns nothing and `Platform::renderer_backend` is gone: `WindowInfo::renderer` says what a window asked for, `Platform::gpu_wanted` whether a shown window draws on the GPU and `Platform::gpu_open` whether the device is open. `Platform::gpu_opening` says whether a thread is opening it. `Platform::force_renderer` holds `CRABSHELL_RENDERER`'s choice. Struct literals of `WindowInfo` need the new `renderer` and `backend` fields; `backend` says what it drew with.
- `Renderer::set_backend(RenderBackend::Gpu)` opens the device on a helper thread and returns `RenderBackend::Cpu` until it is open, and never tries again after a device failed to open; `Renderer::set_backend_now` and `Renderer::with_backend` wait for it, `Renderer::wake_when_gpu_opens` says when it is done and `Renderer::close_gpu` closes it.
- The crate and its prelude export a new `FillRule` enum, which a glob import, such as one of `tiny_skia`, can collide with.
- `crabshell use` asks the running `crabshell run` over its control socket how the build went, which a `crabshell run` older than 0.16 never answers: restart it after the upgrade, or `use` gives up after 30 s with nothing switched.

### Fixes

- A slider bound to a sink's volume or a backlight without a `dragging` flag used to jump back while held, as the server's or the kernel's late reads of earlier values arrived, and a dragged brightness slider sent logind a call per motion. A set now shows at once and its late echoes are passed over, and brightness calls go one at a time per backlight with the latest waiting.
- Disposing an owner used to take all its nodes out of the runtime before dropping any value, parents first, so a value's `Drop`, such as one that stops a Bluetooth discovery, found every signal of its context already gone. Children now go before their owner and siblings newest first, so a `Drop` reads what was made before it.
- A style fade, a `.displaced` slide, an image transition and a `cx.cycle` used to tick every frame through their delay; they now sleep until it ends, as `cx.animate` did.
- A screen-sized `Canvas` whose drawing changes in one place, such as a drawer opening out of a frame, no longer repaints the whole screen. It repaints around what changed, and each 64-pixel tile fills only the pieces of a path in its own rows, so one canvas is faster than the grid of small canvases configs split it into, and the grid's workaround can go. Nine wide strokes around a 1080p screen whose drawer opens take 2 ms a frame at scale 1 and 5 ms at scale 2 on the CPU, down from 14 and 45.
- A PNG, JPEG or WebP over 8192 pixels a side or 24 million pixels, such as an 8K wallpaper (7680×4320), is halved to about the size it is drawn at as it decodes instead of being refused. Files up to 16384 pixels a side load; a JPEG or WebP must still fit 96 MiB decoded whole, and a GIF keeps the old caps.
- The build cache grew without end: cargo keeps every build's artifacts, so `~/.cache/crabshell/target` reached 58 GB over Crabshell upgrades, toolchain updates and configs switched in with `crabshell use`. Each build and check now removes what no current build uses.
- `crabshell preview` needed Sway even where labwc was installed; it now runs labwc and wlr-randr when Sway isn't installed.
- A config without the old template's profile built its dependencies without optimization, so the shell drew slower and used more memory: 29.9 MiB for the template's bar against 16.2 MiB. The CLI now gives cargo the profile itself.
- The GPU renderer reserved wgpu's memory in 128 MiB blocks; with NVIDIA's driver a 1080p wallpaper's draw peaked at 293 MiB and now at 181 MiB, with the same frame times. A config built with debug assertions on in its dependencies no longer turns on Vulkan validation.
- Each layout used to give taffy the style of every widget, hidden ones and everything in them included, so a long hidden list slowed every animated resize in its window. Hidden widgets are now skipped.
- `grow`, `shrink` and `basis` in a `Slider`'s `style` did nothing, as they reached only the track inside the slider's box, so a slider couldn't stretch along a row; they now size the slider and the track follows.
- `WallPicker` decoded every card from its full file at each open: for 16 8K JPEGs on a 1080p output it took 4.7 to 5.5 s of CPU, finished 7 to 17 s after the start on a loaded machine and peaked at 141 MiB. Its cards now read freedesktop thumbnails, so an open after the first takes 0.25 s of CPU, is done within 0.4 s and peaks at 37 MiB; the first open, which makes them, costs as before. Memory once the cards are in is the same, about 29 MiB.
- An image file without an extension, such as the AccountsService picture `SystemInfo::face` gives, or with the wrong one was refused or failed to decode. A file's format now comes from its first 512 bytes, read from a regular file only, as compiled-in bytes' did, and its extension decides only when they don't tell. The caps are unchanged.
- `crabshell use` read the supervisor's children in `/proc` every 50 ms, so on a busy machine it could miss a short cargo run, call a broken config one that `didn't rebuild`, or give up 7 s after the last sign of work while a reload went on. The supervisor now tells it the outcome, with cargo's error when the build failed, and `use` waits for a build already running instead of refusing.
- A reloaded shell whose old one exited before it reached the system bus registered its polkit agent without the retry, so a refusal from a polkit that hadn't yet seen the old agent go left the session with none. A shell started beside an old one now always tries once more after such a refusal.
- A panel that set `keyboard_focus` to `None` kept the keyboard on a compositor that never sent `leave`, such as SwayFX: `focused` stayed true and keys still reached it. It now lets go of the keyboard as soon as it asks for none.

## 0.15.1

### Fixes

- A window switcher that holds the keyboard exclusively and calls `cx.toplevels().activate(id)` as it closes now focuses its pick on Hyprland. The activation used to reach the compositor before the commit that let go of the keyboard, so Hyprland refused it and gave the focus back to the old window. It now goes after that commit, or after the switcher's window is destroyed, and the 60 to 80 ms timer configs used is no longer needed.

## 0.15

### Breaking changes

- The prelude adds `ScreenCorners`, so a config that also glob-imports a module with a `ScreenCorners` of its own must import the one it means by name.
- Struct literals of `FloatingConfig` need the new `title_bar`, `app_id` and `fits` fields.
- A floating window's app id is `"crabshell"` unless `FloatingWindow::app_id` sets another; it used to be unset, so a compositor rule matching an empty class or app id no longer matches.
- `Key` has the new variants `Shift`, `Ctrl`, `Alt` and `Logo`, so an exhaustive `match` over it needs arms for them, and a modifier key that used to come as `Key::Other(keysym)`, such as `Key::Other(0xffe1)` for the left Shift, now comes as its own variant.

### Fixes

- `cx.icon_path` gives `None` for an icon file that `Icon` refuses, such as the SVGs with filters that Btrfs Assistant, Protontricks and Winetricks ship, so a config choosing between an icon and something else no longer gets a blank icon. `Icon::fallback` already drew for those; its docs now list the refusals.
- A widget laid out past the window's right or bottom edge and moved into view by `translate`, `scale`, `rotate` or a 3D transform draws its background, border and clipped children, on both renderers. They used to vanish, while its text and unclipped images drew.
- A widget moved by `translate`, `scale` or `rotate` and left at rest no longer shows a seam where a tile's edge crosses one of its rounded corners or clips, which could differ by up to 31/255 from the same widget while it moved. Tiles and the whole draw now agree within a level.
- A `Canvas` no longer strokes its whole drawing again for every 64-pixel tile a frame repaints. A full-screen canvas of wide stroked shadows animated on every frame took a full stroke of every path per tile, over 500 times at 1080p; its paths are now stroked once a draw, which makes such a frame 2.4 to 3 times faster with the same pixels.
- `crabshell use` no longer reports a config that didn't build as one whose shell didn't start. It counted a child the supervisor had forked for cargo, still named `crabshell`, as the new shell.
- `crabshell use <backup>`, which `use`'s own error message suggests, now puts a backup back whole, as `--restore` does. It used to keep only what the config builds from and drop files such as a `pam/` folder.
- A canvas whose drawing changes repaints only where the new drawing can differ. Ops are compared in order. Where a fill or a solid stroke keeps its paint, only the box around the pieces of its path past their common start and end repaints, a fill's closing lines counted as pieces, grown by a pixel, or for a stroke by twice its width and a pixel. Outside that box every point keeps its winding, and tiny-skia draws the unchanged pieces' edges in the same order, so the repaint matches a full draw. A new paint, a dashed stroke, whose dashes all move along, and an op added or gone repaint that op's whole path, and a canvas inside a transform or a content shadow, its own included, repaints its whole box. Moving where a contour starts repaints the whole contour. As one screen-sized canvas, the Caelestia showcase's frame now takes 2.3 ms a frame at scale 1 and 7.4 ms at scale 2 while its drawer opens, against 3.1 and 9.6 as its grid of 256-pixel canvases and 9.9 and 33.6 before (`time_one_canvas_against_a_grid`).
- A `HotEdge` whose window the config gives a child, such as a handle or a drawer, still runs `on_enter`. The child used to replace the hidden button that watched the pointer, so the edge silently stopped firing.
- A floating window whose title holds a NUL byte no longer takes the shell down; the NUL bytes are dropped. An app id holding one is logged and replaced by `"crabshell"`.

## 0.14.1

### Fixes

- An `Image` or `Wallpaper` whose source turns to nothing, such as `from_source`'s `None`, fades the old picture out over its transition instead of keeping it.
- The docs say `Image::pixelate` fills each block with its middle pixel, as it always has, not its average color.
- The docs no longer tell configs to give a popover's bar `.focus_grab(open)`, which closed the popover as it opened on Hyprland 0.57; the popover's own grab is enough.
- `crabshell use` prints every line it says, the last one too, on stderr with the `crabshell:` prefix.
- `crabshell preview` checks the config directory before looking for `sway`, so a wrong directory is named even where Sway isn't installed.
- `crabshell preview --ipc` passes the words after the function, up to the next `--` option, as the call's arguments, as `crabshell ipc` does.
- `crabshell use` copies only what a config builds from, not a showcase's videos and screenshots, and names what it left out. A backup, by `--restore` or by its path under the backups directory, is put back whole.

## 0.14

### Breaking changes

`cx.persist` is renamed `cx.session_state`, with no alias left, so every call needs the new name. The new `cx.saved_state` keeps a value on disk across restarts as well.

Struct literals of `ImageFilters` need the new `pixelate`, `halftone` and `dither` fields.

The prelude adds `Location`, `Units`, `Condition`, `Weather`, `Wallpaper`, `HotEdge`, `Reveal` and the other names [docs/crates/crabshell.md](docs/crates/crabshell.md) lists for 0.14. A config that also glob-imports a module with one of those names, such as `std::panic::*` with its `Location`, must import the one it means by name.

The control socket's `save` command is gone, so the shell reloads only through `handoff`, which a shell built on 0.7 or older doesn't know: `crabshell run` ends such a shell without saving its `cx.session_state` values, and a shell built on 0.14 ignores `save` from a `crabshell` older than 0.8. Update the `crabshell-cli` you run along with the library.

On the GPU backend, a `Shadow::follow_content()` shadow is now cast from what the widget draws, as on the CPU, where it used to be the box's shadow, so text and icons with one look different there.

## 0.13

### Breaking changes

Struct literals of `SystemStats` need the new `disks` field. `..Default::default()` keeps working.

An exhaustive `match` over `IconSource` needs an arm for the new `Bytes` variant.

A clock's signal now goes with the last context that asked for it. A config that asks for a clock in a short-lived context and reads it from a longer-lived one gets `None` from `try_get` after that context goes; ask for it in the context that reads it.

## 0.12

### Breaking changes

Struct literals need new fields in `SystemStats` (`network`, `gpus`), `HyprlandToplevel` (`stable_id`, `at`, `size`), `Font` (`axes`), `Style` (`depth_sort`) and the render-facing `ShaderView` (`capture`). Existing constructors and builders keep their defaults.

`CaptureSource` adds `ToplevelIdentifier`. Exhaustive matches need to handle it.

Custom renderers that name `cosmic_text` types from `TextSystem`, `TextView` or `TextRun` need the `frus-cosmic-text` package, which adds variable font axis support. The Rust library name stays `cosmic_text`.

## 0.11

### Breaking changes

New public fields break struct literals that don't use `..Style::new()`, `..Font::new(...)` or exhaustive patterns: `Style` adds `perspective`, `rotate_x`, `rotate_y`, `translate_z` and `transform_3d`; `Font` adds `hinting`; and `OutputInfo` adds `subpixel`. Everything else in 0.11 is new: the optional GPU renderer (`--features gpu`, `cx.set_renderer`), custom WGSL `ShaderEffect` widgets and presets, `TextHinting` and 1x LCD `SubpixelOrder`, `PanelWindow::fit_content`, `Tray::mask_region`, live JSON themes (`Color::parse` / serde and `Font::named`), `AnimationController`, `PathAnimation`, `Easing::{Elastic, Bounce}`, `Button::on_pinch`, `SwipeView`, `PathView`, `TableView`, `Matrix4`, `Video` (via external `ffmpeg`) and `crabshell init --template` (`sway`, `hyprland`, `niri`, `minimal`).

## 0.10

### Breaking changes

`RegionShape` has a new `Quad` variant, which breaks an exhaustive `match` over it in a renderer of one's own. Everything else in 0.10 is new: `Region::quad` and the `WallPicker`.

## 0.9.1 to 0.9.8

### Fixes

- 0.9.1 fixes a layout bug: an absolute child with `right` or `bottom`, or two opposite insets, inside a parent smaller than the window now sits in that parent's padding box, where 0.9 and earlier measured from the window.

- 0.9.5 fixes a layout crash in taffy 0.15.1's rounding pass when a container becomes empty or hidden after holding absolute children by rounding layouts in place in `place`, and speeds up layered and masked animations (kept layers from the first moving frame, large buffer reuse within a draw, straight-edge mask skipping, and word and byte blending).

- 0.9.6 defers `crabshell run` hot reloads while the shell holds an `ext-session-lock` session lock, resuming the pending rebuild and handoff once the compositor confirms unlock.

- 0.9.7 advances animations at frame callbacks instead of a free-running timer, makes every easing exact at 0 and 1, and keeps cropped screencopy views and images revealed at a new scale from stalling at fractional scales.

- 0.9.8 follows symlinks when reading an image's file extension, draws a cached copy of an image's new source while its new size decodes instead of showing the slot's previous picture, and decodes smaller files ahead of large ones on the image worker.

## 0.9

### Breaking changes

The gaps found porting a Quickshell config shipped as 0.9. Against 0.8:

- New public fields break struct literals and exhaustive patterns: `TextMetrics::ink`, `DesktopEntry::command`, `CaptureFrame::logical_width` and `logical_height`, `CaptureView::crop`, and `InputView::selection_color` for a renderer of one's own.
- A panel is laid out once before its first configure, and keeps each side it sent as non-zero through any configure; only a side sent as 0 takes the compositor's size.
- `max_length` writes a cut value back to its signal.
- `CaptureRequest::size` is infinite for a view with a crop, which asks for the source's whole frame.

- 0.9.4 adds a public `decode_size` field to `ImageFilters`, which breaks struct literals that don't use `..ImageFilters::default()`.
