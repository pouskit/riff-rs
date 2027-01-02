//! Windows calls of the local channel (user identifier and pipe security descriptor), country and screens.

use crate::window::WindowBounds;
use std::io;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, HWND, LocalFree, POINT, RECT};
use windows::Win32::Globalization::GetUserDefaultGeoName;
use windows::Win32::Graphics::Gdi::{
  DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW, GetMonitorInfoW, MONITOR_DEFAULTTONULL,
  MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MONITORINFOEXW, MonitorFromPoint, MonitorFromRect,
  MonitorFromWindow,
};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{GetTokenInformation, PSID, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// Country or region of the user settings, such as `FR`, or `001` for the world.
pub fn geo_name() -> Option<String> {
  let mut name = [0u16; 16];
  // SAFETY: the slice gives the buffer and its length.
  let written = unsafe { GetUserDefaultGeoName(&mut name) };
  // The count includes the final zero; 0 is a failure.
  let length = usize::try_from(written).ok()?.checked_sub(1)?;
  String::from_utf16(name.get(..length)?).ok()
}

/// Work area `[left, top, right, bottom]` of the monitor of `near`, else of the primary monitor.
pub fn work_area(near: Option<isize>) -> [i32; 4] {
  // SAFETY: both calls only read their arguments; an invalid `near` falls back on the primary monitor.
  let monitor = unsafe {
    match near {
      Some(hwnd) if hwnd != 0 => MonitorFromWindow(HWND(hwnd as *mut _), MONITOR_DEFAULTTOPRIMARY),
      _ => MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY),
    }
  };
  let mut info = MONITORINFO {
    cbSize: size_of::<MONITORINFO>() as u32,
    ..Default::default()
  };
  // SAFETY: `info` is a valid `MONITORINFO` with `cbSize` set.
  if unsafe { GetMonitorInfoW(monitor, &raw mut info) }.as_bool() {
    let r = info.rcWork;
    [r.left, r.top, r.right, r.bottom]
  } else {
    [0, 0, 1280, 720]
  }
}

/// Refresh rate, in hertz, of the screen the window `hwnd` is on.
pub fn refresh_rate(hwnd: isize) -> Option<f32> {
  // SAFETY: the call only reads its argument; an invalid window falls back on the primary monitor.
  let monitor = unsafe { MonitorFromWindow(HWND(hwnd as *mut _), MONITOR_DEFAULTTOPRIMARY) };
  let mut info = MONITORINFOEXW::default();
  info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
  let mut mode = DEVMODEW {
    dmSize: size_of::<DEVMODEW>() as u16,
    ..Default::default()
  };
  // SAFETY: `info` starts with a `MONITORINFO` and its `cbSize` tells the whole size; the device name it gives ends with
  // a zero; `mode` is a valid output with `dmSize` set.
  let known = unsafe {
    GetMonitorInfoW(monitor, (&raw mut info).cast()).as_bool()
      && EnumDisplaySettingsW(
        windows::core::PCWSTR(info.szDevice.as_ptr()),
        ENUM_CURRENT_SETTINGS,
        &raw mut mode,
      )
      .as_bool()
  };
  // 0 and 1 stand for the default rate of the screen, which is not told.
  (known && mode.dmDisplayFrequency > 1).then_some(mode.dmDisplayFrequency as f32)
}

/// Whether the window can be taken by its title bar: enough of it is on a screen.
pub fn title_bar_on_screen(bounds: WindowBounds) -> bool {
  let [left, top, right, bottom] = bounds.title_bar();
  let bar = RECT {
    left,
    top,
    right,
    bottom,
  };
  // SAFETY: the call only reads its argument.
  !unsafe { MonitorFromRect(&raw const bar, MONITOR_DEFAULTTONULL) }.is_invalid()
}

/// SID of the process user, in the `S-1-5-21-...` format.
pub fn user_id() -> io::Result<String> {
  let mut token = HANDLE::default();
  // SAFETY: `token` is a valid output, the handle is closed below in all cases.
  unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }
    .map_err(io::Error::other)?;
  let sid = sid_of_token(token);
  // SAFETY: `token` was just opened above.
  let _ = unsafe { CloseHandle(token) };
  sid
}

fn sid_of_token(token: HANDLE) -> io::Result<String> {
  let mut needed = 0u32;
  // SAFETY: first call without a buffer, it only fills in the requested size.
  let _ = unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut needed) };
  if needed == 0 {
    return Err(io::Error::other("TokenUser size unknown"));
  }
  // Buffer aligned to 8 bytes: `TOKEN_USER` contains pointers.
  let mut buffer = vec![0u64; (needed as usize).div_ceil(8)];
  // SAFETY: the buffer is at least `needed` bytes.
  unsafe {
    GetTokenInformation(
      token,
      TokenUser,
      Some(buffer.as_mut_ptr().cast()),
      needed,
      &mut needed,
    )
  }
  .map_err(io::Error::other)?;
  // SAFETY: the buffer was just filled with a `TOKEN_USER`, aligned by construction.
  let user = unsafe { &*buffer.as_ptr().cast::<TOKEN_USER>() };
  // SAFETY: the SID points into `buffer`, living until the end of the function.
  unsafe { sid_text(user.User.Sid) }
}

