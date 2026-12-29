//! Every listen with its hour (`listen-log.json`: this month and the last; `listen-log-archive.json`: 36 months,
//! one total per song and source before that). Never sent anywhere.
//!
//! One row per listen beside a table of songs and one of devices. The archive is written before the log drops
//! what moved to it: a stop between the two leaves a listen in both, read once.

use crate::app::{App, Effect};
use crate::blind_test::is_masked;
use crate::clock::Clock;
use crate::library::split_artists;
use crate::listen_stats::{Heard, ListenStats};
use crate::loudness;
use crate::past_listens::{self, Past, Translated, name_key};
use crate::screens::Screen;
use crate::user_data::Track;
use riff_core::backup;
use riff_core::persist::{self, Loaded, MAX_FILE_BYTES, Store, Written, parse_object};
use riff_core::services::takeout::Listened;
use riff_taste::{
  Device, DeviceId, DeviceKind, End, Listen, Moment, Origin, Song, SongId, Source, Total,
};
use serde::de::DeserializeOwned;
use serde::ser::{SerializeSeq, Serializer};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

pub const FILE_NAME: &str = backup::LOG;
pub const ARCHIVE_NAME: &str = backup::LOG_ARCHIVE;
const VERSION: u64 = 1;
pub const MAX_LISTENS: usize = 200_000;
pub(crate) const MAX_TEXT: usize = 300;
pub(crate) const MAX_KEY: usize = 600;
/// Two files fit beside the library in a backup, and each is read back under the limit of a file.
const MAX_BYTES: usize = 32 * 1024 * 1024;
const DAY_MS: i64 = 86_400_000;
/// A year past 3000 is a damaged row.
const MAX_MS: i64 = 32_503_680_000_000;
/// Months the archive keeps one listen at a time, the current one included.
const ARCHIVE_MONTHS: i32 = 36;
/// Seconds since a gesture the rules tell apart. The archive keeps no finer: exact and kept three years, they
/// would say when this person sleeps.
const IDLE_STEPS: [u32; 4] = [0, 900, 5_400, 21_600];
const MAX_HISTORY_SEEDS: usize = 100;
const MAX_STAT_SEEDS: u64 = 50;
/// The account data dates a listen to the minute: its start can fall just outside the period it belongs to.
const MINUTE_MS: i64 = 60_000;

const ESTIMATED: u8 = 1;
const MUTED: u8 = 2;
const PICKED: u8 = 4;
const KEPT: u8 = 8;

/// One job on the two files at a time.
static FILES: Mutex<()> = Mutex::new(());

fn turn() -> MutexGuard<'static, ()> {
  FILES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the table of songs holds beside the id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SongInfo {
  pub title: String,
  pub artist: String,
  /// As the engine measured it.
  pub seconds: Option<u32>,
}

/// What makes two rows the same listen: device, first sound, song.
pub type Key = (u64, i64, SongId);

fn key(listen: &Listen) -> Key {
  (listen.device.id.0, listen.start.ms, listen.song.clone())
}

pub(crate) fn cut(text: &str, max: usize) -> String {
  text.chars().take(max).collect()
}

/// Year and month, local time, as one number.
fn month(at: Moment) -> i32 {
  let local = at.ms.saturating_add(i64::from(at.offset_minutes) * 60_000);
  jiff::Timestamp::from_millisecond(local).map_or(0, |time| {
    let date = jiff::tz::TimeZone::UTC.to_datetime(time);
    i32::from(date.year()) * 12 + i32::from(date.month()) - 1
  })
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ListenLog {
  /// Number of this computer; 0: not drawn yet.
  device: u64,
  songs: HashMap<SongId, SongInfo>,
  /// Oldest first.
  listens: Vec<Listen>,
  /// Archive only.
  totals: Vec<Total>,
  /// Archive only: the rows the last move folded into `totals`, so that a stop before the log drops them counts
  /// them once.
  folded: HashSet<Key>,
}

/// Content of a file.
#[derive(Debug)]
pub enum Parsed {
  Log(ListenLog),
  /// Written by a later version: left alone.
  Newer,
}

/// Where a file was found.
enum Found {
  File(ListenLog),
  Backup(ListenLog),
  Nowhere,
  Locked,
}

fn newest_backup(dir: &Path, name: &str) -> Option<ListenLog> {
  backup::list(dir)
    .into_iter()
    .filter(|entry| entry.restorable)
    .find_map(|entry| {
      let files = backup::read(dir, &entry.name).ok()?;
      let (_, bytes) = files.iter().find(|(file, _)| *file == name)?;
      match parse(bytes)? {
        Parsed::Log(log) => Some(log),
        Parsed::Newer => None,
      }
    })
}

/// Reads `name` of `dir`: a damaged file is set aside and the latest copy takes its place, a newer one is locked.
fn load_file(dir: &Path, name: &str, now_ms: i64) -> Found {
  let store = Store::for_path(&dir.join(name));
  match store.load_with(u64::try_from(now_ms).unwrap_or(0), parse) {
    Loaded::Ok(Parsed::Log(log)) => Found::File(log),
    Loaded::Ok(Parsed::Newer) => {
      store.lock_writes();
      Found::Locked
    }
    Loaded::Missing | Loaded::SetAside(_) => {
      newest_backup(dir, name).map_or(Found::Nowhere, Found::Backup)
    }
    Loaded::Locked => Found::Locked,
  }
}

/// A newer file that was never read is not overwritten either.
fn guard_newer(path: &Path) {
  if let persist::Read::Bytes(bytes) = persist::read(path, MAX_FILE_BYTES)
    && matches!(parse(&bytes), Some(Parsed::Newer))
  {
    Store::for_path(path).lock_writes();
  }
}

/// `true` if the bytes reached the disk. A failure stays in memory and goes with the next write.
fn put(path: &Path, generation: u64, bytes: &[u8]) -> bool {
  match Store::for_path(path).write(generation, bytes) {
    Ok(written) => written == Written::Written,
    Err(err) => {
      tracing::warn!(error = %err, "writing the listening log");
      false
    }
  }
}

/// A field of a row; `None` if it does not fit its type.
fn field<T: DeserializeOwned>(row: &[Value], at: usize) -> Option<T> {
  T::deserialize(row.get(at)?).ok()
}

fn device_number(value: &Value) -> Option<u64> {
  u64::from_str_radix(value.as_str()?, 16).ok()
}

/// `None`: not a log. A row that cannot be read is skipped.
#[must_use]
pub fn parse(bytes: &[u8]) -> Option<Parsed> {
  let map = parse_object(bytes)?;
  match map.get("version").and_then(Value::as_u64)? {
    0 => return None,
    VERSION => {}
    _ => return Some(Parsed::Newer),
  }
  let rows = |name: &str| map.get(name).and_then(Value::as_array);
  let mut log = ListenLog::new(map.get("device").and_then(device_number).unwrap_or(0));
  let songs: Vec<Option<SongId>> = rows("songs")?
    .iter()
    .map(|row| {
      let row = row.as_array()?;
      let id: String = field(row, 0)?;
      if id.is_empty() {
        return None;
      }
      let id = SongId::new(&cut(&id, MAX_KEY));
      let info = SongInfo {
        title: cut(&field::<String>(row, 1)?, MAX_TEXT),
        artist: cut(&field::<String>(row, 2)?, MAX_TEXT),
        seconds: field(row, 3)?,
      };
      log.songs.insert(id.clone(), info);
      Some(id)
    })
    .collect();
  let devices: Vec<Option<Device>> = rows("devices")
    .into_iter()
    .flatten()
    .map(|row| {
      let row = row.as_array()?;
      Some(Device {
        id: DeviceId(device_number(row.first()?)?),
        kind: field(row, 1)?,
      })
    })
    .collect();
  let song = |row: &[Value], at: usize| songs.get(field::<usize>(row, at)?)?.clone();
  log.listens = rows("listens")?
    .iter()
    .filter_map(|row| {
      let row = row.as_array()?;
      let ms: i64 = field(row, 2).filter(|ms| (0..MAX_MS).contains(ms))?;
      let offset_minutes: i16 =
        field(row, 3).filter(|minutes: &i16| minutes.unsigned_abs() <= 24 * 60)?;
      let heard: Option<u32> = field(row, 5)?;
      let lasted: Option<u32> = field(row, 4)?;
      let flags: u8 = if row.len() > 11 { field(row, 11)? } else { 0 };
      Some(Listen {
        song: song(row, 0)?,
        device: (*devices.get(field::<usize>(row, 1)?)?)?,
        source: if row.len() > 10 {
          field(row, 10)?
        } else {
          Source::Riff
        },
        start: Moment { ms, offset_minutes },
        estimated: flags & ESTIMATED != 0,
        lasted: lasted.map(|lasted| lasted.min(heard.unwrap_or(0).saturating_add(86_400))),
        heard,
        idle_start: field(row, 6)?,
        idle_end: field(row, 7)?,
        muted: flags & MUTED != 0,
        end: field(row, 8)?,
        origin: field(row, 9)?,
        picked: flags & PICKED != 0,
        kept: flags & KEPT != 0,
      })
    })
    .collect();
  log.totals = rows("totals")
    .into_iter()
    .flatten()
    .filter_map(|row| {
      let row = row.as_array()?;
      Some(Total {
        song: song(row, 0)?,
        source: field(row, 1)?,
        plays: field(row, 2)?,
        first_ms: field(row, 3)?,
        last_ms: field(row, 4)?,
      })
    })
    .collect();
  log.folded = rows("folded")
    .into_iter()
    .flatten()
    .filter_map(|row| {
      let row = row.as_array()?;
      Some((device_number(row.get(1)?)?, field(row, 2)?, song(row, 0)?))
    })
    .collect();
  log.settle();
  Some(Parsed::Log(log))
}

/// A row of `listens`. The trailing source and flags are left out when they say Riff and nothing.
struct Row<'a> {
  song: usize,
  device: usize,
  listen: &'a Listen,
}

