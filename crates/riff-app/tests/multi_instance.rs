//! Multi-instance setting: writing `startup.json` in an isolated data folder.

use riff_app::manage::{multi_instance_enabled, write_multi_instance};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, Once};

#[path = "support/temp.rs"]
mod temp;

use temp::SharedDir;

/// The data folder is a process environment variable: the tests run one at a time.
fn data_dir() -> (MutexGuard<'static, ()>, PathBuf) {
  static LOCK: Mutex<()> = Mutex::new(());
  static DIR: SharedDir = SharedDir::new("app-multi-instance");
  static ENV: Once = Once::new();
  let guard = LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
  let dir = DIR.path();
  // SAFETY: set once under the lock, before any read of the environment by this binary.
  ENV.call_once(|| unsafe { std::env::set_var("RIFF_DATA_DIR", &dir) });
  DIR.lease(|dir| std::fs::create_dir_all(dir).expect("test directory"));
  let startup = dir.join("startup.json");
  if startup.is_dir() {
    std::fs::remove_dir(&startup).expect("test directory");
  }
  let _ = std::fs::remove_file(&startup);
  (guard, dir)
}

#[test]
fn the_default_is_off() {
  let (_guard, _dir) = data_dir();
  assert!(!multi_instance_enabled());
}

#[test]
fn the_value_is_written_then_read_back() {
  let (_guard, dir) = data_dir();
  assert_eq!(write_multi_instance(true), Ok(()));
  assert!(multi_instance_enabled());
  let raw = std::fs::read_to_string(dir.join("startup.json")).expect("file written");
  assert_eq!(
    serde_json::from_str::<serde_json::Value>(&raw).expect("JSON")["multiInstance"],
    true
  );
  assert_eq!(write_multi_instance(false), Ok(()));
  assert!(!multi_instance_enabled());
}

#[test]
fn the_other_keys_of_startup_json_are_kept() {
  let (_guard, dir) = data_dir();
  std::fs::write(
    dir.join("startup.json"),
    r#"{"hardwareAcceleration":false,"nested":{"a":1}}"#,
  )
  .expect("test write");
  assert_eq!(write_multi_instance(true), Ok(()));
  let raw = std::fs::read_to_string(dir.join("startup.json")).expect("file written");
  let value: serde_json::Value = serde_json::from_str(&raw).expect("JSON");
  assert_eq!(value["hardwareAcceleration"], false);
  assert_eq!(value["nested"]["a"], 1);
  assert_eq!(value["multiInstance"], true);
}

#[test]
fn a_failed_write_gives_back_the_value_read() {
  let (_guard, dir) = data_dir();
  assert_eq!(write_multi_instance(true), Ok(()));
  // A folder in place of the file: the write fails, the read returns the default.
  std::fs::remove_file(dir.join("startup.json")).expect("test file");
  std::fs::create_dir(dir.join("startup.json")).expect("test directory");
  assert_eq!(write_multi_instance(true), Err(false));
}
