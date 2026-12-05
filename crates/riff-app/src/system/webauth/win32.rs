//! Win32 side of the sign-in window: class, placement, message loop, WebView2 handlers and cookie reading.
//! Every `unsafe` block of `webauth` is here.
//!
//! Handlers (window procedure, wry and WebView2 callbacks) only record events in [`EVENTS`]; the loop of
//! [`run`] acts on them between two messages. So nothing is torn down from inside a callback, a `WM_CLOSE`
//! received while `build` pumps is handled after it, and no `WM_QUIT` is ever posted (`wait_with_pump` would
//! swallow it).

use super::cookies::{self, RawCookie};
use super::{CANCELLED, LoginError, LoginRequest, OPENING, SealedCookies};
use std::cell::{Cell, RefCell};
use std::num::NonZeroIsize;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::Instant;
use webview2_com::Microsoft::Web::WebView2::Win32::{
  COREWEBVIEW2_PERMISSION_STATE_DENY, COREWEBVIEW2_PROCESS_FAILED_KIND,
  COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
  COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
  GetAvailableCoreWebView2BrowserVersionString, ICoreWebView2, ICoreWebView2_2,
  ICoreWebView2Cookie, ICoreWebView2CookieList, ICoreWebView2CookieManager,
};
use webview2_com::{
  GetCookiesCompletedHandler, PermissionRequestedEventHandler, ProcessFailedEventHandler,
  take_pwstr,
};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
  COLOR_WINDOW, GetMonitorInfoW, GetSysColorBrush, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
  MonitorFromPoint, MonitorFromWindow,
};
use windows::Win32::System::Com::{
  COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
  CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
  GetMessageW, IDC_ARROW, KillTimer, LoadCursorW, LoadIconW, MSG, PostMessageW, RegisterClassExW,
  SW_SHOWNORMAL, SWP_NOACTIVATE, SWP_NOZORDER, SetForegroundWindow, SetTimer, SetWindowPos,
  ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WM_CLOSE, WM_DPICHANGED, WM_NCDESTROY, WM_TIMER,
  WNDCLASSEXW, WS_OVERLAPPEDWINDOW,
};
use windows::core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR, w};
use wry::raw_window_handle::{
  HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle,
};
use wry::{
  NewWindowResponse, PageLoadEvent, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows,
  WebViewExtWindows,
};
use zeroize::{Zeroize, Zeroizing};

const CLASS_NAME: PCWSTR = w!("RiffSignInWindow");
/// Cookie check while the window is open: pages that sign in through script never finish a navigation.
const CHECK_TIMER: usize = 1;
const CHECK_INTERVAL_MS: u32 = 1_500;
/// Most cookies read from one `GetCookies` answer.
const MAX_COOKIES_READ: u32 = 3_000;
/// Default resource ID of the executable icon (`winresource`, `set_icon`).
const APP_ICON_ID: usize = 1;

/// Events recorded by the handlers of the window thread, read by its loop.
#[derive(Default)]
struct Events {
  close: Cell<bool>,
  check: Cell<bool>,
  destroyed: Cell<bool>,
  failure: RefCell<Option<LoginError>>,
  cookies: RefCell<Option<Result<Vec<RawCookie>, String>>>,
}

thread_local! {
  static EVENTS: Events = Events::default();
}

fn with_events(f: impl FnOnce(&Events)) {
  let _ = EVENTS.try_with(f);
}

fn fail(error: LoginError) {
  with_events(|events| {
    if let Ok(mut failure) = events.failure.try_borrow_mut() {
      failure.get_or_insert(error);
    }
  });
}

/// Runs `f`, turning a panic into a failure of the sign-in: unwinding out of an `extern "system"` callback
/// would abort Riff.
fn guarded<R>(fallback: R, f: impl FnOnce() -> R) -> R {
  catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| {
    fail(LoginError::WebView("panic".into()));
    fallback
  })
}

fn last_error() -> u32 {
  windows::core::Error::from_thread().code().0.cast_unsigned()
}

