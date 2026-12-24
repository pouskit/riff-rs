//! Discovery: trends and recommendations.

use crate::core::{Core, MAX_BODY_BYTES};
use crate::models::normalize_track_obj;
use crate::radio::{RADIO_DEADLINE, seed_radio};
use crate::reply::{CoreResult, Params, json_response};
use crate::services::search::{
  YTM_SONGS_PARAMS, direct_youtube_search, parse_ytm_songs, ytm_search_request,
};
use crate::services::ytm_radio::is_video_id;
use crate::util::{
  base_title, collapse_alnum_spaces, encode_uri_component, get_track_normalized_key, http_get_json,
  is_spam_or_unofficial, is_truthy, now_millis, random_cand_id, random_f64, shuffle_slice,
  strip_youtube_topic, value_to_string,
};
use futures_util::future::BoxFuture;
use futures_util::{FutureExt, StreamExt, stream};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

pub fn resolve_candidate_obj(c: &Value) -> Option<Value> {
  let obj = c.as_object()?;
  let mut clean = Map::new();
  for (k, v) in obj {
    if matches!(
      k.as_str(),
      "match" | "source" | "seedWeight" | "playable" | "key" | "normArtist" | "isTop" | "rankScore"
    ) {
      continue;
    }
    clean.insert(k.clone(), v.clone());
  }
  let artist = clean.get("artist").and_then(Value::as_str).unwrap_or("");
  let title = clean.get("title").and_then(Value::as_str).unwrap_or("");
  let search_query = format!("{artist} - {title}").trim().to_string();

  let id = clean
    .get("id")
    .and_then(Value::as_str)
    .filter(|s| !s.is_empty())
    .map(str::to_string)
    .unwrap_or_else(random_cand_id);
  let platform_val = clean
    .get("platform")
    .and_then(Value::as_str)
    .filter(|s| !s.is_empty())
    .unwrap_or("youtube")
    .to_string();

  clean.insert("id".to_string(), Value::String(id));
  clean.insert("platform".to_string(), Value::String(platform_val));
  clean.insert("searchQuery".to_string(), Value::String(search_query));
  Some(Value::Object(clean))
}

pub fn normalize_artist_name(name: &str) -> String {
  static RE_WORDS: OnceLock<Regex> = OnceLock::new();
  let re = RE_WORDS
    .get_or_init(|| Regex::new(r"(?i)\b(official|vevo|records|topic)\b").expect("valid regex"));
  let stripped = re.replace_all(name, "");
  let cleaned: String = stripped
    .chars()
    .map(|c| {
      if c.is_alphanumeric() || c == '_' || c.is_whitespace() || c == '&' || c == '-' {
        c
      } else {
        ' '
      }
    })
    .collect();
  cleaned
    .split_whitespace()
    .collect::<Vec<_>>()
    .join(" ")
    .to_lowercase()
}

/// Work key: normalized artist and base title. Versions of a track (radio edit, live, remaster) by the same
/// artist share this key, unlike [`get_track_normalized_key`].
pub fn base_track_key(artist: &str, title: &str) -> String {
  format!(
    "{}::{}",
    normalize_artist_name(&strip_youtube_topic(artist)),
    base_title(title)
  )
}

/// Words of a text in lower case, between spaces: whole words are searched with `contains`.
fn spaced_words(text: &str) -> String {
  format!(" {} ", collapse_alnum_spaces(&text.to_lowercase()))
}

/// What the liked tracks rule out of the recommendations: themselves, their versions and their covers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LikedWorks {
  /// [`base_track_key`] of each liked track.
  works: HashSet<String>,
  /// Base titles of two words at least: a shorter one ("Home") has too many namesakes to block them all.
  titles: HashSet<String>,
  /// Base title and one artist, as [`spaced_words`], searched together in the title of a candidate.
  credits: Vec<(String, String)>,
}

impl LikedWorks {
  /// `liked`: artist and title of each liked track.
  pub fn new<'a>(liked: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
    let mut out = Self::default();
    for (artist, title) in liked {
      if base_title(title).is_empty() {
        continue;
      }
      out.works.insert(base_track_key(artist, title));
      let artist = strip_youtube_topic(artist);
      // A video titled "Artist - Title": the work is the title.
      let title = title
        .split_once(" - ")
        .filter(|(head, _)| normalize_artist_name(head) == normalize_artist_name(&artist))
        .map_or(title, |(_, rest)| rest);
      let base = base_title(title);
      out.works.insert(base_track_key(&artist, title));
      if base.contains(' ') {
        out.titles.insert(base.clone());
      }
      for part in artist_parts(&artist) {
        let part = spaced_words(&normalize_artist_name(&part));
        if !part.trim().is_empty() {
          out.credits.push((format!(" {base} "), part));
        }
      }
    }
    out
  }

  /// The candidate is a liked work, one of its versions, or a cover of it by someone else.
  #[must_use]
  pub fn covers(&self, artist: &str, title: &str) -> bool {
    if self.works.contains(&base_track_key(artist, title))
      || self.titles.contains(&base_title(title))
    {
      return true;
    }
    let words = spaced_words(title);
    self
      .credits
      .iter()
      .any(|(title, artist)| words.contains(title) && words.contains(artist))
  }
}

/// Profile artist (normalized `topArtists`), compared as in [`rank_candidates`].
fn is_top_artist(artist: &str, top: &[String]) -> bool {
  let name = normalize_artist_name(&strip_youtube_topic(artist));
  !name.is_empty()
    && top
      .iter()
      .any(|a| !a.is_empty() && (*a == name || name.contains(a.as_str()) || a.contains(&name)))
}

/// Runs at most `parallel` futures at a time and yields their results in order. They are boxed before the stream:
/// a closure over borrowed items inside it is not `Send` for the calling crate.
fn in_order<'a, T: Send + 'a>(
  futures: Vec<BoxFuture<'a, T>>,
  parallel: usize,
) -> impl StreamExt<Item = T> + Send + Unpin + 'a {
  stream::iter(futures).buffered(parallel)
}

/// Candidates matched on YouTube Music beyond `limit` before giving up.
const MAX_EXTRA_LOOKUPS: usize = 8;
/// Candidates matched on YouTube Music at the same time.
const PARALLEL_LOOKUPS: usize = 4;
/// Lookups in a row without any answer before YouTube Music counts as unreachable.
const MAX_DEAD_LOOKUPS: usize = 4;

/// Artist names that contain a separator without being several artists.
pub const MULTI_ARTIST_EXCEPTIONS: [&str; 26] = [
  "simon & garfunkel",
  "hall & oates",
  "brooks & dunn",
  "tegan and sara",
  "earth, wind & fire",
  "crosby, stills & nash",
  "crosby, stills, nash & young",
  "mumford & sons",
  "florence + the machine",
  "florence & the machine",
  "belle & sebastian",
  "belle and sebastian",
  "emerson, lake & palmer",
  "kc & the sunshine band",
  "kool & the gang",
  "sly & the family stone",
  "echo & the bunnymen",
  "coheed and cambria",
  "angus & julia stone",
  "above & beyond",
  "chase & status",
  "gnarls barkley",
  "twenty one pilots",
  "ac/dc",
  "t.a.t.u.",
  "tyler, the creator",
];

