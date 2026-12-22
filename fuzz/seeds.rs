//! The seed test `crabshell-render`, `crabshell-services` and `crabshell`
//! share. It runs on stable with the other tests, without cargo-fuzz.

/// Runs `accepts` on every file in `fuzz/seeds/<target>`. It must accept
/// `ok-*` and refuse `bad-*`, and not panic on either cut short anywhere.
pub(super) fn check(target: &str, accepts: fn(&[u8]) -> bool) {
  let seeds = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fuzz/seeds");
  let (mut ok, mut bad) = (0, 0);
  for file in std::fs::read_dir(format!("{seeds}/{target}")).expect("the target's seeds") {
    let path = file.expect("a seed").path();
    let name = path.file_name().expect("a name").to_string_lossy();
    let data = std::fs::read(&path).expect("a seed's bytes");
    match name.split_once('-') {
      Some(("ok", _)) => ok += 1,
      Some(("bad", _)) => bad += 1,
      _ => panic!("{target}/{name} starts with neither ok- nor bad-"),
    }
    assert_eq!(accepts(&data), name.starts_with("ok-"), "{target}/{name}");
    for end in 0..data.len() {
      accepts(&data[..end]);
    }
  }
  assert!(ok > 0 && bad > 0, "{target} needs seeds of both kinds");
}