/// SAFETY: `sid` must be a valid SID, living during the call.
unsafe fn sid_text(sid: PSID) -> io::Result<String> {
  let mut text = windows::core::PWSTR::null();
  // SAFETY: `sid` is valid (contract), `text` is a valid output.
  unsafe { ConvertSidToStringSidW(sid, &mut text) }.map_err(io::Error::other)?;
  // SAFETY: `text` is a nul-terminated string allocated by the system.
  let sid = unsafe { text.to_string() }.map_err(io::Error::other);
  // SAFETY: the string was allocated by `ConvertSidToStringSidW`, which requires `LocalFree`.
  let _ = unsafe { LocalFree(Some(HLOCAL(text.0.cast()))) };
  sid
}

/// SDDL of a non-inherited descriptor, owned by the `sid` user, that grants all rights to that user only.
/// Explicit owner: by default, an elevated process creates objects owned by the Administrators group.
#[must_use]
pub fn owner_only_sddl(sid: &str) -> String {
  format!("O:{sid}D:P(A;;GA;;;{sid})")
}

/// A pipe owned by `user`, or by the Administrators group: Riff 1.0.0 started as administrator creates its pipe
/// that way, and an administrator needs no trap to act on this account.
#[must_use]
pub fn is_trusted_owner(owner: &str, user: &str) -> bool {
  const ADMINISTRATORS: &str = "S-1-5-32-544";
  owner == user || owner == ADMINISTRATORS
}

/// SID of the owner of an open pipe. Only its creator chooses it, among the identities of its own token.
pub fn pipe_owner(pipe: &impl std::os::windows::io::AsRawHandle) -> io::Result<String> {
  use windows::Win32::Foundation::ERROR_SUCCESS;
  use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT};
  use windows::Win32::Security::{OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};

  let mut owner = PSID::default();
  let mut descriptor = PSECURITY_DESCRIPTOR::default();
  // SAFETY: the handle is open for the whole call (borrowed from `pipe`), the outputs are local variables.
  let status = unsafe {
    GetSecurityInfo(
      HANDLE(pipe.as_raw_handle()),
      SE_KERNEL_OBJECT,
      OWNER_SECURITY_INFORMATION,
      Some(&mut owner),
      None,
      None,
      None,
      Some(&mut descriptor),
    )
  };
  if status != ERROR_SUCCESS {
    return Err(io::Error::from_raw_os_error(status.0 as i32));
  }
  let sid = if owner.is_invalid() {
    Err(io::Error::other("pipe without an owner"))
  } else {
    // SAFETY: `owner` points into `descriptor`, freed only below.
    unsafe { sid_text(owner) }
  };
  // SAFETY: `descriptor` was allocated by `GetSecurityInfo`, which requires `LocalFree`.
  let _ = unsafe { LocalFree(Some(HLOCAL(descriptor.0))) };
  sid
}

/// Impersonation level of the current thread.
#[cfg(test)]
pub fn thread_impersonation_level()
-> io::Result<windows::Win32::Security::SECURITY_IMPERSONATION_LEVEL> {
  use windows::Win32::Security::{SECURITY_IMPERSONATION_LEVEL, TokenImpersonationLevel};
  use windows::Win32::System::Threading::{GetCurrentThread, OpenThreadToken};

  let mut token = HANDLE::default();
  // SAFETY: `token` is a valid output, closed below.
  unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, true, &mut token) }
    .map_err(io::Error::other)?;
  let mut level = SECURITY_IMPERSONATION_LEVEL::default();
  let mut needed = 0u32;
  // SAFETY: `level` has the announced size.
  let read = unsafe {
    GetTokenInformation(
      token,
      TokenImpersonationLevel,
      Some(std::ptr::from_mut(&mut level).cast()),
      size_of::<SECURITY_IMPERSONATION_LEVEL>() as u32,
      &mut needed,
    )
  };
  // SAFETY: `token` was just opened above.
  let _ = unsafe { CloseHandle(token) };
  read.map(|()| level).map_err(io::Error::other)
}

