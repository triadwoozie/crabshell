//! Fuzzy subsequence matching and ranking for the launcher's clipboard
//! history; apps go through `DesktopEntries::search`, and what matched is
//! highlighted by `DesktopEntries::highlighted`.
//!
//! Every query character has to appear in the text, in order. A match scores
//! more when its letters sit at word starts (first letter, after a space or
//! punctuation, camelCase humps) or form consecutive runs, and a little less
//! for every character skipped in between. The best placement is found with a
//! small dynamic program, so "fm" lands on "File Manager" rather than on the
//! first f and m it meets.

use crabshell::prelude::*;

const BASE: f64 = 10.0; // every matched character
const CONSEC: f64 = 8.0; // follows the previous match directly
const WORD: f64 = 12.0; // starts a word
const FIRST: f64 = 16.0; // starts the whole text
const GAP: f64 = 1.0; // per skipped character between two matches
const NEG: f64 = -1e9;

fn is_word_char(c: char) -> bool {
  c.is_ascii_alphanumeric() || c > '¿'
}

fn bonus(t: &[char], j: usize) -> f64 {
  if j == 0 {
    return FIRST;
  }
  let (p, c) = (t[j - 1], t[j]);
  if !is_word_char(p) {
    return if is_word_char(c) { WORD } else { 0.0 };
  }
  if p.is_ascii_lowercase() && c.is_ascii_uppercase() {
    return WORD - 2.0; // camelCase
  }
  if !p.is_ascii_digit() && c.is_ascii_digit() {
    return 4.0; // qt6 -> 6
  }
  0.0
}

fn lower(c: char) -> char {
  let mut l = c.to_lowercase();
  match (l.next(), l.next()) {
    (Some(one), None) => one,
    _ => c,
  }
}

/// How well `query` matches `text`, or None.
fn score(query: &str, text: &str) -> Option<f64> {
  let q: Vec<char> = query.chars().map(lower).collect();
  let t: Vec<char> = text.chars().collect();
  let tl: Vec<char> = t.iter().map(|c| lower(*c)).collect();
  let (m, n) = (q.len(), t.len());
  if m == 0 {
    return Some(0.0);
  }
  if m > n {
    return None;
  }
  // cheap reject before the real work
  let mut k = 0;
  for c in &tl {
    if k < m && *c == q[k] {
      k += 1;
    }
  }
  if k < m {
    return None;
  }
  let b: Vec<f64> = (0..n).map(|j| bonus(&t, j)).collect();
  // prev[j]: best score with the previous query char matched at j
  let mut prev: Vec<f64> = (0..n)
    .map(|j| {
      if tl[j] == q[0] {
        BASE + b[j] - (j as f64 * 0.5).min(6.0)
      } else {
        NEG
      }
    })
    .collect();
  for qi in q.iter().skip(1) {
    let mut cur = vec![NEG; n];
    // max over k <= j-2 of prev[k] + GAP*k
    let mut run = NEG;
    for j in 1..n {
      if j >= 2 {
        let kk = j - 2;
        if prev[kk] > NEG / 2.0 && prev[kk] + GAP * kk as f64 > run {
          run = prev[kk] + GAP * kk as f64;
        }
      }
      if tl[j] != *qi {
        continue;
      }
      let mut best = NEG;
      if prev[j - 1] > NEG / 2.0 {
        best = prev[j - 1] + CONSEC;
      }
      if run > NEG / 2.0 {
        best = best.max(run - GAP * (j - 1) as f64);
      }
      if best > NEG / 2.0 {
        cur[j] = best + BASE + b[j];
      }
    }
    prev = cur;
  }
  let top = prev.into_iter().fold(NEG, f64::max);
  (top > NEG / 2.0).then(|| top - 0.05 * (n - m) as f64)
}

