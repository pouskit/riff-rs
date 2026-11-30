//! `RIFF_DATA_DIR` also moves the interface state files (`storage.json`, `window-state.json`, `cache.json`,
//! `local-covers`): a test instance or a multiple instance never touches those of the real instance.
//! Separate binary: it changes the process environment.

use riff_core::paths;

#[path = "support/temp.rs"]
mod temp;

#[test]
fn state_files_follow_riff_data_dir_and_fall_back_to_the_config_dir_without_it() {
  let root = temp::TempDir::new("paths-override");
  let data = root.join("data");
  std::fs::create_dir_all(&data).unwrap();
  // SAFETY: a single test in this binary, no other thread reads the environment.
  unsafe {
    std::env::set_var("LOCALAPPDATA", root.join("local"));
    std::env::set_var("XDG_CONFIG_HOME", root.join("xdg"));
    // macOS resolves the config folder from the home folder: never the real one.
    #[cfg(unix)]
    std::env::set_var("HOME", root.join("home"));
    std::env::remove_var("RIFF_DATA_DIR");
  }
  let config = paths::config_dir();
  assert_eq!(paths::storage_path(), config.join("storage.json"));
  assert_eq!(paths::window_state_path(), config.join("window-state.json"));

  // SAFETY : voir ci-dessus.
  unsafe { std::env::set_var("RIFF_DATA_DIR", &data) };
  let resolved = paths::resolve_data_dir();
  assert_eq!(paths::storage_path(), resolved.join("storage.json"));
  assert_eq!(
    paths::window_state_path(),
    resolved.join("window-state.json")
  );
  assert_eq!(paths::cache_path(), resolved.join("cache.json"));
  assert_eq!(paths::local_covers_dir(), resolved.join("local-covers"));

  // SAFETY : voir ci-dessus.
  unsafe { std::env::set_var("RIFF_DATA_DIR", "   ") };
  assert_eq!(
    paths::storage_path(),
    config.join("storage.json"),
    "empty value: ignored like resolve_data_dir"
  );
}
