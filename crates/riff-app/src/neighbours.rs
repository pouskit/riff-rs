//! What YouTube Music lists around the songs listened to (`neighbours.json`): filled by the pages already received,
//! then by the page of a title whose listen just counted. Never sent anywhere.

use crate::app::{App, Effect, Message};
use crate::images::peer_cover;
use crate::library::{YTM_LIKE_SOURCE, split_artists};
use crate::ui::ReplyTag;
use crate::user_data::{Track, YOUTUBE_IDENTITY, is_youtube_id};
use crate::ytm_daily::LIKES_A_DAY;
use iced::Task;
use riff_core::core::Core;
use riff_core::covers;
use riff_core::persist::{Loaded, Store};
use riff_core::radio::NoPage;
use riff_core::reply::Params;
use riff_core::services::ytm_radio::{Kind, Listed, Panel, small_cover};
use riff_taste::{MAX_NEIGHBOURS, Moment, Page, Song, SongId, Video};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;

pub const FILE_NAME: &str = "neighbours.json";
const VERSION: u64 = 1;
pub const MAX_SONGS: usize = 10_000;
pub const MAX_PAGES: usize = 4_000;
const MAX_TEXT: usize = 300;
const MAX_COVER_BYTES: usize = 512;
/// Entries read from a table of the file, ids included: a hostile file cannot make the reading unbounded.
const MAX_READ: usize = 500_000;
const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 24 * HOUR_MS;
const PAGE_LIFE_MS: i64 = 90 * DAY_MS;
const LOST_MS: i64 = 30 * DAY_MS;
const WRITE_EVERY_MS: i64 = 10 * 60 * 1000;
/// Requests without a page before the title waits, and how long it then waits.
const TRIES: u8 = 3;
const TRIES_REST_DAYS: i64 = 90;
/// Titles in a row without a page before nothing is asked until the next day: YouTube likely changed.
const EMPTY_STREAK: u8 = 3;
/// Titles in a row that cannot be played: an outage, not three lost titles.
const OUTAGE: usize = 3;
/// What `song_of` writes for a duration YouTube did not give.
const INVENTED_SECONDS: f64 = 180.0;
static COVER_SLOTS: Semaphore = Semaphore::const_new(2);

