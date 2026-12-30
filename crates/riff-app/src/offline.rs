//! Playlists available offline: the files of `tracks/` that are ours, listed in `offline.json` of the data folder, the
//! queue that saves the wanted tracks one at a time, and what is erased. Nothing is erased that the index does not
//! list, apart from the `*.part` files of `tracks/`.

use crate::app::{App, Effect, Message};
use crate::backend::Backend;
use crate::images;
use crate::library::FAVORITES_SCOPE;
use crate::loudness;
use crate::stream::{
  RESOLVE_TIMEOUT, ResolveError, ResolveOptions, chosen_lookup, is_soundcloud,
  needs_youtube_lookup, resolve_source,
};
use crate::theme::icons;
use crate::ui::{ListId, ListRef};
use crate::update::toast_effect_kind;
use crate::user_data::{self, Track, UserData, YOUTUBE_IDENTITY, is_youtube_id};
use crate::widgets::dialog::Dialog;
use crate::widgets::menu::MenuItem;
use crate::widgets::toast::ToastKind;
use iced::Task;
use riff_audio::{SegmentFetcher, Segmented, Source};
use riff_core::persist::{Loaded, Read, Store};
use riff_core::util::sha1_hex;
use riff_taste::End;
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{self, Read as _, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const FILE_NAME: &str = "offline.json";
/// Most entries read from each table of the index.
pub const MAX_ENTRIES: usize = 20_000;
/// Version of the file: a newer one is left untouched.
const FORMAT: u64 = 1;
/// Longer than any identifier, address or path of a real track.
const MAX_KEY_BYTES: usize = 2048;
const EXTENSIONS: [&str; 6] = ["m4a", "mp3", "webm", "opus", "flac", "wav"];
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
  /// Shown when the mark of the track is pointed at.
  #[must_use]
  pub const fn text(self) -> &'static str {
    match self {
      Self::NotFound => "Not found on YouTube Music",
      Self::Gone => "No longer available on YouTube",
      Self::SignedIn => "YouTube plays this track to signed-in users only",
      Self::Stream | Self::Content => "This track cannot be saved",
      Self::TooLong => "This track is too long to be saved",
    }
  }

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

fn file_names(index: &Index) -> HashSet<String> {
  index
    .tracks
    .values()
    .map(|saved| saved.file.clone())
    .collect()
}

/// The files of the index as written on disk, which is left as it is: for the size of the cache. `None`: unreadable
/// or from a newer version.
#[must_use]
pub fn kept_on_disk() -> Option<HashSet<String>> {
  match riff_core::persist::read(&path(), riff_core::persist::MAX_FILE_BYTES) {
    Read::Missing => Some(HashSet::new()),
    Read::Bytes(bytes) => match parse(&bytes) {
      Some(Some(index)) => Some(file_names(&index)),
      Some(None) => None,
      None => Some(HashSet::new()),
    },
    Read::Unreadable(_) | Read::TooBig => None,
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
  // Never streamed: a copy the user already downloaded in one of these formats.
  } else if head.starts_with(b"fLaC") {
    Some("flac")
  } else if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WAVE") {
    Some("wav")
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
  reader: &mut dyn io::Read,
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
  reader: &mut dyn io::Read,
  tracks: &Path,
  stem: &str,
  ticket: u64,
  expected: Option<u64>,
  room: u64,
  cancel: &AtomicBool,
) -> Result<Saved, SaveError> {
  fs::create_dir_all(tracks).map_err(|err| write_error(&err))?;
  // Apart from a job still ending, and from another instance on the same folder.
  let partial = Partial(tracks.join(format!("{stem}.{}-{ticket}.part", std::process::id())));
  let mut file = fs::File::create(&partial.0).map_err(|err| write_error(&err))?;
  let (bytes, ext) = write_track(reader, &mut file, expected, room, cancel)?;
  file.sync_all().map_err(|err| write_error(&err))?;
  drop(file);
  let name = format!("{stem}.{ext}");
  riff_core::persist::rename_retry(&partial.0, &tracks.join(&name)).map_err(|err| {
    // Still held by another program (antivirus): this track again later, not the end of the queue.
    if err.kind() == io::ErrorKind::PermissionDenied {
      SaveError::Network
    } else {
      write_error(&err)
    }
  })?;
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
  io::Read::take(file, HEAD_BYTES as u64)
    .read_to_end(&mut head)
    .ok()?;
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

/// Time between two starts, and more when a track needs a search: YouTube refuses a connection that asks too much,
/// and then nothing plays at all.
const GAP: Duration = Duration::from_secs(18);
const SEARCH_GAP: Duration = Duration::from_secs(36);
/// Time of rest after a track, however long it took.
const REST: Duration = Duration::from_secs(5);
const REFUSED_HOLD: Duration = Duration::from_secs(30 * 60);
const NETWORK_HOLD: Duration = Duration::from_secs(10 * 60);
/// Network failures in a row before the queue waits.
const NETWORK_FAILURES: u8 = 3;
/// Network failures of one track before it is left until the next launch or button change.
const MAX_ATTEMPTS: u8 = 5;
/// A track that cannot be saved is asked again after a week.
const MISSED_FOR_MS: u64 = 7 * 24 * 3600 * 1000;
/// After a change of the data: past the "Undo" of a removal.
const SETTLE_DELAY: Duration = Duration::from_secs(15);
const CHECK_DELAY: Duration = Duration::from_secs(2);
/// A whole track, resolution and cover included: a stalled server must not hold the queue for ever.
const JOB_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const COVER_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_COVER_BYTES: u64 = 5 << 20;

fn scope_of(list: &ListRef) -> Option<String> {
  match list {
    ListRef::Liked => Some(FAVORITES_SCOPE.to_string()),
    ListRef::Playlist(id) => Some(format!("pl:{id}")),
    _ => None,
  }
}

fn scope_tracks<'a>(data: &'a UserData, scope: &str) -> &'a [Track] {
  if scope == FAVORITES_SCOPE {
    return &data.favorites;
  }
  scope
    .strip_prefix("pl:")
    .and_then(|id| data.playlist(id))
    .map_or(&[], |playlist| &playlist.tracks)
}

