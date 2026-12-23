//! Native wallpaper service: draws the desktop wallpaper on Layer::Background
//! per output, manages the ~/.config/{sway,hypr}/wallpaper symlink, dark/light
//! variant twin matching, and shares the wallpaper with the greeter.

use std::fs::{self, Permissions};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use crabshell::prelude::*;

use crate::services::{Compositor, compositor};
use crate::theme::{Theme, home, state_dir};

#[derive(Clone, Copy)]
pub struct Walls {
  pub current: Signal<Option<PathBuf>>,
  pub list: Memo<Vec<PathBuf>>,
  dark: Memo<bool>,
}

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

    let walls = Walls { current, list, dark };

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

}

/// Native per-output wallpaper surface on Layer::Background.
pub fn background(cx: &Cx, output: &Output) -> PanelWindow {
  let (t, walls) = (Theme::get(cx), super::Services::get(cx).walls);
  Wallpaper::new(move || walls.current.get().unwrap_or_default())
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