impl Serialize for Row<'_> {
  fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
    let listen = self.listen;
    let flags = [
      (listen.estimated, ESTIMATED),
      (listen.muted, MUTED),
      (listen.picked, PICKED),
      (listen.kept, KEPT),
    ]
    .into_iter()
    .filter(|(set, _)| *set)
    .fold(0, |flags, (_, bit)| flags | bit);
    let mut row = serializer.serialize_seq(None)?;
    row.serialize_element(&self.song)?;
    row.serialize_element(&self.device)?;
    row.serialize_element(&listen.start.ms)?;
    row.serialize_element(&listen.start.offset_minutes)?;
    row.serialize_element(&listen.lasted)?;
    row.serialize_element(&listen.heard)?;
    row.serialize_element(&listen.idle_start)?;
    row.serialize_element(&listen.idle_end)?;
    row.serialize_element(&listen.end)?;
    row.serialize_element(&listen.origin)?;
    if listen.source != Source::Riff || flags != 0 {
      row.serialize_element(&listen.source)?;
    }
    if flags != 0 {
      row.serialize_element(&flags)?;
    }
    row.end()
  }
}

/// Index of `value` in `table`, added at its end if new.
fn index_of<'a, K: Clone + std::hash::Hash + Eq, V>(
  seen: &mut HashMap<K, usize>,
  table: &mut Vec<V>,
  value: &'a K,
  row: impl FnOnce(&'a K) -> V,
) -> usize {
  *seen.entry(value.clone()).or_insert_with(|| {
    table.push(row(value));
    table.len() - 1
  })
}

impl ListenLog {
  #[must_use]
  pub fn new(device: u64) -> Self {
    Self {
      device,
      ..Self::default()
    }
  }

  #[must_use]
  pub const fn device(&self) -> u64 {
    self.device
  }

  #[must_use]
  pub fn listens(&self) -> &[Listen] {
    &self.listens
  }

  #[must_use]
  pub fn totals(&self) -> &[Total] {
    &self.totals
  }

  #[must_use]
  pub fn song(&self, id: &SongId) -> Option<&SongInfo> {
    self.songs.get(id)
  }

  /// Number of this computer, drawn once.
  fn draw(&mut self) -> bool {
    if self.device != 0 {
      return false;
    }
    let drawn = getrandom::u64().unwrap_or_else(|_| riff_core::util::now_millis());
    self.device = drawn.max(1);
    true
  }

  /// Puts a listen and its song in the tables, whatever the log holds already.
  fn hold(&mut self, mut listen: Listen, info: &SongInfo) -> Listen {
    let id = cut(listen.song.as_str(), MAX_KEY);
    if id != listen.song.as_str() {
      listen.song = SongId::new(&id);
    }
    // A listen of this computer takes its number; an import keeps none.
    if listen.device.kind == DeviceKind::Computer {
      listen.device.id = DeviceId(self.device);
    }
    let held = self.songs.entry(listen.song.clone()).or_default();
    held.title = cut(&info.title, MAX_TEXT);
    held.artist = cut(&info.artist, MAX_TEXT);
    held.seconds = info.seconds.or(held.seconds);
    listen
  }

  /// Notes a listen, once: the same device, first sound and song are ignored.
  pub fn push(&mut self, listen: Listen, info: SongInfo) {
    let listen = self.hold(listen, &info);
    let noted = self.listens.iter().rev().any(|other| {
      other.start.ms == listen.start.ms
        && other.device.id == listen.device.id
        && other.song == listen.song
    });
    if noted {
      return;
    }
    let at = self
      .listens
      .partition_point(|other| other.start.ms <= listen.start.ms);
    self.listens.insert(at, listen);
    self.bound();
  }

  /// [`ListenLog::push`] of many at once.
  pub fn extend(&mut self, many: impl IntoIterator<Item = (Listen, SongInfo)>) {
    for (listen, info) in many {
      let listen = self.hold(listen, &info);
      self.listens.push(listen);
    }
    self.settle();
  }

  /// Oldest first, each listen once, within the bound.
  fn settle(&mut self) {
    self.order();
    self.bound();
  }

  /// Oldest first, each listen once.
  fn order(&mut self) {
    self.listens.sort_by_key(|listen| listen.start.ms);
    let mut seen = HashSet::with_capacity(self.listens.len());
    self.listens.retain(|listen| seen.insert(key(listen)));
  }

  fn bound(&mut self) {
    let excess = self.listens.len().saturating_sub(MAX_LISTENS);
    self.listens.drain(..excess);
  }

  /// Forgets everything but the number of the computer.
  pub fn clear(&mut self) {
    *self = Self::new(self.device);
  }

