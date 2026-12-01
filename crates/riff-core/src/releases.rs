//! New-release check for followed artists, through the MusicBrainz search API.
//!
//! Everything read from the network is hostile: bounded sizes, no panics, a failed or malformed response is skipped.

use crate::core::{Core, MAX_BODY_BYTES};
use crate::net::Http;
use crate::reply::{CoreResult, Params, json_response};
use crate::util::encode_uri_component;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

const API_BASE: &str = "https://musicbrainz.org/ws/2";
const MAX_ARTISTS: usize = 200;
const MAX_NAME_CHARS: usize = 200;
const MAX_RESOLVE: usize = 10;
const CHUNK: usize = 25;
const MAX_RELEASES: usize = 500;
const MAX_TITLE_CHARS: usize = 300;
/// Entries read per response, whatever the server sends.
const MAX_ENTRIES: usize = 200;
const MAX_RESPONSE_BYTES: u64 = 512 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// MusicBrainz allows one request per second per IP.
const SPACING: Duration = Duration::from_millis(1100);

#[derive(Debug, PartialEq)]
struct ArtistIn {
  name: String,
  mbid: Option<String>,
}

#[derive(Debug, PartialEq)]
struct Request {
  artists: Vec<ArtistIn>,
  since: String,
  today: String,
  resolve_max: usize,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Resolved {
  name: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  mbid: Option<String>,
  state: &'static str,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Release {
  artist_mbid: String,
  rgid: String,
  title: String,
  primary_type: String,
  date: String,
}

#[derive(Debug, PartialEq)]
enum Resolution {
  Resolved(String),
  Ambiguous,
}

/// Result of one request.
enum Fetch {
  Json(Value),
  /// A response arrived but it is unusable (HTTP error, oversized or malformed body).
  Reached,
  /// HTTP 4xx other than 429: the server refused this very request.
  Rejected,
  /// Transport failure.
  Failed,
  /// HTTP 503: stop everything.
  Throttled,
}

#[derive(Default)]
struct Outcome {
  resolved: Vec<Resolved>,
  releases: Vec<Release>,
  /// MBIDs whose release groups were answered with a well-formed list.
  checked: Vec<String>,
  reached: bool,
  throttled: bool,
  /// False if any release request failed, was cut short or was throttled.
  complete: bool,
}

/// Lowercase hyphenated UUID, 36 chars.
fn is_mbid(s: &str) -> bool {
  s.len() == 36
    && s.bytes().enumerate().all(|(i, b)| match i {
      8 | 13 | 18 | 23 => b == b'-',
      _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
    })
}

/// Earliest day (`YYYY-MM-DD`) of a `YYYY`, `YYYY-MM` or `YYYY-MM-DD` date. Strings of this form compare in date order.
fn normalize_date(s: &str) -> Option<String> {
  let mut parts = s.split('-');
  let year = parts.next()?;
  let month = parts.next();
  let day = parts.next();
  if parts.next().is_some() {
    return None;
  }
  let digits = |p: &str, len: usize| p.len() == len && p.bytes().all(|b| b.is_ascii_digit());
  let in_range = |p: &str, max: u8| p.parse::<u8>().is_ok_and(|n| (1..=max).contains(&n));
  if !digits(year, 4) {
    return None;
  }
  let month = match month {
    Some(m) if digits(m, 2) && in_range(m, 12) => m,
    Some(_) => return None,
    None => "01",
  };
  let day = match day {
    Some(d) if digits(d, 2) && in_range(d, 31) => d,
    Some(_) => return None,
    None => "01",
  };
  Some(format!("{year}-{month}-{day}"))
}

/// Escapes the characters that end a quoted Lucene phrase.
fn lucene_escape(s: &str) -> String {
  let mut out = String::with_capacity(s.len());
  for c in s.chars() {
    if c == '\\' || c == '"' {
      out.push('\\');
    }
    out.push(c);
  }
  out
}

fn build_artist_url(name: &str) -> String {
  let query = format!("artist:\"{}\"", lucene_escape(name));
  format!(
    "{API_BASE}/artist?query={}&limit=5&fmt=json",
    encode_uri_component(&query)
  )
}

fn build_release_url(mbids: &[&str], since: &str) -> String {
  let ids: Vec<String> = mbids.iter().map(|m| format!("\"{m}\"")).collect();
  let query = format!(
    "arid:({}) AND firstreleasedate:[{since} TO *]",
    ids.join(" OR ")
  );
  format!(
    "{API_BASE}/release-group?query={}&limit=100&fmt=json",
    encode_uri_component(&query)
  )
}

fn score_is_100(score: Option<&Value>) -> bool {
  match score {
    Some(Value::Number(n)) => n.as_f64() == Some(100.0),
    Some(Value::String(s)) => s.trim().parse::<f64>().ok() == Some(100.0),
    _ => false,
  }
}

/// `None` if the body is not an artist search result (retry next check).
fn parse_artist_search(body: &Value, name: &str) -> Option<Resolution> {
  let artists = body.get("artists")?.as_array()?;
  let mut top = artists
    .iter()
    .take(MAX_ENTRIES)
    .filter(|a| score_is_100(a.get("score")));
  let (Some(only), None) = (top.next(), top.next()) else {
    return Some(Resolution::Ambiguous);
  };
  let same_name = only
    .get("name")
    .and_then(Value::as_str)
    .is_some_and(|n| n.trim().to_lowercase() == name.trim().to_lowercase());
  match only.get("id").and_then(Value::as_str) {
    Some(id) if same_name && is_mbid(id) => Some(Resolution::Resolved(id.to_string())),
    _ => Some(Resolution::Ambiguous),
  }
}

/// Release groups of the requested artists whose first release date is within `since..=today`.
fn parse_release_groups(
  body: &Value,
  requested: &HashSet<&str>,
  since: &str,
  today: &str,
) -> Vec<Release> {
  let Some(groups) = body.get("release-groups").and_then(Value::as_array) else {
    return Vec::new();
  };
  let mut out = Vec::new();
  let mut seen: HashSet<(&str, &str)> = HashSet::new();
  for group in groups.iter().take(MAX_ENTRIES) {
    let Some(rgid) = group
      .get("id")
      .and_then(Value::as_str)
      .filter(|i| is_mbid(i))
    else {
      continue;
    };
    let Some(date) = group.get("first-release-date").and_then(Value::as_str) else {
      continue;
    };
    let Some(day) = normalize_date(date) else {
      continue;
    };
    if day.as_str() < since || day.as_str() > today {
      continue;
    }
    let title: String = group
      .get("title")
      .and_then(Value::as_str)
      .unwrap_or_default()
      .chars()
      .take(MAX_TITLE_CHARS)
      .collect();
    let primary_type = group
      .get("primary-type")
      .and_then(Value::as_str)
      .unwrap_or_default()
      .chars()
      .take(MAX_NAME_CHARS)
      .collect::<String>();
    let credits = group
      .get("artist-credit")
      .and_then(Value::as_array)
      .map_or(&[][..], Vec::as_slice);
    for credit in credits.iter().take(MAX_ENTRIES) {
      let Some(artist) = credit
        .get("artist")
        .and_then(|a| a.get("id"))
        .and_then(Value::as_str)
      else {
        continue;
      };
      if requested.contains(artist) && seen.insert((rgid, artist)) {
        out.push(Release {
          artist_mbid: artist.to_string(),
          rgid: rgid.to_string(),
          title: title.clone(),
          primary_type: primary_type.clone(),
          date: date.to_string(),
        });
      }
    }
  }
  out
}

fn parse_request(body: &[u8]) -> Option<Request> {
  let payload: Value = serde_json::from_slice(body).ok()?;
  let since = normalize_date(payload.get("since")?.as_str()?)?;
  let today = normalize_date(payload.get("today")?.as_str()?)?;
  let resolve_max = payload
    .get("resolveMax")
    .and_then(Value::as_i64)
    .map_or(0, |n| n.clamp(0, MAX_RESOLVE as i64) as usize);
  let artists = payload
    .get("artists")?
    .as_array()?
    .iter()
    .take(MAX_ARTISTS)
    .filter_map(|a| {
      let name = a.get("name")?.as_str()?.trim();
      if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
        return None;
      }
      let mbid = a
        .get("mbid")
        .and_then(Value::as_str)
        .filter(|m| is_mbid(m))
        .map(str::to_string);
      Some(ArtistIn {
        name: name.to_string(),
        mbid,
      })
    })
    .collect();
  Some(Request {
    artists,
    since,
    today,
    resolve_max,
  })
}

