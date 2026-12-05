//! Netscape `cookies.txt` jar: parsing, filtering and serialization. Values never reach `Debug` or logs.

use std::fmt;
use zeroize::Zeroizing;

/// Longest cookie text or file handled, sealed or clear. Beyond it the jar is empty.
pub const MAX_TEXT_BYTES: u64 = 8 * 1024 * 1024;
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

fn parse_line(line: &str, only: Option<&str>) -> Option<Cookie> {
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
  if only.is_some_and(|suffix| !domain_matches(domain, suffix)) {
    return None;
  }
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

/// Same bound as [`CookieJar::parse`]: 3 000 cookies at most.
impl FromIterator<Cookie> for CookieJar {
  fn from_iter<I: IntoIterator<Item = Cookie>>(iter: I) -> Self {
    Self {
      cookies: iter.into_iter().take(MAX_COOKIES).collect(),
    }
  }
}

impl CookieJar {
  /// Parses Netscape text. Tolerant: unusable lines are skipped. Bounded input (8 MiB, 3 000 cookies).
  #[must_use]
  pub fn parse(text: &str) -> Self {
    Self::parse_filtered(text, None)
  }

  /// Like [`parse`](Self::parse), keeping only `suffix` and its subdomains. The filter runs before the bound
  /// on the number of cookies: a large browser export does not hide its YouTube cookies.
  #[must_use]
  pub fn parse_domain(text: &str, suffix: &str) -> Self {
    Self::parse_filtered(text, Some(suffix))
  }

  fn parse_filtered(text: &str, only: Option<&str>) -> Self {
    if text.len() as u64 > MAX_TEXT_BYTES {
      return Self::default();
    }
    let cookies = text
      .lines()
      .filter_map(|line| parse_line(line.trim_end_matches('\r'), only))
      .take(MAX_COOKIES)
      .collect();
    Self { cookies }
  }

  /// Netscape text in the yt-dlp format. Sized up front: the buffer holding the values is never reallocated.
  #[must_use]
  pub fn to_netscape(&self) -> Zeroizing<String> {
    const HEADER: &str = "# Netscape HTTP Cookie File\n";
    // Prefix, two flags, expiry and separators: 48 bytes at most besides the text fields.
    let capacity = HEADER.len()
      + self
        .cookies
        .iter()
        .map(|c| 48 + c.domain.len() + c.path.len() + c.name.len() + c.value.len())
        .sum::<usize>();
    let mut out = Zeroizing::new(String::with_capacity(capacity));
    out.push_str(HEADER);
    let flag = |b: bool| if b { "TRUE" } else { "FALSE" };
    for c in &self.cookies {
      if c.http_only {
        out.push_str(HTTP_ONLY_PREFIX);
      }
      for field in [
        c.domain.as_str(),
        flag(c.include_subdomains),
        c.path.as_str(),
        flag(c.secure),
        &c.expires.to_string(),
        c.name.as_str(),
      ] {
        out.push_str(field);
        out.push('\t');
      }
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
    let huge = "x".repeat(MAX_TEXT_BYTES as usize + 1);
    assert!(CookieJar::parse(&huge).is_empty());
  }

  #[test]
  fn the_domain_filter_runs_before_the_cookie_bound() {
    let mut text = line(".example.com", "A").repeat(3_500);
    text.push_str(&line(".youtube.com", "LOGIN_INFO"));
    assert_eq!(CookieJar::parse(&text).len(), MAX_COOKIES);
    let jar = CookieJar::parse_domain(&text, "youtube.com");
    assert_eq!(jar.len(), 1);
    assert!(jar.has_yt_login());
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