  pub fn remove(&mut self, keys: &[Key]) {
    let gone: HashSet<&Key> = keys.iter().collect();
    self.listens.retain(|listen| !gone.contains(&key(listen)));
  }

  /// What is neither of the month of `now` nor of the one before, with its songs.
  #[must_use]
  pub fn roll(&self, now: Moment) -> Self {
    let first_kept = month(now) - 1;
    let mut old = Self::new(self.device);
    for listen in self
      .listens
      .iter()
      .filter(|listen| month(listen.start) < first_kept)
    {
      if let Some(info) = self.songs.get(&listen.song) {
        old.songs.insert(listen.song.clone(), info.clone());
      }
      old.listens.push(listen.clone());
    }
    old
  }

  /// The archive takes the rows of `old`, then folds what is older than it keeps.
  fn take_in(&mut self, old: &Self, now: Moment) {
    let first_kept = month(now) - (ARCHIVE_MONTHS - 1);
    // Past its room the archive folds its oldest rows as it does the aged ones: nothing is dropped.
    let cut = room_cut(self.listens.iter().chain(&old.listens));
    let gone = |listen: &Listen| month(listen.start) < first_kept || listen.start.ms < cut;
    let (aged, recent): (Vec<&Listen>, Vec<&Listen>) =
      old.listens.iter().partition(|listen| gone(listen));
    for (id, info) in &old.songs {
      self.songs.insert(id.clone(), info.clone());
    }
    self.listens.extend(recent.into_iter().cloned());
    self.order();
    // What aged in the archive leaves it in this same write: nothing to remember of it.
    let (own, kept): (Vec<Listen>, Vec<Listen>) = std::mem::take(&mut self.listens)
      .into_iter()
      .partition(|listen| gone(listen));
    self.listens = kept;
    let mut counted = std::mem::take(&mut self.folded);
    counted.extend(own.iter().map(key));
    let mut folding: Vec<&Listen> = own.iter().collect();
    for listen in aged {
      let key = key(listen);
      if !counted.contains(&key) {
        folding.push(listen);
      }
      self.folded.insert(key);
    }
    self.fold(folding);
    let step = |seconds: u32| {
      IDLE_STEPS
        .into_iter()
        .rev()
        .find(|&step| step <= seconds)
        .unwrap_or(0)
    };
    for listen in &mut self.listens {
      listen.idle_start = listen.idle_start.map(step);
      listen.idle_end = listen.idle_end.map(step);
    }
  }

  /// Where each total is.
  fn total_places(&self) -> HashMap<(SongId, Source), usize> {
    self
      .totals
      .iter()
      .enumerate()
      .map(|(at, total)| ((total.song.clone(), total.source), at))
      .collect()
  }

