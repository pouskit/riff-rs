//! Playlists available offline: the files of `tracks/` that are ours, listed in `offline.json` of the data folder, the
//! queue that saves the wanted tracks one at a time, and what is erased. Nothing is erased that the index does not
//! list, apart from the `*.part` files of `tracks/`.

use crate::user_data::{Track, YOUTUBE_IDENTITY, is_youtube_id};
use riff_core::persist::{Loaded, Store};
use riff_core::util::sha1_hex;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub const FILE_NAME: &str = "offline.json";
/// Most entries read from each table of the index.
pub const MAX_ENTRIES: usize = 20_000;
/// Version of the file: a newer one is left untouched.
const FORMAT: u64 = 1;
/// Longer than any identifier, address or path of a real track.
const MAX_KEY_BYTES: usize = 2048;
const EXTENSIONS: [&str; 4] = ["m4a", "mp3", "webm", "opus"];
const HASH_CHARS: usize = 16;
/// A shorter file is not a track: the core ignores it too.
pub const MIN_AUDIO_BYTES: u64 = 60_000;
pub const MAX_TRACK_BYTES: u64 = 200 << 20;
/// Most bytes of saved audio.
pub const MAX_BYTES: u64 = 5 << 30;

#[must_use]
pub fn path() -> PathBuf {
  riff_core::paths::resolve_data_dir().join(FILE_NAME)
}

/// Key of a track in the index. The version chosen by the user has its own file, the same as the video itself.
#[must_use]
pub fn key_of(track: &Track, platform: &str) -> String {
  track.chosen_video().map_or_else(
    || track.canonical_id(platform),
    |video| format!("{YOUTUBE_IDENTITY}:{video}"),
  )
}

fn short_hash(text: &str) -> String {
  let mut hash = sha1_hex(text);
  hash.truncate(HASH_CHARS);
  hash
}

/// Name, without extension, of the audio file of `key`. A YouTube video keeps its ID, which the core already finds;
/// anything else is hashed, so that no other identifier can be taken for a video.
#[must_use]
pub fn stem_of(key: &str) -> String {
  key
    .split_once(':')
    .filter(|(platform, id)| *platform == YOUTUBE_IDENTITY && is_youtube_id(id))
    .map_or_else(
      || format!("o_{}", short_hash(key)),
      |(_, id)| id.to_string(),
    )
}

/// Name of the cover of `url` in `tracks/covers/`.
#[must_use]
pub fn cover_name(url: &str) -> String {
  short_hash(url)
}

#[must_use]
pub fn covers_dir(tracks: &Path) -> PathBuf {
  tracks.join("covers")
}

/// The exact audio file name of `key`: these names are used to erase.
fn valid_file(key: &str, file: &str) -> bool {
  file
    .rsplit_once('.')
    .is_some_and(|(stem, ext)| EXTENSIONS.contains(&ext) && stem == stem_of(key))
}

fn valid_cover(name: &str) -> bool {
  name.len() == HASH_CHARS
    && name
      .bytes()
      .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// A saved track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
  /// Name in `tracks/`.
  pub file: String,
  pub bytes: u64,
  /// Name in `tracks/covers/`, shared by the tracks of an album.
  pub cover: Option<String>,
}

/// Why a track cannot be saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
  NotFound,
  Gone,
  SignedIn,
  /// Played by segments: there is no file to keep.
  Stream,
  TooLong,
  /// What came back is not audio.
  Content,
}

impl Reason {
  const ALL: [Self; 6] = [
    Self::NotFound,
    Self::Gone,
    Self::SignedIn,
    Self::Stream,
    Self::TooLong,
    Self::Content,
  ];

  const fn code(self) -> &'static str {
    match self {
      Self::NotFound => "notFound",
      Self::Gone => "gone",
      Self::SignedIn => "signedIn",
      Self::Stream => "stream",
      Self::TooLong => "tooLong",
      Self::Content => "content",
    }
  }
}

/// A track not asked again for a while.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Missed {
  pub reason: Reason,
  /// Epoch milliseconds.
  pub at: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Index {
  pub tracks: HashMap<String, Saved>,
  pub missed: HashMap<String, Missed>,
}

