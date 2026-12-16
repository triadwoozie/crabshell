//! Native wallpaper service: draws the desktop wallpaper on Layer::Background
//! per output, manages the ~/.config/{sway,hypr}/wallpaper symlink, dark/light
//! variant twin matching, shares the wallpaper with the greeter, and keeps
//! 1080p JPEG previews for 1080p outputs.

use std::collections::HashSet;
use std::fs::{self, Permissions};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crabshell::prelude::*;

use crate::services::{Compositor, compositor};
use crate::theme::{Theme, home, state_dir};

const CACHE_SCRIPT: &str = r#"
import os, sys
from PIL import Image, ImageOps

previews_dir, payload = sys.argv[1], sys.argv[2]
os.makedirs(previews_dir, exist_ok=True)
pid = os.getpid()

for line in payload.splitlines():
    if not line:
        continue
    src, key = line.split("\t", 1)
    prev_dst = os.path.join(previews_dir, key)
    if os.path.isfile(prev_dst):
        continue
    try:
        with Image.open(src) as raw:
            im = ImageOps.exif_transpose(raw).convert("RGB")
            out = ImageOps.fit(im, (1920, 1080), Image.Resampling.LANCZOS)
            tmp = f"{prev_dst}.tmp.{pid}"
            out.save(tmp, format="JPEG", quality=92, optimize=True)
            os.replace(tmp, prev_dst)
    except Exception:
        pass
"#;

#[derive(Clone, Copy)]
pub struct Walls {
  pub current: Signal<Option<PathBuf>>,
  pub list: Memo<Vec<PathBuf>>,
  previews_rev: Signal<u32>,
  dark: Memo<bool>,
}

/// The size of the preview JPEGs.
const PREVIEW_W: u32 = 1920;
const PREVIEW_H: u32 = 1080;

fn wall_dirs() -> [PathBuf; 2] {
  [
    home().join("Pictures/Wallpapers"),
    Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/wallpapers"),
  ]
}

fn wall_link() -> PathBuf {
  match compositor() {
    Compositor::Sway => home().join(".config/sway/wallpaper"),
    Compositor::Hyprland => home().join(".config/hypr/wallpaper"),
  }
}

fn cache_root() -> PathBuf {
  std::env::var_os("XDG_CACHE_HOME")
    .filter(|v| !v.is_empty())
    .map(PathBuf::from)
    .unwrap_or_else(|| home().join(".cache"))
    .join("rime")
}

fn previews_dir() -> PathBuf {
  cache_root().join("wall-previews")
}

fn is_image(path: &Path) -> bool {
  path
    .extension()
    .and_then(|x| x.to_str())
    .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "webp"))
}

fn is_frost(path: &Path) -> bool {
  path
    .file_stem()
    .and_then(|s| s.to_str())
    .is_some_and(|s| s.ends_with("-frost"))
}

fn fits(path: &Path, dark: bool) -> bool {
  is_frost(path) == !dark
}

fn variant_name(dark: bool) -> &'static str {
  if dark { "rime" } else { "rime-frost" }
}

fn saved_for(dark: bool) -> Option<PathBuf> {
  let raw = fs::read_to_string(state_dir().join(format!("wallpaper-{}", variant_name(dark)))).ok()?;
  let trimmed = raw.trim();
  if trimmed.is_empty() {
    return None;
  }
  let p = PathBuf::from(trimmed);
  fs::canonicalize(&p).ok().or(Some(p)).filter(|p| p.is_file())
}

fn first_matching(dirs: [PathBuf; 2], dark: bool) -> Option<PathBuf> {
  let images: Vec<PathBuf> = dirs
    .iter()
    .filter_map(|dir| fs::read_dir(dir).ok())
    .flat_map(|entries| {
      let mut paths: Vec<_> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && is_image(path))
        .collect();
      paths.sort();
      paths
    })
    .collect();
  images
    .iter()
    .find(|p| fits(p, dark))
    .or_else(|| images.first())
    .cloned()
}

