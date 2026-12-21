//! One-time migrations of the persisted data, run when a file older than the current format is read.
//!
//! Format 2: a YouTube video has one identity on both platforms (`youtube:<id>` becomes `ytmusic:<id>`), the
//! duplicates this left in the lists are merged, and the bans inherited from mix dislikes and `For you` skips are
//! dropped once.

use crate::user_data::{SearchEntry, Track, UserData, normalize_key};
use serde_json::{Map, Value};
use std::borrow::Cow;
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

/// First format with the shared YouTube identity.
pub const IDENTITY_VERSION: u64 = 2;

/// The file was written before [`IDENTITY_VERSION`]. A file without a version is a version 1 file.
#[must_use]
pub fn is_before_identity(file_version: Option<u64>) -> bool {
  file_version.unwrap_or(1) < IDENTITY_VERSION
}

/// Moves `user-data.json` to format 2. Returns `true` if anything changed.
pub fn user_data_v2(data: &mut UserData) -> bool {
  let platform = data.platform.clone();
  let mut changed = merge_tracks(&mut data.favorites, &platform, merge_favorite);
  changed |= merge_tracks(&mut data.history, &platform, merge_played);
  changed |= merge_tracks(&mut data.sidebar_pinned_tracks, &platform, fill_from);
  changed |= merge_search_history(&mut data.search_history);
  changed |= normalize_pins(&mut data.pinned_tracks);
  changed |= rekey(&mut data.track_renames, newest);
  changed |= rekey(&mut data.track_trims, newest);
  changed |= purge_inherited_bans(data);
  changed
}

/// Drops what a mix dislike banned for good (every track and every artist of the mix) and the `For you` skips (a
/// banned track per skip, an artist after three). Bans chosen one by one stay: blocked tracks and artists.
fn purge_inherited_bans(data: &mut UserData) -> bool {
  let artists = data.mix_feedback.shift_remove("dislikedArtists").is_some();
  let tracks = data.mix_feedback.shift_remove("dislikedTracks").is_some();
  let skips = !data.wave_skips.is_empty();
  data.wave_skips.clear();
  artists || tracks || skips
}

/// Moves `visual.trackArt` of `native-settings.json` to format 2. Returns `true` if anything changed.
pub fn track_art_v2(track_art: &mut Value) -> bool {
  match track_art {
    Value::Object(map) => rekey(map, merge_fields),
    _ => false,
  }
}

/// New form of a stored key, `None` if it stays as is.
fn renamed(key: &str) -> Option<String> {
  match normalize_key(key) {
    Cow::Owned(key) => Some(key),
    Cow::Borrowed(_) => None,
  }
}

/// Merges the tracks of one identity into the place of the first one; the other tracks keep their order.
fn merge_tracks(tracks: &mut Vec<Track>, platform: &str, merge: fn(&mut Track, Track)) -> bool {
  let before = tracks.len();
  let mut places: HashMap<String, usize> = HashMap::with_capacity(before);
  let mut merged: Vec<Track> = Vec::with_capacity(before);
  for track in tracks.drain(..) {
    match places.entry(track.canonical_id(platform)) {
      Entry::Occupied(place) => {
        if let Some(kept) = merged.get_mut(*place.get()) {
          merge(kept, track);
        }
      }
      Entry::Vacant(place) => {
        place.insert(merged.len());
        merged.push(track);
      }
    }
  }
  *tracks = merged;
  tracks.len() != before
}

/// The oldest like stays (a missing date counts as the newest). A like made in Riff is never turned into an imported
/// one: the sync would remove it with the YouTube like.
fn merge_favorite(kept: &mut Track, other: Track) {
  let manual = kept.like_source.is_none() || other.like_source.is_none();
  let older = match (other.added_at, kept.added_at) {
    (Some(other), Some(kept)) => other < kept,
    (Some(_), None) => true,
    (None, _) => false,
  };
  let donor = if older {
    std::mem::replace(kept, other)
  } else {
    other
  };
  fill_from(kept, donor);
  if manual {
    kept.like_source = None;
  }
}

