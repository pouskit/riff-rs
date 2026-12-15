//! Changing the data folder. Without a move, the session keeps its folder and the files of the new one are kept
//! until the restart. With a move, the session switches after the copy. Refused while a data file is locked since
//! startup and in an instance with its own folder.
//! Separate binary: it changes the process environment and the process-wide data folder.

use riff_app::manage::change_data_dir;
use riff_core::{config, paths};
use std::fs;

#[path = "support/temp.rs"]
mod temp;

#[test]
fn only_a_move_switches_the_session_and_locked_data_is_never_moved() {
  let root = temp::TempDir::new("data-dir-change");
  // SAFETY: a single test in this binary, no other thread reads the environment.
  unsafe {
    std::env::set_var("LOCALAPPDATA", root.join("local"));
    std::env::set_var("APPDATA", root.join("roaming"));
    std::env::set_var("XDG_CONFIG_HOME", root.join("xdg"));
    std::env::set_var("XDG_DATA_HOME", root.join("xdg-data"));
    #[cfg(unix)]
    std::env::set_var("HOME", root.join("home"));
    std::env::remove_var("RIFF_DATA_DIR");
  }
  let current = paths::resolve_data_dir();
  fs::create_dir_all(&current).unwrap();
  fs::write(current.join("library.json"), b"{\"liked\":{}}").unwrap();

  let later = root.join("later");
  fs::create_dir_all(&later).unwrap();
  fs::write(later.join("library.json"), b"{\"own\":{}}").unwrap();
  assert!(change_data_dir(&later, false).is_ok());
  assert_eq!(paths::resolve_data_dir(), current);
  assert_eq!(
    config::read_config()["dataDir"],
    later.to_string_lossy().as_ref()
  );
  assert_eq!(
    fs::read(later.join("library.json")).unwrap(),
    b"{\"own\":{}}"
  );
  assert!(change_data_dir(&current, false).is_ok());
  assert!(
    config::read_config().get("dataDir").is_none(),
    "choosing the current folder again cancels"
  );

  let moved = root.join("moved");
  assert!(change_data_dir(&moved, true).is_ok());
  assert_eq!(paths::resolve_data_dir(), moved);
  assert_eq!(
    fs::read(moved.join("library.json")).unwrap(),
    b"{\"liked\":{}}"
  );
  assert!(!current.join("library.json").exists());

  riff_core::persist::Store::for_path(&moved.join("user-data.json")).lock_writes();
  let elsewhere = root.join("elsewhere");
  assert_eq!(
    change_data_dir(&elsewhere, true),
    Err("Restart Riff before moving its data".to_string())
  );
  assert!(moved.join("library.json").exists());

  // SAFETY: see above.
  unsafe { std::env::set_var("RIFF_DATA_DIR", root.join("instance")) };
  assert_eq!(
    change_data_dir(&elsewhere, false),
    Err("This instance has its own data folder".to_string())
  );
}