  fn fold<'a>(&mut self, listens: impl IntoIterator<Item = &'a Listen>) {
    let mut places = self.total_places();
    for listen in listens {
      let ms = listen.start.ms;
      let at = *places
        .entry((listen.song.clone(), listen.source))
        .or_insert_with(|| {
          self.totals.push(Total {
            song: listen.song.clone(),
            source: listen.source,
            plays: 0,
            first_ms: ms,
            last_ms: ms,
          });
          self.totals.len() - 1
        });
      let total = &mut self.totals[at];
      total.plays = total.plays.saturating_add(1);
      total.first_ms = total.first_ms.min(ms);
      total.last_ms = total.last_ms.max(ms);
    }
  }

  /// Totals of a file imported now. A total already there for a song, over a period that overlaps, is the same
  /// listens: the larger one stays. Apart, they add up.
  fn merge_totals(&mut self, fresh: Vec<Total>) {
    let mut places = self.total_places();
    // A Spotify title has another id once the library holds it, or holds it no more: found again by its name.
    let brought: HashSet<&SongId> = fresh.iter().map(|total| &total.song).collect();
    let mut moved: HashMap<String, usize> = self
      .totals
      .iter()
      .enumerate()
      .filter(|(_, total)| total.source == Source::Spotify && !brought.contains(&total.song))
      .filter_map(|(at, total)| {
        let info = self.songs.get(&total.song)?;
        Some((name_key(&info.artist, &info.title), at))
      })
      .collect();
    for new in fresh {
      let at = places
        .get(&(new.song.clone(), new.source))
        .copied()
        .or_else(|| {
          let info = self.songs.get(&new.song)?;
          (new.source == Source::Spotify)
            .then(|| moved.remove(&name_key(&info.artist, &info.title)))
            .flatten()
        });
      let Some(at) = at else {
        places.insert((new.song.clone(), new.source), self.totals.len());
        self.totals.push(new);
        continue;
      };
      let old = &mut self.totals[at];
      old.song = new.song;
      if old.first_ms <= new.last_ms && new.first_ms <= old.last_ms {
        if new.plays > old.plays {
          old.plays = new.plays;
          old.first_ms = new.first_ms;
          old.last_ms = new.last_ms;
        }
      } else {
        old.plays = old.plays.saturating_add(new.plays);
        old.first_ms = old.first_ms.min(new.first_ms);
        old.last_ms = old.last_ms.max(new.last_ms);
      }
    }
  }

  /// First and last start of the rows of the extended Spotify history.
  fn extended_period<'a>(listens: impl IntoIterator<Item = &'a Listen>) -> Option<(i64, i64)> {
    listens
      .into_iter()
      .filter(|listen| listen.source == Source::Spotify && !plain(listen))
      .map(|listen| listen.start.ms)
      .fold(None, |period, ms| {
        let (first, last) = period.unwrap_or((ms, ms));
        Some((first.min(ms), last.max(ms)))
      })
  }

  /// The archive takes the rows of an import: those of the two last months go back to the log in memory, the
  /// ones older than it keeps one by one become totals.
  fn import(
    &mut self,
    rows: Vec<(Listen, SongInfo)>,
    memory: &Self,
    source: Source,
    now: Moment,
  ) -> (Vec<(Listen, SongInfo)>, Replaced, usize) {
    let first_archived = month(now) - (ARCHIVE_MONTHS - 1);
    let first_recent = month(now) - 1;
    // What aged here since the last write is folded first, to be compared as totals.
    let (aged, kept): (Vec<Listen>, Vec<Listen>) = std::mem::take(&mut self.listens)
      .into_iter()
      .partition(|listen| month(listen.start) < first_archived);
    self.listens = kept;
    self.fold(&aged);

    let full = Self::extended_period(rows.iter().map(|(listen, _)| listen));
    let held = Self::extended_period(self.listens.iter().chain(&memory.listens));
    // The account data says less of the period the extended history covers: left out there.
    let covered = |listen: &Listen| {
      source == Source::Spotify
        && plain(listen)
        && [full, held]
          .into_iter()
          .flatten()
          .any(|period| within(period, listen.start.ms))
    };
    let mut seen = HashSet::with_capacity(rows.len());
    let mut rows: Vec<(Listen, SongInfo)> = rows
      .into_iter()
      .filter(|(listen, _)| !covered(listen) && seen.insert((listen.start.ms, listen.song.clone())))
      .collect();
    rows.sort_by_key(|(listen, _)| listen.start.ms);
    let count = rows.len();

    let replaced = Replaced::new(source, &rows, full);
    replaced.apply(self);

    // The names already held stay: the next import tells a song by them.
    for (listen, info) in &rows {
      let held = self
        .songs
        .entry(listen.song.clone())
        .or_insert_with(|| info.clone());
      held.seconds = held.seconds.or(info.seconds);
    }
    let (recent, rows): (Vec<_>, Vec<_>) = rows
      .into_iter()
      .partition(|(listen, _)| month(listen.start) >= first_recent);
    let (mut old, rows): (Vec<_>, Vec<_>) = rows
      .into_iter()
      .partition(|(listen, _)| month(listen.start) < first_archived);
    let cut = room_cut(
      self
        .listens
        .iter()
        .chain(rows.iter().map(|(listen, _)| listen)),
    );
    let (over, rows): (Vec<_>, Vec<_>) = rows
      .into_iter()
      .partition(|(listen, _)| listen.start.ms < cut);
    old.extend(over);

    let mut fresh = Self::default();
    fresh.fold(old.iter().map(|(listen, _)| listen));
    self.merge_totals(fresh.totals);
    let (over, kept): (Vec<Listen>, Vec<Listen>) = std::mem::take(&mut self.listens)
      .into_iter()
      .partition(|listen| listen.start.ms < cut);
    self.listens = kept;
    self.fold(&over);
    self
      .listens
      .extend(rows.into_iter().map(|(listen, _)| listen));
    self.order();
    (recent, replaced, count)
  }

  /// A clock that was ahead: more than a day from now, the date is a guess, that of the last sure listen.
  fn date_future(&mut self, now_ms: i64) -> bool {
    let limit = now_ms.saturating_add(DAY_MS);
    if self.listens.iter().all(|listen| listen.start.ms <= limit) {
      return false;
    }
    // Nothing before this instant: it is the clock of now that is wrong, the dates stay.
    let Some(sure) = self
      .listens
      .iter()
      .filter(|listen| !listen.estimated && listen.start.ms <= limit)
      .map(|listen| listen.start.ms)
      .max()
    else {
      return false;
    };
    let ahead = self
      .listens
      .iter_mut()
      .filter(|listen| listen.start.ms > limit);
    // One millisecond apart: two listens of a song stay two.
    for (after, listen) in (1..).zip(ahead) {
      listen.start.ms = sure + after;
      listen.estimated = true;
    }
    self.settle();
    true
  }

  fn encode(&self, from: usize) -> Vec<u8> {
    #[derive(Serialize)]
    struct File<'a> {
      version: u64,
      device: String,
      songs: Vec<(&'a str, &'a str, &'a str, Option<u32>)>,
      devices: Vec<(String, DeviceKind)>,
      listens: Vec<Row<'a>>,
      #[serde(skip_serializing_if = "Vec::is_empty")]
      totals: Vec<(usize, Source, u32, i64, i64)>,
      #[serde(skip_serializing_if = "Vec::is_empty")]
      folded: Vec<(usize, String, i64)>,
    }
    let hex = |number: u64| format!("{number:016x}");
    let unknown = SongInfo::default();
    let (mut seen, mut songs) = (HashMap::new(), Vec::new());
    let mut song = |id: &SongId| {
      *seen.entry(id.clone()).or_insert_with(|| {
        let (id, info) = self
          .songs
          .get_key_value(id)
          .map_or((None, &unknown), |(id, info)| (Some(id), info));
        songs.push((
          id.map_or("", SongId::as_str),
          info.title.as_str(),
          info.artist.as_str(),
          info.seconds,
        ));
        songs.len() - 1
      })
    };
    let (mut seen_devices, mut devices) = (HashMap::new(), Vec::new());
    let listens = self.listens[from..]
      .iter()
      .map(|listen| Row {
        song: song(&listen.song),
        device: index_of(&mut seen_devices, &mut devices, &listen.device, |device| {
          (hex(device.id.0), device.kind)
        }),
        listen,
      })
      .collect();
    let totals = self
      .totals
      .iter()
      .map(|total| {
        (
          song(&total.song),
          total.source,
          total.plays,
          total.first_ms,
          total.last_ms,
        )
      })
      .collect();
    let folded = self
      .folded
      .iter()
      .map(|(device, ms, id)| (song(id), hex(*device), *ms))
      .collect();
    serde_json::to_vec(&File {
      version: VERSION,
      device: hex(self.device),
      songs,
      devices,
      listens,
      totals,
      folded,
    })
    .unwrap_or_default()
  }

  /// The file; past its size, the oldest listens are left out.
  #[must_use]
  pub fn to_json(&self) -> Vec<u8> {
    let mut from = 0;
    loop {
      let bytes = self.encode(from);
      if bytes.len() <= MAX_BYTES || from >= self.listens.len() {
        return bytes;
      }
      from += (self.listens.len() - from) / 4 + 1;
    }
  }

  /// Everything kept in `dir`, without changing it: songs, listens oldest first, totals of the older ones.
  #[must_use]
  pub fn read_all(dir: &Path) -> (Vec<Song>, Vec<Listen>, Vec<Total>) {
    let read = |name: &str| match persist::read(&dir.join(name), MAX_FILE_BYTES) {
      persist::Read::Bytes(bytes) => match parse(&bytes) {
        Some(Parsed::Log(log)) => log,
        _ => Self::default(),
      },
      _ => Self::default(),
    };
    let mut all = read(ARCHIVE_NAME);
    let log = read(FILE_NAME);
    all.songs.extend(log.songs);
    all.listens.extend(log.listens);
    all.settle();
    all.date_future(Clock::System.ms());
    let songs = all
      .songs
      .into_iter()
      .map(|(id, info)| Song {
        id,
        artists: split_artists(&info.artist),
        title: info.title,
        artist: info.artist,
        album: None,
        seconds: info.seconds,
        year: None,
        video: None,
        lyrics: None,
      })
      .collect();
    (songs, all.listens, all.totals)
  }

  /// What a first launch already knows: the history at its dates, then the other listens of the statistics,
  /// spread over the time they were counted in.
  fn seed(&mut self, history: &[Track], stats: &ListenStats, platform: &str, clock: Clock) {
    let mut seeds = Vec::new();
    let mut taken: HashMap<String, u64> = HashMap::new();
    let seed = |id: &str, at: i64, imported: bool| Listen {
      song: SongId::new(id),
      device: Device {
        id: DeviceId(0),
        kind: if imported {
          DeviceKind::Unknown
        } else {
          DeviceKind::Computer
        },
      },
      source: Source::Riff,
      start: clock.moment_at(at),
      estimated: false,
      lasted: None,
      heard: None,
      idle_start: None,
      idle_end: None,
      muted: false,
      end: None,
      origin: Origin::Import,
      picked: false,
      kept: false,
    };
    let dated = history
      .iter()
      .filter_map(|track| Some((track, track.played_at.filter(|&at| at > 0 && at < MAX_MS)?)));
    for (track, at) in dated.take(MAX_HISTORY_SEEDS) {
      if !identified(track) {
        continue;
      }
      let id = track.canonical_id(platform);
      // The date of an import is the one of the other device.
      let imported = stats
        .tracks
        .get(&id)
        .is_some_and(|stat| stat.imported && stat.last == at);
      let info = SongInfo {
        title: track.title.clone().unwrap_or_default(),
        artist: track.artist.clone().unwrap_or_default(),
        seconds: None,
      };
      seeds.push((seed(&id, at, imported), info));
      *taken.entry(id).or_default() += 1;
    }
    for (id, stat) in &stats.tracks {
      let count = stat
        .plays
        .saturating_sub(taken.get(id).copied().unwrap_or(0))
        .min(MAX_STAT_SEEDS) as i64;
      let last = stat.last;
      if !(1..MAX_MS).contains(&last) {
        continue;
      }
      let first = if (1..=last).contains(&stat.first) {
        stat.first
      } else {
        last
      };
      let info = SongInfo {
        title: stat.title.clone(),
        artist: stat.artist.clone(),
        seconds: None,
      };
      for n in 0..count {
        let spread = if count == 1 {
          last
        } else {
          first + (last - first) / (count - 1) * n
        };
        // Apart from each other and from the date of the history.
        let mut listen = seed(id, (spread - n - 1).max(0), stat.imported);
        listen.estimated = true;
        seeds.push((listen, info.clone()));
      }
    }
    self.extend(seeds);
  }
}

