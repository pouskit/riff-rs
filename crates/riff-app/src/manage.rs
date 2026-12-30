//! Management screens: tools, imports, accounts, storage. The views are in `screens/manage.rs`.

use crate::account_worker::{AccountLikes, PageError, Verb, Visit};
use crate::app::{App, Effect, Message};
use crate::import_report::ImportReport;
use crate::library;
use crate::listen_log::{ImportFailure, ImportFrom, Imported};
use crate::past_listens::{Mostly, Past, library_of};
use crate::screens::Screen;
use crate::settings::{LegacyStorage, NativeSettings};
use crate::ui::{Modal, PlayerMessage, ReplyTag};
use crate::user_data::{Playlist, Track, UserData};
use crate::widgets::dialog::Dialog;
use crate::widgets::toast::ToastKind;
use crate::ytm_sync::{HISTORY_UNREAD, HISTORY_UNWRITTEN, songs};
use riff_core::import_files::{ExportSource, FilesRead, ImportError, Library, Played};
use riff_core::net::system_proxy::{self, SystemProxy};
use riff_core::services::lastfm::Scrobble;
use riff_core::services::tools::{Tool, ToolState};
use riff_core::util::{nested_over, now_millis, too_many_values};
use riff_taste::Source;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// The history of the Last.fm account: what a day brings is read with the week before, as a phone that was offline
/// sends its listens late.
const LASTFM_DAILY_MS: i64 = 86_400_000;
const LASTFM_OVERLAP_MS: i64 = 7 * 86_400_000;
const LASTFM_RETRY_MS: i64 = 3_600_000;
/// 200,000 listens.
const LASTFM_PAGES_MAX: u64 = 1_000;
const LASTFM_HIDDEN: &str = "Your Last.fm history is hidden. Log out and connect again.";
const LASTFM_ENDED: &str = "Your Last.fm session ended. Log out and connect again.";
const LASTFM_UNREACHABLE: &str = "Last.fm could not be read. Try again later.";
const LASTFM_CUT: &str = "Last.fm stopped answering. Click again to go on from where it stopped.";
/// Interval for reading the installation state.
pub const TOOLS_POLL: Duration = Duration::from_millis(500);
/// Where ffmpeg has no download (macOS).
pub const BREW_FFMPEG: &str = "brew install ffmpeg";
/// Interval for reading the Last.fm session during authorization.
pub const LASTFM_POLL: Duration = Duration::from_secs(3);
/// Display of a silent proxy: said once, seconds after the launch, it explains why nothing loads.
const PROXY_DOWN_DURATION: Duration = Duration::from_secs(8);
/// Session read attempts: 2 minutes.
const LASTFM_POLL_MAX: u32 = 40;
/// `onLastFmTimeUpdate`: scrobble thresholds.
const SCROBBLE_MIN: f64 = 25.0;
const SCROBBLE_MAX: f64 = 240.0;
const SCROBBLE_UNKNOWN: f64 = 180.0;
const NOW_PLAYING_AFTER: f64 = 1.0;
/// Maximum gap between two positions counted as continuous playback.
const MAX_TICK: f64 = 2.5;
/// Toast texts, translation dictionary keys.
const LASTFM_SECRET_NOT_SAVED: &str =
  "Last.fm API secret could not be saved securely; enter it again after restarting Riff.";
const LASTFM_SESSION_NOT_SAVED: &str =
  "Last.fm login could not be saved securely; reconnect after restarting Riff.";
const NEW_TARGET: &str = "__new__";
pub(crate) const FAVORITES_TARGET: &str = "__favorites__";

/// State read from `/api/tools-status`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolsStatus {
  pub ytdlp: bool,
  pub ffmpeg: bool,
  pub ffmpeg_optional: bool,
  /// `idle`, `downloading`, `done` or `error`.
  pub status: String,
  /// Outil en cours d'installation.
  pub tool: String,
  pub percent: u32,
  pub error: String,
  pub ffmpeg_error: String,
  /// The core answered at least once.
  pub read: bool,
  /// In the order of [`Tool::ALL`].
  pub states: [ToolState; 2],
}

impl ToolsStatus {
  /// Reads the core response.
  #[must_use]
  pub fn parse(value: &Value) -> Self {
    let text = |source: &Value, key: &str| {
      source
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
    };
    let progress = value.get("progress").cloned().unwrap_or(Value::Null);
    let installed = |key: &str| value.get(key).and_then(Value::as_bool).unwrap_or(false);
    let state = |tool: Tool, installed: bool| {
      value["states"][tool.name()]
        .as_str()
        .and_then(ToolState::from_name)
        .unwrap_or(if installed {
          ToolState::Installed
        } else {
          ToolState::Missing
        })
    };
    let (ytdlp, ffmpeg) = (installed("ytdlp"), installed("ffmpeg"));
    Self {
      read: true,
      states: [state(Tool::YtDlp, ytdlp), state(Tool::Ffmpeg, ffmpeg)],
      ytdlp,
      ffmpeg,
      ffmpeg_optional: value
        .get("ffmpegOptional")
        .and_then(Value::as_bool)
        .unwrap_or(false),
      status: text(&progress, "status"),
      tool: text(&progress, "tool"),
      percent: progress
        .get("percent")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(100) as u32,
      error: text(&progress, "error"),
      ffmpeg_error: text(&progress, "ffmpegError"),
    }
  }

  /// Everything needed is installed.
  #[must_use]
  pub const fn is_ready(&self) -> bool {
    self.ytdlp && (self.ffmpeg || self.ffmpeg_optional)
  }

  #[must_use]
  pub const fn installed(&self, tool: Tool) -> bool {
    match tool {
      Tool::YtDlp => self.ytdlp,
      Tool::Ffmpeg => self.ffmpeg,
    }
  }

  #[must_use]
  pub const fn state_of(&self, tool: Tool) -> ToolState {
    self.states[tool as usize]
  }

  /// Riff can download it here.
  #[must_use]
  pub fn downloadable(&self, tool: Tool) -> bool {
    tool != Tool::Ffmpeg || !self.ffmpeg_optional
  }

  /// No install is running any more.
  fn settled(&self) -> bool {
    matches!(self.status.as_str(), "done" | "error") || (self.status == "idle" && self.is_ready())
  }

  /// Error message to display.
  #[must_use]
  pub fn failure(&self) -> Option<&str> {
    [self.error.as_str(), self.ffmpeg_error.as_str()]
      .into_iter()
      .find(|text| !text.is_empty())
  }

  /// Progress of a tool, from 0 to 100.
  #[must_use]
  pub fn progress_of(&self, tool: &str, installed: bool) -> u32 {
    if installed {
      100
    } else if self.tool == tool {
      self.percent
    } else {
      0
    }
  }
}

/// State of the tools window.
#[derive(Debug, Clone, Default)]
pub struct ToolsUi {
  pub status: ToolsStatus,
  /// Installation is running: the state is read until it ends.
  pub installing: bool,
  /// Action waiting for tools.
  pub ask: Option<ToolsAsk>,
  /// Tools sent to the running installation.
  pub requested: Vec<Tool>,
  /// The window for a track that did not play opens once per session.
  pub asked_for_playback: bool,
}

/// What the tools are needed for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolsWhy {
  Download,
  Playback,
  Import,
}

/// An action that goes on once its tools are there.
#[derive(Debug, Clone)]
pub struct ToolsAsk {
  /// Needed tools; once the window shows, those that were missing.
  pub tools: Vec<Tool>,
  pub why: ToolsWhy,
  pub then: Box<Message>,
  /// Window replaced by the tools window.
  pub back: Option<Modal>,
  pub shown: bool,
  /// Why the track did not play, until the network is known to be there.
  pub failure: Option<String>,
}

/// Source d'un import de playlist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportKind {
  Spotify,
  Apple,
  Link,
  Yandex,
}

impl ImportKind {
  /// Core route.
  #[must_use]
  pub const fn route(self) -> &'static str {
    match self {
      Self::Spotify => "/api/spotify-import",
      Self::Apple => "/api/apple-import",
      Self::Link => "/api/playlist-import",
      Self::Yandex => "/api/yandex-import",
    }
  }

  /// Window title.
  #[must_use]
  pub const fn title(self) -> &'static str {
    match self {
      Self::Spotify => "Import from Spotify",
      Self::Apple => "Import from Apple Music",
      Self::Link => "Import from a link",
      Self::Yandex => "Import from Yandex Music",
    }
  }

  /// Export file format, for sources that have one.
  #[must_use]
  pub const fn export_source(self) -> Option<ExportSource> {
    match self {
      Self::Spotify => Some(ExportSource::Spotify),
      Self::Apple => Some(ExportSource::Apple),
      Self::Link | Self::Yandex => None,
    }
  }

  /// Hint for the `Export files` tab (sources that have one).
  #[must_use]
  pub const fn file_hint(self) -> &'static str {
    match self {
      Self::Spotify => {
        "Spotify → Account → Privacy → Download your data. When the archive arrives, pick Playlist1.json and YourLibrary.json here. No login needed."
      }
      Self::Apple => {
        "Go to privacy.apple.com > Request a copy of your data > Apple Music activity, unzip the archive, then pick the playlist/library files here. No login needed."
      }
      Self::Link | Self::Yandex => "",
    }
  }

  /// Field help text.
  #[must_use]
  pub const fn hint(self) -> &'static str {
    match self {
      Self::Spotify => "Spotify playlist link",
      Self::Apple => "Apple Music playlist or album link",
      Self::Link => "Deezer, SoundCloud, YouTube or YouTube Music link",
      Self::Yandex => "Yandex Music playlist or album link",
    }
  }
}

/// State of a long action.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Progress {
  #[default]
  Idle,
  Running,
  Done(String),
  Failed(String),
}

/// Tab of the import window: `Playlist link` or `Export files`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ImportMode {
  #[default]
  Link,
  File,
}

/// Import window.
#[derive(Debug, Clone, Default)]
pub struct ImportUi {
  pub url: String,
  /// `__new__`, `__favorites__` or playlist ID.
  pub target: String,
  pub progress: Progress,
  pub mode: ImportMode,
  /// Names of the chosen files.
  pub files: Vec<String>,
  /// Contents of the chosen files (`parsedSpotifyExport`, `parsedAppleExport`).
  pub export: Library,
  /// `Liked songs` and `Playlists` checkboxes.
  pub likes: bool,
  pub playlists: bool,
  /// Listens of the Spotify history files chosen, their first and last day.
  pub played: Arc<Vec<Played>>,
  pub days: (String, String),
  /// `Listening history` switch.
  pub history: bool,
  /// The files do not tell the device: asked before the import, nothing chosen in advance.
  pub asks_device: bool,
  pub mostly: Option<Mostly>,
  /// What the import of the likes and playlists added, said again with the listens.
  pub added: Option<String>,
}

