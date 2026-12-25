//! Smart playlists: what their rules hold, how they are read from a file and which tracks they pick.

use crate::library_search::fold;
use crate::listen_stats::ListenStats;
use crate::user_data::{Track, UserData};
use serde::ser::{Serialize, SerializeMap, Serializer};
use serde_json::{Map, Value, json};
use std::borrow::Cow;
use std::cell::OnceCell;
use std::cmp::Reverse;
use std::collections::HashMap;

/// Bounds of what a file may hold.
pub const MAX_CONDITIONS: usize = 20;
pub const MAX_TEXT: usize = 200;
pub const MAX_DAYS: u32 = 36_500;
pub const MAX_PLAYS: u32 = 1_000_000;
pub const MAX_MINUTES: u32 = 1_440;
pub const MAX_LIMIT: u32 = 10_000;

const DAY_MS: i64 = 86_400_000;

/// What a condition tests, in the order of the choice list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
  Liked,
  NotLiked,
  ArtistContains,
  ArtistNotContains,
  AddedWithin,
  AddedBefore,
  PlayedMoreThan,
  PlayedFewerThan,
  PlayedWithin,
  NotPlayedWithin,
  LongerThan,
  ShorterThan,
}

/// The value a [`Kind`] takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Takes {
  Nothing,
  Text,
  Days,
  Times,
  Minutes,
}

impl Takes {
  /// Highest number read or typed.
  #[must_use]
  pub const fn max(self) -> u32 {
    match self {
      Self::Nothing | Self::Text => 0,
      Self::Days => MAX_DAYS,
      Self::Times => MAX_PLAYS,
      Self::Minutes => MAX_MINUTES,
    }
  }
}

impl Kind {
  pub const ALL: [Self; 12] = [
    Self::Liked,
    Self::NotLiked,
    Self::ArtistContains,
    Self::ArtistNotContains,
    Self::AddedWithin,
    Self::AddedBefore,
    Self::PlayedMoreThan,
    Self::PlayedFewerThan,
    Self::PlayedWithin,
    Self::NotPlayedWithin,
    Self::LongerThan,
    Self::ShorterThan,
  ];

  /// Name in the file.
  #[must_use]
  pub const fn key(self) -> &'static str {
    match self {
      Self::Liked => "liked",
      Self::NotLiked => "not-liked",
      Self::ArtistContains => "artist-contains",
      Self::ArtistNotContains => "artist-not-contains",
      Self::AddedWithin => "added-within",
      Self::AddedBefore => "added-before",
      Self::PlayedMoreThan => "played-more-than",
      Self::PlayedFewerThan => "played-fewer-than",
      Self::PlayedWithin => "played-within",
      Self::NotPlayedWithin => "not-played-within",
      Self::LongerThan => "longer-than",
      Self::ShorterThan => "shorter-than",
    }
  }

  #[must_use]
  pub const fn takes(self) -> Takes {
    match self {
      Self::Liked | Self::NotLiked => Takes::Nothing,
      Self::ArtistContains | Self::ArtistNotContains => Takes::Text,
      Self::AddedWithin | Self::AddedBefore | Self::PlayedWithin | Self::NotPlayedWithin => {
        Takes::Days
      }
      Self::PlayedMoreThan | Self::PlayedFewerThan => Takes::Times,
      Self::LongerThan | Self::ShorterThan => Takes::Minutes,
    }
  }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Condition {
  Flag(Kind),
  Text(Kind, String),
  Number(Kind, u32),
  /// Written by a newer version, or unreadable: kept as it is, and its playlist stays empty rather than wrong.
  Unknown(Value),
}

impl Condition {
  fn from_value(value: Value) -> Self {
    Self::known(&value).unwrap_or(Self::Unknown(value))
  }

  fn known(value: &Value) -> Option<Self> {
    let name = value.get("kind")?.as_str()?;
    let kind = Kind::ALL.into_iter().find(|kind| kind.key() == name)?;
    let operand = value.get("value");
    Some(match kind.takes() {
      Takes::Nothing => Self::Flag(kind),
      Takes::Text => Self::Text(kind, operand?.as_str()?.chars().take(MAX_TEXT).collect()),
      takes => Self::Number(kind, whole(operand?, takes.max())?),
    })
  }