/// What the reserve learns out of the UI thread.
#[derive(Debug, Clone)]
pub enum Reply {
  /// The file, read.
  Loaded(Box<Reserve>),
  /// The page asked for this title.
  Page(SongId, Result<Arc<Panel>, NoPage>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Described {
  listed: Listed,
  lyrics: Option<bool>,
  pub heard: bool,
  at_ms: i64,
}

impl Described {
  /// A later description replaces what it tells, never with nothing.
  fn update(&mut self, newer: Listed, at_ms: i64) {
    let known = &mut self.listed;
    for (old, new) in [
      (&mut known.title, newer.title),
      (&mut known.artist, newer.artist),
      (&mut known.cover, newer.cover),
    ] {
      if !new.is_empty() {
        *old = new;
      }
    }
    known.album = newer.album.or_else(|| known.album.take());
    known.seconds = newer.seconds.or(known.seconds);
    known.year = newer.year.or(known.year);
    known.kind = newer.kind.or(known.kind);
    self.at_ms = self.at_ms.max(at_ms);
  }

  fn song(&self, id: &SongId) -> Song {
    let listed = &self.listed;
    Song {
      id: id.clone(),
      title: listed.title.clone(),
      artist: listed.artist.clone(),
      artists: if listed.artist.is_empty() {
        Vec::new()
      } else {
        split_artists(&listed.artist)
      },
      album: listed.album.clone(),
      seconds: listed.seconds,
      year: listed.year,
      video: listed.kind.map(|kind| match kind {
        Kind::Audio => Video::Audio,
        Kind::Clip => Video::Clip,
        Kind::Upload => Video::Upload,
      }),
      lyrics: self.lyrics,
    }
  }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Tried {
  count: u8,
  at_ms: i64,
}

/// A page as held. `riff_taste::Page` is built when read: checking thousands of them would slow the reading.
#[derive(Debug, Clone, PartialEq)]
struct Beside {
  at_ms: i64,
  /// Closest first, never the song itself.
  neighbours: Vec<SongId>,
}

/// The songs described and the pages of neighbours, by canonical id. Values are shared: a snapshot to write is cheap.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Reserve {
  pub(crate) songs: HashMap<SongId, Arc<Described>>,
  pages: HashMap<SongId, Arc<Beside>>,
  /// When the covers of a page were last wanted.
  covers_at: HashMap<SongId, i64>,
  tries: HashMap<SongId, Tried>,
  lost: HashMap<SongId, i64>,
  paused_at: Option<i64>,
  // Of this session only.
  asking: HashSet<SongId>,
  failed: HashMap<SongId, i64>,
  refused_at: Option<i64>,
  empty_streak: u8,
  unplayable: Vec<SongId>,
  outage: bool,
  /// The file was read, or what it holds is to be forgotten: it may be written.
  pub(crate) loaded: bool,
  dirty: bool,
  touched: bool,
  written_at: Option<i64>,
}

/// The local day of `ms`, on the clock of `now`.
fn day_of(ms: i64, now: Moment) -> i64 {
  Moment { ms, ..now }.day(0)
}

fn key(video: &str) -> SongId {
  SongId::new(&format!("{YOUTUBE_IDENTITY}:{video}"))
}

fn cut(text: &str) -> String {
  text.trim().chars().take(MAX_TEXT).collect()
}

/// The id of a YouTube title, as `Track::canonical_id` writes it.
fn title_key(track: &Track, default_platform: &str) -> Option<SongId> {
  let platform = track
    .platform
    .as_deref()
    .filter(|platform| !platform.is_empty())
    .unwrap_or(default_platform);
  let id = track.id.as_deref().filter(|id| is_youtube_id(id))?;
  matches!(platform, "youtube" | "ytmusic").then(|| key(id))
}

fn listed_of(track: &Track) -> Option<Listed> {
  let id = track.id.as_deref()?;
  let title = cut(track.title.as_deref()?);
  let artist = track.artist.as_deref().unwrap_or("");
  let cover = track.thumbnail.as_deref().or(track.cover.as_deref());
  (!title.is_empty()).then(|| Listed {
    id: id.to_string(),
    title,
    artist: if artist.eq_ignore_ascii_case("unknown artist") {
      String::new()
    } else {
      cut(artist)
    },
    album: track.album.as_deref().map(cut).filter(|a| !a.is_empty()),
    seconds: track
      .duration
      .filter(|seconds| *seconds >= 1.0 && seconds.round() != INVENTED_SECONDS)
      .map(|seconds| seconds.round() as u32),
    year: None,
    kind: None,
    cover: cover.map_or_else(String::new, |url| small_cover(id, url)),
  })
}

/// A cover is asked for only on an image server, whatever the file says.
fn trusted(url: &str) -> Option<&str> {
  (url.len() <= MAX_COVER_BYTES && peer_cover(url).is_some()).then_some(url)
}

/// Drops the entries with the smallest rank until `max` are left.
fn keep_latest<V, R: Ord>(map: &mut HashMap<SongId, V>, max: usize, rank: impl Fn(&V) -> R) {
  let excess = map.len().saturating_sub(max);
  if excess == 0 {
    return;
  }
  let mut ranked: Vec<(R, SongId)> = map
    .iter()
    .map(|(id, value)| (rank(value), id.clone()))
    .collect();
  ranked.select_nth_unstable(excess - 1);
  for (_, id) in &ranked[..excess] {
    map.remove(id);
  }
}

impl Reserve {
  fn changed(&mut self) {
    self.dirty = true;
    self.touched = true;
  }

  fn trim(&mut self) {
    keep_latest(&mut self.songs, MAX_SONGS, |song| (song.heard, song.at_ms));
    keep_latest(&mut self.pages, MAX_PAGES, |page| page.at_ms);
    keep_latest(&mut self.tries, MAX_PAGES, |tried| tried.at_ms);
    keep_latest(&mut self.lost, MAX_PAGES, |at| *at);
    self.covers_at.retain(|id, _| self.pages.contains_key(id));
  }

  fn keep(&mut self, id: SongId, listed: Listed, at_ms: i64) {
    match self.songs.entry(id) {
      Entry::Occupied(mut known) => Arc::make_mut(known.get_mut()).update(listed, at_ms),
      Entry::Vacant(free) => {
        free.insert(Arc::new(Described {
          listed,
          lyrics: None,
          heard: false,
          at_ms,
        }));
      }
    }
  }

  /// A first page of radio: its songs, and the neighbours of the song it is about.
  pub fn receive(&mut self, panel: &Panel, now: Moment) {
    let song = panel.seed.as_deref().map(key);
    self.receive_for(song.as_ref(), panel, now);
  }

  /// The page as the neighbours of `song`, which may play another video than its own. `false`: it lists nothing
  /// beside it, and nothing is kept.
  fn receive_for(&mut self, song: Option<&SongId>, panel: &Panel, now: Moment) -> bool {
    let seed = panel.seed.as_deref().map(key);
    let listed: Vec<(SongId, &Listed)> = panel
      .songs
      .iter()
      .filter(|listed| is_youtube_id(&listed.id))
      .map(|listed| (key(&listed.id), listed))
      .collect();
    let beside = |id: &SongId| Some(id) != song && Some(id) != seed.as_ref();
    if song.is_some() && !listed.iter().any(|(id, _)| beside(id)) {
      return false;
    }
    for (id, listed) in &listed {
      self.keep(id.clone(), (*listed).clone(), now.ms);
    }
    if let Some(song) = song {
      // The ids are those of the descriptions: each is held once.
      let neighbours = listed
        .iter()
        .filter(|(id, _)| beside(id))
        .filter_map(|(id, _)| self.songs.get_key_value(id).map(|(id, _)| id.clone()));
      let Some(page) = Page::new(song.clone(), now.ms, neighbours) else {
        return false;
      };
      if let Some(described) = self.songs.get_mut(song) {
        let lyrics = panel.lyrics.or(described.lyrics);
        Arc::make_mut(described).lyrics = lyrics;
      }
      let beside = Beside {
        at_ms: now.ms,
        neighbours: page.neighbours().to_vec(),
      };
      self.pages.insert(song.clone(), Arc::new(beside));
      self.tries.remove(song);
      self.failed.remove(song);
      self.empty_streak = 0;
    }
    if !listed.is_empty() {
      self.changed();
      self.trim();
    }
    true
  }

  /// The songs of a page of an artist, an album, a search or Explore: no neighbours.
  pub fn describe(&mut self, tracks: &[Track], now: Moment) {
    let mut any = false;
    for track in tracks {
      if let Some(id) = title_key(track, "")
        && let Some(listed) = listed_of(track)
      {
        self.keep(id, listed, now.ms);
        any = true;
      }
    }
    if any {
      self.changed();
      self.trim();
    }
  }

  /// Whether the page of `id` is to be asked: none or an old one, and no request that went wrong too recently.
  #[must_use]
  pub fn page_due(&self, id: &SongId, now: Moment) -> bool {
    let today = now.day(0);
    !self.asking.contains(id)
      && self
        .failed
        .get(id)
        .is_none_or(|at| day_of(*at, now) != today)
      && self
        .pages
        .get(id)
        .is_none_or(|page| now.ms.saturating_sub(page.at_ms) > PAGE_LIFE_MS)
      && self.tries.get(id).is_none_or(|tried| {
        let rest = if tried.count < TRIES {
          1
        } else {
          TRIES_REST_DAYS
        };
        today - day_of(tried.at_ms, now) >= rest
      })
  }

  pub fn asked(&mut self, id: &SongId) {
    self.asking.insert(id.clone());
  }

  /// `false`: nothing waits for this answer any more.
  pub fn answered(&mut self, id: &SongId) -> bool {
    self.asking.remove(id)
  }

  /// YouTube answered and lists nothing.
  pub fn no_page(&mut self, id: &SongId, now: Moment) {
    let tried = self.tries.entry(id.clone()).or_insert(Tried {
      count: 0,
      at_ms: now.ms,
    });
    tried.count = if tried.count < TRIES {
      tried.count + 1
    } else {
      1
    };
    tried.at_ms = now.ms;
    self.empty_streak += 1;
    if self.empty_streak >= EMPTY_STREAK {
      self.empty_streak = 0;
      self.paused_at = Some(now.ms);
    }
    self.changed();
    self.trim();
  }

  /// No readable answer: says nothing of the title, which is left for the day.
  pub fn failed(&mut self, id: &SongId, now: Moment) {
    self.failed.insert(id.clone(), now.ms);
  }

  pub fn refused(&mut self, now_ms: i64) {
    self.refused_at = Some(now_ms);
  }

  #[must_use]
  pub fn refused_recently(&self, now_ms: i64) -> bool {
    self
      .refused_at
      .is_some_and(|at| now_ms.abs_diff(at) < HOUR_MS.unsigned_abs())
  }

  #[must_use]
  pub fn paused(&self, now: Moment) -> bool {
    self
      .paused_at
      .is_some_and(|at| day_of(at, now) >= now.day(0))
  }

  /// YouTube says the video is gone.
  pub fn lost(&mut self, id: &SongId, now: Moment) {
    if self.outage {
      return;
    }
    if !self.unplayable.contains(id) {
      self.unplayable.push(id.clone());
    }
    self.lost.insert(id.clone(), now.ms);
    if self.unplayable.len() >= OUTAGE {
      for id in self.unplayable.drain(..) {
        self.lost.remove(&id);
      }
      self.outage = true;
    }
    self.changed();
    self.trim();
  }

  /// A title plays: what could not be played before it was not an outage.
  pub fn sounded(&mut self) {
    self.unplayable.clear();
    self.outage = false;
  }

  #[must_use]
  pub fn is_lost(&self, id: &SongId, now: Moment) -> bool {
    self
      .lost
      .get(id)
      .is_some_and(|at| now.ms.saturating_sub(*at) < LOST_MS)
  }

  /// The titles not to propose for now.
  pub fn lost_ids(&self, now: Moment) -> impl Iterator<Item = &SongId> {
    self.lost.keys().filter(move |id| self.is_lost(id, now))
  }

  pub fn played(&mut self, id: &SongId) {
    if let Some(song) = self.songs.get_mut(id)
      && !song.heard
    {
      Arc::make_mut(song).heard = true;
      self.changed();
    }
  }

  /// `id` was not listened to after all: neither its page nor the answer still awaited are kept.
  fn forget(&mut self, id: &SongId) {
    let mut any = self.pages.remove(id).is_some();
    self.covers_at.remove(id);
    self.asking.remove(id);
    if let Some(song) = self.songs.get_mut(id)
      && song.heard
    {
      Arc::make_mut(song).heard = false;
      any = true;
    }
    if any {
      self.changed();
    }
  }

  /// The covers of the page of `id`, once a day at most.
  pub fn covers_due(&mut self, id: &SongId, now: Moment) -> Vec<String> {
    let Some(page) = self.pages.get(id) else {
      return Vec::new();
    };
    if self
      .covers_at
      .get(id)
      .is_some_and(|at| day_of(*at, now) >= now.day(0))
    {
      return Vec::new();
    }
    let urls: Vec<String> = page
      .neighbours
      .iter()
      .filter_map(|id| Some(trusted(&self.songs.get(id)?.listed.cover)?.to_string()))
      .collect();
    if !urls.is_empty() {
      self.covers_at.insert(id.clone(), now.ms);
      self.changed();
    }
    urls
  }

  /// The cover of a title, to show by [`crate::app::App::quiet_cover_of`] until it plays.
  #[must_use]
  pub fn cover(&self, id: &SongId) -> Option<String> {
    trusted(&self.songs.get(id)?.listed.cover).map(str::to_string)
  }

  pub fn songs(&self) -> impl Iterator<Item = Song> {
    self.songs.iter().map(|(id, song)| song.song(id))
  }

  #[must_use]
  pub fn song(&self, id: &SongId) -> Option<Song> {
    Some(self.songs.get(id)?.song(id))
  }

  pub fn pages(&self) -> impl Iterator<Item = Page> {
    self.pages.keys().filter_map(|id| self.page(id))
  }

  #[must_use]
  pub fn page(&self, id: &SongId) -> Option<Page> {
    let page = self.pages.get(id)?;
    Page::new(id.clone(), page.at_ms, page.neighbours.iter().cloned())
  }

  /// Forgets the listening. What YouTube refused or changed still holds.
  pub fn clear(&mut self) {
    *self = Self {
      paused_at: self.paused_at,
      refused_at: self.refused_at,
      loaded: true,
      dirty: true,
      touched: true,
      ..Self::default()
    };
  }

  /// Puts the file under what arrived before it was read.
  pub fn adopt(&mut self, file: Self) {
    if self.loaded || !file.loaded {
      return;
    }
    let live = std::mem::replace(self, file);
    for (id, newer) in live.songs {
      match self.songs.entry(id) {
        Entry::Occupied(mut known) => {
          let known = Arc::make_mut(known.get_mut());
          known.heard |= newer.heard;
          known.lyrics = newer.lyrics.or(known.lyrics);
          known.update(newer.listed.clone(), newer.at_ms);
        }
        Entry::Vacant(free) => {
          free.insert(newer);
        }
      }
    }
    for (id, page) in live.pages {
      self.tries.remove(&id);
      if self
        .pages
        .get(&id)
        .is_none_or(|old| old.at_ms <= page.at_ms)
      {
        self.pages.insert(id, page);
      }
    }
    self.covers_at.extend(live.covers_at);
    self.tries.extend(live.tries);
    self.lost.extend(live.lost);
    self.paused_at = self.paused_at.max(live.paused_at);
    self.asking = live.asking;
    self.failed = live.failed;
    self.refused_at = live.refused_at;
    self.empty_streak = live.empty_streak;
    self.unplayable = live.unplayable;
    self.outage = live.outage;
    self.dirty |= live.dirty;
    self.touched |= live.touched;
    self.trim();
  }

  /// A snapshot to write, ten minutes at least after the previous one.
  pub fn take_write(&mut self, now_ms: i64) -> Option<Self> {
    let waits = self
      .written_at
      .is_some_and(|at| (0..WRITE_EVERY_MS).contains(&now_ms.saturating_sub(at)));
    if !self.loaded || !self.dirty || waits {
      return None;
    }
    self.dirty = false;
    self.written_at = Some(now_ms);
    Some(self.clone())
  }

  /// The snapshot of the closing write, if this session changed anything.
  #[must_use]
  pub fn close_copy(&self) -> Option<Self> {
    (self.loaded && self.touched).then(|| self.clone())
  }

  #[must_use]
  pub fn to_json(&self) -> Vec<u8> {
    let mut table = Table::default();
    let songs = self
      .songs
      .iter()
      .map(|(id, song)| {
        let listed = &song.listed;
        SongOut(
          table.index(id),
          &listed.title,
          &listed.artist,
          listed.album.as_deref(),
          listed.seconds,
          listed.year,
          listed.kind.map(|kind| match kind {
            Kind::Audio => 0,
            Kind::Clip => 1,
            Kind::Upload => 2,
          }),
          &listed.cover,
          song.heard,
          song.at_ms,
          song.lyrics,
        )
      })
      .collect();
    let pages = self
      .pages
      .iter()
      .map(|(id, page)| PageOut {
        s: table.index(id),
        at: page.at_ms,
        n: page.neighbours.iter().map(|id| table.index(id)).collect(),
        c: self.covers_at.get(id).copied(),
      })
      .collect();
    let tries = self
      .tries
      .iter()
      .map(|(id, tried)| (table.index(id), tried.count, tried.at_ms))
      .collect();
    let lost = self
      .lost
      .iter()
      .map(|(id, at)| (table.index(id), *at))
      .collect();
    serde_json::to_vec(&FileOut {
      version: VERSION,
      songs,
      pages,
      tries,
      lost,
      pause: self.paused_at,
      ids: table.ids,
    })
    .unwrap_or_default()
  }

  /// What can be read of the file: an unreadable entry is skipped, a date in the future reads as now.
  fn from_map(map: &Map<String, Value>, now_ms: i64) -> Self {
    let list = |key: &str| {
      map
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(MAX_READ)
    };
    let ids: Vec<Option<SongId>> = list("ids")
      .map(|id| {
        let (platform, video) = id.as_str()?.split_once(':')?;
        (platform == YOUTUBE_IDENTITY && is_youtube_id(video)).then(|| key(video))
      })
      .collect();
    let id_at = |index: &Value| ids.get(usize::try_from(index.as_u64()?).ok()?)?.clone();
    let date = |value: &Value| value.as_i64().map(|at| at.min(now_ms));
    let songs = list("songs")
      .filter_map(|entry| {
        let entry = SongIn::deserialize(entry).ok()?;
        let id = id_at(&entry.0)?;
        let listed = Listed {
          id: id.as_str().split_once(':')?.1.to_string(),
          title: cut(&entry.1),
          artist: cut(&entry.2),
          album: entry.3.as_deref().map(cut),
          seconds: entry.4,
          year: entry.5.filter(|year| (1900..=2100).contains(year)),
          kind: entry.6.and_then(|kind| match kind {
            0 => Some(Kind::Audio),
            1 => Some(Kind::Clip),
            2 => Some(Kind::Upload),
            _ => None,
          }),
          // The host is checked when used (`trusted`).
          cover: Some(entry.7)
            .filter(|url| url.len() <= MAX_COVER_BYTES)
            .unwrap_or_default(),
        };
        let described = Described {
          listed,
          heard: entry.8,
          at_ms: entry.9.min(now_ms),
          lyrics: entry.10,
        };
        Some((id, Arc::new(described)))
      })
      .collect();
    let mut covers_at = HashMap::new();
    let pages = list("pages")
      .filter_map(|entry| {
        let id = id_at(&entry["s"])?;
        let neighbours: Vec<SongId> = entry["n"]
          .as_array()?
          .iter()
          .filter_map(id_at)
          .filter(|other| *other != id)
          .take(MAX_NEIGHBOURS)
          .collect();
        if neighbours.is_empty() {
          return None;
        }
        let page = Beside {
          at_ms: date(&entry["at"])?,
          neighbours,
        };
        if let Some(at) = date(&entry["c"]) {
          covers_at.insert(id.clone(), at);
        }
        Some((id, Arc::new(page)))
      })
      .collect();
    let tries = list("tries")
      .filter_map(|entry| {
        let count = u8::try_from(entry.get(1)?.as_u64()?).ok()?.min(TRIES);
        let tried = Tried {
          count,
          at_ms: date(entry.get(2)?)?,
        };
        Some((id_at(entry.get(0)?)?, tried))
      })
      .collect();
    let lost = list("lost")
      .filter_map(|entry| Some((id_at(entry.get(0)?)?, date(entry.get(1)?)?)))
      .collect();
    let mut read = Self {
      songs,
      pages,
      covers_at,
      tries,
      lost,
      paused_at: map.get("pause").and_then(date),
      ..Self::default()
    };
    read.trim();
    read
  }

  /// Reads the file. Missing, unreadable or damaged (set aside): empty. Newer version: left untouched for the whole
  /// session.
  #[must_use]
  pub fn load(path: &Path, now_ms: i64) -> Self {
    let store = Store::for_path(path);
    let read = match store.load_object(u64::try_from(now_ms).unwrap_or(0)) {
      Loaded::Ok(map) => {
        if map
          .get("version")
          .and_then(Value::as_u64)
          .is_some_and(|version| version > VERSION)
        {
          store.lock_writes();
          Self::default()
        } else {
          Self::from_map(&map, now_ms)
        }
      }
      Loaded::Missing | Loaded::SetAside(_) | Loaded::Locked => Self::default(),
    };
    Self {
      loaded: true,
      ..read
    }
  }
}

/// Each id written once, and named by its place.
#[derive(Default)]
struct Table<'a> {
  ids: Vec<&'a str>,
  places: HashMap<&'a str, usize>,
}

impl<'a> Table<'a> {
  fn index(&mut self, id: &'a SongId) -> usize {
    *self.places.entry(id.as_str()).or_insert_with(|| {
      self.ids.push(id.as_str());
      self.ids.len() - 1
    })
  }
}

#[derive(Serialize)]
struct FileOut<'a> {
  version: u64,
  ids: Vec<&'a str>,
  songs: Vec<SongOut<'a>>,
  pages: Vec<PageOut>,
  tries: Vec<(usize, u8, i64)>,
  lost: Vec<(usize, i64)>,
  pause: Option<i64>,
}

