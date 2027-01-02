//! System side of the `Program`: system thread, deduplication, state sending (media session, Discord, lyrics), cover.

use super::host::{Host, HostInit, HostRequest, Report, TrayLabels};
use super::now_playing::SyncGate;
use super::wallpaper::{CoverRgba, WallpaperController, WallpaperTrack};
use super::{Command, Dedup, platform, startup};
use super::{autostart, bridge};
use crate::app::{App, Message};
use crate::backend::Backend;
use crate::images::Decoded;
use crate::jam::code::JamCode;
use crate::settings::DiscordStatus;
#[cfg(windows)]
use crate::system::taskbar::{self, Taskbar};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// Gap, in milliseconds, between the real position and the expected position beyond which the activity is
/// sent again: playback jump, stream wait. Less than that: position lag between two `Event::Position`
/// (`POSITION_PERIOD`, 250 ms), not a jump.
const DISCORD_DRIFT_MS: f64 = 2000.0;

/// Time, in milliseconds, after any send before a new lyric line is sent alone: Discord accepts 5 updates
/// per 20 s. A line that ends within it is skipped.
const DISCORD_LINE_MS: i64 = 5000;

/// What Discord received last: a change in any of these items sends the activity again.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DiscordKey {
  enabled: bool,
  status: DiscordStatus,
  paused_shown: bool,
  /// Playback speed to the thousandth: a change sends `start` and the duration again.
  rate_milli: u32,
  /// Code of the "Join the Jam" button: its `Debug` hides it, unlike the one of its link.
  jam: Option<JamCode>,
  /// `None`: no activity (nothing playing, or paused without "Show when paused").
  track: Option<DiscordTrack>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DiscordTrack {
  title: String,
  artist: String,
  album: String,
  /// Image sent: a public cover arriving after the first send replaces it.
  cover: String,
  /// Translated pause label, `None` while playing: a language change sends the paused card again.
  paused: Option<String>,
}

/// Expected position since the last send, when a timing is shown. It advances at the playback rate
/// (speed included): only a discontinuity sends the activity again, not the speed nor the position lag.
#[derive(Debug, Clone, Copy)]
struct DiscordClock {
  /// Expected position at `at_ms`, in milliseconds.
  expected_ms: f64,
  /// Unix time of the last sync, in milliseconds.
  at_ms: i64,
}

/// Last send to Discord: the state, and the position tracked when a timing is shown.
#[derive(Debug)]
struct DiscordSent {
  key: DiscordKey,
  clock: Option<DiscordClock>,
  /// Lyric line shown, `Lyrics` status only.
  line: Option<String>,
  /// `startTimestamp` sent. A new line keeps it: rounding it again could move the bar by a second.
  start: i64,
  /// Unix time of the send, in milliseconds.
  at_ms: i64,
}

/// Cover of the current track, saved to disk for the media session.
#[derive(Debug, Default)]
struct Cover {
  /// Address requested for the current track.
  url: Option<String>,
  file: Option<PathBuf>,
  slot: u8,
}

pub struct SystemSide {
  host: Option<Host>,
  wallpaper_allowed: bool,
  wallpaper: WallpaperController,
  gate: SyncGate,
  dedup: Dedup,
  started: Instant,
  cover: Cover,
  discord: Option<DiscordSent>,
  media_wanted: Option<bool>,
  /// Last state of the "Always on top" checkbox sent to the menu.
  always_on_top_sent: bool,
  hwnd: Option<isize>,
  #[cfg(windows)]
  taskbar: Option<Taskbar>,
  /// The main window is hidden in the notification area.
  pub main_hidden: bool,
  /// Quit for good: closing no longer hides the window.
  pub quitting: bool,
}

impl SystemSide {
  /// Starts the system thread if this instance serves the local channel. Without a channel (tests, second instance in
  /// multi-instance mode), no icon, no session, no shortcut: a single instance carries them.
  #[must_use]
  pub fn start(app: &App) -> Self {
    let host = startup::sender().and_then(|events| {
      let init = HostInit {
        labels: labels(app),
        media_session: app.settings.media_session,
        always_on_top: app.settings.main_always_on_top,
        autostart: autostart::current_state(),
      };
      let report = Arc::new(Report::default());
      startup::set_report(Arc::clone(&report));
      platform::spawn(events, init, report)
        .inspect_err(|error| tracing::warn!(%error, "system thread unavailable"))
        .ok()
    });
    if host.is_some() {
      riff_core::discord::init(app.settings.discord_rpc, |task| {
        startup::runtime().spawn(task);
      });
    }
    Self {
      wallpaper_allowed: host.is_some(),
      wallpaper: WallpaperController::new(),
      host,
      gate: SyncGate::default(),
      dedup: Dedup::default(),
      started: Instant::now(),
      cover: Cover::default(),
      discord: None,
      media_wanted: None,
      always_on_top_sent: app.settings.main_always_on_top,
      hwnd: None,
      #[cfg(windows)]
      taskbar: None,
      main_hidden: false,
      quitting: false,
    }
  }

