//! Netscape `cookies.txt` jar: parsing, filtering and serialization. Values never reach `Debug` or logs.

use std::fmt;
use zeroize::Zeroizing;

/// Longest text parsed. Beyond it the jar is empty.
const MAX_TEXT_BYTES: usize = 4 * 1024 * 1024;
/// Most cookies kept.
const MAX_COOKIES: usize = 3_000;
const HTTP_ONLY_PREFIX: &str = "#HttpOnly_";

/// One cookie of the Netscape format.
#[derive(Clone)]
pub struct Cookie {
  pub domain: String,
  pub include_subdomains: bool,
  pub path: String,
  pub secure: bool,
  pub expires: i64,
  pub name: String,
  pub value: Zeroizing<String>,
  pub http_only: bool,
}

/// Set of cookies.
#[derive(Clone, Default)]
pub struct CookieJar {
  cookies: Vec<Cookie>,
}

impl fmt::Debug for CookieJar {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "CookieJar({} cookies)", self.cookies.len())
  }
}

/// `domain` is `suffix` or one of its subdomains, ignoring case and a leading dot.
fn domain_matches(domain: &str, suffix: &str) -> bool {
  let domain = domain.trim_start_matches('.');
  let suffix = suffix.trim_start_matches('.');
  let (domain, suffix) = (domain.as_bytes(), suffix.as_bytes());
  if domain.len() < suffix.len() || suffix.is_empty() {
    return false;
  }
  let split = domain.len() - suffix.len();
  domain[split..].eq_ignore_ascii_case(suffix) && (split == 0 || domain[split - 1] == b'.')
}

fn parse_line(line: &str) -> Option<Cookie> {
  let (line, http_only) = match line.strip_prefix(HTTP_ONLY_PREFIX) {
    Some(rest) => (rest, true),
    None => (line, false),
  };
  if line.is_empty() || line.starts_with('#') {
    return None;
  }
  let mut fields = line.splitn(7, '\t');
  let domain = fields.next()?;
  let include_subdomains = fields.next()?;
  let path = fields.next()?;
  let secure = fields.next()?;
  let expires = fields.next()?;
  let name = fields.next()?;
  let value = fields.next()?;
  Some(Cookie {
    domain: domain.to_string(),
    include_subdomains: include_subdomains.eq_ignore_ascii_case("TRUE"),
    path: path.to_string(),
    secure: secure.eq_ignore_ascii_case("TRUE"),
    expires: expires.trim().parse().unwrap_or(0),
    name: name.to_string(),
    value: Zeroizing::new(value.trim_end_matches(['\r', '\n']).to_string()),
    http_only,
  })
}

impl CookieJar {
  /// Parses Netscape text. Tolerant: unusable lines are skipped. Bounded input (4 MiB, 3 000 cookies).
  #[must_use]
  pub fn parse(text: &str) -> Self {
    if text.len() > MAX_TEXT_BYTES {
      return Self::default();
    }
    let cookies = text
      .lines()
      .filter_map(|line| parse_line(line.trim_end_matches('\r')))
      .take(MAX_COOKIES)
      .collect();
    Self { cookies }
  }

  /// Netscape text in the yt-dlp format.
  #[must_use]
  pub fn to_netscape(&self) -> Zeroizing<String> {
    let mut out = Zeroizing::new(String::from("# Netscape HTTP Cookie File\n"));
    for c in &self.cookies {
      if c.http_only {
        out.push_str(HTTP_ONLY_PREFIX);
      }
      let flag = |b: bool| if b { "TRUE" } else { "FALSE" };
      out.push_str(&format!(
        "{}\t{}\t{}\t{}\t{}\t{}\t",
        c.domain,
        flag(c.include_subdomains),
        c.path,
        flag(c.secure),
        c.expires,
        c.name
      ));
      out.push_str(&c.value);
      out.push('\n');
    }
    out
  }

  /// True if the jar holds a YouTube session: `LOGIN_INFO`, or `SAPISID` together with `SID`.
  #[must_use]
  pub fn has_yt_login(&self) -> bool {
    let (mut login_info, mut sapisid, mut sid) = (false, false, false);
    for c in self
      .cookies
      .iter()
      .filter(|c| domain_matches(&c.domain, "youtube.com"))
    {
      match c.name.as_str() {
        "LOGIN_INFO" => login_info = true,
        "SAPISID" => sapisid = true,
        "SID" => sid = true,
        _ => {}
      }
    }
    login_info || (sapisid && sid)
  }

  /// Keeps only `suffix` and its subdomains.
  pub fn retain_domain(&mut self, suffix: &str) {
    self.cookies.retain(|c| domain_matches(&c.domain, suffix));
  }