#[derive(Serialize)]
struct SongOut<'a>(
  usize,
  &'a str,
  &'a str,
  Option<&'a str>,
  Option<u32>,
  Option<u16>,
  Option<u8>,
  &'a str,
  bool,
  i64,
  Option<bool>,
);

#[derive(Deserialize)]
struct SongIn(
  Value,
  String,
  String,
  Option<String>,
  Option<u32>,
  Option<u16>,
  Option<u8>,
  String,
  bool,
  i64,
  #[serde(default)] Option<bool>,
);

#[derive(Serialize)]
struct PageOut {
  s: usize,
  at: i64,
  n: Vec<usize>,
  #[serde(skip_serializing_if = "Option::is_none")]
  c: Option<i64>,
}

#[must_use]
pub fn path() -> PathBuf {
  riff_core::paths::resolve_data_dir().join(FILE_NAME)
}

/// Reads the file off the UI thread, once the first screen is up.
pub(crate) fn read_later(delay: Duration) -> Task<Message> {
  Task::future(async move {
    tokio::time::sleep(delay).await;
    let now = i64::try_from(riff_core::util::now_millis()).unwrap_or(0);
    let read = tokio::task::spawn_blocking(move || Reserve::load(&path(), now)).await;
    Message::Neighbours(Reply::Loaded(Box::new(read.unwrap_or_default())))
  })
}