fn resolve_initial(dark: bool) -> Option<PathBuf> {
  fs::canonicalize(wall_link())
    .ok()
    .filter(|p| p.is_file())
    .or_else(|| saved_for(dark))
    .or_else(|| first_matching(wall_dirs(), dark))
}

fn twin_for(path: &Path, dark: bool) -> Option<PathBuf> {
  let parent = path.parent()?;
  let stem = path.file_stem()?.to_str()?;
  let twin_stem = if dark {
    stem.strip_suffix("-frost")?.to_owned()
  } else {
    format!("{stem}-frost")
  };
  if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
    let same_ext = parent.join(format!("{twin_stem}.{ext}"));
    if same_ext.is_file() && is_image(&same_ext) {
      return Some(same_ext);
    }
  }
  for ext in ["png", "jpg", "jpeg", "webp"] {
    let cand = parent.join(format!("{twin_stem}.{ext}"));
    if cand.is_file() {
      return Some(cand);
    }
  }
  None
}

fn atomic_symlink(target: &Path, link: &Path) {
  let Some(parent) = link.parent() else { return };
  let _ = fs::create_dir_all(parent);
  let name = link.file_name().and_then(|n| n.to_str()).unwrap_or("wallpaper");
  let tmp = parent.join(format!(".{name}.tmp.{}", std::process::id()));
  let _ = fs::remove_file(&tmp);
  if symlink(target, &tmp).is_ok() && fs::rename(&tmp, link).is_err() {
    let _ = fs::remove_file(&tmp);
  }
}

fn ensure_world_readable(path: &Path) {
  let [personal, _] = wall_dirs();
  let dir = fs::canonicalize(&personal).unwrap_or(personal);
  if !path.starts_with(&dir) {
    return;
  }
  if let Ok(meta) = fs::metadata(path) {
    let mode = meta.permissions().mode();
    if mode & 0o444 != 0o444 {
      let _ = fs::set_permissions(path, Permissions::from_mode(mode | 0o444));
    }
  }
}

fn fnv1a_key(file_name: &str, size: u64, mtime_nanos: u128) -> String {
  let mut h: u64 = 0xcbf29ce484222325;
  let mut feed = |bytes: &[u8]| {
    for &b in bytes {
      h ^= u64::from(b);
      h = h.wrapping_mul(0x100000001b3);
    }
  };
  feed(file_name.as_bytes());
  feed(&[0]);
  feed(&size.to_le_bytes());
  feed(&mtime_nanos.to_le_bytes());
  format!("{h:016x}.jpg")
}

fn cache_key(path: &Path) -> Option<String> {
  let meta = fs::metadata(path).ok()?;
  let name = path.file_name()?.to_str()?;
  let mtime_nanos = meta
    .modified()
    .ok()
    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
    .map_or(0_u128, |d| d.as_nanos());
  Some(fnv1a_key(name, meta.len(), mtime_nanos))
}

fn prune_cache(dir: &Path, keep: &HashSet<String>) {
  let Ok(entries) = fs::read_dir(dir) else {
    return;
  };
  for entry in entries.filter_map(Result::ok) {
    let name = entry.file_name();
    let Some(s) = name.to_str() else { continue };
    let stale_jpg = s.ends_with(".jpg") && !keep.contains(s);
    let stale_tmp = s.contains(".tmp.");
    if stale_jpg || stale_tmp {
      let _ = fs::remove_file(entry.path());
    }
  }
}

