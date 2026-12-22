use super::*;
use crate::cookie_jar::CookieJar;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::process::Command;
use zeroize::Zeroizing;

/// Public page read by yt-dlp to close cleanly and write the cookies.
const COOKIE_PROBE_URL: &str = "https://www.youtube.com/watch?v=jNQXAC9IVRw";
/// Name of the session file, in [`paths::session_dir`].
const COOKIE_FILE: &str = "yt-cookies.txt";
/// Purpose of the seal of the YouTube session.
#[cfg(windows)]
const SEAL_PURPOSE: &str = "youtube";
/// Largest cookie file read, sealed or clear.
const MAX_COOKIE_FILE: u64 = crate::cookie_jar::MAX_TEXT_BYTES;
/// Age after which a yt-dlp copy left in `tmp/` is swept (a second instance may own a live one).
const STALE_COPY_AGE: Duration = Duration::from_secs(3600);
static COOKIE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Last file read: modification time, size, and the jar if the file decoded.
type CookieCache = Option<(SystemTime, u64, Option<Arc<CookieJar>>)>;
static COOKIE_CACHE: Mutex<CookieCache> = Mutex::new(None);
/// Serializes the writers of the session file (import, reseal, migration, logout).
static STORE_LOCK: Mutex<()> = Mutex::new(());

fn lock_store() -> std::sync::MutexGuard<'static, ()> {
  STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// State of the YouTube session file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YtSession {
  /// No file.
  Missing,
  /// A readable file holding a YouTube login.
  SignedIn,
  /// A file that cannot be used: not sealed, newer format, other user or machine, or no login.
  Unreadable,
}

/// Why a stored jar could not be returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoadError {
  Missing,
  /// Read failure, possibly temporary: never cached.
  Io,
  Undecodable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StoreError;

/// Folder of the session file: never the configured data folder (see [`paths::session_dir`]).
pub fn yt_cookies_path() -> PathBuf {
  paths::session_dir().join(COOKIE_FILE)
}

pub fn cookie_jar_has_yt_login(text: &str) -> bool {
  CookieJar::parse(text).has_yt_login()
}

/// Bytes of the file at the disk format: sealed (DPAPI) on Windows, clear (0600) elsewhere.
fn encode_store(jar: &CookieJar) -> Result<Vec<u8>, String> {
  let failure = || "Could not write the cookies file".to_string();
  #[cfg(windows)]
  {
    crate::secrets::seal(SEAL_PURPOSE, jar.to_netscape().as_bytes()).map_err(|_| failure())
  }
  #[cfg(not(windows))]
  {
    let _ = failure;
    Ok(jar.to_netscape().as_bytes().to_vec())
  }
}

/// Jar of a stored file, YouTube cookies only, holding a login.
fn decode_store(bytes: &[u8]) -> Result<CookieJar, StoreError> {
  #[cfg(windows)]
  let sealed = crate::secrets::unseal(SEAL_PURPOSE, bytes).map_err(|_| StoreError)?;
  #[cfg(windows)]
  let bytes = sealed.as_slice();
  let text = std::str::from_utf8(bytes).map_err(|_| StoreError)?;
  let jar = CookieJar::parse_domain(text, "youtube.com");
  if jar.has_yt_login() {
    Ok(jar)
  } else {
    Err(StoreError)
  }
}

/// At most `MAX_COOKIE_FILE + 1` bytes of a file, in a buffer sized from the file so it is never reallocated.
fn read_bounded(path: &Path) -> std::io::Result<Zeroizing<Vec<u8>>> {
  let file = File::open(path)?;
  let size = file.metadata().map_or(0, |m| m.len()).min(MAX_COOKIE_FILE);
  let mut bytes = Zeroizing::new(Vec::with_capacity(usize::try_from(size).unwrap_or(0) + 1));
  file.take(MAX_COOKIE_FILE + 1).read_to_end(&mut bytes)?;
  Ok(bytes)
}

fn load_store(path: &Path) -> Result<CookieJar, LoadError> {
  let bytes = match read_bounded(path) {
    Ok(b) => b,
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(LoadError::Missing),
    Err(_) => return Err(LoadError::Io),
  };
  if bytes.len() as u64 > MAX_COOKIE_FILE {
    return Err(LoadError::Undecodable);
  }
  decode_store(&bytes).map_err(|_| LoadError::Undecodable)
}

#[cfg(test)]
fn session_state_at(path: &Path) -> YtSession {
  match load_store(path) {
    Ok(_) => YtSession::SignedIn,
    Err(LoadError::Missing) => YtSession::Missing,
    Err(_) => YtSession::Unreadable,
  }
}

fn clear_cache() {
  *COOKIE_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// State and jar of the session file, read again only when the file changed.
fn cached_session() -> (YtSession, Option<Arc<CookieJar>>) {
  let path = yt_cookies_path();
  let meta = match fs::metadata(&path) {
    Ok(m) => m,
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
      clear_cache();
      return (YtSession::Missing, None);
    }
    Err(_) => return (YtSession::Unreadable, None),
  };
  let key = meta.modified().ok().map(|m| (m, meta.len()));
  if let Some((mtime, len)) = key
    && let Some((c_mtime, c_len, jar)) = &*COOKIE_CACHE.lock().unwrap_or_else(|e| e.into_inner())
    && (*c_mtime, *c_len) == (mtime, len)
  {
    let state = if jar.is_some() {
      YtSession::SignedIn
    } else {
      YtSession::Unreadable
    };
    return (state, jar.clone());
  }
  match load_store(&path) {
    Ok(jar) => {
      let jar = Arc::new(jar);
      if let Some((mtime, len)) = key {
        *COOKIE_CACHE.lock().unwrap_or_else(|e| e.into_inner()) =
          Some((mtime, len, Some(Arc::clone(&jar))));
      }
      (YtSession::SignedIn, Some(jar))
    }
    Err(LoadError::Undecodable) => {
      if let Some((mtime, len)) = key {
        *COOKIE_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((mtime, len, None));
      }
      (YtSession::Unreadable, None)
    }
    Err(LoadError::Missing) => (YtSession::Missing, None),
    Err(LoadError::Io) => (YtSession::Unreadable, None),
  }
}