/// A track the log can name again.
fn identified(track: &Track) -> bool {
  [&track.id, &track.url, &track.path, &track.title]
    .into_iter()
    .any(|field| field.as_deref().is_some_and(|text| !text.is_empty()))
}

/// The listen `heard` makes; `None` for a track without any identity.
fn noted(heard: &Heard, platform: &str) -> Option<(Listen, SongInfo)> {
  let track = &heard.track;
  if !identified(track) || is_masked(track) {
    return None;
  }
  let whole = |seconds: f64| seconds.round() as u32;
  let listen = Listen {
    song: SongId::new(&track.canonical_id(platform)),
    device: Device {
      id: DeviceId(0),
      kind: DeviceKind::Computer,
    },
    source: Source::Riff,
    start: heard.start,
    estimated: false,
    lasted: Some(
      (heard.until_ms.saturating_sub(heard.start.ms) / 1000).clamp(0, i64::from(u32::MAX)) as u32,
    ),
    heard: Some(whole(heard.seconds)),
    idle_start: heard.idle_start,
    idle_end: heard.idle_end,
    muted: heard.muted,
    end: None,
    origin: heard.asked.origin,
    picked: heard.asked.picked,
    kept: heard.kept,
  };
  let info = SongInfo {
    title: cut(track.title.as_deref().unwrap_or(""), MAX_TEXT),
    artist: cut(track.artist.as_deref().unwrap_or(""), MAX_TEXT),
    seconds: (heard.duration > 0.0).then(|| whole(heard.duration)),
  };
  Some((listen, info))
}

/// The listen still open, kept with the playback position for a stop that closes nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenListen {
  pub song: String,
  pub title: String,
  pub artist: String,
  pub seconds: Option<u32>,
  pub start_ms: i64,
  pub offset: i16,
  pub lasted: u32,
  pub heard: u32,
  pub idle_start: Option<u32>,
  pub idle_end: Option<u32>,
  pub muted: bool,
  pub origin: Origin,
  pub picked: bool,
  pub kept: bool,
}

impl OpenListen {
  #[must_use]
  pub fn new(listen: &Listen, info: &SongInfo) -> Self {
    Self {
      song: listen.song.as_str().to_string(),
      title: info.title.clone(),
      artist: info.artist.clone(),
      seconds: info.seconds,
      start_ms: listen.start.ms,
      offset: listen.start.offset_minutes,
      lasted: listen.lasted.unwrap_or(0),
      heard: listen.heard.unwrap_or(0),
      idle_start: listen.idle_start,
      idle_end: listen.idle_end,
      muted: listen.muted,
      origin: listen.origin,
      picked: listen.picked,
      kept: listen.kept,
    }
  }

  /// The listen as it enters the log: stopped. `None` if the file held nonsense.
  fn closed(&self) -> Option<(Listen, SongInfo)> {
    let valid = !self.song.is_empty()
      && (0..MAX_MS).contains(&self.start_ms)
      && self.offset.unsigned_abs() <= 24 * 60;
    valid.then(|| {
      let listen = Listen {
        song: SongId::new(&cut(&self.song, MAX_KEY)),
        device: Device {
          id: DeviceId(0),
          kind: DeviceKind::Computer,
        },
        source: Source::Riff,
        start: Moment {
          ms: self.start_ms,
          offset_minutes: self.offset,
        },
        estimated: false,
        lasted: Some(self.lasted.min(self.heard.saturating_add(86_400))),
        heard: Some(self.heard),
        idle_start: self.idle_start,
        idle_end: self.idle_end,
        muted: self.muted,
        end: Some(End::Stop),
        origin: self.origin,
        picked: self.picked,
        kept: self.kept,
      };
      let info = SongInfo {
        title: self.title.clone(),
        artist: self.artist.clone(),
        seconds: self.seconds,
      };
      (listen, info)
    })
  }
}

/// The first read, after the first screen.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadJob {
  pub dir: PathBuf,
  pub clock: Clock,
  pub platform: String,
  pub history: Vec<Track>,
  pub stats: ListenStats,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Read {
  pub log: ListenLog,
  /// Not as on disk: to be written.
  pub dirty: bool,
}

impl ReadJob {
  #[must_use]
  pub fn run(&self) -> Read {
    let _turn = turn();
    self.read()
  }

  fn read(&self) -> Read {
    let now = self.clock.ms();
    let (mut log, mut dirty) = match load_file(&self.dir, FILE_NAME, now) {
      Found::File(log) => (log, false),
      Found::Backup(log) => (log, true),
      Found::Nowhere => {
        let mut log = ListenLog::default();
        log.draw();
        log.seed(&self.history, &self.stats, &self.platform, self.clock);
        (log, true)
      }
      Found::Locked => (ListenLog::default(), false),
    };
    dirty |= log.draw();
    dirty |= log.date_future(now);
    Read { log, dirty }
  }
}

/// Moves what is old enough to the archive; `true` once it is there.
fn archive(dir: &Path, old: &ListenLog, generation: u64, now: Moment) -> bool {
  let mut archive = match load_file(dir, ARCHIVE_NAME, now.ms) {
    Found::File(log) | Found::Backup(log) => log,
    Found::Nowhere => ListenLog::new(old.device),
    Found::Locked => return false,
  };
  archive.take_in(old, now);
  put(&dir.join(ARCHIVE_NAME), generation, &archive.to_json())
}

/// A write of the log, off the UI thread.
#[derive(Debug, Clone, PartialEq)]
pub struct WriteJob {
  pub dir: PathBuf,
  pub log: Arc<ListenLog>,
  generation: u64,
  now: Moment,
  /// First sound of the recovered listen: once written here, it leaves the playback position.
  recovered: Option<i64>,
}

fn generation(dir: &Path) -> u64 {
  Store::for_path(&dir.join(FILE_NAME)).generation()
}

impl WriteJob {
  #[must_use]
  pub fn new(dir: PathBuf, log: Arc<ListenLog>, now: Moment, recovered: Option<i64>) -> Self {
    let generation = generation(&dir);
    Self {
      dir,
      log,
      generation,
      now,
      recovered,
    }
  }