/// Artists of a multi-artist track (`autoplayArtistList`), an exception name staying whole.
#[must_use]
pub fn artist_parts(artist: &str) -> Vec<String> {
  static RE_SEPARATOR: OnceLock<Regex> = OnceLock::new();
  let text = artist.trim();
  if MULTI_ARTIST_EXCEPTIONS.contains(&text.to_lowercase().as_str()) {
    return vec![text.to_string()];
  }
  RE_SEPARATOR
    .get_or_init(|| Regex::new(r"(?i),|&| feat\.? | ft\.? | x ").expect("valid regex"))
    .split(text)
    .map(str::trim)
    .filter(|part| !part.is_empty())
    .map(str::to_string)
    .collect()
}

/// The artist, or one of the track artists, is in the set to avoid (names already normalized).
fn is_artist_avoided(artist: &str, avoid_artists: &HashSet<String>) -> bool {
  if avoid_artists.is_empty() {
    return false;
  }
  avoid_artists.contains(&normalize_artist_name(artist))
    || artist_parts(artist)
      .iter()
      .any(|part| avoid_artists.contains(&normalize_artist_name(part)))
}

/// A raw result the user blocked or rejected: key, identifier or artist.
pub(crate) fn is_candidate_avoided(
  track: &Value,
  avoid_keys: &HashSet<String>,
  avoid_artists: &HashSet<String>,
) -> bool {
  let artist = strip_youtube_topic(track.get("artist").and_then(Value::as_str).unwrap_or(""));
  let artist = artist.as_str();
  let title = track.get("title").and_then(Value::as_str).unwrap_or("");
  let id = track.get("id").and_then(Value::as_str).unwrap_or("");
  avoid_keys.contains(&get_track_normalized_key(artist, title))
    || (!id.is_empty() && avoid_keys.contains(id))
    || is_artist_avoided(artist, avoid_artists)
}

pub async fn search_ytm_tracks(core: &Core, query: &str, limit: usize) -> Vec<Value> {
  try_search_ytm_tracks(core, query, limit)
    .await
    .unwrap_or_default()
}

/// YouTube Music did not answer, nor did the YouTube search behind it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct YtmUnreachable;

async fn try_search_ytm_tracks(
  core: &Core,
  query: &str,
  limit: usize,
) -> Result<Vec<Value>, YtmUnreachable> {
  let cache_key = format!("ytm_vibe:{limit}:{}", query.trim().to_lowercase());
  let now = now_millis();
  if let Ok(mut guard) = core.caches.search_cache.lock()
    && let Some(pos) = guard.iter().position(|(k, _)| k == &cache_key)
  {
    let (_, (expires, ref tracks)) = guard[pos];
    if now < expires {
      return Ok(tracks.clone());
    }
    guard.remove(pos);
  }

  let answer = ytm_search_request(core, query, Some(YTM_SONGS_PARAMS), 10_000, 1).await;
  let reachable = answer.is_some();
  if let Some(json_val) = answer {
    let songs = parse_ytm_songs(&json_val);
    let tracks: Vec<Value> = songs
      .into_iter()
      .take(limit)
      .map(|s| {
        let id = s.get("id").and_then(Value::as_str).unwrap_or("");
        let title = s.get("title").and_then(Value::as_str).unwrap_or("");
        let artist = s.get("artist").and_then(Value::as_str).unwrap_or("");
        let duration = s
          .get("duration")
          .and_then(Value::as_i64)
          .filter(|&d| d > 0)
          .unwrap_or(180);
        let thumbnail = s
          .get("thumbnail")
          .and_then(Value::as_str)
          .filter(|t| !t.is_empty())
          .map(str::to_string)
          .unwrap_or_else(|| format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg"));
        let is_exp = is_truthy(s.get("isExplicit"));
        json!({
          "id": id,
          "title": title,
          "artist": artist,
          "duration": duration,
          "thumbnail": thumbnail,
          "url": format!("https://www.youtube.com/watch?v={id}"),
          "platform": "youtube",
          "isExplicit": is_exp
        })
      })
      .collect();
    if !tracks.is_empty() {
      if let Ok(mut guard) = core.caches.search_cache.lock() {
        if guard.len() >= 35 {
          guard.remove(0);
        }
        guard.push((cache_key, (now_millis() + 300_000, tracks.clone())));
      }
      return Ok(tracks);
    }
  }

  let mut dy = direct_youtube_search(&core.net.http_client, query, true, limit).await;
  if dy.is_empty() && !reachable {
    return Err(YtmUnreachable);
  }
  dy.truncate(limit);
  Ok(dy)
}

/// A search result is the wanted song: same work key (artist and base title), and durations within
/// 15 s of each other when both are known.
#[must_use]
pub fn is_same_song(artist: &str, title: &str, duration: i64, found: &Value) -> bool {
  let found_artist = found.get("artist").and_then(Value::as_str).unwrap_or("");
  let found_title = found.get("title").and_then(Value::as_str).unwrap_or("");
  if base_track_key(artist, title) != base_track_key(found_artist, found_title) {
    return false;
  }
  let found_duration = found.get("duration").and_then(Value::as_i64).unwrap_or(0);
  duration <= 0 || found_duration <= 0 || (duration - found_duration).abs() <= 15
}

/// The YouTube Music result for "{artist} {title}" that is the same song, if any.
///
/// # Errors
/// [`YtmUnreachable`] if no search answered: the song may exist.
pub async fn find_song_on_ytm(
  core: &Core,
  artist: &str,
  title: &str,
  duration: i64,
  limit: usize,
) -> Result<Option<Value>, YtmUnreachable> {
  let artist = artist.trim();
  let title = title.trim();
  if artist.is_empty() || title.is_empty() {
    return Ok(None);
  }
  let found = try_search_ytm_tracks(core, &format!("{artist} {title}"), limit).await?;
  Ok(
    found
      .into_iter()
      .find(|found| is_same_song(artist, title, duration, found)),
  )
}

/// Candidate with a YouTube id: itself, or a Deezer candidate completed from its YouTube Music match.
/// `Ok(None)` if the song is not on YouTube Music.
async fn make_playable(core: &Core, cand: &Value) -> Result<Option<Value>, YtmUnreachable> {
  if cand
    .get("id")
    .and_then(Value::as_str)
    .is_some_and(|id| !id.is_empty())
  {
    return Ok(Some(cand.clone()));
  }
  let artist = cand.get("artist").and_then(Value::as_str).unwrap_or("");
  let title = cand.get("title").and_then(Value::as_str).unwrap_or("");
  let Some(found) = find_song_on_ytm(core, artist, title, 0, 3).await? else {
    return Ok(None);
  };
  let mut playable = cand.clone();
  let Some(obj) = playable.as_object_mut() else {
    return Ok(None);
  };
  for key in [
    "id",
    "thumbnail",
    "duration",
    "url",
    "platform",
    "isExplicit",
  ] {
    if let Some(value) = found.get(key) {
      obj.insert(key.to_string(), value.clone());
    }
  }
  Ok(Some(playable))
}

pub fn has_cyrillic(s: &str) -> bool {
  s.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c))
}

pub fn pick_weighted_seeds(seeds: &[Value], count: usize) -> Vec<Value> {
  let mut pool: Vec<Value> = seeds.to_vec();
  let mut picked: Vec<Value> = Vec::new();
  while picked.len() < count && !pool.is_empty() {
    let total_weight: f64 = pool
      .iter()
      .map(|s| {
        s.get("weight")
          .and_then(Value::as_f64)
          .filter(|&w| w.is_finite() && w != 0.0)
          .unwrap_or(1.0)
      })
      .sum();
    let mut r = random_f64() * total_weight;
    let mut selected_idx = 0;
    for (i, item) in pool.iter().enumerate() {
      let w = item
        .get("weight")
        .and_then(Value::as_f64)
        .filter(|&w| w.is_finite() && w != 0.0)
        .unwrap_or(1.0);
      r -= w;
      if r <= 0.0 {
        selected_idx = i;
        break;
      }
    }
    picked.push(pool.remove(selected_idx));
  }
  picked
}

