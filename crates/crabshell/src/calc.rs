//! A launcher's inline calculator: `2*(3+4)` or `=0xff+1` typed in the
//! search field gives a result row.

use std::f64::consts::{E, PI, TAU};

/// Caps the parser's recursion so pasted input, such as thousands of `(`,
/// can't overflow the stack.
const MAX_DEPTH: usize = 64;

/// Caps query length so a large paste into a launcher search field can't
/// allocate or stall the main thread.
const MAX_QUERY: usize = 4 * 1024;

/// What a launcher's search field evaluates to, for a result row the
/// launcher draws its own way.
#[derive(Clone, Debug, PartialEq)]
pub struct Calculation {
  /// The result, always finite.
  pub value: f64,
  /// The result to show and copy: a whole number as an integer, others
  /// with up to 10 decimals, and scientific notation below 1e-9 or from
  /// 1e15 up.
  pub text: String,
  /// The query trimmed, without its leading `=`.
  pub expression: String,
  /// The result in hexadecimal, such as `0xFF`, when it is a whole number
  /// from 0 below 2^64 and the expression holds a hex literal, or the query
  /// starts with `=` and the result is at least 16.
  pub hex: Option<String>,
}

impl Calculation {
  /// Evaluates `query`, or gives `None` when it isn't math or has no
  /// finite result. A leading `=` forces evaluation; without it, the query
  /// must hold an operator or a parenthesis, or be a lone hex or binary
  /// literal, so an app name such as `firefox` or `2048` gives `None`.
  ///
  /// It knows `+ - * / % ^`, `×` and `÷`, unary minus, a postfix `%` as
  /// percent (`200 * 15%`), multiplication by juxtaposition (`2(3+4)`,
  /// `= 2pi`), `0x` and `0b` literals, `_` between digits, `pi`, `e`,
  /// `tau`, and `sqrt`, `abs`, `sin`, `cos`, `tan`, `ln`, `log` (base 10),
  /// `log10`, `log2`, `floor`, `ceil`, `round`, `min`, `max` and `pow`.
  pub fn parse(query: &str) -> Option<Calculation> {
    if query.len() > MAX_QUERY {
      return None;
    }
    let query = query.trim();
    let (forced, expression) = match query.strip_prefix('=') {
      Some(rest) => (true, rest.trim()),
      None => (false, query),
    };
    let tokens = tokenize(expression)?;
    if tokens.is_empty() || !(forced || looks_like_math(&tokens)) {
      return None;
    }
    let mut parser = Parser {
      tokens: &tokens,
      pos: 0,
      depth: 0,
    };
    let value = parser.expr()?;
    if parser.pos != tokens.len() || !value.is_finite() {
      return None;
    }
    let has_hex = tokens.iter().any(|token| matches!(token, Tok::Hex(_)));
    let whole = value.fract() == 0.0 && (0.0..u64::MAX as f64).contains(&value);
    let hex =
      (whole && (has_hex || (forced && value >= 16.0))).then(|| format!("0x{:X}", value as u64));
    Some(Calculation {
      value,
      text: format_number(value),
      expression: expression.to_owned(),
      hex,
    })
  }
}

fn looks_like_math(tokens: &[Tok]) -> bool {
  if let [Tok::Hex(_) | Tok::Bin(_)] = tokens {
    return true;
  }
  let operator = tokens.iter().any(|token| {
    matches!(
      token,
      Tok::Plus | Tok::Minus | Tok::Star | Tok::Slash | Tok::Percent | Tok::Caret | Tok::LParen
    )
  });
  operator
    && tokens.iter().any(|token| {
      matches!(
        token,
        Tok::Num(_) | Tok::Hex(_) | Tok::Bin(_) | Tok::Ident(_)
      )
    })
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
  Num(f64),
  Hex(u64),
  Bin(u64),
  Ident(String),
  Plus,
  Minus,
  Star,
  Slash,
  Percent,
  Caret,
  LParen,
  RParen,
  Comma,
}

