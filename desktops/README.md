# Base desktops

All seven desktop shells target Hyprland. Minimal and Rime also detect Sway. For niri, preview a preset and port its components into the niri template. They share the same IPC commands so you can switch presets without changing your Hyprland keybinds.

| Desktop                           | Look and layout                                                                               | Renderer                                          | Notable details                                                                                              |
| --------------------------------- | --------------------------------------------------------------------------------------------- | ------------------------------------------------- | ------------------------------------------------------------------------------------------------------------ |
| [rime](rime/)                     | Frosted-glass floating top islands with dark (`rime`) and light (`rime-frost`) themes         | CPU except GPU picker                             | Slanted `WallPicker`, spring animations, inline math + CSS color preview, reads `~/Pictures/Wallpapers`      |
| [caelestia-ink](caelestia-ink/)   | Warm ink-on-paper frame around the screen with a left vertical bar and concave drawer fillets | CPU at rest, GPU for active drawers and tray menu | Hot-edge peeking drawers, stacked vertical clock, embedded wallpapers and fonts                              |
| [glyph-dots](glyph-dots/)         | Monochrome dot-matrix bar, sliding left control dashboard, and A-Z dotted app launcher        | CPU                                               | Bundled `Doto` font, halftone icons, dot-matrix clock ripple and gauges                                      |
| [minimal](minimal/)               | Flat, text-only top bar and panels with square corners and dark and light themes              | CPU                                               | No motion or icons in the bar, one `src/settings.rs` for what you may want to change, 8 recolored wallpapers |
| [notch-island](notch-island/)     | Minimal top-center Dynamic Island notch that morphs into every view                           | CPU                                               | Lazy-mounted panes, live Alt+Tab thumbnails, Status/Tray tab, embedded wallpapers and fonts                  |
| [retroism-95](retroism-95/)       | Late-1990s beveled silver taskbar, cascading Start menu, and draggable floating dialogs       | CPU                                               | Instant popups (no motion), four color schemes (Silver, Platinum, Cherry, Sand), pixel icons                 |
| [zenities-pixel](zenities-pixel/) | Compact pixel-art top bar and stepped-motion dropdown panels                                  | CPU                                               | Bundled `Departure Mono`, 7x7 hand-drawn pixel icons, pixelated wallpaper transitions                        |

## Preview or switch presets

All seven presets try to lock the screen on suspend. Follow the [desktop guide](https://w0x7y.dev/crabshell/docs/desktops.html#use-one) to preview a preset and check unlocking and recovery before switching. `crabshell use` backs up your existing config before replacing its active files. `crabshell use --restore` restores the newest CLI backup. Check each preset's README for its Hyprland rules, greeter and screenshot setup.

## Shared keybinds

All seven desktops answer the same `crabshell ipc` commands. See the [compositor keybinds](https://w0x7y.dev/crabshell/docs/desktops.html#keybinds) for Sway, niri ports and both Hyprland config formats.

Check each preset's README for optional Hyprland rules, such as blur for [Rime](rime/README.md#recommended-hyprland-rules) and instant menus and dialogs for [Retroism 95](retroism-95/README.md#recommended-hyprland-rules).
