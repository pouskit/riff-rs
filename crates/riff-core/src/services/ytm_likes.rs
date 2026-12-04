//! Reads the "Liked music" playlist (`LM`) of the signed-in YouTube account, completely, with a completeness verdict.
//!
//! One page at a time (`browse`, then `continuation` tokens), every page parsed then dropped. The result says
//! whether the list is known to be complete: any doubt (unknown row, bound reached, repeated token, account change)
//! gives `complete = false`, and the caller then only adds, never removes.
//!
//! Logs carry counts, page numbers, durations and statuses only: never a token, account id, video id, title or full URL.

use super::playlist::{Walker, YT_BROWSE_UA, yt_text};
use super::ytdlp::yt_auth_headers;
use crate::core::Core;
use crate::reply::{CoreResult, Params, json_response};
use crate::{logging, net};
use reqwest::header::{self, HeaderMap};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::time::Duration;
use tokio::time::Instant;

/// InnerTube web client version, measured on 2026-12-04.
pub const YTM_WEB_CLIENT_VERSION: &str = "2.20261202.10.00";
const BROWSE_URL: &str = "https://www.youtube.com/youtubei/v1/browse?prettyPrint=false";
const ORIGIN: &str = "https://www.youtube.com";
const VIDEO_CONTENT_TYPE: &str = "LOCKUP_CONTENT_TYPE_VIDEO";

const PAGE_GAP: Duration = Duration::from_millis(250);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_RESPONSE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_PAGES: usize = 120;
const MAX_ITEMS: usize = 10_000;
/// From this many items on, the list may be truncated by YouTube itself: never trusted as complete.
const COMPLETE_ITEMS_LIMIT: usize = 4_900;
const MAX_TOKEN_BYTES: usize = 16 * 1024;
/// Gap between the server clock and the local one beyond which a refused session is blamed on the clock.
const CLOCK_SKEW_SECONDS: u64 = 5 * 60;

/// Why a read failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SyncError {
  #[error("no YouTube session")]
  NoSession,
  #[error("YouTube session ended")]
  SessionExpired,
  #[error("account cannot use YouTube Music")]
  AccountRestricted,
  #[error("unexpected response format")]
  Format,
  #[error("rate limited")]
  RateLimited,
  #[error("HTTP status {0}")]
  Http(u16),
  #[error("network failure")]
  Network,
  /// Local clock minus server clock, in minutes (signed).
  #[error("clock skew of {0} minutes")]
  ClockSkew(i64),
}

impl SyncError {
  #[must_use]
  pub const fn name(&self) -> &'static str {
    match self {
      Self::NoSession => "NoSession",
      Self::SessionExpired => "SessionExpired",
      Self::AccountRestricted => "AccountRestricted",
      Self::Format => "Format",
      Self::RateLimited => "RateLimited",
      Self::Http(_) => "Http",
      Self::Network => "Network",
      Self::ClockSkew(_) => "ClockSkew",
    }
  }

  const fn status(&self) -> u16 {
    match self {
      Self::NoSession | Self::SessionExpired | Self::ClockSkew(_) => 401,
      Self::AccountRestricted => 403,
      Self::RateLimited => 429,
      Self::Format | Self::Http(_) | Self::Network => 502,
    }
  }
}

/// Liked songs read from YouTube, in the order of the list.
#[derive(Debug, Clone, PartialEq)]
pub struct LikedSnapshot {
  /// Track objects (`track_json` shape).
  pub items: Vec<Value>,
  /// True only if every row of the list was understood and no bound was reached.
  pub complete: bool,
  /// 16 hexadecimal characters of the SHA-256 of the account id; empty if YouTube did not give one.
  pub account: String,
  /// Total announced by the list header. Informative: YouTube hides unavailable videos, so it can exceed `items`.
  pub header_total: Option<u64>,
}

/// JSON body of a `browse` request for the list: first page, or the page of `continuation`.
#[must_use]
pub fn browse_body(continuation: Option<&str>) -> Value {
  let context = json!({ "client": {
    "clientName": "WEB", "clientVersion": YTM_WEB_CLIENT_VERSION, "hl": "en", "gl": "US"
  } });
  match continuation {
    Some(token) => json!({ "context": context, "continuation": token }),
    None => json!({ "context": context, "browseId": "VLLM" }),
  }
}

