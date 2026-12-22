# Crabshell

Crabshell is a full Rust replacement for Quickshell: every feature Quickshell has, Crabshell gets. A user's whole desktop shell is a Rust crate. The first milestone, v0.1, is a bar for Sway and other wlroots compositors, a checkpoint that proves the approach; the design doc's "Beyond v0.1" phases bring the rest, from notifications and lock screens to Hyprland. Don't design anything as if a bar were the whole scope.

The spec is the design doc, [docs/design.md](docs/design.md). Before changing a crate, read the doc's Overview, "Writing a config", that crate's section, and its settled rules in `docs/crates/<crate>.md` (except `crabshell-reactive`, whose rules stay in `docs/design.md`). When the doc and the code disagree, stop and ask.

## What we never compromise on

Review every change against all four rules before you commit it. Run each rule's check on the new code, then give one line per rule in your report: held, with the proof, or broken. A rule the change can't reach still gets a line saying why. A broken rule blocks the commit.

### 1. Lighter than Quickshell

This is the point of the project. Idle RSS stays at or under 30 MB on one 1080p output and under a quarter of Quickshell's, which used 125 MiB for the same bar. The first frame lands within 100 ms of startup.

**Check.** A change that can move memory or startup (startup code, fonts, caches, buffers, a new dependency) runs `measure_the_counter_bar` on the base commit in a second checkout and on the change. Report both runs' RSS and first frame from `target/tmp/headless/measurements.txt`.

### 2. Idle means asleep

Nothing dirty means no commit and no wakeup. A clock ticking once a minute is the only periodic wakeup a v0.1 bar gets. A timer, poll or animation that fires while nothing changes is a bug.

**Check.** Any change under `crates/` runs the `crabshell` headless suite, where `an_idle_counter_bar_wakes_nothing` counts the bar's context switches over a minute. A new wakeup source the counter bar doesn't use, such as a timer, a socket or a D-Bus match, gets its own idle test.

### 3. A config is plain Rust

A config is a normal Cargo crate that calls `crabshell::run`, using the API in the doc's "Writing a config". Keep the code and that section in sync. Every widget property takes a value or a closure, except one the widget writes back, which takes a `Signal`; signals are `Copy` handles, and `Style` is a `const` value.

**Check.** Name each public item the change adds or alters and confirm it keeps those three rules. Put the matching "Writing a config" edit in your report, or say the section still matches.

### 4. One bad binding never takes the shell down

User code (bindings, effects, event handlers, `per_output` builders, listeners) runs inside `catch_unwind`, with every `RefCell` borrow released first. A panic is logged with its widget path, such as `PanelWindow[DP-1]/Row/Button[2]/Text.text`, and the rest keeps running. A panic in the root closure passed to `run` exits with status 1. A panic in the toolkit's own Wayland or rendering code ends the process too, and the supervisor (Phase 5) will restart it.

**Check.** List every new place the toolkit calls user code. Each one needs its `catch_unwind`, no borrow held across the call, and a test that panics there and asserts the logged widget path and that the shell keeps running.

## A note from the maintainer

I'm new to Rust and review every change through agents, so make your work reviewable: one crate per task, about 500 changed lines per commit, and a plain-words reason for each Rust choice in your report (`Rc` or `Arc`, a lifetime, `Box<dyn Trait>` or generics). Build the smallest thing that fully does the job; _yagni_ beats architecture that only looks impressive. Say in the report what I must check by hand on a real screen. Don't add a widget, service or option the design doc doesn't list; propose it in your report instead.

From 1.0.0 onward, Crabshell follows SemVer: keep `1.x` releases backwards-compatible (prefer additive APIs and `#[non_exhaustive]` types). Breaking API, name, or saved-format changes require explicit maintainer sign-off and target the next major release; when approved, update every example, test, template, doc, desktop, and site page in the same commit and list the break under the release's "Breaking changes" in `CHANGELOG.md`.

- Deprecate public APIs before removing them. Keep them working through the current major version and document the replacement and migration steps.
- Check public API compatibility against the latest stable release in CI and compile existing configs against the proposed changes. Treat failures as release blockers until resolved or approved for a major release.
- Preserve config formats, saved state and IPC contracts throughout a major version. Test existing data and older clients when changing serialization, defaults, command arguments or replies. Document migration and recovery steps for approved breaking changes.

