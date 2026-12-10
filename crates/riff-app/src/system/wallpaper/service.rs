//! Dedicated background OS thread for Windows wallpaper sync, caching, prefetch, and crossfade.

use super::cache::{RenderCache, StateStore, WallpaperRing, cache_key};
use super::config::{
  COVER_FETCH_SIZE, MonitorTile, OutputMode, RenderParams, WallpaperSyncConfig, WallpaperTrack,
  upgrade_cover_url,
};
use super::render::{
  SmallWallpaper, blend_small_wallpaper, cover_fit_rgb, decode_rgb, encode_bmp_24,
  expand_small_wallpaper, render_small_wallpaper, rgba_to_rgb, small_from_full,
};
use super::scheduler::FadeScheduler;
use super::win32::{
  DesktopCaptureCapability, DualOverlaySession, FadeRunParams, FadeTransition, IconMask, Rect,
  capture_icon_mask, compute_layout, desktop_capture_capability, get_wallpaper,
  get_wallpaper_style, is_desktop_obscured, pump_thread_messages, set_wallpaper_raw,
  set_wallpaper_style,
};
use crate::backend::Backend;
use crate::images;
use crate::system::startup;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const TICK_INTERVAL: Duration = Duration::from_millis(50);
const LAYOUT_REFRESH_INTERVAL: Duration = Duration::from_secs(5);
const ICON_MASK_REFRESH_INTERVAL: Duration = Duration::from_secs(5);
const OVERLAY_IDLE_RELEASE: Duration = Duration::from_secs(8);
const COMMIT_WAIT_PUMP_INTERVAL: Duration = Duration::from_millis(5);
const COMMIT_SETTLE_DELAY: Duration = Duration::from_millis(120);
const SPAM_THRESHOLD: Duration = Duration::from_millis(80);
const SPAM_SETTLE: Duration = Duration::from_millis(40);
const SUPERSEDE_GRACE_SECS: f64 = 5.0;
const STOP_JOIN_TIMEOUT: Duration = Duration::from_secs(2);
const JOIN_POLL_INTERVAL: Duration = Duration::from_millis(10);
/// Upper bound for a computed idle wait; only guards `Duration` conversion of absurd deadlines.
const MAX_WAIT: Duration = Duration::from_secs(3600);

#[derive(Debug)]
pub(super) enum WorkerMsg {
  State(
    Box<(
      WallpaperSyncConfig,
      Option<WallpaperTrack>,
      Option<WallpaperTrack>,
      u64,
    )>,
  ),
  BuildDone(Box<BuildDone>),
  OriginalLoaded(Option<SmallWallpaper>),
  Disable,
  Stop,
}

#[derive(Debug)]
struct BuiltWallpaper {
  key: String,
  track: WallpaperTrack,
  small: SmallWallpaper,
  cache_key: String,
  from_disk_cache: bool,
}

#[derive(Debug)]
pub(super) struct BuildDone {
  generation: u64,
  build_id: u64,
  is_prefetch: bool,
  result: Option<BuiltWallpaper>,
}

struct CommitJob {
  seq: u64,
  submitted_at: Instant,
  settle_before_commit: Duration,
  bmp_path: PathBuf,
  small: SmallWallpaper,
  params: RenderParams,
  key: String,
  title: String,
  artist: String,
  cache_key: String,
  cache: RenderCache,
  save_to_cache: bool,
}

#[derive(Default)]
struct CommitterState {
  pending: Option<CommitJob>,
  latest_seq: u64,
  committed_seq: u64,
  in_progress: bool,
  shutdown: bool,
}

struct WallpaperCommitter {
  shared: Arc<(Mutex<CommitterState>, Condvar)>,
  join: Option<JoinHandle<()>>,
}

impl WallpaperCommitter {
  fn spawn(state_store: StateStore, runtime: tokio::runtime::Handle) -> Option<Self> {
    let shared = Arc::new((Mutex::new(CommitterState::default()), Condvar::new()));
    let thread_shared = Arc::clone(&shared);
    let join = std::thread::Builder::new()
      .name("wallpaper-commit".into())
      .spawn(move || {
        Self::run_loop(thread_shared, state_store, runtime);
      })
      .inspect_err(|err| tracing::warn!(%err, "failed to spawn wallpaper-commit thread"))
      .ok()?;
    Some(Self {
      shared,
      join: Some(join),
    })
  }

  fn run_loop(
    shared: Arc<(Mutex<CommitterState>, Condvar)>,
    state_store: StateStore,
    runtime: tokio::runtime::Handle,
  ) {
    let (lock, cvar) = &*shared;
    loop {
      let job = {
        let Ok(mut state) = lock.lock() else {
          return;
        };
        loop {
          if state.shutdown {
            return;
          }
          if let Some(pending) = &state.pending {
            let deadline = pending.submitted_at + pending.settle_before_commit;
            let now = Instant::now();
            if now < deadline {
              let wait = deadline.saturating_duration_since(now);
              let Ok((guard, _)) = cvar.wait_timeout(state, wait) else {
                return;
              };
              state = guard;
              continue;
            }
            if let Some(taken) = state.pending.take() {
              state.in_progress = true;
              break taken;
            }
          } else {
            let Ok(guard) = cvar.wait(state) else {
              return;
            };
            state = guard;
          }
        }
      };

      let expanded = Arc::new(expand_small_wallpaper(&job.small, &job.params));
      let bmp = encode_bmp_24(&expanded);
      let wrote = match fs::write(&job.bmp_path, bmp) {
        Ok(()) => true,
        Err(err) => {
          tracing::warn!(%err, "wallpaper-sync failed to write BMP");
          false
        }
      };
      if wrote {
        state_store.save(Some(&job.key), &job.title, &job.artist);
        set_wallpaper_raw(&job.bmp_path.to_string_lossy(), true);
        if job.save_to_cache && job.cache.enabled {
          let cache = job.cache.clone();
          let key = job.cache_key.clone();
          let img = Arc::clone(&expanded);
          runtime.spawn_blocking(move || cache.put(&key, &img));
        }
      }

      if let Ok(mut state) = lock.lock() {
        state.in_progress = false;
        if state.pending.is_none() {
          state.committed_seq = job.seq;
        }
        cvar.notify_all();
      }
    }
  }

  fn submit(&self, mut job: CommitJob) -> u64 {
    let (lock, cvar) = &*self.shared;
    let Ok(mut state) = lock.lock() else {
      return 0;
    };
    state.latest_seq += 1;
    let seq = state.latest_seq;
    job.seq = seq;
    state.pending = Some(job);
    cvar.notify_all();
    seq
  }

  fn is_committed(&self, seq: u64) -> bool {
    let (lock, _) = &*self.shared;
    lock.lock().is_ok_and(|state| {
      !state.in_progress && state.pending.is_none() && state.committed_seq >= seq
    })
  }