impl ImportUi {
  /// The import button waits for the device question.
  #[must_use]
  pub fn unanswered(&self) -> bool {
    self.history && self.asks_device && self.mostly.is_none() && !self.played.is_empty()
  }
}

/// Compte Spotify.
#[derive(Debug, Clone, Default)]
pub struct SpotifyUi {
  pub connected: bool,
  pub progress: Progress,
  /// Address to register on the Spotify side, without the port.
  pub redirect: String,
}

/// Compte Last.fm.
#[derive(Debug, Clone, Default)]
pub struct LastfmUi {
  pub api_key: String,
  pub api_secret: String,
  pub progress: Progress,
  pub token: Option<String>,
  pub polls: u32,
  pub connected: bool,
  pub scrobble: ScrobbleState,
  /// The read of the history under way.
  pub read: Option<LastfmRead>,
  /// Of the last read asked for: an answer to another one is dropped.
  pub read_token: u64,
  /// A read by hand that Last.fm cut short, to go on from the page it had reached.
  pub cut: Option<LastfmRead>,
  /// What the last read asked for by hand gave.
  pub history: Progress,
  /// When a daily read last failed, in ms.
  pub failed_ms: i64,
}

/// A read of the history: a page at a time, nothing written before the last one.
#[derive(Debug, Clone, Default)]
pub struct LastfmRead {
  /// Seconds UTC, `to` fixed at the start so that the pages do not slide.
  pub from: i64,
  pub to: i64,
  pub page: u32,
  /// 0: not told yet.
  pub pages: u32,
  pub listens: Vec<Scrobble>,
  /// The daily one, which says nothing.
  pub silent: bool,
  /// Every page is here and the log is being written.
  pub importing: bool,
}

/// YouTube playback session.
#[derive(Debug, Clone, Default)]
pub struct YoutubeUi {
  pub progress: Progress,
  /// A sign-in window is open.
  pub signing_in: bool,
  /// A sign-in task has not reported yet, even if Log out closed its window: it may still be storing the session.
  pub sign_in_pending: bool,
  /// The liked songs are being read.
  pub syncing: bool,
  /// The session is being deleted: no sign-in meanwhile, it would use the same folder.
  pub forgetting: bool,
  /// Last message about a rating that did not reach YouTube, in ms.
  pub rating_toast_ms: i64,
  /// Status of the last sync, worked out when its answer arrives (never in `view`).
  pub line: String,
  pub line_failed: bool,
  /// Likes gone from YouTube that wait for "Remove N songs".
  pub pending: usize,
  /// The WebView2 Runtime is absent: "Get WebView2" is offered.
  pub webview_missing: bool,
  /// A Takeout file is being chosen or read.
  pub takeout_busy: bool,
  /// Songs of the Takeout file, until the user confirms.
  pub takeout: Option<Box<crate::ytm_sync::TakeoutSongs>>,
  /// What the question about a Takeout history says.
  pub takeout_body: String,
  /// What is under way for the home, see `ytm_daily`.
  pub reads: crate::ytm_daily::HomeReads,
}

impl YoutubeUi {
  /// No sign-in can start.
  #[must_use]
  pub const fn busy(&self) -> bool {
    self.signing_in || self.sign_in_pending || self.syncing || self.forgetting
  }

  pub fn set_line(&mut self, line: String, failed: bool) {
    self.line = line;
    self.line_failed = failed;
  }
}

/// Storage and advanced.
#[derive(Debug, Clone, Default)]
pub struct StorageUi {
  pub cache_bytes: Option<u64>,
  pub data_dir: String,
  pub download_dir: String,
  pub progress: Progress,
  pub proxy_input: String,
  pub proxy_test: Progress,
  /// Proxy in use, that of the PC or the one typed in Riff, as last read.
  pub system_proxy: Option<system_proxy::Notice>,
  /// Address typed in Riff and in use since the launch.
  pub proxy_at_launch: Option<String>,
  pub yt_dlp_auto_update: bool,
  /// The data folder changed: the app must be restarted.
  pub restart_needed: bool,
  /// A crash report existed at launch: About offers to open the latest one.
  pub crash_report: bool,
}

/// State of the management screens.
#[derive(Debug, Clone, Default)]
pub struct ManageUi {
  pub backups: crate::backups::BackupsUi,
  pub tools: ToolsUi,
  pub import: ImportUi,
  pub spotify: SpotifyUi,
  pub lastfm: LastfmUi,
  pub youtube: YoutubeUi,
  pub storage: StorageUi,
}

/// Core responses expected by these screens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManageReply {
  ToolsStatus,
  ToolsStarted,
  Import(ImportKind),
  SpotifyStatus,
  SpotifyLogout,
  SpotifyLibrary,
  LastfmToken,
  LastfmSession,
  LastfmSent,
  /// A page of the history, for the read of this token.
  LastfmHistory(u64),
  ProxyCheck,
  ProxyTest,
}

/// Result of an action outside the UI thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalInfo {
  pub cache_bytes: u64,
  pub data_dir: String,
  pub download_dir: String,
  pub yt_dlp_auto_update: bool,
  pub lastfm_connected: bool,
  pub lastfm_has_secret: bool,
}

/// Folder to change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderKind {
  /// Data folder: `move_data` copies the existing data.
  Data {
    move_data: bool,
  },
  Download,
}

/// Last.fm value the vault could not save.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LastfmVaultItem {
  ApiSecret,
  Session,
}

/// Messages for these screens.
#[derive(Debug, Clone)]
pub enum ManageMessage {
  InstallTools,
  CopyBrew,
  OpenToolsFolder,
  PollTools,
  // Imports.
  OpenImport(ImportKind),
  ImportUrl(String),
  ImportTarget(String),
  ImportStart(ImportKind),
  ImportMode(ImportMode),
  ImportFilesPick(ImportKind),
  /// Files read; `None` if the choice is cancelled.
  ImportFilesRead(Option<Box<FilesRead>>),
  ImportLikes(bool),
  ImportPlaylists(bool),
  ImportJsonPick,
  ImportJsonRead(Result<Option<String>, String>),
  ExportPlaylists,
  // Spotify.
  SpotifyClientId(String),
  SpotifyConnect,
  SpotifyStarted(Result<(String, String), String>),
  SpotifyLogout,
  SpotifyImportLibrary,
  // Last.fm.
  LastfmKey(String),
  LastfmSecret(String),
  LastfmConnect,
  LastfmPoll,
  LastfmLogout,
  LastfmToggle(bool),
  LastfmReadHistory,
  LastfmCancelRead,
  /// The vault rejected a Last.fm value.
  LastfmVaultFailed(LastfmVaultItem),
  // YouTube.
  /// "Sign in to YouTube": shows the risk first.
  YtmSignIn,
  /// Risk accepted: the sign-in window opens (Windows).
  YtmRiskAccepted,
  YtmSignInEnded(Result<(), PageError>),
  YtmSignOut,
  /// The session was deleted from the disk, or could not be.
  YtmForgotten(bool),
  YtmGetWebView2,
  YtmSyncNow,
  YtmLikesRead(Result<Box<AccountLikes>, PageError>),
  YtmRemovePending,
  YtmRated(String, Verb, Result<(), PageError>),
  /// Token of the request, songs of the row.
  YtmVisited(u64, Result<Box<Visit>, PageError>),
  /// The delay of an opening by itself is over.
  YtmDailyDue,
  YtmDaily(bool),
  /// The cookies of an earlier version were deleted.
  YtmFormerSession,
  TakeoutPick,
  /// `None`: no file chosen.
  TakeoutRead(Option<Result<Box<crate::ytm_sync::TakeoutSongs>, String>>),
  TakeoutApply,
  /// "Where did you mostly listen?" of a Takeout history, which confirms it.
  TakeoutListens(Mostly),
  /// "Listening history" switch and question of the Spotify files.
  ImportHistory(bool),
  ImportMostly(Mostly),
  // Stockage.
  /// A copy was made: the list is read again if it was shown.
  RefreshBackups,
  BackupsListed(Vec<riff_core::backup::Entry>),
  RestoreBackup(String),
  BackupRestored(Result<Box<crate::backups::Restored>, &'static str>),
  RefreshLocal,
  LocalLoaded(Box<LocalInfo>),
  ClearCache,
  ChangeFolder(FolderKind),
  ResetDownloadFolder,
  FolderChanged(FolderKind, Result<String, String>),
  OpenLogs,
  /// The previous session ended with this crash report.
  CrashReportFound(PathBuf),
  /// `None`: the most recent report.
  OpenCrashReport(Option<PathBuf>),
  CopyDiagnostics,
  ExportAccount,
  ExportedAccount(Result<String, String>),
  ImportAccount,
  AccountRead(Result<Option<Value>, String>),
  YtDlpAutoUpdate(bool),
  ProxyInput(String),
  ProxyAdd,
  ProxyRemove(String),
  ProxySelect(String),
  ProxyToggle(bool),
  ProxyTest,
}

pub(crate) fn tools_status_read() -> Effect {
  get(ManageReply::ToolsStatus, "/api/tools-status", Vec::new())
}

fn get(reply: ManageReply, path: &'static str, query: Vec<(String, String)>) -> Effect {
  Effect::CoreJson {
    tag: ReplyTag::Manage(reply),
    path,
    query,
    body: None,
    search: false,
  }
}

fn post(reply: ManageReply, path: &'static str, body: &Value) -> Effect {
  Effect::CoreJson {
    tag: ReplyTag::Manage(reply),
    path,
    query: Vec::new(),
    body: Some(body.to_string()),
    search: false,
  }
}

fn toast(text: &str) -> Effect {
  Effect::Toast(text.to_string(), ToastKind::Info)
}

/// What to say of a proxy that took no connection.
fn proxy_down_text(notice: Option<&system_proxy::Notice>) -> &'static str {
  if matches!(notice, Some(system_proxy::Notice::Unreadable)) {
    "Riff cannot read this proxy address"
  } else {
    "Your proxy does not answer. Riff stays offline until it does."
  }
}

fn failure_of(value: &Value, fallback: &str) -> String {
  value["error"]
    .as_str()
    .filter(|error| !error.is_empty())
    .unwrap_or(fallback)
    .to_string()
}