/// State of the YouTube session. A file that is not usable is never renamed, deleted or rewritten by reading.
pub fn yt_session_state() -> YtSession {
  cached_session().0
}

/// YouTube cookies with a login in `bytes` (a `cookies.txt`), or `None`. Everything else is dropped.
fn filtered_login_jar(bytes: &[u8]) -> Option<CookieJar> {
  let text = String::from_utf8_lossy(bytes);
  let jar = CookieJar::parse_domain(&text, "youtube.com");
  jar.has_yt_login().then_some(jar)
}

/// Encodes then writes `jar` to `target` atomically. The caller holds [`lock_store`].
fn store_jar_locked(target: &Path, jar: &CookieJar) -> Result<(), String> {
  let result = write_cookies(target, &encode_store(jar)?);
  clear_cache();
  result
}

fn store_jar(target: &Path, jar: &CookieJar) -> Result<(), String> {
  let _guard = lock_store();
  store_jar_locked(target, jar)
}

/// Imports a user-chosen `cookies.txt` into `yt-cookies.txt`: only a valid YouTube session.
///
/// # Errors
/// Unreadable file, without a YouTube session, or write impossible.
pub fn import_cookies(source: &Path) -> Result<(), String> {
  let bytes = read_bounded(source).map_err(|_| "Could not read that file".to_string())?;
  let jar = filtered_login_jar(&bytes)
    .ok_or_else(|| "This file has no YouTube sign-in cookies".to_string())?;
  store_jar(&yt_cookies_path(), &jar)
}

/// Stores a jar the sign-in window already sealed (`webauth`), after checking that it opens with the YouTube
/// purpose and holds a YouTube login. Nothing is written otherwise.
///
/// # Errors
/// Not sealed for YouTube, not UTF-8, no YouTube login, or write impossible.
pub fn store_sealed_cookies(blob: &[u8]) -> Result<(), String> {
  store_sealed_at(&yt_cookies_path(), blob)
}

fn store_sealed_at(target: &Path, blob: &[u8]) -> Result<(), String> {
  #[cfg(windows)]
  {
    let plain = crate::secrets::unseal(SEAL_PURPOSE, blob)
      .map_err(|_| "The sign-in result could not be read".to_string())?;
    let text = std::str::from_utf8(&plain)
      .map_err(|_| "The sign-in result could not be read".to_string())?;
    if !cookie_jar_has_yt_login(text) {
      return Err("The sign-in result has no YouTube sign-in cookies".to_string());
    }
    let _guard = lock_store();
    let result = write_cookies(target, blob);
    clear_cache();
    result
  }
  #[cfg(not(windows))]
  {
    let _ = (target, blob);
    Err("Signing in through a window is not available on this system".to_string())
  }
}

/// Writes the cookie file, 0600 outside Windows, never leaving a half-written file.
fn write_cookies(target: &Path, bytes: &[u8]) -> Result<(), String> {
  use std::io::Write;
  let failure = |_: std::io::Error| "Could not write the cookies file".to_string();
  if let Some(parent) = target.parent() {
    fs::create_dir_all(parent).map_err(failure)?;
  }
  let temp = target.with_extension(format!("txt.{}.tmp", std::process::id()));
  let written = private_options()
    .create(true)
    .truncate(true)
    .open(&temp)
    .and_then(|mut f| f.write_all(bytes).and_then(|()| f.sync_all()));
  if let Err(e) = written {
    let _ = fs::remove_file(&temp);
    return Err(failure(e));
  }
  fs::rename(&temp, target).map_err(|e| {
    let _ = fs::remove_file(&temp);
    failure(e)
  })
}

/// Write options for a file only the user reads (0600 outside Windows).
fn private_options() -> fs::OpenOptions {
  let mut options = fs::OpenOptions::new();
  options.write(true);
  #[cfg(unix)]
  {
    use std::os::unix::fs::OpenOptionsExt;
    options.mode(0o600);
  }
  options
}

/// YouTube logout: deletes `yt-cookies.txt`, and a clear one left in the configured data folder. True if the
/// session file is gone.
#[must_use]
pub fn delete_cookies() -> bool {
  let _guard = lock_store();
  let path = yt_cookies_path();
  let legacy = paths::resolve_data_dir().join(COOKIE_FILE);
  if !same_path(&legacy, &path) && fs::symlink_metadata(&legacy).is_ok_and(|m| m.is_file()) {
    let _ = fs::remove_file(&legacy);
  }
  let gone = match fs::remove_file(&path) {
    Ok(()) => true,
    Err(err) => err.kind() == std::io::ErrorKind::NotFound,
  };
  clear_cache();
  gone
}

/// Browsers offered for `--cookies-from-browser`. On Windows, Firefox only: Chrome and Edge encrypt their
/// cookies (App-Bound encryption, yt-dlp #10927).
#[must_use]
pub const fn cookie_browsers() -> &'static [&'static str] {
  if cfg!(windows) {
    &["firefox"]
  } else {
    &[
      "firefox", "chrome", "chromium", "brave", "edge", "opera", "vivaldi",
    ]
  }
}

/// yt-dlp arguments that export the cookies of a browser to `target`. yt-dlp writes the file when it closes.
#[must_use]
pub fn browser_cookies_args(browser: &str, target: &Path) -> Vec<String> {
  vec![
    "--cookies-from-browser".to_string(),
    browser.to_string(),
    "--cookies".to_string(),
    target.to_string_lossy().into_owned(),
    "--skip-download".to_string(),
    "--no-warnings".to_string(),
    "--no-playlist".to_string(),
    COOKIE_PROBE_URL.to_string(),
  ]
}