async fn fetch(http: &Http, url: &str) -> Fetch {
  let ua = format!(
    "riff-rs/{} ( https://github.com/pouskit/riff-rs )",
    env!("CARGO_PKG_VERSION")
  );
  let Ok(resp) = http
    .get(url)
    .header("User-Agent", ua)
    .timeout(REQUEST_TIMEOUT)
    .max_bytes(MAX_RESPONSE_BYTES)
    .send()
    .await
  else {
    return Fetch::Failed;
  };
  if resp.status().as_u16() == 503 {
    return Fetch::Throttled;
  }
  let status = resp.status();
  if status.is_client_error() && status.as_u16() != 429 {
    return Fetch::Rejected;
  }
  if !status.is_success() {
    return Fetch::Reached;
  }
  match resp.bytes().await {
    Ok(bytes) => serde_json::from_slice(&bytes).map_or(Fetch::Reached, Fetch::Json),
    Err(_) => Fetch::Reached,
  }
}

/// Sequential, no retry. `get` performs one request; `spacing` separates consecutive requests.
async fn run<F, Fut>(req: &Request, spacing: Duration, mut get: F) -> Outcome
where
  F: FnMut(String) -> Fut,
  Fut: std::future::Future<Output = Fetch>,
{
  let mut out = Outcome {
    complete: true,
    ..Outcome::default()
  };
  let mut sent = 0usize;
  // `None` = the check must stop (HTTP 503).
  let mut request = async |url: String, out: &mut Outcome| -> Option<Fetch> {
    if sent > 0 && !spacing.is_zero() {
      tokio::time::sleep(spacing).await;
    }
    sent += 1;
    match get(url).await {
      Fetch::Throttled => {
        out.throttled = true;
        out.complete = false;
        None
      }
      fetched => {
        out.reached |= !matches!(fetched, Fetch::Failed);
        Some(fetched)
      }
    }
  };

  let mut mbids: Vec<String> = Vec::new();
  for a in &req.artists {
    if let Some(m) = &a.mbid
      && !mbids.contains(m)
    {
      mbids.push(m.clone());
    }
  }
  for a in req
    .artists
    .iter()
    .filter(|a| a.mbid.is_none())
    .take(req.resolve_max)
  {
    let Some(fetched) = request(build_artist_url(&a.name), &mut out).await else {
      return out;
    };
    let resolution = match fetched {
      Fetch::Json(body) => parse_artist_search(&body, &a.name),
      // A refused lookup would come first at every check and starve the other artists.
      Fetch::Rejected => Some(Resolution::Ambiguous),
      _ => None,
    };
    match resolution {
      Some(Resolution::Resolved(id)) => {
        if !mbids.contains(&id) {
          mbids.push(id.clone());
        }
        out.resolved.push(Resolved {
          name: a.name.clone(),
          mbid: Some(id),
          state: "resolved",
        });
      }
      Some(Resolution::Ambiguous) => out.resolved.push(Resolved {
        name: a.name.clone(),
        mbid: None,
        state: "ambiguous",
      }),
      None => {}
    }
  }

  let mut seen: HashSet<(String, String)> = HashSet::new();
  for chunk in mbids.chunks(CHUNK) {
    let ids: Vec<&str> = chunk.iter().map(String::as_str).collect();
    let Some(fetched) = request(build_release_url(&ids, &req.since), &mut out).await else {
      return out;
    };
    let Fetch::Json(body) = fetched else {
      out.complete = false;
      continue;
    };
    if !body.get("release-groups").is_some_and(Value::is_array) {
      out.complete = false;
      continue;
    }
    let requested: HashSet<&str> = ids.iter().copied().collect();
    for r in parse_release_groups(&body, &requested, &req.since, &req.today) {
      if out.releases.len() >= MAX_RELEASES {
        out.complete = false;
        return out;
      }
      if seen.insert((r.rgid.clone(), r.artist_mbid.clone())) {
        out.releases.push(r);
      }
    }
    out.checked.extend(chunk.iter().cloned());
  }
  out
}

