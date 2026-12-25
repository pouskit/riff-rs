//! Core state.

use crate::config;
use crate::events::CoreEvent;
use crate::net::system_proxy::{self, SystemProxy};
use crate::net::{Http, Yt, YtSearch, allowlist};
use crate::paths;
use crate::persist::{Loaded, Store};
use crate::privacy::clean_url;
use crate::secrets::{KeyringStore, SecretStore};
use crate::services::{spotify, stream, tools, translate};
use crate::util::now_millis;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::{Mutex as AsyncMutex, broadcast, watch};
use url::Url;

pub const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone)]
pub struct LyricsCacheEntry {
  pub text: String,
  pub is_custom: bool,
  pub instrumental: bool,
  pub source: Option<String>,
}

pub type SearchCacheEntry = (String, (u64, Vec<Value>));

/// First page of a YouTube Music radio: expiry, raw tracks and next continuation token.
pub type RadioCacheEntry = (String, (u64, Vec<Value>, Option<String>));

pub type DownloadOutcome = Option<(u16, Value)>;

/// Configuration de [`Core::new`].
#[derive(Debug, Clone, Default)]
pub struct CoreConfig {
  /// Prefix of the local URLs returned in responses, for example `http://127.0.0.1:38472`.
  pub local_base_url: String,
  /// Token vault. Default: the system vault.
  pub secret_store: Option<Arc<dyn SecretStore>>,
}

fn ensure_server_dirs() {
  translate::cleanup_i18n_dir();
  let _ = fs::create_dir_all(paths::tracks_dir());
  let _ = fs::create_dir_all(paths::custom_lyrics_dir());
  let _ = fs::create_dir_all(paths::resolve_data_dir().join("lyrics"));
  let _ = fs::create_dir_all(paths::thumbnails_dir());
  let _ = fs::create_dir_all(paths::library_dir());
}

/// Index at the first load. No file, unreadable file (left untouched, never overwritten) or invalid file
/// (set aside): empty.
fn initial_map(path: &Path) -> Map<String, Value> {
  match Store::for_path(path).load_object(now_millis()) {
    Loaded::Ok(map) => map,
    Loaded::Missing | Loaded::SetAside(_) | Loaded::Locked => Map::new(),
  }
}

/// Refreshes an in-memory index from its file. No file, unreadable file or invalid file (set aside): the
/// memory copy stays, and the next save writes it back.
fn sync_index(index: &Mutex<Map<String, Value>>, path: &Path) -> Map<String, Value> {
  let disk = match Store::for_path(path).load_object(now_millis()) {
    Loaded::Ok(map) => Some(map),
    Loaded::Missing | Loaded::SetAside(_) | Loaded::Locked => None,
  };
  match index.lock() {
    Ok(mut guard) => {
      if let Some(map) = disk {
        *guard = map;
      }
      guard.clone()
    }
    Err(_) => disk.unwrap_or_default(),
  }
}

/// Replaces an index and writes it. The generation is taken under the index lock: the write order follows the
/// order of the snapshots, a stale snapshot never replaces a newer one.
fn save_index(index: &Mutex<Map<String, Value>>, path: &Path, map: &Map<String, Value>) {
  let store = Store::for_path(path);
  let generation = match index.lock() {
    Ok(mut guard) => {
      *guard = map.clone();
      store.generation()
    }
    Err(_) => store.generation(),
  };
  let result = serde_json::to_string_pretty(map)
    .map_err(std::io::Error::other)
    .and_then(|text| store.write(generation, text.as_bytes()));
  if let Err(err) = result {
    tracing::warn!(path = %path.display(), error = %err, "writing JSON file");
  }
}

/// HTTP clients and active proxy.
pub struct NetState {
  pub http_client: Http,
  pub yt: Yt,
  pub yt_search: YtSearch,
  pub image_client: Http,
  pub server_active_proxy: Mutex<String>,
  /// Proxy of the machine, for what escapes the clients above: covers and yt-dlp.
  pub system_proxy: Option<Arc<SystemProxy>>,
  cover_client: OnceLock<Http>,
}