/// Exports the YouTube cookies of a browser to `yt-cookies.txt`. Runs yt-dlp, which contacts YouTube.
///
/// # Errors
/// Browser not offered, yt-dlp missing or failing, or no YouTube session in that browser.
pub async fn import_browser_cookies(browser: &str) -> Result<(), String> {
  if !cookie_browsers().contains(&browser) {
    return Err("Unsupported browser".to_string());
  }
  let Some(bin) = paths::resolve_binary("yt-dlp") else {
    return Err("yt-dlp not found".to_string());
  };
  let target = yt_cookies_path();
  let temp = target.with_extension(format!("browser.{}.tmp", std::process::id()));
  if let Some(parent) = temp.parent() {
    let _ = fs::create_dir_all(parent);
  }
  // The temporary goes away in every case: success, failure, timeout or abandoned future.
  let _temp_guard = TempFile(temp.clone());
  let mut command = Command::new(bin);
  command
    .args(browser_cookies_args(browser, &temp))
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null());
  // On Windows `TreeKill` kills the whole tree: yt-dlp.exe (PyInstaller) launches a child process.
  #[cfg(not(windows))]
  command.kill_on_drop(true);
  #[cfg(windows)]
  command.creation_flags(0x0800_0000);
  let mut child = command
    .spawn()
    .map_err(|_| "No YouTube sign-in found in this browser".to_string())?;
  let mut tree_kill = TreeKill(child.id());
  let ran = child.wait().await;
  tree_kill.disarm();
  // The export holds every cookie of the browser: only the YouTube ones leave this function.
  let jar = read_bounded(&temp)
    .ok()
    .and_then(|b| filtered_login_jar(&b));
  match jar {
    Some(jar) if ran.is_ok() => store_jar(&target, &jar),
    _ => Err("No YouTube sign-in found in this browser".to_string()),
  }
}

/// Removes a file when dropped.
struct TempFile(PathBuf);

impl Drop for TempFile {
  fn drop(&mut self) {
    remove_with_retries(&self.0);
  }
}

/// Removes a file, trying again a few times if a process just killed still holds it.
fn remove_with_retries(path: &Path) {
  for attempt in 0..3 {
    match fs::remove_file(path) {
      Ok(()) => return,
      Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
      Err(_) if attempt < 2 => std::thread::sleep(Duration::from_millis(50)),
      Err(_) => {}
    }
  }
}

pub fn has_yt_login_cookies() -> bool {
  yt_session_state() == YtSession::SignedIn
}

/// YouTube authentication headers (SAPISIDHASH) from the cached session, `None` if no session.
pub fn yt_auth_headers(origin: &str) -> Option<Vec<(&'static str, String)>> {
  let jar = cached_session().1?;
  auth_headers_from(&jar, origin)
}

/// `Cookie`, `Authorization` and origin headers from the YouTube cookies of `jar`, HttpOnly ones included.
fn auth_headers_from(jar: &CookieJar, origin: &str) -> Option<Vec<(&'static str, String)>> {
  let mut pairs: Vec<String> = Vec::new();
  let mut sapisid: Option<&str> = None;
  let mut secure_3p: Option<&str> = None;
  for c in jar.cookies_for("youtube.com") {
    pairs.push(format!("{}={}", c.name, c.value.as_str()));
    match c.name.as_str() {
      "SAPISID" => sapisid = Some(c.value.as_str()),
      "__Secure-3PAPISID" if secure_3p.is_none() => secure_3p = Some(c.value.as_str()),
      _ => {}
    }
  }
  let sapisid = sapisid.or(secure_3p).filter(|s| !s.is_empty())?;
  let ts = now_millis() / 1000;
  let hash = sha1_hex(&format!("{ts} {sapisid} {origin}"));
  Some(vec![
    ("Cookie", pairs.join("; ")),
    ("Authorization", format!("SAPISIDHASH {ts}_{hash}")),
    ("Origin", origin.to_string()),
    ("X-Origin", origin.to_string()),
    ("X-Goog-AuthUser", "0".to_string()),
  ])
}

fn same_path(a: &Path, b: &Path) -> bool {
  match (fs::canonicalize(a), fs::canonicalize(b)) {
    (Ok(a), Ok(b)) => a == b,
    _ => a == b,
  }
}

/// Clear YouTube jar in a regular file, with the modification time. Sealed or oversized files are not clear.
fn read_clear_candidate(path: &Path) -> Option<(CookieJar, SystemTime)> {
  let meta = fs::symlink_metadata(path).ok()?;
  if !meta.is_file() || meta.len() > MAX_COOKIE_FILE {
    return None;
  }
  let bytes = read_bounded(path).ok()?;
  if bytes.starts_with(b"RIFFSEAL") {
    return None;
  }
  let jar = filtered_login_jar(&bytes)?;
  Some((jar, meta.modified().unwrap_or(SystemTime::UNIX_EPOCH)))
}

/// Moves the clear `yt-cookies.txt` of the data folder (or of the session folder) to the sealed store. Nothing is
/// deleted before the sealed file is written and read back.
fn migrate_in(session: &Path, data: &Path) {
  let _guard = lock_store();
  let target = session.join(COOKIE_FILE);
  let session_ok = match load_store(&target) {
    Ok(_) => true,
    Err(LoadError::Io) => {
      // The store may be fine but unreachable for now: nothing is replaced or deleted.
      tracing::warn!("YouTube session store not readable, migration postponed to next launch");
      return;
    }
    Err(_) => false,
  };
  let mut candidates: Vec<PathBuf> = Vec::new();
  for dir in [data, session] {
    let path = dir.join(COOKIE_FILE);
    if !candidates.iter().any(|c| same_path(c, &path)) {
      candidates.push(path);
    }
  }
  // On a platform where the store is clear, a readable store is never a leftover.
  let clear: Vec<(PathBuf, CookieJar, SystemTime)> = candidates
    .into_iter()
    .filter(|p| !(session_ok && same_path(p, &target)))
    .filter_map(|p| read_clear_candidate(&p).map(|(jar, mtime)| (p, jar, mtime)))
    .collect();
  if !session_ok {
    let Some((_, jar, _)) = clear.iter().max_by_key(|(_, _, mtime)| *mtime) else {
      return;
    };
    let sealed = store_jar_locked(&target, jar).is_ok() && load_store(&target).is_ok();
    if !sealed {
      tracing::warn!("YouTube session not migrated to the sealed store, will retry at next launch");
      return;
    }
  }
  for (path, _, _) in &clear {
    if !same_path(path, &target) {
      let _ = fs::remove_file(path);
    }
  }
  clear_cache();
}

