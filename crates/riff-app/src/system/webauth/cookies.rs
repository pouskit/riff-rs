//! Cookies read from WebView2: domain filter, duplicates, Netscape form, required names.

use riff_core::cookie_jar::{Cookie, CookieJar};
use std::collections::HashSet;
use zeroize::Zeroizing;

/// A cookie as `ICoreWebView2Cookie` describes it. `domain` keeps its raw form: a leading dot marks a domain
/// cookie, which yt-dlp must see as such (`TRUE` in the second column) or it duplicates the cookie on the next
/// `Set-Cookie`.
pub(super) struct RawCookie {
  pub name: String,
  pub value: Zeroizing<String>,
  pub domain: String,
  pub path: String,
  /// Seconds since the Unix epoch; `-1` for a session cookie.
  pub expires: f64,
  pub session: bool,
  pub http_only: bool,
  pub secure: bool,
}

/// `domain` (leading dot ignored, any case) is under one of `keep`.
fn kept(domain: &str, keep: &[&str]) -> bool {
  let domain = domain.trim_start_matches('.').to_ascii_lowercase();
  keep.iter().any(|suffix| {
    domain
      .strip_suffix(suffix)
      .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
  })
}

/// Netscape cookie, or `None` if a field would break a line of the format (tab, line break) or is missing.
fn netscape_cookie(raw: RawCookie) -> Option<Cookie> {
  let breaks = |field: &str| field.contains(['\t', '\r', '\n']);
  if raw.name.is_empty()
    || raw.domain.is_empty()
    || [
      raw.name.as_str(),
      raw.value.as_str(),
      &raw.domain,
      &raw.path,
    ]
    .into_iter()
    .any(breaks)
  {
    return None;
  }
  let expires = if raw.session || !raw.expires.is_finite() || raw.expires <= 0.0 {
    0
  } else {
    // Saturating conversion: a date beyond `i64` stays far in the future.
    raw.expires as i64
  };
  Some(Cookie {
    include_subdomains: raw.domain.starts_with('.'),
    domain: raw.domain,
    path: if raw.path.is_empty() {
      "/".into()
    } else {
      raw.path
    },
    secure: raw.secure,
    expires,
    name: raw.name,
    value: raw.value,
    http_only: raw.http_only,
  })
}

/// Cookies under `keep`, first of each (domain, name, path), as a jar. Everything else is dropped here.
pub(super) fn jar(raw: Vec<RawCookie>, keep: &[&str]) -> CookieJar {
  let mut seen = HashSet::new();
  raw
    .into_iter()
    .filter(|c| kept(&c.domain, keep))
    .filter_map(netscape_cookie)
    .filter(|c| {
      seen.insert((
        c.domain.to_ascii_lowercase(),
        c.name.clone(),
        c.path.clone(),
      ))
    })
    .collect()
}

/// Every group of `required` has one of its names among the non-empty cookies of `jar`.
pub(super) fn required_met(required: &[&[&str]], jar: &CookieJar) -> bool {
  let names: HashSet<&str> = jar
    .cookies()
    .iter()
    .filter(|c| !c.value.is_empty())
    .map(|c| c.name.as_str())
    .collect();
  required
    .iter()
    .all(|group| group.iter().any(|name| names.contains(name)))
}

#[cfg(test)]
mod tests {
  use super::*;

  fn raw(domain: &str, name: &str) -> RawCookie {
    RawCookie {
      name: name.into(),
      value: Zeroizing::new("fake".into()),
      domain: domain.into(),
      path: "/".into(),
      expires: 1_893_456_000.0,
      session: false,
      http_only: false,
      secure: true,
    }
  }

  fn lines(jar: &CookieJar) -> Vec<String> {
    jar
      .to_netscape()
      .lines()
      .skip(1)
      .map(str::to_owned)
      .collect()
  }

  #[test]
  fn domain_cookies_get_true_and_host_cookies_false() {
    let jar = jar(
      vec![raw(".youtube.com", "SID"), raw("music.youtube.com", "PREF")],
      &["youtube.com"],
    );
    assert_eq!(
      lines(&jar),
      [
        ".youtube.com\tTRUE\t/\tTRUE\t1893456000\tSID\tfake",
        "music.youtube.com\tFALSE\t/\tTRUE\t1893456000\tPREF\tfake",
      ]
    );
  }