fn tracks_of(value: &Value) -> Vec<Track> {
  value
    .as_array()
    .map(|items| {
      items
        .iter()
        .filter_map(|item| serde_json::from_value(item.clone()).ok())
        .collect()
    })
    .unwrap_or_default()
}

/// Scrobble progress of the current track (`onLastFmTimeUpdate`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScrobbleState {
  pub key: String,
  pub started_at: u64,
  pub played: f64,
  pub last_position: f64,
  pub now_playing_sent: bool,
  pub scrobbled: bool,
}

/// What a position update requires.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScrobbleStep {
  pub now_playing: bool,
  pub scrobble: bool,
}

impl ScrobbleState {
  /// Advances with a playback position. `duration` at 0: unknown, 180 s assumed.
  pub fn tick(&mut self, key: &str, position: f64, duration: f64, now_secs: u64) -> ScrobbleStep {
    if self.key != key {
      *self = Self {
        key: key.to_string(),
        started_at: now_secs,
        last_position: position,
        ..Self::default()
      };
    }
    let mut step = ScrobbleStep::default();
    if !self.now_playing_sent && position > NOW_PLAYING_AFTER {
      self.now_playing_sent = true;
      step.now_playing = true;
    }
    let delta = position - self.last_position;
    self.last_position = position;
    if delta > 0.0 && delta < MAX_TICK {
      self.played += delta;
    }
    if self.scrobbled {
      // The track restarts: `onLastFmTrackStart`.
      if position < 3.0 && self.played > SCROBBLE_MIN {
        *self = Self {
          key: key.to_string(),
          started_at: now_secs,
          last_position: position,
          ..Self::default()
        };
      }
      return step;
    }
    let effective = if duration > 0.0 {
      duration
    } else {
      SCROBBLE_UNKNOWN
    };
    if effective < SCROBBLE_MIN {
      return step;
    }
    if self.played >= (effective * 0.5).clamp(SCROBBLE_MIN, SCROBBLE_MAX) {
      self.scrobbled = true;
      step.scrobble = true;
    }
    step
  }
}

/// Keys of an account file that hold a proxy, a path or a media location of the machine that
/// exported it. They are never exported (a proxy address may hold a password) nor applied: a crafted
/// file could route traffic through a proxy or point Riff at a network path. The unit test lists every key read that looks like one of them.
const ACCOUNT_LOCAL_KEYS: [&str; 6] = [
  "riff_proxy_list",
  "riff_proxy_enabled",
  "riff_proxy_active_id",
  "riff_bg_url",
  "riff_track_art",
  "riff_user_avatar",
];

/// Levels of arrays and objects accepted in an imported file. What Riff does not know is kept as is: written too
/// deep, the whole library could not be read again.
const MAX_IMPORT_LEVELS: usize = 32;
const TOO_NESTED: &str = "This file is nested too deep";
/// Largest playlists file read.
const MAX_PLAYLISTS_BYTES: u64 = 64 * 1024 * 1024;

/// Text of a playlists file chosen by the user.
///
/// # Errors
/// Read failed, not UTF-8, or file too large.
pub fn read_playlists_file(path: &std::path::Path) -> Result<String, String> {
  let bytes =
    crate::images::read_capped(path, MAX_PLAYLISTS_BYTES).map_err(|err| err.to_string())?;
  let mut text = String::from_utf8(bytes).map_err(|err| err.to_string())?;
  // Notepad and PowerShell can write a BOM, which `serde_json` refuses.
  if text.starts_with('\u{feff}') {
    text.drain(..'\u{feff}'.len_utf8());
  }
  if too_many_values(&text) {
    return Err("file over the size limit".to_string());
  }
  Ok(text)
}

/// Data of an account file without foreign covers or local files outside a local disk.
fn confined_account_data(data: UserData) -> Result<UserData, String> {
  let invalid = |err: serde_json::Error| format!("Failed to read account file: {err}");
  let mut value = serde_json::to_value(&data).map_err(invalid)?;
  if nested_over(&value, MAX_IMPORT_LEVELS) {
    return Err(TOO_NESTED.to_string());
  }
  crate::images::confine_media(&mut value, crate::images::imported_cover);
  crate::images::confine_tracks(&mut value);
  serde_json::from_value(value).map_err(invalid)
}

/// Playlists from a JSON file: `{ "playlists": [...] }`, or an array.
#[must_use]
pub fn playlists_from_json(raw: &str) -> Vec<Playlist> {
  let Ok(value) = serde_json::from_str::<Value>(raw) else {
    return Vec::new();
  };
  if nested_over(&value, MAX_IMPORT_LEVELS) {
    return Vec::new();
  }
  let items = value.get("playlists").cloned().unwrap_or(value);
  items
    .as_array()
    .map(|items| {
      items
        .iter()
        .filter_map(|item| {
          // The file is foreign: only covers on the CDNs or in Riff's own folders survive.
          let mut item = item.clone();
          crate::images::confine_media(&mut item, crate::images::imported_cover);
          crate::images::confine_tracks(&mut item);
          serde_json::from_value(item).ok()
        })
        .collect()
    })
    .unwrap_or_default()
}

/// Taille lisible.
#[must_use]
pub fn human_size(bytes: u64) -> String {
  const MB: f64 = 1024.0 * 1024.0;
  if bytes as f64 >= 1024.0 * MB {
    format!("{:.1} GB", bytes as f64 / (1024.0 * MB))
  } else {
    format!("{:.1} MB", bytes as f64 / MB)
  }
}

impl App {
  /// At launch: the state of the tools is read, nothing is asked. Local read, no network.
  pub(crate) fn startup_tools(&self) -> Vec<Effect> {
    let mut effects = vec![
      get(ManageReply::ToolsStatus, "/api/tools-status", Vec::new()),
      Effect::LoadLocalInfo,
    ];
    // Opened on the settings page: its list is read like when the page opens.
    if self.screen == Screen::Settings {
      effects.push(Effect::ListBackups);
    }
    effects
  }

  /// Local reads when the settings page opens. `spotify-status` may refresh a token: only here.
  pub(crate) fn settings_opened(&self) -> Vec<Effect> {
    vec![
      Effect::LoadLocalInfo,
      Effect::ListBackups,
      Effect::ListSettingsThemes,
      tools_status_read(),
      get(
        ManageReply::SpotifyStatus,
        "/api/spotify-status",
        Vec::new(),
      ),
    ]
  }

  /// `None`: the tools are there and the action goes on. Otherwise it waits: the state is read again, then the
  /// window opens or `then` is sent.
  pub(crate) fn require_tools(
    &mut self,
    tools: &[Tool],
    why: ToolsWhy,
    then: Message,
  ) -> Option<Vec<Effect>> {
    let status = &self.ui.manage.tools.status;
    if status.read && tools.iter().all(|tool| status.installed(*tool)) {
      return None;
    }
    let shown = self.ui.modal == Some(Modal::Tools);
    let former = self.ui.manage.tools.ask.take();
    self.ui.manage.tools.ask = Some(ToolsAsk {
      tools: tools.to_vec(),
      why,
      then: Box::new(then),
      back: former.and_then(|ask| ask.back),
      shown,
      failure: None,
    });
    Some(vec![tools_status_read()])
  }

  /// A track failed for no known reason and yt-dlp is not there: the network is checked before the window opens.
  /// `None`: the usual error message is shown.
  pub(crate) fn ask_yt_dlp_to_play(
    &mut self,
    failure: &str,
    start: Duration,
  ) -> Option<Vec<Effect>> {
    let tools = &self.ui.manage.tools;
    let online_track = self
      .player
      .current
      .as_ref()
      .is_some_and(|track| !track.is_local());
    if !online_track
      || !tools.status.read
      || tools.status.ytdlp
      || tools.asked_for_playback
      || tools.ask.is_some()
      || self.ui.modal.is_some()
      || self.ui.home.offline
      // The proxy is in the way: yt-dlp would meet it too.
      || system_proxy::is_trouble(failure)
    {
      return None;
    }
    self.ui.manage.tools.ask = Some(ToolsAsk {
      tools: vec![Tool::YtDlp],
      why: ToolsWhy::Playback,
      then: Box::new(Message::Player(PlayerMessage::ResolveRetry {
        token: self.player.token,
        start,
        crossfade: None,
      })),
      back: None,
      shown: false,
      failure: Some(failure.to_string()),
    });
    Some(vec![Effect::CheckNetwork])
  }

  pub(crate) fn tools_network_known(&mut self, online: bool) -> Vec<Effect> {
    let tools = &mut self.ui.manage.tools;
    let Some(failure) = tools.ask.as_mut().and_then(|ask| ask.failure.take()) else {
      return Vec::new();
    };
    if online {
      return vec![tools_status_read()];
    }
    tools.ask = None;
    vec![Effect::Toast(failure, ToastKind::Error)]
  }

  /// The window has a tool that "Install" has not asked for yet.
  pub(crate) fn tools_to_request(&self) -> bool {
    let tools = &self.ui.manage.tools;
    self
      .tools_wanted()
      .iter()
      .any(|tool| !tools.installing || !tools.requested.contains(tool))
  }

  /// Tools "Install" downloads: those of the window, or every missing one from the settings.
  fn tools_wanted(&self) -> Vec<Tool> {
    let tools = &self.ui.manage.tools;
    let asked = (self.ui.modal == Some(Modal::Tools))
      .then_some(tools.ask.as_ref())
      .flatten();
    asked
      .map_or(Tool::ALL.as_slice(), |ask| ask.tools.as_slice())
      .iter()
      .copied()
      .filter(|tool| !tools.status.installed(*tool) && tools.status.downloadable(*tool))
      .collect()
  }

  /// After a new state: opens the window, or closes it and sends the waiting action, once.
  fn tools_settled(&mut self) -> Vec<Effect> {
    let in_window = self.ui.modal == Some(Modal::Tools);
    let tools = &mut self.ui.manage.tools;
    let Some(ask) = &mut tools.ask else {
      return Vec::new();
    };
    if ask.failure.is_some() {
      return Vec::new();
    }
    if ask.shown && !in_window {
      // Another window took its place.
      tools.ask = None;
      return Vec::new();
    }
    let status = &tools.status;
    if ask.tools.iter().all(|tool| status.installed(*tool)) {
      let Some(ask) = tools.ask.take() else {
        return Vec::new();
      };
      let mut effects = if ask.shown {
        self.leave_tools_window(ask.back)
      } else {
        Vec::new()
      };
      effects.extend(self.dispatch(*ask.then));
      return effects;
    }
    if ask.shown {
      return Vec::new();
    }
    ask.shown = true;
    ask.tools.retain(|tool| !status.installed(*tool));
    ask.back = self.ui.modal.take();
    tools.asked_for_playback |= ask.why == ToolsWhy::Playback;
    self.open_modal(Modal::Tools)
  }

