//! Windows desktop wallpaper synchronization with ambient cover-art rendering and 60 fps crossfade.

pub mod cache;
pub mod config;
pub mod render;
pub mod scheduler;
#[cfg(windows)]
mod service;
#[cfg(windows)]
mod win32;

pub use config::{
  CoverRgba, OutputMode, RenderParams, TransitionAnchor, TransitionEasing, WallpaperSyncConfig,
  WallpaperTrack,
};

use crate::backend::Backend;
use std::sync::Arc;
#[cfg(windows)]
use std::time::{Duration, Instant};

#[cfg(windows)]
const STATE_HEARTBEAT_INTERVAL: Duration = Duration::from_millis(400);

#[cfg(windows)]
struct LastSent {
  config: WallpaperSyncConfig,
  current_key: Option<(String, String, bool)>,
  current_has_cover: bool,
  next_key: Option<(String, String)>,
  sent_at: Instant,
}

/// Program that draws over the Windows wallpaper, if any.
#[must_use]
pub fn desktop_cover() -> Option<String> {
  #[cfg(windows)]
  return win32::desktop_cover();
  #[cfg(not(windows))]
  None
}

/// Coordinates the background wallpaper-sync worker (no-op off Windows).
pub struct WallpaperController {
  #[cfg(windows)]
  worker: Option<service::WorkerHandle>,
  #[cfg(windows)]
  last_sent: Option<LastSent>,
}

impl Default for WallpaperController {
  fn default() -> Self {
    Self::new()
  }
}

impl WallpaperController {
  #[must_use]
  pub fn new() -> Self {
    Self {
      #[cfg(windows)]
      worker: None,
      #[cfg(windows)]
      last_sent: None,
    }
  }

  pub fn sync(
    &mut self,
    config: &WallpaperSyncConfig,
    current: Option<WallpaperTrack>,
    next: Option<WallpaperTrack>,
    backend: &Arc<Backend>,
  ) {
    #[cfg(windows)]
    {
      if !config.enabled {
        self.disable();
        return;
      }
      let current_key = current
        .as_ref()
        .map(|t| (t.id.clone(), t.cover_url.clone(), t.paused));
      let current_has_cover = current
        .as_ref()
        .is_some_and(|t| t.in_memory_cover.is_some());
      let next_key = next.as_ref().map(|t| (t.id.clone(), t.cover_url.clone()));

      let now = Instant::now();
      let mut interrupt_fade = false;
      if let Some(prev) = &self.last_sent {
        let track_changed = prev
          .current_key
          .as_ref()
          .map(|(id, url, _)| (id.as_str(), url.as_str()))
          != current_key
            .as_ref()
            .map(|(id, url, _)| (id.as_str(), url.as_str()));
        let config_changed = prev.config != *config;
        let render_changed =
          config_changed && prev.config.render_params() != config.render_params();
        let metadata_changed = prev.current_key != current_key
          || prev.next_key != next_key
          || (!prev.current_has_cover && current_has_cover);

        if !track_changed
          && !config_changed
          && !metadata_changed
          && now.saturating_duration_since(prev.sent_at) < STATE_HEARTBEAT_INTERVAL
        {
          return;
        }
        interrupt_fade = track_changed || render_changed;
      }

      if self.worker.is_none() {
        self.worker = service::WorkerHandle::spawn(config.clone(), Arc::clone(backend));
      }
      if let Some(worker) = &self.worker {
        worker.send_state(config.clone(), current, next, interrupt_fade);
        self.last_sent = Some(LastSent {
          config: config.clone(),
          current_key,
          current_has_cover,
          next_key,
          sent_at: now,
        });
      }
    }
    #[cfg(not(windows))]
    {
      let _ = (config, current, next, backend);
    }
  }

  /// Signals the worker to restore the original wallpaper and go idle without blocking the UI thread.
  pub fn disable(&mut self) {
    #[cfg(windows)]
    {
      // Nothing was sent since the last disable: the worker is already idle, do not wake it.
      let was_active = self.last_sent.take().is_some();
      if was_active && let Some(worker) = &self.worker {
        worker.disable();
      }
    }
  }

  /// Signals the worker to stop without blocking (used during exit before `Drop` joins).
  pub fn request_stop(&mut self) {
    #[cfg(windows)]
    {
      self.last_sent = None;
      if let Some(worker) = &self.worker {
        worker.request_stop();
      }
    }
  }

  pub fn stop(&mut self) {
    #[cfg(windows)]
    {
      self.last_sent = None;
      if let Some(worker) = self.worker.take() {
        worker.stop();
      }
    }
  }
}

impl Drop for WallpaperController {
  fn drop(&mut self) {
    self.stop();
  }
}

#[cfg(all(test, windows))]
mod tests {
  use super::*;

  fn controller_with_worker() -> (
    WallpaperController,
    std::sync::mpsc::Receiver<service::WorkerMsg>,
  ) {
    let (worker, rx) = service::WorkerHandle::for_test();
    let mut controller = WallpaperController::new();
    controller.worker = Some(worker);
    (controller, rx)
  }

  fn last_sent() -> LastSent {
    LastSent {
      config: WallpaperSyncConfig::default(),
      current_key: None,
      current_has_cover: false,
      next_key: None,
      sent_at: Instant::now(),
    }
  }

  #[test]
  fn disable_without_sent_state_does_not_wake_the_worker() {
    let (mut controller, rx) = controller_with_worker();
    controller.disable();
    assert!(rx.try_recv().is_err());
  }

  #[test]
  fn disable_after_sent_state_notifies_the_worker_once() {
    let (mut controller, rx) = controller_with_worker();
    controller.last_sent = Some(last_sent());
    controller.disable();
    assert!(matches!(rx.try_recv(), Ok(service::WorkerMsg::Disable)));
    controller.disable();
    assert!(rx.try_recv().is_err());
  }
}
