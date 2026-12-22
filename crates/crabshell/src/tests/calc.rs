//! The launcher's calculator: what counts as math and what it gives.

use crate::Calculation;

fn text(query: &str) -> Option<String> {
  Calculation::parse(query).map(|calculation| calculation.text)
}

#[test]
fn it_evaluates_operators_in_order() {
  for (query, result) in [
    ("2 + 2 * 3", "8"),
    ("2*(3+4)", "14"),
    ("2(3+4)", "14"),
    ("2^10", "1024"),
    ("2^3^2", "512"),
    ("-2^2", "-4"),
    ("(-2)^2", "4"),
    ("2^-3", "0.125"),
    ("10 % 3", "1"),
    ("200 * 15%", "30"),
    ("10%^2", "0.01"),
    ("6 × 7", "42"),
    ("21 ÷ 3", "7"),
    ("1_000 + 0.5", "1000.5"),
    ("1.5e3 + 1", "1501"),
    ("0.1 + 0.2", "0.3"),
    ("1 / 3", "0.3333333333"),
  ] {
    assert_eq!(text(query).as_deref(), Some(result), "{query}");
  }
}

#[test]
fn it_knows_functions_constants_hex_and_binary() {
  for (query, result) in [
    ("sqrt(144)", "12"),
    ("max(2, 7) + min(2, 7)", "9"),
    ("pow(2, 8)", "256"),
    ("log(1000) + log2(8) + ln(e)", "7"),
    ("floor(2.7) + ceil(2.2) + round(2.5) + abs(-1)", "9"),
    ("= 2pi", "6.2831853072"),
    ("tau - 2*pi", "0"),
    ("0xff", "255"),
    ("0b1010", "10"),
    ("0xff + 1", "256"),
    ("= 0x_ff", "255"),
  ] {
    assert_eq!(text(query).as_deref(), Some(result), "{query}");
  }
}

#[test]
fn a_query_without_an_operator_is_an_app_name() {
  for query in ["firefox", "2048", "42", "pi", "2pi", "", "   ", "=", "sqrt"] {
    assert_eq!(Calculation::parse(query), None, "{query}");
  }
  assert_eq!(text("= 42").as_deref(), Some("42"));
  assert_eq!(text("=pi").as_deref(), Some("3.1415926536"));
}

#[test]
fn a_bad_or_infinite_expression_gives_nothing() {
  for query in [
    "1 / 0",
    "5 % 0",
    "1e308 * 10",
    "sqrt(-1)",
    "2 +",
    "(1 + 2",
    "1 + 2)",
    "2 3 + 1",
    "foo(1) + 1",
    "sqrt(1, 2) + 1",
    "e-mail",
    "0x + 1",
    "1 + $",
    "שלום",
    "= שלום",
    "1 + ש",
  ] {
    assert_eq!(Calculation::parse(query), None, "{query}");
  }
}

#[test]
fn deep_nesting_stops_at_the_cap_instead_of_overflowing_the_stack() {
  let nested = |depth: usize| format!("{}1{}", "(".repeat(depth), ")".repeat(depth));
  assert_eq!(text(&nested(20)).as_deref(), Some("1"));
  assert_eq!(Calculation::parse(&nested(200)), None);
  assert_eq!(Calculation::parse(&nested(100_000)), None);
  assert_eq!(
    Calculation::parse(&format!("{}1", "-".repeat(100_000))),
    None
  );
}

#[test]
fn queries_past_the_length_cap_give_nothing() {
  // 1 + 0 repeated to hit 4096 bytes exactly vs 4097 bytes.
  let at_cap = format!("10{}", "+0".repeat(2047));
  assert_eq!(at_cap.len(), 4096);
  assert_eq!(text(&at_cap).as_deref(), Some("10"));

  let over_cap = format!("1{}", "+0".repeat(2048));
  assert_eq!(over_cap.len(), 4097);
  assert_eq!(Calculation::parse(&over_cap), None);
}

#[test]
fn it_formats_the_result_for_a_row() {
  let calculation = Calculation::parse(" = 1920 * 0.75 ").expect("math");
  assert_eq!(calculation.value, 1440.0);
  assert_eq!(calculation.text, "1440");
  assert_eq!(calculation.expression, "1920 * 0.75");
  assert_eq!(calculation.hex.as_deref(), Some("0x5A0"));

  assert_eq!(text("1e200 * 2").as_deref(), Some("2.000000e200"));
  assert_eq!(text("1 / 3e10").as_deref(), Some("3.333333e-11"));
  assert_eq!(text("0.1 * 3 - 0.3").as_deref(), Some("0"));
  assert_eq!(text("-1 * 0").as_deref(), Some("0"));
}

#[test]
fn the_hex_form_shows_for_whole_results_of_hex_input_or_a_forced_query() {
  let hex = |query: &str| Calculation::parse(query).expect("math").hex;
  assert_eq!(hex("0xff + 1").as_deref(), Some("0x100"));
  assert_eq!(hex("0x5").as_deref(), Some("0x5"));
  assert_eq!(hex("= 255").as_deref(), Some("0xFF"));
  // Below 16 the hex reads as the decimal does.
  assert_eq!(hex("= 15"), None);
  assert_eq!(hex("255 + 0"), None);
  assert_eq!(hex("0xff / 2"), None);
  assert_eq!(hex("0x1 - 2"), None);
  assert_eq!(hex("= 2^70"), None);
}