  /// No system thread: tests.
  #[must_use]
  pub fn inactive() -> Self {
    Self {
      host: None,
      wallpaper_allowed: false,
      wallpaper: WallpaperController::new(),
      gate: SyncGate::default(),
      dedup: Dedup::default(),
      started: Instant::now(),
      cover: Cover::default(),
      discord: None,
      media_wanted: None,
      always_on_top_sent: false,
      hwnd: None,
      #[cfg(windows)]
      taskbar: None,
      main_hidden: false,
      quitting: false,
    }
  }

  #[must_use]
  pub fn report(&self) -> Option<&Arc<Report>> {
    self.host.as_ref().map(Host::report)
  }

  /// Closing the window must hide it instead of quitting.
  #[must_use]
  pub fn hides_on_close(&self, tray_on_close: bool) -> bool {
    tray_on_close
      && !self.quitting
      && self
        .report()
        .is_some_and(|report| report.tray_active.load(Ordering::Relaxed))
  }

  /// The system thread creates a notification area: a window hidden at launch can be recalled from it.
  #[must_use]
  pub fn expects_tray(&self) -> bool {
    cfg!(any(windows, target_os = "linux")) && self.host.is_some()
  }

  /// Toggles "Start with Windows" and sets the menu checkbox straight from the registry.
  pub fn toggle_autostart(&self) {
    if let Some(host) = &self.host {
      host.send(HostRequest::Autostart(autostart::toggle()));
    }
  }

  /// Main window known: the taskbar buttons go on it.
  pub fn main_window_handle(&mut self, hwnd: u64) {
    self.hwnd = isize::try_from(hwnd).ok();
    #[cfg(windows)]
    if self.host.is_some()
      && self.taskbar.is_none()
      && let Some(hwnd) = self.hwnd
      && let Some(events) = startup::sender()
    {
      self.taskbar = Taskbar::install(hwnd, events);
    }
  }

  /// Refresh rate of the screen of the main window, in hertz.
  #[must_use]
  pub fn screen_hz(&self) -> Option<f32> {
    #[cfg(windows)]
    return self.hwnd.and_then(platform::windows::refresh_rate);
    #[cfg(not(windows))]
    None
  }

  /// The main window closed in the notification area.
  pub fn main_window_closed(&mut self) {
    self.hwnd = None;
    #[cfg(windows)]
    {
      self.taskbar = None;
    }
  }

  /// Native handle of the main window, once known.
  #[must_use]
  pub fn hwnd(&self) -> Option<isize> {
    self.hwnd
  }

  /// Messages of a system command, after deduplication.
  pub fn messages_for(&mut self, command: Command, app: &App, now: Instant) -> Vec<Message> {
    if !self.dedup.accept(command, now) {
      return Vec::new();
    }
    bridge::messages_for(
      command,
      app.playback.is_playing,
      app.player.current.is_some(),
    )
  }

  /// Pushes the current state to the system. Returns the cover address to load if the track changed.
  pub fn sync(&mut self, app: &App) -> Option<String> {
    let wanted = app.settings.media_session;
    if let Some(host) = &self.host
      && (self.media_wanted != Some(wanted))
    {
      self.media_wanted = Some(wanted);
      host.send(HostRequest::MediaSession(wanted));
    }
    if let Some(host) = &self.host
      && self.always_on_top_sent != app.settings.main_always_on_top
    {
      self.always_on_top_sent = app.settings.main_always_on_top;
      host.send(HostRequest::AlwaysOnTop(self.always_on_top_sent));
    }
    #[cfg(windows)]
    if let Some(taskbar) = &self.taskbar {
      taskbar.show(taskbar::State::of(app));
    }
    let cover_request = self.follow_cover(app);
    if let Some(host) = &self.host {
      let now = bridge::now_playing(app, self.cover.file.clone());
      if self.gate.should_send(&now, self.started.elapsed()) {
        host.send(HostRequest::NowPlaying(now));
      }
      self.sync_discord(app);
      if startup::serving() {
        startup::publish_lyrics(bridge::lyrics_state(app));
      }
    }
    // Not tied to the system thread: the channel may be served without it.
    if startup::serving() {
      startup::publish_status(bridge::status(app));
    }
    cover_request
  }

  fn sync_discord(&mut self, app: &App) {
    let unix_ms = std::time::SystemTime::now()
      .duration_since(std::time::UNIX_EPOCH)
      .map_or(0, |elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(0));
    self.push_discord(app, unix_ms);
  }

