//! Replay of network responses, for tests. Compiled only with the `replay` feature, never by default nor in release.
//!
//! A request is identified by its method, its normalized URL (without tracking parameters, without fragment, sorted
//! parameters, secrets masked by [`redact`]) and the SHA-256 hash of its body. The response is read from
//! `<folder>/<host>/<hash>.json`. Without a fixture, the request fails with the missing URL: the real network is never
//! reached, except with `RIFF_HTTP_RECORD=1`, which then records the real response (after checking for secrets).
//!
//! Secret parameters (see [`redact`]) enter the key through a SHA-256 digest of their value: never in plaintext.
//! Known limit: replay does not follow redirects. The fixture of a request that was redirected carries the
//! final response (`final_url`); a handwritten 3xx fixture is served as is. The per-hop network policy is
//! tested in `net.rs`.
//!
//! Activation: `RIFF_HTTP_FIXTURES=<folder>` before building the client, or `Http::with_replay(Replay::new(dir))`.

use super::Error;
use crate::logging::redact;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use reqwest::{ResponseBuilderExt, StatusCode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;
use url::Url;

/// Cap on a recorded body.
const RECORD_MAX_BYTES: usize = 16 * 1024 * 1024;
/// Response headers kept. Everything else (`Set-Cookie`, `Authorization`...) is dropped.
const KEPT_HEADERS: &[&str] = &[
  "content-type",
  "content-language",
  "location",
  "retry-after",
];

/// Fixture on disk. Fields without `default` are mandatory, including for a handwritten fixture.
#[derive(Debug, Serialize, Deserialize)]
pub struct Fixture {
  /// Recording date (RFC 3339), informative.
  #[serde(default)]
  pub recorded_at: String,
  pub method: String,
  /// Normalized and masked URL (informative: the key is the file name).
  pub url: String,
  /// Hexadecimal SHA-256 of the request body (informative).
  #[serde(default)]
  pub body_sha256: String,
  pub status: u16,
  #[serde(default)]
  pub headers: BTreeMap<String, String>,
  /// Final URL after redirects, if it differs from the requested URL.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub final_url: Option<String>,
  /// Body as UTF-8 text.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub body: Option<String>,
  /// Binary body in base64 (if `body` is absent).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub body_base64: Option<String>,
}

fn is_tracking(key: &str) -> bool {
  let key = key.to_ascii_lowercase();
  key.starts_with("utm_")
    || matches!(
      key.as_str(),
      "fbclid"
        | "gclid"
        | "dclid"
        | "msclkid"
        | "yclid"
        | "igshid"
        | "mc_cid"
        | "mc_eid"
        | "_ga"
        | "_gl"
        | "si"
    )
}

/// Canonical form of a URL for the key: without credentials, fragment or tracking parameters, sorted parameters.
#[must_use]
pub fn normalize_url(url: &Url) -> String {
  let mut url = url.clone();
  url.set_fragment(None);
  let _ = url.set_username("");
  let _ = url.set_password(None);
  let mut pairs: Vec<(String, String)> = url
    .query_pairs()
    .filter(|(k, _)| !is_tracking(k))
    .map(|(k, v)| (k.into_owned(), v.into_owned()))
    .collect();
  pairs.sort();
  if pairs.is_empty() {
    url.set_query(None);
  } else {
    url.query_pairs_mut().clear().extend_pairs(&pairs);
  }
  url.into()
}

/// Parameters that [`redact`] masks, with their real value, in URL order.
fn secret_pairs(url: &Url) -> Vec<(String, String)> {
  url
    .query_pairs()
    .filter(|(k, v)| {
      let pair = format!("{k}={v}");
      redact(&pair) != pair
    })
    .map(|(k, v)| (k.into_owned(), v.into_owned()))
    .collect()
}

/// A JSON field `"code":<number>` (API error status) is not a secret: it is renamed before the check.
/// A quoted value, `sk`, `*token` and all other names remain refused by [`redact`].
fn without_numeric_codes(text: &str) -> Cow<'_, str> {
  static NUMERIC_CODE: OnceLock<regex::Regex> = OnceLock::new();
  NUMERIC_CODE
    .get_or_init(|| regex::Regex::new(r#""code"(\s*:\s*-?\d+(?:\.\d+)?\s*[,}\]])"#).expect("regex"))
    .replace_all(text, r#""numeric_code"$1"#)
}

fn hex(bytes: &[u8]) -> String {
  bytes.iter().fold(String::new(), |mut out, b| {
    let _ = write!(out, "{b:02x}");
    out
  })
}

/// Identity of a request: what is needed to find or write its fixture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Id {
  method: String,
  /// Normalized URL, as it appears in error messages.
  url: String,
  body_sha256: String,
  host_dir: String,
  hash: String,
}

impl Id {
  /// Computation rule: `hash = SHA-256(method "\n" mask(normalized url) "\n" SHA-256(body))`, first 32
  /// hexadecimal characters. The folder is the host (and `_port`), sanitized to be a valid folder name.
  #[must_use]
  pub fn new(method: &str, url: &Url, body: &[u8]) -> Self {
    let normalized = normalize_url(url);
    let body_sha256 = hex(&Sha256::digest(body));
    let method = method.to_ascii_uppercase();
    let mut material = format!("{method}\n{}\n{body_sha256}", redact(&normalized));
    // `redact` masks the value of secret parameters: without this, `code=a` and `code=b` would have the same key. The
    // value only enters through its digest, never in plaintext, neither in the file name nor in the fixture URL.
    for (key, value) in secret_pairs(url) {
      let mut digest = hex(&Sha256::digest(value.as_bytes()));
      digest.truncate(16);
      let _ = write!(material, "\n{key}:{digest}");
    }
    let mut hash = hex(&Sha256::digest(material.as_bytes()));
    hash.truncate(32);
    let mut host = url.host_str().unwrap_or("").to_string();
    if let Some(port) = url.port() {
      let _ = write!(host, "_{port}");
    }
    let host_dir = host
      .chars()
      .map(|c| {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
          c
        } else {
          '_'
        }
      })
      .collect();
    Self {
      method,
      url: normalized,
      body_sha256,
      host_dir,
      hash,
    }
  }

  fn from_request(request: &reqwest::Request) -> Result<Self, Error> {
    let body = match request.body() {
      None => &[][..],
      Some(body) => body
        .as_bytes()
        .ok_or_else(|| Error::Replay("request body is a stream: cannot be keyed".into()))?,
    };
    Ok(Self::new(request.method().as_str(), request.url(), body))
  }
}

/// Path of a request fixture, to write a fixture by hand.
#[must_use]
pub fn fixture_path(dir: &Path, method: &str, url: &Url, body: &[u8]) -> PathBuf {
  let id = Id::new(method, url, body);
  dir.join(&id.host_dir).join(format!("{}.json", id.hash))
}

thread_local! {
  static MISSES: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
  static REQUESTS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Missing fixtures seen by the current thread since the last call (the calling code may swallow the error: a
/// test that requires zero misses must read this list). Reliable with a single-thread executor (`#[tokio::test]`).
#[must_use]
pub fn take_misses() -> Vec<String> {
  MISSES.with(|m| std::mem::take(&mut *m.borrow_mut()))
}

/// Requests replayed by the current thread since the last call, as `folder METHOD url`.
#[must_use]
pub fn take_requests() -> Vec<String> {
  REQUESTS.with(|r| std::mem::take(&mut *r.borrow_mut()))
}

/// Replay transport: reads (and, on request, records) fixtures.
#[derive(Debug, Clone)]
pub struct Replay {
  dir: PathBuf,
  record: bool,
  latency: Duration,
}

impl Replay {
  /// Replay from `dir`. Recording is active if `RIFF_HTTP_RECORD=1`.
  #[must_use]
  pub fn new(dir: impl Into<PathBuf>) -> Self {
    Self {
      dir: dir.into(),
      record: std::env::var("RIFF_HTTP_RECORD").is_ok_and(|v| v == "1"),
      latency: Duration::ZERO,
    }
  }

  /// Replay from `RIFF_HTTP_FIXTURES`, if set and non-empty.
  #[must_use]
  pub fn from_env() -> Option<Self> {
    std::env::var_os("RIFF_HTTP_FIXTURES")
      .filter(|v| !v.is_empty())
      .map(Self::new)
  }

  /// Forces recording, independently of `RIFF_HTTP_RECORD`.
  #[must_use]
  pub fn recording(mut self, on: bool) -> Self {
    self.record = on;
    self
  }

  /// Every answer, missing fixtures included, comes after this delay. The request timeouts do not apply to it.
  #[must_use]
  pub fn latency(mut self, latency: Duration) -> Self {
    self.latency = latency;
    self
  }

  fn path(&self, id: &Id) -> PathBuf {
    self
      .dir
      .join(&id.host_dir)
      .join(format!("{}.json", id.hash))
  }

  /// Replaces the network send. A missing fixture gives [`Error::Replay`], except in recording mode.
  pub(super) async fn execute(
    &self,
    client: &reqwest::Client,
    request: reqwest::Request,
    max_bytes: u64,
  ) -> Result<reqwest::Response, Error> {
    let id = Id::from_request(&request)?;
    let folder = self.dir.file_name().and_then(|name| name.to_str());
    REQUESTS.with(|r| {
      r.borrow_mut()
        .push(format!("{} {} {}", folder.unwrap_or(""), id.method, id.url));
    });
    let path = self.path(&id);
    if !self.latency.is_zero() {
      tokio::time::sleep(self.latency).await;
    }
    match std::fs::read(&path) {
      Ok(bytes) => {
        let fixture: Fixture = serde_json::from_slice(&bytes)
          .map_err(|e| Error::Replay(format!("invalid fixture {}: {e}", path.display())))?;
        fixture.into_response(request.url())
      }
      Err(e) if e.kind() == ErrorKind::NotFound && self.record => {
        let response = client.execute(request).await?;
        self.record_response(&id, response, max_bytes).await
      }
      Err(e) if e.kind() == ErrorKind::NotFound => {
        let message = format!(
          "no fixture for {} {} (expected {})",
          id.method,
          id.url,
          path.display()
        );
        MISSES.with(|m| m.borrow_mut().push(message.clone()));
        Err(Error::Replay(message))
      }
      Err(e) => Err(Error::Replay(format!(
        "cannot read {}: {e}",
        path.display()
      ))),
    }
  }

  async fn record_response(
    &self,
    id: &Id,
    mut response: reqwest::Response,
    max_bytes: u64,
  ) -> Result<reqwest::Response, Error> {
    let status = response.status().as_u16();
    let final_url = response.url().clone();
    let headers = response
      .headers()
      .iter()
      .filter(|(k, _)| KEPT_HEADERS.contains(&k.as_str()))
      .filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string())))
      .collect();
    let limit = RECORD_MAX_BYTES.min(usize::try_from(max_bytes).unwrap_or(usize::MAX));
    let gzipped = response
      .headers()
      .get(reqwest::header::CONTENT_ENCODING)
      .is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"gzip"));
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
      body.extend_from_slice(&chunk);
      if body.len() > limit {
        return Err(Error::Replay("response too large to record".into()));
      }
    }
    // Recorded in clear: readable, and checked for secrets.
    if gzipped {
      body = crate::util::gunzip(&body, limit as u64)
        .ok_or_else(|| Error::Replay("compressed response cannot be recorded".into()))?;
    }
    let fixture = Fixture::capture(id, status, headers, &final_url, &body);
    self.write(id, &fixture)?;
    fixture.into_response(&final_url)
  }

  /// Writes the fixture, unless it contains a known secret pattern.
  ///
  /// # Errors
  /// [`Error::Replay`] if [`redact`] would modify the response (nothing is written) or if writing fails.
  pub fn write(&self, id: &Id, fixture: &Fixture) -> Result<PathBuf, Error> {
    let body = fixture.body.as_deref().map(without_numeric_codes);
    let texts = body
      .iter()
      .map(AsRef::as_ref)
      .chain(fixture.headers.values().map(String::as_str))
      .chain(fixture.final_url.as_deref());
    for text in texts {
      if redact(text) != text {
        return Err(Error::Replay(format!(
          "refused to record {} {}: the response contains a secret pattern",
          id.method, id.url
        )));
      }
    }
    let path = self.path(id);
    let json = serde_json::to_vec_pretty(fixture)
      .map_err(|e| Error::Replay(format!("cannot serialize fixture: {e}")))?;
    let write = || -> std::io::Result<()> {
      if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
      }
      std::fs::write(&path, json)
    };
    write().map_err(|e| Error::Replay(format!("cannot write {}: {e}", path.display())))?;
    Ok(path)
  }
}