/// What the lists kept offline ask for, compared with the index.
#[derive(Debug, Default)]
pub struct Plan {
  pub wanted: HashSet<String>,
  /// In the order of the lists.
  pub save: Vec<(String, Track)>,
  pub erase: Vec<String>,
  /// Chosen video per canonical ID, for the copies that lack it.
  pub chosen: HashMap<String, String>,
}

#[must_use]
pub fn plan(data: &UserData, queue: &[Track], index: &Index, now_ms: u64) -> Plan {
  let platform = &data.platform;
  let mut plan = Plan::default();
  if !data.offline_lists.is_empty() {
    // The order of `adopt_chosen_video`: the table, then the first copy with a choice. Never the video of a jam.
    for entry in &data.chosen_videos {
      plan
        .chosen
        .entry(entry.id.clone())
        .or_insert_with(|| entry.video.clone());
    }
    let copies = data
      .favorites
      .iter()
      .chain(data.playlists.iter().flat_map(|list| &list.tracks))
      .chain(&data.history)
      .chain(queue);
    for track in copies {
      if let Some(video) = track.saved_video() {
        plan
          .chosen
          .entry(track.canonical_id(platform))
          .or_insert_with(|| video.to_string());
      }
    }
  }
  let tracks = data
    .offline_lists
    .iter()
    .flat_map(|scope| scope_tracks(data, scope))
    .filter(|track| !track.is_local());
  for track in tracks {
    let id = track.canonical_id(platform);
    let video = track
      .saved_video()
      .or_else(|| plan.chosen.get(&id).map(String::as_str))
      .map(str::to_string);
    let key = video
      .as_ref()
      .map_or(id, |video| format!("{YOUTUBE_IDENTITY}:{video}"));
    // A longer key would not be read back: its file would be nobody's.
    if key.len() > MAX_KEY_BYTES || plan.wanted.contains(&key) {
      continue;
    }
    let recent = index
      .missed
      .get(&key)
      .is_some_and(|missed| now_ms.abs_diff(missed.at) < MISSED_FOR_MS);
    if !recent && !index.tracks.contains_key(&key) {
      let mut track = track.clone();
      track.jam_video = None;
      track.set_chosen_video(video.as_deref());
      plan.save.push((key.clone(), track));
    }
    plan.wanted.insert(key);
  }
  plan.erase = index
    .tracks
    .keys()
    .filter(|key| !plan.wanted.contains(*key))
    .cloned()
    .collect();
  plan.erase.sort_unstable();
  plan
}

/// Why the queue waits or stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pause {
  Refused,
  Network,
  DiskFull,
  Disk,
  Quota,
  /// The index is unreadable or from a newer version.
  Index,
}

/// Stops the job under way, read at each block.
#[derive(Debug, Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
  pub fn set(&self) {
    self.0.store(true, Ordering::Relaxed);
  }

  #[must_use]
  pub fn is_set(&self) -> bool {
    self.0.load(Ordering::Relaxed)
  }
}

impl PartialEq for Cancel {
  fn eq(&self, other: &Self) -> bool {
    Arc::ptr_eq(&self.0, &other.0)
  }
}

/// One track to save.
#[derive(Debug, Clone, PartialEq)]
pub struct SaveJob {
  pub ticket: u64,
  pub key: String,
  pub track: Track,
  pub options: ResolveOptions,
  /// Remote address of the cover the app shows.
  pub cover: Option<String>,
  /// Bytes left by the quota.
  pub room: u64,
  /// The `tracks/` folder.
  pub dir: PathBuf,
  pub cancel: Cancel,
}

/// A track saved.
#[derive(Debug, Clone, PartialEq)]
pub struct Done {
  pub saved: Saved,
  /// Loudness announced with the stream, in LKFS.
  pub loudness: Option<f64>,
  /// Taken from a file of this computer: no request to space out.
  pub local: bool,
}

#[derive(Debug, Clone)]
pub enum OfflineMessage {
  /// The button of a playlist or of the liked tracks, and its menu entry.
  Toggle(Box<ListRef>),
  /// Confirmed: the list is no longer kept.
  Disable(String),
  /// Confirmed, from the settings.
  RemoveAll,
  /// Launch check: the keys whose file is gone.
  Checked(Vec<String>),
  Done(u64, Result<Done, SaveError>),
  /// The keys asked to be erased, and those whose file stayed.
  Erased(Vec<String>, Vec<String>),
  Wake(u64),
  SettleDue(u64),
}

/// The save under way.
#[derive(Debug, Clone)]
struct Running {
  ticket: u64,
  key: String,
  track: Track,
  /// Key of the loudness table, which the version chosen by the user changes.
  loudness_key: String,
  /// Name of the cover it may use: not erased meanwhile.
  cover: Option<String>,
  cancel: Cancel,
  /// Pacing before this start, given back when it asked nothing of the network.
  before: (Option<(Instant, bool)>, Option<Instant>),
}

/// Where a list stands, for its header and its menu.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ListStatus {
  /// Kept offline.
  pub on: bool,
  /// Tracks that can be kept: not the local files.
  pub total: usize,
  /// Of a list kept offline only, like `missed`.
  pub saved: usize,
  pub missed: usize,
}

impl ListStatus {
  #[must_use]
  pub const fn complete(self) -> bool {
    self.on && self.total > 0 && self.saved == self.total
  }
}

/// Mark of a track row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
  Saved,
  Waiting,
  Missed(Reason),
}

/// What the view counts. A list may hold thousands of tracks: it is read again neither at each row nor at each scroll.
#[derive(Debug, Clone, Default)]
struct Memo {
  /// Data generation and [`Offline::revision`] it was counted at.
  stamp: (u64, u64),
  /// Playlist on screen.
  playlist: Option<String>,
  status: Vec<(String, ListStatus)>,
  /// Whether a list that is not kept offline has a saved track.
  marked: Vec<(ListId, bool)>,
}

