//! Small hand-written lexer for Rhai and JSON, plugged into `TextEditor::highlight_with`.
//!
//! Input is untrusted: every access goes through `get`, and token ranges always start and end
//! on ASCII bytes or on the line boundaries, so they are valid `char` boundaries.

use iced::Font;
use iced::Theme;
use iced::advanced::text::highlighter::{Format, Highlighter as HighlighterTrait};
use iced::color;
use std::ops::Range;

/// Language to highlight (the highlighter settings).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
  Rhai,
  Json,
}

/// Kind of highlighted span. Plain identifiers, operators and punctuation emit nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Token {
  Comment,
  String,
  Number,
  Keyword,
  Constant,
  Function,
  Key,
}

/// Lexer state at the start of a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
  Normal,
  /// Inside a block comment; Rhai block comments nest.
  BlockComment(u32),
  /// Inside a Rhai back-tick string (`${..}` interpolation stays string colored).
  Backtick,
}

type Spans = Vec<(Range<usize>, Token)>;

const KEYWORDS: &[&str] = &[
  "as", "break", "catch", "const", "continue", "do", "else", "export", "fn", "for", "if", "import",
  "in", "let", "loop", "private", "return", "switch", "throw", "try", "until", "while", "this",
  "global",
];
const BUILTIN_FUNCTIONS: &[&str] = &[
  "print",
  "debug",
  "type_of",
  "eval",
  "Fn",
  "call",
  "curry",
  "is_def_var",
  "is_def_fn",
  "is_shared",
];

/// Highlighter of the code editor.
#[derive(Debug)]
pub struct Highlighter {
  lang: Lang,
  /// `states[i]` is the state at the start of line `i`; never empty.
  states: Vec<State>,
  current_line: usize,
  buf: Spans,
}

impl HighlighterTrait for Highlighter {
  type Settings = Lang;
  type Highlight = Token;
  type Iterator<'a> = std::vec::Drain<'a, (Range<usize>, Token)>;

  fn new(settings: &Self::Settings) -> Self {
    Self {
      lang: *settings,
      states: vec![State::Normal],
      current_line: 0,
      buf: Vec::new(),
    }
  }

  fn update(&mut self, new_settings: &Self::Settings) {
    self.lang = *new_settings;
    self.change_line(0);
  }

  fn change_line(&mut self, line: usize) {
    if line < self.states.len() {
      self.current_line = line;
      self.states.truncate(line + 1);
    } else {
      self.current_line = self.states.len().saturating_sub(1);
    }
  }

  fn highlight_line(&mut self, line: &str) -> Self::Iterator<'_> {
    self.buf.clear();
    let start = self
      .states
      .get(self.current_line)
      .copied()
      .unwrap_or(State::Normal);
    let next = match self.lang {
      Lang::Rhai => lex_rhai(line, start, &mut self.buf),
      Lang::Json => {
        lex_json(line, &mut self.buf);
        State::Normal
      }
    };
    self.states.truncate(self.current_line + 1);
    self.states.push(next);
    self.current_line += 1;
    self.buf.drain(..)
  }

  fn current_line(&self) -> usize {
    self.current_line
  }
}

/// Text format of a token for the given theme.
#[must_use]
pub fn to_format(token: &Token, theme: &Theme) -> Format<Font> {
  let color = if theme.extended_palette().is_dark {
    // Base16 Ocean
    match token {
      Token::Comment => color!(0x65737e),
      Token::String => color!(0xa3be8c),
      Token::Number | Token::Constant => color!(0xd08770),
      Token::Keyword => color!(0xb48ead),
      Token::Function | Token::Key => color!(0x8fa1b3),
    }
  } else {
    // InspiredGitHub
    match token {
      Token::Comment => color!(0x969896),
      Token::String => color!(0x183691),
      Token::Number | Token::Constant => color!(0x0086b3),
      Token::Keyword => color!(0xa71d5d),
      Token::Function | Token::Key => color!(0x795da3),
    }
  };
  Format {
    color: Some(color),
    font: None,
  }
}