/// Id of the first result of a Deezer search. `None`: no answer (network, or quota, which comes with the status 200);
/// `Some(None)`: no such artist.
#[expect(clippy::option_option, reason = "no answer is not an empty answer")]
fn first_result_id(data: Option<&Value>) -> Option<Option<String>> {
  let results = data?.get("data")?.as_array()?;
  Some(
    results
      .first()
      .and_then(|first| first.get("id"))
      .map(|id| value_to_string(Some(id)))
      .filter(|id| !id.is_empty()),
  )
}

pub async fn dz_artist_id(core: &Core, name: &str) -> Option<String> {
  let clean = normalize_artist_name(name);
  if clean.is_empty() {
    return None;
  }
  let now = now_millis();
  if let Ok(guard) = core.caches.dz_artist_id_cache.lock()
    && let Some((expires, id_opt)) = guard.get(&clean)
    && now < *expires
  {
    return id_opt.clone();
  }

  let url = format!(
    "https://api.deezer.com/search/artist?q={}&limit=1",
    encode_uri_component(name.trim())
  );
  let data = http_get_json(&core.net.http_client, &url, 6000, "Riff").await;
  let found = first_result_id(data.as_ref());
  let answered = found.is_some();
  let id = found.flatten();

  if answered && let Ok(mut guard) = core.caches.dz_artist_id_cache.lock() {
    guard.insert(clean, (now_millis() + 24 * 3600 * 1000, id.clone()));
  }
  id
}

pub async fn dz_related_tracks(core: &Core, artist: &str) -> Vec<Value> {
  let Some(id) = dz_artist_id(core, artist).await else {
    return Vec::new();
  };
  dz_related_tracks_of(core, &id).await
}

