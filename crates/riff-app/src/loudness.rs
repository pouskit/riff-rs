//! Loudness of the tracks already met, in `loudness.json` of the data folder: the level a track plays at without
//! being measured again.

use crate::user_data::Track;
use riff_core::persist::{Loaded, Store};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "loudness.json";
pub const MAX_TRACKS: usize = 5_000;
/// Version of the file: a newer one is left untouched.
const FORMAT: u64 = 1;
/// Longer than any identifier, address or path of a real track.
const MAX_KEY_BYTES: usize = 2048;

#[must_use]
pub fn path() -> PathBuf {
  riff_core::paths::resolve_data_dir().join(FILE_NAME)
}

/// A loudness that can be believed, rounded to 0.01 LKFS.
#[must_use]
pub fn valid(lkfs: f64) -> Option<f64> {
  (-70.0..=10.0)
    .contains(&lkfs)
    .then(|| (lkfs * 100.0).round() / 100.0)
}

/// Key of a track in the table: the version chosen by the user has its own level.
#[must_use]
pub fn key_of(track: &Track, platform: &str) -> String {
  track.chosen_video().map_or_else(
    || track.canonical_id(platform),
    |video| format!("youtube:{video}"),
  )
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Loudness {
  /// Track key and loudness, the latest last.
  tracks: Vec<(String, f64)>,
}

impl Loudness {
  /// Missing, unreadable or invalid file: an empty table.
  #[must_use]
  pub fn load(path: &Path, now_ms: u64) -> Self {
    let store = Store::for_path(path);
    match store.load_with(now_ms, parse) {
      Loaded::Ok(Some(table)) => table,
      Loaded::Ok(None) => {
        tracing::warn!("loudness.json from a newer version, left untouched");
        store.lock_writes();
        Self::default()
      }
      Loaded::Missing | Loaded::Locked | Loaded::SetAside(_) => Self::default(),
    }
  }

  #[must_use]
  pub fn get(&self, key: &str) -> Option<f64> {
    let found = self.tracks.iter().rev().find(|(known, _)| known == key);
    found.map(|(_, lkfs)| *lkfs)
  }

  /// `true` if the table changed.
  pub fn record(&mut self, key: &str, lkfs: f64) -> bool {
    let Some(lkfs) = valid(lkfs) else {
      return false;
    };
    let same = |(known, level): &(String, f64)| known == key && *level == lkfs;
    if key.is_empty() || key.len() > MAX_KEY_BYTES || self.tracks.last().is_some_and(same) {
      return false;
    }
    self.tracks.retain(|(known, _)| known != key);
    self.tracks.push((key.to_string(), lkfs));
    self.trim();
    true
  }

  /// `true` if the table held it.
  pub fn forget(&mut self, key: &str) -> bool {
    let before = self.tracks.len();
    self.tracks.retain(|(known, _)| known != key);
    self.tracks.len() != before
  }

  fn trim(&mut self) {
    let excess = self.tracks.len().saturating_sub(MAX_TRACKS);
    self.tracks.drain(..excess);
  }

  #[must_use]
  pub fn len(&self) -> usize {
    self.tracks.len()
  }

  #[must_use]
  pub fn is_empty(&self) -> bool {
    self.tracks.is_empty()
  }

  #[must_use]
  pub fn to_json(&self) -> Vec<u8> {
    json!({ "version": FORMAT, "tracks": self.tracks })
      .to_string()
      .into_bytes()
  }
}

/// `Some(None)`: written by a newer version. `None`: unusable.
fn parse(bytes: &[u8]) -> Option<Option<Loudness>> {
  let value: Value = riff_core::persist::parse_json(bytes)?;
  let version = value.get("version")?.as_u64()?;
  if version > FORMAT {
    return Some(None);
  }
  if version != FORMAT {
    return None;
  }
  let entry = |entry: &Value| {
    let key = entry.get(0)?.as_str()?;
    let lkfs = valid(entry.get(1)?.as_f64()?)?;
    (!key.is_empty() && key.len() <= MAX_KEY_BYTES).then(|| (key.to_string(), lkfs))
  };
  let mut table = Loudness {
    tracks: value
      .get("tracks")?
      .as_array()?
      .iter()
      .filter_map(entry)
      .collect(),
  };
  table.trim();
  Some(Some(table))
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::test_temp::TempDir;

  fn file(content: &str) -> (TempDir, PathBuf) {
    let dir = TempDir::new("loudness");
    let path = dir.join(FILE_NAME);
    std::fs::write(&path, content).expect("write");
    (dir, path)
  }

  fn save(table: &Loudness, path: &Path) {
    let store = Store::for_path(path);
    store
      .write(store.generation(), &table.to_json())
      .expect("write");
  }

  #[test]
  fn what_is_written_is_read_back() {
    let dir = TempDir::new("loudness");
    let path = dir.join(FILE_NAME);
    let mut table = Loudness::load(&path, 1);
    assert!(table.is_empty());
    assert!(table.record("ytmusic:a", -10.514_9));
    assert!(table.record("local:/music/b.mp3", -18.0));
    save(&table, &path);
    let read = Loudness::load(&path, 2);
    assert_eq!(read.get("ytmusic:a"), Some(-10.51));
    assert_eq!(read.get("local:/music/b.mp3"), Some(-18.0));
    assert_eq!(read.get("ytmusic:c"), None);
  }

  #[test]
  fn the_latest_level_moves_to_the_end_and_the_oldest_leaves() {
    let mut table = Loudness::default();
    for n in 0..MAX_TRACKS {
      assert!(table.record(&format!("k{n}"), -10.0));
    }
    assert!(
      !table.record(&format!("k{}", MAX_TRACKS - 1), -10.0),
      "same"
    );
    assert!(table.record("k0", -12.0));
    assert!(table.record("new", -9.0));
    assert_eq!(table.len(), MAX_TRACKS);
    assert_eq!(table.get("k0"), Some(-12.0));
    assert_eq!(table.get("k1"), None, "the oldest left");
    assert_eq!(table.get("new"), Some(-9.0));
  }

  #[test]
  fn unbelievable_levels_and_keys_are_refused() {
    let mut table = Loudness::default();
    for lkfs in [f64::NAN, f64::INFINITY, -70.5, 10.5, 1e308] {
      assert!(!table.record("k", lkfs), "{lkfs}");
    }
    assert!(!table.record("", -10.0));
    assert!(!table.record(&"x".repeat(5_000), -10.0));
    assert!(table.is_empty());
  }

  #[test]
  fn a_corrupt_file_gives_an_empty_table() {
    for content in [
      "",
      "{",
      "[]",
      r#"{"tracks":[]}"#,
      r#"{"version":0,"tracks":[["a",-10]]}"#,
      r#"{"version":1,"tracks":{}}"#,
    ] {
      let (_dir, path) = file(content);
      let mut table = Loudness::load(&path, 1);
      assert!(table.is_empty(), "{content}");
      assert!(table.record("k", -10.0));
      save(&table, &path);
      assert_eq!(Loudness::load(&path, 2).len(), 1, "{content}");
    }
  }

  #[test]
  fn bad_entries_are_skipped_and_the_file_is_bounded() {
    let mut entries: Vec<Value> = (0..MAX_TRACKS + 10)
      .map(|n| json!([format!("k{n}"), -10.0]))
      .collect();
    entries.extend([json!(["text", "-10"]), json!(["high", 500]), json!(7)]);
    let (_dir, path) = file(&json!({ "version": 1, "tracks": entries }).to_string());
    let table = Loudness::load(&path, 1);
    assert_eq!(table.len(), MAX_TRACKS);
    assert_eq!(table.get("k0"), None);
    assert_eq!(table.get(&format!("k{}", MAX_TRACKS + 9)), Some(-10.0));
    assert_eq!(table.get("high"), None);
  }

  #[test]
  fn a_file_from_a_newer_version_is_never_written_over() {
    let content = r#"{"version":2,"tracks":[["a",-10]],"other":true}"#;
    let (_dir, path) = file(content);
    let mut table = Loudness::load(&path, 1);
    assert!(table.is_empty());
    table.record("k", -10.0);
    save(&table, &path);
    assert_eq!(std::fs::read_to_string(&path).expect("read"), content);
  }
}
