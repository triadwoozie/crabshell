---
name: port-quickshell-to-crabshell
description: Port a Quickshell or Qt/QML desktop shell config to Crabshell. Use when migrating .qml shell configs, bars, popups, launchers, or lock screens to a Crabshell Rust crate.
---

# Port from Quickshell to Crabshell

Port an existing Quickshell / Qt QML config into an idiomatic Crabshell Rust crate, verify it visually and at idle, and finish with a short before/after report.

## Operating rules

- **Ask instead of guessing.** When anything is unclear or blocked (compositor target, ambiguous QML/JS behavior, missing custom scripts or assets, whether to keep a live JSON theme vs static Rust styles, or how to handle an unsupported Qt feature), stop and ask the user before inventing behavior.
- **No blind translation.** Replace QML `Process` shell-scraping and `Timer` polling with native Crabshell `cx.*` services wherever one exists. Idle must stay asleep.
- **Keep docs as the source of truth.** Read [references/mapping.md](references/mapping.md) before mapping widgets, windows, or services. Read [references/patterns.md](references/patterns.md) when converting Qt anchors, `Repeater`/`ListView`, `Loader`/`LazyLoader`, `IpcHandler`, `Process`, or `QtObject` themes. Check `https://w0x7y.dev/crabshell/docs/` (or `docs/site/docs/` if inside the Crabshell repo) for exact method signatures.

## Procedure

### 1. Capture the "before" state and inventory the QML config