impl Walls {
  pub fn new(cx: &Cx) -> Walls {
    let t = Theme::get(cx);
    let dark = cx.memo(move || t.pal.get().dark);
    let [personal, bundled] = wall_dirs().map(|dir| cx.folder_view(dir).entries());
    let paths = cx.memo(move || {
      personal.with(|personal| {
        bundled.with(|bundled| {
          let mut paths: Vec<_> = personal
            .iter()
            .chain(bundled)
            .filter(|e| !e.is_dir && is_image(&e.path))
            .map(|e| e.path.clone())
            .collect();
          paths.sort();
          paths
        })
      })
    });
    let list = cx.memo(move || {
      let dark = dark.get();
      paths.with(|paths| paths.iter().filter(|path| fits(path, dark)).cloned().collect())
    });
    let current = cx.signal(resolve_initial(dark.get_untracked()));
    let previews_rev = cx.signal(0_u32);

    // shortcut: 1080p previews made by Python and Pillow, so 1080p outputs skip the
    // full file's decode; drop them once `Wallpaper` keeps an unfiltered decode on disk.
    // Lazily generate missing preview (1920x1080) JPEGs in one background
    // process; spawn nothing when all exist.
    let cache_jobs = cx.signal(String::new());
    let cache_proc = cx
      .process(move || {
        [
          "python3".to_owned(),
          "-c".to_owned(),
          CACHE_SCRIPT.to_owned(),
          previews_dir().to_string_lossy().into_owned(),
          cache_jobs.get_untracked(),
        ]
      })
      .stopped();
    let cache_status = cache_proc.exit_status();
    cx.effect(move || {
      if cache_status.get().is_some() {
        previews_rev.update(|r| *r = r.wrapping_add(1));
      }
    });
    cx.effect(move || {
      let p_dir = previews_dir();
      let mut keep = HashSet::new();
      let mut missing = String::new();
      paths.with(|paths| {
        for path in paths {
          let Some(key) = cache_key(path) else { continue };
          if !p_dir.join(&key).is_file() {
            missing.push_str(&path.to_string_lossy());
            missing.push('\t');
            missing.push_str(&key);
            missing.push('\n');
          }
          keep.insert(key);
        }
      });
      if !keep.is_empty() {
        prune_cache(&p_dir, &keep);
      }
      if !missing.is_empty() {
        cache_jobs.set(missing);
        cache_proc.restart();
      }
    });

    let walls = Walls {
      current,
      list,
      previews_rev,
      dark,
    };

    // React to dark/light theme flips natively via match_variant.
    let mut first = true;
    cx.effect(move || {
      let is_dark = dark.get();
      if !std::mem::take(&mut first) {
        walls.match_variant(is_dark);
      }
    });

    cx.share_wallpaper(move || current.get().unwrap_or_default());

    walls
  }

  fn apply(self, path: PathBuf, dark: bool, clear_standin: bool) {
    let canonical = fs::canonicalize(&path).unwrap_or(path);
    if !canonical.is_file() {
      return;
    }
    let state = state_dir();
    let _ = fs::create_dir_all(&state);
    if clear_standin {
      let _ = fs::remove_file(state.join("standin"));
    }
    atomic_symlink(&canonical, &wall_link());
    ensure_world_readable(&canonical);
    let line = format!("{}\n", canonical.display());
    let _ = fs::write(state.join(format!("wallpaper-{}", variant_name(dark))), &line);
    let _ = fs::write(state.join("wallpaper-current"), &line);
    self.current.set(Some(canonical));
  }

  pub fn set(self, path: PathBuf) {
    self.apply(path, self.dark.get_untracked(), true);
  }

  pub fn restore(self) {
    let dark = self.dark.get_untracked();
    if let Some(p) = resolve_initial(dark) {
      self.current.set(Some(p));
    }
  }

  pub fn match_variant(self, dark: bool) {
    let state = state_dir();
    let cur = self
      .current
      .get_untracked()
      .or_else(|| fs::canonicalize(wall_link()).ok())
      .filter(|p| p.is_file());
    let last = saved_for(dark);
    let standin = fs::read_to_string(state.join("standin"))
      .ok()
      .map(|s| PathBuf::from(s.trim()))
      .filter(|p| !p.as_os_str().is_empty());
    let _ = fs::remove_file(state.join("standin"));

    // 1. Current wallpaper already fits the target variant.
    if let Some(ref c) = cur
      && fits(c, dark)
    {
      self.apply(c.clone(), dark, false);
      return;
    }
    // 2. Undo a temporary standin back to the saved wallpaper for this variant.
    if cur.is_some()
      && cur == standin
      && let Some(ref l) = last
      && fits(l, dark)
    {
      self.apply(l.clone(), dark, false);
      return;
    }
    // 3. Dark/light -frost twin matching.
    if let Some(ref c) = cur
      && let Some(twin) = twin_for(c, dark)
    {
      self.apply(twin, dark, false);
      return;
    }
    // 4. Last saved for this variant, else the first matching personal or bundled wallpaper.
    let pick = last
      .filter(|p| fits(p, dark))
      .or_else(|| first_matching(wall_dirs(), dark));
    if let Some(pick) = pick {
      self.apply(pick.clone(), dark, false);
      let _ = fs::write(state.join("standin"), format!("{}\n", pick.display()));
    } else if let Some(c) = cur {
      self.apply(c, dark, false);
    }
  }

