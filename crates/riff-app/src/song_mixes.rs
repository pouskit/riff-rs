//! "For you" home row without an account: what the radios of six known songs (the seeds) bring that is new.

use crate::app::{App, Effect};
use crate::library::{autoplay_artists, normalize_artist_name};
use crate::listen_stats::ListenStats;
use crate::user_data::{SONG_MIX_MAX, SongMixes, StarterArtist, Track, UserData, is_youtube_id};
use riff_core::discovery::{LikedWorks, base_track_key};
use riff_core::util::{get_track_normalized_key, strip_youtube_topic};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

/// Fewer songs than this do not replace the row.
pub const SONG_MIX_MIN: usize = 8;
/// Counted listens from which the artists picked on the home card no longer seed the row.
pub const STARTER_LISTENS: u64 = 30;
/// Key of `Track::extra` naming the artist of a seed which is no song.
const ARTIST_ID: &str = "artistId";
const SEEDS: usize = 6;
const SEEDS_PER_BUCKET: usize = 2;
const PER_ARTIST: usize = 3;
/// Songs of a column of the row, all from the same seed.
pub const COLUMN: usize = 4;
/// Radios failing in a row before the others are not asked.
const MAX_FAILURES: usize = 2;
const RECENT: usize = 30;
const FORGOTTEN_MS: i64 = 30 * 86_400_000;
const RADIO_LIMIT: u32 = 25;
/// Radio of a picked artist: alone, it fills the row, and a refresh must find other songs in it.
const STARTER_LIMIT: u32 = 50;

fn work_of(track: &Track) -> String {
  base_track_key(
    track.artist.as_deref().unwrap_or(""),
    track.title.as_deref().unwrap_or(""),
  )
}

/// Every artist of the track, normalized.
fn artists_of(track: &Track) -> Vec<String> {
  autoplay_artists(&strip_youtube_topic(track.artist.as_deref().unwrap_or("")))
    .iter()
    .map(|name| normalize_artist_name(name))
    .filter(|name| !name.is_empty())
    .collect()
}

/// First artist of the track, the unit of "one seed per artist".
pub(crate) fn artist_of(track: &Track) -> String {
  let artist = strip_youtube_topic(track.artist.as_deref().unwrap_or(""));
  autoplay_artists(&artist)
    .first()
    .map_or_else(String::new, |name| normalize_artist_name(name))
}

/// What the row never holds, taken when the request starts.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Rules {
  platform: String,
  liked_ids: HashSet<String>,
  liked: LikedWorks,
  /// Artists of the likes, in discovery mode only.
  known: HashSet<String>,
  avoid_keys: HashSet<String>,
  avoid_artists: HashSet<String>,
  disliked: HashSet<String>,
}

