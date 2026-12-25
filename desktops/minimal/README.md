# Minimal

![Minimal preview](../../docs/site/img/desktop-minimal.jpg)

Minimal is a flat, text-only desktop shell for Hyprland and Sway, built on Crabshell. It has square corners and solid colors, and nothing moves or blurs.

A thin bar runs along the top of every monitor with the workspaces, date, clock, tray, keyboard layout, network and volume, plus the battery on a laptop. Its panels are a control center, notifications, CPU, memory, temperature and disk meters, a launcher with a calculator, colors and clipboard history, an Alt+Tab window list and a wallpaper list. It also has a volume display, a lock screen, and password and Bluetooth pairing dialogs.

Install the IosevkaTerm Nerd Font (`ttf-iosevkaterm-nerd` on Arch Linux). To use another monospaced Nerd Font, change `FONT` in [`src/settings.rs`](src/settings.rs). Then follow the [preview, lock checks and switching steps](https://w0x7y.dev/crabshell/docs/desktops.html#use-one) for `minimal`.

[`src/settings.rs`](src/settings.rs) holds what you are most likely to change. Colors and text sizes are in [`src/theme.rs`](src/theme.rs).

| Setting            | What it does                                                            | Default                                  |
| ------------------ | ----------------------------------------------------------------------- | ---------------------------------------- |
| `FONT`             | The font of all text                                                    | `IosevkaTerm Nerd Font Mono`             |
| `WALLPAPERS`       | The folder in your home whose pictures join the bundled ones            | `Pictures/Wallpapers`                    |
| `FIRST_WALLPAPER`  | The bundled wallpaper shown until you pick one                          | `spike`                                  |
| `SCREENSHOTS`      | The folder in your home where screenshots go                            | `Pictures/Screenshots`                   |
| `TERMINAL`         | The terminal for apps that need one                                     | `$TERMINAL`, or else `xdg-terminal-exec` |
| `NIGHT_LIGHT`      | Night light's color temperature in kelvin                               | `4500`                                   |
| `ON_THEME`         | A command to run with `dark` or `light` when the theme changes          | None                                     |
| `ON_POWER_PROFILE` | A command to run with the new power profile when it changes on a laptop | None                                     |

- **Bar:** The first character is for notifications: `-` for none, `*` for unread and `!` for urgent. Right-click it for do not disturb. `<` opens the tray, and scrolling over the volume changes it.
- **Theme:** `THEME` in the control center switches between dark and light. A wallpaper with a `-frost` version, such as `lake.png` and `lake-frost.png`, switches with it.
- **Screenshots:** Install `grim` for `SCREENSHOT` in the control center, and `wl-copy` to also copy the picture.
- **Lock screen and greeter:** [Set up PAM for the lock screen](https://w0x7y.dev/crabshell/docs/lock.html#pam) and test it before relying on it. [Share the wallpaper with your greeter](https://w0x7y.dev/crabshell/docs/lock.html#greeter-wallpaper) if you use one.
- **Commands:** Minimal answers the [shared keybinds](../README.md#shared-keybinds). It also has `crabshell ipc shell wallpaper [<path>]` to print or set the wallpaper, and `crabshell ipc osd volume` to show the volume.

The wallpapers are recolored to match the two themes. Their artists and studios keep the rights to them, so use them as desktop wallpapers only.

| Wallpaper    | Source                                                                                                               |
| ------------ | -------------------------------------------------------------------------------------------------------------------- |
| `asuka`      | [Wallhaven 5y7e99](https://wallhaven.cc/w/5y7e99), Asuka Langley from _Neon Genesis Evangelion_, artist not named    |
| `balcony`    | [Wallhaven 1pxv11](https://wallhaven.cc/w/1pxv11), Misato Katsuragi from _Neon Genesis Evangelion_, artist not named |
| `glasses`    | Art by [Ilya Kuvshinov](https://www.artstation.com/artwork/VBVN5), [Wallhaven k73pg7](https://wallhaven.cc/w/k73pg7) |
| `grid`       | Seven squares in the theme's colors                                                                                  |
| `headphones` | Art by [Gaako](https://gaako-illust.tumblr.com), [Wallhaven 1qr7d3](https://wallhaven.cc/w/1qr7d3)                   |
| `rei`        | [Wallhaven 8xk6oo](https://wallhaven.cc/w/8xk6oo), Rei Ayanami from _Neon Genesis Evangelion_, artist not named      |
| `spike`      | [Wallhaven zxrd6o](https://wallhaven.cc/w/zxrd6o), Spike Spiegel from _Cowboy Bebop_, artist not named               |
