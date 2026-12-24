//! Daily mixes: the artists of the taste profile grouped by likeness, one mix per group. Two artists are alike when
//! the YouTube Music radio of one plays the other, or when both radios play the same artists. The songs of those
//! radios fill the mixes.

use crate::app::MixJob;
use crate::library::{autoplay_artists, normalize_artist_name, value_text};
use crate::song_mixes::{Rules, artist_of};
use crate::user_data::{Track, is_youtube_id};
use riff_core::discovery::base_track_key;
use riff_core::util::strip_youtube_topic;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

const MAX_ARTISTS: usize = 28;
const MIN_ARTISTS: usize = 4;
const MAX_MIXES: usize = 5;
const SEEDS_PER_ARTIST: usize = 2;
/// Songs of a mix.
pub const MIX_LIMIT: usize = 20;
/// A mix with fewer songs is not kept.
pub const MIX_MIN_TRACKS: usize = 8;
/// Songs of the same artist in a mix.
const PER_ARTIST: usize = 3;
/// Artists that join the leader of a mix.
const MATES: usize = 3;
/// Radios asked at most, one per artist, the best loved first.
const MAX_RADIOS: usize = 12;
/// Radios failing in a row before the others are not asked.
const MAX_FAILURES: usize = 2;
const RADIO_LIMIT: u32 = 25;
/// Likeness under which two artists do not share a mix. Measured on 12 artists of 4 styles (2026-12-22): 0 between
/// styles, 0.25 to 2.45 within one.
const ALIKE: f64 = 0.2;
/// A shorter radio says nothing about the artists two radios share.
const MIN_RADIO_ARTISTS: usize = 5;

#[derive(Debug, Clone, PartialEq)]
pub struct MixArtist {
  pub name: String,
  pub seeds: Vec<Value>,
}

/// Normalized names of the artists played by a radio.
type Radio = HashSet<String>;

/// Artists of the profile, the heaviest first. Empty if there are too few of them for a mix.
#[must_use]
pub fn rank_artists(profile: &Value) -> Vec<MixArtist> {
  let mut artists: Vec<(MixArtist, f64)> = Vec::new();
  let mut positions: HashMap<String, usize> = HashMap::new();
  for seed in profile["seeds"].as_array().into_iter().flatten() {
    let name = value_text(seed, "artist");
    let normalized = normalize_artist_name(name);
    if normalized.is_empty() {
      continue;
    }
    let at = *positions.entry(normalized).or_insert_with(|| {
      let artist = MixArtist {
        name: name.to_string(),
        seeds: Vec::new(),
      };
      artists.push((artist, 0.0));
      artists.len() - 1
    });
    let (artist, weight) = &mut artists[at];
    if artist.seeds.len() < SEEDS_PER_ARTIST {
      *weight += seed["weight"].as_f64().unwrap_or(0.0);
      artist.seeds.push(seed.clone());
    }
  }
  if artists.len() < MIN_ARTISTS {
    return Vec::new();
  }
  artists.sort_by(|a, b| b.1.total_cmp(&a.1));
  artists.truncate(MAX_ARTISTS);
  artists.into_iter().map(|(artist, _)| artist).collect()
}

/// Mixes planned for this many artists.
fn mix_count(artists: usize) -> usize {
  (artists / 2).min(MAX_MIXES)
}

fn names_of(artist: &str) -> impl Iterator<Item = String> {
  autoplay_artists(&strip_youtube_topic(artist))
    .into_iter()
    .map(|name| normalize_artist_name(&name))
    .filter(|name| !name.is_empty())
}

/// 1 for each of the two radios that plays the other artist, plus the share of artists both radios have.
fn likeness(a: (&Radio, &Radio), b: (&Radio, &Radio)) -> f64 {
  let ((names_a, radio_a), (names_b, radio_b)) = (a, b);
  let plays = |radio: &Radio, names: &Radio| f64::from(u8::from(!radio.is_disjoint(names)));
  let shorter = radio_a.len().min(radio_b.len());
  let shared = if shorter < MIN_RADIO_ARTISTS {
    0.0
  } else {
    radio_a.intersection(radio_b).count() as f64 / shorter as f64
  };
  plays(radio_a, names_b) + plays(radio_b, names_a) + shared
}

/// Places of the artists of each mix, in the order of the weights. `radios` follows `artists`, and may be shorter.
/// Without any likeness known, the artists are dealt by weight.
fn group(artists: &[MixArtist], radios: &[Radio]) -> Vec<Vec<usize>> {
  let count = mix_count(artists.len());
  let names: Vec<Radio> = artists
    .iter()
    .map(|artist| names_of(&artist.name).collect())
    .collect();
  let none = Radio::new();
  let of = |at: usize| (&names[at], radios.get(at).unwrap_or(&none));
  let mut groups: Vec<Vec<usize>> = Vec::new();
  let mut alone: Vec<usize> = Vec::new();
  let mut left: Vec<usize> = (0..artists.len()).collect();
  while groups.len() < count && !left.is_empty() {
    let leader = left.remove(0);
    let mut mates: Vec<(f64, usize)> = left
      .iter()
      .map(|&other| (likeness(of(leader), of(other)), other))
      .filter(|(score, _)| *score >= ALIKE)
      .collect();
    // Stable: the heaviest first among equals.
    mates.sort_by(|a, b| b.0.total_cmp(&a.0));
    mates.truncate(MATES);
    if mates.is_empty() {
      alone.push(leader);
      continue;
    }
    left.retain(|other| !mates.iter().any(|(_, mate)| mate == other));
    let mates = mates.into_iter().map(|(_, mate)| mate);
    groups.push(std::iter::once(leader).chain(mates).collect());
  }
  if groups.is_empty() {
    return (0..count)
      .map(|mix| (mix..artists.len()).step_by(count).collect())
      .collect();
  }
  // An artist like no other gets its own mix rather than a place among strangers.
  let free = count - groups.len();
  groups.extend(alone.into_iter().take(free).map(|artist| vec![artist]));
  groups.sort_by_key(|group| group[0]);
  groups
}

