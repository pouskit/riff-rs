//! Data and configuration folders, binary lookup.

use serde_json::Value;
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, SystemTime};

pub const RIFF_DATA_ENTRIES: &[&str] = &[
  "tracks",
  "custom-lyrics",
  "lyrics",
  "thumbnails",
  "library",
  "bin",
  "plugins",
  "themes",
  "logs",
  "i18n",
  "metadata.json",
  "library.json",
  "startup.json",
  "user-data.json",
  "native-settings.json",
  "playback-state.json",
  "playback-position.json",
  "spotify-auth.enc",
  ".yt-logged-out",
  ".rifftutorial",
];

pub fn home_dir() -> PathBuf {
  dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

/// Name of the Riff (natif) folder on Windows and macOS: distinct from `Riff`, which original Riff and Riff Tauri share.
pub const NATIVE_DIR_NAME: &str = "Riff (natif)";
/// Name of the Riff (natif) folder on Linux, in `XDG_DATA_HOME` and `XDG_CONFIG_HOME`.
pub const LINUX_DIR_NAME: &str = "riff-native";

/// System whose folders are computed: a parameter to test all three from a single machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
  Windows,
  MacOs,
  /// Linux and other XDG systems.
  Unix,
}

impl Platform {
  #[must_use]
  pub const fn current() -> Self {
    if cfg!(target_os = "windows") {
      Self::Windows
    } else if cfg!(target_os = "macos") {
      Self::MacOs
    } else {
      Self::Unix
    }
  }
}

/// Base folders of the system, resolved once from the environment. No disk access.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Roots {
  pub home: PathBuf,
  /// `%LOCALAPPDATA%` (Windows).
  pub local_app_data: PathBuf,
  /// `%APPDATA%` (Windows).
  pub app_data: PathBuf,
  /// `$XDG_DATA_HOME`, otherwise `~/.local/share`.
  pub xdg_data: PathBuf,
  /// `$XDG_CONFIG_HOME`, otherwise `~/.config`.
  pub xdg_config: PathBuf,
}

impl Roots {
  #[must_use]
  pub fn from_env() -> Self {
    let home = home_dir();
    let var = |name: &str| {
      env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
    };
    Self {
      local_app_data: var("LOCALAPPDATA")
        .or_else(dirs::data_local_dir)
        .unwrap_or_else(|| home.join("AppData").join("Local")),
      app_data: var("APPDATA")
        .or_else(dirs::config_dir)
        .unwrap_or_else(|| home.join("AppData").join("Roaming")),
      xdg_data: var("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local").join("share")),
      xdg_config: var("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config")),
      home,
    }
  }

  fn mac_support(&self) -> PathBuf {
    self.home.join("Library").join("Application Support")
  }
}

/// Data folder of Riff (natif).
#[must_use]
pub fn data_dir_in(platform: Platform, roots: &Roots) -> PathBuf {
  match platform {
    Platform::Windows => roots.local_app_data.join(NATIVE_DIR_NAME),
    Platform::MacOs => roots.mac_support().join(NATIVE_DIR_NAME),
    Platform::Unix => roots.xdg_data.join(LINUX_DIR_NAME),
  }
}

/// Configuration folder of Riff (natif): same as the data folder on Windows and macOS.
#[must_use]
pub fn config_dir_in(platform: Platform, roots: &Roots) -> PathBuf {
  match platform {
    Platform::Windows | Platform::MacOs => data_dir_in(platform, roots),
    Platform::Unix => roots.xdg_config.join(LINUX_DIR_NAME),
  }
}

/// Old default data folder, the one of original Riff and Riff Tauri (and of the first Riff natif versions).
#[must_use]
pub fn previous_data_dir_in(platform: Platform, roots: &Roots) -> PathBuf {
  match platform {
    Platform::Windows => roots.local_app_data.join("Riff"),
    Platform::MacOs => roots.mac_support().join("Riff"),
    Platform::Unix => roots.home.join(".cache").join("devsize"),
  }
}

/// Old default configuration folder.
#[must_use]
pub fn previous_config_dir_in(platform: Platform, roots: &Roots) -> PathBuf {
  match platform {
    Platform::Windows | Platform::MacOs => previous_data_dir_in(platform, roots),
    Platform::Unix => roots.xdg_config.join("devsize"),
  }
}

