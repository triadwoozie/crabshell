# Crabshell, a full Rust replacement for Quickshell

Nov 10, 2026 · @Idan Gilboa

Crabshell aims to be a full Rust replacement for Quickshell. Configs are compiled Rust crates and the toolkit draws on the CPU by default. The first milestone, v0.1, was a bar for Sway and other wlroots compositors. Later phases built counterparts for the types in Quickshell 0.3.2 and added features its configs use from Qt. See [Beyond v0.1](#beyond-v01) for what was covered and [known limits](site/docs/limits.html) for remaining differences. The overview introduces the design. The sections that follow specify it.

## Overview

Nothing from Quickshell carries over. Users write their shell as a Rust crate that links the toolkit, and a supervisor rebuilds and restarts the shell when they save. The project is called Crabshell. The `crabshell` crate and every `crabshell-*` name were free on crates.io and the AUR on 2026-11-10.

| Decision           | Choice                                                                    | What it costs                                                                                                                                                      |
| ------------------ | ------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Config language    | Plain Rust, compiled                                                      | The first build takes minutes, then a one-line edit takes about a second. Every user needs a Rust toolchain.                                                       |
| Config API         | Builder methods and fine-grained signals                                  | Users learn closures and `move`. Signals are `Copy`, so nobody clones handles.                                                                                     |
| Reload             | Supervisor rebuilds, saves state, starts the new shell beside the old one | Both shells run side by side for each reload; nothing blinks.                                                                                                      |
| Styling            | Typed Rust styles, plus optional live JSON themes                         | Rust styles compile into constants; colors, fonts and spacing can also hot-reload from JSON via `cx.json_file`, `Color` serde and `Font::named` with zero rebuild. |
| Rendering          | Own CPU renderer by default, optional GPU (`vello` on `wgpu`)             | Default CPU keeps ~20 MiB idle RSS with gradients, shadows and compositor blur; opt-in `--features gpu` accelerates full-screen masks and `WallPicker`.            |
| Scope              | A full Quickshell replacement, built in milestones                        | v0.1 proved the approach with a bar. Later phases added notifications, launchers, lock screens and more.                                                           |
| Compositors        | Sway and other wlroots compositors first                                  | Hyprland came in Phase 12 and niri's IPC in Phase 18.                                                                                                              |
| C libraries        | Fine when the system ships them                                           | Links libpulse, fontconfig, libxkbcommon and libpam at runtime. Wayland itself is pure Rust.                                                                       |
| Quickshell configs | Port QML configs to Rust                                                  | Configs need a Rust port. See [Porting from Quickshell](site/docs/from-quickshell.html) for the API map and agent skill.                                           |
| License            | MIT or Apache-2.0                                                         | Agents write fresh code and never translate Quickshell's LGPL-3.0 source.                                                                                          |
| Team               | You plus AI agents, you new to Rust                                       | The spec spells out every rule, and each phase ends in a check you can run yourself.                                                                               |

### Better than Quickshell

- **Memory.** No QML engine, no JavaScript engine and no GPU context in v0.1. The target is 30 MB or less at idle for the v0.1 bar. Later changes keep that bar within the same budget.
- **Idle CPU.** With nothing changing on screen, the clock's once-a-minute tick is the only wakeup.
- **Startup.** The shell is a compiled binary. The first frame should land within 100 ms of launch.
- **Crashes.** Rust rules out memory bugs in the toolkit. A panic inside one config closure disables that binding and logs it, and the rest of the shell keeps running. If the process dies anyway, the supervisor restarts it and falls back to the last build that worked.
- **Config errors.** The compiler catches them before the shell runs, and rust-analyzer gives autocomplete and inline errors.

### Worse than Quickshell

- **Reload is slower.** Quickshell reloads QML in well under a second. Here every edit costs a rebuild plus a restart, measured at 1.0 s for a one-line edit (see Performance targets).
- **Configs need Rust.** That is a higher bar than QML for users, and for you while you learn.
- **A smaller ecosystem.** Start from the [base desktops](../desktops/README.md) or copy parts from the [examples](site/docs/examples.html).

## At a glance

Your config compiles into the shell; `crabshell run` rebuilds and restarts it. Two processes. The shell does its work on one thread, with a few helper threads for decoding and driver work.

```text
+---------------------------------+               +---------------------------------+
| Config crate                    |    on save    | crabshell run, the supervisor   |
| ~/.config/crabshell/src/main.rs | ------------> | watches src/, runs cargo build  |
| plain Rust and typed styles     |               | restarts on crash, keeps        |
+---------------------------------+               | last-good                       |
                |                                 +---------------------------------+
                | compiled into the binary                        |
                |                                                 | starts it, socket: handoff, ready
+---------------|-------------------------------------------------|-----------------+
| Shell process,| built from the config crate                     |                 |
|               v                                                 v                 |
|  +--------------------------+                 +--------------------------+        |
|  | Config code              |                 | crabshell-services       |        |
|  | builder calls, closures  |                 | Sway IPC, tray (D-Bus),  |        |
|  | bindings read signals    |                 | pipewire-pulse, clock    |        |
|  +--------------------------+                 +--------------------------+        |
|               | creates bindings                          | set() on updates      |
|               |        +--------------------------+       |                       |
|               +------> | crabshell-reactive       | <-----+                       |
|                        | signals, memos, effects  |                               |
|                        | flushes once per turn    |                               |
|                        +--------------------------+                               |
|                                     | effects mark widgets dirty                  |
|                                     v                                             |
|                        +--------------------------+                               |
|          +-----------> | crabshell-ui             |                               |
|          |             | widgets and taffy layout |                               |
|          |             | dirty flags per widget   |                               |
|          |             +--------------------------+                               |
|          |                          | dirty areas to repaint                      |
|          | pointer, keys            v                                             |
|          | and text    +--------------------------+                               |
|          |             | crabshell-render         |                               |
|          |             | tiny-skia into shm       |                               |
|          |             | repaints dirty areas     |                               |
|          |             +--------------------------+                               |
|          |                          | buffers and damage                          |
|          |                          v                                             |
|          |             +--------------------------+                               |
|          +------------ | crabshell-wayland        |                               |
|                        | calloop, layer-shell,    |                               |
|                        | windows, input, frames   |                               |
|                        +--------------------------+                               |
+-------------------------------------^-|-------------------------------------------+
                                      | | buffers out, input events in
                                      | v
                        +--------------------------+
                        | Sway compositor          |
                        | layer-shell, shm, popups |
                        +--------------------------+
```

The supervisor only builds the config crate and swaps the running shell. Everything else, from a service update to the pixels on screen, happens on the shell's main thread. Decoding, GPU setup, saved-state writes and some reads run on helper threads.

## Writing a config

A config is a normal Cargo project in `~/.config/crabshell/`, created from a template by `crabshell init`. Build output goes to `~/.cache/crabshell/target`, so the config directory stays small.

```
~/.config/crabshell/
├── Cargo.toml
└── src/
    └── main.rs
```

The template's `Cargo.toml` holds no profile: `crabshell run`, `check`, `preview` and `measure` give cargo one themselves, compiling the config crate at `opt-level = 0`, `codegen-units = 16`, and `debug = "line-tables-only"`, dependencies at `opt-level = "s"` with debug assertions and overflow checks off, and overriding `opt-level = 3` for the hot CPU rasterization, image-decoding, and glyph crates (`tiny-skia`, `tiny-skia-path`, `png`, `fdeflate`, `flate2`, `miniz_oxide`, `zune-jpeg`, `image-webp`, `gif`, `swash`, `resvg`, `crabshell-render`, and `vello_encoding`). Keeping the config crate unoptimized cuts cold full-config rebuilds by about 3× while dependencies keep resident `.text` and binary size down, CPU animation and image decoding stay fast, incremental edits rebuild in about a second, and backtraces still name lines. `crabshell init` fills in the current release version in place of `"1.x"`.

```toml
[package]
name = "my-shell"
version = "0.1.0"
edition = "2024"

[dependencies]
crabshell = "1.x"
```

The whole v0.1 bar as a user writes it, with an Alt+Tab window switcher:

```rust
use crabshell::prelude::*;

const BAR: Style = Style::new()
    .background(Color::rgb(0x1e, 0x1e, 0x2e))
    .color(Color::rgb(0xcd, 0xd6, 0xf4))
    .font(Font::new("Inter", 13.0));
const WS: Style = Style::new().padding(2, 8).radius(4.0);
const WS_FOCUSED: Style = WS.background(Color::rgb(0x45, 0x47, 0x5a));
const TILE: Style = WS.width(160.0);
const TILE_PICKED: Style = WS_FOCUSED.width(160.0);

fn main() {
    // A key that works anywhere is bound in the compositor's config to
    // `crabshell ipc <target> <function>`, which calls a `cx.ipc` handler.
    // The window switcher wants these in ~/.config/sway/config:
    //   bindsym Mod1+Tab exec crabshell ipc switcher next
    //   bindsym Mod1+Shift+Tab exec crabshell ipc switcher prev
    crabshell::run(|cx| {
        cx.per_output(bar);
        switcher(cx);
    });
}

/// Alt+Tab: the windows in focus order; letting go of Alt focuses the pick.
fn switcher(cx: &Cx) {
    let switcher = cx.window_switcher();
    cx.popover(switcher.open(), Reveal::pop(), move |_cx, output| {
        PanelWindow::new(output)
            .fit_content(true)
            .style(BAR)
            .on_key(move |_cx, key| switcher.key(key))
            .child(Row::new().gap(4).padding(8, 8).children_keyed(
                move || switcher.windows().get(),
                |w| w.id,
                move |_cx, w| {
                    let id = w.get_untracked().id;
                    Button::new(Text::new(move || w.get().title).ellipsis(true))
                        .style(move || if switcher.picked().get() == Some(id) { TILE_PICKED } else { TILE })
                        .on_click(move |_| {
                            switcher.picked().set(Some(id));
                            switcher.accept();
                        })
                },
            ))
    });
}

fn bar(cx: &Cx, output: &Output) -> PanelWindow {
    let clock = cx.clock(Precision::Minute);
    let workspaces = cx.sway().workspaces();
    let sink = cx.audio().default_sink();
    let output_name = output.name();

    PanelWindow::new(output)
        .anchors(Edge::Top | Edge::Left | Edge::Right)
        .height(30)
        .exclusive_zone(30)
        .style(BAR)
        .child(
            Row::new()
                .gap(8)
                .padding(4, 8)
                .child(Row::new().gap(4).children_keyed(
                    move || {
                        workspaces.get().into_iter()
                            .filter(|w| w.output == output_name)
                            .collect::<Vec<_>>()
                    },
                    |w| w.id,
                    |_cx, ws| {
                        Button::new(Text::new(move || ws.get().name))
                            .style(move || if ws.get().focused { WS_FOCUSED } else { WS })
                            .on_click(move |cx| cx.sway().focus_workspace(&ws.get().name))
                    },
                ))
                .child(Spacer::new())
                .child(Tray::new().icon_size(18))
                .child(
                    Button::new(Text::new(move || match sink.get() {
                        Some(s) if s.muted => "muted".to_string(),
                        Some(s) => format!("vol {}%", s.volume_percent),
                        None => "no audio".to_string(),
                    }))
                    .on_click(|cx| cx.audio().toggle_mute())
                    .on_scroll(|cx, steps| cx.audio().change_volume(steps * 5)),
                )
                .child(Text::new(move || clock.get().strftime("%a %d %b  %H:%M").to_string())),
        )
}
```

API rules agents must keep:

- `crabshell::run` takes the root closure, starts the event loop and never returns.
- Read `cx.primary_output("DP-1")` inside a binding to prefer that monitor and fall back to the first available one. Use `cx.interval(period, callback).when(move || open.get())` to remove the deadline when closed. Calling `when` again replaces the previous condition.
- `cx.scale()` is the scale the window around a widget draws at, as a `ReadSignal<f64>` that follows its output. Outside a window it stays 1; `cx.output_info(name)` has the output's own there.
- `cx.per_output(f)` calls `f` for every output that exists now or appears later. When an output goes away, its window and everything created inside `f` are dropped.
- `Wallpaper::filters` accepts an `ImageFilters` value or binding. `Wallpaper::status` writes to an `ImageStatus` signal for that output.
- `Signal<T>` (read and write) and `ReadSignal<T>` (what services hand out) are `Copy` handles, so closures capture them without cloning. `get()` returns a clone and subscribes the closure it runs in. `with(|v| ...)` reads by reference. `set()` and `update()` write.
- Every widget property takes a plain value or a closure. `.height(30)` sets it once. `.height(move || ...)` is a binding that re-runs when a signal it read changes.
- `children_keyed(items, key, view)` builds one child per item and reuses it while its key stays in the list. `view` receives a `Memo<T>` that updates when that item's value changes.
- `child_when(active, view)` builds one child while `active` is true and frees it, with everything `view` made, when it turns false (0.16).
- Event handlers receive `&Cx` and run on the main thread.
- `Style` is `Copy` and every builder method is a `const fn`, so a theme is a set of constants. `Text` inherits `color`, `font`, `text_align`, `line_height`, `underline` and `strikethrough`, each from the nearest ancestor that sets it. Nothing else inherits.
- `cx.session_state("key", default)` returns a `Signal<T>` for any `T: Serialize + DeserializeOwned`. Its value survives reloads, `cx.saved_state("key", default)` keeps one across restarts too, and since 1.4 `cx.runtime_state("key", default)` keeps one until a reboot. If an edit changes the type so the saved value no longer fits, it falls back to the default and logs once. The key `crabshell::services` is reserved: the shell keeps its services' own state under it.
- A service that isn't running gives `None` or an empty list. A missing Sway socket or audio server logs once and never panics.
- Containers store children as `Box<dyn Widget>`. Deeply nested `impl Widget` types slow compiles, and compile time is reload time.

API rules settled while building `crabshell` live in [docs/crates/crabshell.md](crates/crabshell.md).

### Keybinds

A shell window gets keys only while it has the keyboard, so a key that works anywhere is bound in the compositor's config, which tells the shell one of two ways. On any compositor the binding runs `crabshell ipc <target> <function>`, which calls the handler a config registered with `cx.ipc`:

```rust
let open = cx.signal(false);
cx.ipc("launcher", "toggle", move |_| {
    open.update(|open| *open = !*open);
    Ok(String::new())
});
```

```text
# Sway: ~/.config/sway/config
bindsym $mod+d exec crabshell ipc launcher toggle

# Hyprland before 0.57: ~/.config/hypr/hyprland.conf
bind = SUPER, D, exec, crabshell ipc launcher toggle

-- Hyprland's Lua config, the only one from 0.57: ~/.config/hypr/hyprland.lua
hl.bind("SUPER + D", hl.dsp.exec_cmd("crabshell ipc launcher toggle"))

// niri: ~/.config/niri/config.kdl
binds {
    Mod+D { spawn "crabshell" "ipc" "launcher" "toggle"; }
}
```

For a signal that opens something, `cx.ipc_toggle("launcher", open)` registers `toggle`, `open` and `close` in one call.

A window switcher binds Alt+Tab and Alt+Shift+Tab to the functions `cx.window_switcher()` registers, and the shell accepts when Alt comes up:

```text
# Sway: ~/.config/sway/config
bindsym Mod1+Tab exec crabshell ipc switcher next
bindsym Mod1+Shift+Tab exec crabshell ipc switcher prev

# Hyprland before 0.57: ~/.config/hypr/hyprland.conf
bind = ALT, Tab, exec, crabshell ipc switcher next
bind = ALT SHIFT, Tab, exec, crabshell ipc switcher prev

-- Hyprland's Lua config, the only one from 0.57: ~/.config/hypr/hyprland.lua
hl.bind("ALT + Tab", hl.dsp.exec_cmd("crabshell ipc switcher next"))
hl.bind("ALT + SHIFT + Tab", hl.dsp.exec_cmd("crabshell ipc switcher prev"))

// niri: ~/.config/niri/config.kdl, winning over niri's own Alt+Tab
binds {
    Alt+Tab { spawn "crabshell" "ipc" "switcher" "next"; }
    Alt+Shift+Tab { spawn "crabshell" "ipc" "switcher" "prev"; }
}
```

On Hyprland, `cx.global_shortcut(app_id, name, description)` registers a shortcut over `hyprland-global-shortcuts-v1` and gives a `ReadSignal<bool>`, true while the key is held. The `global` dispatcher binds it as `app_id:name`:

```rust
let held = cx.global_shortcut("crabshell", "launcher", "Show the launcher");
cx.effect(move || {
    if held.get() {
        open.update(|open| *open = !*open);
    }
});
```

```text
# Hyprland before 0.57: ~/.config/hypr/hyprland.conf
bind = SUPER, D, global, crabshell:launcher

-- Hyprland's Lua config, the only one from 0.57: ~/.config/hypr/hyprland.lua
hl.bind("SUPER + D", hl.dsp.global("crabshell:launcher"))
```

Sway and niri don't offer that protocol, so there the signal stays `false` and that is logged. Their default configs already bind `Mod+D` to an app launcher, so a config's keybind replaces that line or takes another key.

## Process model and reload

Two processes run. The `crabshell` CLI, installed once per machine, is the supervisor. The shell is the user's own compiled binary, which links the `crabshell` library.

Started without the supervisor on glibc, `crabshell::run` first starts the program again with `GLIBC_TUNABLES` fixing malloc's `mmap` threshold at 131072 and capping `arena_max` at 2 (adding whichever key isn't already set), as the supervisor does; otherwise a freed wallpaper's memory stays in use and short-lived GPU/decode threads scatter freed pages across dozens of 64 MiB arenas on high-core CPUs. When built with `gpu`, it and the supervisor also set `VK_DRIVER_FILES` (excluding Lavapipe and SwiftShader when a hardware Vulkan ICD is installed) and `__EGL_VENDOR_LIBRARY_FILENAMES` (excluding Mesa EGL when NVIDIA Vulkan and a non-Mesa EGL vendor are present) unless the user set them, so probing Vulkan never loads `libLLVM.so`. Both are stripped from child programs the shell spawns. Because of the re-exec, code in `main` before `run` runs twice when started directly: keep `main` to the `run` call. In secure mode, as a setuid program, or when it can't start again, it logs why and runs on as it is. The logged time to the first frame counts from the first start, so the restart is included.

