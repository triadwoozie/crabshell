# Retroism 95

![Retroism 95 preview](../../docs/site/img/desktop-retroism-95.jpg)

Late-1990s beveled desktop shell for Hyprland, built on Crabshell.

Retroism 95 brings beveled frames, navy title bars, a top taskbar with a cascading Start menu, desktop shortcuts, real draggable floating dialogs (`Your Computer`, `Settings`, `Control Panel`), four color schemes (`Silver`, `Platinum`, `Cherry`, `Sand`), classic teal or pixel-lake wallpaper, notification balloons and message center, tray popup with calendar/weather/media/meters, Run dialog with inline calculator and clipboard history, Alt+Tab task switcher, PAM lock screen, and polkit and Bluetooth pairing dialogs.

## Try this desktop

Use the [Hyprland rules below](#recommended-hyprland-rules) to stop the compositor from animating menus and dialogs that Retroism 95 draws in one frame.

Follow the [preview, lock checks and switching steps](https://w0x7y.dev/crabshell/docs/desktops.html#use-one) for `retroism-95`.

## What's included

- **Renderer:** CPU only (no `gpu` feature). Nothing the shell draws animates, so every menu appears and closes crisply in one frame.
- **Bundled assets:** `Ark Pixel` 16 px font, custom bitmap icons (`src/icons.rs`), and the pixel-art lake wallpaper are compiled into the binary from `src/assets/`.
- **Color schemes:** `Silver` (default), `Platinum`, `Cherry`, and `Sand`, plus pixel-lake or classic teal desktop background.
- **Weather:** Starts as `UNSET` (zero network requests until configured). Set or clear a city in the tray popup or via `crabshell ipc weather set <city>`.
- **Screenshots:** Control Panel System tab (`Whole Screen` and `Region...`) waits for the panel to hide (`cx.after_hidden`), then captures with `grim` (and `slurp` for regions) into `~/Pictures/Screenshots` and copies with `wl-copy`.
- **Lock screen & greeter:** Uses PAM service `crabshell` (`sudo crabshell setup lock`) and shares the active wallpaper via `cx.share_wallpaper_source` (`sudo crabshell setup greeter`).
- **State:** Persists color scheme, desktop background, Do not disturb, and weather location in `~/.local/state/retroism-95/state.json`.

## Recommended Hyprland rules

The layer rule disables Hyprland's animations for panels and menus. The floating window rule also removes shadows and rounding from dialogs. Add both to `~/.config/hypr/hyprland.lua` on Hyprland 0.57 and later.

```lua
hl.layer_rule({
  name = "retroism-95-no-anim",
  match = { namespace = "^retroism-95-" },
  no_anim = true,
})
hl.window_rule({
  name = "retroism-95-dialogs",
  match = { class = "^retroism-(computer|settings|control)$" },
  no_anim = true,
  border_size = 0,
  rounding = 0,
  no_shadow = true,
})
```

## IPC commands

All base desktops share the same `shell` IPC targets (see [desktops/README.md](../README.md#shared-keybinds)):

- `crabshell ipc shell launcher apps` / `clip`
- `crabshell ipc shell toggle dash|cc|notifs|picker`
- `crabshell ipc shell switcher next|prev|toggle`
- `crabshell ipc shell close`
- `crabshell ipc lock lock`
- `crabshell ipc weather get|set <city>|clear`

Extra Retroism 95 targets:

- `crabshell ipc start|tray|notifs|computer|settings|control open|close|toggle`
- `crabshell ipc control tab network|bluetooth|sound|system`
- `crabshell ipc theme list|get` and `theme set Silver|Platinum|Cherry|Sand`
- `crabshell ipc desktop set picture|teal`

## Credits

| Asset                                     | Source                                                                                         | License                                      |
| ----------------------------------------- | ---------------------------------------------------------------------------------------------- | -------------------------------------------- |
| Wallpaper (pixel-art lake with red cabin) | Art by [Xeleph](https://x.com/Xeleph_/), [Wallhaven rqyxpw](https://wallhaven.cc/w/rqyxpw)     | Artist's rights; desktop wallpaper only      |
| Ark Pixel Font (`src/assets/`)            | [TakWolf/ark-pixel-font](https://github.com/TakWolf/ark-pixel-font)                            | SIL OFL 1.1 (`src/assets/ark-pixel-OFL.txt`) |
| Icons (`src/icons.rs`)                    | Original pixel bitmaps drawn for this desktop                                                  | MIT / Apache-2.0                             |
| Weather data                              | [Open-Meteo](https://open-meteo.com) via `cx.weather`                                          | CC BY 4.0                                    |
| Design inspiration                        | Clean-room build inspired by [diinki/linux-retroism](https://github.com/diinki/linux-retroism) | -                                            |