  /// Sends the Discord activity again if it changed; `true` if a message left for the Discord task.
  /// Only the real position counts: a seek bar drag (`SeekPreview`) does not change it. During a
  /// resolution or a stream wait, the position is frozen: the gap is measured only once playback resumes.
  fn push_discord(&mut self, app: &App, unix_ms: i64) -> bool {
    let settings = &app.settings;
    let paused = bridge::discord_paused_label(app);
    let key = DiscordKey {
      enabled: settings.discord_rpc,
      status: settings.discord_status,
      paused_shown: settings.discord_paused,
      rate_milli: (bridge::discord_rate(app) * 1000.0).round() as u32,
      jam: app.jam_discord_code(),
      track: app
        .player
        .current
        .as_ref()
        .filter(|_| paused.is_none() || settings.discord_paused)
        .map(|track| DiscordTrack {
          title: track.title.clone().unwrap_or_default(),
          artist: track.artist.clone().unwrap_or_default(),
          album: track.album.clone().unwrap_or_default(),
          cover: bridge::discord_cover(track).to_owned(),
          paused: paused.clone(),
        }),
    };
    // Presence off, paused or cleared: `start` is not sent, it does not count.
    let timed = key.enabled && paused.is_none() && key.track.is_some();
    let position_ms = app.playback.position.as_secs_f64() * 1000.0;
    if let Some(sent) = &mut self.discord
      && sent.key == key
    {
      match (&mut sent.clock, timed) {
        (None, false) => return false,
        (Some(clock), true) => {
          let speed = bridge::discord_rate(app);
          clock.expected_ms += (unix_ms - clock.at_ms) as f64 * speed;
          clock.at_ms = unix_ms;
          let waiting = app.player.loading || app.playback.buffering;
          if waiting || (position_ms - clock.expected_ms).abs() < DISCORD_DRIFT_MS {
            return self.push_discord_line(app, unix_ms);
          }
        }
        _ => {}
      }
    }
    if self
      .discord
      .as_ref()
      .is_none_or(|previous| previous.key.enabled != key.enabled)
    {
      riff_core::discord::set_enabled(key.enabled);
    }
    let line = bridge::discord_line(app);
    let start = bridge::discord_start(app, unix_ms);
    match bridge::discord_info(app, start, line.as_deref()) {
      Some(info) if key.enabled => riff_core::discord::update(info),
      _ => riff_core::discord::clear(),
    }
    let clock = timed.then_some(DiscordClock {
      expected_ms: position_ms,
      at_ms: unix_ms,
    });
    self.discord = Some(DiscordSent {
      key,
      clock,
      line,
      start,
      at_ms: unix_ms,
    });
    true
  }

  /// Sends the activity again when only the lyric line changed, [`DISCORD_LINE_MS`] after the last send. The
  /// line is not looked up before that: this runs on every message. A clock set back does not hold it.
  fn push_discord_line(&mut self, app: &App, unix_ms: i64) -> bool {
    let Some(sent) = self
      .discord
      .as_mut()
      .filter(|sent| !(0..DISCORD_LINE_MS).contains(&(unix_ms - sent.at_ms)))
    else {
      return false;
    };
    let line = bridge::discord_line(app);
    if line == sent.line {
      return false;
    }
    let Some(info) = bridge::discord_info(app, sent.start, line.as_deref()) else {
      return false;
    };
    riff_core::discord::update(info);
    sent.line = line;
    sent.at_ms = unix_ms;
    true
  }

  /// New track: forgets the old cover and returns the address of the new one.
  fn follow_cover(&mut self, app: &App) -> Option<String> {
    let url = app
      .player
      .current
      .as_ref()
      .and_then(crate::user_data::Track::thumb_url);
    if url == self.cover.url {
      return None;
    }
    self.cover.file = None;
    self.cover.url.clone_from(&url);
    url
  }

  /// Cover loaded: saved, then sent with the next state.
  pub fn cover_loaded(&mut self, url: &str, decoded: &Decoded) {
    if self.cover.url.as_deref() != Some(url) {
      return;
    }
    self.cover.slot ^= 1;
    match write_cover(&cover_dir(), self.cover.slot, decoded) {
      Ok(path) => self.cover.file = Some(path),
      Err(error) => tracing::warn!(%error, "cover not saved for the media session"),
    }
  }

  pub fn set_labels(&self, labels: TrayLabels) {
    if let Some(host) = &self.host {
      host.send(HostRequest::Labels(labels));
    }
  }

  /// Last state sent to the system, for tests.
  #[must_use]
  pub fn cover_file(&self) -> Option<&Path> {
    self.cover.file.as_deref()
  }