  /// Waits for an in-flight commit. `pump` runs between waits because the commit's
  /// `SPIF_SENDCHANGE` broadcast blocks until this thread's windows handle sent messages.
  fn cancel_pending_and_wait_idle(&self, pump: impl Fn()) {
    let (lock, cvar) = &*self.shared;
    let Ok(mut state) = lock.lock() else {
      return;
    };
    state.pending = None;
    cvar.notify_all();
    while state.in_progress {
      // Pump without the lock: a dispatched message must never run under it.
      drop(state);
      pump();
      let Ok(guard) = lock.lock() else {
        return;
      };
      if !guard.in_progress {
        return;
      }
      let Ok((guard, _)) = cvar.wait_timeout(guard, COMMIT_WAIT_PUMP_INTERVAL) else {
        return;
      };
      state = guard;
    }
  }

  fn stop(mut self) {
    self.shutdown_and_join();
  }

  fn shutdown_and_join(&mut self) {
    let (lock, cvar) = &*self.shared;
    if let Ok(mut state) = lock.lock() {
      state.pending = None;
      state.shutdown = true;
      cvar.notify_all();
    }
    if let Some(join) = self.join.take() {
      join_bounded(join, STOP_JOIN_TIMEOUT);
    }
  }
}

impl Drop for WallpaperCommitter {
  fn drop(&mut self) {
    self.shutdown_and_join();
  }
}

/// Coalesces rapid track-spam switches while keeping normal clicks zero-latency.
#[derive(Debug, Default)]
struct SpamCoalescer {
  last_switch: Option<Instant>,
  pending: Option<(String, WallpaperTrack, Instant)>,
}

impl SpamCoalescer {
  fn submit(&mut self, key: String, track: WallpaperTrack, now: Instant) -> Option<WallpaperTrack> {
    if let Some((pending_key, pending_track, _)) = &mut self.pending
      && *pending_key == key
    {
      // Refresh track metadata (e.g. newly decoded in-memory cover) without pushing the deadline.
      *pending_track = track;
      return None;
    }
    let is_spam = self.pending.is_some()
      || self
        .last_switch
        .is_some_and(|last| now.saturating_duration_since(last) < SPAM_THRESHOLD);
    self.last_switch = Some(now);
    if is_spam {
      self.pending = Some((key, track, now + SPAM_SETTLE));
      None
    } else {
      self.pending = None;
      Some(track)
    }
  }

  fn poll_ready(&mut self, now: Instant) -> Option<WallpaperTrack> {
    if let Some((_, _, deadline)) = &self.pending
      && now >= *deadline
    {
      return self.pending.take().map(|(_, track, _)| track);
    }
    None
  }

  fn next_deadline(&self) -> Option<Instant> {
    self.pending.as_ref().map(|(_, _, deadline)| *deadline)
  }

  fn clear(&mut self) {
    self.pending = None;
  }

  fn reset(&mut self) {
    self.last_switch = None;
    self.pending = None;
  }
}

fn should_release_idle_overlay(
  idle_for: Option<Duration>,
  has_pending_work: bool,
  due_in_secs: Option<f64>,
  fade_lead: f64,
) -> bool {
  let Some(idle) = idle_for else {
    return false;
  };
  if idle < OVERLAY_IDLE_RELEASE || has_pending_work {
    return false;
  }
  due_in_secs.is_none_or(|due| due > fade_lead + 2.0)
}

/// Negative-result memory for the look-ahead build: stops the worker from re-spawning a
/// prefetch for a key that just failed (offline, bad cover) on every wake-up.
#[derive(Debug, Default)]
struct PrefetchFailure {
  key: Option<String>,
}

impl PrefetchFailure {
  fn record(&mut self, key: String) {
    self.key = Some(key);
  }

  fn blocks(&self, key: &str) -> bool {
    self.key.as_deref() == Some(key)
  }

  fn clear(&mut self) {
    self.key = None;
  }
}

/// How long the worker may sleep before the next time-driven action.
/// `None` means nothing is scheduled: block until a message arrives.
/// A deadline already passed (not consumed by the `tick` that just ran) yields `TICK_INTERVAL`, never zero.
fn worker_wait(
  windows_alive: bool,
  coalescer_in: Option<Duration>,
  fade_fire_in: Option<f64>,
  prefetch_in: Option<f64>,
) -> Option<Duration> {
  let secs = |s: f64| {
    if s > 0.0 {
      Duration::try_from_secs_f64(s).map_or(MAX_WAIT, |d| d.min(MAX_WAIT))
    } else {
      TICK_INTERVAL
    }
  };
  let coalescer = coalescer_in.map(|d| if d.is_zero() { TICK_INTERVAL } else { d });
  let earliest = [coalescer, fade_fire_in.map(secs), prefetch_in.map(secs)]
    .into_iter()
    .flatten()
    .min();
  if windows_alive {
    return Some(earliest.map_or(TICK_INTERVAL, |d| d.min(TICK_INTERVAL)));
  }
  earliest
}

/// Joins `join` within `timeout`; on timeout the handle is dropped (thread detached) and `false` is returned.
fn join_bounded(join: JoinHandle<()>, timeout: Duration) -> bool {
  let deadline = Instant::now() + timeout;
  while !join.is_finished() {
    if Instant::now() >= deadline {
      tracing::warn!(
        timeout_ms = timeout.as_millis() as u64,
        "wallpaper-sync worker did not stop in time; detaching it"
      );
      return false;
    }
    std::thread::sleep(JOIN_POLL_INTERVAL);
  }
  let _ = join.join();
  true
}

pub struct WorkerHandle {
  tx: Sender<WorkerMsg>,
  abort_fade: Arc<AtomicBool>,
  state_version: Arc<AtomicU64>,
  join: Option<JoinHandle<()>>,
}

impl WorkerHandle {
  #[must_use]
  pub fn spawn(config: WallpaperSyncConfig, backend: Arc<Backend>) -> Option<Self> {
    let (tx, rx) = mpsc::channel();
    let worker_tx = tx.clone();
    let abort_fade = Arc::new(AtomicBool::new(false));
    let thread_abort = Arc::clone(&abort_fade);
    let state_version = Arc::new(AtomicU64::new(1));
    let thread_version = Arc::clone(&state_version);
    let data_dir = riff_core::paths::resolve_data_dir().join("wallpaper-sync");
    let runtime_handle = startup::runtime().handle().clone();

    let join = std::thread::Builder::new()
      .name("wallpaper-sync".into())
      .spawn(move || {
        let mut service = WallpaperService::new(
          config,
          data_dir,
          backend,
          runtime_handle,
          worker_tx,
          thread_abort,
          thread_version,
        );
        service.run(rx);
      })
      .inspect_err(|err| tracing::warn!(%err, "failed to spawn wallpaper-sync thread"))
      .ok()?;

    Some(Self {
      tx,
      abort_fade,
      state_version,
      join: Some(join),
    })
  }