const fn is_library(list: ListId) -> bool {
  matches!(
    list,
    ListId::Favorites | ListId::Playlist | ListId::History | ListId::Local
  )
}

/// What may be erased by a pass.
enum Erase {
  Nothing,
  All,
  Only(Vec<String>),
}

#[derive(Debug, Clone, Default)]
pub struct Offline {
  pub index: Index,
  /// The files of the index have been checked: nothing is saved nor erased before.
  checked: bool,
  queue: VecDeque<(String, Track)>,
  running: Option<Running>,
  /// Keys whose files are being erased.
  erasing: HashSet<String>,
  /// Keys to erase once their track is no longer the one in the player.
  deferred: Vec<String>,
  chosen: HashMap<String, String>,
  last_start: Option<(Instant, bool)>,
  last_end: Option<Instant>,
  hold: Option<(Instant, Pause)>,
  /// Until the next button change or launch.
  stopped: Option<Pause>,
  failures_in_row: u8,
  attempts: HashMap<String, u8>,
  ticket: u64,
  /// Changes with anything the view counts.
  revision: u64,
  memo: RefCell<Memo>,
  /// Instant of the armed timer, and its generation.
  wake: Option<Instant>,
  wake_generation: u64,
}

impl Offline {
  /// Key of a track, with the version chosen on another copy of it.
  #[must_use]
  pub fn key(&self, track: &Track, platform: &str) -> String {
    if track.chosen_video().is_none()
      && !self.chosen.is_empty()
      && let Some(video) = self.chosen.get(&track.canonical_id(platform))
    {
      return format!("{YOUTUBE_IDENTITY}:{video}");
    }
    key_of(track, platform)
  }

  /// Whether `track` is saved and its file is not being erased.
  #[must_use]
  pub fn has(&self, track: &Track, platform: &str) -> bool {
    if self.index.tracks.is_empty() || track.is_local() {
      return false;
    }
    let key = self.key(track, platform);
    !self.erasing.contains(&key) && self.index.tracks.contains_key(&key)
  }

  /// The tracks of the playlist `scope` changed without the data doing so: its counts are stale.
  pub(crate) fn forget_list(&mut self, scope: &str) {
    let memo = self.memo.get_mut();
    memo.status.retain(|(known, _)| known != scope);
    memo.marked.retain(|(list, _)| *list != ListId::Playlist);
  }

  /// The view counts again.
  pub fn clear_memo(&mut self) {
    *self.memo.get_mut() = Memo::default();
  }

  /// After each message: forgets what may have changed. The lists of the library only change with the data, those of a
  /// search or an album at any time, and they are short.
  pub(crate) fn settle_memo(&mut self, data_generation: u64, playlist: Option<&str>) {
    let stamp = (data_generation, self.revision);
    let memo = self.memo.get_mut();
    if memo.stamp != stamp || memo.playlist.as_deref() != playlist {
      *memo = Memo {
        stamp,
        playlist: playlist.map(str::to_string),
        ..Memo::default()
      };
    } else {
      memo.marked.retain(|(list, _)| is_library(*list));
    }
  }

  pub fn cancel_running(&self) {
    if let Some(running) = &self.running {
      running.cancel.set();
    }
  }

  fn earliest(&self, search: bool) -> Option<Instant> {
    let spaced = self
      .last_start
      .map(|(at, searched)| at + if searched || search { SEARCH_GAP } else { GAP });
    let rested = self.last_end.map(|at| at + REST);
    let held = self.hold.map(|(until, _)| until);
    spaced.max(rested).max(held)
  }
}

impl App {
  pub(crate) fn offline_message(&mut self, message: OfflineMessage) -> Vec<Effect> {
    let now = Instant::now();
    self.offline.revision += 1;
    match message {
      OfflineMessage::Toggle(list) => self.offline_toggle(&list, now),
      OfflineMessage::Disable(scope) => {
        self.data.offline_lists.retain(|kept| *kept != scope);
        self.offline_changed(now)
      }
      OfflineMessage::RemoveAll => {
        self.data.offline_lists.clear();
        self.offline.index.missed.clear();
        let mut effects = vec![self.offline_write()];
        effects.extend(self.offline_changed(now));
        effects
      }
      OfflineMessage::Checked(lost) => self.offline_checked(lost, now),
      OfflineMessage::Done(ticket, result) => self.offline_done(ticket, result, now),
      OfflineMessage::Erased(asked, stuck) => self.offline_erased(asked, &stuck, now),
      OfflineMessage::Wake(generation) if generation == self.offline.wake_generation => {
        self.offline.wake = None;
        self.offline_step(now).into_iter().collect()
      }
      OfflineMessage::SettleDue(generation) if generation == self.data_generation => {
        self.offline_reconcile(now, Erase::All)
      }
      OfflineMessage::Wake(_) | OfflineMessage::SettleDue(_) => Vec::new(),
    }
  }

  pub(crate) fn offline_status(&self, list: &ListRef) -> ListStatus {
    let Some(scope) = scope_of(list) else {
      return ListStatus::default();
    };
    let counted = |(known, _): &&(String, ListStatus)| *known == scope;
    if let Some((_, status)) = self.offline.memo.borrow().status.iter().find(counted) {
      return *status;
    }
    let status = self.count_list(&scope);
    self.offline.memo.borrow_mut().status.push((scope, status));
    status
  }

  fn count_list(&self, scope: &str) -> ListStatus {
    let on = self.data.offline_lists.iter().any(|kept| kept == scope);
    let tracks = scope_tracks(&self.data, scope)
      .iter()
      .filter(|track| !track.is_local());
    let mut status = ListStatus {
      on,
      ..ListStatus::default()
    };
    if !on {
      status.total = tracks.count();
      return status;
    }
    let offline = &self.offline;
    let mut seen = HashSet::new();
    for track in tracks {
      let key = offline.key(track, &self.data.platform);
      let saved = offline.index.tracks.contains_key(&key) && !offline.erasing.contains(&key);
      let missed = !saved && offline.index.missed.contains_key(&key);
      if seen.insert(key) {
        status.total += 1;
        status.saved += usize::from(saved);
        status.missed += usize::from(missed);
      }
    }
    status
  }