impl Index {
  /// Missing, unreadable or invalid file: an empty index. A file of a newer version is never written over.
  #[must_use]
  pub fn load(path: &Path, now_ms: u64) -> Self {
    let store = Store::for_path(path);
    match store.load_with(now_ms, parse) {
      Loaded::Ok(Some(index)) => index,
      Loaded::Ok(None) => {
        tracing::warn!("offline.json from a newer version, left untouched");
        store.lock_writes();
        Self::default()
      }
      Loaded::Missing | Loaded::Locked | Loaded::SetAside(_) => Self::default(),
    }
  }

  #[must_use]
  pub fn bytes(&self) -> u64 {
    self
      .tracks
      .values()
      .fold(0, |total, saved| total.saturating_add(saved.bytes))
  }

  #[must_use]
  pub fn to_json(&self) -> Vec<u8> {
    let tracks: Map<String, Value> = self
      .tracks
      .iter()
      .map(|(key, saved)| {
        let entry = json!({ "file": saved.file, "bytes": saved.bytes, "cover": saved.cover });
        (key.clone(), entry)
      })
      .collect();
    let missed: Map<String, Value> = self
      .missed
      .iter()
      .map(|(key, missed)| {
        let entry = json!({ "reason": missed.reason.code(), "at": missed.at });
        (key.clone(), entry)
      })
      .collect();
    json!({ "version": FORMAT, "tracks": tracks, "missed": missed })
      .to_string()
      .into_bytes()
  }
}

/// `Some(None)`: written by a newer version. `None`: unusable.
fn parse(bytes: &[u8]) -> Option<Option<Index>> {
  let value: Value = riff_core::persist::parse_json(bytes)?;
  let version = value.get("version")?.as_u64()?;
  if version > FORMAT {
    return Some(None);
  }
  if version != FORMAT {
    return None;
  }
  Some(Some(Index {
    tracks: table(&value, "tracks", saved_entry),
    missed: table(&value, "missed", missed_entry),
  }))
}

/// The usable entries of a table: the others are ignored.
fn table<T>(
  value: &Value,
  name: &str,
  entry: impl Fn(&str, &Value) -> Option<T>,
) -> HashMap<String, T> {
  value
    .get(name)
    .and_then(Value::as_object)
    .into_iter()
    .flatten()
    .filter(|(key, _)| !key.is_empty() && key.len() <= MAX_KEY_BYTES)
    .filter_map(|(key, value)| Some((key.clone(), entry(key, value)?)))
    .take(MAX_ENTRIES)
    .collect()
}

fn saved_entry(key: &str, value: &Value) -> Option<Saved> {
  let file = value.get("file")?.as_str()?;
  let cover = match value.get("cover") {
    None | Some(Value::Null) => None,
    Some(cover) => Some(cover.as_str().filter(|name| valid_cover(name))?.to_string()),
  };
  valid_file(key, file).then_some(Saved {
    file: file.to_string(),
    bytes: value.get("bytes")?.as_u64()?,
    cover,
  })
}

fn missed_entry(_key: &str, value: &Value) -> Option<Missed> {
  let code = value.get("reason")?.as_str()?;
  Some(Missed {
    reason: Reason::ALL
      .into_iter()
      .find(|reason| reason.code() == code)?,
    at: value.get("at")?.as_u64()?,
  })
}

/// Why a track was not saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveError {
  /// Turned off, removed from its list, or the application closes.
  Cancelled,
  /// This track cannot be saved: not asked again for a while.
  Missed(Reason),
  /// YouTube refuses the connection: any other request would get the same answer.
  Refused,
  /// Worth another try.
  Network,
  DiskFull,
  /// The disk cannot be written.
  Disk,
  Quota,
}

/// Longest beginning read to tell what a file holds.
const HEAD_BYTES: usize = 16;

/// Extension told by the beginning of a file, never by its address.
fn extension_of(head: &[u8]) -> Option<&'static str> {
  if head.get(4..8) == Some(b"ftyp") {
    Some("m4a")
  } else if head.starts_with(b"ID3") || is_mpeg_frame(head) {
    Some("mp3")
  } else if head.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
    Some("webm")
  } else if head.starts_with(b"OggS") {
    Some("opus")
  } else {
    None
  }
}