The CLI has nine commands. The first three shipped in v0.1.

- `crabshell init [--template NAME] [--path DIR]` copies a starter config into `~/.config/crabshell/` (`sway`, `hyprland`, `niri` or `minimal`; default `sway`). It refuses if the directory already exists.
- `crabshell run` builds the config, starts the shell, watches for edits and supervises.
- `crabshell check` runs `cargo check` and prints errors, for editors and scripts.
- `crabshell ipc [<target> <function> [args...]]` calls a running shell's `cx.ipc` handlers, or lists them (Phase 10).
- `crabshell use <dir>` backs up the config and puts the config crate at `<dir>` in its place, and the running `crabshell run` reloads it (0.14). `--restore` puts the newest backup back, and `--list` lists the backups.
- `crabshell cleanup` lists backup sizes and marks the newest backup. Add `--prune` to delete older backups.
- `crabshell preview [<dir>] [--output PATH] [--size WxH] [--scale S] [--ipc TARGET FUNCTION]...` builds a config, runs it in a private headless Sway, or labwc without Sway, and saves screenshots of it (0.14).
- `crabshell measure [<dir>] [--seconds N]` builds a config, runs it the same way and reports its first frame, its wakeups while idle and its memory (0.16).
- `sudo crabshell setup lock` writes `/etc/pam.d/crabshell` for the lock screen's PAM, and `sudo crabshell setup greeter [--group NAME]` makes `/var/cache/crabshell-greeter` for the wallpaper the greeter shows (0.16).

What `crabshell run` does:

