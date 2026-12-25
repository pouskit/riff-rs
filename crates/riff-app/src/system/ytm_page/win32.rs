//! Win32 side of the account page: window, message loop, WebView2 handlers and messages.
//! Every `unsafe` block of `ytm_page` is here.
//!
//! Handlers (window procedure, wry and WebView2 callbacks) only record events in [`EVENTS`] or send them to the
//! owner of the page; the loop of [`run`] acts between two messages. So nothing is torn down from inside a callback,
//! a `WM_CLOSE` received while `build` pumps is handled after it, and no `WM_QUIT` is ever posted
//! (`wait_with_pump` would swallow it).

use super::{CLOSED, FromPage, OPENING, Place, SCRIPT, Shared};
use crate::account_worker::PageError;
use std::cell::{Cell, RefCell};
use std::num::NonZeroIsize;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;
use tokio::sync::mpsc::UnboundedSender;
use webview2_com::Microsoft::Web::WebView2::Win32::{
  COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW, COREWEBVIEW2_PERMISSION_STATE_DENY,
  COREWEBVIEW2_PROCESS_FAILED_KIND, COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
  COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
  GetAvailableCoreWebView2BrowserVersionString, ICoreWebView2, ICoreWebView2_8, ICoreWebView2_19,
};
use webview2_com::{PermissionRequestedEventHandler, ProcessFailedEventHandler, take_pwstr};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
  COLOR_WINDOW, GetMonitorInfoW, GetSysColorBrush, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
  MonitorFromPoint, MonitorFromWindow,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
  CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
  GetMessageW, IDC_ARROW, LoadCursorW, LoadIconW, MSG, PostMessageW, RegisterClassExW,
  SW_SHOWNORMAL, SWP_NOACTIVATE, SWP_NOZORDER, SetForegroundWindow, SetWindowPos, ShowWindow,
  TranslateMessage, WINDOW_EX_STYLE, WM_APP, WM_CLOSE, WM_DPICHANGED, WM_NCDESTROY, WNDCLASSEXW,
  WS_OVERLAPPEDWINDOW,
};
use windows::core::{HSTRING, Interface, PCWSTR, PWSTR, w};
use wry::raw_window_handle::{
  HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle,
};
use wry::{
  NewWindowResponse, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows,
  WebViewExtWindows,
};

const CLASS_NAME: PCWSTR = w!("RiffYouTubeMusicPage");
/// A request waits in the channel of the loop.
const WAKE: u32 = WM_APP + 1;
/// Default resource ID of the executable icon (`winresource`, `set_icon`).
const APP_ICON_ID: usize = 1;

/// Events recorded by the handlers of the window thread, read by its loop.
#[derive(Default)]
struct Events {
  close: Cell<bool>,
  destroyed: Cell<bool>,
  failure: RefCell<Option<PageError>>,
}

thread_local! {
  static EVENTS: Events = Events::default();
}

fn with_events(f: impl FnOnce(&Events)) {
  let _ = EVENTS.try_with(f);
}

fn fail(error: PageError) {
  with_events(|events| {
    if let Ok(mut failure) = events.failure.try_borrow_mut() {
      failure.get_or_insert(error);
    }
  });
}

/// Runs `f`, turning a panic into a failure of the page: unwinding out of an `extern "system"` callback
/// would abort Riff.
fn guarded<R>(fallback: R, f: impl FnOnce() -> R) -> R {
  catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| {
    fail(PageError::WebView("panic".into()));
    fallback
  })
}

fn last_error() -> u32 {
  windows::core::Error::from_thread().code().0.cast_unsigned()
}

fn hresult(context: &str, error: &windows::core::Error) -> String {
  format!("{context}: {:#010x}", error.code().0.cast_unsigned())
}