/// The latest play stays (a missing date counts as the oldest).
fn merge_played(kept: &mut Track, other: Track) {
  let later = match (other.played_at, kept.played_at) {
    (Some(other), Some(kept)) => other > kept,
    (Some(_), None) => true,
    (None, _) => false,
  };
  let donor = if later {
    std::mem::replace(kept, other)
  } else {
    other
  };
  fill_from(kept, donor);
}

/// Fills the empty fields of `kept` from `donor`. `id`, `platform`, `path` and `like_source` stay those of `kept`.
fn fill_from(kept: &mut Track, donor: Track) {
  let Track {
    title,
    artist,
    album,
    duration,
    thumbnail,
    cover,
    url,
    search_query,
    added_at,
    played_at,
    is_cached,
    extra,
    ..
  } = donor;
  for (field, value) in [
    (&mut kept.title, title),
    (&mut kept.artist, artist),
    (&mut kept.album, album),
    (&mut kept.thumbnail, thumbnail),
    (&mut kept.cover, cover),
    (&mut kept.url, url),
    (&mut kept.search_query, search_query),
  ] {
    if field.as_deref().is_none_or(str::is_empty) && value.as_deref().is_some_and(|v| !v.is_empty())
    {
      *field = value;
    }
  }
  kept.duration = kept.duration.or(duration);
  kept.added_at = kept.added_at.or(added_at);
  kept.played_at = kept.played_at.or(played_at);
  kept.is_cached |= is_cached;
  for (key, value) in extra {
    kept.extra.entry(key).or_insert(value);
  }
}

/// `t:` keys renamed, then one entry per key (the first, the most recent).
fn merge_search_history(entries: &mut Vec<SearchEntry>) -> bool {
  let before = entries.len();
  let mut changed = false;
  let mut seen = HashSet::with_capacity(before);
  entries.retain_mut(|entry| {
    let Some(key) = entry.key.as_mut() else {
      return true;
    };
    if let Some(id) = key.strip_prefix("t:").and_then(renamed) {
      *key = format!("t:{id}");
      changed = true;
    }
    seen.insert(key.clone())
  });
  changed || entries.len() != before
}

/// Pinned IDs of each scope renamed, then deduplicated (the first stays). Anything that is not a list of strings
/// is left as is.
fn normalize_pins(pins: &mut Map<String, Value>) -> bool {
  let mut changed = false;
  for ids in pins.values_mut() {
    let Value::Array(ids) = ids else {
      continue;
    };
    let before = ids.len();
    let mut seen = HashSet::with_capacity(before);
    ids.retain_mut(|id| {
      let Value::String(text) = id else {
        return true;
      };
      if let Some(new) = renamed(text) {
        *text = new;
        changed = true;
      }
      seen.insert(text.clone())
    });
    changed |= ids.len() != before;
  }
  changed
}

/// Renames the `youtube:<video id>` keys. A collision is settled by `resolve(ytmusic value, youtube value)`.
fn rekey(map: &mut Map<String, Value>, resolve: fn(Value, Value) -> Value) -> bool {
  if !map.keys().any(|key| renamed(key).is_some()) {
    return false;
  }
  let mut out = Map::with_capacity(map.len());
  for (key, value) in std::mem::take(map) {
    let (key, from_youtube) = match renamed(&key) {
      Some(new) => (new, true),
      None => (key, false),
    };
    if let Some(existing) = out.get_mut(&key) {
      let earlier = std::mem::take(existing);
      *existing = if from_youtube {
        resolve(earlier, value)
      } else {
        resolve(value, earlier)
      };
    } else {
      out.insert(key, value);
    }
  }
  *map = out;
  true
}

/// The value updated last wins when both carry a numeric `updatedAt`, otherwise the `ytmusic` one. Whole values,
/// never a mix of both.
fn newest(ytmusic: Value, youtube: Value) -> Value {
  let date = |value: &Value| value.get("updatedAt").and_then(Value::as_f64);
  match (date(&ytmusic), date(&youtube)) {
    (Some(kept), Some(other)) if other > kept => youtube,
    _ => ytmusic,
  }
}

fn is_blank(value: &Value) -> bool {
  value.is_null() || value.as_str().is_some_and(str::is_empty)
}

