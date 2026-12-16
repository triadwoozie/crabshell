# Rime

![Rime preview](../../docs/site/img/desktop-rime.jpg)

Frosted-glass floating islands desktop shell for Hyprland and Sway, built on Crabshell.

Rime places compact floating islands along the top of every monitor (workspaces, active window, clock, media, tray, audio, battery) and opens translucent dropdown panels for the dashboard, control center, launcher (apps, inline calculator, CSS color preview, clipboard history), notification center, slanted wallpaper picker (`WallPicker`), Alt+Tab live window switcher, OSD, polkit/Bluetooth agents, and PAM lock screen.

## Try this desktop

Install Maple Mono NF for the icon glyphs or change `FONT` in `src/theme.rs`. For backdrop blur and matching transitions, see the [Hyprland rules](#recommended-hyprland-rules). Crabshell draws Rime on the CPU except for its slanted wallpaper picker, which requests the optional GPU renderer. Hyprland draws the backdrop blur.

Follow the [preview, lock checks and switching steps](https://w0x7y.dev/crabshell/docs/desktops.html#use-one) for `rime`.

## What it uses

- **Wallpapers:** The picker shows the preset's `assets/wallpapers/` collection and any images in `~/Pictures/Wallpapers`. Files ending in `-frost` appear in the light palette and switch automatically with their dark counterparts. Without a saved selection or a personal wallpaper for the active palette, Rime picks a bundled image.
- **Weather:** Starts as `UNSET` (zero network calls until configured). Set a city from the dashboard or via `crabshell ipc weather set <city>`.
- **Theme switch:** Toggling the theme in the control center switches `~/.local/state/rime/variant` between `rime` (dark) and `rime-frost` (light) live, or runs `~/.config/{hypr,sway}/scripts/theme.sh toggle` if present. Watching `~/.local/state/rime/power` turns the glass solid and disables motion in `saver` mode.
- **Screenshots:** Runs `~/.config/{hypr,sway}/scripts/screenshot.sh` if present, otherwise falls back to `grim` (and `slurp` for regions) saved to `~/Pictures/Screenshots` and copied with `wl-copy`.
- **Lock screen:** Uses PAM service `crabshell` (`sudo crabshell setup lock`).
- **Greeter wallpaper:** Shares the active wallpaper via `cx.share_wallpaper` (`sudo crabshell setup greeter`).

## Recommended Hyprland rules

Add these layer rules to `~/.config/hypr/hyprland.lua` (Hyprland 0.57+) so Hyprland blurs the translucent panels and disables compositor animations on top of Rime's own springs:

```lua
hl.layer_rule({
  name = "rime-island",
  match = { namespace = "^rime-island$" },
  no_anim = true,
  blur = true,
  blur_popups = true,
  xray = true,
  ignore_alpha = 0.05,
})
hl.layer_rule({
  name = "rime-glass",
  match = { namespace = "^rime-(panel|toast|osd)$" },
  no_anim = true,
  blur = true,
  blur_popups = true,
  ignore_alpha = 0.05,
})
hl.layer_rule({
  name = "rime-no-anim",
  match = { namespace = "^rime-(shadows|catcher|picker|wallpaper)$" },
  no_anim = true,
})
```

## IPC commands

All six base desktops share the same `shell` IPC targets (see [desktops/README.md](../README.md#shared-keybinds)):

- `crabshell ipc shell launcher apps` / `clip`
- `crabshell ipc shell toggle dash|cc|notifs|picker`
- `crabshell ipc shell switcher next|prev|toggle`
- `crabshell ipc shell close`
- `crabshell ipc lock lock`
- `crabshell ipc weather get|set <city>|clear`
- `crabshell ipc shell wallpaper [restore|match|<path>]`
- `crabshell ipc osd volume` / `osd brightness [percent]`