/// Content of a pipe DACL, read as binary: independent of SDDL aliases (`LA`, `BA`, ...).
/// `SystemParametersInfo(SPI_GETCLIENTAREAANIMATION)`: true if the system keeps animations on. A failing call gives
/// "on", as `Animation::UpdatePrefersReducedMotion` in Chromium (`ui/gfx/animation/animation_win.cc`).
pub fn client_area_animations() -> bool {
  use windows::Win32::UI::WindowsAndMessaging::{
    SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
  };
  let mut enabled = windows::core::BOOL(1);
  // SAFETY: `enabled` is a valid BOOL for the whole call, `uiparam` is 0 for this action.
  let read = unsafe {
    SystemParametersInfoW(
      SPI_GETCLIENTAREAANIMATION,
      0,
      Some((&raw mut enabled).cast()),
      SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
    )
  };
  read.is_err() || enabled.as_bool()
}

#[cfg(test)]
#[derive(Debug)]
pub struct PipeDacl {
  pub protected: bool,
  pub ace_count: u32,
  /// Type of the first ACE (0 = access allowed), 0 if there is no ACE.
  pub ace_type: u8,
  pub ace_flags: u8,
  pub mask: u32,
  /// The SID of the first ACE equals that of the process token (`EqualSid`).
  pub sid_is_current_user: bool,
}

#[cfg(test)]
fn sid_is_current_user(sid: windows::Win32::Security::PSID) -> io::Result<bool> {
  use windows::Win32::Security::EqualSid;

  let mut token = HANDLE::default();
  // SAFETY: `token` is a valid output, the handle is closed below in all cases.
  unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }
    .map_err(io::Error::other)?;
  let equal = (|| {
    let mut needed = 0u32;
    // SAFETY: first call without a buffer, it only fills in the requested size.
    let _ = unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut needed) };
    if needed == 0 {
      return Err(io::Error::other("TokenUser size unknown"));
    }
    // Buffer aligned to 8 bytes: `TOKEN_USER` contains pointers.
    let mut buffer = vec![0u64; (needed as usize).div_ceil(8)];
    // SAFETY: the buffer is at least `needed` bytes.
    unsafe {
      GetTokenInformation(
        token,
        TokenUser,
        Some(buffer.as_mut_ptr().cast()),
        needed,
        &mut needed,
      )
    }
    .map_err(io::Error::other)?;
    // SAFETY: the buffer was just filled with a `TOKEN_USER`, aligned by construction.
    let user = unsafe { &*buffer.as_ptr().cast::<TOKEN_USER>() };
    // SAFETY: both SIDs are valid: one in `buffer`, the other provided by the caller.
    // `EqualSid` returns an error when the SIDs differ.
    Ok(unsafe { EqualSid(user.User.Sid, sid) }.is_ok())
  })();
  // SAFETY: `token` was just opened above.
  let _ = unsafe { CloseHandle(token) };
  equal
}

/// SAFETY: `descriptor` must be a valid descriptor, living during the call.
#[cfg(test)]
unsafe fn read_dacl(
  descriptor: windows::Win32::Security::PSECURITY_DESCRIPTOR,
) -> io::Result<PipeDacl> {
  use windows::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACL, ACL_SIZE_INFORMATION, AclSizeInformation, GetAce, GetAclInformation,
    GetSecurityDescriptorControl, GetSecurityDescriptorDacl, PSID, SE_DACL_PROTECTED,
  };

  let mut control = 0u16;
  let mut revision = 0u32;
  // SAFETY: `descriptor` is valid (contract), the outputs are local variables.
  unsafe { GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) }
    .map_err(io::Error::other)?;
  let protected = control & SE_DACL_PROTECTED.0 != 0;

  let mut present = windows::core::BOOL::default();
  let mut defaulted = windows::core::BOOL::default();
  let mut acl: *mut ACL = std::ptr::null_mut();
  // SAFETY: `descriptor` is valid (contract), the outputs are local variables.
  unsafe { GetSecurityDescriptorDacl(descriptor, &mut present, &mut acl, &mut defaulted) }
    .map_err(io::Error::other)?;
  if !present.as_bool() || acl.is_null() {
    return Err(io::Error::other("no DACL"));
  }

  let mut info = ACL_SIZE_INFORMATION::default();
  // SAFETY: `acl` points into `descriptor`, `info` has the announced size.
  unsafe {
    GetAclInformation(
      acl,
      std::ptr::from_mut(&mut info).cast(),
      size_of::<ACL_SIZE_INFORMATION>() as u32,
      AclSizeInformation,
    )
  }
  .map_err(io::Error::other)?;

  let mut dacl = PipeDacl {
    protected,
    ace_count: info.AceCount,
    ace_type: 0,
    ace_flags: 0,
    mask: 0,
    sid_is_current_user: false,
  };
  if info.AceCount == 0 {
    return Ok(dacl);
  }
  let mut ace: *mut core::ffi::c_void = std::ptr::null_mut();
  // SAFETY: index 0 exists (`AceCount` > 0), `acl` is valid.
  unsafe { GetAce(acl, 0, &mut ace) }.map_err(io::Error::other)?;
  let ace = ace.cast::<ACCESS_ALLOWED_ACE>();
  // SAFETY: `ace` points to an ACE of `acl`; the header is common to all ACE types.
  unsafe {
    dacl.ace_type = (*ace).Header.AceType;
    dacl.ace_flags = (*ace).Header.AceFlags;
  }
  // Type 0 = `ACCESS_ALLOWED_ACE_TYPE`: the only type whose layout is `ACCESS_ALLOWED_ACE`.
  if dacl.ace_type == 0 {
    // SAFETY: the ACE is of type access allowed, so `Mask` then the SID (at `SidStart`) are in it.
    unsafe {
      dacl.mask = (*ace).Mask;
      let sid = PSID(std::ptr::addr_of_mut!((*ace).SidStart).cast());
      dacl.sid_is_current_user = sid_is_current_user(sid)?;
    }
  }
  Ok(dacl)
}

