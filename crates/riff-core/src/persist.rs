//! Atomic, tolerant persistence of JSON files.
//!
//! A file that cannot be read (antivirus lock, offline OneDrive) is never overwritten. A file that is readable
//! but invalid is set aside under a unique name before a new one is written. Writes go through a temporary file
//! in the same folder, flushed to disk, then renamed over the target.

use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, RwLock};
use std::time::Duration;

/// Version written at the root of the native files (`user-data.json`, `native-settings.json`).
/// 2: one identity for a YouTube video on `youtube` and `ytmusic` (riff-app `migrate`).
pub const CURRENT_VERSION: u64 = 2;

/// Largest JSON file loaded in memory.
pub const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// Pauses before each new attempt to rename a file held by another program.
const RENAME_RETRY_MS: [u64; 3] = [20, 50, 100];
/// Pauses before each new read attempt (3 attempts in total).
const READ_RETRY_MS: [u64; 2] = [20, 50];
/// Number of `.corrupt-` files kept per file.
const KEEP_ASIDE: usize = 5;
/// Bound of the `-1`, `-2`... suffixes searched for a free name.
const MAX_SUFFIX: u32 = 1000;

/// Shared by the replacements in progress. Windows can answer "not found" for the target of a rename for a few
/// milliseconds: a file is missing only if it is still so while this is held alone.
static REPLACING: RwLock<()> = RwLock::new(());

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
  mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn sibling_name(path: &Path, suffix: &str) -> io::Result<PathBuf> {
  let name = path
    .file_name()
    .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))?;
  let mut full: OsString = name.to_os_string();
  full.push(suffix);
  Ok(path.with_file_name(full))
}

/// Whether another program holds the file. Windows answers "access denied" for the target, but a sharing (32) or
/// lock (33) violation for the source, and `io::ErrorKind` names neither.
fn is_held(err: &io::Error) -> bool {
  err.kind() == io::ErrorKind::PermissionDenied
    || (cfg!(windows) && matches!(err.raw_os_error(), Some(32 | 33)))
}

/// Renames, waiting a moment for a file held by another program (antivirus on Windows).
///
/// # Errors
/// The rename failed.
pub fn rename_retry(from: &Path, to: &Path) -> io::Result<()> {
  let mut delays = RENAME_RETRY_MS.iter();
  loop {
    match fs::rename(from, to) {
      Err(err) if is_held(&err) => match delays.next() {
        Some(ms) => std::thread::sleep(Duration::from_millis(*ms)),
        None => return Err(err),
      },
      other => return other,
    }
  }
}

/// Levels of arrays and objects accepted in a written file: `serde_json` refuses to read 128.
const MAX_NESTING: usize = 120;

/// Deepest level of arrays and objects of a JSON text.
fn nesting(json: &[u8]) -> usize {
  let (mut depth, mut deepest) = (0_usize, 0);
  let (mut in_text, mut escaped) = (false, false);
  for byte in json {
    match byte {
      _ if escaped => escaped = false,
      b'\\' if in_text => escaped = true,
      b'"' => in_text = !in_text,
      _ if in_text => {}
      b'[' | b'{' => {
        depth += 1;
        deepest = deepest.max(depth);
      }
      b']' | b'}' => depth = depth.saturating_sub(1),
      _ => {}
    }
  }
  deepest
}

/// [`write_atomic`] of a file that the next launch can read again: a good file is never replaced by one that would be
/// set aside as invalid.
fn write_readable(path: &Path, bytes: &[u8]) -> io::Result<()> {
  if nesting(bytes) > MAX_NESTING {
    return Err(io::Error::new(
      io::ErrorKind::InvalidData,
      format!("{} not written: nested too deep", path.display()),
    ));
  }
  write_atomic(path, bytes)
}

fn write_tmp(tmp: &Path, bytes: &[u8]) -> io::Result<()> {
  let mut file = fs::File::create(tmp)?;
  file.write_all(bytes)?;
  file.sync_all()?;
  drop(file);
  Ok(())
}