/// Route `/api/ytm-likes`.
pub async fn ytm_likes(core: &Core, _params: Params) -> CoreResult {
  match fetch_liked(core).await {
    Ok(snapshot) => json_response(
      200,
      &json!({
        "success": true,
        "complete": snapshot.complete,
        "account": snapshot.account,
        "headerTotal": snapshot.header_total,
        "items": snapshot.items,
      }),
    ),
    Err(error) => {
      let mut body = json!({ "success": false, "error": error.name() });
      if let (SyncError::ClockSkew(minutes), Some(map)) = (&error, body.as_object_mut()) {
        map.insert("clockSkewMinutes".into(), json!(minutes));
      }
      json_response(error.status(), &body)
    }
  }
}

/// Reads the whole list.
///
/// # Errors
/// See [`SyncError`]. A failure on any page fails the whole read: nothing partial is returned.
pub async fn fetch_liked(core: &Core) -> Result<LikedSnapshot, SyncError> {
  let started = Instant::now();
  let mut pages = 0;
  let result = read_pages(core, started, &mut pages).await;
  let elapsed_ms = started.elapsed().as_millis();
  match &result {
    Ok(s) => logging::log_entry(
      "INFO",
      &format!(
        "ytm-likes: read {} items in {pages} pages, complete={}, header total={:?}, {elapsed_ms} ms",
        s.items.len(),
        s.complete,
        s.header_total
      ),
    ),
    Err(e) => logging::log_entry(
      "WARN",
      &format!("ytm-likes: failed after {pages} pages with {e}, {elapsed_ms} ms"),
    ),
  }
  result
}

async fn read_pages(
  core: &Core,
  started: Instant,
  pages: &mut usize,
) -> Result<LikedSnapshot, SyncError> {
  let mut walker = Walker {
    platform: "ytmusic",
    seen: HashSet::new(),
    tracks: Vec::new(),
  };
  let mut reasons: Vec<&'static str> = Vec::new();
  let mut note = |reason: &'static str| {
    if !reasons.contains(&reason) {
      reasons.push(reason);
    }
  };
  let mut tokens: HashSet<String> = HashSet::new();
  let mut token: Option<String> = None;
  let mut account_raw: Option<String> = None;
  let mut header_total = None;
  loop {
    if *pages > 0 {
      tokio::time::sleep(PAGE_GAP).await;
    }
    let data = fetch_page(core, token.as_deref()).await?;
    *pages += 1;
    let first = *pages == 1;

    let datasync = data
      .pointer("/responseContext/mainAppWebResponseContext/datasyncId")
      .and_then(Value::as_str)
      .filter(|s| !s.is_empty());
    if first {
      account_raw = datasync.map(str::to_string);
      header_total =
        find_key(&data, "numVideosText").and_then(|v| leading_number(&yt_text(Some(v))));
      if datasync.is_none() {
        note("account id missing");
      }
    } else if datasync != account_raw.as_deref() {
      note("account changed between pages");
      break;
    }

    match alerts_verdict(&data)? {
      Alerts::Clear => {}
      Alerts::ListMissing => {
        note("list does not exist");
        break;
      }
    }

    let children = if first {
      first_page_children(&data)
    } else {
      continuation_children(&data)
    }
    .ok_or(SyncError::Format)?;

    let (mut track_children, mut continuations, mut unknown) = (0usize, 0usize, 0usize);
    let mut next: Option<String> = None;
    let before = walker.tracks.len();
    for child in children {
      match classify(child) {
        Child::Track => {
          track_children += 1;
          walker.walk(child);
        }
        Child::Continuation(found) => {
          continuations += 1;
          if found.is_some() {
            next = found;
          }
        }
        Child::Unknown => unknown += 1,
      }
    }
    if unknown > 0 {
      note("unknown row in the list");
    }
    if continuations > 1 {
      note("several continuation rows");
    }
    if continuations > 0 && next.is_none() {
      note("continuation without usable token");
    }
    if walker.tracks.len() - before < track_children {
      note("a video row was dropped");
    }
    drop(data);

    let Some(next) = next else { break };
    if !tokens.insert(next.clone()) {
      note("continuation token repeated");
      break;
    }
    if walker.tracks.len() >= MAX_ITEMS {
      note("item bound reached");
      break;
    }
    if *pages >= MAX_PAGES {
      note("page bound reached");
      break;
    }
    if started.elapsed() >= TOTAL_TIMEOUT {
      note("time bound reached");
      break;
    }
    token = Some(next);
  }
  if walker.tracks.len() > MAX_ITEMS {
    walker.tracks.truncate(MAX_ITEMS);
    note("item bound reached");
  }
  if walker.tracks.len() >= COMPLETE_ITEMS_LIMIT {
    note("very large list");
  }
  if walker.tracks.is_empty() {
    note("empty read");
  }
  if !reasons.is_empty() {
    logging::log_entry(
      "WARN",
      &format!("ytm-likes: read is not complete: {}", reasons.join(", ")),
    );
  }
  Ok(LikedSnapshot {
    items: walker.tracks,
    complete: reasons.is_empty(),
    account: account_raw.map_or_else(String::new, |raw| account_fingerprint(&raw)),
    header_total,
  })
}

