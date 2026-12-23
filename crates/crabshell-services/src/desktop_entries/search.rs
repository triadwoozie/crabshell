//! Fuzzy matching for `DesktopEntries::search`: each query character in
//! order, scored higher at word starts and in runs, lower for each
//! character skipped.

use std::collections::BTreeMap;

use crabshell_ui::Span;

use super::DesktopEntry;

/// Each matched character.
const MATCH: f32 = 10.0;
/// A match right after the one before.
const RUN: f32 = 8.0;
/// A match at the start of the text.
const FIRST: f32 = 16.0;
/// A match at the start of a word.
const WORD: f32 = 12.0;
/// Each character skipped between two matches.
const GAP: f32 = 1.0;
/// A launch's weight, up to [`MOST_LAUNCHES`] of them.
const LAUNCH: f32 = 0.4;
const MOST_LAUNCHES: u32 = 20;

/// The apps a launcher shows from `apps` for `query`, best first. An empty
/// query gives them all, most launched first, then by name.
pub(super) fn search(
  apps: &[DesktopEntry],
  query: &str,
  launches: &BTreeMap<String, u32>,
) -> Vec<DesktopEntry> {
  let query: Vec<char> = query.trim().chars().map(lower).collect();
  let launched = |app: &DesktopEntry| launches.get(&app.id).copied().unwrap_or(0);
  let mut found: Vec<(f32, &DesktopEntry)> = apps
    .iter()
    .filter(|app| !app.no_display)
    .filter_map(|app| {
      if query.is_empty() {
        return Some((launched(app) as f32, app));
      }
      let program = app
        .command
        .first()
        .map(|path| path.rsplit('/').next().unwrap_or(path));
      let other = [app.generic_name.as_str()]
        .into_iter()
        .map(|text| (text, 0.7))
        .chain(app.keywords.iter().map(|word| (word.as_str(), 0.55)))
        .chain(program.map(|program| (program, 0.55)));
      let best = std::iter::once((app.name.as_str(), 1.0))
        .chain(other)
        .filter_map(|(text, weight)| Some(score(&query, text)? * weight))
        .reduce(f32::max)?;
      Some((best + launched(app).min(MOST_LAUNCHES) as f32 * LAUNCH, app))
    })
    .collect();
  // Stable, so ties keep the list's order, by name.
  found.sort_by(|a, b| b.0.total_cmp(&a.0));
  found.into_iter().map(|(_, app)| app.clone()).collect()
}

/// The byte offset in `text` of each character `query` matched, as
/// [`score`] placed them; `Some` of none for an empty query.
pub(super) fn matched(query: &str, text: &str) -> Option<Vec<usize>> {
  let query: Vec<char> = query.trim().chars().map(lower).collect();
  if query.is_empty() {
    return Some(Vec::new());
  }
  let (_, places) = placed(&query, text)?;
  let offsets: Vec<usize> = text.char_indices().map(|(at, _)| at).collect();
  Some(places.into_iter().map(|j| offsets[j]).collect())
}

/// `text` in spans: each run of characters `query` matched takes
/// `matched`'s settings, and the runs between are plain.
pub(super) fn highlighted(query: &str, text: &str, matched: Span) -> Vec<Span> {
  let mut hits = self::matched(query, text)
    .unwrap_or_default()
    .into_iter()
    .peekable();
  let mut spans: Vec<Span> = Vec::new();
  let mut last = None;
  for (at, c) in text.char_indices() {
    let hit = hits.next_if_eq(&at).is_some();
    if last != Some(hit) {
      let span = if hit {
        matched.clone()
      } else {
        Span::default()
      };
      spans.push(Span {
        text: String::new(),
        ..span
      });
      last = Some(hit);
    }
    spans.last_mut().expect("a span was pushed").text.push(c);
  }
  if spans.is_empty() {
    spans.push(Span::default());
  }
  spans
}

/// How well `query`, already lowercase, matches `text` as a subsequence
/// ignoring case, or `None` when it doesn't.
fn score(query: &[char], text: &str) -> Option<f32> {
  placed(query, text).map(|(score, _)| score)
}

/// [`score`], with the character index each query character matched.
/// The best placement wins: `best[j]` is the best score with the current
/// query character at `j`, and `from[i][j]` where query character `i - 1`
/// was then.
fn placed(query: &[char], text: &str) -> Option<(f32, Vec<usize>)> {
  // Most texts don't match, and this finds out without allocating.
  let mut rest = text.chars().map(lower);
  if !query.iter().all(|c| rest.any(|other| other == *c)) {
    return None;
  }
  let text: Vec<char> = text.chars().collect();
  let (m, n) = (query.len(), text.len());
  if m == 0 || m > n {
    return None;
  }
  let lowered: Vec<char> = text.iter().copied().map(lower).collect();
  let bonus = |j: usize| match j.checked_sub(1).map(|i| text[i]) {
    None => FIRST,
    Some(before) if !before.is_alphanumeric() && text[j].is_alphanumeric() => WORD,
    Some(before) if before.is_lowercase() && text[j].is_uppercase() => WORD - 2.0,
    _ => 0.0,
  };
  let at = |j: usize, c: char| lowered[j] == c;
  let mut best: Vec<Option<f32>> = (0..n)
    .map(|j| at(j, query[0]).then(|| MATCH + bonus(j) - (j as f32 * 0.5).min(6.0)))
    .collect();
  let mut from = vec![Vec::new()];
  for &c in &query[1..] {
    let (mut next, mut came) = (vec![None; n], vec![0; n]);
    // The best `best[k] + GAP * k` over every k at least two before j,
    // and that k.
    let mut far: Option<(f32, usize)> = None;
    for j in 1..n {
      if j >= 2
        && let Some(score) = best[j - 2]
      {
        let reach = score + GAP * (j - 2) as f32;
        if far.is_none_or(|(far, _)| reach > far) {
          far = Some((reach, j - 2));
        }
      }
      if !at(j, c) {
        continue;
      }
      let run = best[j - 1].map(|score| (score + RUN, j - 1));
      let gap = far.map(|(far, k)| (far - GAP * (j - 1) as f32, k));
      let Some((before, k)) = [run, gap]
        .into_iter()
        .flatten()
        .reduce(|a, b| if b.0 > a.0 { b } else { a })
      else {
        continue;
      };
      (next[j], came[j]) = (Some(before + MATCH + bonus(j)), k);
    }
    best = next;
    from.push(came);
  }
  let (mut j, top) = (best.into_iter().enumerate())
    .filter_map(|(j, score)| Some((j, score?)))
    .reduce(|a, b| if b.1 > a.1 { b } else { a })?;
  let mut places = vec![j; m];
  for i in (1..m).rev() {
    j = from[i][j];
    places[i - 1] = j;
  }
  // A shorter text matched as well ranks first.
  Some((top - 0.05 * (n - m) as f32, places))
}

/// `c` lowercase when that is one character, else as it is.
fn lower(c: char) -> char {
  let mut lower = c.to_lowercase();
  match (lower.next(), lower.next()) {
    (Some(one), None) => one,
    _ => c,
  }
}