fn wry_error(context: &str, error: &wry::Error) -> PageError {
  // Only the code: the `Display` of some variants may carry a URL.
  PageError::WebView(match error {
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

fn post(shared: &Shared, message: u32) {
  let hwnd = shared.window.load(Ordering::SeqCst);
  if hwnd > 0 {
    // SAFETY: `PostMessageW` only queues a message; a handle destroyed in the meantime makes it fail. The thread
    // resets the state before destroying its window, which keeps that window short.
    let _ = unsafe { PostMessageW(Some(HWND(hwnd as *mut _)), message, WPARAM(0), LPARAM(0)) };
  }
}

/// A request was put in the channel.
pub(super) fn wake(shared: &Shared) {
  post(shared, WAKE);
}

/// Posts `WM_CLOSE` to the window, or marks the page closed if the window does not exist yet.
pub(super) fn request_close(shared: &Shared) {
  if shared
    .window
    .compare_exchange(OPENING, CLOSED, Ordering::SeqCst, Ordering::SeqCst)
    .is_err()
  {
    post(shared, WM_CLOSE);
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
    // Only there to make `GetMessageW` return: the loop then reads the requests.
    WAKE => true,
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
      fail(PageError::WebView("panic".into()));
      LRESULT(0)
    }
  }
}

fn instance() -> Result<HINSTANCE, PageError> {
  // SAFETY: a null name asks for the executable's own module, which lives as long as the process.
  let module = unsafe { GetModuleHandleW(PCWSTR::null()) }
    .map_err(|e| PageError::Window(e.code().0.cast_unsigned()))?;
  Ok(HINSTANCE(module.0))
}

/// Registers the window class once per process.
fn register_class(instance: HINSTANCE) -> Result<(), PageError> {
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
  registered.map_err(PageError::Window)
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
fn create_window(place: Place, instance: HINSTANCE) -> Result<HWND, PageError> {
  let work = work_area(match place {
    Place::Visible { near } => near,
    Place::Hidden => None,
  });
  // SAFETY: the class and title are static, no parent, menu or parameter.
  let hwnd = unsafe {
    CreateWindowExW(
      WINDOW_EX_STYLE::default(),
      CLASS_NAME,
      w!("Sign in to YouTube Music"),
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
  .map_err(|e| PageError::Window(e.code().0.cast_unsigned()))?;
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
  place: Place,
  data_dir: PathBuf,
  shared: &Shared,
  requests: &Receiver<String>,
  events: &UnboundedSender<FromPage>,
) -> Result<(), PageError> {
  let mut com = Com::init();
  let instance = instance()?;
  register_class(instance)?;
  let hwnd = create_window(place, instance)?;
  let published =
    shared
      .window
      .compare_exchange(OPENING, hwnd.0 as isize, Ordering::SeqCst, Ordering::SeqCst);
  let result = if published.is_ok() {
    if matches!(place, Place::Visible { .. }) {
      // SAFETY: `hwnd` belongs to this thread. Showing a window the user just asked for, from the foreground process.
      unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(hwnd);
      }
    }
    session(place, hwnd, data_dir, &mut com, requests, events)
  } else {
    Ok(())
  };
  shared.window.store(CLOSED, Ordering::SeqCst);
  // SAFETY: `hwnd` was created by this thread and only this function destroys it.
  let _ = unsafe { DestroyWindow(hwnd) };
  drop(com);
  result
}

fn session(
  place: Place,
  hwnd: HWND,
  data_dir: PathBuf,
  com: &mut Com,
  requests: &Receiver<String>,
  events: &UnboundedSender<FromPage>,
) -> Result<(), PageError> {
  let mut context = WebContext::new(Some(data_dir));
  com.build_initializes();
  let webview = build_webview(place, hwnd, &mut context, events)?;
  let core = webview.webview();
  let result = attach_handlers(&core).and_then(|()| {
    quiet(&core, place);
    message_loop(&core, requests)
  });
  drop(core);
  drop(webview);
  result
}

/// Muted, and light when hidden. Older runtimes without these settings do without.
fn quiet(webview: &ICoreWebView2, place: Place) {
  // SAFETY: interfaces obtained from a live WebView on its own thread.
  unsafe {
    if let Ok(webview) = webview.cast::<ICoreWebView2_8>() {
      let _ = webview.SetIsMuted(true);
    }
    if matches!(place, Place::Hidden)
      && let Ok(webview) = webview.cast::<ICoreWebView2_19>()
    {
      let _ = webview.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW);
    }
  }
}

fn build_webview(
  place: Place,
  hwnd: HWND,
  context: &mut WebContext,
  events: &UnboundedSender<FromPage>,
) -> Result<WebView, PageError> {
  let (moves, messages) = (events.clone(), events.clone());
  let mut browser_args = String::from("--disable-features=msWebOOUI,msPdfOOUI");
  if let Some(proxy) = riff_core::net::system_proxy::shared().browser_argument() {
    browser_args.push(' ');
    browser_args.push_str(&proxy);
  }
  WebViewBuilder::new_with_web_context(context)
    .with_url(super::HOME)
    .with_devtools(false)
    .with_autoplay(false)
    .with_clipboard(false)
    .with_hotkeys_zoom(false)
    // Replaces wry's default, which also turns off SmartScreen (`msSmartScreenProtection`). Its other defaults
    // only apply with autoplay, unused here, or with its own proxy option: the proxy typed in Riff is given above.
    // Same value for both places: they share a profile.
    .with_additional_browser_args(browser_args)
    .with_initialization_script(SCRIPT)
    .with_navigation_handler(move |url| {
      guarded(false, || {
        let (allowed, event) = super::navigate(place, &url);
        if let Some(event) = event {
          let _ = moves.send(event);
        }
        allowed
      })
    })
    .with_new_window_req_handler(move |url, _| {
      guarded((), || {
        if matches!(place, Place::Visible { .. }) {
          super::open_in_browser(&url);
        }
      });
      NewWindowResponse::Deny
    })
    .with_download_started_handler(|_, _| false)
    .with_ipc_handler(move |request| {
      guarded((), || {
        if let Some(event) = super::read_message(&request.uri().to_string(), request.body()) {
          let _ = messages.send(event);
        }
      });
    })
    .build(&Parent(hwnd))
    .map_err(|e| wry_error("build", &e))
}

/// Refuses every permission, ends the page if its browser or page process dies.
fn attach_handlers(webview: &ICoreWebView2) -> Result<(), PageError> {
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
        fail(PageError::WebView("process failed".into()));
      }
      Ok(())
    })
  }));
  let mut token = 0i64;
  // SAFETY: `webview` is alive; handlers are COM objects kept by WebView2, `token` a valid output.
  unsafe {
    webview
      .add_PermissionRequested(&permissions, &raw mut token)
      .map_err(|e| PageError::WebView(hresult("permission handler", &e)))?;
    webview
      .add_ProcessFailed(&failures, &raw mut token)
      .map_err(|e| PageError::WebView(hresult("failure handler", &e)))?;
  }
  Ok(())
}