  /// Text of the header button.
  pub(crate) fn offline_label(&self, status: ListStatus) -> String {
    if !status.on || status.saved == status.total {
      return self.i18n.t("Available offline");
    }
    let offline = &self.offline;
    if status.total > status.saved + status.missed {
      let unwritable = Store::for_path(&path()).is_locked();
      let paused = unwritable
        .then_some(Pause::Index)
        .or(offline.stopped)
        .or(offline.hold.map(|(_, pause)| pause));
      if let Some(pause) = paused {
        return self.offline_paused_text(pause);
      }
      if offline.running.is_some() || !offline.queue.is_empty() {
        return self
          .i18n
          .t("Saving {done} of {total}")
          .replace("{done}", &status.saved.to_string())
          .replace("{total}", &status.total.to_string());
      }
    }
    self
      .i18n
      .t("{saved} of {total} saved")
      .replace("{saved}", &status.saved.to_string())
      .replace("{total}", &status.total.to_string())
  }

  /// `None`: the rows of `list` have no place for a mark. `Some(None)`: an empty one.
  pub(crate) fn offline_mark(&self, list: ListId, track: &Track) -> Option<Option<Mark>> {
    let offline = &self.offline;
    let lists = &self.data.offline_lists;
    if offline.index.tracks.is_empty() && lists.is_empty() {
      return None;
    }
    let kept = match list {
      ListId::Favorites => lists.iter().any(|scope| scope == FAVORITES_SCOPE),
      ListId::Playlist => self.ui.playlist_id.as_deref().is_some_and(|id| {
        lists
          .iter()
          .any(|scope| scope.strip_prefix("pl:") == Some(id))
      }),
      _ => false,
    };
    if !kept {
      return self
        .offline_marked(list)
        .then(|| self.offline_has(track).then_some(Mark::Saved));
    }
    if track.is_local() {
      return Some(None);
    }
    let missed = || {
      let key = offline.key(track, &self.data.platform);
      offline.index.missed.get(&key)
    };
    Some(Some(if self.offline_has(track) {
      Mark::Saved
    } else {
      missed().map_or(Mark::Waiting, |missed| Mark::Missed(missed.reason))
    }))
  }

  /// Whether a track of `list` is saved.
  fn offline_marked(&self, list: ListId) -> bool {
    if self.offline.index.tracks.is_empty() {
      return false;
    }
    let known = |(of, _): &&(ListId, bool)| *of == list;
    if let Some((_, marked)) = self.offline.memo.borrow().marked.iter().find(known) {
      return *marked;
    }
    let saved = |track: &Track| self.offline_has(track);
    // The whole list, not what a filter shows: the rows do not shift while one is typed.
    let marked = match list {
      ListId::Favorites => self.data.favorites.iter().any(saved),
      ListId::History => self.data.history.iter().any(saved),
      ListId::Playlist => {
        let playlist = self.ui.playlist_id.as_deref();
        playlist
          .and_then(|id| self.data.playlist(id))
          .is_some_and(|playlist| playlist.tracks.iter().any(saved))
      }
      ListId::Local => false,
      _ => (0..self.list_len(list)).any(|index| self.list_track(list, index).is_some_and(saved)),
    };
    self.offline.memo.borrow_mut().marked.push((list, marked));
    marked
  }

  /// The command of the header, in the menu of the list.
  pub(crate) fn offline_menu_item(&self, list: &ListRef) -> Option<MenuItem<Message>> {
    scope_of(list)?;
    let status = self.offline_status(list);
    (status.on || status.total > 0).then(|| {
      let message = Message::Offline(OfflineMessage::Toggle(Box::new(list.clone())));
      MenuItem::new(self.i18n.t("Available offline"), message)
        .icon(icons::DOWNLOAD)
        .active(status.on)
    })
  }

  pub(crate) fn offline_has(&self, track: &Track) -> bool {
    self.offline.has(track, &self.data.platform)
  }

  /// The saved tracks and their bytes, for the settings.
  pub(crate) fn offline_totals(&self) -> (usize, u64) {
    let index = &self.offline.index;
    (index.tracks.len(), index.bytes())
  }

  /// Names of `tracks/` that "Clear cache" leaves: those of the index and those the save under way may write. `None`:
  /// the index is unreadable.
  pub(crate) fn offline_kept(&self) -> Option<HashSet<String>> {
    if Store::for_path(&path()).is_locked() {
      return None;
    }
    let mut kept = file_names(&self.offline.index);
    if let Some(running) = &self.offline.running {
      let stem = stem_of(&running.key);
      kept.extend(EXTENSIONS.map(|ext| format!("{stem}.{ext}")));
    }
    Some(kept)
  }

  /// File to play `track` from.
  pub(crate) fn offline_saved(&self, track: &Track) -> Option<PathBuf> {
    if !self.offline_has(track) {
      return None;
    }
    let key = self.offline.key(track, &self.data.platform);
    let saved = self.offline.index.tracks.get(&key)?;
    Some(riff_core::paths::tracks_dir().join(&saved.file))
  }

  /// `track` is missing from an offline list being played, and a saved track follows it.
  pub(crate) fn offline_skippable(&self, track: &Track) -> bool {
    self
      .player
      .scope
      .as_ref()
      .is_some_and(|scope| self.data.offline_lists.contains(scope))
      && !track.is_local()
      && !self.offline_has(track)
      && self
        .player
        .upcoming(&|next| self.data.is_blocked(next) || !self.offline_has(next))
        .is_some()
  }