  /// What the desktop shows on a `w`×`h` output: the wallpaper, as its 1080p
  /// preview when the output fits that.
  fn shown_on(self, w: u32, h: u32) -> Option<PathBuf> {
    let use_preview = w <= PREVIEW_W && h <= PREVIEW_H;
    self
      .current
      .get()
      .map(|p| if use_preview { self.preview_for(&p) } else { p })
  }

  pub fn preview_for(self, path: &Path) -> PathBuf {
    let _ = self.previews_rev.get();
    cache_key(path)
      .map(|k| previews_dir().join(k))
      .filter(|p| p.is_file())
      .unwrap_or_else(|| path.to_path_buf())
  }
}

/// Native per-output wallpaper surface on Layer::Background.
pub fn background(cx: &Cx, output: &Output) -> PanelWindow {
  let (t, walls) = (Theme::get(cx), super::Services::get(cx).walls);
  let outputs = cx.outputs();
  let name = output.name();
  let size = cx.memo(move || {
    outputs.with(|all| {
      all
        .iter()
        .find(|o| o.name == name)
        .map_or((PREVIEW_W, PREVIEW_H), |o| (o.width, o.height))
    })
  });
  Wallpaper::new(move || {
    let (w, h) = size.get();
    walls.shown_on(w, h).unwrap_or_default()
  })
  .transition(move || {
    if t.solid.get() {
      ImageTransition::none()
    } else {
      ImageTransition::crossfade(Transition::new(260).easing(Easing::OutCubic))
    }
  })
  .window(cx, output)
  .namespace("rime-wallpaper")
  .keyboard_focus(KeyboardFocus::None)
  .mask(Some(Region::empty()))
  .style(move || Style::new().background(t.pal.get().base))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn bundled_wallpapers_cover_both_themes() {
    let [_, bundled] = wall_dirs();
    let absent_personal_folder = bundled.join("missing-personal-wallpapers");
    for dark in [true, false] {
      let selected = first_matching([absent_personal_folder.clone(), bundled.clone()], dark)
        .expect("the preset has a wallpaper for each theme");
      assert!(selected.starts_with(&bundled));
      assert!(fits(&selected, dark));
    }
    let city = bundled.join("city-rime.png");
    let frost = bundled.join("city-rime-frost.png");
    assert_eq!(twin_for(&city, false), Some(frost.clone()));
    assert_eq!(twin_for(&frost, true), Some(city));
  }

  #[test]
  fn fnv1a_key_is_deterministic_and_sensitive() {
    let a = fnv1a_key("balcony-rime.png", 1024, 999_000);
    let b = fnv1a_key("balcony-rime.png", 1024, 999_000);
    let c = fnv1a_key("balcony-rime.png", 1025, 999_000);
    let d = fnv1a_key("balcony-rime-frost.png", 1024, 999_000);
    assert_eq!(a, b);
    assert_ne!(a, c);
    assert_ne!(a, d);
    assert!(a.ends_with(".jpg"));
    assert_eq!(a.len(), 20);
  }

  #[test]
  fn detects_image_and_variant_fit() {
    let dark = Path::new("city-rime.png");
    let frost = Path::new("city-rime-frost.JPG");
    assert!(is_image(dark));
    assert!(is_image(frost));
    assert!(!is_image(Path::new("notes.txt")));
    assert!(fits(dark, true));
    assert!(!fits(dark, false));
    assert!(fits(frost, false));
    assert!(!fits(frost, true));
  }
}
