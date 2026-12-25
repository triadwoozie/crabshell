//! What you may want to change. Colors, text sizes and the bar's height are
//! in `theme.rs`. Save this file while the shell runs to see the change.

/// The font of all text. It must be a Nerd Font, whose icons the Wi-Fi,
/// Bluetooth and sound lists use, and monospaced, or columns won't line up.
pub const FONT: &str = "IosevkaTerm Nerd Font Mono";

/// Your wallpapers' folder, from your home folder. The picker lists its
/// pictures beside the ones in `assets/wallpapers`. A picture named like
/// another plus `-frost`, such as `lake-frost.png`, is its light version.
pub const WALLPAPERS: &str = "Pictures/Wallpapers";

/// The bundled wallpaper shown until you pick one.
pub const FIRST_WALLPAPER: &str = "spike";

/// Where screenshots go, from your home folder.
pub const SCREENSHOTS: &str = "Pictures/Screenshots";

/// The terminal for apps that need one, started with `-e` and the app's
/// command, such as `Some("kitty")`. `None` uses `$TERMINAL`, and without it
/// `xdg-terminal-exec`.
pub const TERMINAL: Option<&str> = None;

/// Night light's color temperature in kelvin. Lower is warmer.
pub const NIGHT_LIGHT: u32 = 4500;

/// A shell command to run after the theme changes, with `dark` or `light`
/// added at its end, so other programs can follow. For example
/// `Some("~/.local/bin/set-theme")`.
pub const ON_THEME: Option<&str> = None;

/// A shell command to run after a laptop's power profile changes, with
/// `power-saver`, `balanced` or `performance` added at its end.
pub const ON_POWER_PROFILE: Option<&str> = None;
