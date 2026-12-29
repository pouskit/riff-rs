//! Track radio: anonymous YouTube Music radio of a song, then of its artist.

use crate::core::{Core, MAX_BODY_BYTES};
use crate::discovery::{
  artist_parts, base_track_key, find_song_on_ytm, is_candidate_avoided, normalize_artist_name,
};
use crate::events::CoreEvent;
use crate::reply::{CoreResult, Params, json_response};
use crate::services::ytm_items::{is_artist_id, is_radio_id};
use crate::services::ytm_pages::{artist_by_id, artist_radio};
use crate::services::ytm_radio::{
  Panel, is_continuation_token, is_video_id, next_continuation_body, next_initial_body,
  next_list_body, next_once, parse_panel, parse_ytm_radio, ytm_next_request,
};
use crate::util::{now_millis, strip_youtube_topic};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

const YTM_TIMEOUT_MS: u64 = 10_000;
const YTM_RETRIES: u32 = 1;
const CACHE_TTL_MS: u64 = 20 * 60 * 1000;
const CACHE_MAX_ENTRIES: usize = 32;
const DEFAULT_LIMIT: usize = 25;
/// Longest text field read from the request.
const MAX_FIELD_CHARS: usize = 300;
const MAX_AVOID_ENTRIES: usize = 500;
/// Pages followed when every track of a page is already known (radio restored without its continuation).
const MAX_KNOWN_PAGES: usize = 2;
/// Whole request: a blocked YouTube Music must not hold the radio for minutes.
pub(crate) const RADIO_DEADLINE: Duration = Duration::from_secs(25);

/// Request fields, validated.
struct Request {
  video_id: Option<String>,
  /// `RDEM…` list of the radio of an artist.
  list_id: Option<String>,
  /// Artist chosen by the listener: their radio and nothing else.
  artist_id: Option<String>,
  artist: String,
  title: String,
  duration: i64,
  continuation: Option<String>,
  limit: usize,
  avoid: Value,
  /// Background requests (home mixes): no search of the song, the radio of the id or nothing.
  youtube_only: bool,
  /// The radio of the artist may answer: always, except for a background request that does not ask.
  artist_fallback: bool,
}

impl Request {
  fn parse(payload: &Value) -> Self {
    let text = |key: &str| -> String {
      payload
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .chars()
        .take(MAX_FIELD_CHARS)
        .collect()
    };
    let number = |key: &str| -> Option<u64> {
      payload.get(key).and_then(|v| {
        v.as_u64()
          .or_else(|| {
            v.as_f64()
              .filter(|f| f.is_finite() && *f >= 0.0)
              .map(|f| f as u64)
          })
          .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
      })
    };
    let flag = |key: &str| payload.get(key).and_then(Value::as_bool) == Some(true);
    let youtube_only = flag("youtubeOnly");
    Self {
      video_id: Some(text("videoId")).filter(|id| is_video_id(id)),
      list_id: Some(text("playlistId")).filter(|id| is_radio_id(id)),
      artist_id: Some(text("artistId")).filter(|id| is_artist_id(id)),
      artist: text("artist"),
      title: text("title"),
      duration: number("duration").map_or(0, |d| i64::try_from(d).unwrap_or(0)),
      continuation: payload
        .get("continuation")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| is_continuation_token(t))
        .map(str::to_string),
      limit: number("limit")
        .map_or(DEFAULT_LIMIT, |n| usize::try_from(n).unwrap_or(50))
        .clamp(5, 50),
      avoid: payload.get("avoid").cloned().unwrap_or(Value::Null),
      youtube_only,
      artist_fallback: !youtube_only || flag("artistFallback"),
    }
  }

  fn has_known_artist(&self) -> bool {
    !self.artist.is_empty() && !self.artist.eq_ignore_ascii_case("unknown artist")
  }
}

/// What the caller of a radio refuses, on top of the `avoid` lists.
pub(crate) type Reject<'a> = &'a (dyn Fn(&Value) -> bool + Send + Sync);

/// Seed removal, duplicate removal and user "avoid" lists, applied to every source.
struct Filter<'a> {
  reject: Option<Reject<'a>>,
  seed_key: Option<String>,
  avoid_keys: HashSet<String>,
  avoid_artists: HashSet<String>,
  limit: usize,
}

impl<'a> Filter<'a> {
  fn new(req: &Request) -> Self {
    let strings = |key: &str| -> Vec<&str> {
      req
        .avoid
        .get(key)
        .and_then(Value::as_array)
        .map(|a| {
          a.iter()
            .filter_map(Value::as_str)
            .take(MAX_AVOID_ENTRIES)
            .collect()
        })
        .unwrap_or_default()
    };
    Self {
      reject: None,
      seed_key: (!req.artist.is_empty() && !req.title.is_empty())
        .then(|| base_track_key(&req.artist, &req.title)),
      // Ids are tested with the keys (`is_candidate_avoided`).
      avoid_keys: strings("keys")
        .into_iter()
        .chain(strings("ids"))
        .map(str::to_string)
        .collect(),
      avoid_artists: strings("artists")
        .into_iter()
        .map(normalize_artist_name)
        .filter(|name| !name.is_empty())
        .collect(),
      limit: req.limit,
    }
  }

