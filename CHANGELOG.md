# Changelog

## Unreleased

- Fixed shader pictures and faded emoji in `crabshell-render` with the `gpu` feature. `ShaderEffect::image` and `image2` now take every format an `Image` does; a JPEG, WebP or GIF used to draw nothing. Emoji now fade with their text's color. A shadow behind corners of different radii is also cheaper: the CPU draws it once while it is shown, not again each frame.
- A change to a signal that many bindings read, such as a theme color, is cheaper in `crabshell-reactive`: with 1,000 memos and effects on one signal it takes about 0.4 ms instead of 2.4 ms. Disposing many of its readers is faster too.
- Added seven Cargo features to `crabshell`, all on by default: `audio`, `dbus`, `pam`, `svg`, `webp`, `gif` and `jpeg`. A config that sets `default-features = false` and names only what it uses builds as few as 112 crates instead of 156, and links libpulse or libpam only with `audio` or `pam`. If your config already set `default-features = false`, which did nothing until now, name the features you use or remove it. `tracing` no longer builds its attribute macros, which nothing used.
- Drawing on the CPU is faster in `crabshell-render`. A gradient takes about a third of the time, a content shadow with a blur of a few pixels half, and text full of emoji a quarter less. A frame that repaints thousands of small overlapping areas no longer spends up to 200 ms merging them. The pixels are the same.
- Scrolling and moving the caret past a lot of text is about twice as fast in `crabshell-ui`: a text keeps its size until it is shaped again or gets another width, instead of adding its lines up each frame.
- Made long lists cheaper in `crabshell-ui`. The time to update a `children_keyed` list, to remove many children or to mount a container now grows with the number of children, not with its square: an update that changes nothing in a list of 4,000 takes 0.6 ms instead of 4 ms. Springs and repainted areas no longer pile up in memory while a window that isn't drawn keeps changing.
- Cut what `crabshell-ui` keeps for each widget from 5,600 to 2,256 bytes on 64-bit, and stopped copying a widget's whole 1.4 KB style each time layout or drawing reads it. A fade, a spring slide and a button's hover, pressed and focus styles now take memory only when a widget uses them.
- A `Slider` in `crabshell-ui` takes about 40 percent less memory, 76 KB instead of 127 KB, and is built faster. It made both a horizontal and a vertical body and hid one.
- `cx.file_view` and `cx.json_file` writes in `crabshell-services` no longer make the shell wait for the disk, which took 5 to 50 ms each time. Two shells saving the same file at once can no longer leave half of it.
- `cx.file_view`, `cx.json_file` and `cx.folder_view` in `crabshell-services` now follow a path through its links. They see a file replaced behind a link, as an editor saves a linked dotfile, and a linked directory on the way swapped for another, as a theme switcher swaps `current`. Both used to go unnoticed.
- Cut the memory `crabshell-render` takes with the `gpu` feature. Cached images share their pixels with the GPU renderer instead of being copied for it, an idle shell frees the render targets and shader textures but keeps them between an animation's frames, and a window that moves to the GPU drops the layers the CPU kept for it. An image could also show an older one's picture when it landed in the same memory, which can no longer happen.
- Added `ScreencopyView::filters`, which draws a capture through the same `ImageFilters` as an `Image`, such as a blur or a tint, without the `gpu` feature or a shader. The filters run once for each new frame, on the main thread.
- Icon lookups are much faster in `crabshell-render`. A theme names hundreds of directories a system doesn't have, and each lookup checked them all again. They are now dropped once searched, so finding the icons of 82 apps takes 3 ms instead of 36, and a name found in no theme takes a few microseconds instead of over a millisecond. Half-written files a crash left in the cache of filtered pictures are now removed after an hour.
- A large picture no longer freezes the shell in `crabshell-render` when it is a shader's `image` or `image2`, or raw pixels drawn large or blurred, such as a notification's picture behind a blur. The worker thread that decodes image files makes these too, and `Window::repaint_image` in `crabshell-ui` now also repaints a shader. In the same crate, a picture squashed along one side with `Fit::Fill` no longer flickers with detail, pixelated blocks start at a contained picture's corner with a decode size too, a filtered picture compiled into the config is kept on disk between starts, a hidden moved panel loads only the pictures near what shows, and a WebP whose frame claims to be larger than its canvas is refused before it takes up to 400 MB.
- Filled gaps in `crabshell-services` that configs worked around. `cx.weather` also takes a closure for its place, and `None` fetches nothing. `Sway::keyboard_layouts` gives the layouts and the one in use. `Network::connect_device` connects a wired device. `Pam::check` checks a password in one call, with no need to wait for PAM's question.
- Added `Niri::actions` in `crabshell-services`, which sends niri a batch of actions in order, each once niri has run the one before. The first one that fails ends the batch, and the log says how many were left.
- Fixed ways a config could end the whole shell in `crabshell-wayland`. A window title, app id, namespace or clipboard type that is over 4,000 bytes or holds a NUL byte is now cut, replaced or left out, and a panic over an activation token or in a key release watch is logged. With `SubpixelOrder::Auto`, popups and floating windows now draw text with subpixels as panels do. The warning for a floating window whose maximum size is below its minimum is logged at last.
- Fixed a rare crash in `crabshell-render` with the `gpu` feature on NVIDIA. Reopening GPU windows quickly could start the driver on two threads at once, which its setup doesn't survive. Vulkan instances are now made one at a time.
- Fixed idle work in `crabshell-wayland`. Large pictures are freed again after a window that had the keyboard, such as a launcher, closes. A window that can't draw yet is tried once a turn instead of up to four times, and its warning is logged once. The shell also sends its first requests before it builds its windows, so the compositor can answer sooner.
- Fixed four limits in `crabshell-wayland`. A captured window's logical size, which a crop is measured in, is right on Sway at any scale and on Hyprland with monitors of different scales. On Hyprland, a live view no longer mixes up two windows with the same app id and title. A global shortcut pressed twice while the shell was busy counts twice. `inhibit_shortcuts` covers every seat, not only the first.
- Reloads no longer wait for `crabshell run` to remove old build output and measure the build cache. Both now run on a thread of their own.
- A rebuild no longer blocks `crabshell run`: while Cargo runs it restarts a shell that crashed, answers session locks and stops at once on Ctrl-C or SIGTERM. An edit or a `crabshell use` during a build waits for it to end. A binary built from files that were edited meanwhile is no longer stored in the binary cache under the edited files' key.
- `crabshell use` compares its backup with the config a piece at a time instead of reading both into memory, and puts the old config back when moving the new one into place fails partway.
- Added to `crabshell`: `cx.runtime_state`, whose values survive a reload and a crash but not a reboot, such as whether the screen is locked. `Popover::close_on_click_outside` closes a popover on a click elsewhere on Sway and niri too. `cx.popover` and `cx.per_output` take an `Option<PanelWindow>`, so a panel can show on one monitor only. `crabshell::serde` saves a config its own `serde` dependency.
- `crabshell run` now also rebuilds when `assets/`, `build.rs`, `Cargo.lock`, `.cargo/` or `rust-toolchain*` changes, not only `src/` and `Cargo.toml`. A `Cargo.lock` that the build itself writes doesn't count, and directories are watched up to 16 levels deep.
- `crabshell run` now builds again after a `cargo update` made while it compiles; it took that change to `Cargo.lock` for Cargo's own. `crabshell use` reports on the supervisor in its own session when several run, instead of the first it finds.
- `crabshell run` now falls back to the last known-good build after three crashes in a row, however long each start took to crash. Crashes more than a minute after the new build's first start didn't count before. A build that has run healthy for 60 s starts its count again.
- Fixed four widget bugs in `crabshell-ui`. A panic in the `target` of `cx.path_animation` as it is built is logged and the animation starts at 0, instead of stopping the window's build. A `Canvas` repaints a path whose fill rule changed. `Menu::measured` is written. A wrapping `PathView` goes from its last item to its first in one step, not back past all the others.
- Stopping `crabshell run` just as it starts a shell or Cargo no longer ends it without its cleanup, which could leave the shell running. It never blocks its stop signals now, so no moment is left when they aren't caught.
- `DesktopEntries::search` in `crabshell-services` is about four times faster, and starting a program no longer reads the graphics drivers' manifests unless the shell set variables from them. A `null` address in a Hyprland reply no longer loses the whole list it is in.
- A reload no longer logs that the running tray watcher didn't answer in `crabshell-services`, when the old shell left while the new one asked it.
- Refused SVGs whose shapes hold a number of 1e9 or more, or a radius in `em` or `ex`, in `crabshell-render`: one huge radius in a small icon or image file could take gigabytes of memory.
- Captured frames take less memory in `crabshell-wayland` at fractional scales. A view on a 1.25 output kept its frame at scale 2, 2.56 times the pixels it shows.
- Fixed clipboard and drag content sent to other programs in `crabshell-wayland`: a program that passes a regular file to read into now gets everything instead of an empty file, writes are non-blocking so no kind of pipe or socket can stall the shell, and past 64 unfinished reads the oldest is dropped so stuck programs can't pile up open files. Clipboard and drop reads take up to 64 KiB a loop turn instead of 4 KiB, and valid text is no longer copied twice.
- Fixed freezes and lost requests in `crabshell-services`: a burst of D-Bus messages no longer keeps the polkit or Bluetooth agent from registering for up to 25 seconds, or a reload from handing over the notifications. A program that changes files nonstop no longer keeps the loop from drawing, and `cx.folder_view` reads at most 100,000 names and holds 10,000 of them. The tray, media players, notifications and agents now leave the bus as soon as the shell's root context goes.
- Fixed `crabshell-services` freezing the shell on a busy program: `cx.socket`, `cx.sway`, `cx.greetd` and the polkit agent waited in `connect` while the other end's listen backlog was full. Now a socket logs it and stays closed until `reconnect()`, a greetd attempt fails, the polkit agent spawns its helper, and Sway is tried again every 2 s. Writes to Sway, PipeWire, greetd, sockets and programs' input share one buffer that no longer spins on a write that takes nothing, copies what is left on each partial write, or stops for good when the loop can't watch for room. Requests to niri and Hyprland are sent again after an interrupted write.
- Fixed four races in `crabshell-wayland`: a lock surface acks a resize only with the frame drawn at that size, locking again right after an unlock no longer turns `locked` false, a `FloatingWindow` resized before its first configure no longer ends the Wayland connection, and when an output is announced again under the same name, new panels and output captures pick the newest and hidden panels survive the old one's removal.
- Gated `Video`, `cx.system_stats`, and `cx.gpu_stats` on `cx.on_screen()` in `crabshell-services` so off-screen `per_output` panels stop `ffmpeg`, timers, the stats worker, and `nvidia-smi`; drained `ffmpeg` stderr continuously (keeping up to 4 KiB for error logs) so noisy streams cannot deadlock the decoder; reaped self-exiting `nvidia-smi` via pidfd and stopped it in `stop_programs`.
- Stopped idle animation clock wakeups in `crabshell-ui`: `animating()` now ignores disposed or sleeping `children_keyed` exit watches, image transitions park off the clock while decoding and clear `DECODING` on `image_source_failed`, `FloatingWindow` tracks a real platform-driven `shown` signal for `cx.on_screen()`, and `Cx::follow`/`Player::stop` cancel replaced or stopped steps immediately through `cancel_play`.
- An `Icon` with an empty name, an `Image` with an empty path and `cx.quantize_colors` of an empty path no longer log a warning. A config gives those while it has no picture to show, such as `art.get().unwrap_or_default()` with no music playing.
- Hardened `crabshell` IPC, reload control, greeter sharing, calculator parsing, and session state loading: capped oversized IPC request draining at 64 KiB past the request limit and closed connections on `Ok(0)` reply writes, switched shells out of beside mode when a connected supervisor hangs up or errors, created greeter partial wallpaper files with `create_new(true)` and mode `0o640`, capped `Calculation::parse` queries at 4 KiB, and capped `cx.session_state` reload handoff files at 16 MiB regular files opened nonblocking without following symlinks.
- Capped D-Bus notification `image-path` hints and restored image paths/names at 4 KiB, tray registrations at 64 items with 4 KiB text/path/menu-label caps, concurrent `Audio::play_sound` playback at 8 streams, and filtered retained D-Bus properties in MPRIS, BlueZ, and NetworkManager in `crabshell-services`.
- Capped SVG `data:` URI decoding (refusing compressed SVGZ and capping embedded count, nesting depth, and decoded raster pixels), destination pixmaps (8192 px a side, 24 million pixels), and content/canvas shadow blur and cell layers (256 buffer px radius, 4 Mi pixel cell limit) in `crabshell-render`.
- Added a content-hashed binary cache (`~/.cache/crabshell/bins/`, controlled by `CRABSHELL_BIN_CACHE_MAX`, default 6) in `crabshell-cli` so repeat config switches with `crabshell use` or `--restore` skip Cargo and reload in under a second.
- The binary cache in `crabshell-cli` now asks the `rustc` beside the `cargo` it runs for its version. Under a systemd service that names only `CARGO`, as the install guide's does, it asked another `rustc` on `PATH`, or found none and cached nothing.
- Changed `crabshell-cli`'s dev profile to compile the config crate at `opt-level = 0` while keeping dependencies at `opt-level = "s"` and the hot rasterization, image-decoding, and glyph crates at `opt-level = 3`, cutting cold full-config rebuilds by about 3x without slowing incremental edits.
- Added `cx.scale()`, the scale the window around a widget draws at, as a signal that follows its monitor. The `Tray` uses it to pick icons sent as pixels: it takes the smallest one that covers the icon's size on that monitor, where it used to pick for scale 2 on every monitor.
- `SystemInfo::face` in `crabshell-services` now finds a picture picked from the system's own, by asking AccountsService while it runs. It used to show an older one or none.
- Fixed a window with `focus_grab` and `keyboard_focus` in `crabshell-wayland` taking no keys from its second opening on, on an empty Hyprland workspace. The grab now ends before the window gives the keyboard up.
- The audio service in `crabshell-services` shows no default sink or source when the audio server refuses to name one. It used to print a panic and keep the last one. It also asks for the default sink in one request instead of two.
- An SVG whose nested `<svg>`, `<symbol>` or `<use>` is sized past `100%` is now refused in `crabshell-render`, since a small file could use that to take a huge amount of memory.
- A captured window's logical size in `crabshell-wayland` is right on niri too, from its next release, the first that captures windows.
- Typing in a long text is about 70 times as fast in `crabshell-ui`: a letter typed in 20 KB takes 0.09 ms of layout instead of 6 ms, since only the edited line is shaped again. Moving the caret there takes 0.03 ms instead of 0.57 ms, and repaints only the caret.
- A `Slider`, `ListView`, `GridView`, `SwipeView`, `PathView`, `TableView`, `Tray` and `Video` each take about 4 to 8 KB less memory, and a `child_when(true, …)` in a config 2 KB less. The child is built once instead of through a list that follows its items.
- Fixed Home and End in a `TextInput` with text selected, and Ctrl+Home and Ctrl+End in a `TextArea`, in `crabshell-ui`. They dropped the selection where it was; now they also move the caret to the start or the end.
- Drawing a page of text on the CPU is about three times as fast in `crabshell-render`, and no longer gets slower with the lines above and below it: a full HD page of a 2,000 line text takes 2 ms instead of 62 ms. A letter that crosses a tile's edge no longer shifts by a quarter pixel there.
- Fixed text in a monospaced font with `TextHinting::Normal` in `crabshell-ui`. Hinting draws each letter a whole number of pixels wide, but lines were measured, wrapped and cut at the unhinted widths, so a long one ran past its box instead of ending in an ellipsis.
- Fixed the space at the start of the last line of wrapped text with `elide` and `max_lines` in `crabshell-ui`. It was only dropped when the line ended in an ellipsis, and never in right-to-left text.