async fn keep_cover(core: Arc<Core>, url: String) {
  let Ok(_slot) = COVER_SLOTS.acquire().await else {
    return;
  };
  let params = Params {
    query: HashMap::from([("url".to_string(), url)]),
    ..Params::default()
  };
  // A cover that does not come is asked again another day.
  let _ = covers::image_proxy(&core, params).await;
}

/// Fetches the covers that are not on the disk, two requests at a time.
pub(crate) async fn keep_covers(core: Arc<Core>, urls: Vec<String>) {
  let Ok(missing) = tokio::task::spawn_blocking(move || covers::missing(urls)).await else {
    return;
  };
  let fetches = missing
    .into_iter()
    .map(|url| keep_cover(Arc::clone(&core), url));
  iced::futures::future::join_all(fetches).await;
}

impl App {
  /// Whether anything may enter the reserve.
  fn harvests(&self) -> bool {
    self.settings.home_wave && !self.private()
  }

  /// Whether something may be asked of YouTube for the reserve at all.
  fn neighbours_allowed(&self) -> bool {
    self.harvests()
      && self.jam.is_none()
      && !self.ui.home.offline
      && !self.reserve.refused_recently(self.clock.ms())
      && !self.reserve.paused(self.clock.moment())
      && !self.blind_active()
  }