/// True for `<prefix><digits>.tmp` with digits other than the current process id.
fn is_foreign_temp(name: &str, prefix: &str) -> bool {
  name
    .strip_prefix(prefix)
    .and_then(|rest| rest.strip_suffix(".tmp"))
    .filter(|pid| !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()))
    .is_some_and(|pid| pid != std::process::id().to_string())
}

fn is_copy_name(name: &str) -> bool {
  name.starts_with(".yt-cookies-") && name.ends_with(".tmp")
}

/// Removes the cookie temporaries a crash left behind. Exact name patterns, regular files only, no recursion.
fn sweep_cookie_temps_in(session: &Path, data: &Path, now: SystemTime) {
  let sweep = |dir: &Path, doomed: &dyn Fn(&str, &fs::Metadata) -> bool| {
    let Ok(entries) = fs::read_dir(dir) else {
      return;
    };
    for entry in entries.flatten() {
      let Ok(meta) = fs::symlink_metadata(entry.path()) else {
        continue;
      };
      let name = entry.file_name();
      if meta.is_file() && name.to_str().is_some_and(|n| doomed(n, &meta)) {
        let _ = fs::remove_file(entry.path());
      }
    }
  };
  let in_root = |name: &str, _: &fs::Metadata| {
    is_copy_name(name)
      || is_foreign_temp(name, "yt-cookies.browser.")
      || is_foreign_temp(name, "yt-cookies.txt.")
  };
  sweep(&session.join("tmp"), &|name, meta| {
    is_copy_name(name)
      && meta
        .modified()
        .ok()
        .and_then(|m| now.duration_since(m).ok())
        .is_some_and(|age| age > STALE_COPY_AGE)
  });
  sweep(session, &in_root);
  if !same_path(session, data) {
    sweep(data, &in_root);
  }
}

/// Runs at launch of the main instance: moves a clear session to the sealed store, then sweeps the leftovers.
pub fn migrate_yt_cookies() {
  let (session, data) = (paths::session_dir(), paths::resolve_data_dir());
  migrate_in(&session, &data);
  sweep_cookie_temps_in(&session, &data, SystemTime::now());
}

/// Disposable clear copy of the session given to yt-dlp, which rewrites its cookie file. Removed on drop.
struct CookieCopy {
  path: PathBuf,
  target: PathBuf,
  hash: [u8; 32],
  sealed_mtime: SystemTime,
}

impl CookieCopy {
  fn path(&self) -> &Path {
    &self.path
  }

  /// Seals the copy back if yt-dlp refreshed it and the sealed file did not change meanwhile. True if sealed.
  /// The comparison is on the normalized cookies, so a changed header alone seals nothing.
  fn reseal_if_changed(&self) -> bool {
    let Some(bytes) = read_bounded(&self.path)
      .ok()
      .filter(|b| b.len() as u64 <= MAX_COOKIE_FILE)
    else {
      return false;
    };
    let Some(jar) = filtered_login_jar(&bytes) else {
      return false;
    };
    if sha2::Sha256::digest(jar.to_netscape().as_bytes()).as_slice() == self.hash {
      return false;
    }
    // The check of the modification time and the write are one critical section against logout and import.
    let _guard = lock_store();
    let unchanged = fs::metadata(&self.target)
      .and_then(|m| m.modified())
      .is_ok_and(|m| m == self.sealed_mtime);
    unchanged && store_jar_locked(&self.target, &jar).is_ok()
  }
}

impl Drop for CookieCopy {
  fn drop(&mut self) {
    remove_with_retries(&self.path);
  }
}

/// Clear copy of the sealed session in `session/tmp/`, never in the data folder. `None` if the store is missing
/// or unreadable, or the copy cannot be written: yt-dlp then runs without cookies.
fn prepare_cookie_copy(session: &Path) -> Option<CookieCopy> {
  use std::io::Write;
  let target = session.join(COOKIE_FILE);
  let sealed_mtime = fs::metadata(&target).and_then(|m| m.modified()).ok()?;
  let jar = load_store(&target).ok()?;
  let text = jar.to_netscape();
  let dir = session.join("tmp");
  fs::create_dir_all(&dir).ok()?;
  let path = dir.join(format!(
    ".yt-cookies-{}-{}-{}.tmp",
    std::process::id(),
    now_millis(),
    COOKIE_SEQ.fetch_add(1, Ordering::Relaxed)
  ));
  let mut file = private_options().create_new(true).open(&path).ok()?;
  // From here the file exists: the guard removes it if the write fails.
  let copy = CookieCopy {
    path,
    target,
    hash: sha2::Sha256::digest(text.as_bytes()).into(),
    sealed_mtime,
  };
  file.write_all(text.as_bytes()).ok()?;
  Some(copy)
}

// yt-dlp.exe (PyInstaller) launches a child process: killing the parent is not enough, the tree is killed
// synchronously (the parent must still exist for /T to find the child).
struct TreeKill(Option<u32>);

impl TreeKill {
  fn disarm(&mut self) {
    self.0 = None;
  }
}

impl Drop for TreeKill {
  fn drop(&mut self) {
    #[cfg(windows)]
    if let Some(pid) = self.0.take() {
      use std::os::windows::process::CommandExt;
      let _ = std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .creation_flags(0x0800_0000)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    }
  }
}

