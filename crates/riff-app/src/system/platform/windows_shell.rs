//! `.lnk` shortcuts and application identity in the taskbar (Windows).

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
  CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
  IPersistFile,
};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::{IShellLinkW, SetCurrentProcessExplicitAppUserModelID, ShellLink};
use windows::core::{Interface, PCWSTR};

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

/// Writes a `.lnk` to `target` (working folder and icon: the executable), with its taskbar identity.
/// COM requires its own single-threaded apartment thread.
pub fn create_shortcut(
  lnk: &Path,
  target: &Path,
  description: &str,
  app_id: &str,
) -> Result<(), String> {
  let (lnk, target, description, app_id) = (
    lnk.to_path_buf(),
    target.to_path_buf(),
    description.to_string(),
    app_id.to_string(),
  );
  std::thread::spawn(move || {
    // SAFETY: COM is initialized and released on this thread, the COM objects do not leave it.
    unsafe {
      let initialized = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
      let result =
        write_link(&lnk, &target, &description, &app_id).map_err(|error| error.to_string());
      if initialized {
        CoUninitialize();
      }
      result
    }
  })
  .join()
  .map_err(|_| "shortcut thread panicked".to_string())?
}

unsafe fn write_link(
  lnk: &Path,
  target: &Path,
  description: &str,
  app_id: &str,
) -> windows::core::Result<()> {
  // SAFETY: all strings passed are nul-terminated and live until the end of the function.
  unsafe {
    let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
    let target_w = wide(target.as_os_str());
    let dir_w = wide(target.parent().unwrap_or(Path::new("")).as_os_str());
    let description_w = wide(OsStr::new(description));
    link.SetPath(PCWSTR(target_w.as_ptr()))?;
    link.SetWorkingDirectory(PCWSTR(dir_w.as_ptr()))?;
    link.SetDescription(PCWSTR(description_w.as_ptr()))?;
    link.SetIconLocation(PCWSTR(target_w.as_ptr()), 0)?;

    let store: IPropertyStore = link.cast()?;
    // The string is allocated by COM and freed by the `Drop` of `PROPVARIANT` (`PropVariantClear`).
    let value = PROPVARIANT::from(app_id);
    store.SetValue(&PKEY_AppUserModel_ID, &value)?;
    store.Commit()?;

    let file: IPersistFile = link.cast()?;
    file.Save(PCWSTR(wide(lnk.as_os_str()).as_ptr()), true)
  }
}

/// Target and identity read from a `.lnk`, for tests.
#[cfg(test)]
pub fn read_shortcut(lnk: &Path) -> Result<(String, String), String> {
  let lnk = lnk.to_path_buf();
  std::thread::spawn(move || {
    // SAFETY: same contract as `create_shortcut`.
    unsafe {
      let initialized = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
      let result = read_link(&lnk).map_err(|error| error.to_string());
      if initialized {
        CoUninitialize();
      }
      result
    }
  })
  .join()
  .map_err(|_| "thread panicked".to_string())?
}

#[cfg(test)]
unsafe fn read_link(lnk: &Path) -> windows::core::Result<(String, String)> {
  use windows::Win32::Storage::FileSystem::WIN32_FIND_DATAW;
  use windows::Win32::System::Com::STGM_READ;
  // SAFETY: local buffers of known size, nul-terminated strings.
  unsafe {
    let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
    let file: IPersistFile = link.cast()?;
    file.Load(PCWSTR(wide(lnk.as_os_str()).as_ptr()), STGM_READ)?;
    let mut path = [0u16; 520];
    link.GetPath(&mut path, std::ptr::null_mut::<WIN32_FIND_DATAW>(), 0)?;
    let store: IPropertyStore = link.cast()?;
    let value = store.GetValue(&PKEY_AppUserModel_ID)?;
    let pointer = value.Anonymous.Anonymous.Anonymous.pwszVal;
    let app_id = if pointer.is_null() {
      String::new()
    } else {
      pointer.to_string().unwrap_or_default()
    };
    let end = path
      .iter()
      .position(|unit| *unit == 0)
      .unwrap_or(path.len());
    Ok((String::from_utf16_lossy(&path[..end]), app_id))
  }
}
