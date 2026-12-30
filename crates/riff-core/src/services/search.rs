use super::ytm_items::{self, has_explicit_badge, upgrade_thumbnail};
use super::ytm_radio::{client_context, next_continuation_body};
use super::*;
use crate::net::Family;
use crate::util::gunzip;
use std::sync::atomic::{AtomicBool, Ordering};

const POOL_TTL_MS: u64 = 300_000;
const POOL_MAX_ENTRIES: usize = 35;

fn pool_get(core: &Core, key: &str) -> Option<Vec<Value>> {
  let mut guard = core.caches.search_cache.lock().ok()?;
  let pos = guard.iter().position(|(k, _)| k == key)?;
  if now_millis() < guard[pos].1.0 {
    return Some(guard[pos].1.1.clone());
  }
  guard.remove(pos);
  None
}

fn pool_put(core: &Core, key: String, pool: &[Value]) {
  if let Ok(mut guard) = core.caches.search_cache.lock() {
    guard.retain(|(k, _)| k != &key);
    if guard.len() >= POOL_MAX_ENTRIES {
      guard.remove(0);
    }
    guard.push((key, (now_millis() + POOL_TTL_MS, pool.to_vec())));
  }
}

// Filters compilations ("3 hours", "playlist of") and deduplicates by id then by normalized title/artist.
fn clean_search_results(tracks: Vec<Value>) -> Vec<Value> {
  static RE_HOURS: OnceLock<Regex> = OnceLock::new();
  static RE_COMPIL: OnceLock<Regex> = OnceLock::new();
  let re_hours =
    RE_HOURS.get_or_init(|| Regex::new(r"(?i)\b\d+\s*(?:hours?|hrs?)\b").expect("regex"));
  let re_compil =
    RE_COMPIL.get_or_init(|| Regex::new(r"(?i)\b(?:playlist|compilation)\s+of\b").expect("regex"));
  let mut seen_ids: HashSet<String> = HashSet::new();
  let mut seen_keys: HashSet<String> = HashSet::new();
  tracks
    .into_iter()
    .filter(|track| {
      let Some(clean) = normalize_track_obj(track) else {
        return false;
      };
      let title = value_to_string(clean.get("title"));
      if re_hours.is_match(&title) || re_compil.is_match(&title) {
        return false;
      }
      let id = value_to_string(clean.get("id"));
      let id_key = if id.is_empty() {
        String::new()
      } else {
        format!("{}:{id}", value_to_string(clean.get("platform")))
      };
      let fingerprint = get_track_normalized_key(&value_to_string(clean.get("artist")), &title);
      if !id_key.is_empty() && seen_ids.contains(&id_key) {
        return false;
      }
      if !fingerprint.is_empty() && seen_keys.contains(&fingerprint) {
        return false;
      }
      if !id_key.is_empty() {
        seen_ids.insert(id_key);
      }
      if !fingerprint.is_empty() {
        seen_keys.insert(fingerprint);
      }
      true
    })
    .collect()
}

