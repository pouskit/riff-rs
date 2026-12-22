//! Daily mixes: the artists of the taste profile grouped by likeness, one mix per group. Two artists are alike when
//! the YouTube Music radio of one plays the other, or when both radios play the same artists.

use crate::app::MixJob;
use crate::library::{autoplay_artists, normalize_artist_name, value_text};
use crate::user_data::{Track, is_youtube_id};
use riff_core::util::strip_youtube_topic;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

const MAX_ARTISTS: usize = 28;
const MIN_ARTISTS: usize = 4;
const MAX_MIXES: usize = 5;
const SEEDS_PER_ARTIST: usize = 2;
const SEEDS_PER_MIX: usize = 6;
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

/// First song of each artist, then the second ones.
fn seeds_of(artists: &[&MixArtist]) -> Vec<Value> {
  (0..SEEDS_PER_ARTIST)
    .flat_map(|rank| {
      artists
        .iter()
        .filter_map(move |artist| artist.seeds.get(rank))
    })
    .take(SEEDS_PER_MIX)
    .cloned()
    .collect()
}

/// Generation of the mixes of a day.
#[derive(Debug, Clone, PartialEq)]
pub struct Job {
  pub artists: Vec<MixArtist>,
  /// Body of `/api/vibe` shared by the mixes, without the seeds.
  pub body: Value,
}

impl Job {
  /// Mixes at most.
  #[must_use]
  pub fn planned(&self) -> usize {
    mix_count(self.artists.len())
  }

  /// Asks the radios one after the other, then groups the artists. `call` returns no track on failure.
  pub async fn plan<F>(self, call: impl Fn(String) -> F) -> Vec<MixJob>
  where
    F: Future<Output = Vec<Track>>,
  {
    let mut radios = Vec::new();
    let mut failures = 0;
    for artist in self.artists.iter().take(MAX_RADIOS) {
      let mut radio = Radio::new();
      // Without a video id, the radio would cost a search.
      if failures < MAX_FAILURES
        && let Some(body) = radio_body(artist)
      {
        let tracks = call(body.to_string()).await;
        failures = if tracks.is_empty() { failures + 1 } else { 0 };
        radio = tracks
          .iter()
          .flat_map(|track| names_of(track.artist.as_deref().unwrap_or("")))
          .collect();
        for own in names_of(&artist.name) {
          radio.remove(&own);
        }
      }
      radios.push(radio);
    }
    group(&self.artists, &radios)
      .into_iter()
      .enumerate()
      .map(|(index, group)| {
        let artists: Vec<&MixArtist> = group.iter().map(|&at| &self.artists[at]).collect();
        let mut body = self.body.clone();
        body["seeds"] = json!(seeds_of(&artists));
        MixJob {
          id: format!("daily-mix-{}", index + 1),
          title: format!("Daily Mix {}", index + 1),
          artists: artists.iter().map(|artist| artist.name.clone()).collect(),
          body: body.to_string(),
        }
      })
      .collect()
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