/// Writes `bytes` to `path`: either the old file or the new one is complete on disk, never a mix.
/// The temporary file is removed on any failure. No copy fallback: a copy is not atomic.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
  static SEQ: AtomicU64 = AtomicU64::new(0);
  let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
  if let Some(parent) = parent {
    fs::create_dir_all(parent)?;
  }
  let tmp = sibling_name(
    path,
    &format!(
      ".{}.{}.tmp",
      std::process::id(),
      SEQ.fetch_add(1, Ordering::Relaxed)
    ),
  )?;
  let result = write_tmp(&tmp, bytes).and_then(|()| {
    let _replacing = REPLACING.read().unwrap_or_else(|e| e.into_inner());
    rename_retry(&tmp, path)
  });
  if result.is_err() {
    let _ = fs::remove_file(&tmp);
    return result;
  }
  #[cfg(unix)]
  if let Some(parent) = parent
    && let Ok(dir) = fs::File::open(parent)
  {
    let _ = dir.sync_all();
  }
  result
}

/// Outcome of [`read`].
#[derive(Debug)]
pub enum Read {
  Missing,
  Bytes(Vec<u8>),
  /// Lock, access denied, network: still failing after 3 attempts.
  Unreadable(io::Error),
  TooBig,
}

fn read_once(path: &Path, max_bytes: u64) -> io::Result<Read> {
  let meta = match fs::metadata(path) {
    Ok(meta) => meta,
    Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Read::Missing),
    Err(err) => return Err(err),
  };
  if meta.len() > max_bytes {
    return Ok(Read::TooBig);
  }
  let file = match fs::File::open(path) {
    Ok(file) => file,
    Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Read::Missing),
    Err(err) => return Err(err),
  };
  let mut buf = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
  file
    .take(max_bytes.saturating_add(1))
    .read_to_end(&mut buf)?;
  if u64::try_from(buf.len()).unwrap_or(u64::MAX) > max_bytes {
    return Ok(Read::TooBig);
  }
  Ok(Read::Bytes(buf))
}

/// Reads at most `max_bytes` bytes. The size is checked before reading.
pub fn read(path: &Path, max_bytes: u64) -> Read {
  let mut delays = READ_RETRY_MS.iter();
  loop {
    let outcome = match read_once(path, max_bytes) {
      Ok(Read::Missing) => {
        let _alone = REPLACING.write().unwrap_or_else(|e| e.into_inner());
        read_once(path, max_bytes)
      }
      other => other,
    };
    match outcome {
      Ok(outcome) => return outcome,
      Err(err) => match delays.next() {
        Some(ms) => std::thread::sleep(Duration::from_millis(*ms)),
        None => return Read::Unreadable(err),
      },
    }
  }
}

/// Parses a JSON object. A UTF-8 BOM is dropped. Not UTF-8, invalid JSON or a root that is not an object: `None`.
#[must_use]
pub fn parse_object(bytes: &[u8]) -> Option<Map<String, Value>> {
  parse_json(bytes)
}

/// Parses any JSON root into `T`. A UTF-8 BOM is dropped. Not UTF-8 or invalid JSON: `None`.
#[must_use]
pub fn parse_json<T: DeserializeOwned>(bytes: &[u8]) -> Option<T> {
  let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
  serde_json::from_slice(bytes).ok()
}

/// `(ms, n)` of a `<name>.corrupt-<ms>[-<n>]` file name, from the part after `<name>.corrupt-`.
fn aside_rank(rest: &str) -> Option<(u64, u32)> {
  match rest.split_once('-') {
    Some((ms, n)) => Some((ms.parse().ok()?, n.parse().ok()?)),
    None => Some((rest.parse().ok()?, 0)),
  }
}

fn prune_aside(path: &Path) {
  keep_aside(path, KEEP_ASIDE);
}

/// Removes every damaged copy of `path` set aside: what it held is to be forgotten.
pub fn forget_aside(path: &Path) {
  keep_aside(path, 0);
}

fn keep_aside(path: &Path, kept: usize) {
  let (Some(parent), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str()))
  else {
    return;
  };
  let prefix = format!("{name}.corrupt-");
  let Ok(entries) = fs::read_dir(parent) else {
    return;
  };
  let mut found: Vec<((u64, u32), PathBuf)> = entries
    .filter_map(Result::ok)
    .filter_map(|entry| {
      let file_name = entry.file_name();
      let rank = aside_rank(file_name.to_str()?.strip_prefix(&prefix)?)?;
      Some((rank, entry.path()))
    })
    .collect();
  found.sort();
  let excess = found.len().saturating_sub(kept);
  for (_, old) in found.into_iter().take(excess) {
    let _ = fs::remove_file(old);
  }
}

