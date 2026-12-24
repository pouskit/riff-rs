//! Application identity in the taskbar (Windows).

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
use windows::core::PCWSTR;

/// Taskbar identity, the one of the installed shortcut. Different from the real Riff one
/// (`io.github.rootscripts.riff`): the two applications do not group together.
pub const APP_ID: &str = "io.github.rootscripts.riff.native";

fn wide(text: &OsStr) -> Vec<u16> {
  text.encode_wide().chain(std::iter::once(0)).collect()
}

/// Process identity in the taskbar: windows group with the shortcut of the same identity.
/// Call before creating the first window.
pub fn set_process_app_id(app_id: &str) {
  let id = wide(OsStr::new(app_id));
  // SAFETY: `id` is nul-terminated and lives during the call, which copies the string.
  if let Err(error) = unsafe { SetCurrentProcessExplicitAppUserModelID(PCWSTR(id.as_ptr())) } {
    tracing::warn!(%error, "taskbar identity not set");
  }
}