  pub fn send_state(
    &self,
    config: WallpaperSyncConfig,
    current: Option<WallpaperTrack>,
    next: Option<WallpaperTrack>,
    interrupt_fade: bool,
  ) {
    let version = if interrupt_fade {
      self.state_version.fetch_add(1, Ordering::AcqRel) + 1
    } else {
      self.state_version.load(Ordering::Acquire)
    };
    let _ = self
      .tx
      .send(WorkerMsg::State(Box::new((config, current, next, version))));
  }

  /// Handle without a worker thread, for controller tests; the receiver observes sent messages.
  #[cfg(test)]
  pub(super) fn for_test() -> (Self, Receiver<WorkerMsg>) {
    let (tx, rx) = mpsc::channel();
    let handle = Self {
      tx,
      abort_fade: Arc::new(AtomicBool::new(false)),
      state_version: Arc::new(AtomicU64::new(1)),
      join: None,
    };
    (handle, rx)
  }

  pub fn disable(&self) {
    self.abort_fade.store(true, Ordering::Release);
    self.state_version.fetch_add(1, Ordering::Release);
    let _ = self.tx.send(WorkerMsg::Disable);
  }

  pub fn request_stop(&self) {
    self.abort_fade.store(true, Ordering::Release);
    self.state_version.fetch_add(1, Ordering::Release);
    let _ = self.tx.send(WorkerMsg::Stop);
  }

  pub fn stop(mut self) {
    self.request_stop();
    if let Some(join) = self.join.take() {
      join_bounded(join, STOP_JOIN_TIMEOUT);
    }
  }
}

struct WallpaperService {
  config: WallpaperSyncConfig,
  backend: Arc<Backend>,
  runtime: tokio::runtime::Handle,
  tx: Sender<WorkerMsg>,
  abort_fade: Arc<AtomicBool>,
  state_version: Arc<AtomicU64>,
  seen_state_version: u64,
  enabled: bool,
  start_instant: Instant,
  rect: Rect,
  tiles: Option<Vec<MonitorTile>>,
  output_width: u32,
  output_height: u32,
  last_layout_check: Option<Instant>,
  last_output_mode: OutputMode,
  applied_style: Option<String>,
  cache: RenderCache,
  state_store: StateStore,
  ring: WallpaperRing,
  committer: Option<WallpaperCommitter>,
  scheduler: FadeScheduler,
  coalescer: SpamCoalescer,
  current: Option<WallpaperTrack>,
  next_candidate: Option<WallpaperTrack>,
  applied_key: Option<String>,
  current_wallpaper: Option<SmallWallpaper>,
  dual_overlay: Option<DualOverlaySession>,
  icon_mask: Option<IconMask>,
  prepared: Option<BuiltWallpaper>,
  active_build: Option<(u64, String)>,
  active_build_has_cover: bool,
  active_prefetch: Option<(u64, String)>,
  failed_prefetch: PrefetchFailure,
  latest_build_id: Arc<AtomicU64>,
  next_prefetch_id: u64,
  generation: u64,
  armed: Option<FadeTransition>,
  superseded_key: Option<String>,
  superseded_at: f64,
  original_wallpaper: Option<String>,
  original_style: Option<String>,
}

impl WallpaperService {
  fn new(
    config: WallpaperSyncConfig,
    data_dir: PathBuf,
    backend: Arc<Backend>,
    runtime: tokio::runtime::Handle,
    tx: Sender<WorkerMsg>,
    abort_fade: Arc<AtomicBool>,
    state_version: Arc<AtomicU64>,
  ) -> Self {
    let _ = fs::create_dir_all(&data_dir);
    let original_wallpaper = get_wallpaper();
    let original_style = get_wallpaper_style();
    let cache = RenderCache::new(
      data_dir.join("cache"),
      config.cache_enabled,
      config.cache_max_entries,
      config.cache_max_bytes,
    );
    let state_store = StateStore::new(&data_dir);
    let active_is_ours = original_wallpaper
      .as_deref()
      .is_some_and(|p| std::path::Path::new(p).starts_with(&data_dir));
    let applied_key = if active_is_ours {
      state_store.load_key()
    } else {
      None
    };
    let ring = WallpaperRing::new(data_dir);
    let committer = WallpaperCommitter::spawn(state_store.clone(), runtime.clone());
    let enabled = config.enabled;
    let output_mode = config.output_mode;

    let mut svc = Self {
      config,
      backend,
      runtime,
      tx,
      abort_fade,
      state_version,
      seen_state_version: 1,
      enabled,
      start_instant: Instant::now(),
      rect: Rect {
        x: 0,
        y: 0,
        width: 1,
        height: 1,
      },
      tiles: None,
      output_width: 1,
      output_height: 1,
      last_layout_check: None,
      last_output_mode: output_mode,
      applied_style: None,
      cache,
      state_store,
      ring,
      committer,
      scheduler: FadeScheduler::default(),
      coalescer: SpamCoalescer::default(),
      current: None,
      next_candidate: None,
      applied_key,
      current_wallpaper: None,
      dual_overlay: None,
      icon_mask: None,
      prepared: None,
      active_build: None,
      active_build_has_cover: false,
      active_prefetch: None,
      failed_prefetch: PrefetchFailure::default(),
      latest_build_id: Arc::new(AtomicU64::new(0)),
      next_prefetch_id: 0,
      generation: 1,
      armed: None,
      superseded_key: None,
      superseded_at: 0.0,
      original_wallpaper,
      original_style,
    };
    svc.configure_output();
    if svc.config.transition_enabled
      && desktop_capture_capability() == DesktopCaptureCapability::NeedsBaseWallpaper
    {
      svc.icon_mask = capture_icon_mask(svc.rect);
    }
    if svc.enabled && !active_is_ours {
      svc.spawn_load_original();
    }
    svc
  }

  fn clock(&self) -> f64 {
    self.start_instant.elapsed().as_secs_f64()
  }

  fn spawn_load_original(&self) {
    let Some(path) = self.original_wallpaper.clone() else {
      return;
    };
    let tx = self.tx.clone();
    let width = self.output_width;
    let height = self.output_height;
    let tiles = self.tiles.clone();
    self.runtime.spawn(async move {
      let loaded = tokio::task::spawn_blocking(move || {
        let bytes = fs::read(&path).ok()?;
        let img = decode_rgb(&bytes).ok()?;
        let fitted = cover_fit_rgb(&img, width, height);
        Some(small_from_full(&fitted, tiles.as_deref(), 640))
      })
      .await
      .ok()
      .flatten();
      let _ = tx.send(WorkerMsg::OriginalLoaded(loaded));
    });
  }