// Deezer then iTunes fallback when YouTube returns nothing (metadata only, no direct playback).
// Also returns "an HTTP response arrived from Deezer or iTunes" (false = transport failure everywhere).
async fn fetch_metadata_search_fallback_reached(
  core: &Core,
  query: &str,
  limit: usize,
) -> (Vec<Value>, bool) {
  let q = query.trim();
  if q.is_empty() {
    return (Vec::new(), true);
  }
  let client = &core.net.http_client;
  let (dz, dz_reached) = http_get_json_reached(
    client,
    &format!(
      "https://api.deezer.com/search?q={}&limit={limit}",
      encode_uri_component(q)
    ),
    5000,
    "Mozilla/5.0",
  )
  .await;
  if let Some(items) = dz
    .as_ref()
    .and_then(|d| d.get("data"))
    .and_then(Value::as_array)
    && !items.is_empty()
  {
    let tracks = items
      .iter()
      .filter(|it| is_truthy(it.get("title")))
      .map(|it| {
        let raw_artist = it
          .get("artist")
          .and_then(|a| a.get("name"))
          .and_then(Value::as_str);
        let art = strip_youtube_topic(
          raw_artist
            .filter(|s| !s.is_empty())
            .unwrap_or("Unknown Artist"),
        );
        let album = it.get("album");
        let cover = ["cover_xl", "cover_big", "cover_medium"]
          .iter()
          .find_map(|k| {
            album
              .and_then(|a| a.get(*k))
              .and_then(Value::as_str)
              .filter(|s| !s.is_empty())
          })
          .unwrap_or("");
        let title = value_to_string(it.get("title"));
        let duration = it
          .get("duration")
          .and_then(Value::as_f64)
          .filter(|d| *d != 0.0)
          .map_or(180, |d| d as i64);
        let explicit = is_truthy(it.get("explicit_lyrics"))
          || it.get("explicit_content_lyrics").and_then(Value::as_i64) == Some(1);
        json!({
          "id": format!("dz_{}", value_to_string(it.get("id"))),
          "title": title,
          "artist": art,
          "album": album.and_then(|a| a.get("title")).and_then(Value::as_str).unwrap_or(""),
          "duration": duration,
          "thumbnail": cover,
          "cover": cover,
          "url": "",
          "searchQuery": format!("{art} - {title}").trim(),
          "platform": "ytmusic",
          "isExplicit": explicit
        })
      })
      .collect();
    return (tracks, true);
  }
  let (it, it_reached) = http_get_json_reached(
    client,
    &format!(
      "https://itunes.apple.com/search?term={}&entity=song&limit={limit}",
      encode_uri_component(q)
    ),
    5000,
    "Mozilla/5.0",
  )
  .await;
  if let Some(items) = it
    .as_ref()
    .and_then(|d| d.get("results"))
    .and_then(Value::as_array)
  {
    let tracks = items
      .iter()
      .filter(|it| is_truthy(it.get("trackName")))
      .map(|it| {
        let art = it
          .get("artistName")
          .and_then(Value::as_str)
          .filter(|s| !s.is_empty())
          .unwrap_or("Unknown Artist");
        let cover = value_to_string(it.get("artworkUrl100")).replace("100x100", "600x600");
        let title = value_to_string(it.get("trackName"));
        let ms = it
          .get("trackTimeMillis")
          .and_then(Value::as_f64)
          .filter(|d| *d != 0.0)
          .unwrap_or(180_000.0);
        json!({
          "id": format!("it_{}", value_to_string(it.get("trackId"))),
          "title": title,
          "artist": art,
          "album": value_to_string(it.get("collectionName")),
          "duration": (ms / 1000.0).round() as i64,
          "thumbnail": cover,
          "cover": cover,
          "url": "",
          "searchQuery": format!("{art} - {title}").trim(),
          "platform": "ytmusic",
          "isExplicit": it.get("trackExplicitness").and_then(Value::as_str) == Some("explicit")
        })
      })
      .collect();
    return (tracks, true);
  }
  (Vec::new(), dz_reached || it_reached)
}

// YouTube Music search (WEB_REMIX, "Songs" filter). `use_fallback`: direct YouTube search if the query fails.
pub async fn ytmusic_search(
  core: &Core,
  query: &str,
  timeout_ms: u64,
  max_retries: u32,
  use_fallback: bool,
) -> Vec<Value> {
  let client = &core.net.http_client;
  let Some(json_val) =
    ytm_search_request(core, query, Some(YTM_SONGS_PARAMS), timeout_ms, max_retries).await
  else {
    if use_fallback {
      return direct_youtube_search(client, query, true, 40).await;
    }
    return Vec::new();
  };
  parse_ytm_songs(&json_val)
    .into_iter()
    .map(|s| {
      let id = value_to_string(s.get("id"));
      let artist = strip_youtube_topic(s.get("artist").and_then(Value::as_str).unwrap_or(""));
      let duration = s
        .get("duration")
        .and_then(Value::as_i64)
        .filter(|d| *d != 0)
        .unwrap_or(180);
      let thumbnail = s
        .get("thumbnail")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg"));
      json!({
        "id": id,
        "title": s.get("title").cloned().unwrap_or(Value::Null),
        "artist": artist,
        "album": s.get("album").cloned().unwrap_or(Value::Null),
        "duration": duration,
        "thumbnail": thumbnail,
        "url": format!("https://www.youtube.com/watch?v={id}"),
        "platform": "youtube",
        "isExplicit": is_truthy(s.get("isExplicit"))
      })
    })
    .collect()
}