Configs show what Crabshell is missing. When you write or change a config (an example, a template, a showcase or my own) and it needs a workaround a person writing their own config wouldn't think of or would give up on, stop and ask me before going further. That covers dozens of lines for a simple effect, a timer that dodges an ordering problem, parsing another program's output, assets prepared by hand, or copying the same helper into several configs. Propose the Crabshell option or component that would replace it: the API, what it removes and the rough size. Build it only after I approve; until then, keep the workaround and mark it with a `shortcut:` comment.

Treat this file as good defaults. What I say in the conversation overrides it.

## A small glossary

- **config**: a user's crate that calls `crabshell::run`. **shell**: the binary built from it. **supervisor**: the `crabshell` CLI that builds, runs and restarts the shell (Phase 5).
- **output**: a monitor (`wl_output`), named like `DP-1`. **window**: one layer-shell surface, built from a `PanelWindow`.
- **owner**: the reactive-core scope holding signals, memos and effects. Disposing it frees everything inside.
- **phase**, **step**: the roadmap in the design doc. A step is one crate's build, review, fix and commit.

## The three ways to hurt yourself

1. **Running the installed `sway`.** SwayFX holds `cap_sys_nice` and switches itself to realtime. T3 Code passes its children a realtime CPU limit of 0, so the kernel SIGKILLs `/usr/bin/sway` about 0.1 s in. A plain copy has no file capabilities, so the headless test helper starts a copy, and the suites run straight from your shell.
2. **Touching the live session.** The desktop Sway runs the maintainer's real session. Send it nothing: no `swaymsg` without your private `SWAYSOCK`. Your shell inherits the desktop's `SWAYSOCK`, so run the headless suites under `env -u SWAYSOCK`; the helper's `Sway::start()` refuses otherwise. Leave the pointer, outputs and other processes alone, and stop only the PIDs you started.
3. **Blessing goldens to go green.** Setting `CRABSHELL_BLESS` to any value rewrites the golden PNGs in render's and crabshell's `tests/golden`. Bless only for an intended pixel change, and name each file and the reason in your report. A font mismatch is a setup problem: the goldens need Noto Sans as fontconfig's `sans-serif`, Noto Sans Italic and Bold Italic for its italic `sans-serif`, plus DejaVu Sans and DejaVu Sans Bold. DejaVu Sans must be release 2.37: Arch's `ttf-dejavu` 2.37+18 moved its underline, and `fallback_decorations` says so. There, run the render suite with `FONTCONFIG_FILE` set to a fontconfig file whose `<dir>` entries list Noto and a release DejaVu, such as `/var/lib/flatpak/runtime/org.gnome.Platform/x86_64/<version>/active/files/share/fonts/dejavu`.

## Hit every layer

The most common defect here is a change that works where you tested it and breaks the layer next door. Before calling work done, walk this list and say which entries applied:

- **Crates.** reactive → ui → render → wayland → crabshell. A ui change reaches render's painted areas and wayland's damage. A render change reaches the goldens.
- **Scales.** 1, 1.25, 1.5, 1.75 and 2. A buffer is logical × scale, rounded half away from zero.
- **Outputs.** Added, removed, re-announced under the same name, and windows the compositor closes.
- **Owners.** Everything a change creates is disposed with its owner, and `Runtime::node_count()` returns to where it started.
- **Damage.** Only the changed area repaints, a buffer that missed frames catches up, and more than half dirty repaints whole.
- **Outside data.** Icons, theme files, tray pixmaps, D-Bus replies, IPC JSON and compositor events come from other programs. Log and skip bad input, and keep to the size caps and refusals in render's settled rules.
- **Docs.** A rule settled during the work belongs in `docs/crates/<crate>.md` (or `docs/design.md` for `crabshell-reactive`).

## Verifying