/// Normalized names each radio plays, without the artist it was asked for.
fn likeness_sets(artists: &[MixArtist], pages: &[Vec<Track>]) -> Vec<Radio> {
  artists
    .iter()
    .zip(pages)
    .map(|(artist, tracks)| {
      let mut radio: Radio = tracks
        .iter()
        .flat_map(|track| names_of(track.artist.as_deref().unwrap_or("")))
        .collect();
      for own in names_of(&artist.name) {
        radio.remove(&own);
      }
      radio
    })
    .collect()
}

/// The songs of the radios of each group, one radio after the other, as mixes. A song enters one mix of the day
/// only; a group left with too few songs has none.
fn fill(
  artists: &[MixArtist],
  pages: &[Vec<Track>],
  groups: &[Vec<usize>],
  rules: &Rules,
) -> Vec<MixJob> {
  let work_of = |track: &Track| {
    base_track_key(
      track.artist.as_deref().unwrap_or(""),
      track.title.as_deref().unwrap_or(""),
    )
  };
  let mut ids: HashSet<String> = HashSet::new();
  let mut works: HashSet<String> = HashSet::new();
  let mut mixes: Vec<MixJob> = Vec::new();
  for group in groups {
    let (mut mix_ids, mut mix_works) = (ids.clone(), works.clone());
    let mut per_artist: HashMap<String, usize> = HashMap::new();
    let mut radios: Vec<_> = group
      .iter()
      .filter_map(|&at| pages.get(at))
      .map(|page| page.iter())
      .collect();
    let mut tracks = Vec::new();
    loop {
      let before = tracks.len();
      for radio in &mut radios {
        if tracks.len() == MIX_LIMIT {
          break;
        }
        let next = radio.find(|track| {
          rules.fresh(track)
            && !mix_ids.contains(track.id.as_deref().unwrap_or(""))
            && !mix_works.contains(&work_of(track))
            && per_artist.get(&artist_of(track)).copied().unwrap_or(0) < PER_ARTIST
        });
        if let Some(track) = next {
          mix_ids.extend(track.id.clone());
          mix_works.insert(work_of(track));
          *per_artist.entry(artist_of(track)).or_default() += 1;
          tracks.push(track.clone());
        }
      }
      if tracks.len() == before {
        break;
      }
    }
    if tracks.len() < MIX_MIN_TRACKS {
      continue;
    }
    (ids, works) = (mix_ids, mix_works);
    let number = mixes.len() + 1;
    mixes.push(MixJob {
      id: format!("daily-mix-{number}"),
      title: format!("Daily Mix {number}"),
      artists: group.iter().map(|&at| artists[at].name.clone()).collect(),
      tracks,
    });
  }
  mixes
}

/// Generation of the mixes of a day.
#[derive(Debug, Clone, PartialEq)]
pub struct Job {
  pub artists: Vec<MixArtist>,
  /// What no mix holds, as in "For you".
  pub rules: Rules,
}

impl Job {
  /// Mixes at most.
  #[must_use]
  pub fn planned(&self) -> usize {
    mix_count(self.artists.len())
  }

  /// Asks the radios one after the other, groups the artists and fills their mixes. `call` returns no track on
  /// failure.
  pub async fn plan<F>(self, call: impl Fn(String) -> F) -> Vec<MixJob>
  where
    F: Future<Output = Vec<Track>>,
  {
    let pages = self.read(call).await;
    let groups = group(&self.artists, &likeness_sets(&self.artists, &pages));
    fill(&self.artists, &pages, &groups, &self.rules)
  }

  /// The radios of the best loved artists, in their order.
  async fn read<F>(&self, call: impl Fn(String) -> F) -> Vec<Vec<Track>>
  where
    F: Future<Output = Vec<Track>>,
  {
    let mut pages = Vec::new();
    let mut failures = 0;
    for artist in self.artists.iter().take(MAX_RADIOS) {
      let mut page = Vec::new();
      // Without a video id, the radio would cost a search.
      if failures < MAX_FAILURES
        && let Some(body) = radio_body(artist)
      {
        page = call(body.to_string()).await;
        failures = if page.is_empty() { failures + 1 } else { 0 };
      }
      pages.push(page);
    }
    pages
  }
}

/// Body of `/api/radio` for the first YouTube song of the artist: YouTube Music only, never Deezer.
fn radio_body(artist: &MixArtist) -> Option<Value> {
  let seed = artist.seeds.iter().find(|seed| {
    matches!(value_text(seed, "platform"), "youtube" | "ytmusic")
      && is_youtube_id(value_text(seed, "id"))
  })?;
  Some(json!({
    "videoId": seed["id"],
    "artist": seed["artist"],
    "title": seed["title"],
    "limit": RADIO_LIMIT,
    "youtubeOnly": true,
  }))
}

#[cfg(test)]
#[path = "daily_mixes_tests.rs"]
mod tests;