// Returns the pool and "an HTTP response arrived at the last link" (false: empty pool because of the network).
async fn build_pool(core: &Core, platform: &str, q: &str) -> (Vec<Value>, bool) {
  let client = &core.net.http_client;
  let mut reached = true;
  let raw = match platform {
    "soundcloud" => {
      let (tracks, got) = soundcloud::fetch_sc_search_reached(core, q, 40).await;
      reached = got;
      tracks
    }
    "youtube" => direct_youtube_search(client, q, false, 40).await,
    _ => {
      let ytm = ytmusic_search(core, q, 10_000, 2, true).await;
      if ytm.is_empty() {
        direct_youtube_search(client, q, false, 40).await
      } else {
        ytm
      }
    }
  };
  let mut pool = clean_search_results(raw);
  if pool.is_empty() && platform != "soundcloud" {
    (pool, reached) = fetch_metadata_search_fallback_reached(core, q, 30).await;
  }
  (pool, reached)
}

pub async fn search(core: &Arc<Core>, params: Params) -> CoreResult {
  let query = &params.query;
  let q = query.get("q").map(|s| s.trim()).unwrap_or("");
  let platform = query
    .get("platform")
    .map(String::as_str)
    .filter(|s| !s.is_empty())
    .unwrap_or("ytmusic");
  let parse_num = |key: &str, default: usize| {
    query
      .get(key)
      .and_then(|v| v.trim().parse::<i64>().ok())
      .map(|n| n.max(0) as usize)
      .unwrap_or(default)
  };
  let limit = match parse_num("limit", 12) {
    0 => 12,
    n => n,
  };
  let offset = parse_num("offset", 0);

  if q.is_empty() {
    return json_response(
      200,
      &json!({ "success": true, "tracks": [], "hasMore": false }),
    );
  }

  let key = format!("pool:{platform}:{}", q.to_lowercase());
  let pool = match pool_get(core, &key) {
    Some(p) => p,
    None => {
      let (p, reached) = build_pool(core, platform, q).await;
      if p.is_empty() && !reached && offset == 0 {
        return json_response(
          200,
          &json!({ "success": false, "error": core.net.offline_error(), "offline": true }),
        );
      }
      if !p.is_empty() {
        pool_put(core, key, &p);
      }
      p
    }
  };

  let mut sliced: Vec<Value> = pool.iter().skip(offset).take(limit).cloned().collect();
  for t in &mut sliced {
    if t.get("isCached").is_none()
      && let Some(id) = t
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
      let cached = find_cached_file(id).is_some();
      if let Some(obj) = t.as_object_mut() {
        obj.insert("isCached".to_string(), Value::Bool(cached));
      }
    }
  }
  if offset == 0
    && let Some(first) = sliced.first()
    && let Some(url) = first
      .get("url")
      .and_then(Value::as_str)
      .filter(|u| !u.is_empty())
  {
    let id = value_to_string(first.get("id"));
    let plat = first
      .get("platform")
      .and_then(Value::as_str)
      .filter(|p| !p.is_empty())
      .unwrap_or("youtube");
    let quality = stream::last_quality(core).to_string();
    stream::spawn_prefetch(core, url.to_string(), id, plat.to_string(), quality);
  }
  json_response(
    200,
    &json!({ "success": true, "tracks": sliced, "hasMore": offset + limit < pool.len() }),
  )
}

/// Filters of `/api/ytm/search` with their `params`, read from a response of YouTube Music.
const YTM_FILTERS: [(&str, Option<&str>); 6] = [
  ("all", None),
  ("songs", Some("EgWKAQIIAWoSEAUQCRAEEAMQChAOEBAQFRAR")),
  ("videos", Some("EgWKAQIQAWoSEAUQCRAEEAMQChAOEBAQFRAR")),
  ("albums", Some("EgWKAQIYAWoSEAUQCRAEEAMQChAOEBAQFRAR")),
  ("artists", Some("EgWKAQIgAWoSEAUQCRAEEAMQChAOEBAQFRAR")),
  (
    "playlists",
    Some("EgeKAQQoAEABahIQBRAJEAQQAxAKEA4QEBAVEBE%3D"),
  ),
];