fn has_flag(args: &[String], flag: &str) -> bool {
  args.iter().any(|a| a == flag)
}

// Runs yt-dlp with the same options as Riff. The process is killed on timeout
// expiry or if the future is dropped (kill_on_drop).
pub async fn execute_yt_dlp(
  core: &Core,
  args: &[String],
  timeout_ms: u64,
  quiet: bool,
) -> Result<String, String> {
  let bin = paths::resolve_binary("yt-dlp").ok_or_else(|| {
    "yt-dlp not found. Put yt-dlp and ffmpeg into the bin folder next to the app, or add them to PATH."
      .to_string()
  })?;

  let mut final_args: Vec<String> = if has_flag(args, "--no-config") {
    Vec::new()
  } else {
    vec!["--no-config".into()]
  };
  let proxy = core
    .net
    .server_active_proxy
    .lock()
    .map(|g| g.trim().to_string())
    .unwrap_or_default();
  let has_proxy = args
    .iter()
    .any(|a| a == "--proxy" || a.starts_with("--proxy="));
  if !has_proxy && !proxy.is_empty() {
    final_args.push("--proxy".into());
    final_args.push(proxy);
  }
  if !has_flag(args, "--ffmpeg-location")
    && let Some(ff) = paths::resolve_binary("ffmpeg")
    && let Some(dir) = ff.parent()
  {
    final_args.push("--ffmpeg-location".into());
    final_args.push(dir.to_string_lossy().into_owned());
  }
  if !has_flag(args, "--force-ipv4") {
    final_args.push("--force-ipv4".into());
  }
  if !has_flag(args, "--geo-bypass") {
    final_args.push("--geo-bypass".into());
  }
  // yt-dlp rewrites the cookie file: it is given a clear disposable copy, never the sealed file.
  let cookie_copy = if has_flag(args, "--cookies") || !has_yt_login_cookies() {
    None
  } else {
    prepare_cookie_copy(&paths::session_dir())
  };
  if let Some(copy) = &cookie_copy {
    final_args.push("--cookies".into());
    final_args.push(copy.path().to_string_lossy().into_owned());
  }
  final_args.extend(args.iter().cloned());

  let mut cmd = Command::new(&bin);
  cmd.args(&final_args).stdin(std::process::Stdio::null());
  // On Windows TreeKill kills the whole tree (parent first = orphaned child).
  #[cfg(not(windows))]
  cmd.kill_on_drop(true);
  if !has_proxy && final_args.iter().all(|a| a != "--proxy") {
    for k in [
      "HTTP_PROXY",
      "HTTPS_PROXY",
      "ALL_PROXY",
      "http_proxy",
      "https_proxy",
      "all_proxy",
    ] {
      cmd.env_remove(k);
    }
  }
  #[cfg(windows)]
  cmd.creation_flags(0x0800_0000);

  cmd
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped());
  let child = cmd.spawn().map_err(|e| {
    logging::log_entry("ERROR", &format!("yt-dlp spawn error: {e}"));
    e.to_string()
  })?;
  let mut tree_kill = TreeKill(child.id());
  let fut = child.wait_with_output();
  let result = if timeout_ms > 0 {
    match tokio::time::timeout(Duration::from_millis(timeout_ms), fut).await {
      Ok(r) => r,
      Err(_) => return Err(format!("yt-dlp timed out after {timeout_ms}ms")),
    }
  } else {
    fut.await
  };
  tree_kill.disarm();
  let output = result.map_err(|e| e.to_string())?;

  if output.status.success() {
    if let Some(copy) = &cookie_copy {
      copy.reseal_if_changed();
    }
    return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
  }
  let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
  let snippet: String = stderr.chars().take(300).collect();
  let first = args.iter().take(3).cloned().collect::<Vec<_>>().join(" ");
  if !quiet {
    logging::log_entry("WARN", &format!("yt-dlp failed: {first} - {snippet}"));
  }
  if stderr.is_empty() {
    Err(format!(
      "yt-dlp exited with code {}",
      output.status.code().unwrap_or(-1)
    ))
  } else {
    Err(stderr)
  }
}

/// True if `url` may be given to yt-dlp: it does its own traffic, outside the network client, so only URLs the
/// `Service` profile would accept reach it.
pub fn is_allowed_target(client: &Http, url: &str) -> bool {
  Url::parse(url).is_ok_and(|parsed| client.check(&parsed).is_ok())
}

#[cfg(test)]
mod target_tests {
  use super::*;

  #[test]
  fn only_service_urls_reach_yt_dlp() {
    let client = Http::service();
    assert!(is_allowed_target(
      &client,
      "https://www.youtube.com/watch?v=abc"
    ));
    assert!(is_allowed_target(&client, "https://soundcloud.com/a/b"));
    for url in [
      "http://192.168.1.1/",
      "http://127.0.0.1:9/x",
      "https://evil.example/a",
      "file:///C:/a",
      "--exec=calc",
      "",
      "not a url",
    ] {
      assert!(!is_allowed_target(&client, url), "{url}");
    }
  }
}

#[cfg(test)]
mod cookie_tests {
  use super::*;
  use crate::test_temp::TempDir;

  const JAR: &str = "# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t1893456000\tSAPISID\tvaleur\n.youtube.com\tTRUE\t/\tTRUE\t1893456000\tSID\tvaleur\n";
  const JAR_B: &str = "#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t1893456000\tLOGIN_INFO\tfake-b\n";
  const NO_LOGIN: &str = ".youtube.com\tTRUE\t/\tTRUE\t1\tPREF\tfake\n";

  fn jar_of(text: &str) -> CookieJar {
    filtered_login_jar(text.as_bytes()).expect("a jar with a login")
  }

  fn sealed_path(dir: &Path) -> PathBuf {
    dir.join("yt-cookies.txt")
  }

  fn put_store(dir: &Path, text: &str) {
    fs::create_dir_all(dir).unwrap();
    store_jar(&sealed_path(dir), &jar_of(text)).unwrap();
  }