  fn to_value(&self) -> Value {
    match self {
      Self::Flag(kind) => json!({ "kind": kind.key() }),
      Self::Text(kind, text) => json!({ "kind": kind.key(), "value": text }),
      Self::Number(kind, number) => json!({ "kind": kind.key(), "value": number }),
      Self::Unknown(value) => value.clone(),
    }
  }

  /// A blank text is a line not filled in yet: it tests nothing.
  #[must_use]
  pub fn is_complete(&self) -> bool {
    !matches!(self, Self::Text(_, text) if text.trim().is_empty())
  }
}

/// A count that is zero or more, capped at `max`.
fn whole(value: &Value, max: u32) -> Option<u32> {
  let number = value.as_f64()?;
  (number >= 0.0 && number.fract() == 0.0).then(|| number.min(f64::from(max)) as u32)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RuleSort {
  #[default]
  AddedDesc,
  AddedAsc,
  MostPlayed,
  LastPlayed,
  LongestUnplayed,
  Title,
  Artist,
}

impl RuleSort {
  pub const ALL: [Self; 7] = [
    Self::AddedDesc,
    Self::AddedAsc,
    Self::MostPlayed,
    Self::LastPlayed,
    Self::LongestUnplayed,
    Self::Title,
    Self::Artist,
  ];

  /// Name in the file.
  #[must_use]
  pub const fn key(self) -> &'static str {
    match self {
      Self::AddedDesc => "added-desc",
      Self::AddedAsc => "added-asc",
      Self::MostPlayed => "most-played",
      Self::LastPlayed => "last-played",
      Self::LongestUnplayed => "longest-unplayed",
      Self::Title => "title",
      Self::Artist => "artist",
    }
  }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Rules {
  /// At least one condition must hold, instead of all.
  pub any: bool,
  pub conditions: Vec<Condition>,
  pub limit: Option<u32>,
  pub sort: RuleSort,
  /// Unknown keys, and a `sort` of a newer version.
  pub extra: Map<String, Value>,
}

impl Rules {
  /// `None` unless `value` is an object. Never fails on what it holds.
  #[must_use]
  pub fn from_value(value: Value) -> Option<Self> {
    let Value::Object(mut map) = value else {
      return None;
    };
    let any = map
      .remove("any")
      .and_then(|any| any.as_bool())
      .unwrap_or(false);
    let conditions = match map.remove("conditions") {
      Some(Value::Array(items)) => items
        .into_iter()
        .take(MAX_CONDITIONS)
        .map(Condition::from_value)
        .collect(),
      _ => Vec::new(),
    };
    let limit = map
      .remove("limit")
      .and_then(|limit| whole(&limit, MAX_LIMIT))
      .map(|limit| limit.max(1));
    let known = |sort: &Value| RuleSort::ALL.into_iter().find(|known| sort == known.key());
    let sort = map.get("sort").and_then(known);
    if sort.is_some() {
      map.remove("sort");
    }
    Some(Self {
      any,
      conditions,
      limit,
      sort: sort.unwrap_or_default(),
      extra: map,
    })
  }

  /// A condition this version cannot test.
  #[must_use]
  pub fn from_newer_version(&self) -> bool {
    self
      .conditions
      .iter()
      .any(|condition| matches!(condition, Condition::Unknown(_)))
  }
}

impl Serialize for Rules {
  fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
    let mut map = serializer.serialize_map(None)?;
    map.serialize_entry("any", &self.any)?;
    let conditions: Vec<Value> = self.conditions.iter().map(Condition::to_value).collect();
    map.serialize_entry("conditions", &conditions)?;
    if let Some(limit) = self.limit {
      map.serialize_entry("limit", &limit)?;
    }
    // A sort of a newer version stays until another one is chosen here.
    if !self.extra.contains_key("sort") {
      map.serialize_entry("sort", self.sort.key())?;
    }
    for (key, value) in &self.extra {
      map.serialize_entry(key, value)?;
    }
    map.end()
  }
}

/// Tracks the rules pick from: one per canonical id, blocked ones left out.
pub struct Reserve<'a> {
  candidates: Vec<Candidate<'a>>,
}

