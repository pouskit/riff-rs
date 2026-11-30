//! Linux and macOS: NOT COMPILED on the development machine (Windows only), to be checked by CI.

use std::io;
use std::os::unix::fs::MetadataExt;

/// User number, read from the home folder (avoids a dependency on `libc`).
pub fn user_id() -> io::Result<String> {
  let home = std::env::var_os("HOME").ok_or_else(|| io::Error::other("HOME is not set"))?;
  Ok(std::fs::metadata(home)?.uid().to_string())
}

/// Socket path: in `XDG_RUNTIME_DIR` (user-only) or, failing that, in a `0700` folder of the temporary folder.
pub fn socket_path(label: &str) -> io::Result<std::path::PathBuf> {
  use std::os::unix::fs::DirBuilderExt;
  let dir = match std::env::var_os("XDG_RUNTIME_DIR") {
    Some(runtime) => std::path::PathBuf::from(runtime),
    None => {
      let dir = std::env::temp_dir().join(format!("riff-rs-{}", user_id()?));
      std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
      dir
    }
  };
  Ok(dir.join(format!("{label}.sock")))
}