  fn configure_output(&mut self) {
    let now = Instant::now();
    let needs_layout = self
      .last_layout_check
      .is_none_or(|last| now.saturating_duration_since(last) >= LAYOUT_REFRESH_INTERVAL)
      || self.config.output_mode != self.last_output_mode
      || self.applied_style.is_none();

    if needs_layout {
      let span = matches!(self.config.output_mode, OutputMode::Span);
      let (rect, tiles) = compute_layout(span);
      self.rect = rect;
      self.tiles = tiles;
      self.output_width = rect.width.max(1) as u32;
      self.output_height = rect.height.max(1) as u32;
      self.last_layout_check = Some(now);
      self.last_output_mode = self.config.output_mode;
    }

    let target_style = if self.tiles.is_some() { "22" } else { "10" };
    if self.config.force_fill_style && self.applied_style.as_deref() != Some(target_style) {
      set_wallpaper_style(target_style);
      self.applied_style = Some(target_style.to_string());
    }
  }

  fn signature(&self) -> String {
    let params = self.config.render_params();
    serde_json::to_string(&(&params, &self.tiles, self.output_width, self.output_height))
      .unwrap_or_default()
  }

  fn key_of(&self, track: &WallpaperTrack) -> String {
    let id = if track.id.is_empty() {
      &track.cover_url
    } else {
      &track.id
    };
    format!("{id}|{}", self.signature())
  }

  fn cache_key_of(&self, cover_url: &str) -> String {
    cache_key(
      cover_url,
      self.output_width,
      self.output_height,
      &self.config.render_params(),
      self.tiles.as_deref(),
    )
  }

  fn fade_lead(&self) -> f64 {
    f64::from(self.config.transition_arm_lead) + f64::from(self.config.transition_settle)
  }

  /// Seconds until the prepared fade must be armed and fired (`<= 0` when due); `None` without a scheduled fade.
  fn fade_fire_in(&self) -> Option<f64> {
    self.prepared.as_ref()?;
    self
      .scheduler
      .due_in(self.clock())
      .map(|due| due - self.fade_lead())
  }

  /// Seconds until the next-track prefetch must start (`<= 0` when due); `None` when it is not eligible.
  fn prefetch_due_in(&self) -> Option<f64> {
    if !(self.config.prefetch_enabled
      && self.current.is_some()
      && self.prepared.is_none()
      && self.active_prefetch.is_none()
      && self.active_build.is_none()
      && self.coalescer.next_deadline().is_none()
      && self.armed.is_none())
    {
      return None;
    }
    let next = self.next_candidate.as_ref()?;
    let key = self.key_of(next);
    if self.applied_key.as_deref() == Some(key.as_str()) || self.failed_prefetch.blocks(&key) {
      return None;
    }
    if self.config.prefetch_eager {
      Some(0.0)
    } else {
      self
        .scheduler
        .remaining(self.clock())
        .map(|rem| rem - f64::from(self.config.prefetch_lead_seconds))
    }
  }

  /// Idle wait before the next `tick` is needed, computed after `tick` ran.
  fn idle_wait(&self) -> Option<Duration> {
    let coalescer_in = self
      .coalescer
      .next_deadline()
      .map(|d| d.saturating_duration_since(Instant::now()));
    // Eager prefetch depends on events only (messages, `BuildDone`), never on time.
    let prefetch_in = if self.config.prefetch_eager {
      None
    } else {
      self.prefetch_due_in()
    };
    // `plan` refuses to schedule within `MIN_FIRE_INTERVAL` of the last fire: wake when it may.
    let replan_in = self
      .prepared
      .as_ref()
      .and_then(|_| self.scheduler.replan_in(self.clock()));
    let fade_in = match (self.fade_fire_in(), replan_in) {
      (Some(a), Some(b)) => Some(a.min(b)),
      (a, b) => a.or(b),
    };
    worker_wait(
      self.dual_overlay.is_some() || self.armed.is_some(),
      coalescer_in,
      fade_in,
      prefetch_in,
    )
  }

  fn can_fade_fallback(&self) -> bool {
    if !self.config.transition_enabled {
      return false;
    }
    let cap_ok = match desktop_capture_capability() {
      DesktopCaptureCapability::FullDesktop => true,
      DesktopCaptureCapability::NeedsBaseWallpaper => self.current_wallpaper.is_some(),
      DesktopCaptureCapability::Unavailable => false,
    };
    if !cap_ok {
      return false;
    }
    if self.config.skip_when_obscured && is_desktop_obscured(self.rect) {
      return false;
    }
    true
  }

  fn cancel_schedule(&mut self, reason: Option<&str>) {
    if let Some(reason) = reason
      && (self.scheduler.fade_at.is_some() || self.armed.is_some())
    {
      if self.config.verbose_logging {
        tracing::debug!(reason, "wallpaper-sync scheduled fade cancelled");
      }
      self.scheduler.cancel();
      self.armed = None;
    }
  }

  fn refresh_deadline(&mut self, track: &WallpaperTrack) {
    let now = self.clock();
    let reason = self
      .scheduler
      .note_progress(track.remaining_secs, track.paused, now);
    self.cancel_schedule(reason);
  }