  pub(crate) fn leave_tools_window(&mut self, back: Option<Modal>) -> Vec<Effect> {
    match back {
      Some(modal) => self.open_modal(modal),
      None => {
        self.ui.modal = None;
        self.restore_focus_effects()
      }
    }
  }

  fn add_imported(
    &mut self,
    name: &str,
    cover: Option<&str>,
    tracks: Vec<Track>,
    target: &str,
  ) -> usize {
    let count = tracks.len();
    match target {
      FAVORITES_TARGET => {
        let platform = self.data.platform.clone();
        let mut known: std::collections::HashSet<String> = self
          .data
          .favorites
          .iter()
          .map(|track| track.canonical_id(&platform))
          .collect();
        // Like `some(isSameTrack)` in Riff, a duplicate within the batch counts too.
        let fresh: Vec<Track> = tracks
          .into_iter()
          .filter(|track| known.insert(track.canonical_id(&platform)))
          .map(|track| Track {
            like_source: None,
            ..track
          })
          .collect();
        // A liked track is no longer blocked.
        for track in &fresh {
          self.data.unblock_track(track);
        }
        self.data.favorites.extend(fresh);
      }
      NEW_TARGET | "" => {
        let unique = self.next_unique();
        let id = self
          .data
          .create_playlist(name, tracks, self.clock.ms(), unique);
        if let Some(cover) = cover.filter(|cover| !cover.is_empty())
          && id.is_some()
          && let Some(playlist) = self
            .data
            .playlists
            .iter_mut()
            .find(|playlist| playlist.id == id)
        {
          playlist.cover = Some(cover.to_string());
        }
      }
      id => {
        let platform = self.data.platform.clone();
        if let Some(playlist) = self
          .data
          .playlists
          .iter_mut()
          .find(|playlist| playlist.id.as_deref() == Some(id) && playlist.rules.is_none())
        {
          let known: Vec<String> = playlist
            .tracks
            .iter()
            .map(|track| track.canonical_id(&platform))
            .collect();
          playlist.tracks.extend(
            tracks
              .into_iter()
              .filter(|track| !known.contains(&track.canonical_id(&platform))),
          );
        }
      }
    }
    count
  }

  /// A history file went into the archive: the log in memory, the history and the statistics follow.
  pub(crate) fn past_imported(
    &mut self,
    from: ImportFrom,
    done: Result<Box<Imported>, ImportFailure>,
  ) -> Vec<Effect> {
    // Read by Riff, not asked by the listener: nothing is said.
    if from == ImportFrom::Youtube {
      return self.ytm_history_imported(done);
    }
    let mut imported = match done {
      Ok(imported) if !imported.cancel.is_set() => imported,
      done => {
        let cancelled = !matches!(done, Err(ImportFailure::Unwritable));
        self.past_refused(from, cancelled);
        return Vec::new();
      }
    };
    let mut effects = self.listens_imported(&mut imported);
    if from == ImportFrom::Lastfm {
      effects.extend(self.lastfm_imported(&imported));
      return effects;
    }
    self.taste_replaced();
    if !imported.tracks.is_empty() {
      self
        .data
        .import_history(&imported.tracks, &imported.listened);
      let platform = self.data.platform.clone();
      self
        .stats
        .import_listens(&imported.tracks, &imported.listened, &platform);
      effects.push(self.data_changed());
      effects.push(self.stats_write());
    }
    let listens = songs(
      &self.i18n,
      imported.count,
      "Imported 1 listen.",
      "Imported {count} listens.",
    );
    effects.push(Effect::Toast(listens.clone(), ToastKind::Success));
    if from == ImportFrom::Takeout {
      let youtube = &mut self.ui.manage.youtube;
      youtube.takeout_busy = false;
      youtube.progress = Progress::Done(listens);
    } else {
      let import = &mut self.ui.manage.import;
      // Opened again meanwhile: that window has its own state.
      if import.progress == Progress::Running {
        import.progress = Progress::Done(match import.added.take() {
          Some(added) => format!("{added}. {listens}"),
          None => listens,
        });
      }
    }
    effects
  }

  /// Nothing was written, or the log was cleared meanwhile.
  fn past_refused(&mut self, from: ImportFrom, cancelled: bool) {
    let failed = || Progress::Failed(self.i18n.t(HISTORY_UNWRITTEN));
    let progress = if cancelled { Progress::Idle } else { failed() };
    match from {
      ImportFrom::Takeout => {
        let youtube = &mut self.ui.manage.youtube;
        youtube.takeout_busy = false;
        youtube.progress = progress;
      }
      ImportFrom::Spotify => {
        let import = &mut self.ui.manage.import;
        if import.progress == Progress::Running {
          import.progress = progress;
        }
      }
      ImportFrom::Lastfm => {
        let lastfm = &mut self.ui.manage.lastfm;
        // A cancelled one was dropped by who cancelled it: the read there now is another.
        if !cancelled && let Some(read) = lastfm.read.take_if(|read| read.importing) {
          if read.silent {
            lastfm.failed_ms = self.clock.ms();
          } else {
            lastfm.history = progress;
          }
        }
      }
      // Answered before, by `ytm_history_imported`.
      ImportFrom::Youtube => {}
    }
  }

  /// `handleSpotifyFileImport` et `handleAppleImportAction` (file mode). No matching
  /// by search: a track without an ID is searched on playback.
  fn import_exported_files(&mut self, kind: ImportKind) -> Vec<Effect> {
    let import = &self.ui.manage.import;
    if import.progress == Progress::Running || import.unanswered() {
      return Vec::new();
    }
    let history = kind == ImportKind::Spotify && import.history && !import.played.is_empty();
    if history && self.journal.read_log().is_none() {
      let message = self.i18n.t(HISTORY_UNREAD);
      self.ui.manage.import.progress = Progress::Failed(message);
      return Vec::new();
    }
    let export = &import.export;
    let (likes, playlists, missing) = if kind == ImportKind::Apple {
      let (has_likes, has_playlists) = (!export.likes.is_empty(), !export.playlists.is_empty());
      if has_likes && has_playlists {
        (
          import.likes,
          import.playlists,
          "No tracks selected or found to import",
        )
      } else {
        (
          has_likes,
          has_playlists,
          "No tracks selected or found to import",
        )
      }
    } else if !import.likes && !import.playlists && !history {
      let message = self.i18n.t("Select at least Liked songs or Playlists");
      self.ui.manage.import.progress = Progress::Failed(message);
      return Vec::new();
    } else {
      (
        import.likes,
        import.playlists,
        "No tracks found in the selected files",
      )
    };
    let tracks = export.track_count(likes, playlists);
    if tracks == 0 && !history {
      let message = self.i18n.t(missing);
      self.ui.manage.import.progress = Progress::Failed(message);
      return Vec::new();
    }
    let value = export.to_value(likes, playlists);
    let mut effects = vec![self.backup_before_import()];
    let message = (tracks > 0).then(|| {
      let (liked, lists) = self.apply_library(&value);
      format!(
        "{liked} {}, {lists} {}",
        self.i18n.t("liked tracks"),
        self.i18n.t("playlists")
      )
    });
    if message.is_some() {
      effects.push(self.data_changed());
    }
    let import = &mut self.ui.manage.import;
    let played = std::mem::take(&mut import.played);
    let mostly = import.mostly.unwrap_or(Mostly::Both);
    import.export = Library::default();
    import.files.clear();
    if history {
      import.added = message;
      import.progress = Progress::Running;
      // After the likes: a title just added is found by the listens.
      let past = Past::Spotify {
        played,
        mostly,
        library: library_of(&self.data),
      };
      effects.extend(self.import_past(ImportFrom::Spotify, past));
    } else if let Some(message) = message {
      import.progress = Progress::Done(message);
    }
    effects
  }

  /// Told once, at the launch after a crash. A dialog already open is left in place.
  fn crash_notice(&mut self, report: PathBuf) -> Vec<Effect> {
    if self.dialog.is_some() {
      return Vec::new();
    }
    let dialog = Dialog {
      title: self.i18n.t("Riff closed unexpectedly last time"),
      body: self
        .i18n
        .t("The crash report stays on this PC. Nothing is sent."),
      cancel: self.i18n.t("Close"),
      confirm: Some(self.i18n.t("Open report")),
    };
    let open = Message::Manage(ManageMessage::OpenCrashReport(Some(report)));
    self.update(Message::OpenDialog(dialog, Some(Box::new(open))))
  }

  /// `apple-file-summary`: what the chosen files contain.
  #[must_use]
  pub fn export_summary(&self) -> Option<String> {
    let import = &self.ui.manage.import;
    if import.files.is_empty() {
      return None;
    }
    let t = |key: &str| self.i18n.t(key);
    let (likes, lists) = (import.export.likes.len(), import.export.playlists.len());
    Some(match (likes > 0, lists > 0) {
      (true, true) => format!(
        "{} {likes} {} {} {lists} {}",
        t("Found"),
        t("liked songs"),
        t("and"),
        t("playlists")
      ),
      (false, true) => format!(
        "{} {lists} {} ({} {})",
        t("Found"),
        t("playlists"),
        import.export.track_count(false, true),
        t("tracks")
      ),
      (true, false) => format!("{} {likes} {}", t("Found"), t("liked tracks")),
      (false, false) => t("No tracks found in selected files"),
    })
  }

  fn apply_library(&mut self, value: &Value) -> (usize, usize) {
    let likes = tracks_of(&value["likes"]);
    let liked = likes.len();
    self.add_imported("", None, likes, FAVORITES_TARGET);
    let mut lists = 0;
    for playlist in value["playlists"].as_array().into_iter().flatten() {
      let tracks = tracks_of(&playlist["tracks"]);
      if tracks.is_empty() {
        continue;
      }
      let name = playlist["name"].as_str().unwrap_or("Playlist");
      self.add_imported(name, playlist["cover"].as_str(), tracks, NEW_TARGET);
      lists += 1;
    }
    (liked, lists)
  }

  fn lastfm_payload(&self) -> Value {
    json!({})
  }

