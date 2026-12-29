//! Parsing of Spotify (JSON) and Apple Music (CSV, JSON) exports, as Riff read them
//! (`sp-file-input`, `parseAppleCSV`, `parseAppleExportCSV`, `parseAppleExportJSON`).
//!
//! No matching against a search: tracks are searched at playback.

use regex::Regex;
use serde::Deserialize;
use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Maximum size of an export file.
pub const MAX_FILE_BYTES: u64 = 20 * 1024 * 1024;

/// Columns read in a CSV header. An Apple Music export has fewer than 100.
const MAX_CSV_COLUMNS: usize = 1_024;

/// Lines read in a CSV file.
const MAX_CSV_ROWS: usize = 500_000;

/// Maximum depth when walking an Apple JSON.
const MAX_DEPTH: usize = 256;

/// Lines read in all the listening history files of one selection.
const MAX_LISTENS: usize = 1_000_000;
/// Longest title or artist kept from a listening history.
const MAX_TEXT: usize = 300;
/// A single listen never lasts a day.
const MAX_PLAYED_MS: u64 = 86_400_000;
/// 2000-01-01: a date before is a broken one.
const MIN_END_MS: i64 = 946_684_800_000;
const DAY_MS: i64 = 86_400_000;

/// Rejected export file.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ImportError {
  #[error("empty file")]
  Empty,
  #[error("file larger than 20 MB")]
  TooLarge,
  #[error("more than 500 000 lines")]
  TooManyRows,
  #[error("invalid JSON: {0}")]
  InvalidJson(String),
  #[error("unreadable file: {0}")]
  Unreadable(String),
  #[error("more than 1 000 000 listens")]
  TooManyListens,
}

/// Track of an export, without identifier.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportedTrack {
  pub title: String,
  pub artist: String,
  /// En secondes.
  pub duration: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ImportedPlaylist {
  pub name: String,
  pub tracks: Vec<ImportedTrack>,
}

/// Content of one or more files: the `{ likes, playlists }` of `apply_library`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Library {
  pub likes: Vec<ImportedTrack>,
  pub playlists: Vec<ImportedPlaylist>,
}

impl Library {
  #[must_use]
  pub fn is_empty(&self) -> bool {
    self.likes.is_empty() && self.playlists.is_empty()
  }

  /// Number of tracks in the requested parts.
  #[must_use]
  pub fn track_count(&self, likes: bool, playlists: bool) -> usize {
    let liked = if likes { self.likes.len() } else { 0 };
    let listed = if playlists {
      self
        .playlists
        .iter()
        .map(|playlist| playlist.tracks.len())
        .sum()
    } else {
      0
    };
    liked + listed
  }

  pub fn merge(&mut self, other: Self) {
    self.likes.extend(other.likes);
    self.playlists.extend(other.playlists);
  }

  /// `{ likes, playlists }` of the requested parts, as read by `apply_library`.
  #[must_use]
  pub fn to_value(&self, likes: bool, playlists: bool) -> Value {
    let track = |track: &ImportedTrack| {
      let mut value = json!({ "title": track.title, "artist": track.artist });
      if let Some(duration) = track.duration {
        value["duration"] = json!(duration);
      }
      value
    };
    let likes: Vec<Value> = if likes {
      self.likes.iter().map(track).collect()
    } else {
      Vec::new()
    };
    let playlists: Vec<Value> = if playlists {
      self
        .playlists
        .iter()
        .map(|playlist| {
          let tracks: Vec<Value> = playlist.tracks.iter().map(track).collect();
          json!({ "name": playlist.name, "tracks": tracks })
        })
        .collect()
    } else {
      Vec::new()
    };
    json!({ "likes": likes, "playlists": playlists })
  }
}

/// Text without BOM (which `Blob.text()` strips), rejected if too large or empty.
fn checked(text: &str) -> Result<&str, ImportError> {
  if text.len() as u64 > MAX_FILE_BYTES {
    return Err(ImportError::TooLarge);
  }
  let text = text.strip_prefix('\u{feff}').unwrap_or(text);
  if text.trim().is_empty() {
    return Err(ImportError::Empty);
  }
  Ok(text)
}

fn parse_json(text: &str) -> Result<Value, ImportError> {
  serde_json::from_str(checked(text)?).map_err(|error| ImportError::InvalidJson(error.to_string()))
}

/// Trimmed text of a JS "truthy" value (non-empty string, non-zero number); the rest is ignored.
fn text_of(value: Option<&Value>) -> Option<String> {
  let text = match value? {
    Value::String(text) => text.trim().to_string(),
    Value::Number(number) if number.as_f64().is_some_and(|n| n != 0.0) => number.to_string(),
    _ => return None,
  };
  (!text.is_empty()).then_some(text)
}

/// First of the keys that yields a text (the `a || b || c` of Riff).
fn first_text(object: &Map<String, Value>, keys: &[&str]) -> Option<String> {
  keys.iter().find_map(|key| text_of(object.get(*key)))
}

/// JS `Number(text)` for decimal forms; `None` if the result is not a finite number.
fn js_number(text: &str) -> Option<f64> {
  let text = text.trim();
  if text.is_empty() {
    return Some(0.0);
  }
  text.parse::<f64>().ok().filter(|number| number.is_finite())
}

/// `Math.round(ms / 1000)`; zero, negative or unreadable: no duration.
fn seconds_of_millis(value: &Value) -> Option<f64> {
  let millis = match value {
    Value::Number(number) => number.as_f64()?,
    Value::String(text) => js_number(text)?,
    _ => return None,
  };
  (millis.is_finite() && millis > 0.0).then(|| (millis / 1000.0).round())
}

fn first_seconds(object: &Map<String, Value>, keys: &[&str]) -> Option<f64> {
  keys
    .iter()
    .find_map(|key| object.get(*key).and_then(seconds_of_millis))
}

fn track_of(
  title: Option<String>,
  artist: Option<String>,
  duration: Option<f64>,
) -> Option<ImportedTrack> {
  Some(ImportedTrack {
    title: title?,
    artist: artist?,
    duration,
  })
}

/// Playlists grouped by name, in order of first appearance (the `Map` of Riff).
#[derive(Default)]
struct Groups {
  index: HashMap<String, usize>,
  playlists: Vec<ImportedPlaylist>,
}

impl Groups {
  fn push(&mut self, name: &str, track: ImportedTrack) {
    let position = match self.index.get(name) {
      Some(position) => *position,
      None => {
        self.playlists.push(ImportedPlaylist {
          name: name.to_string(),
          tracks: Vec::new(),
        });
        self
          .index
          .insert(name.to_string(), self.playlists.len() - 1);
        self.playlists.len() - 1
      }
    };
    self.playlists[position].tracks.push(track);
  }
}

// Spotify

