//! Fuzzy subsequence matching and ranking for the launcher's clipboard
//! history; apps go through `DesktopEntries::search`.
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
pub const NEG: f64 = -1e9;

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

/// The score and the index of each matched character, or None.
pub fn find(query: &str, text: &str) -> Option<(f64, Vec<usize>)> {
  let q: Vec<char> = query.chars().map(lower).collect();
  let t: Vec<char> = text.chars().collect();
  let tl: Vec<char> = t.iter().map(|c| lower(*c)).collect();
  let (m, n) = (q.len(), t.len());
  if m == 0 {
    return Some((0.0, Vec::new()));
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
  let mut back: Vec<Vec<isize>> = vec![Vec::new()];
  for qi in q.iter().skip(1) {
    let mut cur = vec![NEG; n];
    let mut bk = vec![-1_isize; n];
    // max over k <= j-2 of prev[k] + GAP*k
    let (mut run, mut run_k) = (NEG, -1_isize);
    for j in 1..n {
      if j >= 2 {
        let kk = j - 2;
        if prev[kk] > NEG / 2.0 && prev[kk] + GAP * kk as f64 > run {
          run = prev[kk] + GAP * kk as f64;
          run_k = kk as isize;
        }
      }
      if tl[j] != *qi {
        continue;
      }
      let (mut best, mut best_k) = (NEG, -1_isize);
      if prev[j - 1] > NEG / 2.0 {
        best = prev[j - 1] + CONSEC;
        best_k = j as isize - 1;
      }
      if run_k >= 0 && run - GAP * (j - 1) as f64 > best {
        best = run - GAP * (j - 1) as f64;
        best_k = run_k;
      }
      if best_k < 0 {
        continue;
      }
      cur[j] = best + BASE + b[j];
      bk[j] = best_k;
    }
    prev = cur;
    back.push(bk);
  }
  let (mut end, mut top) = (-1_isize, NEG);
  for (j, s) in prev.iter().enumerate() {
    if *s > top {
      top = *s;
      end = j as isize;
    }
  }
  if end < 0 || top <= NEG / 2.0 {
    return None;
  }
  let mut hits = vec![0; m];
  let mut j = end;
  for i in (0..m).rev() {
    hits[i] = j as usize;
    if i > 0 {
      j = back[i][j as usize];
    }
  }
  Some((top - 0.05 * (n - m) as f64, hits))
}

/// Spans for `text` with the matched characters bold and in `color`.
pub fn mark(text: &str, hits: Option<&[usize]>, color: Color) -> Vec<Span> {
  let mut spans = Vec::new();
  let (mut run, mut run_hit) = (String::new(), false);
  let mut h = 0;
  for (j, c) in text.chars().enumerate() {
    let hit = hits.is_some_and(|hits| h < hits.len() && hits[h] == j);
    if hit {
      h += 1;
    }
    if hit != run_hit && !run.is_empty() {
      spans.push(if run_hit {
        Span::new(std::mem::take(&mut run)).bold().color(color)
      } else {
        Span::new(std::mem::take(&mut run))
      });
    }
    run_hit = hit;
    run.push(if c == '\t' || c == '\n' { ' ' } else { c });
  }
  if !run.is_empty() {
    spans.push(if run_hit {
      Span::new(run).bold().color(color)
    } else {
      Span::new(run)
    });
  }
  spans
}

/// `text` with `query` highlighted, or plain when the query doesn't match it.
pub fn highlight(text: &str, query: &str, color: Color) -> Vec<Span> {
  let found = if query.is_empty() {
    None
  } else {
    find(query, text)
  };
  mark(text, found.as_ref().map(|(_, hits)| hits.as_slice()), color)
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
      find(q, text).map(|(s, _)| (s, i, e))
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
  fn fm_lands_on_word_starts() {
    let (_, hits) = find("fm", "File Manager").unwrap();
    assert_eq!(hits, vec![0, 5]);
    assert!(find("xz", "File Manager").is_none());
    assert!(find("fire", "Firefox").unwrap().0 > find("fire", "Wi-Fi Reset Fire").unwrap().0);
  }

  #[test]
  fn clips_are_told_apart() {
    assert_eq!(text_clip_info("https://example.com/a").0, ClipKind::Link);
    assert_eq!(text_clip_info("#7aa4e4").0, ClipKind::Color);
    assert_eq!(text_clip_info("rgb(12, 34, 56)").0, ClipKind::Color);
    assert_eq!(text_clip_info("~/notes.txt").0, ClipKind::Path);
    assert_eq!(text_clip_info("hello there").0, ClipKind::Text);
    assert_eq!(text_clip_info("line 1\nline 2").2, "text · 2 lines");
  }

  #[test]
  fn marks_split_runs() {
    let spans = mark("abc", Some(&[1]), Color::rgb(0, 0, 0));
    assert_eq!(spans.len(), 3);
  }
}