  fn lastfm_track_payload(&self, track: &Track, timestamp: Option<u64>, duration: f64) -> Value {
    let mut payload = self.lastfm_payload();
    payload["artist"] = json!(track.artist.as_deref().unwrap_or(""));
    payload["track"] = json!(track.title.as_deref().unwrap_or(""));
    payload["album"] = json!(track.album.as_deref().unwrap_or(""));
    payload["duration"] = json!(duration);
    if let Some(timestamp) = timestamp {
      payload["timestamp"] = json!(timestamp);
    }
    payload
  }

  /// Scrobble: called on each playback position.
  pub(crate) fn lastfm_tick(&mut self, position: f64, duration: f64) -> Vec<Effect> {
    if !self.settings.lastfm_enabled || !self.ui.manage.lastfm.connected {
      return Vec::new();
    }
    let Some(track) = self.player.current.clone() else {
      return Vec::new();
    };
    // A blocked track played in another's jam is not scrobbled.
    if self.jam.is_some() && self.data.is_blocked(&track) {
      return Vec::new();
    }
    if track.title.as_deref().is_none_or(str::is_empty)
      || track.artist.as_deref().is_none_or(str::is_empty)
    {
      return Vec::new();
    }
    let key = track.canonical_id(&self.data.platform);
    let step =
      self
        .ui
        .manage
        .lastfm
        .scrobble
        .tick(&key, position, duration, self.clock.ms() as u64 / 1000);
    let mut effects = Vec::new();
    if step.now_playing {
      effects.push(post(
        ManageReply::LastfmSent,
        "/api/lastfm/now-playing",
        &self.lastfm_track_payload(&track, None, duration),
      ));
    }
    if step.scrobble {
      let started = self.ui.manage.lastfm.scrobble.started_at;
      effects.push(post(
        ManageReply::LastfmSent,
        "/api/lastfm/scrobble",
        &self.lastfm_track_payload(&track, Some(started), duration),
      ));
    }
    effects
  }

  /// End of a connection announced by the core.
  pub(crate) fn login_event(&mut self, event: &riff_core::events::CoreEvent) -> Vec<Effect> {
    match event {
      riff_core::events::CoreEvent::SpotifyLogin { connected, error } => {
        let spotify = &mut self.ui.manage.spotify;
        spotify.connected = *connected;
        spotify.progress = if error.is_empty() {
          Progress::Idle
        } else {
          Progress::Failed(error.clone())
        };
      }
      riff_core::events::CoreEvent::AppState(_) | riff_core::events::CoreEvent::Neighbours(_) => {}
    }
    Vec::new()
  }

  /// Replaces the data and settings with those of an account file. Returns the import report.
  fn apply_account(&mut self, value: &Value) -> Result<ImportReport, String> {
    let store = value.get("localStorage").unwrap_or(value);
    let entries: serde_json::Map<String, Value> = store
      .as_object()
      .ok_or("Failed to read account file")?
      .iter()
      .filter(|(key, _)| !ACCOUNT_LOCAL_KEYS.contains(&key.as_str()))
      .map(|(key, value)| (key.clone(), value.clone()))
      .collect();
    let storage = LegacyStorage::from_entries(&entries);
    let data = confined_account_data(UserData::imported_from(&storage, now_millis() as i64))?;
    let keep_window = self.settings.screen;
    // The session belongs to this PC, not to the file.
    let keep_ytm = (self.settings.ytm_account, self.settings.ytm_daily);
    // What was read of the account: a second first read would note its history twice.
    let keep_home = std::mem::take(&mut self.data.ytm_sync.home);
    self.settings = NativeSettings::imported_from(&storage);
    self.settings.screen = keep_window;
    (self.settings.ytm_account, self.settings.ytm_daily) = keep_ytm;
    crate::motion::apply_settings(self.settings.reduce_motion, self.settings.perf_mode);
    // The file does not carry them.
    let keep_sounds = std::mem::take(&mut self.data.track_sounds);
    let keep_chosen = std::mem::take(&mut self.data.chosen_videos);
    let keep_folders = std::mem::take(&mut self.data.local_folders);
    let keep_sidebar = std::mem::take(&mut self.data.sidebar_folders);
    let keep_offline = std::mem::take(&mut self.data.offline_lists);
    self.data = data;
    self.data.ytm_sync.home = keep_home;
    self.data.offline_lists = keep_offline;
    self.data.track_sounds = keep_sounds;
    self.data.chosen_videos = keep_chosen;
    self.data.local_folders = keep_folders;
    self.data.sidebar_folders = keep_sidebar;
    self.data.tidy_folders();
    self.data_replaced();
    // An account brings no token: what `storage` holds is written nowhere.
    let mut report = ImportReport::new(&storage);
    report.mark_secrets_to_reenter();
    Ok(report)
  }

  /// The player, the theme and the lists follow data that was replaced as a whole.
  pub(crate) fn data_replaced(&mut self) {
    self.drop_undo();
    self.drop_pending_mixes();
    self.set_player_shuffle(self.data.shuffle);
    self.player.scope = None;
    self.player.repeat = self.data.repeat;
    self.player.crossfade = self.data.crossfade;
    self.refresh_theme();
    // Its smart playlists came without tracks. The change saved next settles those kept offline.
    let _ = self.refresh_rule_lists();
    self.refresh_orders();
  }

  /// Account file: `app`, `version`, `exportedAt`, `localStorage`, like Riff. No token.
  #[must_use]
  pub fn account_payload(&self) -> Value {
    // `legacy` first: a known key wins.
    let mut entries = self.settings.legacy.clone();
    entries.extend(self.data.to_legacy_entries());
    entries.extend(self.settings.to_legacy_entries());
    entries.retain(|key, _| !ACCOUNT_LOCAL_KEYS.contains(&key.as_str()));
    json!({ "app": "Riff", "version": "1.0", "exportedAt": self.clock.ms(), "localStorage": entries })
  }

  /// The proxy the settings ask for is not the one in use: a restart applies it.
  #[must_use]
  pub(crate) fn proxy_pending(&self) -> bool {
    self.settings.proxy_wanted() != self.ui.manage.storage.proxy_at_launch.as_deref()
  }

  /// A first import started over keeps the imported proxy until a restart, which is said. The one in use is checked.
  pub(crate) fn startup_proxy(&self) -> Vec<Effect> {
    let mut effects = Vec::new();
    if self.proxy_pending() {
      effects.push(toast("Restart Riff to apply"));
    }
    if self.ui.manage.storage.proxy_at_launch.is_some() {
      effects.push(post(
        ManageReply::ProxyCheck,
        "/api/proxy-check",
        &json!({}),
      ));
    }
    effects
  }

  fn save(&self) -> Effect {
    Effect::SaveSettings(Box::new(self.settings.clone()))
  }