/// `POST /api/releases`: resolves artists to MusicBrainz ids, then lists their recent release groups.
pub async fn releases(core: &Arc<Core>, params: Params) -> CoreResult {
  if params.body.len() > MAX_BODY_BYTES {
    return json_response(
      413,
      &json!({ "success": false, "error": "payload too large" }),
    );
  }
  let Some(req) = parse_request(&params.body) else {
    return json_response(
      400,
      &json!({ "success": false, "error": "invalid request" }),
    );
  };
  let http = core.net.http_client.clone();
  let out = run(&req, SPACING, |url| {
    let http = http.clone();
    async move { fetch(&http, &url).await }
  })
  .await;
  json_response(
    200,
    &json!({
      "success": true,
      "resolved": out.resolved,
      "releases": out.releases,
      "checked": out.checked,
      "reached": out.reached,
      "throttled": out.throttled,
      "complete": out.complete && out.reached,
    }),
  )
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::collections::VecDeque;

  const A: &str = "056e4f3e-d505-4dad-8ec1-d04f521cbb56";
  const B: &str = "f4abc0b5-3f7a-4eff-8f78-ac078dbce533";
  const RG1: &str = "11111111-1111-4111-8111-111111111111";
  const RG2: &str = "22222222-2222-4222-8222-222222222222";

  /// Synthetic bodies: shaped like the MusicBrainz search API, not recorded.
  fn group(id: &str, date: &str, artists: &[&str]) -> Value {
    let credits: Vec<Value> = artists
      .iter()
      .map(|a| json!({ "artist": { "id": a } }))
      .collect();
    json!({
      "id": id,
      "title": "T",
      "primary-type": "Album",
      "first-release-date": date,
      "artist-credit": credits,
    })
  }

  fn parse_groups(groups: Vec<Value>) -> Vec<Release> {
    let requested: HashSet<&str> = [A].into();
    parse_release_groups(
      &json!({ "release-groups": groups }),
      &requested,
      "2026-11-01",
      "2026-12-01",
    )
  }

  #[test]
  fn partial_and_full_dates_normalize_to_their_earliest_day() {
    assert_eq!(normalize_date("2026").as_deref(), Some("2026-01-01"));
    assert_eq!(normalize_date("2026-11").as_deref(), Some("2026-11-01"));
    assert_eq!(normalize_date("2026-11-30").as_deref(), Some("2026-11-30"));
    for bad in [
      "",
      "26",
      "2026-13",
      "2026-00-10",
      "2026-11-32",
      "2026-1-1",
      "2026-11-01-02",
      "abcd",
      "2026-1a",
    ] {
      assert_eq!(normalize_date(bad), None, "{bad}");
    }
  }

  #[test]
  fn mbid_must_be_a_lowercase_uuid() {
    assert!(is_mbid(A));
    assert!(!is_mbid(&A.to_uppercase()));
    assert!(!is_mbid("056e4f3ed5054dad8ec1d04f521cbb56----"));
    assert!(!is_mbid("056e4f3e-d505-4dad-8ec1-d04f521cbb5"));
    assert!(!is_mbid("056e4f3e-d505-4dad-8ec1-d04f521cbb5g"));
  }

  #[test]
  fn queries_escape_quotes_and_backslashes() {
    let url = build_artist_url(r#"A "B" \ C"#);
    assert_eq!(
      url,
      "https://musicbrainz.org/ws/2/artist?query=artist%3A%22A%20%5C%22B%5C%22%20%5C%5C%20C%22&limit=5&fmt=json"
    );
    let url = build_release_url(&[A, B], "2026-11-01");
    assert!(url.contains("arid%3A(%22056e4f3e"));
    assert!(url.contains("%22%20OR%20%22f4abc0b5"));
    assert!(url.contains("firstreleasedate%3A%5B2026-11-01%20TO%20*%5D"));
    assert!(url.ends_with("&limit=100&fmt=json"));
  }

  #[test]
  fn a_unique_score_100_with_the_same_name_resolves() {
    let body = json!({ "artists": [
      { "id": A, "name": " daft punk ", "score": 100 },
      { "id": B, "name": "Daft Punk Tribute", "score": 87 },
    ] });
    assert_eq!(
      parse_artist_search(&body, "Daft Punk"),
      Some(Resolution::Resolved(A.to_string()))
    );
  }

  #[test]
  fn a_string_score_counts_and_a_non_numeric_one_does_not() {
    let body = json!({ "artists": [{ "id": A, "name": "X", "score": "100" }] });
    assert_eq!(
      parse_artist_search(&body, "X"),
      Some(Resolution::Resolved(A.to_string()))
    );
    let body = json!({ "artists": [{ "id": A, "name": "X", "score": "high" }] });
    assert_eq!(parse_artist_search(&body, "X"), Some(Resolution::Ambiguous));
  }

  #[test]
  fn homonyms_name_mismatch_and_no_result_are_ambiguous() {
    let two = json!({ "artists": [
      { "id": A, "name": "X", "score": 100 },
      { "id": B, "name": "X", "score": 100 },
    ] });
    assert_eq!(parse_artist_search(&two, "X"), Some(Resolution::Ambiguous));
    let other = json!({ "artists": [{ "id": A, "name": "Y", "score": 100 }] });
    assert_eq!(
      parse_artist_search(&other, "X"),
      Some(Resolution::Ambiguous)
    );
    let bad_id = json!({ "artists": [{ "id": "nope", "name": "X", "score": 100 }] });
    assert_eq!(
      parse_artist_search(&bad_id, "X"),
      Some(Resolution::Ambiguous)
    );
    assert_eq!(
      parse_artist_search(&json!({ "artists": [] }), "X"),
      Some(Resolution::Ambiguous)
    );
  }

  #[test]
  fn a_malformed_artist_search_is_not_an_answer() {
    assert_eq!(parse_artist_search(&json!({}), "X"), None);
    assert_eq!(parse_artist_search(&json!({ "artists": "x" }), "X"), None);
    assert_eq!(parse_artist_search(&json!([1, 2]), "X"), None);
  }

  #[test]
  fn release_groups_missing_or_of_the_wrong_type_give_nothing() {
    assert!(parse_groups(vec![]).is_empty());
    let requested: HashSet<&str> = [A].into();
    for body in [
      json!({}),
      json!({ "release-groups": "x" }),
      json!({ "release-groups": [1, null, "a"] }),
      json!(7),
    ] {
      assert!(parse_release_groups(&body, &requested, "2026-11-01", "2026-12-01").is_empty());
    }
  }

  #[test]
  fn release_groups_are_refiltered_locally() {
    let rows = parse_groups(vec![
      group(RG1, "2026-11-15", &[A]),
      group(RG2, "2026-11-15", &[B]),
      group("not-an-id", "2026-11-15", &[A]),
      group(RG2, "2026-10-31", &[A]),
      group(RG2, "2026-12-02", &[A]),
      group(RG2, "bogus", &[A]),
    ]);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].rgid, RG1);
    assert_eq!(rows[0].artist_mbid, A);
    assert_eq!(rows[0].primary_type, "Album");
    assert_eq!(rows[0].date, "2026-11-15");
  }

  #[test]
  fn partial_dates_use_their_earliest_day_and_duplicates_collapse() {
    let rows = parse_groups(vec![
      group(RG1, "2026-11", &[A, A]),
      group(RG1, "2026-11", &[A]),
      group(RG2, "2026", &[A]),
      group(RG2, "2027", &[A]),
    ]);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].date, "2026-11");
  }

  #[test]
  fn the_request_is_bounded_and_invalid_mbids_are_dropped() {
    let artists: Vec<Value> = (0..300)
      .map(|i| json!({ "name": format!("a{i}") }))
      .collect();
    let body =
      json!({ "artists": artists, "since": "2026-11-01", "today": "2026-12-01", "resolveMax": 99 });
    let req = parse_request(body.to_string().as_bytes()).expect("request");
    assert_eq!(req.artists.len(), MAX_ARTISTS);
    assert_eq!(req.resolve_max, MAX_RESOLVE);
    let body = json!({
      "artists": [
        { "name": "A", "mbid": A.to_uppercase() },
        { "name": "B", "mbid": B },
        { "name": "  " },
        { "name": "x".repeat(MAX_NAME_CHARS + 1) },
        { "mbid": A },
      ],
      "since": "2026-11-01", "today": "2026-12-01", "resolveMax": -4,
    });
    let req = parse_request(body.to_string().as_bytes()).expect("request");
    assert_eq!(req.resolve_max, 0);
    assert_eq!(
      req.artists,
      vec![
        ArtistIn {
          name: "A".into(),
          mbid: None
        },
        ArtistIn {
          name: "B".into(),
          mbid: Some(B.into())
        },
      ]
    );
  }

  #[test]
  fn an_invalid_request_is_refused() {
    assert!(parse_request(b"not json").is_none());
    assert!(parse_request(br#"{"artists":[],"since":"x","today":"2026-12-01"}"#).is_none());
    assert!(parse_request(br#"{"since":"2026-11-01","today":"2026-12-01"}"#).is_none());
  }

  fn request(artists: Vec<ArtistIn>, resolve_max: usize) -> Request {
    Request {
      artists,
      since: "2026-11-01".into(),
      today: "2026-12-01".into(),
      resolve_max,
    }
  }

  fn named(name: &str, mbid: Option<&str>) -> ArtistIn {
    ArtistIn {
      name: name.into(),
      mbid: mbid.map(str::to_string),
    }
  }

  async fn scripted(req: &Request, script: Vec<Fetch>) -> (Outcome, Vec<String>) {
    let mut script: VecDeque<Fetch> = script.into();
    let mut urls = Vec::new();
    let out = run(req, Duration::ZERO, |url| {
      urls.push(url);
      let next = script.pop_front().unwrap_or(Fetch::Failed);
      async move { next }
    })
    .await;
    (out, urls)
  }

  #[tokio::test]
  async fn resolution_then_check_chain_the_new_mbid() {
    let req = request(vec![named("X", None), named("Y", Some(B))], 10);
    let search = json!({ "artists": [{ "id": A, "name": "X", "score": 100 }] });
    let groups = json!({ "release-groups": [group(RG1, "2026-11-20", &[A])] });
    let (out, urls) = scripted(&req, vec![Fetch::Json(search), Fetch::Json(groups)]).await;
    assert_eq!(urls.len(), 2);
    assert!(urls[1].contains(&format!("%22{B}%22%20OR%20%22{A}%22")));
    assert!(out.reached && !out.throttled);
    assert_eq!(out.resolved.len(), 1);
    assert_eq!(out.releases.len(), 1);
  }

  #[tokio::test]
  async fn a_503_stops_every_further_request() {
    let req = request(
      vec![named("X", None), named("Y", None), named("Z", Some(A))],
      10,
    );
    let (out, urls) = scripted(&req, vec![Fetch::Reached, Fetch::Throttled, Fetch::Reached]).await;
    assert_eq!(urls.len(), 2);
    assert!(out.throttled && out.reached);
    assert!(out.releases.is_empty());
  }

  #[tokio::test]
  async fn resolution_is_capped_and_failures_are_not_reported() {
    let artists = (0..5).map(|i| named(&format!("a{i}"), None)).collect();
    let (out, urls) = scripted(&request(artists, 2), vec![]).await;
    assert_eq!(urls.len(), 2);
    assert!(out.resolved.is_empty());
    assert!(!out.reached && !out.throttled);
  }

  #[tokio::test]
  async fn mbids_are_checked_25_at_a_time() {
    let artists = (0..30)
      .map(|i| ArtistIn {
        name: format!("a{i}"),
        mbid: Some(format!("{i:08}-0000-4000-8000-000000000000")),
      })
      .collect();
    let (out, urls) = scripted(&request(artists, 0), vec![Fetch::Reached, Fetch::Reached]).await;
    assert_eq!(urls.len(), 2);
    assert_eq!(urls[0].matches("%20OR%20").count(), 24);
    assert_eq!(urls[1].matches("%20OR%20").count(), 4);
    assert!(out.reached);
  }
  #[tokio::test]
  async fn a_failed_chunk_makes_the_check_incomplete_and_unchecked() {
    let artists = (0..30)
      .map(|i| ArtistIn {
        name: format!("a{i}"),
        mbid: Some(format!("{i:08}-0000-4000-8000-000000000000")),
      })
      .collect();
    let ok = Fetch::Json(json!({ "release-groups": [] }));
    let (out, _) = scripted(&request(artists, 0), vec![ok, Fetch::Failed]).await;
    assert!(!out.complete);
    assert_eq!(out.checked.len(), 25);
    let req = request(vec![named("Y", Some(B))], 0);
    let (out, _) = scripted(&req, vec![Fetch::Json(json!({ "groups": [] }))]).await;
    assert!(!out.complete && out.checked.is_empty());
    let (out, _) = scripted(&req, vec![Fetch::Json(json!({ "release-groups": [] }))]).await;
    assert!(out.complete && out.checked == [B]);
  }

  #[tokio::test]
  async fn a_throttled_check_is_incomplete() {
    let req = request(vec![named("Y", Some(B))], 0);
    let (out, _) = scripted(&req, vec![Fetch::Throttled]).await;
    assert!(out.throttled && !out.complete && !out.reached);
  }

  #[tokio::test]
  async fn a_refused_lookup_becomes_ambiguous_but_a_server_error_is_retried() {
    let req = request(vec![named("X", None), named("Y", None)], 10);
    let (out, _) = scripted(&req, vec![Fetch::Rejected, Fetch::Reached]).await;
    assert_eq!(out.resolved.len(), 1);
    assert_eq!(out.resolved[0].name, "X");
    assert_eq!(out.resolved[0].state, "ambiguous");
  }
}
