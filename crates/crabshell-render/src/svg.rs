//! SVGs, read under caps: an icon or a picture may come from any program.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use resvg::usvg;
pub(crate) use resvg::usvg::Tree;
use tiny_skia::{Pixmap, Transform};

use crate::images::Format;

/// Maximum nesting depth for embedded `data:image/svg+xml` images.
const MAX_SVG_DATA_DEPTH: usize = 4;

/// Maximum embedded `data:` images resolved in one SVG.
const MAX_SVG_DATA_IMAGES: usize = 32;

/// What every number in an SVG's shapes must stay below. usvg cuts an arc
/// into more curves the larger its radius, so one past this could take
/// gigabytes.
const MAX_SVG_NUMBER: f64 = 1e9;

/// Draws `tree` into `pixmap` through `transform`.
pub(crate) fn render(tree: &Tree, transform: Transform, pixmap: &mut Pixmap) {
  resvg::render(tree, transform, &mut pixmap.as_mut());
}

/// Parses an SVG that may only embed capped `data:` images and uses no filters.
pub(crate) fn svg_tree(data: &[u8]) -> Result<Tree, String> {
  // Refuse gzipped SVGZ so decompression bombs cannot slip in even if a
  // downstream dependency enables `usvg/svgz`.
  if data.starts_with(&[0x1f, 0x8b]) {
    return Err(String::from("compressed SVGZ is not supported"));
  }
  let depth = Arc::new(AtomicUsize::new(0));
  let count = Arc::new(AtomicUsize::new(0));
  let pixels = Arc::new(AtomicU64::new(0));
  let refused: Arc<OnceLock<String>> = Arc::new(OnceLock::new());
  let resolve_refused = Arc::clone(&refused);
  // An `<image>` naming a file would read anything on the machine, pipes
  // included, so only capped `data:` URLs are loaded.
  let options = usvg::Options {
    image_href_resolver: usvg::ImageHrefResolver {
      resolve_data: Box::new(move |mime, embedded, opts| {
        resolve_svg_data(
          mime,
          embedded,
          opts,
          &depth,
          &count,
          &pixels,
          &resolve_refused,
        )
      }),
      resolve_string: Box::new(|_, _| None),
    },
    ..usvg::Options::default()
  };
  let tree =
    usvg::Tree::from_xmltree(&svg_xml(data)?, &options).map_err(|error| error.to_string())?;
  // A filter can take hours to render at a tiny size, and icons don't
  // need them. This covers masks, patterns and embedded SVG images too.
  if !tree.filters().is_empty() {
    return Err(String::from("the SVG uses a filter, which icons may not"));
  }
  if let Some(reason) = refused.get() {
    return Err(reason.clone());
  }
  Ok(tree)
}

/// The XML of the SVG `data`, read as `usvg::Tree::from_data` does, refused
/// if a shape's number is [`MAX_SVG_NUMBER`] or more, or a radius is in
/// `em` or `ex`, which a font size multiplies, or could be in `%` of a
/// viewport that nested ones past 100% grew.
fn svg_xml(data: &[u8]) -> Result<usvg::roxmltree::Document<'_>, String> {
  let text = std::str::from_utf8(data).map_err(|error| error.to_string())?;
  let options = usvg::roxmltree::ParsingOptions {
    allow_dtd: true,
    ..Default::default()
  };
  let xml = usvg::roxmltree::Document::parse_with_options(text, options)
    .map_err(|error| error.to_string())?;
  let viewports = ["svg", "symbol", "use"];
  let refused = |node: usvg::roxmltree::Node, name: &str, value: &str| match name {
    "width" | "height" if viewports.contains(&node.tag_name().name()) && past_whole(value) => true,
    "r" | "rx" | "ry" if value.contains("em") || value.contains("ex") => true,
    "d" | "r" | "rx" | "ry" | "width" | "height" | "viewBox" => holds_huge_number(value),
    _ => false,
  };
  let mut nodes = xml.descendants();
  if nodes.any(|node| {
    let mut attributes = node.attributes();
    attributes.any(|attribute| refused(node, attribute.name(), attribute.value()))
  }) {
    return Err(format!(
      "the SVG has a shape with a number of {MAX_SVG_NUMBER} or more, a radius in em or a \
       viewport past 100%"
    ));
  }
  Ok(xml)
}

/// Whether the length `text` is more than `100%`.
fn past_whole(text: &str) -> bool {
  let share = text.trim().strip_suffix('%');
  share.is_some_and(|share| share.trim().parse::<f64>().is_ok_and(|share| share > 100.0))
}