- Before every commit, run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace`. When changing `crabshell-render`, `crabshell-wayland` or `crabshell`, also check `--features gpu` with clippy and tests.
- Write the test first and watch it fail. Reactive and layout logic get unit tests, drawing gets goldens, and platform behavior gets headless Sway tests.
- Prove each new test bites: break the line it guards, watch it go red, restore it, then `touch` the restored file so cargo rebuilds it.
- The Sway-backed tests in each crate's `tests/headless.rs` are `#[ignore]`, and `CRABSHELL_MEASURE=1` makes `measure_the_counter_bar` record `counter` and `bar` (`CRABSHELL_MEASURE=all` measures every example). Run them from your shell. Each test starts its own headless Sway from a copy of `sway` in a private runtime dir, with its own sockets, so nothing reaches the desktop Sway:

  ```sh
  env -u SWAYSOCK cargo test -p crabshell-wayland --test headless -- --ignored --test-threads=4
  env -u SWAYSOCK cargo test -p crabshell --test headless -- --ignored --test-threads=4
  env -u SWAYSOCK cargo test -p crabshell-services --lib sway::tests::headless -- --ignored --test-threads=1
  env -u SWAYSOCK cargo test -p crabshell-cli --test exit_check -- --ignored --nocapture
  env -u SWAYSOCK CRABSHELL_MEASURE=1 cargo test -p crabshell --test headless measure_the_counter_bar -- --ignored
  ```

  Afterwards `pgrep -a sway` shows only the desktop Sway, the oldest.

- Six parsers of outside data have a cargo-fuzz target in `fuzz/`: SVGs, images, desktop entries, PipeWire's PODs, the calculator and IPC requests. Their seeds in `fuzz/seeds` run with the normal tests: a parser must accept every `ok-*` file and refuse every `bad-*` one. After changing one of those parsers, fuzz it for a few minutes, which needs a nightly toolchain and `cargo install cargo-fuzz`. Turn an input that crashes it into a seed or a unit test:

  ```sh
  cp Cargo.lock fuzz/ && mkdir -p fuzz/corpus/svg
  cargo +nightly fuzz run svg fuzz/corpus/svg fuzz/seeds/svg -- -max_total_time=180 -timeout=10
  ```

## Formatting

Everything is indented with 2 spaces, the maintainer's editor settings. Format every file you touch before you commit:

- Rust: `cargo fmt --all`. `rustfmt.toml` sets `tab_spaces = 2`, and the 2024 edition sets the rest, import order included.
- Python: `ruff format --config indent-width=2 baseline/`.
- Markdown, YAML and the docs site's HTML, CSS and JavaScript: `prettier --tab-width 2 --write $(git ls-files '*.md' '*.yml' '*.html' '*.css' '*.js')`, which is what the maintainer's Neovim runs.
- After editing a website page, run `node docs/build-search.mjs` from the repo root. It checks links between pages and updates `docs/site/search.js`. Commit the index with the page edits because Pages publishes the checked-in file.
- TOML and QML have no formatter. Keep each file's existing indentation.

## Commits and pushes

- Commit and push to `main` when the maintainer asks. Pull requests are welcome too.
- Each commit builds and passes on its own. When you split work into several commits, check each in a clean worktree.
- Write plain imperative subjects in US English, like `Add crabshell-render with damage planning`.

## Documentation

- The design doc (`docs/design.md`) and `docs/crates/*.md` hold the decisions and settled rules; `CHANGELOG.md` holds breaking changes and fixes. Put proposed doc changes in your report, and edit `docs/design.md` or `docs/crates/*.md` only when asked.
- A code comment says why, in one line, when the code can't.
- `README.md` uses the maintainer's lowercase style. Match it when you edit.

## Plans and work artifacts

Keep plans, review proof tests and scratch files in your scratchpad or `/tmp`, outside the repo. The commit history is the record.

## How it works

Everything runs on one thread: a calloop loop dispatches ready sources, runs `runtime.flush()`, lays out and draws the dirty windows whose frame callbacks have arrived, flushes the Wayland connection and sleeps. The design doc's "Event loop" section has the details.

## Where code lives