impl Rules {
  #[must_use]
  pub fn new(data: &UserData, stats: &ListenStats, avoid: &Value) -> Self {
    let strings = |key: &str| {
      avoid[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    };
    Self {
      platform: data.platform.clone(),
      liked_ids: data
        .favorites
        .iter()
        .map(|track| track.canonical_id(&data.platform))
        .collect(),
      liked: LikedWorks::new(data.favorites.iter().map(|track| {
        (
          track.artist.as_deref().unwrap_or(""),
          track.title.as_deref().unwrap_or(""),
        )
      })),
      known: data
        .favorites
        .iter()
        .filter(|_| data.discovery)
        .flat_map(artists_of)
        .collect(),
      avoid_keys: strings("keys").map(str::to_string).collect(),
      avoid_artists: strings("artists").map(normalize_artist_name).collect(),
      disliked: stats
        .tracks
        .iter()
        .filter(|(_, stat)| stat.disliked())
        .map(|(key, _)| key.clone())
        .collect(),
    }
  }

  /// New to the listener: neither liked, nor a version or a cover of a like, nor refused.
  pub(crate) fn fresh(&self, track: &Track) -> bool {
    let artist = track.artist.as_deref().unwrap_or("");
    let title = track.title.as_deref().unwrap_or("");
    track.id.as_deref().is_some_and(|id| !id.is_empty())
      && !title.is_empty()
      && !self.liked_ids.contains(&track.canonical_id(&self.platform))
      && !self.liked.covers(artist, title)
      && !self.refused(track)
  }

  /// A liked song, one of its versions or a cover of it.
  pub(crate) fn covers(&self, artist: &str, title: &str) -> bool {
    self.liked.covers(artist, title)
  }

  pub(crate) fn refused(&self, track: &Track) -> bool {
    let artist = strip_youtube_topic(track.artist.as_deref().unwrap_or(""));
    let key = get_track_normalized_key(&artist, track.title.as_deref().unwrap_or(""));
    self.avoid_keys.contains(&key)
      || track
        .id
        .as_deref()
        .is_some_and(|id| self.avoid_keys.contains(id))
      || self.avoid_artists.contains(&normalize_artist_name(&artist))
      || autoplay_artists(&artist)
        .iter()
        .any(|name| self.avoid_artists.contains(&normalize_artist_name(name)))
      || self.disliked.contains(&track.canonical_id(&self.platform))
  }
}

/// A YouTube video with a title and an artist: without id, the seed would cost a search.
fn can_seed(track: &Track, platform: &str) -> bool {
  let platform = track
    .platform
    .as_deref()
    .filter(|name| !name.is_empty())
    .unwrap_or(platform);
  matches!(platform, "youtube" | "ytmusic")
    && track.id.as_deref().is_some_and(is_youtube_id)
    && !track.title.as_deref().unwrap_or("").is_empty()
    && !artist_of(track).is_empty()
}

/// Too few listens to tell what the listener likes.
#[must_use]
pub fn starting_out(stats: &ListenStats) -> bool {
  let mut plays: u64 = 0;
  // Stops at the threshold: the home asks on every draw.
  stats.tracks.values().all(|stat| {
    plays = plays.saturating_add(stat.plays);
    plays < STARTER_LISTENS
  })
}

fn starter_seed(artist: &StarterArtist) -> Track {
  Track {
    artist: Some(artist.name.clone()),
    extra: Map::from_iter([(ARTIST_ID.to_string(), json!(artist.ytm_id))]),
    ..Track::default()
  }
}

/// The artist id of a [`starter_seed`]; a song is never one, whatever its extra keys say.
fn starter_id(seed: &Track) -> Option<&str> {
  seed
    .extra
    .get(ARTIST_ID)
    .filter(|_| seed.id.is_none())
    .and_then(Value::as_str)
}

/// FNV-1a: the same draw all day long, across restarts.
fn draw(day: &str, refresh: i64, key: &str) -> u64 {
  day
    .bytes()
    .chain(refresh.to_le_bytes())
    .chain(key.bytes())
    .fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
      (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Six seeds at most, one per artist: the artists picked on the home card while the listener is unknown, then two
/// songs not heard for a month, two recent ones, two likes, then any of them for the places left.
#[must_use]
pub fn choose_seeds(
  data: &UserData,
  stats: &ListenStats,
  rules: &Rules,
  day: &str,
  refresh: i64,
  now_ms: i64,
) -> Vec<Track> {
  let platform = data.platform.as_str();
  let old = |at: i64| now_ms.saturating_sub(at) > FORGOTTEN_MS;
  let history: HashSet<String> = data
    .history
    .iter()
    .map(|track| track.canonical_id(platform))
    .collect();
  let forgotten_likes = data.favorites.iter().filter(|track| {
    let id = track.canonical_id(platform);
    !history.contains(&id)
      && track.added_at.is_some_and(old)
      && stats.tracks.get(&id).is_none_or(|stat| old(stat.age()))
  });
  let forgotten_stats: Vec<Track> = stats
    .tracks
    .values()
    .filter(|stat| stat.last > 0 && old(stat.age()))
    .map(crate::listen_stats::Stat::track)
    .collect();
  let forgotten: Vec<&Track> = forgotten_likes.chain(&forgotten_stats).collect();
  let recent: Vec<&Track> = data
    .history
    .iter()
    .take(RECENT)
    .filter(|track| !track.played_at.is_some_and(old))
    // The history dates launches: a song left early since its last listen is no taste signal.
    .filter(|track| {
      stats
        .tracks
        .get(&track.canonical_id(platform))
        .is_none_or(|stat| stat.last_skip <= stat.last)
    })
    .collect();
  let likes: Vec<&Track> = data.favorites.iter().collect();
  let mut buckets = [forgotten, recent, likes];
  for bucket in &mut buckets {
    bucket.retain(|track| {
      can_seed(track, platform) && !data.is_blocked(track) && !rules.refused(track)
    });
    bucket.sort_by_cached_key(|track| draw(day, refresh, &track.canonical_id(platform)));
  }
  let mut rest: Vec<&Track> = buckets.concat();
  rest.sort_by_cached_key(|track| draw(day, refresh, &track.canonical_id(platform)));

  let mut seeds: Vec<Track> = Vec::new();
  let mut used: HashSet<String> = HashSet::new();
  if starting_out(stats) {
    for track in data.starter_artists.iter().map(starter_seed) {
      if !data.is_blocked(&track) && !rules.refused(&track) {
        used.insert(format!("a:{}", artist_of(&track)));
        seeds.push(track);
      }
    }
  }
  let mut take = |from: &[&Track], count: usize, seeds: &mut Vec<Track>| {
    let mut taken = 0;
    for track in from {
      if taken == count || seeds.len() == SEEDS {
        break;
      }
      let artist = format!("a:{}", artist_of(track));
      let id = track.canonical_id(platform);
      let work = format!("w:{}", work_of(track));
      if used.contains(&artist) || used.contains(&id) || used.contains(&work) {
        continue;
      }
      used.extend([artist, id, work]);
      seeds.push((*track).clone());
      taken += 1;
    }
  };
  for bucket in &buckets {
    take(bucket, SEEDS_PER_BUCKET, &mut seeds);
  }
  take(&rest, SEEDS, &mut seeds);
  seeds
}

/// One request per seed, everything the answers are filtered with, and the request this answers.
#[derive(Debug, Clone, PartialEq)]
pub struct Job {
  pub token: u64,
  pub day: String,
  pub refresh: i64,
  pub seeds: Vec<Track>,
  pub avoid: Value,
  pub rules: Rules,
}

impl Job {
  /// Body of `/api/radio` for a seed: the radio of its artist if the song has none.
  #[must_use]
  pub fn body(&self, seed: &Track) -> Value {
    let mut body = json!({
      "videoId": seed.id,
      "artist": seed.artist,
      "title": seed.title,
      "limit": RADIO_LIMIT,
      "youtubeOnly": true,
      "artistFallback": true,
      "avoid": self.avoid,
    });
    if let Some(id) = starter_id(seed) {
      body[ARTIST_ID] = json!(id);
      body["limit"] = json!(STARTER_LIMIT);
    }
    body
  }

  /// Asks the radios one after the other, and stops after two failures in a row. `call` returns no track on
  /// failure. No answer at all: an empty row, which replaces nothing.
  pub async fn run<F>(self, call: impl Fn(String) -> F) -> SongMixes
  where
    F: Future<Output = Vec<Track>>,
  {
    let mut pages = Vec::new();
    let mut failures = 0;
    for seed in &self.seeds {
      let mut page = call(self.body(seed).to_string()).await;
      failures = if page.is_empty() { failures + 1 } else { 0 };
      // The radio of a picked artist barely changes: each refresh starts it elsewhere. The first row keeps its start,
      // the songs closest to the artist.
      if let Some(id) = starter_id(seed)
        && self.refresh > 0
        && !page.is_empty()
      {
        let turn = draw(&self.day, self.refresh, id) % page.len() as u64;
        page.rotate_left(turn as usize);
      }
      pages.push(page);
      if failures == MAX_FAILURES {
        break;
      }
    }
    let (tracks, because) = assemble(&self.seeds, pages, &self.rules);
    SongMixes {
      day: Some(self.day),
      source: Some("local".to_string()),
      refresh: self.refresh,
      tracks,
      because,
    }
  }
}

/// The new songs of each radio, in the order of the seeds, each seed having its share of the row, and the artist
/// each song comes from.
fn assemble(
  seeds: &[Track],
  pages: Vec<Vec<Track>>,
  rules: &Rules,
) -> (Vec<Track>, BTreeMap<String, String>) {
  let mut ids: HashSet<String> = HashSet::new();
  let mut works: HashSet<String> = HashSet::new();
  for seed in seeds {
    ids.insert(seed.canonical_id(&rules.platform));
    works.insert(work_of(seed));
  }
  // Whole columns only: the first seeds take the ones left over.
  let (each, left) = (
    SONG_MIX_MAX / COLUMN / seeds.len().max(1),
    SONG_MIX_MAX / COLUMN % seeds.len().max(1),
  );
  let mut artists: HashMap<String, usize> = HashMap::new();
  let mut out: Vec<Track> = Vec::new();
  let mut because = BTreeMap::new();
  for (rank, (seed, page)) in seeds.iter().zip(pages).enumerate() {
    let share = COLUMN * (each + usize::from(rank < left)).max(1);
    let artist = seed.artist.as_deref().unwrap_or("");
    // A picked artist keeps their whole name: "Simon & Garfunkel" is one of them.
    let reason = if starter_id(seed).is_some() {
      artist.to_string()
    } else {
      autoplay_artists(&strip_youtube_topic(artist))
        .into_iter()
        .next()
        .unwrap_or_default()
    };
    let mut found = 0;
    for track in page {
      if found == share || out.len() == SONG_MIX_MAX {
        break;
      }
      let id = track.canonical_id(&rules.platform);
      let work = work_of(&track);
      let artist = artist_of(&track);
      if ids.contains(&id)
        || works.contains(&work)
        || artists.get(&artist).copied().unwrap_or(0) >= PER_ARTIST
        || artists_of(&track)
          .iter()
          .any(|name| rules.known.contains(name))
        || !rules.fresh(&track)
      {
        continue;
      }
      ids.insert(id);
      works.insert(work);
      *artists.entry(artist).or_default() += 1;
      because.extend(track.id.clone().map(|id| (id, reason.clone())));
      out.push(track);
      found += 1;
    }
  }
  (out, because)
}

/// The columns of the row: at most [`COLUMN`] neighbours of the same reason, and that reason.
#[must_use]
pub fn columns<'a>(
  tracks: &[Track],
  because: &'a BTreeMap<String, String>,
) -> Vec<(Range<usize>, Option<&'a str>)> {
  let mut out: Vec<(Range<usize>, Option<&str>)> = Vec::new();
  for (index, track) in tracks.iter().enumerate() {
    let reason = track
      .id
      .as_deref()
      .and_then(|id| because.get(id))
      .map(String::as_str);
    match out.last_mut() {
      Some((range, last)) if *last == reason && range.len() < COLUMN => range.end += 1,
      _ => out.push((index..index + 1, reason)),
    }
  }
  out
}

impl App {
  /// The engine has answered the "For you" row, or never will.
  pub(crate) const fn for_you_answered(&self, _answered: bool) -> Vec<Effect> {
    Vec::new()
  }
}

#[cfg(test)]
#[path = "song_mixes_tests.rs"]
mod tests;
