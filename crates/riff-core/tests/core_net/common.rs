//! Environment and replay transports shared by the tests of this binary.

use bytes::Bytes;
use riff_core::core::{Core, CoreConfig};
use riff_core::net::replay::{self, Fixture, Replay};
use riff_core::net::{Family, Http, Yt, YtSearch};
use riff_core::reply::{CoreResult, Params, Reply};
use riff_core::secrets::{MemoryStore, SecretStore};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Once};
use std::time::Duration;
use url::Url;

use crate::temp::SharedDir;

/// Root folder of the binary: data, config, empty fixtures. The variables are set only once.
pub fn root() -> PathBuf {
  static DIR: SharedDir = SharedDir::new("core-net");
  static ENV: Once = Once::new();
  let dir = DIR.path();
  ENV.call_once(|| {
    // SAFETY: `call_once` blocks the other tests until the variables are set; this binary has no
    // other thread that reads the environment before the first call to `root`.
    unsafe {
      std::env::set_var("RIFF_DATA_DIR", dir.join("data"));
      std::env::set_var("LOCALAPPDATA", dir.join("local"));
      std::env::set_var("XDG_CONFIG_HOME", dir.join("xdg"));
      // macOS resolves the config folder from the home folder: never the real one.
      #[cfg(unix)]
      std::env::set_var("HOME", dir.join("home"));
      std::env::set_var(
        "RIFF_KEYRING_SERVICE",
        format!("riff-rs-core-net-{}", std::process::id()),
      );
      std::env::set_var("RIFF_YTDLP", dir.join("tools/yt-dlp"));
      std::env::set_var("RIFF_FFMPEG", dir.join("tools/ffmpeg"));
      // A client built without explicit replay fails (empty folder) instead of going onto the network.
      std::env::set_var("RIFF_HTTP_FIXTURES", dir.join("no-fixtures"));
      std::env::remove_var("RIFF_HTTP_RECORD");
      std::env::remove_var("RIFF_LASTFM_KEY");
      std::env::remove_var("RIFF_LASTFM_SECRET");
    }
  });
  DIR.lease(|dir| {
    std::fs::create_dir_all(dir.join("no-fixtures")).expect("folder");
    std::fs::create_dir_all(dir.join("tools")).expect("folder");
    for tool in ["yt-dlp", "ffmpeg"] {
      std::fs::write(dir.join("tools").join(tool), [0u8; 4]).expect("faux outil");
    }
    let config = riff_core::paths::config_path();
    std::fs::create_dir_all(config.parent().expect("parent")).expect("config folder");
    std::fs::write(
      config,
      serde_json::json!({ "downloadDir": dir.join("downloads") }).to_string(),
    )
    .expect("config");
  })
}

/// Recorded fixtures of the repository.
pub fn recorded_dir() -> PathBuf {
  Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/http")
}

fn temp_dir() -> PathBuf {
  static N: AtomicU32 = AtomicU32::new(0);
  let dir = root().join(format!("replay-{}", N.fetch_add(1, Ordering::Relaxed)));
  std::fs::create_dir_all(&dir).expect("folder");
  dir
}

/// `Core` whose three clients replay `dir`, with no recording possible.
pub fn core_with(dir: &Path) -> Arc<Core> {
  core_with_store(dir, Arc::new(MemoryStore::default()))
}

/// Like [`core_with`], with the given secrets vault.
pub fn core_with_store(dir: &Path, store: Arc<dyn SecretStore>) -> Arc<Core> {
  core_with_transport(store, Replay::new(dir))
}

fn core_with_transport(store: Arc<dyn SecretStore>, transport: Replay) -> Arc<Core> {
  root();
  let mut core = Core::new(CoreConfig {
    local_base_url: "http://127.0.0.1:1234".to_string(),
    secret_store: Some(store),
  });
  let replay = || transport.clone().recording(false);
  let state = &mut Arc::get_mut(&mut core).expect("Core not shared").net;
  state.http_client = state.http_client.with_replay(replay());
  state.yt = Yt::with_clients(
    Http::stream(Family::V4).with_replay(replay()),
    Http::stream(Family::V6).with_replay(replay()),
  );
  state.yt_search = YtSearch::with_clients(
    Http::service_on(Family::V4).with_replay(replay()),
    Http::service_on(Family::V6).with_replay(replay()),
  );
  state.image_client = state.image_client.with_replay(replay());
  state.translate_client = state.translate_client.with_replay(replay());
  // Never the proxy of the machine that runs the tests.
  state.system_proxy = None;
  let _ = replay::take_misses();
  let _ = replay::take_requests();
  core
}