  /// Whether the neighbours of `track`, playing, may be asked: YouTube is already streaming it.
  #[must_use]
  pub fn may_ask_neighbours(&self, track: &Track) -> bool {
    self.neighbours_allowed()
      && title_key(track, &self.data.platform).is_some()
      && !track.is_local()
      && !track.is_cached
      && !self.offline_has(track)
  }

  fn reserve_write(&mut self) -> Option<Effect> {
    let snapshot = self.reserve.take_write(self.clock.ms())?;
    let path = path();
    let generation = Store::for_path(&path).generation();
    Some(Effect::WriteReserve(Box::new(snapshot), path, generation))
  }

  fn covers_effect(&mut self, id: &SongId) -> Option<Effect> {
    let urls = self.reserve.covers_due(id, self.clock.moment());
    (!urls.is_empty()).then(|| Effect::KeepCovers(urls))
  }

  /// The listen of `track` just counted.
  pub(crate) fn neighbours_counted(&mut self, track: &Track) -> Vec<Effect> {
    if !self.harvests() {
      return Vec::new();
    }
    let Some(id) = title_key(track, &self.data.platform) else {
      return Vec::new();
    };
    let now = self.clock.moment();
    self.reserve.describe(std::slice::from_ref(track), now);
    self.reserve.played(&id);
    let mut effects = Vec::new();
    // Neither the page nor its covers when the sound does not come from YouTube: they would tell what is playing.
    if self.may_ask_neighbours(track) {
      // The video YouTube streams: the chosen one, if any.
      let video = track.chosen_video().or(track.id.as_deref());
      match video.filter(|_| self.reserve.page_due(&id, now)) {
        Some(video) => {
          self.reserve.asked(&id);
          effects.push(Effect::AskNeighbours(id, video.to_string()));
        }
        None => effects.extend(self.covers_effect(&id)),
      }
    }
    effects.extend(self.reserve_write());
    effects
  }