struct Candidate<'a> {
  track: Cow<'a, Track>,
  liked: bool,
  /// Oldest date it was added by hand; none for a track only listened to.
  added: Option<i64>,
  plays: u64,
  /// Last listen; 0: never.
  last: i64,
  artist: OnceCell<String>,
}

impl Candidate<'_> {
  fn artist(&self) -> &str {
    self
      .artist
      .get_or_init(|| fold(self.track.artist.as_deref().unwrap_or("")))
  }

  fn holds(&self, condition: &Condition, needle: &str, now_ms: i64) -> bool {
    // A day is over after its last millisecond.
    let within =
      |at: i64, days: u32| now_ms.saturating_sub(at) <= i64::from(days).saturating_mul(DAY_MS);
    let lasts = |test: fn(&f64, &f64) -> bool, minutes: u32| {
      let seconds = self.track.duration.filter(|seconds| *seconds > 0.0);
      seconds.is_some_and(|seconds| test(&seconds, &(f64::from(minutes) * 60.0)))
    };
    let contains = |text: &str| {
      if needle.is_empty() {
        // A name made of punctuation only is compared as written.
        let artist = self.track.artist.as_deref().unwrap_or("").to_lowercase();
        artist.contains(&text.trim().to_lowercase())
      } else {
        self.artist().contains(needle)
      }
    };
    match condition {
      Condition::Flag(kind) => self.liked == (*kind == Kind::Liked),
      Condition::Text(kind, text) => contains(text) == (*kind == Kind::ArtistContains),
      &Condition::Number(kind, number) => match kind {
        Kind::AddedWithin => self.added.is_some_and(|at| within(at, number)),
        Kind::AddedBefore => self.added.is_some_and(|at| !within(at, number)),
        Kind::PlayedMoreThan => self.plays > u64::from(number),
        Kind::PlayedFewerThan => self.plays < u64::from(number),
        Kind::PlayedWithin => self.last > 0 && within(self.last, number),
        Kind::NotPlayedWithin => self.last <= 0 || !within(self.last, number),
        Kind::LongerThan => lasts(f64::gt, number),
        Kind::ShorterThan => lasts(f64::lt, number),
        Kind::Liked | Kind::NotLiked | Kind::ArtistContains | Kind::ArtistNotContains => false,
      },
      Condition::Unknown(_) => false,
    }
  }
}