fn hresult(context: &str, error: &windows::core::Error) -> String {
  format!("{context}: {:#010x}", error.code().0.cast_unsigned())
}

fn wry_error(context: &str, error: &wry::Error) -> LoginError {
  // Only the code: the `Display` of some variants may carry a URL.
  LoginError::WebView(match error {
    wry::Error::WebView2Error(webview2_com::Error::WindowsError(error)) => hresult(context, error),
    _ => context.to_owned(),
  })
}

/// Installed WebView2 runtime version, `None` if absent.
pub(super) fn runtime_version() -> Option<String> {
  let mut version = PWSTR::null();
  // SAFETY: a null folder asks for the installed runtime; `version` is a valid output that receives a
  // `CoTaskMemAlloc` string, freed by `take_pwstr` (which accepts null).
  let found =
    unsafe { GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &raw mut version) };
  let text = take_pwstr(version);
  (found.is_ok() && !text.is_empty()).then_some(text)
}

/// Posts `WM_CLOSE` to the window, or marks the sign-in cancelled if the window does not exist yet.
pub(super) fn request_close(state: &AtomicIsize) {
  match state.compare_exchange(OPENING, CANCELLED, Ordering::SeqCst, Ordering::SeqCst) {
    Err(hwnd) if hwnd > 0 => {
      // SAFETY: `PostMessageW` only queues a message; a handle destroyed in the meantime makes it fail. The
      // thread resets the state before destroying its window, which keeps that window short.
      let _ = unsafe { PostMessageW(Some(HWND(hwnd as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0)) };
    }
    _ => {}
  }
}

/// Window procedure: records events, never tears anything down.
unsafe extern "system" fn window_proc(
  hwnd: HWND,
  msg: u32,
  wparam: WPARAM,
  lparam: LPARAM,
) -> LRESULT {
  let handled = catch_unwind(AssertUnwindSafe(|| match msg {
    WM_CLOSE => {
      with_events(|events| events.close.set(true));
      true
    }
    WM_TIMER if wparam.0 == CHECK_TIMER => {
      with_events(|events| events.check.set(true));
      true
    }
    WM_DPICHANGED => {
      let suggested = lparam.0 as *const RECT;
      // SAFETY: for `WM_DPICHANGED`, a non-null `lparam` points to the suggested window rectangle, valid during
      // the call.
      if let Some(r) = unsafe { suggested.as_ref() } {
        // SAFETY: `hwnd` is the window receiving this message, on its own thread.
        let _ = unsafe {
          SetWindowPos(
            hwnd,
            None,
            r.left,
            r.top,
            r.right.saturating_sub(r.left),
            r.bottom.saturating_sub(r.top),
            SWP_NOZORDER | SWP_NOACTIVATE,
          )
        };
      }
      true
    }
    WM_NCDESTROY => {
      with_events(|events| events.destroyed.set(true));
      false
    }
    _ => false,
  }));
  match handled {
    Ok(true) => LRESULT(0),
    Ok(false) => {
      // SAFETY: default processing of a message received by this window procedure, same arguments.
      unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }
    Err(_) => {
      fail(LoginError::WebView("panic".into()));
      LRESULT(0)
    }
  }
}

fn instance() -> Result<HINSTANCE, LoginError> {
  // SAFETY: a null name asks for the executable's own module, which lives as long as the process.
  let module = unsafe { GetModuleHandleW(PCWSTR::null()) }
    .map_err(|e| LoginError::Window(e.code().0.cast_unsigned()))?;
  Ok(HINSTANCE(module.0))
}

/// Registers the window class once per process.
fn register_class(instance: HINSTANCE) -> Result<(), LoginError> {
  static REGISTERED: OnceLock<Result<(), u32>> = OnceLock::new();
  let registered = REGISTERED.get_or_init(|| {
    // SAFETY: icon and cursor are loaded from this module and the system; a failure leaves the default.
    let (icon, cursor) = unsafe {
      (
        LoadIconW(Some(instance), PCWSTR(APP_ICON_ID as *const u16)).unwrap_or_default(),
        LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
      )
    };
    let class = WNDCLASSEXW {
      cbSize: size_of::<WNDCLASSEXW>() as u32,
      style: CS_HREDRAW | CS_VREDRAW,
      lpfnWndProc: Some(window_proc),
      hInstance: instance,
      hIcon: icon,
      hCursor: cursor,
      // SAFETY: system color brush, owned by the system, never freed.
      hbrBackground: unsafe { GetSysColorBrush(COLOR_WINDOW) },
      lpszClassName: CLASS_NAME,
      ..Default::default()
    };
    // SAFETY: `class` is fully initialized; its name is a static string and its procedure lives forever.
    if unsafe { RegisterClassExW(&raw const class) } == 0 {
      Err(last_error())
    } else {
      Ok(())
    }
  });
  registered.map_err(LoginError::Window)
}

/// Work area `[left, top, right, bottom]` of the monitor of `near`, else of the primary monitor.
fn work_area(near: Option<isize>) -> [i32; 4] {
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

/// Hidden top-level window without owner (an owner on another thread would couple both input queues), sized
/// for the DPI of the monitor of `near`.
fn create_window(req: &LoginRequest, instance: HINSTANCE) -> Result<HWND, LoginError> {
  let work = work_area(req.near);
  let title = HSTRING::from(req.title);
  // SAFETY: the class is registered by this module, `title` outlives the call, no parent, menu or parameter.
  let hwnd = unsafe {
    CreateWindowExW(
      WINDOW_EX_STYLE::default(),
      CLASS_NAME,
      &title,
      WS_OVERLAPPEDWINDOW,
      work[0],
      work[1],
      100,
      100,
      None,
      None,
      Some(instance),
      None,
    )
  }
  .map_err(|e| LoginError::Window(e.code().0.cast_unsigned()))?;
  // SAFETY: `hwnd` was just created by this thread. Per-monitor DPI: the window already sits on the target monitor.
  let dpi = unsafe { GetDpiForWindow(hwnd) };
  let [x, y, width, height] = super::window_rect(work, dpi);
  // SAFETY: same window, same thread.
  let _ = unsafe {
    SetWindowPos(
      hwnd,
      None,
      x,
      y,
      width,
      height,
      SWP_NOZORDER | SWP_NOACTIVATE,
    )
  };
  Ok(hwnd)
}

/// HWND lent to `WebViewBuilder::build`.
struct Parent(HWND);

impl HasWindowHandle for Parent {
  fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
    let raw = NonZeroIsize::new(self.0.0 as isize).ok_or(HandleError::Unavailable)?;
    // SAFETY: the window belongs to this thread and outlives the borrow: it is destroyed only after the WebView.
    Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(Win32WindowHandle::new(raw))) })
  }
}

