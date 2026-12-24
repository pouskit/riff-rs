//! Invite links: the web page and the `riff://` scheme. Anyone can write one: the reading is strict and bounded.

use super::code::{ALPHABET, CODE_LEN, JamCode};

/// Web page of an invitation. The code goes after `#`: the server never receives it.
pub const PAGE_URL: &str = "https://pouskit.github.io/riff-rs/jam/";
/// Length of the scheme and host of [`PAGE_URL`], compared without case unlike the path.
pub(crate) const PAGE_ORIGIN_LEN: usize = "https://pouskit.github.io".len();
const APP_SCHEME: &str = "riff:";
const APP_URL: &str = "riff://jam/";
/// A longer link is not even looked at.
pub const MAX_LINK: usize = 128;

/// Link to share: the web page, which opens Riff or offers to install it.
#[must_use]
pub fn page_link(code: &JamCode) -> String {
  format!("{PAGE_URL}#{}", code.display())
}

/// Link that opens Riff directly.
#[must_use]
pub fn app_link(code: &JamCode) -> String {
  format!("{APP_URL}{}", code.display())
}

/// `true` for a text of the `riff:` scheme, readable or not.
#[must_use]
pub fn is_app_scheme(text: &str) -> bool {
  after(text, APP_SCHEME).is_some()
}

/// Code of an invite link, in its page or `riff://` form. `None` for anything else.
#[must_use]
pub fn code_from_link(link: &str) -> Option<JamCode> {
  if link.len() > MAX_LINK {
    return None;
  }
  let code = after(link, APP_URL).or_else(|| {
    let (origin, path) = PAGE_URL.split_at(PAGE_ORIGIN_LEN);
    after(link, origin)?.strip_prefix(path)?.strip_prefix('#')
  })?;
  strict_code(code.strip_suffix('/').unwrap_or(code))
}

/// What follows `head`, compared without ASCII case.
pub(crate) fn after<'a>(text: &'a str, head: &str) -> Option<&'a str> {
  let (start, rest) = text.split_at_checked(head.len())?;
  start.eq_ignore_ascii_case(head).then_some(rest)
}

/// Half a code, one optional dash, the other half. [`JamCode::parse`] alone also takes spaces and any dashes.
fn strict_code(text: &str) -> Option<JamCode> {
  let (head, tail) = text.split_at_checked(CODE_LEN / 2)?;
  let tail = tail.strip_prefix('-').unwrap_or(tail);
  let symbol = |byte: u8| ALPHABET.contains(&byte.to_ascii_uppercase());
  if tail.len() != CODE_LEN / 2 || !head.bytes().chain(tail.bytes()).all(symbol) {
    return None;
  }
  JamCode::parse(text)
}

#[cfg(test)]
mod tests {
  use super::*;

  fn code() -> JamCode {
    JamCode::parse("K7Q-M2X").expect("code")
  }

  #[test]
  fn both_forms_read() {
    for link in [
      "riff://jam/K7Q-M2X",
      "riff://jam/K7QM2X",
      "riff://jam/k7q-m2x",
      "riff://jam/K7Q-M2X/",
      "RIFF://JAM/k7qm2x",
      "https://pouskit.github.io/riff-rs/jam/#K7Q-M2X",
      "https://pouskit.github.io/riff-rs/jam/#k7qm2x/",
      "HTTPS://Pouskit.GitHub.IO/riff-rs/jam/#K7Q-M2X",
    ] {
      assert_eq!(code_from_link(link), Some(code()), "{link}");
    }
  }

  #[test]
  fn what_it_writes_it_reads() {
    assert_eq!(
      page_link(&code()),
      "https://pouskit.github.io/riff-rs/jam/#K7Q-M2X"
    );
    assert_eq!(app_link(&code()), "riff://jam/K7Q-M2X");
    assert_eq!(code_from_link(&page_link(&code())), Some(code()));
    assert_eq!(code_from_link(&app_link(&code())), Some(code()));
  }