/// Spotify export: `YourLibrary.json` (`tracks`) and `Playlist1.json` (`playlists[].items[].track`),
/// object or array at the root.
///
/// # Errors
/// Empty file, over 20 MB, or not JSON.
pub fn spotify_export(text: &str) -> Result<Library, ImportError> {
  let value = parse_json(text)?;
  let mut library = Library::default();
  // A listening history is not a library: its tracks are not likes.
  if value
    .as_array()
    .is_some_and(|rows| rows.iter().any(is_history_row))
  {
    return Ok(library);
  }
  let tracks = value
    .get("tracks")
    .and_then(Value::as_array)
    .or_else(|| value.as_array());
  for item in tracks.into_iter().flatten() {
    let Some(item) = item.as_object() else {
      continue;
    };
    let title = first_text(item, &["track", "trackName"]);
    let artist = first_text(item, &["artist", "artistName"]);
    let duration = first_seconds(item, &["durationMs", "duration_ms"]);
    library.likes.extend(track_of(title, artist, duration));
  }
  let playlists = value
    .get("playlists")
    .and_then(Value::as_array)
    .or_else(|| {
      let root = value.as_array()?;
      root
        .first()?
        .get("items")
        .is_some_and(Value::is_array)
        .then_some(root)
    });
  for playlist in playlists.into_iter().flatten() {
    let Some(playlist) = playlist.as_object() else {
      continue;
    };
    let name = text_of(playlist.get("name")).unwrap_or_else(|| "Imported Playlist".to_string());
    let items = playlist.get("items").and_then(Value::as_array);
    let mut tracks = Vec::new();
    for item in items.into_iter().flatten() {
      let Some(track) = item.get("track").and_then(Value::as_object) else {
        continue;
      };
      let title = first_text(track, &["trackName", "track"]);
      let artist = first_text(track, &["artistName", "artist"]);
      let duration = first_seconds(track, &["durationMs", "duration_ms"]);
      tracks.extend(track_of(title, artist, duration));
    }
    if !tracks.is_empty() {
      library.playlists.push(ImportedPlaylist { name, tracks });
    }
  }
  Ok(library)
}

// Spotify listening history

/// Device a listen of the extended history was made on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayedOn {
  Computer,
  Phone,
  /// Television, speaker, console.
  Other,
}

/// Why a listen of the extended history ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayedEnd {
  Finished,
  Next,
  /// Another track was chosen.
  Other,
  Error,
  Stop,
}

/// One listen of a history file. The IP address, the user name and the country of the file are never read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Played {
  /// End of the listen, UTC.
  pub end_ms: i64,
  pub title: String,
  pub artist: String,
  pub played_ms: u64,
  pub device: Option<PlayedOn>,
  /// Asked for by a click on it.
  pub picked: bool,
  pub end: Option<PlayedEnd>,
  /// From the "Extended streaming history".
  pub full: bool,
}

/// The fields read from a row, of both forms: serde skips every other one without keeping it.
#[derive(Deserialize)]
struct HistoryRow {
  ts: Option<Value>,
  ms_played: Option<Value>,
  platform: Option<Value>,
  master_metadata_track_name: Option<Value>,
  master_metadata_album_artist_name: Option<Value>,
  reason_start: Option<Value>,
  reason_end: Option<Value>,
  incognito_mode: Option<Value>,
  #[serde(rename = "endTime")]
  end_time: Option<Value>,
  #[serde(rename = "trackName")]
  track_name: Option<Value>,
  #[serde(rename = "artistName")]
  artist_name: Option<Value>,
  #[serde(rename = "msPlayed")]
  ms_played_short: Option<Value>,
}

impl HistoryRow {
  const fn is_full(&self) -> bool {
    self.ts.is_some() && self.ms_played.is_some()
  }

  const fn is_account(&self) -> bool {
    self.end_time.is_some() && self.ms_played_short.is_some()
  }

  /// `None`: a podcast, a private session, or a row that makes no sense.
  fn played(&self, now_ms: i64) -> Option<Played> {
    let full = self.is_full();
    let (end_ms, ms, title, artist) = if full {
      let end = self
        .ts
        .as_ref()?
        .as_str()?
        .parse::<jiff::Timestamp>()
        .ok()?;
      (
        end,
        &self.ms_played,
        &self.master_metadata_track_name,
        &self.master_metadata_album_artist_name,
      )
    } else {
      let text = self.end_time.as_ref()?.as_str()?;
      let end = jiff::civil::DateTime::strptime("%Y-%m-%d %H:%M", text)
        .and_then(|at| jiff::tz::TimeZone::UTC.to_timestamp(at))
        .ok()?;
      (
        end,
        &self.ms_played_short,
        &self.track_name,
        &self.artist_name,
      )
    };
    let end_ms = end_ms.as_millisecond();
    let played_ms = ms.as_ref()?.as_u64()?;
    if !(MIN_END_MS..=now_ms.saturating_add(DAY_MS)).contains(&end_ms)
      || !(1..=MAX_PLAYED_MS).contains(&played_ms)
      || self.incognito_mode.as_ref().is_some_and(truthy)
    {
      return None;
    }
    let text = |value: &Option<Value>| {
      let text = value.as_ref()?.as_str()?.trim();
      (!text.is_empty()).then(|| text.chars().take(MAX_TEXT).collect::<String>())
    };
    fn word(value: &Option<Value>) -> &str {
      value.as_ref().and_then(Value::as_str).unwrap_or("")
    }
    Some(Played {
      end_ms,
      title: text(title)?,
      artist: text(artist)?,
      played_ms,
      device: full.then(|| played_on(word(&self.platform))).flatten(),
      picked: full && word(&self.reason_start) == "clickrow",
      end: full.then(|| played_end(word(&self.reason_end))).flatten(),
      full,
    })
  }
}

/// The order matters: a television running Android is a television.
fn played_on(platform: &str) -> Option<PlayedOn> {
  let platform = platform.to_lowercase();
  let has = |names: &[&str]| names.iter().any(|name| platform.contains(name));
  if has(&[
    "cast",
    "tv",
    "sonos",
    "partner",
    "playstation",
    "xbox",
    "speaker",
  ]) {
    Some(PlayedOn::Other)
  } else if has(&["android", "ios", "iphone", "ipad"]) {
    Some(PlayedOn::Phone)
  } else if has(&["windows", "os x", "osx", "macos", "linux", "web_player"]) {
    Some(PlayedOn::Computer)
  } else {
    None
  }
}

fn played_end(reason: &str) -> Option<PlayedEnd> {
  match reason {
    "trackdone" => Some(PlayedEnd::Finished),
    "fwdbtn" => Some(PlayedEnd::Next),
    "endplay" | "backbtn" | "clickrow" => Some(PlayedEnd::Other),
    "trackerror" => Some(PlayedEnd::Error),
    "logout" | "unexpected-exit" | "unexpected-exit-while-paused" => Some(PlayedEnd::Stop),
    _ => None,
  }
}

fn is_history_row(row: &Value) -> bool {
  let has = |key: &str| row.get(key).is_some();
  has("ts") && has("ms_played") || has("endTime") && has("msPlayed")
}