/// Related-artist candidates of a Deezer artist: the `top` requests run three at a time.
pub async fn dz_related_tracks_of(core: &Core, id: &str) -> Vec<Value> {
  let rel_url = format!(
    "https://api.deezer.com/artist/{}/related?limit=25",
    encode_uri_component(id)
  );
  let Some(rel_data) = http_get_json(&core.net.http_client, &rel_url, 6000, "Riff").await else {
    return Vec::new();
  };
  let mut related_list = rel_data
    .get("data")
    .and_then(Value::as_array)
    .cloned()
    .unwrap_or_default();
  shuffle_slice(&mut related_list);
  related_list.truncate(6);
  if related_list.is_empty() {
    return Vec::new();
  }

  let requests = related_list
    .iter()
    .map(|rel_artist| {
      async move {
        let rel_id = value_to_string(rel_artist.get("id"));
        if rel_id.is_empty() {
          return Vec::new();
        }
        let top_url = format!(
          "https://api.deezer.com/artist/{}/top?limit=15",
          encode_uri_component(&rel_id)
        );
        let Some(top_data) = http_get_json(&core.net.http_client, &top_url, 6000, "Riff").await
        else {
          return Vec::new();
        };
        let mut top_tracks = top_data
          .get("data")
          .and_then(Value::as_array)
          .cloned()
          .unwrap_or_default();
        shuffle_slice(&mut top_tracks);
        top_tracks.truncate(4);
        top_tracks
      }
      .boxed()
    })
    .collect();
  let tops: Vec<Vec<Value>> = in_order(requests, 3).collect().await;

  let mut out = Vec::new();
  for (related_index, top_tracks) in tops.into_iter().enumerate() {
    let match_val = 1.0 - ((related_index as f64) / 12.0) * 0.6;
    let rel_name = related_list
      .get(related_index)
      .and_then(|rel| rel.get("name"))
      .and_then(Value::as_str)
      .unwrap_or("unknown artist");
    for item in top_tracks {
      let item_artist = item
        .get("artist")
        .and_then(|a| a.get("name"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(rel_name);
      let item_title = item
        .get("title")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("untitled");
      out.push(json!({
        "artist": item_artist,
        "title": item_title,
        "match": match_val,
        "source": "deezer"
      }));
    }
  }
  out
}

pub async fn dz_radio_tracks(core: &Core, artist: &str) -> Vec<Value> {
  let Some(id) = dz_artist_id(core, artist).await else {
    return Vec::new();
  };
  dz_radio_tracks_of(core, &id).await
}

/// Radio candidates of a Deezer artist.
pub async fn dz_radio_tracks_of(core: &Core, id: &str) -> Vec<Value> {
  let rad_url = format!(
    "https://api.deezer.com/artist/{}/radio?limit=40",
    encode_uri_component(id)
  );
  let Some(rad_data) = http_get_json(&core.net.http_client, &rad_url, 6000, "Riff").await else {
    return Vec::new();
  };
  let mut items = rad_data
    .get("data")
    .and_then(Value::as_array)
    .cloned()
    .unwrap_or_default();
  shuffle_slice(&mut items);
  items.truncate(25);
  items
    .into_iter()
    .map(|item| {
      let a = item
        .get("artist")
        .and_then(|ar| ar.get("name"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown artist");
      let t = item
        .get("title")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("untitled");
      json!({
        "artist": a,
        "title": t,
        "match": 0.7,
        "source": "deezer"
      })
    })
    .collect()
}

pub async fn yt_mix_tracks(core: &Core, seed: &Value) -> Vec<Value> {
  let raw_artist = seed.get("artist").and_then(Value::as_str).unwrap_or("");
  let raw_title = seed.get("title").and_then(Value::as_str).unwrap_or("");
  if raw_artist.is_empty() && raw_title.is_empty() {
    return Vec::new();
  }
  let clean_artist = strip_youtube_topic(raw_artist).trim().to_string();
  let clean_title = raw_title.trim().to_string();
  let cache_key = format!("{clean_artist}::{clean_title}").to_lowercase();
  if cache_key.is_empty() || cache_key == "::" {
    return Vec::new();
  }

  let now = now_millis();
  if let Ok(guard) = core.caches.yt_mix_cache.lock()
    && let Some((expires, tracks)) = guard.get(&cache_key)
    && now < *expires
  {
    return tracks.clone();
  }

  let q = if !clean_artist.is_empty() {
    format!("{clean_artist} {clean_title} mix")
  } else {
    clean_title.clone()
  };
  let seed_id = seed.get("id").and_then(Value::as_str).unwrap_or("");
  // The search "artist title mix" mostly returns the track itself: versions, covers, karaoke.
  let seed_base = base_title(&clean_title);
  let seed_prefix = format!("{seed_base} ");
  // An unreachable service is not an empty mix: nothing is cached.
  let Ok(songs) = try_search_ytm_tracks(core, &q, 14).await else {
    return Vec::new();
  };
  let mut results = Vec::new();
  for (index, entry) in songs.iter().enumerate() {
    let entry_id = entry.get("id").and_then(Value::as_str).unwrap_or("");
    if entry_id.is_empty() || entry_id == seed_id {
      continue;
    }
    let duration = entry.get("duration").and_then(Value::as_i64).unwrap_or(0);
    if duration > 480 {
      continue;
    }
    let artist = strip_youtube_topic(
      entry
        .get("artist")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown artist"),
    );
    let title = entry
      .get("title")
      .and_then(Value::as_str)
      .filter(|s| !s.is_empty())
      .unwrap_or("untitled");
    if is_spam_or_unofficial(title, duration, &artist) {
      continue;
    }
    let base = base_title(title);
    if !seed_base.is_empty() && (base == seed_base || base.starts_with(&seed_prefix)) {
      continue;
    }
    let thumbnail = entry.get("thumbnail").and_then(Value::as_str).unwrap_or("");
    let match_val = 1.0 - ((index as f64) / 20.0) * 0.5;
    results.push(json!({
      "id": entry_id,
      "title": title,
      "artist": artist,
      "duration": duration,
      "thumbnail": thumbnail,
      "url": format!("https://www.youtube.com/watch?v={entry_id}"),
      "platform": "youtube",
      "isCached": false,
      "match": match_val,
      "source": "ytmix",
      "playable": true
    }));
  }

  if let Ok(mut guard) = core.caches.yt_mix_cache.lock() {
    guard.insert(cache_key, (now_millis() + 30 * 60 * 1000, results.clone()));
  }
  results
}

pub async fn gather_candidates(core: &Core, seeds: &[Value]) -> Vec<Value> {
  // Two seeds at a time: each one fires up to four requests. The results keep the seed order.
  let requests = seeds
    .iter()
    .take(4)
    .map(|seed| seed_candidates(core, seed).boxed())
    .collect();
  in_order(requests, 2).concat().await
}

/// Candidates of one seed: YouTube Music mix, Deezer related artists and Deezer radio.
async fn seed_candidates(core: &Core, seed: &Value) -> Vec<Value> {
  let weight = seed
    .get("weight")
    .and_then(Value::as_f64)
    .filter(|&w| w.is_finite() && w != 0.0)
    .unwrap_or(1.0);
  let artist = seed.get("artist").and_then(Value::as_str).unwrap_or("");
  // The Deezer artist is resolved once, then shared by the related and radio requests.
  let deezer = async {
    match dz_artist_id(core, artist).await {
      Some(id) => tokio::join!(
        dz_related_tracks_of(core, &id),
        dz_radio_tracks_of(core, &id)
      ),
      None => (Vec::new(), Vec::new()),
    }
  };
  let (ytmix, (dz_rel, dz_rad)) = tokio::join!(yt_mix_tracks(core, seed), deezer);
  let mut out = Vec::new();
  for mut t in ytmix {
    if let Some(obj) = t.as_object_mut() {
      let m = obj.get("match").and_then(Value::as_f64).unwrap_or(0.7);
      obj.insert("match".to_string(), json!(m * 1.3));
      obj.insert("seedWeight".to_string(), json!(weight));
    }
    out.push(t);
  }
  for mut t in dz_rel.into_iter().chain(dz_rad) {
    if let Some(obj) = t.as_object_mut() {
      obj.insert("seedWeight".to_string(), json!(weight));
    }
    out.push(t);
  }
  out
}

pub fn rank_candidates(
  core: &Core,
  cands: &[Value],
  profile: &Value,
  heard_keys: &HashSet<String>,
  avoid_keys: &HashSet<String>,
  avoid_artists: &HashSet<String>,
  limit: usize,
) -> Vec<Value> {
  struct GroupedCand {
    key: String,
    title: String,
    norm_artist: String,
    score_sum: f64,
    best_cand: Value,
  }

  let mut grouped: Vec<GroupedCand> = Vec::new();
  let mut key_to_idx: HashMap<String, usize> = HashMap::new();

  for raw_c in cands {
    let mut c = raw_c.clone();
    let plat = c.get("platform").and_then(Value::as_str).unwrap_or("");
    let src = c.get("source").and_then(Value::as_str).unwrap_or("");
    if plat == "youtube" || src == "ytmix" || plat.is_empty() {
      let stripped = strip_youtube_topic(c.get("artist").and_then(Value::as_str).unwrap_or(""));
      if let Some(obj) = c.as_object_mut() {
        obj.insert("artist".to_string(), Value::String(stripped));
      }
    }
    let artist = c.get("artist").and_then(Value::as_str).unwrap_or("");
    let title = c.get("title").and_then(Value::as_str).unwrap_or("");
    let key = get_track_normalized_key(artist, title);
    if key.is_empty() {
      continue;
    }
    if heard_keys.contains(&key)
      || core.is_recently_recommended_key(&key)
      || avoid_keys.contains(&key)
    {
      continue;
    }
    let norm_artist = normalize_artist_name(artist);
    if is_artist_avoided(artist, avoid_artists) {
      continue;
    }

    let weight = c
      .get("seedWeight")
      .and_then(Value::as_f64)
      .filter(|&w| w != 0.0)
      .unwrap_or(1.0);
    let match_val = c
      .get("match")
      .and_then(Value::as_f64)
      .filter(|&m| m != 0.0)
      .unwrap_or(0.5);
    let score_val = match_val * weight;

    if let Some(&idx) = key_to_idx.get(&key) {
      let g = &mut grouped[idx];
      g.score_sum += score_val;
      if is_truthy(c.get("playable")) && !is_truthy(g.best_cand.get("playable")) {
        g.best_cand = c;
      }
    } else {
      let idx = grouped.len();
      key_to_idx.insert(key.clone(), idx);
      grouped.push(GroupedCand {
        key,
        title: title.to_string(),
        norm_artist,
        score_sum: score_val,
        best_cand: c,
      });
    }
  }

  let top_artist_names: Vec<String> = profile
    .get("topArtists")
    .and_then(Value::as_array)
    .map(|arr| {
      arr
        .iter()
        .filter_map(|a| {
          a.as_str()
            .or_else(|| a.get("name").and_then(Value::as_str))
            .map(normalize_artist_name)
        })
        .filter(|s| !s.is_empty())
        .collect()
    })
    .unwrap_or_default();

  let is_cyrillic_profile =
    profile.get("dominantScript").and_then(Value::as_str) == Some("Cyrillic");

  let mut scored_list: Vec<(f64, bool, String, Value)> = Vec::new();
  for entry in grouped {
    let mut score = entry.score_sum;
    let is_top = top_artist_names.iter().any(|a| {
      a == &entry.norm_artist || entry.norm_artist.contains(a) || a.contains(&entry.norm_artist)
    });
    score += if is_top { -0.4 } else { 0.6 };
    if is_cyrillic_profile && has_cyrillic(&entry.title) {
      score += 0.3;
    }
    score += random_f64() * 0.15;

    let mut cand = entry.best_cand;
    if let Some(obj) = cand.as_object_mut() {
      obj.insert("key".to_string(), Value::String(entry.key));
      obj.insert(
        "normArtist".to_string(),
        Value::String(entry.norm_artist.clone()),
      );
      obj.insert("isTop".to_string(), Value::Bool(is_top));
      obj.insert("rankScore".to_string(), json!(score));
    }
    scored_list.push((score, is_top, entry.norm_artist, cand));
  }

  scored_list.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

  let target_count = limit.max(1) * 2;
  let max_top_count = ((target_count as f64) * 0.3).floor().max(1.0) as usize;
  let mut artist_counts: HashMap<String, usize> = HashMap::new();
  let mut top_count = 0usize;
  let mut result = Vec::new();

  for (_, is_top, norm_artist, item) in scored_list {
    let a_count = artist_counts.get(&norm_artist).copied().unwrap_or(0);
    if a_count >= 2 {
      continue;
    }
    if is_top && top_count >= max_top_count {
      continue;
    }
    artist_counts.insert(norm_artist, a_count + 1);
    if is_top {
      top_count += 1;
    }
    result.push(item);
    if result.len() >= target_count {
      break;
    }
  }

  result
}

pub fn build_discovery_queries(profile: &Value) -> Vec<String> {
  let mut artists: Vec<String> = profile
    .get("topArtists")
    .and_then(Value::as_array)
    .map(|arr| {
      arr
        .iter()
        .filter_map(|a| {
          a.as_str()
            .or_else(|| a.get("name").and_then(Value::as_str))
            .map(str::to_string)
        })
        .filter(|s| !s.is_empty())
        .collect()
    })
    .unwrap_or_default();
  shuffle_slice(&mut artists);

  let mut queries = Vec::new();
  if let Some(first) = artists.first() {
    queries.push(first.clone());
    if let Some(second) = artists.get(1) {
      queries.push(second.clone());
    }
    if profile.get("dominantScript").and_then(Value::as_str) == Some("Cyrillic") {
      queries.push(format!("{first} похожие песни"));
    }
  }
  if queries.is_empty() {
    queries.push("synthwave chill".to_string());
    queries.push("indie electronic".to_string());
  }
  queries
}

pub fn score_discovery_candidate(
  core: &Core,
  track: &Value,
  profile: &Value,
  heard_keys: &HashSet<String>,
  heard_ids: &HashSet<String>,
) -> Option<(f64, Value)> {
  let mut normalized = normalize_track_obj(track)?;
  let id = normalized
    .get("id")
    .and_then(Value::as_str)
    .unwrap_or("")
    .to_string();
  let url = normalized
    .get("url")
    .and_then(Value::as_str)
    .unwrap_or("")
    .to_string();
  if id.is_empty() || url.is_empty() {
    return None;
  }
  let artist = normalized
    .get("artist")
    .and_then(Value::as_str)
    .unwrap_or("")
    .to_string();
  let title = normalized
    .get("title")
    .and_then(Value::as_str)
    .unwrap_or("")
    .to_string();
  let duration = normalized
    .get("duration")
    .and_then(Value::as_i64)
    .unwrap_or(0);
  let key = get_track_normalized_key(&artist, &title);

  if heard_ids.contains(&id) || (!key.is_empty() && heard_keys.contains(&key)) {
    return None;
  }
  if core.is_recently_recommended(&id, &key) {
    return None;
  }
  if is_spam_or_unofficial(&title, duration, &artist) {
    return None;
  }

  let mut score = 1.0;
  if artist.to_lowercase().trim_end().ends_with("- topic") {
    score += 1.5;
  }
  if title.contains(" - ") {
    score += 1.0;
  }
  let cand_artist = normalize_artist_name(&artist);
  let artist_names: Vec<String> = profile
    .get("topArtists")
    .and_then(Value::as_array)
    .map(|arr| {
      arr
        .iter()
        .filter_map(|a| {
          a.as_str()
            .or_else(|| a.get("name").and_then(Value::as_str))
            .map(str::to_string)
        })
        .collect()
    })
    .unwrap_or_default();
  if artist_names
    .iter()
    .any(|a| !a.is_empty() && (cand_artist.contains(a) || a.contains(&cand_artist)))
  {
    score += 3.0;
  }

  let is_cyr = has_cyrillic(&title);
  let dom_cyr = profile.get("dominantScript").and_then(Value::as_str) == Some("Cyrillic");
  if dom_cyr && is_cyr {
    score += 2.0;
  } else if !dom_cyr && !is_cyr {
    score += 1.0;
  }

  let typical_dur = profile
    .get("typicalDuration")
    .and_then(Value::as_f64)
    .unwrap_or(0.0);
  if duration > 0 && typical_dur > 0.0 {
    let delta = ((duration as f64) - typical_dur).abs();
    score += (2.0 - (delta / 60.0)).max(0.0);
  }
  score += random_f64() * 1.5;

  if let Some(obj) = normalized.as_object_mut() {
    obj.insert("score".to_string(), json!(score));
  }
  Some((score, normalized))
}

pub async fn recommend_vibe_tracks(
  core: &Core,
  history_tracks: &[Value],
  favorite_tracks: &[Value],
  limit: usize,
  client_profile: Option<&Value>,
  extra: &Value,
) -> Value {
  let normalized_history: Vec<Value> = history_tracks
    .iter()
    .filter_map(normalize_track_obj)
    .collect();
  let normalized_favorites: Vec<Value> = favorite_tracks
    .iter()
    .filter_map(normalize_track_obj)
    .collect();
  let total_user_tracks = normalized_favorites.len() + normalized_history.len();
  let has_extra_seeds = extra
    .get("seeds")
    .and_then(Value::as_array)
    .map(|a| !a.is_empty())
    .unwrap_or(false);

  let mut heard_ids: HashSet<String> = HashSet::new();
  let mut heard_keys: HashSet<String> = HashSet::new();
  let mut heard_bases: HashSet<String> = HashSet::new();
  for track in normalized_history.iter().chain(normalized_favorites.iter()) {
    let id = track.get("id").and_then(Value::as_str).unwrap_or("");
    if !id.is_empty() {
      heard_ids.insert(id.to_string());
    }
    let artist = track.get("artist").and_then(Value::as_str).unwrap_or("");
    let title = track.get("title").and_then(Value::as_str).unwrap_or("");
    let key = get_track_normalized_key(artist, title);
    if !key.is_empty() {
      heard_keys.insert(key);
    }
    heard_bases.insert(base_track_key(artist, title));
  }

  let mut artist_counts: Vec<(String, usize)> = Vec::new();
  let mut cyrillic_count = 0usize;
  let mut durations: Vec<f64> = Vec::new();

  for t in normalized_favorites.iter().chain(normalized_history.iter()) {
    let artist = t.get("artist").and_then(Value::as_str).unwrap_or("").trim();
    if !artist.is_empty() {
      let a = normalize_artist_name(artist);
      if let Some(entry) = artist_counts.iter_mut().find(|(k, _)| k == &a) {
        entry.1 += 1;
      } else {
        artist_counts.push((a, 1));
      }
    }
    let title = t.get("title").and_then(Value::as_str).unwrap_or("");
    if has_cyrillic(title) {
      cyrillic_count += 1;
    }
    let dur = t.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
    if dur > 0.0 {
      durations.push(dur);
    }
  }

  artist_counts.sort_by_key(|a| std::cmp::Reverse(a.1));
  let sorted_artists: Vec<Value> = artist_counts
    .into_iter()
    .take(5)
    .map(|(a, _)| Value::String(a))
    .collect();

  let top_artists = client_profile
    .and_then(|cp| cp.get("topArtists"))
    .and_then(Value::as_array)
    .filter(|a| !a.is_empty())
    .cloned()
    .unwrap_or(sorted_artists);

  let dominant_script = client_profile
    .and_then(|cp| cp.get("dominantScript"))
    .and_then(Value::as_str)
    .filter(|s| !s.is_empty())
    .map(str::to_string)
    .unwrap_or_else(|| {
      if (cyrillic_count as f64) > (total_user_tracks as f64) * 0.35 {
        "Cyrillic".to_string()
      } else {
        "Latin".to_string()
      }
    });

  let typical_duration = client_profile
    .and_then(|cp| cp.get("avgDuration"))
    .and_then(Value::as_i64)
    .filter(|&d| d > 0)
    .unwrap_or_else(|| {
      if !durations.is_empty() {
        let sum: f64 = durations.iter().sum();
        (sum / (durations.len() as f64)).round() as i64
      } else {
        210
      }
    });

  let profile = json!({
    "topArtists": top_artists,
    "dominantScript": dominant_script,
    "typicalDuration": typical_duration,
    "trackCount": total_user_tracks
  });

  // Discovery mode: no favorite track or artist, only similar artists.
  let discovery = is_truthy(extra.get("discovery"));
  let top_names: Vec<String> = if discovery {
    profile["topArtists"]
      .as_array()
      .into_iter()
      .flatten()
      .filter_map(|a| a.as_str().or_else(|| a.get("name").and_then(Value::as_str)))
      .map(normalize_artist_name)
      .filter(|name| !name.is_empty())
      .collect()
  } else {
    Vec::new()
  };

  if total_user_tracks < 5 && !has_extra_seeds {
    return json!({
      "profile": profile,
      "tracks": []
    });
  }

  let candidate_seeds: Vec<Value> = if let Some(seeds_arr) = extra
    .get("seeds")
    .and_then(Value::as_array)
    .filter(|a| !a.is_empty())
  {
    seeds_arr
      .iter()
      .map(|s| {
        let weight = s
          .get("weight")
          .and_then(Value::as_f64)
          .filter(|&w| w.is_finite() && w != 0.0)
          .unwrap_or(1.0);
        json!({
          "artist": s.get("artist").and_then(Value::as_str).unwrap_or(""),
          "title": s.get("title").and_then(Value::as_str).unwrap_or(""),
          "id": s.get("id").and_then(Value::as_str).unwrap_or(""),
          "platform": s.get("platform").and_then(Value::as_str).filter(|p| !p.is_empty()).unwrap_or("youtube"),
          "weight": weight
        })
      })
      .collect()
  } else {
    let mut seed_list: Vec<Value> = Vec::new();
    let mut seen_keys: HashSet<String> = HashSet::new();
    for t in &normalized_favorites {
      let a = t.get("artist").and_then(Value::as_str).unwrap_or("");
      let ti = t.get("title").and_then(Value::as_str).unwrap_or("");
      let k = get_track_normalized_key(a, ti);
      if !k.is_empty() && seen_keys.insert(k) {
        seed_list.push(json!({
          "artist": a,
          "title": ti,
          "id": t.get("id").and_then(Value::as_str).unwrap_or(""),
          "platform": t.get("platform").and_then(Value::as_str).filter(|p| !p.is_empty()).unwrap_or("youtube"),
          "weight": 3.0
        }));
      }
    }
    for t in &normalized_history {
      let a = t.get("artist").and_then(Value::as_str).unwrap_or("");
      let ti = t.get("title").and_then(Value::as_str).unwrap_or("");
      let k = get_track_normalized_key(a, ti);
      if !k.is_empty() && seen_keys.insert(k) {
        seed_list.push(json!({
          "artist": a,
          "title": ti,
          "id": t.get("id").and_then(Value::as_str).unwrap_or(""),
          "platform": t.get("platform").and_then(Value::as_str).filter(|p| !p.is_empty()).unwrap_or("youtube"),
          "weight": 1.0
        }));
      }
    }
    seed_list.truncate(8);
    seed_list
  };

  let chosen_seeds = pick_weighted_seeds(&candidate_seeds, 4);

  let avoid_keys_arr = extra
    .get("avoid")
    .and_then(|a| a.get("keys"))
    .and_then(Value::as_array);
  let avoid_artists_arr = extra
    .get("avoid")
    .and_then(|a| a.get("artists"))
    .and_then(Value::as_array);

  let avoid_ids_arr = extra
    .get("avoid")
    .and_then(|a| a.get("ids"))
    .and_then(Value::as_array);
  // Ids join the keys: `is_candidate_avoided` tests both.
  let avoid_keys: HashSet<String> = avoid_keys_arr
    .into_iter()
    .chain(avoid_ids_arr)
    .flatten()
    .filter_map(Value::as_str)
    .map(str::to_string)
    .collect();
  let avoid_artists: HashSet<String> = avoid_artists_arr
    .map(|arr| {
      arr
        .iter()
        .filter_map(Value::as_str)
        .map(normalize_artist_name)
        .filter(|s| !s.is_empty())
        .collect()
    })
    .unwrap_or_default();

  let avoid_keys_len = avoid_keys.len();
  let avoid_artists_len = avoid_artists_arr
    .map(Vec::len)
    .unwrap_or(avoid_artists.len());
  let avoid_hash = format!("{avoid_keys_len}:{avoid_artists_len}");

  let mut seed_keys: Vec<String> = chosen_seeds
    .iter()
    .map(|s| {
      let a = s.get("artist").and_then(Value::as_str).unwrap_or("");
      let t = s.get("title").and_then(Value::as_str).unwrap_or("");
      let k = get_track_normalized_key(a, t);
      if !k.is_empty() {
        k
      } else {
        s.get("id")
          .and_then(Value::as_str)
          .unwrap_or("")
          .to_string()
      }
    })
    .collect();
  seed_keys.sort();
  let sorted_seed_keys = seed_keys.join("|");
  let cache_key = if !sorted_seed_keys.is_empty() {
    let mode = if discovery { "#discovery" } else { "" };
    format!("{sorted_seed_keys}#avoid:{avoid_hash}{mode}")
  } else {
    String::new()
  };

  if !is_truthy(extra.get("refresh"))
    && !cache_key.is_empty()
    && let Ok(guard) = core.caches.vibe_cache.lock()
    && let Some((expires, cached_tracks)) = guard.get(&cache_key)
    && now_millis() < *expires
  {
    let filtered: Vec<Value> = cached_tracks
      .iter()
      .filter(|t| {
        let tid = t.get("id").and_then(Value::as_str).unwrap_or("");
        let a = t.get("artist").and_then(Value::as_str).unwrap_or("");
        let ti = t.get("title").and_then(Value::as_str).unwrap_or("");
        let k = get_track_normalized_key(a, ti);
        !core.is_recently_recommended(tid, &k)
      })
      .cloned()
      .collect();
    if filtered.len() >= limit {
      return json!({
        "profile": profile,
        "tracks": filtered.into_iter().take(limit).collect::<Vec<_>>()
      });
    }
  }

  let mut final_tracks: Vec<Value> = Vec::new();
  let cands = gather_candidates(core, &chosen_seeds).await;
  let ranked = rank_candidates(
    core,
    &cands,
    &profile,
    &heard_keys,
    &avoid_keys,
    &avoid_artists,
    limit,
  );

  // Candidates without a YouTube id (Deezer) are matched on YouTube Music a few at a time, in ranking order,
  // and only as far as needed to fill `limit`.
  let has_id = |c: &Value| {
    c.get("id")
      .and_then(Value::as_str)
      .is_some_and(|id| !id.is_empty())
  };
  let keep = |c: &Value, final_tracks: &mut Vec<Value>| {
    let Some(track) = resolve_candidate_obj(c) else {
      return;
    };
    let tid = track.get("id").and_then(Value::as_str).unwrap_or("");
    if final_tracks
      .iter()
      .any(|t| t.get("id").and_then(Value::as_str) == Some(tid))
    {
      return;
    }
    let a = track.get("artist").and_then(Value::as_str).unwrap_or("");
    let ti = track.get("title").and_then(Value::as_str).unwrap_or("");
    let k = get_track_normalized_key(a, ti);
    if !heard_ids.contains(tid)
      && (k.is_empty() || !heard_keys.contains(&k))
      && !heard_bases.contains(&base_track_key(a, ti))
      && !is_top_artist(a, &top_names)
      && !core.is_recently_recommended(tid, &k)
    {
      final_tracks.push(track);
    }
  };
  let mut seen = 0usize;
  let mut lookups = 0usize;
  let mut dead_lookups = 0usize;
  let requests = ranked
    .iter()
    .map(|c| async move { (has_id(c), make_playable(core, c).await) }.boxed())
    .collect();
  let mut matches = in_order(requests, PARALLEL_LOOKUPS);
  while final_tracks.len() < limit
    && lookups < limit + MAX_EXTRA_LOOKUPS
    && dead_lookups < MAX_DEAD_LOOKUPS
  {
    let Some((had_id, playable)) = matches.next().await else {
      break;
    };
    seen += 1;
    if !had_id {
      lookups += 1;
      dead_lookups = if playable.is_err() {
        dead_lookups + 1
      } else {
        0
      };
    }
    if let Ok(Some(c)) = playable {
      keep(&c, &mut final_tracks);
    }
  }
  drop(matches);
  // The matching gave up: the candidates that already have an id need no lookup.
  for c in ranked.iter().skip(seen).filter(|c| has_id(c)) {
    if final_tracks.len() >= limit {
      break;
    }
    keep(c, &mut final_tracks);
  }

  if !final_tracks.is_empty() {
    for track in &final_tracks {
      let tid = track.get("id").and_then(Value::as_str).unwrap_or("");
      let a = track.get("artist").and_then(Value::as_str).unwrap_or("");
      let ti = track.get("title").and_then(Value::as_str).unwrap_or("");
      let n_key = get_track_normalized_key(a, ti);
      core.remember_recommended(tid, &n_key);
    }
    if !cache_key.is_empty()
      && let Ok(mut guard) = core.caches.vibe_cache.lock()
    {
      guard.insert(
        cache_key,
        (now_millis() + 20 * 60 * 1000, final_tracks.clone()),
      );
    }
    return json!({
      "profile": profile,
      "tracks": final_tracks
    });
  }

  // The searches below need the service that just failed.
  if dead_lookups >= MAX_DEAD_LOOKUPS {
    return json!({
      "profile": profile,
      "tracks": []
    });
  }

  // Discovery mode: a search for a favorite artist only finds tracks the mode discards.
  let queries = if !discovery
    && profile
      .get("topArtists")
      .and_then(Value::as_array)
      .is_some_and(|a| !a.is_empty())
  {
    build_discovery_queries(&profile)
  } else {
    Vec::new()
  };

  let mut candidate_map: Vec<(String, f64, Value)> = Vec::new();
  let mut all_found: Vec<Value> = Vec::new();

  for q in queries.iter().take(3) {
    let results = search_ytm_tracks(core, q, 16).await;
    for track in results {
      let tid = track.get("id").and_then(Value::as_str).unwrap_or("");
      let a = track.get("artist").and_then(Value::as_str).unwrap_or("");
      let ti = track.get("title").and_then(Value::as_str).unwrap_or("");
      let k = get_track_normalized_key(a, ti);
      // `all_found` fills the result without scoring: a heard track or another version of it is dropped here.
      if is_candidate_avoided(&track, &avoid_keys, &avoid_artists)
        || is_top_artist(a, &top_names)
        || heard_ids.contains(tid)
        || (!k.is_empty() && heard_keys.contains(&k))
        || heard_bases.contains(&base_track_key(a, ti))
      {
        continue;
      }
      all_found.push(track.clone());
      if let Some((score, scored)) =
        score_discovery_candidate(core, &track, &profile, &heard_keys, &heard_ids)
      {
        let sid = scored
          .get("id")
          .and_then(Value::as_str)
          .unwrap_or("")
          .to_string();
        if let Some(existing) = candidate_map.iter_mut().find(|(id, _, _)| id == &sid) {
          if existing.1 < score {
            existing.1 = score;
            existing.2 = scored;
          }
        } else {
          candidate_map.push((sid, score, scored));
        }
      }
    }
  }

  if candidate_map.len() < limit {
    for track in &all_found {
      let tid = track
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
      if !tid.is_empty() && !candidate_map.iter().any(|(id, _, _)| id == &tid) {
        let mut with_score = track.clone();
        if let Some(obj) = with_score.as_object_mut() {
          obj.insert("score".to_string(), json!(50));
        }
        candidate_map.push((tid, 50.0, with_score));
      }
      if candidate_map.len() >= limit * 2 {
        break;
      }
    }
  }

  candidate_map.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
  let mut ranked_list: Vec<Value> = candidate_map.into_iter().map(|(_, _, v)| v).collect();

  let unshown: Vec<Value> = ranked_list
    .iter()
    .filter(|t| {
      let tid = t.get("id").and_then(Value::as_str).unwrap_or("");
      !core.is_recently_recommended_id(tid)
    })
    .cloned()
    .collect();
  if unshown.len() >= limit {
    ranked_list = unshown;
  }

  let mut artist_track_count: HashMap<String, usize> = HashMap::new();
  let mut fallback_tracks: Vec<Value> = Vec::new();
  for track in ranked_list {
    let a = normalize_artist_name(track.get("artist").and_then(Value::as_str).unwrap_or(""));
    let count = artist_track_count.get(&a).copied().unwrap_or(0);
    if count < 3 {
      artist_track_count.insert(a, count + 1);
      let tid = track
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
      let ar = track
        .get("artist")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
      let ti = track
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
      let n_key = get_track_normalized_key(&ar, &ti);
      core.remember_recommended(&tid, &n_key);
      fallback_tracks.push(track);
      if fallback_tracks.len() >= limit {
        break;
      }
    }
  }

  if fallback_tracks.len() < limit {
    for track in all_found {
      let tid = track.get("id").and_then(Value::as_str).unwrap_or("");
      if !fallback_tracks
        .iter()
        .any(|t| t.get("id").and_then(Value::as_str) == Some(tid))
      {
        fallback_tracks.push(track);
        if fallback_tracks.len() >= limit {
          break;
        }
      }
    }
  }

  json!({
    "profile": profile,
    "tracks": fallback_tracks
  })
}

/// Seeds drawn for a `/api/vibe` request.
const VIBE_SEEDS: usize = 2;

fn text_of<'a>(track: &'a Value, key: &str) -> &'a str {
  track.get(key).and_then(Value::as_str).unwrap_or("").trim()
}

/// A radio can start from it: a video id, or an artist and a title to search.
fn can_seed(track: &Value) -> bool {
  is_video_id(text_of(track, "id"))
    || (!text_of(track, "artist").is_empty() && !text_of(track, "title").is_empty())
}

/// Every artist of a name, normalized.
fn artist_names(artist: &str) -> impl Iterator<Item = String> {
  artist_parts(&strip_youtube_topic(artist))
    .into_iter()
    .map(|part| normalize_artist_name(&part))
    .filter(|name| !name.is_empty())
}

/// What `/api/vibe` never returns: what the body says was heard or liked, and in discovery mode the artists
/// already known.
struct Known {
  ids: HashSet<String>,
  works: HashSet<String>,
  liked: LikedWorks,
  artists: HashSet<String>,
}

impl Known {
  fn new(payload: &Value, history: &[Value], favorites: &[Value]) -> Self {
    let heard = history.iter().chain(favorites);
    let artists = if is_truthy(payload.get("discovery")) {
      let top = payload["clientProfile"]["topArtists"].as_array();
      favorites
        .iter()
        .map(|track| text_of(track, "artist"))
        .chain(
          top
            .into_iter()
            .flatten()
            .filter_map(|a| a.as_str().or_else(|| a.get("name").and_then(Value::as_str))),
        )
        .flat_map(artist_names)
        .collect()
    } else {
      HashSet::new()
    };
    Self {
      ids: heard
        .clone()
        .map(|track| text_of(track, "id").to_string())
        .filter(|id| !id.is_empty())
        .collect(),
      works: heard
        .map(|track| base_track_key(text_of(track, "artist"), text_of(track, "title")))
        .collect(),
      liked: LikedWorks::new(
        favorites
          .iter()
          .map(|track| (text_of(track, "artist"), text_of(track, "title"))),
      ),
      artists,
    }
  }

  fn holds(&self, track: &Value) -> bool {
    let (artist, title) = (text_of(track, "artist"), text_of(track, "title"));
    self.ids.contains(text_of(track, "id"))
      || self.works.contains(&base_track_key(artist, title))
      || self.liked.covers(artist, title)
      || (!self.artists.is_empty() && artist_names(artist).any(|name| self.artists.contains(&name)))
  }
}

/// `/api/vibe`: the radios of two seeds, alternated. Without anything new, the radio of the last track heard.
pub async fn vibe_recommendations(core: &Core, params: Params) -> CoreResult {
  let body = &params.body;
  if body.len() > MAX_BODY_BYTES {
    return json_response(
      413,
      &json!({ "success": false, "error": "payload too large" }),
    );
  }
  let text = std::str::from_utf8(body).unwrap_or("");
  let payload = serde_json::from_str::<Value>(text).unwrap_or_else(|_| json!({}));
  let list = |key: &str| {
    payload
      .get(key)
      .and_then(Value::as_array)
      .map_or(&[][..], Vec::as_slice)
  };
  let (history, favorites) = (list("history"), list("favorites"));
  let limit = payload
    .get("limit")
    .and_then(|v| {
      v.as_u64()
        .map(|n| usize::try_from(n).unwrap_or(16))
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
    })
    .unwrap_or(10)
    .clamp(4, 16);
  let profile = payload
    .get("clientProfile")
    .filter(|profile| profile.is_object())
    .cloned()
    .unwrap_or_else(|| json!({}));
  let pool = [list("seeds"), favorites, history]
    .into_iter()
    .map(|tracks| {
      tracks
        .iter()
        .filter(|track| can_seed(track))
        .cloned()
        .collect::<Vec<_>>()
    })
    .find(|tracks| !tracks.is_empty())
    .unwrap_or_default();

  let known = Known::new(&payload, history, favorites);
  let reject = |track: &Value| known.holds(track);
  let request = |seed: &Value| {
    json!({
      "videoId": text_of(seed, "id"),
      "artist": text_of(seed, "artist"),
      "title": text_of(seed, "title"),
      "duration": seed["duration"],
      "limit": limit,
      "avoid": payload["avoid"],
    })
  };
  // One deadline for the whole answer: what arrived before it is kept.
  let deadline = tokio::time::Instant::now() + RADIO_DEADLINE;
  let radio = |seed: Value| {
    let (request, reject) = (request(&seed), &reject);
    async move {
      tokio::time::timeout_at(deadline, seed_radio(core, &request, reject))
        .await
        .unwrap_or_default()
    }
    .boxed()
  };
  let radios = pick_weighted_seeds(&pool, VIBE_SEEDS)
    .into_iter()
    .map(radio)
    .collect();
  let mut pages: Vec<Vec<Value>> = in_order(radios, VIBE_SEEDS).collect().await;
  if pages.iter().all(Vec::is_empty)
    && !pool.is_empty()
    && let Some(last) = history.first().filter(|track| can_seed(track))
  {
    pages = vec![radio(last.clone()).await];
  }

  let mut ids = HashSet::new();
  let mut works = HashSet::new();
  let longest = pages.iter().map(Vec::len).max().unwrap_or(0);
  let tracks: Vec<Value> = (0..longest)
    .flat_map(|rank| pages.iter().filter_map(move |page| page.get(rank)))
    .filter(|track| {
      ids.insert(text_of(track, "id").to_string())
        && works.insert(base_track_key(
          text_of(track, "artist"),
          text_of(track, "title"),
        ))
    })
    .take(limit)
    .map(|track| {
      let mut track = track.clone();
      track["artist"] = Value::String(strip_youtube_topic(text_of(&track, "artist")));
      track
    })
    .collect();
  json_response(
    200,
    &json!({ "success": true, "profile": profile, "tracks": tracks }),
  )
}

pub fn format_thousands(n: u64) -> String {
  let s = n.to_string();
  let mut out = String::with_capacity(s.len() + s.len() / 3);
  for (i, ch) in s.chars().rev().enumerate() {
    if i > 0 && i % 3 == 0 {
      out.push(',');
    }
    out.push(ch);
  }
  out.chars().rev().collect()
}

#[cfg(test)]
mod tests {
  use super::{artist_parts, first_result_id, is_artist_avoided, is_candidate_avoided};

  #[test]
  fn a_failure_is_not_the_absence_of_an_artist() {
    assert_eq!(first_result_id(None), None);
    let quota = json!({ "error": { "type": "Exception", "code": 4 } });
    assert_eq!(first_result_id(Some(&quota)), None);
    assert_eq!(first_result_id(Some(&json!({ "data": [] }))), Some(None));
    let found = json!({ "data": [{ "id": 27 }] });
    assert_eq!(first_result_id(Some(&found)), Some(Some("27".to_string())));
  }
  use crate::util::get_track_normalized_key;
  use serde_json::json;
  use std::collections::HashSet;

  fn set(names: &[&str]) -> HashSet<String> {
    names.iter().map(|name| (*name).to_string()).collect()
  }

  #[test]
  fn a_multi_artist_title_is_split_except_for_known_names() {
    assert_eq!(
      artist_parts("Daft Punk, Pharrell"),
      ["Daft Punk", "Pharrell"]
    );
    assert_eq!(artist_parts("A feat. B"), ["A", "B"]);
    assert_eq!(artist_parts("Simon & Garfunkel"), ["Simon & Garfunkel"]);
  }

  #[test]
  fn a_blocked_artist_is_avoided_inside_a_multi_artist_title() {
    let avoid = set(&["pharrell"]);
    assert!(is_artist_avoided("Daft Punk, Pharrell", &avoid));
    assert!(is_artist_avoided("Pharrell", &avoid));
    assert!(!is_artist_avoided("Daft Punk", &avoid));
    assert!(!is_artist_avoided("Daft Punk", &HashSet::new()));
  }

  #[test]
  fn a_known_duo_is_not_split_to_match_one_of_its_members() {
    assert!(!is_artist_avoided(
      "Simon & Garfunkel",
      &set(&["garfunkel"])
    ));
    assert!(is_artist_avoided(
      "Simon & Garfunkel",
      &set(&["simon & garfunkel"])
    ));
  }

  #[test]
  fn a_raw_result_is_avoided_by_key_id_or_artist() {
    let track = json!({ "id": "x1", "artist": "Muse", "title": "Hysteria" });
    let key = get_track_normalized_key("Muse", "Hysteria");
    assert!(is_candidate_avoided(&track, &set(&[&key]), &HashSet::new()));
    assert!(is_candidate_avoided(&track, &set(&["x1"]), &HashSet::new()));
    assert!(is_candidate_avoided(
      &track,
      &HashSet::new(),
      &set(&["muse"])
    ));
    assert!(!is_candidate_avoided(
      &track,
      &set(&["y"]),
      &set(&["queen"])
    ));
  }

  #[test]
  fn a_topic_channel_result_is_avoided_by_its_artist() {
    let track = json!({ "id": "x2", "artist": "Muse - Topic", "title": "Hysteria" });
    assert!(is_candidate_avoided(
      &track,
      &HashSet::new(),
      &set(&["muse"])
    ));
    let key = get_track_normalized_key("Muse", "Hysteria");
    assert!(is_candidate_avoided(&track, &set(&[&key]), &HashSet::new()));
  }
}