  fn apply(&self, tracks: Vec<Value>, seed_id: Option<&str>) -> Vec<Value> {
    let key_of = |t: &Value| {
      base_track_key(
        t.get("artist").and_then(Value::as_str).unwrap_or(""),
        t.get("title").and_then(Value::as_str).unwrap_or(""),
      )
    };
    let id_of = |t: &Value| {
      t.get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
    };
    let mut seen_keys: HashSet<String> = self.seed_key.iter().cloned().collect();
    let mut seen_ids: HashSet<String> = HashSet::new();
    if let Some(id) = seed_id {
      seen_ids.insert(id.to_string());
      if let Some(seed) = tracks.iter().find(|t| id_of(t) == id) {
        seen_keys.insert(key_of(seed));
      }
    }
    let mut out = Vec::new();
    for track in tracks {
      let id = id_of(&track);
      let key = key_of(&track);
      if id.is_empty()
        || seen_ids.contains(&id)
        || seen_keys.contains(&key)
        || is_candidate_avoided(&track, &self.avoid_keys, &self.avoid_artists)
        || self.reject.is_some_and(|reject| reject(&track))
      {
        continue;
      }
      seen_ids.insert(id);
      seen_keys.insert(key);
      out.push(track);
      if out.len() >= self.limit {
        break;
      }
    }
    out
  }
}

/// Tracks of one page and the token of the next one.
type Page = (Vec<Value>, Option<String>);

fn reply(seed_id: Option<&str>, continuation: Option<String>, tracks: Vec<Value>) -> CoreResult {
  json_response(
    200,
    &json!({
      "success": true,
      "source": "youtube",
      "seedId": seed_id,
      "continuation": continuation,
      "tracks": tracks
    }),
  )
}

fn cached_page(core: &Core, video_id: &str) -> Option<Page> {
  let guard = core.caches.radio_cache.lock().ok()?;
  guard
    .iter()
    .find(|(key, (expires, _, _))| key == video_id && now_millis() < *expires)
    .map(|(_, (_, tracks, next))| (tracks.clone(), next.clone()))
}

fn cache_page(core: &Core, video_id: &str, tracks: &[Value], next: &Option<String>) {
  let Ok(mut guard) = core.caches.radio_cache.lock() else {
    return;
  };
  let now = now_millis();
  guard.retain(|(key, (expires, _, _))| key != video_id && now < *expires);
  while guard.len() >= CACHE_MAX_ENTRIES {
    guard.remove(0);
  }
  guard.push((
    video_id.to_string(),
    (now + CACHE_TTL_MS, tracks.to_vec(), next.clone()),
  ));
}

/// First page of a radio, of a song or of a list: cache, then YouTube Music. Empty page: `None`.
async fn initial_page(core: &Core, key: &str, body: &Value) -> Option<Page> {
  if let Some(page) = cached_page(core, key) {
    return Some(page);
  }
  let doc = ytm_next_request(&core.net.http_client, body, YTM_TIMEOUT_MS, YTM_RETRIES).await?;
  let panel = parse_panel(&doc);
  if !panel.songs.is_empty() {
    core.publish(CoreEvent::Neighbours(Arc::new(panel)));
  }
  let (tracks, next) = parse_ytm_radio(&doc);
  if tracks.is_empty() {
    return None;
  }
  cache_page(core, key, &tracks, &next);
  Some((tracks, next))
}

/// Why the neighbours of a song did not come.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoPage {
  /// YouTube refuses the connection for now.
  Refused,
  Failed,
}

/// The first page of the radio of a song, one try. Also kept for the radio of that song; no event, the caller has
/// the page.
///
/// # Errors
/// YouTube refused, or gave no readable answer.
pub async fn neighbours(core: &Core, video_id: &str) -> Result<Panel, NoPage> {
  if !is_video_id(video_id) {
    return Err(NoPage::Failed);
  }
  let body = next_initial_body(video_id);
  let doc = next_once(&core.net.http_client, &body, YTM_TIMEOUT_MS)
    .await
    .map_err(|status| match status {
      Some(403 | 429) => NoPage::Refused,
      _ => NoPage::Failed,
    })?;
  let (tracks, next) = parse_ytm_radio(&doc);
  if !tracks.is_empty() {
    cache_page(core, video_id, &tracks, &next);
  }
  Ok(parse_panel(&doc))
}

/// Radio of a song, from `POST /api/radio`.
pub async fn radio_tracks(core: &Core, params: Params) -> CoreResult {
  if params.body.len() > MAX_BODY_BYTES {
    return json_response(
      413,
      &json!({ "success": false, "error": "payload too large" }),
    );
  }
  let text = std::str::from_utf8(&params.body).unwrap_or("");
  let payload = serde_json::from_str::<Value>(text).unwrap_or_else(|_| json!({}));
  let req = Request::parse(&payload);
  let filter = Filter::new(&req);
  // The seed found by a search outlives a search cut by the deadline.
  let mut seed_id = req.video_id.clone();
  let search = radio_search(core, &req, &filter, &mut seed_id);
  let page = tokio::time::timeout(RADIO_DEADLINE, search).await;
  let (tracks, next) = page.ok().flatten().unwrap_or_default();
  reply(seed_id.as_deref(), next, tracks)
}

