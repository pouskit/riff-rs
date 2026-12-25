//! Local library and offline cache.

use crate::core::{Core, MAX_BODY_BYTES};
use crate::paths;
use crate::persist;
use crate::reply::{CoreResult, Params, json_response, serve_file_with_range, text_response};
use crate::util::{clean_track_id, is_truthy, lyrics_key, value_to_string};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

pub fn find_cached_file(track_id: &str) -> Option<PathBuf> {
  let clean_id = clean_track_id(track_id);
  let tracks_dir = paths::tracks_dir();
  for ext in [".opus", ".webm", ".m4a", ".mp3"] {
    let file_path = tracks_dir.join(format!("{clean_id}{ext}"));
    if let Ok(meta) = fs::metadata(&file_path)
      && meta.is_file()
      && meta.len() > 60_000
    {
      return Some(file_path);
    }
  }
  None
}

pub fn library_mime_type(ext: &str) -> &'static str {
  match ext.to_ascii_lowercase().as_str() {
    "mp3" | ".mp3" => "audio/mpeg",
    "wav" | ".wav" => "audio/wav",
    "flac" | ".flac" => "audio/flac",
    "opus" | ".opus" => "audio/ogg; codecs=opus",
    "ogg" | ".ogg" | "oga" | ".oga" => "audio/ogg",
    "m4a" | ".m4a" => "audio/mp4",
    "aac" | ".aac" => "audio/aac",
    "aif" | ".aif" | "aiff" | ".aiff" => "audio/aiff",
    "webm" | ".webm" | "weba" | ".weba" => "audio/webm",
    _ => "audio/mpeg",
  }
}

pub fn local_track_mime_type(ext: &str) -> &'static str {
  match ext.to_ascii_lowercase().as_str() {
    "opus" | ".opus" => "audio/ogg; codecs=opus",
    "webm" | ".webm" => "audio/webm",
    "m4a" | ".m4a" => "audio/mp4",
    "mp3" | ".mp3" => "audio/mpeg",
    _ => "audio/mpeg",
  }
}

/// Path of the file of a `library.json` entry, only if its name is a valid library file name:
/// the entry comes from a file on disk and must not reach outside `lib_dir`.
fn library_entry_file(lib_dir: &Path, entry_file: &str) -> Option<PathBuf> {
  is_valid_library_file_name(entry_file).then(|| lib_dir.join(entry_file))
}

pub fn is_valid_library_file_name(file: &str) -> bool {
  let Some(rest) = file.strip_prefix("local_") else {
    return false;
  };
  let Some((hex_part, ext_part)) = rest.split_once('.') else {
    return false;
  };
  if hex_part.len() != 12
    || !hex_part
      .chars()
      .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
  {
    return false;
  }
  !ext_part.is_empty()
    && ext_part
      .chars()
      .all(|c: char| c.is_ascii_digit() || c.is_ascii_lowercase())
}

pub async fn local_track(core: &Core, params: Params) -> CoreResult {
  let (query, headers) = (&params.query, &params.headers);
  let track_id = query.get("id").map(String::as_str).unwrap_or("");
  let clean_id = clean_track_id(track_id);
  let mut file_path = find_cached_file(&clean_id);

  if file_path.is_none() {
    let meta_map = core.sync_metadata_from_disk();
    let tracks_dir = paths::tracks_dir();
    for (cid, meta) in &meta_map {
      let title_matches = meta
        .get("title")
        .and_then(Value::as_str)
        .map(|t| clean_track_id(t) == clean_id)
        .unwrap_or(false);
      if cid == &clean_id || title_matches {
        for ext in [".opus", ".webm", ".m4a", ".mp3"] {
          let fp = tracks_dir.join(format!("{cid}{ext}"));
          if fp.is_file() {
            file_path = Some(fp);
            break;
          }
        }
      }
      if file_path.is_some() {
        break;
      }
    }
  }

  let Some(path) = file_path else {
    return text_response(404, "File not found in local cache");
  };

  let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("mp3");
  let content_type = local_track_mime_type(ext);
  serve_file_with_range(
    &path,
    headers,
    content_type,
    "File not found in local cache",
    500,
    "Error reading local file",
  )
}

