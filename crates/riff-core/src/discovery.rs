//! Discovery: song matching, name keys, liked works and `/api/vibe`.

use crate::core::{Core, MAX_BODY_BYTES};
use crate::radio::{RADIO_DEADLINE, seed_radio};
use crate::reply::{CoreResult, Params, json_response};
use crate::services::search::{
  YTM_SONGS_PARAMS, direct_youtube_search, parse_ytm_songs, ytm_search_request,
};
use crate::services::ytm_radio::is_video_id;
use crate::util::{
  base_title, collapse_alnum_spaces, get_track_normalized_key, is_truthy, now_millis, random_f64,
  strip_youtube_topic,
};
use futures_util::future::BoxFuture;
use futures_util::{FutureExt, StreamExt, stream};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::OnceLock;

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

/// Runs at most `parallel` futures at a time and yields their results in order. They are boxed before the stream:
/// a closure over borrowed items inside it is not `Send` for the calling crate.
fn in_order<'a, T: Send + 'a>(
  futures: Vec<BoxFuture<'a, T>>,
  parallel: usize,
) -> impl StreamExt<Item = T> + Send + Unpin + 'a {
  stream::iter(futures).buffered(parallel)
}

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
  use super::{artist_parts, is_artist_avoided, is_candidate_avoided};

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