  fn bump_mtime(path: &Path) {
    let file = fs::OpenOptions::new().write(true).open(path).unwrap();
    file
      .set_modified(SystemTime::now() + Duration::from_secs(60))
      .unwrap();
  }

  #[cfg(windows)]
  #[test]
  fn a_sealed_jar_with_a_login_is_stored_and_read_back() {
    let dir = TempDir::new("store-sealed-ok");
    let blob = crate::secrets::seal(SEAL_PURPOSE, JAR.as_bytes()).unwrap();
    let target = sealed_path(&dir);
    store_sealed_at(&target, &blob).unwrap();
    assert_eq!(fs::read(&target).unwrap(), blob);
    assert_eq!(session_state_at(&target), YtSession::SignedIn);
  }

  #[cfg(windows)]
  #[test]
  fn an_unusable_blob_is_refused_without_writing() {
    let dir = TempDir::new("store-sealed-refused");
    let target = sealed_path(&dir);
    let other_purpose = crate::secrets::seal("spotify", JAR.as_bytes()).unwrap();
    let no_login = crate::secrets::seal(SEAL_PURPOSE, NO_LOGIN.as_bytes()).unwrap();
    let not_utf8 = crate::secrets::seal(SEAL_PURPOSE, &[0xff, 0xfe, 0x00]).unwrap();
    for blob in [
      JAR.as_bytes().to_vec(),
      Vec::new(),
      other_purpose,
      no_login,
      not_utf8,
    ] {
      assert!(store_sealed_at(&target, &blob).is_err());
      assert!(!target.exists());
    }
  }

  #[cfg(windows)]
  #[test]
  fn a_refused_blob_leaves_the_stored_session_intact() {
    let dir = TempDir::new("store-sealed-intact");
    put_store(&dir, JAR);
    let target = sealed_path(&dir);
    let before = fs::read(&target).unwrap();
    assert!(store_sealed_at(&target, b"RIFFSEAL").is_err());
    assert_eq!(fs::read(&target).unwrap(), before);
  }

  #[test]
  fn an_httponly_cookie_counts_as_a_login() {
    assert!(cookie_jar_has_yt_login(
      "#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t1893456000\tLOGIN_INFO\tvaleur\n"
    ));
  }

  #[test]
  fn a_comment_or_another_site_is_not_a_login() {
    assert!(!cookie_jar_has_yt_login(
      "# .youtube.com\tTRUE\t/\tTRUE\t1\tLOGIN_INFO\tv\n"
    ));
    assert!(!cookie_jar_has_yt_login(
      ".example.com\tTRUE\t/\tTRUE\t1\tLOGIN_INFO\tv\n"
    ));
    assert!(cookie_jar_has_yt_login(JAR));
  }

  #[test]
  fn a_large_export_with_youtube_last_is_accepted() {
    let mut text = ".example.com\tTRUE\t/\tTRUE\t1\tA\tfake\n".repeat(3_500);
    text.push_str(JAR_B);
    assert!(filtered_login_jar(text.as_bytes()).is_some());
  }

  #[test]
  fn a_changed_header_alone_does_not_reseal() {
    let root = TempDir::new("reseal-header");
    put_store(&root, JAR);
    let copy = prepare_cookie_copy(&root).unwrap();
    let text = fs::read_to_string(copy.path()).unwrap();
    let body = text.split_once('\n').unwrap().1;
    fs::write(
      copy.path(),
      format!("# Netscape HTTP Cookie File\n# other header\n{body}"),
    )
    .unwrap();
    assert!(!copy.reseal_if_changed());
  }

  #[test]
  fn a_store_that_cannot_be_read_blocks_the_migration() {
    let root = TempDir::new("migrate-io");
    let (session, data) = (root.join("session"), root.join("data"));
    fs::create_dir_all(sealed_path(&session)).unwrap();
    fs::create_dir_all(&data).unwrap();
    fs::write(data.join("yt-cookies.txt"), JAR).unwrap();
    migrate_in(&session, &data);
    assert_eq!(
      fs::read(data.join("yt-cookies.txt")).unwrap(),
      JAR.as_bytes()
    );
    assert!(sealed_path(&session).is_dir());
  }

  #[test]
  fn writing_leaves_the_exact_bytes_and_no_temporary() {
    let dir = TempDir::new("cookies");
    let target = dir.join("yt-cookies.txt");
    write_cookies(&target, JAR.as_bytes()).unwrap();
    assert_eq!(fs::read(&target).unwrap(), JAR.as_bytes());
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    #[cfg(unix)]
    {
      use std::os::unix::fs::PermissionsExt;
      assert_eq!(
        fs::metadata(&target).unwrap().permissions().mode() & 0o777,
        0o600
      );
    }
  }

  #[test]
  fn a_file_without_a_login_is_refused_and_nothing_is_written() {
    let dir = TempDir::new("cookies-source");
    let source = dir.join("source.txt");
    fs::write(&source, ".example.com\tTRUE\t/\tTRUE\t1\tSID\tv\n").unwrap();
    assert_eq!(
      import_cookies(&source),
      Err("This file has no YouTube sign-in cookies".to_string())
    );
    assert_eq!(
      import_cookies(Path::new("Z:/missing/nothing.txt")),
      Err("Could not read that file".to_string())
    );
  }

  #[test]
  fn only_youtube_cookies_are_kept_on_import() {
    let text = format!(
      "{JAR}.google.com\tTRUE\t/\tTRUE\t1\tOTHER\tfake\n.example.com\tTRUE\t/\tTRUE\t1\tSID\tfake\n"
    );
    let jar = jar_of(&text);
    assert_eq!(jar.len(), 2);
    assert!(jar.cookies().iter().all(|c| c.domain == ".youtube.com"));
    assert!(filtered_login_jar(NO_LOGIN.as_bytes()).is_none());
    assert!(filtered_login_jar(b"\xff\xfe").is_none());
  }

