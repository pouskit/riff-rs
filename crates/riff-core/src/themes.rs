use crate::paths;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ThemeIndexEntry {
  id: String,
  name: String,
  enabled: bool,
}

fn ensure_dir() -> PathBuf {
  let dir = paths::themes_dir();
  let _ = fs::create_dir_all(&dir);
  dir
}

fn index_file() -> PathBuf {
  paths::themes_dir().join("index.json")
}

fn sanitize_theme_id(id: &str) -> Option<String> {
  let trimmed = id.trim();
  if trimmed.is_empty() || trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains("..")
  {
    return None;
  }
  Some(trimmed.to_string())
}

fn read_index_entries() -> Vec<ThemeIndexEntry> {
  let Ok(raw) = fs::read_to_string(index_file()) else {
    return Vec::new();
  };
  serde_json::from_str::<Vec<ThemeIndexEntry>>(&raw).unwrap_or_default()
}

fn read_list() -> Vec<Value> {
  let dir = ensure_dir();
  let entries = read_index_entries();
  let mut out = Vec::new();
  for item in entries {
    let Some(safe_id) = sanitize_theme_id(&item.id) else {
      continue;
    };
    let css_path = dir.join(format!("{safe_id}.css"));
    if let Ok(css) = fs::read_to_string(&css_path) {
      out.push(json!({
        "id": safe_id,
        "name": item.name,
        "enabled": item.enabled,
        "css": css,
      }));
    }
  }
  out
}

pub fn list_themes() -> Vec<Value> {
  read_list()
}