/// Reads the DACL of the named pipe `name` (created by this process).
#[cfg(test)]
pub fn dacl_of_pipe(name: &str) -> io::Result<PipeDacl> {
  use std::os::windows::ffi::OsStrExt;
  use windows::Win32::Foundation::{ERROR_SUCCESS, GENERIC_READ};
  use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT};
  use windows::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};
  use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
  };

  const READ_CONTROL: u32 = 0x0002_0000;
  let path: Vec<u16> = std::ffi::OsStr::new(&format!(r"\\.\pipe\{name}"))
    .encode_wide()
    .chain(Some(0))
    .collect();
  // SAFETY: `path` is nul-terminated, the other arguments are constants.
  let handle = unsafe {
    CreateFileW(
      windows::core::PCWSTR(path.as_ptr()),
      READ_CONTROL | GENERIC_READ.0,
      FILE_SHARE_READ | FILE_SHARE_WRITE,
      None,
      OPEN_EXISTING,
      FILE_ATTRIBUTE_NORMAL,
      None,
    )
  }
  .map_err(io::Error::other)?;
  let mut descriptor = PSECURITY_DESCRIPTOR::default();
  // SAFETY: `handle` is open, `descriptor` receives an allocation freed below.
  let status = unsafe {
    GetSecurityInfo(
      handle,
      SE_KERNEL_OBJECT,
      DACL_SECURITY_INFORMATION,
      None,
      None,
      None,
      None,
      Some(&mut descriptor),
    )
  };
  let result = if status == ERROR_SUCCESS {
    // SAFETY: `descriptor` was just allocated by `GetSecurityInfo`, freed after reading.
    unsafe { read_dacl(descriptor) }
  } else {
    Err(io::Error::from_raw_os_error(status.0 as i32))
  };
  // SAFETY: `descriptor` was allocated by `GetSecurityInfo`, `handle` opened above.
  unsafe {
    let _ = LocalFree(Some(HLOCAL(descriptor.0)));
    let _ = CloseHandle(handle);
  }
  result
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_window_far_from_every_screen_is_not_reachable() {
    let [left, top, right, bottom] = work_area(None);
    let inside = WindowBounds {
      x: left,
      y: top,
      width: (right - left).unsigned_abs(),
      height: (bottom - top).unsigned_abs(),
    };
    assert!(title_bar_on_screen(inside));
    for (x, y) in [(90_000, 0), (0, 90_000), (-90_000, 0), (0, -90_000)] {
      assert!(
        !title_bar_on_screen(WindowBounds { x, y, ..inside }),
        "{x} {y}"
      );
    }
  }

  /// A fresh Windows has no Visual C++ runtime, and the installer brings none.
  #[cfg(target_env = "msvc")]
  const _: () = assert!(
    cfg!(target_feature = "crt-static"),
    ".cargo/config.toml was not applied: the executable would need VCRUNTIME140.dll"
  );

  #[test]
  fn user_id_is_a_sid() {
    let sid = user_id().expect("sid");
    assert!(sid.starts_with("S-1-"), "{sid}");
    assert!(
      sid.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'),
      "{sid}"
    );
  }

  #[test]
  fn only_the_user_and_the_administrators_own_a_trusted_pipe() {
    let user = "S-1-5-21-1-2-3-1001";
    assert!(is_trusted_owner(user, user));
    assert!(is_trusted_owner("S-1-5-32-544", user));
    for other in ["S-1-5-21-1-2-3-1002", "S-1-5-32-545", "S-1-1-0", ""] {
      assert!(!is_trusted_owner(other, user), "{other}");
    }
  }

  #[test]
  fn sddl_names_one_trustee_and_blocks_inheritance() {
    assert_eq!(
      owner_only_sddl("S-1-5-21-1"),
      "O:S-1-5-21-1D:P(A;;GA;;;S-1-5-21-1)"
    );
  }
}
