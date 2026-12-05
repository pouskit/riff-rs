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

/// `accounts.google.<xx>`, `accounts.google.co.<xx>`, `accounts.google.com.<xx>`, `<xx>` two ASCII letters:
/// country domains where Google sets its cookies after sign-in (`SetSID`). Nothing else under `google.*`.
fn accounts_google_cctld(host: &str) -> bool {
  let Some(rest) = host.strip_prefix("accounts.google.") else {
    return false;
  };
  let country = rest
    .strip_prefix("co.")
    .or_else(|| rest.strip_prefix("com."))
    .unwrap_or(rest);
  country.len() == 2 && country.bytes().all(|b| b.is_ascii_lowercase())
}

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
    ] {
      assert!(!accounts_google_cctld(host), "{host}");
    }
  }
}
