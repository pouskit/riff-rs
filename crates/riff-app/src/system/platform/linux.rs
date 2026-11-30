//! Linux: NOT COMPILED on the development machine (Windows only), to be checked by CI.
//! Notification area via the StatusNotifierItem protocol (`tray-icon`, `ksni` option), MPRIS session via `souvlaki`
//! (zbus, without libdbus), global shortcuts via `global-hotkey` (X11 only, nothing under pure Wayland).
//! None of these three needs a message loop: the thread only waits for requests.

use crate::system::host::{Core, Host, HostInit, HostRequest, Report};
use crate::system::{SystemEvent, hotkeys, tray::Tray};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use std::io;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use tokio::sync::mpsc::UnboundedSender;

pub fn spawn(
  events: UnboundedSender<SystemEvent>,
  init: HostInit,
  report: Arc<Report>,
) -> io::Result<Host> {
  let (requests, receiver) = mpsc::channel();
  let thread_report = Arc::clone(&report);
  let join = std::thread::Builder::new()
    .name("riff-system-host".into())
    .spawn(move || run(&events, &receiver, init, &thread_report))?;
  Ok(Host::new(requests, Box::new(|| {}), join, report))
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

fn run(
  events: &UnboundedSender<SystemEvent>,
  requests: &Receiver<HostRequest>,
  init: HostInit,
  report: &Arc<Report>,
) {
  let hotkey_events = events.clone();
  GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
    if event.state == HotKeyState::Pressed
      && let Some(command) = hotkeys::command_for(event.id)
    {
      let _ = hotkey_events.send(SystemEvent::Command(command));
    }
  }));
  let manager = GlobalHotKeyManager::new()
    .inspect_err(|error| tracing::warn!(%error, "raccourcis globaux indisponibles"))
    .ok();
  if let Some(manager) = &manager {
    register_hotkeys(manager, report);
  }
  let tray = Tray::create(
    &init.labels,
    init.always_on_top,
    init.autostart,
    events.clone(),
  )
  .inspect_err(|error| {
    tracing::warn!(%error, "zone de notification indisponible");
    let _ = events.send(SystemEvent::TrayUnavailable);
  })
  .ok();
  report
    .tray_active
    .store(tray.is_some(), std::sync::atomic::Ordering::Relaxed);
  let mut core = Core::new(events.clone(), Arc::clone(report), init.media_session);
  // MPRIS needs no window: the session opens from the start if wanted.
  core.apply(HostRequest::MediaSession {
    enabled: init.media_session,
    hwnd: None,
  });
  while let Ok(request) = requests.recv() {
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
      HostRequest::Resume => {
        if let Some(manager) = &manager {
          for (hotkey, _) in hotkeys::bindings() {
            let _ = manager.unregister(hotkey);
          }
          register_hotkeys(manager, report);
        }
        core.recreate_session();
      }
      other => {
        if !core.apply(other) {
          break;
        }
      }
    }
  }
}