## 1.3.0

- Check output and window capture support with `cx.capture_capabilities()`, follow requests with `Capture::status()` and show a placeholder with `ScreencopyView::fallback`.
- Improved workspace matching on stock niri. `Toplevel::niri_window_hint` reports a possible match when the app ID and title are both present and unique together. Use native niri window IDs for focus.
- Stop hidden panels from waking the shell with `Timer::when`. Use `cx.primary_output` to follow a preferred monitor as outputs connect and disconnect.
- Switch wallpaper effects together with `Wallpaper::filters` and track loading with `Wallpaper::status`.

## 1.2.0

- Added `cx.niri().tile_rects()` for workspace-relative tile bounds keyed by niri window ID.
- Fixed missing window pictures when the compositor offers only packed `Bgr888` capture buffers.

## 1.1.0

- Added `SystemInfo::is_laptop` for configs that adapt to laptops.
- Rime now detects Sway and Hyprland automatically. It shows battery status on laptops and adds a brightness slider and on-screen indicator when a backlight is available.
- Rime's notification bell shows unread notifications. Opening the notification center marks them as seen.

## 1.0.2

- Restored animation and image decoding speed. Fixed pauses when opening images and reopening the wallpaper picker.
- Reduced idle memory use after closing the GPU renderer or releasing cached images.
- Fixed a race that could close parts of a multi-process app when restarting `crabshell.service`.