/// Electron `userData` of original Riff: `appData` + application name (`app.setName('Riff')`, `main.js:24`).
/// Windows: checked on a machine with Riff installed; macOS and Linux: deduced from the Electron documentation.
#[must_use]
pub fn electron_user_data_dir_in(platform: Platform, roots: &Roots) -> PathBuf {
  match platform {
    Platform::Windows => roots.app_data.join("Riff"),
    Platform::MacOs => roots.mac_support().join("Riff"),
    Platform::Unix => roots.xdg_config.join("Riff"),
  }
}

pub fn default_data_dir() -> PathBuf {
  data_dir_in(Platform::current(), &Roots::from_env())
}

pub fn config_dir() -> PathBuf {
  config_dir_in(Platform::current(), &Roots::from_env())
}

/// Old default data folder (see [`previous_data_dir_in`]).
pub fn previous_data_dir() -> PathBuf {
  previous_data_dir_in(Platform::current(), &Roots::from_env())
}

/// Old default configuration folder (see [`previous_config_dir_in`]).
pub fn previous_config_dir() -> PathBuf {
  previous_config_dir_in(Platform::current(), &Roots::from_env())
}

/// Electron `userData` of original Riff (see [`electron_user_data_dir_in`]).
pub fn electron_user_data_dir() -> PathBuf {
  electron_user_data_dir_in(Platform::current(), &Roots::from_env())
}