/// Whether one of the numbers in `text`, such as path data, is
/// [`MAX_SVG_NUMBER`] or more, whatever its sign.
fn holds_huge_number(mut text: &str) -> bool {
  let digits = |text: &str| text.bytes().take_while(u8::is_ascii_digit).count();
  while let Some(start) = text.find(|c: char| c.is_ascii_digit() || c == '.') {
    text = &text[start..];
    let mut end = digits(text);
    if text[end..].starts_with('.') {
      end += 1 + digits(&text[end + 1..]);
    }
    if text[end..].starts_with(['e', 'E']) {
      let sign = usize::from(text[end + 1..].starts_with(['+', '-']));
      let power = digits(&text[end + 1 + sign..]);
      // `2em` is a length, not a power.
      if power > 0 {
        end += 1 + sign + power;
      }
    }
    if text[..end]
      .parse::<f64>()
      .is_ok_and(|number| number >= MAX_SVG_NUMBER)
    {
      return true;
    }
    text = &text[end..];
  }
  false
}

/// Resolves an embedded SVG `data:` URI under size, pixel, count, and nesting
/// caps. Records the first cap violation in `refused` so `svg_tree` rejects it.
fn resolve_svg_data(
  mime: &str,
  data: Arc<Vec<u8>>,
  opts: &usvg::Options,
  depth: &AtomicUsize,
  count: &AtomicUsize,
  pixels: &AtomicU64,
  refused: &OnceLock<String>,
) -> Option<usvg::ImageKind> {
  if refused.get().is_some() {
    return None;
  }
  let format = match mime {
    "image/png" => Format::Png,
    "image/jpg" | "image/jpeg" => Format::Jpeg,
    "image/gif" => Format::Gif,
    "image/webp" => Format::Webp,
    "image/svg+xml" => Format::Svg,
    "text/plain" => {
      if data.starts_with(&[0x1f, 0x8b]) {
        let _ = refused.set(String::from("compressed SVGZ is not supported"));
        return None;
      }
      crate::images::sniff(&data)?
    }
    _ => return None,
  };
  if count.fetch_add(1, Ordering::Relaxed) >= MAX_SVG_DATA_IMAGES {
    let _ = refused.set(format!(
      "an SVG may embed at most {MAX_SVG_DATA_IMAGES} data images"
    ));
    return None;
  }
  if format == Format::Svg {
    if data.starts_with(&[0x1f, 0x8b]) {
      let _ = refused.set(String::from("compressed SVGZ is not supported"));
      return None;
    }
    struct Guard<'a>(&'a AtomicUsize);
    impl Drop for Guard<'_> {
      fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
      }
    }
    let current = depth.fetch_add(1, Ordering::Relaxed);
    let _guard = Guard(depth);
    if current >= MAX_SVG_DATA_DEPTH {
      let _ = refused.set(format!(
        "nested SVG data images exceed the depth limit of {MAX_SVG_DATA_DEPTH}"
      ));
      return None;
    }
    svg_xml(&data).ok()?;
    return usvg::Tree::from_data_nested(&data, opts)
      .ok()
      .map(usvg::ImageKind::SVG);
  }
  let (width, height) = match crate::images::raster_size(format, &data) {
    Ok(size) => size,
    Err(error) => {
      let _ = refused.set(format!("embedded SVG data image refused: {error}"));
      return None;
    }
  };
  if let Err(error) = crate::images::check(width, height) {
    let _ = refused.set(format!("embedded SVG data image refused: {error}"));
    return None;
  }
  let area = u64::from(width) * u64::from(height);
  let total = pixels
    .fetch_add(area, Ordering::Relaxed)
    .saturating_add(area);
  if total > crate::images::MAX_PIXELS {
    let _ = refused.set(format!(
      "embedded SVG data images exceed {} pixels",
      crate::images::MAX_PIXELS
    ));
    return None;
  }
  if let Err(error) = crate::images::decode_raster(format, &data) {
    let _ = refused.set(format!("embedded SVG data image refused: {error}"));
    return None;
  }
  Some(match format {
    Format::Png => usvg::ImageKind::PNG(data),
    Format::Jpeg => usvg::ImageKind::JPEG(data),
    Format::Gif => usvg::ImageKind::GIF(data),
    Format::Webp => usvg::ImageKind::WEBP(data),
    Format::Svg => unreachable!("handled above"),
  })
}