fn ytm_page(top: Value, items: Vec<Value>, continuation: Option<String>) -> Value {
  json!({ "success": true, "top": top, "items": items, "continuation": continuation })
}

/// YouTube videos in place of a first page of songs or videos that YouTube Music did not give.
async fn ytm_fallback(core: &Core, query: &str, filter: &str, failure: YtmFailure) -> Value {
  let mut offline = matches!(failure, YtmFailure::Offline);
  if matches!(filter, "all" | "songs" | "videos") {
    let is_music = filter != "videos";
    let (tracks, reached) =
      direct_youtube_search_reached(&core.net.http_client, query, is_music, 40).await;
    offline &= !reached;
    let mut tracks = clean_search_results(tracks);
    if !tracks.is_empty() {
      for track in &mut tracks {
        track["kind"] = json!("video");
        track["album"] = json!("");
      }
      let mut page = ytm_page(Value::Null, tracks, None);
      // No songs of YouTube Music follow these.
      page["fallback"] = json!(true);
      return page;
    }
  }
  if offline {
    json!({ "success": false, "error": core.net.offline_error(), "offline": true })
  } else {
    json!({ "success": false, "error": "YouTube Music search failed" })
  }
}

fn is_playable(item: &Value) -> bool {
  matches!(item["kind"].as_str(), Some("song" | "video"))
}

/// `/api/ytm/suggest?q=`: what YouTube Music offers while typing, without an account.
pub async fn ytm_suggest(core: &Core, params: Params) -> CoreResult {
  let typed: String = params
    .query
    .get("q")
    .map_or("", |q| q.trim())
    .chars()
    .take(MAX_SUGGEST_INPUT)
    .collect();
  let answer = |success: bool, suggestions: Vec<String>| {
    json_response(
      200,
      &json!({ "success": success, "suggestions": suggestions }),
    )
  };
  if typed.is_empty() {
    return answer(true, Vec::new());
  }
  let body = json!({ "context": client_context(), "input": typed });
  match ytm_post(core, YTM_SUGGEST_URL, &body, SUGGEST_TIMEOUT_MS, 0).await {
    Ok(doc) => answer(true, ytm_items::parse_suggestions(&doc, &typed)),
    Err(_) => answer(false, Vec::new()),
  }
}

pub async fn ytm_search(core: &Arc<Core>, params: Params) -> CoreResult {
  let get = |key: &str| params.query.get(key).map_or("", |s| s.trim());
  let refused = |error: &str| json_response(400, &json!({ "success": false, "error": error }));
  let wanted = Some(get("filter"))
    .filter(|f| !f.is_empty())
    .unwrap_or("all");
  let Some(&(filter, filter_params)) = YTM_FILTERS.iter().find(|(name, _)| *name == wanted) else {
    return refused("Unknown filter");
  };
  let token = get("continuation");
  if !token.is_empty() && !ytm_items::is_search_token(token) {
    return refused("Invalid continuation token");
  }
  let q = get("q");
  let first = token.is_empty();
  if first && q.is_empty() {
    return json_response(200, &ytm_page(Value::Null, Vec::new(), None));
  }

  let key = format!("ytm_search:{filter}:{}", q.to_lowercase());
  let cached = first.then(|| pool_get(core, &key)).flatten();
  let mut page = match cached.and_then(|mut pool| pool.pop()) {
    Some(page) => page,
    None => {
      let body = if first {
        ytm_search_body(q, filter_params)
      } else {
        next_continuation_body(token)
      };
      match ytm_post(core, YTM_SEARCH_URL, &body, 10_000, 0).await {
        Ok(doc) => {
          let found = ytm_items::parse_search(&doc);
          let kept = first && (found.top.is_some() || !found.items.is_empty());
          let page = ytm_page(
            found.top.map_or(Value::Null, |top| top.to_json()),
            found.items.iter().map(|item| item.to_json()).collect(),
            found.continuation,
          );
          if kept {
            pool_put(core, key, std::slice::from_ref(&page));
          }
          page
        }
        // A following page has no fallback.
        Err(failure) => ytm_fallback(core, q, if first { filter } else { "" }, failure).await,
      }
    }
  };

  // Not kept with the page: a download may finish meanwhile.
  let mark_cached = |item: &mut Value| {
    if is_playable(item) {
      let cached = item["id"]
        .as_str()
        .is_some_and(|id| find_cached_file(id).is_some());
      item["isCached"] = Value::Bool(cached);
    }
  };
  if let Some(top) = page.get_mut("top") {
    mark_cached(top);
  }
  if let Some(items) = page.get_mut("items").and_then(Value::as_array_mut) {
    items.iter_mut().for_each(mark_cached);
  }

  if first
    && let Some(track) = std::iter::once(&page["top"])
      .chain(page["items"].as_array().into_iter().flatten())
      .find(|item| is_playable(item))
    && let Some(url) = track["url"].as_str()
  {
    let id = value_to_string(track.get("id"));
    let quality = stream::last_quality(core).to_string();
    stream::spawn_prefetch(core, url.to_string(), id, "youtube".to_string(), quality);
  }
  json_response(200, &page)
}