  /// The current track could not be resolved: on to the next saved one, if it is skippable.
  pub(crate) fn offline_skip(&mut self, crossfade: Option<u32>) -> Option<Vec<Effect>> {
    let track = self.player.current.clone()?;
    if !self.offline_skippable(&track) {
      return None;
    }
    self.player.resolve_failures = 0;
    let message = self
      .i18n
      .t("Skipped, not saved: {title}")
      .replace("{title}", self.i18n.name(track.title_text()));
    let mut left = self.close_listen(End::Error);
    left.extend(self.forget_unplayed(&track));
    let (data, offline) = (&self.data, &self.offline);
    let step = self.player.next(
      &|next| data.is_blocked(next) || !offline.has(next, &data.platform),
      false,
    );
    let mut effects = vec![toast_effect_kind(&message, ToastKind::Info)];
    effects.extend(left);
    effects.extend(self.apply_next(step, crossfade));
    Some(effects)
  }

  fn offline_toggle(&mut self, list: &ListRef, now: Instant) -> Vec<Effect> {
    let Some(scope) = scope_of(list) else {
      return Vec::new();
    };
    let platform = &self.data.platform;
    let keys: Vec<String> = scope_tracks(&self.data, &scope)
      .iter()
      .filter(|track| !track.is_local())
      .map(|track| self.offline.key(track, platform))
      .collect();
    if self.data.offline_lists.contains(&scope) {
      let index = &self.offline.index;
      if keys.iter().any(|key| index.tracks.contains_key(key)) {
        return self.confirm_offline_removal(list, scope);
      }
      return self.offline_message(OfflineMessage::Disable(scope));
    }
    if keys.is_empty() {
      return Vec::new();
    }
    // Turned off and on again: the tracks that could not be saved are asked again.
    let mut forgotten = false;
    for key in &keys {
      forgotten |= self.offline.index.missed.remove(key).is_some();
    }
    self.data.offline_lists.push(scope);
    let mut effects: Vec<Effect> = forgotten
      .then(|| self.offline_write())
      .into_iter()
      .collect();
    effects.extend(self.offline_changed(now));
    effects
  }

  fn confirm_offline_removal(&mut self, list: &ListRef, scope: String) -> Vec<Effect> {
    let name = match list {
      ListRef::Playlist(id) => self
        .data
        .playlist(id)
        .and_then(|playlist| playlist.name.clone())
        .unwrap_or_else(|| self.i18n.t("Untitled")),
      _ => self
        .data
        .liked_name
        .clone()
        .unwrap_or_else(|| self.i18n.t("Liked songs")),
    };
    let dialog = Dialog {
      title: self.i18n.t("Offline music"),
      body: self
        .i18n
        .t("Remove the saved music of \"{name}\"?")
        .replace("{name}", &name),
      cancel: self.i18n.t("Cancel"),
      confirm: Some(self.i18n.t("Remove")),
    };
    let accept = Message::Offline(OfflineMessage::Disable(scope));
    self.update(Message::OpenDialog(dialog, Some(Box::new(accept))))
  }

  /// A button changed: a stopped queue starts again, and the change applies at once.
  fn offline_changed(&mut self, now: Instant) -> Vec<Effect> {
    let offline = &mut self.offline;
    offline.stopped = None;
    offline.attempts.clear();
    offline.failures_in_row = 0;
    // A refused connection stays refused whatever the button says.
    if matches!(offline.hold, Some((_, Pause::Network))) {
      offline.hold = None;
    }
    let mut effects = vec![self.data_changed()];
    effects.extend(self.offline_reconcile(now, Erase::All));
    effects
  }

  /// The network is back.
  pub(crate) fn offline_network_returned(&mut self) -> Vec<Effect> {
    let offline = &mut self.offline;
    offline.attempts.clear();
    offline.failures_in_row = 0;
    if matches!(offline.hold, Some((_, Pause::Network))) {
      offline.hold = None;
    }
    if self.data.offline_lists.is_empty() {
      return Vec::new();
    }
    self.offline_reconcile(Instant::now(), Erase::Nothing)
  }

  /// YouTube refused the playback: saving waits too, or it would keep the refusal going.
  pub(crate) fn offline_playback_refused(&mut self) {
    if !self.data.offline_lists.is_empty() {
      self.offline.hold = Some((Instant::now() + REFUSED_HOLD, Pause::Refused));
    }
  }

  /// Another track is in the player: what waited for the previous one is erased.
  pub(crate) fn offline_track_changed(&mut self) -> Vec<Effect> {
    if self.offline.deferred.is_empty() {
      return Vec::new();
    }
    let keys = std::mem::take(&mut self.offline.deferred);
    self.offline_reconcile(Instant::now(), Erase::Only(keys))
  }

  /// A newer or unreadable index is never written: saving would leave files nobody lists.
  fn offline_ready(&self) -> bool {
    self.offline.checked && !self.import_waiting() && !Store::for_path(&path()).is_locked()
  }

  fn offline_checked(&mut self, lost: Vec<String>, now: Instant) -> Vec<Effect> {
    for key in &lost {
      self.offline.index.tracks.remove(key);
    }
    self.offline.checked = true;
    if !self.offline_ready() {
      return Vec::new();
    }
    let mut effects = Vec::new();
    if !lost.is_empty() {
      effects.push(self.offline_write());
    }
    // An empty library with no list kept is a reset or lost profile, not a wish to erase.
    let data = &mut self.data;
    let reset =
      data.offline_lists.is_empty() && data.favorites.is_empty() && data.playlists.is_empty();
    let before = data.offline_lists.len();
    let playlists = &data.playlists;
    data.offline_lists.retain(|scope| {
      scope == FAVORITES_SCOPE
        || scope.strip_prefix("pl:").is_some_and(|id| {
          playlists
            .iter()
            .any(|playlist| playlist.id.as_deref() == Some(id))
        })
    });
    if data.offline_lists.len() != before {
      effects.push(self.data_changed());
    }
    let erase = if reset { Erase::Nothing } else { Erase::All };
    effects.extend(self.offline_reconcile(now, erase));
    effects
  }