## 1.0.1

- Added `crabshell cleanup` to inspect config backups and `crabshell cleanup --prune` to remove older ones. Set `CRABSHELL_CACHE_WARN_MIB` to change the build cache warning threshold.
- On systemd desktops, apps launched through desktop entries or `cx.exec_detached()` now survive a restart of `crabshell.service`.
- Reduced idle memory use and prevented flashes during wallpaper transitions.

## 1.0.0

**Upgrading from 0.x**

1. Set the `crabshell` dependency in your config's `Cargo.toml` to `"1.0"`. Keep any enabled features.
2. Apply the breaking changes below and run `crabshell check`.
3. Follow the [update guide](https://w0x7y.dev/crabshell/docs/install.html#update) to update and restart the supervisor.

**Breaking changes**

- Many public structs are now `#[non_exhaustive]`. Use constructors and builders such as `Style::new().padding(2, 8)` in place of struct literals. Include `..` when destructuring these types.
- Public enums such as `Key`, `Easing`, `IconSource` and `CaptureSource` are now `#[non_exhaustive]`. Add a wildcard arm to matches, such as `_ => false` in a key handler.

The CLI now supports `crabshell --version`. Cargo can resolve compatible updates to external dependencies with `cargo update`.

## 0.16.3

- The supervisor starts the last working shell while rebuilding and keeps it running if the build fails.
- Fixed occasional failures to register the polkit and Bluetooth agents at startup.
- Added six [desktop presets](desktops/).

## 0.16.2

- Fixed memory growth from repeatedly mounting and unmounting widgets.

## 0.16.1

- Added `Calculation::parse` for launchers and `cx.after_hidden` for actions such as taking a screenshot after a drawer closes.
- Added `ImageFilters` builders, tray icon filters, scoped Bluetooth discovery and wallpaper sharing through `IconSource`.
- `crabshell preview` and `crabshell measure` now leave the greeter wallpaper untouched.

## 0.16.0

**Breaking changes**

- Restart the supervisor before running `crabshell use`. Older supervisors cannot report build results, so switching configs times out.
- The CLI now sets the development profile. Use `[profile.dev.package.<name>]` for package overrides. Switching configs or versions may rebuild dependencies after cache cleanup.
- Replace `Reveal::Slide(edge)` and `Reveal::Pop` with `Reveal::slide(edge)` and `Reveal::pop()`. `Reveal` is now a struct. `cx.popover` returns a `Popover`, so add a trailing `;` when a closure must return `()`.
- Repeated `.style()` calls now combine fields. Use one style or closure if you need to clear earlier settings. Replace uniform borders with `Border::all(BorderSide::new(width, color))` and read individual sides with fields such as `border.top.width`.
- Custom `Animate` implementations need `numbers` and `with_numbers`. Springs may bounce more and settle later. Zero damping now jumps to the target.
- Replace `SystemStats::gpus` with `cx.gpu_stats(period)`. Move any custom saved state out of the reserved `crabshell::launches` key.
- `cx.toplevels()` now uses compositor IPC on Sway, niri and Hyprland. `Platform::watch_toplevels` callbacks receive a second argument with recently activated IDs, newest first.
- Clocks, audio peaks, spectra and MPRIS position updates pause while all windows in their `per_output` context are hidden. Request them in the root context for continuous updates.
- A slider's style now sizes and positions the whole widget. With no text selected, pressing Delete at the end of a field now reaches the window's `on_key`.
- `cx.set_renderer` changes the default while preserving window overrides. GPU startup is asynchronous and uses the CPU until ready. Use `Renderer::set_backend_now` to wait.
- `Platform::set_renderer` now returns `()`. Replace `Platform::renderer_backend` with `WindowInfo::backend` for the actual renderer or `WindowInfo::renderer` for the requested one.
- Handle `Easing::Steps(u32)`, `Units::MetricMs` and `CanvasOp::Shadow` in exhaustive matches. If new prelude names conflict with glob imports, import the intended type explicitly.

For configs using struct literals or exhaustive patterns, these fields were added in 0.16.0.

| Type               | New fields                                        |
| ------------------ | ------------------------------------------------- |
| `HyprlandToplevel` | `focus_history_id`, `hidden`                      |
| `Toplevel`         | `hyprland_address`, `workspace`, `rect`, `hidden` |
| `Style`            | `transitions`, `rotate_layout`                    |
| `Transition`       | `max_fps`, `spring`                               |
| `Spring`           | `mass`, `epsilon`                                 |
| `SystemStats`      | `sampled`, `cpu_temp`                             |
| `GpuStats`         | `model`, `temperature`                            |
| `SystemInfo`       | `face`, `desktop`, `gpus`                         |
| `SavedConnection`  | `ssid`                                            |
| `ImageFilters`     | `wash`, `thumbnail`, `min_dot`, `dither_mode`     |
| `ImageView`        | `preload`                                         |
| `IconPixels`       | `pixel_art`                                       |
| `OutputInfo`       | `work_area`                                       |
| `WindowInfo`       | `renderer`, `backend`                             |

**Other changes**

- The lock example uses the `crabshell` PAM service installed by `sudo crabshell setup lock`. It falls back to `login` until installed.
- `crabshell use` waits for active builds and reports build errors. `crabshell preview` can use labwc and wlr-randr when Sway is unavailable.
- Fixed volume and brightness sliders jumping during drags, panels retaining keyboard focus and polkit registration failures after reload.
- Improved large wallpaper support, image detection without file extensions and repeat opens of `WallPicker`. A single large `Canvas` now repaints only changed areas, so configs can drop the tiled canvas workaround.

## 0.15.1

- Hyprland window switchers now focus the selected window when closing. Remove any delay before `cx.toplevels().activate(id)`.

## 0.15.0

**Breaking changes**

- Floating windows default to the app ID `crabshell`. Update compositor rules matching an empty ID or set `FloatingWindow::app_id`. `FloatingConfig` adds `title_bar`, `app_id` and `fits`.
- Match modifier keys as `Key::Shift`, `Key::Ctrl`, `Key::Alt` and `Key::Logo` in place of `Key::Other`.

**Fixes**

- `crabshell use` restores complete backups and distinguishes build failures from startup failures.
- `cx.icon_path` returns `None` for unsupported icons so configs can show a fallback.
- Fixed gaps and missing content in transformed widgets, `HotEdge` ignoring pointer entry when it has a child, and crashes from invalid floating window titles.

## 0.14.1

- `Image` and `Wallpaper` fade out when their source disappears.
- On Hyprland 0.57, remove `.focus_grab(open)` from a popover's bar to prevent it closing immediately. The popover grabs focus itself.
- `crabshell preview --ipc` forwards function arguments. `crabshell use` skips unrelated files when importing configs.

## 0.14.0

**Breaking changes**

- Rename `cx.persist` to `cx.session_state`. For values that must survive restarts, use `cx.saved_state`.
- Update the CLI and library together. The control socket dropped `save` in favor of `handoff`. Shells built on 0.7 or earlier lose session state on reload.
- `ImageFilters` adds `pixelate`, `halftone` and `dither`. GPU shadows using `Shadow::follow_content()` now follow the drawn content.

## 0.13.0

**Breaking changes**

- Request a clock in the context that reads it. Its signal expires when the last requesting context is disposed.
- `SystemStats` adds `disks`. Handle `IconSource::Bytes` in exhaustive matches.

## 0.12.0

**Breaking changes**

- Handle `CaptureSource::ToplevelIdentifier` in exhaustive matches.
- New fields include `SystemStats` (`network`, `gpus`), `HyprlandToplevel` (`stable_id`, `at`, `size`), `Font::axes`, `Style::depth_sort` and `ShaderView::capture`.
- Custom renderers using `cosmic_text` types must depend on the `frus-cosmic-text` package. The Rust import stays `cosmic_text`.

## 0.11.1

- Fixed disappearing GPU images after frames containing only solid colors and reduced memory churn during 3D transforms.

## 0.11.0

- Added the optional GPU renderer, custom shaders, live JSON themes, video playback and `crabshell init --template`.
- **Breaking changes.** `Style` adds `perspective`, `rotate_x`, `rotate_y`, `translate_z` and `transform_3d`. `Font` adds `hinting` and `OutputInfo` adds `subpixel`. Exhaustive matches on `Easing` must cover the new elastic and bounce variants, including `OutElastic` and `OutBounce`.

## 0.10.1

- Fixed MPRIS players sometimes missing from the shell at startup.

## 0.10.0

- Added `WallPicker` and `Region::quad`. **Breaking change.** Custom renderers must handle `RegionShape::Quad`.

## 0.9.1–0.9.8

- 0.9.8 fixed image loading through symlinks and stale pictures when switching sources.
- 0.9.7 fixed stalled captures and images at fractional scales.
- 0.9.6 defers hot reloads until the session unlocks.
- 0.9.5 fixed a layout crash when hiding or emptying containers with absolute children.
- **0.9.4 breaking change.** `ImageFilters` adds `decode_size`. Use `..ImageFilters::default()` to keep the default.
- 0.9.3 fixed zero-duration animation sequences and preloading images at zero opacity.
- 0.9.2 added `Image::from_source` for raw pixels, files and icon names.
- 0.9.1 fixed absolute positioning inside containers smaller than the window.

## 0.9.0

**Breaking changes**

- Panels keep nonzero dimensions requested before the first configure. Set a dimension to zero to let the compositor choose it.
- `max_length` writes truncated text back to its signal. Cropped captures request the full source frame.
- New fields include `TextMetrics::ink`, `DesktopEntry::command`, `CaptureFrame::logical_width`, `CaptureFrame::logical_height`, `CaptureView::crop` and `InputView::selection_color`.