/// COM initializations of the window thread, undone after its window is gone.
struct Com {
  inits: u32,
}

impl Com {
  /// Single-threaded apartment, as wry needs it.
  fn init() -> Self {
    // SAFETY: first COM call of this new thread, no reserved pointer; balanced in `Drop` if it succeeded.
    let status = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    Self {
      inits: u32::from(status.is_ok()),
    }
  }

  /// `WebViewBuilder::build` calls `CoInitializeEx(None, COINIT_APARTMENTTHREADED)` first thing and ignores the
  /// result (wry 0.58.2, `webview2/mod.rs:127`). Once this thread is in that apartment, that call returns
  /// `S_FALSE`, a success to balance too. Unknown if ours failed: then nothing is counted.
  fn build_initializes(&mut self) {
    if self.inits > 0 {
      self.inits += 1;
    }
  }
}

impl Drop for Com {
  fn drop(&mut self) {
    for _ in 0..self.inits {
      // SAFETY: one call per successful `CoInitializeEx` of this thread, after its window and WebView are gone.
      unsafe { CoUninitialize() };
    }
  }
}

/// Window thread body: window, WebView2, loop, teardown. The WebView is dropped before its window, COM is
/// released last.
pub(super) fn run(
  req: &LoginRequest,
  data_dir: PathBuf,
  state: &AtomicIsize,
) -> Result<SealedCookies, LoginError> {
  let mut com = Com::init();
  let instance = instance()?;
  register_class(instance)?;
  let hwnd = create_window(req, instance)?;
  let published =
    state.compare_exchange(OPENING, hwnd.0 as isize, Ordering::SeqCst, Ordering::SeqCst);
  let result = if published.is_ok() {
    // SAFETY: `hwnd` belongs to this thread. Showing a window the user just asked for, from the foreground process.
    unsafe {
      let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
      let _ = SetForegroundWindow(hwnd);
    }
    session(req, hwnd, data_dir, &mut com)
  } else {
    Err(LoginError::Cancelled)
  };
  state.store(super::FINISHED, Ordering::SeqCst);
  // SAFETY: `hwnd` was created by this thread and only this function destroys it.
  let _ = unsafe { DestroyWindow(hwnd) };
  drop(com);
  result
}

