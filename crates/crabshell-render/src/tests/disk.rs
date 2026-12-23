//! Filtered pictures kept on disk: read back instead of made again, made
//! again when anything in their key changes, and bounded.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, SystemTime};

use crabshell_ui::{Align, Color, Fit, Image, ImageFilters, Row};

use super::{Scene, fixture};
use crate::disk::{MAGIC, evict, kept_or_filtered};
use crate::images::Encoded;

/// An empty directory of its own for `name`.
fn scratch(name: &str) -> PathBuf {
  let dir = std::env::temp_dir().join(format!("crabshell-disk-{}-{name}", std::process::id()));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).expect("a scratch directory");
  dir
}

/// The pictures kept under `home`.
fn kept(home: &Path) -> Vec<PathBuf> {
  let mut files: Vec<_> = std::fs::read_dir(home.join("crabshell/images"))
    .map(|entries| {
      entries
        .filter_map(|entry| Some(entry.ok()?.path()))
        .collect()
    })
    .unwrap_or_default();
  files.sort();
  files
}

const WASHED: ImageFilters = ImageFilters::new()
  .dither(4)
  .wash(Color::rgba(0, 0, 255, 64));

fn make(home: &Path, source: &Encoded, filters: &ImageFilters) -> tiny_skia::Pixmap {
  kept_or_filtered(Some(home), source, (300, 256), Fit::Cover, filters, 1.0).expect("made")
}