  /// A first page of radio received from YouTube Music: its covers wait for a counted listen.
  pub(crate) fn neighbours_page(&mut self, panel: &Panel) -> Vec<Effect> {
    if !self.harvests() {
      return Vec::new();
    }
    self.reserve.receive(panel, self.clock.moment());
    if let Some(seed) = panel.seed.as_deref() {
      self.taste_page(&key(seed));
    }
    self.reserve_write().into_iter().collect()
  }

  pub(crate) fn neighbours_reply(&mut self, reply: Reply) -> Vec<Effect> {
    let mut effects = Vec::new();
    match reply {
      Reply::Loaded(file) => self.reserve.adopt(*file),
      Reply::Page(id, result) => {
        let liked = self.ui.manage.youtube.reads.liked.take_if(|one| *one == id);
        if !self.reserve.answered(&id) || !self.harvests() {
          return effects;
        }
        // A refusal or a failure ends the series of the liked songs.
        let next = liked.is_some() && result.is_ok();
        let now = self.clock.moment();
        match result {
          Ok(panel) => {
            if self.reserve.receive_for(Some(&id), &panel, now) {
              self.taste_page(&id);
              if self.neighbours_allowed() {
                effects.extend(self.covers_effect(&id));
              }
            } else {
              self.reserve.no_page(&id, now);
            }
          }
          Err(NoPage::Refused) => self.reserve.refused(now.ms),
          Err(NoPage::Failed) => self.reserve.failed(&id, now),
        }
        if next && let Some(ask) = self.neighbours_next_liked() {
          effects.push(ask);
          effects.push(self.data_changed());
        }
      }
    }
    effects.extend(self.reserve_write());
    effects
  }