/// An element of an array: the fields of an object, `None` of anything else.
struct AnyRow(Option<HistoryRow>);

impl<'de> Deserialize<'de> for AnyRow {
  fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
    struct Any;
    impl<'de> Visitor<'de> for Any {
      type Value = AnyRow;
      fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str("a value")
      }
      fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<AnyRow, A::Error> {
        let fields = serde::de::value::MapAccessDeserializer::new(map);
        HistoryRow::deserialize(fields).map(|row| AnyRow(Some(row)))
      }
      fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<AnyRow, A::Error> {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(AnyRow(None))
      }
      fn visit_bool<E>(self, _: bool) -> Result<AnyRow, E> {
        Ok(AnyRow(None))
      }
      fn visit_i64<E>(self, _: i64) -> Result<AnyRow, E> {
        Ok(AnyRow(None))
      }
      fn visit_u64<E>(self, _: u64) -> Result<AnyRow, E> {
        Ok(AnyRow(None))
      }
      fn visit_f64<E>(self, _: f64) -> Result<AnyRow, E> {
        Ok(AnyRow(None))
      }
      fn visit_str<E>(self, _: &str) -> Result<AnyRow, E> {
        Ok(AnyRow(None))
      }
      fn visit_unit<E>(self) -> Result<AnyRow, E> {
        Ok(AnyRow(None))
      }
    }
    deserializer.deserialize_any(Any)
  }
}

/// The rows of an array, turned into listens as they come: the file is never held as a tree.
struct Rows<'a> {
  now_ms: i64,
  left: &'a mut usize,
  history: &'a mut bool,
  over: &'a mut bool,
}

impl<'de> DeserializeSeed<'de> for Rows<'_> {
  type Value = Vec<Played>;

  fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Vec<Played>, D::Error> {
    deserializer.deserialize_seq(self)
  }
}

impl<'de> Visitor<'de> for Rows<'_> {
  type Value = Vec<Played>;

  fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
    formatter.write_str("an array")
  }

  fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<Played>, A::Error> {
    let mut played = Vec::new();
    while let Some(AnyRow(row)) = seq.next_element()? {
      let Some(left) = self.left.checked_sub(1) else {
        *self.over = true;
        return Err(serde::de::Error::custom("too many rows"));
      };
      *self.left = left;
      if let Some(row) = row.filter(|row| row.is_full() || row.is_account()) {
        *self.history = true;
        played.extend(row.played(self.now_ms));
      }
    }
    Ok(played)
  }
}

/// The listens of a history file, taken from the `left` lines still allowed. `None`: not a history, or not JSON.
fn spotify_history(
  text: &str,
  now_ms: i64,
  left: &mut usize,
) -> Result<Option<Vec<Played>>, ImportError> {
  let text = checked(text)?;
  if !text.trim_start().starts_with('[') {
    return Ok(None);
  }
  let mut remaining = *left;
  let (mut history, mut over) = (false, false);
  let mut deserializer = serde_json::Deserializer::from_str(text);
  let rows = Rows {
    now_ms,
    left: &mut remaining,
    history: &mut history,
    over: &mut over,
  }
  .deserialize(&mut deserializer)
  .and_then(|played| deserializer.end().map(|()| played));
  match rows {
    Ok(played) if history => {
      *left = remaining;
      Ok(Some(played))
    }
    Err(_) if history && over => Err(ImportError::TooManyListens),
    _ => Ok(None),
  }
}

// Apple Music

/// `parseAppleDuration`: `m:ss`, `h:mm:ss`, milliseconds (above 1000) or seconds.
pub(crate) fn apple_duration(value: &str) -> Option<f64> {
  let text = value.trim();
  if text.is_empty() {
    return None;
  }
  if text.contains(':') {
    let parts: Vec<f64> = text.split(':').map(js_number).collect::<Option<_>>()?;
    let seconds = match parts.as_slice() {
      [minutes, seconds] => Some(minutes * 60.0 + seconds),
      [hours, minutes, seconds] => Some(hours * 3600.0 + minutes * 60.0 + seconds),
      _ => None,
    };
    if let Some(seconds) = seconds {
      return (seconds >= 0.0).then_some(seconds);
    }
  }
  let number = js_number(text)?;
  let seconds = if number > 1000.0 {
    (number / 1000.0).round()
  } else {
    number.round()
  };
  (seconds >= 0.0).then_some(seconds)
}

/// `parseAppleCSV`: tab, `;` or `,` separator based on the first line, doubled quotes.
/// As in Riff, a line is a record: a line break between quotes splits it.
fn csv_delimiter(first: &str) -> char {
  if first.contains('\t') {
    '\t'
  } else if first.contains(';') && !first.contains(',') {
    ';'
  } else {
    ','
  }
}

/// First `max` fields of a line.
fn split_row(row: &str, delimiter: char, max: usize) -> Vec<String> {
  let mut fields = Vec::new();
  let mut current = String::new();
  let mut quoted = false;
  let mut chars = row.chars().peekable();
  while let Some(c) = chars.next() {
    if c == '"' {
      if quoted && chars.peek() == Some(&'"') {
        current.push('"');
        chars.next();
      } else {
        quoted = !quoted;
      }
    } else if c == delimiter && !quoted {
      fields.push(current.trim().to_string());
      current.clear();
      if fields.len() == max {
        return fields;
      }
    } else {
      current.push(c);
    }
  }
  fields.push(current.trim().to_string());
  fields
}

struct Columns {
  title: Regex,
  title_loose: Regex,
  artist: Regex,
  artist_loose: Regex,
  duration: Regex,
  playlist: Regex,
}

fn columns() -> &'static Columns {
  static COLUMNS: OnceLock<Columns> = OnceLock::new();
  COLUMNS.get_or_init(|| {
    let regex = |pattern: &str| Regex::new(pattern).expect("motif constant");
    Columns {
      title: regex(r"(?i)^(title|name|track\s*name|song(\s*name)?|track\s*description)$"),
      title_loose: regex(r"(?i)(title|song|track)"),
      artist: regex(r"(?i)^(artist(\s*name)?|artist\(s\)|creator|uploader)$"),
      artist_loose: regex(r"(?i)artist"),
      duration: regex(r"(?i)(duration|time|length)"),
      playlist: regex(r"(?i)(playlist(\s*name)?|container(\s*description|\s*name)?)"),
    }
  })
}

/// Column of the first header that matches. Homonyms: the last one holds the value, as in Riff.
fn find_column(headers: &[String], pattern: &Regex) -> Option<usize> {
  let found = headers.iter().find(|header| pattern.is_match(header))?;
  headers.iter().rposition(|header| header == found)
}