impl Fixture {
  /// Fixture of a received response. The URL is masked; the final URL is kept only if it differs.
  #[must_use]
  pub fn capture(
    id: &Id,
    status: u16,
    headers: BTreeMap<String, String>,
    final_url: &Url,
    body: &[u8],
  ) -> Self {
    let final_url = normalize_url(final_url);
    let (body, body_base64) = match std::str::from_utf8(body) {
      Ok(text) => (Some(text.to_string()), None),
      Err(_) => (None, Some(BASE64.encode(body))),
    };
    Self {
      recorded_at: jiff::Timestamp::now()
        .strftime("%Y-%m-%dT%H:%M:%SZ")
        .to_string(),
      method: id.method.clone(),
      url: redact(&id.url),
      body_sha256: id.body_sha256.clone(),
      status,
      headers,
      final_url: (final_url != id.url).then(|| redact(&final_url)),
      body,
      body_base64,
    }
  }

  fn into_response(self, requested: &Url) -> Result<reqwest::Response, Error> {
    let bad = |what: &str| Error::Replay(format!("invalid fixture for {}: {what}", self.url));
    let body = match (&self.body, &self.body_base64) {
      (Some(text), _) => text.clone().into_bytes(),
      (None, Some(b64)) => BASE64.decode(b64).map_err(|_| bad("body_base64"))?,
      (None, None) => Vec::new(),
    };
    let final_url = self
      .final_url
      .as_deref()
      .map_or_else(|| Ok(requested.clone()), Url::parse)
      .map_err(|_| bad("final_url"))?;
    let mut builder = http::Response::builder()
      .status(StatusCode::from_u16(self.status).map_err(|_| bad("status"))?)
      .url(final_url);
    for (key, value) in &self.headers {
      builder = builder.header(key, value);
    }
    let response = builder
      .body(bytes::Bytes::from(body))
      .map_err(|_| bad("headers"))?;
    Ok(reqwest::Response::from(response))
  }
}