  #[test]
  fn the_browser_export_writes_to_the_given_file() {
    let args = browser_cookies_args("firefox", Path::new("out.txt"));
    assert_eq!(
      args[..4],
      ["--cookies-from-browser", "firefox", "--cookies", "out.txt"]
    );
    assert!(args.contains(&"--skip-download".to_string()));
  }

  #[test]
  fn windows_only_offers_firefox() {
    assert!(cookie_browsers().contains(&"firefox"));
    if cfg!(windows) {
      assert_eq!(cookie_browsers(), ["firefox"]);
    }
  }

  #[tokio::test]
  async fn an_unlisted_browser_is_refused_before_starting_anything() {
    assert_eq!(
      import_browser_cookies("netscape").await,
      Err("Unsupported browser".to_string())
    );
  }

  #[test]
  fn a_stored_jar_is_read_back_and_sealed_on_windows() {
    let dir = TempDir::new("store");
    assert_eq!(session_state_at(&sealed_path(&dir)), YtSession::Missing);
    put_store(&dir, JAR);
    assert_eq!(session_state_at(&sealed_path(&dir)), YtSession::SignedIn);
    let jar = load_store(&sealed_path(&dir)).unwrap();
    assert!(jar.has_yt_login());
    #[cfg(windows)]
    {
      let bytes = fs::read(sealed_path(&dir)).unwrap();
      assert!(bytes.starts_with(b"RIFFSEAL"));
      assert!(!bytes.windows(6).any(|w| w == b"SAPISID"));
    }
  }

  #[test]
  fn an_unreadable_file_stays_untouched_by_reading() {
    let dir = TempDir::new("unreadable");
    let path = sealed_path(&dir);
    let mut cases: Vec<Vec<u8>> = vec![
      b"garbage".to_vec(),
      b"RIFFSEAL\x02blob".to_vec(),
      b"RIFFSEAL".to_vec(),
      b"RIFFSEAL\x01".to_vec(),
      Vec::new(),
      NO_LOGIN.as_bytes().to_vec(),
    ];
    if cfg!(windows) {
      // A clear jar is not a sealed file on Windows.
      cases.push(JAR.as_bytes().to_vec());
    }
    for bytes in cases {
      fs::write(&path, &bytes).unwrap();
      assert_eq!(session_state_at(&path), YtSession::Unreadable, "{bytes:?}");
      assert_eq!(fs::read(&path).unwrap(), bytes);
    }
  }

  #[test]
  fn auth_headers_use_httponly_youtube_cookies_only() {
    let text = "#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t1\tSID\tfakesid\n\
                .youtube.com\tTRUE\t/\tTRUE\t1\tSAPISID\tfakeapi\n\
                .google.com\tTRUE\t/\tTRUE\t1\tGOOGLEONLY\tfakegoogle\n";
    let mut jar = CookieJar::parse(text);
    // An unfiltered jar still never leaks another site.
    let headers = auth_headers_from(&jar, "https://www.youtube.com").unwrap();
    assert_eq!(headers.len(), 5);
    let cookie = &headers.iter().find(|(k, _)| *k == "Cookie").unwrap().1;
    assert!(cookie.contains("SID=fakesid"), "{}", cookie.len());
    assert!(cookie.contains("SAPISID=fakeapi"));
    assert!(!cookie.contains("GOOGLEONLY"));
    let auth = &headers
      .iter()
      .find(|(k, _)| *k == "Authorization")
      .unwrap()
      .1;
    assert!(auth.starts_with("SAPISIDHASH "));
    jar.retain_domain("example.org");
    assert!(auth_headers_from(&jar, "https://www.youtube.com").is_none());
  }

  #[test]
  fn migration_seals_a_clear_file_from_another_data_folder() {
    let root = TempDir::new("migrate");
    let (session, data) = (root.join("session"), root.join("data"));
    fs::create_dir_all(&data).unwrap();
    let clear = data.join("yt-cookies.txt");
    fs::write(&clear, JAR).unwrap();
    migrate_in(&session, &data);
    assert!(!clear.exists());
    assert_eq!(
      session_state_at(&sealed_path(&session)),
      YtSession::SignedIn
    );
    #[cfg(windows)]
    assert!(
      !fs::read(sealed_path(&session))
        .unwrap()
        .windows(6)
        .any(|w| w == b"SAPISID")
    );
  }

  #[test]
  fn migration_removes_clear_files_when_a_sealed_one_reads() {
    let root = TempDir::new("migrate-present");
    let (session, data) = (root.join("session"), root.join("data"));
    fs::create_dir_all(&data).unwrap();
    put_store(&session, JAR);
    let before = fs::read(sealed_path(&session)).unwrap();
    fs::write(data.join("yt-cookies.txt"), JAR_B).unwrap();
    migrate_in(&session, &data);
    assert!(!data.join("yt-cookies.txt").exists());
    assert_eq!(fs::read(sealed_path(&session)).unwrap(), before);
  }

  #[test]
  fn migration_leaves_a_clear_file_without_a_login() {
    let root = TempDir::new("migrate-nologin");
    let (session, data) = (root.join("session"), root.join("data"));
    fs::create_dir_all(&data).unwrap();
    fs::write(data.join("yt-cookies.txt"), NO_LOGIN).unwrap();
    migrate_in(&session, &data);
    assert_eq!(
      fs::read(data.join("yt-cookies.txt")).unwrap(),
      NO_LOGIN.as_bytes()
    );
    assert!(!sealed_path(&session).exists());
  }

  #[test]
  fn a_failed_write_keeps_the_clear_file() {
    let root = TempDir::new("migrate-fail");
    let (session, data) = (root.join("session"), root.join("data"));
    fs::create_dir_all(&data).unwrap();
    fs::write(&session, b"not a folder").unwrap();
    fs::write(data.join("yt-cookies.txt"), JAR).unwrap();
    migrate_in(&session, &data);
    assert_eq!(
      fs::read(data.join("yt-cookies.txt")).unwrap(),
      JAR.as_bytes()
    );
  }