/// `parseAppleExportCSV`: a line without a playlist is a favorite.
///
/// # Errors
/// Empty file, over 20 MB or over [`MAX_CSV_ROWS`] lines.
pub fn apple_export_csv(text: &str) -> Result<Library, ImportError> {
  let mut lines = checked(text)?
    .lines()
    .map(str::trim)
    .filter(|line| !line.is_empty());
  let Some(first) = lines.next() else {
    return Ok(Library::default());
  };
  let delimiter = csv_delimiter(first);
  let headers: Vec<String> = split_row(first, delimiter, MAX_CSV_COLUMNS)
    .iter()
    .map(|header| header.to_lowercase().replace(['\'', '"'], ""))
    .collect();
  let c = columns();
  let title_column =
    find_column(&headers, &c.title).or_else(|| find_column(&headers, &c.title_loose));
  let artist_column =
    find_column(&headers, &c.artist).or_else(|| find_column(&headers, &c.artist_loose));
  let duration_column = find_column(&headers, &c.duration);
  let playlist_column = find_column(&headers, &c.playlist);
  let mut likes = Vec::new();
  let mut groups = Groups::default();
  for (index, line) in lines.enumerate() {
    if index >= MAX_CSV_ROWS {
      return Err(ImportError::TooManyRows);
    }
    let row = split_row(line, delimiter, headers.len());
    let cell = |column: Option<usize>| {
      column
        .and_then(|column| row.get(column))
        .cloned()
        .unwrap_or_default()
    };
    let title = cell(title_column);
    let artist = cell(artist_column);
    if title.is_empty() || artist.is_empty() {
      continue;
    }
    let track = ImportedTrack {
      title,
      artist,
      duration: apple_duration(&cell(duration_column)),
    };
    let playlist = cell(playlist_column);
    if playlist.is_empty() {
      likes.push(track);
    } else {
      groups.push(&playlist, track);
    }
  }
  Ok(Library {
    likes,
    playlists: groups.playlists,
  })
}

/// JS "truthy" value.
fn truthy(value: &Value) -> bool {
  match value {
    Value::Null => false,
    Value::Bool(flag) => *flag,
    Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
    Value::String(text) => !text.is_empty(),
    Value::Array(_) | Value::Object(_) => true,
  }
}

/// `parseAppleExportJSON`: recursive walk, the playlist name comes from the parent
/// (`name` or `title` with `tracks` or `items`) or from a `playlistName` field.
#[must_use]
pub fn apple_export_json(value: &Value) -> Library {
  let mut likes = Vec::new();
  let mut groups = Groups::default();
  walk(value, "", 0, &mut likes, &mut groups);
  Library {
    likes,
    playlists: groups.playlists,
  }
}

fn walk(
  node: &Value,
  current: &str,
  depth: usize,
  likes: &mut Vec<ImportedTrack>,
  groups: &mut Groups,
) {
  if depth > MAX_DEPTH {
    return;
  }
  let object = match node {
    Value::Array(items) => {
      for item in items {
        walk(item, current, depth + 1, likes, groups);
      }
      return;
    }
    Value::Object(object) => object,
    _ => return,
  };
  let playlist = first_text(object, &["playlistName", "playlist", "playlist name"])
    .unwrap_or_else(|| current.to_string());
  if let Some(name) = first_text(object, &["name", "title"]) {
    for key in ["tracks", "items"] {
      if let Some(Value::Array(children)) = object.get(key) {
        for child in children {
          walk(child, &name, depth + 1, likes, groups);
        }
        return;
      }
    }
  }
  let title = first_text(
    object,
    &[
      "title",
      "name",
      "trackName",
      "song",
      "track name",
      "song name",
    ],
  );
  let artist = first_text(
    object,
    &["artistName", "artist", "artist_name", "artist name"],
  );
  let raw_duration = [
    "durationInMillis",
    "duration",
    "duration_ms",
    "time",
    "trackDuration",
  ]
  .iter()
  .find_map(|key| match object.get(*key)? {
    Value::Number(number) if number.as_f64().is_some_and(|n| n != 0.0) => Some(number.to_string()),
    Value::String(text) if !text.is_empty() => Some(text.clone()),
    _ => None,
  });
  let duration = raw_duration.as_deref().and_then(apple_duration);
  let is_song = matches!(
    object.get("type").and_then(Value::as_str),
    Some("song" | "songs")
  );
  let described = object.get("contentDescriptor").is_some_and(truthy);
  if let Some(track) = track_of(title, artist, duration)
    && (is_song || duration.is_some_and(|d| d != 0.0) || !playlist.is_empty() || described)
  {
    if playlist.is_empty() {
      likes.push(track);
    } else {
      groups.push(&playlist, track);
    }
    return;
  }
  for child in object.values() {
    walk(child, &playlist, depth + 1, likes, groups);
  }
}

/// Apple file: JSON if the extension is `.json`, CSV otherwise (`apple-file-input`).
///
/// # Errors
/// Empty file, over 20 MB, or invalid JSON for a `.json` extension.
pub fn apple_export(name: &str, text: &str) -> Result<Library, ImportError> {
  if name.to_lowercase().ends_with(".json") {
    Ok(apple_export_json(&parse_json(text)?))
  } else {
    apple_export_csv(text)
  }
}

// Fichiers

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportSource {
  Spotify,
  Apple,
}

/// Result of reading a file selection.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FilesRead {
  /// Names of all chosen files, rejected ones included.
  pub names: Vec<String>,
  pub library: Library,
  /// Listens of the Spotify history files.
  pub played: Vec<Played>,
  pub errors: Vec<(String, ImportError)>,
}

