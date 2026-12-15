//! Changing the data folder. Without a move, the session keeps its folder and the files of the new one are kept
//! until the restart. With a move, the session switches at once and writes its indexes held in memory again there.
//! Separate binary: it changes the process environment and the process-wide data folder.

use riff_core::core::{Core, CoreConfig};
use riff_core::secrets::MemoryStore;
use riff_core::{config, paths};
use serde_json::{Map, Value, json};
use std::fs;
use std::sync::Arc;

#[path = "support/temp.rs"]
mod temp;

#[tokio::test]
async fn only_a_move_switches_the_session_and_its_indexes_follow() {
  let root = temp::TempDir::new("data-dir-change");
  // SAFETY: a single test in this binary, set before any other thread reads the environment.
  unsafe {
    std::env::set_var("LOCALAPPDATA", root.join("local"));
    std::env::set_var("APPDATA", root.join("roaming"));
    std::env::set_var("XDG_CONFIG_HOME", root.join("xdg"));
    std::env::set_var("XDG_DATA_HOME", root.join("xdg-data"));
    #[cfg(unix)]
    std::env::set_var("HOME", root.join("home"));
    std::env::remove_var("RIFF_DATA_DIR");
    std::env::set_var(
      "RIFF_KEYRING_SERVICE",
      format!("riff-rs-data-dir-change-{}", std::process::id()),
    );
  }
  let current = paths::resolve_data_dir();
  fs::create_dir_all(&current).unwrap();
  let core = Core::new(CoreConfig {
    local_base_url: "http://127.0.0.1:1".to_string(),
    secret_store: Some(Arc::new(MemoryStore::default())),
  });
  let mut library = Map::new();
  library.insert("liked".to_string(), json!({ "title": "kept" }));
  core.save_library(&library);

  let later = root.join("later");
  fs::create_dir_all(&later).unwrap();
  fs::write(later.join("library.json"), b"{\"own\":{}}").unwrap();
  assert!(riff_app::manage::change_data_dir(&later, false).is_ok());
  assert_eq!(paths::resolve_data_dir(), current);
  assert_eq!(
    config::read_config()["dataDir"],
    later.to_string_lossy().as_ref()
  );
  core.save_library(&library);
  assert_eq!(
    fs::read(later.join("library.json")).unwrap(),
    b"{\"own\":{}}"
  );

  let moved = root.join("moved");
  assert!(riff_app::manage::change_data_dir(&moved, true).is_ok());
  assert_eq!(paths::resolve_data_dir(), moved);
  assert!(!current.join("library.json").exists());
  // A save to the old folder during the copy was removed with it: the copy is stale.
  fs::write(moved.join("library.json"), b"{}").unwrap();
  core.rewrite_indexes();
  let rewritten: Value =
    serde_json::from_slice(&fs::read(moved.join("library.json")).unwrap()).unwrap();
  assert_eq!(rewritten["liked"]["title"], "kept");
}