impl NetState {
  /// Error of a page that could not reach its service.
  #[must_use]
  pub fn offline_error(&self) -> &'static str {
    system_proxy::offline_error(self.system_proxy.as_deref())
  }

  /// Client of a cover: the known image hosts go through the proxy of the machine when it serves them.
  #[must_use]
  pub fn images_for(&self, url: &Url) -> &Http {
    match &self.system_proxy {
      Some(proxy)
        if url.host_str().is_some_and(allowlist::is_cover_host) && proxy.for_url(url).is_some() =>
      {
        self
          .cover_client
          .get_or_init(|| Http::covers(Arc::clone(proxy)))
      }
      _ => &self.image_client,
    }
  }
}

/// In-memory caches.
pub struct CacheState {
  pub album_cache: Mutex<Vec<(String, (u64, Value))>>,
  /// Explore pages: request, then time of the answer and answer.
  pub explore_cache: Mutex<Vec<(String, (u64, Value))>>,
  pub artist_cache: Mutex<Vec<(String, Value)>>,
  pub search_cache: Mutex<Vec<SearchCacheEntry>>,
  pub radio_cache: Mutex<Vec<RadioCacheEntry>>,
  pub stream_url_cache: Mutex<Vec<(String, (u64, Value))>>,
  pub thumb_host_fails: Mutex<HashMap<String, u64>>,
  pub lyrics_cache: Mutex<HashMap<String, LyricsCacheEntry>>,
}

/// Library and metadata index.
pub struct LibraryState {
  pub library_index: Mutex<Map<String, Value>>,
  pub track_metadata_index: Mutex<Map<String, Value>>,
}

/// Ongoing playback and downloads.
pub struct PlaybackState {
  pub stream_inflight: Mutex<HashMap<String, watch::Receiver<stream::InflightValue>>>,
  pub prefetching: Mutex<HashSet<String>>,
  pub download_inflight: Mutex<HashMap<String, watch::Receiver<DownloadOutcome>>>,
  pub current_app_state: Mutex<Value>,
}

/// Service sessions and tokens.
pub struct AuthState {
  pub secrets: Arc<dyn SecretStore>,
  pub spotify: Mutex<spotify::SpotifyShared>,
  pub spotify_refresh: AsyncMutex<()>,
  pub sc_client_id: Mutex<(String, u64)>,
  pub sc_refresh: AsyncMutex<()>,
}

/// Shared state of all core operations.
pub struct Core {
  pub net: NetState,
  pub caches: CacheState,
  pub library: LibraryState,
  pub playback: PlaybackState,
  pub auth: AuthState,
  pub tools: Mutex<tools::ToolsState>,
  events: broadcast::Sender<CoreEvent>,
  local_base_url: String,
}

impl Core {
  #[must_use]
  pub fn new(config: CoreConfig) -> Arc<Self> {
    ensure_server_dirs();
    Arc::new(Self {
      net: NetState {
        http_client: Http::service(),
        yt: Yt::default(),
        yt_search: YtSearch::default(),
        image_client: Http::public_image(),
        server_active_proxy: Mutex::new(String::new()),
        system_proxy: Some(system_proxy::shared()),
        cover_client: OnceLock::new(),
      },
      caches: CacheState {
        album_cache: Mutex::new(Vec::new()),
        explore_cache: Mutex::new(Vec::new()),
        artist_cache: Mutex::new(Vec::new()),
        search_cache: Mutex::new(Vec::new()),
        radio_cache: Mutex::new(Vec::new()),
        stream_url_cache: Mutex::new(Vec::new()),
        thumb_host_fails: Mutex::new(HashMap::new()),
        lyrics_cache: Mutex::new(HashMap::new()),
      },
      library: LibraryState {
        library_index: Mutex::new(initial_map(&paths::library_path())),
        track_metadata_index: Mutex::new(initial_map(&paths::metadata_path())),
      },
      playback: PlaybackState {
        stream_inflight: Mutex::new(HashMap::new()),
        prefetching: Mutex::new(HashSet::new()),
        download_inflight: Mutex::new(HashMap::new()),
        current_app_state: Mutex::new(json!({})),
      },
      auth: AuthState {
        secrets: config
          .secret_store
          .unwrap_or_else(|| Arc::new(KeyringStore::default())),
        spotify: Mutex::new(spotify::SpotifyShared::default()),
        spotify_refresh: AsyncMutex::new(()),
        sc_client_id: Mutex::new((String::new(), 0)),
        sc_refresh: AsyncMutex::new(()),
      },
      tools: Mutex::new(tools::ToolsState::new()),
      events: broadcast::channel(64).0,
      local_base_url: config.local_base_url,
    })
  }