fn push(out: &mut Spans, start: usize, end: usize, token: Token) {
  if start < end {
    out.push((start..end, token));
  }
}

const fn is_ident_start(b: u8) -> bool {
  b.is_ascii_alphabetic() || b == b'_'
}

const fn is_ident(b: u8) -> bool {
  b.is_ascii_alphanumeric() || b == b'_'
}

/// End of an identifier starting at `i`.
fn ident_end(b: &[u8], mut i: usize) -> usize {
  while b.get(i).copied().is_some_and(is_ident) {
    i += 1;
  }
  i
}

/// End of a block comment body scanned from `from` at nesting `depth` (> 0).
/// Returns the end offset and the remaining depth (0 when closed).
fn scan_block_comment(b: &[u8], mut i: usize, mut depth: u32) -> (usize, u32) {
  while i < b.len() {
    match b.get(i..i + 2) {
      Some(b"/*") => {
        depth = depth.saturating_add(1);
        i += 2;
      }
      Some(b"*/") => {
        depth -= 1;
        i += 2;
        if depth == 0 {
          return (i, 0);
        }
      }
      _ => i += 1,
    }
  }
  (b.len(), depth)
}

/// End of a quoted literal whose opening quote is at `i`; unterminated ends at end of line.
fn scan_quoted(b: &[u8], i: usize, quote: u8) -> usize {
  let mut j = i + 1;
  loop {
    match b.get(j) {
      None => return b.len(),
      Some(b'\\') => j = (j + 2).min(b.len()),
      Some(&c) if c == quote => return j + 1,
      Some(_) => j += 1,
    }
  }
}

/// End of a Rhai character literal opening at `i`: one char or one escape then `'`. Escapes follow
/// the rhai 1.27 tokenizer: `\r \n \t \\ \'`, and `\xHH`, `\uHHHH`, `\UHHHHHHHH` naming a valid char.
/// `None` for a lone apostrophe or a malformed literal, which stay plain text.
fn scan_char(line: &str, i: usize) -> Option<usize> {
  let b = line.as_bytes();
  let body = i + 1;
  let close = if b.get(body) == Some(&b'\\') {
    let hex = match b.get(body + 1)? {
      b'r' | b'n' | b't' | b'\\' | b'\'' => 0,
      b'x' => 2,
      b'u' => 4,
      b'U' => 8,
      _ => return None,
    };
    if hex > 0 {
      let digits = line.get(body + 2..body + 2 + hex)?;
      if !digits.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
      }
      char::from_u32(u32::from_str_radix(digits, 16).ok()?)?;
    }
    body + 2 + hex
  } else {
    let c = line.get(body..)?.chars().next()?;
    if c == '\'' {
      return None;
    }
    body + c.len_utf8()
  };
  (b.get(close) == Some(&b'\'')).then_some(close + 1)
}

/// End of a back-tick string body scanned from `i`; `None` when the line ends inside it.
fn scan_backtick(b: &[u8], i: usize) -> Option<usize> {
  b.get(i..)?
    .iter()
    .position(|&c| c == b'`')
    .map(|p| i + p + 1)
}

/// End of a decimal number starting at the digit `i`.
fn scan_decimal(b: &[u8], i: usize, underscores: bool) -> usize {
  let digits = |mut j: usize| {
    while b
      .get(j)
      .is_some_and(|&c| c.is_ascii_digit() || (underscores && c == b'_'))
    {
      j += 1;
    }
    j
  };
  let mut j = digits(i);
  if b.get(j) == Some(&b'.') && b.get(j + 1).is_some_and(u8::is_ascii_digit) {
    j = digits(j + 1);
  }
  if matches!(b.get(j), Some(b'e' | b'E')) {
    let k = if matches!(b.get(j + 1), Some(b'+' | b'-')) {
      j + 2
    } else {
      j + 1
    };
    if b.get(k).is_some_and(u8::is_ascii_digit) {
      j = digits(k);
    }
  }
  j
}

