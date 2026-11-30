//! Full scenario: sentinel tokens go through the paths that log. None must remain in the log.

use bytes::Bytes;
use riff_core::core::{Core, CoreConfig};
use riff_core::logging::log_entry;
use riff_core::net::Http;
use riff_core::paths;
use riff_core::reply::{Method, Params};
use riff_core::secrets::{MemoryStore, SecretName, SecretStore};
use riff_core::services::{lastfm, spotify, translate};
use std::sync::Arc;

#[path = "support/temp.rs"]
mod temp;

const SENTINELS: [&str; 8] = [
  "SENTINEL-ACCESS",
  "SENTINEL-REFRESH",
  "SENTINEL-APIKEY",
  "SENTINEL-SECRET",
  "SENTINEL-CODE",
  "SENTINEL-TOKEN",
  "SENTINEL-DEEPL",
  "SENTINEL-SESSION",
];

#[tokio::test]
async fn no_token_or_key_reaches_the_log() {
  let root = temp::TempDir::new("log-redaction");
  std::fs::create_dir_all(root.join("data")).unwrap();
  // SAFETY: no other thread exists yet in this single-test binary.
  unsafe {
    std::env::set_var("RIFF_DATA_DIR", root.join("data"));
    std::env::set_var("LOCALAPPDATA", root.join("local"));
    std::env::set_var("XDG_CONFIG_HOME", root.join("xdg"));
    // macOS resolves the config folder from the home folder: never the real one.
    #[cfg(unix)]
    std::env::set_var("HOME", root.join("home"));
    std::env::set_var("RIFF_NET_LOG", "1");
  }
  let store = Arc::new(MemoryStore::default());
  store
    .set(
      SecretName::SpotifyAuth,
      r#"{"clientId":"0123456789abcdef0123456789abcdef","refreshToken":"SENTINEL-REFRESH"}"#,
    )
    .unwrap();
  store.set(SecretName::DeeplKey, "SENTINEL-DEEPL").unwrap();
  store
    .set(SecretName::LastfmSession, "SENTINEL-SESSION")
    .unwrap();
  let core = Core::new(CoreConfig {
    local_base_url: "http://127.0.0.1:1".to_string(),
    secret_store: Some(store),
  });

  // Messages like those the code actually writes: URL, JSON body, form, header, network error.
  log_entry(
    "ERROR",
    "GET https://api.example/x?access_token=SENTINEL-ACCESS&a=1",
  );
  log_entry(
    "ERROR",
    r#"body {"refresh_token":"SENTINEL-REFRESH","client_secret":"SENTINEL-SECRET"}"#,
  );
  log_entry(
    "ERROR",
    "grant_type=authorization_code&code=SENTINEL-CODE&client_id=abc",
  );
  log_entry("INFO", "Authorization: Bearer SENTINEL-TOKEN");
  log_entry(
    "INFO",
    "https://ws.audioscrobbler.com/2.0/?api_key=SENTINEL-APIKEY&token=SENTINEL-TOKEN",
  );
  log_entry(
    "WARN",
    "/api/audio-proxy?url=https%3A%2F%2Fh.example%2F%3Ftoken%3DSENTINEL-TOKEN",
  );
  let local = Http::local();
  if let Err(e) = local
    .get("http://127.0.0.1:9/?token=SENTINEL-TOKEN&api_key=SENTINEL-APIKEY")
    .send()
    .await
  {
    log_entry("ERROR", &format!("request failed: {e}"));
  }

  // Requests refused by the policy, with the network registry active: none leaves the machine.
  let blocked = core
    .net
    .http_client
    .get("https://evil.example/?access_token=SENTINEL-ACCESS")
    .send()
    .await;
  log_entry("ERROR", &format!("{}", blocked.err().unwrap()));

  // Routes that handle tokens, without network: responses with no expected effect here, only the log counts.
  let body = Bytes::from_static(br#"{"texts":["x"],"targetLang":"fr","apiKey":"SENTINEL-DEEPL"}"#);
  let _ = translate::translate(
    &core,
    Params {
      body,
      ..Params::default()
    },
  )
  .await;
  let body = Bytes::from_static(br#"{"artist":"","track":"","sk":"SENTINEL-SESSION"}"#);
  let _ = lastfm::lastfm(
    &core,
    Method::Post,
    "/api/lastfm/scrobble",
    Params {
      body,
      ..Params::default()
    },
  )
  .await;
  let _ = spotify::status(&core).await;
  let _ = spotify::logout(&core).await;

  let log = std::fs::read_to_string(paths::log_path()).expect("the scenario wrote to the log");
  assert!(log.lines().count() >= 8, "scenario too short:\n{log}");
  for sentinel in SENTINELS {
    assert!(
      !log.contains(sentinel),
      "{sentinel} present in the log:\n{log}"
    );
  }
}
