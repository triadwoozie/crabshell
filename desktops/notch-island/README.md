# Notch Island

![Notch Island preview](../../docs/site/img/desktop-notch-island.jpg)

Notch Island puts a single black pill at the top of the primary Hyprland monitor and rounds the screen corners. Every surface springs out of that same island: launcher with inline calculator and clipboard history, media player with audio spectrum, quick controls (Wi-Fi, Bluetooth, Sound, power profiles, screenshots), notifications, calendar with weather and system meters, status/tray tab, wallpaper row, power menu, live Alt+Tab window switcher, polkit/Bluetooth pairing prompts, OSD, and notification toasts.

## Try this desktop

The top bar and island work with the bundled fonts and wallpapers. Use the [shared Hyprland keybinds](../README.md#shared-keybinds) to open panels from the keyboard.

Follow the [preview, lock checks and switching steps](https://w0x7y.dev/crabshell/docs/desktops.html#use-one) for `notch-island`.

## What's included

- **Renderer:** CPU only (no `gpu` feature).
- **Bundled assets:** Five 1920 x 1080 wallpapers plus `Inter` and `Phosphor Icons` fonts are compiled into the binary from `assets/`.
- **Lazy views:** Heavy views, sub-panes, OSD, toasts, and prompts mount only while open or fading out, keeping idle wakeups at zero.
- **Weather:** Starts as `UNSET` (zero network requests until configured). Edit the location inline in the Calendar tab or via `crabshell ipc weather set <city>`.
- **Screenshots:** Controls `Screen` and `Region` actions wait for the island to settle (`cx.after_hidden`), then capture with `grim` (and `slurp` for regions) into `~/Pictures/Screenshots` and copy with `wl-copy`.
- **Lock screen & greeter:** Uses PAM service `crabshell` (`sudo crabshell setup lock`) and shares the active wallpaper via `cx.share_wallpaper_source` (`sudo crabshell setup greeter`).
- **State:** Persists wallpaper choice, screen-corner toggle, and weather location in `~/.local/state/notch-island/state.json`.

## IPC commands

All base desktops share the same `shell` IPC targets (see [desktops/README.md](../README.md#shared-keybinds)):

- `crabshell ipc shell launcher apps` / `clip`
- `crabshell ipc shell toggle dash|cc|notifs|picker|status`
- `crabshell ipc shell switcher next|prev|toggle`
- `crabshell ipc shell close`
- `crabshell ipc lock lock`
- `crabshell ipc weather get|set <city>|clear`

Extra Notch Island targets:

- `crabshell ipc notch open|toggle [launcher|media|controls|notifications|calendar|status|wallpaper|power]`
- `crabshell ipc notch close` and `notch corners on|off|toggle`
- `crabshell ipc dnd toggle`
- `crabshell ipc wallpaper list` and `wallpaper set <id|index>`
- `crabshell ipc osd show [brightness]` and `osd pin|unpin`

## Credits

| Asset                                                             | Source                                                                                                                               | License                                    |
| ----------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------ | ------------------------------------------ |
| Cloud Atlas (`assets/wallpaper/cloud-atlas-wallhaven-gp7mq3.jpg`) | [Wallhaven gp7mq3](https://wallhaven.cc/w/gp7mq3) / [Pixiv 84166210](https://www.pixiv.net/en/artworks/84166210), art by arata_scape | Artist's rights; desktop wallpaper only    |
| Wind Hill (`wind-hill-wallhaven-pomr6m.jpg`)                      | [Wallhaven pomr6m](https://wallhaven.cc/w/pomr6m) / [Pixiv 151135390](https://www.pixiv.net/en/artworks/151135390), art by DanGo     | Artist's rights; desktop wallpaper only    |
| Sky Pavilion (`sky-pavilion-wallhaven-jx2w75.jpg`)                | [Wallhaven jx2w75](https://wallhaven.cc/w/jx2w75) / [Pixiv 2033916](https://www.pixiv.net/en/users/2033916), art by Asteroid         | Artist's rights; desktop wallpaper only    |
| Reaching Light (`reaching-light-wallhaven-oxkdd9.jpg`)            | [Wallhaven oxkdd9](https://wallhaven.cc/w/oxkdd9)                                                                                    | Rights holder's; desktop wallpaper only    |
| Lake House (`lake-house-wallhaven-x621xo.jpg`)                    | [Wallhaven x621xo](https://wallhaven.cc/w/x621xo)                                                                                    | Studio Ghibli; desktop wallpaper only      |
| Inter (`assets/fonts/Inter-VF.ttf`)                               | [google/fonts ofl/inter](https://github.com/google/fonts/tree/main/ofl/inter)                                                        | SIL OFL 1.1 (`assets/fonts/Inter-OFL.txt`) |
| Phosphor Icons (`assets/fonts/Phosphor-*.ttf`)                    | `@phosphor-icons/web` 2.1.2                                                                                                          | MIT (`assets/fonts/Phosphor-LICENSE.txt`)  |
| Weather data                                                      | [Open-Meteo](https://open-meteo.com) via `cx.weather`                                                                                | CC BY 4.0                                  |