/// A frame header with a real version, layer, bit rate and sample rate: a byte order mark has none.
fn is_mpeg_frame(head: &[u8]) -> bool {
  matches!(head, [0xFF, second, third, ..]
    if second & 0xE0 == 0xE0
      && second & 0x18 != 0x08
      && second & 0x06 != 0
      && third & 0xF0 != 0xF0
      && third & 0x0C != 0x0C)
}

fn write_error(err: &io::Error) -> SaveError {
  match err.kind() {
    io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => SaveError::DiskFull,
    _ => {
      tracing::warn!(error = %err, "offline: writing a track");
      SaveError::Disk
    }
  }
}

/// Copies an audio stream, checked: its size, its beginning and the room left. `expected` is the announced size, `room`
/// what the quota leaves. The number of bytes and the extension told by the content.
///
/// # Errors
/// [`SaveError`]: the writer then holds nothing worth keeping.
pub fn write_track(
  reader: &mut dyn Read,
  writer: &mut dyn Write,
  expected: Option<u64>,
  room: u64,
  cancel: &AtomicBool,
) -> Result<(u64, &'static str), SaveError> {
  let bounded = |size: u64| {
    if size > MAX_TRACK_BYTES {
      Err(SaveError::Missed(Reason::TooLong))
    } else if size > room {
      Err(SaveError::Quota)
    } else {
      Ok(())
    }
  };
  bounded(expected.unwrap_or(0))?;
  let unknown = SaveError::Missed(Reason::Content);
  let mut buffer = vec![0; 64 << 10];
  let mut head = Vec::with_capacity(HEAD_BYTES);
  let mut ext = None;
  let mut total = 0_u64;
  loop {
    if cancel.load(Ordering::Relaxed) {
      return Err(SaveError::Cancelled);
    }
    let read = match reader.read(&mut buffer) {
      Ok(0) => break,
      Ok(read) => read,
      Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
      Err(_) => return Err(SaveError::Network),
    };
    total += read as u64;
    bounded(total)?;
    let piece = &buffer[..read];
    if ext.is_none() {
      head.extend(piece.iter().take(HEAD_BYTES - head.len()));
      // Told as soon as possible: a page is not downloaded to its end.
      if head.len() == HEAD_BYTES {
        ext = Some(extension_of(&head).ok_or(unknown)?);
      }
    }
    writer.write_all(piece).map_err(|err| write_error(&err))?;
  }
  if total == 0 || expected.is_some_and(|len| len != total) {
    return Err(SaveError::Network);
  }
  let ext = ext.or_else(|| extension_of(&head)).ok_or(unknown)?;
  if total <= MIN_AUDIO_BYTES {
    return Err(unknown);
  }
  writer.flush().map_err(|err| write_error(&err))?;
  Ok((total, ext))
}

/// Removes the partial file unless it was renamed.
struct Partial(PathBuf);

impl Drop for Partial {
  fn drop(&mut self) {
    let _ = fs::remove_file(&self.0);
  }
}

/// Writes a track to `<stem>.<ticket>.part`, then renames it. Anything but success leaves nothing behind.
///
/// # Errors
/// [`SaveError`].
pub fn save_file(
  reader: &mut dyn Read,
  tracks: &Path,
  stem: &str,
  ticket: u64,
  expected: Option<u64>,
  room: u64,
  cancel: &AtomicBool,
) -> Result<Saved, SaveError> {
  fs::create_dir_all(tracks).map_err(|err| write_error(&err))?;
  // The ticket keeps a job that is still ending apart from the one that follows it.
  let partial = Partial(tracks.join(format!("{stem}.{ticket}.part")));
  let mut file = fs::File::create(&partial.0).map_err(|err| write_error(&err))?;
  let (bytes, ext) = write_track(reader, &mut file, expected, room, cancel)?;
  file.sync_all().map_err(|err| write_error(&err))?;
  drop(file);
  let name = format!("{stem}.{ext}");
  riff_core::persist::rename_retry(&partial.0, &tracks.join(&name))
    .map_err(|err| write_error(&err))?;
  Ok(Saved {
    file: name,
    bytes,
    cover: None,
  })
}