/// One request: status, size and session checks, then the parsed JSON.
async fn fetch_page(core: &Core, continuation: Option<&str>) -> Result<Value, SyncError> {
  let auth = yt_auth_headers(ORIGIN).ok_or(SyncError::NoSession)?;
  let body = serde_json::to_vec(&browse_body(continuation)).map_err(|_| SyncError::Format)?;
  let mut request = core
    .net
    .http_client
    .post(BROWSE_URL)
    .header(header::USER_AGENT, YT_BROWSE_UA)
    .header(header::CONTENT_TYPE, "application/json");
  for (name, value) in auth {
    request = request.header(name, value);
  }
  let response = request
    .body(body)
    .timeout(REQUEST_TIMEOUT)
    .max_bytes(MAX_RESPONSE_BYTES)
    .send()
    .await
    .map_err(|_| SyncError::Network)?;
  let status = response.status().as_u16();
  let skew = clock_skew_minutes(response.headers());
  match status {
    200..=299 => {}
    401 | 403 => return Err(skew.map_or(SyncError::SessionExpired, SyncError::ClockSkew)),
    429 => return Err(SyncError::RateLimited),
    other => return Err(SyncError::Http(other)),
  }
  let bytes = response.bytes().await.map_err(|e| match e {
    net::Error::TooLarge { .. } => SyncError::Format,
    _ => SyncError::Network,
  })?;
  let data: Value = serde_json::from_slice(&bytes).map_err(|_| SyncError::Format)?;
  drop(bytes);
  let logged_out = data
    .pointer("/responseContext/mainAppWebResponseContext/loggedOut")
    .and_then(Value::as_bool)
    == Some(true);
  if logged_out {
    return Err(skew.map_or(SyncError::SessionExpired, SyncError::ClockSkew));
  }
  Ok(data)
}

/// Local minus server clock in minutes, if the `Date` header differs from the local time by more than 5 minutes.
fn clock_skew_minutes(headers: &HeaderMap) -> Option<i64> {
  let date = headers.get(header::DATE)?.to_str().ok()?;
  let server = jiff::fmt::rfc2822::parse(date).ok()?.timestamp();
  let diff = jiff::Timestamp::now()
    .as_second()
    .saturating_sub(server.as_second());
  (diff.unsigned_abs() > CLOCK_SKEW_SECONDS).then_some(diff / 60)
}

enum Alerts {
  Clear,
  ListMissing,
}

