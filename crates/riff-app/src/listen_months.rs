//! Listening figures per calendar month, local time (`listen-months.json`): seconds heard, listens, tracks and
//! artists. Built from the listens `listen_stats` counts, never sent anywhere.

use crate::i18n::I18n;
use crate::library::{clean_artist_name, split_artists};
use crate::listen_stats::ListenStats;
use crate::user_data::{DEFAULT_PLATFORM, MAX_TRACK_SECS, Track};
use jiff::tz::TimeZone;
use riff_core::persist::{Loaded, Store};
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "listen-months.json";
pub(crate) const VERSION: u64 = 1;
pub const MAX_MONTHS: usize = 240;
/// Bounds of the month being written.
pub const MAX_TRACKS: usize = 2000;
pub const MAX_ARTISTS: usize = 1000;
/// Bounds of the other months, once another one starts.
pub const PAST_TRACKS: usize = 200;
pub const PAST_ARTISTS: usize = 100;
/// Tracks and artists of a ranking.
pub const TOP: usize = 10;
const MAX_TEXT: usize = 300;
const MAX_KEY: usize = 600;
const MAX_NUMBER: u64 = 1_000_000_000;
/// A clock outside these years is wrong: nothing is counted.
const YEARS: RangeInclusive<i16> = 2000..=2100;

const MONTH_NAMES: [&str; 12] = [
  "January",
  "February",
  "March",
  "April",
  "May",
  "June",
  "July",
  "August",
  "September",
  "October",
  "November",
  "December",
];

/// A calendar month, written `YYYY-MM`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct MonthKey {
  year: i16,
  month: i8,
}

impl MonthKey {
  #[must_use]
  pub fn new(year: i16, month: i8) -> Option<Self> {
    (YEARS.contains(&year) && (1..=12).contains(&month)).then_some(Self { year, month })
  }

  /// Month of the instant `ms` in `zone`.
  #[must_use]
  pub fn at(ms: i64, zone: &TimeZone) -> Option<Self> {
    let time = zone.to_datetime(jiff::Timestamp::from_millisecond(ms).ok()?);
    Self::new(time.year(), time.month())
  }

  /// Current month, local time of the system.
  #[must_use]
  pub fn now() -> Option<Self> {
    let now = i64::try_from(riff_core::util::now_millis()).ok()?;
    Self::at(now, &TimeZone::system())
  }

  fn previous(self) -> Option<Self> {
    if self.month > 1 {
      Self::new(self.year, self.month - 1)
    } else {
      Self::new(self.year - 1, 12)
    }
  }

  fn parse(text: &str) -> Option<Self> {
    let (year, month) = text.split_once('-')?;
    let digits =
      |part: &str, len: usize| part.len() == len && part.bytes().all(|byte| byte.is_ascii_digit());
    if !digits(year, 4) || !digits(month, 2) {
      return None;
    }
    Self::new(year.parse().ok()?, month.parse().ok()?)
  }

  fn name(self) -> String {
    format!("{}-{:02}", self.year, self.month)
  }

  /// "December 2026".
  fn label(self, i18n: &I18n) -> String {
    let name = usize::try_from(self.month - 1)
      .ok()
      .and_then(|index| MONTH_NAMES.get(index))
      .copied()
      .unwrap_or_default();
    format!("{} {}", i18n.t(name), self.year)
  }
}

/// Period of the "Your listening" page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Period {
  #[default]
  ThisMonth,
  LastMonth,
  ThisYear,
  AllTime,
}

impl Period {
  /// The dates of the period seen from `now`, for what is read later; `None` for all time.
  #[must_use]
  pub fn dates(self, now: MonthKey, i18n: &I18n) -> Option<String> {
    match self {
      Self::ThisMonth => Some(now.label(i18n)),
      Self::LastMonth => now.previous().map(|month| month.label(i18n)),
      Self::ThisYear => Some(now.year.to_string()),
      Self::AllTime => None,
    }
  }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Tally {
  pub plays: u64,
  pub seconds: f64,
}

impl Tally {
  fn add(&mut self, other: Self) {
    self.plays = self.plays.saturating_add(other.plays);
    self.seconds += other.seconds;
  }

