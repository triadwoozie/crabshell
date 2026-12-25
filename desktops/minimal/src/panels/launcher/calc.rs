//! Inline calculator and CSS color parser for the launcher.

use crabshell::prelude::{Calculation, Color};

/// A computed expression ready for a launcher row.
#[derive(Clone, Debug, PartialEq)]
pub struct CalcResult {
  /// Clean string copied to the clipboard on Enter.
  pub copy: String,
  /// Title shown in the row (e.g. `= 1440`).
  pub title: String,
  /// Subtitle showing the normalized expression and alternate forms (like hex).
  pub detail: String,
}

/// A parsed color literal ready for a swatch preview row.
#[derive(Clone, Debug, PartialEq)]
pub struct ColorInfo {
  pub color: Color,
  pub hex: String,
  pub rgb: String,
}

/// Evaluates `query` through Crabshell's `Calculation::parse`.
pub fn eval_query(query: &str) -> Option<CalcResult> {
  let calc = Calculation::parse(query)?;
  let mut detail = format!("{} = {}", calc.expression, calc.text);
  if let Some(hex) = calc.hex {
    detail = format!("{detail} · {hex}");
  }
  Some(CalcResult {
    title: format!("= {}", calc.text),
    copy: calc.text,
    detail,
  })
}

/// Parses `#RGB`, `#RGBA`, `#RRGGBB`, `#RRGGBBAA`, `rgb(...)`, `rgba(...)`,
/// `hsl(...)`, or `hsla(...)` (both comma-separated and CSS4 space/slash syntax)
/// into a `Color` and display labels.
pub fn parse_color(input: &str) -> Option<ColorInfo> {
  let s = input.trim();
  let color = if s.starts_with('#') {
    parse_hex(s)?
  } else {
    let lower = s.to_lowercase();
    if let Some(inner) = lower
      .strip_prefix("rgb(")
      .or_else(|| lower.strip_prefix("rgba("))
      .and_then(|r| r.strip_suffix(')'))
    {
      parse_rgb(inner)?
    } else {
      let inner = lower
        .strip_prefix("hsl(")
        .or_else(|| lower.strip_prefix("hsla("))
        .and_then(|r| r.strip_suffix(')'))?;
      parse_hsl(inner)?
    }
  };
  let Color { r, g, b, a } = color;
  let rgb = if a == 255 {
    format!("rgb({r}, {g}, {b})")
  } else {
    format!("rgba({r}, {g}, {b}, {:.2})", a as f32 / 255.0)
  };
  Some(ColorInfo {
    color,
    hex: color.to_string(),
    rgb,
  })
}

fn split_color_args(inner: &str) -> Option<(&str, &str, &str, Option<&str>)> {
  if inner.contains(',') {
    if inner.contains('/') {
      return None;
    }
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    match parts.as_slice() {
      [a, b, c] => Some((a, b, c, None)),
      [a, b, c, d] => Some((a, b, c, Some(d))),
      _ => None,
    }
  } else {
    let (channels, alpha) = match inner.split_once('/') {
      Some((lhs, rhs)) => {
        if rhs.contains('/') {
          return None;
        }
        (lhs, Some(rhs.trim()))
      }
      None => (inner, None),
    };
    let parts: Vec<&str> = channels.split_whitespace().collect();
    match parts.as_slice() {
      [a, b, c] => Some((a, b, c, alpha)),
      _ => None,
    }
  }
}

fn parse_hex(hex: &str) -> Option<Color> {
  if matches!(hex.len(), 4 | 5) {
    let long: String = hex.chars().skip(1).flat_map(|c| [c, c]).collect();
    return format!("#{long}").parse().ok();
  }
  hex.parse().ok()
}

fn parse_alpha(s: &str) -> Option<u8> {
  let s = s.trim();
  let frac = if let Some(pct) = s.strip_suffix('%') {
    pct.trim().parse::<f32>().ok()? / 100.0
  } else {
    s.parse::<f32>().ok()?
  };
  if !frac.is_finite() {
    return None;
  }
  Some((frac.clamp(0.0, 1.0) * 255.0).round() as u8)
}