/// `INFO` alerts are ignored (YouTube states on each page that unavailable videos are hidden). An `ERROR` about the
/// account or service is a restriction, "does not exist" is an empty read, any other `ERROR` is not understood.
fn alerts_verdict(data: &Value) -> Result<Alerts, SyncError> {
  let Some(alerts) = data.get("alerts").and_then(Value::as_array) else {
    return Ok(Alerts::Clear);
  };
  let mut verdict = Alerts::Clear;
  for alert in alerts {
    let Some(renderer) = alert
      .get("alertWithButtonRenderer")
      .or_else(|| alert.get("alertRenderer"))
    else {
      continue;
    };
    match renderer.get("type").and_then(Value::as_str) {
      Some("INFO") => {}
      Some("ERROR") => {
        let text = yt_text(renderer.get("text")).to_lowercase();
        if text.contains("does not exist") {
          verdict = Alerts::ListMissing;
        } else if text.contains("account") || text.contains("service") {
          return Err(SyncError::AccountRestricted);
        } else {
          return Err(SyncError::Format);
        }
      }
      _ => return Err(SyncError::Format),
    }
  }
  Ok(verdict)
}

/// Rows of the first page: `itemSectionRenderer` contents of every tab, `playlistVideoListRenderer` unwrapped.
fn first_page_children(data: &Value) -> Option<Vec<&Value>> {
  let tabs = data
    .pointer("/contents/twoColumnBrowseResultsRenderer/tabs")?
    .as_array()?;
  let mut found = false;
  let mut out = Vec::new();
  for tab in tabs {
    let Some(sections) = tab
      .pointer("/tabRenderer/content/sectionListRenderer/contents")
      .and_then(Value::as_array)
    else {
      continue;
    };
    for section in sections {
      let Some(list) = section
        .pointer("/itemSectionRenderer/contents")
        .and_then(Value::as_array)
      else {
        continue;
      };
      found = true;
      for child in list {
        match child
          .pointer("/playlistVideoListRenderer/contents")
          .and_then(Value::as_array)
        {
          Some(inner) => out.extend(inner),
          None => out.push(child),
        }
      }
    }
  }
  found.then_some(out)
}

/// Rows of a continuation page.
fn continuation_children(data: &Value) -> Option<Vec<&Value>> {
  let actions = data.get("onResponseReceivedActions")?.as_array()?;
  let mut found = false;
  let mut out = Vec::new();
  for action in actions {
    if let Some(items) = action
      .pointer("/appendContinuationItemsAction/continuationItems")
      .and_then(Value::as_array)
    {
      found = true;
      out.extend(items);
    }
  }
  found.then_some(out)
}

enum Child {
  Track,
  Continuation(Option<String>),
  Unknown,
}

fn classify(child: &Value) -> Child {
  if let Some(lockup) = child.get("lockupViewModel") {
    return if lockup.get("contentType").and_then(Value::as_str) == Some(VIDEO_CONTENT_TYPE) {
      Child::Track
    } else {
      Child::Unknown
    };
  }
  if child.get("playlistVideoRenderer").is_some() {
    return Child::Track;
  }
  let token = |path: &str| {
    child
      .pointer(path)
      .and_then(Value::as_str)
      .filter(|t| !t.is_empty() && t.len() <= MAX_TOKEN_BYTES)
      .map(str::to_string)
  };
  if child.get("continuationItemViewModel").is_some() {
    return Child::Continuation(token(
      "/continuationItemViewModel/continuationCommand/innertubeCommand/continuationCommand/token",
    ));
  }
  if child.get("continuationItemRenderer").is_some() {
    return Child::Continuation(token(
      "/continuationItemRenderer/continuationEndpoint/continuationCommand/token",
    ));
  }
  Child::Unknown
}

fn find_key<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
  match value {
    Value::Object(map) => map
      .get(key)
      .or_else(|| map.values().find_map(|v| find_key(v, key))),
    Value::Array(items) => items.iter().find_map(|v| find_key(v, key)),
    _ => None,
  }
}

/// First number of a text such as `1,234 videos`.
fn leading_number(text: &str) -> Option<u64> {
  let mut digits = String::new();
  for c in text.chars() {
    if c.is_ascii_digit() {
      digits.push(c);
    } else if !digits.is_empty() && !matches!(c, ',' | '.' | '\u{a0}' | '\u{202f}') {
      break;
    }
  }
  digits.parse().ok()
}

fn account_fingerprint(datasync_id: &str) -> String {
  Sha256::digest(datasync_id.as_bytes())
    .iter()
    .take(8)
    .map(|b| format!("{b:02x}"))
    .collect()
}