  fn spawn_build(&mut self, track: WallpaperTrack, is_prefetch: bool) {
    let key = self.key_of(&track);
    let cache_key_str = self.cache_key_of(&upgrade_cover_url(&track.cover_url, COVER_FETCH_SIZE));
    let cache = self.cache.clone();
    let backend = Arc::clone(&self.backend);
    let params = self.config.render_params();
    let width = self.output_width;
    let height = self.output_height;
    let tiles = self.tiles.clone();
    let tx = self.tx.clone();
    let generation = self.generation;
    let latest_build_id = Arc::clone(&self.latest_build_id);

    let build_id = if is_prefetch {
      self.next_prefetch_id += 1;
      self.active_prefetch = Some((self.next_prefetch_id, key.clone()));
      self.next_prefetch_id
    } else {
      let id = self.latest_build_id.fetch_add(1, Ordering::AcqRel) + 1;
      self.active_build = Some((id, key.clone()));
      self.active_build_has_cover = track.in_memory_cover.is_some();
      id
    };

    self.runtime.spawn(async move {
      let is_cancelled = || !is_prefetch && latest_build_id.load(Ordering::Acquire) != build_id;
      if is_cancelled() {
        return;
      }

      let mut small_opt: Option<SmallWallpaper> = None;
      let mut from_disk_cache = false;

      // Fast path for active clicks: reuse pre-decoded RGBA cover from UI memory (~4ms, zero I/O).
      if !is_prefetch
        && let Some(cov) = track.in_memory_cover.clone()
        && cov.width.max(cov.height) >= params.quality_px.min(96)
      {
        let tiles_mem = tiles.clone();
        let params_mem = params.clone();
        small_opt = tokio::task::spawn_blocking(move || -> Option<SmallWallpaper> {
          let cover = rgba_to_rgb(cov.width, cov.height, &cov.rgba)?;
          Some(render_small_wallpaper(
            &cover,
            width,
            height,
            tiles_mem.as_deref(),
            &params_mem,
          ))
        })
        .await
        .ok()
        .flatten();
      }

      if small_opt.is_none() {
        if is_cancelled() {
          return;
        }
        let upgraded = upgrade_cover_url(&track.cover_url, COVER_FETCH_SIZE);
        let cache_read = cache.clone();
        let cache_read_key = cache_key_str.clone();
        let tiles_cache = tiles.clone();
        let cached_small = tokio::task::spawn_blocking(move || {
          cache_read
            .get(&cache_read_key)
            .filter(|img| img.width == width && img.height == height)
            .map(|img| small_from_full(&img, tiles_cache.as_deref(), 320))
        })
        .await
        .ok()
        .flatten();
        if let Some(small) = cached_small {
          small_opt = Some(small);
          from_disk_cache = true;
        }

        if small_opt.is_none() {
          if is_cancelled() {
            return;
          }
          let fetched = match images::fetch_bytes(&backend, &upgraded).await {
            Ok(bytes) => Ok(bytes),
            Err(err) if upgraded != track.cover_url => {
              tracing::debug!(%err, "upgraded cover fetch failed, falling back to raw URL");
              images::fetch_bytes(&backend, &track.cover_url).await
            }
            Err(err) => Err(err),
          };
          if is_cancelled() {
            return;
          }
          if let Ok(bytes) = fetched {
            small_opt = tokio::task::spawn_blocking(move || -> Option<SmallWallpaper> {
              let cover = decode_rgb(&bytes).ok()?;
              Some(render_small_wallpaper(
                &cover,
                width,
                height,
                tiles.as_deref(),
                &params,
              ))
            })
            .await
            .ok()
            .flatten();
          }
        }
      }

      if is_cancelled() {
        return;
      }

      let result = small_opt.map(|small| BuiltWallpaper {
        key,
        track,
        small,
        cache_key: cache_key_str,
        from_disk_cache,
      });
      let _ = tx.send(WorkerMsg::BuildDone(Box::new(BuildDone {
        generation,
        build_id,
        is_prefetch,
        result,
      })));
    });
  }

  fn apply_built(&mut self, built: BuiltWallpaper, start_at: Option<Instant>) -> bool {
    let my_version = self.seen_state_version;
    if self.abort_fade.load(Ordering::Acquire)
      || self.state_version.load(Ordering::Acquire) != my_version
    {
      self.armed = None;
      return false;
    }

    let obscure_skip = self.config.skip_when_obscured && is_desktop_obscured(self.rect);
    let can_dual_overlay = self.config.transition_enabled
      && !obscure_skip
      && self.committer.is_some()
      && desktop_capture_capability() == DesktopCaptureCapability::NeedsBaseWallpaper
      && self
        .current_wallpaper
        .as_ref()
        .is_some_and(|cur| cur.width == self.output_width && cur.height == self.output_height);

    if can_dual_overlay {
      if self
        .dual_overlay
        .as_ref()
        .is_some_and(|d| d.rect != self.rect)
      {
        self.dual_overlay = None;
      }
      if self.dual_overlay.is_none() {
        self.dual_overlay = DualOverlaySession::new(self.rect).ok();
      }

      if self.dual_overlay.is_some()
        && let Some(from_small) = self.current_wallpaper.clone()
      {
        if self
          .icon_mask
          .as_ref()
          .is_none_or(|m| m.width != self.rect.width || m.height != self.rect.height)
        {
          self.icon_mask = capture_icon_mask(self.rect);
        }

        let Some(dual) = self.dual_overlay.as_mut() else {
          return false;
        };

        if dual
          .show_crossfade(&from_small, &built.small, self.icon_mask.as_ref())
          .is_ok()
        {
          self.armed = None;

          let bmp_path = self.ring.next_path();
          let seq = self.committer.as_ref().map_or(0, |c| {
            c.submit(CommitJob {
              seq: 0,
              submitted_at: Instant::now(),
              settle_before_commit: if start_at.is_some() {
                Duration::ZERO
              } else {
                COMMIT_SETTLE_DELAY
              },
              bmp_path,
              small: built.small.clone(),
              params: self.config.render_params(),
              key: built.key.clone(),
              title: built.track.title.clone(),
              artist: built.track.artist.clone(),
              cache_key: built.cache_key.clone(),
              cache: self.cache.clone(),
              save_to_cache: !built.from_disk_cache,
            })
          });

          let abort_fade = &self.abort_fade;
          let state_version = &self.state_version;
          let (eased, completed) = dual.run_fade(
            FadeRunParams {
              duration: f64::from(self.config.transition_duration),
              fps: self.config.transition_fps,
              easing: self.config.transition_easing,
              start_at,
              settle: 0.0,
            },
            || {
              abort_fade.load(Ordering::Acquire)
                || state_version.load(Ordering::Acquire) != my_version
            },
          );

          if !completed {
            self.applied_key = None;
            self.current_wallpaper = Some(blend_small_wallpaper(&from_small, &built.small, eased));
            return true;
          }

          self.current_wallpaper = Some(built.small);
          let settle = f64::from(self.config.transition_settle);
          let hid = dual.wait_until_committed_and_hide(
            || self.committer.as_ref().is_none_or(|c| c.is_committed(seq)),
            || {
              abort_fade.load(Ordering::Acquire)
                || state_version.load(Ordering::Acquire) != my_version
            },
            settle,
          );
          if hid {
            self.applied_key = Some(built.key);
            if self
              .icon_mask
              .as_ref()
              .is_none_or(|m| m.captured_at.elapsed() >= ICON_MASK_REFRESH_INTERVAL)
            {
              self.icon_mask = capture_icon_mask(self.rect);
            }
          } else {
            self.applied_key = None;
          }
          return true;
        }
      }
    }

    // Fallback path: Win10 FullDesktop, transitions disabled, or first track before original loaded.
    if let Some(dual) = self.dual_overlay.as_mut() {
      dual.hide();
    }
    if let Some(committer) = &self.committer {
      committer.cancel_pending_and_wait_idle(pump_thread_messages);
    }

    let params = self.config.render_params();
    let expanded = Arc::new(expand_small_wallpaper(&built.small, &params));
    if !built.from_disk_cache && self.cache.enabled {
      let cache = self.cache.clone();
      let cache_key = built.cache_key.clone();
      let img = Arc::clone(&expanded);
      self
        .runtime
        .spawn_blocking(move || cache.put(&cache_key, &img));
    }

    let bmp_path = self.ring.next_path();
    let bmp = encode_bmp_24(&expanded);
    if let Err(err) = fs::write(&bmp_path, bmp) {
      tracing::warn!(%err, "wallpaper-sync failed to write BMP");
      return false;
    }
    self.applied_key = Some(built.key.clone());
    self
      .state_store
      .save(Some(&built.key), &built.track.title, &built.track.artist);

    if !self.can_fade_fallback() {
      self.armed = None;
      set_wallpaper_raw(&bmp_path.to_string_lossy(), true);
      self.current_wallpaper = Some(built.small);
      return true;
    }

    let base_expanded = self
      .current_wallpaper
      .as_ref()
      .map(|cur| expand_small_wallpaper(cur, &params));
    let transition = match self.armed.take() {
      Some(t) => Some(t),
      None => FadeTransition::new(self.rect, base_expanded.as_ref()).ok(),
    };
    let Some(mut transition) = transition else {
      set_wallpaper_raw(&bmp_path.to_string_lossy(), true);
      self.current_wallpaper = Some(built.small);
      return true;
    };

    transition.begin(&bmp_path);
    let abort_fade = &self.abort_fade;
    let state_version = &self.state_version;
    transition.run(
      FadeRunParams {
        duration: f64::from(self.config.transition_duration),
        fps: self.config.transition_fps,
        easing: self.config.transition_easing,
        start_at,
        settle: f64::from(self.config.transition_settle),
      },
      || abort_fade.load(Ordering::Acquire) || state_version.load(Ordering::Acquire) != my_version,
    );
    self.current_wallpaper = Some(built.small);
    true
  }