  /// Returns the listens now in the archive, to be dropped from memory.
  pub fn run(&self) -> Vec<Key> {
    let _turn = turn();
    let path = self.dir.join(FILE_NAME);
    if Store::for_path(&path).is_locked() {
      return Vec::new();
    }
    let old = self.log.roll(self.now);
    let (moved, bytes) =
      if !old.listens.is_empty() && archive(&self.dir, &old, self.generation, self.now) {
        let moved: Vec<Key> = old.listens.iter().map(key).collect();
        let mut kept = ListenLog::clone(&self.log);
        kept.remove(&moved);
        (moved, kept.to_json())
      } else {
        (Vec::new(), self.log.to_json())
      };
    if put(&path, self.generation, &bytes) && self.recovered.is_some() {
      crate::resume::drop_open(&self.dir, self.recovered);
    }
    moved
  }
}

/// Both files replaced: cleared, or restored from a copy.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplaceJob {
  pub dir: PathBuf,
  pub log: Arc<ListenLog>,
  /// `None`: the archive stays.
  pub archive: Option<Vec<u8>>,
  generation: u64,
  /// The open listen of the playback position goes too.
  cleared: bool,
}

impl ReplaceJob {
  #[must_use]
  pub fn clear(dir: PathBuf, log: Arc<ListenLog>) -> Self {
    let archive = Some(ListenLog::new(log.device).to_json());
    let generation = generation(&dir);
    Self {
      dir,
      log,
      archive,
      generation,
      cleared: true,
    }
  }

  #[must_use]
  pub fn restore(dir: PathBuf, log: Arc<ListenLog>, archive: Option<Vec<u8>>) -> Self {
    let generation = generation(&dir);
    Self {
      dir,
      log,
      archive,
      generation,
      cleared: false,
    }
  }

  pub fn run(&self) {
    let _turn = turn();
    self.replace();
  }

  fn replace(&self) {
    let [path, archive] = [FILE_NAME, ARCHIVE_NAME].map(|name| self.dir.join(name));
    guard_newer(&path);
    guard_newer(&archive);
    let mut log = ListenLog::clone(&self.log);
    // Cleared before the first read: the number is in the file.
    if log.device == 0
      && let persist::Read::Bytes(bytes) = persist::read(&path, MAX_FILE_BYTES)
      && let Some(Parsed::Log(old)) = parse(&bytes)
    {
      log.device = old.device;
    }
    // The same bytes again when the archive stays: a move still in flight must not write over them.
    let kept = || match persist::read(&archive, MAX_FILE_BYTES) {
      persist::Read::Bytes(bytes) => Some(bytes),
      _ => None,
    };
    // A log of a later version is left alone, and no archive appears beside it.
    let write = !Store::for_path(&path).is_locked() || archive.exists();
    if write && let Some(bytes) = self.archive.clone().or_else(kept) {
      put(&archive, self.generation, &bytes);
    }
    put(&path, self.generation, &log.to_json());
    if self.cleared {
      persist::forget_aside(&path);
      persist::forget_aside(&archive);
      crate::resume::drop_open(&self.dir, None);
    }
  }
}

/// A row the extended Spotify history did not write: neither a reason to end nor a time it lasted.
const fn plain(listen: &Listen) -> bool {
  listen.end.is_none() && listen.lasted.is_none()
}

const fn within((first, last): (i64, i64), ms: i64) -> bool {
  ms >= first - MINUTE_MS && ms <= last + MINUTE_MS
}

/// Rows starting before this instant do not fit in [`MAX_LISTENS`].
fn room_cut<'a>(listens: impl Iterator<Item = &'a Listen>) -> i64 {
  let mut starts: Vec<i64> = listens.map(|listen| listen.start.ms).collect();
  match starts.len().checked_sub(MAX_LISTENS) {
    Some(excess) if excess > 0 => *starts.select_nth_unstable(excess).1,
    _ => i64::MIN,
  }
}

/// The rows an import takes the place of.
#[derive(Debug, Clone)]
pub struct Replaced {
  source: Source,
  /// First sound and song of each new row, by id and by name.
  ids: HashSet<(i64, SongId)>,
  names: HashSet<(i64, String)>,
  /// The titles of the import.
  songs: HashSet<SongId>,
  titles: HashSet<String>,
  /// Period of the extended Spotify history brought now.
  full: Option<(i64, i64)>,
}

impl Replaced {
  fn new(source: Source, rows: &[(Listen, SongInfo)], full: Option<(i64, i64)>) -> Self {
    let mut replaced = Self {
      source,
      ids: HashSet::new(),
      names: HashSet::new(),
      songs: HashSet::new(),
      titles: HashSet::new(),
      full,
    };
    let mut names: HashMap<&SongId, String> = HashMap::new();
    for (listen, info) in rows {
      let name = names
        .entry(&listen.song)
        .or_insert_with(|| name_key(&info.artist, &info.title));
      replaced.ids.insert((listen.start.ms, listen.song.clone()));
      replaced.names.insert((listen.start.ms, name.clone()));
      replaced.songs.insert(listen.song.clone());
      replaced.titles.insert(name.clone());
    }
    replaced
  }

  /// Takes them out of `log`: the same listen of the same source whatever the device, the account data the
  /// extended history covers, and the guesses an older version made from an import of the same title.
  pub fn apply(&self, log: &mut ListenLog) {
    let mut names: HashMap<SongId, String> = HashMap::new();
    let songs = &log.songs;
    log.listens.retain(|listen| {
      let reprise = listen.source == Source::Riff
        && listen.origin == Origin::Import
        && listen.device.kind == DeviceKind::Unknown;
      if listen.source != self.source && !reprise {
        return true;
      }
      let name = names.entry(listen.song.clone()).or_insert_with(|| {
        songs
          .get(&listen.song)
          .map(|info| name_key(&info.artist, &info.title))
          .unwrap_or_default()
      });
      let ms = listen.start.ms;
      let same =
        self.ids.contains(&(ms, listen.song.clone())) || self.names.contains(&(ms, name.clone()));
      if reprise {
        let known = self.songs.contains(&listen.song) || self.titles.contains(name.as_str());
        return !(same || listen.estimated && known);
      }
      let covered = self.source == Source::Spotify
        && plain(listen)
        && self.full.is_some_and(|period| within(period, ms));
      !(same || covered)
    });
  }
}

/// Stops the imports under way: the log was cleared or replaced.
#[derive(Debug, Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
  pub fn set(&self) {
    self.0.store(true, Ordering::SeqCst);
  }

  #[must_use]
  pub fn is_set(&self) -> bool {
    self.0.load(Ordering::SeqCst)
  }
}

impl PartialEq for Cancel {
  fn eq(&self, other: &Self) -> bool {
    Arc::ptr_eq(&self.0, &other.0)
  }
}

/// Which import a job belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportFrom {
  Takeout,
  /// A later batch of Takeout names, of the import of this number.
  TakeoutRest(u64),
  Spotify,
}

/// Nothing was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportFailure {
  /// A file is unreadable, locked, of a later version, or would be too large.
  Unwritable,
  Cancelled,
}

/// Past listens entering the two files, off the UI thread.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportJob {
  pub dir: PathBuf,
  clock: Clock,
  platform: String,
  /// The log in memory.
  log: Arc<ListenLog>,
  past: Past,
  cancel: Cancel,
}

/// What the application takes from a written import.
#[derive(Debug, Clone)]
pub struct Imported {
  /// Rows of this month and the last, for the log in memory.
  pub recent: Vec<(Listen, SongInfo)>,
  pub replaced: Replaced,
  /// Listens of the files, each one counted once.
  pub count: usize,
  /// Spotify titles for the history and the statistics.
  pub tracks: Vec<Track>,
  pub listened: Vec<Listened>,
  /// Takeout songs still without a name.
  pub unnamed: Vec<String>,
  pub cancel: Cancel,
}

