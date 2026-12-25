//! The wallpaper: the bundled pictures and the ones in your folder, one pick
//! for the dark theme and one for the light, and the window that draws it.

use std::path::{Path, PathBuf};

use crabshell::prelude::*;

use crate::services::session::in_home;
use crate::settings;
use crate::theme::Theme;

#[derive(Clone, Copy)]
pub struct Walls {
  pub current: Memo<PathBuf>,
  /// The pictures that go with the theme in use.
  pub list: Memo<Vec<PathBuf>>,
  all: Memo<Vec<PathBuf>>,
  /// The light theme's pick, then the dark one's. Empty until there is one.
  picks: Signal<[PathBuf; 2]>,
  dark: Signal<bool>,
}

fn bundled() -> PathBuf {
  Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/wallpapers")
}

fn is_image(path: &Path) -> bool {
  path.extension().and_then(|x| x.to_str()).is_some_and(|e| {
    matches!(
      e.to_ascii_lowercase().as_str(),
      "png" | "jpg" | "jpeg" | "webp"
    )
  })
}

fn stem(path: &Path) -> &str {
  path
    .file_stem()
    .and_then(|s| s.to_str())
    .unwrap_or_default()
}

/// The same picture for the other theme, `lake-frost` for `lake` and back.
fn twin<'a>(path: &Path, all: &'a [PathBuf]) -> Option<&'a PathBuf> {
  let name = match stem(path).strip_suffix("-frost") {
    Some(dark) => dark.to_owned(),
    None => format!("{}-frost", stem(path)),
  };
  all
    .iter()
    .find(|other| other.parent() == path.parent() && stem(other) == name)
}

/// A picture without a twin goes with both themes.
fn fits(path: &Path, all: &[PathBuf], dark: bool) -> bool {
  twin(path, all).is_none() || stem(path).ends_with("-frost") != dark
}

impl Walls {
  pub fn new(cx: &Cx) -> Walls {
    let dark = Theme::get(cx).dark;
    let folders =
      [in_home(settings::WALLPAPERS), bundled()].map(|dir| cx.folder_view(dir).entries());
    let all = cx.memo(move || {
      let mut all = Vec::new();
      for folder in folders {
        folder.with(|entries| {
          all.extend(
            entries
              .iter()
              .filter(|e| !e.is_dir && is_image(&e.path))
              .map(|e| e.path.clone()),
          );
        });
      }
      all
    });
    let list = cx.memo(move || {
      all.with(|all| {
        all
          .iter()
          .filter(|path| fits(path, all, dark.get()))
          .cloned()
          .collect()
      })
    });
    let picks = cx.saved_state("wallpapers", [PathBuf::new(), PathBuf::new()]);
    let current = cx.memo(move || {
      let dark = dark.get();
      let picked = picks.with(|picks| picks[usize::from(dark)].clone());
      if picked.is_file() {
        return picked;
      }
      let light = if dark { "" } else { "-frost" };
      bundled().join(format!("{}{light}.png", settings::FIRST_WALLPAPER))
    });
    cx.share_wallpaper(move || current.get());
    Walls {
      current,
      list,
      all,
      picks,
      dark,
    }
  }

  /// Shows `path`, and its twin once the theme changes.
  pub fn set(self, path: PathBuf) {
    let dark = self.dark.get_untracked();
    let other = self
      .all
      .with_untracked(|all| twin(&path, all).cloned())
      .unwrap_or_else(|| path.clone());
    self.picks.update(|picks| {
      picks[usize::from(dark)] = path;
      picks[usize::from(!dark)] = other;
    });
  }
}

/// The window that draws the wallpaper on one output.
pub fn background(cx: &Cx, output: &Output) -> PanelWindow {
  let (t, walls) = (Theme::get(cx), super::Services::get(cx).walls);
  Wallpaper::new(move || walls.current.get())
    .transition(ImageTransition::none)
    .window(cx, output)
    .namespace("minimal-wallpaper")
    .keyboard_focus(KeyboardFocus::None)
    .mask(Some(Region::empty()))
    .style(move || Style::new().background(t.pal.get().mantle))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn each_theme_lists_its_own_version_and_pictures_without_one() {
    let all = [
      "/w/lake.png",
      "/w/lake-frost.JPG",
      "/w/hill.webp",
      "/other/hill-frost.png",
    ]
    .map(PathBuf::from);
    let shown = |dark| {
      let fitting = all.iter().filter(|path| fits(path, &all, dark));
      fitting.map(|path| stem(path)).collect::<Vec<_>>()
    };
    assert_eq!(shown(true), ["lake", "hill", "hill-frost"]);
    assert_eq!(shown(false), ["lake-frost", "hill", "hill-frost"]);
    assert_eq!(twin(&all[1], &all), Some(&all[0]));
  }

  #[test]
  fn the_first_wallpaper_is_bundled_for_both_themes() {
    for light in ["", "-frost"] {
      let path = bundled().join(format!("{}{light}.png", settings::FIRST_WALLPAPER));
      assert!(path.is_file(), "{}", path.display());
    }
  }

  #[test]
  fn only_pictures_are_listed() {
    assert!(is_image(Path::new("lake.JPG")));
    assert!(!is_image(Path::new("notes.txt")));
  }
}