  /// Pushes current playback state and configuration to the Windows wallpaper sync worker.
  pub fn sync_wallpaper(&mut self, app: &App, backend: &Arc<Backend>) {
    if !self.wallpaper_allowed {
      return;
    }
    if !app.settings.wallpaper_sync.enabled {
      self.wallpaper.disable();
      return;
    }
    let min_px = app.settings.wallpaper_sync.quality_px.clamp(32, 320);
    let current = app.player.current.as_ref().and_then(|track| {
      let cover_url = app.cover_of(track).filter(|u| !u.is_empty())?;
      let duration = app.playback.duration.or_else(|| {
        track
          .duration
          .filter(|d| *d > 0.0 && d.is_finite())
          .map(Duration::from_secs_f64)
      });
      let remaining_secs = duration.map(|d| d.saturating_sub(app.playback.position).as_secs_f64());
      let in_memory_cover = in_memory_cover(app, &cover_url, min_px);
      Some(WallpaperTrack {
        id: track.id.clone().unwrap_or_else(|| cover_url.clone()),
        title: track.title.clone().unwrap_or_default(),
        artist: track.artist.clone().unwrap_or_default(),
        cover_url,
        remaining_secs,
        paused: !app.playback.is_playing,
        in_memory_cover,
      })
    });

    // In shuffle, a plugin that picks leaves the next track unknown.
    let picked_later = app.plugins.picks && app.player.shuffle;
    let next = if !picked_later && !app.player.repeat {
      let in_jam = app.jam.is_some();
      app
        .player
        .upcoming(&|track| !in_jam && app.data.is_blocked(track))
        .and_then(|track| {
          let cover_url = app.cover_of(track).filter(|u| !u.is_empty())?;
          let in_memory_cover = in_memory_cover(app, &cover_url, min_px);
          Some(WallpaperTrack {
            id: track.id.clone().unwrap_or_else(|| cover_url.clone()),
            title: track.title.clone().unwrap_or_default(),
            artist: track.artist.clone().unwrap_or_default(),
            cover_url,
            remaining_secs: None,
            paused: false,
            in_memory_cover,
          })
        })
    } else {
      None
    };

    self
      .wallpaper
      .sync(&app.settings.wallpaper_sync, current, next, backend);
  }

  pub fn request_stop_wallpaper(&mut self) {
    self.wallpaper.request_stop();
  }
}

impl Drop for SystemSide {
  fn drop(&mut self) {
    self.wallpaper.stop();
  }
}

fn labels(app: &App) -> TrayLabels {
  TrayLabels {
    show_hide: app.i18n.t("Show/Hide"),
    play_pause: app.i18n.t("Play/Pause"),
    always_on_top: app.i18n.t("Always on top"),
    start_with_windows: app.i18n.t("Start with Windows"),
    quit: app.i18n.t("Quit"),
  }
}

/// Notification area menu labels in the interface language.
#[must_use]
pub fn tray_labels(app: &App) -> TrayLabels {
  labels(app)
}

fn in_memory_cover(app: &App, cover_url: &str, min_px: u32) -> Option<CoverRgba> {
  for size in [
    crate::images::SIZE_HERO,
    crate::images::SIZE_CARD,
    crate::images::SIZE_ROW,
  ] {
    if let Some(iced::widget::image::Handle::Rgba {
      width,
      height,
      pixels,
      ..
    }) = app
      .images
      .get(&crate::images::ImageKey::new(cover_url, size))
      && (*width).max(*height) >= min_px
    {
      return Some(CoverRgba {
        width: *width,
        height: *height,
        rgba: pixels.clone(),
      });
    }
  }
  None
}

fn cover_dir() -> PathBuf {
  riff_core::paths::thumbnails_dir()
}