fn session(
  req: &LoginRequest,
  hwnd: HWND,
  data_dir: PathBuf,
  com: &mut Com,
) -> Result<SealedCookies, LoginError> {
  let deadline = Instant::now() + req.timeout;
  let mut context = WebContext::new(Some(data_dir));
  com.build_initializes();
  let webview = build_webview(req, hwnd, &mut context)?;
  let result = attach_handlers(&webview.webview()).and_then(|manager| {
    // SAFETY: timer of this thread's window, killed below before the window goes.
    unsafe { SetTimer(Some(hwnd), CHECK_TIMER, CHECK_INTERVAL_MS, None) };
    let result = message_loop(req, &manager, deadline);
    // SAFETY: same window and timer.
    let _ = unsafe { KillTimer(Some(hwnd), CHECK_TIMER) };
    result
  });
  drop(webview);
  result
}

fn build_webview(
  req: &LoginRequest,
  hwnd: HWND,
  context: &mut WebContext,
) -> Result<WebView, LoginError> {
  let navigation = *req;
  WebViewBuilder::new_with_web_context(context)
    .with_url(req.start_url)
    .with_incognito(true)
    .with_devtools(false)
    .with_autoplay(false)
    .with_clipboard(false)
    .with_hotkeys_zoom(false)
    // Replaces wry's default, which also turns off SmartScreen (`msSmartScreenProtection`). Its other defaults
    // only apply with autoplay or a proxy, both unused here.
    .with_additional_browser_args("--disable-features=msWebOOUI,msPdfOOUI")
    .with_navigation_handler(move |url| guarded(false, || super::navigate(&navigation, &url)))
    .with_new_window_req_handler(|url, _| {
      guarded((), || super::open_in_browser(&url));
      NewWindowResponse::Deny
    })
    .with_download_started_handler(|_, _| false)
    .with_on_page_load_handler(|event, _| {
      guarded((), || {
        if matches!(event, PageLoadEvent::Finished) {
          with_events(|events| events.check.set(true));
        }
      });
    })
    .build(&Parent(hwnd))
    .map_err(|e| wry_error("build", &e))
}

/// Refuses every permission, ends the sign-in if the browser or page process dies, returns the cookie manager.
fn attach_handlers(webview: &ICoreWebView2) -> Result<ICoreWebView2CookieManager, LoginError> {
  let permissions = PermissionRequestedEventHandler::create(Box::new(|_, args| {
    guarded(Ok(()), || match args {
      // SAFETY: `args` is the live event argument of this callback.
      Some(args) => unsafe { args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY) },
      None => Ok(()),
    })
  }));
  let failures = ProcessFailedEventHandler::create(Box::new(|_, args| {
    guarded(Ok(()), || {
      let Some(args) = args else {
        return Ok(());
      };
      // The default value (0) is `BROWSER_PROCESS_EXITED`: only a kind actually read counts.
      let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
      // SAFETY: `args` is the live event argument of this callback, `kind` a valid output.
      unsafe { args.ProcessFailedKind(&raw mut kind) }?;
      if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED
        || kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED
      {
        fail(LoginError::WebView("process failed".into()));
      }
      Ok(())
    })
  }));
  let mut token = 0i64;
  // SAFETY: `webview` is alive; handlers are COM objects kept by WebView2, `token` a valid output.
  unsafe {
    webview
      .add_PermissionRequested(&permissions, &raw mut token)
      .map_err(|e| LoginError::WebView(hresult("permission handler", &e)))?;
    webview
      .add_ProcessFailed(&failures, &raw mut token)
      .map_err(|e| LoginError::WebView(hresult("failure handler", &e)))?;
  }
  webview
    .cast::<ICoreWebView2_2>()
    // SAFETY: `ICoreWebView2_2` obtained from a live WebView.
    .and_then(|webview| unsafe { webview.CookieManager() })
    .map_err(|e| LoginError::Cookies(hresult("cookie manager", &e)))
}