  /// Messages of the management screens.
  pub fn update_manage(&mut self, message: ManageMessage) -> Vec<Effect> {
    match message {
      ManageMessage::InstallTools => {
        let wanted = self.tools_wanted();
        let names: Vec<&str> = wanted.iter().map(|tool| tool.name()).collect();
        let tools = &mut self.ui.manage.tools;
        tools.installing = true;
        tools.requested.extend(wanted);
        tools.status.error.clear();
        tools.status.ffmpeg_error.clear();
        vec![get(
          ManageReply::ToolsStarted,
          "/api/tools-install",
          vec![("tools".to_string(), names.join(","))],
        )]
      }
      ManageMessage::CopyBrew => vec![Effect::CopyText(BREW_FFMPEG.to_string())],
      ManageMessage::OpenToolsFolder => vec![Effect::OpenToolsFolder],
      ManageMessage::PollTools => vec![tools_status_read()],
      ManageMessage::OpenImport(kind) => {
        self.ui.manage.import = ImportUi {
          target: NEW_TARGET.to_string(),
          likes: true,
          playlists: true,
          history: true,
          ..ImportUi::default()
        };
        self.open_modal(Modal::Import(kind))
      }
      ManageMessage::ImportMode(mode) => {
        self.ui.manage.import.mode = mode;
        Vec::new()
      }
      ManageMessage::ImportLikes(checked) => {
        self.ui.manage.import.likes = checked;
        Vec::new()
      }
      ManageMessage::ImportPlaylists(checked) => {
        self.ui.manage.import.playlists = checked;
        Vec::new()
      }
      ManageMessage::ImportFilesPick(kind) => kind
        .export_source()
        .map(Effect::PickExportFiles)
        .into_iter()
        .collect(),
      ManageMessage::ImportFilesRead(None) => Vec::new(),
      ManageMessage::ImportFilesRead(Some(read)) => {
        let FilesRead {
          names,
          library,
          errors,
          played,
        } = *read;
        let day = |ms: i64| {
          let at = self.clock.moment_at(ms);
          library::local_day(at.ms, i64::from(at.offset_minutes))
        };
        let starts = || played.iter().map(|listen| listen.end_ms);
        let days = (
          starts().min().map(day).unwrap_or_default(),
          starts().max().map(day).unwrap_or_default(),
        );
        let import = &mut self.ui.manage.import;
        import.files = names;
        import.export = library;
        import.days = days;
        import.asks_device = !played.iter().any(|listen| listen.full);
        import.mostly = None;
        import.played = Arc::new(played);
        // Riff ticks both boxes on each Apple file choice, not Spotify.
        if matches!(self.ui.modal, Some(Modal::Import(ImportKind::Apple))) {
          import.likes = true;
          import.playlists = true;
        }
        let refused = |wanted: ImportError| errors.iter().any(|(_, error)| *error == wanted);
        import.progress = if refused(ImportError::TooLarge) {
          Progress::Failed(self.i18n.t("File too large (20 MB max)"))
        } else if refused(ImportError::TooManyListens) {
          Progress::Failed(self.i18n.t("Too many listens (1,000,000 at most)"))
        } else {
          Progress::Idle
        };
        Vec::new()
      }
      ManageMessage::ImportUrl(url) => {
        self.ui.manage.import.url = url;
        Vec::new()
      }
      ManageMessage::ImportTarget(target) => {
        self.ui.manage.import.target = target;
        Vec::new()
      }
      ManageMessage::ImportStart(kind)
        if kind.export_source().is_some() && self.ui.manage.import.mode == ImportMode::File =>
      {
        self.import_exported_files(kind)
      }
      ManageMessage::ImportStart(kind) => {
        let url = self.ui.manage.import.url.trim().to_string();
        if url.is_empty() || self.ui.manage.import.progress == Progress::Running {
          return Vec::new();
        }
        if kind == ImportKind::Link
          && riff_core::services::playlist::link_needs_yt_dlp(&url)
          && let Some(effects) = self.require_tools(
            &[Tool::YtDlp],
            ToolsWhy::Import,
            Message::Manage(ManageMessage::ImportStart(kind)),
          )
        {
          return effects;
        }
        self.ui.manage.import.progress = Progress::Running;
        vec![get(
          ManageReply::Import(kind),
          kind.route(),
          vec![("url".to_string(), url)],
        )]
      }
      ManageMessage::ImportJsonPick => vec![Effect::PickPlaylistsJson],
      ManageMessage::ImportJsonRead(Ok(None)) => Vec::new(),
      ManageMessage::ImportJsonRead(Ok(Some(raw))) => {
        let playlists = playlists_from_json(&raw);
        if playlists.is_empty() {
          return vec![Effect::Toast(
            "No playlists found in this file".to_string(),
            ToastKind::Error,
          )];
        }
        let before = self.backup_before_import();
        for playlist in &playlists {
          let name = playlist.name.as_deref().unwrap_or("Playlist");
          self.add_imported(
            name,
            playlist.cover.as_deref(),
            playlist.tracks.clone(),
            NEW_TARGET,
          );
        }
        vec![before, self.data_changed(), toast("Playlists imported")]
      }
      ManageMessage::ImportJsonRead(Err(error)) => vec![Effect::Toast(error, ToastKind::Error)],
      ManageMessage::ExportPlaylists => {
        // The tracks of the moment: a smart playlist leaves as an ordinary one.
        let lists: Vec<Playlist> = self
          .data
          .playlists
          .iter()
          .cloned()
          .map(|playlist| Playlist {
            rules: None,
            ..playlist
          })
          .collect();
        let payload = json!({ "playlists": lists, "defaultName": "riff-playlists.json" });
        let (name, content) = riff_core::local_media::playlists_export(&payload);
        vec![Effect::ExportPlaylist { name, content }]
      }
      ManageMessage::SpotifyClientId(id) => {
        self.settings.spotify_client_id = id;
        vec![self.save()]
      }
      ManageMessage::SpotifyConnect => {
        let id = self.settings.spotify_client_id.trim().to_string();
        self.ui.manage.spotify.progress = Progress::Running;
        vec![Effect::SpotifyLogin(id)]
      }
      ManageMessage::SpotifyStarted(Ok((url, redirect))) => {
        self.ui.manage.spotify.redirect = redirect;
        vec![Effect::OpenUrl(url)]
      }
      ManageMessage::SpotifyStarted(Err(error)) => {
        self.ui.manage.spotify.progress = Progress::Failed(error);
        Vec::new()
      }
      ManageMessage::SpotifyLogout => vec![get(
        ManageReply::SpotifyLogout,
        "/api/spotify-logout",
        Vec::new(),
      )],
      ManageMessage::SpotifyImportLibrary => {
        self.ui.manage.spotify.progress = Progress::Running;
        vec![get(
          ManageReply::SpotifyLibrary,
          "/api/spotify-library",
          vec![
            ("likes".to_string(), "1".to_string()),
            ("playlists".to_string(), "1".to_string()),
          ],
        )]
      }
      ManageMessage::LastfmKey(key) => {
        self.ui.manage.lastfm.api_key = key;
        Vec::new()
      }
      ManageMessage::LastfmSecret(secret) => {
        self.ui.manage.lastfm.api_secret = secret;
        Vec::new()
      }
      ManageMessage::LastfmConnect => {
        let lastfm = &mut self.ui.manage.lastfm;
        lastfm.progress = Progress::Running;
        lastfm.polls = 0;
        lastfm.token = None;
        let mut effects = Vec::new();
        if !lastfm.api_key.trim().is_empty() || !lastfm.api_secret.trim().is_empty() {
          effects.push(Effect::SaveLastfmKeys {
            key: lastfm.api_key.trim().to_string(),
            secret: std::mem::take(&mut lastfm.api_secret).trim().to_string(),
          });
        }
        effects.push(post(
          ManageReply::LastfmToken,
          "/api/lastfm/token",
          &json!({}),
        ));
        effects
      }
      ManageMessage::LastfmPoll => {
        let Some(token) = self.ui.manage.lastfm.token.clone() else {
          return Vec::new();
        };
        self.ui.manage.lastfm.polls += 1;
        if self.ui.manage.lastfm.polls > LASTFM_POLL_MAX {
          self.ui.manage.lastfm.token = None;
          self.ui.manage.lastfm.progress =
            Progress::Failed("Last.fm authorization timed out".to_string());
          return Vec::new();
        }
        vec![post(
          ManageReply::LastfmSession,
          "/api/lastfm/session",
          &json!({ "token": token }),
        )]
      }
      ManageMessage::LastfmLogout => {
        self.ui.manage.lastfm.connected = false;
        self.ui.manage.lastfm.token = None;
        self.ui.manage.lastfm.progress = Progress::Idle;
        self.settings.lastfm_user.clear();
        let mut effects = vec![Effect::SaveLastfmSession(None), self.save()];
        effects.extend(self.lastfm_history_reset());
        effects.extend(self.forget_listens(Source::Lastfm));
        effects
      }
      ManageMessage::LastfmReadHistory => self.lastfm_read_history(),
      ManageMessage::LastfmCancelRead => {
        self.lastfm_stop_reading();
        Vec::new()
      }
      ManageMessage::LastfmToggle(enabled) => {
        self.settings.lastfm_enabled = enabled;
        vec![self.save()]
      }
      ManageMessage::LastfmVaultFailed(item) => vec![Effect::Toast(
        self.i18n.t(match item {
          LastfmVaultItem::ApiSecret => LASTFM_SECRET_NOT_SAVED,
          LastfmVaultItem::Session => LASTFM_SESSION_NOT_SAVED,
        }),
        ToastKind::Error,
      )],
      ManageMessage::YtmSignIn => self.ytm_ask_sign_in(),
      ManageMessage::YtmRiskAccepted => self.ytm_risk_accepted(),
      ManageMessage::YtmSignInEnded(result) => self.ytm_sign_in_ended(result),
      ManageMessage::YtmSignOut => self.ytm_sign_out(),
      ManageMessage::YtmForgotten(deleted) => self.ytm_forgotten(deleted),
      ManageMessage::YtmGetWebView2 => vec![Effect::OpenBrowser(
        crate::ytm_sync::WEBVIEW2_URL.to_string(),
      )],
      ManageMessage::YtmSyncNow => self.start_ytm_sync(),
      ManageMessage::YtmLikesRead(result) => self.ytm_likes_read(result.map(|likes| *likes)),
      ManageMessage::YtmRemovePending => self.ytm_remove_pending(),
      ManageMessage::YtmRated(video, verb, result) => self.ytm_rated(&video, verb, result),
      ManageMessage::YtmVisited(serial, result) => {
        self.ytm_visited(serial, result.map(|visit| *visit))
      }
      ManageMessage::YtmDailyDue => self.ytm_daily_due(),
      ManageMessage::YtmDaily(on) => self.ytm_set_daily(on),
      ManageMessage::YtmFormerSession => vec![Effect::Toast(
        self.i18n.t(crate::ytm_sync::FORMER_SESSION),
        ToastKind::Info,
      )],
      ManageMessage::TakeoutPick => self.takeout_pick(),
      ManageMessage::TakeoutRead(result) => {
        self.takeout_read(result.map(|read| read.map(|songs| *songs)))
      }
      ManageMessage::TakeoutApply => self.takeout_apply(Mostly::Both),
      ManageMessage::TakeoutListens(mostly) => {
        self.ui.modal = None;
        let mut effects = self.restore_focus_effects();
        effects.extend(self.takeout_apply(mostly));
        effects
      }
      ManageMessage::ImportHistory(checked) => {
        self.ui.manage.import.history = checked;
        Vec::new()
      }
      ManageMessage::ImportMostly(mostly) => {
        self.ui.manage.import.mostly = Some(mostly);
        Vec::new()
      }
      ManageMessage::RefreshBackups => self
        .ui
        .manage
        .backups
        .list
        .is_some()
        .then_some(Effect::ListBackups)
        .into_iter()
        .collect(),
      ManageMessage::BackupsListed(list) => {
        self.ui.manage.backups.list = Some(list);
        Vec::new()
      }
      ManageMessage::RestoreBackup(name) => self.restore_backup(name),
      ManageMessage::BackupRestored(result) => self.backup_restored(result),
      ManageMessage::RefreshLocal => vec![Effect::LoadLocalInfo],
      ManageMessage::LocalLoaded(info) => {
        let storage = &mut self.ui.manage.storage;
        storage.cache_bytes = Some(info.cache_bytes);
        storage.data_dir = info.data_dir;
        storage.download_dir = info.download_dir;
        storage.yt_dlp_auto_update = info.yt_dlp_auto_update;
        self.ytm_refresh_line();
        self.ui.manage.lastfm.connected = info.lastfm_connected;
        self.lastfm_daily()
      }
      ManageMessage::ClearCache => vec![Effect::ClearCache(self.offline_kept())],
      ManageMessage::ChangeFolder(kind) => vec![Effect::PickDataFolder(kind)],
      ManageMessage::ResetDownloadFolder => vec![Effect::ResetDownloadFolder],
      ManageMessage::FolderChanged(kind, result) => {
        let chosen = matches!(&result, Ok(path) if !path.is_empty());
        match result {
          Ok(path) if path.is_empty() => {}
          Ok(path) => {
            self.ui.manage.storage.progress = Progress::Idle;
            match kind {
              FolderKind::Data { .. } => {
                self.ui.manage.storage.data_dir = path;
                self.ui.manage.storage.restart_needed = true;
              }
              FolderKind::Download => self.ui.manage.storage.download_dir = path,
            }
          }
          Err(error) => self.ui.manage.storage.progress = Progress::Failed(error),
        }
        match kind {
          FolderKind::Download => self.download_folder_answered(chosen),
          FolderKind::Data { .. } => Vec::new(),
        }
      }
      ManageMessage::OpenLogs => vec![Effect::OpenLogs],
      ManageMessage::CrashReportFound(report) => self.crash_notice(report),
      ManageMessage::OpenCrashReport(report) => vec![Effect::OpenCrashReport(report)],
      ManageMessage::CopyDiagnostics => vec![Effect::CopyDiagnostics, toast("Diagnostics copied")],
      ManageMessage::ExportAccount => vec![Effect::ExportAccount(Box::new(self.account_payload()))],
      ManageMessage::ExportedAccount(Ok(path)) => {
        if path.is_empty() {
          return Vec::new();
        }
        vec![toast("Account exported successfully")]
      }
      ManageMessage::ExportedAccount(Err(error)) => vec![Effect::Toast(error, ToastKind::Error)],
      // An imported account replaces the data and the player: impossible during a jam.
      ManageMessage::ImportAccount => self
        .jam_unavailable()
        .unwrap_or_else(|| vec![Effect::PickAccount]),
      ManageMessage::AccountRead(Ok(None)) => Vec::new(),
      ManageMessage::AccountRead(Ok(Some(_))) if self.jam.is_some() => {
        self.jam_unavailable().unwrap_or_default()
      }
      ManageMessage::AccountRead(Ok(Some(value))) => {
        let before = self.backup_before_import();
        match self.apply_account(&value) {
          Ok(report) => {
            let mut effects = vec![
              before,
              self.data_changed(),
              self.save(),
              self.main_level_effect(),
              toast("Account imported"),
            ];
            effects.extend(self.replaced_sound());
            effects.extend(self.open_modal(Modal::ImportReport(Box::new(report))));
            effects
          }
          Err(error) => vec![Effect::Toast(error, ToastKind::Error)],
        }
      }
      ManageMessage::AccountRead(Err(error)) => vec![Effect::Toast(error, ToastKind::Error)],
      ManageMessage::YtDlpAutoUpdate(enabled) => {
        self.ui.manage.storage.yt_dlp_auto_update = enabled;
        vec![Effect::SetYtDlpAutoUpdate(enabled)]
      }
      ManageMessage::ProxyInput(value) => {
        self.ui.manage.storage.proxy_input = value;
        Vec::new()
      }
      ManageMessage::ProxyAdd => {
        let value = std::mem::take(&mut self.ui.manage.storage.proxy_input)
          .trim()
          .to_string();
        if value.is_empty() || self.settings.proxy_list.contains(&value) {
          return Vec::new();
        }
        if !SystemProxy::readable(&value) {
          self.ui.manage.storage.proxy_input = value;
          return vec![Effect::Toast(
            "Riff cannot read this proxy address".to_string(),
            ToastKind::Error,
          )];
        }
        self.settings.proxy_list.push(value.clone());
        if self.settings.proxy_active.is_none() {
          self.settings.proxy_active = Some(value);
        }
        vec![self.save()]
      }
      ManageMessage::ProxyRemove(value) => {
        self.settings.proxy_list.retain(|known| known != &value);
        if self.settings.proxy_active.as_deref() == Some(value.as_str()) {
          self.settings.proxy_active = self.settings.proxy_list.first().cloned();
        }
        vec![self.save()]
      }
      ManageMessage::ProxySelect(value) => {
        self.settings.proxy_active = Some(value);
        vec![self.save()]
      }
      ManageMessage::ProxyToggle(enabled) => {
        self.settings.proxy_enabled = enabled;
        vec![self.save()]
      }
      ManageMessage::ProxyTest => {
        self.ui.manage.storage.proxy_test = Progress::Running;
        let url = self.settings.proxy_active.clone().unwrap_or_default();
        vec![post(
          ManageReply::ProxyTest,
          "/api/proxy-test",
          &json!({ "proxyUrl": url }),
        )]
      }
    }
  }