  /// Rebuilds the queue from the lists, stops a save no longer wanted and erases what `erase` allows.
  fn offline_reconcile(&mut self, now: Instant, erase: Erase) -> Vec<Effect> {
    if !self.offline_ready() {
      return Vec::new();
    }
    self.offline.revision += 1;
    let now_ms = self.clock.ms() as u64;
    let plan = plan(&self.data, &self.player.queue, &self.offline.index, now_ms);
    let offline = &mut self.offline;
    offline.chosen = plan.chosen;
    offline
      .index
      .missed
      .retain(|_, missed| now_ms.abs_diff(missed.at) < MISSED_FOR_MS);
    let running = offline.running.as_ref().map(|running| {
      if !plan.wanted.contains(&running.key) {
        running.cancel.set();
      }
      running.key.as_str()
    });
    let attempts = &offline.attempts;
    let tries = |key: &String| attempts.get(key).copied().unwrap_or(0);
    let mut save = plan.save;
    save.retain(|(key, _)| running != Some(key.as_str()) && tries(key) < MAX_ATTEMPTS);
    // Those that failed go after the others.
    save.sort_by_key(|(key, _)| tries(key));
    offline.queue = save.into();
    let mut unwanted = plan.erase;
    match erase {
      Erase::Nothing => unwanted.clear(),
      Erase::All => offline.deferred.clear(),
      Erase::Only(keys) => unwanted.retain(|key| keys.contains(key)),
    }
    let mut effects: Vec<Effect> = self.offline_erase(unwanted).into_iter().collect();
    effects.extend(self.offline_step(now));
    effects
  }

  /// Erases the files of `keys`, except the one of the track in the player, which waits for the next one.
  fn offline_erase(&mut self, keys: Vec<String>) -> Option<Effect> {
    // Unreadable data: what it wants is unknown.
    if keys.is_empty() || Store::for_path(&user_data::user_data_path()).is_locked() {
      return None;
    }
    let offline = &mut self.offline;
    let platform = &self.data.platform;
    let playing = self
      .player
      .current
      .as_ref()
      .map(|track| offline.key(track, platform));
    let mut going = Vec::new();
    for key in keys {
      if playing.as_ref() == Some(&key) {
        if !offline.deferred.contains(&key) {
          offline.deferred.push(key);
        }
      } else if !offline.erasing.contains(&key) {
        going.push(key);
      }
    }
    if going.is_empty() {
      return None;
    }
    // With those still being erased: a cover they share with these goes too.
    let all: Vec<String> = going.iter().chain(&offline.erasing).cloned().collect();
    let mut doomed = offline.index.doomed(&all);
    doomed.retain(|entry| going.contains(&entry.key));
    let used = offline
      .running
      .as_ref()
      .filter(|running| !running.cancel.is_set())
      .and_then(|running| running.cover.as_ref());
    for entry in &mut doomed {
      if entry.cover.as_ref() == used {
        entry.cover = None;
      }
    }
    offline.erasing.extend(going);
    Some(Effect::OfflineErase(riff_core::paths::tracks_dir(), doomed))
  }

  /// Starts the next save, or arms the timer that will. Nothing to save: nothing at all.
  pub(crate) fn offline_step(&mut self, now: Instant) -> Option<Effect> {
    let offline = &mut self.offline;
    // An erasure under way could take the file the next save writes.
    if offline.running.is_some() || !offline.erasing.is_empty() || offline.stopped.is_some() {
      return None;
    }
    while offline
      .queue
      .front()
      .is_some_and(|(key, _)| offline.index.tracks.contains_key(key))
    {
      offline.queue.pop_front();
    }
    if offline.queue.is_empty() || !self.offline_ready() {
      return None;
    }
    let used = self.offline.index.bytes();
    if used.saturating_add(MIN_AUDIO_BYTES) >= MAX_BYTES {
      return Some(self.offline_stop(Pause::Quota));
    }
    let platform = &self.data.platform;
    let (_, next) = self.offline.queue.front()?;
    let search = next.chosen_video().is_none() && needs_youtube_lookup(next, platform);
    if let Some(at) = self.offline.earliest(search).filter(|at| *at > now) {
      return self.offline_wake(at, now);
    }
    let (key, track) = self.offline.queue.pop_front()?;
    let cover = self.cover_of(&track).filter(|url| is_remote(url));
    let offline = &mut self.offline;
    offline.hold = None;
    offline.ticket += 1;
    let cancel = Cancel::default();
    let job = SaveJob {
      ticket: offline.ticket,
      key: key.clone(),
      track: track.clone(),
      options: ResolveOptions {
        platform: self.data.platform.clone(),
        quality: self.data.audio_quality.clone(),
        // SoundCloud gives its MP3 when the track has one, else HLS segments.
        force_yt_dlp: is_soundcloud(&track, &self.data.platform),
        // A second try does not take the address that just failed.
        fresh: offline.attempts.contains_key(&key),
        offline: self.ui.home.offline,
        saved: None,
        short: false,
      },
      cover: cover.clone(),
      room: MAX_BYTES - used,
      dir: riff_core::paths::tracks_dir(),
      cancel: cancel.clone(),
    };
    offline.running = Some(Running {
      ticket: offline.ticket,
      key,
      loudness_key: loudness::key_of(&track, &self.data.platform),
      track,
      cover: cover.map(|url| cover_name(&url)),
      cancel,
      before: (offline.last_start, offline.last_end),
    });
    offline.last_start = Some((now, search));
    Some(Effect::OfflineSave(Box::new(job)))
  }

  fn offline_stop(&mut self, pause: Pause) -> Effect {
    self.offline.stopped = Some(pause);
    toast_effect_kind(&self.offline_paused_text(pause), ToastKind::Error)
  }