fn free_aside_name(path: &Path, now_ms: u64) -> io::Result<PathBuf> {
  let base = sibling_name(path, &format!(".corrupt-{now_ms}"))?;
  if !base.exists() {
    return Ok(base);
  }
  for n in 1..=MAX_SUFFIX {
    let candidate = sibling_name(path, &format!(".corrupt-{now_ms}-{n}"))?;
    if !candidate.exists() {
      return Ok(candidate);
    }
  }
  Err(io::Error::new(
    io::ErrorKind::AlreadyExists,
    "no free .corrupt name",
  ))
}

/// Renames `path` to `<name>.corrupt-<ms>` (suffix `-1`, `-2` on collision). Keeps the 5 most recent.
pub fn set_aside(path: &Path, now_ms: u64) -> io::Result<PathBuf> {
  let dest = free_aside_name(path, now_ms)?;
  rename_retry(path, &dest)?;
  prune_aside(path);
  Ok(dest)
}

/// Copies `path` to `<name>.corrupt-<ms>`; the original stays in place.
pub fn keep_copy(path: &Path, now_ms: u64) -> io::Result<PathBuf> {
  let dest = free_aside_name(path, now_ms)?;
  let mut src = fs::File::open(path)?;
  let mut out = fs::OpenOptions::new()
    .write(true)
    .create_new(true)
    .open(&dest)?;
  let copied = io::copy(&mut src, &mut out).and_then(|_| out.sync_all());
  drop(out);
  if let Err(err) = copied {
    let _ = fs::remove_file(&dest);
    return Err(err);
  }
  prune_aside(path);
  Ok(dest)
}

/// Strict parse first. On failure each key is tried alone, the failing ones are dropped and their names returned.
/// `T` must tolerate missing keys (`#[serde(default)]`). If the remaining keys still fail, `T::default()`
/// is returned and every key is reported.
pub fn lenient<T: DeserializeOwned + Default>(map: Map<String, Value>) -> (T, Vec<String>) {
  if let Ok(value) = serde_json::from_value::<T>(Value::Object(map.clone())) {
    return (value, Vec::new());
  }
  let mut kept = Map::new();
  let mut dropped = Vec::new();
  for (key, value) in map {
    let mut single = Map::new();
    single.insert(key.clone(), value.clone());
    if serde_json::from_value::<T>(Value::Object(single)).is_ok() {
      kept.insert(key, value);
    } else {
      dropped.push(key);
    }
  }
  match serde_json::from_value::<T>(Value::Object(kept.clone())) {
    Ok(value) => (value, dropped),
    Err(_) => {
      dropped.extend(kept.keys().cloned());
      (T::default(), dropped)
    }
  }
}

/// Outcome of [`Store::load_object`] and [`Store::load_with`].
#[derive(Debug)]
pub enum Loaded<T = Map<String, Value>> {
  /// No file: writable.
  Missing,
  Ok(T),
  /// Unusable file (invalid or too big) moved to this path: writable.
  SetAside(PathBuf),
  /// Unreadable, or impossible to set aside: the file is never overwritten for the rest of the session.
  Locked,
}

/// Outcome of [`Store::write`].
#[derive(Debug, PartialEq, Eq)]
pub enum Written {
  Written,
  Skipped,
}

struct State {
  written_gen: u64,
  /// The file was unreadable or could not be set aside. Lifted by a later successful read.
  read_locked: bool,
  /// Writes refused by [`Store::lock_writes`]: never lifted.
  hard_locked: bool,
  sealed: bool,
}

impl State {
  const fn writable(&self) -> bool {
    !self.read_locked && !self.hard_locked
  }
}

/// Write guard of one file: ordered generations, locked and closing states.
pub struct Store {
  path: PathBuf,
  next_gen: AtomicU64,
  state: Mutex<State>,
}

impl Store {
  /// The store of `path`, shared by all callers of the process.
  #[must_use]
  pub fn for_path(path: &Path) -> Arc<Self> {
    static REGISTRY: OnceLock<Mutex<HashMap<PathBuf, Arc<Store>>>> = OnceLock::new();
    let mut registry = lock(REGISTRY.get_or_init(|| Mutex::new(HashMap::new())));
    Arc::clone(registry.entry(path.to_path_buf()).or_insert_with(|| {
      Arc::new(Self {
        path: path.to_path_buf(),
        next_gen: AtomicU64::new(0),
        state: Mutex::new(State {
          written_gen: 0,
          read_locked: false,
          hard_locked: false,
          sealed: false,
        }),
      })
    }))
  }