fn parse_rgb(inner: &str) -> Option<Color> {
  let (p0, p1, p2, pa) = split_color_args(inner)?;
  let chan = |s: &str| -> Option<u8> {
    let (v, scale) = if let Some(pct) = s.strip_suffix('%') {
      (pct.trim().parse::<f32>().ok()?, 2.55)
    } else {
      (s.parse::<f32>().ok()?, 1.0)
    };
    if !v.is_finite() {
      return None;
    }
    Some((v * scale).clamp(0.0, 255.0).round() as u8)
  };
  let a = match pa {
    Some(s) => parse_alpha(s)?,
    None => 255,
  };
  Some(Color::rgba(chan(p0)?, chan(p1)?, chan(p2)?, a))
}

fn parse_hsl(inner: &str) -> Option<Color> {
  let (p0, p1, p2, pa) = split_color_args(inner)?;
  let h_raw = p0
    .strip_suffix("deg")
    .unwrap_or(p0)
    .trim()
    .parse::<f32>()
    .ok()?;
  let s_raw = p1.strip_suffix('%')?.trim().parse::<f32>().ok()?;
  let l_raw = p2.strip_suffix('%')?.trim().parse::<f32>().ok()?;
  if !h_raw.is_finite() || !s_raw.is_finite() || !l_raw.is_finite() {
    return None;
  }
  let a = match pa {
    Some(s) => parse_alpha(s)?,
    None => 255,
  };
  Some(Color {
    a,
    ..Color::hsl(h_raw, s_raw / 100.0, l_raw / 100.0)
  })
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn evaluates_math_and_ignores_plain_words() {
    assert_eq!(eval_query("2 + 2 * 3").unwrap().copy, "8");
    assert_eq!(eval_query("= 1920 * 0.75").unwrap().copy, "1440");
    assert_eq!(eval_query("2^10").unwrap().copy, "1024");
    assert_eq!(eval_query("2^3^2").unwrap().copy, "512");
    assert_eq!(eval_query("-2^2").unwrap().copy, "-4");
    assert_eq!(eval_query("(-2)^2").unwrap().copy, "4");
    assert_eq!(eval_query("2^-3").unwrap().copy, "0.125");
    assert_eq!(eval_query("10%^2").unwrap().copy, "0.01");
    assert_eq!(eval_query("6 × 7").unwrap().copy, "42");
    assert_eq!(eval_query("21 ÷ 3").unwrap().copy, "7");
    assert_eq!(eval_query("sqrt(144)").unwrap().copy, "12");
    assert_eq!(eval_query("200 * 15%").unwrap().copy, "30");
    assert_eq!(eval_query("10 % 3").unwrap().copy, "1");
    assert_eq!(eval_query("0xff").unwrap().copy, "255");
    assert_eq!(eval_query("2(3+4)").unwrap().copy, "14");
    assert!(eval_query("firefox").is_none());
    assert!(eval_query("42").is_none());
    assert_eq!(eval_query("= 42").unwrap().copy, "42");
    assert!(eval_query("1 / 0").is_none());
    // Hebrew UTF-8 bytes start with 0xD7; must not panic!
    assert!(eval_query("שלום").is_none());
    assert!(eval_query("= שלום").is_none());
    // Deeply nested parens hit recursion cap cleanly without stack overflow.
    let deep = format!("{}1{}", "(".repeat(200), ")".repeat(200));
    assert!(eval_query(&deep).is_none());
    // Giant floats use scientific notation instead of 300-digit strings.
    assert!(eval_query("1e200 * 2").unwrap().copy.contains('e'));
  }

  #[test]
  fn parses_css_colors() {
    let hex = parse_color("#7aa4e4").unwrap();
    assert_eq!(hex.hex, "#7aa4e4");
    assert_eq!(hex.rgb, "rgb(122, 164, 228)");

    let short = parse_color("#f0a").unwrap();
    assert_eq!(short.hex, "#ff00aa");

    let rgb = parse_color("rgba(122, 164, 228, 0.5)").unwrap();
    assert_eq!(rgb.color, Color::rgba(122, 164, 228, 128));

    let css4_rgb = parse_color("rgb(122 164 228 / 50%)").unwrap();
    assert_eq!(css4_rgb.color, Color::rgba(122, 164, 228, 128));

    let hsl = parse_color("hsl(0, 100%, 50%)").unwrap();
    assert_eq!(hsl.hex, "#ff0000");

    let css4_hsl = parse_color("hsl(210 60% 50% / 0.5)").unwrap();
    assert_eq!(css4_hsl.color.a, 128);

    assert!(parse_color("rgb(nan, inf, 0)").is_none());
    assert!(parse_color("hsl(nan, inf%, 50%)").is_none());
    assert!(parse_color("not a color").is_none());
  }
}
