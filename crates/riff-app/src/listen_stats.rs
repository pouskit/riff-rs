//! Local listening statistics (`listen-stats.json`): qualified plays and early skips per track.

use crate::listen_months::MonthKey;
use crate::player::Asked;
use crate::user_data::Track;
use riff_core::persist::{Loaded, Store};
use riff_core::services::takeout::Listened;
use riff_taste::{End, Moment};
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "listen-stats.json";
pub(crate) const VERSION: u64 = 1;
pub const MAX_TRACKS: usize = 2000;
const MAX_TEXT: usize = 300;
const MAX_KEY: usize = 600;
/// A listen counts after this many seconds actually heard, or half of a shorter track.
const QUALIFY_SECS: f64 = 30.0;
/// A larger step between two positions is a seek.
const MAX_TICK: f64 = 2.5;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stat {
  pub title: String,
  pub artist: String,
  pub id: String,
  pub platform: String,
  pub duration: u64,
  pub plays: u64,
  pub skips: u64,
  pub first: i64,
  pub last: i64,
  pub last_skip: i64,
  /// Its listens came from an imported history: not heard on this computer.
  #[serde(skip_serializing_if = "std::ops::Not::not")]
  pub imported: bool,
}

impl Stat {
  /// Skipped at least twice and more often than heard: never a seed nor a suggestion.
  #[must_use]
  pub const fn disliked(&self) -> bool {
    self.skips >= 2 && self.skips > self.plays
  }

  #[must_use]
  pub fn track(&self) -> Track {
    let text = |value: &str| Some(value.to_string()).filter(|value| !value.is_empty());
    Track {
      id: text(&self.id),
      title: text(&self.title),
      artist: text(&self.artist),
      platform: text(&self.platform),
      duration: Some(self.duration as f64)
        .filter(|seconds| *seconds > 0.0 && *seconds <= crate::user_data::MAX_TRACK_SECS),
      ..Track::default()
    }
  }

  fn from_value(value: &Value) -> Option<Self> {
    let entry = value.as_object()?;
    let text = |key: &str| {
      cut(
        entry.get(key).and_then(Value::as_str).unwrap_or(""),
        MAX_TEXT,
      )
    };
    let number = |key: &str| -> u64 {
      entry.get(key).map_or(0, |value| {
        value.as_u64().unwrap_or_else(|| {
          value
            .as_f64()
            .filter(|number| number.is_finite() && *number > 0.0)
            .map_or(0, |number| number as u64)
        })
      })
    };
    let date = |key: &str| i64::try_from(number(key)).unwrap_or(i64::MAX);
    Some(Self {
      title: text("title"),
      artist: text("artist"),
      id: text("id"),
      platform: text("platform"),
      duration: number("duration"),
      plays: number("plays"),
      skips: number("skips"),
      first: date("first"),
      last: date("last"),
      last_skip: date("lastSkip"),
      imported: entry.get("imported").and_then(Value::as_bool) == Some(true),
    })
  }

  fn describe(&mut self, track: &Track) {
    let text = |value: &Option<String>| cut(value.as_deref().unwrap_or(""), MAX_TEXT);
    self.title = text(&track.title);
    self.artist = text(&track.artist);
    self.id = text(&track.id);
    self.platform = text(&track.platform);
    if let Some(duration) = track.duration.filter(|d| d.is_finite() && *d > 0.0) {
      self.duration = duration as u64;
    }
  }

  /// Oldest first when the file is full. A track only ever skipped is dated by its last skip.
  pub(crate) fn age(&self) -> i64 {
    self.last.max(self.last_skip)
  }
}

fn cut(text: &str, max: usize) -> String {
  text.chars().take(max).collect()
}

/// Statistics by canonical id.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ListenStats {
  pub tracks: BTreeMap<String, Stat>,
}

impl ListenStats {
  #[must_use]
  pub fn is_empty(&self) -> bool {
    self.tracks.is_empty()
  }

  fn entry(&mut self, track: &Track, platform: &str) -> Option<&mut Stat> {
    let key = track.canonical_id(platform);
    if key.chars().count() > MAX_KEY {
      return None;
    }
    let stat = self.tracks.entry(key).or_default();
    stat.describe(track);
    Some(stat)
  }

  pub fn record_play(&mut self, track: &Track, platform: &str, now_ms: i64) {
    if let Some(stat) = self.entry(track, platform) {
      stat.plays = stat.plays.saturating_add(1);
      if stat.first == 0 {
        stat.first = now_ms;
      }
      stat.last = now_ms;
      self.trim();
    }
  }

  /// The statistic of `key` as it was; `None`: there was none.
  pub fn put_back(&mut self, key: &str, before: Option<Stat>) {
    match before {
      Some(stat) => self.tracks.insert(key.to_string(), stat),
      None => self.tracks.remove(key),
    };
  }

