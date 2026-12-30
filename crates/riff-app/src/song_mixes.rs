//! "For you" home row. The engine draws it on this computer (`taste.rs`); only a new listener who picked artists on
//! the home card, and whom the engine cannot serve yet, gets it from the radios of those artists.

use crate::app::{App, Effect};
use crate::library::{autoplay_artists, normalize_artist_name};
use crate::listen_stats::ListenStats;
use crate::taste::{self, Proposal, song_id};
use crate::update::toast_effect;
use crate::user_data::{
  SONG_MIX_MAX, SOURCE_LOCAL, SOURCE_TASTE, STARTER_ARTISTS_MAX, SongMixes, StarterArtist, Track,
  UserData,
};
use riff_core::discovery::{LikedWorks, base_track_key};
use riff_core::util::{get_track_normalized_key, strip_youtube_topic};
use riff_taste::{SongId, Why};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

/// Fewer songs than this do not replace the row.
pub const SONG_MIX_MIN: usize = 8;
/// Counted listens from which the artists picked on the home card no longer seed the row.
pub const STARTER_LISTENS: u64 = 30;
const PER_ARTIST: usize = 3;
/// Songs of a column of the row, all of the same reason.
pub const COLUMN: usize = 4;
/// Songs of one reason below which they go with the others.
const REASON_MIN: usize = 3;
/// Radios failing in a row before the others are not asked.
const MAX_FAILURES: usize = 2;
/// Said when "Radio" finds nothing to play.
pub const NOTHING_YET: &str = "Listen to a few songs first: For you learns from them.";
/// Reason of a song of the library never played, where an artist's name is expected.
pub const FROM_LIBRARY: &str = "";
/// Reason of a song proposed by the YouTube Music account: no artist is named so.
pub const FROM_ACCOUNT: &str = "\n";
/// Radio of a picked artist: alone, it fills the row, and a refresh must find other songs in it.
const STARTER_LIMIT: u32 = 50;