  /// Reads the file as a JSON object. An invalid or oversized file is set aside.
  /// `Locked` lasts until a later read succeeds, except after [`Self::lock_writes`].
  pub fn load_object(&self, now_ms: u64) -> Loaded {
    self.load_with(now_ms, parse_object)
  }

  /// Like [`Self::load_object`] for any root: `parse` returns `None` for an unusable content.
  pub fn load_with<T>(&self, now_ms: u64, parse: impl FnOnce(&[u8]) -> Option<T>) -> Loaded<T> {
    let mut state = lock(&self.state);
    if state.hard_locked {
      return Loaded::Locked;
    }
    match read(&self.path, MAX_FILE_BYTES) {
      Read::Missing => {
        state.read_locked = false;
        return Loaded::Missing;
      }
      Read::Unreadable(err) => {
        tracing::warn!(path = %self.path.display(), error = %err, "file unreadable, left untouched");
        state.read_locked = true;
        return Loaded::Locked;
      }
      Read::TooBig => {}
      Read::Bytes(bytes) => {
        if let Some(value) = parse(&bytes) {
          state.read_locked = false;
          return Loaded::Ok(value);
        }
      }
    }
    match set_aside(&self.path, now_ms) {
      Ok(dest) => {
        tracing::warn!(path = %self.path.display(), aside = %dest.display(), "invalid file set aside");
        state.read_locked = false;
        Loaded::SetAside(dest)
      }
      Err(err) => {
        tracing::warn!(path = %self.path.display(), error = %err, "invalid file could not be set aside");
        state.read_locked = true;
        Loaded::Locked
      }
    }
  }

  /// Refuses every later write and load of this store for the rest of the session. Never lifted.
  pub fn lock_writes(&self) {
    lock(&self.state).hard_locked = true;
  }

  /// No write reaches the file: unreadable at the last read, or [`Self::lock_writes`].
  pub fn is_locked(&self) -> bool {
    !lock(&self.state).writable()
  }

  /// A new generation, to take when the snapshot is made.
  pub fn generation(&self) -> u64 {
    self.next_gen.fetch_add(1, Ordering::SeqCst) + 1
  }

  /// Writes `bytes` unless the store is locked, closed, or a newer generation is already on disk.
  pub fn write(&self, generation: u64, bytes: &[u8]) -> io::Result<Written> {
    let mut state = lock(&self.state);
    if !state.writable() || state.sealed || generation <= state.written_gen {
      return Ok(Written::Skipped);
    }
    write_readable(&self.path, bytes)?;
    state.written_gen = generation;
    Ok(Written::Written)
  }

  /// Closing write: takes a new generation, writes, then refuses every later write.
  pub fn write_final(&self, bytes: &[u8]) -> io::Result<Written> {
    let mut state = lock(&self.state);
    if !state.writable() || state.sealed {
      return Ok(Written::Skipped);
    }
    let generation = self.generation();
    let result = write_readable(&self.path, bytes);
    state.sealed = true;
    if result.is_ok() {
      state.written_gen = generation;
    }
    result.map(|()| Written::Written)
  }
}

static UPDATE_LOCK: Mutex<()> = Mutex::new(());

/// Read-modify-write of a JSON file under a process-wide lock, for any root type. The file is read again before
/// each write. An invalid file is set aside before the write; an unreadable one (lock, offline sync) is never
/// overwritten and the update is refused.
pub fn update_with<T: Default + serde::Serialize>(
  path: &Path,
  parse: impl FnOnce(&[u8]) -> Option<T>,
  f: impl FnOnce(&mut T),
) -> io::Result<()> {
  let _guard = lock(&UPDATE_LOCK);
  let store = Store::for_path(path);
  let mut value = match store.load_with(crate::util::now_millis(), parse) {
    Loaded::Missing | Loaded::SetAside(_) => T::default(),
    Loaded::Ok(value) => value,
    Loaded::Locked => {
      return Err(io::Error::other(format!(
        "{} is unreadable and was left untouched",
        path.display()
      )));
    }
  };
  f(&mut value);
  let text = serde_json::to_string_pretty(&value).map_err(io::Error::other)?;
  let generation = store.generation();
  store.write(generation, text.as_bytes()).map(|_| ())
}