  /// Songs listed by the account: into the reserve, and the engine meets them.
  pub(crate) fn neighbours_listed(&mut self, tracks: &[Track]) -> Option<Effect> {
    if !self.harvests() {
      return None;
    }
    self.reserve.describe(tracks, self.clock.moment());
    self.taste_described(tracks.iter().filter_map(|track| title_key(track, "")));
    self.reserve_write()
  }

  /// Asks what YouTube lists around the next liked song of the account that has nothing yet, [`LIKES_A_DAY`] a day at
  /// most, one at a time: the answer asks for the following one. No cookie: the request of any listen.
  pub(crate) fn neighbours_next_liked(&mut self) -> Option<Effect> {
    let now = self.clock.moment();
    let home = &self.data.ytm_sync.home;
    let same_day = day_of(home.likes_ms, now) >= now.day(0);
    let asked = if same_day { home.likes_asked } else { 0 };
    if !self.neighbours_allowed()
      || !self.ytm_ready()
      || !self.reserve.loaded
      || self.ui.manage.youtube.reads.liked.is_some()
      || asked >= LIKES_A_DAY
    {
      return None;
    }
    let platform = &self.data.platform;
    let (id, video) = self
      .data
      .favorites
      .iter()
      .filter(|track| track.like_source.as_deref() == Some(YTM_LIKE_SOURCE))
      .filter_map(|track| {
        let id = title_key(track, platform)?;
        let video = track.chosen_video().or(track.id.as_deref())?;
        Some((id, video))
      })
      .find(|(id, _)| self.reserve.page(id).is_none() && self.reserve.page_due(id, now))?;
    let video = video.to_string();
    self.reserve.asked(&id);
    self.ui.manage.youtube.reads.liked = Some(id.clone());
    let home = &mut self.data.ytm_sync.home;
    (home.likes_ms, home.likes_asked) = (now.ms, asked.max(0) + 1);
    Some(Effect::AskNeighbours(id, video))
  }

