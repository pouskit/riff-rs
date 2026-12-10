//! Windows system thread: Win32 message loop for `tray-icon` and `global-hotkey`, invisible window for sleep.

use crate::system::host::{Core, Host, HostInit, HostRequest, Report};
use crate::system::{SystemEvent, hotkeys, tray::Tray};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;
use windows::Win32::Foundation::{HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::{
  HPOWERNOTIFY, RegisterSuspendResumeNotification, UnregisterSuspendResumeNotification,
};
use windows::Win32::System::RemoteDesktop::{
  NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
  CreateWindowExW, DEVICE_NOTIFY_WINDOW_HANDLE, DefWindowProcW, DestroyWindow, DispatchMessageW,
  GetMessageW, HWND_MESSAGE, MSG, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, PM_NOREMOVE,
  PeekMessageW, PostThreadMessageW, RegisterClassW, TranslateMessage, WM_APP, WM_ENDSESSION,
  WM_POWERBROADCAST, WM_QUERYENDSESSION, WM_WTSSESSION_CHANGE, WNDCLASSW, WS_OVERLAPPED,
  WTS_SESSION_UNLOCK,
};
use windows::core::w;

/// Set by the sleep window, read by the loop after each message.
static RESUMED: AtomicBool = AtomicBool::new(false);
/// Set on wake from sleep only (not on unlock: the network does not change).
static WOKE: AtomicBool = AtomicBool::new(false);
/// The two wake notifications often arrive together: a second one within this delay is ignored.
const WAKE_COALESCE: Duration = Duration::from_secs(5);

/// Raises `RESUMED` and wakes the loop: the notification is sent and handled inside `GetMessageW`,
/// which only returns on a posted message, so one is posted to the own thread to read the flags now.
fn signal_resumed() {
  RESUMED.store(true, Ordering::SeqCst);
  // SAFETY: called from a window procedure running on the system thread, whose message queue exists.
  let _ = unsafe { PostThreadMessageW(GetCurrentThreadId(), WM_POWER_FLAGS, WPARAM(0), LPARAM(0)) };
}

/// `WM_POWERBROADCAST` received by the window `source`: logged, and a resume raises `WOKE`.
fn power_broadcast(source: &'static str, wparam: WPARAM) {
  let code = wparam.0 as u32;
  tracing::info!(window = source, wparam = code, "WM_POWERBROADCAST received");
  if matches!(code, PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND) {
    WOKE.store(true, Ordering::SeqCst);
    signal_resumed();
  }
}

unsafe extern "system" fn power_proc(
  window: HWND,
  message: u32,
  wparam: WPARAM,
  lparam: LPARAM,
) -> LRESULT {
  if message == WM_POWERBROADCAST {
    power_broadcast("power", wparam);
  } else if message == WM_WTSSESSION_CHANGE && wparam.0 as u32 == WTS_SESSION_UNLOCK {
    signal_resumed();
  }
  // SAFETY: direct call of the default procedure with the received arguments.
  unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

/// Thread message that only makes `GetMessageW` return after a wake or unlock (distinct from `WM_APP`).
const WM_POWER_FLAGS: u32 = WM_APP + 1;

/// Windowless window that receives sleep and unlock messages.
struct PowerWatcher {
  window: HWND,
  /// Directed suspend/resume notifications: a message-only window gets no broadcast.
  power: Option<HPOWERNOTIFY>,
}

impl PowerWatcher {
  fn create() -> io::Result<Self> {
    // SAFETY: class and window local to the calling thread, destroyed in `Drop`.
    unsafe {
      let instance = HINSTANCE(GetModuleHandleW(None).map_err(io::Error::other)?.0);
      let class = WNDCLASSW {
        lpfnWndProc: Some(power_proc),
        hInstance: instance,
        lpszClassName: w!("RiffPowerWatcher"),
        ..Default::default()
      };
      RegisterClassW(&class);
      let window = CreateWindowExW(
        Default::default(),
        class.lpszClassName,
        w!("Riff"),
        WS_OVERLAPPED,
        0,
        0,
        0,
        0,
        Some(HWND_MESSAGE),
        None,
        Some(instance),
        None,
      )
      .map_err(io::Error::other)?;
      let _ = WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION);
      // SAFETY (this call): `window` is valid; the registration is released in `Drop`.
      let power = RegisterSuspendResumeNotification(HANDLE(window.0), DEVICE_NOTIFY_WINDOW_HANDLE)
        .inspect(|_| tracing::info!("suspend/resume notification registered"))
        .inspect_err(|error| tracing::warn!(%error, "wake from sleep not notified"))
        .ok();
      Ok(Self { window, power })
    }
  }
}

impl Drop for PowerWatcher {
  fn drop(&mut self) {
    // SAFETY: the window and the registration were created by `create` on this thread.
    unsafe {
      if let Some(power) = self.power.take() {
        let _ = UnregisterSuspendResumeNotification(power);
      }
      let _ = WTSUnRegisterSessionNotification(self.window);
      let _ = DestroyWindow(self.window);
    }
  }
}

unsafe extern "system" fn session_proc(
  window: HWND,
  message: u32,
  wparam: WPARAM,
  lparam: LPARAM,
) -> LRESULT {
  match message {
    // Windows shutdown or restart: the playback state is written before the process ends.
    WM_QUERYENDSESSION => {
      crate::resume::flush();
      LRESULT(1)
    }
    WM_ENDSESSION => {
      if wparam.0 != 0 {
        crate::resume::flush();
      }
      LRESULT(0)
    }
    // Top-level windows receive the power broadcast, unlike the message-only one.
    WM_POWERBROADCAST => {
      power_broadcast("session", wparam);
      LRESULT(1)
    }
    // SAFETY: direct call of the default procedure with the received arguments.
    _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
  }
}

/// Top-level window never shown: a message window (`HWND_MESSAGE`) does not receive the session end.
struct SessionWatcher(HWND);

impl SessionWatcher {
  fn create() -> io::Result<Self> {
    // SAFETY: class and window local to the calling thread, destroyed in `Drop`.
    unsafe {
      let instance = HINSTANCE(GetModuleHandleW(None).map_err(io::Error::other)?.0);
      let class = WNDCLASSW {
        lpfnWndProc: Some(session_proc),
        hInstance: instance,
        lpszClassName: w!("RiffSessionWatcher"),
        ..Default::default()
      };
      RegisterClassW(&class);
      let window = CreateWindowExW(
        Default::default(),
        class.lpszClassName,
        w!("Riff"),
        WS_OVERLAPPED,
        0,
        0,
        0,
        0,
        None,
        None,
        Some(instance),
        None,
      )
      .map_err(io::Error::other)?;
      Ok(Self(window))
    }
  }
}

impl Drop for SessionWatcher {
  fn drop(&mut self) {
    // SAFETY: the window was created by `create` on this thread.
    unsafe {
      let _ = DestroyWindow(self.0);
    }
  }
}

/// Starts the system thread. Returns the handle once the message loop is ready.
pub fn spawn(
  events: UnboundedSender<SystemEvent>,
  init: HostInit,
  report: Arc<Report>,
) -> io::Result<Host> {
  let (requests, receiver) = mpsc::channel();
  let (ready, ready_receiver) = mpsc::channel();
  let thread_report = Arc::clone(&report);
  let join = std::thread::Builder::new()
    .name("riff-system-host".into())
    .spawn(move || run(&events, &receiver, init, &thread_report, &ready))?;
  let thread_id = ready_receiver
    .recv()
    .map_err(|_| io::Error::other("system host thread did not start"))?;
  let wake = Box::new(move || {
    // SAFETY: `thread_id` is that of the system thread; a message lost after its end has no effect.
    let _ = unsafe { PostThreadMessageW(thread_id, WM_APP, WPARAM(0), LPARAM(0)) };
  });
  Ok(Host::new(requests, wake, join, report))
}

fn register_hotkeys(manager: &GlobalHotKeyManager, report: &Report) {
  let mut failed = Vec::new();
  for (hotkey, _) in hotkeys::bindings() {
    if let Err(error) = manager.register(hotkey) {
      tracing::warn!(%error, shortcut = %hotkeys::describe(&hotkey), "global shortcut rejected");
      failed.push(hotkeys::describe(&hotkey));
    }
  }
  if let Ok(mut list) = report.failed_hotkeys.lock() {
    *list = failed;
  }
}

fn unregister_hotkeys(manager: &GlobalHotKeyManager) {
  for (hotkey, _) in hotkeys::bindings() {
    let _ = manager.unregister(hotkey);
  }
}

fn run(
  events: &UnboundedSender<SystemEvent>,
  requests: &Receiver<HostRequest>,
  init: HostInit,
  report: &Arc<Report>,
  ready: &mpsc::Sender<u32>,
) {
  let mut message = MSG::default();
  // SAFETY: a first `PeekMessageW` creates the thread's message queue before announcing its id; `message` is a valid output.
  let thread_id = unsafe {
    let _ = PeekMessageW(&mut message, None, WM_APP, WM_APP, PM_NOREMOVE);
    GetCurrentThreadId()
  };
  let _ = ready.send(thread_id);

  let hotkey_events = events.clone();
  GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
    if event.state == HotKeyState::Pressed
      && let Some(command) = hotkeys::command_for(event.id)
    {
      let _ = hotkey_events.send(SystemEvent::Command(command));
    }
  }));
  let manager = match GlobalHotKeyManager::new() {
    Ok(manager) => {
      register_hotkeys(&manager, report);
      Some(manager)
    }
    Err(error) => {
      tracing::warn!(%error, "raccourcis globaux indisponibles");
      None
    }
  };
  let tray = match Tray::create(
    &init.labels,
    init.always_on_top,
    init.autostart,
    events.clone(),
  ) {
    Ok(tray) => {
      report
        .tray_active
        .store(true, std::sync::atomic::Ordering::Relaxed);
      Some(tray)
    }
    Err(error) => {
      tracing::warn!(%error, "zone de notification indisponible");
      let _ = events.send(SystemEvent::TrayUnavailable);
      None
    }
  };
  let _watcher = PowerWatcher::create()
    .inspect_err(|error| tracing::warn!(%error, "sleep not monitored"))
    .ok();
  let _session = SessionWatcher::create()
    .inspect_err(|error| tracing::warn!(%error, "session end not monitored"))
    .ok();
  let mut core = Core::new(events.clone(), Arc::clone(report), init.media_session);
  let mut last_wake: Option<Instant> = None;

  'messages: loop {
    // SAFETY: `message` is a valid output; the loop stops on `WM_QUIT` or an error.
    let status = unsafe { GetMessageW(&mut message, None, 0, 0) };
    if status.0 <= 0 {
      break;
    }
    if message.message == WM_APP {
      while let Ok(request) = requests.try_recv() {
        match request {
          HostRequest::Labels(labels) => {
            if let Some(tray) = &tray {
              tray.set_labels(&labels);
            }
          }
          HostRequest::AlwaysOnTop(on) => {
            if let Some(tray) = &tray {
              tray.set_always_on_top(on);
            }
          }
          HostRequest::Autostart(state) => {
            if let Some(tray) = &tray {
              tray.set_autostart(state);
            }
          }
          HostRequest::Resume => resume(manager.as_ref(), &mut core, report),
          other => {
            if !core.apply(other) {
              break 'messages;
            }
          }
        }
      }
    } else {
      // SAFETY: `message` vient de `GetMessageW`.
      unsafe {
        let _ = TranslateMessage(&message);
        DispatchMessageW(&message);
      }
    }
    if WOKE.swap(false, Ordering::SeqCst) && last_wake.is_none_or(|at| at.elapsed() > WAKE_COALESCE)
    {
      last_wake = Some(Instant::now());
      tracing::info!("woke from sleep");
      let _ = events.send(SystemEvent::Woke);
    }
    if RESUMED.swap(false, Ordering::SeqCst) {
      resume(manager.as_ref(), &mut core, report);
    }
  }
  if let Some(manager) = &manager {
    unregister_hotkeys(manager);
  }
}

/// Resume from sleep or unlock: shortcuts re-registered, session recreated (`main.js:1225`).
fn resume(manager: Option<&GlobalHotKeyManager>, core: &mut Core, report: &Report) {
  if let Some(manager) = manager {
    unregister_hotkeys(manager);
    register_hotkeys(manager, report);
  }
  core.recreate_session();
}