  /// Cookies of `suffix` and its subdomains.
  pub fn cookies_for<'a>(&'a self, suffix: &'a str) -> impl Iterator<Item = &'a Cookie> {
    self
      .cookies
      .iter()
      .filter(move |c| domain_matches(&c.domain, suffix))
  }

  #[must_use]
  pub fn cookies(&self) -> &[Cookie] {
    &self.cookies
  }

  #[must_use]
  pub fn len(&self) -> usize {
    self.cookies.len()
  }

  #[must_use]
  pub fn is_empty(&self) -> bool {
    self.cookies.is_empty()
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn line(domain: &str, name: &str) -> String {
    format!("{domain}\tTRUE\t/\tTRUE\t1893456000\t{name}\tfake\n")
  }

  #[test]
  fn an_httponly_line_is_kept_with_its_flag() {
    let jar = CookieJar::parse("#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t5\tSID\tfake\n");
    assert_eq!(jar.len(), 1);
    let c = &jar.cookies()[0];
    assert!(c.http_only && c.secure && c.include_subdomains);
    assert_eq!(
      (c.domain.as_str(), c.name.as_str(), c.expires),
      (".youtube.com", "SID", 5)
    );
    assert_eq!(c.value.as_str(), "fake");
  }

  #[test]
  fn comments_and_short_lines_are_ignored() {
    let text = format!(
      "# Netscape HTTP Cookie File\n# .youtube.com\tTRUE\t/\tTRUE\t1\tSID\tv\n\n.youtube.com\tTRUE\t/\n{}",
      line(".youtube.com", "PREF")
    );
    let jar = CookieJar::parse(&text);
    assert_eq!(jar.len(), 1);
    assert_eq!(jar.cookies()[0].name, "PREF");
  }

  #[test]
  fn hostile_text_neither_panics_nor_grows_unbounded() {
    assert_eq!(CookieJar::parse(&"\t".repeat(10_000)).len(), 1);
    assert_eq!(CookieJar::parse("\t\t\t\t\t\t\n\t\t\t\t\t\t\t\n").len(), 2);
    assert!(CookieJar::parse("#HttpOnly_\n#HttpOnly_#\n\r\n").is_empty());
    let many = line(".youtube.com", "A").repeat(5_000);
    assert_eq!(CookieJar::parse(&many).len(), MAX_COOKIES);
    let huge = "x".repeat(MAX_TEXT_BYTES + 1);
    assert!(CookieJar::parse(&huge).is_empty());
  }

  #[test]
  fn retain_domain_keeps_exact_subdomains_only() {
    let mut text = String::new();
    for d in [
      "youtube.com",
      ".youtube.com",
      "music.youtube.com",
      ".YouTube.com",
      "notyoutube.com",
      "youtube.com.evil.net",
      ".google.com",
    ] {
      text.push_str(&line(d, "N"));
    }
    let mut jar = CookieJar::parse(&text);
    jar.retain_domain("youtube.com");
    let kept: Vec<&str> = jar.cookies().iter().map(|c| c.domain.as_str()).collect();
    assert_eq!(
      kept,
      [
        "youtube.com",
        ".youtube.com",
        "music.youtube.com",
        ".YouTube.com"
      ]
    );
  }

  #[test]
  fn netscape_round_trip_keeps_httponly_and_fields() {
    let text = format!(
      "#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t7\tSID\tfake\n{}",
      line(".youtube.com", "PREF")
    );
    let out = CookieJar::parse(&text).to_netscape();
    assert!(out.starts_with("# Netscape HTTP Cookie File\n"));
    assert!(out.ends_with(&text));
  }

  #[test]
  fn login_rule_matches_the_previous_one() {
    assert!(CookieJar::parse(&line(".youtube.com", "LOGIN_INFO")).has_yt_login());
    let both = format!(
      "{}{}",
      line(".youtube.com", "SAPISID"),
      line(".youtube.com", "SID")
    );
    assert!(CookieJar::parse(&both).has_yt_login());
    assert!(!CookieJar::parse(&line(".youtube.com", "SID")).has_yt_login());
    assert!(!CookieJar::parse(&line(".example.com", "LOGIN_INFO")).has_yt_login());
    assert!(!CookieJar::parse(&line(".notyoutube.com", "LOGIN_INFO")).has_yt_login());
  }

  #[test]
  fn debug_never_shows_values() {
    let jar = CookieJar::parse(&line(".youtube.com", "SID"));
    assert_eq!(format!("{jar:?}"), "CookieJar(1 cookies)");
  }
}