  /// The songs listed by a page of an artist, an album, a search or Explore.
  pub(crate) fn neighbours_describe(
    &mut self,
    tag: &ReplyTag,
    result: &Result<Value, String>,
  ) -> Option<Effect> {
    let listing = matches!(
      tag,
      ReplyTag::Artist { .. }
        | ReplyTag::ArtistSongs { .. }
        | ReplyTag::AlbumTracks { .. }
        | ReplyTag::AlbumMore { .. }
        | ReplyTag::ListTracks { .. }
        | ReplyTag::Search { .. }
        | ReplyTag::SearchMore { .. }
        | ReplyTag::Versions { .. }
        | ReplyTag::Charts { .. }
    );
    let value = result
      .as_ref()
      .ok()
      .filter(|_| listing && self.harvests())?;
    let tracks: Vec<Track> = [
      &value["tracks"],
      &value["items"],
      &value["artist"]["tracks"],
      &value["artist"]["videos"],
    ]
    .into_iter()
    .filter_map(Value::as_array)
    .flatten()
    .chain([&value["top"]])
    .filter_map(|item| Track::deserialize(item).ok())
    .collect();
    self.reserve.describe(&tracks, self.clock.moment());
    self.taste_described(tracks.iter().filter_map(|track| title_key(track, "")));
    self.reserve_write()
  }

  /// YouTube says the video of `track` is gone.
  pub(crate) fn neighbours_lost(&mut self, track: &Track) {
    if self.harvests()
      && let Some(id) = title_key(track, &self.data.platform)
    {
      self.reserve.lost(&id, self.clock.moment());
    }
  }

  /// Private listening was turned on while `track` plays: its page would tell it was listened to.
  pub(crate) fn neighbours_forget(&mut self, track: &Track) -> Option<Effect> {
    let id = title_key(track, &self.data.platform)?;
    self.reserve.forget(&id);
    self.reserve_write()
  }

  /// Empties the reserve with the listening: its pages tell which titles were heard.
  pub(crate) fn neighbours_clear(&mut self) -> Option<Effect> {
    self.reserve.clear();
    self.reserve_write()
  }
}

#[cfg(test)]
#[path = "neighbours_tests.rs"]
mod tests;