  pub fn record_skip(&mut self, track: &Track, platform: &str, now_ms: i64) {
    if let Some(stat) = self.entry(track, platform) {
      stat.skips = stat.skips.saturating_add(1);
      stat.last_skip = now_ms;
      self.trim();
    }
  }

  /// Listens of an imported history. Only for songs without any listen here: importing twice counts once.
  pub fn import_listens(&mut self, tracks: &[Track], listened: &[Listened], platform: &str) {
    let by_id: HashMap<&str, &Listened> = listened
      .iter()
      .map(|song| (song.id.as_str(), song))
      .collect();
    for track in tracks {
      // A Spotify title goes by its canonical id.
      let heard = track
        .id
        .as_deref()
        .and_then(|video| by_id.get(video))
        .or_else(|| by_id.get(track.canonical_id(platform).as_str()));
      let Some(heard) = heard else {
        continue;
      };
      if let Some(stat) = self.entry(track, platform)
        && stat.plays == 0
      {
        stat.plays = heard.plays;
        stat.first = heard.first;
        stat.last = stat.last.max(heard.last);
        stat.imported = true;
      }
    }
    self.trim();
  }

  fn trim(&mut self) {
    let excess = self.tracks.len().saturating_sub(MAX_TRACKS);
    if excess == 0 {
      return;
    }
    let mut ages: Vec<(i64, String)> = self
      .tracks
      .iter()
      .map(|(key, stat)| (stat.age(), key.clone()))
      .collect();
    ages.sort();
    for (_, key) in ages.into_iter().take(excess) {
      self.tracks.remove(&key);
    }
  }

  /// Starting point without a file: the history dates launches, not listens, so `plays` stays at 0.
  #[must_use]
  pub fn from_history(history: &[Track], platform: &str) -> Self {
    let mut stats = Self::default();
    for track in history {
      if let Some(stat) = stats.entry(track, platform) {
        stat.last = stat.last.max(track.played_at.unwrap_or(0));
        stat.first = stat.last;
      }
    }
    stats.trim();
    stats
  }

  #[must_use]
  pub fn to_json(&self) -> Vec<u8> {
    #[derive(Serialize)]
    struct File<'a> {
      version: u64,
      tracks: &'a BTreeMap<String, Stat>,
    }
    serde_json::to_vec(&File {
      version: VERSION,
      tracks: &self.tracks,
    })
    .unwrap_or_default()
  }

  pub(crate) fn from_map(map: &Map<String, Value>) -> Self {
    let mut stats = Self {
      tracks: map
        .get("tracks")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(key, _)| !key.is_empty() && key.chars().count() <= MAX_KEY)
        .filter_map(|(key, value)| Some((key.clone(), Stat::from_value(value)?)))
        .collect(),
    };
    stats.trim();
    stats
  }

  /// Reads the file. Missing or damaged (set aside): seeded from the history. Unreadable: same, and the store
  /// stays locked. Newer version: left untouched for the whole session.
  #[must_use]
  pub fn load(path: &Path, history: &[Track], platform: &str, now_ms: i64) -> Self {
    let store = Store::for_path(path);
    match store.load_object(u64::try_from(now_ms).unwrap_or(0)) {
      Loaded::Ok(map) => {
        if map
          .get("version")
          .and_then(Value::as_u64)
          .is_some_and(|version| version > VERSION)
        {
          store.lock_writes();
        } else {
          return Self::from_map(&map);
        }
      }
      Loaded::Missing | Loaded::SetAside(_) | Loaded::Locked => {}
    }
    Self::from_history(history, platform)
  }
}

#[must_use]
pub fn path() -> PathBuf {
  riff_core::paths::resolve_data_dir().join(FILE_NAME)
}

/// What sounded of a playback, for the listening log.
#[derive(Debug, Clone, PartialEq)]
pub struct Heard {
  pub track: Track,
  /// First sound.
  pub start: Moment,
  /// Last sound: the silence after it is not listened to.
  pub until_ms: i64,
  /// Seconds of the track heard.
  pub seconds: f64,
  /// Length of the track as the engine measured it, 0 when unknown: the one of the metadata may be a default of 180 s.
  pub duration: f64,
  pub asked: Asked,
  /// Seconds between the last gesture and the first sound.
  pub idle_start: Option<u32>,
  /// The same, at the last reading made while it sounded.
  pub idle_end: Option<u32>,
  /// The sound was off at that reading.
  pub muted: bool,
  /// Added to a playlist or shared while it played.
  pub kept: bool,
}

/// Seconds of the clock between two readings of who is there.
const READ_EVERY_MS: u64 = 10_000;