pub const YTM_SONGS_PARAMS: &str = "EgWKAQIIAWoMEA4QChADEAQQCRAF";

pub const YTM_CLIENT_VERSION: &str = "1.20250101.01.00";

pub fn parse_ytm_songs(json_val: &Value) -> Vec<Value> {
  let mut out = Vec::new();
  let Some(tabs) = json_val
    .get("contents")
    .and_then(|c| c.get("tabbedSearchResultsRenderer"))
    .and_then(|t| t.get("tabs"))
    .and_then(Value::as_array)
  else {
    return out;
  };
  let Some(sections) = tabs
    .first()
    .and_then(|t| t.get("tabRenderer"))
    .and_then(|tr| tr.get("content"))
    .and_then(|c| c.get("sectionListRenderer"))
    .and_then(|s| s.get("contents"))
    .and_then(Value::as_array)
  else {
    return out;
  };

  static RE_DUR: OnceLock<Regex> = OnceLock::new();
  let re_dur = RE_DUR.get_or_init(|| Regex::new(r"^\d+(:\d{1,2}){1,2}$").expect("regex"));

  for section in sections {
    let mut items: Vec<&Value> = Vec::new();
    for shelf_key in [
      "musicShelfRenderer",
      "itemSectionRenderer",
      "musicCardShelfRenderer",
    ] {
      if let Some(arr) = section
        .get(shelf_key)
        .and_then(|s| s.get("contents"))
        .and_then(Value::as_array)
      {
        items.extend(arr.iter());
      }
    }

    for wrap in items {
      let Some(r) = wrap.get("musicResponsiveListItemRenderer") else {
        continue;
      };
      let video_id = r
        .get("playlistItemData")
        .and_then(|p| p.get("videoId"))
        .and_then(Value::as_str)
        .or_else(|| {
          r.get("overlay")
            .and_then(|o| o.get("musicItemThumbnailOverlayRenderer"))
            .and_then(|m| m.get("content"))
            .and_then(|c| c.get("musicPlayButtonRenderer"))
            .and_then(|b| b.get("playNavigationEndpoint"))
            .and_then(|p| p.get("watchEndpoint"))
            .and_then(|w| w.get("videoId"))
            .and_then(Value::as_str)
        })
        .unwrap_or("");
      if video_id.len() != 11
        || !video_id
          .chars()
          .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
      {
        continue;
      }

      let cols = r
        .get("flexColumns")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
      let runs_of = |idx: usize| -> Vec<&str> {
        cols
          .get(idx)
          .and_then(|c| c.get("musicResponsiveListItemFlexColumnRenderer"))
          .and_then(|f| f.get("text"))
          .and_then(|t| t.get("runs"))
          .and_then(Value::as_array)
          .map(|arr| {
            arr
              .iter()
              .filter_map(|x| x.get("text").and_then(Value::as_str))
              .collect()
          })
          .unwrap_or_default()
      };

      let title = runs_of(0).join("").trim().to_string();
      let mut segments: Vec<String> = Vec::new();
      let mut cur = String::new();
      for txt in runs_of(1) {
        if txt == " • " {
          segments.push(cur.trim().to_string());
          cur.clear();
        } else {
          cur.push_str(txt);
        }
      }
      segments.push(cur.trim().to_string());
      let mut clean: Vec<String> = segments
        .into_iter()
        .filter(|s| {
          !s.is_empty() && !s.eq_ignore_ascii_case("song") && !s.eq_ignore_ascii_case("video")
        })
        .collect();

      let mut duration: i64 = 0;
      if let Some(last) = clean.last()
        && re_dur.is_match(last.trim())
      {
        let parsed = parse_duration_seconds(last);
        if parsed > 0 {
          duration = parsed;
          clean.pop();
        }
      }

      let raw_artist = clean.first().map(String::as_str).unwrap_or("");
      let artist = strip_youtube_topic(raw_artist).trim().to_string();
      let album = clean.get(1).cloned().unwrap_or_default();

      let thumbs = r
        .get("thumbnail")
        .and_then(|t| t.get("musicThumbnailRenderer"))
        .and_then(|m| m.get("thumbnail"))
        .and_then(|t| t.get("thumbnails"))
        .and_then(Value::as_array);
      let raw_thumb = thumbs
        .and_then(|arr| arr.last())
        .and_then(|t| t.get("url"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("https://i.ytimg.com/vi/{video_id}/hqdefault.jpg"));
      let thumbnail = upgrade_thumbnail(&raw_thumb);

      let badge_explicit = has_explicit_badge(r.get("badges"));
      let is_exp = badge_explicit || is_text_explicit(&title) || is_text_explicit(&album);

      if title.is_empty() || (duration != 0 && duration < 30) {
        continue;
      }

      out.push(json!({
        "id": video_id,
        "title": title,
        "artist": if artist.is_empty() { "Unknown Artist".to_string() } else { artist },
        "album": album,
        "duration": duration,
        "thumbnail": thumbnail,
        "isExplicit": is_exp
      }));
    }
  }
  out
}

const YTM_SEARCH_URL: &str = "https://music.youtube.com/youtubei/v1/search?prettyPrint=false";
const YTM_BROWSE_URL: &str = "https://music.youtube.com/youtubei/v1/browse?prettyPrint=false";
const YTM_SUGGEST_URL: &str =
  "https://music.youtube.com/youtubei/v1/music/get_search_suggestions?prettyPrint=false";

/// Characters of the typed text sent for suggestions.
const MAX_SUGGEST_INPUT: usize = 100;
const SUGGEST_TIMEOUT_MS: u64 = 3_000;

/// Whole budget of a search, retries included.
const YTM_SEARCH_BUDGET: Duration = Duration::from_secs(8);

/// Cap on a `search` or `browse` response body, decompressed: a page of 100 tracks with their menus.
const MAX_RESPONSE_BYTES: u64 = 4 * 1024 * 1024;
/// Cap for the explore pages: 2.7 MB for the page of a mood.
const MAX_EXPLORE_BYTES: u64 = 12 * 1024 * 1024;

#[derive(Debug, Clone, Copy)]
pub(super) enum YtmFailure {
  /// An HTTP response arrived, none of them usable.
  Refused,
  Offline,
}

fn ytm_search_body(query: &str, params: Option<&str>) -> Value {
  let mut payload = json!({
    "context": client_context(),
    "query": query
  });
  if let Some(p) = params
    && let Some(obj) = payload.as_object_mut()
  {
    obj.insert("params".to_string(), Value::String(p.to_string()));
  }
  payload
}

/// A search of one kind, among [`YTM_FILTERS`].
pub(super) async fn ytm_filtered_search(
  core: &Core,
  query: &str,
  filter: &str,
) -> Result<Value, YtmFailure> {
  let params = YTM_FILTERS
    .iter()
    .find(|(name, _)| *name == filter)
    .and_then(|(_, params)| *params);
  let payload = ytm_search_body(query, params);
  ytm_post(core, YTM_SEARCH_URL, &payload, 10_000, 0).await
}

pub async fn ytm_search_request(
  core: &Core,
  query: &str,
  params: Option<&str>,
  timeout_ms: u64,
  max_retries: u32,
) -> Option<Value> {
  let payload = ytm_search_body(query, params);
  ytm_post(core, YTM_SEARCH_URL, &payload, timeout_ms, max_retries)
    .await
    .ok()
}

/// The page of an artist, an album or a playlist.
pub(super) async fn ytm_browse_request(
  core: &Core,
  id: &str,
  params: Option<&str>,
) -> Result<Value, YtmFailure> {
  let mut payload = json!({ "context": client_context(), "browseId": id });
  if let Some(params) = params {
    payload["params"] = Value::from(params);
  }
  ytm_post(core, YTM_BROWSE_URL, &payload, 10_000, 0).await
}

/// The tracks that follow those of a `browse` page.
pub(super) async fn ytm_browse_more(core: &Core, token: &str) -> Result<Value, YtmFailure> {
  ytm_post(
    core,
    YTM_BROWSE_URL,
    &next_continuation_body(token),
    10_000,
    0,
  )
  .await
}

/// A `browse` of the explore pages, whose responses are bigger.
pub(super) async fn ytm_explore_request(core: &Core, payload: &Value) -> Result<Value, YtmFailure> {
  ytm_post_within(core, YTM_BROWSE_URL, payload, 10_000, 0, MAX_EXPLORE_BYTES).await
}

pub(super) async fn ytm_post(
  core: &Core,
  url: &str,
  payload: &Value,
  timeout_ms: u64,
  max_retries: u32,
) -> Result<Value, YtmFailure> {
  ytm_post_within(
    core,
    url,
    payload,
    timeout_ms,
    max_retries,
    MAX_RESPONSE_BYTES,
  )
  .await
}

// YouTube refuses per address family: on 403 or 429, one retry from the other one, proxy still in the way.
async fn ytm_post_within(
  core: &Core,
  url: &str,
  payload: &Value,
  timeout_ms: u64,
  max_retries: u32,
  limit: u64,
) -> Result<Value, YtmFailure> {
  let search = &core.net.yt_search;
  let reached = AtomicBool::new(false);
  let work = async {
    for _ in 0..=max_retries {
      let answered = search.answered();
      let client = answered.map_or(&core.net.http_client, |family| search.get(family));
      let Ok(resp) = send_ytm(client, url, payload, timeout_ms, limit).await else {
        // The network may have changed: back to either family.
        search.set_answered(None);
        continue;
      };
      reached.store(true, Ordering::Relaxed);
      if matches!(resp.status().as_u16(), 403 | 429) {
        let other = resp
          .remote_addr()
          .map(|addr| Family::of(addr.ip()))
          .or(answered)
          .map_or(Family::V4, Family::other);
        let retry = send_ytm(search.get(other), url, payload, timeout_ms, limit)
          .await
          .ok()?;
        let value = ytm_json(retry, limit).await?;
        search.set_answered(Some(other));
        return Some(value);
      }
      if let Some(value) = ytm_json(resp, limit).await {
        return Some(value);
      }
    }
    None
  };
  tokio::time::timeout(YTM_SEARCH_BUDGET, work)
    .await
    .ok()
    .flatten()
    .ok_or_else(|| {
      if reached.load(Ordering::Relaxed) {
        YtmFailure::Refused
      } else {
        YtmFailure::Offline
      }
    })
}

async fn send_ytm(
  client: &Http,
  url: &str,
  payload: &Value,
  timeout_ms: u64,
  limit: u64,
) -> Result<net::Response, net::Error> {
  client
    .post(url)
    .header(header::CONTENT_TYPE, "application/json")
    .header(header::ACCEPT_ENCODING, "gzip")
    .header(header::ORIGIN, "https://music.youtube.com")
    .header(header::REFERER, "https://music.youtube.com/")
    .header(
      header::USER_AGENT,
      "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0 Safari/537.36",
    )
    .timeout(Duration::from_millis(timeout_ms))
    .max_bytes(limit)
    .json(payload)
    .send()
    .await
}

async fn ytm_json(resp: net::Response, limit: u64) -> Option<Value> {
  if !resp.status().is_success() {
    return None;
  }
  let gzipped = resp
    .headers()
    .get(header::CONTENT_ENCODING)
    .is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"gzip"));
  let body = resp.bytes().await.ok()?;
  if gzipped {
    serde_json::from_slice(&gunzip(&body, limit)?).ok()
  } else {
    serde_json::from_slice(&body).ok()
  }
}