impl ImportJob {
  #[must_use]
  pub fn new(
    dir: PathBuf,
    clock: Clock,
    platform: String,
    log: Arc<ListenLog>,
    past: Past,
    cancel: Cancel,
  ) -> Self {
    Self {
      dir,
      clock,
      platform,
      log,
      past,
      cancel,
    }
  }

  /// The archive is written here, before the log drops anything.
  ///
  /// # Errors
  /// See [`ImportFailure`]; nothing is written then.
  pub fn run(&self) -> Result<Imported, ImportFailure> {
    // The long part touches no file.
    let Translated {
      rows,
      tracks,
      listened,
      unnamed,
    } = past_listens::translate(
      &self.past,
      &self.log,
      self.clock,
      &self.platform,
      self.log.device,
    );
    let _turn = turn();
    if self.cancel.is_set() {
      return Err(ImportFailure::Cancelled);
    }
    let now = self.clock.moment();
    let path = self.dir.join(FILE_NAME);
    guard_newer(&path);
    // A log that cannot be written would lose the recent rows.
    if Store::for_path(&path).is_locked() {
      return Err(ImportFailure::Unwritable);
    }
    let mut archive = match load_file(&self.dir, ARCHIVE_NAME, now.ms) {
      Found::File(log) | Found::Backup(log) => log,
      Found::Nowhere => ListenLog::new(self.log.device),
      Found::Locked => return Err(ImportFailure::Unwritable),
    };
    let (recent, replaced, count) = archive.import(rows, &self.log, self.past.source(), now);
    let bytes = archive.encode(0);
    // A file over its size would leave rows out.
    if bytes.len() > MAX_BYTES || !put(&self.dir.join(ARCHIVE_NAME), generation(&self.dir), &bytes)
    {
      return Err(ImportFailure::Unwritable);
    }
    Ok(Imported {
      recent,
      replaced,
      count,
      tracks,
      listened,
      unnamed,
      cancel: self.cancel.clone(),
    })
  }
}

/// Listens waiting for the first read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Unread {
  waiting: Vec<(Listen, SongInfo)>,
  /// Cleared since: what the read brings is gone.
  cleared: bool,
  /// Left open by a stop that closed nothing.
  recovered: Option<OpenListen>,
  /// Private listening is on: what was left open goes unnoted.
  private: bool,
}

impl Unread {
  /// The read log with what waited for it, and the first sound of the recovered listen.
  fn join(self, mut log: ListenLog) -> (ListenLog, Option<i64>) {
    let mut recovered = None;
    if self.cleared {
      log.clear();
    } else if let Some((listen, info)) = self.recovered.as_ref().and_then(OpenListen::closed) {
      recovered = Some(listen.start.ms);
      if !self.private {
        log.push(listen, info);
      }
    }
    for (listen, info) in self.waiting {
      log.push(listen, info);
    }
    (log, recovered)
  }
}

/// The last write of the session, on the UI thread.
#[derive(Debug, Clone, PartialEq)]
pub struct CloseJob {
  pub dir: PathBuf,
  log: Arc<ListenLog>,
  /// Closed before the first read ended: it is made again.
  unread: Option<Box<(ReadJob, Unread)>>,
  /// A clear that may not have reached the disk yet.
  clearing: Option<Box<ReplaceJob>>,
}

impl CloseJob {
  #[must_use]
  pub fn new(dir: PathBuf, log: Arc<ListenLog>, unread: Option<Box<(ReadJob, Unread)>>) -> Self {
    Self {
      dir,
      log,
      unread,
      clearing: None,
    }
  }

  /// The same job on another folder.
  #[must_use]
  pub fn in_dir(mut self, dir: PathBuf) -> Self {
    if let Some(unread) = &mut self.unread {
      unread.0.dir.clone_from(&dir);
    }
    if let Some(clearing) = &mut self.clearing {
      clearing.dir.clone_from(&dir);
    }
    self.dir = dir;
    self
  }

  pub fn run(&self) {
    let _turn = turn();
    if let Some(clearing) = &self.clearing {
      // Skipped by the store if it was written already.
      clearing.replace();
    }
    let mut recovered = None;
    let log = match self.unread.as_deref() {
      Some((job, unread)) => {
        let (log, first_sound) = unread.clone().join(job.read().log);
        recovered = first_sound;
        Arc::new(log)
      }
      None => Arc::clone(&self.log),
    };
    let path = self.dir.join(FILE_NAME);
    guard_newer(&path);
    match Store::for_path(&path).write_final(&log.to_json()) {
      Ok(Written::Written) if recovered.is_some() => {
        crate::resume::drop_open(&self.dir, recovered);
      }
      Ok(_) => {}
      Err(err) => tracing::warn!(error = %err, "writing the listening log"),
    }
  }
}

/// The listening log, as the application holds it.
#[derive(Debug, Clone)]
pub struct Journal {
  /// Empty until the first read ends.
  pub log: Arc<ListenLog>,
  unread: Option<Unread>,
  /// Something to write at close.
  touched: bool,
  clearing: Option<ReplaceJob>,
  /// Of the imports under way.
  cancel: Cancel,
}

impl Default for Journal {
  fn default() -> Self {
    Self {
      log: Arc::default(),
      unread: Some(Unread::default()),
      touched: false,
      clearing: None,
      cancel: Cancel::default(),
    }
  }
}

impl Journal {
  /// The listen a previous session left open, read before anything writes the playback position.
  pub fn recover(&mut self, open: Option<OpenListen>) {
    if let Some(unread) = &mut self.unread {
      unread.recovered = open;
    }
  }

  /// The log, once read.
  #[must_use]
  pub fn read_log(&self) -> Option<Arc<ListenLog>> {
    self.unread.is_none().then(|| Arc::clone(&self.log))
  }
}

impl App {
  fn read_job(&self) -> ReadJob {
    ReadJob {
      dir: riff_core::paths::resolve_data_dir(),
      clock: self.clock,
      platform: self.data.platform.clone(),
      history: self.data.history.clone(),
      stats: self.stats.clone(),
    }
  }

  /// To ask before anything plays: what it seeds from is what the last session left.
  pub(crate) fn read_listen_log(&self) -> Option<Effect> {
    self
      .journal
      .unread
      .is_some()
      .then(|| Effect::ReadListenLog(Box::new(self.read_job())))
  }

  pub(crate) fn listen_log_read(&mut self, read: Read) -> Vec<Effect> {
    let Some(mut unread) = self.journal.unread.take() else {
      return Vec::new();
    };
    unread.private = self.settings.private_listening;
    let changed = read.dirty || !unread.waiting.is_empty() || unread.cleared;
    let (log, recovered) = unread.join(read.log);
    self.journal.log = Arc::new(log);
    if changed || recovered.is_some() {
      self.journal.touched = true;
      return vec![self.write_listen_log(recovered)];
    }
    Vec::new()
  }

  /// The archive holds these listens now.
  pub(crate) fn listen_log_rolled(&mut self, moved: &[Key]) {
    if !moved.is_empty() {
      Arc::make_mut(&mut self.journal.log).remove(moved);
    }
  }

