//! Temporary test directory, removed at the end of the test (even when it panics).
// Included by several test binaries: each uses only part of it.
#![allow(dead_code)]

use std::cell::RefCell;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

pub struct TempDir(PathBuf);

impl TempDir {
  /// Creates an empty, unique `riff-{tag}-{pid}-{n}` directory under the temp directory.
  pub fn new(tag: &str) -> Self {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
      "riff-{tag}-{}-{}",
      std::process::id(),
      NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Self(dir)
  }
}

impl Deref for TempDir {
  type Target = Path;

  fn deref(&self) -> &Path {
    &self.0
  }
}

impl AsRef<Path> for TempDir {
  fn as_ref(&self) -> &Path {
    &self.0
  }
}

impl Drop for TempDir {
  fn drop(&mut self) {
    // On Windows a file still open makes removal fail: ignored.
    let _ = std::fs::remove_dir_all(&self.0);
  }
}

/// The `<name>.corrupt-<ms>` files set aside next to `path`, sorted.
pub fn corrupt_copies(path: &Path) -> Vec<PathBuf> {
  let prefix = format!("{}.corrupt-", path.file_name().unwrap().to_string_lossy());
  let mut found: Vec<PathBuf> = std::fs::read_dir(path.parent().unwrap())
    .unwrap()
    .filter_map(Result::ok)
    .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
    .map(|entry| entry.path())
    .collect();
  found.sort();
  found
}

/// Number of `.tmp` files left in `dir`.
pub fn leftover_tmp(dir: &Path) -> usize {
  std::fs::read_dir(dir)
    .unwrap()
    .filter_map(Result::ok)
    .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
    .count()
}

/// Directory shared by all tests of a binary, at a stable path (environment variables point to it).
/// Created (again) when no test thread uses it, removed when the last of those threads ends.
pub struct SharedDir {
  tag: &'static str,
  users: Mutex<usize>,
}

struct Lease(&'static SharedDir);

thread_local! {
  static LEASES: RefCell<Vec<Lease>> = const { RefCell::new(Vec::new()) };
}

impl SharedDir {
  pub const fn new(tag: &'static str) -> Self {
    Self {
      tag,
      users: Mutex::new(0),
    }
  }

  pub fn path(&self) -> PathBuf {
    std::env::temp_dir().join(format!("riff-{}-{}", self.tag, std::process::id()))
  }

  /// Keeps the directory for the current thread until it ends. `fill` fills a new directory, so it can be called again.
  pub fn lease(&'static self, fill: impl FnOnce(&Path)) -> PathBuf {
    let path = self.path();
    LEASES.with(|leases| {
      let mut leases = leases.borrow_mut();
      if leases.iter().any(|lease| std::ptr::eq(lease.0, self)) {
        return;
      }
      let mut users = self.users.lock().unwrap_or_else(|e| e.into_inner());
      if *users == 0 {
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        fill(&path);
      }
      *users += 1;
      leases.push(Lease(self));
    });
    path
  }
}

impl Drop for Lease {
  fn drop(&mut self) {
    let mut users = self.0.users.lock().unwrap_or_else(|e| e.into_inner());
    *users -= 1;
    if *users == 0 {
      let _ = std::fs::remove_dir_all(self.0.path());
    }
  }
}
