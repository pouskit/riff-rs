//! Linux and macOS: NOT COMPILED on the development machine (Windows only), to be checked by CI.

use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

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
      check_private(&dir, &user_id()?)?;
      dir
    }
  };
  Ok(dir.join(format!("{label}.sock")))
}

/// The temporary folder is shared: another account can create `dir` first, and `create` accepts an existing one.
/// Refused unless it is a real folder (not a link), owned by `uid` and closed to everyone else.
fn check_private(dir: &Path, uid: &str) -> io::Result<()> {
  let meta = std::fs::symlink_metadata(dir)?;
  if meta.is_dir() && meta.uid().to_string() == uid && meta.mode() & 0o077 == 0 {
    Ok(())
  } else {
    Err(io::Error::new(
      io::ErrorKind::PermissionDenied,
      "the folder of the local channel is not private",
    ))
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::os::unix::fs::{PermissionsExt, symlink};

  #[test]
  fn only_a_private_folder_of_the_user_holds_the_socket() {
    let root = crate::test_temp::TempDir::new("unix-channel");
    let dir = root.join("private");
    std::fs::create_dir(&dir).unwrap();
    let uid = std::fs::metadata(&dir).unwrap().uid().to_string();
    let set = |mode| std::fs::set_permissions(&dir, PermissionsExt::from_mode(mode)).unwrap();
    set(0o700);
    assert!(check_private(&dir, &uid).is_ok());
    assert!(check_private(&dir, "4294967294").is_err());
    let link = root.join("link");
    symlink(&dir, &link).unwrap();
    assert!(check_private(&link, &uid).is_err());
    set(0o777);
    assert!(check_private(&dir, &uid).is_err());
  }
}
