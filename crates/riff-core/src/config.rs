//! Configuration files, startup and tutorial.

use crate::paths::{config_path, home_dir, resolve_data_dir, startup_path};
use crate::persist::{Loaded, Store, write_atomic};
use crate::util::now_millis;
use serde_json::{Map, Value, json};
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

pub fn read_config() -> Value {
  let path = config_path();
  if let Ok(raw) = fs::read_to_string(path)
    && let Ok(parsed) = serde_json::from_str::<Value>(&raw)
    && parsed.is_object()
  {
    return parsed;
  }
  json!({})
}

static CONFIG_LOCK: Mutex<()> = Mutex::new(());

/// Read-modify-write of `config.json` under a process-wide lock. An invalid file is set aside before the
/// write; an unreadable one (lock, offline sync) is never overwritten and the update is refused.
pub fn update_config(f: impl FnOnce(&mut Map<String, Value>)) -> std::io::Result<()> {
  let _guard = CONFIG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
  let store = Store::for_path(&config_path());
  let mut map = match store.load_object(now_millis()) {
    Loaded::Missing | Loaded::SetAside(_) => Map::new(),
    Loaded::Ok(map) => map,
    Loaded::Locked => {
      return Err(std::io::Error::other(
        "config.json is unreadable and was left untouched",
      ));
    }
  };
  f(&mut map);
  let text = serde_json::to_string_pretty(&map).map_err(std::io::Error::other)?;
  let generation = store.generation();
  store.write(generation, text.as_bytes()).map(|_| ())
}

/// Replaces the whole content of `config.json`. Prefer [`update_config`], which keeps the other keys.
pub fn write_config(cfg: &Value) -> std::io::Result<()> {
  let Some(obj) = cfg.as_object() else {
    return Err(std::io::Error::new(
      std::io::ErrorKind::InvalidInput,
      "config must be a JSON object",
    ));
  };
  update_config(|map| *map = obj.clone())
}

fn set_or_remove(map: &mut Map<String, Value>, key: &str, dir: Option<&str>) {
  match dir.map(str::trim).filter(|s| !s.is_empty()) {
    Some(d) => {
      map.insert(key.to_string(), Value::String(d.to_string()));
    }
    None => {
      map.remove(key);
    }
  }
}

pub fn set_data_dir_config(dir: Option<&str>) -> std::io::Result<PathBuf> {
  update_config(|map| set_or_remove(map, "dataDir", dir))?;
  Ok(resolve_data_dir())
}

pub fn resolve_download_dir() -> Option<PathBuf> {
  let cfg = read_config();
  if let Some(configured) = cfg.get("downloadDir").and_then(Value::as_str) {
    let trimmed = configured.trim();
    if !trimmed.is_empty() {
      return Some(PathBuf::from(trimmed));
    }
  }
  None
}

pub fn set_download_dir_config(dir: Option<&str>) -> Option<PathBuf> {
  if let Err(err) = update_config(|map| set_or_remove(map, "downloadDir", dir)) {
    tracing::warn!(error = %err, "writing config.json");
  }
  resolve_download_dir()
}

fn flag(key: &str, default: bool) -> bool {
  read_config()
    .get(key)
    .and_then(Value::as_bool)
    .unwrap_or(default)
}

fn set_flag(key: &str, value: bool) {
  if let Err(err) = update_config(|map| {
    map.insert(key.to_string(), Value::Bool(value));
  }) {
    tracing::warn!(error = %err, "writing config.json");
  }
}

/// Sending texts to translation services. Off by default.
pub fn translation_enabled() -> bool {
  flag("translationEnabled", false)
}

pub fn set_translation_enabled(enabled: bool) {
  set_flag("translationEnabled", enabled);
}

/// Automatic yt-dlp check. On by default (YouTube often breaks old versions).
pub fn yt_dlp_auto_update() -> bool {
  flag("ytdlpAutoUpdate", true)
}

pub fn set_yt_dlp_auto_update(enabled: bool) {
  set_flag("ytdlpAutoUpdate", enabled);
}

pub fn read_startup_config() -> Value {
  if let Ok(raw) = fs::read_to_string(startup_path())
    && let Ok(parsed) = serde_json::from_str::<Value>(&raw)
    && parsed.is_object()
  {
    return parsed;
  }
  json!({})
}

pub fn write_startup_config(patch: &Map<String, Value>) -> bool {
  let data_dir = resolve_data_dir();
  if fs::create_dir_all(&data_dir).is_err() {
    return false;
  }
  let mut current = read_startup_config();
  if !current.is_object() {
    current = json!({});
  }
  if let Some(obj) = current.as_object_mut() {
    for (k, v) in patch {
      obj.insert(k.clone(), v.clone());
    }
  }
  serde_json::to_string(&current).is_ok_and(|s| write_atomic(&startup_path(), s.as_bytes()).is_ok())
}

pub fn tutorial_markers() -> Vec<PathBuf> {
  let primary = if cfg!(target_os = "windows") {
    PathBuf::from("C:\\Riff\\.rifftutorial")
  } else {
    home_dir().join(".rifftutorial")
  };
  let fallback = resolve_data_dir().join(".rifftutorial");
  vec![primary, fallback]
}

pub fn tutorial_done(app_version: &str) -> bool {
  for file in tutorial_markers() {
    if let Ok(content) = fs::read_to_string(file)
      && content.trim() == app_version
    {
      return true;
    }
  }
  false
}

pub fn mark_tutorial_done(app_version: &str) -> bool {
  for file in tutorial_markers() {
    if let Some(parent) = file.parent()
      && fs::create_dir_all(parent).is_ok()
      && fs::write(&file, app_version).is_ok()
    {
      return true;
    }
  }
  false
}