fn message_loop(webview: &ICoreWebView2, requests: &Receiver<String>) -> Result<(), PageError> {
  let mut msg = MSG::default();
  loop {
    let (failure, closed) = EVENTS
      .try_with(|events| {
        (
          events
            .failure
            .try_borrow_mut()
            .ok()
            .and_then(|mut f| f.take()),
          events.close.get() || events.destroyed.get(),
        )
      })
      .unwrap_or((Some(PageError::WebView("thread state".into())), true));
    if let Some(failure) = failure {
      return Err(failure);
    }
    if closed {
      return Ok(());
    }
    while let Ok(request) = requests.try_recv() {
      // SAFETY: `webview` is alive on this thread, the text is copied by the call.
      unsafe { webview.PostWebMessageAsJson(&HSTRING::from(request)) }
        .map_err(|e| PageError::WebView(hresult("post message", &e)))?;
    }
    // SAFETY: `msg` is a valid output; no window filter, so WebView2's own messages are dispatched too.
    match unsafe { GetMessageW(&raw mut msg, None, 0, 0) }.0 {
      -1 => return Err(PageError::Window(last_error())),
      // `WM_QUIT` posted to this thread by someone else: stop as if closed.
      0 => return Ok(()),
      _ => {}
    }
    // SAFETY: `msg` was just filled by `GetMessageW`.
    unsafe {
      let _ = TranslateMessage(&raw const msg);
      DispatchMessageW(&raw const msg);
    }
  }
}