/// Progress of one cookie check: `GetCookies` is called for each URL of `cookie_urls` in turn.
#[derive(Default)]
struct Check {
  gathered: Vec<RawCookie>,
  next_url: usize,
  in_flight: bool,
}

fn message_loop(
  req: &LoginRequest,
  manager: &ICoreWebView2CookieManager,
  deadline: Instant,
) -> Result<SealedCookies, LoginError> {
  let mut check = Check::default();
  let mut msg = MSG::default();
  loop {
    if let Some(end) = step(req, manager, deadline, &mut check) {
      return end;
    }
    // SAFETY: `msg` is a valid output; no window filter, so WebView2's own messages are dispatched too.
    match unsafe { GetMessageW(&raw mut msg, None, 0, 0) }.0 {
      -1 => return Err(LoginError::Window(last_error())),
      // `WM_QUIT` posted to this thread by someone else: stop as if closed.
      0 => return Err(LoginError::Cancelled),
      _ => {}
    }
    // SAFETY: `msg` was just filled by `GetMessageW`.
    unsafe {
      let _ = TranslateMessage(&raw const msg);
      DispatchMessageW(&raw const msg);
    }
  }
}

/// Acts on recorded events. `Some` ends the sign-in.
fn step(
  req: &LoginRequest,
  manager: &ICoreWebView2CookieManager,
  deadline: Instant,
  check: &mut Check,
) -> Option<Result<SealedCookies, LoginError>> {
  let (failure, closed, answer, wanted) = EVENTS
    .try_with(|events| {
      (
        events
          .failure
          .try_borrow_mut()
          .ok()
          .and_then(|mut f| f.take()),
        events.close.get() || events.destroyed.get(),
        events
          .cookies
          .try_borrow_mut()
          .ok()
          .and_then(|mut c| c.take()),
        events.check.get(),
      )
    })
    .unwrap_or((
      Some(LoginError::WebView("thread state".into())),
      true,
      None,
      false,
    ));
  if let Some(failure) = failure {
    return Some(Err(failure));
  }
  if closed {
    return Some(Err(LoginError::Cancelled));
  }
  if Instant::now() >= deadline {
    return Some(Err(LoginError::TimedOut));
  }
  if let Some(answer) = answer {
    check.in_flight = false;
    match answer {
      Ok(mut list) => check.gathered.append(&mut list),
      Err(context) => return Some(Err(LoginError::Cookies(context))),
    }
    if check.next_url == req.cookie_urls.len() {
      let jar = cookies::jar(std::mem::take(&mut check.gathered), req.keep_domains);
      if cookies::required_met(req.required, &jar) {
        return Some(super::seal_jar(req.purpose, &jar));
      }
    }
  }
  if check.in_flight {
    return None;
  }
  if check.next_url == req.cookie_urls.len() {
    if !wanted {
      return None;
    }
    with_events(|events| events.check.set(false));
    check.next_url = 0;
  }
  let url = req.cookie_urls.get(check.next_url)?;
  check.next_url += 1;
  check.in_flight = true;
  request_cookies(manager, url).err().map(Err)
}

