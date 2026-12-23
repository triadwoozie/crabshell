//! Other programs' apps as a config shows them: the icon an app id, icon
//! name or file gives, and the window a notification came from.

use std::path::Path;

use crabshell_ui::IconSource;

#[cfg(feature = "dbus")]
mod notification;

#[cfg(feature = "dbus")]
pub(crate) use notification::notification_toplevel;

/// `cx.app_icon(name, size)`, given the icon of the desktop entry a name
/// names, if one does, asked only for an icon name, whether the icon
/// theme has a name, and whether a file is one an `Icon` draws.
pub(crate) fn app_icon(
  name: &str,
  entry_icon: impl FnOnce(&str) -> Option<String>,
  in_theme: impl Fn(&str) -> bool,
  drawable: impl Fn(&Path) -> bool,
) -> Option<IconSource> {
  let name = name.trim();
  match IconSource::parse(name) {
    // A path or a `file://` URI is a file or nothing.
    Some(IconSource::File(path)) => return drawable(&path).then_some(IconSource::File(path)),
    Some(IconSource::Name(_)) => {}
    _ => return None,
  }
  let entry = entry_icon(name);
  let entry = entry
    .as_deref()
    .map(str::trim)
    .filter(|icon| !icon.is_empty());
  if let Some(IconSource::File(path)) = entry.and_then(IconSource::parse)
    && drawable(&path)
  {
    return Some(IconSource::File(path));
  }
  let lower = name.to_lowercase();
  let names: Vec<&str> = entry.into_iter().chain([name, lower.as_str()]).collect();
  let symbolic = names.iter().map(|name| format!("{name}-symbolic"));
  let candidates = names.iter().map(|name| name.to_string()).chain(symbolic);
  candidates
    .filter(|name| !name.contains('/'))
    .find(|name| in_theme(name))
    .map(IconSource::Name)
}