#[test]
fn a_filtered_picture_is_kept_and_read_back_instead_of_made_again() {
  let home = scratch("kept");
  let file = home.join("stripes.png");
  std::fs::copy(fixture("stripes.png"), &file).expect("copied");
  let source = Encoded::File(file.clone());
  let made = make(&home, &source, &WASHED);
  let [entry] = &kept(&home)[..] else {
    panic!("one picture kept: {:?}", kept(&home));
  };
  // What is read back is the file's pixels, not a picture made again.
  let mut bytes = std::fs::read(entry).expect("kept");
  let at = bytes.len() - made.data().len();
  assert!(bytes[at..] == *made.data(), "the pixels as made");
  bytes[at..at + 4].copy_from_slice(&[1, 2, 3, 255]);
  std::fs::write(entry, &bytes).expect("rewritten");
  assert_eq!(make(&home, &source, &WASHED).data()[..4], [1, 2, 3, 255]);
  // Reading it marks it used, so it is the last to go.
  let old = SystemTime::now() - Duration::from_secs(3600);
  let file_of = |path| {
    std::fs::File::options()
      .write(true)
      .open(path)
      .expect("open")
  };
  file_of(entry).set_modified(old).expect("aged");
  make(&home, &source, &WASHED);
  let used = std::fs::metadata(entry).and_then(|data| data.modified());
  assert!(used.expect("a time") > old + Duration::from_secs(60));

  // Other filters are another picture; the first stays.
  let dimmer = WASHED.brightness(0.5);
  assert!(make(&home, &source, &dimmer).data() != made.data());
  assert_eq!(kept(&home).len(), 2);

  // A file rewritten has another time and length, so it is made again.
  std::fs::copy(fixture("bands.png"), &file).expect("rewritten");
  let again = make(&home, &source, &WASHED);
  assert!(again.data() != made.data());
  assert_eq!(kept(&home).len(), 3);
  let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn a_kept_picture_cut_short_or_of_another_key_is_made_again() {
  let home = scratch("bad");
  let source = Encoded::File(fixture("stripes.png"));
  let made = make(&home, &source, &WASHED);
  let [entry] = &kept(&home)[..] else {
    panic!("one picture kept");
  };
  let whole = std::fs::read(entry).expect("kept");
  for bad in [
    whole[..whole.len() - 1].to_vec(),
    [&whole[..], &[0]].concat(),
    // Another key, with other pixels that must not show.
    {
      let mut other = whole.clone();
      other[MAGIC.len()] ^= 1;
      let last = other.len() - 1;
      other[last] ^= 1;
      other
    },
  ] {
    std::fs::write(entry, &bad).expect("spoiled");
    assert!(make(&home, &source, &WASHED).data() == made.data());
    assert!(std::fs::read(entry).expect("kept again") == whole);
  }
  let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn a_picture_compiled_into_the_config_is_kept_by_what_its_bytes_hold() {
  let home = scratch("bundled");
  // Two builds hold the same bytes at two addresses.
  let bundled = |name| {
    let bytes = std::fs::read(fixture(name)).expect("fixture");
    Encoded::Bytes(crate::images::Static(Vec::leak(bytes)))
  };
  let made = make(&home, &bundled("stripes.png"), &WASHED);
  let [entry] = &kept(&home)[..] else {
    panic!("one picture kept: {:?}", kept(&home));
  };
  let mut bytes = std::fs::read(entry).expect("kept");
  let at = bytes.len() - made.data().len();
  bytes[at..at + 4].copy_from_slice(&[1, 2, 3, 255]);
  std::fs::write(entry, &bytes).expect("rewritten");
  let read = make(&home, &bundled("stripes.png"), &WASHED);
  assert_eq!(read.data()[..4], [1, 2, 3, 255], "read back");
  // Other bytes are another picture.
  assert!(make(&home, &bundled("bands.png"), &WASHED).data() != made.data());
  assert_eq!(kept(&home).len(), 2);
  let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn plain_and_small_pictures_are_not_kept() {
  let home = scratch("not-kept");
  let file = Encoded::File(fixture("stripes.png"));
  let plain = ImageFilters::new().decode_size((100, 100));
  make(&home, &file, &plain);
  kept_or_filtered(Some(&home), &file, (255, 256), Fit::Cover, &WASHED, 1.0).expect("small");
  assert!(kept(&home).is_empty(), "{:?}", kept(&home));
  let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn the_pictures_used_longest_ago_go_first_past_the_limit() {
  let dir = scratch("evict");
  let now = SystemTime::now();
  let ages = [("a", 30), ("b", 20), ("c", 10), ("d", 40)];
  // What a shell that crashed while writing left goes too.
  for (name, age) in ages.into_iter().chain([("f.2.part", 2 * 60 * 60)]) {
    let path = dir.join(name);
    std::fs::write(&path, [0; 100]).expect("written");
    let file = std::fs::File::options()
      .write(true)
      .open(&path)
      .expect("open");
    file
      .set_modified(now - Duration::from_secs(age))
      .expect("aged");
  }
  // One being written is never counted or removed.
  std::fs::write(dir.join("e.1.part"), [0; 100]).expect("written");
  // `d` is the oldest, but it is the one kept just now.
  evict(&dir, &dir.join("d"), 250);
  let mut left: Vec<_> = std::fs::read_dir(&dir)
    .expect("read")
    .map(|entry| {
      entry
        .expect("entry")
        .file_name()
        .into_string()
        .expect("utf-8")
    })
    .collect();
  left.sort();
  assert_eq!(left, ["c", "d", "e.1.part"]);
  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_renderer_given_a_cache_home_keeps_a_filtered_image_it_draws() {
  let home = scratch("renderer");
  let dithered = || {
    let image = Image::new(fixture("stripes.png"))
      .width(300)
      .height(300)
      .dither(4);
    Row::new().align(Align::Start).child(image)
  };
  // A picture this large is made on the decode worker, which keeps it.
  let mut scene = Scene::new();
  scene.renderer.decode_off_thread();
  scene.renderer.set_cache_home(Some(home.clone()));
  let window = scene.window(scene.panel().child(dithered()), 300.0, 300.0);
  scene.full(&window, 1.0);
  let (sender, woken) = mpsc::channel();
  scene.renderer.wake_when_decoded(move || {
    let _ = sender.send(());
  });
  woken
    .recv_timeout(Duration::from_secs(20))
    .expect("the worker wakes the loop");
  scene.renderer.take_decoded();
  assert_eq!(kept(&home).len(), 1);
  let drawn = scene.full(&window, 1.0);
  // A renderer of a later start, making it on the loop's thread, draws
  // the same from what was kept.
  let entry = kept(&home).remove(0);
  let mut bytes = std::fs::read(&entry).expect("kept");
  let pixels = bytes.len() - 4;
  bytes[pixels..].copy_from_slice(&[1, 2, 3, 255]);
  std::fs::write(&entry, &bytes).expect("rewritten");
  let mut later = Scene::new();
  later.renderer.set_cache_home(Some(home.clone()));
  let window = later.window(later.panel().child(dithered()), 300.0, 300.0);
  let read = later.full(&window, 1.0);
  assert_eq!(read.pixel(299, 299), [1, 2, 3, 255], "the pixel kept");
  assert!(read.pixels[..read.pixels.len() - 4] == drawn.pixels[..drawn.pixels.len() - 4]);
  let _ = std::fs::remove_dir_all(&home);
}
