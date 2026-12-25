# Caelestia Ink

![Caelestia Ink preview](../../docs/site/img/desktop-caelestia-ink.jpg)

Light "ink on paper" desktop shell for Hyprland, built on Crabshell.

Caelestia Ink draws a 60 px left bar and a 6 px paper frame around the primary monitor, with every drawer growing out of the paper edge using concave fillets. It includes six bundled ink-wash wallpapers, a tabbed Dashboard / Media / Performance drawer, bottom launcher with inline calculator and clipboard history, control center, notification center and popups, volume/brightness OSD, Alt+Tab live window switcher, wallpaper carousel, session menu, PAM lock screen, and polkit and Bluetooth pairing dialogs.

## Try this desktop

The frame uses the CPU while the drawers are closed. The frame requests the optional GPU renderer while any drawer is open or moving. The tray menu requests the GPU while open. Both fonts and the wallpapers are bundled.

Follow the [preview, lock checks and switching steps](https://w0x7y.dev/crabshell/docs/desktops.html#use-one) for `caelestia-ink`.

## What's included

- **Bundled assets:** Six ink-wash wallpapers and both fonts (`Rubik`, `Cascadia Code`) are compiled into the binary from `src/assets/`.
- **Hot edges:** Top (dashboard), top-left (media tab), top-right (notifications), bottom (launcher), and right (session menu) open on pointer touch and close 220 ms after leaving.
- **Weather:** Starts as `UNSET` (zero network requests until configured). Edit the location inline in the Dashboard tab or via `crabshell ipc weather set <city>`.
- **Screenshots:** Control center Screen and Region actions wait for the drawer to hide (`cx.after_hidden`), then capture with `grim` (and `slurp` for regions) into `~/Pictures/Screenshots` and copy with `wl-copy`.
- **Lock screen & greeter:** Uses PAM service `crabshell` (`sudo crabshell setup lock`) and shares the active wallpaper via `cx.share_wallpaper_source` (`sudo crabshell setup greeter`).
- **State:** Persists wallpaper choice, weather location, and Silent mode in `~/.local/state/caelestia-ink/state.json`.

## IPC commands

All six base desktops share the same `shell` IPC targets (see [desktops/README.md](../README.md#shared-keybinds)):

- `crabshell ipc shell launcher apps` / `clip`
- `crabshell ipc shell toggle dash|cc|notifs|picker`
- `crabshell ipc shell switcher next|prev|toggle`
- `crabshell ipc shell close`
- `crabshell ipc lock lock`
- `crabshell ipc weather get|set <city>|clear`

Extra Caelestia Ink targets:

- `crabshell ipc dashboard toggle|open|close` and `dashboard tab dashboard|media|performance`
- `crabshell ipc media open`
- `crabshell ipc launcher toggle|open|close` and `launcher search <text>`
- `crabshell ipc session|controls|notifications toggle|open|close`
- `crabshell ipc osd pin|unpin`

## Credits

| Asset                                                                           | Source                                                                                                                              | License                                               |
| ------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------- |
| Wallpaper "Ink valley" (`src/assets/wallpaper/ink-valley-wallhaven-zyxk5w.jpg`) | [Wallhaven zyxk5w](https://wallhaven.cc/w/zyxk5w), art by Hua Ming                                                                  | Artist's rights; desktop wallpaper only               |
| Wallpaper "Plum snow" (`plum-snow-wallhaven-vq95d8.jpg`)                        | [Wallhaven vq95d8](https://wallhaven.cc/w/vq95d8) / [Pixiv 102255779](https://www.pixiv.net/en/artworks/102255779), art by Hua Ming | Artist's rights; desktop wallpaper only               |
| Wallpaper "Snow umbrella" (`snow-umbrella-wallhaven-8536e2.jpg`)                | [Wallhaven 8536e2](https://wallhaven.cc/w/8536e2) / [Pixiv 102466648](https://www.pixiv.net/artworks/102466648), art by Hua Ming    | Artist's rights; desktop wallpaper only               |
| Wallpaper "Ink scroll" (`ink-scroll-wallhaven-p9d21m.jpg`)                      | [Wallhaven p9d21m](https://wallhaven.cc/w/p9d21m) / [Pixiv 121567159](https://www.pixiv.net/artworks/121567159)                     | Artist's / Kuro Games' rights; desktop wallpaper only |
| Wallpaper "Laundry sky" (`laundry-sky-wallhaven-m3g9zm.jpg`)                    | [Wallhaven m3g9zm](https://wallhaven.cc/w/m3g9zm) / [Pixiv 110239564](https://www.pixiv.net/artworks/110239564), art by Hua Ming    | Artist's rights; desktop wallpaper only               |
| Wallpaper "Rooftop cats" (`rooftop-cats-wallhaven-6dd3vw.jpg`)                  | [Wallhaven 6dd3vw](https://wallhaven.cc/w/6dd3vw) / [Pixiv 104494669](https://www.pixiv.net/artworks/104494669), art by Hua Ming    | Artist's rights; desktop wallpaper only               |
| Rubik (`src/assets/fonts/Rubik-VF.ttf`)                                         | [google/fonts ofl/rubik](https://github.com/google/fonts/tree/main/ofl/rubik)                                                       | SIL OFL 1.1 (`src/assets/fonts/Rubik-OFL.txt`)        |
| Cascadia Code (`src/assets/fonts/CascadiaCode-VF.ttf`)                          | [google/fonts ofl/cascadiacode](https://github.com/google/fonts/tree/main/ofl/cascadiacode)                                         | SIL OFL 1.1 (`src/assets/fonts/CascadiaCode-OFL.txt`) |
| Icons                                                                           | System Adwaita symbolic icon theme (not bundled)                                                                                    | -                                                     |
| Weather data                                                                    | [Open-Meteo](https://open-meteo.com) via `cx.weather`                                                                               | CC BY 4.0                                             |
| Design inspiration                                                              | Clean-room build inspired by [caelestia-dots/shell](https://github.com/caelestia-dots/shell)                                        | -                                                     |