  pub(crate) fn offline_done(
    &mut self,
    ticket: u64,
    result: Result<Done, SaveError>,
    now: Instant,
  ) -> Vec<Effect> {
    let offline = &mut self.offline;
    let Some(running) = offline.running.take_if(|running| running.ticket == ticket) else {
      return Vec::new();
    };
    offline.last_end = Some(now);
    let (key, track) = (running.key, running.track);
    let mut effects = Vec::new();
    match result {
      Ok(done) => {
        if done.local {
          (offline.last_start, offline.last_end) = running.before;
        }
        offline.index.tracks.insert(key.clone(), done.saved);
        offline.index.missed.remove(&key);
        offline.attempts.remove(&key);
        offline.failures_in_row = 0;
        let level = done
          .loudness
          .filter(|lkfs| self.loudness.record(&running.loudness_key, *lkfs));
        if level.is_some() {
          effects.push(self.loudness_write());
        }
        effects.push(self.offline_write());
        if running.cancel.is_set() {
          effects.extend(self.offline_reconcile(now, Erase::Only(vec![key])));
        }
      }
      // Turned off, perhaps on again since.
      Err(SaveError::Cancelled) => {
        effects.extend(self.offline_reconcile(now, Erase::Nothing));
      }
      Err(SaveError::Missed(reason)) => {
        let at = self.clock.ms() as u64;
        offline.index.missed.insert(key, Missed { reason, at });
        offline.failures_in_row = 0;
        effects.push(self.offline_write());
      }
      Err(SaveError::Refused) => {
        offline.queue.push_front((key, track));
        offline.hold = Some((now + REFUSED_HOLD, Pause::Refused));
      }
      Err(SaveError::Network) => {
        let tries = offline.attempts.entry(key.clone()).or_default();
        *tries += 1;
        if *tries < MAX_ATTEMPTS {
          offline.queue.push_back((key, track));
        }
        offline.failures_in_row += 1;
        if offline.failures_in_row >= NETWORK_FAILURES {
          offline.failures_in_row = 0;
          offline.hold = Some((now + NETWORK_HOLD, Pause::Network));
        }
      }
      Err(error @ (SaveError::DiskFull | SaveError::Disk | SaveError::Quota)) => {
        offline.queue.push_front((key, track));
        let pause = match error {
          SaveError::DiskFull => Pause::DiskFull,
          SaveError::Quota => Pause::Quota,
          _ => Pause::Disk,
        };
        effects.push(self.offline_stop(pause));
      }
    }
    effects.extend(self.offline_step(now));
    effects
  }

  fn offline_erased(&mut self, asked: Vec<String>, stuck: &[String], now: Instant) -> Vec<Effect> {
    for key in asked {
      self.offline.erasing.remove(&key);
      if !stuck.contains(&key) {
        self.offline.index.tracks.remove(&key);
      }
    }
    let mut effects = vec![self.offline_write()];
    // What stayed is tried again at the next pass, not at once.
    effects.extend(self.offline_reconcile(now, Erase::Nothing));
    effects
  }

  fn offline_wake(&mut self, at: Instant, now: Instant) -> Option<Effect> {
    let offline = &mut self.offline;
    if offline.wake.is_some_and(|armed| armed > now && armed <= at) {
      return None;
    }
    offline.wake = Some(at);
    offline.wake_generation += 1;
    Some(Effect::OfflineWake(
      offline.wake_generation,
      at.saturating_duration_since(now),
    ))
  }

  /// Write of `offline.json`, off the UI thread.
  fn offline_write(&self) -> Effect {
    let path = path();
    let generation = Store::for_path(&path).generation();
    Effect::OfflineWrite(Box::new(self.offline.index.clone()), path, generation)
  }

  /// "Saving paused: ..." of the header and of the toast.
  #[must_use]
  pub(crate) fn offline_paused_text(&self, pause: Pause) -> String {
    let reason = self.i18n.t(match pause {
      Pause::Refused => "YouTube refuses this connection",
      Pause::Network => "no connection",
      Pause::DiskFull => "the disk is full",
      Pause::Disk => "the disk cannot be written",
      Pause::Quota => "5 GB limit reached",
      Pause::Index => "the offline index cannot be written",
    });
    self
      .i18n
      .t("Saving paused: {reason}")
      .replace("{reason}", &reason)
  }
}

impl From<ResolveError> for SaveError {
  fn from(error: ResolveError) -> Self {
    match error {
      ResolveError::NotFound => Self::Missed(Reason::NotFound),
      ResolveError::SignedIn => Self::Missed(Reason::SignedIn),
      ResolveError::Gone => Self::Missed(Reason::Gone),
      ResolveError::Refused => Self::Refused,
      ResolveError::Failed(message) => {
        tracing::warn!(
          reason = %riff_core::logging::redact_urls(&message),
          "offline: track not resolved"
        );
        Self::Network
      }
    }
  }
}

pub(crate) fn is_remote(url: &str) -> bool {
  url.starts_with("https://") || url.starts_with("http://")
}

/// Bytes of the cover of `url` kept with the saved tracks.
pub async fn stored_cover(url: &str) -> Option<Vec<u8>> {
  if !is_remote(url) {
    return None;
  }
  let path = covers_dir(&riff_core::paths::tracks_dir()).join(cover_name(url));
  tokio::task::spawn_blocking(move || images::read_capped(&path, MAX_COVER_BYTES).ok())
    .await
    .ok()?
}

/// The cover of a saved track. A failure is not one of the track.
async fn save_cover(backend: &Arc<Backend>, url: &str, tracks: &Path) -> Option<String> {
  let name = cover_name(url);
  let path = covers_dir(tracks).join(&name);
  if path.is_file() {
    return Some(name);
  }
  let bytes = tokio::time::timeout(COVER_TIMEOUT, images::fetch_bytes(backend, url))
    .await
    .ok()?
    .ok()?;
  // A page kept here would hide the real cover for ever.
  if bytes.len() as u64 > MAX_COVER_BYTES || image::guess_format(&bytes).is_err() {
    return None;
  }
  tokio::task::spawn_blocking(move || riff_core::persist::write_atomic(&path, &bytes).ok())
    .await
    .ok()??;
  Some(name)
}