- `crates/crabshell-reactive`: signals, memos, effects, owners and `flush`.
- `crates/crabshell-ui`: `Cx`, widgets, styles, layout, text, input, focus, scrolling, animation and timers, and the damage each change records.
- `crates/crabshell-render`: drawing on the CPU with tiny-skia (plus an optional `gpu` feature using vello on wgpu) into shm buffers, damage history, text, icons and images with the decode worker. Goldens are in `tests/golden`.
- `crates/crabshell-wayland`: the event loop and every Wayland protocol: windows, popups, buffers, scale, input, outputs, the session lock, workspaces, toplevels, the clipboard and Hyprland's protocols (generated from `protocols/hyprland`). Its headless tests and Sway helper are in `tests/`, and a fake compositor in `tests/fake`, used by `tests/protocols.rs`.
- `crates/crabshell-services`: what configs read from other programs, from Sway, Hyprland, niri, the tray, audio and PipeWire's graph to D-Bus services, logind, the screen reader's AT-SPI, HTTP and the weather through curl, system info, processes, files, folders, sockets, PAM, greetd and polkit, with a fake daemon for tests in `testing.rs`.
- `crates/crabshell`: `run`, `Shell`, `ShellExt`, the prelude and the examples. Its headless tests, goldens and exit-code tests are in `tests/`.
- `crates/crabshell-cli`: the `crabshell` command (`init`, `check`, `ipc`, `use`, `preview`, and `run` with the supervisor) and the compositor config templates in `template/`, whose default (`sway`) must match the design doc's "Writing a config".
- `fuzz/`: cargo-fuzz targets for six parsers of outside data, outside the workspace, with their seeds. Each calls a function in its crate's `src/fuzz.rs`, which is built only for tests and under `cfg(fuzzing)`.
- `baseline/`: the Quickshell bar Crabshell was measured against in Phase 0, and `baseline/harness.py`, which measured it.

## Taste

- Every crate root except `crabshell-render` has `#![forbid(unsafe_code)]`, a new crate's too, and tests and examples stay free of `unsafe`. If a task seems to need it, stop and explain why. The two accepted exceptions:
  1. The Hyprland protocol bindings `wayland-scanner` generates in `crabshell-wayland` hold `unsafe` that the lint doesn't see, as `wayland-protocols`' own do.
  2. `crabshell-render` uses `#![deny(unsafe_code)]` with one scoped `#[allow(unsafe_code)]` in `crates/crabshell-render/src/trim.rs` (`trim::heap`) to call Linux glibc's `malloc_trim(0)` after `close_gpu` and idle image eviction so freed Vulkan and decoder heap arenas return to the OS. No other `unsafe` is allowed in `crabshell-render`.
- `expect` is for internal invariants, with a message naming the invariant.
- Dependencies come from the doc's crate table, declared once under `[workspace.dependencies]` with caret requirements (`"x.y.z"`) for external crates (`Cargo.lock` pins CI and binary builds) and exact `=x.y.z` pins only for sibling `crabshell-*` crates, and licensed MIT, Apache-2.0, BSD, ISC, Zlib or Unicode. That's why the icon theme lookup is in-house: `freedesktop-icons` pulls in an MPL-2.0 crate.
- Work from specs: the Wayland protocol XML, the freedesktop specs, sway-ipc(7) and the PulseAudio docs. Quickshell is LGPL-3.0, so its source stays unread.
- One thread means `Rc` and `RefCell`.
- Children are `Box<dyn Widget>`. Deeply nested `impl Widget` types slow compiles, and compile time is reload time.
- Drawing stays behind `Renderer` and plain functions in `crabshell-render`, dispatching on `RenderBackend` (`Cpu` by default, optional `Gpu` behind `--features gpu`) without a trait object.
- If a rule here fights the task, say so and get the maintainer's sign-off before breaking it.

## Gotchas

- sctk 0.21 uses `delegate_dispatch2!` and has no fractional-scale helper, so `wp_fractional_scale_v1` is bound through `wayland-protocols`.
- In Phase 2, headless SwayFX ignored `WLR_RENDERER=pixman` and still rendered on the GPU.
- Load only the font files fontconfig matches into cosmic-text. `load_system_fonts` costs startup time.
- zbus 6 runs on `calloop::futures::executor`, with no tokio.
- Unix socket paths are capped at 108 bytes, so a private `XDG_RUNTIME_DIR` must stay short.
- Hyprland and niri aren't installed here and must never be started. Their IPC is tested against fakes, and from Hyprland 0.57 its request socket reads `dispatch` as Lua.
- Headless example runs get a system bus address that doesn't exist, so nothing reaches the desktop's logind; a test that needs one passes a private bus.
