//! One implementation per platform. Only Windows is compiled and tested on the development machine.

#[cfg(windows)]
pub mod windows;
#[cfg(windows)]
mod windows_host;
#[cfg(windows)]
pub mod windows_shell;

#[cfg(target_os = "linux")]
pub mod linux;

#[cfg(target_os = "macos")]
pub mod macos;

#[cfg(unix)]
pub mod unix;

#[cfg(windows)]
pub use windows_host::spawn;

#[cfg(target_os = "linux")]
pub use linux::spawn;

#[cfg(target_os = "macos")]
pub use macos::spawn;

/// Stable identifier of the current user, used in the local channel name.
pub fn user_id() -> String {
  #[cfg(windows)]
  let id = windows::user_id();
  #[cfg(unix)]
  let id = unix::user_id();
  id.unwrap_or_else(|error| {
    tracing::warn!(%error, "user identifier not found, fallback name");
    "user".to_string()
  })
}

/// System "reduce motion" preference. Windows: inverted `SPI_GETCLIENTAREAANIMATION`; elsewhere, animations on.
pub fn prefers_reduced_motion() -> bool {
  #[cfg(windows)]
  {
    !windows::client_area_animations()
  }
  #[cfg(not(windows))]
  {
    false
  }
}