/// Writes the cover as PNG. Two files alternate: the system may still read the previous one.
pub fn write_cover(dir: &Path, slot: u8, decoded: &Decoded) -> io::Result<PathBuf> {
  std::fs::create_dir_all(dir)?;
  let image = image::RgbaImage::from_raw(decoded.width, decoded.height, decoded.rgba.clone())
    .ok_or_else(|| io::Error::other("image buffer size mismatch"))?;
  let path = dir.join(format!("now-playing-{slot}.png"));
  image
    .save_with_format(&path, image::ImageFormat::Png)
    .map_err(io::Error::other)?;
  Ok(path)
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::i18n::I18n;
  use crate::lyrics::model::{Line, Lyrics};
  use crate::settings::NativeSettings;
  use crate::window::PersistedWindowState;

  fn app() -> App {
    App::new(
      PersistedWindowState::default(),
      NativeSettings::default(),
      I18n::default(),
    )
  }

  #[test]
  fn an_inactive_side_does_not_hide_on_close() {
    let side = SystemSide::inactive();
    assert!(!side.hides_on_close(true));
    assert!(side.report().is_none());
  }

  #[cfg(windows)]
  #[test]
  fn an_inactive_side_puts_no_button_on_the_taskbar() {
    let mut side = SystemSide::inactive();
    side.main_window_handle(1);
    side.sync(&playing_app());
    assert!(side.taskbar.is_none());
  }

  #[cfg(windows)]
  #[test]
  fn the_taskbar_buttons_follow_the_player() {
    let mut app = playing_app();
    let state = taskbar::State::of(&app);
    assert!(state.playing && state.loaded);
    assert_eq!(
      state.labels,
      ["Previous", "Pause", "Next"].map(|key| app.i18n.t(key))
    );
    app.playback.is_playing = false;
    assert_eq!(taskbar::State::of(&app).labels[1], app.i18n.t("Play"));
    app.player.current = None;
    assert!(!taskbar::State::of(&app).loaded);
  }

  #[test]
  fn an_inactive_side_syncs_without_touching_the_system() {
    let mut side = SystemSide::inactive();
    assert_eq!(side.sync(&app()), None);
  }

  fn playing_app() -> App {
    let mut app = app();
    app.player.current = Some(crate::user_data::Track {
      title: Some("Song".into()),
      artist: Some("Band".into()),
      duration: Some(200.0),
      ..Default::default()
    });
    app.playback.is_playing = true;
    app.playback.position = std::time::Duration::from_secs(30);
    app
  }

  #[test]
  fn discord_is_not_resent_while_the_track_plays_on() {
    let mut side = SystemSide::inactive();
    let mut app = playing_app();
    assert!(side.push_discord(&app, 1_000_000));
    assert!(!side.push_discord(&app, 1_000_000));
    assert!(
      !side.push_discord(&app, 1_001_000),
      "position frozen: less than 2 s"
    );
    app.playback.position = std::time::Duration::from_secs(40);
    assert!(!side.push_discord(&app, 1_010_000), "lecture normale");
  }

  /// Position as `Event::Position` publishes it: a tick every 250 ms, read late between two ticks.
  fn at(app: &mut App, seconds: f64) {
    app.playback.position = std::time::Duration::from_secs_f64(seconds);
  }

  #[test]
  fn a_stale_position_is_not_taken_for_a_seek() {
    // Real start at 1000.9 s: the position read is up to 250 ms late, rounding the seconds gave 1000 then 1002.
    let mut side = SystemSide::inactive();
    let mut app = playing_app();
    at(&mut app, 1000.05);
    assert!(side.push_discord(&app, 2_000_950));
    at(&mut app, 1008.95);
    assert!(
      !side.push_discord(&app, 2_010_050),
      "hover 200 ms after a tick"
    );
    at(&mut app, 1011.05);
    assert!(!side.push_discord(&app, 2_011_950), "tick suivant");
  }

  #[test]
  fn discord_is_not_resent_at_another_speed() {
    let mut side = SystemSide::inactive();
    let mut app = playing_app();
    app.settings.sound.audio.speed = 2.0;
    assert!(side.push_discord(&app, 1_000_000));
    for tick in 1..=40 {
      at(&mut app, 30.0 + f64::from(tick) * 0.5);
      assert!(
        !side.push_discord(&app, 1_000_000 + i64::from(tick) * 250),
        "{tick}"
      );
    }
    at(&mut app, 90.0);
    assert!(side.push_discord(&app, 1_010_250), "jump at speed 2");
  }

  #[test]
  fn discord_follows_the_jam_speed_not_the_personal_one() {
    use crate::jam::protocol::{JamSound, SharedSound};
    let mut side = SystemSide::inactive();
    let mut app = playing_app();
    let mut jam = crate::jam::state::JamState::new(crate::jam::Role::Guest, "moi");
    jam.shared = Some(SharedSound {
      sv: 1,
      sound: JamSound {
        speed: 2.0,
        ..JamSound::default()
      },
      ..SharedSound::default()
    });
    app.jam = Some(Box::new(jam));
    assert_eq!(app.settings.sound.audio.speed, 1.0);
    assert_eq!(bridge::discord_rate(&app), 2.0);
    assert!(side.push_discord(&app, 1_000_000));
    for tick in 1..=40 {
      at(&mut app, 30.0 + f64::from(tick) * 0.5);
      assert!(
        !side.push_discord(&app, 1_000_000 + i64::from(tick) * 250),
        "{tick}"
      );
    }
    let shared = app.jam.as_mut().and_then(|jam| jam.shared.as_mut());
    let shared = shared.expect("shared effects");
    shared.sv = 2;
    shared.sound.speed = 1.0;
    assert!(side.push_discord(&app, 1_010_000), "the jam speed changes");
    assert!(!side.push_discord(&app, 1_010_000));
    app.jam = None;
    app.settings.sound.audio.speed = 1.5;
    assert!(side.push_discord(&app, 1_010_000), "end of the jam");
  }

  #[test]
  fn a_speed_drag_resends_discord_only_on_release() {
    use crate::app::Message;
    use crate::audio_prefs::{AudioMessage, SoundField};
    let mut side = SystemSide::inactive();
    let mut app = playing_app();
    assert!(side.push_discord(&app, 1_000_000));
    for step in 1..=20_i16 {
      app.update(Message::AudioPrefs(AudioMessage::Set(
        SoundField::Speed,
        1.0 + f32::from(step) * 0.05,
      )));
      assert!(!side.push_discord(&app, 1_000_000), "step {step}");
    }
    app.update(Message::AudioPrefs(AudioMessage::Commit));
    assert!(side.push_discord(&app, 1_000_000), "released at speed 2");
    assert!(!side.push_discord(&app, 1_000_000));
  }

  #[test]
  fn a_smooth_preset_resends_discord_once_when_it_ends() {
    use crate::app::Message;
    use crate::audio_prefs::AudioMessage;
    let mut side = SystemSide::inactive();
    let mut app = playing_app();
    assert!(side.push_discord(&app, 1_000_000));
    app.update(Message::AudioPrefs(AudioMessage::ApplyPreset(
      "p_slowed".to_string(),
    )));
    let mut resent = 0;
    while app.ui.audio.tween.is_some() {
      app.update(Message::AudioPrefs(AudioMessage::TweenTick));
      resent += usize::from(side.push_discord(&app, 1_000_000));
    }
    assert_eq!(resent, 1);
    assert!(app.settings.sound.audio.speed_pitch < 1.0);
  }

  #[test]
  fn a_speed_change_resends_discord_once() {
    let mut side = SystemSide::inactive();
    let mut app = playing_app();
    assert!(side.push_discord(&app, 1_000_000));
    app.settings.sound.audio.speed = 2.0;
    assert!(side.push_discord(&app, 1_000_000), "speed 2");
    assert!(!side.push_discord(&app, 1_000_000));
    app.settings.sound.audio.speed = 2.0004;
    assert!(!side.push_discord(&app, 1_000_000), "below the thousandth");
    app.settings.sound.audio.speed = 0.82;
    assert!(side.push_discord(&app, 1_000_000), "speed 0.82");
  }

  #[test]
  fn a_stall_resends_discord_once_playback_goes_on() {
    let mut side = SystemSide::inactive();
    let mut app = playing_app();
    assert!(side.push_discord(&app, 1_000_000));
    app.playback.buffering = true;
    for tick in 1..=20 {
      assert!(
        !side.push_discord(&app, 1_000_000 + i64::from(tick) * 250),
        "{tick}"
      );
    }
    app.playback.buffering = false;
    assert!(side.push_discord(&app, 1_005_250), "timing realigned");
    at(&mut app, 30.25);
    assert!(!side.push_discord(&app, 1_005_500));
  }

  #[test]
  fn the_next_track_resolving_is_not_a_pause() {
    let mut side = SystemSide::inactive();
    let mut app = playing_app();
    app.settings.discord_paused = true;
    assert!(side.push_discord(&app, 1_000_000));
    app.player.current.as_mut().unwrap().title = Some("Song 2".into());
    app.playback.is_playing = false;
    app.player.loading = true;
    at(&mut app, 0.0);
    assert!(side.push_discord(&app, 1_000_000), "new track");
    assert!(!side.push_discord(&app, 1_001_000));
    app.player.loading = false;
    app.playback.is_playing = true;
    assert!(
      !side.push_discord(&app, 1_001_500),
      "loaded in less than 2 s"
    );
  }

  #[test]
  fn a_late_public_cover_resends_discord() {
    let mut side = SystemSide::inactive();
    let mut app = playing_app();
    assert!(side.push_discord(&app, 1_000_000));
    app.player.current.as_mut().unwrap().thumbnail = Some("https://img/a.jpg".into());
    assert!(side.push_discord(&app, 1_000_000));
    assert!(!side.push_discord(&app, 1_000_000));
  }

  #[test]
  fn a_language_change_resends_the_paused_card() {
    let mut side = SystemSide::inactive();
    let mut app = playing_app();
    app.settings.discord_paused = true;
    app.playback.is_playing = false;
    assert!(side.push_discord(&app, 1_000_000));
    app.i18n = Arc::new(I18n::load("fr", Path::new("absent")));
    assert!(side.push_discord(&app, 1_000_000), "\"Paused\" label");
    assert!(!side.push_discord(&app, 1_000_000));
  }

  #[test]
  fn a_seek_resends_discord_but_dragging_the_bar_does_not() {
    use crate::ui::PlayerMessage;
    let mut side = SystemSide::inactive();
    let mut app = playing_app();
    assert!(side.push_discord(&app, 1_000_000));
    let _ = app.update(Message::Player(PlayerMessage::SeekPreview(120.0)));
    assert!(
      !side.push_discord(&app, 1_000_000),
      "preview: position unchanged"
    );
    let _ = app.update(Message::Player(PlayerMessage::SeekRelease));
    assert_eq!(app.playback.position, std::time::Duration::from_secs(120));
    assert!(side.push_discord(&app, 1_000_000));
    app.playback.position = std::time::Duration::from_secs(118);
    assert!(side.push_discord(&app, 1_000_000), "2 s back");
  }

  #[test]
  fn a_pause_resends_discord_and_the_paused_card_stays_still() {
    let mut side = SystemSide::inactive();
    let mut app = playing_app();
    assert!(side.push_discord(&app, 1_000_000));
    app.playback.is_playing = false;
    assert!(side.push_discord(&app, 1_005_000), "cleared when paused");
    assert!(!side.push_discord(&app, 1_100_000));
    app.settings.discord_paused = true;
    assert!(side.push_discord(&app, 1_100_000), "carte en pause");
    assert!(!side.push_discord(&app, 1_200_000), "no timing when paused");
    app.playback.is_playing = true;
    assert!(side.push_discord(&app, 1_200_000), "reprise");
  }

  #[test]
  fn the_jam_button_follows_the_code_and_the_end_of_the_jam_even_paused() {
    use crate::jam::Role;
    use crate::jam::state::JamState;
    let mut side = SystemSide::inactive();
    let mut app = playing_app();
    app.settings.discord_paused = true;
    app.playback.is_playing = false;
    let mut jam = JamState::new(Role::Host, "Ana");
    jam.ticket = Some("K7Q-M2X".into());
    app.jam = Some(Box::new(jam));
    assert!(side.push_discord(&app, 1_000_000));
    let changes: [fn(&mut App); 4] = [
      |app| app.jam.as_mut().unwrap().discord_button = true,
      |app| app.jam.as_mut().unwrap().ticket = Some("AAA-BBB".into()),
      |app| app.jam.as_mut().unwrap().discord_button = false,
      |app| app.jam.as_mut().unwrap().discord_button = true,
    ];
    for change in changes {
      change(&mut app);
      assert!(side.push_discord(&app, 1_000_000));
      assert!(!side.push_discord(&app, 1_000_000));
    }
    let key = format!("{:?}", side.discord);
    assert!(!key.contains("AAA") && !key.contains("BBB"), "{key}");
    app.jam = None;
    assert!(side.push_discord(&app, 1_000_000), "the jam ended");
  }

  #[test]
  fn every_discord_setting_and_the_album_resend_the_activity() {
    let mut side = SystemSide::inactive();
    let mut app = playing_app();
    assert!(side.push_discord(&app, 1_000_000));
    let changes: [fn(&mut App); 4] = [
      |app| app.settings.discord_status = DiscordStatus::Track,
      |app| app.settings.discord_paused = true,
      |app| app.player.current.as_mut().unwrap().album = Some("Record".into()),
      |app| app.settings.discord_rpc = false,
    ];
    for change in changes {
      change(&mut app);
      assert!(side.push_discord(&app, 1_000_000));
      assert!(!side.push_discord(&app, 1_000_000));
    }
  }

  /// `Lyrics` status on 40 lines of 1.5 s, sung [`bridge::DISCORD_LEAD`] after they are sent: line 0 goes at 0 s.
  fn singing_app() -> App {
    let mut app = playing_app();
    app.settings.discord_status = DiscordStatus::Lyrics;
    app.lyrics.lyrics = Some(Lyrics {
      lines: (0..40)
        .map(|n| Line {
          time: f64::from(n) * 1.5 + bridge::DISCORD_LEAD,
          text: format!("line {n}"),
          ..Line::default()
        })
        .collect(),
      is_custom: false,
      source: None,
    });
    app
  }

  fn sent_line(side: &SystemSide) -> Option<&str> {
    side.discord.as_ref().and_then(|sent| sent.line.as_deref())
  }

  fn sent_start(side: &SystemSide) -> i64 {
    side.discord.as_ref().expect("sent").start
  }

  #[test]
  fn lyric_lines_are_sent_five_seconds_apart_and_never_late() {
    let mut side = SystemSide::inactive();
    let mut app = singing_app();
    at(&mut app, 0.0);
    assert!(side.push_discord(&app, 1_000_000));
    assert_eq!(sent_line(&side), Some("line 0"));
    let mut sends = vec![1_000_000];
    for tick in 1..240_u32 {
      at(&mut app, f64::from(tick) * 0.25);
      let unix_ms = 1_000_000 + i64::from(tick) * 250;
      if side.push_discord(&app, unix_ms) {
        // A line lasts six ticks: the one sent is the one about to be sung.
        let current = format!("line {}", tick / 6);
        assert_eq!(sent_line(&side), Some(current.as_str()), "tick {tick}");
        sends.push(unix_ms);
      }
    }
    assert!((12..=13).contains(&sends.len()), "{sends:?}");
    assert!(
      sends.windows(2).all(|pair| pair[1] - pair[0] >= 5000),
      "{sends:?}"
    );
  }

  #[test]
  fn a_new_lyric_line_keeps_the_bar_until_a_seek() {
    let mut side = SystemSide::inactive();
    let mut app = singing_app();
    at(&mut app, 0.0);
    assert!(side.push_discord(&app, 1_000_400));
    assert_eq!(sent_start(&side), 1000);
    // Position read late: a new `start` would round to 1001.
    at(&mut app, 5.9);
    assert!(side.push_discord(&app, 1_006_450));
    assert_eq!(sent_line(&side), Some("line 3"));
    assert_eq!(sent_start(&side), 1000);
    at(&mut app, 40.0);
    assert!(side.push_discord(&app, 1_007_000), "a seek does not wait");
    assert_eq!(sent_line(&side), Some("line 26"));
    assert_eq!(sent_start(&side), 967);
  }

  #[test]
  fn a_pause_in_the_middle_of_a_line_is_sent_at_once_without_it() {
    for paused_shown in [false, true] {
      let mut side = SystemSide::inactive();
      let mut app = singing_app();
      app.settings.discord_paused = paused_shown;
      at(&mut app, 3.5);
      assert!(side.push_discord(&app, 1_000_000));
      assert_eq!(sent_line(&side), Some("line 2"));
      app.playback.is_playing = false;
      assert!(side.push_discord(&app, 1_000_250), "{paused_shown}");
      assert_eq!(sent_line(&side), None);
      assert!(!side.push_discord(&app, 1_020_000));
      app.playback.is_playing = true;
      assert!(side.push_discord(&app, 1_020_000));
      assert_eq!(sent_line(&side), Some("line 2"));
    }
  }

  #[test]
  fn the_next_track_drops_the_old_line_at_once() {
    let mut side = SystemSide::inactive();
    let mut app = singing_app();
    at(&mut app, 3.5);
    assert!(side.push_discord(&app, 1_000_000));
    let next = app.lyrics.lyrics.clone();
    app.player.current.as_mut().unwrap().title = Some("Song 2".into());
    at(&mut app, 0.0);
    let _ = app.load_lyrics();
    assert!(side.push_discord(&app, 1_001_000));
    assert_eq!(sent_line(&side), None);
    // Its lyrics arrive: a line alone, held back.
    app.lyrics.lyrics = next;
    assert!(!side.push_discord(&app, 1_001_000));
    at(&mut app, 5.0);
    assert!(side.push_discord(&app, 1_006_000));
    assert_eq!(sent_line(&side), Some("line 3"));
  }

  #[test]
  fn a_gap_gives_the_artist_back_once_the_window_reopens() {
    let mut side = SystemSide::inactive();
    let mut app = singing_app();
    app.lyrics.lyrics.as_mut().unwrap().lines[1].is_gap = true;
    at(&mut app, 0.0);
    assert!(side.push_discord(&app, 1_000_000));
    at(&mut app, 1.5);
    assert!(!side.push_discord(&app, 1_001_500), "held back");
    assert_eq!(sent_line(&side), Some("line 0"));
    app.playback.buffering = true;
    assert!(side.push_discord(&app, 1_005_000));
    assert_eq!(sent_line(&side), None);
    assert!(!side.push_discord(&app, 1_005_000));
  }

  #[test]
  fn a_clock_set_back_does_not_hold_the_lines() {
    let mut side = SystemSide::inactive();
    let mut app = singing_app();
    at(&mut app, 0.5);
    assert!(side.push_discord(&app, 1_000_000));
    at(&mut app, 1.5);
    assert!(side.push_discord(&app, 999_900));
    assert_eq!(sent_line(&side), Some("line 1"));
  }

  #[test]
  fn the_other_statuses_send_no_lyric_line() {
    let mut side = SystemSide::inactive();
    let mut app = singing_app();
    app.settings.discord_status = DiscordStatus::Artist;
    at(&mut app, 0.0);
    assert!(side.push_discord(&app, 1_000_000));
    for tick in 1..240_u32 {
      at(&mut app, f64::from(tick) * 0.25);
      assert!(
        !side.push_discord(&app, 1_000_000 + i64::from(tick) * 250),
        "{tick}"
      );
    }
    assert_eq!(sent_line(&side), None);
  }

  #[test]
  fn commands_are_deduplicated_before_becoming_messages() {
    let mut side = SystemSide::inactive();
    let app = app();
    let t0 = Instant::now();
    assert_eq!(side.messages_for(Command::Toggle, &app, t0).len(), 1);
    assert!(
      side
        .messages_for(
          Command::Toggle,
          &app,
          t0 + std::time::Duration::from_millis(100)
        )
        .is_empty()
    );
  }

  #[test]
  fn a_new_track_asks_for_its_cover_once() {
    let mut side = SystemSide::inactive();
    let mut app = app();
    app.player.current = Some(crate::user_data::Track {
      thumbnail: Some("https://img/a.jpg".into()),
      ..Default::default()
    });
    assert_eq!(
      side.follow_cover(&app),
      Some("https://img/a.jpg".to_string())
    );
    assert_eq!(side.follow_cover(&app), None);
    app.player.current = Some(crate::user_data::Track {
      thumbnail: Some("https://img/b.jpg".into()),
      ..Default::default()
    });
    assert_eq!(
      side.follow_cover(&app),
      Some("https://img/b.jpg".to_string())
    );
  }

  #[test]
  fn a_cover_for_another_track_is_ignored() {
    let mut side = SystemSide::inactive();
    side.cover.url = Some("https://img/new.jpg".into());
    let decoded = Decoded {
      width: 1,
      height: 1,
      rgba: vec![0, 0, 0, 255],
    };
    side.cover_loaded("https://img/old.jpg", &decoded);
    assert!(side.cover_file().is_none());
  }

  #[test]
  fn write_cover_alternates_files_and_writes_a_png() {
    let dir = crate::test_temp::TempDir::new("cover-test");
    let decoded = Decoded {
      width: 2,
      height: 2,
      rgba: vec![200; 16],
    };
    let first = write_cover(&dir, 0, &decoded).expect("write");
    let second = write_cover(&dir, 1, &decoded).expect("write");
    assert_ne!(first, second);
    let bytes = std::fs::read(&first).expect("read");
    assert_eq!(&bytes[..4], b"\x89PNG");
  }

  #[test]
  fn write_cover_rejects_a_buffer_of_the_wrong_size() {
    let dir = crate::test_temp::TempDir::new("cover-bad");
    let decoded = Decoded {
      width: 2,
      height: 2,
      rgba: vec![0; 3],
    };
    assert!(write_cover(&dir, 0, &decoded).is_err());
  }
}