pub async fn direct_youtube_search(
  client: &Http,
  query: &str,
  is_music: bool,
  limit: usize,
) -> Vec<Value> {
  direct_youtube_search_reached(client, query, is_music, limit)
    .await
    .0
}

// Like `direct_youtube_search`, plus "an HTTP response arrived" (false = transport failure).
async fn direct_youtube_search_reached(
  client: &Http,
  query: &str,
  is_music: bool,
  limit: usize,
) -> (Vec<Value>, bool) {
  let payload = json!({
    "context": {
      "client": {
        "clientName": "WEB",
        "clientVersion": "2.20250101.00.00",
        "hl": "en",
        "gl": "US"
      }
    },
    "query": query
  });

  let Ok(resp) = client
    .post("https://www.youtube.com/youtubei/v1/search?prettyPrint=false")
    .header(header::CONTENT_TYPE, "application/json")
    .header(
      header::USER_AGENT,
      "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36",
    )
    .timeout(Duration::from_millis(8000))
    .json(&payload)
    .send()
    .await
  else {
    return (Vec::new(), false);
  };
  let Ok(json_val) = resp.json::<Value>().await else {
    return (Vec::new(), true);
  };

  let contents = json_val
    .get("contents")
    .and_then(|c| {
      c.get("twoColumnSearchResultsRenderer")
        .and_then(|t| t.get("primaryContents"))
        .and_then(|p| p.get("sectionListRenderer"))
        .and_then(|s| s.get("contents"))
        .or_else(|| c.get("sectionListRenderer").and_then(|s| s.get("contents")))
    })
    .and_then(Value::as_array);
  let Some(sections) = contents else {
    return (Vec::new(), true);
  };

  let mut tracks = Vec::new();
  'search_loop: for section in sections {
    let Some(items) = section
      .get("itemSectionRenderer")
      .and_then(|i| i.get("contents"))
      .and_then(Value::as_array)
    else {
      continue;
    };
    for item in items {
      if tracks.len() >= limit {
        break 'search_loop;
      }
      let Some(v) = item.get("videoRenderer") else {
        continue;
      };
      let Some(vid_id) = v
        .get("videoId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
      else {
        continue;
      };
      let title = v
        .get("title")
        .and_then(|t| t.get("runs"))
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|r| r.get("text"))
        .and_then(Value::as_str)
        .unwrap_or("untitled");
      let raw_artist = v
        .get("ownerText")
        .and_then(|o| o.get("runs"))
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|r| r.get("text"))
        .and_then(Value::as_str)
        .unwrap_or("Unknown Artist");
      let artist = strip_youtube_topic(raw_artist);
      let dur_str = v
        .get("lengthText")
        .and_then(|l| l.get("simpleText"))
        .and_then(Value::as_str)
        .unwrap_or("0:00");
      let dur_sec = parse_duration_seconds(dur_str);
      let thumbnail = v
        .get("thumbnail")
        .and_then(|t| t.get("thumbnails"))
        .and_then(Value::as_array)
        .and_then(|arr| arr.last())
        .and_then(|t| t.get("url"))
        .and_then(Value::as_str)
        .unwrap_or("");

      if is_music && is_spam_or_unofficial(title, dur_sec, &artist) {
        continue;
      }

      let is_cached = find_cached_file(vid_id).is_some();
      let badge_exp = v
        .get("badges")
        .and_then(Value::as_array)
        .map(|arr| {
          arr.iter().any(|b| {
            let Some(mb) = b.get("metadataBadgeRenderer") else {
              return false;
            };
            let lbl = mb
              .get("label")
              .and_then(Value::as_str)
              .unwrap_or("")
              .to_lowercase();
            let style = mb
              .get("style")
              .and_then(Value::as_str)
              .unwrap_or("")
              .to_lowercase();
            let acc = mb
              .get("accessibilityData")
              .and_then(|a| a.get("label"))
              .and_then(Value::as_str)
              .unwrap_or("")
              .to_lowercase();
            lbl.contains("explicit")
              || lbl.contains("18+")
              || style.contains("explicit")
              || acc.contains("explicit")
          })
        })
        .unwrap_or(false);
      let is_exp = badge_exp || is_text_explicit(title);

      tracks.push(json!({
        "id": vid_id,
        "title": title,
        "artist": artist,
        "duration": dur_sec,
        "thumbnail": thumbnail,
        "url": format!("https://www.youtube.com/watch?v={vid_id}"),
        "platform": "youtube",
        "isCached": is_cached,
        "isExplicit": is_exp
      }));
    }
  }
  (tracks, true)
}
