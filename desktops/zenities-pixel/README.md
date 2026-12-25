# Zenities Pixel

![Zenities Pixel preview](../../docs/site/img/desktop-zenities-pixel.jpg)

Stepped-motion pixel-art desktop shell for Hyprland, built on Crabshell.

Zenities Pixel combines Departure Mono at crisp 2x scaling, custom 7 x 7 bitmap icons, six pixel-art wallpapers with a pixelate transition, and stepped 4-frame motion (`Easing::Steps(4)`). Every panel drops cleanly from the 45 px top bar: launcher with inline calculator, control center with Networks/Devices/Mixer drawers, system info, music player with block equalizer, calendar, dashboard with weather, clipboard history, notification center and popups, wallpaper picker, live Alt+Tab window switcher, OSD, PAM lock screen, and polkit and Bluetooth pairing dialogs.

## Try this desktop

For the sharpest pixels, use output scale 1 or 2. The screenshot tools and lock screen setup are listed beside those features below.

Follow the [preview, lock checks and switching steps](https://w0x7y.dev/crabshell/docs/desktops.html#use-one) for `zenities-pixel`.

## What's included

- **Renderer:** CPU only (no `gpu` feature).
- **Bundled assets:** Six pixel-art wallpapers and `Departure Mono` live in `src/assets/`. Every UI icon is a 7 x 7 bitmap in `src/pixel.rs`; tray icons and album art run through Crabshell's CPU pixelate filter.
- **Weather:** Starts as `UNSET` (zero network requests until configured). Set or clear a city inline in the dashboard or via `crabshell ipc weather set <city>`.
- **Screenshots:** Install `grim` for the control center's `snapshot` action and `slurp` for `region`. Install `wl-copy` to also copy the image. Both actions wait until the panel hides and save to `~/Pictures/Screenshots`.
- **Lock screen and greeter:** [Set up PAM for the lock screen](https://w0x7y.dev/crabshell/docs/lock.html#pam) and test it before relying on it. [Set up greeter wallpaper sharing](https://w0x7y.dev/crabshell/docs/lock.html#greeter-wallpaper) if you use a greeter.
- **State:** The wallpaper and the weather location survive a reboot, through `cx.saved_state`. The lock survives a crash but not a reboot, through `cx.runtime_state`. Do Not Disturb and caffeine survive only a reload, through `cx.session_state`.

## IPC commands

All six base desktops share the same `shell` IPC targets (see [desktops/README.md](../README.md#shared-keybinds)):

- `crabshell ipc shell launcher apps` / `clip`
- `crabshell ipc shell toggle dash|cc|notifs|picker`
- `crabshell ipc shell switcher next|prev|toggle`
- `crabshell ipc shell close`
- `crabshell ipc lock lock`
- `crabshell ipc weather get|set <city>|clear`

Extra Zenities Pixel targets:

- `crabshell ipc launcher|actions|system|music|calendar|wallpaper|notifs|clipboard|dashboard open|toggle|close`
- `crabshell ipc switcher next|prev|toggle|accept|close`

## Credits

| Asset                                                         | Source                                                                                                                                   | License                                 |
| ------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------- |
| `castle-path-wallhaven-96dxw8.png`                            | [Wallhaven 96dxw8](https://wallhaven.cc/w/96dxw8), art by Shroedinger                                                                    | Artist's rights; desktop wallpaper only |
| `temple-wallhaven-w537mr.png`                                 | "Temple" by slym, [PixelJoint 76363](https://pixeljoint.com/pixelart/76363.htm) / [Wallhaven w537mr](https://wallhaven.cc/w/w537mr)      | Artist's rights; desktop wallpaper only |
| `winter-wallhaven-vp265l.png`                                 | "Winter" by ink, [PixelJoint 151107](https://pixeljoint.com/pixelart/151107.htm) / [Wallhaven vp265l](https://wallhaven.cc/w/vp265l)     | Artist's rights; desktop wallpaper only |
| `night-lake-wallhaven-jeeq3q.png`                             | Art by [MakDeetsMuch](https://x.com/MakDeetsMuch/status/1994376636226240617/photo/1) / [Wallhaven jeeq3q](https://wallhaven.cc/w/jeeq3q) | Artist's rights; desktop wallpaper only |
| `cliff-town-wallhaven-9o2w9k.png`                             | Art by [Xeleph\_](https://x.com/Xeleph_/) / [Wallhaven 9o2w9k](https://wallhaven.cc/w/9o2w9k)                                            | Artist's rights; desktop wallpaper only |
| `coast-tower-wallhaven-k81gld.png`                            | Art by [Xeleph\_](https://x.com/Xeleph_/) / [Wallhaven k81gld](https://wallhaven.cc/w/k81gld)                                            | Artist's rights; desktop wallpaper only |
| Departure Mono 1.500 (`src/assets/DepartureMono-Regular.otf`) | [rektdeckard/departure-mono](https://github.com/rektdeckard/departure-mono/releases/tag/v1.500) by Helena Zhang                          | SIL OFL 1.1 (`src/assets/OFL.txt`)      |
| Weather data                                                  | [Open-Meteo](https://open-meteo.com) via `cx.weather`                                                                                    | CC BY 4.0                               |
| Design inspiration                                            | Clean-room build inspired by [hayyaoe/zenities](https://github.com/hayyaoe/zenities)                                                     | -                                       |
