//! System thread: notification area, global shortcuts and media session live on a message-loop thread,
//! apart from the `iced` loop. Events go up through `SystemEvent`, requests go down through `HostRequest`.

use super::SystemEvent;
use super::autostart;
use super::now_playing::NowPlaying;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use tokio::sync::mpsc::UnboundedSender;

/// Labels of the notification area menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayLabels {
  pub show_hide: String,
  pub play_pause: String,
  pub always_on_top: String,
  pub start_with_windows: String,
  pub quit: String,
}

impl Default for TrayLabels {
  fn default() -> Self {
    Self {
      show_hide: "Show/Hide".into(),
      play_pause: "Play/Pause".into(),
      always_on_top: "Always on top".into(),
      start_with_windows: "Start with Windows".into(),
      quit: "Quit".into(),
    }
  }
}

/// Initial settings of the system thread.
#[derive(Debug, Clone, Default)]
pub struct HostInit {
  pub labels: TrayLabels,
  pub media_session: bool,
  /// Initial state of the "Always on top" menu checkbox.
  pub always_on_top: bool,
  /// Initial state of the "Start with Windows" menu entry.
  pub autostart: autostart::State,
}

/// Request from the application to the system thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostRequest {
  NowPlaying(NowPlaying),
  /// Enables or disables the media session. `hwnd`: main window (Windows), known after it opens.
  MediaSession {
    enabled: bool,
    hwnd: Option<isize>,
  },
  Labels(TrayLabels),
  /// Checks or unchecks the "Always on top" menu entry to follow the setting.
  AlwaysOnTop(bool),
  /// Checks or greys out the "Start with Windows" entry according to the registry.
  Autostart(autostart::State),
  /// Re-registers shortcuts and session (resume from sleep or unlock).
  Resume,
  Quit,
}

/// Observable state from the interface.
#[derive(Debug, Default)]
pub struct Report {
  /// Rejected shortcuts (already taken by another program), in readable form.
  pub failed_hotkeys: Mutex<Vec<String>>,
  /// The media session is open.
  pub session_active: AtomicBool,
  /// The notification area icon is shown.
  pub tray_active: AtomicBool,
}

impl Report {
  #[must_use]
  pub fn failed(&self) -> Vec<String> {
    self
      .failed_hotkeys
      .lock()
      .map(|list| list.clone())
      .unwrap_or_default()
  }

  #[must_use]
  pub fn session_active(&self) -> bool {
    self.session_active.load(Ordering::Relaxed)
  }
}

/// Handle of the system thread.
pub struct Host {
  requests: Sender<HostRequest>,
  wake: Box<dyn Fn() + Send + Sync>,
  join: Mutex<Option<JoinHandle<()>>>,
  report: Arc<Report>,
}

impl Host {
  pub fn new(
    requests: Sender<HostRequest>,
    wake: Box<dyn Fn() + Send + Sync>,
    join: JoinHandle<()>,
    report: Arc<Report>,
  ) -> Self {
    Self {
      requests,
      wake,
      join: Mutex::new(Some(join)),
      report,
    }
  }

  /// Sends a request and wakes the message loop.
  pub fn send(&self, request: HostRequest) {
    if self.requests.send(request).is_ok() {
      (self.wake)();
    }
  }

  #[must_use]
  pub fn report(&self) -> &Arc<Report> {
    &self.report
  }
}

impl Drop for Host {
  fn drop(&mut self) {
    self.send(HostRequest::Quit);
    if let Ok(mut join) = self.join.lock()
      && let Some(handle) = join.take()
    {
      let _ = handle.join();
    }
  }
}

/// Cross-platform part: the media session and the last known track.
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub struct Core {
  events: UnboundedSender<SystemEvent>,
  report: Arc<Report>,
  session: Option<super::media::Session>,
  wanted: bool,
  hwnd: Option<isize>,
  last: Option<NowPlaying>,
}

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
impl Core {
  #[must_use]
  pub fn new(events: UnboundedSender<SystemEvent>, report: Arc<Report>, wanted: bool) -> Self {
    Self {
      events,
      report,
      session: None,
      wanted,
      hwnd: None,
      last: None,
    }
  }

  /// Applies a common request. `false`: the application requests a stop.
  pub fn apply(&mut self, request: HostRequest) -> bool {
    match request {
      HostRequest::NowPlaying(now) => {
        if let Some(session) = &mut self.session {
          session.update(&now);
        }
        self.last = Some(now);
      }
      HostRequest::MediaSession { enabled, hwnd } => {
        self.wanted = enabled;
        if hwnd.is_some() {
          self.hwnd = hwnd;
        }
        self.sync_session();
      }
      HostRequest::Resume => self.recreate_session(),
      HostRequest::Quit => return false,
      HostRequest::Labels(_) | HostRequest::AlwaysOnTop(_) | HostRequest::Autostart(_) => {}
    }
    true
  }

  /// Opens or closes the session to match the setting. Closing the session releases the media keys.
  fn sync_session(&mut self) {
    match (self.wanted, self.session.is_some()) {
      (true, false) => {
        // Windows: no session without a window. Linux and macOS do not need one.
        if cfg!(windows) && self.hwnd.is_none() {
          return;
        }
        let hwnd = self.hwnd.map(|handle| handle as *mut std::ffi::c_void);
        match super::media::Session::create(hwnd, self.events.clone()) {
          Ok(mut session) => {
            if let Some(last) = &self.last {
              session.update(last);
            }
            self.session = Some(session);
          }
          Err(error) => tracing::warn!(%error, "media session unavailable"),
        }
      }
      (false, true) => self.session = None,
      _ => {}
    }
    self
      .report
      .session_active
      .store(self.session.is_some(), Ordering::Relaxed);
  }

  /// Resume from sleep: the session is destroyed then recreated with the last track.
  pub fn recreate_session(&mut self) {
    self.session = None;
    self.sync_session();
  }
}