pub async fn library_remove(core: &Core, params: Params) -> CoreResult {
  let (query, body) = (&params.query, &params.body);
  if body.len() > MAX_BODY_BYTES {
    return json_response(
      413,
      &json!({ "success": false, "error": "payload too large" }),
    );
  }
  let text = std::str::from_utf8(body).unwrap_or("");
  let json_input = if text.is_empty() { "{}" } else { text };
  let payload = match serde_json::from_str::<Value>(json_input) {
    Ok(v) => v,
    Err(err) => {
      return json_response(400, &json!({ "success": false, "error": err.to_string() }));
    }
  };

  let mut lib_map = core.sync_library_from_disk();
  let lib_dir = paths::library_dir();

  if is_truthy(payload.get("clearAll")) {
    if let Ok(entries) = fs::read_dir(&lib_dir) {
      for entry in entries.filter_map(|e| e.ok()) {
        let _ = fs::remove_file(entry.path());
      }
    }
    lib_map.clear();
    core.save_library(&lib_map);
  } else if let Some(ids) = payload.get("ids").and_then(Value::as_array) {
    for id_val in ids {
      let id = value_to_string(Some(id_val));
      if !id.is_empty()
        && let Some(removed) = lib_map.remove(&id)
        && let Some(file_name) = removed.get("file").and_then(Value::as_str)
        && let Some(full_path) = library_entry_file(&lib_dir, file_name)
      {
        let _ = fs::remove_file(full_path);
      }
    }
    core.save_library(&lib_map);
  } else {
    let payload_id = value_to_string(payload.get("id"));
    let id = if !payload_id.is_empty() {
      payload_id
    } else {
      query.get("id").cloned().unwrap_or_default()
    };
    if !id.is_empty()
      && let Some(removed) = lib_map.remove(&id)
    {
      if let Some(file_name) = removed.get("file").and_then(Value::as_str)
        && let Some(full_path) = library_entry_file(&lib_dir, file_name)
      {
        let _ = fs::remove_file(full_path);
      }
      core.save_library(&lib_map);
    }
  }

  json_response(200, &json!({ "success": true }))
}

pub async fn save_custom_lyrics(core: &Core, params: Params) -> CoreResult {
  let (query, body) = (&params.query, &params.body);
  if body.len() > MAX_BODY_BYTES {
    return json_response(
      413,
      &json!({ "success": false, "error": "payload too large" }),
    );
  }
  let title = query.get("title").map(String::as_str).unwrap_or("");
  let artist = query.get("artist").map(String::as_str).unwrap_or("");
  let text = std::str::from_utf8(body).unwrap_or("");
  let payload = match serde_json::from_str::<Value>(text) {
    Ok(v) if v.is_object() || v.is_array() || v.is_string() || v.is_number() || v.is_boolean() => v,
    Ok(_) => {
      return json_response(
        500,
        &json!({ "success": false, "error": "Cannot destructure property 'lyrics' of 'JSON.parse(...)' as it is null." }),
      );
    }
    Err(err) => {
      return json_response(500, &json!({ "success": false, "error": err.to_string() }));
    }
  };

  let Some(lyrics) = payload.get("lyrics").and_then(Value::as_str) else {
    return json_response(
      400,
      &json!({ "success": false, "error": "No lyrics provided" }),
    );
  };

  let dir = paths::custom_lyrics_dir();
  let _ = fs::create_dir_all(&dir);
  let custom_path = dir.join(format!("{}.lrc", lyrics_key(title, artist)));
  if let Err(err) = persist::write_atomic(&custom_path, lyrics.as_bytes()) {
    return json_response(500, &json!({ "success": false, "error": err.to_string() }));
  }

  if let Ok(mut cache) = core.caches.lyrics_cache.lock() {
    cache.clear();
  }
  json_response(200, &json!({ "success": true }))
}
