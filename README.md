<p align="center"><img src="docs/site/logo.svg" width="350" alt="the crabshell logo, a pixel hermit crab out of its shell"></p>

# crabshell

a rust replacement for quickshell for sway, hyprland, niri and other wlroots compositors. your whole desktop shell is a rust crate. see the [docs overview](https://w0x7y.dev/crabshell/docs/).

in [crabshell 1.4 measurements](docs/design.md#performance-targets) on headless sway (one 1080p output, cpu renderer), the same static text bar used 18.7 MiB of ram and 15.9 ms to first frame in crabshell, compared with 61.9 MiB and 54.0 ms in quickshell 0.3.2 on qt's software backend (184.9 MiB on opengl over llvmpipe). the sway bar with workspaces, tray, volume and clock used 21.3 MiB, drew its first frame in 20.0 ms and woke only for its minute clock.

### ai disclosure

ai agents write the code, tests and most of the docs. other agents review each step against [docs/design.md](docs/design.md). a person sets the direction, makes the design calls, reads the reviews and checks the results on a real desktop.

---

### get started

needs rust 1.99+, linux 5.3+, a layer-shell compositor, `pkg-config` and dev libraries for fontconfig, libpulse, libxkbcommon and libpam. see [install and run](https://w0x7y.dev/crabshell/docs/install.html#install) for setup and alternate packages.

install the cli with `cargo install --locked crabshell-cli`, then choose one starter.

| compositor                    | create the config                    |
| ----------------------------- | ------------------------------------ |
| sway                          | `crabshell init --template sway`     |
| niri                          | `crabshell init --template niri`     |
| hyprland                      | `crabshell init --template hyprland` |
| other layer-shell compositors | `crabshell init --template minimal`  |

stop your current bar before running the new one. the [first bar guide](https://w0x7y.dev/crabshell/docs/first-bar.html) and [examples](https://w0x7y.dev/crabshell/docs/examples.html) let you switch compositor instructions.

```sh
crabshell run
```

the first build can take a few minutes. when it finishes, a bar appears at the top of each monitor.

saving `~/.config/crabshell/src/main.rs` rebuilds and swaps the shell. a one-line edit to the template took about a second in the [reload benchmark](docs/design.md#performance-targets), and switching back to a recently built config with `crabshell use` reuses the cached binary in under a second. a failed build leaves the old shell running. see [what run does](https://w0x7y.dev/crabshell/docs/cli.html#run) for reloads and crash recovery.

> [!WARNING]
> **updating crabshell?**
>
> the cli and the library your config uses have separate updates. follow [the update guide](https://w0x7y.dev/crabshell/docs/install.html#update) for both.

### base desktops

seven complete hyprland shells live in [desktops/](desktops/). minimal and rime also support sway. on niri, preview a preset and port the parts you want into the niri template.

~ [rime](desktops/rime/) - frosted-glass top islands, dark and light themes, wallpaper picker, launcher, control center and lock screen (cpu, gpu for the picker)

![rime on hyprland, showing its floating top bar and dashboard](docs/site/img/desktop-rime.jpg)

~ [caelestia-ink](desktops/caelestia-ink/) - warm paper theme, vertical left bar, stacked clock and hot screen edges (cpu at rest, gpu for the active drawers and tray menu)

![caelestia-ink with a cream frame, stacked clock and open dashboard drawer](docs/site/img/desktop-caelestia-ink.jpg)

~ [glyph-dots](desktops/glyph-dots/) - monochrome dot-matrix bar, sliding dashboard and a-z launcher (cpu)

![glyph-dots with a monochrome top bar and open dot-matrix dashboard](docs/site/img/desktop-glyph-dots.jpg)

~ [minimal](desktops/minimal/) - flat text-only top bar and panels, square corners, dark and light themes, no motion (cpu)

![minimal with a thin text bar and open control center](docs/site/img/desktop-minimal.jpg)

~ [notch-island](desktops/notch-island/) - dynamic top-center notch with lazy panes and live alt+tab previews (cpu)

![notch-island with the top-center notch expanded to show the calendar](docs/site/img/desktop-notch-island.jpg)

~ [retroism-95](desktops/retroism-95/) - 90s beveled taskbar, start menu, floating dialogs and four color schemes (cpu)

![retroism-95 with a silver taskbar, pixel lake wallpaper and open start menu](docs/site/img/desktop-retroism-95.jpg)

~ [zenities-pixel](desktops/zenities-pixel/) - pixel-art bar and panels with 7x7 hand-drawn icons (cpu)

![zenities-pixel with a pixel-art top bar and open control center](docs/site/img/desktop-zenities-pixel.jpg)

preview, switch to or restore a base desktop with [the desktop guide](https://w0x7y.dev/crabshell/docs/desktops.html). see the [shared keybinds](desktops/README.md#shared-keybinds) for hyprland.

### a config

```rust
use crabshell::prelude::*;

fn main() {
  crabshell::run(|cx| cx.per_output(bar));
}

fn bar(cx: &Cx, output: &Output) -> PanelWindow {
  let count = cx.signal(0_u32);
  PanelWindow::new(output)
    .anchors(Edge::Top | Edge::Left | Edge::Right)
    .height(30)
    .child(
      Row::new()
        .padding(4, 8)
        .child(
          Button::new(Text::new(move || format!("clicked {} times", count.get())))
            .on_click(move |_| count.update(|n| *n += 1)),
        )
        .child(Spacer::new())
        .child(Text::new(output.name())),
    )
}
```

widget properties take values or closures, with a `Signal` for properties the widget writes back to, such as the text in `TextInput`. a change can also move neighboring widgets during layout. see [bindings and repainting](https://w0x7y.dev/crabshell/docs/reactivity.html#bindings) and [examples](https://w0x7y.dev/crabshell/docs/examples.html).

### what it has

~ bars, docks, launchers, popups, floating windows, hot edges, popovers, rounded screen corners, lock screens and greetd greeters\
~ sway, hyprland (lua and hyprlang), niri and `ext-workspace-v1` workspaces, toplevels and live window captures where the compositor supports them\
~ tray, audio and pipewire graph, audio spectrum, notifications, network, bluetooth, battery, mpris, clipboard, polkit, system stats, weather, http and screen reader support\
~ gradients, shadows, masks, canvas, image filters, custom wgsl shaders, spring and keyframe animations, wallpaper crossfades and live json themes\
~ ~20 MiB cpu renderer by default, plus an opt-in gpu backend (`--features gpu`) per window

### reclaim build space

cargo keeps builds, test binaries and incremental compiler data in `target/` by default. each worktree can have its own copy. run `du -sh target` from the repo root to check its size. if you configured a different target directory, check that path instead.

stop any builds using the directory. run `cargo clean --dry-run --verbose` to preview the files, then [`cargo clean`](https://doc.rust-lang.org/cargo/commands/cargo-clean.html) to remove them or `cargo clean --release` for release builds only. cleaning a shared target directory affects every checkout that uses it. cargo rebuilds what it needs next time.

to get a weekly warning without deleting anything, run this from the repo root in a scheduled job. it prints the size and path at 20 GiB or more. if you set the path in cargo's config file, set `dir` to that path here too.

```sh
dir=${CARGO_TARGET_DIR:-target}
if [ -d "$dir" ]; then
  du -sh --threshold=20G -- "$dir" >&2
fi
```

### more

~ [docs](https://w0x7y.dev/crabshell/docs/) - full guides and api reference\
~ [porting from quickshell](https://w0x7y.dev/crabshell/docs/from-quickshell.html) - mapping guide and [agent skill](skills/port-quickshell-to-crabshell/) (`npx skills add w0x7y/crabshell`)\
~ [performance](https://w0x7y.dev/crabshell/docs/performance.html) and [known limits](https://w0x7y.dev/crabshell/docs/limits.html) - memory/cpu costs and compositor caveats\
~ [CHANGELOG.md](CHANGELOG.md) - breaking changes and fixes between releases\
~ [docs/design.md](docs/design.md) - architecture decisions and per-crate rules in [docs/crates/](docs/crates/)\
~ [AGENTS.md](AGENTS.md) - running tests, headless suites and formatting

report bugs or propose features in [github issues](https://github.com/w0x7y/crabshell/issues/new/choose). send security reports through [the private reporting form](SECURITY.md#reporting-a-vulnerability). pull requests are welcome. see [the repository instructions](AGENTS.md) before making changes.

_license: [mit](./LICENSE-MIT) or [apache-2.0](./LICENSE-APACHE), your choice_