/// Vault that refuses every operation, for the read, write and delete error paths.
#[derive(Debug)]
pub struct BrokenStore;

impl SecretStore for BrokenStore {
  fn get(
    &self,
    _: riff_core::secrets::SecretName,
  ) -> Result<Option<String>, riff_core::secrets::SecretError> {
    Err(riff_core::secrets::SecretError("broken test vault".into()))
  }
  fn set(
    &self,
    _: riff_core::secrets::SecretName,
    _: &str,
  ) -> Result<(), riff_core::secrets::SecretError> {
    Err(riff_core::secrets::SecretError("broken test vault".into()))
  }
  fn delete(
    &self,
    _: riff_core::secrets::SecretName,
  ) -> Result<(), riff_core::secrets::SecretError> {
    Err(riff_core::secrets::SecretError("broken test vault".into()))
  }
}

/// Offline `Core` whose vault always fails.
pub fn core_broken_vault() -> Arc<Core> {
  core_with_store(&temp_dir(), Arc::new(BrokenStore))
}

/// Recorded responses.
pub fn core_recorded() -> Arc<Core> {
  core_with(&recorded_dir())
}

/// Network unavailable: no fixture, every request fails with "no fixture".
pub fn core_offline() -> Arc<Core> {
  core_with(&temp_dir())
}

/// Writes a handwritten 500 response for each `(method, URL)` and returns the `Core` that replays it.
pub fn core_http_500(requests: &[(&str, &str)]) -> Arc<Core> {
  let dir = temp_dir();
  for (method, url) in requests {
    write_fixture(
      &dir,
      method,
      url,
      500,
      "Internal Server Error",
      "text/plain",
    );
  }
  core_with(&dir)
}

/// Handwritten fixture (format of `Fixture`, `recorded_at` says so). The request body is empty.
pub fn write_fixture(
  dir: &Path,
  method: &str,
  url: &str,
  status: u16,
  body: &str,
  content_type: &str,
) {
  let parsed = Url::parse(url).expect("URL");
  let path = replay::fixture_path(dir, method, &parsed, b"");
  std::fs::create_dir_all(path.parent().expect("parent")).expect("folder");
  let fixture = Fixture {
    recorded_at: "handwritten".to_string(),
    method: method.to_string(),
    url: url.to_string(),
    body_sha256: String::new(),
    status,
    headers: BTreeMap::from([("content-type".to_string(), content_type.to_string())]),
    final_url: None,
    body: Some(body.to_string()),
    body_base64: None,
  };
  std::fs::write(&path, serde_json::to_vec_pretty(&fixture).expect("JSON")).expect("fixture");
}

/// `Core` that replays a folder of fixtures handwritten by `build`.
pub fn core_hand_written(build: impl FnOnce(&Path)) -> Arc<Core> {
  let dir = temp_dir();
  build(&dir);
  core_with(&dir)
}

/// Like [`core_hand_written`], every answer coming after `latency`: concurrent calls overlap.
pub fn core_hand_written_slow(latency: Duration, build: impl FnOnce(&Path)) -> Arc<Core> {
  let dir = temp_dir();
  build(&dir);
  core_with_transport(
    Arc::new(MemoryStore::default()),
    Replay::new(&dir).latency(latency),
  )
}

/// Like [`core_hand_written`], with one folder of YouTube stream answers per address family: `build` receives the
/// IPv4 one (read by the other clients too) then the IPv6 one.
pub fn core_by_family(build: impl FnOnce(&Path, &Path)) -> Arc<Core> {
  let dir = temp_dir();
  let (v4, v6) = (dir.join("v4"), dir.join("v6"));
  std::fs::create_dir_all(&v4).expect("folder");
  std::fs::create_dir_all(&v6).expect("folder");
  build(&v4, &v6);
  let mut core = core_with(&v4);
  let replay = |dir: &Path| Replay::new(dir).recording(false);
  Arc::get_mut(&mut core).expect("Core not shared").net.yt = Yt::with_clients(
    Http::stream(Family::V4).with_replay(replay(&v4)),
    Http::stream(Family::V6).with_replay(replay(&v6)),
  );
  core
}

