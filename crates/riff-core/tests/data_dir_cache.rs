//! The `dataDir` of `config.json` is read once per process: a `config.json` that becomes unreadable or invalid in
//! the middle of the session (lock, offline sync) never sends the data to the default folder.
//! Separate binary: it changes the process environment and the process-wide cache.

use riff_core::{config, paths};

#[path = "support/temp.rs"]
mod temp;

#[test]
fn data_dir_survives_an_unreadable_config_and_follows_set_data_dir_config() {
  let root = temp::TempDir::new("data-dir-cache");
  // SAFETY: a single test in this binary, no other thread reads the environment.
  unsafe {
    std::env::set_var("LOCALAPPDATA", root.join("local"));
    std::env::set_var("APPDATA", root.join("roaming"));
    std::env::set_var("XDG_CONFIG_HOME", root.join("xdg"));
    std::env::set_var("XDG_DATA_HOME", root.join("xdg-data"));
    // macOS resolves the folders from the home folder: never the real one.
    #[cfg(unix)]
    std::env::set_var("HOME", root.join("home"));
    std::env::remove_var("RIFF_DATA_DIR");
  }
  let config_path = paths::config_path();
  std::fs::create_dir_all(config_path.parent().unwrap()).unwrap();
  let music = root.join("music");
  let body = serde_json::json!({ "dataDir": music.to_string_lossy() }).to_string();
  std::fs::write(&config_path, body).unwrap();
  assert_eq!(paths::resolve_data_dir(), music);

  std::fs::write(&config_path, b"{ truncated").unwrap();
  assert_eq!(paths::resolve_data_dir(), music, "invalid config.json");

  #[cfg(windows)]
  {
    use std::os::windows::fs::OpenOptionsExt;
    // Share mode 0: every other open fails with a sharing violation, like a sync client holding the file.
    let held = std::fs::OpenOptions::new()
      .read(true)
      .share_mode(0)
      .open(&config_path)
      .unwrap();
    assert!(std::fs::read(&config_path).is_err(), "the lock is real");
    assert_eq!(paths::resolve_data_dir(), music, "locked config.json");
    drop(held);
  }

  // The invalid file is set aside by the next update: the data folder in use is written again.
  config::update_config(|map| {
    map.insert("other".to_string(), serde_json::json!(1));
  })
  .unwrap();
  let saved = config::read_config();
  assert_eq!(saved["dataDir"], music.to_string_lossy().as_ref());
  assert_eq!(saved["other"], 1);

  let moved = root.join("moved");
  assert_eq!(
    config::set_data_dir_config(Some(&moved.to_string_lossy())).unwrap(),
    moved
  );
  assert_eq!(paths::resolve_data_dir(), moved);
  assert_eq!(
    config::set_data_dir_config(None).unwrap(),
    paths::default_data_dir()
  );
  assert!(config::read_config().get("dataDir").is_none());
  assert!(!paths::config_unreadable());
}