/// `RIFF_DATA_DIR` set and non-empty: trial profile or multiple instance.
pub fn data_dir_override() -> Option<PathBuf> {
  let value = env::var("RIFF_DATA_DIR").ok()?;
  let trimmed = value.trim();
  (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
}

/// Folder of the interface state files (`storage.json`, `window-state.json`, `cache.json`, `local-covers`).
/// `RIFF_DATA_DIR` moves it along with the data: trials and multiple instances do not overwrite the real instance.
/// The `dataDir` setting of `config.json` does not move it, as in Riff.
pub fn state_dir() -> PathBuf {
  if data_dir_override().is_some() {
    resolve_data_dir()
  } else {
    config_dir()
  }
}

pub fn config_path() -> PathBuf {
  config_dir().join("config.json")
}

/// Folder of the sealed web sessions (`yt-cookies.txt`): `RIFF_DATA_DIR` if set, else the default data folder.
/// Never the `dataDir` of `config.json`: DPAPI seals per user and machine, and that folder may sit on a shared
/// disk or a synchronized one (OneDrive), where a sealed file would be unreadable elsewhere or leave the machine.
pub fn session_dir() -> PathBuf {
  match data_dir_override() {
    Some(p) => fs::canonicalize(&p).unwrap_or(p),
    None => default_data_dir(),
  }
}

/// `dataDir` of `config.json`, read once per process: a `config.json` unreadable later in the session (lock,
/// offline sync, invalid) must not send the data to the default folder. Changed only by [`remember_data_dir`].
static CONFIGURED_DATA_DIR: Mutex<Option<Option<String>>> = Mutex::new(None);
/// `config.json` exists but stayed unreadable at the first read: the configured data folder is unknown.
static CONFIG_UNREADABLE: AtomicBool = AtomicBool::new(false);
const CONFIG_READ_TRIES: u32 = 5;
const CONFIG_READ_RETRY: Duration = Duration::from_millis(100);

pub fn resolve_data_dir() -> PathBuf {
  if let Some(p) = data_dir_override() {
    return fs::canonicalize(&p).unwrap_or(p);
  }
  data_dir_from(configured_data_dir().as_deref())
}

/// `dataDir` of `config.json` as read at the first call of the process, or as set since by
/// [`crate::config::set_data_dir_config`]. `None`: default folder.
pub fn configured_data_dir() -> Option<String> {
  CONFIGURED_DATA_DIR
    .lock()
    .unwrap_or_else(PoisonError::into_inner)
    .get_or_insert_with(read_data_dir_setting)
    .clone()
}

/// `config.json` existed but could not be read when the data folder was first resolved: the default folder is used
/// for the session, and its data files must not be written over the real ones' absence.
pub fn config_unreadable() -> bool {
  CONFIG_UNREADABLE.load(Ordering::Relaxed)
}

/// A lock held for a moment (antivirus, sync client at logon) is waited for; an invalid file has no `dataDir`.
fn read_data_dir_setting() -> Option<String> {
  let path = config_path();
  for attempt in 1..=CONFIG_READ_TRIES {
    match fs::read(&path) {
      Ok(bytes) => {
        let config = serde_json::from_slice::<Value>(&bytes).ok()?;
        return normalized(config.get("dataDir")?.as_str());
      }
      Err(err) if err.kind() == io::ErrorKind::NotFound => return None,
      Err(err) if attempt == CONFIG_READ_TRIES => {
        tracing::warn!(path = %path.display(), error = %err, "config.json unreadable, default data folder for this session");
        CONFIG_UNREADABLE.store(true, Ordering::Relaxed);
      }
      Err(_) => thread::sleep(CONFIG_READ_RETRY),
    }
  }
  None
}

/// Records the `dataDir` just written to `config.json`, for the rest of the session.
pub(crate) fn remember_data_dir(configured: Option<&str>) {
  *CONFIGURED_DATA_DIR
    .lock()
    .unwrap_or_else(PoisonError::into_inner) = Some(normalized(configured));
}

fn normalized(configured: Option<&str>) -> Option<String> {
  configured
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .map(str::to_owned)
}

fn data_dir_from(configured: Option<&str>) -> PathBuf {
  configured.map_or_else(default_data_dir, PathBuf::from)
}

pub fn default_download_dir() -> PathBuf {
  if cfg!(target_os = "windows") {
    let d_drive = Path::new("D:\\");
    if d_drive.is_dir() {
      return d_drive.join("Downloads");
    }
  }
  dirs::download_dir().unwrap_or_else(|| home_dir().join("Downloads"))
}

pub fn tracks_dir() -> PathBuf {
  resolve_data_dir().join("tracks")
}

pub fn custom_lyrics_dir() -> PathBuf {
  resolve_data_dir().join("custom-lyrics")
}

pub fn thumbnails_dir() -> PathBuf {
  resolve_data_dir().join("thumbnails")
}

pub fn metadata_path() -> PathBuf {
  resolve_data_dir().join("metadata.json")
}

pub fn library_dir() -> PathBuf {
  resolve_data_dir().join("library")
}

pub fn library_path() -> PathBuf {
  resolve_data_dir().join("library.json")
}

pub fn themes_dir() -> PathBuf {
  resolve_data_dir().join("themes")
}

pub fn plugins_dir() -> PathBuf {
  resolve_data_dir().join("plugins")
}

pub fn log_dir() -> PathBuf {
  resolve_data_dir().join("logs")
}

pub fn log_path() -> PathBuf {
  log_dir().join("riff.log")
}

pub fn startup_path() -> PathBuf {
  resolve_data_dir().join("startup.json")
}

pub fn storage_path() -> PathBuf {
  state_dir().join("storage.json")
}

pub fn cache_path() -> PathBuf {
  state_dir().join("cache.json")
}

pub fn window_state_path() -> PathBuf {
  state_dir().join("window-state.json")
}

pub fn local_covers_dir() -> PathBuf {
  state_dir().join("local-covers")
}

pub fn copy_dir_contents(from_dir: &Path, to_dir: &Path) -> std::io::Result<()> {
  fs::create_dir_all(to_dir)?;
  for entry in fs::read_dir(from_dir)? {
    let entry = entry?;
    let name = entry.file_name();
    if name == "config.json" {
      continue;
    }
    let src = entry.path();
    let dest = to_dir.join(&name);
    let ft = entry.file_type()?;
    if ft.is_dir() {
      copy_dir_contents(&src, &dest)?;
    } else if ft.is_file() {
      fs::copy(&src, &dest)?;
    }
  }
  Ok(())
}

pub fn copy_data_entries(from_dir: &Path, to_dir: &Path) -> std::io::Result<()> {
  fs::create_dir_all(to_dir)?;
  for name in RIFF_DATA_ENTRIES {
    let src = from_dir.join(name);
    let Ok(meta) = fs::metadata(&src) else {
      continue;
    };
    let dest = to_dir.join(name);
    if meta.is_dir() {
      copy_dir_contents(&src, &dest)?;
    } else if meta.is_file() {
      fs::copy(&src, &dest)?;
    }
  }
  Ok(())
}

/// Second pass of a move, after the switch at `switched`: copies again each file of `from_dir` changed since the first
/// copy or created after it (a save or a download that still targeted the old folder), unless its copy in `to_dir`
/// was written since the switch.
///
/// # Errors
/// Unreadable folder or copy impossible.
pub fn copy_newer_data_entries(
  from_dir: &Path,
  to_dir: &Path,
  switched: SystemTime,
) -> io::Result<()> {
  for name in RIFF_DATA_ENTRIES {
    copy_newer(&from_dir.join(name), &to_dir.join(name), switched)?;
  }
  Ok(())
}

fn copy_newer(src: &Path, dest: &Path, switched: SystemTime) -> io::Result<()> {
  let Ok(meta) = fs::symlink_metadata(src) else {
    return Ok(());
  };
  if meta.is_dir() {
    fs::create_dir_all(dest)?;
    for entry in fs::read_dir(src)? {
      let entry = entry?;
      if entry.file_name() != "config.json" {
        copy_newer(&entry.path(), &dest.join(entry.file_name()), switched)?;
      }
    }
  } else if meta.is_file() {
    let stale = match fs::metadata(dest).and_then(|d| d.modified()) {
      Ok(copied) => copied < switched && meta.modified().is_ok_and(|changed| changed > copied),
      Err(err) => err.kind() == io::ErrorKind::NotFound,
    };
    if stale {
      fs::copy(src, dest)?;
    }
  }
  Ok(())
}

pub fn remove_data_entries(dir: &Path) {
  for name in RIFF_DATA_ENTRIES {
    let target = dir.join(name);
    if let Ok(meta) = fs::metadata(&target) {
      if meta.is_dir() {
        let _ = fs::remove_dir_all(&target);
      } else {
        let _ = fs::remove_file(&target);
      }
    }
  }
}

pub fn resolve_binary(name: &str) -> Option<PathBuf> {
  let exe = if cfg!(target_os = "windows") {
    format!("{name}.exe")
  } else {
    name.to_string()
  };
  let env_key = format!(
    "RIFF_{}",
    name
      .chars()
      .filter(|c| c.is_ascii_alphanumeric())
      .collect::<String>()
      .to_uppercase()
  );

  let mut candidates: Vec<PathBuf> = Vec::new();
  if let Ok(env_val) = env::var(&env_key)
    && !env_val.trim().is_empty()
  {
    candidates.push(PathBuf::from(env_val.trim()));
  }
  candidates.push(resolve_data_dir().join("bin").join(&exe));
  if let Ok(cur_exe) = env::current_exe()
    && let Some(exe_dir) = cur_exe.parent()
  {
    candidates.push(exe_dir.join("bin").join(&exe));
    candidates.push(exe_dir.join(&exe));
  }

  for c in candidates {
    if c.is_file() {
      return Some(c);
    }
  }

  let path_var = env::var_os("PATH").or_else(|| env::var_os("Path"))?;
  let exts: &[&str] = if cfg!(target_os = "windows") {
    &[".exe", ""]
  } else {
    &[""]
  };
  for dir in env::split_paths(&path_var) {
    for ext in exts {
      let candidate = dir.join(format!("{name}{ext}"));
      if candidate.is_file() {
        return Some(candidate);
      }
    }
  }
  None
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::test_temp::TempDir;

  fn roots() -> Roots {
    Roots {
      home: PathBuf::from("/h"),
      local_app_data: PathBuf::from("/local"),
      app_data: PathBuf::from("/roaming"),
      xdg_data: PathBuf::from("/xdg-data"),
      xdg_config: PathBuf::from("/xdg-config"),
    }
  }

  #[test]
  fn native_dirs_per_platform() {
    let r = roots();
    let dirs = |p| (data_dir_in(p, &r), config_dir_in(p, &r));
    assert_eq!(
      dirs(Platform::Windows),
      (
        PathBuf::from("/local/Riff (natif)"),
        PathBuf::from("/local/Riff (natif)")
      )
    );
    assert_eq!(
      dirs(Platform::MacOs),
      (
        PathBuf::from("/h/Library/Application Support/Riff (natif)"),
        PathBuf::from("/h/Library/Application Support/Riff (natif)")
      )
    );
    assert_eq!(
      dirs(Platform::Unix),
      (
        PathBuf::from("/xdg-data/riff-native"),
        PathBuf::from("/xdg-config/riff-native")
      )
    );
  }

  #[test]
  fn previous_and_electron_dirs_per_platform() {
    let r = roots();
    assert_eq!(
      previous_data_dir_in(Platform::Windows, &r),
      PathBuf::from("/local/Riff")
    );
    assert_eq!(
      electron_user_data_dir_in(Platform::Windows, &r),
      PathBuf::from("/roaming/Riff")
    );
    assert_eq!(
      previous_data_dir_in(Platform::MacOs, &r),
      PathBuf::from("/h/Library/Application Support/Riff")
    );
    assert_eq!(
      electron_user_data_dir_in(Platform::MacOs, &r),
      PathBuf::from("/h/Library/Application Support/Riff")
    );
    assert_eq!(
      previous_data_dir_in(Platform::Unix, &r),
      PathBuf::from("/h/.cache/devsize")
    );
    assert_eq!(
      previous_config_dir_in(Platform::Unix, &r),
      PathBuf::from("/xdg-config/devsize")
    );
    assert_eq!(
      electron_user_data_dir_in(Platform::Unix, &r),
      PathBuf::from("/xdg-config/Riff")
    );
  }

  #[test]
  fn resolve_binary_ignores_current_dir_bin() {
    let dir = TempDir::new("cwd-bin");
    let bin_dir = dir.join("bin");
    let _ = std::fs::create_dir_all(&bin_dir);
    let exe_name = if cfg!(windows) {
      "riff-fake-tool-xyz.exe"
    } else {
      "riff-fake-tool-xyz"
    };
    let fake = bin_dir.join(exe_name);
    let _ = std::fs::write(&fake, b"fake");
    let prev = env::current_dir().ok();
    let _ = env::set_current_dir(&dir);
    let found = resolve_binary("riff-fake-tool-xyz");
    if let Some(p) = prev {
      let _ = env::set_current_dir(p);
    }
    assert_eq!(found, None);
  }

  #[test]
  fn the_sealed_session_is_not_a_data_entry() {
    assert!(!RIFF_DATA_ENTRIES.contains(&"yt-cookies.txt"));
  }

  fn write_at(path: &Path, body: &[u8], at: SystemTime) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
    fs::File::options()
      .write(true)
      .open(path)
      .unwrap()
      .set_modified(at)
      .unwrap();
  }

  #[test]
  fn the_second_copy_takes_what_the_old_folder_received_and_keeps_what_the_new_one_did() {
    let tmp = TempDir::new("copy newer é");
    let (old, new) = (tmp.join("old"), tmp.join("new"));
    let copied = SystemTime::now() - Duration::from_secs(60);
    let switched = copied + Duration::from_secs(30);
    // Saved to the old folder during the copy.
    write_at(&new.join("user-data.json"), b"copy", copied);
    write_at(
      &old.join("user-data.json"),
      b"during",
      copied + Duration::from_secs(10),
    );
    // Saved to the new folder after the switch: never replaced.
    write_at(
      &new.join("library.json"),
      b"after",
      switched + Duration::from_secs(5),
    );
    write_at(
      &old.join("library.json"),
      b"stale",
      copied + Duration::from_secs(10),
    );
    // Unchanged since the copy.
    write_at(&new.join("metadata.json"), b"same", copied);
    write_at(&old.join("metadata.json"), b"same-old", copied);
    // Downloaded to the old folder during the copy.
    write_at(&old.join("tracks").join("a é.mp3"), b"audio", copied);
    write_at(&old.join("config.json"), b"{}", copied);

    copy_newer_data_entries(&old, &new, switched).unwrap();

    assert_eq!(fs::read(new.join("user-data.json")).unwrap(), b"during");
    assert_eq!(fs::read(new.join("library.json")).unwrap(), b"after");
    assert_eq!(fs::read(new.join("metadata.json")).unwrap(), b"same");
    assert_eq!(
      fs::read(new.join("tracks").join("a é.mp3")).unwrap(),
      b"audio"
    );
    assert!(!new.join("config.json").exists());
  }
}