fn read_text(path: &Path) -> Result<String, ImportError> {
  let unreadable = |error: std::io::Error| ImportError::Unreadable(error.to_string());
  let file = File::open(path).map_err(unreadable)?;
  if file.metadata().map_err(unreadable)?.len() > MAX_FILE_BYTES {
    return Err(ImportError::TooLarge);
  }
  let mut bytes = Vec::new();
  file
    .take(MAX_FILE_BYTES + 1)
    .read_to_end(&mut bytes)
    .map_err(unreadable)?;
  if bytes.len() as u64 > MAX_FILE_BYTES {
    return Err(ImportError::TooLarge);
  }
  Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Reads and parses the files in order. A rejected file does not stop the following ones.
#[must_use]
pub fn read_files(source: ExportSource, paths: &[PathBuf]) -> FilesRead {
  let mut read = FilesRead::default();
  let mut left = MAX_LISTENS;
  let now_ms = i64::try_from(crate::util::now_millis()).unwrap_or(i64::MAX);
  for path in paths {
    let name = path.file_name().map_or_else(
      || path.display().to_string(),
      |name| name.to_string_lossy().into_owned(),
    );
    let parsed = read_text(path).and_then(|text| match source {
      ExportSource::Spotify => match spotify_history(&text, now_ms, &mut left)? {
        Some(played) => {
          read.played.extend(played);
          Ok(Library::default())
        }
        None => spotify_export(&text),
      },
      ExportSource::Apple => apple_export(&name, &text),
    });
    match parsed {
      Ok(library) => read.library.merge(library),
      Err(error) => read.errors.push((name.clone(), error)),
    }
    read.names.push(name);
  }
  read
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::test_temp::TempDir;
  use serde_json::json;

  fn song(title: &str, artist: &str, duration: Option<f64>) -> ImportedTrack {
    ImportedTrack {
      title: title.to_string(),
      artist: artist.to_string(),
      duration,
    }
  }

  fn temp_dir() -> TempDir {
    TempDir::new("core-import-files")
  }

  // Spotify

  #[test]
  fn a_spotify_tracks_array_gives_the_likes_with_every_field_variant() {
    let raw = r#"{ "tracks": [
      { "track": "Aube", "artist": "Les Lunes", "durationMs": 215000 },
      { "trackName": "Brume", "artistName": "Nord", "duration_ms": 180499 },
      { "track": "Ciel", "artist": "Sud", "msPlayed": 61500 },
      { "track": "Sans artiste" },
      { "artist": "Sans titre" },
      null,
      42
    ] }"#;
    let library = spotify_export(raw).unwrap();
    assert_eq!(
      library.likes,
      vec![
        song("Aube", "Les Lunes", Some(215.0)),
        song("Brume", "Nord", Some(180.0)),
        // `msPlayed` is the time listened, not the length of the track.
        song("Ciel", "Sud", None),
      ]
    );
    assert!(library.playlists.is_empty());
  }

  #[test]
  fn spotify_fields_are_trimmed_and_the_first_non_empty_variant_wins() {
    let raw =
      r#"{ "tracks": [{ "track": "", "trackName": "  Aube ", "artist": " Les Lunes  " }] }"#;
    let library = spotify_export(raw).unwrap();
    assert_eq!(library.likes, vec![song("Aube", "Les Lunes", None)]);
  }

  #[test]
  fn a_spotify_playlists_array_gives_playlists_without_the_play_time() {
    let raw = r#"{ "playlists": [
      { "name": "Route", "items": [
        { "track": { "trackName": "Aube", "artistName": "Les Lunes", "durationMs": 215000 } },
        { "track": { "track": "Brume", "artist": "Nord", "duration_ms": 90000 } },
        { "track": { "trackName": "Ciel", "artistName": "Sud", "msPlayed": 5000 } },
        { "track": null },
        {},
        null
      ] },
      { "name": "Vide", "items": [] },
      { "items": [{ "track": { "trackName": "X", "artistName": "Y" } }] }
    ] }"#;
    let library = spotify_export(raw).unwrap();
    assert!(library.likes.is_empty());
    assert_eq!(library.playlists.len(), 2);
    assert_eq!(library.playlists[0].name, "Route");
    assert_eq!(
      library.playlists[0].tracks,
      vec![
        song("Aube", "Les Lunes", Some(215.0)),
        song("Brume", "Nord", Some(90.0)),
        song("Ciel", "Sud", None),
      ]
    );
    assert_eq!(library.playlists[1].name, "Imported Playlist");
    assert_eq!(library.playlists[1].tracks, vec![song("X", "Y", None)]);
  }

  #[test]
  fn a_root_array_of_tracks_gives_likes() {
    let library = spotify_export(r#"[{ "track": "Aube", "artist": "Les Lunes" }]"#).unwrap();
    assert_eq!(library.likes, vec![song("Aube", "Les Lunes", None)]);
    assert!(library.playlists.is_empty());
  }

  #[test]
  fn a_root_array_of_playlists_gives_playlists() {
    let raw =
      r#"[{ "name": "P", "items": [{ "track": { "trackName": "A", "artistName": "B" } }] }]"#;
    let library = spotify_export(raw).unwrap();
    assert!(library.likes.is_empty());
    assert_eq!(library.playlists.len(), 1);
    assert_eq!(library.playlists[0].name, "P");
  }

  #[test]
  fn a_byte_order_mark_does_not_break_the_json() {
    let raw = "\u{feff}{ \"tracks\": [{ \"track\": \"A\", \"artist\": \"B\" }] }";
    assert_eq!(spotify_export(raw).unwrap().likes.len(), 1);
  }

  #[test]
  fn spotify_files_without_tracks_are_valid_and_empty() {
    for raw in ["{}", "[]", "42", "\"text\"", "null", r#"{ "tracks": 3 }"#] {
      assert!(spotify_export(raw).unwrap().is_empty(), "{raw}");
    }
  }

  #[test]
  fn an_empty_invalid_or_huge_spotify_file_is_refused() {
    assert_eq!(spotify_export(""), Err(ImportError::Empty));
    assert_eq!(spotify_export(" \r\n\t"), Err(ImportError::Empty));
    assert!(matches!(
      spotify_export("{ pas du json"),
      Err(ImportError::InvalidJson(_))
    ));
    let huge = " ".repeat(MAX_FILE_BYTES as usize + 1);
    assert_eq!(spotify_export(&huge), Err(ImportError::TooLarge));
  }

  // Spotify history

  /// 2026-12-29.
  const NOW_MS: i64 = 1_798_527_600_000;

  /// A row of the extended history, with the private fields the real file has.
  fn full_row(ts: &str, ms: u64, extra: Value) -> Value {
    let mut row = json!({
      "ts": ts,
      "username": "listener-name",
      "ip_addr": "192.0.2.1",
      "ip_addr_decrypted": "192.0.2.1",
      "conn_country": "FR",
      "platform": "Android OS 14",
      "ms_played": ms,
      "master_metadata_track_name": "Aube",
      "master_metadata_album_artist_name": "Les Lunes",
      "reason_start": "trackdone",
      "reason_end": "trackdone",
      "incognito_mode": false,
    });
    for (key, value) in extra.as_object().unwrap() {
      row[key] = value.clone();
    }
    row
  }

  fn history(rows: &[Value], max: usize) -> Result<Option<Vec<Played>>, ImportError> {
    let text = Value::from(rows.to_vec()).to_string();
    let mut left = max;
    spotify_history(&text, NOW_MS, &mut left)
  }

  #[test]
  fn the_extended_history_gives_each_listen_with_its_end_device_and_reasons() {
    let rows = [
      full_row(
        "2026-12-01T10:00:00Z",
        200_000,
        json!({ "reason_start": "clickrow", "platform": "web_player linux" }),
      ),
      full_row(
        "2026-12-01T10:05:00Z",
        5_000,
        json!({ "reason_end": "fwdbtn" }),
      ),
    ];
    let played = history(&rows, 10).unwrap().unwrap();
    assert_eq!(
      played[0],
      Played {
        end_ms: 1_796_119_200_000,
        title: "Aube".into(),
        artist: "Les Lunes".into(),
        played_ms: 200_000,
        device: Some(PlayedOn::Computer),
        picked: true,
        end: Some(PlayedEnd::Finished),
        full: true,
      }
    );
    assert_eq!(
      (played[1].device, played[1].picked, played[1].end),
      (Some(PlayedOn::Phone), false, Some(PlayedEnd::Next))
    );
  }

  #[test]
  fn every_platform_and_end_reason_is_sorted() {
    for (platform, device) in [
      ("cast to device: Android", Some(PlayedOn::Other)),
      ("Partner android_tv Sony", Some(PlayedOn::Other)),
      ("sonos", Some(PlayedOn::Other)),
      ("PlayStation 5", Some(PlayedOn::Other)),
      ("xbox", Some(PlayedOn::Other)),
      ("Kitchen speaker", Some(PlayedOn::Other)),
      ("iOS 17.1 (iPhone14,2)", Some(PlayedOn::Phone)),
      ("iPad", Some(PlayedOn::Phone)),
      ("Windows 10 (10.0.19045; x64)", Some(PlayedOn::Computer)),
      ("OS X 14.1 [arm 2]", Some(PlayedOn::Computer)),
      ("osx", Some(PlayedOn::Computer)),
      ("macOS", Some(PlayedOn::Computer)),
      ("Linux [x86-64 0]", Some(PlayedOn::Computer)),
      ("web_player", Some(PlayedOn::Computer)),
      ("not_applicable", None),
    ] {
      assert_eq!(played_on(platform), device, "{platform}");
    }
    for (reason, end) in [
      ("trackdone", Some(PlayedEnd::Finished)),
      ("fwdbtn", Some(PlayedEnd::Next)),
      ("endplay", Some(PlayedEnd::Other)),
      ("backbtn", Some(PlayedEnd::Other)),
      ("clickrow", Some(PlayedEnd::Other)),
      ("trackerror", Some(PlayedEnd::Error)),
      ("logout", Some(PlayedEnd::Stop)),
      ("unexpected-exit", Some(PlayedEnd::Stop)),
      ("unexpected-exit-while-paused", Some(PlayedEnd::Stop)),
      ("remote", None),
      ("", None),
    ] {
      assert_eq!(played_end(reason), end, "{reason}");
    }
  }

  #[test]
  fn the_account_history_gives_listens_without_device_or_reason() {
    let rows = [json!({
      "endTime": "2026-12-01 10:00",
      "artistName": "Les Lunes",
      "trackName": "Aube",
      "msPlayed": 61_500,
    })];
    assert_eq!(
      history(&rows, 10).unwrap().unwrap(),
      [Played {
        end_ms: 1_796_119_200_000,
        title: "Aube".into(),
        artist: "Les Lunes".into(),
        played_ms: 61_500,
        device: None,
        picked: false,
        end: None,
        full: false,
      }]
    );
  }

  #[test]
  fn podcasts_private_sessions_and_nonsense_are_left_out() {
    let rows = [
      full_row(
        "2026-12-01T10:00:00Z",
        1_000,
        json!({ "master_metadata_track_name": null }),
      ),
      full_row(
        "2026-12-01T10:00:00Z",
        1_000,
        json!({ "master_metadata_album_artist_name": " " }),
      ),
      full_row(
        "2026-12-01T10:00:00Z",
        1_000,
        json!({ "incognito_mode": true }),
      ),
      full_row("2026-12-01T10:00:00Z", 0, json!({})),
      full_row("2026-12-01T10:00:00Z", 90_000_000, json!({})),
      full_row("yesterday", 1_000, json!({})),
      full_row("1999-12-31T23:59:59Z", 1_000, json!({})),
      full_row("2999-01-01T00:00:00Z", 1_000, json!({})),
      full_row(
        "2026-12-01T10:00:00Z",
        1_000,
        json!({ "ms_played": "long" }),
      ),
      json!(null),
      json!(42),
      json!([1]),
      full_row("2026-12-01T10:00:00Z", 1_000, json!({})),
    ];
    assert_eq!(history(&rows, 100).unwrap().unwrap().len(), 1);
  }

  #[test]
  fn titles_and_artists_of_a_history_are_bounded() {
    let long = "x".repeat(5_000);
    let rows = [full_row(
      "2026-12-01T10:00:00Z",
      1_000,
      json!({ "master_metadata_track_name": long, "master_metadata_album_artist_name": long }),
    )];
    let played = history(&rows, 10).unwrap().unwrap();
    assert_eq!(
      (played[0].title.len(), played[0].artist.len()),
      (MAX_TEXT, MAX_TEXT)
    );
  }

  #[test]
  fn a_history_past_the_bound_is_refused_and_a_library_is_not_a_history() {
    let row = full_row("2026-12-01T10:00:00Z", 1_000, json!({}));
    let rows = [row.clone(), row.clone(), row];
    assert_eq!(history(&rows, 2), Err(ImportError::TooManyListens));
    assert_eq!(history(&rows, 3).unwrap().unwrap().len(), 3);
    for text in [
      r#"[{ "track": "Aube", "artist": "Les Lunes" }]"#,
      r#"{ "tracks": [] }"#,
      "[]",
      r#"[{ "ts": "2026-12-01T10:00:00Z", "ms_played": 5"#,
    ] {
      let mut left = 1;
      assert_eq!(spotify_history(text, NOW_MS, &mut left), Ok(None), "{text}");
    }
  }

  #[test]
  fn a_history_never_reaches_the_likes() {
    let account =
      r#"[{ "endTime": "2026-12-01 10:00", "artistName": "A", "trackName": "B", "msPlayed": 5 }]"#;
    assert!(spotify_export(account).unwrap().is_empty());
  }

  #[test]
  fn history_and_library_files_are_read_together_and_errors_quote_nothing() {
    let dir = temp_dir();
    let full = dir.join("Streaming_History_Audio_2026.json");
    std::fs::write(
      &full,
      Value::from(vec![full_row("2026-12-01T10:00:00Z", 1_000, json!({}))]).to_string(),
    )
    .unwrap();
    let likes = dir.join("YourLibrary.json");
    std::fs::write(
      &likes,
      r#"{ "tracks": [{ "track": "Aube", "artist": "Les Lunes" }] }"#,
    )
    .unwrap();
    let broken = dir.join("broken.json");
    std::fs::write(
      &broken,
      r#"[{ "ip_addr": "192.0.2.1", "username": "listener-name", "#,
    )
    .unwrap();
    let read = read_files(ExportSource::Spotify, &[full.clone(), likes, broken]);
    assert_eq!((read.played.len(), read.library.likes.len()), (1, 1));
    assert_eq!(read.errors.len(), 1);
    let debug = format!("{read:?}");
    for private in ["192.0.2.1", "listener-name"] {
      assert!(!debug.contains(private), "{debug}");
    }
    assert!(read_files(ExportSource::Apple, &[full]).played.is_empty());
  }

  // Apple: duration

  #[test]
  fn apple_durations_follow_the_forms_of_riff() {
    assert_eq!(apple_duration("3:45"), Some(225.0));
    assert_eq!(apple_duration(" 1:02:03 "), Some(3723.0));
    assert_eq!(apple_duration("215000"), Some(215.0));
    assert_eq!(apple_duration("215499"), Some(215.0));
    assert_eq!(apple_duration("200"), Some(200.0));
    assert_eq!(apple_duration("1000"), Some(1000.0));
    assert_eq!(apple_duration("1001"), Some(1.0));
    assert_eq!(apple_duration("12.4"), Some(12.0));
    assert_eq!(apple_duration(""), None);
    assert_eq!(apple_duration("   "), None);
    assert_eq!(apple_duration("a:b"), None);
    assert_eq!(apple_duration("1:2:3:4"), None);
    assert_eq!(apple_duration("abc"), None);
    assert_eq!(apple_duration("NaN"), None);
    assert_eq!(apple_duration("inf"), None);
  }

  // Apple : CSV

  #[test]
  fn an_apple_csv_with_commas_splits_likes_and_playlists() {
    let raw = "Title,Artist,Duration,Playlist\n\
               Aube,Les Lunes,3:35,\n\
               Brume,Nord,180000,Route\n\
               Ciel,Sud,61,Route\n\
               Orage,Est,,Soir\n";
    let library = apple_export_csv(raw).unwrap();
    assert_eq!(library.likes, vec![song("Aube", "Les Lunes", Some(215.0))]);
    assert_eq!(library.playlists.len(), 2);
    assert_eq!(library.playlists[0].name, "Route");
    assert_eq!(
      library.playlists[0].tracks,
      vec![
        song("Brume", "Nord", Some(180.0)),
        song("Ciel", "Sud", Some(61.0))
      ]
    );
    assert_eq!(library.playlists[1].name, "Soir");
    assert_eq!(
      library.playlists[1].tracks,
      vec![song("Orage", "Est", None)]
    );
  }

  #[test]
  fn an_apple_csv_with_semicolons_is_read() {
    let raw = "Name;Artist Name;Time;Playlist Name\r\nAube;Les Lunes;1:02:03;Route\r\n";
    let library = apple_export_csv(raw).unwrap();
    assert_eq!(library.playlists[0].name, "Route");
    assert_eq!(
      library.playlists[0].tracks,
      vec![song("Aube", "Les Lunes", Some(3723.0))]
    );
  }

  #[test]
  fn semicolons_are_not_a_separator_when_the_header_has_commas() {
    let raw = "Title,Artist\nA;B,C\n";
    let library = apple_export_csv(raw).unwrap();
    assert_eq!(library.likes, vec![song("A;B", "C", None)]);
  }

  #[test]
  fn an_apple_csv_with_tabs_is_read() {
    let raw = "Track Description\tArtist\tLength\nAube, version longue\tLes Lunes\t215000\n";
    let library = apple_export_csv(raw).unwrap();
    assert_eq!(
      library.likes,
      vec![song("Aube, version longue", "Les Lunes", Some(215.0))]
    );
  }

  #[test]
  fn doubled_quotes_and_quoted_separators_are_read() {
    let raw = "Title,Artist\n\"Say \"\"Hi\"\", now\",\"Duo, Les\"\n";
    let library = apple_export_csv(raw).unwrap();
    assert_eq!(
      library.likes,
      vec![song("Say \"Hi\", now", "Duo, Les", None)]
    );
  }

  #[test]
  fn apple_columns_fall_back_to_a_looser_name() {
    let raw =
      "\u{feff}\"Song Title\",\"Artist(s)\",\"Container Description\"\nAube,Les Lunes,Route\n";
    let library = apple_export_csv(raw).unwrap();
    assert_eq!(library.playlists[0].name, "Route");
    assert_eq!(
      library.playlists[0].tracks,
      vec![song("Aube", "Les Lunes", None)]
    );
  }

  #[test]
  fn apple_rows_without_title_or_artist_and_short_rows_are_skipped() {
    let raw = "Title,Artist,Playlist\n,Les Lunes,\nAube,,\nBrume\nCiel,Sud,Route\n";
    let library = apple_export_csv(raw).unwrap();
    assert!(library.likes.is_empty());
    assert_eq!(library.playlists.len(), 1);
    assert_eq!(library.playlists[0].tracks, vec![song("Ciel", "Sud", None)]);
  }

  #[test]
  fn an_apple_csv_without_a_usable_header_is_empty() {
    assert!(apple_export_csv("Foo,Bar\n1,2\n").unwrap().is_empty());
    assert!(apple_export_csv("Title,Artist\n").unwrap().is_empty());
  }

  #[test]
  fn an_empty_or_huge_apple_csv_is_refused() {
    assert_eq!(apple_export_csv(""), Err(ImportError::Empty));
    assert_eq!(apple_export_csv("\n\n"), Err(ImportError::Empty));
    let huge = "a".repeat(MAX_FILE_BYTES as usize + 1);
    assert_eq!(apple_export_csv(&huge), Err(ImportError::TooLarge));
  }

  // Apple : JSON

  #[test]
  fn a_nested_apple_json_is_walked_for_playlists_and_likes() {
    let value = json!({
      "playlists": [
        { "name": "Soir", "tracks": [
          { "name": "Aube", "artistName": "Les Lunes", "durationInMillis": 215000 },
          { "title": "Brume", "artist": "Nord", "duration": "3:05" }
        ] },
        { "title": "Matin", "items": [{ "trackName": "Ciel", "artist": "Sud", "time": "1:00" }] },
        { "playlistName": "Duo", "tracks": [{ "title": "A", "artist": "B", "type": "song" }] }
      ],
      "library": [
        { "type": "song", "name": "Orage", "artist": "Est" },
        { "name": "Sans type", "artist": "Ouest" }
      ]
    });
    let library = apple_export_json(&value);
    assert_eq!(library.likes, vec![song("Orage", "Est", None)]);
    let names: Vec<&str> = library.playlists.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["Soir", "Matin", "Duo"]);
    assert_eq!(
      library.playlists[0].tracks,
      vec![
        song("Aube", "Les Lunes", Some(215.0)),
        song("Brume", "Nord", Some(185.0))
      ]
    );
    assert_eq!(
      library.playlists[1].tracks,
      vec![song("Ciel", "Sud", Some(60.0))]
    );
    assert_eq!(library.playlists[2].tracks, vec![song("A", "B", None)]);
  }

  #[test]
  fn apple_json_with_a_root_array_and_a_content_descriptor() {
    let value = json!([
      { "Track Name": "Aube", "Artist Name": "Les Lunes", "contentDescriptor": {} },
      { "song": "Brume", "artist_name": "Nord", "duration_ms": 90000 }
    ]);
    let library = apple_export_json(&value);
    assert_eq!(library.likes, vec![song("Brume", "Nord", Some(90.0))]);
    let value =
      json!([{ "track name": "Aube", "artist name": "Les Lunes", "contentDescriptor": 1 }]);
    assert_eq!(
      apple_export_json(&value).likes,
      vec![song("Aube", "Les Lunes", None)]
    );
  }

  #[test]
  fn apple_json_of_any_shape_never_panics() {
    for value in [
      json!(null),
      json!(3),
      json!("texte"),
      json!([]),
      json!({}),
      json!({ "tracks": "x", "name": "P" }),
      json!({ "items": [null, 1, [], {}], "title": "P" }),
      json!({ "title": 5, "artist": true, "duration": [] }),
    ] {
      assert!(apple_export_json(&value).is_empty(), "{value}");
    }
    let mut deep = json!({ "title": "A", "artist": "B", "type": "song" });
    for _ in 0..200 {
      deep = json!({ "next": [deep] });
    }
    let library = apple_export_json(&deep);
    assert!(library.likes.is_empty());
  }

  #[test]
  fn an_apple_file_is_read_as_json_by_its_extension_and_as_csv_otherwise() {
    let json_text = r#"{ "playlists": [{ "name": "P", "tracks": [{ "title": "A", "artist": "B", "type": "song" }] }] }"#;
    assert_eq!(
      apple_export("Library.JSON", json_text)
        .unwrap()
        .playlists
        .len(),
      1
    );
    assert!(matches!(
      apple_export("a.json", "pas du json"),
      Err(ImportError::InvalidJson(_))
    ));
    assert_eq!(
      apple_export("a.csv", "Title,Artist\nA,B\n")
        .unwrap()
        .likes
        .len(),
      1
    );
    assert_eq!(apple_export("a.json", ""), Err(ImportError::Empty));
    let huge = " ".repeat(MAX_FILE_BYTES as usize + 1);
    assert_eq!(apple_export("a.json", &huge), Err(ImportError::TooLarge));
  }

  // Library

  #[test]
  fn a_csv_with_too_many_lines_is_refused() {
    let text = format!("Title,Artist\n{}", "a,b\n".repeat(MAX_CSV_ROWS + 1));
    assert_eq!(apple_export_csv(&text), Err(ImportError::TooManyRows));
  }

  /// Every row used to copy every header: 1 000 columns times 20 000 rows took several gigabytes.
  #[test]
  fn a_csv_with_many_columns_reads_only_the_useful_ones() {
    let mut header = vec!["Title", "Artist", "Playlist Name"];
    header.resize(1_000, "x");
    let text = format!("{}\n{}", header.join(","), "a,b\n".repeat(20_000));
    let library = apple_export_csv(&text).unwrap();
    assert_eq!(library.likes.len(), 20_000);
    assert_eq!(library.likes[0], song("a", "b", None));
    let late = format!("{}Title,Artist\n", "x,".repeat(MAX_CSV_COLUMNS));
    assert!(apple_export_csv(&late).unwrap().is_empty());
  }

  #[test]
  fn the_library_value_has_the_shape_read_by_the_app() {
    let library = Library {
      likes: vec![song("A", "B", Some(10.0)), song("C", "D", None)],
      playlists: vec![ImportedPlaylist {
        name: "P".to_string(),
        tracks: vec![song("E", "F", Some(5.0))],
      }],
    };
    assert_eq!(
      library.to_value(true, true),
      json!({
        "likes": [
          { "title": "A", "artist": "B", "duration": 10.0 },
          { "title": "C", "artist": "D" }
        ],
        "playlists": [{ "name": "P", "tracks": [{ "title": "E", "artist": "F", "duration": 5.0 }] }]
      })
    );
    assert_eq!(library.to_value(false, true)["likes"], json!([]));
    assert_eq!(library.to_value(true, false)["playlists"], json!([]));
    assert_eq!(library.track_count(true, true), 3);
    assert_eq!(library.track_count(true, false), 2);
    assert_eq!(library.track_count(false, true), 1);
    assert_eq!(library.track_count(false, false), 0);
  }

  #[test]
  fn merging_keeps_the_order_of_the_files() {
    let mut first = Library {
      likes: vec![song("A", "B", None)],
      playlists: Vec::new(),
    };
    first.merge(Library {
      likes: vec![song("C", "D", None)],
      playlists: vec![ImportedPlaylist {
        name: "P".to_string(),
        tracks: vec![song("E", "F", None)],
      }],
    });
    assert_eq!(first.likes.len(), 2);
    assert_eq!(first.likes[1].title, "C");
    assert_eq!(first.playlists.len(), 1);
  }

  // Fichiers

  #[test]
  fn files_are_read_together_and_the_bad_ones_are_reported() {
    let dir = temp_dir();
    let likes = dir.join("YourLibrary.json");
    std::fs::write(
      &likes,
      r#"{ "tracks": [{ "track": "Aube", "artist": "Les Lunes" }] }"#,
    )
    .unwrap();
    let playlists = dir.join("Playlist1.json");
    std::fs::write(
      &playlists,
      r#"[{ "name": "P", "items": [{ "track": { "trackName": "A", "artistName": "B" } }] }]"#,
    )
    .unwrap();
    let empty = dir.join("empty.json");
    std::fs::write(&empty, "").unwrap();
    let broken = dir.join("broken.json");
    std::fs::write(&broken, "{ pas du json").unwrap();
    let missing = dir.join("missing.json");
    let huge = dir.join("enorme.json");
    std::fs::File::create(&huge)
      .unwrap()
      .set_len(MAX_FILE_BYTES + 1)
      .unwrap();

    let read = read_files(
      ExportSource::Spotify,
      &[likes, playlists, empty, broken, missing, huge],
    );
    assert_eq!(read.library.likes.len(), 1);
    assert_eq!(read.library.playlists.len(), 1);
    assert_eq!(
      read.names,
      [
        "YourLibrary.json",
        "Playlist1.json",
        "empty.json",
        "broken.json",
        "missing.json",
        "enorme.json"
      ]
    );
    let kinds: Vec<(&str, &ImportError)> = read
      .errors
      .iter()
      .map(|(name, error)| (name.as_str(), error))
      .collect();
    assert_eq!(kinds.len(), 4);
    assert_eq!(kinds[0], ("empty.json", &ImportError::Empty));
    assert!(matches!(
      kinds[1],
      ("broken.json", ImportError::InvalidJson(_))
    ));
    assert!(matches!(
      kinds[2],
      ("missing.json", ImportError::Unreadable(_))
    ));
    assert_eq!(kinds[3], ("enorme.json", &ImportError::TooLarge));
  }

  #[test]
  fn apple_files_follow_their_extension() {
    let dir = temp_dir();
    let csv = dir.join("Apple Music Library Tracks.csv");
    std::fs::write(&csv, "Title,Artist\nAube,Les Lunes\n").unwrap();
    let json = dir.join("Library.json");
    std::fs::write(
      &json,
      r#"[{ "name": "Orage", "artist": "Est", "type": "song" }]"#,
    )
    .unwrap();
    let read = read_files(ExportSource::Apple, &[csv, json]);
    assert_eq!(read.library.likes.len(), 2);
    assert!(read.errors.is_empty());
  }
}
