//! macOS: NOT COMPILED on the development machine (Windows only), to be checked by CI.
//! Documented fallback: only the media session (`souvlaki`, Now Playing center) is opened. The notification area
//! (`tray-icon`) and global shortcuts (`global-hotkey`) must be created on the main thread, which the loop
//! of iced occupies: they are disabled on this system, without error, and `riff_tray_on_close` has no effect there.

use crate::system::SystemEvent;
use crate::system::host::{Core, Host, HostInit, HostRequest, Report};
use std::io;
use std::sync::Arc;
use std::sync::mpsc;
use tokio::sync::mpsc::UnboundedSender;

pub fn spawn(
  events: UnboundedSender<SystemEvent>,
  init: HostInit,
  report: Arc<Report>,
) -> io::Result<Host> {
  let (requests, receiver) = mpsc::channel::<HostRequest>();
  let thread_report = Arc::clone(&report);
  let join = std::thread::Builder::new()
    .name("riff-system-host".into())
    .spawn(move || {
      let mut core = Core::new(events, thread_report, init.media_session);
      core.apply(HostRequest::MediaSession {
        enabled: init.media_session,
        hwnd: None,
      });
      while let Ok(request) = receiver.recv() {
        match request {
          HostRequest::Resume => core.recreate_session(),
          other => {
            if !core.apply(other) {
              break;
            }
          }
        }
      }
    })?;
  Ok(Host::new(requests, Box::new(|| {}), join, report))
}

/// Locale of the user settings, such as `fr_FR`: an app started from the Finder has no `LANG`.
pub fn apple_locale() -> Option<String> {
  let output = std::process::Command::new("/usr/bin/defaults")
    .args(["read", "-g", "AppleLocale"])
    .output()
    .ok()?;
  output
    .status
    .success()
    .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
}