  #[test]
  fn httponly_and_session_cookies_keep_the_ytdlp_form() {
    let mut sid = raw(".youtube.com", "__Secure-3PSID");
    sid.http_only = true;
    sid.session = true;
    let mut ysc = raw(".youtube.com", "YSC");
    ysc.expires = -1.0;
    ysc.secure = false;
    let mut nan = raw(".youtube.com", "NAN");
    nan.expires = f64::NAN;
    nan.path = String::new();
    assert_eq!(
      lines(&jar(vec![sid, ysc, nan], &["youtube.com"])),
      [
        "#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t0\t__Secure-3PSID\tfake",
        ".youtube.com\tTRUE\t/\tFALSE\t0\tYSC\tfake",
        ".youtube.com\tTRUE\t/\tTRUE\t0\tNAN\tfake",
      ]
    );
  }

  #[test]
  fn only_kept_domains_reach_the_jar() {
    let all = vec![
      raw(".google.com", "SAPISID"),
      raw("accounts.google.com", "LSID"),
      raw(".youtube.com", "SAPISID"),
      raw(".YouTube.com", "LOGIN_INFO"),
      raw("notyoutube.com", "X"),
      raw(".youtube.com.evil.net", "Y"),
    ];
    let jar = jar(all, &["youtube.com"]);
    let domains: Vec<&str> = jar.cookies().iter().map(|c| c.domain.as_str()).collect();
    assert_eq!(domains, [".youtube.com", ".YouTube.com"]);
    assert!(!lines(&jar).iter().any(|l| l.contains("google")));
  }

  #[test]
  fn duplicates_from_two_cookie_urls_are_merged() {
    let mut second = raw(".youtube.com", "SID");
    second.value = Zeroizing::new("other".into());
    let jar = jar(
      vec![
        raw(".youtube.com", "SID"),
        raw("music.youtube.com", "SID"),
        second,
      ],
      &["youtube.com"],
    );
    assert_eq!(jar.len(), 2);
    assert_eq!(jar.cookies()[0].value.as_str(), "fake");
  }

  #[test]
  fn fields_that_would_break_a_line_drop_the_cookie() {
    let mut tab = raw(".youtube.com", "A");
    tab.value = Zeroizing::new("x\ty".into());
    let mut newline = raw(".youtube.com", "B");
    newline.value = Zeroizing::new("x\n.evil.com\tTRUE\t/\tTRUE\t0\tSID\tz".into());
    let mut path = raw(".youtube.com", "C");
    path.path = "/\r".into();
    let jar = jar(
      vec![tab, newline, path, raw(".youtube.com", ""), raw("", "E")],
      &["youtube.com"],
    );
    assert!(jar.is_empty());
  }

  #[test]
  fn required_is_an_and_of_ors() {
    let required: &[&[&str]] = &[&["SAPISID", "__Secure-3PAPISID"], &["LOGIN_INFO"]];
    let build = |names: &[&str]| {
      jar(
        names.iter().map(|n| raw(".youtube.com", n)).collect(),
        &["youtube.com"],
      )
    };
    assert!(required_met(required, &build(&["SAPISID", "LOGIN_INFO"])));
    assert!(required_met(
      required,
      &build(&["__Secure-3PAPISID", "LOGIN_INFO"])
    ));
    assert!(!required_met(required, &build(&["SAPISID", "SID"])));
    assert!(!required_met(required, &build(&["LOGIN_INFO"])));
    assert!(!required_met(required, &build(&[])));
    let mut empty = raw(".youtube.com", "LOGIN_INFO");
    empty.value = Zeroizing::new(String::new());
    let jar = jar(
      vec![raw(".youtube.com", "SAPISID"), empty],
      &["youtube.com"],
    );
    assert!(!required_met(required, &jar));
  }

  #[test]
  fn a_google_cookie_never_satisfies_a_youtube_requirement() {
    let jar = jar(
      vec![
        raw(".google.com", "SAPISID"),
        raw(".youtube.com", "LOGIN_INFO"),
      ],
      &["youtube.com"],
    );
    assert!(!required_met(&[&["SAPISID"], &["LOGIN_INFO"]], &jar));
  }
}