/// True if the next non-blank byte at or after `i` is `(`.
fn followed_by_paren(b: &[u8], mut i: usize) -> bool {
  while matches!(b.get(i), Some(b' ' | b'\t')) {
    i += 1;
  }
  b.get(i) == Some(&b'(')
}

fn lex_rhai(line: &str, state: State, out: &mut Spans) -> State {
  let b = line.as_bytes();
  let mut i = 0;
  match state {
    State::Normal => {}
    State::BlockComment(depth) => {
      let (end, left) = scan_block_comment(b, 0, depth);
      push(out, 0, end, Token::Comment);
      if left > 0 {
        return State::BlockComment(left);
      }
      i = end;
    }
    State::Backtick => match scan_backtick(b, 0) {
      Some(end) => {
        push(out, 0, end, Token::String);
        i = end;
      }
      None => {
        push(out, 0, b.len(), Token::String);
        return State::Backtick;
      }
    },
  }
  while let Some(&c) = b.get(i) {
    match c {
      b'/' if b.get(i + 1) == Some(&b'/') => {
        push(out, i, b.len(), Token::Comment);
        return State::Normal;
      }
      b'/' if b.get(i + 1) == Some(&b'*') => {
        let (end, left) = scan_block_comment(b, i + 2, 1);
        push(out, i, end, Token::Comment);
        if left > 0 {
          return State::BlockComment(left);
        }
        i = end;
      }
      b'"' => {
        let end = scan_quoted(b, i, c);
        push(out, i, end, Token::String);
        i = end;
      }
      b'\'' => match scan_char(line, i) {
        Some(end) => {
          push(out, i, end, Token::String);
          i = end;
        }
        None => i += 1,
      },
      b'`' => match scan_backtick(b, i + 1) {
        Some(end) => {
          push(out, i, end, Token::String);
          i = end;
        }
        None => {
          push(out, i, b.len(), Token::String);
          return State::Backtick;
        }
      },
      b'0'..=b'9' => {
        let prefixed =
          c == b'0' && matches!(b.get(i + 1), Some(b'x' | b'X' | b'o' | b'O' | b'b' | b'B'));
        let end = if prefixed {
          let mut j = i + 2;
          while b.get(j).copied().is_some_and(is_ident) {
            j += 1;
          }
          j
        } else {
          scan_decimal(b, i, true)
        };
        push(out, i, end, Token::Number);
        i = end;
      }
      _ if is_ident_start(c) => {
        let end = ident_end(b, i);
        let token = line.get(i..end).and_then(|word| {
          if KEYWORDS.contains(&word) {
            Some(Token::Keyword)
          } else if matches!(word, "true" | "false") {
            Some(Token::Constant)
          } else if BUILTIN_FUNCTIONS.contains(&word) || followed_by_paren(b, end) {
            Some(Token::Function)
          } else {
            None
          }
        });
        if let Some(token) = token {
          push(out, i, end, token);
        }
        i = end;
      }
      _ => i += 1,
    }
  }
  State::Normal
}