#[cfg(test)]
mod tests {
  use super::super::{Error, Http};
  use super::*;
  use crate::test_temp::TempDir;

  /// Fresh temporary folder per test.
  fn temp_dir() -> TempDir {
    TempDir::new("replay")
  }

  fn url(s: &str) -> Url {
    Url::parse(s).unwrap()
  }

  /// Writes a JSON fixture by hand for `(method, url, body)`.
  fn put(dir: &Path, method: &str, u: &str, body: &[u8], json: &str) {
    let path = fixture_path(dir, method, &url(u), body);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, json).unwrap();
  }

  fn replay(dir: &Path) -> Replay {
    Replay::new(dir).recording(false)
  }

  fn http(dir: &Path) -> Http {
    Http::service().with_replay(replay(dir))
  }

  const SEARCH: &str = "https://api.deezer.com/search?q=daft";
  const OK_JSON: &str = r#"{"method":"GET","url":"https://api.deezer.com/search?q=daft","status":200,
    "headers":{"content-type":"application/json"},"body":"{\"data\":[1,2]}"}"#;

  #[tokio::test]
  async fn a_matching_fixture_is_served() {
    let dir = temp_dir();
    put(&dir, "GET", SEARCH, b"", OK_JSON);
    let response = http(&dir).get(SEARCH).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["content-type"], "application/json");
    assert_eq!(response.url().as_str(), SEARCH);
    let value: serde_json::Value = response.json().await.unwrap();
    assert_eq!(value["data"][1], 2);
  }

  #[tokio::test]
  async fn a_missing_fixture_fails_with_the_url_and_never_reaches_the_network() {
    let dir = temp_dir();
    let err = http(&dir)
      .get("https://api.deezer.com/search?q=missing")
      .send()
      .await
      .err()
      .unwrap();
    assert!(
      matches!(&err, Error::Replay(m) if m.contains("GET https://api.deezer.com/search?q=missing"))
    );
    assert!(!err.is_connect() && !err.is_request() && !err.is_timeout());
  }

  #[tokio::test]
  async fn the_request_body_is_part_of_the_key() {
    let dir = temp_dir();
    let post = "https://api.deezer.com/search";
    put(
      &dir,
      "POST",
      post,
      b"a=1",
      r#"{"method":"POST","url":"x","status":201,"body":"made"}"#,
    );
    let client = http(&dir);
    let hit = client.post(post).body("a=1").send().await.unwrap();
    assert_eq!(hit.status(), StatusCode::CREATED);
    assert_eq!(hit.text().await.unwrap(), "made");
    let other = client.post(post).body("a=2").send().await.err().unwrap();
    assert!(matches!(other, Error::Replay(_)));
    let get = client.get(post).send().await.err().unwrap();
    assert!(
      matches!(get, Error::Replay(_)),
      "the method is part of the key"
    );
  }

  #[tokio::test]
  async fn tracking_parameters_fragment_and_order_do_not_change_the_key() {
    let dir = temp_dir();
    put(
      &dir,
      "GET",
      "https://api.deezer.com/s?a=1&b=2",
      b"",
      OK_JSON,
    );
    let client = http(&dir);
    for variant in [
      "https://api.deezer.com/s?b=2&a=1",
      "https://api.deezer.com/s?utm_source=x&a=1&fbclid=z&b=2#frag",
      "https://api.deezer.com/s?a=1&si=abc&b=2&UTM_MEDIUM=m&gclid=g",
    ] {
      assert!(client.get(variant).send().await.is_ok(), "{variant}");
    }
    assert!(
      client
        .get("https://api.deezer.com/s?a=1&b=3")
        .send()
        .await
        .is_err()
    );
  }

  #[test]
  fn normalization_drops_only_tracking_parameters() {
    let n = |s: &str| normalize_url(&url(s));
    assert_eq!(
      n("https://h.example/p?utm_x=1&q=a b&id=7"),
      "https://h.example/p?id=7&q=a+b"
    );
    assert_eq!(
      n("https://h.example/p?utm_x=1&fbclid=2"),
      "https://h.example/p"
    );
    assert_eq!(n("https://u:p@h.example/p#f"), "https://h.example/p");
  }

  #[test]
  fn recording_refuses_a_response_with_a_secret_and_writes_nothing() {
    let dir = temp_dir();
    let recorder = Replay::new(dir.to_path_buf()).recording(true);
    let u = url("https://api.deezer.com/auth");
    let id = Id::new("GET", &u, b"");
    let leaky = Fixture::capture(
      &id,
      200,
      BTreeMap::new(),
      &u,
      br#"{"access_token":"SENTINEL-TOKEN"}"#,
    );
    let err = recorder.write(&id, &leaky).unwrap_err();
    assert!(matches!(&err, Error::Replay(m) if m.contains("secret")));
    assert!(!err.to_string().contains("SENTINEL"));
    assert!(!recorder.path(&id).exists());
  }

  #[tokio::test]
  async fn a_recorded_response_is_redacted_filtered_and_replayable() {
    let dir = temp_dir();
    let recorder = Replay::new(dir.to_path_buf()).recording(true);
    let u = url("https://api.deezer.com/search?q=daft&api_key=SENTINEL-KEY&utm_source=x");
    let id = Id::new("GET", &u, b"");
    let wire = http::Response::builder()
      .status(200)
      .url(u.clone())
      .header("content-type", "application/json")
      .header("set-cookie", "sid=SENTINEL-COOKIE")
      .body(r#"{"data":[]}"#)
      .unwrap();
    let served = recorder
      .record_response(&id, reqwest::Response::from(wire), 1 << 20)
      .await
      .unwrap();
    assert_eq!(served.text().await.unwrap(), r#"{"data":[]}"#);
    let on_disk = std::fs::read_to_string(recorder.path(&id)).unwrap();
    assert!(!on_disk.contains("SENTINEL"), "{on_disk}");
    assert!(on_disk.contains("recorded_at") && on_disk.contains("application/json"));
    // Same request, same key: the written fixture is read back by the transport.
    let again = http(&dir)
      .get("https://api.deezer.com/search?q=daft&api_key=SENTINEL-KEY")
      .send()
      .await
      .unwrap();
    assert_eq!(again.text().await.unwrap(), r#"{"data":[]}"#);
  }

  #[tokio::test]
  async fn binary_bodies_round_trip_through_base64() {
    let dir = temp_dir();
    let u = url("https://i.ytimg.com/vi/x/default.jpg");
    let id = Id::new("GET", &u, b"");
    let fixture = Fixture::capture(&id, 200, BTreeMap::new(), &u, &[0xff, 0xd8, 0x00, 0x80]);
    assert!(fixture.body.is_none() && fixture.body_base64.is_some());
    Replay::new(dir.to_path_buf()).write(&id, &fixture).unwrap();
    let body = http(&dir)
      .get(u.as_str())
      .send()
      .await
      .unwrap()
      .bytes()
      .await
      .unwrap();
    assert_eq!(&body[..], &[0xff, 0xd8, 0x00, 0x80]);
  }

  #[tokio::test]
  async fn the_network_policy_still_applies_under_replay() {
    let dir = temp_dir();
    put(&dir, "GET", "https://evil.example/a", b"", OK_JSON);
    put(&dir, "GET", "http://127.0.0.1/a", b"", OK_JSON);
    let service = http(&dir);
    let err = service
      .get("https://evil.example/a")
      .send()
      .await
      .err()
      .unwrap();
    assert!(matches!(err, Error::Blocked(_)));
    let err = service
      .get("http://127.0.0.1/a")
      .send()
      .await
      .err()
      .unwrap();
    assert!(matches!(err, Error::Blocked(_)));
    let image = Http::public_image().with_replay(replay(&dir));
    let err = image.get("http://127.0.0.1/a").send().await.err().unwrap();
    assert!(matches!(err, Error::Blocked(_)));
    let local = Http::local().with_replay(replay(&dir));
    assert!(local.get("http://127.0.0.1/a").send().await.is_ok());
    let err = local
      .get("https://evil.example/a")
      .send()
      .await
      .err()
      .unwrap();
    assert!(matches!(err, Error::Blocked(_)));
  }

  fn capture_body(body: &str) -> (Id, Fixture) {
    let u = url("https://api.deezer.com/x");
    let id = Id::new("GET", &u, b"");
    let fixture = Fixture::capture(&id, 200, BTreeMap::new(), &u, body.as_bytes());
    (id, fixture)
  }

  #[test]
  fn a_numeric_code_field_is_recorded_but_a_secret_code_is_not() {
    let dir = temp_dir();
    let recorder = Replay::new(dir.to_path_buf()).recording(true);
    for ok in [
      r#"{"code":200,"data":[]}"#,
      r#"{"error":{"code":404,"message":"not found"}}"#,
      r#"{"data":[1],"code": -1 }"#,
      r#"[{"code":3}]"#,
    ] {
      let (id, fixture) = capture_body(ok);
      assert!(recorder.write(&id, &fixture).is_ok(), "{ok}");
      std::fs::remove_file(recorder.path(&id)).unwrap();
    }
    for refused in [
      r#"{"code":"abc123"}"#,
      r#"{"code":"200"}"#,
      r#"{"code":200,"access_token":"SENTINEL"}"#,
      r#"{"code":200,"access_token":12345}"#,
      r#"{"sk":5}"#,
      r#"{"refreshToken":"SENTINEL"}"#,
      "code=SENTINEL&x=1",
    ] {
      let (id, fixture) = capture_body(refused);
      let err = recorder.write(&id, &fixture).unwrap_err();
      assert!(
        matches!(&err, Error::Replay(m) if m.contains("secret")),
        "{refused}"
      );
      assert!(!recorder.path(&id).exists(), "{refused}");
    }
  }

  #[test]
  fn requests_differing_only_by_a_secret_parameter_have_distinct_keys() {
    let dir = Path::new("fixtures");
    let path = |u: &str| fixture_path(dir, "GET", &url(u), b"");
    for name in ["code", "token", "access_token", "refresh_token", "api_key"] {
      let a = path(&format!("https://api.deezer.com/p?{name}=SENTINEL-A&x=1"));
      let b = path(&format!("https://api.deezer.com/p?{name}=SENTINEL-B&x=1"));
      assert_ne!(a, b, "{name}");
      assert_eq!(
        a,
        path(&format!("https://api.deezer.com/p?x=1&{name}=SENTINEL-A")),
        "{name}: order does not matter"
      );
      assert!(!a.to_string_lossy().contains("SENTINEL"));
    }
    // An ordinary parameter keeps the usual key (only the secret value is mixed into the digest).
    assert_ne!(
      path("https://api.deezer.com/p?q=a"),
      path("https://api.deezer.com/p?q=b")
    );
    assert_eq!(
      path("https://api.deezer.com/p?q=a&utm_source=1"),
      path("https://api.deezer.com/p?q=a")
    );
  }

  #[test]
  fn the_secret_value_never_reaches_the_fixture_file() {
    let u = url("https://api.deezer.com/p?code=SENTINEL-CODE&x=1");
    let id = Id::new("GET", &u, b"");
    let fixture = Fixture::capture(&id, 200, BTreeMap::new(), &u, b"{}");
    assert!(!fixture.url.contains("SENTINEL"), "{}", fixture.url);
    let dir = temp_dir();
    let recorder = Replay::new(dir.to_path_buf()).recording(true);
    let path = recorder.write(&id, &fixture).unwrap();
    assert!(!std::fs::read_to_string(&path).unwrap().contains("SENTINEL"));
    assert!(!path.to_string_lossy().contains("SENTINEL"));
  }

  #[tokio::test]
  async fn a_secret_parameter_selects_its_own_fixture_on_replay() {
    let dir = temp_dir();
    put(&dir, "GET", "https://api.deezer.com/p?code=A", b"", OK_JSON);
    let client = http(&dir);
    assert!(
      client
        .get("https://api.deezer.com/p?code=A")
        .send()
        .await
        .is_ok()
    );
    let err = client
      .get("https://api.deezer.com/p?code=B")
      .send()
      .await
      .err()
      .unwrap();
    assert!(matches!(err, Error::Replay(_)));
  }

  /// Documented limit: replay does not follow redirects. It serves the recorded response as is.
  #[tokio::test]
  async fn a_redirect_is_served_as_recorded_and_not_followed() {
    let dir = temp_dir();
    put(
      &dir,
      "GET",
      "https://api.deezer.com/old",
      b"",
      r#"{"method":"GET","url":"x","status":302,"headers":{"location":"https://api.deezer.com/new"}}"#,
    );
    let response = http(&dir)
      .get("https://api.deezer.com/old")
      .send()
      .await
      .unwrap();
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(response.headers()["location"], "https://api.deezer.com/new");
    assert_eq!(response.url().as_str(), "https://api.deezer.com/old");
  }

  #[tokio::test]
  async fn the_recorded_final_url_is_served_after_a_followed_redirect() {
    let dir = temp_dir();
    put(
      &dir,
      "GET",
      "https://api.deezer.com/old",
      b"",
      r#"{"method":"GET","url":"x","status":200,"final_url":"https://api.deezer.com/new","body":"ok"}"#,
    );
    let response = http(&dir)
      .get("https://api.deezer.com/old")
      .send()
      .await
      .unwrap();
    assert_eq!(response.url().as_str(), "https://api.deezer.com/new");
    assert_eq!(response.text().await.unwrap(), "ok");
  }

  #[tokio::test]
  async fn public_image_still_requires_an_image_type_under_replay() {
    let dir = temp_dir();
    put(&dir, "GET", "https://img.example/a.jpg", b"", OK_JSON);
    let image = Http::public_image().with_replay(replay(&dir));
    let err = image
      .get("https://img.example/a.jpg")
      .send()
      .await
      .err()
      .unwrap();
    assert!(matches!(err, Error::NotImage));
  }

  #[test]
  fn a_secret_of_any_script_or_empty_gives_its_own_fixed_width_key() {
    let names: std::collections::HashSet<String> = ["é", "日", ""]
      .iter()
      .map(|secret| {
        let asked = url(&format!("https://h.example/é/日?code={secret}"));
        let path = fixture_path(Path::new(""), "GET", &asked, b"");
        path.file_stem().unwrap().to_string_lossy().into_owned()
      })
      .collect();
    assert_eq!(names.len(), 3);
    assert!(
      names
        .iter()
        .all(|name| name.len() == 32 && name.bytes().all(|b| b.is_ascii_hexdigit()))
    );
  }
}