  #[test]
  fn migration_in_place_replaces_the_clear_file_by_the_sealed_one() {
    let root = TempDir::new("migrate-same");
    fs::write(sealed_path(&root), JAR).unwrap();
    migrate_in(&root, &root);
    assert_eq!(session_state_at(&sealed_path(&root)), YtSession::SignedIn);
  }

  #[test]
  fn migration_replaces_an_unreadable_sealed_file_and_picks_the_newest_clear() {
    let root = TempDir::new("migrate-replace");
    let (session, data) = (root.join("session"), root.join("data"));
    fs::create_dir_all(&session).unwrap();
    fs::create_dir_all(&data).unwrap();
    fs::write(sealed_path(&session), b"garbage").unwrap();
    fs::write(data.join("yt-cookies.txt"), JAR_B).unwrap();
    bump_mtime(&data.join("yt-cookies.txt"));
    migrate_in(&session, &data);
    let jar = load_store(&sealed_path(&session)).unwrap();
    assert_eq!(jar.len(), 1);
    assert_eq!(jar.cookies()[0].name, "LOGIN_INFO");
    assert!(!data.join("yt-cookies.txt").exists());
  }

  #[test]
  fn the_yt_dlp_copy_is_clear_and_lives_in_the_session_tmp_folder() {
    let root = TempDir::new("copy");
    let session = root.join("session");
    assert!(prepare_cookie_copy(&session).is_none());
    put_store(&session, JAR);
    let path = {
      let copy = prepare_cookie_copy(&session).expect("copy");
      let path = copy.path().to_path_buf();
      assert_eq!(path.parent(), Some(session.join("tmp").as_path()));
      let bytes = fs::read(&path).unwrap();
      assert!(bytes.starts_with(b"# Netscape HTTP Cookie File"));
      assert!(!bytes.windows(8).any(|w| w == b"RIFFSEAL"));
      path
    };
    assert!(!path.exists(), "removed on drop");
    fs::write(sealed_path(&session), b"garbage").unwrap();
    assert!(prepare_cookie_copy(&session).is_none());
  }

  #[test]
  fn a_changed_copy_reseals_the_store() {
    let root = TempDir::new("reseal");
    put_store(&root, JAR);
    let copy = prepare_cookie_copy(&root).unwrap();
    assert!(!copy.reseal_if_changed(), "unchanged copy");
    let refreshed = format!("{JAR}.youtube.com\tTRUE\t/\tTRUE\t1\tPREF\tfake-new\n");
    fs::write(copy.path(), &refreshed).unwrap();
    assert!(copy.reseal_if_changed());
    let jar = load_store(&sealed_path(&root)).unwrap();
    assert!(jar.cookies().iter().any(|c| c.name == "PREF"));
  }

  #[test]
  fn a_store_changed_meanwhile_is_not_overwritten() {
    let root = TempDir::new("reseal-race");
    put_store(&root, JAR);
    let copy = prepare_cookie_copy(&root).unwrap();
    fs::write(copy.path(), format!("{JAR}{NO_LOGIN}")).unwrap();
    bump_mtime(&sealed_path(&root));
    let before = fs::read(sealed_path(&root)).unwrap();
    assert!(!copy.reseal_if_changed());
    assert_eq!(fs::read(sealed_path(&root)).unwrap(), before);
  }

  #[test]
  fn a_copy_without_a_login_is_not_resealed() {
    let root = TempDir::new("reseal-nologin");
    put_store(&root, JAR);
    let copy = prepare_cookie_copy(&root).unwrap();
    fs::write(copy.path(), NO_LOGIN).unwrap();
    let before = fs::read(sealed_path(&root)).unwrap();
    assert!(!copy.reseal_if_changed());
    assert_eq!(fs::read(sealed_path(&root)).unwrap(), before);
  }

  #[test]
  fn the_sweep_removes_only_stale_cookie_temporaries() {
    let root = TempDir::new("sweep");
    let (session, data) = (root.join("session"), root.join("data"));
    fs::create_dir_all(session.join("tmp")).unwrap();
    fs::create_dir_all(&data).unwrap();
    let me = std::process::id();
    let other = me.wrapping_add(1);
    let touch = |path: PathBuf| {
      fs::write(&path, b"x").unwrap();
      path
    };
    let old = touch(session.join("tmp/.yt-cookies-1-1-1.tmp"));
    fs::OpenOptions::new()
      .write(true)
      .open(&old)
      .unwrap()
      .set_modified(SystemTime::now() - Duration::from_secs(2 * 3600))
      .unwrap();
    let fresh = touch(session.join("tmp/.yt-cookies-2-2-2.tmp"));
    let gone = [
      touch(session.join(".yt-cookies-3-3-3.tmp")),
      touch(data.join(".yt-cookies-4-4-4.tmp")),
      touch(data.join(format!("yt-cookies.browser.{other}.tmp"))),
      touch(session.join(format!("yt-cookies.txt.{other}.tmp"))),
    ];
    let kept = [
      fresh,
      touch(session.join(format!("yt-cookies.txt.{me}.tmp"))),
      touch(data.join(format!("yt-cookies.browser.{me}.tmp"))),
      touch(data.join("yt-cookies.txt")),
      touch(data.join("other.tmp")),
      touch(session.join("tmp/other.tmp")),
      touch(data.join("yt-cookies.browser.abc.tmp")),
    ];
    fs::create_dir(data.join(".yt-cookies-dir.tmp")).unwrap();
    sweep_cookie_temps_in(&session, &data, SystemTime::now());
    assert!(!old.exists());
    for p in gone {
      assert!(!p.exists(), "{p:?}");
    }
    for p in kept {
      assert!(p.exists(), "{p:?}");
    }
    assert!(data.join(".yt-cookies-dir.tmp").is_dir());
  }
}