/// The initialization header, then every segment: end to end, they are one fragmented MP4 file.
struct JoinedSegments {
  fetcher: Arc<dyn SegmentFetcher>,
  current: Box<dyn io::Read + Send>,
  next: usize,
  count: usize,
}

impl JoinedSegments {
  fn new(segments: &Segmented) -> Self {
    Self {
      fetcher: Arc::clone(&segments.fetcher),
      current: Box::new(io::Cursor::new(segments.init.to_vec())),
      next: 0,
      count: segments.starts.len(),
    }
  }
}

impl io::Read for JoinedSegments {
  fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
    loop {
      let read = self.current.read(buffer)?;
      if read > 0 || buffer.is_empty() || self.next == self.count {
        return Ok(read);
      }
      self.current = self.fetcher.fetch(self.next)?;
      self.next += 1;
    }
  }
}

async fn save_job(backend: Arc<Backend>, job: SaveJob) -> Result<Done, SaveError> {
  // The chosen video alone: falling back to the song itself would keep the wrong audio for good.
  let lookup = chosen_lookup(&job.track).map_or_else(
    || job.track.clone(),
    |mut chosen| {
      chosen.set_chosen_video(None);
      chosen
    },
  );
  let searched = needs_youtube_lookup(&lookup, &job.options.platform);
  let resolution = resolve_source(Arc::clone(&backend), lookup, job.options.clone());
  let playable = tokio::time::timeout(RESOLVE_TIMEOUT, resolution)
    .await
    .map_err(|_| SaveError::Network)??;
  let local = !searched && matches!(playable.source, Source::File(_));
  let (source, stem) = (playable.source, stem_of(&job.key));
  let (dir, ticket, room, cancel) = (job.dir.clone(), job.ticket, job.room, job.cancel.clone());
  let written = tokio::task::spawn_blocking(move || {
    if cancel.is_set() {
      return Err(SaveError::Cancelled);
    }
    match source {
      Source::File(path) => {
        if let Some(saved) = adopt(&path, &dir, &stem) {
          return Ok((saved, false));
        }
        let mut file = fs::File::open(&path).map_err(|_| SaveError::Network)?;
        let len = file.metadata().ok().map(|meta| meta.len());
        save_file(&mut file, &dir, &stem, ticket, len, room, &cancel.0).map(|saved| (saved, true))
      }
      Source::Http(fetcher) => {
        let mut reader = fetcher.fetch(0, None).map_err(|_| SaveError::Network)?;
        let len = fetcher.len();
        save_file(&mut reader, &dir, &stem, ticket, len, room, &cancel.0).map(|saved| (saved, true))
      }
      Source::Segmented(segments) => {
        let mut reader = JoinedSegments::new(&segments);
        save_file(&mut reader, &dir, &stem, ticket, None, room, &cancel.0)
          .map(|saved| (saved, true))
      }
      // Memory: there is no file to keep.
      _ => Err(SaveError::Missed(Reason::Stream)),
    }
  })
  .await
  .unwrap_or(Err(SaveError::Network));
  let mut written = written;
  if let (Ok((saved, _)), Some(url)) = (&mut written, &job.cover) {
    saved.cover = save_cover(&backend, url, &job.dir).await;
  }
  // The data folder moved meanwhile: the job wrote in the old one, or failed for that.
  if job.dir != riff_core::paths::tracks_dir() {
    if let Ok((saved, true)) = written {
      let _ = fs::remove_file(job.dir.join(saved.file));
    }
    return Err(SaveError::Cancelled);
  }
  let (saved, _) = written?;
  Ok(Done {
    saved,
    loudness: playable.loudness,
    local,
  })
}

async fn run_save(backend: Arc<Backend>, job: SaveJob) -> Result<Done, SaveError> {
  let cancel = job.cancel.clone();
  tokio::time::timeout(JOB_TIMEOUT, save_job(backend, job))
    .await
    .unwrap_or_else(|_| {
      cancel.set();
      Err(SaveError::Network)
    })
}

fn after(delay: Duration, message: OfflineMessage) -> Task<Message> {
  Task::future(async move {
    tokio::time::sleep(delay).await;
    Message::Offline(message)
  })
}

/// Launch check of the files, off the UI thread.
pub(crate) fn check(index: Index) -> Task<Message> {
  Task::future(async move {
    tokio::time::sleep(CHECK_DELAY).await;
    let tracks = riff_core::paths::tracks_dir();
    let lost = tokio::task::spawn_blocking(move || check_files(&tracks, &index))
      .await
      .unwrap_or_default();
    Message::Offline(OfflineMessage::Checked(lost))
  })
}

/// The effects of this module.
pub(crate) fn run(effect: Effect, backend: &Arc<Backend>) -> Task<Message> {
  match effect {
    Effect::OfflineSave(job) => {
      let backend = Arc::clone(backend);
      Task::future(async move {
        let ticket = job.ticket;
        let result = run_save(backend, *job).await;
        Message::Offline(OfflineMessage::Done(ticket, result))
      })
    }
    Effect::OfflineWake(generation, delay) => after(delay, OfflineMessage::Wake(generation)),
    Effect::OfflineSettleLater(generation) => {
      after(SETTLE_DELAY, OfflineMessage::SettleDue(generation))
    }
    Effect::OfflineErase(tracks, doomed) => Task::future(async move {
      let asked: Vec<String> = doomed.iter().map(|entry| entry.key.clone()).collect();
      let stuck = tokio::task::spawn_blocking(move || erase_files(&tracks, &doomed))
        .await
        .unwrap_or_else(|_| asked.clone());
      Message::Offline(OfflineMessage::Erased(asked, stuck))
    }),
    Effect::OfflineWrite(index, path, generation) => {
      Task::future(tokio::task::spawn_blocking(move || {
        if let Err(err) = Store::for_path(&path).write(generation, &index.to_json()) {
          tracing::warn!(error = %err, "writing offline.json");
        }
      }))
      .discard()
    }
    _ => Task::none(),
  }
}

#[cfg(test)]
#[path = "offline_tests.rs"]
mod tests;
