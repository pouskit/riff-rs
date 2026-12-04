//! Removed Google sign-in: a config that still carries its settings loads without error. Separate binary: it
//! writes `config.json` and sets environment variables.

use riff_core::config;
use riff_core::core::{Core, CoreConfig};
use riff_core::dispatch;
use riff_core::reply::{Method, Params};
use riff_core::secrets::MemoryStore;
use serde_json::json;
use std::sync::Arc;

#[path = "support/temp.rs"]
mod temp;

#[tokio::test]
async fn config_with_the_removed_google_client_id_loads_and_its_routes_are_gone() {
  let root = temp::TempDir::new("legacy-google");
  std::fs::create_dir_all(root.join("data")).unwrap();
  // SAFETY: single-test binary, no other thread reads the environment yet.
  unsafe {
    std::env::set_var("RIFF_DATA_DIR", root.join("data"));
    std::env::set_var("LOCALAPPDATA", root.join("local"));
    std::env::set_var("XDG_CONFIG_HOME", root.join("xdg"));
    #[cfg(unix)]
    std::env::set_var("HOME", root.join("home"));
    std::env::set_var(
      "RIFF_GOOGLE_CLIENT_ID",
      "123-abc.apps.googleusercontent.com",
    );
  }
  config::write_config(&json!({
    "googleClientId": "123-abc.apps.googleusercontent.com",
    "translationEnabled": true
  }))
  .unwrap();
  let cfg = config::read_config();
  assert_eq!(cfg["translationEnabled"], json!(true));
  assert_eq!(
    cfg["googleClientId"],
    json!("123-abc.apps.googleusercontent.com")
  );
  let core = Core::new(CoreConfig {
    local_base_url: String::new(),
    secret_store: Some(Arc::new(MemoryStore::default())),
  });
  for path in [
    "/api/google-status",
    "/api/google-logout",
    "/api/google-library",
  ] {
    assert!(
      dispatch::call(&core, Method::Get, path, Params::default())
        .await
        .is_none(),
      "{path}"
    );
  }
}