  fn import_reply(&mut self, result: Result<Value, String>) -> Vec<Effect> {
    let value = match result {
      Ok(value) => value,
      Err(error) => {
        self.ui.manage.import.progress = Progress::Failed(error);
        return Vec::new();
      }
    };
    let tracks = tracks_of(&value["tracks"]);
    if value["success"].as_bool() != Some(true) || tracks.is_empty() {
      self.ui.manage.import.progress =
        Progress::Failed(failure_of(&value, "Failed to import playlist"));
      return Vec::new();
    }
    let target = self.ui.manage.import.target.clone();
    let name = value["name"].as_str().unwrap_or("Playlist").to_string();
    let before = self.backup_before_import();
    let count = self.add_imported(&name, value["cover"].as_str(), tracks, &target);
    self.ui.manage.import.progress =
      Progress::Done(self.i18n.count(count, "1 track", "{count} tracks"));
    vec![before, self.data_changed(), toast("Playlist imported")]
  }

  /// Core responses for these screens.
  pub(crate) fn manage_reply(
    &mut self,
    reply: ManageReply,
    result: Result<Value, String>,
  ) -> Vec<Effect> {
    match reply {
      ManageReply::ToolsStatus => {
        let tools = &mut self.ui.manage.tools;
        match result {
          Ok(value) => {
            tools.status = ToolsStatus::parse(&value);
            // The core knows best: a late answer read before "Install" must not stop the polling for good.
            tools.installing =
              tools.status.status == "downloading" || (tools.installing && !tools.status.settled());
          }
          Err(err) => {
            tools.installing = false;
            tools.status.error = err;
          }
        }
        if !tools.installing {
          tools.requested.clear();
        }
        self.tools_settled()
      }
      ManageReply::ToolsStarted => {
        if let Err(err) = result {
          self.ui.manage.tools.installing = false;
          self.ui.manage.tools.requested.clear();
          self.ui.manage.tools.status.error = err;
        }
        Vec::new()
      }
      ManageReply::Import(_) => self.import_reply(result),
      ManageReply::SpotifyStatus => {
        if let Ok(value) = result {
          self.ui.manage.spotify.connected = value["connected"].as_bool().unwrap_or(false);
        }
        Vec::new()
      }
      ManageReply::SpotifyLogout => {
        self.ui.manage.spotify.connected = false;
        self.ui.manage.spotify.progress = Progress::Idle;
        Vec::new()
      }
      ManageReply::SpotifyLibrary => self.library_reply(result),
      ManageReply::LastfmToken => {
        let lastfm = &mut self.ui.manage.lastfm;
        match result {
          Ok(value) if value["success"].as_bool() == Some(true) => {
            lastfm.token = value["token"].as_str().map(str::to_string);
            vec![Effect::OpenUrl(
              value["authUrl"].as_str().unwrap_or("").to_string(),
            )]
          }
          Ok(value) => {
            lastfm.progress = Progress::Failed(failure_of(&value, "Failed to get auth token"));
            Vec::new()
          }
          Err(error) => {
            lastfm.progress = Progress::Failed(error);
            Vec::new()
          }
        }
      }
      ManageReply::LastfmSession => {
        let Ok(value) = result else {
          return Vec::new();
        };
        if value["success"].as_bool() != Some(true) {
          return Vec::new();
        }
        self.ui.manage.lastfm.token = None;
        self.ui.manage.lastfm.connected = true;
        self.ui.manage.lastfm.progress = Progress::Idle;
        self.settings.lastfm_user = value["username"].as_str().unwrap_or("").to_string();
        vec![
          Effect::SaveLastfmSession(value["sessionKey"].as_str().map(str::to_string)),
          self.save(),
        ]
      }
      ManageReply::LastfmSent => Vec::new(),
      ManageReply::LastfmHistory(token) => self.lastfm_page_read(token, result),
      ManageReply::ProxyCheck => {
        if !result.is_ok_and(|value| value["alive"].as_bool() == Some(false)) {
          return Vec::new();
        }
        let notice = system_proxy::shared().notice();
        let text = proxy_down_text(notice.as_ref());
        self.ui.manage.storage.system_proxy = notice;
        vec![Effect::LastingToast(
          text.to_string(),
          ToastKind::Error,
          PROXY_DOWN_DURATION,
        )]
      }
      ManageReply::ProxyTest => {
        self.ui.manage.storage.proxy_test = match result {
          Ok(value) if value["success"].as_bool() == Some(true) => {
            Progress::Done("Proxy works".to_string())
          }
          Ok(value) => Progress::Failed(failure_of(&value, "Proxy test failed")),
          Err(error) => Progress::Failed(error),
        };
        Vec::new()
      }
    }
  }

  /// "Read my listening history": all of it.
  fn lastfm_read_history(&mut self) -> Vec<Effect> {
    let lastfm = &self.ui.manage.lastfm;
    if !lastfm.connected || lastfm.read.is_some() {
      return Vec::new();
    }
    let refused = if self.journal.read_log().is_none() {
      Some(HISTORY_UNREAD)
    } else {
      self.settings.lastfm_user.is_empty().then_some(LASTFM_ENDED)
    };
    if let Some(refused) = refused {
      self.ui.manage.lastfm.history = Progress::Failed(refused.to_string());
      return Vec::new();
    }
    let lastfm = &mut self.ui.manage.lastfm;
    lastfm.history = Progress::Idle;
    if let Some(cut) = lastfm.cut.take() {
      let from = cut.from;
      lastfm.read_token += 1;
      lastfm.read = Some(cut);
      return vec![self.lastfm_page(from)];
    }
    vec![self.lastfm_start(0, false)]
  }

  /// What a day brought, if it is time: asked at launch and when a listen counts.
  pub(crate) fn lastfm_daily(&mut self) -> Vec<Effect> {
    let (now, last) = (self.clock.ms(), self.data.lastfm_read_ms);
    // A date ahead of now is that of a clock set back: it delays nothing.
    let under = |since: i64, delay: i64| now >= since && now - since < delay;
    let lastfm = &self.ui.manage.lastfm;
    let due = last > 0
      && !under(last, LASTFM_DAILY_MS)
      && !under(lastfm.failed_ms, LASTFM_RETRY_MS)
      && lastfm.read.is_none()
      && lastfm.connected
      && !self.settings.lastfm_user.is_empty()
      && self.settings.home_wave
      && !self.ui.home.offline
      && self.journal.read_log().is_some();
    if !due {
      return Vec::new();
    }
    let from = (last.min(now) - LASTFM_OVERLAP_MS).max(0) / 1000;
    vec![self.lastfm_start(from, true)]
  }

  fn lastfm_start(&mut self, from: i64, silent: bool) -> Effect {
    let lastfm = &mut self.ui.manage.lastfm;
    lastfm.read_token += 1;
    lastfm.read = Some(LastfmRead {
      from,
      to: self.clock.ms() / 1000,
      page: 1,
      silent,
      ..LastfmRead::default()
    });
    self.lastfm_page(from)
  }

  /// Asks for the page the read is at.
  fn lastfm_page(&self, from: i64) -> Effect {
    let lastfm = &self.ui.manage.lastfm;
    let (to, page) = lastfm
      .read
      .as_ref()
      .map_or((0, 1), |read| (read.to, read.page));
    post(
      ManageReply::LastfmHistory(lastfm.read_token),
      "/api/lastfm/history",
      &json!({ "user": self.settings.lastfm_user, "from": from, "to": to, "page": page }),
    )
  }