fn tokenize(input: &str) -> Option<Vec<Tok>> {
  let bytes = input.as_bytes();
  let mut i = 0;
  let mut out = Vec::new();
  while i < bytes.len() {
    let b = bytes[i];
    if b >= 0x80 {
      // Only `×` and `÷` are math beyond ASCII; any other character,
      // such as Hebrew from a second keyboard layout, gives `None`.
      let rest = &input[i..];
      let (token, after) = match rest.strip_prefix('×') {
        Some(after) => (Tok::Star, after),
        None => (Tok::Slash, rest.strip_prefix('÷')?),
      };
      out.push(token);
      i = input.len() - after.len();
      continue;
    }
    let single = match b {
      b'+' => Some(Tok::Plus),
      b'-' => Some(Tok::Minus),
      b'*' => Some(Tok::Star),
      b'/' => Some(Tok::Slash),
      b'%' => Some(Tok::Percent),
      b'^' => Some(Tok::Caret),
      b'(' => Some(Tok::LParen),
      b')' => Some(Tok::RParen),
      b',' => Some(Tok::Comma),
      _ => None,
    };
    if let Some(token) = single {
      out.push(token);
      i += 1;
      continue;
    }
    let radix = match bytes.get(i + 1) {
      Some(b'x' | b'X') if b == b'0' => Some(16),
      Some(b'b' | b'B') if b == b'0' => Some(2),
      _ => None,
    };
    if let Some(radix) = radix {
      i += 2;
      let mut digits = String::new();
      while i < bytes.len() && ((bytes[i] as char).is_digit(radix) || bytes[i] == b'_') {
        if bytes[i] != b'_' {
          digits.push(bytes[i] as char);
        }
        i += 1;
      }
      let value = u64::from_str_radix(&digits, radix).ok()?;
      out.push(if radix == 16 {
        Tok::Hex(value)
      } else {
        Tok::Bin(value)
      });
    } else if b.is_ascii_digit() || b == b'.' {
      let mut number = String::new();
      let mut seen_dot = false;
      while i < bytes.len() {
        match bytes[i] {
          digit if digit.is_ascii_digit() => number.push(digit as char),
          b'_' => {}
          b'.' if !seen_dot => {
            seen_dot = true;
            number.push('.');
          }
          _ => break,
        }
        i += 1;
      }
      // An exponent counts only with digits after it, so `2e` is 2 times e.
      if matches!(bytes.get(i), Some(b'e' | b'E')) {
        let mut end = i + 1;
        if matches!(bytes.get(end), Some(b'+' | b'-')) {
          end += 1;
        }
        let digits = end;
        while bytes.get(end).is_some_and(u8::is_ascii_digit) {
          end += 1;
        }
        if end > digits {
          number.push_str(&input[i..end]);
          i = end;
        }
      }
      out.push(Tok::Num(number.parse().ok()?));
    } else if b.is_ascii_alphabetic() {
      let start = i;
      while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
        i += 1;
      }
      out.push(Tok::Ident(input[start..i].to_ascii_lowercase()));
    } else if b.is_ascii_whitespace() {
      i += 1;
    } else {
      return None;
    }
  }
  Some(out)
}

struct Parser<'a> {
  tokens: &'a [Tok],
  pos: usize,
  depth: usize,
}