  /// Most listens first, then most seconds.
  fn rank(self, other: Self) -> std::cmp::Ordering {
    other
      .plays
      .cmp(&self.plays)
      .then_with(|| other.seconds.total_cmp(&self.seconds))
  }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MonthTrack {
  pub title: String,
  pub artist: String,
  pub id: String,
  pub platform: String,
  pub tally: Tally,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MonthArtist {
  pub name: String,
  pub tally: Tally,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Month {
  pub tally: Tally,
  /// By canonical id.
  pub tracks: BTreeMap<String, MonthTrack>,
  /// By lowercase name.
  pub artists: BTreeMap<String, MonthArtist>,
}

trait Ranked {
  fn counted(&self) -> Tally;
}

impl Ranked for MonthTrack {
  fn counted(&self) -> Tally {
    self.tally
  }
}

impl Ranked for MonthArtist {
  fn counted(&self) -> Tally {
    self.tally
  }
}

/// Keys and entries, best first: listens, then seconds, then key.
fn ranking<T: Ranked>(map: &BTreeMap<String, T>) -> Vec<(&String, &T)> {
  let mut ranked: Vec<_> = map.iter().collect();
  ranked.sort_by(|a, b| a.1.counted().rank(b.1.counted()).then_with(|| a.0.cmp(b.0)));
  ranked
}

fn keep_best<T: Ranked>(map: &mut BTreeMap<String, T>, max: usize) {
  if map.len() <= max {
    return;
  }
  let dropped: Vec<String> = ranking(map)
    .into_iter()
    .skip(max)
    .map(|(key, _)| key.clone())
    .collect();
  for key in dropped {
    map.remove(&key);
  }
}

fn cut(text: &str, max: usize) -> String {
  text.chars().take(max).collect()
}

/// Artists credited by a track, as the rows link them.
fn credited(artist: &str) -> Vec<String> {
  let mut names: Vec<String> = Vec::new();
  for name in split_artists(&cut(artist, MAX_TEXT)) {
    let name = clean_artist_name(&name);
    let lower = name.to_lowercase();
    if !name.is_empty()
      && lower != "unknown artist"
      && !names.iter().any(|seen| seen.to_lowercase() == lower)
    {
      names.push(name);
    }
  }
  names
}

/// Name of a track in the file: its canonical id, without the default platform when it can be put back.
fn short_key(key: &str) -> &str {
  key
    .strip_prefix(DEFAULT_PLATFORM)
    .and_then(|rest| rest.strip_prefix(':'))
    .filter(|rest| !rest.contains(':'))
    .unwrap_or(key)
}

fn full_key(name: &str) -> String {
  if name.contains(':') {
    name.to_string()
  } else {
    format!("{DEFAULT_PLATFORM}:{name}")
  }
}

fn number(entry: &Map<String, Value>, key: &str) -> u64 {
  entry.get(key).map_or(0, |value| {
    value
      .as_u64()
      .unwrap_or_else(|| {
        value
          .as_f64()
          .filter(|number| *number > 0.0)
          .map_or(0, |number| number as u64)
      })
      .min(MAX_NUMBER)
  })
}

fn text(entry: &Map<String, Value>, key: &str) -> String {
  cut(
    entry.get(key).and_then(Value::as_str).unwrap_or(""),
    MAX_TEXT,
  )
}

fn tally(entry: &Map<String, Value>) -> Tally {
  Tally {
    plays: number(entry, "n"),
    seconds: number(entry, "s") as f64,
  }
}

/// Named objects of the object `key` of a month.
fn entries<'a>(
  month: &'a Map<String, Value>,
  key: &str,
) -> impl Iterator<Item = (&'a String, &'a Map<String, Value>)> {
  month
    .get(key)
    .and_then(Value::as_object)
    .into_iter()
    .flatten()
    .filter(|(name, _)| !name.is_empty())
    .filter_map(|(name, value)| Some((name, value.as_object()?)))
}

impl Month {
  fn from_map(map: &Map<String, Value>) -> Self {
    let tracks = entries(map, "t").filter_map(|(name, entry)| {
      let key = full_key(name);
      (key.chars().count() <= MAX_KEY).then(|| {
        let id = if entry.contains_key("i") {
          text(entry, "i")
        } else {
          cut(name, MAX_TEXT)
        };
        let platform = Some(text(entry, "p"))
          .filter(|platform| !platform.is_empty())
          .unwrap_or_else(|| DEFAULT_PLATFORM.to_string());
        let track = MonthTrack {
          title: text(entry, "t"),
          artist: text(entry, "a"),
          id,
          platform,
          tally: tally(entry),
        };
        (key, track)
      })
    });
    let artists = entries(map, "a").map(|(name, entry)| {
      let artist = MonthArtist {
        name: cut(name, MAX_TEXT),
        tally: tally(entry),
      };
      (artist.name.to_lowercase(), artist)
    });
    Self {
      tally: tally(map),
      tracks: tracks.collect(),
      artists: artists.collect(),
    }
  }
}

/// A line of the top tracks: the stored fields of the track, without cover or duration.
#[derive(Debug, Clone, PartialEq)]
pub struct Top {
  pub key: String,
  pub track: Track,
  pub plays: u64,
}

/// Figures of a period.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Summary {
  pub plays: u64,
  pub seconds: f64,
  pub tracks: Vec<Top>,
  pub artists: Vec<(String, u64)>,
}

fn summarize<'a>(months: impl Iterator<Item = &'a Month>) -> Summary {
  let mut total = Month::default();
  for month in months {
    total.tally.add(month.tally);
    for (key, track) in &month.tracks {
      let sum = total.tracks.entry(key.clone()).or_default();
      let mut counted = sum.tally;
      counted.add(track.tally);
      *sum = MonthTrack {
        tally: counted,
        ..track.clone()
      };
    }
    for (key, artist) in &month.artists {
      let sum = total.artists.entry(key.clone()).or_default();
      sum.name.clone_from(&artist.name);
      sum.tally.add(artist.tally);
    }
  }
  let some = |value: &str| Some(value.to_string()).filter(|value| !value.is_empty());
  Summary {
    plays: total.tally.plays,
    seconds: total.tally.seconds,
    tracks: ranking(&total.tracks)
      .into_iter()
      .filter(|(_, track)| track.tally.plays > 0)
      .take(TOP)
      .map(|(key, track)| Top {
        key: key.clone(),
        track: Track {
          id: some(&track.id),
          title: some(&track.title),
          artist: some(&track.artist),
          platform: some(&track.platform),
          ..Track::default()
        },
        plays: track.tally.plays,
      })
      .collect(),
    artists: ranking(&total.artists)
      .into_iter()
      .filter(|(_, artist)| artist.tally.plays > 0)
      .take(TOP)
      .map(|(_, artist)| (artist.name.clone(), artist.tally.plays))
      .collect(),
  }
}

/// Figures since the beginning, from the totals of `listen-stats.json`. Time is estimated: listens times duration.
#[must_use]
pub fn all_time(stats: &ListenStats) -> Summary {
  let mut total = Month::default();
  for (key, stat) in stats.tracks.iter().filter(|(_, stat)| stat.plays > 0) {
    let duration = (stat.duration as f64).min(MAX_TRACK_SECS);
    let counted = Tally {
      plays: stat.plays,
      seconds: stat.plays as f64 * duration,
    };
    total.tally.add(counted);
    total.tracks.insert(
      key.clone(),
      MonthTrack {
        title: stat.title.clone(),
        artist: stat.artist.clone(),
        id: stat.id.clone(),
        platform: stat.platform.clone(),
        tally: counted,
      },
    );
    for name in credited(&stat.artist) {
      let artist = total.artists.entry(name.to_lowercase()).or_default();
      artist.tally.add(counted);
      artist.name = name;
    }
  }
  summarize(std::iter::once(&total))
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ListenMonths {
  pub months: BTreeMap<MonthKey, Month>,
}

impl ListenMonths {
  #[must_use]
  pub fn is_empty(&self) -> bool {
    self.months.is_empty()
  }

  /// A listen that just counted, with the seconds heard until then.
  pub fn record_play(&mut self, track: &Track, platform: &str, seconds: f64, at: MonthKey) {
    self.count(track, platform, Tally { plays: 1, seconds }, at);
  }

  /// Seconds heard of an already counted listen.
  pub fn add_seconds(&mut self, track: &Track, platform: &str, seconds: f64, at: MonthKey) {
    self.count(track, platform, Tally { plays: 0, seconds }, at);
  }

  /// Removes what a playback turned private had added.
  pub fn take_back(
    &mut self,
    track: &Track,
    platform: &str,
    plays: u64,
    seconds: f64,
    at: MonthKey,
  ) {
    let Some(month) = self.months.get_mut(&at) else {
      return;
    };
    // `true`: nothing is left.
    let less = |tally: &mut Tally| {
      tally.plays = tally.plays.saturating_sub(plays);
      tally.seconds = (tally.seconds - seconds).max(0.0);
      tally.plays == 0 && tally.seconds < 0.5
    };
    let empty = less(&mut month.tally);
    let key = track.canonical_id(platform);
    if month
      .tracks
      .get_mut(&key)
      .is_some_and(|entry| less(&mut entry.tally))
    {
      month.tracks.remove(&key);
    }
    for name in credited(track.artist.as_deref().unwrap_or("")) {
      let lower = name.to_lowercase();
      if month
        .artists
        .get_mut(&lower)
        .is_some_and(|artist| less(&mut artist.tally))
      {
        month.artists.remove(&lower);
      }
    }
    if empty && month.tracks.is_empty() && month.artists.is_empty() {
      self.months.remove(&at);
    }
  }

  fn count(&mut self, track: &Track, platform: &str, heard: Tally, at: MonthKey) {
    if !self.months.contains_key(&at) {
      // Full: no month is ever erased to make room.
      if self.months.len() >= MAX_MONTHS {
        return;
      }
      self.months.insert(at, Month::default());
      self.cut_others(at);
    }
    let Some(month) = self.months.get_mut(&at) else {
      return;
    };
    month.tally.add(heard);
    // Between two listens, a full month takes no new entry: it would be cut again at every position.
    let played = heard.plays > 0;
    let key = track.canonical_id(platform);
    let fits = key.chars().count() <= MAX_KEY
      && (played || month.tracks.len() < MAX_TRACKS || month.tracks.contains_key(&key));
    if fits {
      let entry = month.tracks.entry(key).or_default();
      let field = |value: &Option<String>| cut(value.as_deref().unwrap_or(""), MAX_TEXT);
      entry.title = field(&track.title);
      entry.artist = field(&track.artist);
      entry.id = field(&track.id);
      entry.platform = field(&track.platform);
      if entry.platform.is_empty() {
        entry.platform = cut(platform, MAX_TEXT);
      }
      entry.tally.add(heard);
    }
    for name in credited(track.artist.as_deref().unwrap_or("")) {
      let lower = name.to_lowercase();
      if played || month.artists.len() < MAX_ARTISTS || month.artists.contains_key(&lower) {
        let artist = month.artists.entry(lower).or_default();
        artist.name = name;
        artist.tally.add(heard);
      }
    }
    if played {
      keep_best(&mut month.tracks, MAX_TRACKS);
      keep_best(&mut month.artists, MAX_ARTISTS);
    }
  }

  fn cut_others(&mut self, current: MonthKey) {
    for (_, month) in self.months.iter_mut().filter(|(key, _)| **key != current) {
      keep_best(&mut month.tracks, PAST_TRACKS);
      keep_best(&mut month.artists, PAST_ARTISTS);
    }
  }

  #[must_use]
  pub fn summary(&self, period: Period, now: Option<MonthKey>) -> Summary {
    let Some(now) = now else {
      return Summary::default();
    };
    let previous = now.previous();
    summarize(
      self
        .months
        .iter()
        .filter(|(key, _)| match period {
          Period::ThisMonth => **key == now,
          Period::LastMonth => Some(**key) == previous,
          Period::ThisYear => key.year == now.year,
          Period::AllTime => true,
        })
        .map(|(_, month)| month),
    )
  }

  #[must_use]
  pub fn to_json(&self) -> Vec<u8> {
    #[derive(Serialize)]
    struct File<'a> {
      version: u64,
      months: BTreeMap<String, MonthOut<'a>>,
    }
    #[derive(Serialize)]
    struct MonthOut<'a> {
      s: u64,
      n: u64,
      t: BTreeMap<&'a str, TrackOut<'a>>,
      a: BTreeMap<&'a str, ArtistOut>,
    }
    #[derive(Serialize)]
    struct TrackOut<'a> {
      /// Absent: the name of the entry.
      #[serde(skip_serializing_if = "Option::is_none")]
      i: Option<&'a str>,
      /// Absent: the default platform.
      #[serde(skip_serializing_if = "Option::is_none")]
      p: Option<&'a str>,
      t: &'a str,
      a: &'a str,
      n: u64,
      s: u64,
    }
    #[derive(Serialize)]
    struct ArtistOut {
      n: u64,
      s: u64,
    }
    let whole = |seconds: f64| seconds.round() as u64;
    let months = self
      .months
      .iter()
      .map(|(key, month)| {
        let tracks = month
          .tracks
          .iter()
          .map(|(key, track)| {
            let name = short_key(key);
            let out = TrackOut {
              i: Some(track.id.as_str()).filter(|id| *id != name),
              p: Some(track.platform.as_str()).filter(|platform| *platform != DEFAULT_PLATFORM),
              t: &track.title,
              a: &track.artist,
              n: track.tally.plays,
              s: whole(track.tally.seconds),
            };
            (name, out)
          })
          .collect();
        let artists = month
          .artists
          .values()
          .map(|artist| {
            let out = ArtistOut {
              n: artist.tally.plays,
              s: whole(artist.tally.seconds),
            };
            (artist.name.as_str(), out)
          })
          .collect();
        let out = MonthOut {
          s: whole(month.tally.seconds),
          n: month.tally.plays,
          t: tracks,
          a: artists,
        };
        (key.name(), out)
      })
      .collect();
    serde_json::to_vec(&File {
      version: VERSION,
      months,
    })
    .unwrap_or_default()
  }

  pub(crate) fn from_map(map: &Map<String, Value>) -> Self {
    let mut read = Self {
      months: map
        .get("months")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(name, value)| {
          Some((MonthKey::parse(name)?, Month::from_map(value.as_object()?)))
        })
        .collect(),
    };
    while read.months.len() > MAX_MONTHS {
      read.months.pop_first();
    }
    if let Some(latest) = read.months.keys().next_back().copied() {
      read.cut_others(latest);
      if let Some(month) = read.months.get_mut(&latest) {
        keep_best(&mut month.tracks, MAX_TRACKS);
        keep_best(&mut month.artists, MAX_ARTISTS);
      }
    }
    read
  }

  /// Reads the file. Missing, unreadable or damaged (set aside): empty. Newer version: left untouched for the whole
  /// session.
  #[must_use]
  pub fn load(path: &Path, now_ms: i64) -> Self {
    let store = Store::for_path(path);
    match store.load_object(u64::try_from(now_ms).unwrap_or(0)) {
      Loaded::Ok(map) => {
        if map
          .get("version")
          .and_then(Value::as_u64)
          .is_some_and(|version| version > VERSION)
        {
          store.lock_writes();
          Self::default()
        } else {
          Self::from_map(&map)
        }
      }
      Loaded::Missing | Loaded::SetAside(_) | Loaded::Locked => Self::default(),
    }
  }
}

#[must_use]
pub fn path() -> PathBuf {
  riff_core::paths::resolve_data_dir().join(FILE_NAME)
}

#[cfg(test)]
#[path = "listen_months_tests.rs"]
mod tests;
