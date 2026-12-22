//! What the targets in `fuzz/` call, and the test that runs their seeds.
//! Built only for tests and under cargo-fuzz's `--cfg fuzzing`.

use std::path::PathBuf;

use crate::desktop_entries::{Sources, parse};
use crate::pipewire::pod::{self, Bad, Fields, HEADER};

/// Whether `data` is a desktop entry for an application to list.
pub fn desktop_entry(data: &[u8]) -> bool {
  let Ok(text) = std::str::from_utf8(data) else {
    return false;
  };
  let (groups, _) = parse::groups(text);
  let locales = parse::locales("de_DE.UTF-8@euro");
  let path = PathBuf::from("/app.desktop");
  parse::entry("app".into(), path, &groups, &Sources::default(), &locales).is_some()
}

/// Whether `data` starts with a message holding the fields of the
/// registry's `Global`, the event with the most kinds of field. A body cut
/// short is read as far as it goes, as a field with a wrong size would be.
pub fn pod(data: &[u8]) -> bool {
  let global = |body| -> Result<(), Bad> {
    let mut fields = Fields::of(body)?;
    fields.uint()?;
    fields.int()?;
    fields.text()?;
    fields.uint()?;
    fields.dict()?;
    Ok(())
  };
  pod::header(data).is_some_and(|header| {
    let body = &data[HEADER..];
    global(body.get(..header.size).unwrap_or(body)).is_ok()
  })
}

#[cfg(test)]
#[path = "../../../fuzz/seeds.rs"]
mod seeds;

#[test]
fn desktop_entry_seeds() {
  seeds::check("desktop_entry", desktop_entry);
}

#[test]
fn pod_seeds() {
  seeds::check("pod", pod);
}