/// Asks WebView2 for the cookies of `url`. The answer arrives as a message on this thread.
fn request_cookies(manager: &ICoreWebView2CookieManager, url: &str) -> Result<(), LoginError> {
  let handler = GetCookiesCompletedHandler::create(Box::new(|status, list| {
    guarded(Ok(()), || {
      let answer = status
        .map_err(|e| hresult("GetCookies", &e))
        .and_then(|()| read_list(list.as_ref()));
      with_events(|events| {
        if let Ok(mut slot) = events.cookies.try_borrow_mut() {
          *slot = Some(answer);
        }
      });
      Ok(())
    })
  }));
  // SAFETY: `manager` is alive, the URL is copied by the call, the handler is a COM object kept by WebView2.
  unsafe { manager.GetCookies(&HSTRING::from(url), &handler) }
    .map_err(|e| LoginError::Cookies(hresult("GetCookies", &e)))
}

fn read_list(list: Option<&ICoreWebView2CookieList>) -> Result<Vec<RawCookie>, String> {
  let Some(list) = list else {
    return Ok(Vec::new());
  };
  let mut count = 0u32;
  // SAFETY: `list` is the live result of `GetCookies`, `count` a valid output.
  unsafe { list.Count(&raw mut count) }.map_err(|e| hresult("cookie count", &e))?;
  (0..count.min(MAX_COOKIES_READ))
    .map(|index| {
      // SAFETY: `index` is below the count read just above.
      let cookie = unsafe { list.GetValueAtIndex(index) }.map_err(|e| hresult("cookie", &e))?;
      read_cookie(&cookie).map_err(|e| hresult("cookie field", &e))
    })
    .collect()
}

/// Same fields as wry (`webview2/mod.rs`, `cookie_from_win32`), without its `cookie` crate: the domain keeps
/// its leading dot.
fn read_cookie(cookie: &ICoreWebView2Cookie) -> windows::core::Result<RawCookie> {
  let (mut name, mut value, mut domain, mut path) =
    (PWSTR::null(), PWSTR::null(), PWSTR::null(), PWSTR::null());
  let (mut expires, mut session, mut http_only, mut secure) =
    (0f64, BOOL::default(), BOOL::default(), BOOL::default());
  // SAFETY: `cookie` is a live cookie object, every output is valid. Strings are `CoTaskMemAlloc` buffers
  // owned from here on and freed right below, also on error.
  let read = unsafe {
    cookie
      .Name(&raw mut name)
      .and_then(|()| cookie.Value(&raw mut value))
      .and_then(|()| cookie.Domain(&raw mut domain))
      .and_then(|()| cookie.Path(&raw mut path))
      .and_then(|()| cookie.Expires(&raw mut expires))
      .and_then(|()| cookie.IsSession(&raw mut session))
      .and_then(|()| cookie.IsHttpOnly(&raw mut http_only))
      .and_then(|()| cookie.IsSecure(&raw mut secure))
  };
  let raw = RawCookie {
    name: take_pwstr(name),
    value: take_secret(value),
    domain: take_pwstr(domain),
    path: take_pwstr(path),
    expires,
    session: session.as_bool(),
    http_only: http_only.as_bool(),
    secure: secure.as_bool(),
  };
  read.map(|()| raw)
}

/// Copies a `CoTaskMemAlloc` string into a buffer zeroed on drop, then zeroes and frees the original.
fn take_secret(text: PWSTR) -> Zeroizing<String> {
  if text.is_null() {
    return Zeroizing::new(String::new());
  }
  // SAFETY: `text` is a nul-terminated UTF-16 string owned by us until the `CoTaskMemFree` below.
  let units = unsafe { std::slice::from_raw_parts_mut(text.0, text.as_wide().len()) };
  // Sized up front: never reallocated, so no copy of the value is left behind.
  let mut value = Zeroizing::new(String::with_capacity(units.len() * 3));
  for c in char::decode_utf16(units.iter().copied()) {
    value.push(c.unwrap_or(char::REPLACEMENT_CHARACTER));
  }
  units.zeroize();
  // SAFETY: allocated by WebView2 with `CoTaskMemAlloc`, not used afterwards.
  unsafe { CoTaskMemFree(Some(text.0.cast_const().cast())) };
  value
}