impl<'a> Reserve<'a> {
  /// Liked tracks, playlists without rules, local files, history, then the listening statistics: the first source
  /// of a track gives its details.
  #[must_use]
  pub fn new(data: &'a UserData, stats: &ListenStats) -> Self {
    let mut candidates: Vec<Candidate<'a>> = Vec::new();
    // Rank of each id met; `None`: blocked.
    let mut known: HashMap<String, Option<usize>> = HashMap::new();
    let mut add = |key: String, mut track: Cow<'a, Track>, liked: bool, added: Option<i64>| {
      // Not every source is rewritten by a rename: the local files and the statistics keep the old name.
      if data.track_renames.contains_key(&key) {
        data.apply_rename(track.to_mut());
      }
      let rank = *known.entry(key).or_insert_with(|| {
        (!data.is_blocked(&track)).then(|| {
          let heard = stats.tracks.get(&track.canonical_id(&data.platform));
          candidates.push(Candidate {
            track,
            liked,
            added: None,
            plays: heard.map_or(0, |stat| stat.plays),
            last: heard.map_or(0, |stat| stat.last),
            artist: OnceCell::new(),
          });
          candidates.len() - 1
        })
      });
      if let (Some(rank), Some(at)) = (rank, added) {
        let oldest = &mut candidates[rank].added;
        *oldest = Some(oldest.map_or(at, |oldest| oldest.min(at)));
      }
    };
    let liked = data.favorites.iter().map(|track| (track, true));
    let kept = data
      .playlists
      .iter()
      .filter(|playlist| playlist.rules.is_none())
      .flat_map(|playlist| &playlist.tracks)
      .chain(&data.local_files)
      .map(|track| (track, false));
    for (track, liked) in liked.chain(kept) {
      let key = track.canonical_id(&data.platform);
      add(key, Cow::Borrowed(track), liked, track.added_at);
    }
    for track in &data.history {
      let key = track.canonical_id(&data.platform);
      add(key, Cow::Borrowed(track), false, None);
    }
    for (key, stat) in &stats.tracks {
      let track = stat.track();
      if track.id.is_none() && track.title.is_none() {
        continue;
      }
      add(key.clone(), Cow::Owned(track), false, None);
    }
    Self { candidates }
  }

  /// Tracks matching `rules`, sorted and cut at its limit.
  #[must_use]
  pub fn pick(&self, rules: &Rules, now_ms: i64) -> Vec<&Track> {
    if rules.from_newer_version() {
      return Vec::new();
    }
    let conditions: Vec<(&Condition, String)> = rules
      .conditions
      .iter()
      .filter(|condition| condition.is_complete())
      .map(|condition| match condition {
        Condition::Text(_, text) => (condition, fold(text)),
        _ => (condition, String::new()),
      })
      .collect();
    if conditions.is_empty() {
      return Vec::new();
    }
    let mut found: Vec<&Candidate> = self
      .candidates
      .iter()
      .filter(|candidate| {
        let holds =
          |(condition, needle): &(&Condition, String)| candidate.holds(condition, needle, now_ms);
        if rules.any {
          conditions.iter().any(holds)
        } else {
          conditions.iter().all(holds)
        }
      })
      .collect();
    // Stable: on a tie the order of the reserve stays.
    match rules.sort {
      // Without a date: last in both directions.
      RuleSort::AddedDesc => found.sort_by_key(|c| (c.added.is_none(), Reverse(c.added))),
      RuleSort::AddedAsc => found.sort_by_key(|c| (c.added.is_none(), c.added)),
      RuleSort::MostPlayed => found.sort_by_key(|c| Reverse(c.plays)),
      RuleSort::LastPlayed => found.sort_by_key(|c| Reverse(c.last)),
      RuleSort::LongestUnplayed => found.sort_by_key(|c| c.last),
      RuleSort::Title => {
        found.sort_by_cached_key(|c| fold(c.track.title.as_deref().unwrap_or("")));
      }
      RuleSort::Artist => found.sort_by_cached_key(|c| c.artist().to_string()),
    }
    let limit = rules.limit.map_or(usize::MAX, |limit| limit as usize);
    found.into_iter().take(limit).map(|c| &*c.track).collect()
  }
}

/// What a change of the library shows of the reserve without reading its tracks: neither the history nor the settings
/// are in it, so starting a track or changing the volume moves no list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReservePrint {
  liked: usize,
  first_liked: Option<String>,
  listed: usize,
  local: usize,
  blocked_tracks: usize,
  blocked_artists: usize,
}

impl ReservePrint {
  #[must_use]
  pub fn of(data: &UserData) -> Self {
    Self {
      liked: data.favorites.len(),
      first_liked: data.favorites.first().and_then(|track| track.id.clone()),
      listed: data
        .playlists
        .iter()
        .filter(|playlist| playlist.rules.is_none())
        .map(|playlist| playlist.tracks.len())
        .sum(),
      local: data.local_files.len(),
      blocked_tracks: data.blocked_tracks.len(),
      blocked_artists: data.blocked_artists.len(),
    }
  }
}

/// Fills every smart playlist again. Returns the ranks of those that changed.
pub fn refresh(data: &mut UserData, stats: &ListenStats, now_ms: i64) -> Vec<usize> {
  if data
    .playlists
    .iter()
    .all(|playlist| playlist.rules.is_none())
  {
    return Vec::new();
  }
  let moved: Vec<(usize, Vec<Track>)> = {
    let reserve = Reserve::new(data, stats);
    data
      .playlists
      .iter()
      .enumerate()
      .filter_map(|(at, playlist)| {
        let picked = reserve.pick(playlist.rules.as_ref()?, now_ms);
        // Tracks are cloned only for a list that moved.
        (!picked.iter().copied().eq(&playlist.tracks))
          .then(|| (at, picked.into_iter().cloned().collect()))
      })
      .collect()
  };
  moved
    .into_iter()
    .map(|(at, tracks)| {
      data.playlists[at].tracks = tracks;
      at
    })
    .collect()
}

#[cfg(test)]
#[path = "rules_tests.rs"]
mod tests;
