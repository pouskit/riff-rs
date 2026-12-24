//! Playlists available offline: the files of `tracks/` that are ours, listed in `offline.json` of the data folder, the
//! queue that saves the wanted tracks one at a time, and what is erased. Nothing is erased that the index does not
//! list, apart from the `*.part` files of `tracks/`.

use crate::user_data::{Track, YOUTUBE_IDENTITY, is_youtube_id};
use riff_core::persist::{Loaded, Store};
use riff_core::util::sha1_hex;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "offline.json";
/// Most entries read from each table of the index.
pub const MAX_ENTRIES: usize = 20_000;
/// Version of the file: a newer one is left untouched.
const FORMAT: u64 = 1;
/// Longer than any identifier, address or path of a real track.
const MAX_KEY_BYTES: usize = 2048;
const EXTENSIONS: [&str; 4] = ["m4a", "mp3", "webm", "opus"];
const HASH_CHARS: usize = 16;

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

#[cfg(test)]
#[path = "offline_tests.rs"]
mod tests;