/// Field by field: the `ytmusic` value wins, its empty fields are filled from the `youtube` one.
fn merge_fields(ytmusic: Value, youtube: Value) -> Value {
  match (ytmusic, youtube) {
    (Value::Object(mut kept), Value::Object(other)) => {
      for (field, value) in other {
        if kept.get(&field).is_none_or(is_blank) && !is_blank(&value) {
          kept.insert(field, value);
        }
      }
      Value::Object(kept)
    }
    (kept, _) => kept,
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  const A: &str = "dQw4w9WgXcQ";
  const B: &str = "9bZkp7q19f0";

  fn data_of(value: &Value) -> UserData {
    serde_json::from_value(value.clone()).unwrap()
  }

  fn ids(tracks: &[Track]) -> Vec<(&str, &str)> {
    tracks
      .iter()
      .map(|track| {
        (
          track.platform.as_deref().unwrap_or(""),
          track.id.as_deref().unwrap_or(""),
        )
      })
      .collect()
  }

  fn key(platform: &str, id: &str) -> String {
    format!("{platform}:{id}")
  }

  #[test]
  fn favorites_merge_into_the_oldest_like() {
    let mut data = data_of(&json!({ "favorites": [
      { "id": A, "platform": "youtube", "title": "", "album": "Album", "addedAt": 20,
        "riff_rs_like_source": "youtube", "fromYoutube": 1, "shared": "youtube" },
      { "id": B, "platform": "ytmusic", "addedAt": 15 },
      { "id": A, "platform": "ytmusic", "title": "Song", "artist": "X", "addedAt": 10,
        "riff_rs_like_source": "youtube", "shared": "ytmusic" },
    ]}));
    assert!(user_data_v2(&mut data));
    assert_eq!(ids(&data.favorites), [("ytmusic", A), ("ytmusic", B)]);
    let kept = &data.favorites[0];
    assert_eq!(kept.added_at, Some(10));
    assert_eq!(kept.title.as_deref(), Some("Song"));
    assert_eq!(kept.artist.as_deref(), Some("X"));
    assert_eq!(kept.album.as_deref(), Some("Album"));
    assert_eq!(kept.like_source.as_deref(), Some("youtube"));
    assert_eq!(kept.extra["fromYoutube"], json!(1));
    assert_eq!(kept.extra["shared"], json!("ytmusic"));
  }

  #[test]
  fn a_like_made_in_riff_survives_an_imported_duplicate() {
    let mut data = data_of(&json!({ "favorites": [
      { "id": A, "platform": "youtube", "addedAt": 20 },
      { "id": A, "platform": "ytmusic", "addedAt": 10, "riff_rs_like_source": "youtube" },
    ]}));
    assert!(user_data_v2(&mut data));
    assert_eq!(data.favorites.len(), 1);
    assert_eq!(data.favorites[0].added_at, Some(10));
    assert_eq!(data.favorites[0].like_source, None);
    // Without a date, an entry counts as the newest.
    let mut data = data_of(&json!({ "favorites": [
      { "id": A, "platform": "youtube", "title": "Undated" },
      { "id": A, "platform": "ytmusic", "addedAt": 10 },
    ]}));
    assert!(user_data_v2(&mut data));
    assert_eq!(ids(&data.favorites), [("ytmusic", A)]);
    assert_eq!(data.favorites[0].title.as_deref(), Some("Undated"));
  }

  #[test]
  fn history_keeps_the_latest_play() {
    let mut data = data_of(&json!({ "history": [
      { "id": A, "platform": "youtube", "playedAt": 5, "duration": 200 },
      { "id": B, "platform": "youtube", "playedAt": 7 },
      { "id": A, "platform": "ytmusic", "playedAt": 9, "isCached": true },
      { "id": A, "platform": "ytmusic" },
    ]}));
    assert!(user_data_v2(&mut data));
    assert_eq!(ids(&data.history), [("ytmusic", A), ("youtube", B)]);
    let kept = &data.history[0];
    assert_eq!(kept.played_at, Some(9));
    assert_eq!(kept.duration, Some(200.0));
    assert!(kept.is_cached);
  }

  #[test]
  fn sidebar_pins_and_search_history_are_deduplicated() {
    let mut data = data_of(&json!({
      "sidebarPinnedTracks": [
        { "id": A, "platform": "youtube", "title": "First" },
        { "id": A, "platform": "ytmusic", "title": "Second", "album": "Al" },
      ],
      "searchHistory": [
        { "kind": "track", "key": key("t:youtube", A), "title": "x" },
        { "kind": "query", "key": "q:abc" },
        { "kind": "track", "key": key("t:ytmusic", A), "title": "y" },
        { "kind": "track", "key": "t:youtube:cand_abc1234" },
        { "kind": "query" },
        { "kind": "query" },
      ],
    }));
    assert!(user_data_v2(&mut data));
    assert_eq!(data.sidebar_pinned_tracks.len(), 1);
    assert_eq!(
      data.sidebar_pinned_tracks[0].title.as_deref(),
      Some("First")
    );
    assert_eq!(data.sidebar_pinned_tracks[0].album.as_deref(), Some("Al"));
    let keys: Vec<_> = data
      .search_history
      .iter()
      .map(|entry| entry.key.as_deref())
      .collect();
    assert_eq!(
      keys,
      [
        Some(key("t:ytmusic", A).as_str()),
        Some("q:abc"),
        Some("t:youtube:cand_abc1234"),
        None,
        None
      ]
    );
    assert_eq!(data.search_history[0].title.as_deref(), Some("x"));
  }

  #[test]
  fn pinned_ids_are_normalized_and_deduplicated() {
    let mut data = data_of(&json!({ "pinnedTracks": {
      "favorites": [key("youtube", A), key("ytmusic", A), "local:x", 5, key("youtube", B)],
      "pl:1": "not a list",
      "pl:2": [key("ytmusic", B)],
    }}));
    assert!(user_data_v2(&mut data));
    assert_eq!(
      Value::Object(data.pinned_tracks),
      json!({
        "favorites": [key("ytmusic", A), "local:x", 5, key("ytmusic", B)],
        "pl:1": "not a list",
        "pl:2": [key("ytmusic", B)],
      })
    );
  }

  #[test]
  fn a_lone_youtube_key_is_renamed() {
    let mut data = data_of(&json!({
      "trackRenames": { "soundcloud:s": { "title": "S" }, key("youtube", A): { "title": "R", "updatedAt": 3 } },
      "trackTrims": { key("youtube", B): { "start": 5, "end": 50 } },
    }));
    assert!(user_data_v2(&mut data));
    assert_eq!(
      Value::Object(data.track_renames),
      json!({ "soundcloud:s": { "title": "S" }, key("ytmusic", A): { "title": "R", "updatedAt": 3 } })
    );
    assert_eq!(
      Value::Object(data.track_trims),
      json!({ key("ytmusic", B): { "start": 5, "end": 50 } })
    );
  }

  #[test]
  fn a_collision_keeps_the_newest_update() {
    let mut data = data_of(&json!({
      "trackRenames": {
        key("youtube", A): { "title": "newer", "updatedAt": 20 },
        key("ytmusic", A): { "title": "older", "artist": "kept?", "updatedAt": 10 },
        key("ytmusic", B): { "title": "newer", "updatedAt": 40 },
        key("youtube", B): { "title": "older", "updatedAt": 30 },
      },
      "trackTrims": {
        key("ytmusic", A): { "start": 1, "updatedAt": 5 },
        key("youtube", A): { "end": 9, "updatedAt": 6 },
      },
    }));
    assert!(user_data_v2(&mut data));
    assert_eq!(
      Value::Object(data.track_renames),
      json!({
        key("ytmusic", A): { "title": "newer", "updatedAt": 20 },
        key("ytmusic", B): { "title": "newer", "updatedAt": 40 },
      })
    );
    assert_eq!(
      Value::Object(data.track_trims),
      json!({ key("ytmusic", A): { "end": 9, "updatedAt": 6 } })
    );
  }

  #[test]
  fn a_collision_without_dates_keeps_the_ytmusic_value() {
    let mut data = data_of(&json!({
      "trackRenames": {
        key("youtube", A): { "title": "yt", "updatedAt": "20" },
        key("ytmusic", A): { "title": "ym", "updatedAt": 10 },
        key("youtube", B): { "title": "yt", "updatedAt": 50 },
        key("ytmusic", B): { "title": "ym", "updatedAt": null },
      },
      "trackTrims": {
        key("youtube", A): { "start": 2 },
        key("ytmusic", A): { "start": 1 },
      },
    }));
    assert!(user_data_v2(&mut data));
    assert_eq!(
      Value::Object(data.track_renames),
      json!({
        key("ytmusic", A): { "title": "ym", "updatedAt": 10 },
        key("ytmusic", B): { "title": "ym", "updatedAt": null },
      })
    );
    assert_eq!(
      Value::Object(data.track_trims),
      json!({ key("ytmusic", A): { "start": 1 } })
    );
  }

  #[test]
  fn track_art_entries_merge_field_by_field() {
    let mut art = json!({
      key("youtube", A): { "banner": "yt.png", "cover": "c.png", "bannerBlur": 4 },
      key("ytmusic", A): { "banner": "ym.png", "cover": "", "bannerFx": null },
      key("youtube", B): { "banner": "b.png" },
      "local:x": { "banner": "l.png" },
      key("ytmusic", "cand_abc1234"): { "banner": "c.png" },
      key("ytmusic", "0123456789a"): "not an object",
      key("youtube", "0123456789a"): { "banner": "lost.png" },
    });
    assert!(track_art_v2(&mut art));
    assert_eq!(
      art,
      json!({
        key("ytmusic", A): { "banner": "ym.png", "cover": "c.png", "bannerFx": null, "bannerBlur": 4 },
        key("ytmusic", B): { "banner": "b.png" },
        "local:x": { "banner": "l.png" },
        key("ytmusic", "cand_abc1234"): { "banner": "c.png" },
        key("ytmusic", "0123456789a"): "not an object",
      })
    );
    assert!(!track_art_v2(&mut art));
  }

  #[test]
  fn non_youtube_data_is_left_untouched() {
    let raw = json!({
      "favorites": [
        { "id": "l1", "platform": "local", "path": "D:\\m\\a.mp3" },
        { "id": A, "platform": "soundcloud" },
        { "url": "https://youtu.be/x", "platform": "youtube" },
        { "id": "cand_abc1234", "platform": "youtube" },
      ],
      "playlists": [ { "id": "pl", "tracks": [
        { "id": A, "platform": "youtube" }, { "id": A, "platform": "ytmusic" }, { "id": A, "platform": "youtube" },
      ] } ],
      "history": [ { "id": A, "platform": "ytmusic", "playedAt": 1 } ],
      "searchHistory": [ { "kind": "track", "key": key("t:ytmusic", A) } ],
      "pinnedTracks": { "favorites": [key("ytmusic", A), "local:l1"] },
      "trackRenames": { key("soundcloud", A): { "title": "S" } },
      "trackTrims": { "youtube:t|a|10": { "start": 1 } },
      "blockedTracks": [ { "id": A }, { "id": A } ],
    });
    let mut data = data_of(&raw);
    let before = serde_json::to_value(&data).unwrap();
    assert!(!user_data_v2(&mut data));
    assert_eq!(serde_json::to_value(&data).unwrap(), before);
    let mut art = json!({ "local:x": { "banner": "a.png" }, key("ytmusic", A): {} });
    let art_before = art.clone();
    assert!(!track_art_v2(&mut art));
    assert_eq!(art, art_before);
  }

  #[test]
  fn the_migration_is_idempotent() {
    let mut data = data_of(&json!({
      "favorites": [ { "id": A, "platform": "youtube", "addedAt": 2 }, { "id": A, "addedAt": 1 } ],
      "history": [ { "id": B, "platform": "youtube" }, { "id": B, "platform": "ytmusic", "playedAt": 3 } ],
      "sidebarPinnedTracks": [ { "id": A, "platform": "youtube" } ],
      "searchHistory": [ { "key": key("t:youtube", A) } ],
      "pinnedTracks": { "favorites": [key("youtube", A), key("ytmusic", A)] },
      "trackRenames": { key("youtube", A): { "title": "R" }, key("ytmusic", A): { "title": "S" } },
      "trackTrims": { key("youtube", B): { "start": 1 } },
      "waveSkips": [ { "key": "k", "artist": "S", "t": 1 } ],
      "mixFeedback": { "dislikedArtists": ["M"] },
    }));
    assert!(user_data_v2(&mut data));
    let once = data.clone();
    assert!(!user_data_v2(&mut data));
    assert_eq!(data, once);
  }

  #[test]
  fn the_purge_drops_only_mix_dislikes_and_wave_skips() {
    let skip = |n: u8| json!({ "key": "skipped", "artist": "Skipped", "t": n });
    let mut data = data_of(&json!({
      "waveSkips": [skip(1), skip(2), skip(3)],
      "mixFeedback": {
        "dislikedArtists": ["Mix artist"],
        "dislikedTracks": [ { "id": "d1", "key": "chosen" } ],
        "likedTracks": [ { "key": "liked" } ],
        "likedArtists": ["Liked"],
        "ratingsByMix": { "daily-mix-1": "dislike" },
      },
      "blockedTracks": [ { "id": "b1", "key": "blocked" } ],
      "blockedArtists": ["Blocked"],
    }));
    let avoid = data.wave_avoid(3);
    assert!(
      avoid["artists"]
        .as_array()
        .unwrap()
        .contains(&json!("Skipped"))
    );
    assert!(user_data_v2(&mut data));
    assert!(data.wave_skips.is_empty());
    assert_eq!(
      data.mix_feedback.keys().collect::<Vec<_>>(),
      ["likedTracks", "likedArtists", "ratingsByMix"]
    );
    assert_eq!(data.blocked_artists, ["Blocked"]);
    assert_eq!(data.blocked_tracks.len(), 1);
    let avoid = data.wave_avoid(3);
    assert_eq!(avoid["artists"], json!(["Blocked"]));
    let keys = avoid["keys"].as_array().unwrap();
    for kept in ["blocked", "b1"] {
      assert!(keys.contains(&json!(kept)), "{kept}");
    }
    for dropped in ["skipped", "chosen", "d1"] {
      assert!(!keys.contains(&json!(dropped)), "{dropped}");
    }
  }

  #[test]
  fn hostile_shapes_do_not_panic() {
    let mut data = data_of(&json!({
      "mixFeedback": { "dislikedArtists": "not a list", "dislikedTracks": 3 },
      "pinnedTracks": { "favorites": { "a": key("youtube", A) }, "pl:1": null, "pl:2": [null, [key("youtube", A)]] },
      "trackRenames": { key("youtube", A): "not an object", key("ytmusic", A): 3, key("youtube", B): null },
      "trackTrims": { key("youtube", A): [1, 2] },
      "favorites": [ { "id": A, "platform": "youtube", "duration": "bad", "addedAt": "x" }, { "id": A } ],
    }));
    assert!(user_data_v2(&mut data));
    assert!(!data.mix_feedback.contains_key("dislikedArtists"));
    assert!(!data.mix_feedback.contains_key("dislikedTracks"));
    assert_eq!(
      Value::Object(data.pinned_tracks.clone()),
      json!({ "favorites": { "a": key("youtube", A) }, "pl:1": null, "pl:2": [null, [key("youtube", A)]] })
    );
    assert_eq!(
      Value::Object(data.track_renames.clone()),
      json!({ key("ytmusic", A): 3, key("ytmusic", B): null })
    );
    assert_eq!(
      Value::Object(data.track_trims.clone()),
      json!({ key("ytmusic", A): [1, 2] })
    );
    assert_eq!(data.favorites.len(), 1);
    assert!(!user_data_v2(&mut data));
    for mut art in [
      json!([key("youtube", A)]),
      json!(null),
      json!("x"),
      json!(4),
    ] {
      let before = art.clone();
      assert!(!track_art_v2(&mut art));
      assert_eq!(art, before);
    }
  }
}
