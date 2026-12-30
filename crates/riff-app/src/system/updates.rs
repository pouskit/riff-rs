//! Update check: once per launch, shortly after a real startup (never during a measurement), and on request. A GET
//! request without body or token to the releases API, through the core's `Service` client. No user or installation
//! data is sent: no version in the agent, no identifier. Download and installation are in `update_install`, on click.

use crate::i18n::I18n;
use riff_core::net::Http;
use serde::Deserialize;
use std::cmp::Ordering;
use std::time::Duration;

/// Releases repository. Single constant. A 404 response from the API (without token) is shown by the interface as
/// "no public release".
pub const REPOSITORY: &str = "pouskit/riff-rs";
const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_BODY: u64 = 1024 * 1024;
const MAX_NOTES_CHARS: usize = 2000;
/// The release page can only be here: the address comes from the network, it is never opened as is otherwise.
const RELEASE_PAGE_PREFIX: &str = "https://github.com/";

#[must_use]
pub fn releases_url() -> String {
  format!("https://api.github.com/repos/{REPOSITORY}/releases/latest")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
  pub version: String,
  pub notes: String,
  pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
  UpToDate,
  Available(Release),
  /// The repository publishes no release readable without a token (404).
  NoRelease,
}

/// Check progress, shown in "About".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum UpdateState {
  #[default]
  Idle,
  Checking,
  Done(Outcome),
  Failed(CheckError),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CheckError {
  #[error("network error: {0}")]
  Network(String),
  #[error("rate limited by the release server, try again later")]
  RateLimited,
  #[error("unexpected reply from the release server ({0})")]
  Status(u16),
  #[error("unreadable reply from the release server")]
  Malformed,
}

impl CheckError {
  /// The message shown, in the language of the app. The technical cause stays as it is.
  #[must_use]
  pub fn message(&self, i18n: &I18n) -> String {
    match self {
      Self::Network(reason) => i18n
        .t("Network error: {reason}")
        .replace("{reason}", reason),
      Self::RateLimited => i18n.t("Rate limited by the release server, try again later"),
      Self::Status(status) => i18n
        .t("Unexpected reply from the release server ({status})")
        .replace("{status}", &status.to_string()),
      Self::Malformed => i18n.t("Unreadable reply from the release server"),
    }
  }
}

#[derive(Deserialize)]
struct RawRelease {
  tag_name: String,
  #[serde(default)]
  body: Option<String>,
  html_url: String,
  #[serde(default)]
  draft: bool,
  #[serde(default)]
  prerelease: bool,
}

const MAX_VERSION_CHARS: usize = 64;

/// Numeric parts of a version `v1.2.3-rc1+meta` and presence of a pre-release suffix. The version ends up in a path
/// and a URL: `None` for any character that a version does not have.
fn parse_version(text: &str) -> Option<(Vec<u64>, bool)> {
  let text = text.trim().trim_start_matches(['v', 'V']);
  let suffixes = text.split(['-', '+']).skip(1).all(|part| !part.is_empty());
  let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+');
  if !suffixes || text.len() > MAX_VERSION_CHARS || !text.chars().all(plain) {
    return None;
  }
  let without_build = text.split('+').next()?;
  let (core, pre) = match without_build.split_once('-') {
    Some((core, _)) => (core, true),
    None => (without_build, false),
  };
  let parts = core
    .split('.')
    .map(|part| part.parse::<u64>().ok())
    .collect::<Option<Vec<_>>>()?;
  (!parts.is_empty()).then_some((parts, pre))
}

/// `candidate` is strictly newer than `current`. `None`: one of the two is not a version.
fn compare(candidate: &str, current: &str) -> Option<Ordering> {
  let (mut a, a_pre) = parse_version(candidate)?;
  let (mut b, b_pre) = parse_version(current)?;
  let len = a.len().max(b.len());
  a.resize(len, 0);
  b.resize(len, 0);
  Some(a.cmp(&b).then_with(|| b_pre.cmp(&a_pre)))
}

