//! The window a notification came from.

use crabshell_wayland::Toplevel;

/// The shortest app name the title rule looks for, so a name such as `a`
/// doesn't match half the titles.
const SHORTEST_TITLE_NAME: usize = 3;

/// `cx.notification_toplevel(n)`, given a notification's desktop entry
/// hint and app name, and the ID of the desktop entry a key names, if
/// one does.
pub(crate) fn notification_toplevel(
  list: &[Toplevel],
  desktop_entry: &str,
  app_name: &str,
  entry_of: impl Fn(&str) -> Option<String>,
) -> Option<u64> {
  let hint = desktop_entry.trim();
  // As sent and without `.desktop`, since some apps add it and Telegram's
  // ID is `org.telegram.desktop`.
  let bare = hint.strip_suffix(".desktop").unwrap_or(hint);
  let hint = if bare.is_empty() { "" } else { hint };
  let name = app_name.trim();
  let keys: Vec<&str> = [hint, bare, name]
    .into_iter()
    .filter(|key| !key.is_empty())
    .collect();
  if keys.is_empty() {
    return None;
  }
  // 1. The same desktop entry.
  let entry = keys.iter().find_map(|key| entry_of(key));
  let same_entry = |window: &Toplevel| {
    let window_entry = || entry_of(&window.app_id);
    entry.is_some() && !window.app_id.is_empty() && window_entry() == entry
  };
  // 2. The same name, ignoring case and anything but letters and digits.
  // A reverse-DNS app id's last part counts against the hint and the
  // name, but never two last parts against each other, as `desktop` in
  // `org.telegram.desktop` says nothing.
  let full: Vec<String> = keys.iter().map(|key| squash(key)).collect();
  let mut ours = full.clone();
  ours.extend([hint, bare].map(|hint| squash(last_part(hint))));
  let same_name = |window: &Toplevel| {
    let id = squash(&window.app_id);
    let last = squash(last_part(&window.app_id));
    let hit = |key: &String, keys: &[String]| !key.is_empty() && keys.contains(key);
    hit(&id, &ours) || hit(&last, &full)
  };
  // 3. The app's name as a whole word in the title.
  let name_lower = name.to_lowercase();
  let in_title = |window: &Toplevel| {
    let long = name_lower.chars().count() >= SHORTEST_TITLE_NAME;
    long && has_word(&window.title.to_lowercase(), &name_lower)
  };
  let rules: [&dyn Fn(&Toplevel) -> bool; 3] = [&same_entry, &same_name, &in_title];
  rules.into_iter().find_map(|rule| {
    let found: Vec<&Toplevel> = list.iter().filter(|window| rule(window)).collect();
    let focused = found.iter().find(|window| window.activated);
    focused.or(found.first()).map(|window| window.id)
  })
}

/// `text` lowercased, with only its letters and digits: `Telegram
/// Desktop`, `TelegramDesktop` and `telegram-desktop` are one name.
fn squash(text: &str) -> String {
  let kept = text.chars().filter(|c| c.is_alphanumeric());
  kept.flat_map(char::to_lowercase).collect()
}

/// What follows the last dot, as `firefox` in `org.mozilla.firefox`.
fn last_part(id: &str) -> &str {
  id.rsplit('.').next().unwrap_or(id)
}

/// Whether `word` is in `text` with no letter or digit right before or
/// after it.
fn has_word(text: &str, word: &str) -> bool {
  let part = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
  text.match_indices(word).any(|(at, _)| {
    let before = text[..at].chars().next_back();
    let after = text[at + word.len()..].chars().next();
    !part(before) && !part(after)
  })
}