/// The playback being measured. One per `Player::track_gen`: resolving the stream again keeps it, a repeat of the
/// same track starts a new one.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Listen {
  pub generation: u64,
  /// Already counted as a play or a skip.
  pub done: bool,
  /// Counted as a play: every further second heard goes to the month figures.
  pub counted: bool,
  heard: f64,
  position: Option<f64>,
  /// What the log was not told yet; `None` in silence.
  sound: Option<Heard>,
  /// Why the track is being left, when it is known before what replaces it.
  pub leaving: Option<End>,
  pub asked: Asked,
  pub kept: bool,
  /// Nothing of this playback is noted.
  pub private: bool,
  /// Heard to its end: a private switch turned on now has nothing to take back.
  pub over: bool,
  /// The statistic of the track before this playback counted in it, to give back.
  pub stat_before: Option<Option<Stat>>,
  /// What this playback added to the month figures: month, listens, seconds.
  pub month: Option<(MonthKey, u64, f64)>,
  /// When the gestures were last read for `sound`.
  read_at: Option<i64>,
}

impl Listen {
  #[must_use]
  pub fn new(generation: u64) -> Self {
    Self {
      generation,
      ..Self::default()
    }
  }

  /// The engine reported a position: the track was heard.
  #[must_use]
  pub const fn started(&self) -> bool {
    self.position.is_some()
  }

  /// Seconds actually heard so far.
  #[must_use]
  pub const fn heard(&self) -> f64 {
    self.heard
  }

  /// Seconds to hear before a listen counts. `duration` at 0: unknown.
  #[must_use]
  pub fn threshold(duration: f64) -> f64 {
    if duration > 0.0 {
      QUALIFY_SECS.min(duration / 2.0)
    } else {
      QUALIFY_SECS
    }
  }

  /// Advances with a playback position. `true` once, when the listen qualifies.
  pub fn tick(&mut self, position: f64, duration: f64) -> bool {
    if let Some(previous) = self.position.replace(position) {
      let step = position - previous;
      if step > 0.0 && step < MAX_TICK {
        self.heard += step;
      }
    }
    if self.done || self.heard < Self::threshold(duration) {
      return false;
    }
    self.done = true;
    self.counted = true;
    true
  }

  /// `seconds` of the track were just heard, up to `now`.
  pub fn sounded(&mut self, track: &Track, seconds: f64, duration: f64, now: Moment) {
    if seconds <= 0.0 {
      return;
    }
    let sound = self.sound.get_or_insert_with(|| Heard {
      track: track.clone(),
      start: Moment {
        ms: now.ms - (seconds * 1000.0) as i64,
        ..now
      },
      until_ms: now.ms,
      seconds: 0.0,
      duration: 0.0,
      asked: self.asked,
      idle_start: None,
      idle_end: None,
      muted: false,
      kept: false,
    });
    // A clock set back does not end a listen before its start.
    sound.until_ms = sound.until_ms.max(now.ms);
    sound.seconds += seconds;
    // A stream resolved again may not know its length any more.
    if duration > 0.0 {
      sound.duration = duration;
    }
  }

  /// The gestures are to be read now: at the first sound, then every ten seconds at most.
  #[must_use]
  pub fn reading_due(&self, now_ms: i64) -> bool {
    self.sound.is_some()
      && self
        .read_at
        .is_none_or(|at| now_ms.abs_diff(at) >= READ_EVERY_MS)
  }

  /// `idle` seconds since the last gesture, the sound `muted` or not, while it plays.
  pub fn read(&mut self, idle: Option<u32>, muted: bool, now_ms: i64) {
    let Some(sound) = &mut self.sound else {
      return;
    };
    if self.read_at.replace(now_ms).is_none() {
      sound.idle_start = idle;
    }
    sound.idle_end = idle;
    sound.muted = muted;
  }

  /// Seconds that just went into the figures of `month`, with a listen if `plays` is 1.
  pub fn added(&mut self, month: MonthKey, plays: u64, seconds: f64) {
    let added = self.month.get_or_insert((month, 0, 0.0));
    added.1 += plays;
    added.2 += seconds;
  }

  /// What sounded is forgotten, and nothing counted so far can be taken back any more.
  pub fn forget(&mut self) {
    self.counted = false;
    self.stat_before = None;
    self.month = None;
    self.read_at = None;
    self.sound = None;
  }

  /// What sounded so far, still open.
  #[must_use]
  pub fn sounding(&self) -> Option<Heard> {
    self.sound.as_ref().map(|sound| Heard {
      kept: self.kept,
      ..sound.clone()
    })
  }

  /// What sounded, given once: a sound after it opens another.
  pub fn close(&mut self) -> Option<Heard> {
    self.read_at = None;
    self.sound.take().map(|sound| Heard {
      kept: self.kept,
      ..sound
    })
  }
}

#[cfg(test)]
#[path = "listen_stats_tests.rs"]
mod tests;