/// [`update_with`] for a file whose root is a JSON object.
pub fn update_object(path: &Path, f: impl FnOnce(&mut Map<String, Value>)) -> io::Result<()> {
  update_with(path, parse_object, f)
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::test_temp::TempDir;

  /// `serde_json` stops at 128 levels: the file would be written, then set aside as invalid at the next launch.
  #[test]
  fn a_content_too_nested_to_be_read_again_is_not_written() {
    let dir = dir("nested");
    let path = dir.join("data.json");
    let store = Store::for_path(&path);
    let nested = |levels: usize| format!("{}{}", "[".repeat(levels), "]".repeat(levels));
    let fine = format!(r#"{{"a":{},"b":"{}\"[["}}"#, nested(100), "[".repeat(500));
    store
      .write(store.generation(), fine.as_bytes())
      .expect("brackets in a text do not count");
    assert!(parse_object(fine.as_bytes()).is_some());
    let deep = format!(r#"{{"a":{}}}"#, nested(130));
    assert!(parse_object(deep.as_bytes()).is_none());
    assert!(store.write(store.generation(), deep.as_bytes()).is_err());
    assert!(store.write_final(deep.as_bytes()).is_err());
    assert_eq!(fs::read(&path).unwrap(), fine.as_bytes());
  }

  /// Folder with a space and non ASCII characters, like a profile on an unknown PC.
  fn dir(tag: &str) -> TempDir {
    TempDir::new(&format!("persist {tag} é ü"))
  }

  fn aside_files(dir: &Path, name: &str) -> Vec<String> {
    let prefix = format!("{name}.corrupt-");
    let mut names: Vec<String> = fs::read_dir(dir)
      .unwrap()
      .filter_map(Result::ok)
      .filter_map(|e| e.file_name().into_string().ok())
      .filter(|n| n.starts_with(&prefix))
      .collect();
    names.sort();
    names
  }

  fn tmp_files(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
      .unwrap()
      .filter_map(Result::ok)
      .filter_map(|e| e.file_name().into_string().ok())
      .filter(|n| n.ends_with(".tmp"))
      .collect()
  }

  #[test]
  fn hostile_content_is_set_aside_with_its_original_bytes_and_a_new_file_is_written() {
    let hostile: [&[u8]; 4] = [b"{\"a\":", b"\xFF\xFE{\"a\":1}", b"[1,2]", b"null"];
    for (i, original) in hostile.iter().enumerate() {
      let tmp = dir("hostile");
      let path = tmp.join("data é.json");
      fs::write(&path, original).unwrap();
      let store = Store::for_path(&path);
      let Loaded::SetAside(aside) = store.load_object(1000 + i as u64) else {
        panic!("case {i}: expected SetAside");
      };
      assert_eq!(fs::read(&aside).unwrap(), *original, "case {i}");
      assert!(!path.exists(), "case {i}");
      let generation = store.generation();
      assert_eq!(
        store.write(generation, b"{\"new\":true}").unwrap(),
        Written::Written
      );
      assert_eq!(fs::read(&path).unwrap(), b"{\"new\":true}");
    }
  }

  #[test]
  fn utf8_bom_is_read_normally_and_nothing_is_set_aside() {
    let tmp = dir("bom");
    let path = tmp.join("data.json");
    fs::write(&path, b"\xEF\xBB\xBF{\"a\":1}").unwrap();
    let Loaded::Ok(map) = Store::for_path(&path).load_object(1) else {
      panic!("expected Ok");
    };
    assert_eq!(map["a"], 1);
    assert!(aside_files(&tmp, "data.json").is_empty());
  }

  #[test]
  fn missing_file_is_writable() {
    let tmp = dir("missing");
    let store = Store::for_path(&tmp.join("sub").join("x.json"));
    assert!(matches!(store.load_object(1), Loaded::Missing));
    let generation = store.generation();
    assert_eq!(store.write(generation, b"{}").unwrap(), Written::Written);
  }

  #[cfg(windows)]
  #[test]
  fn exclusively_opened_file_is_locked_and_never_written() {
    use std::os::windows::fs::OpenOptionsExt;
    let tmp = dir("locked");
    let path = tmp.join("data.json");
    fs::write(&path, b"{\"keep\":1}").unwrap();
    let held = fs::OpenOptions::new()
      .read(true)
      .share_mode(0)
      .open(&path)
      .unwrap();
    let store = Store::for_path(&path);
    assert!(matches!(store.load_object(1), Loaded::Locked));
    assert!(store.is_locked());
    let generation = store.generation();
    assert_eq!(store.write(generation, b"{}").unwrap(), Written::Skipped);
    drop(held);
    assert_eq!(fs::read(&path).unwrap(), b"{\"keep\":1}");
    assert!(aside_files(&tmp, "data.json").is_empty());
    assert!(matches!(store.load_object(2), Loaded::Ok(_)));
    assert!(!store.is_locked(), "lifted by a successful read");
  }

  #[cfg(windows)]
  #[test]
  fn invalid_file_that_cannot_be_set_aside_is_locked() {
    use std::os::windows::fs::OpenOptionsExt;
    let tmp = dir("noaside");
    let path = tmp.join("data.json");
    fs::write(&path, b"not json").unwrap();
    // Readable but without FILE_SHARE_DELETE: the rename fails.
    let held = fs::OpenOptions::new()
      .read(true)
      .share_mode(1)
      .open(&path)
      .unwrap();
    let store = Store::for_path(&path);
    assert!(matches!(store.load_object(1), Loaded::Locked));
    let generation = store.generation();
    assert_eq!(store.write(generation, b"{}").unwrap(), Written::Skipped);
    drop(held);
    assert_eq!(fs::read(&path).unwrap(), b"not json");
  }

  #[test]
  fn oversized_file_is_too_big_and_not_loaded() {
    let tmp = dir("big");
    let path = tmp.join("big.json");
    let file = fs::File::create(&path).unwrap();
    file.set_len(10_000).unwrap();
    drop(file);
    assert!(matches!(read(&path, 100), Read::TooBig));
    assert!(matches!(read(&path, 10_000), Read::Bytes(b) if b.len() == 10_000));
    // The loader applies `MAX_FILE_BYTES`: sparse file one byte above.
    let huge = tmp.join("huge.json");
    let file = fs::File::create(&huge).unwrap();
    file.set_len(MAX_FILE_BYTES + 1).unwrap();
    drop(file);
    assert!(matches!(
      Store::for_path(&huge).load_object(5),
      Loaded::SetAside(_)
    ));
    assert!(!huge.exists());
  }

  #[test]
  fn older_generation_never_replaces_a_newer_one_and_final_write_closes_the_store() {
    let tmp = dir("gens");
    let path = tmp.join("data.json");
    let store = Store::for_path(&path);
    let first = store.generation();
    let second = store.generation();
    assert_eq!(store.write(second, b"2").unwrap(), Written::Written);
    assert_eq!(store.write(first, b"1").unwrap(), Written::Skipped);
    assert_eq!(fs::read(&path).unwrap(), b"2");
    assert_eq!(store.write_final(b"final").unwrap(), Written::Written);
    let later = store.generation();
    assert_eq!(store.write(later, b"late").unwrap(), Written::Skipped);
    assert_eq!(store.write_final(b"again").unwrap(), Written::Skipped);
    assert_eq!(fs::read(&path).unwrap(), b"final");
  }

  #[test]
  fn concurrent_writers_leave_no_tmp_file_and_the_file_is_always_readable() {
    let tmp = dir("threads");
    let path = Arc::new(tmp.join("shared é.json"));
    write_atomic(&path, b"{\"n\":0}").unwrap();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reader = {
      let (path, stop) = (Arc::clone(&path), Arc::clone(&stop));
      std::thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
          match read(&path, 1024) {
            Read::Bytes(bytes) => assert!(parse_object(&bytes).is_some()),
            other => panic!("unexpected read outcome: {other:?}"),
          }
        }
      })
    };
    let writers: Vec<_> = (0..16)
      .map(|t| {
        let path = Arc::clone(&path);
        std::thread::spawn(move || {
          for i in 0..10 {
            let body = format!("{{\"t\":{t},\"i\":{i}}}");
            write_atomic(&path, body.as_bytes()).unwrap();
          }
        })
      })
      .collect();
    for writer in writers {
      writer.join().unwrap();
    }
    stop.store(true, Ordering::Relaxed);
    reader.join().unwrap();
    assert!(tmp_files(&tmp).is_empty());
    assert!(parse_object(&fs::read(&*path).unwrap()).is_some());
  }

  #[test]
  fn a_file_being_replaced_is_not_missing() {
    let tmp = dir("replaced");
    let path = tmp.join("data.json");
    let replacing = REPLACING.read().unwrap();
    let reader = {
      let path = path.clone();
      std::thread::spawn(move || read(&path, 1024))
    };
    std::thread::sleep(Duration::from_millis(60));
    fs::write(&path, b"{}").unwrap();
    drop(replacing);
    let outcome = reader.join().unwrap();
    assert!(
      matches!(&outcome, Read::Bytes(bytes) if bytes == b"{}"),
      "{outcome:?}"
    );
  }

  /// An antivirus or a backup reads the file without sharing its removal: held at the source, Windows answers 32,
  /// which is not `PermissionDenied`.
  #[cfg(windows)]
  #[test]
  fn a_file_held_for_a_moment_is_renamed_once_released() {
    use std::os::windows::fs::OpenOptionsExt;
    let tmp = dir("held");
    let (from, to) = (tmp.join("new.tmp"), tmp.join("data.json"));
    for held in [&from, &to] {
      fs::write(&from, b"new").unwrap();
      fs::write(&to, b"old").unwrap();
      let guard = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(held)
        .unwrap();
      let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(60));
        drop(guard);
      });
      rename_retry(&from, &to).unwrap();
      release.join().unwrap();
      assert_eq!(fs::read(&to).unwrap(), b"new");
    }
  }

  #[test]
  fn failed_rename_removes_the_tmp_file_and_returns_the_error() {
    let tmp = dir("rename");
    let target = tmp.join("target é");
    fs::create_dir(&target).unwrap();
    assert!(write_atomic(&target, b"{}").is_err());
    assert!(tmp_files(&tmp).is_empty());
    assert!(target.is_dir());
  }

  #[test]
  fn only_the_five_most_recent_aside_files_are_kept_and_same_ms_gets_a_suffix() {
    let tmp = dir("aside");
    let path = tmp.join("data.json");
    for ms in 1..=7u64 {
      fs::write(&path, format!("bad {ms}")).unwrap();
      set_aside(&path, ms).unwrap();
    }
    let kept = aside_files(&tmp, "data.json");
    assert_eq!(kept.len(), 5);
    assert!(!kept.contains(&"data.json.corrupt-1".to_string()));
    assert!(!kept.contains(&"data.json.corrupt-2".to_string()));
    assert!(kept.contains(&"data.json.corrupt-7".to_string()));

    let same = tmp.join("same.json");
    fs::write(&same, "a").unwrap();
    let first = set_aside(&same, 100).unwrap();
    fs::write(&same, "b").unwrap();
    let second = set_aside(&same, 100).unwrap();
    assert!(first.ends_with("same.json.corrupt-100"));
    assert!(second.ends_with("same.json.corrupt-100-1"));
    assert_eq!(fs::read(&first).unwrap(), b"a");
    assert_eq!(fs::read(&second).unwrap(), b"b");
  }

  #[test]
  fn keep_copy_leaves_the_original_in_place() {
    let tmp = dir("copy");
    let path = tmp.join("data.json");
    fs::write(&path, b"{\"a\":1}").unwrap();
    let copy = keep_copy(&path, 9).unwrap();
    assert_eq!(fs::read(&copy).unwrap(), b"{\"a\":1}");
    assert_eq!(fs::read(&path).unwrap(), b"{\"a\":1}");
  }

  #[test]
  fn lenient_drops_only_the_invalid_keys() {
    #[derive(serde::Deserialize, Default, Debug)]
    #[serde(default)]
    struct Sample {
      volume: f32,
      names: Vec<String>,
    }
    let map = parse_object(br#"{"volume":"0.8","names":["a"],"other":1}"#).unwrap();
    let (sample, dropped) = lenient::<Sample>(map);
    assert_eq!(dropped, vec!["volume".to_string()]);
    assert_eq!(sample.names, vec!["a".to_string()]);
    assert!(sample.volume.abs() < f32::EPSILON);
  }

  #[test]
  fn lock_writes_refuses_writes_and_is_never_lifted_by_a_readable_file() {
    let tmp = dir("hardlock");
    let path = tmp.join("data.json");
    fs::write(&path, b"{\"keep\":1}").unwrap();
    let store = Store::for_path(&path);
    assert!(matches!(store.load_object(1), Loaded::Ok(_)));
    store.lock_writes();
    assert!(matches!(store.load_object(2), Loaded::Locked));
    let generation = store.generation();
    assert_eq!(store.write(generation, b"{}").unwrap(), Written::Skipped);
    assert_eq!(store.write_final(b"{}").unwrap(), Written::Skipped);
    assert_eq!(fs::read(&path).unwrap(), b"{\"keep\":1}");
  }

  #[cfg(windows)]
  #[test]
  fn a_released_lock_is_lifted_by_the_next_read() {
    use std::os::windows::fs::OpenOptionsExt;
    let tmp = dir("released");
    let path = tmp.join("data.json");
    fs::write(&path, b"{\"keep\":1}").unwrap();
    let store = Store::for_path(&path);
    let held = fs::OpenOptions::new()
      .read(true)
      .share_mode(0)
      .open(&path)
      .unwrap();
    assert!(matches!(store.load_object(1), Loaded::Locked));
    drop(held);
    assert!(matches!(store.load_object(2), Loaded::Ok(_)));
    let generation = store.generation();
    assert_eq!(store.write(generation, b"{}").unwrap(), Written::Written);
  }

  #[cfg(windows)]
  #[test]
  fn update_object_is_refused_while_locked_then_succeeds_without_losing_keys() {
    use std::os::windows::fs::OpenOptionsExt;
    let tmp = dir("update");
    let path = tmp.join("config é.json");
    fs::write(&path, b"{\"dataDir\":\"D:/Music\",\"other\":1}").unwrap();
    let held = fs::OpenOptions::new()
      .read(true)
      .share_mode(0)
      .open(&path)
      .unwrap();
    let refused = update_object(&path, |map| {
      map.insert("flag".to_string(), Value::Bool(true));
    });
    assert!(refused.is_err());
    drop(held);
    update_object(&path, |map| {
      map.insert("flag".to_string(), Value::Bool(true));
    })
    .unwrap();
    let saved = parse_object(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved["dataDir"], "D:/Music");
    assert_eq!(saved["other"], 1);
    assert_eq!(saved["flag"], true);
    assert!(aside_files(&tmp, "config é.json").is_empty());
  }

  #[test]
  fn update_object_does_not_overwrite_a_hard_locked_store() {
    let tmp = dir("updatelock");
    let path = tmp.join("data.json");
    fs::write(&path, b"{\"keep\":1}").unwrap();
    Store::for_path(&path).lock_writes();
    assert!(update_object(&path, |map| map.clear()).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"{\"keep\":1}");
  }

  #[test]
  fn update_object_sets_an_invalid_file_aside_before_writing() {
    let tmp = dir("updateaside");
    let path = tmp.join("startup.json");
    fs::write(&path, b"{\"a\":").unwrap();
    update_object(&path, |map| {
      map.insert("b".to_string(), Value::from(2));
    })
    .unwrap();
    let aside = aside_files(&tmp, "startup.json");
    assert_eq!(aside.len(), 1);
    assert_eq!(fs::read(tmp.join(&aside[0])).unwrap(), b"{\"a\":");
    assert_eq!(parse_object(&fs::read(&path).unwrap()).unwrap()["b"], 2);
  }

  #[test]
  fn update_with_keeps_an_array_root_and_sets_a_non_array_aside() {
    let tmp = dir("updatearray");
    let path = tmp.join("index.json");
    fs::write(&path, br#"[{"id":"a"}]"#).unwrap();
    update_with(&path, parse_json::<Vec<Value>>, |list| {
      list.push(serde_json::json!({ "id": "b" }));
    })
    .unwrap();
    let list: Vec<Value> = parse_json(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(list.len(), 2);
    fs::write(&path, br#"{"not":"an array"}"#).unwrap();
    update_with(&path, parse_json::<Vec<Value>>, |list| {
      list.push(serde_json::json!({ "id": "c" }));
    })
    .unwrap();
    assert_eq!(aside_files(&tmp, "index.json").len(), 1);
    let list: Vec<Value> = parse_json(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(list.len(), 1);
  }
}