/// Like [`core_hand_written`], with separate folders for the clients that retry a refused YouTube Music search:
/// `build` receives the usual one, then the IPv4 one (`v4`) and the IPv6 one (`v6`).
pub fn core_search_families(build: impl FnOnce(&Path, &Path, &Path)) -> Arc<Core> {
  let dir = temp_dir();
  let (main, v4, v6) = (dir.join("main"), dir.join("v4"), dir.join("v6"));
  for folder in [&main, &v4, &v6] {
    std::fs::create_dir_all(folder).expect("folder");
  }
  build(&main, &v4, &v6);
  let mut core = core_with(&main);
  let replay = |dir: &Path| Replay::new(dir).recording(false);
  Arc::get_mut(&mut core)
    .expect("Core not shared")
    .net
    .yt_search = YtSearch::with_clients(
    Http::service_on(Family::V4).with_replay(replay(&v4)),
    Http::service_on(Family::V6).with_replay(replay(&v6)),
  );
  core
}

/// Requests replayed by this thread since the last read, as `folder METHOD url`.
pub fn requests() -> Vec<String> {
  replay::take_requests()
}

/// Like [`core_hand_written`], with every answer coming after `latency` (use a paused clock).
pub fn core_slow(latency: Duration, build: impl FnOnce(&Path)) -> Arc<Core> {
  let dir = temp_dir();
  build(&dir);
  core_with_transport(
    Arc::new(MemoryStore::default()),
    Replay::new(&dir).latency(latency),
  )
}

/// Missing fixtures seen by this thread since the last read.
pub fn misses() -> Vec<String> {
  replay::take_misses()
}

pub fn query(pairs: &[(&str, &str)]) -> Params {
  Params {
    query: pairs
      .iter()
      .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
      .collect::<HashMap<_, _>>(),
    ..Params::default()
  }
}

pub fn body(json: &str) -> Params {
  Params {
    body: Bytes::copy_from_slice(json.as_bytes()),
    ..Params::default()
  }
}

/// Status and JSON body of a core response. A core error becomes `(status, {"error": ...})`.
pub fn json_of(result: CoreResult) -> (u16, Value) {
  match result {
    Ok(Reply::Json { status, body }) => (status, body),
    Ok(other) => panic!("expected Reply::Json, got {other:?}"),
    Err(err) => (
      err.status(),
      serde_json::json!({ "error": err.to_string() }),
    ),
  }
}

/// Like [`write_fixture`], for a request with a body (POST): `request_body` is the exact byte sent by the code.
pub fn write_fixture_with_body(
  dir: &Path,
  method: &str,
  url: &str,
  request_body: &[u8],
  status: u16,
  body: &str,
  content_type: &str,
) {
  let parsed = Url::parse(url).expect("URL");
  let path = replay::fixture_path(dir, method, &parsed, request_body);
  std::fs::create_dir_all(path.parent().expect("parent")).expect("folder");
  let fixture = Fixture {
    recorded_at: "handwritten".to_string(),
    method: method.to_string(),
    url: url.to_string(),
    body_sha256: String::new(),
    status,
    headers: BTreeMap::from([("content-type".to_string(), content_type.to_string())]),
    final_url: None,
    body: Some(body.to_string()),
    body_base64: None,
  };
  std::fs::write(&path, serde_json::to_vec_pretty(&fixture).expect("JSON")).expect("fixture");
}

/// Status and text of a `Reply::Text` response.
pub fn text_of(result: CoreResult) -> (u16, String) {
  match result {
    Ok(Reply::Text { status, text }) => (status, text),
    other => panic!("expected Reply::Text, got {other:?}"),
  }
}

/// Mutual exclusion of the tests that change the global translation setting (shared config file).
pub async fn translation_setting(enabled: bool) -> tokio::sync::MutexGuard<'static, ()> {
  static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
  let guard = LOCK.lock().await;
  root();
  riff_core::config::set_translation_enabled(enabled);
  guard
}

/// Status, headers and complete body of a `Reply::Stream` response.
pub async fn stream_of(result: CoreResult) -> (u16, Vec<(String, String)>, Vec<u8>) {
  use futures_util::StreamExt;
  match result {
    Ok(Reply::Stream {
      status,
      headers,
      mut body,
    }) => {
      let mut bytes = Vec::new();
      while let Some(chunk) = body.next().await {
        bytes.extend_from_slice(&chunk.expect("morceau"));
      }
      (status, headers, bytes)
    }
    other => panic!("expected Reply::Stream, got {other:?}"),
  }
}

/// Offline `Core` whose vault is provided (for example pre-filled).
pub fn core_offline_with_store(store: Arc<dyn SecretStore>) -> Arc<Core> {
  core_with_store(&temp_dir(), store)
}