/// The radio of a seed inside another route: same steps as `/api/radio`, tracks only. `reject` counts before a
/// page is taken as new, so that a radio already heard is followed to its next pages.
pub(crate) async fn seed_radio(core: &Core, payload: &Value, reject: Reject<'_>) -> Vec<Value> {
  let req = Request::parse(payload);
  let filter = Filter {
    reject: Some(reject),
    ..Filter::new(&req)
  };
  let mut seed_id = req.video_id.clone();
  radio_search(core, &req, &filter, &mut seed_id)
    .await
    .map(|(tracks, _)| tracks)
    .unwrap_or_default()
}

/// One page of the radio.
async fn next_page(core: &Core, token: &str) -> Option<Page> {
  let doc = ytm_next_request(
    &core.net.http_client,
    &next_continuation_body(token),
    YTM_TIMEOUT_MS,
    YTM_RETRIES,
  )
  .await?;
  Some(parse_ytm_radio(&doc))
}

/// New tracks of this page or, if it only has known ones, of the pages after it.
async fn first_new_tracks(
  core: &Core,
  filter: &Filter<'_>,
  seed_id: Option<&str>,
  mut page: Page,
  max_known_pages: usize,
) -> Option<Page> {
  let mut known_pages = 0;
  loop {
    let (tracks, next) = page;
    let tracks = filter.apply(tracks, seed_id);
    if !tracks.is_empty() {
      return Some((tracks, next));
    }
    if known_pages == max_known_pages {
      return None;
    }
    known_pages += 1;
    page = next_page(core, &next?).await?;
  }
}

/// One page and one radio: the radio list of the artist or, without one, the radio of the first song of their page.
async fn chosen_artist_radio(
  core: &Core,
  filter: &Filter<'_>,
  artist_id: &str,
  known_pages: usize,
) -> Option<Page> {
  let artist = artist_by_id(core, artist_id).await?;
  if let Some(list) = artist["radioId"].as_str().filter(|id| is_radio_id(id)) {
    let page = initial_page(core, list, &next_list_body(list)).await?;
    return first_new_tracks(core, filter, None, page, known_pages).await;
  }
  let first = artist["tracks"][0]["id"]
    .as_str()
    .filter(|id| is_video_id(id))?;
  let page = initial_page(core, first, &next_initial_body(first)).await?;
  first_new_tracks(core, filter, Some(first), page, known_pages).await
}

/// The first page with a new track, in this order: continuation, radio of an artist list, radio of the song,
/// radio of its artist.
async fn radio_search(
  core: &Core,
  req: &Request,
  filter: &Filter<'_>,
  seed_id: &mut Option<String>,
) -> Option<Page> {
  // (a) Next page of a radio already started; an expired token falls through to the initial call.
  if let Some(token) = &req.continuation
    && let Some(page) = next_page(core, token).await
    && let Some(found) =
      first_new_tracks(core, filter, req.video_id.as_deref(), page, MAX_KNOWN_PAGES).await
  {
    return Some(found);
  }

  // One request per background radio: a page of known tracks is not followed.
  let known_pages = if req.youtube_only { 0 } else { MAX_KNOWN_PAGES };

  if let Some(id) = &req.artist_id {
    return chosen_artist_radio(core, filter, id, known_pages).await;
  }

  // The radio of an artist has its own list; if it gives nothing, the radio of the song.
  if let Some(list) = &req.list_id
    && let Some(page) = initial_page(core, list, &next_list_body(list)).await
    && let Some(found) =
      first_new_tracks(core, filter, req.video_id.as_deref(), page, known_pages).await
  {
    return Some(found);
  }

  // (c) No video id (local file, Deezer track): find the song on YouTube Music first.
  if seed_id.is_none() && !req.youtube_only && req.has_known_artist() && !req.title.is_empty() {
    *seed_id = find_song_on_ytm(core, &req.artist, &req.title, req.duration, 5)
      .await
      .ok()
      .flatten()
      .and_then(|found| found.get("id").and_then(Value::as_str).map(str::to_string))
      .filter(|id| is_video_id(id));
  }

  // (b) First page of the radio.
  if let Some(id) = seed_id.as_deref()
    && let Some(page) = initial_page(core, id, &next_initial_body(id)).await
    && let Some(found) = first_new_tracks(core, filter, Some(id), page, known_pages).await
  {
    return Some(found);
  }

  // (d) Radio of the artist, asked by their first name: a collaboration has no page.
  if !req.artist_fallback || !req.has_known_artist() {
    return None;
  }
  let artist = strip_youtube_topic(&req.artist);
  let list = artist_radio(core, artist_parts(&artist).first()?).await?;
  let page = initial_page(core, &list, &next_list_body(&list)).await?;
  first_new_tracks(core, filter, seed_id.as_deref(), page, known_pages).await
}