1. Ask the user for the path to their Quickshell/Qt config directory, their target compositor (Sway, Hyprland, niri, labwc, or other), and a **before screenshot** of their current Qt/QML shell (bar, plus any popups/launchers they want matched). If their shell is currently running and they approve capturing it directly, save it (for example with `grim` to a scratch path) so you can compare against it at the end.
2. Inspect the compositor config, includes, startup commands and layer rules. Record which program draws the wallpaper and handles shortcuts. Keep a way to restore the current shell. On stock niri, follow [the Overview checks](references/patterns.md#niri-overview).
   Record the last working revision and the first failing revision if a port already exists. Compare only the relevant config, startup and dependency changes. Keep private paths, titles and assets out of public reports. Separate behaviors that reproduce on stock releases from any local compositor extensions.
3. Read the entry file (usually `shell.qml`) and every imported `.qml` / `.js` / theme file.
4. Produce a short inventory before writing Rust:
   - **Windows and layers:** bars, docks, popovers/drawers, launchers, OSDs, notification popups, lock screen, greeter, floating dialogs.
   - **Services and data sources:** compositor workspaces/windows, audio/PipeWire, tray, notifications, MPRIS, network, Bluetooth, battery/power, brightness, weather, system stats, clipboard, files/folders, `Process` commands, Unix sockets, HTTP calls.
   - **Theme and motion:** colors, fonts, spacing, radii, shadows, blur, animations, and any custom shaders (GLSL -> WGSL).
   - **IPC and keybinds:** every `IpcHandler` target/function and global shortcut.
   - **Compositor dependencies:** record the namespace, layer, output, exclusive zone and input behavior per surface. Identify who draws the wallpaper and who supplies blur. List features that require the exact compositor build to test.
   - **Gaps and questions:** list anything missing in Crabshell or ambiguous in the QML config. Ask the user to confirm how to handle every ambiguity or blocker before coding.

**Done when:** Every `.qml` file is accounted for, the user has answered any open questions, and you have (or asked for) a before screenshot.

### 2. Plan the Crabshell crate shape

Decide these upfront with the user when non-obvious:

- **Theme format:** static `const Style` values in `src/theme.rs`, or a live JSON file via `cx.json_file` + `Color` serde + `Font::named` if the user swaps themes without rebuilding.
- **Renderer:** default CPU renderer (~20 MiB idle) for everything possible; opt into `features = ["gpu"]` only on specific windows that need `ShaderEffect`, heavy full-screen masks, or `WallPicker` (keep bars on CPU unless they run a shader).
- **Module layout:** split `src/` cleanly by feature (for example `src/theme.rs`, `src/bar.rs`, `src/launcher.rs`, `src/osd.rs`, `src/lock.rs`) rather than dumping everything into `src/main.rs`.
- **Native replacements:** note which `Process` / `Timer` blocks are replaced by `cx.sway()`, `cx.hyprland()`, `cx.niri()`, `cx.audio()`, `cx.tray()`, `cx.upower()`, `cx.network()`, `cx.bluetooth()`, `cx.mpris()`, `cx.notifications()`, `cx.brightness()`, `cx.system_stats()`, `cx.weather()`, `cx.clipboard()`, `cx.desktop_entries()`, or `cx.file_view()`.

**Done when:** Target crate path, module list, theme strategy, and renderer choice are settled.

### 3. Scaffold and port incrementally

1. Choose a fresh absolute XDG config directory for the port. Keep the directory the same for `init` and every `check`. Choose one template and use the matching [workspace example](https://w0x7y.dev/crabshell/docs/first-bar.html#workspaces). In the HTML, read the `data-compositor` block for that template. Shared snippets apply to all three.

   | Compositor | Template   | Workspace key and focus target                 |
   | ---------- | ---------- | ---------------------------------------------- |
   | Sway       | `sway`     | Key by ID and focus by name                    |
   | niri       | `niri`     | Key and focus by ID, display the index or name |
   | Hyprland   | `hyprland` | Key by name and focus by number or `name:…`    |

   Use `minimal` on other layer-shell compositors. Set `template` to the chosen value before running these commands.

   ```sh
   port_config="$HOME/crabshell-port"
   XDG_CONFIG_HOME="$port_config" crabshell init --template "${template:?choose a template first}"
   XDG_CONFIG_HOME="$port_config" crabshell check
   ```

   For output, workspace or focus problems, first run the [workspace diagnostic](references/workspace-probe.rs) in its own scratch config. Follow the [three compositor checks](references/patterns.md#workspace-probe). Keep a copy of the port unchanged while isolating the failure.

   Edit the crate at `"$port_config/crabshell"`. `init` requires a new destination. Add `--path` followed by a Crabshell checkout path to build against that checkout.

2. If the compositor depends on a shell surface, prove that surface works in isolation first. Write down how to restore the working shell if the new surface fails. For other components use this order, running `XDG_CONFIG_HOME="$port_config" crabshell check` after each unit:
   1. Theme tokens and shared styles (`src/theme.rs`).
   2. Primary bar (`cx.per_output(...)` + `PanelWindow`).
   3. Popovers, drawers, and launcher (`cx.popover`, `cx.popover_group`, `cx.ipc_toggle`, `cx.lazy_window`).
   4. OSDs, notifications, lock screen, or greeter (`cx.session_lock`, `cx.pam`, `cx.greetd`, `cx.polkit_agent`).
3. Keep Crabshell's invariants intact while porting:
   - Use `Signal` (`Copy` handle) and reactive closures; never rebuild whole widget subtrees when a single property changes.
   - Use `children_keyed` for dynamic lists (and `ListView` / `GridView` for long scrollable lists).
   - Wrap panel-only polls (`cx.system_stats`, `cx.interval`, `cx.process`) inside `cx.popover`, `cx.lazy_window`, or `.child_when(...)` so nothing ticks while closed.
   - Start with the [component checklist](https://w0x7y.dev/crabshell/docs/from-quickshell.html#components). Verify one interaction before adding motion. Test open, close during the transition, reopen and finally idle.
   - Record each workaround and its cost. If a simple interaction needs polling, a screenshot command, parsing compositor output or a copied helper, look for a native binding first. Ask before accepting the tradeoff and describe the smallest missing API.

**Done when:** `crabshell check` passes cleanly and every planned window/module is implemented.

### 4. Capture the "after" screenshots and measure idle cost

1. Install the [headless preview requirements](https://w0x7y.dev/crabshell/docs/cli.html#preview) and choose an IPC handler the config exposes. Render screenshots by passing the port's directory to `crabshell preview`. For example, a config with `cx.ipc_toggle("launcher", open)` supports the following command.

   ```sh
   crabshell preview "$port_config/crabshell" --size 1920x1080 \
     --output after-bar.png --ipc launcher open
   ```

   Pass one `--ipc` per panel you want to capture. The command saves `after-bar.png` and then `after-bar-1.png` for the first call. Preview runs in a private headless Sway or labwc session without live audio or the system bus. Preview only trusted configs. They run with your user permissions and can write to your home directory.

2. Treat a headless preview as a layout check. With permission, test compositor-specific behavior separately on the target build, including the recovery path. Report untested behavior explicitly.
3. Inspect the saved PNGs against the before screenshot and fix visual mismatches (alignment, padding, font size, colors, spacing, clipping).
4. Run `crabshell measure "$port_config/crabshell"` to check first-frame latency, resident memory and idle wakeups. Fix unexpected wakeups from timers or polls.
5. Leave the active config alone by default. Activate the port only if the user requests it and the checks pass. Follow the [config switching procedure](https://w0x7y.dev/crabshell/docs/cli.html#use) with `crabshell use "$port_config/crabshell"` in the normal session environment. This backs up and replaces the active files and can reload a running shell. Get permission before testing in the live session or capturing a live screenshot. List any unverified features in the report.

**Done when:** After screenshots match the user's layout/styling as closely as possible (or gaps are noted) and `crabshell measure` shows no stray idle wakeups.

### 5. Deliver the final porting report

Keep the final reply short and concrete, covering these five items:

1. **Before (Qt/QML) vs After (Crabshell) photos:** show or link the before and after screenshot paths (note any preview-environment differences such as empty D-Bus/audio in headless preview).
2. **What ported and where it lives:** crate path, module breakdown, and any `crabshell measure` numbers (first frame, idle wakeups, RSS).
3. **Compositor setup needed:** exact lines the user must add for `crabshell ipc` keybinds, Hyprland `no_anim` layer rule, or `crabshell setup lock` / `crabshell setup greeter`.
4. **Missing features and blockers:** every QML/Qt feature, widget, service, shader, or compositor behavior that Crabshell could not reproduce or required a workaround for, stated plainly.
5. **Issue suggestion:** if any missing features or blockers came up, explicitly suggest opening an issue at `https://github.com/w0x7y/crabshell/issues/new` with a minimal sanitized reproducer, stock compositor and Crabshell versions, output sizes and scales, expected and actual behavior, and the last working version if known. Include a screenshot only with permission.