fn lex_json(line: &str, out: &mut Spans) {
  let b = line.as_bytes();
  let mut i = 0;
  while let Some(&c) = b.get(i) {
    match c {
      b'"' => {
        let end = scan_quoted(b, i, b'"');
        let mut k = end;
        while matches!(b.get(k), Some(b' ' | b'\t')) {
          k += 1;
        }
        let token = if b.get(k) == Some(&b':') {
          Token::Key
        } else {
          Token::String
        };
        push(out, i, end, token);
        i = end;
      }
      b'0'..=b'9' | b'-' => {
        let digit = if c == b'-' { i + 1 } else { i };
        if b.get(digit).is_some_and(u8::is_ascii_digit) {
          let end = scan_decimal(b, digit, false);
          push(out, i, end, Token::Number);
          i = end;
        } else {
          i += 1;
        }
      }
      _ if is_ident_start(c) => {
        let end = ident_end(b, i);
        if matches!(line.get(i..end), Some("true" | "false" | "null")) {
          push(out, i, end, Token::Constant);
        }
        i = end;
      }
      _ => i += 1,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Highlights `lines` in order and returns the spans of each line as `(text, token)`.
  fn run<'a>(lang: Lang, lines: &[&'a str]) -> Vec<Vec<(&'a str, Token)>> {
    let mut h = Highlighter::new(&lang);
    lines
      .iter()
      .map(|line| {
        h.highlight_line(line)
          .map(|(r, t)| (line.get(r).unwrap_or("<bad range>"), t))
          .collect()
      })
      .collect()
  }

  fn one(lang: Lang, line: &str) -> Vec<(&str, Token)> {
    run(lang, &[line]).pop().unwrap_or_default()
  }

  #[test]
  fn rhai_let_with_comment() {
    let mut h = Highlighter::new(&Lang::Rhai);
    let spans: Vec<_> = h.highlight_line("let x = 42; // hi").collect();
    assert_eq!(
      spans,
      vec![
        (0..3, Token::Keyword),
        (8..10, Token::Number),
        (12..17, Token::Comment)
      ]
    );
  }

  #[test]
  fn rhai_strings_and_chars() {
    assert_eq!(
      one(Lang::Rhai, r#"a = "x\"y" + 'c' + '\''"#),
      vec![
        (r#""x\"y""#, Token::String),
        ("'c'", Token::String),
        (r"'\''", Token::String)
      ]
    );
  }

  #[test]
  fn rhai_malformed_char_escapes_stay_plain() {
    assert_eq!(
      one(
        Lang::Rhai,
        "a = '\\uzzzz' + '\\xG1' + '\\uD800' + '\\q' + '\\n' + '\\'' + '\\U0001F3B5' let"
      ),
      vec![
        ("'\\n'", Token::String),
        ("'\\''", Token::String),
        ("'\\U0001F3B5'", Token::String),
        ("let", Token::Keyword)
      ]
    );
  }

  #[test]
  fn rhai_lone_apostrophe_stays_plain() {
    assert_eq!(
      one(
        Lang::Rhai,
        "x = don't + 'é' + '🎵' + '\\x41' + '\\u00e9' + '' + 'ab' let"
      ),
      vec![
        ("'é'", Token::String),
        ("'🎵'", Token::String),
        (r"'\x41'", Token::String),
        ("'\\u00e9'", Token::String),
        ("let", Token::Keyword)
      ]
    );
  }

  #[test]
  fn rhai_unterminated_string_ends_at_line_end() {
    let lines = run(Lang::Rhai, &[r#"let s = "abc"#, "let"]);
    assert_eq!(lines[0].last(), Some(&(r#""abc"#, Token::String)));
    assert_eq!(lines[1], vec![("let", Token::Keyword)]);
  }

  #[test]
  fn rhai_functions_and_constants() {
    assert_eq!(
      one(Lang::Rhai, "notify (x); print; true"),
      vec![
        ("notify", Token::Function),
        ("print", Token::Function),
        ("true", Token::Constant)
      ]
    );
    assert_eq!(one(Lang::Rhai, "if (x)"), vec![("if", Token::Keyword)]);
  }

  #[test]
  fn rhai_numbers() {
    assert_eq!(
      one(Lang::Rhai, "0x1F 1_000 1.5e-3 a1"),
      vec![
        ("0x1F", Token::Number),
        ("1_000", Token::Number),
        ("1.5e-3", Token::Number)
      ]
    );
  }

  #[test]
  fn rhai_nested_block_comment() {
    let lines = run(Lang::Rhai, &["/* a /* b */ still", "more */ let", "let"]);
    assert_eq!(lines[0], vec![("/* a /* b */ still", Token::Comment)]);
    assert_eq!(
      lines[1],
      vec![("more */", Token::Comment), ("let", Token::Keyword)]
    );
    assert_eq!(lines[2], vec![("let", Token::Keyword)]);
  }

  #[test]
  fn rhai_backtick_spans_lines() {
    let lines = run(Lang::Rhai, &["let s = `a ${x}", "b` + 1"]);
    assert_eq!(
      lines[0],
      vec![("let", Token::Keyword), ("`a ${x}", Token::String)]
    );
    assert_eq!(lines[1], vec![("b`", Token::String), ("1", Token::Number)]);
  }

  #[test]
  fn change_line_invalidates_following_state() {
    let mut h = Highlighter::new(&Lang::Rhai);
    for line in ["let a", "let b", "let c"] {
      let _ = h.highlight_line(line).count();
    }
    assert_eq!(h.current_line(), 3);
    h.change_line(1);
    assert_eq!(h.current_line(), 1);
    let _ = h.highlight_line("/* open").count();
    let spans: Vec<_> = h.highlight_line("let c").collect();
    assert_eq!(spans, vec![(0..5, Token::Comment)]);
  }

  #[test]
  fn change_line_past_end_resumes_from_last_known() {
    let mut h = Highlighter::new(&Lang::Rhai);
    let _ = h.highlight_line("a").count();
    h.change_line(10);
    assert_eq!(h.current_line(), 1);
  }

  #[test]
  fn json_keys_and_values() {
    assert_eq!(
      one(
        Lang::Json,
        r#"  "name" : "v", "n": -1.5e3, "b": [true, false, null]"#
      ),
      vec![
        (r#""name""#, Token::Key),
        (r#""v""#, Token::String),
        (r#""n""#, Token::Key),
        ("-1.5e3", Token::Number),
        (r#""b""#, Token::Key),
        ("true", Token::Constant),
        ("false", Token::Constant),
        ("null", Token::Constant)
      ]
    );
  }

  const FRAGMENTS: &[&str] = &[
    "\\\"", "\"", "'", "`", "/*", "*/", "//", "\\\\", "é", "🎵", "日本", "0x", "1e", "-", ":", " ",
    "a", "let ", "fn f(", ")", "1.", "true", "${", "\\",
  ];

  fn check(lang: Lang, lines: &[String]) {
    let mut h = Highlighter::new(&lang);
    for line in lines {
      let spans: Vec<_> = h.highlight_line(line).collect();
      let mut prev_end = 0;
      for (r, _) in spans {
        assert!(r.start < r.end, "empty range in {line:?}");
        assert!(r.start >= prev_end, "unsorted or overlapping in {line:?}");
        assert!(r.end <= line.len(), "range past end in {line:?}");
        assert!(line.is_char_boundary(r.start), "bad start in {line:?}");
        assert!(line.is_char_boundary(r.end), "bad end in {line:?}");
        prev_end = r.end;
      }
    }
  }

  #[test]
  fn hostile_input_never_breaks_invariants() {
    let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = move || {
      seed = seed
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
      usize::try_from(seed >> 33).unwrap_or(0)
    };
    let mut lines: Vec<String> = (0..3000)
      .map(|_| {
        let count = next() % 12;
        (0..count)
          .map(|_| FRAGMENTS[next() % FRAGMENTS.len()])
          .collect()
      })
      .collect();
    lines.push(String::new());
    lines.push("/* never closed".to_owned());
    lines.push("a\"é".repeat(43_000));
    lines.push("/*".repeat(65_536));
    lines.push("日本`".repeat(30_000));
    lines.push("x".repeat(128 * 1024));
    lines.push(String::new());
    check(Lang::Rhai, &lines);
    check(Lang::Json, &lines);
  }
}