fn truncate(notes: &str) -> String {
  let cut = notes
    .char_indices()
    .nth(MAX_NOTES_CHARS)
    .and_then(|(end, _)| notes.get(..end));
  match cut {
    Some(head) => format!("{}…", head.trim_end()),
    None => notes.trim().to_string(),
  }
}

/// Reads the API response. Pure: tests pass it recorded responses.
pub fn interpret(status: u16, body: &[u8], current: &str) -> Result<Outcome, CheckError> {
  match status {
    200 => {}
    404 => return Ok(Outcome::NoRelease),
    403 | 429 => return Err(CheckError::RateLimited),
    other => return Err(CheckError::Status(other)),
  }
  let raw: RawRelease = serde_json::from_slice(body).map_err(|_| CheckError::Malformed)?;
  if raw.draft || raw.prerelease {
    return Ok(Outcome::UpToDate);
  }
  if !raw.html_url.starts_with(RELEASE_PAGE_PREFIX) {
    return Err(CheckError::Malformed);
  }
  match compare(&raw.tag_name, current).ok_or(CheckError::Malformed)? {
    Ordering::Greater => Ok(Outcome::Available(Release {
      version: raw
        .tag_name
        .trim()
        .trim_start_matches(['v', 'V'])
        .to_string(),
      notes: truncate(raw.body.as_deref().unwrap_or_default()),
      url: raw.html_url,
    })),
    Ordering::Equal | Ordering::Less => Ok(Outcome::UpToDate),
  }
}

/// A GET request to `url`. `http` is the `Service` client: the host must be in its allowlist.
pub async fn check(http: &Http, url: &str, current: &str) -> Result<Outcome, CheckError> {
  let response = http
    .get(url)
    .header("Accept", "application/vnd.github+json")
    // GitHub rejects a request without an agent. Fixed value: neither version nor identifier.
    .header("User-Agent", "riff-rs")
    .timeout(TIMEOUT)
    .max_bytes(MAX_BODY)
    .send()
    .await
    .map_err(|error| CheckError::Network(error.to_string()))?;
  let status = response.status().as_u16();
  let body = response
    .bytes()
    .await
    .map_err(|error| CheckError::Network(error.to_string()))?;
  interpret(status, &body, current)
}

/// Checks the latest release of the repository against this program's version.
pub async fn check_latest() -> Result<Outcome, CheckError> {
  check(&Http::service(), &releases_url(), env!("CARGO_PKG_VERSION")).await
}

#[cfg(test)]
mod tests {
  use super::*;

  fn release(tag: &str) -> String {
    format!(
      r#"{{"tag_name":"{tag}","name":"Riff","draft":false,"prerelease":false,"html_url":"https://github.com/pouskit/riff-rs/releases/tag/{tag}","body":"- fix\n- nouveauté"}}"#
    )
  }

  #[test]
  fn a_newer_release_is_offered_with_its_notes_and_page() {
    let outcome = interpret(200, release("v0.2.0").as_bytes(), "0.1.0").unwrap();
    assert_eq!(
      outcome,
      Outcome::Available(Release {
        version: "0.2.0".into(),
        notes: "- fix\n- nouveauté".into(),
        url: "https://github.com/pouskit/riff-rs/releases/tag/v0.2.0".into(),
      })
    );
  }

  #[test]
  fn the_same_or_an_older_release_is_up_to_date() {
    assert_eq!(
      interpret(200, release("v0.1.0").as_bytes(), "0.1.0").unwrap(),
      Outcome::UpToDate
    );
    assert_eq!(
      interpret(200, release("0.0.9").as_bytes(), "0.1.0").unwrap(),
      Outcome::UpToDate
    );
  }