  fn handle_current(&mut self, track: WallpaperTrack, from_player: bool) {
    let key = self.key_of(&track);
    let dual_visible = self
      .dual_overlay
      .as_ref()
      .is_some_and(DualOverlaySession::is_visible);
    if !dual_visible && self.applied_key.as_deref() == Some(key.as_str()) {
      self.superseded_key = None;
      self.coalescer.clear();
      self.current = Some(track.clone());
      self.refresh_deadline(&track);
      return;
    }
    if !dual_visible
      && self.superseded_key.as_deref() == Some(key.as_str())
      && self.clock() - self.superseded_at < SUPERSEDE_GRACE_SECS
    {
      return;
    }
    self.superseded_key = None;

    if self
      .active_build
      .as_ref()
      .is_some_and(|(_, building_key)| building_key == &key)
    {
      if !self.active_build_has_cover && track.in_memory_cover.is_some() {
        // Preempt the slower network build as soon as the UI finishes decoding the cover.
        self.coalescer.clear();
        self.current = Some(track.clone());
        self.refresh_deadline(&track);
        self.spawn_build(track, false);
        return;
      }
      self.coalescer.clear();
      self.current = Some(track.clone());
      self.refresh_deadline(&track);
      return;
    }

    if from_player {
      let _ = self.scheduler.learn_bias(self.clock());
    }
    self.cancel_schedule(Some("song changed"));

    if let Some(prepared) = self.prepared.take()
      && prepared.key == key
    {
      self.coalescer.clear();
      self.current = Some(track.clone());
      self.refresh_deadline(&track);
      let _ = self.apply_built(prepared, None);
      return;
    }

    self.current = Some(track.clone());
    self.refresh_deadline(&track);
    if let Some(ready) = self.coalescer.submit(key, track, Instant::now()) {
      self.spawn_build(ready, false);
    }
  }

  fn handle_state(
    &mut self,
    config: WallpaperSyncConfig,
    current: Option<WallpaperTrack>,
    next: Option<WallpaperTrack>,
    version: u64,
  ) {
    self.seen_state_version = version;
    if !config.enabled {
      self.config = config;
      self.handle_disable();
      return;
    }
    self.abort_fade.store(false, Ordering::Release);
    if !self.enabled {
      // Re-enabling from idle: refresh baseline original wallpaper & style if needed.
      self.enabled = true;
      self.original_wallpaper = get_wallpaper();
      self.original_style = get_wallpaper_style();
      self.applied_style = None;
      self.last_layout_check = None;
      self.generation += 1;
      self.failed_prefetch.clear();
      self.coalescer.reset();
      if self.current_wallpaper.is_none() {
        self.spawn_load_original();
      }
    }

    let prev_sig = self.signature();
    self.config = config;
    self.cache.enabled = self.config.cache_enabled;
    self.cache.max_entries = self.config.cache_max_entries;
    self.cache.max_bytes = self.config.cache_max_bytes;
    self.configure_output();
    self.next_candidate = next;

    let sig_changed = self.signature() != prev_sig;
    if sig_changed {
      self.generation += 1;
      self.failed_prefetch.clear();
      self.latest_build_id.fetch_add(1, Ordering::Release);
      self.cancel_schedule(Some("settings changed"));
      self.coalescer.clear();
      self.prepared = None;
      self.active_build = None;
      self.active_build_has_cover = false;
      self.active_prefetch = None;
      self.applied_key = None;
      self.icon_mask = None;
    } else if self.armed.is_none()
      && let Some(prepared) = &self.prepared
      && self
        .next_candidate
        .as_ref()
        .map(|n| self.key_of(n))
        .as_deref()
        != Some(prepared.key.as_str())
    {
      self.prepared = None;
      self.cancel_schedule(Some("next track changed"));
    }

    if let Some(track) = current {
      self.handle_current(track, !sig_changed);
    } else {
      self.current = None;
      self.active_build = None;
      self.active_build_has_cover = false;
      self.latest_build_id.fetch_add(1, Ordering::Release);
      self.coalescer.clear();
      self.prepared = None;
      if let Some(dual) = self.dual_overlay.as_mut() {
        dual.hide();
      }
      if let Some(committer) = &self.committer {
        committer.cancel_pending_and_wait_idle(pump_thread_messages);
      }
      self.cancel_schedule(Some("no active track"));
    }
  }

  fn handle_disable(&mut self) {
    if !self.enabled {
      return;
    }
    self.enabled = false;
    self.generation += 1;
    self.failed_prefetch.clear();
    self.latest_build_id.fetch_add(1, Ordering::Release);
    self.cancel_schedule(Some("disabled"));
    self.coalescer.reset();
    if let Some(mut dual) = self.dual_overlay.take() {
      dual.hide();
    }
    if let Some(committer) = &self.committer {
      committer.cancel_pending_and_wait_idle(pump_thread_messages);
    }
    self.current = None;
    self.next_candidate = None;
    self.prepared = None;
    self.active_build = None;
    self.active_build_has_cover = false;
    self.active_prefetch = None;
    self.applied_key = None;
    self.current_wallpaper = None;
    self.icon_mask = None;
    self.superseded_key = None;
    self.applied_style = None;
    self.restore_original();
  }