/// A file already in `tracks/` under the name its key asks for is kept as it is.
fn adopt(path: &Path, tracks: &Path, stem: &str) -> Option<Saved> {
  let name = path.file_name()?.to_str()?;
  let (_, ext) = name.rsplit_once('.')?;
  if path.parent() != Some(tracks) || name != format!("{stem}.{ext}") {
    return None;
  }
  let file = fs::File::open(path).ok()?;
  let bytes = file.metadata().ok()?.len();
  let mut head = Vec::with_capacity(HEAD_BYTES);
  file.take(HEAD_BYTES as u64).read_to_end(&mut head).ok()?;
  (bytes > MIN_AUDIO_BYTES && extension_of(&head) == Some(ext)).then(|| Saved {
    file: name.to_string(),
    bytes,
    cover: None,
  })
}

/// At launch: erases the `*.part` files, and tells which entries of the index lost their file.
#[must_use]
pub fn check_files(tracks: &Path, index: &Index) -> Vec<String> {
  // Unreadable folder (unplugged drive): nothing is known, everything is kept.
  let Ok(entries) = fs::read_dir(tracks) else {
    return Vec::new();
  };
  for entry in entries.flatten() {
    let path = entry.path();
    if path.extension().is_some_and(|ext| ext == "part")
      && entry.file_type().is_ok_and(|kind| !kind.is_dir())
    {
      let _ = fs::remove_file(path);
    }
  }
  let lost = |saved: &Saved| match fs::metadata(tracks.join(&saved.file)) {
    Ok(meta) => !meta.is_file() || meta.len() <= MIN_AUDIO_BYTES,
    Err(err) => err.kind() == io::ErrorKind::NotFound,
  };
  index
    .tracks
    .iter()
    .filter(|(_, saved)| lost(saved))
    .map(|(key, _)| key.clone())
    .collect()
}

/// The files of an entry to erase: no cover for one another entry still names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Doomed {
  pub key: String,
  pub audio: String,
  pub cover: Option<String>,
}

impl Index {
  /// What erasing `keys` removes from the disk. A cover stays while a kept track names it.
  #[must_use]
  pub fn doomed(&self, keys: &[String]) -> Vec<Doomed> {
    let going: HashSet<&str> = keys.iter().map(String::as_str).collect();
    let kept: HashSet<&str> = self
      .tracks
      .iter()
      .filter(|(key, _)| !going.contains(key.as_str()))
      .filter_map(|(_, saved)| saved.cover.as_deref())
      .collect();
    keys
      .iter()
      .filter_map(|key| {
        let saved = self.tracks.get(key)?;
        let cover = saved
          .cover
          .clone()
          .filter(|name| !kept.contains(name.as_str()));
        Some(Doomed {
          key: key.clone(),
          audio: saved.file.clone(),
          cover,
        })
      })
      .collect()
  }
}

/// Erases the files; the keys whose audio stayed (open elsewhere), to be tried again.
#[must_use]
pub fn erase_files(tracks: &Path, doomed: &[Doomed]) -> Vec<String> {
  let covers = covers_dir(tracks);
  let mut stuck = Vec::new();
  for entry in doomed {
    // Checked again here, where it matters: only the names this module gives are removed.
    if !valid_file(&entry.key, &entry.audio) {
      continue;
    }
    match fs::remove_file(tracks.join(&entry.audio)) {
      Err(err) if err.kind() != io::ErrorKind::NotFound => {
        tracing::warn!(error = %err, "offline: erasing a track");
        stuck.push(entry.key.clone());
        continue;
      }
      _ => {}
    }
    if let Some(cover) = entry.cover.as_deref().filter(|name| valid_cover(name)) {
      let _ = fs::remove_file(covers.join(cover));
    }
  }
  stuck
}

#[cfg(test)]
#[path = "offline_tests.rs"]
mod tests;
