# Glyph Dots

![Glyph Dots preview](../../docs/site/img/desktop-glyph-dots.jpg)

Nothing OS-inspired pure-black dot-matrix desktop shell for Hyprland, built on Crabshell.

Glyph Dots keeps the resting desktop minimal: a pre-dotted monochrome wallpaper and a 52 px top bar. Everything else slides in on demand: a left panel with a 27 x 7 animated dot-matrix clock, weather, date, GPU ring, halftone media player, and live CPU/network graphs; a multi-mode launcher (`APPS`, `RUN`, `WINDOWS`, `CALC`, `CLIP`); quick settings with Network/Bluetooth/Sound drawers; notification popups and center; calendar; wallpaper carousel; live Alt+Tab window switcher; PAM lock screen; and polkit and Bluetooth pairing dialogs.

## Try this desktop

Start with a [headless preview](https://w0x7y.dev/crabshell/docs/cli.html#preview) if you want to see Glyph Dots at your chosen output size. Glyph Dots uses the CPU renderer.

Follow the [preview, lock checks and switching steps](https://w0x7y.dev/crabshell/docs/desktops.html#use-one) for `glyph-dots`.

## What's included

- **Renderer:** CPU only (no `gpu` feature).
- **Bundled assets:** Six pre-dotted 1-bit pixel-art wallpapers and three fonts (`Doto`, `Space Grotesk`, `Space Mono`) are compiled into the binary from `assets/`.
- **Halftone rendering:** App icons, tray icons, and album art render through Crabshell's CPU halftone filter (`Image::halftone`).
- **Weather:** Starts as `UNSET` (zero network requests until configured). Set or clear a city inline in the left panel or via `crabshell ipc weather set <city>`.
- **Screenshots:** Quick settings `SHOT` and `REGION` wait for the panel to hide (`cx.after_hidden`), then capture with `grim` (and `slurp` for regions) into `~/Pictures/Screenshots` and copy with `wl-copy`.
- **Lock screen & greeter:** Uses PAM service `crabshell` (`sudo crabshell setup lock`) and shares the active wallpaper via `cx.share_wallpaper_source` (`sudo crabshell setup greeter`).
- **State:** Persists wallpaper choice, weather location, and recent apps in `~/.local/state/glyph-dots/state.json`.

## IPC commands

All base desktops share the same `shell` IPC targets (see [desktops/README.md](../README.md#shared-keybinds)):

- `crabshell ipc shell launcher apps` / `clip`
- `crabshell ipc shell toggle dash|cc|notifs|picker`
- `crabshell ipc shell switcher next|prev|toggle`
- `crabshell ipc shell close`
- `crabshell ipc lock lock`
- `crabshell ipc weather get|set <city>|clear`

Extra Glyph Dots targets:

- `crabshell ipc home|launcher|quick|power|calendar|wallpaper|notifications toggle|open|close`
- `crabshell ipc launcher mode apps|run|windows|calc|clip [query]`
- `crabshell ipc clock ripple`

## Credits

| Asset                                              | Source                                                                                                                  | License                                           |
| -------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------- |
| Wallpapers (`assets/wallpaper/*.png`, 6 scenes)    | Art by [lvl374](https://x.com/lvl374), posted on Wallhaven (`k8kdqm`, `e8e2ml`, `zpo9ew`, `qrgoy7`, `8gdjyy`, `rqo687`) | Artist's rights; desktop wallpaper only           |
| Doto (`assets/fonts/Doto-VF.ttf`)                  | [google/fonts ofl/doto](https://github.com/google/fonts/tree/main/ofl/doto)                                             | SIL OFL 1.1 (`assets/fonts/Doto-OFL.txt`)         |
| Space Grotesk (`assets/fonts/SpaceGrotesk-VF.ttf`) | [google/fonts ofl/spacegrotesk](https://github.com/google/fonts/tree/main/ofl/spacegrotesk)                             | SIL OFL 1.1 (`assets/fonts/SpaceGrotesk-OFL.txt`) |
| Space Mono (`assets/fonts/SpaceMono-*.ttf`)        | [google/fonts ofl/spacemono](https://github.com/google/fonts/tree/main/ofl/spacemono)                                   | SIL OFL 1.1 (`assets/fonts/SpaceMono-OFL.txt`)    |
| Icons                                              | System Adwaita symbolic icon theme (not bundled)                                                                        | -                                                 |
| Weather data                                       | [Open-Meteo](https://open-meteo.com) via `cx.weather`                                                                   | CC BY 4.0                                         |
| Design inspiration                                 | Clean-room build inspired by [Nebelung-cloud/glyph-rice](https://github.com/Nebelung-cloud/glyph-rice)                  | -                                                 |