  fn write_listen_log(&self, recovered: Option<i64>) -> Effect {
    Effect::WriteListenLog(Box::new(WriteJob::new(
      riff_core::paths::resolve_data_dir(),
      Arc::clone(&self.journal.log),
      self.clock.moment(),
      recovered,
    )))
  }

  /// What the current playback does is noted nowhere: private listening is on, or was while it played.
  #[must_use]
  pub fn private(&self) -> bool {
    self.settings.private_listening || self.player.private
  }

  /// The playback under way stays private to its end, whichever way the switch goes. Turned on, it also takes
  /// back what that playback already left.
  pub(crate) fn set_private(&mut self, on: bool) -> Vec<Effect> {
    if on == self.settings.private_listening {
      return Vec::new();
    }
    self.settings.private_listening = on;
    let over = self
      .listen
      .as_ref()
      .is_some_and(|listen| listen.generation == self.player.track_gen && listen.over);
    let mut effects = Vec::new();
    if self.player.current.is_some() && !over {
      self.player.private = true;
      if on {
        effects = self.forget_playback();
      }
    }
    effects.extend(self.save_settings());
    effects
  }

  /// Out of the history, the statistics, the month figures and the levels.
  fn forget_playback(&mut self) -> Vec<Effect> {
    let Some(track) = self.player.current.clone() else {
      return Vec::new();
    };
    let generation = self.player.track_gen;
    let platform = self.data.platform.clone();
    let mut effects = Vec::new();
    if let Some((_, older)) = self
      .history_added
      .take_if(|(added, _)| *added == generation)
    {
      self.data.forget_played(&track, older);
      self.entered_rows(Screen::History);
      effects.push(self.data_changed());
    }
    let mut counted = (None, None);
    if let Some(listen) = self
      .listen
      .as_mut()
      .filter(|listen| listen.generation == generation)
    {
      counted = (listen.stat_before.take(), listen.month.take());
      listen.forget();
      listen.private = true;
      listen.done = true;
    }
    if let Some(before) = counted.0 {
      self.stats.put_back(&track.canonical_id(&platform), before);
      effects.push(self.stats_write());
    }
    if let Some((month, plays, seconds)) = counted.1 {
      self
        .months
        .take_back(&track, &platform, plays, seconds, month);
      effects.push(self.months_write());
    }
    // The level of this track, and of the one prepared to follow it.
    let mut forgotten = false;
    let prepared = self.ahead.as_ref().map(|ahead| &ahead.track);
    for key in [Some(&track), prepared]
      .into_iter()
      .flatten()
      .map(|track| loudness::key_of(track, &platform))
      .collect::<Vec<_>>()
    {
      forgotten |= self.loudness.forget(&key);
      self.unmeasured.insert(key);
    }
    if forgotten {
      effects.push(self.loudness_write());
    }
    effects.extend(self.neighbours_forget(&track));
    self.ui.manage.lastfm.scrobble = crate::manage::ScrobbleState::default();
    if self.screen == Screen::Listening {
      self.refresh_listening();
    }
    effects
  }

  /// The one way into the log, for a playback that was not private.
  pub(crate) fn log_listen(&mut self, heard: &Heard, end: End) -> Vec<Effect> {
    let Some((mut listen, info)) = noted(heard, &self.data.platform) else {
      return Vec::new();
    };
    listen.end = Some(end);
    if let Some(unread) = &mut self.journal.unread {
      unread.waiting.push((listen, info));
      return Vec::new();
    }
    Arc::make_mut(&mut self.journal.log).push(listen, info);
    self.journal.touched = true;
    vec![self.write_listen_log(None)]
  }

  /// The listens of a history file enter the log; `None` while it is not read yet.
  pub(crate) fn import_past(&self, from: ImportFrom, past: Past) -> Option<Effect> {
    let log = self.journal.read_log()?;
    let job = ImportJob::new(
      riff_core::paths::resolve_data_dir(),
      self.clock,
      self.data.platform.clone(),
      log,
      past,
      self.journal.cancel.clone(),
    );
    Some(Effect::ImportListens(from, Box::new(job)))
  }

  /// The rows of a written import for the two last months join the log in memory.
  pub(crate) fn listens_imported(&mut self, imported: &mut Imported) -> Vec<Effect> {
    let log = Arc::make_mut(&mut self.journal.log);
    imported.replaced.apply(log);
    log.extend(std::mem::take(&mut imported.recent));
    self.journal.touched = true;
    let mut effects = vec![self.write_listen_log(None)];
    effects.extend(self.listens_replaced());
    effects
  }

  /// The log changed by an import: the place where what is learnt from it is computed again.
  pub(crate) fn listens_replaced(&mut self) -> Vec<Effect> {
    Vec::new()
  }

  pub(crate) fn clear_listen_log(&mut self) -> Effect {
    std::mem::take(&mut self.journal.cancel).set();
    self.ui.manage.youtube.takeout_rest = None;
    if let Some(unread) = &mut self.journal.unread {
      unread.waiting.clear();
      unread.cleared = true;
    }
    Arc::make_mut(&mut self.journal.log).clear();
    let job = ReplaceJob::clear(
      riff_core::paths::resolve_data_dir(),
      Arc::clone(&self.journal.log),
    );
    self.journal.clearing = Some(job.clone());
    self.journal.touched = true;
    Effect::ReplaceListenLog(Box::new(job))
  }

  /// The log of a copy takes the place of this one.
  pub(crate) fn restore_listen_log(&mut self, log: ListenLog, archive: Option<Vec<u8>>) -> Effect {
    std::mem::take(&mut self.journal.cancel).set();
    self.ui.manage.youtube.takeout_rest = None;
    self.journal.log = Arc::new(log);
    self.journal.unread = None;
    self.journal.touched = true;
    Effect::ReplaceListenLog(Box::new(ReplaceJob::restore(
      riff_core::paths::resolve_data_dir(),
      Arc::clone(&self.journal.log),
      archive,
    )))
  }

  pub(crate) fn close_listen_log(&self) -> Option<Effect> {
    let unread = self.journal.unread.as_ref();
    let to_write = match unread {
      Some(unread) => *unread != Unread::default(),
      None => self.journal.touched || !self.journal.log.listens.is_empty(),
    };
    to_write.then(|| {
      let unread = unread.map(|unread| {
        let unread = Unread {
          private: self.settings.private_listening,
          ..unread.clone()
        };
        Box::new((self.read_job(), unread))
      });
      let mut job = CloseJob::new(
        riff_core::paths::resolve_data_dir(),
        Arc::clone(&self.journal.log),
        unread,
      );
      job.clearing = self.journal.clearing.clone().map(Box::new);
      Effect::CloseListenLog(Box::new(job))
    })
  }

  /// Something of the current playback sounds and is not in the log yet.
  pub(crate) fn sounding(&self) -> bool {
    self
      .listen
      .as_ref()
      .is_some_and(|listen| listen.sounding().is_some())
  }

  pub(crate) fn open_listen(&self) -> Option<OpenListen> {
    let heard = self.listen.as_ref()?.sounding()?;
    let (listen, info) = noted(&heard, &self.data.platform)?;
    Some(OpenListen::new(&listen, &info))
  }
}

#[cfg(test)]
#[path = "listen_log_tests.rs"]
mod tests;
