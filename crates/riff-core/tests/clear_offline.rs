//! `clear_offline_library` goes through the metadata `Store`. Own binary: it hard-locks the file for the process.

use riff_core::core::{Core, CoreConfig};
use riff_core::persist::Store;
use riff_core::secrets::MemoryStore;
use riff_core::{library, paths};
use std::sync::Arc;

#[path = "support/temp.rs"]
mod temp;

#[tokio::test]
async fn clearing_the_offline_library_respects_a_locked_metadata_file() {
  let dir = temp::TempDir::new("clear é ü");
  let data = dir.join("dàta é ü");
  std::fs::create_dir_all(&data).unwrap();
  // SAFETY: single test of this binary, variables set before any read.
  unsafe {
    std::env::set_var("RIFF_DATA_DIR", &data);
    std::env::set_var("LOCALAPPDATA", dir.join("local"));
    std::env::set_var("XDG_CONFIG_HOME", dir.join("xdg"));
    #[cfg(unix)]
    std::env::set_var("HOME", dir.join("home"));
  }
  let original = br#"{"a":{"title":"kept"}}"#;
  std::fs::write(paths::metadata_path(), original).unwrap();
  let core = Core::new(CoreConfig {
    local_base_url: String::new(),
    secret_store: Some(Arc::new(MemoryStore::default())),
  });
  Store::for_path(&paths::metadata_path()).lock_writes();
  let _ = library::clear_offline_library(&core).await;
  assert_eq!(std::fs::read(paths::metadata_path()).unwrap(), original);
}
