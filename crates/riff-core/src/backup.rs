//! Dated copies of the library in `<data dir>/backups`.
//!
//! A copy is one gzip stream: a JSON header line, then the files, byte for byte. Only the names of [`FILES`] are
//! written or read, never a path. A copy is hostile input: header and unpacked size are bounded.

use crate::persist::{self, MAX_FILE_BYTES, Read, parse_object};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use jiff::civil::{Date, DateTime};
use jiff::{ToSpan, ZonedDateTime};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead as _, BufReader, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

pub const DIR_NAME: &str = "backups";
pub const USER_DATA: &str = "user-data.json";
pub const SETTINGS: &str = "native-settings.json";
pub const STATS: &str = "listen-stats.json";
pub const MONTHS: &str = "listen-months.json";
pub const TASTE: &str = "taste.json";
pub const LOG: &str = "listen-log.json";
pub const LOG_ARCHIVE: &str = "listen-log-archive.json";
/// The only files a copy holds, in the order they are stored.
pub const FILES: [&str; 7] = [USER_DATA, SETTINGS, STATS, MONTHS, TASTE, LOG, LOG_ARCHIVE];

const EXTENSION: &str = ".riffbackup";
/// Local time at the start of a name: sorts like the dates.
const STAMP: &str = "%Y-%m-%d_%H-%M-%S-%3f";
const FORMAT: u64 = 1;
const MAX_HEADER: u64 = 4096;
const MAX_UNPACKED: u64 = 128 * 1024 * 1024;
const MAX_PACKED: u64 = MAX_UNPACKED + 1024 * 1024;
const KEEP_DAYS: usize = 7;
const KEEP_WEEKS: usize = 4;
const KEEP_FORCED: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
  Daily,
  Import,
  Restore,
  Upgrade,
}

impl Reason {
  const ALL: [Self; 4] = [Self::Daily, Self::Import, Self::Restore, Self::Upgrade];

  const fn key(self) -> &'static str {
    match self {
      Self::Daily => "daily",
      Self::Import => "import",
      Self::Restore => "restore",
      Self::Upgrade => "upgrade",
    }
  }
}