  fn handle_build_done(&mut self, done: BuildDone) {
    if done.generation != self.generation {
      return;
    }
    if done.is_prefetch {
      if self
        .active_prefetch
        .as_ref()
        .is_some_and(|(id, _)| *id == done.build_id)
      {
        let key = self.active_prefetch.take().map(|(_, key)| key);
        match done.result {
          Some(built) => {
            if self.applied_key.as_deref() != Some(built.key.as_str()) {
              self.prepared = Some(built);
            }
          }
          None => {
            if let Some(key) = key {
              self.failed_prefetch.record(key);
            }
          }
        }
      }
      return;
    }

    if self
      .active_build
      .as_ref()
      .is_none_or(|(id, _)| *id != done.build_id)
    {
      return;
    }
    self.active_build = None;
    self.active_build_has_cover = false;
    let Some(built) = done.result else {
      if let Some(dual) = self.dual_overlay.as_mut() {
        dual.hide();
      }
      return;
    };
    let still_current = self
      .current
      .as_ref()
      .is_some_and(|t| self.key_of(t) == built.key);
    if !still_current {
      return;
    }
    let _ = self.apply_built(built, None);
  }

  fn tick(&mut self) {
    // 0. Flush settled spam-coalesced track switch.
    if let Some(ready) = self.coalescer.poll_ready(Instant::now()) {
      let key = self.key_of(&ready);
      if self.applied_key.as_deref() != Some(key.as_str())
        && self.active_build.as_ref().is_none_or(|(_, k)| k != &key)
      {
        self.spawn_build(ready, false);
      }
    }

    // 1. Prefetch next track when ready.
    if self.prefetch_due_in().is_some_and(|due| due <= 0.0)
      && let Some(next) = self.next_candidate.clone()
    {
      self.spawn_build(next, true);
    }

    // 2. Schedule fade if a prepared next track exists.
    if self.prepared.is_some() {
      let now = self.clock();
      let (_, cancel_reason) = self.scheduler.plan(
        f64::from(self.config.transition_duration),
        self.config.transition_anchor,
        now,
      );
      self.cancel_schedule(cancel_reason);
    }

    // 3. Arm fallback overlay slightly ahead of deadline when not using DualOverlaySession.
    if self.armed.is_none()
      && self.prepared.is_some()
      && desktop_capture_capability() == DesktopCaptureCapability::FullDesktop
      && self.fade_fire_in().is_some_and(|due| due <= 0.0)
      && self.can_fade_fallback()
    {
      let base_expanded = self
        .current_wallpaper
        .as_ref()
        .map(|cur| expand_small_wallpaper(cur, &self.config.render_params()));
      self.armed = FadeTransition::new(self.rect, base_expanded.as_ref()).ok();
    }

    // 4. Fire fade when deadline enters lead window.
    if self.fade_fire_in().is_some_and(|due| due <= 0.0) {
      let Some(built) = self.prepared.take() else {
        return;
      };
      let now = self.clock();
      let deadline = self.scheduler.fire(now);
      let start_at = deadline.map(|d| {
        let delta = d - now;
        if delta >= 0.0 {
          Instant::now() + Duration::from_secs_f64(delta)
        } else {
          Instant::now()
        }
      });
      let prev_applied = self.applied_key.clone();
      self.current = Some(built.track.clone());
      if self.apply_built(built, start_at) {
        self.superseded_key = prev_applied;
        self.superseded_at = now;
      }
    }

    // 5. Release persistent overlay HWNDs + 16 MB DIB after idle timeout to keep idle RAM near zero.
    if self.dual_overlay.as_ref().is_some_and(|dual| {
      should_release_idle_overlay(
        dual.idle_for(Instant::now()),
        self.active_build.is_some() || self.coalescer.next_deadline().is_some(),
        self.scheduler.due_in(self.clock()),
        self.fade_lead(),
      )
    }) {
      self.dual_overlay = None;
    }
  }

  fn restore_original(&mut self) {
    self.armed = None;
    if !self.config.restore_on_stop {
      return;
    }
    if let Some(style) = &self.original_style {
      set_wallpaper_style(style);
    }
    if let Some(path) = &self.original_wallpaper {
      set_wallpaper_raw(path, true);
      self.state_store.save(None, "", "");
      tracing::info!("wallpaper-sync restored previous Windows wallpaper");
    }
  }

  fn cleanup_before_exit(&mut self) {
    if let Some(mut dual) = self.dual_overlay.take() {
      dual.hide();
    }
    if let Some(committer) = &self.committer {
      committer.cancel_pending_and_wait_idle(pump_thread_messages);
    }
    if self.enabled {
      self.restore_original();
    }
    if let Some(committer) = self.committer.take() {
      committer.stop();
    }
  }