1. Checks the content-hashed binary cache in `~/.cache/crabshell/bins/` first (up to 6 recent builds by default, set by `CRABSHELL_BIN_CACHE_MAX`). On a cache hit, it skips Cargo and hands off straight to the cached binary; otherwise it sets `CARGO_TARGET_DIR=~/.cache/crabshell/target`, runs `cargo build` in the config directory with the settings "Writing a config" names, removes from that directory what no current build uses, and stores a read-only copy in the binary cache when the config's inputs are self-contained.
2. Listens on a Unix socket in `$XDG_RUNTIME_DIR/crabshell/`, then starts the built binary with the socket's path in `CRABSHELL_CONTROL`. The shell connects and writes `ready` once every panel it shows has committed its first frame, or, with none shown, once its startup judgment passed. (A path rather than an inherited descriptor: adopting a raw descriptor number is `unsafe` in Rust, and the crates forbid `unsafe`.)
3. Watches `src/`, `assets/`, `.cargo/`, `Cargo.toml`, `Cargo.lock`, `build.rs` and `rust-toolchain*` with the `inotify` crate, debounced by 300 ms. (`notify` is CC0-1.0, which the license policy doesn't allow.)
4. On a change, runs `cargo build` again, still watching the shell meanwhile. If the build fails, the running shell stays up. The supervisor prints the full error and sends the first error line as a desktop notification over `org.freedesktop.Notifications`.
5. If the build succeeds, the supervisor writes `handoff` to the socket. The shell writes every `cx.session_state` value to `$XDG_RUNTIME_DIR/crabshell/state.json`, answers `saved` and keeps running. The supervisor starts the new binary beside it, which reads that file, and once the new shell says `ready` writes `exit` to the old one. The new shell gets 10 s to say `ready`; if it ends or misses that, the old one keeps running and the supervisor sends a notification, as for a failed build. Once the old shell has gone, the supervisor writes `alone` to the new one. If the shell holds a session lock, the swap waits until the session unlocks.
6. If the shell exits with any other code or dies from a signal, the supervisor restarts it after 1 s, doubling the wait each time up to 30 s. Three crashes of a build that never ran for 60 s after `ready` between them make it start `~/.cache/crabshell/last-good` instead and send a notification.
7. A binary that has run for 60 s after it said `ready` is copied to `last-good`. A lock-only config or a hidden launcher says `ready` once its startup judgment passes. A shell that never says it, such as one waiting for its first output, is never copied.

Rules settled while building `crabshell-cli` and the supervisor live in [docs/crates/crabshell-cli.md](crates/crabshell-cli.md).

Panic handling inside the shell:

- Builds use `panic = "unwind"`. The toolkit wraps every binding, effect, event handler and service callback in `catch_unwind`.
- A panicking binding is disabled and logged with its widget path, for example `PanelWindow[DP-1]/Row/Button[2]/Text.text`. The rest of the shell keeps running.
- The reactive core releases every `RefCell` borrow before it calls user code, so a caught panic never leaves the runtime borrowed. A reactive-core test checks this.
- A panic in the toolkit's own Wayland or rendering code is not caught. The process exits and the supervisor restarts it.

Logging goes through `tracing` to stderr. The supervisor passes the shell's stderr through to its own, so `journalctl` sees both when `crabshell run` runs as a systemd user service.

During a reload's overlap a new shell's panels reserve no space and it takes nothing only one process may hold, such as the polkit agent, the IPC socket, socket servers, global shortcuts, a session lock or `cx.process` programs, until the supervisor writes `alone`. So windows stay still and nothing is refused, except for one arrangement as the old bar goes, since two programs can't hand a layer-shell zone over at once.

## Reactive core

The `crabshell-reactive` crate is a small single-threaded signal system of about 1,800 lines. Build it in-house, because frame scheduling and widget invalidation hook straight into it. If it stalls, Leptos's `reactive_graph` crate is the fallback.

| Type            | Created with                                   | What it is                                                               |
| --------------- | ---------------------------------------------- | ------------------------------------------------------------------------ |
| `Signal<T>`     | `cx.signal(value)`                             | A value you set                                                          |
| `ReadSignal<T>` | `signal.read_only()`, or returned by a service | A read-only view of a signal                                             |
| `Memo<T>`       | `cx.memo(\|\| ...)`, needs `T: PartialEq`      | A derived value, recomputed only when read while stale                   |
| `Effect`        | `cx.effect(\|\| ...)`                          | Code that reruns when what it read changes. Every widget binding is one. |

Semantics:

- Every handle is a `Copy` key into a thread-local `slotmap` arena, plus `PhantomData<fn(T) -> T>`. The runtime lives on the main thread, and handles are `!Send`.
- `get()` or `with()` inside a memo, effect or binding records a dependency. `get_untracked()` reads without recording one. Dependencies are recorded again on every run, so a branch that stops reading a signal stops depending on it.
- `set()` and `update()` store the value, mark direct dependents stale and queue effects. They never run effects on the spot. A signal notifies on every `set`, even when the value didn't change.
- A memo recomputes only when something reads it while it's stale. If the new value equals the old one, its dependents are not notified.
- `runtime.flush()` runs once per event-loop iteration, before layout and painting. It runs queued effects in creation order. Each effect runs at most once per flush, even with diamond-shaped dependencies.
- An effect that writes a signal it depends on is queued again. After 100 rounds in one flush, the runtime logs the cycle with the effect's widget path, disables that effect and finishes the flush.
- Every node belongs to an owner. Each widget opens one, and dropping the widget disposes its owner and everything created under it. `get()` on a disposed handle panics with a clear message, which the binding's `catch_unwind` turns into a log line. `try_get()` returns `None` instead.
- User closures run with no runtime borrow held. A panic in one disables that node and leaves the runtime usable.
- The core has no async. Services deliver updates on the main thread and call `set()` like any other code.

Required tests, all passing in `crates/crabshell-reactive/src/tests.rs`:

- [x] Diamond. Signal `a` feeds memos `b` and `c`, and one effect reads both. One `set` on `a` runs the effect exactly once.
- [x] A memo that recomputes to an equal value doesn't rerun its dependents.
- [x] After a branch switch, setting the signal the old branch read doesn't rerun the effect.
- [x] Disposing an owner frees every arena slot it created. Count slots before and after.
- [x] A self-feeding effect stops after 100 rounds, and the other effects in the same flush still run.
- [x] A panicking effect is disabled, the next `set` and `flush` work, and no `RefCell` is left borrowed.
- [x] `try_get()` on a disposed handle returns `None`.

Added after the Phase 1 review on 2026-11-10:

- The `fn(T) -> T` marker stops Rust from quietly converting a `Signal<A>` into a `Signal<B>`. Every handle implements `PartialEq`, `Eq`, `Hash` and `Debug` by key, with no bounds on `T`.
- `owner.effect_scoped(|scope| ...)` gives each run a fresh child owner. The runtime disposes it before the next run and when the effect is disposed, so children rebuilt on every run don't pile up. A plain `effect` frees nothing between runs.
- `untrack(|| ...)` runs code without recording dependencies, so a widget built inside a binding doesn't make that binding depend on what the widget reads.
- `try_set()` and `try_update()` return `false` and do nothing on a disposed handle, for callbacks that may outlive their window.
- A memo must not write signals. A write or a flush from inside a memo panics, and the memo is disabled and logged.
- A panic in the `Drop` of a user value or closure is caught and logged like any other panic in user code.
- `flush()` repeats rounds until nothing is queued. An effect created during a flush first runs later in that same flush; otherwise a new effect first runs at the next flush.
- At thread exit, once the runtime is torn down, every handle acts as disposed: `set()`, `update()` and `dispose()` do nothing, and `try_get()` returns `None`.
- `owner.is_disposed()` says whether an owner was disposed, itself or with its parent, so a handle can refuse quietly without making a node to find out (Phase 12).
- Capture frame signals opt in to notifying surviving readers on disposal. Those readers use `try_get()` so they clear the frame when its owner goes away.

More required tests, all in `src/tests.rs` except the exit check, which is a program in `tests/`:

- [x] An effect whose captured value panics when dropped is disabled, and later flushes still run every other effect.
- [x] Exiting with an owner still alive, by returning from `main` or calling `process::exit(0)`, gives exit status 0.
- [x] Rebuilding children 10 times with `effect_scoped` leaves the arena's slot count where it was after the first run.
- [x] Disposing 50 child owners that read one long-lived signal returns that signal's subscriber count to where it started.

## Widgets, layout and styles

The table lists 24 widget types and 5 window types. Of the widgets, 22 are in `crabshell-ui`, and `Tray` and `Video` are in `crabshell-services`; the prelude re-exports both. The windows are `PanelWindow`, `FloatingWindow`, `PopupWindow`, `SessionLock` and `WallPicker`, which hold widgets. Users build everything else by combining them.

| Widget           | What it does                                                                                                                                                                                                                   |
| ---------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `PanelWindow`    | A layer-shell surface on one output with anchors, size, exclusive zone, layer, margins, keyboard focus and an input mask.                                                                                                      |
| `FloatingWindow` | An ordinary `xdg_toplevel` window with a title, app id, size limits or a size fitted to its content, maximized, fullscreen, `visible`, an input mask, key handlers and optionally its own title bar, shown with `cx.floating`. |
| `PopupWindow`    | An `xdg_popup` anchored to a widget's rectangle, with an input mask. Tray menus use it.                                                                                                                                        |
| `Row`, `Column`  | Flex layout with `gap`, `padding`, `align`, `justify`, `wrap` and `reverse`.                                                                                                                                                   |
| `Stack`          | Children drawn on top of each other in one cell, or placed absolutely by their style's insets.                                                                                                                                 |
| `Grid`           | Children row by row in equal columns, spanning cells by their style.                                                                                                                                                           |
| `Spacer`         | Takes the leftover space in a `Row` or `Column`.                                                                                                                                                                               |
| `Text`           | One line by default, with `elide` at the start, middle or end, `max_lines` and `selectable`, or styled spans with `rich` and links through `on_link`.                                                                          |
| `Icon`           | A freedesktop icon name, an SVG or PNG path, or raw ARGB pixels from a tray item, tinted or as it is.                                                                                                                          |
| `Button`         | A clickable box with hover, pressed and focus styles, a cursor and `enabled`, plus click, drag, long-press, wheel, key and drop handlers.                                                                                      |
| `Image`          | A PNG, JPEG, GIF, WebP or SVG file, or an `IconSource`, in its box, filled, contained or covered, with filters, `decode_size`, an animated GIF playing and transitions between sources.                                        |
| `Video`          | A local video file played through an external `ffmpeg` process.                                                                                                                                                                |
| `Canvas`         | A box a paint closure draws paths, arcs, curves and dashed strokes in, cut to its corners.                                                                                                                                     |
| `ShaderEffect`   | A box filled by a WGSL fragment shader on the GPU backend, still or animated. On the CPU backend it draws its style and children.                                                                                              |
| `ScrollView`     | Shows part of a taller or wider child, or both, cut to its box, scrolled by the wheel, the touchpad, a drag, its scroll bars or its offset signals, with flings and overshoot.                                                 |
| `ListView`       | A scrolling list, down or across, that builds only the rows in view, with rows of any height, a `current` row kept in view and a highlight.                                                                                    |
| `GridView`       | A scrolling grid of cells of one size, down or across, that builds only the rows in view, with a `current` cell and a highlight, for pickers.                                                                                  |
| `SwipeView`      | A paged container that slides between child pages on drag, wheel or `current`.                                                                                                                                                 |
| `PathView`       | Keyed items placed along a `Path`, with only the slice around `current` built.                                                                                                                                                 |
| `TableView`      | A virtualized table of `TableColumn`s with a fixed header row and a scrolling body built on `ListView`.                                                                                                                        |
| `TextInput`      | A one-line text field with a caret, drag-select, placeholder, password dots, the clipboard and input methods.                                                                                                                  |
| `TextArea`       | A multi-line editor that wraps or runs sideways, with the field's caret, selection, keys, clipboard and input methods.                                                                                                         |
| `Slider`         | A handle on a track that writes back a value in a range, dragged, scrolled or moved by keys.                                                                                                                                   |
| `Menu`           | A vertical list of buttons built from `MenuEntry` rows, with separators, checkmarks and submenus as nested popups.                                                                                                             |
| `Tray`           | One icon button per tray item, each opening its `Menu`. Built only from the widgets above.                                                                                                                                     |
| `ScreencopyView` | An output or a window, once or live. Check `cx.capture_capabilities()` and use `.fallback(cx, widget)` until presentation. `filters` takes an `ImageFilters` value or binding.                                                 |
| `SessionLock`    | A lock screen with a surface on every output while `locked`, shown with `cx.session_lock`.                                                                                                                                     |
| `WallPicker`     | A full-output overlay of slanted picture cards for choosing a wallpaper, with keys, clicks and an open and close bloom.                                                                                                        |

### Layout

- `taffy` computes flexbox and grid layout. `Row` and `Column` map to a flex direction, `Stack` maps to a one-cell grid, and `Grid` to a grid of equal columns. A style's insets place a widget absolutely in its parent.
- `Text` and `Icon` report their size through taffy's measure function. Text measuring uses the same `frus-cosmic-text` buffer the renderer draws from, so measured and drawn sizes can't disagree.
- Every unit is a logical pixel. The renderer multiplies by the output's scale.
- A `PanelWindow` anchored left and right gets its width from the compositor's `configure` event. Layout runs again after every configure.

### Invalidation

- Each property is either a layout property or a paint property. Text content, font, padding, gap, size and children are layout. Colors, background, gradient, border and its dash, opacity, radius and a mask are paint. A shadow reaches past its widget, so changing one lays the window out again to find the area it paints.
- A binding that changes a paint property marks only its own widget for repaint. A layout change marks the whole window for layout, then every widget whose rectangle moved is repainted at both its old and new position.
- When nothing is dirty there is no layout, no paint and no commit.
- Translate, scale, rotate, origin and the 3D fields (`perspective`, `rotate_x`, `rotate_y`, `translate_z` and `transform_3d`) are paint properties that move the area painted. A change repaints the old area and places the window again without taffy, which repaints the new one.
- A scroll offset is a placement property: a change places the window again without taffy and finds the hovered button again, as a layout does. A list lays out only when the rows it builds change.

### Styles

- `Style` has `background`, `gradient`, `shadow` (outside the box, or inside it with `inset`), `color`, `font` (family, size, weight, italic, letter spacing and OpenType features), `text_align`, `line_height`, `underline`, `strikethrough`, `padding`, `radius` (each corner's, through `radii`), `border` (width, color, or each side's through `border_sides`), `border_dash`, `opacity`, `mask`, `clip`, `width`, `height`, `min_width`, `min_height`, `max_width`, `max_height`, `grow`, `shrink`, `basis`, `align_self`, `justify_self`, `left`, `top`, `right`, `bottom`, `span`, `z`, `translate`, `scale`, `rotate`, `rotate_layout`, `origin`, `perspective`, `rotate_x`, `rotate_y`, `translate_z`, `transform_3d`, `depth_sort`, `transition`, `transition_out` and `transitions`, the last set by `transition_for`. Every field is optional, and an unset field falls back to the widget's default. `font`, `padding`, `clip`, `rotate_layout`, the sizes, the flex and grid fields, the insets, `text_align` and `line_height` are layout properties; `z`, `underline` and `strikethrough` are paint properties.
- `Text` inherits `color`, `font`, `text_align`, `line_height`, `underline` and `strikethrough` from the nearest ancestor that sets each. Nothing else inherits, and there are no selectors or classes.
- Colors are sRGB with alpha. `Color::rgb`, `Color::rgba` and `Color::hex` are all `const fn`.

### Input

- Pointer events come from `wl_pointer`, and a touchscreen's first finger from `wl_touch` as a left button. Hit testing walks the tree from the top, in z order, and picks the deepest enabled `Button` under the pointer.
- The cursor shape is set through `wp_cursor_shape_v1`: the button's `cursor`, the pointing hand by default, and an I-beam over text fields and selectable text.
- `on_scroll` receives whole steps. Mouse wheels use `axis_value120`. Touchpad scrolling is summed and becomes one step per 15 logical pixels. `on_wheel` receives every event on both axes, with its pixels, notches, source and the gesture's end.
- Keyboard input comes from `wl_keyboard`, with sctk reading the keymap through libxkbcommon. A window gets keys only with a keyboard focus other than `None`.

Rules settled while building `crabshell-ui` live in [docs/crates/crabshell-ui.md](crates/crabshell-ui.md).

## Rendering

v0.1 draws on the CPU with `tiny-skia`, straight into shared-memory buffers, and repaints only what changed. For a bar that uses less memory than a GPU context. A 1920×30 bar buffer is 225 KiB.

### Buffers

- Each window gets up to three ARGB8888 `wl_shm` buffers, each in a shared-memory pool of its own, since sctk's `SlotPool` never shrinks and hides its file. A buffer is reused once the compositor releases it.
- While a window has nothing to draw and nothing animates, once the compositor has released the buffer drawn last, the memory of every other released buffer is punched out of its pool. The buffer is kept, so the compositor hears nothing and the loop isn't woken, and one drawn again is repainted whole. A compositor that reads the buffer shown until the next commit keeps the spare, so its frames still repaint only what changed.
- Each damaged 64-pixel tile is drawn into a scratch pixmap, then copied into the buffer. See the Phase 2 rules.
- Buffer size is the logical size multiplied by the output scale, rounded halfway away from zero, as wp_fractional_scale_v1 specifies.

### Damage tracking

- Each frame collects the dirty rectangles from invalidation. The renderer clips to their union, repaints the widgets that intersect it, and reports each rectangle with `wl_surface.damage_buffer`.
- Each buffer remembers how many frames ago it was last drawn. Before reusing one, the renderer also repaints whatever changed in the frames that buffer missed.
- When the dirty rectangles cover more than half the window, repaint the whole window. It's simpler and about as fast.

### Frame pacing

- After each commit, request a `wl_surface.frame` callback. Draw only when the callback has arrived and something is dirty.
- Nothing dirty means no commit, so an idle shell never wakes up to draw.

### Scale

- Use `wp_fractional_scale_v1` with `wp_viewporter` when the compositor offers them. Otherwise fall back to integer `wl_surface.set_buffer_scale`.

### Text

- `frus-cosmic-text` (a cosmic-text fork) shapes, lays out and rasterizes variable fonts with their axis settings. Both renderers use the coordinates it shaped with. It uses `swash` for bitmap glyphs.
- Don't scan every system font at startup. On a machine with thousands of font files, that alone could miss the 100 ms startup target. Resolve the families the config names through fontconfig and load only those files into `cosmic-text`'s font database. Missing glyphs use fontconfig's fallback list. Fonts a config bundles with `cx.add_font` are read from its bytes, and a family they provide at the weight and slant asked for skips fontconfig. In Phase 0, fontconfig's startup took about 15 of the 17.7 ms to first frame ([Phase 0 results](https://github.com/w0x7y/crabshell/blob/v0.16.3/spike/RESULTS.md)).
- A weight of 600 or more drawn from a face at least 300 lighter, whose weight axis doesn't reach it either, gets synthetic bold. Each glyph's outline grows to the right, never up, by a 24th of the font size rounded to whole logical pixels, at least 1, and its advance grows as much, so layout, carets and ink boxes match the drawing. At native sizes a pixel font stays on its grid. Color glyphs keep their weight.
- Glyphs are drawn as grayscale alpha masks by default. `TextHinting::Normal` snaps horizontal glyph positions and advances to whole pixels (and enables Vello hinting on GPU). `SubpixelOrder::Rgb`, `Bgr` or `Auto` enables horizontal LCD subpixel rasterization through `swash` on untransformed 1x CPU surfaces over opaque pixels, falling back to grayscale on translucent pixels to avoid color fringing.

### Icons and images

- Icon names resolve through the freedesktop icon theme spec with an in-house lookup. The config picks a theme with `cx.set_icon_theme("...")`. A config that never calls it gets the theme GTK apps use, `gtk-icon-theme-name` from `$XDG_CONFIG_HOME/gtk-3.0/settings.ini`, else from `gtk-4.0/settings.ini`, else `hicolor`.
- `resvg` renders SVG icons. It already draws with tiny-skia, so it renders into the same pixmap. PNGs load with the `png` crate.
- Rasterized icons are cached by name, size and scale.
- `Image` files load by format, told by their first bytes, or by their extension when the bytes don't tell: PNG through `png`, JPEG through `zune-jpeg`, a GIF's frames through `gif`, WebP through `image-webp`, and SVG through `resvg`. Bytes compiled into the config load the same way. They are halved, then scaled, to the size drawn, and kept in the icon cache.

### Shapes

Solid fills, linear, radial and sweep gradients, boxes with a radius per corner, solid, dashed and dotted borders, box shadows outside or inset and shadows cast by the content, masks, and a canvas's paths. Blur behind a window is the compositor's, through `ext-background-effect-v1`. v0.1 had no gradients, shadows or blur; Phase 8 added them.

### Optional GPU backend

Drawing stays behind `Renderer` and plain functions inside `crabshell-render`, dispatching on `RenderBackend` (`Cpu` by default, `Gpu` opt-in) with no renderer trait.

CPU (`tiny-skia`) stays the ~20 MiB default: while the effects bar's indicator slides and a tab's hover fades in, a frame takes 0.10 ms at scale 1 and 0.17 ms at scale 2 on a 1920-pixel bar (about 1% of a 60 Hz frame; Core i9-12900KF, 1.4). For heavy full-screen effects (animated full-screen mask regions and slanted `WallPicker` blooms), enabling the Cargo feature `gpu` (`vello 0.12.0` on `wgpu 30.0.2`) and giving that window `.renderer(RenderBackend::Gpu)` draws it on the GPU while the rest stay on the CPU; `cx.set_renderer(RenderBackend::Gpu)` moves every window without its own choice, and `CRABSHELL_RENDERER=gpu` every window. In 1.4, a 1080p 15-card slanted `WallPicker` takes a median of 26 ms on a Core i9-12900KF (23.8 ms on a Ryzen 5 7535U), 4.8 ms on an AMD Radeon integrated GPU (RADV REMBRANDT) and 1.0 ms on an RTX 3080 Ti, or 57 ms (72.2 ms on Ryzen 5 7535U), 11.5 ms and 2.8 ms at scale 2 (2026-12-24 and 2026-12-25). On that AMD integrated GPU, a static text bar held 65.8 MiB RSS (38.1 MiB PSS) against 20.4 MiB RSS (12.4 MiB PSS) on the CPU. Without `--features gpu` or without a compatible GPU adapter, `RenderBackend::Gpu` logs a warning and falls back to `RenderBackend::Cpu`.

The GPU backend, animated shaders and `Video` are opt-in because they cost far more than a still shell. Measured on 2026-12-24 with 1.4 on a Core i9-12900KF and an RTX 3080 Ti with NVIDIA's driver, in a private headless labwc at 1080p: rime with the GPU for every window held 208.5 MiB RSS (141.8 MiB PSS) and switched context 273 times a minute; a full-screen `ShaderEffect` animated at 20 or 30 fps took 16% of a CPU core and held about 225 MiB; and a 24 fps `Video` loop took 43% of a core, 15% in the shell and 28% in `ffmpeg`, which held 566 MiB. All three cost nothing while paused, but the GPU device's memory stays while a window drawn on the GPU is shown. Since 0.16 the device opens with the first such window and closes with the last, which ends the driver's threads. With the GPU for its `WallPicker` alone, rime held 51.3 MiB RSS (39.1 MiB PSS) before the picker first opened and woke once a minute, for its clock; 231.3 MiB (135.6 MiB) with it open; and 59.8 MiB (43.5 MiB) after closing it once, 61.5 MiB (45.2 MiB) after six opens. The device took 0.56 s to open the first time and 0.13 to 0.18 s after, and `crabshell ipc` answered each request to open the picker in 5 ms. Before 0.16, opening the device held up the shell's thread, the picker's first frame and every other window with it: 1.5 s the first time and 0.2 s after, and up to 10 s while other builds loaded the machine. Now a thread of its own opens it (labwc, 2026-12-06, 16 opens per build on a machine other builds loaded): the picker's first frame, on the CPU, came 7 to 64 ms after `crabshell ipc` asked for it, and 0.3 to 0.4 s the first time in a shell, against 0.15 to 5.5 s before, as long as the device took to open. `crabshell ipc` calls sent back to back for 2.5 s after it was asked for took at most 0.34 s in 15 of the 16 opens, and one 4.4 s at a load average of 67, against 0.15 to 6.2 s before. The site and README say what these cost; wallpapers should be still images. The site's "What costs memory and CPU" page (`docs/site/docs/performance.html`) collects every measured cost and "Known limits" (`limits.html`) every known limit, each feature's own page and rustdoc repeat the ones that touch it, and the README lists the main ones. A change that adds or moves a cost or a limit updates all of them.

Rules settled while building `crabshell-render` live in [docs/crates/crabshell-render.md](crates/crabshell-render.md).

## Wayland platform

`crabshell-wayland` uses `smithay-client-toolkit` (sctk) on a single-threaded `calloop` event loop. Everything that touches widgets or signals runs on that one thread.

| Protocol                                                                                                                                                                  | Used for                                                                                             |
| ------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------- |
| `wl_compositor`, `wl_shm`                                                                                                                                                 | Surfaces and CPU buffers                                                                             |
| `wl_output` version 4                                                                                                                                                     | Output names such as `DP-1`, plus description, make, model, mode, scale, physical size and transform |
| `zwlr_layer_shell_v1`                                                                                                                                                     | `PanelWindow`                                                                                        |
| `xdg_wm_base`, through `zwlr_layer_surface_v1.get_popup`                                                                                                                  | `PopupWindow`                                                                                        |
| `xdg_toplevel`, `zxdg_decoration_manager_v1`                                                                                                                              | `FloatingWindow`, with server-side decorations                                                       |
| `wp_fractional_scale_v1`, `wp_viewporter`                                                                                                                                 | Fractional scaling                                                                                   |
| `wp_cursor_shape_v1`                                                                                                                                                      | Cursor shapes                                                                                        |
| `wl_seat`, pointer, touch and keyboard                                                                                                                                    | Clicks, hover, scroll, touch and keys                                                                |
| `zwp_text_input_v3`                                                                                                                                                       | Input methods in text fields                                                                         |
| `wl_data_device_manager`                                                                                                                                                  | The clipboard                                                                                        |
| `zwp_primary_selection_device_manager_v1`                                                                                                                                 | The primary selection, offered with the release or key that makes it (Phase 18)                      |
| `ext_data_control_manager_v1`                                                                                                                                             | The clipboard, read and set without keyboard focus where the compositor offers it (Phase 18)         |
| `ext_background_effect_manager_v1`                                                                                                                                        | Blur behind a window that asks for it (Phase 8)                                                      |
| `zwp_relative_pointer_manager_v1`                                                                                                                                         | Dragging a panel by its relative motion (0.14)                                                       |
| `ext_idle_notifier_v1`, `zwp_idle_inhibit_manager_v1`                                                                                                                     | Idle watches and inhibitors (Phase 9)                                                                |
| `zwlr_foreign_toplevel_manager_v1`                                                                                                                                        | Every program's windows (Phase 10)                                                                   |
| `hyprland_toplevel_mapping_manager_v1`                                                                                                                                    | Each toplevel's Hyprland address (0.16)                                                              |
| `ext_image_copy_capture_manager_v1`, `ext_output_image_capture_source_manager_v1`, `ext_foreign_toplevel_list_v1`, `ext_foreign_toplevel_image_capture_source_manager_v1` | `ScreencopyView` (Phase 10)                                                                          |
| `ext_session_lock_manager_v1`                                                                                                                                             | `cx.session_lock` (Phase 11)                                                                         |
| `ext_workspace_manager_v1`                                                                                                                                                | `cx.window_manager` (Phase 12)                                                                       |
| `zwp_keyboard_shortcuts_inhibit_manager_v1`                                                                                                                               | `inhibit_shortcuts` (Phase 12)                                                                       |
| `hyprland_global_shortcuts_manager_v1`                                                                                                                                    | `cx.global_shortcut` on Hyprland (Phase 12)                                                          |
| `hyprland_focus_grab_manager_v1`                                                                                                                                          | `focus_grab` on Hyprland (Phase 12)                                                                  |
| `hyprland_surface_manager_v1`                                                                                                                                             | `compositor_opacity` and `visible_mask` on Hyprland (Phase 13)                                       |
| `zxdg_output_manager_v1`, bound by sctk                                                                                                                                   | Each output's logical place and size (Phase 13)                                                      |
| `xdg_activation_v1`                                                                                                                                                       | Activation tokens for launched programs (gaps run)                                                   |
| `zwlr_gamma_control_manager_v1`                                                                                                                                           | `cx.night_light` (0.16)                                                                              |

### Event loop

Each iteration of the loop:

1. Dispatch every ready source: Wayland, timers, D-Bus, the Sway IPC socket and the audio channel.
2. If a frame callback arrived, move the animation clock to now, then run `runtime.flush()` so queued effects run.
3. Lay out every window marked for layout.
4. Draw each window that is dirty and has received its frame callback.
5. Flush the Wayland connection and sleep until a source is ready.

How each source plugs into calloop:

- **Wayland.** sctk's `WaylandSource`.
- **Timers.** calloop's `Timer`.
- **D-Bus.** zbus futures run on `calloop::futures::executor`. zbus 6 drives its socket on a helper thread from its own zruntime crate, which wakes the future when a reply arrives. Phase 0 proved it: a ListNames call took about 2.2 ms with no tokio.
- **Sway IPC.** A non-blocking `UnixStream` registered as a calloop `Generic` source.
- **Audio.** libpulse's threaded mainloop runs on its own thread and sends updates over a `calloop::channel`.

### Outputs

- `cx.per_output` builds the windows for an output when the compositor announces it. When the output is removed, its windows and their owners are dropped.
- A scale or mode change sends the output's windows a new configure, and they lay out again.
- An output that is unplugged and plugged back in gets fresh windows. `cx.session_state` values live in a process-wide map keyed by name, so they survive this as well as reloads.

### Layer surfaces

- `PanelWindow` defaults to layer `top`, keyboard interactivity `none`, no margins, namespace `crabshell`, and an exclusive zone equal to its thickness on its anchored edge: its height for a top or bottom panel, its width for a left or right one. Sway adds the margin on the anchored edge to the zone itself, so the default zone leaves that margin out.
- When the compositor sends `closed`, drop the window.

### Popups

- A `PopupWindow` positions itself with `xdg_positioner`, anchored to the rectangle of the widget that opened it. It flips to the other side when it would leave the output. Its `edges`, `gravity` and `adjustment` replace those defaults.
- It grabs the pointer using the serial of the last button press or release on the shell's windows, usually the click that opened it. The compositor sends `popup_done` on a click outside, and the popup closes and drops its owner.

### Testing without a screen

Integration tests run Sway headless with `WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1`, add outputs with `swaymsg create_output` and take screenshots with `grim`. They are `#[ignore]` and run a few at a time. [AGENTS.md](../AGENTS.md) has the commands and the rules that keep them off the desktop session.

- Each test runs its own Sway from a copy of the `sway` on PATH, in a short private `XDG_RUNTIME_DIR` with `swaybg_command -`, since socket paths are capped at 108 bytes. SwayFX carries the `cap_sys_nice` file capability and switches itself to realtime, which a parent with a realtime CPU limit of 0, as T3 Code has, answers with SIGKILL. The copy has no file capabilities. A failing test prints Sway's exit status and log.
- The private Sway, `grim` and the shells under test start with a cleared environment, and every `swaymsg` names the private `SWAYSOCK`. Every shell a test starts gets that `SWAYSOCK` and a `PULSE_SERVER` that is private or doesn't exist, and no in-process test shell calls `cx.sway()` or `cx.audio()`. Headless shells get an `XDG_CONFIG_HOME` holding only a link to the user's fontconfig, so the user's GTK theme stays out of the goldens.
- SwayFX renders on the GPU whatever `WLR_RENDERER` says.
- A headless seat has no pointer device. A virtual pointer from a second client gives it one, and clicks then work both through `swaymsg seat - cursor` and through the virtual pointer.
- Sway deletes an empty workspace once it isn't shown, so a test that needs two workspaces uses two outputs.
- Goldens are PNGs compared per pixel with a tolerance of 2 out of 255, and `CRABSHELL_BLESS` rewrites them. They need Noto Sans as fontconfig's `sans-serif`, Noto Sans Italic and Bold Italic for its italic `sans-serif`, and DejaVu Sans and DejaVu Sans Bold; the `crabshell` suite checks the first. DejaVu Sans must be release 2.37, as the `fallback_decorations` golden test in render says.
- With several windows the logged first frame may be another window's, so a golden waits for a pixel of the window it checks, then for two equal screenshots.
- The control example's tests pin its date with `CONTROL_TODAY` and run on a 3360×2100 output, whole in logical pixels at every quarter scale. The dashboard's golden takes its icons from `tests/fixtures` through `XDG_DATA_DIRS` and a theme name no installed theme takes. A check that memory was freed runs with the `GLIBC_TUNABLES` the supervisor gives every shell, since without it glibc keeps the RSS high-water mark.
- One wayland test runs on a headless labwc instead of Sway, to check popups and the pointer grab on another wlroots compositor, so the suite needs `labwc` installed too. The helper starts it like Sway: in a private runtime directory, with an empty config and a cleared environment.
- Services are tested against fakes: workspaces against a fake Sway socket, the tray with a fake item on a private `dbus-daemon` that starts no services, the other D-Bus services against fake daemons on private buses, and audio against a fake server and, in `#[ignore]` tests, a private pipewire-pulse.

`crates/crabshell-wayland/tests/fake` is a fake compositor built on `wayland-server`. It runs in a thread of the test over a socket pair, offers `wl_compositor` 4, `wl_shm`, `xdg_wm_base`, layer-shell and one output `FAKE-1`, plus a touch seat, the background effect manager, workspaces or a second output announced late when a test asks, and logs the requests a test checks. The tests in `tests/protocols` run by default and need no Sway, GPU or session; `crabshell`'s startup tests use it too.

`fuzz/` holds a cargo-fuzz target for six parsers of outside data: `svg_tree`, `images::decode`, desktop entries, PipeWire's PODs, the calculator and IPC requests. It stays outside the workspace, since it needs nightly and builds libFuzzer. The targets call `src/fuzz.rs` in `crabshell-render`, `crabshell-services` and `crabshell`, a module built only for tests and under the `cfg(fuzzing)` cargo-fuzz sets, so it is in no normal build and no public API. The seeds in `fuzz/seeds` run on stable with the unit tests, whole and cut short at every byte. CI fuzzes `main` for a minute a target each week, and a pull request only when it changes the targets.

Rules settled while building `crabshell-wayland` live in [docs/crates/crabshell-wayland.md](crates/crabshell-wayland.md).

## Services

v0.1 had four services in `crabshell-services`, and Phase 9 added six; the phases after it add Quickshell's others (see "Beyond v0.1"). Each one owns its connection and runs on the main thread, unless its rules below start a thread of its own. Each hands out `ReadSignal`s plus a few methods. Every service is created on first use and shared by all bars, so two outputs never mean two connections.

| Service           | Signals and methods                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                               | Source                                                                                                                                              | Crate                         |
| ----------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------- |
| Workspaces        | `workspaces()` gives `Vec<Workspace>` with id, name, output, focused, visible, urgent. `focus_workspace(name)`, since Phase 12 `outputs()`, `dispatch(command)` and `on_event(kinds, handler)`, since 0.14 `occupied_workspaces()`, since 0.16 `windows()`, and since 1.4 `keyboard_layouts()`.                                                                                                                                                                                                                                                                                                                                                                   | Sway IPC at `$SWAYSOCK`                                                                                                                             | Own framing with `serde_json` |
| Hyprland          | `workspaces()`, `monitors()`, `toplevels()` with focus, each monitor's workspace and urgency. `focus_workspace(target)`, `dispatch(command)`, `on_event(handler)`, and since 0.14 `exec`, `exit`, `close_window`, `move_to_workspace`, `toggle_special_workspace`, `toggle_fullscreen` and `toggle_floating`, since 0.15 `focus_window`, and since 0.16 each window's `focus_history_id`, `refresh_toplevels`, `workspaces_on`, `focus_relative_workspace`, `keyboard_layouts`, `next_keyboard_layout` and `set_keyboard_layout`.                                                                                                                                 | Hyprland's sockets in `$XDG_RUNTIME_DIR/hypr/$HYPRLAND_INSTANCE_SIGNATURE/`                                                                         | Own framing with `serde_json` |
| niri              | `workspaces()`, `windows()`, `tile_rects()`, `keyboard_layouts()`, `overview_open()`. `focus_workspace(id)`, `focus_window(id)`, `action(json)`, `actions(list)`, `on_event(handler)`.                                                                                                                                                                                                                                                                                                                                                                                                                                                                            | niri's socket at `$NIRI_SOCKET`                                                                                                                     | Own framing with `serde_json` |
| Tray              | `items()` gives `Vec<TrayItem>` with id (bus name and path), app_id, title, status, category, icon_name, icon_pixmaps, attention_icon_name, icon_theme_path, tooltip, item_is_menu and menu. `activate`, `secondary_activate`, `scroll`, `menu()`, `open_menu`, `open_submenu`, `close_menu`, `menu_event`.                                                                                                                                                                                                                                                                                                                                                       | StatusNotifierItem and `com.canonical.dbusmenu` on the session bus                                                                                  | `zbus`                        |
| Audio             | `default_sink()` gives `Option<Sink>` with name, volume_percent, muted. `change_volume(percent)`, `toggle_mute()`. Since Phase 13 each node's and stream's `volumes` and `channels`, `set_sink_volumes`, `set_source_volumes`, `set_stream_volumes` and `peaks(target)`. Since Phase 18 `play_sound(path)`, and since 0.14 `spectrum(target, bands)`.                                                                                                                                                                                                                                                                                                             | PulseAudio protocol, served by pipewire-pulse on PipeWire systems                                                                                   | `libpulse-binding`            |
| Clock             | `clock(precision)` gives a `jiff::Zoned`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          | System time and time zone                                                                                                                           | `jiff`                        |
| UPower            | `devices()`, `display_device()` give `PowerDevice`s with kind, state, percent, present, times to empty and full, energy rate. `on_battery()`.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                     | UPower on the system bus                                                                                                                            | `zbus`                        |
| Power profiles    | `active()`, `available()` give `PowerProfile`s, and `degradation()` why performance is held back. `set(profile)`.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 | power-profiles-daemon on the system bus                                                                                                             | `zbus`                        |
| Bluetooth         | `adapters()` gives `BluetoothAdapter`s with name, address, powered, discovering and state. `devices()` gives `BluetoothDevice`s with name, address, state, connected, paired, trusted and battery. `set_powered`, `start_discovery`, `stop_discovery`, `connect`, `disconnect`, `pair`, `set_trusted`, `forget`. `cx.bluetooth_agent()` gives a `BluetoothAgent` whose `request()` is an `Option<PairingRequest>` with the device's path and what BlueZ wants; `answer_pin_code(code)`, `answer_passkey(n)`, `accept()`, `reject()`, `make_default()`.                                                                                                            | BlueZ on the system bus                                                                                                                             | `zbus`                        |
| Network           | `wifi_enabled()`, `connectivity()`, `devices()` with kind, state, connection, last failure, Wi-Fi mode and cable link, `wifi_networks()` with SSID, strength, secured, security, connected, `saved_connections()` with uuid, id, kind and settings. `set_wifi_enabled`, `scan`, `connect`, `disconnect`, `forget`, `clear_secrets`, and since Phase 19 `add_connection`, `update_connection` and `scanner()`, and each device's connection uuid, hardware and IPv4 address. Since 0.16 `active_connections()`, `vpn_active()`, `primary_interface()`, each saved connection's `ssid` and `set_radios_enabled`, and since 1.4 `connect_device` for a wired device. | NetworkManager on the system bus                                                                                                                    | `zbus`                        |
| PipeWire          | `nodes()`, `links()`, `link_groups()`, `screencasts()`, `node_links(node)`, and since 0.16 `sources_in_use()`.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    | PipeWire's native protocol on `pipewire-0`                                                                                                          | none                          |
| Media players     | `players()` gives `Player`s with status, track, artists, art, length, position and what each can do. `play_pause`, `next`, `previous`, `seek`, `set_position`, `set_volume`, `set_shuffle`, `set_loop`, `raise`, and since 0.16 `position(id)`.                                                                                                                                                                                                                                                                                                                                                                                                                   | MPRIS on the session bus                                                                                                                            | `zbus`                        |
| Notifications     | `list()`, the history, and `popups()`, the ones still showing. `dismiss`, `invoke`, `clear`, `on_closed(handler)`, and since 0.9 `on_notification(handler)`, `set_default_timeout`, `hold_popup`, `restart_popup`, `hide_popup` and `popup_time_left`.                                                                                                                                                                                                                                                                                                                                                                                                            | The shell serves `org.freedesktop.Notifications` on the session bus                                                                                 | `zbus`                        |
| Desktop entries   | `applications()` gives `DesktopEntry`s with name, comment, icon, exec, categories, keywords, actions, `no_display` and `dbus_activatable`. `lookup(app_id)`, `launch(id)`, `launch_action(id, action)`, `loaded()`, `search(query)`, which ranks apps by the query and their launch counts, and since 0.16 `DesktopEntries::matched(query, text)` and `highlighted(query, text, matched)`.                                                                                                                                                                                                                                                                        | `.desktop` files in the XDG data directories                                                                                                        | `inotify`, `rustix`           |
| Programs          | `cx.process(command)` gives a `Process`: `running`, `exit_status`, `stdout`, `stderr`, `on_line`, `on_split`, `stopped`, `write`, `close_stdin`, `kill`, `restart`. `cx.exec_detached(command)`.                                                                                                                                                                                                                                                                                                                                                                                                                                                                  | Programs the shell starts                                                                                                                           | `rustix`                      |
| PAM               | `cx.pam(service)` gives a `Pam`: `state()` and `messages()`. `start(user)`, `respond(text)`, `abort()`, and since 1.4 `check(password)`, which starts and answers the password question.                                                                                                                                                                                                                                                                                                                                                                                                                                                                          | libpam, a thread per attempt                                                                                                                        | `nonstick`                    |
| greetd            | `state()` and `messages()`. `create_session(user)`, `respond(answer)`, `start_session(command, env)`, `cancel()`.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 | greetd's socket at `$GREETD_SOCK`                                                                                                                   | Own framing with `serde_json` |
| polkit agent      | `request()` gives an `Option<AuthRequest>` with the action, message, icon, identities, state, info and errors. `respond(text)`, `cancel()`, `pick_identity(name)`.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                | polkit on the system bus, and its `polkit-agent-helper-1`                                                                                           | `zbus`                        |
| Files and sockets | `cx.file_view(path)` with `error()`, `cx.json_file(path, default)`, `cx.socket(path)` with `on_split`, `cx.socket_server(path)`, and since Phase 18 `cx.folder_view(path)` with `entries()` and `error()`.                                                                                                                                                                                                                                                                                                                                                                                                                                                        | Files and Unix sockets                                                                                                                              | `inotify`, `serde_json`       |
| HTTP              | `cx.http_get(url)` gives an `Http`: `body`, `error`, `loading`, `refresh`, `stopped`, `max_size`, `timeout`. `cx.cover_art(url)` gives a picture's file.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          | The system's `curl`                                                                                                                                 | none                          |
| logind            | `preparing_for_sleep()`. `delay_sleep_until(ready)`, `power_off`, `reboot`, `suspend`, `hibernate`, and since 0.16 `terminate_session`.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                           | logind on the system bus                                                                                                                            | `zbus`                        |
| Brightness        | `devices()` gives `Backlight`s with name, brightness and max_brightness. `set(name, value)`.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      | `/sys/class/backlight`, set through logind                                                                                                          | `inotify`, `zbus`             |
| System stats      | `cx.system_stats(period)` gives CPU use, memory, temperatures and disks, and since 0.16 `cx.gpu_stats(period)` each GPU's model, load, VRAM and temperature.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      | `/proc/stat`, `/proc/meminfo`, `/proc/net/dev`, `/proc/self/mountinfo`, `/sys/class/hwmon`, `/sys/class/drm` and `nvidia-smi` under NVIDIA's driver | none                          |
| Locale            | `cx.locale()` gives month and day names and `strftime`.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                           | glibc, through `locale -k LC_TIME`                                                                                                                  | none                          |
| Weather           | `cx.weather(location, units)` gives the conditions now and hourly and daily forecasts. Since 1.4 both take a closure too, and a location of `None` fetches nothing.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                               | Open-Meteo through the system's `curl`                                                                                                              | `serde_json`                  |
| System info       | `cx.system_info()` gives the OS, kernel, host, user, CPU, memory, boot time and package count, read once, and since 0.16 the user's face, the desktop and the GPUs' models.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       | os-release, `uname`, `/proc` and the package databases                                                                                              | `rustix`                      |

### Workspaces

- Write the IPC framing in-house. Each message is a 14-byte header (`i3-ipc`, a length, a type) plus JSON, about 150 lines of code, and owning it avoids pulling in another async runtime.
- On start, send `SUBSCRIBE` to `workspace` events, then `GET_WORKSPACES`, so no change between the two goes unseen. On every event, send `GET_WORKSPACES` again and replace the whole list. That is simpler than applying each event's changes and costs one small JSON reply.
- If the socket closes, set the list to empty and reconnect every 2 s. A first connect that fails, as with a stale `SWAYSOCK` under another compositor, logs once and never retries, so it never wakes the bar. Only a Sway too busy to take the connection is tried again.
- Other wlroots compositors don't speak Sway IPC. Phase 12 added `ext-workspace-v1` through `cx.window_manager()`, and Hyprland's own IPC.

### Tray

- If nobody owns `org.kde.StatusNotifierWatcher` on the session bus, Crabshell takes the name and runs the watcher itself. Otherwise it uses the existing watcher.
- Crabshell registers itself as `org.kde.StatusNotifierHost-<pid>`.
- Items register with either a bus name or only an object path. Electron and Ayatana apps send only a path. Accept both, using the sender's unique name when only a path arrives and `/StatusNotifierItem` when only a name arrives.
- Read `Id`, `Title`, `Status`, `IconName`, `IconPixmap`, `IconThemePath`, `AttentionIconName`, `ToolTip`, `Menu` and `ItemIsMenu`. Re-read on `NewIcon`, `NewTitle`, `NewStatus` and `NewToolTip`.
- A left click calls `Activate(x, y)`, or opens the menu when `ItemIsMenu` is true. A right click opens the menu, and a middle click calls `SecondaryActivate`.
- To open a menu, call `AboutToShow`, then `GetLayout(0, -1, names)`, where `names` lists the seven properties a menu shows: `type`, `label`, `enabled`, `visible`, `toggle-type`, `toggle-state` and `children-display`. An empty list would also bring every entry's `icon-data`. Read it again on `LayoutUpdated` and `ItemsPropertiesUpdated`. A click sends `Event(id, "clicked", ...)`.
- `IconPixmap` is ARGB32 in network byte order. Convert it to premultiplied RGBA and pick the size closest to the icon size.
- When Crabshell owns the watcher, a reload restarts it, and items must register again. Most apps re-register when the watcher's name owner changes. Phase 4 checks this with real apps.

### Audio

- Run libpulse's threaded mainloop and subscribe to sink and server events.
- On a server event, read the sink the server calls `@DEFAULT_SINK@`. `volume_percent` is the average across channels, with 100% equal to `PA_VOLUME_NORM`.
- `change_volume` clamps to 0-100%.
- If the server goes away, the signal becomes `None` and the service retries every 2 s for up to a minute after startup or after a working connection drops. Then it logs once and stops until the shell restarts.

### Clock

- `Precision::Second`, `Precision::Minute` or `Precision::Day`. Each tick computes the next boundary from wall-clock time, so drift never builds up; a day's is local midnight. Bars on every output share one clock per precision.
- Timers pause during suspend, so after resume the clock could show the wrong time for up to a minute. Listen for logind's `PrepareForSleep(false)` on the system bus and re-sync right away.
- Re-read the time zone when `org.freedesktop.timedate1` reports a `Timezone` change. Also re-read it on every tick: without timedated, as under OpenRC, nothing announces a changed `/etc/localtime`.

Rules settled while building `crabshell-services` and the `Tray` widget live in [docs/crates/crabshell-services.md](crates/crabshell-services.md).

## Crates

One Cargo workspace with seven crates. Each crate owns one area, so an agent can work inside one without touching the others.

| Crate                | Owns                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            | Depends on                                              | Main external crates                                                                                                                                         |
| -------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `crabshell-reactive` | Signals, memos, effects, owners, flush                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          | none                                                    | `slotmap`, `tracing`                                                                                                                                         |
| `crabshell-ui`       | `Cx`, widgets, styles, layout, text layout, hit testing, focus, invalidation                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    | reactive                                                | `taffy`, `frus-cosmic-text`, `fontconfig`, `unicode-segmentation`, `serde`, `tracing`                                                                        |
| `crabshell-render`   | Drawing into pixmaps (CPU default, optional GPU), damage tracking, glyphs, icons, images                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        | ui                                                      | `frus-cosmic-text`, `tiny-skia`, `resvg`, `png`, `swash`, `zune-jpeg`, `gif`, `image-webp`, `tracing`; optional (`gpu` feature): `vello`, `wgpu`             |
| `crabshell-wayland`  | Event loop, windows, popups, outputs, pointer, keyboard, text input, clipboard, primary selection, data control, shm buffers, idle, toplevels, session lock, workspaces, shortcut inhibitors, global shortcuts, focus grabs, night light's gamma control, work areas and screencopy                                                                                                                                                                                                                                                                                                                                                                                                             | reactive, ui, render                                    | `smithay-client-toolkit` (with `xkbcommon`), `calloop`, `tracing`, `wayland-protocols`, `wayland-protocols-wlr`, `wayland-scanner`, `wayland-server` (tests) |
| `crabshell-services` | Workspaces, tray, audio, clock, power, Bluetooth, network, media players, notifications, desktop entries, programs, files, folders, sockets, PAM, greetd, polkit, Hyprland, niri, logind, brightness, HTTP, system stats, system info, weather, locale, PipeWire's graph, the screen reader, video through `ffmpeg`                                                                                                                                                                                                                                                                                                                                                                             | reactive, ui                                            | `zbus`, `serde_json`, `libpulse-binding`, `jiff`, `calloop`, `serde`, `inotify`, `rustix`, `nonstick`, `nix`, `tracing`                                      |
| `crabshell`          | Public API, `run()`, `prelude`, `cx.session_state`, `cx.saved_state`, `cx.runtime_state`, `cx.ipc`, `cx.ipc_toggle`, `cx.popover`, `cx.desktop_visible`, `Wallpaper`, `cx.quantize_colors`, `cx.share_wallpaper`, `cx.share_wallpaper_source`, `cx.shared_wallpaper`, `cx.toplevels`, `cx.session_lock`, `cx.exit`, `cx.window_manager`, `cx.global_shortcut`, `cx.clipboard`, `cx.icon_path`, `cx.app_icon`, `cx.notification_toplevel`, `cx.set_renderer`, `cx.set_text_hinting`, `cx.set_subpixel_order`, `cx.reload`, `cx.night_light`, `cx.work_area`, `cx.output_info`, `cx.focused_output`, `cx.window_switcher`, `cx.lazy_window`, `cx.popover_group`, `cx.after_hidden`, `Calculation` | all of the above                                        | `serde`, `serde_json`, `tracing`, tracing-subscriber, `signal-hook`, `wayland-server` (tests)                                                                |
| `crabshell-cli`      | The `crabshell` binary with `init`, `run`, `check`, `ipc`, `use`, `cleanup`, `preview`, `measure`, `setup` (`lock` and `greeter`) and the supervisor                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            | none (tests: `crabshell-services`, `crabshell-wayland`) | `calloop`, `nix`, `rustix`, `serde_json`, `inotify`, `signal-hook`, `zbus`                                                                                   |

`Cx` lives in `crabshell-ui` and carries a map of services keyed by type. `crabshell-services` adds `cx.sway()`, `cx.audio()`, `cx.tray()`, `cx.clock()` and the services of Phases 9 to 12 through an extension trait, so `crabshell-ui` never depends on services.

### Dependency policy

- Declare every external version once in the workspace `Cargo.toml` under `[workspace.dependencies]` using caret requirements (`"x.y.z"`), so published crates don't block downstream Cargo resolution or patch updates while `Cargo.lock` pins CI and binary builds. Keep exact `=x.y.z` pins only between sibling `crabshell-*` workspace crates.
- `frus-cosmic-text` 0.6.0 (MIT or Apache-2.0) adds variable axes across shaping and glyph caches while keeping the `cosmic_text` library name. The frozen Phase 0 spike still uses upstream cosmic-text 0.19.
- Add a crate only when it saves more than about 200 lines or implements a protocol or file format. Add it to the table above first.
- `nix` 0.31.3 (MIT), with only its `user` feature, looks users up by uid through NSS with a safe `getpwuid_r`, and is the version calloop already uses. `wayland-server` (MIT) builds the fake compositor the wayland and `crabshell` tests run against, and is a dev-dependency only.
- Rust crates must be MIT, Apache-2.0, BSD, ISC, Zlib or Unicode licensed. `cargo deny check licenses advisories` enforces this with `deny.toml`, in CI on pushes to `main` and on pull requests, and fails on a security advisory against any dependency unless `deny.toml` ignores it with a reason.
- HTTP goes through the system's `curl`, not a TLS crate: rustls with ring and native certificates would add crates and resident memory to the counter example, and curl reads the system's certificates and proxy settings. Locale names come from glibc's `locale`, since `pure-rust-locales` kept a measurable amount of data resident.
- `audio`, `dbus`, `pam`, `svg`, `webp`, `gif` and `jpeg` are Cargo features of `crabshell`, all on by default. A config that turns `default-features` off builds without the ones it doesn't name.
- System C libraries (libpulse, fontconfig, libxkbcommon, libpam) are linked dynamically, libpulse only with `audio` and libpam only with `pam`. sctk speaks the Wayland protocol in pure Rust, so libwayland-client isn't linked.
- Use edition 2024 on the latest stable toolchain. No nightly features. Only `fuzz/` builds with nightly, for its sanitizer.

## Performance targets

For a new comparison, run the same workload on the same machine and output. If the bar shows workspaces, use Quickshell's `Quickshell.I3` module and check its Sway connection. The 1.4 static-bar comparison and the counter and service bar rows below were measured on the same GitHub CI runner.

| Metric                                          | Target                                                     | Measured                                               | How to measure                                                      |
| ----------------------------------------------- | ---------------------------------------------------------- | ------------------------------------------------------ | ------------------------------------------------------------------- |
| Idle memory (RSS), v0.1 bar on one 1080p output | 30 MB or less, and at most a quarter of Quickshell's       | 21.3 MiB for the service bar, 18.8 MiB for the counter | `ps -o rss= -p <pid>` after 60 s idle                               |
| Idle wakeups                                    | 1 per minute with a minute clock and nothing else changing | The bar wakes at the minute boundary only. Counter: 0  | `perf stat -e 'syscalls:sys_exit_epoll_wait' -p <pid> -- sleep 300` |
| Startup to first frame                          | 100 ms or less                                             | 15.8 ms for the counter, counted from the first start  | The shell logs the time from `main` to its first committed buffer   |
| Workspace switch to screen                      | Within one frame, 16 ms at 60 Hz                           | Median 0.4 ms                                          | The shell logs the time from the IPC event to the commit            |
| Rebuild after a one-line edit                   | 10 s or less                                               | 1.0 s                                                  | The supervisor logs each build's duration                           |
| Time a reload leaves the screen without a bar   | 200 ms or less                                             | None: 115 screenshots through a reload all show it     | The CLI's exit check screenshots the private Sway through a reload  |
| Back after `kill -9`                            | 2 s or less                                                | 1.015 s                                                | `crates/crabshell-cli/tests/exit_check.rs`                          |
| Supervisor RSS with the shell up                | No target                                                  | 5.5 MiB                                                | `ps -o rss= -p <pid>`                                               |

Measured on 2026-12-24 and 2026-12-25 with 1.4 release builds on headless Sway, on GitHub's CI runner. The last four rows are from the supervisor exit check. On the same CI runner drawing the identical static text bar (3 interleaved runs each, 1920×1080 at scale 1), Crabshell 1.4 used a median 18.7 MiB RSS (15.6 MiB PSS, 15.9 ms first frame, 0 idle wakeups), against 61.9 MiB RSS (55.3 MiB PSS, 54.0 ms first frame, 0 idle wakeups) for Quickshell 0.3.2 on Qt's software backend, or 184.9 MiB RSS (177.9 MiB PSS, 130.0 ms) on default OpenGL over llvmpipe. The counter's memory depends on the machine too, so compare runs from one machine: on the Ryzen 5 7535U laptop that took the earlier figures it used 21.2 MiB at 1.4 (20.6 MiB at 0.16, 20.0 MiB at 0.15, 19.7 MiB at 0.12, 19.8 MiB at 0.11.1, 19.7 MiB at 0.9.5, 19.5 MiB at 0.8.2, 18.0 MiB at 0.7 before reading whether a screen reader is on; the 1.4 service bar used 23.8 MiB and the dashboard 32.0 MiB there). The memory, wakeup, first-frame and workspace-switch rows come from `measure_the_counter_bar` on one 1920×1080 output at scale 1. The exit check uses the template bar under `crabshell run`. At the original Phase 0 go/no-go check on hardware OpenGL, the static text bar used 13.2 MiB in the spike and 125.2 MiB in Quickshell 0.3.2 ([archived Phase 0 results](https://github.com/w0x7y/crabshell/blob/v0.16.3/spike/RESULTS.md#quickshell-baseline)).

This table holds the latest numbers. A change that moves one updates its row; older runs are in git history.

## Phases

Seven phases to v0.1, then the phases in "Beyond v0.1". A phase is done only when its exit check passes. Phase 0 is a go/no-go gate for the whole project.

1. **Phase 0, spike.** A static text bar on Sway built from one layer-shell surface, one shm buffer, tiny-skia, and cosmic-text with fontconfig loading. Also prove one zbus call runs on calloop's executor.
   - Exit: the bar shows in a headless Sway screenshot and on your real session. RSS and first-frame time are recorded in Performance targets, next to a measured Quickshell baseline.
   - Gate: if RSS isn't clearly below Quickshell's, stop and rethink before Phase 1.
2. **Phase 1, reactive core.** `crabshell-reactive` as specified above.
   - Exit: every required reactive-core test passes.
3. **Phase 2, widgets, layout and rendering.** Every widget except `PopupWindow`, `Menu` and `Tray`, plus styles, damage tracking, fractional scale, pointer input, and `per_output` with hotplug.
   - Exit: an example bar with a counter button matches golden screenshots on headless Sway at scales 1, 1.5 and 2. With no clock, idle wakeups are zero. `swaymsg output HEADLESS-2 unplug` drops that output's window, and the arena's slot count returns to where it started.
4. **Phase 3, clock, workspaces and audio.**
   - Exit: a workspace switch repaints within one frame, per the log. Scrolling changes the volume, and `pactl get-sink-volume @DEFAULT_SINK@` agrees. After a suspend and resume, the clock is right within 1 s. You check that last one by hand.
5. **Phase 4, tray and popups.** Watcher, host, DBusMenu, `PopupWindow`, `Menu` and `Tray`.
   - Exit: tests with a fake tray item pass on a private `dbus-daemon`. By hand, `nm-applet --indicator`, `blueman-applet`, KeePassXC and one Electron app such as Discord all show icons, their menus open, clicks reach the app, and all of them survive a reload.
6. **Phase 5, CLI and reload.** `init`, `run`, `check`, the watcher, `cx.session_state`, crash restarts and `last-good`.
   - Exit: a scripted test checks four cases. A syntax error leaves the old shell running and sends a notification. Fixing it brings up the new shell within build time plus 200 ms. After `kill -9` the shell is back within 2 s. A config that panics at startup three times falls back to `last-good`.
7. **Phase 6, the v0.1 release.** Template, README, API docs on docs.rs, published crates, and measured numbers in the performance table.
   - Exit: on a clean user account, you go from `cargo install crabshell-cli` to a running bar in under 15 minutes by following the README.

### Beyond v0.1

The phases after v0.1 worked toward porting full Quickshell desktops. Phases 7 to 13 used Quickshell 0.3.2's public module documentation. Phases 14 to 19 added features that configs use from Qt itself. Every phase keeps the four rules: lighter than Quickshell, idle means asleep, a config is plain Rust, and one bad binding never takes the shell down.

| Phase | Area                             | What it brings                                                                                                                  |
| ----- | -------------------------------- | ------------------------------------------------------------------------------------------------------------------------------- |
| 7     | Windows and input                | Floating windows, layer-shell options, input masks, keyboard and text input, scrolling lists, images and clipping               |
| 8     | Animation and effects            | Animations that run only while something moves, gradients, shadows and the compositor's blur                                    |
| 9     | Desktop services                 | Notifications, media players, audio nodes, battery and power profiles, Bluetooth, networking, idle monitor and inhibitor        |
| 10    | Launchers and system integration | Desktop entries, processes, files and sockets, IPC handlers, color quantizing, screencopy views and toplevel management         |
| 11    | Lock screen, greeter and polkit  | Session lock surfaces, PAM, a greetd greeter and a polkit agent                                                                 |
| 12    | More compositors                 | Hyprland's IPC and protocols, i3 outputs and events, `ext-workspace-v1`, global shortcuts and the shortcut inhibitor            |
| 13    | Parity check                     | Every Quickshell 0.3.2 type compared, each gap closed or written down with a reason                                             |
| 14    | Time and motion                  | Timers, delays and loops, more easing curves, springs, a per-frame signal, exit transitions, and translate, scale and rotate    |
| 15    | Layout, pointer and views        | Flex and grid layout, `visible` and `enabled`, drag, long press, cursors, a slider, kinetic scrolling, scroll bars, grid views  |
| 16    | Drawing and effects              | A canvas, sweep gradients, per-corner radii, image filters, masks, content shadows, GIFs and wallpaper transitions              |
| 17    | Text                             | Text styles, spans with notification markup and links, measuring, bundled fonts, selection and a multi-line editor              |
| 18    | System and outside data          | HTTP and cover art, folder views, the clipboard, logind, brightness, system stats, niri's IPC, icon fallbacks, locale and sound |
| 19    | Parity remainder                 | Native PipeWire's link graph, `NMSettings` write and the Wi-Fi scanner, a screen reader, reload without the blink and on demand |

### Phases 14 to 19: what configs take from Qt

Phase 13 matched Quickshell's own types, but most of what a Quickshell config draws and animates comes from Qt. On 2026-11-15 a survey counted what five public configs use: caelestia's shell, end-4's illogical-impulse, noctalia-shell 4.7.7, DankMaterialShell and the maintainer's rime, read from their QML and Qt's and Quickshell's public docs. Phases 14 to 19 bring what they use, most used first. A timer, a loop or a kinetic scroll is in the event loop only while it runs and gets an idle test, and every new callback runs inside `catch_unwind`.

Phases 14 to 19 are built; see Writing a config. With Phase 19's PipeWire link types, every Quickshell 0.3.2 type has a Crabshell counterpart.

Left out, with the reason:

- In-process video libraries (`MediaPlayer`, `VideoOutput`). Linking ffmpeg or GStreamer pulls LGPL C libraries disallowed by the permissive license policy. Out-of-process `Video` (via an external `ffmpeg` subprocess, like `curl` for HTTP) covers video playback inside cards, lock screens and previews, while `mpvpaper` covers full-screen desktop video wallpapers. `Wallpaper` shows still pictures and GIFs.
- A separate render or animation thread. It would break the single-threaded `Rc`/`RefCell` model, and `--features gpu` already renders a 1080p picker slide in 1 to 5 ms. Since 0.16 only opening the GPU device runs on a helper thread; drawing stays on the loop.
- What a Rust config already has. `States` and `PropertyChanges` are an enum and a `match`. `Qt.callLater` is the coalescing each flush does. `ListModel`, `DelegateModel` and `ObjectModel` are a signal holding a `Vec`. `layer.enabled` is what opacity and clipping already do. `Qt.labs.settings` is `cx.saved_state`. `WebSocket`, `qsTr`, `Qt.md5` and `StandardPaths` are crates and std. `Qt.openUrlExternally` is `xdg-open` through `exec_detached`. Controls' `Switch`, `CheckBox`, `ComboBox`, `TabBar` and `StackView` are a `Button`, `PopupWindow`, `Menu` or `children_keyed` with styles.

### Still open

Upstream reports, with their drafts, are tracked in [issue #3](https://github.com/w0x7y/crabshell/issues/3). All desktop hand checks (greetd on a real VT, peak meters on real PulseAudio, niri, PipeWire camera in `screencasts()`, and Phase 6's clean-account install) passed on 2026-12-02.

- Phase 18 limit: Russian and Polish `%B` names are the in-date form.
- nonstick 0.1.2 frees its own copy of a PAM answer without zeroing it, and no `pam_setcred` runs, so Kerberos tickets aren't refreshed on unlock. Crabshell's crates forbid the `unsafe` a fix of their own would need, so both wait on nonstick.
- A config-local PAM directory, as Quickshell's `PamContext.configDirectory`, waits on nonstick too: it has no `pam_start_confdir`, and the crates forbid the `unsafe` a call of their own would need. A lock screen's own PAM stack goes in `/etc/pam.d`.
- On the default CPU backend, an animated full-screen mask region costs about 7 ms a frame at scale 2 (13.2 ms on a Ryzen 5 7535U), and a 1080p `WallPicker` slide or bloom repaints the whole window in about 26 ms (Core i9-12900KF). Opting into `--features gpu` and giving the picker's window `.renderer(RenderBackend::Gpu)` cuts the 1080p `WallPicker` to 1.0 ms on an RTX 3080 Ti and 4.8 ms on an AMD integrated GPU (2.8 and 11.5 ms at 4K 2×).
- The text shaper still needs Crabshell's leading-space fix on elided lines and still uses `fontdb 0.23` with unmaintained `ttf-parser 0.25.1` (`RUSTSEC-2026-0192`). Upstream cosmic-text fixed these on `main` through PR #535 and `fontdb 0.24`.
- Settled limits: wlr window views pair by app id and title. Hyprland 0.57 gives exact capture IDs and window geometry through IPC. Wayland doesn't give clients output-relative positions for their own windows. Hyprland 0.42 and later are supported. The dashboard uses 37.0 MiB with a 1080p wallpaper, which takes about 16 MiB with its window buffer. The 30 MB cap applies to the still-bar benchmark.
- Output captures include the shell itself. The compositor can blur what is behind a panel, but it cannot give `ShaderEffect` a live texture of the layers under it. The GPU backend still presents through `wl_shm`. A direct buffer path needs safe GPU ownership transfer to the compositor as well as export and synchronization.
- Crabshell has no wrapper widgets, since a `Stack` or `Button` with a padded style covers `WrapperItem`, `WrapperRectangle` and `WrapperMouseArea`, and `Style::clip` covers `ClippingRectangle`.

### Releases

Breaking changes and fixes for 0.9 onward live in [CHANGELOG.md](../CHANGELOG.md).

## Rules for AI agents

They live in [AGENTS.md](../AGENTS.md), with the commands that test a change.

## Risks and open questions

The biggest risk is the reload loop. A rebuild per edit, 1.0 s for a one-line change, is the price of compiled configs, still slower than Quickshell's QML reload. The second is the size of the goal: Quickshell exposes about 240 QML types, so full parity is many phases past v0.1.

| Risk                                      | Why it matters                                                              | Mitigation                                                                                                                                                                                                       |
| ----------------------------------------- | --------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Reload misses the goal                    | A rebuild per edit, against Quickshell's QML reload                         | Fast dev profile that the CLI sets, a small config crate (1.0 s rebuild), Phase 19's overlap removes the blink, and JSON themes via `cx.json_file` + `Color` serde + `Font::named` reload live with zero rebuild |
| You review Rust you can't fully judge yet | Bugs in the reactive core or event loop hide well                           | Small changes, required tests, headless Sway screenshots, and plain-language explanations from agents                                                                                                            |
| Tray apps bend the spec                   | Electron, Qt and Ayatana apps each implement StatusNotifierItem differently | Tested in Phase 4 against fake and real Electron, Qt and Ayatana apps                                                                                                                                            |
| Text looks worse than Qt's                | Grayscale antialiasing by default                                           | Compared side by side in Phase 0; LCD subpixel text is opt-in through `cx.set_subpixel_order`                                                                                                                    |
| Font loading slows startup                | Scanning every system font can blow the 100 ms target                       | Load only the files fontconfig matches                                                                                                                                                                           |
| Sway-first shrinks the audience           | Most Quickshell users run Hyprland or niri                                  | Hyprland came in Phase 12, niri's IPC in Phase 18                                                                                                                                                                |
| Configs need a Rust toolchain             | A higher entry bar and a slow first build                                   | Template and README, with the full first run timed in Phase 6                                                                                                                                                    |
| Accessibility                             | Screen readers need to read the shell                                       | An in-house AT-SPI server, added in Phase 19                                                                                                                                                                     |

Settled architectural choices (originally open questions):

- [x] Project name: Crabshell.
- [x] Which other wlroots compositors to test: Sway (SwayFX included) and labwc; river and Wayfire go untested and are reached through the same protocols.
- [x] Should a reload start the new shell before stopping the old one, to remove the blink? Yes; built in Phase 19.
- [x] Stay on libpulse or switch to native PipeWire? libpulse stays for volume, sinks and meters; native PipeWire added in Phase 19 for the link graph and screencast nodes.
- [x] When to add Hyprland and niri: Hyprland came in Phase 12, and niri's IPC in Phase 18.
- [x] Should the shell exit with 1 when the root closure passed to `run` panics for every output at startup? Yes, so the supervisor falls back to `last-good`.
- [x] Install cargo-deny and add a deny.toml: done, and CI runs it.

## Sources

- [Quickshell source](https://github.com/quickshell-mirror/quickshell) at commit `9b0f339` from 2026-10-21, counted locally. About 62k lines of C++ exposing 241 QML types, licensed LGPL-3.0.
- [Quickshell 0.3.2's type list](https://quickshell.org/docs/v0.3.2/types), from its public docs, read on 2026-11-13 for "Beyond v0.1".
- Everything else comes from memory and wasn't checked against current docs: crate names and APIs, protocol versions, Sway commands and toolchain behavior. Pinned versions are in the repo's Cargo.toml.