  #[test]
  fn anything_else_is_refused() {
    for link in [
      "",
      "K7Q-M2X",
      "riff:",
      "riff://jam/",
      "riff:jam/K7Q-M2X",
      "riff://join/K7Q-M2X",
      "riff://jam/x/K7Q-M2X",
      "riff://jam/K7Q-M2",
      "riff://jam/K7Q-M2XA",
      "riff://jam/K7Q--M2X",
      "riff://jam/K7QM-2X",
      "riff://jam/-K7QM2X",
      "riff://jam/K7Q-M2X-",
      "riff://jam/K7Q M2X",
      "riff://jam/K7O-M2X",
      "riff://jam/K70-M2X",
      "riff://jam/K7I-M2X",
      "riff://jam/K71-M2X",
      "riff://jam/\u{212a}7Q-M2X",
      "riff://jam/K7é-M2X",
      "riff://jamé",
      "riff://jam/%4B7Q-M2X",
      "riff://jam/K7Q-M2X%20",
      "riff://jam/K7Q-M2X?x=1",
      "riff://jam/K7Q-M2X#a",
      "riff://jam/K7Q-M2X//",
      "riff://jam/K7Q-M2X ",
      " riff://jam/K7Q-M2X",
      "riff://jam/K7Q-M2X\0",
      "riff://jam/K7Q-M2X\" --scene",
      "http://pouskit.github.io/riff-rs/jam/#K7Q-M2X",
      "https://pouskit.github.io.evil.example/riff-rs/jam/#K7Q-M2X",
      "https://evil.example/riff-rs/jam/#K7Q-M2X",
      "https://user@pouskit.github.io/riff-rs/jam/#K7Q-M2X",
      "https://pouskit.github.io/Riff-rs/jam/#K7Q-M2X",
      "https://pouskit.github.io/riff-rs/jam#K7Q-M2X",
      "https://pouskit.github.io/riff-rs/jam/K7Q-M2X",
      "https://pouskit.github.io/riff-rs/jam/?a=1#K7Q-M2X",
      "https://pouskit.github.io/riff-rs/jam/##K7Q-M2X",
    ] {
      assert_eq!(code_from_link(link), None, "{link:?}");
    }
  }

  #[test]
  fn a_long_link_is_refused_before_being_read() {
    let long = format!("riff://jam/{}", "A".repeat(10_000));
    assert_eq!(code_from_link(&long), None);
    assert_eq!(code_from_link(&"é".repeat(5_000)), None);
  }

  #[test]
  fn the_scheme_is_seen_without_case() {
    for text in ["riff:", "RIFF://jam/x", "Riff:anything"] {
      assert!(is_app_scheme(text), "{text}");
    }
    for text in ["riffjamabc", "riff", "https://riff:", "rifé:", "a.mp3"] {
      assert!(!is_app_scheme(text), "{text}");
    }
  }

  const PAGE: &str = include_str!("../../../../docs/jam/index.html");
  const SCRIPT: &str = include_str!("../../../../docs/jam/jam.js");

  /// The web page reads the code with the alphabet and the rule of the app.
  #[test]
  fn the_web_page_reads_codes_like_the_app() {
    let alphabet = std::str::from_utf8(ALPHABET).expect("ASCII");
    let half = CODE_LEN / 2;
    for line in [
      format!("const ALPHABET = \"{alphabet}\";"),
      format!(
        "const RULE = new RegExp(`^#([${{ALPHABET}}]{{{half}}})-?([${{ALPHABET}}]{{{half}}})/?$`, \"i\");"
      ),
      format!("\"{APP_URL}\""),
    ] {
      assert!(SCRIPT.contains(&line), "{line}");
    }
  }

  #[test]
  fn the_web_page_loads_nothing_from_elsewhere_and_writes_text_only() {
    assert!(PAGE.contains(
      "content=\"default-src 'none'; style-src 'self'; script-src 'self'; img-src 'self'; base-uri 'none'; form-action 'none'\""
    ));
    assert!(PAGE.contains("<meta name=\"referrer\" content=\"no-referrer\">"));
    assert!(PAGE.contains("<meta name=\"robots\" content=\"noindex\">"));
    // The only address of another site is the download of Riff.
    let external: Vec<&str> = PAGE
      .split('"')
      .filter(|value| value.contains("//"))
      .collect();
    assert_eq!(
      external,
      ["https://github.com/pouskit/riff-rs/releases/latest"]
    );
    for forbidden in ["<style", "style=", "onload=", "onclick="] {
      assert!(!PAGE.contains(forbidden), "{forbidden}");
    }
    for forbidden in [
      "innerHTML",
      "outerHTML",
      "insertAdjacentHTML",
      "eval(",
      "fetch(",
    ] {
      assert!(!SCRIPT.contains(forbidden), "{forbidden}");
    }
  }
}