  fn lastfm_page_read(&mut self, token: u64, result: Result<Value, String>) -> Vec<Effect> {
    let lastfm = &mut self.ui.manage.lastfm;
    let Some(read) = lastfm
      .read
      .as_mut()
      .filter(|read| token == lastfm.read_token && !read.importing)
    else {
      return Vec::new();
    };
    let mut value = result.unwrap_or_default();
    let listens = (value["success"].as_bool() == Some(true))
      .then(|| serde_json::from_value::<Vec<Scrobble>>(value["listens"].take()).ok())
      .flatten();
    let Some(listens) = listens else {
      self.lastfm_refused(value["code"].as_i64());
      return Vec::new();
    };
    read.listens.extend(listens);
    let pages = value["pages"].as_u64().unwrap_or(0).min(LASTFM_PAGES_MAX);
    read.pages = u32::try_from(pages).unwrap_or(0);
    if read.page < read.pages {
      read.page += 1;
      let from = read.from;
      return vec![self.lastfm_page(from)];
    }
    self.lastfm_read_whole()
  }

  fn lastfm_refused(&mut self, code: Option<i64>) {
    let lastfm = &mut self.ui.manage.lastfm;
    let Some(read) = lastfm.read.take() else {
      return;
    };
    if read.silent {
      lastfm.failed_ms = self.clock.ms();
      return;
    }
    let said = match code {
      Some(17) => LASTFM_HIDDEN,
      Some(9) => LASTFM_ENDED,
      _ if read.page > 1 => {
        lastfm.cut = Some(read);
        LASTFM_CUT
      }
      _ => LASTFM_UNREACHABLE,
    };
    lastfm.history = Progress::Failed(said.to_string());
  }

  /// The last page is in: the listens go to the log.
  fn lastfm_read_whole(&mut self) -> Vec<Effect> {
    let Some(read) = &mut self.ui.manage.lastfm.read else {
      return Vec::new();
    };
    read.importing = true;
    let (silent, listens) = (read.silent, std::mem::take(&mut read.listens));
    if listens.is_empty() {
      return self.lastfm_dated(0);
    }
    let past = Past::Lastfm {
      scrobbles: Arc::new(listens),
      library: library_of(&self.data),
    };
    let mut effects = Vec::new();
    if !silent {
      effects.push(self.backup_before_import());
    }
    effects.extend(self.import_past(ImportFrom::Lastfm, past));
    effects
  }

  fn lastfm_imported(&mut self, imported: &Imported) -> Vec<Effect> {
    let silent = self.ui.manage.lastfm.read.as_ref().map(|read| read.silent);
    match silent {
      Some(false) => self.taste_replaced(),
      Some(true) if imported.added => self.taste_extended(),
      _ => {}
    }
    self.lastfm_dated(imported.count)
  }

  /// The read is over: its date is kept, and the next one brings what came after.
  fn lastfm_dated(&mut self, count: usize) -> Vec<Effect> {
    let Some(read) = self.ui.manage.lastfm.read.take() else {
      return Vec::new();
    };
    self.data.lastfm_read_ms = read.to.saturating_mul(1000);
    let mut effects = vec![self.data_changed()];
    if !read.silent {
      let listens = songs(
        &self.i18n,
        count,
        "Imported 1 listen.",
        "Imported {count} listens.",
      );
      effects.push(Effect::Toast(listens.clone(), ToastKind::Success));
      self.ui.manage.lastfm.history = Progress::Done(listens);
    }
    effects
  }

  /// The answer on its way is dropped with what was read.
  pub(crate) fn lastfm_stop_reading(&mut self) {
    let lastfm = &mut self.ui.manage.lastfm;
    lastfm.read = None;
    lastfm.cut = None;
    lastfm.read_token += 1;
    lastfm.history = Progress::Idle;
  }

  /// No history was read: no daily read either, until one is asked for.
  pub(crate) fn lastfm_history_reset(&mut self) -> Option<Effect> {
    self.lastfm_stop_reading();
    self.ui.manage.lastfm.failed_ms = 0;
    (std::mem::take(&mut self.data.lastfm_read_ms) != 0).then(|| self.data_changed())
  }

  fn library_reply(&mut self, result: Result<Value, String>) -> Vec<Effect> {
    let (progress, effects) = match result {
      Ok(value) if value["success"].as_bool() == Some(true) || value.get("likes").is_some() => {
        let (likes, lists) = self.apply_library(&value);
        let warning = value["warning"]
          .as_str()
          .filter(|warning| !warning.is_empty())
          .map(str::to_string);
        let text = warning.unwrap_or_else(|| {
          self
            .i18n
            .t("{likes} liked tracks, {lists} playlists")
            .replace("{likes}", &likes.to_string())
            .replace("{lists}", &lists.to_string())
        });
        (Progress::Done(text), vec![self.data_changed()])
      }
      Ok(value) => (
        Progress::Failed(failure_of(&value, "Import failed")),
        Vec::new(),
      ),
      Err(error) => (Progress::Failed(error), Vec::new()),
    };
    self.ui.manage.spotify.progress = progress;
    effects
  }
}

/// Displayed path: without the Windows `\\?\` prefix.
#[must_use]
pub fn display_path(path: &std::path::Path) -> String {
  let text = path.display().to_string();
  text
    .strip_prefix(r"\\?\")
    .map_or(text.clone(), str::to_string)
}

/// Local read for the settings page. Call outside the UI thread.
#[must_use]
pub fn read_local_info(core: &riff_core::core::Core) -> LocalInfo {
  use riff_core::secrets::SecretName;
  LocalInfo {
    cache_bytes: riff_core::maintenance::cache_size(crate::offline::kept_on_disk().as_ref()),
    data_dir: display_path(&riff_core::paths::resolve_data_dir()),
    download_dir: display_path(&riff_core::services::playback::downloads_dir()),
    yt_dlp_auto_update: riff_core::config::yt_dlp_auto_update(),
    lastfm_connected: core
      .auth
      .secrets
      .get(SecretName::LastfmSession)
      .ok()
      .flatten()
      .is_some(),
    lastfm_has_secret: core
      .auth
      .secrets
      .get(SecretName::LastfmApiSecret)
      .ok()
      .flatten()
      .is_some(),
  }
}

/// Files of the data folder held in memory: one locked at startup holds a state that must not reach a new folder.
const DATA_FILES: [&str; 8] = [
  crate::loudness::FILE_NAME,
  crate::offline::FILE_NAME,
  crate::listen_months::FILE_NAME,
  crate::listen_stats::FILE_NAME,
  "native-settings.json",
  "user-data.json",
  "library.json",
  "metadata.json",
];
/// Writes that still target the old folder after the switch (`SaveSettings` waits 120 ms) land before the second copy.
const MOVE_SETTLE: std::time::Duration = std::time::Duration::from_millis(500);

/// Changes the data folder: rejects a nested folder, checks writability. With `move_data`, the data is copied, the
/// session switches to the new folder, what changed in the old one meanwhile is copied again, then the old one is
/// emptied. Without it, the new folder is used from the next launch only: its own files are not replaced by the
/// current session.
///
/// # Errors
/// Instance with its own folder (`RIFF_DATA_DIR`), nested folder, not writable, data file locked since startup, or
/// copy impossible.
pub fn change_data_dir(target: &std::path::Path, move_data: bool) -> Result<String, String> {
  if riff_core::paths::data_dir_override().is_some() {
    return Err("This instance has its own data folder".to_string());
  }
  let current = riff_core::paths::resolve_data_dir();
  if target == current {
    // Cancels a folder chosen earlier for the next launch. Unreadable `config.json` at startup: its `dataDir` is
    // unknown, nothing is written.
    if riff_core::paths::config_unreadable() {
      return Ok(target.display().to_string());
    }
    riff_core::config::set_data_dir_at_next_launch(
      riff_core::paths::configured_data_dir().as_deref(),
    )
    .map_err(|_| "Could not save the new folder".to_string())?;
    return Ok(target.display().to_string());
  }
  if target.starts_with(&current) || current.starts_with(target) {
    return Err("Choose a folder outside the current music folder".to_string());
  }
  std::fs::create_dir_all(target).map_err(|_| "That folder is not writable".to_string())?;
  let probe = target.join(".riff_write_test");
  std::fs::write(&probe, b"ok").map_err(|_| "That folder is not writable".to_string())?;
  let _ = std::fs::remove_file(&probe);
  let target_text = target.to_string_lossy();
  if move_data {
    if riff_core::paths::config_unreadable()
      || DATA_FILES
        .iter()
        .any(|name| riff_core::persist::Store::for_path(&current.join(name)).is_locked())
    {
      return Err("Restart Riff before moving its data".to_string());
    }
    let before =
      riff_core::paths::snapshot_data_entries(&current).map_err(|err| err.to_string())?;
    riff_core::paths::copy_data_entries(&current, target).map_err(|err| err.to_string())?;
    let copied = riff_core::paths::snapshot_data_entries(target).map_err(|err| err.to_string())?;
    riff_core::config::set_data_dir_config(Some(&target_text))
      .map_err(|_| "Could not save the new folder".to_string())?;
    std::thread::sleep(MOVE_SETTLE);
    if let Err(err) =
      riff_core::paths::copy_changed_data_entries(&current, target, &before, &copied)
    {
      tracing::warn!(error = %err, "second copy of the data folder");
      return Err(format!(
        "Riff now uses {}, but the old folder was kept: recent changes may only be there",
        display_path(target)
      ));
    }
    riff_core::paths::remove_data_entries(&current);
  } else {
    riff_core::config::set_data_dir_at_next_launch(Some(&target_text))
      .map_err(|_| "Could not save the new folder".to_string())?;
  }
  Ok(display_path(target))
}

/// Reads an account file.
///
/// # Errors
/// Unreadable or corrupt file.
pub fn read_account(path: &std::path::Path) -> Result<Value, String> {
  let read = riff_core::local_media::read_account_file(path);
  if read["success"].as_bool() == Some(true) {
    Ok(read["data"].clone())
  } else {
    Err(failure_of(&read, "Failed to read account file"))
  }
}

/// Log folder.
#[must_use]
pub fn logs_dir() -> PathBuf {
  riff_core::paths::log_dir()
}

#[cfg(test)]
#[path = "manage_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "lastfm_history_tests.rs"]
mod lastfm_history_tests;