pub(crate) fn work_of(track: &Track) -> String {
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
      disliked: stats
        .tracks
        .iter()
        .filter(|(_, stat)| stat.disliked())
        .map(|(key, _)| key.clone())
        .collect(),
      ..Self::avoiding(avoid)
    }
  }

  /// The `avoid` lists alone: nothing of the listener.
  pub(crate) fn avoiding(avoid: &Value) -> Self {
    let strings = |key: &str| {
      avoid[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    };
    Self {
      avoid_keys: strings("keys").map(str::to_string).collect(),
      avoid_artists: strings("artists").map(normalize_artist_name).collect(),
      ..Self::default()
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

/// The artists picked on the home card which may still be asked.
#[must_use]
pub fn choose_seeds(data: &UserData, rules: &Rules) -> Vec<StarterArtist> {
  data
    .starter_artists
    .iter()
    .filter(|artist| {
      let track = Track {
        artist: Some(artist.name.clone()),
        ..Track::default()
      };
      !data.is_blocked(&track) && !rules.refused(&track)
    })
    .take(STARTER_ARTISTS_MAX)
    .cloned()
    .collect()
}

/// One request per seed, everything the answers are filtered with, and the request this answers.
#[derive(Debug, Clone, PartialEq)]
pub struct Job {
  pub token: u64,
  pub day: String,
  pub refresh: i64,
  pub seeds: Vec<StarterArtist>,
  pub avoid: Value,
  pub rules: Rules,
}

impl Job {
  /// Body of `/api/radio` for a picked artist: their radio, found from their page.
  #[must_use]
  pub fn body(&self, seed: &StarterArtist) -> Value {
    json!({
      "videoId": null,
      "artist": seed.name,
      "artistId": seed.ytm_id,
      "title": null,
      "limit": STARTER_LIMIT,
      "youtubeOnly": true,
      "artistFallback": true,
      "avoid": self.avoid,
    })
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
      if self.refresh > 0 && !page.is_empty() {
        let turn = draw(&self.day, self.refresh, &seed.ytm_id) % page.len() as u64;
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
      source: Some(SOURCE_LOCAL.to_string()),
      refresh: self.refresh,
      tracks,
      because,
    }
  }
}

/// The new songs of each radio, in the order of the seeds, each seed having its share of the row, and the artist
/// each song comes from.
fn assemble(
  seeds: &[StarterArtist],
  pages: Vec<Vec<Track>>,
  rules: &Rules,
) -> (Vec<Track>, BTreeMap<String, String>) {
  let mut ids: HashSet<String> = HashSet::new();
  let mut works: HashSet<String> = HashSet::new();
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
      because.extend(track.id.clone().map(|id| (id, seed.name.clone())));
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

/// Songs of one reason follow each other: reasons of three songs or more first, in the order of their best song, then
/// the others together. No column is left with one song but the last of the row.
pub(crate) fn arrange(
  songs: Vec<(Track, Option<String>)>,
) -> (Vec<Track>, BTreeMap<String, String>) {
  let mut groups: Vec<((bool, String), Vec<usize>)> = Vec::new();
  for (index, (track, reason)) in songs.iter().enumerate() {
    // Without an id, the header of its column could not be found again.
    let Some(reason) = reason.as_deref().filter(|_| track.id.is_some()) else {
      continue;
    };
    let key = (reason == FROM_LIBRARY, normalize_artist_name(reason));
    match groups.iter_mut().find(|(known, _)| *known == key) {
      Some((_, at)) => at.push(index),
      None => groups.push((key, vec![index])),
    }
  }
  let mut slots: Vec<_> = songs.into_iter().map(Some).collect();
  let mut tracks = Vec::with_capacity(slots.len());
  let mut because = BTreeMap::new();
  for (_, mut at) in groups {
    if at.len() < REASON_MIN {
      continue;
    }
    if at.len() % COLUMN == 1 {
      at.pop();
    }
    let mut reason = None;
    for index in at {
      if let Some((track, own)) = slots.get_mut(index).and_then(Option::take) {
        // One spelling of the artist for the whole group.
        let shown = reason.get_or_insert(own.unwrap_or_default());
        because.extend(track.id.clone().map(|id| (id, shown.clone())));
        tracks.push(track);
      }
    }
  }
  tracks.extend(slots.into_iter().flatten().map(|(track, _)| track));
  (tracks, because)
}

/// The question of "For you" the engine is working on.
#[derive(Debug, Clone, PartialEq)]
pub struct Asked {
  /// `songs_token` when it was asked: any other since, and its answer is dropped.
  pub token: u64,
  pub day: String,
  pub refresh: i64,
  /// Asked by the home being shown again: no request and no message if it brings nothing.
  pub quiet: bool,
}

impl App {
  /// The engine has answered the "For you" row, or never will.
  pub(crate) fn for_you_answered(&mut self, answered: bool) -> Vec<Effect> {
    let Some(asked) = self.ui.home.songs_asked.take() else {
      return Vec::new();
    };
    // Replaced data, another switch or the account since.
    if asked.token != self.ui.home.songs_token || !self.ui.home.songs_busy {
      return Vec::new();
    }
    let mut effects = if answered {
      self.for_you_drawn(asked)
    } else {
      self.for_you_lost(asked.quiet)
    };
    effects.extend(self.home_settled());
    effects
  }

  fn for_you_drawn(&mut self, asked: Asked) -> Vec<Effect> {
    let (tracks, because) = arrange(self.reasons(self.taste_list(taste::FOR_YOU)));
    if tracks.len() < SONG_MIX_MIN {
      let wanted = self.ui.home.radio_wanted;
      if asked.quiet && !wanted {
        self.ui.home.songs_busy = false;
        return Vec::new();
      }
      if let Some(effect) = self.starter_radios(&asked) {
        return vec![effect];
      }
    }
    let mixes = SongMixes {
      day: Some(asked.day),
      source: Some(SOURCE_TASTE.to_string()),
      refresh: asked.refresh,
      tracks,
      because,
    };
    self.song_mixes_ready(asked.token, mixes)
  }

  /// The radios of the artists of the home card, for a listener the engine does not know yet.
  fn starter_radios(&mut self, asked: &Asked) -> Option<Effect> {
    if self.ui.home.offline || !starting_out(&self.stats) {
      return None;
    }
    let avoid = self.data.wave_avoid(self.clock.ms());
    let rules = Rules::new(&self.data, &self.stats, &avoid);
    let seeds = choose_seeds(&self.data, &rules);
    (!seeds.is_empty()).then(|| {
      Effect::GenerateSongMixes(Box::new(Job {
        token: asked.token,
        day: asked.day.clone(),
        refresh: asked.refresh,
        seeds,
        avoid,
        rules,
      }))
    })
  }

  /// The engine failed: the row stays as it is, and a "Radio" waiting for it is given up.
  fn for_you_lost(&mut self, quiet: bool) -> Vec<Effect> {
    self.ui.home.songs_busy = false;
    if !quiet {
      self.ui.home.starter.failed = !self.data.starter_artists.is_empty();
    }
    if std::mem::take(&mut self.ui.home.radio_wanted) && self.song_tracks().is_empty() {
      return vec![toast_effect("Couldn't load recommendations")];
    }
    Vec::new()
  }

  /// Each song of the engine's answer, with the reason its column will name.
  pub(crate) fn reasons(&self, list: &[Proposal]) -> Vec<(Track, Option<String>)> {
    let sources: HashSet<&SongId> = list
      .iter()
      .filter_map(|one| match &one.pick.why {
        Why::Beside(source) => Some(source),
        _ => None,
      })
      .collect();
    let named = self.artists_named(&sources);
    list
      .iter()
      .map(|one| {
        let reason = match &one.pick.why {
          Why::Beside(source) => named.get(source).cloned(),
          Why::Library => Some(FROM_LIBRARY.to_string()),
          Why::Signal(_) => None,
          Why::Guest => Some(FROM_ACCOUNT.to_string()),
        };
        (one.track.clone(), reason)
      })
      .collect()
  }

  /// First artist of each of these songs: of the library, else of the log, else of the reserve. None for a blocked one.
  fn artists_named<'a>(&self, ids: &HashSet<&'a SongId>) -> HashMap<&'a SongId, String> {
    let data = &self.data;
    // Most tracks are told apart by their raw id, which costs nothing to compare.
    let raw: HashSet<&str> = ids
      .iter()
      .filter_map(|id| Some(id.as_str().split_once(':')?.1))
      .collect();
    let owned: HashMap<SongId, &str> = data
      .favorites
      .iter()
      .chain(&data.local_files)
      .chain(data.playlists.iter().flat_map(|playlist| &playlist.tracks))
      .chain(&data.history)
      .filter(|track| track.id.as_deref().is_none_or(|id| raw.contains(id)))
      .filter_map(|track| Some((song_id(track, &data.platform), track.artist.as_deref()?)))
      .collect();
    ids
      .iter()
      .filter_map(|&id| {
        let artist = owned
          .get(id)
          .map(|&artist| artist.to_string())
          .or_else(|| self.journal.log.song(id).map(|info| info.artist.clone()))
          .or_else(|| self.reserve.song(id).map(|song| song.artist))?;
        let first = autoplay_artists(&strip_youtube_topic(&artist))
          .into_iter()
          .next()?;
        (!first.eq_ignore_ascii_case("unknown artist") && !data.is_artist_blocked(&first))
          .then_some((id, first))
      })
      .collect()
  }

  /// Title and first artist of this song, known as in [`App::artists_named`]. None for a blocked one.
  pub(crate) fn song_named(&self, id: &SongId) -> Option<(String, String)> {
    let artist = self.artists_named(&HashSet::from([id])).remove(id)?;
    let track = self.tracks_of_songs(&[id]).pop().flatten();
    let title = match track {
      Some(track) if self.data.is_blocked(&track) => return None,
      Some(track) => track.title,
      None => None,
    };
    let title = title
      .or_else(|| self.journal.log.song(id).map(|info| info.title.clone()))
      .or_else(|| self.reserve.song(id).map(|song| song.title))?;
    (!title.is_empty()).then_some((title, artist))
  }

  /// Every track of the row plays without network.
  #[must_use]
  pub(crate) fn row_plays_offline(&self) -> bool {
    self
      .song_tracks()
      .iter()
      .all(|track| track.is_local() || track.is_cached || self.offline_has(track))
  }

  /// The home is shown again with an empty row: the reserve may hold songs by now.
  pub(crate) fn retry_for_you(&mut self) {
    if !self.song_tracks().is_empty() || self.ui.home.songs_busy {
      return;
    }
    let failed = self.ui.home.starter.failed;
    self.generate_song_mixes(false);
    self.ui.home.starter.failed = failed;
    if let Some(asked) = &mut self.ui.home.songs_asked {
      asked.quiet = true;
    }
  }
}

#[cfg(test)]
#[path = "song_mixes_tests.rs"]
mod tests;
