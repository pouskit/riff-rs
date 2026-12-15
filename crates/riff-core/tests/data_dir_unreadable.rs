//! A `config.json` locked when the data folder is first resolved: the default folder is used for the whole session
//! and flagged, never a mix of both folders once the lock is released.
//! Separate binary: it changes the process environment and the process-wide cache.

#[cfg(windows)]
#[path = "support/temp.rs"]
mod temp;

#[cfg(windows)]
#[test]
fn a_config_locked_at_the_first_read_gives_the_flagged_default_folder_for_the_session() {
  use riff_core::paths;
  use std::os::windows::fs::OpenOptionsExt;

  let root = temp::TempDir::new("data-dir-unreadable");
  // SAFETY: a single test in this binary, no other thread reads the environment.
  unsafe {
    std::env::set_var("LOCALAPPDATA", root.join("local"));
    std::env::set_var("APPDATA", root.join("roaming"));
    std::env::remove_var("RIFF_DATA_DIR");
  }
  let config_path = paths::config_path();
  std::fs::create_dir_all(config_path.parent().unwrap()).unwrap();
  let music = root.join("music");
  let body = serde_json::json!({ "dataDir": music.to_string_lossy() }).to_string();
  std::fs::write(&config_path, body).unwrap();

  let held = std::fs::OpenOptions::new()
    .read(true)
    .share_mode(0)
    .open(&config_path)
    .unwrap();
  assert_eq!(paths::resolve_data_dir(), paths::default_data_dir());
  assert!(paths::config_unreadable());
  drop(held);
  assert_eq!(
    paths::resolve_data_dir(),
    paths::default_data_dir(),
    "released lock: still the folder of the session"
  );
}
