//! Configuration files and startup.

use crate::paths::{config_path, configured_data_dir, resolve_data_dir, startup_path};
use crate::persist::{parse_object, update_object};
use serde_json::{Map, Value};
use std::fs;
use std::path::{Path, PathBuf};

/// Root object of a JSON file, empty if it is missing or invalid.
fn read_object(path: &Path) -> Value {
  let object = fs::read(path).ok().and_then(|bytes| parse_object(&bytes));
  Value::Object(object.unwrap_or_default())
}

pub fn read_config() -> Value {
  read_object(&config_path())
}

/// Read-modify-write of `config.json`, see [`update_object`].
pub fn update_config(f: impl FnOnce(&mut Map<String, Value>)) -> std::io::Result<()> {
  let data_dir = configured_data_dir();
  update_object(&config_path(), |map| {
    // A `config.json` set aside during the session must not lose the data folder in use at the next launch.
    if let Some(dir) = data_dir
      && !map.contains_key("dataDir")
    {
      map.insert("dataDir".to_string(), Value::String(dir));
    }
    f(map);
  })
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

/// Writes `dataDir` for the next launch only: the session keeps writing its current folder, and the files already in
/// the new one are not replaced before the restart.
pub fn set_data_dir_at_next_launch(dir: Option<&str>) -> std::io::Result<()> {
  update_config(|map| set_or_remove(map, "dataDir", dir))
}

pub fn set_data_dir_config(dir: Option<&str>) -> std::io::Result<PathBuf> {
  update_config(|map| set_or_remove(map, "dataDir", dir))?;
  crate::paths::remember_data_dir(dir);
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

/// The former default downloads folders were looked at, once for the profile: after "Reset", the music folder stays.
pub fn download_dir_settled() -> bool {
  flag("downloadDirSettled", false)
}

pub fn settle_download_dir() {
  set_flag("downloadDirSettled", true);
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
  read_object(&startup_path())
}

pub fn write_startup_config(patch: &Map<String, Value>) -> bool {
  update_object(&startup_path(), |map| {
    for (k, v) in patch {
      map.insert(k.clone(), v.clone());
    }
  })
  .is_ok()
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::test_temp::TempDir;
  use serde_json::json;

  #[test]
  fn a_bom_does_not_hide_the_settings_and_anything_else_reads_as_empty() {
    let dir = TempDir::new("config");
    let path = dir.join("config.json");
    assert_eq!(read_object(&path), json!({}), "missing");
    for (content, expected) in [
      (
        &b"\xEF\xBB\xBF{\"downloadDir\":\"D:/Music\"}"[..],
        json!({ "downloadDir": "D:/Music" }),
      ),
      (
        b"{\"downloadDir\":\"D:/Music\"}",
        json!({ "downloadDir": "D:/Music" }),
      ),
      (b"[1]", json!({})),
      (b"{ broken", json!({})),
    ] {
      fs::write(&path, content).unwrap();
      assert_eq!(read_object(&path), expected);
    }
  }
}
