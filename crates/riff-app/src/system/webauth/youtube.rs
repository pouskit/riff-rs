//! YouTube preset: the `youtube.com` session cookies, after a Google sign-in started from YouTube Music.

use super::{Extraction, LoginRequest};
use std::time::Duration;

/// `SetSID` precedes the redirect that sets `LOGIN_INFO`: both groups are needed. `purpose` is the entropy of
/// `yt-cookies.txt` (`services/ytdlp.rs`, `SEAL_PURPOSE`). Only `youtube.com` cookies are sealed: none of
/// `google.com`.
pub const YOUTUBE: LoginRequest = LoginRequest {
  purpose: "youtube",
  title: "Sign in to YouTube",
  start_url: "https://music.youtube.com/",
  cookie_urls: &["https://music.youtube.com", "https://www.youtube.com"],
  required: &[&["SAPISID", "__Secure-3PAPISID"], &["LOGIN_INFO"]],
  keep_domains: &["youtube.com"],
  // Measured on a password sign-in from France, plus the 2FA, recovery and consent pages (not measured).
  // Never `*.google.com`: `sites.google.com` serves third-party content in a window without an address bar.
  allowed_hosts: &[
    "music.youtube.com",
    "www.youtube.com",
    "accounts.youtube.com",
    "consent.youtube.com",
    "accounts.google.com",
    "consent.google.com",
    "myaccount.google.com",
    "gds.google.com",
  ],
  allowed_extra: Some(accounts_google_cctld),
  extraction: Extraction::Cookies,
  timeout: Duration::from_secs(15 * 60),
  near: None,
};

/// `accounts.google.<suffix>` for a country domain of Google: where its cookies are set after sign-in (`SetSID`).
/// Nothing else under `google.*`.
fn accounts_google_cctld(host: &str) -> bool {
  host
    .strip_prefix("accounts.google.")
    .is_some_and(|suffix| GOOGLE_COUNTRY_SUFFIXES.binary_search(&suffix).is_ok())
}

/// Country domains of Google (`.google.<cc>`, `.google.co.<cc>`, `.google.com.<cc>`), from
/// `https://www.google.com/supported_domains` read on 2026-12-05 (`.google.com` and `.google.cat` left out).
/// Includes the measured cases `fr`, `com.tr` and `co.uk`. Sorted: looked up by binary search.
const GOOGLE_COUNTRY_SUFFIXES: [&str; 185] = [
  "ad", "ae", "al", "am", "as", "at", "az", "ba", "be", "bf", "bg", "bi", "bj", "bs", "bt", "by",
  "ca", "cd", "cf", "cg", "ch", "ci", "cl", "cm", "cn", "co.ao", "co.bw", "co.ck", "co.cr",
  "co.id", "co.il", "co.in", "co.jp", "co.ke", "co.kr", "co.ls", "co.ma", "co.mz", "co.nz",
  "co.th", "co.tz", "co.ug", "co.uk", "co.uz", "co.ve", "co.vi", "co.za", "co.zm", "co.zw",
  "com.af", "com.ag", "com.ar", "com.au", "com.bd", "com.bh", "com.bn", "com.bo", "com.br",
  "com.bz", "com.co", "com.cu", "com.cy", "com.do", "com.ec", "com.eg", "com.et", "com.fj",
  "com.gh", "com.gi", "com.gt", "com.hk", "com.jm", "com.kh", "com.kw", "com.lb", "com.ly",
  "com.mm", "com.mt", "com.mx", "com.my", "com.na", "com.ng", "com.ni", "com.np", "com.om",
  "com.pa", "com.pe", "com.pg", "com.ph", "com.pk", "com.pr", "com.py", "com.qa", "com.sa",
  "com.sb", "com.sg", "com.sl", "com.sv", "com.tj", "com.tr", "com.tw", "com.ua", "com.uy",
  "com.vc", "com.vn", "cv", "cz", "de", "dj", "dk", "dm", "dz", "ee", "es", "fi", "fm", "fr", "ga",
  "ge", "gg", "gl", "gm", "gr", "gy", "hn", "hr", "ht", "hu", "ie", "im", "iq", "is", "it", "je",
  "jo", "kg", "ki", "kz", "la", "li", "lk", "lt", "lu", "lv", "md", "me", "mg", "mk", "ml", "mn",
  "mu", "mv", "mw", "ne", "nl", "no", "nr", "nu", "pl", "pn", "ps", "pt", "ro", "rs", "ru", "rw",
  "sc", "se", "sh", "si", "sk", "sm", "sn", "so", "sr", "st", "td", "tg", "tl", "tm", "tn", "to",
  "tt", "vu", "ws",
];

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn country_sign_in_hosts_only() {
    for host in [
      "accounts.google.fr",
      "accounts.google.de",
      "accounts.google.com.tr",
      "accounts.google.co.uk",
      "accounts.google.com.br",
    ] {
      assert!(accounts_google_cctld(host), "{host}");
    }
    for host in [
      "accounts.google.com",
      "sites.google.com",
      "accounts.google.com.evil.com",
      "accounts.google.fr.evil.com",
      "accounts.google.c0m",
      "accounts.google.f1",
      "accounts.google.co.uk.evil",
      "accounts.google.xn--p1ai",
      "accounts.google.org.uk",
      "accounts.google.",
      "evilaccounts.google.fr",
      "x.accounts.google.fr",
      "accounts.google.FR",
      "accounts.google.co.fr",
      "accounts.google.com.fr",
      "accounts.google.us",
      "accounts.google.zz",
      "accounts.google.com.xx",
      "accounts.google.cat",
    ] {
      assert!(!accounts_google_cctld(host), "{host}");
    }
  }

  #[test]
  fn the_country_list_is_sorted_for_binary_search() {
    assert!(GOOGLE_COUNTRY_SUFFIXES.is_sorted());
  }
}