  /// Prefix of the local URLs.
  #[must_use]
  pub fn local_base_url(&self) -> &str {
    &self.local_base_url
  }

  /// Local URL of the given path.
  #[must_use]
  pub fn local_url(&self, path: &str) -> String {
    format!("{}{path}", self.local_base_url)
  }

  /// True if the user agreed to send texts to a translation service (DeepL, Google). False by default.
  #[must_use]
  pub fn translation_enabled(&self) -> bool {
    config::translation_enabled()
  }

  /// Enables or disables sending texts to translation services, and remembers the choice.
  pub fn set_translation_enabled(&self, enabled: bool) {
    config::set_translation_enabled(enabled);
  }

  /// Subscription to core events.
  #[must_use]
  pub fn subscribe(&self) -> broadcast::Receiver<CoreEvent> {
    self.events.subscribe()
  }

  pub(crate) fn publish(&self, event: CoreEvent) {
    let _ = self.events.send(event);
  }

  /// Last application state received.
  #[must_use]
  pub fn current_app_state(&self) -> Value {
    self
      .playback
      .current_app_state
      .lock()
      .map(|g| g.clone())
      .unwrap_or_else(|_| json!({}))
  }

  pub fn get_album_cache(&self, key: &str) -> Option<Value> {
    let now = now_millis();
    let mut guard = self.caches.album_cache.lock().ok()?;
    if let Some(pos) = guard.iter().position(|(k, _)| k == key) {
      let (_, (expires, val)) = &guard[pos];
      if now > *expires {
        guard.remove(pos);
        return None;
      }
      return Some(val.clone());
    }
    None
  }

  pub fn set_album_cache(&self, key: &str, data: Value) {
    let expires = now_millis() + 15 * 60 * 1000;
    if let Ok(mut guard) = self.caches.album_cache.lock() {
      if let Some(pos) = guard.iter().position(|(k, _)| k == key) {
        guard.remove(pos);
      } else if guard.len() >= 100 {
        guard.remove(0);
      }
      guard.push((key.to_string(), (expires, data)));
    }
  }

  pub fn save_track_metadata_entry(&self, clean_id: &str, extra: Map<String, Value>) {
    if clean_id.is_empty() {
      return;
    }
    let mut meta_map = self.sync_metadata_from_disk();
    let mut entry = meta_map
      .get(clean_id)
      .and_then(Value::as_object)
      .cloned()
      .unwrap_or_default();
    for (k, v) in extra {
      let v = match (k.as_str(), v.as_str()) {
        ("url", Some(url)) => Value::String(clean_url(url)),
        _ => v,
      };
      entry.insert(k, v);
    }
    entry.insert("lastPlayed".to_string(), json!(now_millis()));
    meta_map.insert(clean_id.to_string(), Value::Object(entry));
    self.save_metadata(&meta_map);
  }

  pub fn sync_library_from_disk(&self) -> Map<String, Value> {
    sync_index(&self.library.library_index, &paths::library_path())
  }

  pub fn save_library(&self, map: &Map<String, Value>) {
    save_index(&self.library.library_index, &paths::library_path(), map);
  }

  pub fn sync_metadata_from_disk(&self) -> Map<String, Value> {
    sync_index(&self.library.track_metadata_index, &paths::metadata_path())
  }

  pub fn save_metadata(&self, map: &Map<String, Value>) {
    save_index(
      &self.library.track_metadata_index,
      &paths::metadata_path(),
      map,
    );
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::test_temp::TempDir;

  #[test]
  fn an_invalid_file_mid_session_keeps_the_memory_index_and_the_next_save_restores_it() {
    let tmp = TempDir::new("sync é ü");
    let path = tmp.join("library é.json");
    let mut valid = Map::new();
    valid.insert("a".to_string(), json!(1));
    let index = Mutex::new(valid.clone());
    fs::write(&path, b"{ not json").unwrap();
    assert_eq!(sync_index(&index, &path), valid);
    assert_eq!(*index.lock().unwrap(), valid);
    save_index(&index, &path, &valid);
    let saved: Map<String, Value> = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved, valid);
  }

  #[test]
  fn the_first_load_of_an_invalid_file_gives_an_empty_index() {
    let tmp = TempDir::new("initial é ü");
    let path = tmp.join("library.json");
    fs::write(&path, b"[1]").unwrap();
    assert!(initial_map(&path).is_empty());
  }
}