  #[test]
  fn versions_compare_numerically_not_as_text() {
    assert_eq!(compare("0.10.0", "0.9.0"), Some(Ordering::Greater));
    assert_eq!(compare("1.0", "1.0.0"), Some(Ordering::Equal));
    assert_eq!(compare("1.0.0", "1.0.0-rc1"), Some(Ordering::Greater));
    assert_eq!(compare("1.0.0-rc1", "1.0.0"), Some(Ordering::Less));
    assert_eq!(compare("1.2.3+build5", "1.2.3"), Some(Ordering::Equal));
    assert_eq!(compare("nightly", "1.0.0"), None);
  }

  #[test]
  fn a_missing_repository_is_not_an_error() {
    assert_eq!(
      interpret(404, br#"{"message":"Not Found"}"#, "0.1.0").unwrap(),
      Outcome::NoRelease
    );
  }

  #[test]
  fn a_rate_limit_is_reported_as_such() {
    let body = br#"{"message":"API rate limit exceeded"}"#;
    assert_eq!(interpret(403, body, "0.1.0"), Err(CheckError::RateLimited));
    assert_eq!(interpret(429, body, "0.1.0"), Err(CheckError::RateLimited));
  }

  #[test]
  fn other_statuses_and_garbage_are_errors() {
    assert_eq!(interpret(500, b"", "0.1.0"), Err(CheckError::Status(500)));
    assert_eq!(
      interpret(200, b"<html>", "0.1.0"),
      Err(CheckError::Malformed)
    );
    assert_eq!(
      interpret(200, release("nightly").as_bytes(), "0.1.0"),
      Err(CheckError::Malformed)
    );
  }

  #[test]
  fn a_release_page_outside_github_is_refused() {
    let body = release("v0.2.0").replace("https://github.com/", "https://evil.example/");
    assert_eq!(
      interpret(200, body.as_bytes(), "0.1.0"),
      Err(CheckError::Malformed)
    );
  }

  #[test]
  fn drafts_and_prereleases_are_ignored() {
    let body = release("v0.2.0").replace(r#""prerelease":false"#, r#""prerelease":true"#);
    assert_eq!(
      interpret(200, body.as_bytes(), "0.1.0").unwrap(),
      Outcome::UpToDate
    );
  }

  #[test]
  fn long_notes_are_cut_on_a_character_boundary() {
    let body = release("v0.2.0").replace("- fix", &"é".repeat(MAX_NOTES_CHARS + 50));
    let Outcome::Available(found) = interpret(200, body.as_bytes(), "0.1.0").unwrap() else {
      panic!("expected release")
    };
    assert_eq!(
      found.notes.chars().filter(|c| *c == 'é').count(),
      MAX_NOTES_CHARS
    );
    assert!(found.notes.ends_with('…'));
  }

  #[test]
  fn the_request_goes_through_the_service_allowlist_only() {
    assert!(releases_url().starts_with("https://api.github.com/repos/"));
    assert!(riff_core::net::allowlist::is_allowed("api.github.com"));
    assert!(!riff_core::os::is_allowed_external_url(
      "https://api.github.com/repos/x/y"
    ));
  }

  #[test]
  fn a_tag_that_is_not_a_plain_version_is_malformed() {
    for tag in [
      "v9.9.9-../../evil",
      "v9.9.9-rc1/x",
      "9.9.9-a b",
      "9.9.9+x\\\\y",
      "9.9.9-",
      "9.9.9-\u{e9}",
      &format!("9.9.9-{}", "a".repeat(100)),
    ] {
      assert_eq!(
        interpret(200, release(tag).as_bytes(), "0.1.0"),
        Err(CheckError::Malformed),
        "{tag}"
      );
    }
    assert!(matches!(
      interpret(200, release("v9.9.9-rc.1+build-5").as_bytes(), "0.1.0"),
      Ok(Outcome::Available(_))
    ));
  }

  #[test]
  fn long_notes_are_cut_on_a_character() {
    let cut = truncate(&"é日".repeat(MAX_NOTES_CHARS));
    assert_eq!(cut.chars().count(), MAX_NOTES_CHARS + 1);
    assert!(cut.ends_with('…'));
    assert_eq!(truncate(" é日 "), "é日");
    assert_eq!(truncate(""), "");
  }
}