/// Native clipboard history: newest first; with a query, best match first.
pub fn rank_entries(entries: &[ClipboardEntry], query: &str) -> Vec<ClipboardEntry> {
  let q = query.trim();
  if q.is_empty() {
    return entries.to_vec();
  }
  let mut out: Vec<(f64, usize, &ClipboardEntry)> = entries
    .iter()
    .enumerate()
    .filter_map(|(i, e)| {
      let text = match &e.content {
        ClipboardContent::Text(t) => t.as_str(),
        ClipboardContent::Image(_) => "image png jpeg picture",
        _ => "",
      };
      score(q, text).map(|s| (s, i, e))
    })
    .collect();
  out.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
  out.into_iter().map(|(_, _, e)| e.clone()).collect()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ClipKind {
  Image,
  Link,
  Color,
  Path,
  Text,
}

fn format_bytes(bytes: u64) -> String {
  if bytes >= 1024 * 1024 {
    format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
  } else if bytes >= 1024 {
    format!("{} KiB", (bytes + 512) / 1024)
  } else {
    format!("{bytes} B")
  }
}

/// What a native clipboard entry looks like: its kind, title and subtitle.
pub fn entry_info(entry: &ClipboardEntry) -> (ClipKind, String, String) {
  match &entry.content {
    ClipboardContent::Image(path) => {
      let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_uppercase)
        .unwrap_or_else(|| "IMG".into());
      let size = std::fs::metadata(path)
        .map(|m| format_bytes(m.len()))
        .unwrap_or_default();
      let hint = if size.is_empty() {
        "image".to_owned()
      } else {
        format!("image · {size}")
      };
      (ClipKind::Image, format!("{ext} image"), hint)
    }
    ClipboardContent::Text(raw) => text_clip_info(raw),
    _ => (ClipKind::Text, String::new(), String::new()),
  }
}

pub fn text_clip_info(raw: &str) -> (ClipKind, String, String) {
  let preview: String = raw
    .lines()
    .map(str::trim)
    .filter(|l| !l.is_empty())
    .collect::<Vec<_>>()
    .join(" ");
  let preview = if preview.is_empty() {
    raw.to_owned()
  } else {
    preview
  };
  // on one line, however the text was laid out
  let preview = preview.replace(['\t', '\n'], " ");
  let s = raw.trim();
  let lower = s.to_lowercase();
  let link = ["http://", "https://", "ftp://", "file://"]
    .iter()
    .any(|scheme| lower.starts_with(scheme))
    && !s.contains(char::is_whitespace)
    && s
      .split_once("://")
      .is_some_and(|(_, rest)| !rest.is_empty());
  if link {
    return (ClipKind::Link, preview, "link".into());
  }
  if let Some(info) = super::calc::parse_color(s) {
    return (
      ClipKind::Color,
      preview,
      format!("color · {} · {}", info.hex, info.rgb),
    );
  }
  let path = (s.starts_with('/') || s.starts_with("~/")) && !s.contains(char::is_whitespace);
  if path {
    return (ClipKind::Path, preview, "path".into());
  }
  let lines = raw.lines().count();
  let hint = if lines > 1 {
    format!("text · {lines} lines")
  } else if raw.len() > 80 {
    "text · long".into()
  } else {
    "text".into()
  };
  (ClipKind::Text, preview, hint)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn word_starts_score_best() {
    // the first letters of both words, less the letters between and left over
    let words = BASE + FIRST + BASE + WORD - 4.0 * GAP - 0.5;
    assert_eq!(score("fm", "File Manager"), Some(words));
    assert!(score("xz", "File Manager").is_none());
    assert!(score("fire", "Firefox") > score("fire", "Wi-Fi Reset Fire"));
  }

  #[test]
  fn clips_are_told_apart() {
    assert_eq!(text_clip_info("https://example.com/a").0, ClipKind::Link);
    assert_eq!(text_clip_info("#7aa4e4").0, ClipKind::Color);
    assert_eq!(text_clip_info("rgb(12, 34, 56)").0, ClipKind::Color);
    assert_eq!(text_clip_info("~/notes.txt").0, ClipKind::Path);
    assert_eq!(text_clip_info("hello there").0, ClipKind::Text);
    assert_eq!(text_clip_info("line 1\nline 2").2, "text · 2 lines");
    assert_eq!(text_clip_info("name\tsize\n  total\t3").1, "name size total 3");
  }
}
