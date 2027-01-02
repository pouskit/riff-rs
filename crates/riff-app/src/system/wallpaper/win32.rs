//! Win32 desktop capture, monitor layout, registry wallpaper style, and layered overlay fade.

use super::config::{MonitorTile, TransitionEasing};
use super::render::{RgbImage, SmallWallpaper, cover_fit_rgb};
use super::scheduler::ease;
use std::borrow::Cow;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
  COLORREF, CloseHandle, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
  AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, BitBlt, CreateCompatibleDC,
  CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors, GdiFlush, GetDC,
  GetMonitorInfoW, HALFTONE, HDC, HGDIOBJ, HMONITOR, MONITORINFO, ReleaseDC, SRCCOPY, SelectObject,
  SetBrushOrgEx, SetStretchBltMode, SetViewportOrgEx, StretchDIBits,
};
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::System::Com::{
  CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
  HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ, REG_VALUE_TYPE, RRF_RT_REG_BINARY,
  RegCloseKey, RegGetValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::Win32::System::Threading::{
  OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Shell::{
  DSS_ENABLED, DesktopWallpaper, IDesktopWallpaper, QUNS_BUSY, QUNS_PRESENTATION_MODE,
  QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState,
};
use windows::Win32::UI::WindowsAndMessaging::{
  CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumChildWindows, EnumWindows,
  FindWindowExW, FindWindowW, GW_HWNDPREV, GetClassNameW, GetForegroundWindow, GetSystemMetrics,
  GetWindow, GetWindowRect, GetWindowThreadProcessId, HWND_TOP, IsIconic, IsWindow,
  IsWindowVisible, MSG, PM_REMOVE, PeekMessageW, RegisterClassW, SM_CXSCREEN, SM_CXVIRTUALSCREEN,
  SM_CYSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SPI_GETDESKWALLPAPER,
  SPI_SETDESKWALLPAPER, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SW_HIDE, SW_SHOWNOACTIVATE,
  SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
  SetWindowPos, ShowWindow, SystemParametersInfoW, ULW_ALPHA, UpdateLayeredWindow, WNDCLASSW,
  WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{BOOL, PCWSTR, PWSTR, w};

const MONITORINFOF_PRIMARY_FLAG: u32 = 1;
const OVERLAY_CLASS_NAME: PCWSTR = w!("RiffWallpaperSyncOverlay");
const DESKTOP_SUBKEY: PCWSTR = w!("Control Panel\\Desktop");
/// Explorer asked directly redraws in about 0.3 s.
const EXPLORER_WAIT: Duration = Duration::from_millis(1500);

// Sentinel RGB(0xAB, 0x37, 0xF1) -> BGRA bytes [0xF1, 0x37, 0xAB].
const PROBE_SENTINEL_B: u8 = 0xF1;
const PROBE_SENTINEL_G: u8 = 0x37;
const PROBE_SENTINEL_R: u8 = 0xAB;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
  pub x: i32,
  pub y: i32,
  pub width: i32,
  pub height: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Monitor {
  pub rect: Rect,
  pub primary: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct FadeRunParams {
  pub duration: f64,
  pub fps: u32,
  pub easing: TransitionEasing,
  pub start_at: Option<Instant>,
  pub settle: f64,
}

fn wide_os(text: &OsStr) -> Vec<u16> {
  text.encode_wide().chain(std::iter::once(0)).collect()
}

fn wide_str(text: &str) -> Vec<u16> {
  text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn from_wide_buf(buf: &[u16]) -> Option<String> {
  let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
  let text = String::from_utf16_lossy(&buf[..len]);
  (!text.is_empty()).then_some(text)
}

/// Enumerates all active display monitors in virtual screen coordinates.
#[must_use]
pub fn enum_monitors() -> Vec<Monitor> {
  unsafe extern "system" fn enum_proc(
    hmon: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
  ) -> BOOL {
    // SAFETY: `lparam` points to our local `Vec<Monitor>` for the duration of `EnumDisplayMonitors`.
    let out = unsafe { &mut *(lparam.0 as *mut Vec<Monitor>) };
    let mut mi = MONITORINFO {
      cbSize: size_of::<MONITORINFO>() as u32,
      ..Default::default()
    };
    // SAFETY: `mi` has `cbSize` initialized and `hmon` was supplied by the OS callback.
    if unsafe { GetMonitorInfoW(hmon, &mut mi) }.as_bool() {
      let r = mi.rcMonitor;
      out.push(Monitor {
        rect: Rect {
          x: r.left,
          y: r.top,
          width: r.right - r.left,
          height: r.bottom - r.top,
        },
        primary: (mi.dwFlags & MONITORINFOF_PRIMARY_FLAG) != 0,
      });
    }
    BOOL(1)
  }

  let mut monitors = Vec::new();
  let ptr = (&raw mut monitors) as isize;
  // SAFETY: `enum_proc` only writes to `monitors` while `EnumDisplayMonitors` runs synchronously.
  let _ = unsafe { EnumDisplayMonitors(None, None, Some(enum_proc), LPARAM(ptr)) };
  monitors
}

/// Bounding rectangle of the full virtual desktop across all monitors.
#[must_use]
pub fn virtual_screen_rect() -> Rect {
  // SAFETY: `GetSystemMetrics` is stateless and safe to query for virtual screen dimensions.
  unsafe {
    Rect {
      x: GetSystemMetrics(SM_XVIRTUALSCREEN),
      y: GetSystemMetrics(SM_YVIRTUALSCREEN),
      width: GetSystemMetrics(SM_CXVIRTUALSCREEN),
      height: GetSystemMetrics(SM_CYVIRTUALSCREEN),
    }
  }
}

/// Primary monitor rectangle, falling back to `SM_CXSCREEN`/`SM_CYSCREEN`.
#[must_use]
pub fn primary_monitor_rect() -> Rect {
  let monitors = enum_monitors();
  if let Some(m) = monitors
    .iter()
    .find(|m| m.primary)
    .or_else(|| monitors.first())
  {
    return m.rect;
  }
  // SAFETY: `GetSystemMetrics` is safe to query on any thread.
  unsafe {
    Rect {
      x: 0,
      y: 0,
      width: GetSystemMetrics(SM_CXSCREEN),
      height: GetSystemMetrics(SM_CYSCREEN),
    }
  }
}

/// Computes `(canvas_rect, optional_span_tiles)` for the current monitor layout.
#[must_use]
pub fn compute_layout(span_requested: bool) -> (Rect, Option<Vec<MonitorTile>>) {
  let monitors = enum_monitors();
  if span_requested && monitors.len() >= 2 {
    let vrect = virtual_screen_rect();
    let tiles = monitors
      .iter()
      .filter(|m| m.rect.width > 0 && m.rect.height > 0)
      .map(|m| MonitorTile {
        x: m.rect.x - vrect.x,
        y: m.rect.y - vrect.y,
        width: m.rect.width as u32,
        height: m.rect.height as u32,
      })
      .collect();
    return (vrect, Some(tiles));
  }
  (primary_monitor_rect(), None)
}

fn window_class_name(hwnd: HWND) -> String {
  let mut buf = [0u16; 256];
  // SAFETY: `buf` is a stack buffer of length 256.
  let len = unsafe { GetClassNameW(hwnd, &mut buf) };
  if len <= 0 {
    return String::new();
  }
  String::from_utf16_lossy(&buf[..len as usize])
}

/// Returns `true` if a fullscreen app or foreground window completely covers `rect`.
#[must_use]
pub fn is_desktop_obscured(rect: Rect) -> bool {
  // SAFETY: `SHQueryUserNotificationState` takes a valid out-pointer.
  if let Ok(state) = unsafe { SHQueryUserNotificationState() }
    && matches!(
      state,
      QUNS_BUSY | QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE
    )
  {
    return true;
  }
  // SAFETY: `GetForegroundWindow` returns the current foreground HWND or null.
  let fg = unsafe { GetForegroundWindow() };
  if fg.0.is_null() {
    return false;
  }
  let class = window_class_name(fg);
  if matches!(
    class.as_str(),
    "Progman" | "WorkerW" | "Shell_TrayWnd" | "Windows.UI.Core.CoreWindow"
  ) {
    return false;
  }
  // SAFETY: `fg` is a non-null HWND.
  if unsafe { IsIconic(fg) }.as_bool() {
    return false;
  }
  let mut win_rect = RECT::default();
  // SAFETY: `win_rect` is a valid out-pointer.
  if unsafe { GetWindowRect(fg, &mut win_rect) }.is_err() {
    return false;
  }
  win_rect.left <= rect.x
    && win_rect.top <= rect.y
    && win_rect.right >= rect.x + rect.width
    && win_rect.bottom >= rect.y + rect.height
}

/// Reads the current Windows desktop wallpaper path via `SPI_GETDESKWALLPAPER`.
#[must_use]
pub fn get_wallpaper() -> Option<String> {
  let mut buf = [0u16; 520];
  // SAFETY: `buf` holds 520 `u16` elements matching the `uiparam` count.
  let ok = unsafe {
    SystemParametersInfoW(
      SPI_GETDESKWALLPAPER,
      buf.len() as u32,
      Some(buf.as_mut_ptr().cast()),
      SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
    )
  }
  .is_ok();
  if !ok {
    return None;
  }
  from_wide_buf(&buf)
}

/// Image Explorer took last, from `TranscodedImageCache`: it writes this value, unlike `WallPaper`, which the
/// calling program writes whether the desktop changes or not.
fn explorer_wallpaper() -> Option<String> {
  let mut buf = [0u8; 1024];
  let mut size = buf.len() as u32;
  // SAFETY: `buf` and `size` are valid out-pointers, `size` being the length of `buf`.
  unsafe {
    RegGetValueW(
      HKEY_CURRENT_USER,
      DESKTOP_SUBKEY,
      w!("TranscodedImageCache"),
      RRF_RT_REG_BINARY,
      None,
      Some(buf.as_mut_ptr().cast()),
      Some(&mut size),
    )
  }
  .is_ok()
  .then(|| transcoded_source(&buf[..size as usize]))
  .flatten()
}

/// Path inside `TranscodedImageCache`: UTF-16, after 24 bytes of sizes and dates.
fn transcoded_source(value: &[u8]) -> Option<String> {
  let words: Vec<u16> = value
    .get(24..)?
    .as_chunks::<2>()
    .0
    .iter()
    .map(|pair| u16::from_le_bytes(*pair))
    .collect();
  from_wide_buf(&words)
}

fn explorer_took(path: &Path) -> bool {
  explorer_wallpaper()
    .is_some_and(|taken| taken.to_lowercase() == path.to_string_lossy().to_lowercase())
}

/// Runs `work` with Explorer's own wallpaper object; `None` if this Windows does not offer it.
fn with_desktop<T>(work: impl FnOnce(&IDesktopWallpaper) -> T) -> Option<T> {
  // SAFETY: COM is initialised and released on this thread. The interface is dropped before `CoUninitialize`, which
  // only runs after a successful `CoInitializeEx` (S_OK or S_FALSE).
  unsafe {
    let initialised = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
    let done = CoCreateInstance::<_, IDesktopWallpaper>(&DesktopWallpaper, None, CLSCTX_ALL)
      .inspect_err(|err| tracing::debug!(%err, "wallpaper-sync: no IDesktopWallpaper"))
      .ok()
      .map(|desktop| work(&desktop));
    if initialised {
      CoUninitialize();
    }
    done
  }
}

/// Applies `path` as the Windows desktop wallpaper. `SPI_SETDESKWALLPAPER` returns once Explorer has redrawn; where it
/// did not take the image, or shows a plain colour or a slideshow, Explorer is asked directly, which turns the
/// picture on again.
pub fn set_wallpaper(path: &Path, update_ini: bool) -> bool {
  // SAFETY: plain getter on a live interface.
  let plain = with_desktop(|desktop| unsafe { desktop.GetStatus() })
    .and_then(Result::ok)
    .is_none_or(|status| status == DSS_ENABLED);
  let sent = send_wallpaper(path, update_ini);
  if sent && plain && explorer_took(path) {
    return true;
  }
  let wide_path = wide_os(path.as_os_str());
  // SAFETY: `wide_path` is NUL-terminated and outlives the call; a null monitor means all of them.
  let asked =
    with_desktop(|desktop| unsafe { desktop.SetWallpaper(None, PCWSTR(wide_path.as_ptr())) });
  // Explorer redraws after the call returns: the overlay must not leave before it.
  let deadline = Instant::now() + EXPLORER_WAIT;
  while matches!(asked, Some(Ok(()))) && !explorer_took(path) && Instant::now() < deadline {
    pump_thread_messages();
    std::thread::sleep(Duration::from_millis(10));
  }
  let taken = explorer_took(path);
  tracing::info!(
    sent,
    plain,
    ?asked,
    taken,
    "wallpaper-sync: Explorer had to be asked directly"
  );
  sent || matches!(asked, Some(Ok(())))
}

/// Name of the program whose window covers the wallpaper of a whole screen (Wallpaper Engine, Lively): the image
/// changes under it, out of sight.
#[must_use]
pub fn desktop_cover() -> Option<String> {
  struct Search {
    shell: u32,
    screens: Vec<Monitor>,
    found: u32,
  }
  unsafe extern "system" fn child_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` points to the `Search` of the enclosing call, alive during the enumeration.
    let search = unsafe { &mut *(lparam.0 as *mut Search) };
    let (mut owner, mut area) = (0, RECT::default());
    // SAFETY: `hwnd` comes from the enumeration; `owner` and `area` are valid out-pointers.
    let shown = unsafe {
      GetWindowThreadProcessId(hwnd, Some(&mut owner));
      IsWindowVisible(hwnd).as_bool() && GetWindowRect(hwnd, &mut area).is_ok()
    };
    let covers = |screen: &Monitor| {
      let rect = screen.rect;
      area.left <= rect.x
        && area.top <= rect.y
        && area.right >= rect.x + rect.width
        && area.bottom >= rect.y + rect.height
    };
    if shown && owner != search.shell && owner != 0 && search.screens.iter().any(covers) {
      search.found = owner;
      return BOOL(0);
    }
    BOOL(1)
  }
  unsafe extern "system" fn worker_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if window_class_name(hwnd) == "WorkerW" {
      // SAFETY: same `lparam` as `child_proc`.
      let _ = unsafe { EnumChildWindows(Some(hwnd), Some(child_proc), lparam) };
    }
    BOOL(1)
  }

  // SAFETY: read-only query of the desktop window.
  let progman = unsafe { FindWindowW(w!("Progman"), None) }
    .ok()
    .filter(|hwnd| !hwnd.0.is_null())?;
  let mut search = Search {
    shell: 0,
    screens: enum_monitors(),
    found: 0,
  };
  // SAFETY: both enumerations are synchronous, `search` outlives them.
  unsafe {
    GetWindowThreadProcessId(progman, Some(&mut search.shell));
    let lparam = LPARAM((&raw mut search) as isize);
    let _ = EnumChildWindows(Some(progman), Some(child_proc), lparam);
    if search.found == 0 {
      let _ = EnumWindows(Some(worker_proc), lparam);
    }
  }
  (search.found != 0).then(|| program_name(search.found))
}

fn program_name(process: u32) -> String {
  let mut buf = [0u16; 1024];
  let mut len = buf.len() as u32;
  // SAFETY: the handle is closed here; `buf` holds `len` elements.
  let read = unsafe {
    OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process).and_then(|handle| {
      let read = QueryFullProcessImageNameW(
        handle,
        PROCESS_NAME_WIN32,
        PWSTR(buf.as_mut_ptr()),
        &mut len,
      );
      let _ = CloseHandle(handle);
      read
    })
  };
  read
    .ok()
    .and_then(|()| from_wide_buf(&buf[..len as usize]))
    .and_then(|path| Some(Path::new(&path).file_stem()?.to_string_lossy().into_owned()))
    .unwrap_or_else(|| "?".to_string())
}

/// `SPI_SETDESKWALLPAPER` alone.
fn send_wallpaper(path: &Path, update_ini: bool) -> bool {
  let mut wide_path = wide_os(path.as_os_str());
  let flags = SPIF_SENDCHANGE
    | if update_ini {
      SPIF_UPDATEINIFILE
    } else {
      SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)
    };
  // SAFETY: `wide_path` is NUL-terminated for the duration of `SystemParametersInfoW`.
  unsafe {
    SystemParametersInfoW(
      SPI_SETDESKWALLPAPER,
      0,
      Some(wide_path.as_mut_ptr().cast()),
      flags,
    )
  }
  .is_ok()
}

/// Applies a raw path string as the Windows desktop wallpaper (used when restoring original).
pub fn set_wallpaper_raw(path: &str, update_ini: bool) -> bool {
  set_wallpaper(Path::new(path), update_ini)
}

/// Reads `HKCU\Control Panel\Desktop\WallpaperStyle`.
#[must_use]
pub fn get_wallpaper_style() -> Option<String> {
  let mut hkey = HKEY::default();
  // SAFETY: `hkey` is a valid out handle and closed below.
  if unsafe {
    RegOpenKeyExW(
      HKEY_CURRENT_USER,
      DESKTOP_SUBKEY,
      Some(0),
      KEY_READ,
      &mut hkey,
    )
  }
  .is_err()
  {
    return None;
  }
  let mut kind = REG_VALUE_TYPE::default();
  let mut buf = [0u8; 64];
  let mut size = buf.len() as u32;
  // SAFETY: `hkey` is open; `buf` and `size` are valid.
  let res = unsafe {
    RegQueryValueExW(
      hkey,
      w!("WallpaperStyle"),
      None,
      Some(&mut kind),
      Some(buf.as_mut_ptr()),
      Some(&mut size),
    )
  };
  // SAFETY: `hkey` was opened by `RegOpenKeyExW`.
  let _ = unsafe { RegCloseKey(hkey) };
  if res.is_err() {
    return None;
  }
  let u16_count = (size as usize / 2).min(buf.len() / 2);
  let words: Vec<u16> = buf[..u16_count * 2]
    .as_chunks::<2>()
    .0
    .iter()
    .map(|c| u16::from_le_bytes([c[0], c[1]]))
    .collect();
  from_wide_buf(&words)
}

/// Sets `HKCU\Control Panel\Desktop\WallpaperStyle` to `style` and `TileWallpaper` to `"0"`.
pub fn set_wallpaper_style(style: &str) -> bool {
  let mut hkey = HKEY::default();
  // SAFETY: `hkey` is a valid out handle and closed below.
  if unsafe {
    RegOpenKeyExW(
      HKEY_CURRENT_USER,
      DESKTOP_SUBKEY,
      Some(0),
      KEY_SET_VALUE,
      &mut hkey,
    )
  }
  .is_err()
  {
    return false;
  }
  let write_sz = |name: PCWSTR, val: &str| -> bool {
    let w = wide_str(val);
    let bytes: &[u8] =
      // SAFETY: `w` is a contiguous slice of `u16` whose byte length is `w.len() * 2`.
      unsafe { std::slice::from_raw_parts(w.as_ptr().cast::<u8>(), w.len() * 2) };
    // SAFETY: `hkey` is open with `KEY_SET_VALUE`, and `bytes` holds a NUL-terminated UTF-16 string.
    unsafe { RegSetValueExW(hkey, name, Some(0), REG_SZ, Some(bytes)) }.is_ok()
  };
  let ok = write_sz(w!("WallpaperStyle"), style) && write_sz(w!("TileWallpaper"), "0");
  // SAFETY: `hkey` was opened by `RegOpenKeyExW`.
  let _ = unsafe { RegCloseKey(hkey) };
  ok
}

fn find_def_view_in_workers() -> Option<HWND> {
  unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` points to `Option<HWND>` on the stack.
    let out = unsafe { &mut *(lparam.0 as *mut Option<HWND>) };
    // SAFETY: searching direct child `SHELLDLL_DefView` of top-level `hwnd`.
    if let Ok(def_view) = unsafe { FindWindowExW(Some(hwnd), None, w!("SHELLDLL_DefView"), None) }
      && !def_view.0.is_null()
    {
      *out = Some(def_view);
      return BOOL(0);
    }
    BOOL(1)
  }

  let mut found: Option<HWND> = None;
  let ptr = (&raw mut found) as isize;
  // SAFETY: `enum_proc` writes to `found` synchronously during `EnumWindows`.
  let _ = unsafe { EnumWindows(Some(enum_proc), LPARAM(ptr)) };
  found
}

fn find_def_view() -> Option<HWND> {
  // SAFETY: querying `Progman` and its child `SHELLDLL_DefView`.
  if let Ok(progman) = unsafe { FindWindowW(w!("Progman"), None) }
    && !progman.0.is_null()
    && let Ok(def_view) =
      unsafe { FindWindowExW(Some(progman), None, w!("SHELLDLL_DefView"), None) }
    && !def_view.0.is_null()
  {
    return Some(def_view);
  }
  find_def_view_in_workers()
}

fn progman_owns_def_view() -> bool {
  // SAFETY: read-only `FindWindowW` / `FindWindowExW` check; never sends 0x052C.
  unsafe {
    let Ok(progman) = FindWindowW(w!("Progman"), None) else {
      return false;
    };
    if progman.0.is_null() {
      return false;
    }
    FindWindowExW(Some(progman), None, w!("SHELLDLL_DefView"), None).is_ok_and(|h| !h.0.is_null())
  }
}

/// Returns the desktop host window above which the fade overlay should sit.
/// Never sends `0x052C` to `Progman` so `SHELLDLL_DefView` continues painting wallpaper + icons.
fn desktop_host() -> Option<HWND> {
  // SAFETY: read-only window hierarchy queries.
  let progman = unsafe { FindWindowW(w!("Progman"), None) }
    .ok()
    .filter(|h| !h.0.is_null());
  if let Some(pm) = progman
    && unsafe { FindWindowExW(Some(pm), None, w!("SHELLDLL_DefView"), None) }
      .is_ok_and(|h| !h.0.is_null())
  {
    return Some(pm);
  }

  unsafe extern "system" fn worker_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` points to `Vec<HWND>` on the stack.
    let workers = unsafe { &mut *(lparam.0 as *mut Vec<HWND>) };
    // SAFETY: `FindWindowExW` is read-only.
    if unsafe { FindWindowExW(Some(hwnd), None, w!("SHELLDLL_DefView"), None) }
      .is_ok_and(|h| !h.0.is_null())
      && let Ok(worker) = unsafe { FindWindowExW(None, Some(hwnd), w!("WorkerW"), None) }
      && !worker.0.is_null()
    {
      workers.push(worker);
    }
    BOOL(1)
  }

  let mut workers: Vec<HWND> = Vec::new();
  let ptr = (&raw mut workers) as isize;
  // SAFETY: `worker_proc` populates `workers` synchronously.
  let _ = unsafe { EnumWindows(Some(worker_proc), LPARAM(ptr)) };
  workers.into_iter().next().or(progman)
}

/// RAII wrapper around a screen-compatible memory DC and 32-bit top-down DIB section.
struct DibBuffer {
  width: i32,
  height: i32,
  screen_dc: HDC,
  dc: HDC,
  bitmap: HGDIOBJ,
  previous: HGDIOBJ,
  bits: *mut u8,
}

impl DibBuffer {
  fn new(width: i32, height: i32) -> Result<Self, String> {
    if width <= 0 || height <= 0 {
      return Err("invalid DIB dimensions".to_string());
    }
    // SAFETY: `GetDC(None)` returns the virtual screen DC, released in `Drop`.
    let screen_dc = unsafe { GetDC(None) };
    if screen_dc.0.is_null() {
      return Err("GetDC(NULL) failed".to_string());
    }
    // SAFETY: `CreateCompatibleDC` creates a memory DC compatible with `screen_dc`.
    let dc = unsafe { CreateCompatibleDC(Some(screen_dc)) };
    if dc.0.is_null() {
      // SAFETY: `screen_dc` was acquired above.
      unsafe { ReleaseDC(None, screen_dc) };
      return Err("CreateCompatibleDC failed".to_string());
    }
    let bmi = BITMAPINFO {
      bmiHeader: BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width,
        biHeight: -height,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
      },
      ..Default::default()
    };
    let mut raw_bits: *mut core::ffi::c_void = ptr::null_mut();
    // SAFETY: `bmi` is initialized, `raw_bits` receives the DIB pixel buffer owned by `bitmap`.
    let bitmap =
      unsafe { CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut raw_bits, None, 0) }.map_err(
        |err| {
          // SAFETY: cleaning up `dc` and `screen_dc` on error.
          unsafe {
            let _ = DeleteDC(dc);
            ReleaseDC(None, screen_dc);
          }
          format!("CreateDIBSection failed: {err}")
        },
      )?;
    if bitmap.is_invalid() || raw_bits.is_null() {
      // SAFETY: cleaning up partially constructed GDI resources.
      unsafe {
        if !bitmap.is_invalid() {
          let _ = DeleteObject(HGDIOBJ(bitmap.0));
        }
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen_dc);
      }
      return Err("CreateDIBSection returned null".to_string());
    }
    // SAFETY: `bitmap` is a valid GDI bitmap compatible with `dc`.
    let previous = unsafe { SelectObject(dc, HGDIOBJ(bitmap.0)) };
    Ok(Self {
      width,
      height,
      screen_dc,
      dc,
      bitmap: HGDIOBJ(bitmap.0),
      previous,
      bits: raw_bits.cast::<u8>(),
    })
  }

  fn pixels(&self) -> &[u8] {
    let len = self.width as usize * self.height as usize * 4;
    // SAFETY: `bits` is valid for `width * height * 4` bytes while `bitmap` lives.
    unsafe { std::slice::from_raw_parts(self.bits, len) }
  }

  fn pixels_mut(&mut self) -> &mut [u8] {
    let len = self.width as usize * self.height as usize * 4;
    // SAFETY: `bits` is valid for `width * height * 4` bytes while `bitmap` lives and `&mut self` grants exclusive access.
    unsafe { std::slice::from_raw_parts_mut(self.bits, len) }
  }

  fn fill_sentinel(&mut self) {
    for px in self.pixels_mut().as_chunks_mut::<4>().0 {
      *px = [PROBE_SENTINEL_B, PROBE_SENTINEL_G, PROBE_SENTINEL_R, 0];
    }
  }
}

impl Drop for DibBuffer {
  fn drop(&mut self) {
    // SAFETY: restores previous GDI selection and frees owned bitmap, memory DC, and screen DC.
    unsafe {
      let _ = SelectObject(self.dc, self.previous);
      let _ = DeleteObject(self.bitmap);
      let _ = DeleteDC(self.dc);
      ReleaseDC(None, self.screen_dc);
    }
  }
}

fn capture_desktop(dc: HDC, x: i32, y: i32, w: i32, h: i32) -> bool {
  if progman_owns_def_view()
    && let Some(def_view) = find_def_view()
  {
    let mut view_rect = RECT::default();
    // SAFETY: `def_view` is a valid HWND and `view_rect` is a valid out-pointer.
    if unsafe { GetWindowRect(def_view, &mut view_rect) }.is_err() {
      return false;
    }
    let mut prev = POINT::default();
    // SAFETY: `dc` is a valid memory DC; viewport origin is restored before returning.
    if !unsafe { SetViewportOrgEx(dc, view_rect.left - x, view_rect.top - y, Some(&mut prev)) }
      .as_bool()
    {
      return false;
    }
    // SAFETY: `PrintWindow` renders `SHELLDLL_DefView` (wallpaper + desktop icons) into `dc` (`PW_RENDERFULLCONTENT = 2`).
    let ok = unsafe { PrintWindow(def_view, dc, PRINT_WINDOW_FLAGS(2)) }.as_bool();
    // SAFETY: restore original viewport origin.
    let _ = unsafe { SetViewportOrgEx(dc, prev.x, prev.y, None) };
    return ok;
  }

  // Fallback when another app already split Progman: capture from screen DC behind windows.
  // SAFETY: `GetDC(None)` is released before returning.
  let screen_dc = unsafe { GetDC(None) };
  if screen_dc.0.is_null() {
    return false;
  }
  // SAFETY: `dc` and `screen_dc` are valid DCs covering `(x, y, w, h)`.
  let ok = unsafe { BitBlt(dc, 0, 0, w, h, Some(screen_dc), x, y, SRCCOPY) }.is_ok();
  // SAFETY: release acquired screen DC.
  unsafe { ReleaseDC(None, screen_dc) };
  ok
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureQuality {
  FullDesktop,
  IconsOverBlack { has_alpha: bool },
  IconsOverSentinel,
  Incomplete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopCaptureCapability {
  FullDesktop,
  NeedsBaseWallpaper,
  Unavailable,
}

fn is_sentinel(px: &[u8; 4]) -> bool {
  px[0] == PROBE_SENTINEL_B && px[1] == PROBE_SENTINEL_G && px[2] == PROBE_SENTINEL_R
}

fn analyze_capture_bgra(bgra: &[u8], base_rgb: Option<&RgbImage>) -> CaptureQuality {
  let pixels = bgra.as_chunks::<4>().0;
  let total = pixels.len();
  if total == 0 {
    return CaptureQuality::Incomplete;
  }

  let mut sentinel_count = 0usize;
  let mut black_count = 0usize;
  let mut black_zero_alpha_count = 0usize;
  let mut non_black_alpha_count = 0usize;

  for px in pixels {
    if is_sentinel(px) {
      sentinel_count += 1;
    } else if px[0] == 0 && px[1] == 0 && px[2] == 0 {
      black_count += 1;
      if px[3] == 0 {
        black_zero_alpha_count += 1;
      }
    } else if px[3] > 0 {
      non_black_alpha_count += 1;
    }
  }

  let sentinel_frac = sentinel_count as f64 / total as f64;
  if sentinel_frac > 0.01 {
    if sentinel_frac < 0.9999 {
      return CaptureQuality::IconsOverSentinel;
    }
    return CaptureQuality::Incomplete;
  }

  let base_black_frac = base_rgb.map_or(0.0, |img| {
    let base_pixels = img.data.as_chunks::<3>().0;
    if base_pixels.is_empty() {
      return 0.0;
    }
    let dark = base_pixels
      .iter()
      .filter(|px| px[0] <= 2 && px[1] <= 2 && px[2] <= 2)
      .count();
    dark as f64 / base_pixels.len() as f64
  });

  let black_frac = black_count as f64 / total as f64;
  if black_frac >= 0.75 && base_black_frac < 0.75 {
    let has_alpha = black_zero_alpha_count * 2 >= black_count && non_black_alpha_count > 0;
    return CaptureQuality::IconsOverBlack { has_alpha };
  }

  CaptureQuality::FullDesktop
}

fn composite_bgra_over_base(cap_bgra: &mut [u8], base_rgb: &RgbImage, quality: CaptureQuality) {
  let cap_pixels = cap_bgra.as_chunks_mut::<4>().0;
  let base_pixels = base_rgb.data.as_chunks::<3>().0;
  if cap_pixels.len() != base_pixels.len() {
    return;
  }

  match quality {
    CaptureQuality::FullDesktop => {
      for dst in cap_pixels {
        dst[3] = 255;
      }
    }
    CaptureQuality::IconsOverBlack { has_alpha: true } => {
      for (dst, src) in cap_pixels.iter_mut().zip(base_pixels.iter()) {
        let a = dst[3];
        if a == 0 {
          *dst = [src[2], src[1], src[0], 255];
        } else if a == 255 {
          dst[3] = 255;
        } else {
          let inv = u16::from(255 - a);
          dst[0] = (u16::from(dst[0]) + (u16::from(src[2]) * inv) / 255).min(255) as u8;
          dst[1] = (u16::from(dst[1]) + (u16::from(src[1]) * inv) / 255).min(255) as u8;
          dst[2] = (u16::from(dst[2]) + (u16::from(src[0]) * inv) / 255).min(255) as u8;
          dst[3] = 255;
        }
      }
    }
    CaptureQuality::IconsOverBlack { has_alpha: false } => {
      for (dst, src) in cap_pixels.iter_mut().zip(base_pixels.iter()) {
        if dst[0] == 0 && dst[1] == 0 && dst[2] == 0 {
          *dst = [src[2], src[1], src[0], 255];
        } else {
          dst[3] = 255;
        }
      }
    }
    CaptureQuality::IconsOverSentinel => {
      for (dst, src) in cap_pixels.iter_mut().zip(base_pixels.iter()) {
        if is_sentinel(dst) {
          *dst = [src[2], src[1], src[0], 255];
        } else {
          dst[3] = 255;
        }
      }
    }
    CaptureQuality::Incomplete => {
      for (dst, src) in cap_pixels.iter_mut().zip(base_pixels.iter()) {
        *dst = [src[2], src[1], src[0], 255];
      }
    }
  }
}

/// Checks whether desktop capture returns full wallpaper + icons or needs base-wallpaper compositing.
pub fn desktop_capture_capability() -> DesktopCaptureCapability {
  static CACHED: OnceLock<Mutex<Option<DesktopCaptureCapability>>> = OnceLock::new();
  let lock = CACHED.get_or_init(|| Mutex::new(None));
  if let Ok(guard) = lock.lock()
    && let Some(val) = *guard
  {
    return val;
  }

  let capability = (|| -> DesktopCaptureCapability {
    let Some(def_view) = find_def_view() else {
      return DesktopCaptureCapability::Unavailable;
    };
    let mut r = RECT::default();
    // SAFETY: `def_view` is valid and `r` is a valid out-pointer.
    if unsafe { GetWindowRect(def_view, &mut r) }.is_err() {
      return DesktopCaptureCapability::Unavailable;
    }
    let w = r.right - r.left;
    let h = r.bottom - r.top;
    if w < 64 || h < 64 {
      return DesktopCaptureCapability::Unavailable;
    }
    let Ok(mut dib) = DibBuffer::new(w, h) else {
      return DesktopCaptureCapability::Unavailable;
    };
    dib.fill_sentinel();
    if !capture_desktop(dib.dc, r.left, r.top, w, h) {
      return DesktopCaptureCapability::Unavailable;
    }
    match analyze_capture_bgra(dib.pixels(), None) {
      CaptureQuality::FullDesktop => {
        tracing::info!("wallpaper-sync desktop capture active -> fade with icons preserved");
        DesktopCaptureCapability::FullDesktop
      }
      CaptureQuality::IconsOverBlack { has_alpha } => {
        tracing::info!(
          has_alpha,
          "wallpaper-sync desktop capture returns icons over black (Win11 24H2+) -> compositing with previous wallpaper"
        );
        DesktopCaptureCapability::NeedsBaseWallpaper
      }
      CaptureQuality::IconsOverSentinel => {
        tracing::info!(
          "wallpaper-sync desktop capture leaves background transparent -> compositing with previous wallpaper"
        );
        DesktopCaptureCapability::NeedsBaseWallpaper
      }
      CaptureQuality::Incomplete => {
        tracing::warn!("wallpaper-sync desktop capture incomplete -> fade disabled");
        DesktopCaptureCapability::Unavailable
      }
    }
  })();

  if let Ok(mut guard) = lock.lock() {
    *guard = Some(capability);
  }
  capability
}

unsafe extern "system" fn overlay_wnd_proc(
  hwnd: HWND,
  msg: u32,
  wparam: WPARAM,
  lparam: LPARAM,
) -> LRESULT {
  // SAFETY: standard default window procedure for the overlay window.
  unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn ensure_overlay_class(hinstance: HINSTANCE) -> Result<(), String> {
  static REGISTERED: OnceLock<Result<(), String>> = OnceLock::new();
  REGISTERED
    .get_or_init(|| {
      let wc = WNDCLASSW {
        lpfnWndProc: Some(overlay_wnd_proc),
        hInstance: hinstance,
        lpszClassName: OVERLAY_CLASS_NAME,
        ..Default::default()
      };
      // SAFETY: `wc` points to a static class name and `DefWindowProcW`.
      let atom = unsafe { RegisterClassW(&wc) };
      if atom == 0 {
        let err = std::io::Error::last_os_error();
        // ERROR_CLASS_ALREADY_EXISTS = 1410
        if err.raw_os_error() != Some(1410) {
          return Err(format!("RegisterClassW failed: {err}"));
        }
      }
      Ok(())
    })
    .clone()
}

/// Layered transparent click-through overlay stacked directly above the Windows desktop layer.
/// Must only be used on the thread that created it.
pub struct OverlayWindow {
  rect: Rect,
  hwnd: HWND,
  host: Option<HWND>,
  shown: bool,
}

impl OverlayWindow {
  pub fn new(rect: Rect) -> Result<Self, String> {
    // SAFETY: `GetModuleHandleW(None)` returns the current executable module handle.
    let hmod =
      unsafe { GetModuleHandleW(None) }.map_err(|err| format!("GetModuleHandleW failed: {err}"))?;
    let hinstance = HINSTANCE(hmod.0);
    ensure_overlay_class(hinstance)?;
    let host = desktop_host();
    // SAFETY: creates a hidden popup layered transparent tool window owned by the current thread;
    // shown only after valid pixels are uploaded via `UpdateLayeredWindow`.
    let hwnd = unsafe {
      CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW,
        OVERLAY_CLASS_NAME,
        OVERLAY_CLASS_NAME,
        WS_POPUP,
        rect.x,
        rect.y,
        rect.width,
        rect.height,
        None,
        None,
        Some(hinstance),
        None,
      )
    }
    .map_err(|err| format!("CreateWindowExW failed: {err}"))?;
    if hwnd.0.is_null() {
      return Err("CreateWindowExW returned null".to_string());
    }
    let overlay = Self {
      rect,
      hwnd,
      host,
      shown: false,
    };
    overlay.place_above_desktop();
    Ok(overlay)
  }

  fn place_above_desktop(&self) {
    if let Some(host) = self.host {
      // SAFETY: `host` and `self.hwnd` are checked with `IsWindow`/`GetWindow` on this thread.
      // In Win32, `SetWindowPos(hwnd, insert_after, ...)` places `hwnd` immediately BELOW
      // `insert_after`, so passing the window preceding `host` (`GW_HWNDPREV`) stacks our
      // overlay directly ABOVE `host`.
      unsafe {
        if !IsWindow(Some(host)).as_bool() {
          return;
        }
        let insert_after = match GetWindow(host, GW_HWNDPREV) {
          Ok(prev) if prev == self.hwnd => return,
          Ok(prev) if !prev.0.is_null() => prev,
          _ => HWND_TOP,
        };
        let _ = SetWindowPos(
          self.hwnd,
          Some(insert_after),
          0,
          0,
          0,
          0,
          SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
      }
    }
  }

  fn upload_dib(&self, dib: &DibBuffer, alpha: u8) -> Result<(), String> {
    let pt_dst = POINT {
      x: self.rect.x,
      y: self.rect.y,
    };
    let size = SIZE {
      cx: dib.width,
      cy: dib.height,
    };
    let pt_src = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION {
      BlendOp: AC_SRC_OVER as u8,
      BlendFlags: 0,
      SourceConstantAlpha: alpha,
      AlphaFormat: 0,
    };
    // SAFETY: uploads `dib.dc` pixels to the layered window at `alpha`.
    unsafe {
      UpdateLayeredWindow(
        self.hwnd,
        Some(dib.screen_dc),
        Some(&pt_dst),
        Some(&size),
        Some(dib.dc),
        Some(&pt_src),
        COLORREF(0),
        Some(&blend),
        ULW_ALPHA,
      )
    }
    .map_err(|err| format!("UpdateLayeredWindow (upload) failed: {err}"))
  }

  pub fn snapshot_with_base(
    &mut self,
    alpha: u8,
    base_wallpaper: Option<&RgbImage>,
  ) -> Result<(), String> {
    let mut dib = DibBuffer::new(self.rect.width, self.rect.height)?;
    dib.fill_sentinel();
    let captured = capture_desktop(dib.dc, self.rect.x, self.rect.y, dib.width, dib.height);
    let fitted_base: Option<Cow<'_, RgbImage>> = base_wallpaper.map(|base| {
      if base.width == dib.width as u32 && base.height == dib.height as u32 {
        Cow::Borrowed(base)
      } else {
        Cow::Owned(cover_fit_rgb(base, dib.width as u32, dib.height as u32))
      }
    });

    let quality = if captured {
      analyze_capture_bgra(dib.pixels(), fitted_base.as_deref())
    } else {
      CaptureQuality::Incomplete
    };

    if quality != CaptureQuality::FullDesktop {
      let Some(base) = fitted_base.as_deref() else {
        return Err("desktop capture did not contain wallpaper and no base image available".into());
      };
      composite_bgra_over_base(dib.pixels_mut(), base, quality);
    }

    self.upload_dib(&dib, alpha)?;
    self.place_above_desktop();
    if !self.shown {
      // SAFETY: shows without activating after valid pixels are uploaded, preventing any black frame.
      let _ = unsafe { ShowWindow(self.hwnd, SW_SHOWNOACTIVATE) };
      self.shown = true;
    }
    Ok(())
  }

  pub fn set_alpha(&self, alpha: u8) -> Result<(), String> {
    let blend = BLENDFUNCTION {
      BlendOp: AC_SRC_OVER as u8,
      BlendFlags: 0,
      SourceConstantAlpha: alpha,
      AlphaFormat: 0,
    };
    // SAFETY: updates constant alpha only (`hdcSrc = None`, zero pixel copy).
    unsafe {
      UpdateLayeredWindow(
        self.hwnd,
        None,
        None,
        None,
        None,
        None,
        COLORREF(0),
        Some(&blend),
        ULW_ALPHA,
      )
    }
    .map_err(|err| format!("UpdateLayeredWindow (alpha) failed: {err}"))
  }

  pub fn pump(&self) {
    let mut msg = MSG::default();
    // SAFETY: drains pending window messages for `self.hwnd`.
    while unsafe { PeekMessageW(&mut msg, Some(self.hwnd), 0, 0, PM_REMOVE) }.as_bool() {
      // SAFETY: `msg` was populated by `PeekMessageW`.
      let _ = unsafe { DispatchMessageW(&msg) };
    }
  }
}

/// Drains the calling thread's message queue for all its windows. `PeekMessageW` first
/// delivers cross-thread sent messages, which unblocks senders such as the wallpaper
/// committer's `WM_SETTINGCHANGE` broadcast.
pub fn pump_thread_messages() {
  let mut msg = MSG::default();
  // SAFETY: `msg` is a valid out-pointer and `None` selects every window of this thread.
  while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
    // SAFETY: `msg` was populated by `PeekMessageW`.
    let _ = unsafe { DispatchMessageW(&msg) };
  }
}

impl Drop for OverlayWindow {
  fn drop(&mut self) {
    if !self.hwnd.0.is_null() {
      // SAFETY: `self.hwnd` was created on this thread and is destroyed once.
      let _ = unsafe { DestroyWindow(self.hwnd) };
      self.hwnd = HWND(ptr::null_mut());
    }
  }
}

struct TimerPeriodGuard;

impl TimerPeriodGuard {
  fn new() -> Self {
    // SAFETY: requests 1ms Windows multimedia timer resolution for smooth 60/120fps sleep pacing.
    unsafe {
      let _ = timeBeginPeriod(1);
    }
    Self
  }
}

impl Drop for TimerPeriodGuard {
  fn drop(&mut self) {
    // SAFETY: pairs with `timeBeginPeriod(1)` in `new()`.
    unsafe {
      let _ = timeEndPeriod(1);
    }
  }
}

/// Manages a single frozen-desktop-snapshot crossfade transition.
pub struct FadeTransition {
  overlay: OverlayWindow,
  applied_at: Option<Instant>,
}

impl FadeTransition {
  pub fn new(rect: Rect, base_wallpaper: Option<&RgbImage>) -> Result<Self, String> {
    let mut overlay = OverlayWindow::new(rect)?;
    overlay.snapshot_with_base(255, base_wallpaper)?;
    Ok(Self {
      overlay,
      applied_at: None,
    })
  }

  pub fn begin(&mut self, wallpaper_path: &Path) {
    set_wallpaper(wallpaper_path, true);
    self.applied_at = Some(Instant::now());
  }

  pub fn run(&mut self, params: FadeRunParams, cancel_check: impl Fn() -> bool) {
    let mut start_at = params.start_at;
    if let Some(applied_at) = self.applied_at
      && params.settle > 0.0
    {
      let settle_at = applied_at + Duration::from_secs_f64(params.settle);
      start_at = Some(match start_at {
        Some(prev) => prev.max(settle_at),
        None => settle_at,
      });
    }
    if let Some(target) = start_at {
      while !cancel_check() {
        let now = Instant::now();
        if now >= target {
          break;
        }
        self.overlay.pump();
        std::thread::sleep((target - now).min(Duration::from_millis(5)));
      }
    }
    if cancel_check() {
      return;
    }

    let _timer_guard = TimerPeriodGuard::new();
    let frame_period = Duration::from_secs_f64(1.0 / f64::from(params.fps.max(1)));
    let started = Instant::now();
    let mut frames = 0u32;

    while !cancel_check() {
      let elapsed = started.elapsed().as_secs_f64();
      if elapsed >= params.duration {
        break;
      }
      let progress = if params.duration > 0.0 {
        elapsed / params.duration
      } else {
        1.0
      };
      let alpha = (255.0 * (1.0 - ease(progress, params.easing)))
        .round()
        .clamp(0.0, 255.0) as u8;
      if self.overlay.set_alpha(alpha).is_err() {
        return;
      }
      frames += 1;
      self.overlay.pump();
      let next_frame = started + frame_period.saturating_mul(frames + 1);
      let now = Instant::now();
      if next_frame > now {
        std::thread::sleep((next_frame - now).min(Duration::from_millis(10)));
      }
    }
    if !cancel_check() {
      let _ = self.overlay.set_alpha(0);
    }
  }
}

/// Sparse cache of desktop icon pixels extracted from a Win11 `PrintWindow` capture.
pub struct IconMask {
  pub width: i32,
  pub height: i32,
  pub has_alpha: bool,
  pixels: Vec<(u32, u32)>,
  pub captured_at: Instant,
}

fn extract_icon_mask_from_bgra(
  bgra: &[u8],
  width: i32,
  height: i32,
  quality: CaptureQuality,
) -> Option<IconMask> {
  if width <= 0 || height <= 0 {
    return None;
  }
  let mut pixels = Vec::new();
  match quality {
    CaptureQuality::IconsOverBlack { has_alpha: true } => {
      for (idx, px) in bgra.as_chunks::<4>().0.iter().enumerate() {
        if px[3] > 0 {
          pixels.push((idx as u32, u32::from_le_bytes(*px)));
        }
      }
    }
    CaptureQuality::IconsOverBlack { has_alpha: false } => {
      for (idx, px) in bgra.as_chunks::<4>().0.iter().enumerate() {
        if (px[0] | px[1] | px[2]) != 0 {
          pixels.push((idx as u32, u32::from_le_bytes([px[0], px[1], px[2], 255])));
        }
      }
    }
    CaptureQuality::IconsOverSentinel => {
      for (idx, px) in bgra.as_chunks::<4>().0.iter().enumerate() {
        if !is_sentinel(px) {
          pixels.push((idx as u32, u32::from_le_bytes([px[0], px[1], px[2], 255])));
        }
      }
    }
    CaptureQuality::FullDesktop | CaptureQuality::Incomplete => return None,
  }
  let has_alpha = matches!(quality, CaptureQuality::IconsOverBlack { has_alpha: true });
  Some(IconMask {
    width,
    height,
    has_alpha,
    pixels,
    captured_at: Instant::now(),
  })
}

fn stamp_icon_mask(dst_bgra: &mut [u8], mask: &IconMask) {
  let dst_pixels = dst_bgra.as_chunks_mut::<4>().0;
  if !mask.has_alpha {
    for &(idx, bgra_val) in &mask.pixels {
      if let Some(slot) = dst_pixels.get_mut(idx as usize) {
        *slot = bgra_val.to_le_bytes();
      }
    }
  } else {
    for &(idx, bgra_val) in &mask.pixels {
      let Some(dst) = dst_pixels.get_mut(idx as usize) else {
        continue;
      };
      let src = bgra_val.to_le_bytes();
      let a = src[3];
      if a == 255 {
        *dst = src;
      } else if a > 0 {
        let inv = u16::from(255 - a);
        dst[0] = (u16::from(src[0]) + (u16::from(dst[0]) * inv) / 255).min(255) as u8;
        dst[1] = (u16::from(src[1]) + (u16::from(dst[1]) * inv) / 255).min(255) as u8;
        dst[2] = (u16::from(src[2]) + (u16::from(dst[2]) * inv) / 255).min(255) as u8;
        dst[3] = 255;
      }
    }
  }
}

/// Captures a sparse [`IconMask`] from `SHELLDLL_DefView` (only valid on `NeedsBaseWallpaper` systems).
pub fn capture_icon_mask(rect: Rect) -> Option<IconMask> {
  let mut dib = DibBuffer::new(rect.width, rect.height).ok()?;
  dib.fill_sentinel();
  if !capture_desktop(dib.dc, rect.x, rect.y, dib.width, dib.height) {
    return None;
  }
  let quality = analyze_capture_bgra(dib.pixels(), None);
  extract_icon_mask_from_bgra(dib.pixels(), dib.width, dib.height, quality)
}

fn draw_small_wallpaper_into_dib(
  dib: &mut DibBuffer,
  small: &SmallWallpaper,
  icon_mask: Option<&IconMask>,
) {
  let bg_px = [small.bg[2], small.bg[1], small.bg[0], 255];
  let full_single = small.tiles.len() == 1
    && small.tiles[0].x == 0
    && small.tiles[0].y == 0
    && small.tiles[0].width == dib.width as u32
    && small.tiles[0].height == dib.height as u32;
  if !full_single {
    for px in dib.pixels_mut().as_chunks_mut::<4>().0 {
      *px = bg_px;
    }
  }

  // SAFETY: `dib.dc` is a valid memory DC owned by `dib`.
  unsafe {
    let _ = SetStretchBltMode(dib.dc, HALFTONE);
    let _ = SetBrushOrgEx(dib.dc, 0, 0, None);
  }

  let mut bgra_buf: Vec<u8> = Vec::new();
  for tile in &small.tiles {
    if tile.width == 0 || tile.height == 0 {
      continue;
    }
    let src_w = tile.image.width as i32;
    let src_h = tile.image.height as i32;
    if src_w <= 0 || src_h <= 0 {
      continue;
    }
    let expected_rgb = (src_w as usize)
      .saturating_mul(src_h as usize)
      .saturating_mul(3);
    if tile.image.data.len() != expected_rgb {
      continue;
    }
    bgra_buf.clear();
    bgra_buf.reserve((src_w as usize) * (src_h as usize) * 4);
    for px in tile.image.data.as_chunks::<3>().0 {
      bgra_buf.extend_from_slice(&[px[2], px[1], px[0], 255]);
    }
    let expected_bgra = (src_w as usize)
      .saturating_mul(src_h as usize)
      .saturating_mul(4);
    if bgra_buf.len() != expected_bgra {
      continue;
    }
    let bmi = BITMAPINFO {
      bmiHeader: BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: src_w,
        biHeight: -src_h,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
      },
      ..Default::default()
    };
    // SAFETY: `dib.dc` and `bgra_buf` (validated `src_w * src_h * 4` bytes) match `bmi` top-down 32-bit BGRA dimensions.
    unsafe {
      let _ = StretchDIBits(
        dib.dc,
        tile.x,
        tile.y,
        tile.width as i32,
        tile.height as i32,
        0,
        0,
        src_w,
        src_h,
        Some(bgra_buf.as_ptr().cast()),
        &bmi,
        DIB_RGB_COLORS,
        SRCCOPY,
      );
    }
  }

  // SAFETY: flush queued GDI `StretchDIBits` writes before stamping sparse icon pixels into `dib.bits`.
  let _ = unsafe { GdiFlush() };
  if let Some(mask) = icon_mask
    && mask.width == dib.width
    && mask.height == dib.height
  {
    stamp_icon_mask(dib.pixels_mut(), mask);
  }
}

/// Persistent dual-overlay pair for flicker-free, instant crossfades without waiting for `SPI_SETDESKWALLPAPER`.
pub struct DualOverlaySession {
  pub rect: Rect,
  overlay_old: OverlayWindow,
  overlay_new: OverlayWindow,
  dib: DibBuffer,
  visible: bool,
  hidden_since: Option<Instant>,
}

impl DualOverlaySession {
  pub fn new(rect: Rect) -> Result<Self, String> {
    let overlay_old = OverlayWindow::new(rect)?;
    let overlay_new = OverlayWindow::new(rect)?;
    let dib = DibBuffer::new(rect.width, rect.height)?;
    Ok(Self {
      rect,
      overlay_old,
      overlay_new,
      dib,
      visible: false,
      hidden_since: Some(Instant::now()),
    })
  }

  fn upload_small(
    &mut self,
    to_old: bool,
    small: &SmallWallpaper,
    icon_mask: Option<&IconMask>,
    alpha: u8,
  ) -> Result<(), String> {
    draw_small_wallpaper_into_dib(&mut self.dib, small, icon_mask);
    if to_old {
      self.overlay_old.upload_dib(&self.dib, alpha)
    } else {
      self.overlay_new.upload_dib(&self.dib, alpha)
    }
  }

  fn show_stacked_above_desktop(&mut self) {
    let Some(host) = desktop_host() else {
      return;
    };
    let flags = SWP_NOMOVE
      | SWP_NOSIZE
      | SWP_NOACTIVATE
      | if self.visible {
        windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS(0)
      } else {
        SWP_SHOWWINDOW
      };
    // SAFETY: finds the window immediately preceding `host` (ignoring our two overlays)
    // and places `overlay_old` above `overlay_new` directly above `host`.
    unsafe {
      if !IsWindow(Some(host)).as_bool() {
        return;
      }
      let mut anchor = HWND_TOP;
      let mut cur = host;
      for _ in 0..8 {
        match GetWindow(cur, GW_HWNDPREV) {
          Ok(prev) if !prev.0.is_null() => {
            if prev == self.overlay_old.hwnd || prev == self.overlay_new.hwnd {
              cur = prev;
              continue;
            }
            anchor = prev;
            break;
          }
          _ => break,
        }
      }
      let _ = SetWindowPos(self.overlay_old.hwnd, Some(anchor), 0, 0, 0, 0, flags);
      let _ = SetWindowPos(
        self.overlay_new.hwnd,
        Some(self.overlay_old.hwnd),
        0,
        0,
        0,
        0,
        flags,
      );
    }
    self.visible = true;
    self.hidden_since = None;
  }

  #[must_use]
  pub const fn is_visible(&self) -> bool {
    self.visible
  }

  #[must_use]
  pub fn idle_for(&self, now: Instant) -> Option<Duration> {
    if self.visible {
      None
    } else {
      self
        .hidden_since
        .map(|since| now.saturating_duration_since(since))
    }
  }

  pub fn show_crossfade(
    &mut self,
    from: &SmallWallpaper,
    to: &SmallWallpaper,
    icon_mask: Option<&IconMask>,
  ) -> Result<(), String> {
    // Upload `from` at alpha=255 onto the top overlay first so any visible surface stays covered seamlessly.
    self.upload_small(true, from, icon_mask, 255)?;
    self.upload_small(false, to, icon_mask, 255)?;
    self.show_stacked_above_desktop();
    Ok(())
  }

  /// Runs the 60/120fps fade on `overlay_old` immediately. Returns `(final_eased_progress, completed)`.
  pub fn run_fade(
    &mut self,
    params: FadeRunParams,
    cancel_check: impl Fn() -> bool,
  ) -> (f64, bool) {
    if let Some(target) = params.start_at {
      while !cancel_check() {
        let now = Instant::now();
        if now >= target {
          break;
        }
        self.overlay_old.pump();
        self.overlay_new.pump();
        std::thread::sleep((target - now).min(Duration::from_millis(5)));
      }
    }
    if cancel_check() {
      return (0.0, false);
    }

    let _timer_guard = TimerPeriodGuard::new();
    let frame_period = Duration::from_secs_f64(1.0 / f64::from(params.fps.max(1)));
    let started = Instant::now();
    let mut frames = 0u32;
    let mut last_eased = 0.0;

    while !cancel_check() {
      let elapsed = started.elapsed().as_secs_f64();
      if elapsed >= params.duration {
        break;
      }
      let progress = if params.duration > 0.0 {
        elapsed / params.duration
      } else {
        1.0
      };
      let eased = ease(progress, params.easing);
      last_eased = eased;
      let alpha = (255.0 * (1.0 - eased)).round().clamp(0.0, 255.0) as u8;
      if self.overlay_old.set_alpha(alpha).is_err() {
        return (last_eased, false);
      }
      frames += 1;
      self.overlay_old.pump();
      self.overlay_new.pump();
      let next_frame = started + frame_period.saturating_mul(frames + 1);
      let now = Instant::now();
      if next_frame > now {
        std::thread::sleep((next_frame - now).min(Duration::from_millis(10)));
      }
    }

    if cancel_check() {
      return (last_eased, false);
    }
    let _ = self.overlay_old.set_alpha(0);
    (1.0, true)
  }

  /// Keeps `overlay_new` displayed while waiting for the async BMP + `SPI_SETDESKWALLPAPER` commit + settle.
  /// Returns `true` if hidden cleanly, `false` if interrupted for a newer track.
  pub fn wait_until_committed_and_hide(
    &mut self,
    is_committed: impl Fn() -> bool,
    cancel_check: impl Fn() -> bool,
    settle: f64,
  ) -> bool {
    let mut committed_at: Option<Instant> = None;
    let settle_dur = Duration::from_secs_f64(settle.max(0.0));
    while !cancel_check() {
      if committed_at.is_none() && is_committed() {
        committed_at = Some(Instant::now());
      }
      if let Some(at) = committed_at
        && at.elapsed() >= settle_dur
      {
        self.hide();
        return true;
      }
      self.overlay_old.pump();
      self.overlay_new.pump();
      std::thread::sleep(Duration::from_millis(5));
    }
    false
  }

  pub fn hide(&mut self) {
    if !self.visible {
      return;
    }
    // SAFETY: hides both reusable overlays without destroying HWNDs or DIB buffers.
    unsafe {
      let _ = ShowWindow(self.overlay_old.hwnd, SW_HIDE);
      let _ = ShowWindow(self.overlay_new.hwnd, SW_HIDE);
    }
    self.visible = false;
    self.hidden_since = Some(Instant::now());
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_image_explorer_took_is_read_after_the_header() {
    let mut value = vec![7u8; 24];
    value.extend(
      wide_str("C:\\Riff (natif)\\wallpaper_0.bmp")
        .iter()
        .flat_map(|unit| unit.to_le_bytes()),
    );
    value.resize(800, 0);
    assert_eq!(
      transcoded_source(&value).as_deref(),
      Some("C:\\Riff (natif)\\wallpaper_0.bmp")
    );
    assert_eq!(transcoded_source(&[0; 10]), None);
    assert_eq!(transcoded_source(&[0; 24]), None);
  }

  /// Changes the real wallpaper for a few seconds, then puts the previous one back.
  #[test]
  #[ignore = "changes the wallpaper of this computer"]
  fn a_desktop_without_its_picture_shows_the_next_one() {
    let (path, style) = (get_wallpaper().unwrap(), get_wallpaper_style());
    let dir = crate::test_temp::TempDir::new("wallpaper-explorer");
    let image = |name: &str, rgb| {
      let file = dir.join(name);
      let bmp = super::super::render::encode_bmp_24(&RgbImage::filled(64, 64, rgb));
      std::fs::write(&file, bmp).unwrap();
      file
    };
    let (red, blue) = (
      image("red.bmp", [200, 0, 0]),
      image("blue.bmp", [0, 0, 200]),
    );
    let status = || with_desktop(|desktop| unsafe { desktop.GetStatus() });
    let started = Instant::now();
    let usual = (
      set_wallpaper(&red, true),
      explorer_took(&red),
      started.elapsed(),
    );
    let off = with_desktop(|desktop| unsafe { desktop.Enable(false) });
    let started = Instant::now();
    let hidden = (
      set_wallpaper(&blue, true),
      explorer_took(&blue),
      started.elapsed(),
    );
    let after = status();
    let back = set_wallpaper_raw(&path, true);
    println!(
      "usual {usual:?}, off {off:?}, hidden {hidden:?}, {after:?}, cover {:?}",
      desktop_cover()
    );
    assert!(usual.0 && usual.1 && hidden.0 && hidden.1 && back);
    assert!(matches!(after, Some(Ok(DSS_ENABLED))));
    assert_eq!(get_wallpaper_style(), style);
    assert_eq!(get_wallpaper().as_deref(), Some(path.as_str()));
  }

  #[test]
  fn analyze_and_composite_win11_alpha_black_icons() {
    let base = RgbImage::filled(2, 2, [20, 80, 160]);
    // 3 transparent black pixels + 1 semi-transparent white icon pixel
    let mut bgra = vec![
      0, 0, 0, 0, //
      0, 0, 0, 0, //
      0, 0, 0, 0, //
      128, 128, 128, 128, //
    ];
    let q = analyze_capture_bgra(&bgra, Some(&base));
    assert_eq!(q, CaptureQuality::IconsOverBlack { has_alpha: true });
    composite_bgra_over_base(&mut bgra, &base, q);
    // Transparent pixels receive base BGR + alpha 255
    assert_eq!(&bgra[0..4], &[160, 80, 20, 255]);
    // Icon pixel blends premultiplied white over base
    assert!(bgra[12] > 160 && bgra[15] == 255);
  }

  #[test]
  fn analyze_and_composite_win11_opaque_black_icons() {
    let base = RgbImage::filled(2, 2, [30, 60, 90]);
    let mut bgra = vec![
      0, 0, 0, 255, //
      0, 0, 0, 255, //
      0, 0, 0, 255, //
      200, 210, 220, 255, //
    ];
    let q = analyze_capture_bgra(&bgra, Some(&base));
    assert_eq!(q, CaptureQuality::IconsOverBlack { has_alpha: false });
    composite_bgra_over_base(&mut bgra, &base, q);
    assert_eq!(&bgra[0..4], &[90, 60, 30, 255]);
    assert_eq!(&bgra[12..16], &[200, 210, 220, 255]);
  }

  #[test]
  fn analyze_full_desktop_and_dark_base_non_false_positive() {
    let colorful = RgbImage::filled(2, 2, [50, 100, 150]);
    let mut bgra_full = vec![
      40, 90, 140, 255, //
      45, 95, 145, 255, //
      50, 100, 150, 255, //
      55, 105, 155, 255, //
    ];
    assert_eq!(
      analyze_capture_bgra(&bgra_full, Some(&colorful)),
      CaptureQuality::FullDesktop
    );
    composite_bgra_over_base(&mut bgra_full, &colorful, CaptureQuality::FullDesktop);
    assert_eq!(&bgra_full[0..4], &[40, 90, 140, 255]);

    // If base wallpaper itself is pure black, black capture is genuine FullDesktop.
    let black_base = RgbImage::filled(2, 2, [0, 0, 0]);
    let black_bgra = vec![0u8; 16];
    assert_eq!(
      analyze_capture_bgra(&black_bgra, Some(&black_base)),
      CaptureQuality::FullDesktop
    );
  }

  #[test]
  fn analyze_and_composite_sentinel_background() {
    let base = RgbImage::filled(2, 2, [10, 20, 30]);
    let mut bgra = vec![
      PROBE_SENTINEL_B,
      PROBE_SENTINEL_G,
      PROBE_SENTINEL_R,
      0, //
      PROBE_SENTINEL_B,
      PROBE_SENTINEL_G,
      PROBE_SENTINEL_R,
      0, //
      PROBE_SENTINEL_B,
      PROBE_SENTINEL_G,
      PROBE_SENTINEL_R,
      0, //
      250,
      250,
      250,
      255, //
    ];
    let q = analyze_capture_bgra(&bgra, Some(&base));
    assert_eq!(q, CaptureQuality::IconsOverSentinel);
    composite_bgra_over_base(&mut bgra, &base, q);
    assert_eq!(&bgra[0..4], &[30, 20, 10, 255]);
    assert_eq!(&bgra[12..16], &[250, 250, 250, 255]);

    // Pure sentinel without any non-sentinel pixel is Incomplete.
    let all_sentinel = vec![
      PROBE_SENTINEL_B,
      PROBE_SENTINEL_G,
      PROBE_SENTINEL_R,
      0, //
      PROBE_SENTINEL_B,
      PROBE_SENTINEL_G,
      PROBE_SENTINEL_R,
      0, //
    ];
    assert_eq!(
      analyze_capture_bgra(&all_sentinel, Some(&base)),
      CaptureQuality::Incomplete
    );
  }

  #[test]
  fn extract_and_stamp_icon_mask_preserves_icons_over_base() {
    let mut bgra = vec![
      0, 0, 0, 0, //
      0, 0, 0, 0, //
      0, 0, 0, 0, //
      200, 180, 160, 255, //
    ];
    let mask = extract_icon_mask_from_bgra(
      &bgra,
      2,
      2,
      CaptureQuality::IconsOverBlack { has_alpha: true },
    )
    .expect("alpha mask");
    assert_eq!(mask.pixels.len(), 1);
    let mut dst = vec![
      10, 20, 30, 255, 10, 20, 30, 255, 10, 20, 30, 255, 10, 20, 30, 255,
    ];
    stamp_icon_mask(&mut dst, &mask);
    assert_eq!(&dst[0..4], &[10, 20, 30, 255]);
    assert_eq!(&dst[12..16], &[200, 180, 160, 255]);

    bgra[3] = 255;
    bgra[7] = 255;
    bgra[11] = 255;
    let opaque_mask = extract_icon_mask_from_bgra(
      &bgra,
      2,
      2,
      CaptureQuality::IconsOverBlack { has_alpha: false },
    )
    .expect("opaque mask");
    assert_eq!(opaque_mask.pixels.len(), 1);
    let mut dst2 = [40u8, 50, 60, 255].repeat(4);
    stamp_icon_mask(&mut dst2, &opaque_mask);
    assert_eq!(&dst2[0..4], &[40, 50, 60, 255]);
    assert_eq!(&dst2[12..16], &[200, 180, 160, 255]);
  }
}