/// Name and content of each copied file.
pub type Files = Vec<(&'static str, Vec<u8>)>;

/// A copy as listed, from its name and header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
  pub name: String,
  /// Local date and time of the copy.
  pub at: DateTime,
  /// `None`: written by a newer version.
  pub reason: Option<Reason>,
  pub likes: u64,
  pub playlists: u64,
  /// False for a format of a newer version.
  pub restorable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
  Damaged,
  Newer,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
  mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The files to copy as they are on disk. A missing one is left out.
///
/// # Errors
/// `user-data.json` unreadable or too large.
pub fn read_files(data_dir: &Path) -> io::Result<Files> {
  let mut files = Files::new();
  for name in FILES {
    let error = match persist::read(&data_dir.join(name), MAX_FILE_BYTES) {
      Read::Bytes(bytes) => {
        files.push((name, bytes));
        continue;
      }
      Read::Missing => continue,
      Read::Unreadable(error) => error,
      Read::TooBig => io::Error::new(io::ErrorKind::InvalidData, "file too large"),
    };
    if name == USER_DATA {
      return Err(error);
    }
    tracing::warn!(file = name, error = %error, "left out of the backup");
  }
  Ok(files)
}

/// The settings without what may hold a password. `None`: not readable, so not copied.
fn scrub_settings(bytes: &[u8]) -> Option<Vec<u8>> {
  let mut map = parse_object(bytes)?;
  map.retain(|key, value| match key.as_str() {
    "proxyList" | "proxyActive" => false,
    "jamRelay" | "jamRendezvous" => !value.as_str().is_some_and(|url| url.contains('@')),
    _ => true,
  });
  if let Some(Value::Object(legacy)) = map.get_mut("legacy") {
    legacy.retain(|key, _| !key.starts_with("riff_proxy_"));
  }
  serde_json::to_vec_pretty(&map).ok()
}

fn count(library: &Map<String, Value>, key: &str) -> usize {
  library
    .get(key)
    .and_then(Value::as_array)
    .map_or(0, Vec::len)
}

fn pack(header: &Value, files: &Files) -> io::Result<Vec<u8>> {
  let mut out = GzEncoder::new(Vec::new(), Compression::default());
  serde_json::to_writer(&mut out, header)?;
  out.write_all(b"\n")?;
  for (_, bytes) in files {
    out.write_all(bytes)?;
  }
  out.finish()
}

/// Copies `files`, then drops the copies that expired. `None`: nothing to copy (no readable library) or the latest
/// copy already holds the same bytes.
///
/// # Errors
/// File system error, or files too large.
pub fn create(
  data_dir: &Path,
  reason: Reason,
  files: Files,
  now: &ZonedDateTime,
) -> io::Result<Option<String>> {
  static CREATE: Mutex<()> = Mutex::new(());
  let files: Files = FILES
    .into_iter()
    .filter_map(|name| {
      let bytes = &files.iter().find(|(file, _)| *file == name)?.1;
      if name == SETTINGS {
        scrub_settings(bytes).map(|bytes| (name, bytes))
      } else {
        Some((name, bytes.clone()))
      }
    })
    .collect();
  let Some(library) = files
    .iter()
    .find(|(name, _)| *name == USER_DATA)
    .and_then(|(_, bytes)| parse_object(bytes))
  else {
    return Ok(None);
  };
  if files
    .iter()
    .map(|(_, bytes)| bytes.len() as u64)
    .sum::<u64>()
    > MAX_UNPACKED
  {
    return Err(io::Error::new(
      io::ErrorKind::InvalidData,
      "library too large to copy",
    ));
  }
  let _guard = lock(&CREATE);
  if list(data_dir)
    .first()
    .is_some_and(|latest| read(data_dir, &latest.name).is_ok_and(|copy| copy == files))
  {
    return Ok(None);
  }
  let sizes: Vec<Value> = files
    .iter()
    .map(|(name, bytes)| json!({ "name": name, "size": bytes.len() }))
    .collect();
  let header = json!({
    "format": FORMAT,
    "date": now.timestamp().as_second(),
    "app": env!("CARGO_PKG_VERSION"),
    "reason": reason.key(),
    "likes": count(&library, "favorites"),
    "playlists": count(&library, "playlists"),
    "files": sizes,
  });
  let dir = data_dir.join(DIR_NAME);
  let mut at = now.datetime();
  let name = loop {
    let name = format!("{}_{}{EXTENSION}", at.strftime(STAMP), reason.key());
    if !dir.join(&name).exists() {
      break name;
    }
    at = at.checked_add(1.millisecond()).map_err(io::Error::other)?;
  };
  persist::write_atomic(&dir.join(&name), &pack(&header, &files)?)?;
  prune(data_dir, &name);
  Ok(Some(name))
}

/// Removes the expired copies, never `made` nor a file this version cannot read.
fn prune(data_dir: &Path, made: &str) {
  let copies: Vec<Entry> = list(data_dir)
    .into_iter()
    .filter(|entry| entry.restorable && entry.reason.is_some())
    .collect();
  let dates: Vec<(DateTime, bool)> = copies
    .iter()
    .map(|entry| (entry.at, entry.reason != Some(Reason::Daily)))
    .collect();
  for index in expired(&dates) {
    let Some(entry) = copies.get(index).filter(|entry| entry.name != made) else {
      continue;
    };
    if let Err(err) = fs::remove_file(data_dir.join(DIR_NAME).join(&entry.name)) {
      tracing::warn!(error = %err, "removing an old backup");
    }
  }
}

/// Which copies `(date, forced)` to remove. Forced: the last 5. Daily: the last 7 days that have one, then the latest
/// of each of the 4 calendar weeks before. No clock is read: a wrong date costs one slot, never the whole set.
#[must_use]
pub fn expired(copies: &[(DateTime, bool)]) -> Vec<usize> {
  let mut newest_first: Vec<(DateTime, bool, usize)> = copies
    .iter()
    .enumerate()
    .map(|(index, &(at, forced))| (at, forced, index))
    .collect();
  newest_first.sort_by(|a, b| b.cmp(a));
  let (mut forced, mut days, mut weeks) = (0, 0, 0);
  let (mut last_day, mut last_week) = (None::<Date>, None);
  newest_first
    .into_iter()
    .filter(|&(at, is_forced, _)| {
      if is_forced {
        forced += 1;
        return forced > KEEP_FORCED;
      }
      let day = at.date();
      if last_day.replace(day) == Some(day) {
        return true;
      }
      if days < KEEP_DAYS {
        days += 1;
        return false;
      }
      let iso = day.iso_week_date();
      let week = Some((iso.year(), iso.week()));
      if week == last_week || weeks == KEEP_WEEKS {
        return true;
      }
      last_week = week;
      weeks += 1;
      false
    })
    .map(|(_, _, index)| index)
    .collect()
}

/// Date and reason of a copy name. `None`: not a name of a copy, so never a path.
fn parse_name(name: &str) -> Option<(DateTime, Option<Reason>)> {
  let (stamp, reason) = name.strip_suffix(EXTENSION)?.rsplit_once('_')?;
  let at = DateTime::strptime(STAMP, stamp).ok()?;
  if at.strftime(STAMP).to_string() != stamp || !reason.bytes().all(|b| b.is_ascii_lowercase()) {
    return None;
  }
  Some((
    at,
    Reason::ALL.into_iter().find(|known| known.key() == reason),
  ))
}

type Unpacked = BufReader<GzDecoder<fs::File>>;

/// Header of a copy, its length in bytes, and the rest of the stream.
fn open(path: &Path) -> Option<(Map<String, Value>, u64, Unpacked)> {
  let meta = fs::metadata(path).ok()?;
  if !meta.is_file() || meta.len() > MAX_PACKED {
    return None;
  }
  let mut reader = BufReader::new(GzDecoder::new(fs::File::open(path).ok()?));
  let mut line = Vec::new();
  (&mut reader)
    .take(MAX_HEADER)
    .read_until(b'\n', &mut line)
    .ok()?;
  if line.last() != Some(&b'\n') {
    return None;
  }
  Some((parse_object(&line)?, line.len() as u64, reader))
}

/// Files and sizes declared by a header of the current format.
fn declared(header: &Map<String, Value>) -> Result<Vec<(&'static str, u64)>, ReadError> {
  match header.get("format").and_then(Value::as_u64) {
    Some(FORMAT) => {}
    Some(newer) if newer > FORMAT => return Err(ReadError::Newer),
    _ => return Err(ReadError::Damaged),
  }
  let mut files: Vec<(&'static str, u64)> = Vec::new();
  let mut total = 0_u64;
  for file in header
    .get("files")
    .and_then(Value::as_array)
    .ok_or(ReadError::Damaged)?
  {
    let name = FILES
      .into_iter()
      .find(|known| file["name"] == *known)
      .filter(|name| files.iter().all(|(seen, _)| seen != name))
      .ok_or(ReadError::Damaged)?;
    let size = file["size"].as_u64().ok_or(ReadError::Damaged)?;
    total = total
      .checked_add(size)
      .filter(|total| *total <= MAX_UNPACKED)
      .ok_or(ReadError::Damaged)?;
    files.push((name, size));
  }
  Ok(files)
}

/// The gzip trailer ends with the unpacked size: a cut file is seen without unpacking it.
fn trailer_matches(path: &Path, unpacked: u64) -> bool {
  let mut trailer = [0; 4];
  fs::File::open(path)
    .and_then(|mut file| {
      file.seek(SeekFrom::End(-4))?;
      file.read_exact(&mut trailer)
    })
    .is_ok_and(|()| u32::from_le_bytes(trailer) == unpacked as u32)
}

fn entry(path: &Path, name: String) -> Option<Entry> {
  let (at, reason) = parse_name(&name)?;
  let (header, length, _) = open(path)?;
  let restorable = match declared(&header) {
    Ok(files) => {
      let total = length + files.iter().map(|(_, size)| size).sum::<u64>();
      if !trailer_matches(path, total) {
        return None;
      }
      true
    }
    Err(ReadError::Newer) => false,
    Err(ReadError::Damaged) => return None,
  };
  Some(Entry {
    likes: header.get("likes")?.as_u64()?,
    playlists: header.get("playlists")?.as_u64()?,
    name,
    at,
    reason,
    restorable,
  })
}

/// The copies, newest first. Damaged and foreign files are left out.
#[must_use]
pub fn list(data_dir: &Path) -> Vec<Entry> {
  let Ok(found) = fs::read_dir(data_dir.join(DIR_NAME)) else {
    return Vec::new();
  };
  let mut copies: Vec<Entry> = found
    .filter_map(Result::ok)
    .filter_map(|file| entry(&file.path(), file.file_name().into_string().ok()?))
    .collect();
  copies.sort_by(|a, b| (b.at, &b.name).cmp(&(a.at, &a.name)));
  copies
}

/// Unpacks a copy of the list.
///
/// # Errors
/// Damaged or foreign file, or a format of a newer version.
pub fn read(data_dir: &Path, name: &str) -> Result<Files, ReadError> {
  parse_name(name).ok_or(ReadError::Damaged)?;
  let (header, _, mut reader) =
    open(&data_dir.join(DIR_NAME).join(name)).ok_or(ReadError::Damaged)?;
  let mut files = Files::new();
  for (file, size) in declared(&header)? {
    let mut bytes = Vec::new();
    (&mut reader)
      .take(size)
      .read_to_end(&mut bytes)
      .map_err(|_| ReadError::Damaged)?;
    if bytes.len() as u64 != size {
      return Err(ReadError::Damaged);
    }
    files.push((file, bytes));
  }
  // Nothing more than declared, and reaching the end checks the CRC.
  match reader.read(&mut [0]) {
    Ok(0) => Ok(files),
    _ => Err(ReadError::Damaged),
  }
}

/// [`create`] from the files on disk, dated now.
///
/// # Errors
/// See [`create`] and [`read_files`].
pub fn create_from_disk(data_dir: &Path, reason: Reason) -> io::Result<Option<String>> {
  create(
    data_dir,
    reason,
    read_files(data_dir)?,
    &ZonedDateTime::now(),
  )
}

/// Makes the daily copy unless one of today is already there.
///
/// # Errors
/// See [`create`] and [`read_files`].
pub fn daily_if_missing(data_dir: &Path, now: &ZonedDateTime) -> io::Result<Option<String>> {
  let today = now.date();
  if list(data_dir)
    .iter()
    .any(|entry| entry.reason == Some(Reason::Daily) && entry.at.date() == today)
  {
    return Ok(None);
  }
  create(data_dir, Reason::Daily, read_files(data_dir)?, now)
}

/// One try per folder and per day, whatever its outcome. A second caller waits for the copy in progress: it must not
/// overwrite the files being read.
#[derive(Default)]
pub struct Daily(Mutex<BTreeMap<PathBuf, Date>>);

impl Daily {
  #[must_use]
  pub const fn new() -> Self {
    Self(Mutex::new(BTreeMap::new()))
  }

  /// # Errors
  /// See [`daily_if_missing`].
  pub fn run(&self, data_dir: &Path, now: &ZonedDateTime) -> io::Result<Option<String>> {
    let mut tried = lock(&self.0);
    if tried.insert(data_dir.to_path_buf(), now.date()) == Some(now.date()) {
      return Ok(None);
    }
    daily_if_missing(data_dir, now)
  }
}

#[cfg(test)]
#[path = "backup_tests.rs"]
mod tests;