impl Parser<'_> {
  fn peek(&self) -> Option<&Tok> {
    self.tokens.get(self.pos)
  }

  fn next(&mut self) -> Option<&Tok> {
    let token = self.tokens.get(self.pos)?;
    self.pos += 1;
    Some(token)
  }

  /// Runs `parse` one level deeper, or gives `None` past `MAX_DEPTH`.
  fn nested(&mut self, parse: fn(&mut Self) -> Option<f64>) -> Option<f64> {
    if self.depth >= MAX_DEPTH {
      return None;
    }
    self.depth += 1;
    let value = parse(self);
    self.depth -= 1;
    value
  }

  fn expr(&mut self) -> Option<f64> {
    self.nested(|parser| {
      let mut left = parser.term()?;
      loop {
        match parser.peek() {
          Some(Tok::Plus) => {
            parser.next();
            left += parser.term()?;
          }
          Some(Tok::Minus) => {
            parser.next();
            left -= parser.term()?;
          }
          _ => return Some(left),
        }
      }
    })
  }

  fn term(&mut self) -> Option<f64> {
    let mut left = self.unary()?;
    loop {
      match self.peek() {
        Some(Tok::Star) => {
          self.next();
          left *= self.unary()?;
        }
        // `2(3+4)` and `2pi`.
        Some(Tok::LParen | Tok::Ident(_)) => left *= self.unary()?,
        Some(Tok::Slash) => {
          self.next();
          let right = self.unary()?;
          if right == 0.0 {
            return None;
          }
          left /= right;
        }
        // `postfix` took every percent sign that ends a number.
        Some(Tok::Percent) => {
          self.next();
          let right = self.unary()?;
          if right == 0.0 {
            return None;
          }
          left %= right;
        }
        _ => return Some(left),
      }
    }
  }

  /// Unary signs bind looser than `^`, so `-2^2` is -4 and `2^-3` is 0.125.
  fn unary(&mut self) -> Option<f64> {
    self.nested(|parser| match parser.peek() {
      Some(Tok::Plus) => {
        parser.next();
        parser.unary()
      }
      Some(Tok::Minus) => {
        parser.next();
        Some(-parser.unary()?)
      }
      _ => parser.power(),
    })
  }

  fn power(&mut self) -> Option<f64> {
    let base = self.postfix()?;
    if self.peek() != Some(&Tok::Caret) {
      return Some(base);
    }
    self.next();
    Some(base.powf(self.unary()?))
  }

  /// A `%` followed by an operator, a closing parenthesis, a comma or
  /// nothing is a percent (`15%` is 0.15); otherwise it is modulo.
  fn postfix(&mut self) -> Option<f64> {
    let mut value = self.primary()?;
    while self.peek() == Some(&Tok::Percent)
      && matches!(
        self.tokens.get(self.pos + 1),
        None
          | Some(
            Tok::Plus
              | Tok::Minus
              | Tok::Star
              | Tok::Slash
              | Tok::Caret
              | Tok::Percent
              | Tok::RParen
              | Tok::Comma
          )
      )
    {
      self.next();
      value /= 100.0;
    }
    Some(value)
  }

  fn primary(&mut self) -> Option<f64> {
    match self.next()?.clone() {
      Tok::Num(value) => Some(value),
      Tok::Hex(value) | Tok::Bin(value) => Some(value as f64),
      Tok::LParen => {
        let value = self.expr()?;
        (self.next() == Some(&Tok::RParen)).then_some(value)
      }
      Tok::Ident(name) if self.peek() == Some(&Tok::LParen) => {
        self.next();
        let mut args = Vec::new();
        if self.peek() != Some(&Tok::RParen) {
          loop {
            args.push(self.expr()?);
            if self.peek() != Some(&Tok::Comma) {
              break;
            }
            self.next();
          }
        }
        if self.next() != Some(&Tok::RParen) {
          return None;
        }
        call(&name, &args)
      }
      Tok::Ident(name) => match name.as_str() {
        "pi" => Some(PI),
        "e" => Some(E),
        "tau" => Some(TAU),
        _ => None,
      },
      _ => None,
    }
  }
}

fn call(name: &str, args: &[f64]) -> Option<f64> {
  Some(match (name, args) {
    ("sqrt", [x]) => x.sqrt(),
    ("abs", [x]) => x.abs(),
    ("sin", [x]) => x.sin(),
    ("cos", [x]) => x.cos(),
    ("tan", [x]) => x.tan(),
    ("ln", [x]) => x.ln(),
    ("log" | "log10", [x]) => x.log10(),
    ("log2", [x]) => x.log2(),
    ("floor", [x]) => x.floor(),
    ("ceil", [x]) => x.ceil(),
    ("round", [x]) => x.round(),
    ("min", [a, b]) => a.min(*b),
    ("max", [a, b]) => a.max(*b),
    ("pow", [a, b]) => a.powf(*b),
    _ => return None,
  })
}

fn format_number(value: f64) -> String {
  // Float noise such as 0.1 * 3 - 0.3 shows as 0.
  let value = if value.abs() < 1e-12 { 0.0 } else { value };
  let abs = value.abs();
  if abs > 0.0 && !(1e-9..1e15).contains(&abs) {
    return format!("{value:.6e}");
  }
  if value.fract().abs() < 1e-10 {
    return format!("{}", value.round() as i64);
  }
  let text = format!("{value:.10}");
  let text = text.trim_end_matches('0').trim_end_matches('.');
  if text == "-0" { "0" } else { text }.to_owned()
}