  fn run(&mut self, rx: Receiver<WorkerMsg>) {
    loop {
      let first = if self.enabled {
        match self.idle_wait() {
          Some(wait) => match rx.recv_timeout(wait) {
            Ok(m) => Some(m),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
          },
          None => match rx.recv() {
            Ok(m) => Some(m),
            Err(_) => break,
          },
        }
      } else {
        match rx.recv() {
          Ok(m) => Some(m),
          Err(_) => break,
        }
      };
      // Overlay windows outlive transitions: deliver sent messages (WM_SETTINGCHANGE
      // broadcasts) on every existing wake-up.
      pump_thread_messages();

      let mut latest_state: Option<(
        WallpaperSyncConfig,
        Option<WallpaperTrack>,
        Option<WallpaperTrack>,
        u64,
      )> = None;
      let mut completed_builds: Vec<BuildDone> = Vec::new();
      let mut original_loaded: Option<Option<SmallWallpaper>> = None;
      let mut disabled = false;

      let mut absorb = |msg: WorkerMsg| -> bool {
        match msg {
          WorkerMsg::State(state) => {
            latest_state = Some(*state);
          }
          WorkerMsg::BuildDone(done) => completed_builds.push(*done),
          WorkerMsg::OriginalLoaded(img) => original_loaded = Some(img),
          WorkerMsg::Disable => {
            latest_state = None;
            disabled = true;
          }
          WorkerMsg::Stop => return true,
        }
        false
      };

      if let Some(msg) = first
        && absorb(msg)
      {
        break;
      }

      while let Ok(msg) = rx.try_recv() {
        if absorb(msg) {
          self.cleanup_before_exit();
          return;
        }
      }

      if let Some(orig) = original_loaded
        && self.current_wallpaper.is_none()
      {
        self.current_wallpaper = orig;
      }

      if disabled {
        self.handle_disable();
      }

      if let Some((config, current, next, version)) = latest_state {
        self.handle_state(config, current, next, version);
      }

      for done in completed_builds {
        if self.enabled {
          self.handle_build_done(done);
        }
      }

      if self.enabled {
        self.tick();
      }
    }
    self.cleanup_before_exit();
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn dummy_track(id: &str) -> WallpaperTrack {
    WallpaperTrack {
      id: id.into(),
      title: id.into(),
      artist: "Artist".into(),
      cover_url: format!("https://example.org/{id}.jpg"),
      remaining_secs: Some(120.0),
      paused: false,
      in_memory_cover: None,
    }
  }

  #[test]
  fn spam_coalescer_is_instant_on_first_click_and_coalesces_rapid_spam() {
    let mut coalescer = SpamCoalescer::default();
    let t0 = Instant::now();

    // Normal click: immediate (0ms delay).
    let out1 = coalescer.submit("a|sig".into(), dummy_track("a"), t0);
    assert_eq!(out1.as_ref().map(|t| t.id.as_str()), Some("a"));
    assert!(coalescer.next_deadline().is_none());

    // Rapid spam within 80ms: deferred and keeps only the latest track.
    assert!(
      coalescer
        .submit(
          "b|sig".into(),
          dummy_track("b"),
          t0 + Duration::from_millis(25)
        )
        .is_none()
    );
    assert!(
      coalescer
        .submit(
          "c|sig".into(),
          dummy_track("c"),
          t0 + Duration::from_millis(50)
        )
        .is_none()
    );
    // Same-key metadata refresh does not delay the 40ms deadline (50 + 40 = 90ms).
    assert!(
      coalescer
        .submit(
          "c|sig".into(),
          dummy_track("c"),
          t0 + Duration::from_millis(70)
        )
        .is_none()
    );
    assert!(
      coalescer
        .poll_ready(t0 + Duration::from_millis(85))
        .is_none()
    );

    let settled = coalescer.poll_ready(t0 + Duration::from_millis(95));
    assert_eq!(settled.as_ref().map(|t| t.id.as_str()), Some("c"));

    // After a quiet interval >= 80ms, switching is instant again.
    let out2 = coalescer.submit(
      "d|sig".into(),
      dummy_track("d"),
      t0 + Duration::from_millis(250),
    );
    assert_eq!(out2.as_ref().map(|t| t.id.as_str()), Some("d"));
  }

  #[test]
  fn idle_overlay_release_respects_timeout_pending_work_and_imminent_fade() {
    assert!(!should_release_idle_overlay(None, false, None, 0.43));
    assert!(!should_release_idle_overlay(
      Some(Duration::from_secs(7)),
      false,
      None,
      0.43
    ));
    assert!(!should_release_idle_overlay(
      Some(Duration::from_secs(10)),
      true,
      None,
      0.43
    ));
    assert!(!should_release_idle_overlay(
      Some(Duration::from_secs(10)),
      false,
      Some(2.0),
      0.43
    ));
    assert!(should_release_idle_overlay(
      Some(Duration::from_secs(8)),
      false,
      Some(10.0),
      0.43
    ));
    assert!(should_release_idle_overlay(
      Some(Duration::from_secs(8)),
      false,
      None,
      0.43
    ));
  }

  #[test]
  fn cancel_pending_and_wait_idle_pumps_while_commit_is_in_progress() {
    let shared = Arc::new((
      Mutex::new(CommitterState {
        in_progress: true,
        ..CommitterState::default()
      }),
      Condvar::new(),
    ));
    let committer = WallpaperCommitter {
      shared: Arc::clone(&shared),
      join: None,
    };
    let pumped = Arc::new(AtomicBool::new(false));
    // Models SystemParametersInfoW: it returns only once the waiter pumps messages.
    let helper = {
      let shared = Arc::clone(&shared);
      let pumped = Arc::clone(&pumped);
      std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(2);
        while !pumped.load(Ordering::Acquire) && Instant::now() < deadline {
          std::thread::sleep(Duration::from_millis(1));
        }
        let (lock, cvar) = &*shared;
        if let Ok(mut state) = lock.lock() {
          state.in_progress = false;
          cvar.notify_all();
        }
      })
    };
    committer.cancel_pending_and_wait_idle(|| pumped.store(true, Ordering::Release));
    assert!(pumped.load(Ordering::Acquire));
    assert!(helper.join().is_ok());
  }

  #[test]
  fn worker_wait_idle_without_windows_or_deadline_blocks() {
    assert_eq!(worker_wait(false, None, None, None), None);
  }

  #[test]
  fn worker_wait_ticks_while_thread_windows_are_alive() {
    assert_eq!(
      worker_wait(true, None, Some(30.0), Some(20.0)),
      Some(TICK_INTERVAL)
    );
  }

  #[test]
  fn worker_wait_keeps_a_closer_coalescer_deadline_while_windows_are_alive() {
    assert_eq!(
      worker_wait(true, Some(Duration::from_millis(40)), None, None),
      Some(Duration::from_millis(40))
    );
  }

  #[test]
  fn worker_wait_uses_coalescer_deadline() {
    assert_eq!(
      worker_wait(false, Some(Duration::from_millis(30)), None, None),
      Some(Duration::from_millis(30))
    );
  }

  #[test]
  fn worker_wait_sleeps_until_fade_fire_point() {
    assert_eq!(
      worker_wait(false, None, Some(8.5), None),
      Some(Duration::from_secs_f64(8.5))
    );
  }

  #[test]
  fn worker_wait_takes_the_earliest_deadline() {
    assert_eq!(
      worker_wait(false, Some(Duration::from_millis(30)), Some(8.5), Some(2.0)),
      Some(Duration::from_millis(30))
    );
    assert_eq!(
      worker_wait(false, None, Some(8.5), Some(2.0)),
      Some(Duration::from_secs(2))
    );
  }

  #[test]
  fn worker_wait_never_returns_zero_for_a_passed_deadline() {
    assert_eq!(
      worker_wait(false, None, Some(-0.2), None),
      Some(TICK_INTERVAL)
    );
    assert_eq!(
      worker_wait(false, None, None, Some(0.0)),
      Some(TICK_INTERVAL)
    );
    assert_eq!(
      worker_wait(false, Some(Duration::ZERO), None, None),
      Some(TICK_INTERVAL)
    );
    assert_eq!(
      worker_wait(false, None, Some(f64::NAN), None),
      Some(TICK_INTERVAL)
    );
  }

  #[test]
  fn worker_wait_caps_absurdly_far_deadlines() {
    assert_eq!(
      worker_wait(false, None, Some(1.0e300), None),
      Some(MAX_WAIT)
    );
  }

  #[test]
  fn prefetch_failure_blocks_same_key_and_clears_on_reset() {
    let mut failure = PrefetchFailure::default();
    assert!(!failure.blocks("a"));
    failure.record("a".into());
    assert!(failure.blocks("a"));
    assert!(!failure.blocks("b"));
    failure.clear();
    assert!(!failure.blocks("a"));
  }

  #[test]
  fn join_bounded_returns_true_when_thread_finishes_in_time() {
    let join = std::thread::spawn(|| std::thread::sleep(Duration::from_millis(20)));
    assert!(join_bounded(join, Duration::from_secs(2)));
  }

  #[test]
  fn join_bounded_gives_up_on_a_slow_thread() {
    let join = std::thread::spawn(|| std::thread::sleep(Duration::from_millis(500)));
    let started = Instant::now();
    assert!(!join_bounded(join, Duration::from_millis(50)));
    assert!(started.elapsed() < Duration::from_millis(200));
  }
}
