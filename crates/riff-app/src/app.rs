//! Application state, messages, update and view (Elm architecture).
//!
//! [`App::update`] performs no I/O: it changes the state and returns [`Effect`]s, which [`Program`] turns into tasks.

#[cfg(windows)]
use crate::account_worker::AccountWorker;
use crate::account_worker::Verb;
use crate::audio_prefs::{self, AudioMessage};
use crate::audio_sub::{self, AudioEvents};
use crate::backend::Backend;
use crate::backups;
use crate::bench::{
  BLUR_MAX_MICROS, LatencyLog, SceneArgs, SceneFrames, ScrollBench, VIEW_COUNT, finish_scene_after,
};
use crate::blind_test::BlindMessage;
use crate::code_editor::EditorError;
use crate::core_sub;
use crate::download_ui::{self, DownloadMessage};
use crate::explore::ExploreMessage;
use crate::i18n::{self, I18n};
use crate::images::{self, ImageCache, ImageKey};
use crate::import_flow::{self, ImportChoice, ImportMessage, ImportState};
use crate::jam::JamMessage;
use crate::listen_log::{self, Journal};
use crate::listen_months::{self, ListenMonths};
use crate::listen_stats::{self, Listen, ListenStats};
use crate::loudness::{self, Loudness};
use crate::lyrics::state::{LyricsState, SCROLL_ID};
use crate::lyrics::update::{LyricsMessage, MIN_TICK, PERF_TICK};
use crate::manage::{self, LastfmVaultItem, ManageMessage};
use crate::neighbours::{self, Reserve};
use crate::offline::{self, Offline, OfflineMessage};
use crate::player::PlayerState;
use crate::plugins::{PluginAnswer, PluginMessage};
use crate::prefs::SettingsMessage;
use crate::prefs_visual::VisualMessage;
use crate::screens::dev::{self, DevMessage, DevState, TrackRow};
use crate::screens::import as import_screen;
use crate::screens::{
  Screen, backdrop, chrome as screen_chrome, common, compact, home as home_screen,
  lyrics as lyrics_screen, right_panel, window_frame,
};
use crate::settings::{self, DEFAULT_UI_SCALE, LegacyStorage, NativeSettings, ThemeMode};
use crate::share_card::output::{self, ClipboardError};
use crate::share_card::window::{CardImage, ShareMessage};
use crate::stream::{self, ResolveOptions};
use crate::system::idle::Gestures;
use crate::system::side::{SystemSide, tray_labels};
use crate::system::{SystemEvent, autostart, bridge, update_install, updates};
use crate::taste::{self, Taste};
use crate::theme::file::{self, LoadedTheme};
use crate::theme::{ActiveTheme, ThemeSource, cover};
use crate::ui::{AutoplayFound, ListId, PlayerMessage, ReplyTag, SidePanel, Ui, UiMessage};
use crate::undo::Undo;
use crate::user_data::{self, Track, UserData};
use crate::visuals::blur::{self, BlurKey};
use crate::visuals::settings::MiniWindow;
use crate::visuals::state::{DRIVER_WARMUP_FRAMES, VisualState};
use crate::visuals::viz::FREQ_BINS;
use crate::widgets::OVERLAY_ID;
use crate::widgets::cover_textures::cover_textures;
use crate::widgets::dialog::{self, Dialog};
use crate::widgets::list_focus::{self, Reveal, RowKey};
use crate::widgets::menu::{self, Menu};
use crate::widgets::scroll_memory;
use crate::widgets::ticker::Ticker;
use crate::widgets::toast::{self, ToastKind, Toasts};
use crate::widgets::wheel::zoom_wheel;
use crate::window::{
  self as chrome, MINI_MIN, MINI_SIZE, MaximizedQuery, PersistedWindowState, WindowBounds,
  WindowTracker,
};
use crate::ytm_sync::TakeoutSongs;
use iced::advanced::widget::operation::{self, focusable};
use iced::advanced::widget::{Operation, operate};
use iced::alignment::{Horizontal, Vertical};
use iced::event::{self, Event};
use iced::futures::StreamExt;
use iced::keyboard::{self, key};
use iced::widget::{Stack, canvas, column, container, scrollable, space, stack};
use iced::window;
use iced::{Color, Element, Fill, Point, Size, Subscription, Task, Theme};
use material_colors::color::Rgb;
use riff_audio::waveform;
use riff_audio::{Event as AudioEvent, Source, TrackLevel};
use riff_core::events::CoreEvent;
use riff_core::reply::Reply;
use riff_core::{config, paths};
use riff_plugins::{Lifecycle, Outgoing};
use riff_taste::End;
use riff_taste::SongId;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Maximum size of the navigation history.
pub const MAX_BACK_STACK: usize = 50;
/// Width assumed for the "My files" album strip when asking for covers (a 4K screen), until the view has
/// reported its real width: asking for a few more covers costs less than missing visible ones.
const STRIP_WANTED_WIDTH: f32 = 3840.0;
/// Followed folders are read once the window has drawn.
const FOLDER_READ_DELAY: Duration = Duration::from_secs(1);
/// Release check: delay after launch, then period.
const RELEASE_LAUNCH_DELAY: Duration = Duration::from_secs(30);
/// From the launch to the update check: the home is shown and has asked for what it needs.
const UPDATE_LAUNCH_DELAY: Duration = Duration::from_secs(10);
const RELEASE_POLL: Duration = Duration::from_secs(6 * 3600);
/// YouTube Music likes sync: delay after launch, then period.
const NETWORK_POLL: Duration = Duration::from_secs(30);
/// Where the donation button of About leads.
const SUPPORT_URL: &str = "https://ko-fi.com/pouskit";
const SAVE_DELAY: Duration = Duration::from_millis(500);
const DROP_DELAY: Duration = Duration::from_millis(150);
const AUTOPLAY_RADIO_TIMEOUT: Duration = Duration::from_secs(25);
/// Above the core's own limit for `/api/radio`: a stuck request frees the radio.
const RADIO_REFILL_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const DEFAULT_WINDOW: Size = Size::new(1280.0, 800.0);

impl From<UiMessage> for Message {
  fn from(message: UiMessage) -> Self {
    Self::Ui(message)
  }
}

/// Application messages.
#[derive(Debug, Clone)]
pub enum Message {
  /// The first read of the listening log ended.
  ListenLogRead(Box<listen_log::Read>),
  /// Both files of the log were cleared or restored.
  ListenLogReplaced,
  /// The archive followed a sign-out; `true`: it or the log held something of that account.
  ListensForgotten(bool),
  /// What a task of the recommendation engine brings back.
  Taste(Box<taste::Done>),
  /// Listens now in the archive of the log.
  ListenLogRolled(Vec<listen_log::Key>),
  /// Past listens of a history file are in the archive, or nothing was written.
  ListenLogImported(
    listen_log::ImportFrom,
    Result<Box<listen_log::Imported>, listen_log::ImportFailure>,
  ),
  WindowOpened {
    position: Option<Point>,
    size: Size,
  },
  WindowMoved(Point),
  WindowResized(Size),
  /// A cover that failed may be asked again.
  RetryImages,
  /// The main window gained or lost the focus.
  WindowFocused(bool),
  WindowRescaled(f32),
  ScaleKnown(f32),
  MaximizedState(bool),
  /// End of the delay of [`Effect::CheckMaximizedLater`].
  MaximizedCheckDue,
  MonitorSizeKnown(Option<Size>),
  CloseRequested,
  CloseStateKnown {
    is_maximized: bool,
    is_full_screen: bool,
  },
  Chrome(chrome::Action),
  SetThemeMode(ThemeMode),
  CoverBytes(Arc<[u8]>),
  CoverColor(Rgb),
  Offline(OfflineMessage),
  SelectThemeFile(String),
  ThemeFileLoaded(String, Result<Box<LoadedTheme>, String>),
  ClearThemeFile,
  SetLanguage(String),
  LanguageLoaded(Arc<I18n>),
  Navigate(Screen),
  Back,
  Audio(AudioEvent),
  Core(CoreEvent),
  Neighbours(neighbours::Reply),
  LoadFile(PathBuf),
  OpenMenu(Box<Menu<Message>>),
  CloseMenu,
  MenuChoose(Box<Message>),
  OpenDialog(Dialog, Option<Box<Message>>),
  CloseDialog,
  ConfirmDialog,
  ShowToast(String, ToastKind, Option<Duration>),
  ToastExpired(u64),
  /// Gives back the removal of this generation; without effect once it was replaced or given back.
  Undo(u64),
  /// Ctrl+Z: gives back the removal still offered.
  UndoLast,
  /// End of the timer `(id, generation)` reached at the given instant; no effect if a hover cancelled it.
  ToastTimeout(u64, u32, Instant),
  /// The pointer enters the notification `id` (true) or leaves it (false) at the given instant (`mouseenter`, `mouseleave`).
  ToastHover(u64, bool, Instant),
  ImageLoaded(ImageKey, Result<Arc<images::Decoded>, String>),
  /// Same for a cover that also comes compressed.
  PackedLoaded(ImageKey, Arc<(images::Decoded, Vec<u8>)>),
  Escape,
  FocusMove {
    back: bool,
  },
  Dev(DevMessage),
  Ui(UiMessage),
  Player(PlayerMessage),
  Settings(SettingsMessage),
  AudioPrefs(AudioMessage),
  Manage(ManageMessage),
  Import(ImportMessage),
  Download(DownloadMessage),
  ProbeFrame,
  BenchFrame(Instant),
  Lyrics(LyricsMessage),
  /// One frame of the animation timer (decision 4).
  AnimationFrame(Instant),
  BlurReady(BlurKey, Option<Arc<images::Decoded>>),
  /// Window event: `Program` routes it to the main window or to the mini lyrics.
  ForWindow(window::Id, Box<Message>),
  ScenePause,
  /// Letter shortcut: no effect under a dialog.
  Shortcut(Box<Message>),
  /// System event: second instance, media key, tray menu, global shortcut.
  System(SystemEvent),
  /// "Always on top" toggle of the main window (tray menu).
  ToggleMainAlwaysOnTop,
  /// Native identifier of the main window (HWND on Windows), for the taskbar buttons.
  MainHandle(u64),
  /// The window has been in the notification area long enough: it closes if this is still the same stay.
  ReleaseHidden(u64),
  /// Scroll positions of the window about to close, for the same stay.
  HiddenRead(u64, scroll_memory::Offsets),
  /// Cover of the current track, loaded for the media session.
  SystemCover(String, Option<Arc<images::Decoded>>),
  /// Release check of followed artists (launch and 6 h timer): runs only if one is due.
  ReleaseCheck,
  /// "Check for updates": one request.
  UpdateCheck,
  /// The check of each launch, sent once by the real startup.
  UpdateLaunchCheck,
  /// The notice of the home is closed until the next launch.
  UpdateNoticeClose,
  UpdateChecked(Result<updates::Outcome, updates::CheckError>),
  /// "Download and install": explicit consent, on click only.
  UpdateInstall,
  UpdateInstallEvent(update_install::InstallEvent),
  /// Opens the proposed release page in the browser.
  OpenReleasePage,
  /// The donation page, in the browser.
  OpenSupportPage,
  /// Switches the main window to the compact layout, or restores it.
  ToggleMiniMode,
  /// `#btn-mini-lyrics` button of the compact mode: shows or hides the lyrics in the window.
  ToggleMiniLyrics,
  /// Opens the update check dialog ("about").
  NoOp,
  /// "Create an image" window and the way of its image.
  Share(ShareMessage),
  /// Jam: shared listening.
  Jam(crate::jam::JamMessage),
  /// Plugins Rhai.
  Plugin(crate::plugins::PluginMessage),
  /// Code editor.
  Editor(crate::code_editor::EditorMessage),
  /// Blind test.
  BlindTest(crate::blind_test::BlindMessage),
  /// Theme editor.
  ThemeEditor(crate::theme_editor::ThemeEditorMessage),
}

/// Audio source in an effect: two sources compare by their description.
#[derive(Debug, Clone)]
pub struct SourceEffect(pub Source);

impl PartialEq for SourceEffect {
  fn eq(&self, other: &Self) -> bool {
    format!("{:?}", self.0) == format!("{:?}", other.0)
  }
}

/// Effects requested by [`App::update`].
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
  QueryScale,
  /// Writes the graphics choice in `startup.json`, off the UI thread.
  KeepGraphics(Value),
  /// Reads the country of the system, off the UI thread.
  SystemRegion,
  QueryMaximized,
  CheckMaximizedLater(Duration),
  QueryMonitorSize,
  /// Minimum size of the main window, lowered on a small screen.
  SetMinSize(Size),
  ApplyBounds(Point, Size),
  QueryCloseState,
  /// Data is written only if present: an import screen without a choice holds it back.
  SaveWindowAndExit(PersistedWindowState, Option<Box<UserData>>),
  /// Choice of the import screen, with the `storage.json` read at launch.
  ImportChoice(ImportChoice, Box<LegacyStorage>),
  Chrome(chrome::Action),
  SaveSettings(Box<NativeSettings>),
  ListBackups,
  /// Forced copy of the library, before an import.
  BackupLibrary(Box<crate::backups::Snapshot>),
  RestoreBackup(Box<crate::backups::RestoreJob>),
  ExtractCover(Arc<[u8]>),
  LoadThemeFile(String),
  LoadLanguage(String),
  AudioLoad(PathBuf),
  FocusOverlay,
  /// Scrolls the offered lyric lines of the share window.
  ShareLinesScroll(f32),
  /// Draws a share card off screen, for the window of this number.
  RenderCard(
    u64,
    crate::share_card::window::Output,
    Box<crate::share_card::CardData>,
  ),
  CopyCard(CardImage),
  /// Save dialog with the proposed name, then the PNG file.
  SaveCard(CardImage, String),
  FocusNext {
    in_overlay: bool,
  },
  FocusPrevious {
    in_overlay: bool,
  },
  Unfocus,
  /// Notification timer: identifier, generation, duration.
  ToastTimer(u64, u32, Duration),
  /// Video of a candidate of a blind test.
  BlindLookup {
    game: u64,
    index: usize,
    track: Box<Track>,
  },
  /// [`crate::blind_test::BlindMessage::RevealOver`] after the reveal time.
  BlindTimer {
    game: u64,
    round: usize,
  },
  AudioPlay,
  AudioPause,
  AudioSeek(Duration),
  AudioVolume(f32),
  AudioFadeOut(f32),
  AudioFadeIn(f32),
  /// Sleep timer: `SleepDue` message of this generation after the duration.
  SleepAlarm(u64, Duration),
  /// End of the sleep timer fade: `SleepFaded` message after the duration.
  SleepFadeWait(Duration),
  AudioMix(f32, bool),
  /// Gain of the track being played.
  TrackGain(f32),
  AudioLoadSource(SourceEffect, Duration, TrackLevel),
  AudioCrossfade(SourceEffect, u32, TrackLevel),
  OfflineSave(Box<crate::offline::SaveJob>),
  /// `OfflineMessage::Wake` of this generation after the duration: the next save may start.
  OfflineWake(u64, Duration),
  /// `OfflineMessage::SettleDue` of this data generation, once "Undo" is no longer offered.
  OfflineSettleLater(u64),
  OfflineErase(PathBuf, Vec<crate::offline::Doomed>),
  /// Write of `offline.json`, off the UI thread.
  OfflineWrite(Box<crate::offline::Index>, PathBuf, u64),
  /// `Message::RetryImages` after this delay.
  RetryImages(Duration),
  /// Stream of the track that follows, asked before the current one ends.
  ResolveNext {
    id: u64,
    track: Box<Track>,
    options: ResolveOptions,
  },
  /// The track "Next" would give: resolved, and its opening played for nothing.
  Prepare {
    id: u64,
    track: Box<Track>,
    options: ResolveOptions,
    start: Duration,
  },
  /// [`Effect::ResolveTrack`] answered by what was prepared.
  ServeTrack {
    token: u64,
    start: Duration,
    crossfade: Option<u32>,
    source: SourceEffect,
    loudness: Option<f64>,
  },
  /// [`Effect::ResolveNext`] answered by what was prepared.
  ServeNext {
    id: u64,
    source: SourceEffect,
    loudness: Option<f64>,
  },
  /// Track to take over at the last sample of the current one.
  AudioPrepareNext(u64, SourceEffect, Duration, TrackLevel),
  AudioDropNext,
  /// Write of `loudness.json`, off the UI thread.
  WriteLoudness(Box<Loudness>, PathBuf, u64),
  AudioDevice(Option<String>),
  DevSearch(String, &'static str),
  ListDevices,
  ListThemes,
  FetchCover(String),
  ReadCoverFile(PathBuf),
  PublishState,
  PublishAppState(Value),
  ResolveTrack {
    token: u64,
    track: Box<Track>,
    options: ResolveOptions,
    start: Duration,
    crossfade: Option<u32>,
  },
  CoreJson {
    tag: ReplyTag,
    path: &'static str,
    query: Vec<(String, String)>,
    body: Option<String>,
    /// Search request: cancelled by the next search.
    search: bool,
  },
  AbortSearch,
  ScheduleSave(u64),
  /// Snapshot and the write generation taken when it was made.
  WriteUserData(Box<UserData>, PathBuf, u64),
  /// Queue and track to resume at the next launch.
  SaveResume(Box<crate::resume::ResumeState>),
  /// Position to resume at the next launch.
  SaveResumePosition(crate::resume::ResumePosition),
  /// `ResumeRetry` message of this token after the duration.
  ResumeRetry(u64, Duration),
  /// `PanelGrace` message of this generation after the duration: closes the karaoke panel the pointer left.
  TvkPanelGrace(u64, Duration),
  /// `RowRested` message after the duration.
  HoverRest(Duration),
  /// `ResolveRetry` message after the duration: new resolution of a track whose resolution failed.
  ResolveRetry {
    token: u64,
    delay: Duration,
    start: Duration,
    crossfade: Option<u32>,
  },
  Toast(String, ToastKind),
  /// Toast that stays longer than the default.
  LastingToast(String, ToastKind, Duration),
  PrepareAutoplay {
    seed: Box<Track>,
    body: Value,
  },
  /// Background radios of the "For you" row.
  GenerateSongMixes(Box<crate::song_mixes::Job>),
  /// Asks the system whether any network is connected: no request is sent.
  CheckNetwork,
  WriteListenStats(Box<ListenStats>, PathBuf, u64),
  /// Closing write of `listen-stats.json`, before the window goes.
  CloseListenStats(Box<ListenStats>),
  WriteListenMonths(Box<ListenMonths>, PathBuf, u64),
  /// Closing write of `listen-months.json`.
  CloseListenMonths(Box<ListenMonths>),
  /// First read of the listening log.
  ReadListenLog(Box<listen_log::ReadJob>),
  WriteListenLog(Box<listen_log::WriteJob>),
  /// Both files of the log, cleared or restored.
  ReplaceListenLog(Box<listen_log::ReplaceJob>),
  /// The listens of a history file enter the log, off the UI thread.
  ImportListens(listen_log::ImportFrom, Box<listen_log::ImportJob>),
  ForgetListens(Box<listen_log::ForgetJob>),
  /// Closing write of the log.
  CloseListenLog(Box<listen_log::CloseJob>),
  /// Asks YouTube Music what it lists around this video, for the title of this id.
  AskNeighbours(SongId, String),
  WriteReserve(Box<Reserve>, PathBuf, u64),
  /// Closing write of `neighbours.json`.
  CloseReserve(Box<Reserve>),
  /// Work for the recommendation engine.
  Taste(Box<taste::Job>),
  WriteTaste(Box<taste::WriteJob>),
  /// Closing write of `taste.json`.
  CloseTaste(Box<taste::WriteJob>),
  FocusId(&'static str),
  CopyText(String),
  PickFiles,
  PickFolder,
  PickPlaylistCover(String),
  PickFavoritesCover,
  /// Image of the background.
  PickBackground,
  ExportPlaylist {
    name: String,
    content: String,
  },
  ScanLocal(Vec<PathBuf>),
  ScanDropped(Vec<PathBuf>),
  /// Reading of music folders, off the UI thread.
  ScanFolders {
    folders: Vec<PathBuf>,
    known: HashMap<String, riff_core::local_media::Known>,
    room: usize,
  },
  RescanLocal(Vec<String>),
  UpdateYtDlp,
  SetTranslation(bool),
  ListSettingsThemes,
  /// Looks for a program drawn over the Windows wallpaper.
  FindDesktopCover,
  AudioSound(Box<riff_audio::AudioSettings>),
  AudioHq(bool, riff_audio::HqSettings),
  /// Lower the vocals, or restore them.
  AudioVocals(bool),
  /// Share of the middle that lowering the vocals takes.
  AudioVocalCut(f32),
  ListSettingsDevices,
  LoadLocalInfo,
  OpenUrl(String),
  SpotifyLogin(String),
  SaveLastfmKeys {
    key: String,
    secret: String,
  },
  SaveLastfmSession(Option<String>),
  /// Google Takeout file, read and named.
  PickTakeout,
  /// Closes the account page and deletes its session.
  YtmForget,
  /// Rating of one video, from one click.
  YtmRate(String, Verb),
  YtmLikes,
  /// Token of the `Song mixes` request.
  /// Opens the page once for the home: its serial, and whether the history is read too.
  YtmVisit(u64, bool),
  /// Waits before an opening by itself.
  YtmDailyWait(Duration),
  /// Opens the YouTube sign-in window (Windows).
  YtmSignIn,
  /// Closes the sign-in window, if one is open.
  YtmSignInCancel,
  /// Opens an `https` page in the default browser.
  OpenBrowser(String),
  PickPlaylistsJson,
  /// Spotify or Apple Music export files, read then parsed off the UI thread.
  PickExportFiles(riff_core::import_files::ExportSource),
  /// The names of `tracks/` kept offline, `None` when they are unknown.
  ClearCache(Option<HashSet<String>>),
  PickDataFolder(manage::FolderKind),
  ResetDownloadFolder,
  OpenLogs,
  /// Opens a crash report with the system; `None`: the most recent one.
  OpenCrashReport(Option<PathBuf>),
  CopyDiagnostics,
  ExportAccount(Box<Value>),
  PickAccount,
  SetYtDlpAutoUpdate(bool),
  RunDownload(Box<download_ui::DownloadJob>),
  CheckUpdate,
  /// Downloads, verifies, then launches the installer of this release.
  InstallUpdate(updates::Release),
  EnterMiniWindow,
  /// Minimum size then compact window size when the lyrics open or close.
  ResizeMini(Size, Size),
  LeaveMiniWindow(Point, Size, bool, Size),
  AbortDownload,
  LoadWave {
    token: u64,
    track: Box<Track>,
  },
  DropTimer(u64),
  /// `PanelControlsDue` message of this generation after the duration.
  PanelControlsTimer(u64, Duration),
  RestoreFocus(Option<usize>),
  /// Gives a list the keyboard and the key typed outside of it.
  FocusList {
    list: ListId,
    key: RowKey,
  },
  /// Scrolls the page so that the row under the ring is entirely on screen.
  RevealRow(Reveal),
  LyricsScroll(f32),
  /// Scrolls the sidebar library feed back to the top (tab change).
  SidebarFeedTop,
  /// Scrolls "Next up" to the song that plays.
  NextUpScroll(f32),
  /// Moves the scroll of a page by these pixels.
  ScrollPage(&'static str, f32),
  /// The search results scroll back to the top.
  SearchTop,
  /// The panel of the search bar scrolls to show the chosen line.
  SearchPanelScroll(f32),
  /// `SuggestDue` message of this token after the duration.
  SuggestWait(u64, Duration),
  /// Another settings page, or other rows: back to the top.
  SettingsTop,
  OpenMini(MiniWindow),
  CloseMini,
  MiniLevel(bool),
  /// Main window level: foreground or normal.
  MainLevel(bool),
  MiniDrag,
  /// Asks the shuffle plugin for `shuffle_pick(ctx)`.
  PluginPick {
    id: u64,
    ctx: Value,
  },
  SavePluginConsent(riff_plugins::ConsentChange),
  ScanPlugins(u64),
  /// Reads the source again before enabling it: the consent covers what will run.
  LoadPlugin(String),
  ActivatePlugin(Box<riff_plugins::PluginSource>),
  DeactivatePlugin(String),
  RemovePlugin(String),
  /// Once the last thread of a removed plugin has ended: its `stop()` may write the state again.
  ErasePluginState(String),
  PickPlugins,
  OpenPluginsFolder,
  OpenToolsFolder,
  OpenDownloadsFolder,
  OpenEditorFile(crate::code_editor::EditorTarget),
  SaveEditorFile(crate::code_editor::EditorTarget, String),
  ReadThemeDraft(String),
  SaveThemeDraft(String, String, bool),
  /// Starts a host jam.
  JamHost {
    name: String,
    relay: Option<String>,
    rendezvous: Option<String>,
  },
  /// Joins the jam with the invitation code.
  JamJoin {
    ticket: String,
    name: String,
    relay: Option<String>,
    rendezvous: Option<String>,
  },
  /// Message to the current network session.
  JamSend(crate::jam::JamOut),
  /// Reads the clipboard for the code field.
  JamPaste,
}

/// Playback state as seen by the interface.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Playback {
  pub position: Duration,
  pub duration: Option<Duration>,
  pub sample_rate: Option<u32>,
  pub is_playing: bool,
  pub buffering: bool,
  pub device: Option<String>,
  pub error: Option<String>,
  /// Playback was running when the device was lost: the engine resumes on return.
  pub resume_on_device: bool,
}

/// The commands only a person gives: buttons, keys, headset and media keys.
const fn by_hand(message: &PlayerMessage) -> bool {
  matches!(
    message,
    PlayerMessage::TogglePlay
      | PlayerMessage::Next
      | PlayerMessage::Prev
      | PlayerMessage::ToggleShuffle
      | PlayerMessage::ToggleRepeat
      | PlayerMessage::SeekPreview(_)
      | PlayerMessage::SeekRelease
      | PlayerMessage::SeekBy(_)
      | PlayerMessage::Volume(_)
      | PlayerMessage::VolumeBy(_)
      | PlayerMessage::ToggleMute
      | PlayerMessage::PlayMyWave
  )
}

/// Application state, testable without a window.
#[derive(Debug, Clone)]
pub struct App {
  pub window: WindowTracker,
  pub settings: NativeSettings,
  pub theme: ActiveTheme,
  pub last_theme_error: Option<String>,
  pub i18n: Arc<I18n>,
  pub screen: Screen,
  pub back_stack: Vec<Screen>,
  pub playback: Playback,
  pub last_core_event: Option<CoreEvent>,
  pub menu: Option<Menu<Message>>,
  /// Closed menu finishing its fade-out (`.riff-ctx-menu` stays in the DOM without `.open`).
  pub menu_leaving: Option<Menu<Message>>,
  /// Opening and closing of the context menu and of the settings modal: active in the running application only.
  pub overlay_motion: crate::motion::OverlayMotion,
  pub dialog: Option<Dialog>,
  pub dialog_action: Option<Box<Message>>,
  pub toasts: Toasts,
  /// The removal its toast still offers to undo, with the generation of the offer.
  pub undo: Option<(u64, Undo)>,
  pub(crate) undo_generation: u64,
  /// Development screen state, only with `--dev`.
  pub dev: Option<DevState>,
  /// Graphics choice of a retried start, written once its window is open.
  pub keep_graphics: Option<Value>,
  /// User data, saved in `user-data.json`.
  pub data: UserData,
  /// Plays and skips, saved in `listen-stats.json`.
  pub stats: ListenStats,
  /// `stats` changed in this session: written again at close, even emptied.
  pub(crate) stats_touched: bool,
  /// What the smart playlists were last filled from; `None`: not filled yet, or none of them.
  pub(crate) rules_print: Option<crate::rules::ReservePrint>,
  /// Listens by month, saved in `listen-months.json`.
  pub months: ListenMonths,
  pub(crate) months_touched: bool,
  /// Every listen with its hour, saved in `listen-log.json`.
  pub journal: Journal,
  /// What YouTube Music lists around the songs listened to, saved in `neighbours.json`.
  pub(crate) reserve: Reserve,
  /// The recommendation engine, and what it has learned, saved in `taste.json`.
  pub taste: Taste,
  /// Playback being measured; `None` until a track starts in this session.
  pub(crate) listen: Option<Listen>,
  /// When a person last did something.
  pub(crate) gestures: Gestures,
  /// The message being applied comes from a terminal command: no gesture.
  pub(crate) scripted: bool,
  /// What the listening log was told.
  #[cfg(test)]
  pub(crate) told: Vec<crate::update::Told>,
  /// History entry written by the last start: the track generation, and the listen it replaced.
  pub(crate) history_added: Option<(u64, Option<(usize, Track)>)>,
  /// Blind test under way, or the score of the last one.
  pub blind: Option<Box<crate::blind_test::BlindTest>>,
  pub data_generation: u64,
  /// What the search bar matches the typed text with; `None` until needed after a change of the library.
  pub(crate) library_index: Option<crate::library_search::LibraryIndex>,
  pub player: PlayerState,
  /// Loudness of the tracks already met.
  pub loudness: Loudness,
  pub offline: Offline,
  /// Loudness of the track the engine plays, if known.
  pub(crate) track_loudness: Option<f64>,
  /// Track prepared to follow the current one without a gap.
  pub(crate) ahead: Option<crate::ahead::Ahead>,
  pub(crate) ready: Option<crate::ahead::Ready>,
  pub(crate) first_sound: Option<crate::ahead::FirstSound>,
  /// The engine moved to the prepared track while paused: its load must not say "playing".
  pub(crate) advanced_paused: bool,
  pub ui: Ui,
  pub images: ImageCache,
  /// Player token and cover url of the last now-playing cover fallback: one request per token.
  pub cover_fallback: Option<(u64, String)>,
  pub lyrics: LyricsState,
  pub visuals: VisualState,
  /// Animation clock: the views read it instead of `Instant::now()`. Updated by `Message::AnimationFrame`, settable by the render bench.
  pub now: Instant,
  /// Creation instant: phase origin of animations without their own start (`.g-spinner` of the album).
  pub epoch: Instant,
  /// Playback wait: 500 ms debounce before the play button spinner.
  pub play_wait: crate::visuals::spinner::PlayWait,
  /// Shared loop of the `.m3-btn-shape-spinner` (`startButtonShapeSpinners`): search loader, playback spinner.
  pub shape_loop: crate::visuals::spinner::ShapeSpinnerLoop,
  /// Playbar animations: play/pause button, waveform phase, progress tracking.
  pub playbar_motion: crate::visuals::playbar::BarMotion,
  /// Window and play button backgrounds that fade when the theme changes (`13-theme-titre`).
  pub theme_fade: crate::motion::ThemeFade,
  /// Seed of the spinner shape draw (`Math.random` of `nextSpinnerShape`): fixed by the render bench.
  pub spinner_seed: u64,
  /// Startup splash: `None` outside the real startup (`Program::boot` sets it), so absent from the bench and the tests.
  pub splash: Option<crate::splash::Splash>,
  /// View transition (`.content-view.active`): set by navigation, active only in the running application.
  pub view_motion: crate::motion::ViewMotion,
  /// `m3FadeUp` entries of the lists, of the artist card and of the playlist choices.
  pub entry_motion: crate::motion::EntryMotion,
  /// Clock of the circular spinners of the reserved home cards (`m3Rotate`, `m3Dash`), recreated by `renderMadeForYou`.
  pub home_spinner: crate::motion::SpinnerClock,
  /// Clock of the trends spinner, inserted by `renderTrending` when loading starts.
  pub trending_spinner: crate::motion::SpinnerClock,
  /// Equalizer bars of the current row (`spBarEq`).
  pub bars_motion: crate::motion::BarsMotion,
  /// "Verified" badge, loader and tab entry of the artist page.
  pub artist_motion: crate::motion::ArtistMotion,
  /// Time and date of everything the application writes or decides.
  pub clock: crate::clock::Clock,
  /// The main window has the focus.
  pub focused: bool,
  /// Update check ("about").
  pub update: updates::UpdateState,
  pub install: update_install::InstallState,
  update_notice_closed: bool,
  /// A release check is in flight.
  pub releases_checking: bool,
  /// The sync in flight, or the next one, ends with a toast about the songs it added.
  /// Rhai plugins: state seen by the application.
  pub plugins: crate::plugins::PluginsState,
  /// Import screen of the first launch.
  pub import: ImportState,
  /// Current jam: `None` outside a jam, no task or subscription.
  pub jam: Option<Box<crate::jam::state::JamState>>,
  /// Playback resume at launch: what is saved, restart pending.
  pub resume: crate::resume::ResumeTracker,
  unique: u64,
}

impl App {
  /// Main window level effect for the current setting and the compact mode.
  pub(crate) fn main_level_effect(&self) -> Effect {
    Effect::MainLevel(main_on_top(
      self.settings.main_always_on_top,
      self.window.mini.is_some(),
    ))
  }

  #[must_use]
  pub fn new(window_state: PersistedWindowState, settings: NativeSettings, i18n: I18n) -> Self {
    let now = Instant::now();
    let theme = ActiveTheme::from_accent(&settings);
    crate::motion::apply_settings(settings.reduce_motion, settings.perf_mode);
    Self {
      window: WindowTracker::new(window_state),
      theme,
      screen: settings.screen,
      back_stack: Vec::new(),
      playback: Playback::default(),
      last_core_event: None,
      menu: None,
      menu_leaving: None,
      overlay_motion: crate::motion::OverlayMotion::default(),
      dialog: None,
      dialog_action: None,
      toasts: Toasts::default(),
      undo: None,
      undo_generation: 0,
      dev: None,
      keep_graphics: None,
      settings,
      last_theme_error: None,
      i18n: Arc::new(i18n),
      data: UserData::default(),
      data_generation: 0,
      library_index: None,
      player: PlayerState::new(riff_core::util::now_millis()),
      loudness: Loudness::default(),
      offline: Offline::default(),
      track_loudness: None,
      ahead: None,
      ready: None,
      first_sound: None,
      advanced_paused: false,
      ui: Ui::default(),
      images: ImageCache::default(),
      cover_fallback: None,
      lyrics: LyricsState::default(),
      visuals: VisualState::default(),
      now,
      epoch: now,
      play_wait: crate::visuals::spinner::PlayWait::default(),
      shape_loop: crate::visuals::spinner::ShapeSpinnerLoop::default(),
      playbar_motion: crate::visuals::playbar::BarMotion::default(),
      theme_fade: crate::motion::ThemeFade::default(),
      spinner_seed: riff_core::util::now_millis(),
      splash: None,
      view_motion: crate::motion::ViewMotion::default(),
      entry_motion: crate::motion::EntryMotion::default(),
      home_spinner: crate::motion::SpinnerClock::default(),
      trending_spinner: crate::motion::SpinnerClock::default(),
      bars_motion: crate::motion::BarsMotion::default(),
      artist_motion: crate::motion::ArtistMotion::default(),
      clock: crate::clock::Clock::default(),
      focused: true,
      update: updates::UpdateState::default(),
      releases_checking: false,
      stats: ListenStats::default(),
      stats_touched: false,
      rules_print: None,
      months: ListenMonths::default(),
      months_touched: false,
      journal: Journal::default(),
      // A test never asks the system.
      #[cfg(not(test))]
      gestures: Gestures::system(),
      #[cfg(test)]
      gestures: Gestures::new(Arc::new(crate::system::idle::tests::Fake::default())),
      scripted: false,
      reserve: Reserve::default(),
      taste: Taste::default(),
      listen: None,
      #[cfg(test)]
      told: Vec::new(),
      history_added: None,
      blind: None,
      install: update_install::InstallState::default(),
      update_notice_closed: false,
      plugins: crate::plugins::PluginsState::default(),
      import: ImportState::default(),
      jam: None,
      resume: crate::resume::ResumeTracker::default(),
      unique: 0,
    }
  }

  /// Gives the saved data to the application.
  #[must_use]
  pub fn with_data(mut self, data: UserData) -> Self {
    self.set_player_shuffle(data.shuffle);
    self.player.repeat = data.repeat;
    self.player.crossfade = data.crossfade;
    self.data = data;
    self.refresh_orders();
    self
  }

  pub(crate) const fn next_unique(&mut self) -> u64 {
    self.unique += 1;
    self.unique
  }

  /// Enables the development screen and opens it.
  #[must_use]
  pub fn with_dev(mut self) -> Self {
    self.dev = Some(DevState::default());
    self.screen = Screen::Dev;
    self
  }

  /// Hovered controls that left the view send no exit (`motion::take_gone`): their hover ends before any
  /// nouveau message.
  pub fn forget_gone_controls(&mut self) {
    for key in crate::motion::take_gone() {
      self.ui.controls.forget(key);
    }
  }

  /// Applies a message. No I/O here. Without a choice on the import screen, writes are held back.
  pub fn update(&mut self, message: Message) -> Vec<Effect> {
    self.forget_gone_controls();
    let resume_watch = Self::may_change_queue(&message).then(|| crate::resume::Watch::of(&message));
    // A position, four times a second, moves nothing of what follows.
    let next_may_change =
      resume_watch.is_some() && !matches!(message, Message::Audio(AudioEvent::Position(_)));
    let track_before = self.player.track_gen;
    let queue_before = self.player.queue_gen;
    let shuffle_before = self.player.shuffle;
    let place_before = self.player.index;
    let data_before = self.data_generation;
    let mut effects = self.dispatch(message);
    // The masked track left the player by a way that does not start another: the game cannot go on.
    if self.blind_active()
      && !self.jam_is_guest()
      && self
        .player
        .current
        .as_ref()
        .is_none_or(|track| !crate::blind_test::is_masked(track))
    {
      effects.extend(self.blind_abort());
    }
    let mut effects = self.jam_after_update(effects);
    effects.extend(self.jam_ask_invite());
    let replaced = self.player.queue_gen != queue_before;
    if self.player.track_gen != track_before
      || replaced
      || (self.player.shuffle != shuffle_before && self.player.index != place_before)
    {
      effects.extend(self.next_up_moved(place_before, replaced));
    }
    if self.player.track_gen != track_before {
      effects.extend(self.offline_track_changed());
    }
    if self.data_generation != data_before && !self.data.offline_lists.is_empty() {
      effects.push(Effect::OfflineSettleLater(self.data_generation));
    }
    if let Some(watch) = resume_watch {
      let saves = self.resume_after(watch, &effects);
      effects.extend(saves);
      // The one place where a prepared track is cancelled.
      effects.extend(self.check_ahead());
    }
    // After everything that reads the requests for a stream.
    self.serve_ready(&mut effects);
    if self.player.track_gen != track_before {
      self.await_first_sound(&effects);
    }
    if next_may_change {
      self.check_ready();
    }
    self.track_play_wait();
    self.track_shape_spinners();
    self.track_home_spinner();
    self.track_bars();
    self.track_playbar();
    self.sync_theme(self.now);
    self.close_expanded_without_track();
    effects.extend(self.forget_expired_undo());
    self
      .offline
      .settle_memo(self.data_generation, self.ui.playlist_id.as_deref());
    self.shuffle_step();
    effects.extend(self.taste_step());
    self.suspend_writes(effects)
  }

  /// The song that plays is no longer at `before`: "Next up" follows it, unless it was scrolled away from it or the new
  /// song was clicked there. Another list became the queue (`replaced`): shown from its song. A row being dragged keeps
  /// its place.
  fn next_up_moved(&mut self, before: Option<usize>, replaced: bool) -> Option<Effect> {
    let index = self.player.index;
    let jumped = self.ui.next.jumped.take();
    if let Some(press) = self.ui.press.filter(|press| press.list == ListId::Queue) {
      // Releasing the pressed row would move the track now playing.
      if index == Some(press.from) {
        self.ui.press = None;
      }
      return None;
    }
    if !replaced {
      if index.is_some() && jumped == index {
        return None;
      }
      let list = self.ui.list(ListId::Queue);
      let row = list.row_height;
      let end = (self.player.queue.len() as f32 * row - list.viewport_height).max(0.0);
      let offset = list.offset.min(end);
      let top = |at: usize| at as f32 * row;
      let on_screen =
        |at: usize| top(at) + 1.0 >= offset && top(at) + row <= offset + list.viewport_height + 1.0;
      let followed = before.is_some_and(|at| (top(at).min(end) - offset).abs() < 1.5 * row);
      let lost = before.is_some_and(on_screen) && !index.is_some_and(on_screen);
      if !followed && !lost {
        return None;
      }
    }
    self.next_up_from_current()
  }

  /// "Next up" with the song that plays at its top, what was heard above it.
  pub(crate) fn next_up_from_current(&mut self) -> Option<Effect> {
    let mut list = self.ui.list(ListId::Queue);
    list.offset = self.player.index.unwrap_or(0) as f32 * list.row_height;
    self.ui.lists.insert(ListId::Queue, list);
    (self.seen_view() == SidePanel::Next).then_some(Effect::NextUpScroll(list.offset))
  }

  /// After a move or a resize, see [`WindowTracker::maximized_query`].
  fn maximized_query(&mut self) -> Vec<Effect> {
    match self.window.maximized_query(Instant::now()) {
      MaximizedQuery::Ask => vec![Effect::QueryMaximized],
      MaximizedQuery::CheckAfter(delay) => vec![Effect::CheckMaximizedLater(delay)],
      MaximizedQuery::Skip => Vec::new(),
    }
  }

  pub(crate) fn dispatch(&mut self, message: Message) -> Vec<Effect> {
    match message {
      Message::WindowOpened { position, size } => {
        if let Some(position) = position {
          self.window.moved(position);
        }
        self.window.resized(size);
        let mut effects = vec![Effect::QueryScale];
        if self.window.reopened {
          return effects;
        }
        effects.extend(self.startup_tools());
        effects.extend(self.on_show(self.screen));
        effects.extend(self.keep_graphics.take().map(Effect::KeepGraphics));
        if self.dev.is_some() {
          effects.extend([Effect::ListDevices, Effect::ListThemes]);
        }
        // Mixing, yt-dlp, sound, proxy, home and language: after the import screen choice, if there is one.
        effects.extend(self.start_or_hold());
        effects
      }
      Message::WindowMoved(position) => {
        // iced divides it by the scale of the interface too, which the position it is asked for ignores.
        let scale = self.scale_factor();
        self
          .window
          .moved(Point::new(position.x * scale, position.y * scale));
        self.maximized_query()
      }
      Message::WindowResized(size) => {
        self.window.resized(size);
        if !self.panel_floats() {
          self.lyrics.side_over = SidePanel::Closed;
        }
        self.lyrics.reported_viewport = None;
        self.relayout();
        self.maximized_query()
      }
      Message::WindowFocused(focused) => {
        self.focused = focused;
        self.now_count()
      }
      Message::WindowRescaled(scale) => {
        self.window.scale = Some(scale);
        Vec::new()
      }
      Message::ScaleKnown(scale) => {
        let restored = self.window.rescale_for_restore(scale);
        if self.window.first_launch {
          return vec![Effect::QueryMonitorSize];
        }
        let mut effects = match restored {
          Some((position, size)) => vec![Effect::ApplyBounds(position, size)],
          None => self.maximized_query(),
        };
        effects.push(Effect::QueryMonitorSize);
        effects
      }
      Message::MonitorSizeKnown(screen) => {
        let mut saved = Vec::new();
        // On a wide screen the default size leaves a third of the page empty.
        if self.window.first_launch
          && self.settings.ui_scale == DEFAULT_UI_SCALE
          && screen.is_some_and(|screen| screen.width > WIDE_SCREEN)
        {
          self.settings.ui_scale = WIDE_SCREEN_UI_SCALE;
          saved = self.save_settings();
        }
        self.window.ui_scale = Some(self.scale_factor());
        let mut restored = self.window.screen_known(screen);
        if self.window.first_launch {
          restored = Some(self.window.first_launch_bounds(screen));
        }
        // Compact mode has its own minimum: leaving it applies this one.
        let minimum = self
          .window
          .mini
          .is_none()
          .then(|| Effect::SetMinSize(self.window.minimum()));
        let bounds = restored.map(|(position, size)| Effect::ApplyBounds(position, size));
        saved.into_iter().chain(minimum).chain(bounds).collect()
      }
      Message::MaximizedCheckDue => {
        if self.window.maximized_check(Instant::now()) {
          vec![Effect::QueryMaximized]
        } else {
          Vec::new()
        }
      }
      Message::MaximizedState(is_maximized) => {
        self.window.maximized_state(is_maximized);
        Vec::new()
      }
      Message::CloseRequested | Message::Chrome(chrome::Action::Close) => {
        vec![Effect::QueryCloseState]
      }
      Message::CloseStateKnown {
        is_maximized,
        is_full_screen,
      } => {
        let mut effects = Vec::new();
        // Best effort: the process may end before sending, guests then leave after three attempts.
        if self.jam.is_some() {
          effects.push(Effect::JamSend(crate::jam::JamOut::Stop));
        }
        effects.extend(self.close_listen(End::Stop));
        if self.stats_touched || !self.stats.is_empty() {
          effects.push(Effect::CloseListenStats(Box::new(self.stats.clone())));
        }
        if self.months_touched || !self.months.is_empty() {
          effects.push(Effect::CloseListenMonths(Box::new(self.months.clone())));
        }
        effects.extend(self.close_listen_log());
        effects.extend(self.forget_open_listen());
        if let Some(reserve) = self.reserve.close_copy() {
          effects.push(Effect::CloseReserve(Box::new(reserve)));
        }
        effects.extend(self.close_taste());
        effects.push(Effect::SaveWindowAndExit(
          self.window.closing_state(is_maximized, is_full_screen),
          Some(Box::new(self.data.clone())),
        ));
        effects
      }
      Message::ListenLogRead(read) => self.listen_log_read(*read),
      Message::ListenLogReplaced => {
        self.taste_release();
        Vec::new()
      }
      Message::ListensForgotten(gone) => {
        self.listens_forgotten(gone);
        Vec::new()
      }
      Message::Taste(done) => self.taste_done(*done),
      Message::ListenLogImported(from, done) => self.past_imported(from, done),
      Message::ListenLogRolled(moved) => {
        self.listen_log_rolled(&moved);
        Vec::new()
      }
      Message::Jam(message) => self.update_jam(message),
      Message::Settings(message) => self.update_settings(message),
      Message::Plugin(message) => self.update_plugins(message),
      Message::Editor(message) => self.update_editor(message),
      Message::BlindTest(message) => self.update_blind(message),
      Message::ThemeEditor(message) => self.update_theme_editor(message),
      Message::AudioPrefs(message) => self.update_audio(message),
      Message::Manage(message) => self.update_manage(message),
      Message::Import(message) => self.update_import(message),
      Message::Download(message) => self.update_download(message),
      Message::Chrome(action) => vec![Effect::Chrome(action)],
      Message::ToggleMainAlwaysOnTop => {
        self.settings.main_always_on_top = !self.settings.main_always_on_top;
        vec![
          self.main_level_effect(),
          Effect::SaveSettings(Box::new(self.settings.clone())),
        ]
      }
      Message::SetThemeMode(mode) => {
        self.settings.theme_mode = mode;
        if self.settings.native_theme.is_none() {
          self.refresh_theme();
        }
        self.save_and_sync_cover()
      }
      Message::CoverBytes(bytes) if self.follows_cover() => vec![Effect::ExtractCover(bytes)],
      Message::CoverBytes(_) => Vec::new(),
      Message::CoverColor(source) => {
        if self.follows_cover() {
          self.set_theme(ActiveTheme::from_cover(source, &self.settings));
        }
        Vec::new()
      }
      Message::SelectThemeFile(id) => vec![Effect::LoadThemeFile(id)],
      Message::ThemeFileLoaded(id, Ok(loaded)) => {
        self.last_theme_error = None;
        self.settings.native_theme = Some(id.clone());
        self.set_theme(ActiveTheme::from_file(id, *loaded));
        vec![Effect::SaveSettings(Box::new(self.settings.clone()))]
      }
      Message::ThemeFileLoaded(_, Err(reason)) => {
        self.last_theme_error = Some(reason);
        Vec::new()
      }
      Message::ClearThemeFile => {
        self.settings.native_theme = None;
        self.set_theme(ActiveTheme::from_accent(&self.settings));
        self.save_and_sync_cover()
      }
      Message::SetLanguage(lang) => {
        self.settings.ui_lang.clone_from(&lang);
        vec![
          Effect::LoadLanguage(lang),
          Effect::SaveSettings(Box::new(self.settings.clone())),
        ]
      }
      Message::LanguageLoaded(i18n) => {
        if i18n.lang() == self.settings.ui_lang {
          self.i18n = i18n;
          self.ui.explore.choices = crate::explore::country_choices(&self.i18n);
        }
        Vec::new()
      }
      Message::Navigate(screen) => {
        if screen == self.screen {
          return Vec::new();
        }
        if self.back_stack.len() == MAX_BACK_STACK {
          self.back_stack.remove(0);
        }
        self.back_stack.push(self.screen);
        let mut effects = self.show(screen);
        effects.extend(self.on_show(screen));
        if screen == Screen::Settings {
          effects.extend(self.settings_opened());
        }
        effects
      }
      Message::Back => match self.back_stack.pop() {
        Some(screen) => {
          let mut effects = self.show(screen);
          effects.extend(self.on_show(screen));
          effects
        }
        None if self.screen == Screen::Settings => {
          let mut effects = self.show(Screen::Home);
          effects.extend(self.on_show(Screen::Home));
          effects
        }
        None => Vec::new(),
      },
      Message::Audio(event) => self.audio_event(event),
      Message::Core(event @ CoreEvent::SpotifyLogin { .. }) => {
        self.last_core_event = Some(event.clone());
        self.login_event(&event)
      }
      Message::Neighbours(reply) => self.neighbours_reply(reply),
      Message::Core(CoreEvent::Neighbours(panel)) => self.neighbours_page(&panel),
      Message::Core(event) => {
        self.last_core_event = Some(event);
        Vec::new()
      }
      Message::LoadFile(path) => {
        self.playback = Playback {
          is_playing: true,
          device: self.playback.device.take(),
          ..Playback::default()
        };
        vec![Effect::AudioLoad(path)]
      }
      Message::OpenMenu(menu) => {
        self.menu = Some(*menu);
        self.menu_leaving = None;
        if self.overlay_motion.enabled {
          // Outside animation, `now` dates from the last frame: the fade starts from the real instant.
          self.now = Instant::now();
          self.overlay_motion.open_menu(self.now);
        }
        vec![Effect::FocusOverlay]
      }
      Message::CloseMenu => {
        self.close_menu();
        self.restore_focus_effects()
      }
      Message::MenuChoose(message) => {
        self.close_menu();
        let mut effects = self.restore_focus_effects();
        effects.extend(self.update(*message));
        effects
      }
      Message::OpenDialog(dialog, action) => {
        self.jam_requeue_invite();
        self.dialog = Some(dialog);
        self.dialog_action = action;
        vec![Effect::FocusOverlay]
      }
      Message::CloseDialog => {
        self.dialog = None;
        self.dialog_action = None;
        self.restore_focus_effects()
      }
      Message::ConfirmDialog => {
        self.dialog = None;
        let mut effects = self.restore_focus_effects();
        if let Some(action) = self.dialog_action.take() {
          effects.extend(self.update(*action));
        }
        effects
      }
      Message::ShowToast(message, kind, duration) => {
        let translated = self.i18n.t(&message);
        // Outside animation, `now` dates from the last frame: the appearance starts from the real instant.
        self.now = Instant::now();
        let effects = toast_timer(self.toasts.push(&translated, kind, duration));
        self.toasts.stamp(self.now);
        effects
      }
      // Duration end or click: the `.leaving` exit starts, removal follows at an animation frame (`toast_frame`).
      Message::ToastExpired(id) => {
        self.now = Instant::now();
        self.toasts.begin_leave(id, self.now);
        Vec::new()
      }
      Message::ToastTimeout(id, generation, at) => {
        self.toasts.timeout(id, generation, at);
        Vec::new()
      }
      Message::ToastHover(id, true, at) => {
        self.toasts.hover_enter(id, at);
        Vec::new()
      }
      Message::ToastHover(id, false, at) => toast_timer(self.toasts.hover_leave(id, at)),
      Message::Undo(generation) => self.undo_removal(generation),
      Message::UndoLast => self.undo_last(),
      Message::Escape => self.escape(),
      Message::FocusMove { back } => {
        let in_overlay = self.menu.is_some() || self.dialog.is_some();
        vec![if back {
          Effect::FocusPrevious { in_overlay }
        } else {
          Effect::FocusNext { in_overlay }
        }]
      }
      // Import screen without a choice: no keyboard playback, no search (so no network request).
      Message::Shortcut(_)
      | Message::Ui(UiMessage::FocusSearch)
      | Message::Player(
        PlayerMessage::TogglePlay
        | PlayerMessage::Next
        | PlayerMessage::Prev
        | PlayerMessage::SeekBy(_)
        | PlayerMessage::VolumeBy(_),
      ) if self.import_waiting() => Vec::new(),
      Message::Dev(message) => dev::update(self, message),
      Message::Ui(message) => self.update_ui(message),
      Message::Offline(message) => self.offline_message(message),
      Message::Player(message) => {
        if !self.scripted && by_hand(&message) {
          self.gestures.command(self.clock.ms());
        }
        self.update_player(message)
      }
      Message::ImageLoaded(key, result) => {
        match result {
          Ok(decoded) => {
            self
              .images
              .insert(key.clone(), Arc::unwrap_or_clone(decoded));
            if images::FULL_SIZES.contains(&key.size) {
              let keep = self.wanted_images();
              self.images.release_full(&keep);
            } else if key.size == images::SIZE_BANNER {
              let keep = self.wanted_images();
              self.images.release_size(images::SIZE_BANNER, &keep);
            }
            self.share_cover_settled(&key);
          }
          Err(reason) => {
            tracing::debug!(%reason, "pochette");
            let (url, now) = (key.url.clone(), Instant::now());
            self.images.failed(key.clone(), now);
            self.share_cover_settled(&key);
            let mut effects = self.cover_fallback_effects(&url);
            effects.extend(self.images.retry_in(now).map(Effect::RetryImages));
            return effects;
          }
        }
        Vec::new()
      }
      // The request for images that follows every message does the rest.
      Message::RetryImages => Vec::new(),
      Message::PackedLoaded(key, loaded) => {
        let (decoded, jpeg) = Arc::unwrap_or_clone(loaded);
        self.images.insert_packed(key, decoded, Some(jpeg));
        Vec::new()
      }
      Message::Lyrics(message) => self.update_lyrics(message),
      Message::Share(message) => self.update_share(message),
      Message::BlurReady(key, decoded) => {
        self.blur_ready(&key, decoded.map(Arc::unwrap_or_clone));
        Vec::new()
      }
      Message::ForWindow(_, inner) => self.update(*inner),
      Message::Shortcut(_) if self.dialog.is_some() || self.ui.modal.is_some() => Vec::new(),
      Message::Shortcut(message) => self.update(*message),
      Message::ScenePause => self.update(Message::Player(PlayerMessage::TogglePlay)),
      Message::ReleaseCheck => self.release_check_tick(),
      Message::UpdateCheck if self.update != updates::UpdateState::Checking => {
        self.update = updates::UpdateState::Checking;
        vec![Effect::CheckUpdate]
      }
      Message::UpdateCheck => Vec::new(),
      // Nothing goes out before the choice of a first import; a check asked by hand stands for this one.
      Message::UpdateLaunchCheck
        if self.update == updates::UpdateState::Idle && !self.import_waiting() =>
      {
        self.update(Message::UpdateCheck)
      }
      Message::UpdateLaunchCheck => Vec::new(),
      Message::UpdateNoticeClose => {
        self.update_notice_closed = true;
        Vec::new()
      }
      Message::UpdateChecked(result) => {
        self.update = match result {
          Ok(outcome) => updates::UpdateState::Done(outcome),
          Err(error) => updates::UpdateState::Failed(error),
        };
        Vec::new()
      }
      Message::UpdateInstall
        if update_install::can_install()
          && matches!(
            self.install,
            update_install::InstallState::Idle | update_install::InstallState::Failed(_)
          ) =>
      {
        match &self.update {
          updates::UpdateState::Done(updates::Outcome::Available(release)) => {
            self.install = update_install::InstallState::Downloading(0);
            vec![Effect::InstallUpdate(release.clone())]
          }
          _ => Vec::new(),
        }
      }
      Message::UpdateInstall => Vec::new(),
      Message::UpdateInstallEvent(event) => {
        self.install = match event {
          update_install::InstallEvent::Progress(percent) => {
            update_install::InstallState::Downloading(percent)
          }
          update_install::InstallEvent::Verifying => update_install::InstallState::Verifying,
          update_install::InstallEvent::Launched => update_install::InstallState::Launched,
          update_install::InstallEvent::Failed(error) => {
            update_install::InstallState::Failed(error.message(&self.i18n))
          }
        };
        Vec::new()
      }
      Message::ToggleMiniMode => {
        if self.window.enter_mini() {
          let mut effects = vec![Effect::EnterMiniWindow];
          // `toggleMiniWindow` reopens the lyrics if they were shown.
          if self.window.mini_lyrics {
            let (min, size) = self.window.mini_lyrics_bounds(MINI_SIZE);
            effects.push(Effect::ResizeMini(min, size));
          }
          effects
        } else {
          self
            .window
            .leave_mini()
            .map_or_else(Vec::new, |(position, size, maximized)| {
              let minimum = self.window.minimum();
              vec![Effect::LeaveMiniWindow(position, size, maximized, minimum)]
            })
        }
      }
      Message::ToggleMiniLyrics => self
        .window
        .toggle_mini_lyrics()
        .map_or_else(Vec::new, |(min, size)| vec![Effect::ResizeMini(min, size)]),
      Message::OpenReleasePage => match &self.update {
        updates::UpdateState::Done(updates::Outcome::Available(release)) => {
          vec![Effect::OpenUrl(release.url.clone())]
        }
        _ => Vec::new(),
      },
      Message::OpenSupportPage => vec![Effect::OpenUrl(SUPPORT_URL.to_string())],
      Message::ProbeFrame
      | Message::BenchFrame(_)
      | Message::AnimationFrame(_)
      | Message::System(_)
      | Message::MainHandle(_)
      | Message::ReleaseHidden(_)
      | Message::HiddenRead(..)
      | Message::SystemCover(..)
      | Message::NoOp => Vec::new(),
    }
  }

  /// Leaves the colors on screen for those of `theme`, all together: with the blurred background when a cover brings
  /// them, faster when they come from the settings. The only way to change the theme.
  pub(crate) fn set_theme(&mut self, theme: ActiveTheme) {
    let another_cover =
      matches!(theme.source, ThemeSource::Cover(_)) && theme.source != self.theme.source;
    let timing = if another_cover {
      crate::motion::THEME_COVER
    } else {
      crate::motion::THEME_SET
    };
    if self.theme_fade.enabled {
      self.now = Instant::now();
    }
    let shown = self.theme.scheme;
    self.theme_fade.start(shown, theme.scheme, self.now, timing);
    self.theme = theme;
    self.sync_theme(self.now);
  }

  /// Puts the colors of the fade at `at` in the theme, the one place every screen reads them from.
  pub fn sync_theme(&mut self, at: Instant) {
    if let Some(colors) = self.theme_fade.step(at) {
      self.theme = self.theme.clone().in_colors(colors);
    }
  }

  /// Dates the start and end of the playback wait, for the spinner debounce.
  fn track_play_wait(&mut self) {
    let waiting = self.player.loading || self.playback.buffering;
    if waiting != self.play_wait.since.is_some() {
      self.now = Instant::now();
      self.play_wait.track(waiting, self.now);
    }
  }

  /// At least one `.m3-btn-shape-spinner:not(.hidden)` exists at `now`: the search loader, which stays in place on
  /// the error whatever the view, or `#playbar-spinner` once the 500 ms debounce has passed. The equivalents of the buttons
  /// "Checking..." and "Signing in...", of the `#tvk-play-spinner` and of the download spinner do not exist in riff-rs.
  #[must_use]
  pub fn shape_spinners_shown(&self, now: Instant) -> bool {
    let page = self.ui.search.page();
    page.loading || page.loading_more || page.error.is_some() || self.play_wait.spinner_shown(now)
  }

  /// Dates the appearance and disappearance of the shaped spinner loop, on the `App` clock.
  fn track_shape_spinners(&mut self) {
    if self.shape_spinners_shown(self.now) != self.shape_loop.shown() {
      self.now = Instant::now();
      self.sync_shape_loop(self.now);
    }
  }

  /// Aligns the shaped spinner loop with what is shown at `at`.
  pub fn sync_shape_loop(&mut self, at: Instant) {
    if self.shape_spinners_shown(at) {
      self.shape_loop.show(at);
    } else {
      self.shape_loop.hide(at);
    }
  }

  /// Common set for all shaped spinners on the `App` clock.
  #[must_use]
  pub fn shape_pose(&self) -> crate::visuals::spinner::Pose {
    self.shape_loop.pose(
      self.spinner_seed,
      crate::visuals::spinner::PROFILES.len(),
      self.epoch,
      self.now,
    )
  }

  /// Dates the appearance, disappearance and recreation of the circular home spinners. Both clocks read the same
  /// instant: spinners born from the same render (`renderSpotifyHome`) share their start.
  fn track_home_spinner(&mut self) {
    if !self.home_spinner.enabled {
      return;
    }
    let trending = crate::screens::home::trending_spinner_shown(self);
    let made = crate::screens::home::for_you_spinner_shown(self);
    let changed = |clock: &crate::motion::SpinnerClock, shown| shown != clock.running();
    if changed(&self.home_spinner, made) || changed(&self.trending_spinner, trending) {
      self.now = Instant::now();
      self.home_spinner.track(made, self.now);
      self.trending_spinner.track(trending, self.now);
    }
  }

  /// Dates the start of the equalizer bars (track started) and their pauses: `body.is-playing` follows playback, `body.app-paused` the hidden window.
  fn track_bars(&mut self) {
    if !self.bars_motion.enabled {
      return;
    }
    let running = self.playback.is_playing && !self.is_minimized();
    let at = Instant::now();
    if self.bars_motion.track(self.player.token, running, at) {
      self.now = at;
    }
  }

  /// Track list shown by the screen, the only one carrying `.track-row`.
  fn track_list_of(&self) -> Option<ListId> {
    match self.screen {
      Screen::Album => Some(ListId::Album),
      Screen::Artist => Some(ListId::Artist),
      Screen::History => Some(ListId::History),
      Screen::Library => Some(ListId::Local),
      Screen::Listening => Some(ListId::Listening),
      Screen::Liked => Some(ListId::Favorites),
      Screen::PlaylistDetail => Some(ListId::Playlist),
      Screen::Search => Some(ListId::Search),
      _ => None,
    }
  }

  /// A row built from the screen carries `.playing`: its equalizer bars are on screen.
  fn playing_row_shown(&self) -> bool {
    let (Some(current), Some(list)) = (self.player.current.as_ref(), self.track_list_of()) else {
      return false;
    };
    // The artist page is not virtual: all its rows are built.
    let playing = |list: ListId, index: usize| {
      self
        .list_track(list, index)
        .is_some_and(|track| current.is_same(track, &self.data.platform))
    };
    if list == ListId::Artist {
      return [ListId::Artist, ListId::ArtistVideos]
        .into_iter()
        .any(|list| (0..self.list_len(list)).any(|index| playing(list, index)));
    }
    self.visible_rows(list).any(|index| playing(list, index))
  }

  /// Heights of the four bars of the current row at `App::now` (fractions of `.sp-playing-bars`).
  #[must_use]
  pub fn bar_heights(&self) -> [f32; 4] {
    self
      .bars_motion
      .heights(self.now, self.playback.is_playing && !self.is_minimized())
  }

  /// The equalizer bars move and are on screen: the frame subscription must run.
  #[must_use]
  pub fn bars_animating(&self) -> bool {
    !crate::motion::Gate::BOTH.instant()
      && self.bars_motion.running(self.now, self.playback.is_playing)
      && self.playing_row_shown()
  }

  /// Track rows recreated: their bars restart from zero (`highlightPlayingRow` after `renderTracks`).
  fn restart_bars(&mut self) {
    if self.bars_motion.enabled {
      let running = self.playback.is_playing && !self.is_minimized();
      self.bars_motion.restart(self.now, running);
    }
  }

  /// The newer version the home tells about.
  pub(crate) fn update_notice(&self) -> Option<&updates::Release> {
    match &self.update {
      updates::UpdateState::Done(updates::Outcome::Available(release))
        if !self.update_notice_closed =>
      {
        Some(release)
      }
      _ => None,
    }
  }

  /// Displayed notification, at the top center of the window.
  pub(crate) fn toast_layer(&self) -> Option<Element<'_, Message>> {
    let toast = self.toasts.active.as_ref()?;
    let scheme = &self.theme.scheme;
    let rgb = |color: Rgb| Color::from_rgb8(color.red, color.green, color.blue);
    let undo = toast
      .undo
      .map(|generation| (self.i18n.t("Undo"), Message::Undo(generation)));
    let colors = toast::Colors {
      background: rgb(scheme.surface_container_highest),
      text: rgb(scheme.on_surface),
      primary: rgb(scheme.primary),
      error: rgb(scheme.error),
    };
    let target = undo
      .as_ref()
      .and_then(|(label, on_undo)| toast::undo_target(toast, self.now, label, on_undo.clone()));
    let shown = container(toast::view(
      toast,
      self.now,
      colors,
      Message::ToastExpired(toast.id),
      Message::ToastHover,
      undo,
    ))
    .width(Fill)
    .height(Fill)
    .align_x(Horizontal::Center)
    .align_y(Vertical::Top);
    // Always a stack for an undo toast: the control comes and goes without resetting the canvas.
    Some(match toast.undo {
      Some(_) => stack![shown].extend(target).into(),
      None => shown.into(),
    })
  }

  /// Animation frame: removes the notification whose exit is done and starts the next one's timer.
  pub(crate) fn toast_frame(&mut self, at: Instant) -> Vec<Effect> {
    let mut effects = toast_timer(self.toasts.finish_leaving(at));
    // Frames do not go through `update`: an undo offer can end here.
    effects.extend(self.forget_expired_undo());
    effects
  }

  /// Escape closes the top layer, then the notification, then removes focus.
  fn escape(&mut self) -> Vec<Effect> {
    if self.cancel_playlist_drag() {
      return Vec::new();
    }
    if self.close_menu() {
      return self.restore_focus_effects();
    }
    if self.dialog.take().is_some() {
      self.dialog_action = None;
      return self.restore_focus_effects();
    }
    if let Some(effects) = self.dismiss_modal() {
      return effects;
    }
    if self.ui.editor.is_some() {
      return self.update_editor(crate::code_editor::EditorMessage::Close);
    }
    if let Some(effects) = self.escape_lyrics() {
      return effects;
    }
    if let Some(effects) = self.close_expanded() {
      return effects;
    }
    // Without a track the column over the page is not drawn: Escape forgets it and goes on.
    let over = std::mem::replace(&mut self.lyrics.side_over, SidePanel::Closed);
    let tool = self.panel_floats() && self.ui.side_tool.take().is_some();
    if tool || (over != SidePanel::Closed && self.player.current.is_some()) {
      return Vec::new();
    }
    if let Some(id) = self.toasts.active.as_ref().map(|toast| toast.id) {
      let effects = toast_timer(self.toasts.dismiss(id));
      self.now = Instant::now();
      self.toasts.stamp(self.now);
      return effects;
    }
    if self.clear_selection() {
      return Vec::new();
    }
    if let Some(effects) = self.escape_search() {
      return effects;
    }
    if matches!(
      self.screen,
      Screen::Album
        | Screen::Artist
        | Screen::Listening
        | Screen::Settings
        | Screen::Mood
        | Screen::BlindTest
    ) {
      return self.update(Message::Back);
    }
    vec![Effect::Unfocus]
  }

  /// Closes the menu: it fades out in place (180 ms) in the running application. False if there was none.
  pub(crate) fn close_menu(&mut self) -> bool {
    let Some(menu) = self.menu.take() else {
      return false;
    };
    if self.overlay_motion.enabled {
      self.now = Instant::now();
      self.overlay_motion.close_menu(self.now);
      self.menu_leaving = Some(menu);
    }
    true
  }

  /// Gives focus back to the widget that had it before the overlay.
  pub(crate) fn restore_focus_effects(&mut self) -> Vec<Effect> {
    vec![Effect::RestoreFocus(self.ui.saved_focus.take())]
  }

  /// Rows recreated by `renderTracks` or `createTrackRow`: `m3FadeUp` restarts from the real instant (see `show`).
  /// No effect if `screen` is not the displayed screen: a late response does not replay another screen's list.
  pub(crate) fn entered_rows(&mut self, screen: Screen) {
    if self.entry_motion.enabled && self.screen == screen {
      self.now = Instant::now();
      self.entry_motion.plain = Some(self.entry_plain(screen));
      self.entry_motion.start_rows(self.now);
      self.restart_bars();
    }
  }

  /// Rows appended at the end of the list by "load more": only the new ones animate, from rank `first`.
  pub(crate) fn entered_more_rows(&mut self, screen: Screen, first: usize) {
    if self.entry_motion.enabled && self.screen == screen {
      self.now = Instant::now();
      self.entry_motion.plain = Some(self.entry_plain(screen));
      self.entry_motion.start_more(self.now, first);
    }
  }

  /// False for messages that never touch the queue (animation frames, mouse, scrolling, window): the queue is not hashed for them.
  fn may_change_queue(message: &Message) -> bool {
    !matches!(
      message,
      Message::AnimationFrame(_)
        | Message::ProbeFrame
        | Message::BenchFrame(_)
        | Message::WindowMoved(_)
        | Message::WindowResized(_)
        | Message::BlurReady(..)
        | Message::ImageLoaded(..)
        | Message::PackedLoaded(..)
        | Message::RetryImages
        | Message::ToastExpired(_)
        | Message::ToastTimeout(..)
        | Message::ToastHover(..)
        | Message::Core(_)
        | Message::Neighbours(_)
        | Message::WindowFocused(_)
        | Message::Ui(
          UiMessage::PanelMoved
            | UiMessage::SidebarDragMoved(_)
            | UiMessage::Folder(crate::folders::FolderMessage::DragMoved(_))
            | UiMessage::CardHover(..)
            | UiMessage::HomeHover(..)
            | UiMessage::ControlHover(..)
            | UiMessage::SearchScrolled(..)
            | UiMessage::HomeRowScrolled(..)
            | UiMessage::HomeRowSeen(..)
            | UiMessage::Now(_)
            | UiMessage::RowEntered(..)
            | UiMessage::RowRested(_)
            | UiMessage::RowLeft(..)
            | UiMessage::HistoryHover(_)
            | UiMessage::ListScrolled(..)
            | UiMessage::Explore(
              ExploreMessage::Scrolled(_)
                | ExploreMessage::Resized { .. }
                | ExploreMessage::StripScrolled(..)
                | ExploreMessage::MoodStripScrolled(..)
            )
        )
    )
  }

  /// Entry veil: only the plain page background, decided from the halo of the arriving screen (`hero_url_on`) and not
  /// from `visuals.hero_bg`, which keeps the halo of the left screen until the next `sync_layers`.
  pub(crate) fn entry_plain(&self, screen: Screen) -> bool {
    !self.has_backdrop() && self.hero_url_on(screen).is_none()
  }

  /// Results artist card rewritten by `fetchArtistCardForSearch`.
  pub(crate) fn entered_artist(&mut self) {
    if self.entry_motion.enabled && self.screen == Screen::Search {
      self.now = Instant::now();
      self.entry_motion.plain = Some(self.entry_plain(Screen::Search));
      self.entry_motion.start_artist(self.now);
    }
  }

  /// `showSettingsCategory`: the category section loses `cat-hidden` and replays `settingsIn`, unless it was already
  /// shown (the class does not change, the animation does not restart: opening the window on the last category, `04-reglages`).
  pub(crate) fn show_settings_category(&mut self, key: &str) {
    if self.settings.settings_cat == key {
      return;
    }
    if self.entry_motion.enabled {
      self.now = Instant::now();
      self.entry_motion.start_section(self.now);
    }
    key.clone_into(&mut self.settings.settings_cat);
  }

  /// Search error box recreated by `stopM3SearchLoaderWithError`.
  pub(crate) fn entered_error(&mut self) {
    if self.entry_motion.enabled && self.screen == Screen::Search {
      self.now = Instant::now();
      self.entry_motion.plain = Some(self.entry_plain(Screen::Search));
      self.entry_motion.start_error(self.now);
    }
  }

  /// Playlist choices recreated when the window opens.
  pub(crate) fn entered_picks(&mut self) {
    if self.entry_motion.enabled {
      self.now = Instant::now();
      self.entry_motion.start_picks(self.now);
    }
  }

  /// Click on a sidebar library tab: `renderSidebarLibraryFeed(true)` recreates the rows without `no-sb-anim`.
  pub(crate) fn entered_sidebar(&mut self) {
    if self.entry_motion.enabled {
      self.now = Instant::now();
      self.entry_motion.start_sidebar(self.now);
    }
  }

  fn show(&mut self, screen: Screen) -> Vec<Effect> {
    if self.view_motion.enabled || self.overlay_motion.enabled || self.artist_motion.enabled {
      // Outside animation, `now` dates from the last frame: the view starts from the real instant.
      self.now = Instant::now();
    }
    let mut effects = self.close_expanded().unwrap_or_default();
    self.ui.forget_row_focus();
    self.view_motion.navigate(self.screen, screen, self.now);
    self.ui.playlist_sort_open = false;
    // `renderFavoritesView`, `renderHistoryView`, `renderLocalView` and the playlists' `renderTracks` recreate the rows on each opening;
    // album and artist create them when the data arrives (`entered_rows`).
    if self.entry_motion.enabled
      && matches!(
        screen,
        Screen::Liked
          | Screen::Library
          | Screen::History
          | Screen::PlaylistDetail
          | Screen::Listening
      )
    {
      self.entry_motion.plain = Some(self.entry_plain(screen));
      self.entry_motion.start_rows(self.now);
      self.restart_bars();
    }
    self.overlay_motion.navigate(self.screen, screen, self.now);
    if screen == Screen::Artist && self.screen != Screen::Artist {
      // `#view-artist` leaves `display: none`: the shown panel and the visible badge replay their CSS animation.
      if self.entry_motion.enabled {
        self.entry_motion.plain = Some(self.entry_plain(screen));
      }
      self.artist_motion.start_pane(self.now);
      if self.ui.artist.verified && !self.ui.artist.loading {
        self.artist_motion.start_badge(self.now);
      }
    }
    self.screen = screen;
    if matches!(screen, Screen::Albums | Screen::Library) {
      // The scrollables restart at the top: the windows built from the old offsets would be empty.
      self.ui.saved_albums_view = None;
      self.ui.saved_albums_size = None;
      self.ui.local_albums_scroll = 0.0;
      self.ui.local_albums_width = None;
    }
    if screen == Screen::Playlists {
      self.ui.playlists_view = None;
      self.ui.playlists_size = None;
    }
    self.ui.search.history_open = false;
    // The field holds the search of the results page only: emptied on the way out, filled again on the way back.
    if screen == Screen::Search {
      self.ui.search.input.clone_from(&self.ui.search.query);
    } else {
      self.ui.search.input.clear();
    }
    // Six megabytes that only the page of an artist shows.
    if screen != Screen::Artist {
      self.images.release_size(images::SIZE_BANNER, &[]);
    }
    if screen.is_remembered() {
      self.settings.screen = screen;
      effects.push(Effect::SaveSettings(Box::new(self.settings.clone())));
    }
    effects
  }

  /// A failed now-playing cover is looked up again by artist and title, once per player token.
  fn cover_fallback_effects(&mut self, failed_url: &str) -> Vec<Effect> {
    let token = self.player.token;
    let Some(track) = self
      .player
      .current
      .as_ref()
      .filter(|track| !track.is_local() && track.thumb_url().as_deref() == Some(failed_url))
    else {
      return Vec::new();
    };
    if self
      .cover_fallback
      .as_ref()
      .is_some_and(|(done, _)| *done == token)
    {
      return Vec::new();
    }
    let effect = crate::update::track_cover_request(token, track);
    self.cover_fallback = Some((token, failed_url.to_string()));
    vec![effect]
  }

  pub(crate) fn follows_cover(&self) -> bool {
    matches!(
      self.settings.theme_mode,
      ThemeMode::Auto | ThemeMode::Immersive
    ) && self.settings.native_theme.is_none()
  }

  fn save_and_sync_cover(&self) -> Vec<Effect> {
    let mut effects = vec![Effect::SaveSettings(Box::new(self.settings.clone()))];
    if self.follows_cover()
      && !matches!(self.theme.source, ThemeSource::Cover(_))
      && let Some(url) = self.player.current.as_ref().and_then(|t| self.cover_of(t))
    {
      effects.push(Effect::FetchCover(url));
    }
    effects
  }

  /// True when the full-window immersive mode is active (no theme file, which takes precedence).
  #[must_use]
  pub fn immersive_active(&self) -> bool {
    self.settings.theme_mode == ThemeMode::Immersive && self.settings.native_theme.is_none()
  }

  /// True when a full-window backdrop (immersive or background image) replaces the plain background.
  #[must_use]
  pub fn has_backdrop(&self) -> bool {
    self.immersive_active() || self.settings.visual.has_background()
  }

  /// Opacity of the translucent panels in immersive mode (`0.0..=0.9`).
  #[must_use]
  pub fn immersive_panel_alpha(&self) -> f32 {
    f32::from(self.settings.immersive.panel_opacity.min(90)) / 100.0
  }

  /// Secondary buttons in light glass: an option of the immersive mode.
  #[must_use]
  pub fn glass_buttons(&self) -> bool {
    self.settings.immersive.glass_buttons && self.immersive_active()
  }

  /// Images to show on the current screen, most important first.
  #[must_use]
  pub fn wanted_images(&self) -> Vec<ImageKey> {
    // Riff data in memory but not yet consented: no image request before the choice.
    if self.import_waiting() {
      return Vec::new();
    }
    let mut wanted = Vec::new();
    let mut add = |url: Option<String>, size: u32| {
      if let Some(url) = url {
        wanted.push(ImageKey { url, size });
      }
    };
    // First, so that the budget never leaves it out.
    if let Some(crate::ui::Modal::ShareCard(window)) = &self.ui.modal
      && !window.cover_sharp
      && let Some(key) = &window.cover_key
    {
      add(Some(key.url.clone()), key.size);
    }
    add(
      self
        .player
        .current
        .as_ref()
        .and_then(|track| self.cover_of(track)),
      images::SIZE_CARD,
    );
    // The cover of the right answer, on the page of the game only.
    if self.screen == Screen::BlindTest {
      add(
        self.blind.as_ref().and_then(|game| game.cover.clone()),
        images::SIZE_CARD,
      );
    }
    // Large cover of the view in front: decoded only while it is shown, freed by `tvk_settled` or `expanded_settled`.
    let large = if self.lyrics.tvk_open {
      Some(self.tvk_cover_size())
    } else if self.expanded_shown() {
      Some(self.expanded_cover_size())
    } else {
      self.panel_cover_size()
    };
    if let Some(size) = large {
      add(
        self
          .player
          .current
          .as_ref()
          .and_then(|track| self.cover_of(track)),
        size,
      );
    }
    if let (Some(crate::ui::Modal::Download), Some(track)) =
      (&self.ui.modal, &self.ui.download.track)
    {
      add(track.thumb_url(), images::SIZE_CARD);
    }
    add(self.background_url().map(str::to_string), images::SIZE_HERO);
    let list = match self.screen {
      Screen::Liked => Some(ListId::Favorites),
      Screen::History => Some(ListId::History),
      Screen::Library => Some(ListId::Local),
      Screen::PlaylistDetail => Some(ListId::Playlist),
      Screen::Search => Some(ListId::Search),
      Screen::Album => Some(ListId::Album),
      Screen::Listening => Some(ListId::Listening),
      _ => None,
    };
    // The artist page is not virtual: all its rows are built.
    if self.screen == Screen::Artist {
      for list in [ListId::Artist, ListId::ArtistVideos] {
        for index in 0..self.list_len(list) {
          add(
            self
              .list_track(list, index)
              .and_then(|track| self.cover_of(track)),
            images::SIZE_ROW,
          );
        }
      }
    }
    let list = list.filter(|&list| !self.ui.plain_rows(list));
    if let Some(list) = list {
      for index in self.visible_rows(list) {
        add(
          self
            .list_track(list, index)
            .and_then(|track| self.cover_of(track)),
          images::SIZE_ROW,
        );
      }
    }
    add(self.ui.search.icon_cover.clone(), images::SIZE_ROW);
    // Bounded interface covers come before the cards of the screen: a long grid must not push them out of the cache budget.
    let mut feed = Vec::new();
    screen_chrome::feed_cover_urls(self, &mut feed);
    screen_chrome::next_up_cover_urls(self, &mut feed);
    feed
      .into_iter()
      .for_each(|url| add(Some(url), images::SIZE_ROW));
    if self.ui.search.history_open {
      let search = &self.ui.search;
      search
        .library
        .iter()
        .map(|(_, card)| card)
        .chain(&search.history)
        .for_each(|card| add(card.thumb.clone(), images::SIZE_ROW));
    }
    match self.screen {
      Screen::Home => {
        let mut urls = Vec::new();
        home_screen::song_cover_urls(self, &mut urls);
        urls
          .drain(..)
          .for_each(|url| add(Some(url), images::SIZE_ROW));
        let mut tiles = Vec::new();
        home_screen::cover_urls(self, &mut urls, &mut tiles);
        tiles
          .into_iter()
          .for_each(|url| add(Some(url), images::SIZE_TILE));
        urls
          .into_iter()
          .for_each(|url| add(Some(url), images::SIZE_GRID));
      }
      Screen::Albums => {
        let albums = &self.data.saved_albums;
        let view = self.ui.saved_albums_view;
        let size = self
          .ui
          .saved_albums_size
          .or_else(|| view.map(|view| iced::Size::new(view.width, view.height)));
        let shown = size.map_or(
          0..albums.len().min(crate::screens::albums::INITIAL_WANTED),
          |size| {
            let offset = view.map_or(0.0, |view| view.offset);
            crate::screens::albums::grid_window(size, albums.len(), offset).cards(albums.len())
          },
        );
        albums
          .iter()
          .skip(shown.start)
          .take(shown.len())
          .for_each(|album| add(album.cover.clone(), images::SIZE_GRID));
      }
      Screen::Playlists => {
        // The page lists the playlists that have an id.
        let lists: Vec<_> = self
          .data
          .playlists
          .iter()
          .filter(|playlist| playlist.id.is_some())
          .collect();
        let view = self.ui.playlists_view;
        let size = self
          .ui
          .playlists_size
          .or_else(|| view.map(|view| iced::Size::new(view.width, view.height)));
        let shown = size.map_or(
          0..lists.len().min(crate::screens::playlists::INITIAL_WANTED),
          |size| {
            let offset = view.map_or(0.0, |view| view.offset);
            crate::screens::playlists::visible_cards(size, lists.len(), offset)
          },
        );
        lists
          .into_iter()
          .skip(shown.start)
          .take(shown.len())
          .for_each(|playlist| add(common::playlist_cover_url(playlist), images::SIZE_GRID));
      }
      Screen::Search => {
        crate::screens::search::card_covers(self)
          .into_iter()
          .for_each(|url| add(Some(url), images::SIZE_GRID));
      }
      Screen::Library => {
        let albums = &self.ui.local_albums;
        let (shown, _, _) = crate::screens::search::strip_window(
          albums.len(),
          self.ui.local_albums_scroll,
          self.ui.local_albums_width.unwrap_or(STRIP_WANTED_WIDTH),
        );
        albums
          .iter()
          .skip(shown.start)
          .take(shown.len())
          .for_each(|(_, _, cover, _)| add(cover.clone(), images::SIZE_GRID));
      }
      Screen::Album => {
        add(self.ui.album.album.cover.clone(), images::SIZE_HERO);
        self
          .ui
          .album
          .grid_covers
          .iter()
          .for_each(|url| add(Some(url.clone()), images::SIZE_GRID));
      }
      Screen::Artist => {
        let view = &self.ui.artist;
        add(view.banner.clone(), images::SIZE_BANNER);
        view
          .albums
          .iter()
          .chain(&view.singles)
          .chain(&view.playlists)
          .map(|list| list.cover.clone())
          .chain(view.related.iter().map(|artist| artist.avatar.clone()))
          .for_each(|cover| add(cover, images::SIZE_GRID));
      }
      Screen::Liked => add(
        self.data.liked_custom_cover().map(str::to_string),
        images::SIZE_HERO,
      ),
      Screen::Explore => {
        let (cards, rows) = crate::screens::explore::cover_urls(self);
        rows
          .into_iter()
          .for_each(|url| add(Some(url), images::SIZE_ROW));
        cards
          .into_iter()
          .for_each(|url| add(Some(url), images::SIZE_GRID));
      }
      Screen::Mood => crate::screens::mood::cover_urls(self)
        .into_iter()
        .for_each(|url| add(Some(url), images::SIZE_GRID)),
      Screen::PlaylistDetail => {
        let playlist = self
          .ui
          .playlist_id
          .as_deref()
          .and_then(|id| self.data.playlist(id));
        add(
          playlist.and_then(common::playlist_cover_url),
          images::SIZE_HERO,
        );
      }
      _ => {}
    }
    add(
      self.immersive_next_bg_key().map(|key| key.url),
      images::SIZE_CARD,
    );
    wanted
  }

  /// `checkCompactLayout`: `body.mini` follows the window width (<= 520 px CSS), not the order
  /// of entering compact mode. While the size is unknown, the window's compact mode decides.
  #[must_use]
  pub fn compact_layout(&self) -> bool {
    self.window.layout_size().map_or_else(
      || self.window.mini.is_some(),
      |size| size.width <= crate::theme::tokens::compact::LAYOUT_MAX_WIDTH,
    )
  }

  /// Application view. The buttons read their hover, press and ripples from the `ui.controls` state at `self.now`.
  #[must_use]
  pub fn view(&self) -> Element<'_, Message> {
    let content =
      crate::motion::with_view_scope(&self.ui.controls, self.now, || self.view_content());
    // First, so that the covers have their texture before the page measures and draws them.
    let content = column![cover_textures(&self.images), content];
    zoom_wheel(content, |step| {
      Message::Settings(SettingsMessage::Zoom(step))
    })
    .into()
  }

  fn view_content(&self) -> Element<'_, Message> {
    if self.compact_layout() {
      return compact::view(self);
    }
    // Import screen without a choice: only this screen exists, no interface control is reachable.
    if let Some(pending) = &self.import.pending {
      let frame = chrome::frame(
        import_screen::view(self, pending),
        self.window.is_maximized,
        Message::Chrome,
      );
      return match self.splash_layer() {
        Some(splash) => Stack::with_children([frame, splash])
          .width(Fill)
          .height(Fill)
          .into(),
        None => frame,
      };
    }
    let screen = if self.screen == Screen::Dev {
      dev::view(self)
    } else {
      self.screen.view(self)
    };
    let floats = self.panel_floats();
    let side = if self.panel_shown() && !floats {
      right_panel::panel(self)
    } else {
      right_panel::hidden()
    };
    let over = (floats && self.panel_shown()).then(|| right_panel::panel(self));
    let body = window_frame::main_area(
      self,
      screen_chrome::sidebar(self),
      screen_chrome::sidebar_edge(self),
      screen,
      Some(side),
      over,
    );
    let mut page = column![body].width(Fill).height(Fill);
    if let Some(selection) = common::selection_bar(self) {
      page = page.push(selection);
    }
    page = page.push(crate::screens::playbar::player_bar(self));
    let has_backdrop = self.has_backdrop();
    let immersive_active = self.immersive_active();
    let content = container(page).style(move |theme: &Theme| {
      if has_backdrop {
        transparent_surface_style(theme)
      } else {
        surface_style(theme)
      }
    });
    let backdrop = has_backdrop.then(|| {
      let mut layers = Stack::new().width(Fill).height(Fill);
      if !immersive_active {
        layers = layers.push(
          container(space())
            .width(Fill)
            .height(Fill)
            .style(surface_style),
        );
      }
      layers.extend(backdrop::layers(self)).into()
    });
    // iced matches the children of a `Stack` by index: each layer keeps its own place, empty when it is absent. Without
    // it, the timer a hover starts would shift the expanded player and recreate it: hover lost then found again without
    // end, lists back at their top.
    let layers = Stack::new()
      .width(Fill)
      .height(Fill)
      .push(slot(backdrop))
      .push(content)
      .push(slot(
        self.main_ticker().then(|| ticker(self.frame_period())),
      ))
      .push(slot(backdrop::bar_visualizer(
        self,
        screen_chrome::PLAYER_HEIGHT,
      )))
      .push(slot(crate::screens::expanded_player::view(self)))
      .push(slot(self.tvk_shown().then(|| lyrics_screen::tvk(self))))
      .push(slot(crate::screens::search_panel::view(self)));
    let mut layers = Stack::new().width(Fill).height(Fill).push(layers);
    // An empty slot keeps the index of the editors above it (cursor, scrolling) when the settings close.
    layers = layers.push(
      if self.screen == Screen::Settings || self.overlay_motion.settings_leaving(self.now) {
        crate::screens::settings::modal(self)
      } else {
        space().into()
      },
    );
    // Editors open from the settings (plugins, themes) or from the lyrics: always above the settings window.
    if let Some(editor) = lyrics_screen::editor(self) {
      layers = layers.push(editor);
    }
    if let Some(editor) = crate::screens::code_editor::view(self) {
      layers = layers.push(editor);
    }
    if let Some(sync) = lyrics_screen::sync(self) {
      layers = layers.push(sync);
    }
    if let Some(modal) = screen_chrome::modal(self) {
      layers = layers.push(modal);
    }
    if let Some(closing) = crate::screens::audio_window::closing(self) {
      layers = layers.push(closing);
    }
    if let Some(dialog) = &self.dialog {
      layers = layers.push(dialog::view(
        dialog,
        Message::CloseDialog,
        Message::ConfirmDialog,
      ));
    }
    let window = self.window.size.unwrap_or(DEFAULT_WINDOW);
    let menu_colors = menu::Colors::of(&self.theme.scheme);
    let choose = |message| Message::MenuChoose(Box::new(message));
    if let Some(menu) = &self.menu {
      layers = layers.push(menu::view(
        menu,
        window,
        menu_colors,
        choose,
        Message::CloseMenu,
        self.overlay_motion.menu_opacity(self.now),
      ));
    } else if let Some(menu) = &self.menu_leaving
      && self.overlay_motion.menu_fading(self.now)
    {
      layers = layers.push(menu::fading(
        menu,
        window,
        menu_colors,
        choose,
        self.overlay_motion.menu_opacity(self.now),
      ));
    }
    if let Some(toast) = self.toast_layer() {
      layers = layers.push(toast);
    }
    if let Some(splash) = self.splash_layer() {
      layers = layers.push(splash);
    }
    chrome::frame(layers.into(), self.window.is_maximized, Message::Chrome)
  }

  /// Startup splash layer, above everything (`z-index: 999999`). Colour: the settings accent.
  fn splash_layer(&self) -> Option<Element<'_, Message>> {
    let splash = self.splash.as_ref()?;
    let accent = self
      .settings
      .theme_accent
      .parse()
      .unwrap_or(crate::theme::scheme::DEFAULT_SOURCE);
    let accent = iced::Color::from_rgb8(accent.red, accent.green, accent.blue);
    crate::splash::view(splash, self.now, accent)
  }

  /// Splash animation image: the first frame gives it its start, the last one removes it.
  pub fn splash_frame(&mut self, at: Instant) {
    let Some(splash) = &mut self.splash else {
      return;
    };
    splash.start.get_or_insert(at);
    if splash.finished(at) {
      self.splash = None;
    }
  }
}

/// Timer of the shown notification; the spinner toast has none.
pub(crate) fn toast_timer(shown: Option<&toast::Toast>) -> Vec<Effect> {
  shown
    .filter(|toast| toast.kind != ToastKind::Spinner)
    .map_or_else(Vec::new, |toast| {
      vec![Effect::ToastTimer(
        toast.id,
        toast.timer_gen,
        toast.remaining,
      )]
    })
}

/// Animation timer, absent from the view when nothing is animated. One pixel: `Stack` and `Column` drop a zero-size child.
pub(crate) fn ticker<'a>(period: Duration) -> Element<'a, Message> {
  canvas(Ticker {
    on_frame: Message::AnimationFrame,
    period,
  })
  .width(1)
  .height(1)
  .into()
}

/// A layer that may be absent from a `Stack`: its place stays, empty, so that those above it keep their state.
pub(crate) fn slot(layer: Option<Element<'_, Message>>) -> Element<'_, Message> {
  layer.unwrap_or_else(|| space().into())
}

fn transparent_surface_style(theme: &Theme) -> container::Style {
  container::Style::default().color(theme.extended_palette().background.base.text)
}

fn surface_style(theme: &Theme) -> container::Style {
  container::Style::default()
    .background(theme.extended_palette().background.base.color)
    .color(theme.extended_palette().background.base.text)
}

/// Position and duration reset to zero for a new track. The device stays.
#[must_use]
pub fn playback_reset(previous: &Playback) -> Playback {
  Playback {
    device: previous.device.clone(),
    ..Playback::default()
  }
}

impl Playback {
  /// Applies an engine event. `Loaded` is re-emitted on each device change: it does not touch the position.
  pub(crate) fn apply(&mut self, event: AudioEvent) {
    match event {
      AudioEvent::Loaded {
        duration,
        sample_rate,
      } => {
        self.duration = duration;
        self.sample_rate = Some(sample_rate);
        self.error = None;
      }
      AudioEvent::Position(position) => self.position = position,
      AudioEvent::Ended => self.is_playing = false,
      AudioEvent::Buffering(buffering) => self.buffering = buffering,
      AudioEvent::DeviceChanged(device) => self.device = Some(device),
      AudioEvent::Error(err) => self.error = Some(err.to_string()),
      // About a track, not about the playback.
      AudioEvent::Loudness { .. } | AudioEvent::Advanced { .. } | AudioEvent::VocalsMono => {}
    }
  }
}

/// Width of a screen, in logical pixels, over which a first launch starts with a larger interface.
const WIDE_SCREEN: f32 = 2200.0;
const WIDE_SCREEN_UI_SCALE: u32 = 120;

/// Internal shortcuts (`runKeyboardShortcut`). Keys from an input field do not reach here.
pub(crate) fn shortcut(key: &keyboard::Key, modifiers: keyboard::Modifiers) -> Option<Message> {
  let player = |message| Some(Message::Player(message));
  let command = modifiers.control() || modifiers.command();
  match key {
    keyboard::Key::Named(key::Named::Tab) => Some(Message::FocusMove {
      back: modifiers.shift(),
    }),
    keyboard::Key::Named(key::Named::Escape) => Some(Message::Escape),
    keyboard::Key::Named(key::Named::ArrowLeft) if modifiers.alt() => Some(Message::Back),
    keyboard::Key::Named(key::Named::Space) => player(PlayerMessage::TogglePlay),
    keyboard::Key::Named(key::Named::ArrowRight) if command => player(PlayerMessage::Next),
    keyboard::Key::Named(key::Named::ArrowLeft) if command => player(PlayerMessage::Prev),
    keyboard::Key::Named(key::Named::ArrowRight) if modifiers.shift() => {
      player(PlayerMessage::SeekBy(5.0))
    }
    keyboard::Key::Named(key::Named::ArrowLeft) if modifiers.shift() => {
      player(PlayerMessage::SeekBy(-5.0))
    }
    keyboard::Key::Named(key::Named::ArrowUp) if command => player(PlayerMessage::VolumeBy(1.0)),
    keyboard::Key::Named(key::Named::ArrowDown) if command => player(PlayerMessage::VolumeBy(-1.0)),
    // Without effect while the panel of the search bar is closed.
    keyboard::Key::Named(key::Named::ArrowUp) if modifiers.is_empty() => {
      Some(Message::Ui(UiMessage::SearchMove(false)))
    }
    keyboard::Key::Named(key::Named::ArrowDown) if modifiers.is_empty() => {
      Some(Message::Ui(UiMessage::SearchMove(true)))
    }
    keyboard::Key::Named(_) if modifiers.is_empty() => {
      RowKey::of(key).map(|key| Message::Ui(UiMessage::LooseRowKey(key)))
    }
    keyboard::Key::Character(text) => {
      let letter = |message| Some(Message::Shortcut(Box::new(message)));
      let zoom = |step| Some(Message::Settings(SettingsMessage::Zoom(step)));
      match (text.to_lowercase().as_str(), command) {
        // Alt with Ctrl is AltGr, which types.
        ("+" | "=", true) if !modifiers.alt() => zoom(1),
        ("-", true) if !modifiers.alt() => zoom(-1),
        ("0", true) if !modifiers.alt() => zoom(0),
        ("k", true) => Some(Message::Ui(UiMessage::FocusSearch)),
        ("z", true) if !modifiers.shift() && !modifiers.alt() => letter(Message::UndoLast),
        ("m", false) => letter(Message::Player(PlayerMessage::ToggleMute)),
        ("h", false) => letter(Message::Player(PlayerMessage::ToggleShuffle)),
        ("r", false) => letter(Message::Player(PlayerMessage::ToggleRepeat)),
        ("l", false) => letter(Message::Ui(UiMessage::Side(SidePanel::Lyrics))),
        ("f", false) => letter(Message::Lyrics(LyricsMessage::OpenTvk)),
        ("p", false) => letter(Message::ToggleMiniMode),
        ("?", false) => letter(Message::Ui(UiMessage::ShowShortcuts)),
        // Answers of a blind test.
        (digit @ ("1" | "2" | "3" | "4"), false) => {
          let choice = digit.parse::<usize>().ok()?.checked_sub(1)?;
          letter(Message::BlindTest(BlindMessage::Answer(choice)))
        }
        _ => None,
      }
    }
    _ => None,
  }
}

/// The digit of the keys that answer a blind test or go back to the default size, whatever the layout types with them.
fn digit_key(key: keyboard::key::Physical) -> Option<&'static str> {
  use keyboard::key::{Code, Physical};
  match key {
    Physical::Code(Code::Digit0 | Code::Numpad0) => Some("0"),
    Physical::Code(Code::Digit1 | Code::Numpad1) => Some("1"),
    Physical::Code(Code::Digit2 | Code::Numpad2) => Some("2"),
    Physical::Code(Code::Digit3 | Code::Numpad3) => Some("3"),
    Physical::Code(Code::Digit4 | Code::Numpad4) => Some("4"),
    _ => None,
  }
}

/// While the edge is held: the cursor leaves the edge, the movement stays tracked.
fn sidebar_drag_event(
  event: Event,
  _status: event::Status,
  _window: window::Id,
) -> Option<Message> {
  match event {
    Event::Mouse(iced::mouse::Event::CursorMoved { position }) => {
      Some(Message::Ui(UiMessage::SidebarDragMoved(position.x)))
    }
    Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)) => {
      Some(Message::Ui(UiMessage::SidebarDragEnd))
    }
    _ => None,
  }
}

/// What the app makes of a window event no widget took, or of the few it reads even so. Public for the drive bench.
#[must_use]
pub fn window_event(event: Event, status: event::Status, id: window::Id) -> Option<Message> {
  let for_window = |message| Some(Message::ForWindow(id, Box::new(message)));
  match event {
    // Repeated space does not toggle playback on each keyboard frame.
    Event::Keyboard(keyboard::Event::KeyPressed {
      key: keyboard::Key::Named(key::Named::Space),
      repeat: true,
      ..
    }) => None,
    Event::Keyboard(keyboard::Event::KeyPressed {
      key,
      modified_key,
      physical_key,
      modifiers,
      ..
    }) if status == event::Status::Ignored => {
      // `key` is the key without its modifiers ("," on AZERTY, "/" on QWERTY): "?" is only in `modified_key`.
      let question =
        matches!(&modified_key, keyboard::Key::Character(text) if text.as_str() == "?");
      // The digit row types no digit on AZERTY: the key itself says which answer it is.
      let digit = digit_key(physical_key).map(|digit| keyboard::Key::Character(digit.into()));
      let key = match &digit {
        _ if question => &modified_key,
        Some(digit) => digit,
        None => &key,
      };
      shortcut(key, modifiers)
    }
    // A focused field keeps Escape: the panel of the search bar closes all the same.
    Event::Keyboard(keyboard::Event::KeyPressed {
      key: keyboard::Key::Named(key::Named::Escape),
      ..
    }) => Some(Message::Ui(UiMessage::SearchEscape)),
    Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers)) => {
      Some(Message::Ui(UiMessage::Modifiers(modifiers)))
    }
    Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left))
      if status == event::Status::Ignored =>
    {
      Some(Message::Ui(UiMessage::MouseReleased))
    }
    Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Left))
      if status == event::Status::Ignored =>
    {
      Some(Message::Ui(UiMessage::PressedElsewhere))
    }
    Event::Window(window::Event::FileDropped(path)) => {
      Some(Message::Ui(UiMessage::FileDropped(path)))
    }
    Event::Window(window::Event::Opened { position, size }) => {
      for_window(Message::WindowOpened { position, size })
    }
    Event::Window(window::Event::Moved(position)) => for_window(Message::WindowMoved(position)),
    Event::Window(window::Event::Resized(size)) => for_window(Message::WindowResized(size)),
    Event::Window(window::Event::Rescaled(scale)) => for_window(Message::WindowRescaled(scale)),
    Event::Window(window::Event::Focused) => for_window(Message::WindowFocused(true)),
    Event::Window(window::Event::Unfocused) => for_window(Message::WindowFocused(false)),
    Event::Window(window::Event::CloseRequested) => for_window(Message::CloseRequested),
    _ => None,
  }
}

/// Launch arguments.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartArgs {
  /// `--dev`: development screen.
  pub dev: bool,
  /// `--tray`: Windows session launch, the main window stays hidden in the tray.
  pub tray: bool,
  /// `--t0 <ms> --startup-log <fichier>`: measures startup from the given instant (Unix ms), then exits.
  pub startup_probe: Option<(u128, PathBuf)>,
  /// `--bench-scroll <fichier>`: automatic measured scrolling of "Liked tracks", then exits.
  pub bench_scroll: Option<PathBuf>,
  /// `--latency-log <fichier>`: delay between the request for a track and its first position.
  pub latency_log: Option<PathBuf>,
  /// Audio files passed as arguments: opened like a file drop.
  pub files: Vec<PathBuf>,
  /// `--scene`: measures a scene, then exits.
  pub scene: Option<SceneArgs>,
  /// Not an argument: graphics choice of a retried start, written once its window is open.
  pub keep_graphics: Option<Value>,
}

impl StartArgs {
  /// Reads the arguments. An unknown argument is ignored.
  #[must_use]
  pub fn parse(args: impl IntoIterator<Item = String>) -> Self {
    let mut parsed = Self::default();
    let (mut t0, mut log) = (None, None);
    let mut scene = SceneArgs::default();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
      match arg.as_str() {
        "--dev" => parsed.dev = true,
        "--tray" => parsed.tray = true,
        "--t0" => t0 = args.next().and_then(|value| value.parse().ok()),
        "--startup-log" => log = args.next().map(PathBuf::from),
        "--bench-scroll" => parsed.bench_scroll = args.next().map(PathBuf::from),
        "--latency-log" => parsed.latency_log = args.next().map(PathBuf::from),
        "--scene" => scene.name = args.next().unwrap_or_default(),
        "--scene-file" => scene.file = args.next().map(PathBuf::from).unwrap_or_default(),
        "--scene-log" => scene.log = args.next().map(PathBuf::from).unwrap_or_default(),
        "--scene-seconds" => {
          scene.seconds = args
            .next()
            .and_then(|value| value.parse().ok())
            .unwrap_or(0)
        }
        "--scene-pause" => scene.pause_after = args.next().and_then(|value| value.parse().ok()),
        "--scene-unthrottled" => scene.unthrottled = true,
        other if !other.starts_with('-') && !other.is_empty() => {
          parsed.files.push(PathBuf::from(other))
        }
        _ => {}
      }
    }
    parsed.startup_probe = t0.zip(log);
    parsed.scene = (!scene.name.is_empty()).then_some(scene);
    parsed
  }

  /// A launch by the listener: no scene and no measurement.
  fn real_start(&self) -> bool {
    self.scene.is_none()
      && self.bench_scroll.is_none()
      && self.startup_probe.is_none()
      && self.latency_log.is_none()
  }
}

struct StartupProbe {
  t0_ms: u128,
  log: PathBuf,
  frames: u32,
}

impl StartupProbe {
  fn record(&self) -> std::io::Result<()> {
    let now = SystemTime::now()
      .duration_since(UNIX_EPOCH)
      .map_err(std::io::Error::other)?
      .as_millis();
    let mut file = OpenOptions::new()
      .create(true)
      .append(true)
      .open(&self.log)?;
    writeln!(file, "{}", now.saturating_sub(self.t0_ms))
  }
}

/// Running application: state, core and engine.
pub struct Program {
  probe: Option<StartupProbe>,
  pub app: App,
  pub backend: Arc<Backend>,
  audio_events: AudioEvents,
  search_tasks: Vec<iced::task::Handle>,
  download_tasks: Vec<iced::task::Handle>,
  scroll_bench: Option<ScrollBench>,
  latency: Option<LatencyLog>,
  main_window: window::Id,
  mini_window: Option<window::Id>,
  /// Stays in the notification area so far: a delay started by an earlier one is ignored.
  hidden_stay: u64,
  /// The main window is closed, not only hidden: what the next one takes over.
  released: Option<scroll_memory::Offsets>,
  /// Enlarged or fullscreen state of a window born hidden (`--tray`), restored at its first appearance.
  deferred_mode: crate::window::DeferredMode,
  analyser_hidden: bool,
  scene_frames: Option<Arc<Mutex<SceneFrames>>>,
  scene_play_pending: bool,
  system: SystemSide,
  /// Active Rhai plugins: no thread while no plugin is enabled.
  plugin_host: riff_plugins::PluginHost,
  plugin_inbox: crate::plugins::PluginInbox,
  /// Jam network session: `None` outside a jam.
  jam: Option<ProgramJam>,
  /// Generation of the last launched session: events from a finished session are ignored.
  jam_generation: u64,
  /// Closes the YouTube sign-in window: kept from its start to the next one, to Log out or to the exit.
  #[cfg(windows)]
  login_cancel: Option<crate::system::ytm_page::SignInCancel>,
  /// Requests to the YouTube Music account: started by the first one, no page and no process at rest.
  #[cfg(windows)]
  account: Option<AccountWorker>,
}

/// Jam network session: commands, inbox, task handle.
struct ProgramJam {
  generation: u64,
  commands: tokio::sync::mpsc::UnboundedSender<crate::jam::JamOut>,
  inbox: crate::jam::JamInbox,
  handle: iced::task::Handle,
}

/// Actions of a scene, in seconds after launch: editor and end-to-end sync.
fn scene_steps(name: &str) -> Vec<(u64, LyricsMessage)> {
  let mut steps = Vec::new();
  if name.starts_with("editor") {
    steps.push((6, LyricsMessage::OpenEditor));
  }
  if name.starts_with("sync") {
    steps.extend([
      (6, LyricsMessage::OpenSync),
      (8, LyricsMessage::SyncLine(0)),
      (10, LyricsMessage::SyncLine(1)),
    ]);
  }
  match name {
    "editor-save" => steps.push((9, LyricsMessage::EditorSave)),
    "sync-save" => steps.push((12, LyricsMessage::SyncSave)),
    _ => {}
  }
  steps
}

/// Settings of a scene: same layers as `scripts/scenes/measure-scene.ps1` for Riff.
fn apply_scene(app: &mut App, name: &str, file: &std::path::Path) {
  let visual = &mut app.settings.visual;
  visual.bar_wave = false;
  app.settings.side_panel = SidePanel::Closed;
  match name {
    "b" | "b2" => app.settings.side_panel = SidePanel::Lyrics,
    "c" => {
      visual.bar_wave = true;
      visual.bar_viz_behind = true;
    }
    "tvk" | "tvk-gradient" => app.lyrics.tvk_open = true,
    "bg" | "bg-blur" => {
      app.settings.side_panel = SidePanel::Lyrics;
      visual.bg_url = file
        .with_file_name("cover.jpg")
        .to_string_lossy()
        .into_owned();
      visual.bg_blur = if name == "bg-blur" { 12 } else { 0 };
    }
    "bars-right" => {
      visual.bar_wave = true;
      visual.bar_viz_behind = false;
    }
    "editor" | "editor-save" | "sync" | "sync-save" => app.settings.side_panel = SidePanel::Lyrics,
    // Settings page, opened on a category (`settings-storage`) or on a search (`settings-find-lyrics`).
    _ if name.starts_with("settings") => {
      app.screen = Screen::Settings;
      if let Some(query) = name.strip_prefix("settings-find-") {
        app.ui.prefs.query = query.replace('_', " ");
      } else if let Some(category) = name.strip_prefix("settings-") {
        category.clone_into(&mut app.settings.settings_cat);
      }
    }
    "e" => {
      app.settings.side_panel = SidePanel::Lyrics;
      visual.bar_wave = true;
      visual.bar_viz_behind = true;
    }
    _ => {}
  }
}

impl Program {
  /// Creates the core and the engine, reads the window state.
  ///
  /// # Panics
  /// The audio engine control thread did not start.
  pub fn boot(args: &StartArgs, mut main_settings: window::Settings) -> (Self, Task<Message>) {
    let mut saved_window = PersistedWindowState::read(&paths::window_state_path());
    if let Some(saved) = &mut saved_window
      && let Some(area) = crate::system::platform::rescue_area(saved.bounds)
    {
      tracing::info!(?saved.bounds, "window left on a missing screen, moved to the main one");
      saved.bounds = saved.bounds.moved_into(area);
      main_settings = saved.settings();
    }
    let storage = LegacyStorage::open(&riff_core::adopt::import_storage_path());
    // First launch: the import offer is decided BEFORE any `load_or_import`, which would write the files.
    let data_files = [settings::settings_path(), user_data::user_data_path()];
    guard_data_files(riff_core::paths::config_unreadable(), &data_files);
    let [settings_file, user_data_file] = &data_files;
    let startup = import_flow::startup_state(
      settings_file,
      user_data_file,
      storage,
      riff_core::util::now_millis() as i64,
    );
    let stats_file = listen_stats::path();
    let months_file = listen_months::path();
    let loudness_file = loudness::path();
    let offline_file = offline::path();
    guard_data_files(
      riff_core::paths::config_unreadable(),
      &[
        stats_file.clone(),
        months_file.clone(),
        neighbours::path(),
        backups::data_dir().join(taste::FILE_NAME),
        loudness_file.clone(),
        offline_file.clone(),
      ],
    );
    // Before the first network client: the proxy typed in Riff serves everything it loads. While a first import
    // waits, these are the settings of the old Riff, and nothing goes out before the choice.
    let proxy_at_launch = startup.settings.proxy_wanted().map(str::to_string);
    riff_core::net::system_proxy::start(proxy_at_launch.as_deref());
    let i18n = I18n::load(&startup.settings.ui_lang, &i18n_cache_dir());
    let mut app = App::new(saved_window.unwrap_or_default(), startup.settings, i18n)
      .with_data(startup.data)
      .with_import(startup.pending);
    app.window.first_launch = saved_window.is_none();
    app.ui.manage.storage.proxy_at_launch = proxy_at_launch;
    app.loudness = Loudness::load(&loudness_file, riff_core::util::now_millis());
    app.offline.index = offline::Index::load(&offline_file, riff_core::util::now_millis());
    // Import choice pending: nothing is read nor written before it (`import_done` seeds then).
    if !app.import_waiting() {
      let stats = ListenStats::load(
        &stats_file,
        &app.data.history,
        &app.data.platform,
        riff_core::util::now_millis() as i64,
      );
      // Nothing to hand on: the check of the saved files at startup reads the filled lists.
      let _ = app.stats_loaded(stats);
      app.months = ListenMonths::load(&months_file, riff_core::util::now_millis() as i64);
    }
    app.ui.prefs.translation = config::translation_enabled();
    app.keep_graphics.clone_from(&args.keep_graphics);
    if args.bench_scroll.is_some() {
      app.screen = Screen::Liked;
    }
    if args.dev {
      app = app.with_dev();
    }
    if let Some(id) = app.settings.native_theme.clone() {
      // Read before the first frame: no visible switch from the default theme.
      let loaded = file::load(&paths::themes_dir(), &id)
        .map(Box::new)
        .map_err(|err| err.to_string());
      app.update(Message::ThemeFileLoaded(id, loaded));
    }
    let (backend, audio_events) = Backend::new().expect("audio control thread");
    app.lyrics.translation_enabled = backend.core.translation_enabled();
    // No analyzer read while no visualizer is visible: small FFT (decision 5).
    backend.engine.set_analyser_hidden(true);
    let mut system = SystemSide::start(&app);
    let plan = boot_plan(
      args.tray,
      system.expects_tray(),
      app.settings.visual.mini_lyrics && !app.import_waiting(),
      &mut main_settings,
    );
    let start_hidden = plan.start_hidden;
    main_settings.level = mini_level(app.settings.main_always_on_top);
    if start_hidden {
      system.main_hidden = true;
      app.window.main_hidden = true;
    }
    let release = start_hidden.then(|| release_after(0));
    let deferred_mode = plan.deferred;
    let (main_window, open_main) = window::open(main_settings);
    let mut tasks = vec![
      open_main
        .then(window::raw_id::<Message>)
        .map(Message::MainHandle),
    ];
    tasks.extend(release);
    tasks.extend(data_locked_toast(&data_files).map(Task::done));
    let mut mini_window = None;
    if plan.open_mini {
      let (id, open) = window::open(mini_settings(app.settings.visual.mini_window));
      mini_window = Some(id);
      app.lyrics.mini_open = true;
      tasks.push(open.discard());
    }
    if args.bench_scroll.is_none() && args.startup_probe.is_none() {
      app.visuals.warmup_frames = DRIVER_WARMUP_FRAMES;
    }
    // Real startup only: neither the scenes nor the scroll bench, which the black layer would hide.
    if args.scene.is_none() && args.bench_scroll.is_none() {
      app.splash = plan.splash.then(crate::splash::Splash::default);
      app.theme_fade.enabled = true;
      app.view_motion.enabled = true;
      app.entry_motion.enabled = true;
      app.home_spinner.enabled = true;
      app.trending_spinner.enabled = true;
      app.bars_motion.enabled = true;
      app.artist_motion.enabled = true;
      app.overlay_motion.enabled = true;
      app.lyrics.tvk_motion.enabled = true;
      app.lyrics.panel_motion.enabled = true;
    }
    let mut scene_frames = None;
    if let Some(scene) = &args.scene {
      app.screen = Screen::Library;
      apply_scene(&mut app, &scene.name, &scene.file);
      app.visuals.unthrottled = scene.unthrottled;
      let frames = Arc::new(Mutex::new(SceneFrames::default()));
      finish_scene_after(scene.clone(), Arc::clone(&frames));
      scene_frames = Some(frames);
      tasks.push(Task::done(Message::Ui(UiMessage::LocalPicked(
        vec![scene.file.clone()],
        false,
      ))));
      if scene.name == "mini" {
        tasks.push(Task::done(Message::Lyrics(LyricsMessage::ToggleMini)));
      }
      for (seconds, step) in scene_steps(&scene.name) {
        tasks.push(Task::future(async move {
          tokio::time::sleep(Duration::from_secs(seconds)).await;
          Message::Lyrics(step)
        }));
      }
      if let Some(pause) = scene.pause_after {
        tasks.push(Task::future(async move {
          tokio::time::sleep(Duration::from_secs(pause)).await;
          Message::ScenePause
        }));
      }
    }
    // Playback resume: never during a measurement, which does not write the state either.
    if args.scene.is_none() && args.bench_scroll.is_none() && args.startup_probe.is_none() {
      crate::resume::install();
      // Before anything writes the position.
      app.journal.recover(crate::resume::open_listen(
        &riff_core::paths::resolve_data_dir(),
      ));
      if !app.import_waiting()
        && let Some(saved) =
          crate::resume::load(&riff_core::paths::resolve_data_dir(), &app.data.platform)
      {
        // Files opened with the application replace the track restart.
        app.restore_playback(saved, args.files.is_empty());
        tasks.push(Task::future(async {
          tokio::time::sleep(crate::resume::START_FALLBACK).await;
          Message::Player(PlayerMessage::Resume)
        }));
      }
    }
    // Files kept offline: never checked nor saved during a measurement.
    if args.scene.is_none() && args.bench_scroll.is_none() && args.startup_probe.is_none() {
      tasks.push(offline::check(app.offline.index.clone()));
    }
    // What was harvested: never read nor written during a measurement.
    if args.scene.is_none() && args.bench_scroll.is_none() && args.startup_probe.is_none() {
      tasks.push(neighbours::read_later(FOLDER_READ_DELAY));
    }
    // Downloads of the former default folder stay found. Once per profile, after the window.
    if args.real_start() {
      let known = app.profile_track_names();
      let settle = !app.import_waiting();
      let keep = async move {
        tokio::time::sleep(FOLDER_READ_DELAY).await;
        // A silent network share blocks for seconds.
        let _ = tokio::task::spawn_blocking(move || {
          let former = paths::former_download_dirs();
          riff_core::services::download::keep_former_download_dir(&former, &known, settle)
        })
        .await;
      };
      tasks.push(Task::future(keep).discard());
    }
    // Followed folders: never during a measurement.
    if args.scene.is_none() && args.bench_scroll.is_none() && args.startup_probe.is_none() {
      tasks.push(Task::future(async {
        tokio::time::sleep(FOLDER_READ_DELAY).await;
        Message::Ui(UiMessage::RefreshFolders(false))
      }));
    }
    if app.release_check_wanted()
      && args.scene.is_none()
      && args.bench_scroll.is_none()
      && args.startup_probe.is_none()
    {
      tasks.push(Task::future(async {
        tokio::time::sleep(RELEASE_LAUNCH_DELAY).await;
        Message::ReleaseCheck
      }));
    }
    if args.real_start() {
      tasks.push(Task::future(async {
        tokio::time::sleep(UPDATE_LAUNCH_DELAY).await;
        Message::UpdateLaunchCheck
      }));
    }
    // Session left by a sign-out that could not finish (exit, files held by another program).
    #[cfg(windows)]
    if !app.settings.ytm_account
      && args.scene.is_none()
      && args.bench_scroll.is_none()
      && args.startup_probe.is_none()
    {
      app.ui.manage.youtube.forgetting = true;
      tasks.push(forget_account(None));
    }
    app.ui.manage.storage.system_proxy = riff_core::net::system_proxy::shared().notice();
    app.ui.manage.storage.crash_report =
      crate::crash::latest_report(&crate::manage::logs_dir()).is_some();
    if let Some(report) = crate::crash::claim_pending() {
      tasks.push(Task::done(Message::Manage(
        ManageMessage::CrashReportFound(report),
      )));
    }
    if crate::ytm_sync::FORMER_SESSION_REMOVED.swap(false, Ordering::Relaxed) {
      tasks.push(Task::done(Message::Manage(ManageMessage::YtmFormerSession)));
    }
    let (plugin_sink, plugin_inbox) = crate::plugins::PluginInbox::new();
    let plugin_host = riff_plugins::PluginHost::with_sink(crate::plugins::state_dir(), plugin_sink);
    // Consented plugins: enabled at launch, off the UI thread for file reading.
    tasks.push(Task::done(Message::Plugin(PluginMessage::Scan)));
    for path in &args.files {
      tasks.push(Task::done(Message::Ui(UiMessage::FileDropped(
        path.clone(),
      ))));
    }
    (
      Self {
        probe: args.startup_probe.clone().map(|(t0_ms, log)| StartupProbe {
          t0_ms,
          log,
          frames: 0,
        }),
        app,
        backend: Arc::new(backend),
        audio_events: AudioEvents::new(audio_events),
        search_tasks: Vec::new(),
        download_tasks: Vec::new(),
        scroll_bench: args.bench_scroll.clone().map(ScrollBench::new),
        latency: args.latency_log.clone().map(LatencyLog::new),
        main_window,
        mini_window,
        hidden_stay: 0,
        released: None,
        deferred_mode,
        analyser_hidden: true,
        scene_play_pending: scene_frames.is_some(),
        scene_frames,
        system,
        plugin_host,
        plugin_inbox,
        jam: None,
        jam_generation: 0,
        #[cfg(windows)]
        login_cancel: None,
        #[cfg(windows)]
        account: None,
      },
      Task::batch(tasks),
    )
  }

  /// Applies a message and starts its effects.
  pub fn update(&mut self, message: Message) -> Task<Message> {
    self.app.forget_gone_controls();
    if matches!(message, Message::ProbeFrame) {
      return self.probe_frame();
    }
    if let Message::BenchFrame(at) = message {
      return self.bench_frame(at);
    }
    if let Message::AnimationFrame(at) = message {
      return self.animation_frame(at);
    }
    if let Message::Jam(JamMessage::Event(generation, _) | JamMessage::TaskEnded(generation, _)) =
      &message
    {
      if self.jam.as_ref().map(|jam| jam.generation) != Some(*generation) {
        return Task::none();
      }
      if matches!(message, Message::Jam(JamMessage::TaskEnded(..))) {
        self.jam = None;
      }
    }
    let message = match message {
      Message::System(event) => return self.system_event(event),
      Message::MainHandle(handle) => {
        self.system.main_window_handle(handle);
        return self.sync_system();
      }
      Message::ReleaseHidden(stay) => {
        return if self.can_release(stay) {
          scroll_memory::read().map(move |offsets| Message::HiddenRead(stay, offsets))
        } else {
          Task::none()
        };
      }
      Message::HiddenRead(stay, offsets) => return self.release_main(stay, offsets),
      Message::SystemCover(url, decoded) => {
        if let Some(decoded) = decoded {
          self.system.cover_loaded(&url, &decoded);
        }
        return self.sync_system();
      }
      other if self.closes_to_tray(&other) => return self.hide_main(),
      other => with_deferred_close_state(self.deferred_mode, other),
    };
    let message = match message {
      Message::ForWindow(id, inner) if Some(id) == self.mini_window => match mini_message(*inner) {
        Some(mini) => mini,
        None => return Task::none(),
      },
      other => other,
    };
    self.observe_latency(&message);
    let message = match message {
      Message::Plugin(PluginMessage::Outgoing(Outgoing::Call(call))) => {
        return self.plugin_call(call);
      }
      other => other,
    };
    let plugin_finished = match &message {
      Message::Plugin(PluginMessage::Outgoing(Outgoing::Lifecycle(
        Lifecycle::Disabled { file, .. } | Lifecycle::Failed { file, .. },
      ))) => Some(file.clone()),
      _ => None,
    };
    let plugin_message = matches!(message, Message::Plugin(_));
    let language_changed = matches!(message, Message::LanguageLoaded(_));
    let tick = match &message {
      Message::Audio(AudioEvent::Position(at)) => Some(*at),
      _ => None,
    };
    let effects = self.app.update(message);
    if language_changed {
      self.system.set_labels(tray_labels(&self.app));
    }
    if let Some(file) = plugin_finished {
      self.plugin_host.forget(&file);
    }
    if plugin_message {
      self.sync_plugin_flags();
    }
    // Without an active plugin, `plugin_events` builds nothing.
    for event in self.app.plugin_events() {
      self.plugin_host.dispatch(&event);
    }
    let mut tasks = Vec::with_capacity(effects.len() + 1);
    for effect in effects {
      tasks.push(self.run_effect(effect));
    }
    // Exact position for the end-of-session write, without writing here.
    if let Some(at) = tick
      && self.app.resume_live()
    {
      crate::resume::note_position(at);
    }
    // Without a window, no cover is on screen; the background of the next one still follows the track.
    let wanted = if self.released.is_some() {
      let blurs = self.app.wanted_blurs();
      blurs.into_iter().map(|blur| blur.source).collect()
    } else {
      self.app.wanted_images()
    };
    for key in self.app.images.request(&wanted, Instant::now()) {
      let backend = Arc::clone(&self.backend);
      tasks.push(Task::future(async move {
        let loaded = images::load_packed(backend, key.clone()).await;
        crate::system::heap::give_back_after_burst();
        match loaded {
          Ok((decoded, Some(jpeg))) => Message::PackedLoaded(key, Arc::new((decoded, jpeg))),
          Ok((decoded, None)) => Message::ImageLoaded(key, Ok(Arc::new(decoded))),
          Err(reason) => Message::ImageLoaded(key, Err(reason)),
        }
      }));
    }
    for job in self.app.take_blur_jobs() {
      tasks.push(Task::future(async move {
        let key = job.key.clone();
        let computed = tokio::task::spawn_blocking(move || {
          let started = Instant::now();
          let result = blur::compute(job.width, job.height, &job.pixels, &job.key);
          BLUR_MAX_MICROS.fetch_max(started.elapsed().as_micros() as u64, Ordering::Relaxed);
          result
        })
        .await;
        Message::BlurReady(key, computed.ok().flatten().map(Arc::new))
      }));
    }
    self.sync_analyser();
    tasks.push(self.sync_system());
    if self.scene_play_pending && !self.app.data.local_files.is_empty() {
      self.scene_play_pending = false;
      tasks.push(Task::done(Message::Ui(UiMessage::RowActivated(
        ListId::Local,
        0,
      ))));
    }
    Task::batch(tasks)
  }

  /// Pushes the state to the system (media session, Discord, lyrics) and loads the cover of a new track.
  fn sync_system(&mut self) -> Task<Message> {
    self.system.sync_wallpaper(&self.app, &self.backend);
    let Some(url) = self.system.sync(&self.app) else {
      return Task::none();
    };
    let backend = Arc::clone(&self.backend);
    Task::future(async move {
      let decoded = images::load(backend, ImageKey::new(&url, images::SIZE_CARD))
        .await
        .ok()
        .map(Arc::new);
      Message::SystemCover(url, decoded)
    })
  }

  /// Closing the main window hides it when the tray is active.
  fn closes_to_tray(&self, message: &Message) -> bool {
    let main_close = match message {
      Message::ForWindow(id, inner) => {
        *id == self.main_window && matches!(**inner, Message::CloseRequested)
      }
      Message::CloseRequested | Message::Chrome(chrome::Action::Close) => true,
      _ => false,
    };
    main_close && self.system.hides_on_close(self.app.settings.tray_on_close)
  }

  fn hide_main(&mut self) -> Task<Message> {
    self.system.main_hidden = true;
    self.app.window.main_hidden = true;
    Task::batch([
      window::set_mode(self.main_window, window::Mode::Hidden),
      self.release_later(),
    ])
  }

  /// Hidden, the window keeps the whole graphics device, over 100 MB. It closes after a while; recalled before that,
  /// it comes back at once.
  fn release_later(&mut self) -> Task<Message> {
    self.hidden_stay += 1;
    release_after(self.hidden_stay)
  }

  /// The mini lyrics keep the graphics device, and the compact mode has bounds of its own: the window stays hidden.
  fn can_release(&self, stay: u64) -> bool {
    self.system.main_hidden
      && stay == self.hidden_stay
      && self.released.is_none()
      && self.mini_window.is_none()
      && self.app.window.mini.is_none()
      && self.app.resume.startup_done
  }

  /// Closes the hidden window: iced frees the graphics device with the last one.
  fn release_main(&mut self, stay: u64, offsets: scroll_memory::Offsets) -> Task<Message> {
    if !self.can_release(stay) {
      return Task::none();
    }
    self.released = Some(offsets);
    self.app.window.leave(self.deferred_mode);
    self.deferred_mode = crate::window::DeferredMode {
      mini_lyrics: self.deferred_mode.mini_lyrics,
      ..Default::default()
    };
    self.system.main_window_closed();
    self.app.images.clear();
    window::close(self.main_window)
      .chain(Task::future(async { crate::system::heap::give_back_after_burst() }).discard())
  }

  /// Opens a window in the place of the closed one.
  fn reopen_main(&mut self, offsets: scroll_memory::Offsets) -> Task<Message> {
    let deferred = std::mem::take(&mut self.deferred_mode);
    let mut settings = self.app.window.saved.settings();
    settings.level = mini_level(self.app.settings.main_always_on_top);
    let (id, open) = window::open(settings);
    self.main_window = id;
    // A new device: its driver starts over.
    self.app.visuals.warmup_frames = DRIVER_WARMUP_FRAMES;
    let mut tasks = vec![open.then(move |id| {
      Task::batch([
        window::raw_id::<Message>(id).map(Message::MainHandle),
        scroll_memory::restore(offsets.clone()),
        window::gain_focus(id),
      ])
    })];
    tasks.extend(self.deferred_mini(deferred));
    Task::batch(tasks)
  }

  /// The mini lyrics set aside by a hidden start.
  fn deferred_mini(&mut self, deferred: crate::window::DeferredMode) -> Option<Task<Message>> {
    if !deferred.mini_lyrics || self.mini_window.is_some() {
      return None;
    }
    let (id, open) = window::open(mini_settings(self.app.settings.visual.mini_window));
    self.mini_window = Some(id);
    self.app.lyrics.mini_open = true;
    Some(open.discard())
  }

  fn show_main(&mut self) -> Task<Message> {
    self.system.main_hidden = false;
    self.app.window.main_hidden = false;
    // A window born hidden shows its home for the first time here.
    let shown = self.app.window_shown();
    let shown: Vec<_> = shown
      .into_iter()
      .map(|effect| self.run_effect(effect))
      .collect();
    if let Some(offsets) = self.released.take() {
      return Task::batch(shown.into_iter().chain([self.reopen_main(offsets)]));
    }
    let deferred = std::mem::take(&mut self.deferred_mode);
    let mut tasks = vec![
      window::set_mode(self.main_window, window::Mode::Windowed),
      window::minimize(self.main_window, false),
      window::gain_focus(self.main_window),
    ];
    if deferred.fullscreen {
      tasks.push(window::set_mode(self.main_window, window::Mode::Fullscreen));
    } else if deferred.maximized {
      tasks.push(window::maximize(self.main_window, true));
    }
    tasks.extend(self.deferred_mini(deferred));
    tasks.extend(shown);
    Task::batch(tasks)
  }

  fn system_event(&mut self, event: SystemEvent) -> Task<Message> {
    match event {
      SystemEvent::Show(paths) => {
        let mut tasks = vec![self.show_main()];
        tasks.extend(
          paths
            .into_iter()
            .filter(|path| riff_core::local_media::is_audio_file(path))
            .map(|path| Task::done(Message::Ui(UiMessage::FileDropped(path)))),
        );
        Task::batch(tasks)
      }
      SystemEvent::JoinJam(code) => Task::batch([
        self.show_main(),
        self.update(Message::Jam(JamMessage::Invited(code))),
      ]),
      SystemEvent::OpenPlaylist(list) => Task::batch([
        self.show_main(),
        self.update(Message::Ui(UiMessage::OpenSharedList(Box::new(list)))),
      ]),
      SystemEvent::ToggleWindow if self.system.main_hidden => self.show_main(),
      SystemEvent::ToggleWindow => self.hide_main(),
      SystemEvent::Command(command) => {
        let mut tasks = Vec::new();
        for message in self.system.messages_for(command, &self.app, Instant::now()) {
          tasks.push(self.update(message));
        }
        Task::batch(tasks)
      }
      SystemEvent::Control(control) => {
        // A script or an alarm: it says nothing of who is there.
        self.app.scripted = true;
        let tasks: Vec<_> = bridge::control_messages(control, &self.app)
          .into_iter()
          .map(|message| self.update(message))
          .collect();
        self.app.scripted = false;
        Task::batch(tasks)
      }
      SystemEvent::ToggleAlwaysOnTop => self.update(Message::ToggleMainAlwaysOnTop),
      SystemEvent::ToggleAutostart => {
        self.system.toggle_autostart();
        Task::none()
      }
      SystemEvent::TrayUnavailable if self.system.main_hidden => self.show_main(),
      SystemEvent::TrayUnavailable => Task::none(),
      SystemEvent::Woke => self.update(Message::Player(PlayerMessage::Woke)),
      SystemEvent::Quit => {
        self.system.quitting = true;
        self.update(Message::CloseRequested)
      }
    }
  }

  /// Small FFT when no visualizer is visible (decision 5).
  fn sync_analyser(&mut self) {
    let hidden = !self.app.visualizer_visible();
    if hidden != self.analyser_hidden {
      self.analyser_hidden = hidden;
      self.backend.engine.set_analyser_hidden(hidden);
    }
  }

  /// One animation timer frame. Window minimized or no visualizer: the analyzer is not read.
  fn animation_frame(&mut self, at: Instant) -> Task<Message> {
    self.app.now = at;
    self.app.sync_shape_loop(at);
    self.app.sync_theme(at);
    self.app.ui.controls.prune(at);
    self.app.splash_frame(at);
    if let Some(frames) = &self.scene_frames
      && let Ok(mut frames) = frames.lock()
    {
      frames.frame(at);
    }
    if self.app.window.screen_rate_due(at) && self.app.fills_screen() {
      let hz = self.system.screen_hz();
      self.app.window.screen_rate_known(hz, at);
    }
    let period = self.app.frame_period();
    if self.app.visuals.last_tick.is_some_and(|last| {
      at.saturating_duration_since(last)
        < if crate::motion::perf() {
          PERF_TICK
        } else {
          period.mul_f32(MIN_TICK)
        }
    }) {
      return Task::none();
    }
    let mut freq = [0_u8; FREQ_BINS];
    self.sync_analyser();
    if self.app.visuals.hold_visualizers(at, period) {
      freq = self.app.visuals.freq;
    } else if self.app.visualizer_visible() {
      self.backend.engine.frequency_bytes(&mut freq);
    }
    let effects = self.app.animation_tick(at, &freq);
    Task::batch(
      effects
        .into_iter()
        .map(|effect| self.run_effect(effect))
        .collect::<Vec<_>>(),
    )
  }

  /// One frame of the measured scrolling.
  fn bench_frame(&mut self, at: Instant) -> Task<Message> {
    let Some(bench) = &mut self.scroll_bench else {
      return Task::none();
    };
    let list = self.app.ui.list(ListId::Favorites);
    let end = (self.app.list_len(ListId::Favorites) as f32 * crate::ui::ROW_HEIGHT
      - list.viewport_height)
      .max(0.0);
    match bench.frame(at, list.offset, end) {
      Some(step) => iced::widget::operation::scroll_by(
        ListId::Favorites.scroll_id(),
        iced::widget::scrollable::AbsoluteOffset { x: 0.0, y: step },
      ),
      None => {
        if let Err(err) = bench.write() {
          tracing::warn!(error = %err, "writing the scroll measurement");
        }
        iced::exit()
      }
    }
  }

  fn observe_latency(&mut self, message: &Message) {
    let Some(log) = &mut self.latency else {
      return;
    };
    match message {
      Message::Player(PlayerMessage::Resolved { result: Ok(_), .. }) => {
        log.source_ready(Instant::now())
      }
      Message::Audio(AudioEvent::Position(position))
        if !self.app.player.loading && !position.is_zero() =>
      {
        log.first_position(Instant::now())
      }
      Message::Ui(UiMessage::RowActivated(..) | UiMessage::RowReleased)
      | Message::Player(PlayerMessage::Next) => log.track_requested(Instant::now()),
      _ => {}
    }
  }

  /// Plugin flags seen by `App` (pure): enabled, shuffle draw.
  fn sync_plugin_flags(&mut self) {
    self.app.plugins.active = self.plugin_host.is_active();
    self.app.plugins.picks = self.plugin_host.picks();
  }

  /// Answers a plugin request. Search goes through the core (`Backend::call`), with a deadline.
  fn plugin_call(&mut self, call: riff_plugins::HostCall) -> Task<Message> {
    let answer = self.app.answer_plugin(&call.plugin, &call.request);
    let (effects, search) = match answer {
      PluginAnswer::Now(response, effects) => {
        call.reply(response);
        (effects, None)
      }
      PluginAnswer::Silent(effects) => (effects, None),
      PluginAnswer::Search {
        query,
        limit,
        platform,
      } => {
        let mut params = HashMap::from([
          ("q".to_string(), query),
          ("limit".to_string(), limit.to_string()),
        ]);
        if let Some(platform) = platform {
          params.insert("platform".to_string(), platform);
        }
        (Vec::new(), Some(params))
      }
    };
    let mut tasks: Vec<Task<Message>> = effects
      .into_iter()
      .map(|effect| self.run_effect(effect))
      .collect();
    if let Some(params) = search {
      let backend = Arc::clone(&self.backend);
      tasks.push(Task::future(async move {
        let reply = tokio::time::timeout(
          riff_plugins::api::SEARCH_WAIT,
          backend.call("/api/search", params, None),
        )
        .await;
        let response = match reply {
          Ok(Ok(Reply::Json { body, .. })) => {
            riff_plugins::HostResponse::Value(crate::plugins::tracks_of_reply(&body))
          }
          Ok(Ok(other)) => riff_plugins::HostResponse::Error(format!("HTTP {}", other.status())),
          Ok(Err(err)) => riff_plugins::HostResponse::Error(err.to_string()),
          Err(_) => riff_plugins::HostResponse::Error("timed out".to_string()),
        };
        call.reply(response);
        Message::NoOp
      }));
    }
    Task::batch(tasks)
  }

  /// Starts a jam's network task and stores its link. A previous session still present is cancelled.
  fn launch_jam(
    &mut self,
    link: crate::jam::JamLink,
    session: impl std::future::Future<Output = crate::jam::EndCause> + Send + 'static,
    invalid: crate::jam::InvalidUrls,
  ) -> Task<Message> {
    let generation = self.jam_generation;
    let (task, handle) = Task::future(async move {
      let cause = session.await;
      Message::Jam(JamMessage::TaskEnded(generation, cause))
    })
    .abortable();
    if let Some(old) = self.jam.replace(ProgramJam {
      generation,
      commands: link.commands,
      inbox: link.inbox,
      handle,
    }) {
      old.handle.abort();
    }
    let toasts: Vec<_> = [
      (invalid.relay, "Invalid relay URL, using the default relays"),
      (
        invalid.rendezvous,
        "Invalid rendezvous URL, short codes are unavailable",
      ),
    ]
    .into_iter()
    .filter(|(flagged, _)| *flagged)
    .map(|(_, key)| {
      Task::done(Message::ShowToast(
        self.app.i18n.t(key),
        ToastKind::Error,
        None,
      ))
    })
    .collect();
    if toasts.is_empty() {
      return task;
    }
    Task::batch(std::iter::once(task).chain(toasts))
  }

  /// Opens the YouTube sign-in window near the main window, once the hidden page is closed: both use the same profile.
  #[cfg(windows)]
  fn start_sign_in(&mut self) -> Task<Message> {
    let ended = |result| Message::Manage(ManageMessage::YtmSignInEnded(result));
    self.account = None;
    let title = self.app.i18n.t("Sign in to YouTube");
    match crate::system::ytm_page::sign_in(self.system.hwnd(), title) {
      Ok((cancel, login)) => {
        self.login_cancel = Some(cancel);
        Task::future(async move { ended(login.await.map(|_| ())) })
      }
      Err(error) => Task::done(ended(Err(error))),
    }
  }

  /// Sends a request to the YouTube Music account.
  #[cfg(windows)]
  fn account_request(&mut self, effect: Effect) -> Task<Message> {
    let worker = self
      .account
      .get_or_insert_with(|| AccountWorker::start(crate::system::ytm_page::HiddenPages));
    match effect {
      Effect::YtmRate(video, verb) => {
        let sent = worker.rate(video.clone(), verb);
        Task::future(
          async move { Message::Manage(ManageMessage::YtmRated(video, verb, sent.await)) },
        )
      }
      Effect::YtmLikes => {
        let read = worker.likes();
        Task::future(async move {
          Message::Manage(ManageMessage::YtmLikesRead(read.await.map(Box::new)))
        })
      }
      Effect::YtmVisit(serial, history) => {
        let read = worker.visit(history);
        Task::future(async move {
          Message::Manage(ManageMessage::YtmVisited(serial, read.await.map(Box::new)))
        })
      }
      _ => Task::none(),
    }
  }

  /// Not available outside Windows: every request is answered, so that nothing waits for it.
  #[cfg(not(windows))]
  #[expect(clippy::unused_self, reason = "same signature as on Windows")]
  fn account_request(&mut self, effect: Effect) -> Task<Message> {
    let closed = crate::account_worker::PageError::Closed;
    Task::done(Message::Manage(match effect {
      Effect::YtmRate(video, verb) => ManageMessage::YtmRated(video, verb, Err(closed)),
      Effect::YtmLikes => ManageMessage::YtmLikesRead(Err(closed)),
      Effect::YtmVisit(serial, _) => ManageMessage::YtmVisited(serial, Err(closed)),
      _ => return Task::none(),
    }))
  }

  /// Effects that touch `Program` state, then the others.
  fn run_effect(&mut self, effect: Effect) -> Task<Message> {
    match effect {
      Effect::ActivatePlugin(source) => {
        let file = source.file.clone();
        if let Err(reason) = self.plugin_host.activate(*source) {
          return Task::done(Message::Plugin(PluginMessage::Outgoing(
            Outgoing::Lifecycle(Lifecycle::Failed { file, reason }),
          )));
        }
        self.sync_plugin_flags();
        Task::none()
      }
      Effect::DeactivatePlugin(file) => {
        self.plugin_host.deactivate(&file);
        self.sync_plugin_flags();
        Task::none()
      }
      Effect::PluginPick { id, ctx } => match self.plugin_host.shuffle_pick(ctx) {
        Some(answer) => Task::future(async move {
          let result = tokio::task::spawn_blocking(move || {
            answer
              .recv_timeout(crate::plugins::PICK_WAIT)
              .unwrap_or_else(|_| Err("timed out".to_string()))
          })
          .await
          .unwrap_or_else(|err| Err(err.to_string()));
          Message::Plugin(PluginMessage::Picked(id, result))
        }),
        None => Task::done(Message::Plugin(PluginMessage::Picked(
          id,
          Err("no plugin available".to_string()),
        ))),
      },
      Effect::JamHost {
        name,
        relay,
        rendezvous,
      } => {
        let (transport, invalid) = crate::jam::transport(relay.as_deref(), rendezvous.as_deref());
        self.jam_generation += 1;
        let (link, session) = crate::jam::start_host(transport, name, self.jam_generation);
        self.launch_jam(link, session, invalid)
      }
      Effect::JamJoin {
        ticket,
        name,
        relay,
        rendezvous,
      } => {
        let (transport, invalid) = crate::jam::transport(relay.as_deref(), rendezvous.as_deref());
        self.jam_generation += 1;
        let (link, session) = crate::jam::start_guest(transport, ticket, name, self.jam_generation);
        self.launch_jam(link, session, invalid)
      }
      Effect::JamSend(out) => {
        if let Some(jam) = &self.jam {
          // Task already finished: the end arrives through `TaskEnded`.
          let _ = jam.commands.send(out);
        }
        Task::none()
      }
      Effect::JamPaste => {
        iced::clipboard::read().map(|text| Message::Jam(JamMessage::Pasted(text)))
      }
      Effect::AbortSearch => {
        self
          .search_tasks
          .drain(..)
          .for_each(|handle| handle.abort());
        Task::none()
      }
      Effect::AbortDownload => {
        self
          .download_tasks
          .drain(..)
          .for_each(|handle| handle.abort());
        Task::none()
      }
      Effect::RunDownload(job) => {
        let (task, handle) = run_download(Arc::clone(&self.backend), *job).abortable();
        self.download_tasks.push(handle);
        task
      }
      Effect::OpenMini(settings) => {
        let (id, open) = window::open(mini_settings(settings));
        self.mini_window = Some(id);
        open.discard()
      }
      Effect::CloseMini => {
        let closed = self
          .mini_window
          .take()
          .map_or_else(Task::none, window::close);
        if self.system.main_hidden && self.released.is_none() {
          closed.chain(self.release_later())
        } else {
          closed
        }
      }
      Effect::MiniLevel(on_top) => self
        .mini_window
        .map_or_else(Task::none, |id| window::set_level(id, mini_level(on_top))),
      Effect::MainLevel(on_top) => window::set_level(self.main_window, mini_level(on_top)),
      Effect::MiniDrag => self.mini_window.map_or_else(Task::none, window::drag),
      Effect::CoreJson {
        tag,
        path,
        query,
        body,
        search,
      } => {
        let task = core_json(Arc::clone(&self.backend), tag, path, query, body);
        if search {
          let (task, handle) = task.abortable();
          self.search_tasks.push(handle);
          task
        } else {
          task
        }
      }
      // Leaving mini mode puts the window back at normal level: the "Always on top" setting then takes over again.
      Effect::LeaveMiniWindow(..) => run(effect, &self.backend).chain(window::set_level(
        self.main_window,
        mini_level(main_on_top(self.app.settings.main_always_on_top, false)),
      )),
      #[cfg(windows)]
      Effect::YtmSignIn => self.start_sign_in(),
      #[cfg(windows)]
      Effect::YtmForget => forget_account(self.account.take()),
      #[cfg(not(windows))]
      Effect::YtmSignIn | Effect::YtmForget => Task::none(),
      effect @ (Effect::YtmRate(..) | Effect::YtmLikes | Effect::YtmVisit(..)) => {
        self.account_request(effect)
      }
      Effect::YtmSignInCancel => {
        #[cfg(windows)]
        if let Some(cancel) = self.login_cancel.take() {
          cancel.cancel();
        }
        Task::none()
      }
      // No window to ask: it closed in the notification area.
      Effect::QueryCloseState if self.released.is_some() => {
        let state = self.app.window.saved;
        Task::done(Message::CloseStateKnown {
          is_maximized: state.is_maximized,
          is_full_screen: state.is_full_screen,
        })
      }
      Effect::SaveWindowAndExit(..) => {
        self.app.offline.cancel_running();
        #[cfg(windows)]
        if let Some(cancel) = self.login_cancel.take() {
          cancel.cancel();
        }
        self.system.request_stop_wallpaper();
        run(effect, &self.backend)
      }
      other => run(other, &self.backend),
    }
  }

  #[must_use]
  pub fn view(&self, id: window::Id) -> Element<'_, Message> {
    VIEW_COUNT.fetch_add(1, Ordering::Relaxed);
    if Some(id) == self.mini_window {
      return lyrics_screen::mini(&self.app);
    }
    debug_assert_eq!(id, self.main_window);
    self.app.view()
  }

  /// The second frame starts after the first frame is presented: upper bound of the first content.
  fn probe_frame(&mut self) -> Task<Message> {
    let Some(probe) = &mut self.probe else {
      return Task::none();
    };
    probe.frames += 1;
    if probe.frames < 2 {
      return Task::none();
    }
    if let Err(err) = probe.record() {
      tracing::warn!(error = %err, "writing the startup measurement");
    }
    iced::exit()
  }

  #[must_use]
  pub fn theme(&self) -> Theme {
    self.app.theme.theme.clone()
  }

  /// UI scale (`devsize_ui_scale`).
  #[must_use]
  pub fn scale_factor(&self) -> f32 {
    self.app.scale_factor()
  }

  pub fn subscription(&self) -> Subscription<Message> {
    let probe = if self.probe.is_some() {
      window::frames().map(|_| Message::ProbeFrame)
    } else {
      Subscription::none()
    };
    let preset_tween = if self.app.ui.audio.tween.is_some() {
      iced::time::every(audio_prefs::TWEEN_TICK)
        .map(|_| Message::AudioPrefs(AudioMessage::TweenTick))
    } else {
      Subscription::none()
    };
    let sleep_countdown = if self.app.sleep_countdown_visible() {
      iced::time::every(Duration::from_secs(1))
        .map(|_| Message::AudioPrefs(AudioMessage::SleepTick))
    } else {
      Subscription::none()
    };
    let lastfm_poll = if self.app.ui.manage.lastfm.token.is_some() {
      iced::time::every(manage::LASTFM_POLL).map(|_| Message::Manage(ManageMessage::LastfmPoll))
    } else {
      Subscription::none()
    };
    let release_poll = if self.app.release_check_wanted() {
      iced::time::every(RELEASE_POLL).map(|_| Message::ReleaseCheck)
    } else {
      Subscription::none()
    };
    // With its window open, a tool installed by hand is seen too.
    let tools_poll = if self.app.ui.manage.tools.installing
      || self.app.ui.modal == Some(crate::ui::Modal::Tools)
    {
      iced::time::every(manage::TOOLS_POLL).map(|_| Message::Manage(ManageMessage::PollTools))
    } else {
      Subscription::none()
    };
    let bench = if self.scroll_bench.is_some() {
      window::frames().map(Message::BenchFrame)
    } else {
      Subscription::none()
    };
    // The 60 Hz timer is a widget (`widgets/ticker.rs`). Here, only the capacity measurement follows the screen.
    let animation = if self.app.visuals.unthrottled && self.app.animation_needed() {
      window::frames().map(Message::AnimationFrame)
    } else {
      Subscription::none()
    };
    // `resetTvIdleTimer`: one check per second while the fullscreen view is active.
    let tvk_idle = if self.app.lyrics.tvk_open && !self.app.lyrics.tvk_idle {
      iced::time::every(Duration::from_secs(1)).map(|_| {
        Message::Lyrics(LyricsMessage::Tvk(
          crate::lyrics::tvk::TvkMessage::IdleCheck,
        ))
      })
    } else {
      Subscription::none()
    };
    let sidebar_drag = if self.app.ui.sidebar_drag.is_some() {
      event::listen_with(sidebar_drag_event)
    } else {
      Subscription::none()
    };
    let playlist_drag = if self.app.ui.playlist_drag.is_some() {
      event::listen_with(crate::folders::drag_event)
    } else {
      Subscription::none()
    };
    let jam = self.jam.as_ref().map_or_else(Subscription::none, |jam| {
      crate::jam::subscription(jam.inbox.clone(), |generation, event| {
        Message::Jam(JamMessage::Event(generation, Box::new(event)))
      })
    });
    let jam_heartbeat = if self.app.jam_heartbeat_needed() {
      iced::time::every(crate::jam::HEARTBEAT).map(|_| Message::Jam(JamMessage::Heartbeat))
    } else {
      Subscription::none()
    };
    // Only while the home is shown without network: nothing else polls.
    let network_poll = if self.app.ui.home.offline && self.app.screen == Screen::Home {
      iced::time::every(NETWORK_POLL).map(|_| Message::Ui(UiMessage::CheckNetwork))
    } else {
      Subscription::none()
    };
    Subscription::batch([
      network_poll,
      jam,
      jam_heartbeat,
      lastfm_poll,
      release_poll,
      tvk_idle,
      tools_poll,
      preset_tween,
      sleep_countdown,
      animation,
      bench,
      sidebar_drag,
      playlist_drag,
      probe,
      event::listen_with(window_event),
      audio_sub::subscription(self.audio_events.clone()),
      crate::system::events::subscription(),
      core_sub::subscription(Arc::clone(&self.backend.core)),
      crate::plugins::subscription(self.plugin_inbox.clone()),
    ])
  }
}

/// Mini lyrics window event.
fn mini_message(event: Message) -> Option<Message> {
  let message = match event {
    Message::WindowMoved(position) if position.x > chrome::MINIMIZED_POSITION => {
      LyricsMessage::MiniMoved(position)
    }
    Message::WindowResized(size) => LyricsMessage::MiniResized(size),
    Message::CloseRequested => LyricsMessage::MiniClosed,
    _ => return None,
  };
  Some(Message::Lyrics(message))
}

/// Wanted main window level: the compact mode keeps it in the foreground whatever the setting.
const fn main_on_top(setting: bool, compact: bool) -> bool {
  setting || compact
}

/// Time in the notification area before the window closes for good.
const HIDDEN_BEFORE_RELEASE: Duration = Duration::from_secs(5);

/// Windows only: the other systems have not been tried.
fn release_after(stay: u64) -> Task<Message> {
  if !cfg!(windows) {
    return Task::none();
  }
  Task::future(async move {
    tokio::time::sleep(HIDDEN_BEFORE_RELEASE).await;
    Message::ReleaseHidden(stay)
  })
}

/// `Program::boot` decisions that depend on the `--tray` launch.
struct BootPlan {
  start_hidden: bool,
  deferred: crate::window::DeferredMode,
  /// Open the mini lyrics window at launch.
  open_mini: bool,
  /// Play the splash: hidden, it would play for nobody and wake the animation.
  splash: bool,
}

pub(crate) const DATA_LOCKED: &str = "Riff can't save your changes until it restarts";
pub(crate) const DATA_LOCKED_DURATION: Duration = Duration::from_secs(20);

/// `config.json` unreadable: the configured data folder is unknown, the default one's files are neither read nor
/// written this session (a later save to the real folder would replace its data with an empty state).
fn guard_data_files(config_unreadable: bool, files: &[PathBuf]) {
  if config_unreadable {
    for path in files {
      riff_core::persist::Store::for_path(path).lock_writes();
    }
  }
}

/// A data file unreadable at startup (lock, offline sync) is never written this session: the user is told once.
fn data_locked_toast(files: &[PathBuf]) -> Option<Message> {
  files
    .iter()
    .any(|path| riff_core::persist::Store::for_path(path).is_locked())
    .then(|| {
      Message::ShowToast(
        DATA_LOCKED.to_string(),
        ToastKind::Error,
        Some(DATA_LOCKED_DURATION),
      )
    })
}

/// Without a choice on the import screen, no mini lyrics: they would come from settings not yet accepted (`mini_wanted`).
fn boot_plan(
  tray_arg: bool,
  tray_expected: bool,
  mini_wanted: bool,
  main_settings: &mut window::Settings,
) -> BootPlan {
  let start_hidden = autostart::starts_hidden(tray_arg, tray_expected);
  let mut deferred = crate::window::DeferredMode::default();
  if start_hidden {
    deferred = crate::window::hide_at_creation(main_settings);
    deferred.mini_lyrics = mini_wanted;
  }
  BootPlan {
    start_hidden,
    deferred,
    open_mini: mini_wanted && !start_hidden,
    splash: !start_hidden,
  }
}

/// A window born hidden is neither enlarged nor fullscreen: at close, the states set aside count.
fn with_deferred_close_state(deferred: crate::window::DeferredMode, message: Message) -> Message {
  match message {
    Message::CloseStateKnown {
      is_maximized,
      is_full_screen,
    } => Message::CloseStateKnown {
      is_maximized: is_maximized || deferred.maximized,
      is_full_screen: is_full_screen || deferred.fullscreen,
    },
    other => other,
  }
}

/// Window level from an "on top" setting (main window or mini lyrics).
const fn mini_level(on_top: bool) -> window::Level {
  if on_top {
    window::Level::AlwaysOnTop
  } else {
    window::Level::Normal
  }
}

/// Mini lyrics window (decision 6): borderless, position and size restored, unless its screen is gone.
fn mini_settings(saved: MiniWindow) -> window::Settings {
  let size = Size::new(saved.width, saved.height);
  let position = Point::new(saved.x, saved.y);
  // Its scale is only known once it is open: taken as 1, which brings the bounds closer to the main screen.
  let bounds = WindowBounds::from_logical(position, size, 1.0, Size::ZERO);
  let position = crate::system::platform::rescue_area(bounds).map_or(position, |area| {
    let moved = bounds.moved_into(area);
    Point::new(moved.x as f32, moved.y as f32)
  });
  window::Settings {
    size,
    position: window::Position::Specific(position),
    min_size: Some(Size::new(240.0, 120.0)),
    decorations: false,
    exit_on_close_request: false,
    level: mini_level(saved.always_on_top),
    ..window::Settings::default()
  }
}

fn i18n_cache_dir() -> PathBuf {
  paths::resolve_data_dir().join(i18n::CACHE_DIR)
}

/// Loads a language. Network translation is sent only if `translationEnabled` is `true` in `config.json`.
async fn load_language(backend: Arc<Backend>, lang: String) -> Arc<I18n> {
  let cache = i18n_cache_dir();
  let loaded = I18n::load(&lang, &cache);
  if !i18n::needs_network(&config::read_config(), &loaded, i18n::UI_KEYS) {
    return Arc::new(loaded);
  }
  let body = json!({ "target": lang, "texts": loaded.missing(i18n::UI_KEYS) }).to_string();
  match backend
    .call("/api/i18n-batch", HashMap::new(), Some(body.into()))
    .await
  {
    Ok(_) => Arc::new(I18n::load(&lang, &cache)),
    Err(err) => {
      tracing::warn!(error = %err, "interface translation");
      Arc::new(loaded)
    }
  }
}

async fn dev_search(
  backend: &Backend,
  query: String,
  limit: &str,
) -> Result<Vec<TrackRow>, String> {
  let params = HashMap::from([
    ("q".to_string(), query),
    ("limit".to_string(), limit.to_string()),
  ]);
  match backend
    .call("/api/search", params, None)
    .await
    .map_err(|err| err.to_string())?
  {
    Reply::Json { status: 200, body } => Ok(dev::rows_from_search(&body)),
    other => Err(format!("HTTP {}", other.status())),
  }
}

/// Source file of a download with rendering: local file, or raw audio requested from the core.
async fn raw_source(
  backend: &Backend,
  track: &Track,
  job: Option<&download_ui::DownloadJob>,
) -> Result<(PathBuf, bool), String> {
  if let (true, Some(path)) = (track.is_local(), track.path.as_deref()) {
    return Ok((PathBuf::from(path), false));
  }
  let (id, url) = stream::online_address(track);
  let query = match job {
    Some(job) => download_ui::download_query(job, true),
    None => vec![
      ("title".to_string(), track.title.clone().unwrap_or_default()),
      (
        "artist".to_string(),
        track.artist.clone().unwrap_or_default(),
      ),
      ("id".to_string(), id.unwrap_or_default()),
      ("url".to_string(), url.unwrap_or_default()),
      (
        "duration".to_string(),
        track.duration.unwrap_or(0.0).to_string(),
      ),
      ("raw".to_string(), "1".to_string()),
    ],
  };
  let reply = backend
    .call("/api/download", query.into_iter().collect(), None)
    .await
    .map_err(|err| err.to_string())?;
  let Reply::Json { body, .. } = reply else {
    return Err("unexpected response".to_string());
  };
  if body["success"].as_bool() != Some(true) {
    return Err(
      body["error"]
        .as_str()
        .unwrap_or("download failed")
        .to_string(),
    );
  }
  let name = body["tempName"].as_str().ok_or("tempName absent")?;
  let folder = tokio::task::spawn_blocking(riff_core::services::playback::work_dir)
    .await
    .map_err(|err| err.to_string())?;
  Ok((folder.join(".tmp").join(name), true))
}

/// Waveform of a track for the cut, computed off the UI thread.
async fn load_wave(backend: Arc<Backend>, track: Track) -> Result<download_ui::WaveData, String> {
  let (path, temporary) = raw_source(&backend, &track, None).await?;
  let (peaks, duration) = tokio::task::spawn_blocking(move || {
    let result = waveform::wave(
      &riff_audio::Source::File(path.clone()),
      download_ui::WAVE_COLUMNS,
    );
    if temporary {
      let _ = std::fs::remove_file(&path);
    }
    result
  })
  .await
  .map_err(|err| err.to_string())?
  .map_err(|err| err.to_string())?;
  Ok(download_ui::WaveData { peaks, duration })
}

/// Offline audio render with effects, written to a temporary WAV.
fn render_to_wav(
  source: PathBuf,
  temporary: bool,
  trim: Option<(f64, f64)>,
  settings: riff_audio::AudioSettings,
  hq: Option<riff_audio::HqSettings>,
) -> Result<PathBuf, String> {
  let file = riff_audio::Source::File(source.clone());
  let decoded = match trim {
    Some(part) => waveform::decode_part(&file, part),
    None => waveform::decode_all(&file),
  }
  .map_err(|err| err.to_string());
  if temporary {
    let _ = std::fs::remove_file(&source);
  }
  let decoded = decoded?;
  if !riff_audio::offline::fits_in_memory(decoded.samples.len(), &settings) {
    return Err("not enough memory for this audio".to_string());
  }
  let rendered =
    riff_audio::offline::render(&decoded.samples, 2, decoded.rate, &settings, hq.as_ref());
  let wav = riff_audio::offline::encode_wav_16(&rendered, 2, decoded.rate);
  let out = riff_core::services::playback::downloads_dir().join(".tmp");
  std::fs::create_dir_all(&out).map_err(|err| err.to_string())?;
  let out = out.join(format!("render_{}.wav", riff_core::util::now_millis()));
  std::fs::write(&out, wav).map_err(|err| err.to_string())?;
  Ok(out)
}

async fn perform_download(
  backend: Arc<Backend>,
  job: download_ui::DownloadJob,
) -> Result<String, String> {
  let encode =
    |input: PathBuf, trim: Option<(f64, f64)>| riff_core::services::download::EncodeFile {
      input,
      title: job.track.title.clone().unwrap_or_default(),
      artist: job.track.artist.clone().unwrap_or_default(),
      format: job.format.clone(),
      quality: job.quality.clone(),
      thumbnail: images::download_thumbnail(&job.track.thumb_url().unwrap_or_default()),
      custom_dir: String::new(),
      start: trim.map(|(start, _)| start),
      end: trim.map(|(_, end)| end),
    };
  match &job.plan {
    download_ui::DownloadPlan::Remote => {
      let query = download_ui::download_query(&job, false)
        .into_iter()
        .collect();
      let reply = backend
        .call("/api/download", query, None)
        .await
        .map_err(|err| err.to_string())?;
      let Reply::Json { body, .. } = reply else {
        return Err("unexpected response".to_string());
      };
      if body["success"].as_bool() == Some(true) {
        Ok(body["filename"].as_str().unwrap_or("").to_string())
      } else {
        Err(
          body["error"]
            .as_str()
            .unwrap_or("download failed")
            .to_string(),
        )
      }
    }
    download_ui::DownloadPlan::Local(path) => {
      riff_core::services::download::encode_file(&backend.core, &encode(path.clone(), job.trim))
        .await
        .map(|done| done.filename)
    }
    download_ui::DownloadPlan::Rendered { settings, hq, .. } => {
      let (source, temporary) = raw_source(&backend, &job.track, Some(&job)).await?;
      let (trim, settings, hq) = (job.trim, **settings, *hq);
      let rendered =
        tokio::task::spawn_blocking(move || render_to_wav(source, temporary, trim, settings, hq))
          .await
          .map_err(|err| err.to_string())??;
      let result =
        riff_core::services::download::encode_file(&backend.core, &encode(rendered.clone(), None))
          .await
          .map(|done| done.filename);
      let _ = std::fs::remove_file(&rendered);
      result
    }
  }
}

fn run_download(backend: Arc<Backend>, job: download_ui::DownloadJob) -> Task<Message> {
  let token = job.token;
  Task::future(async move {
    // The check writes a file: off the async threads.
    let missing =
      tokio::task::spawn_blocking(riff_core::services::playback::download_dir_missing).await;
    if missing.unwrap_or(false) {
      return Message::Download(DownloadMessage::NoFolder(Box::new(job)));
    }
    Message::Download(DownloadMessage::Finished(
      token,
      perform_download(backend, job).await,
    ))
  })
}

/// Tracks of `/api/radio`, none on failure.
async fn radio_tracks(backend: Arc<Backend>, body: String) -> Vec<Track> {
  match backend
    .call("/api/radio", HashMap::new(), Some(body.into()))
    .await
  {
    Ok(Reply::Json { body, .. }) => tracks_from(&body["tracks"]),
    _ => Vec::new(),
  }
}

fn tracks_from(value: &Value) -> Vec<Track> {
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

/// Calls the core and returns its JSON response.
fn core_json(
  backend: Arc<Backend>,
  tag: ReplyTag,
  path: &'static str,
  query: Vec<(String, String)>,
  body: Option<String>,
) -> Task<Message> {
  Task::future(async move {
    let call = backend.call(path, query.into_iter().collect(), body.map(Into::into));
    let reply = if matches!(tag, ReplyTag::RadioRefill(_)) {
      tokio::time::timeout(RADIO_REFILL_TIMEOUT, call).await
    } else {
      Ok(call.await)
    };
    let result = match reply {
      Ok(Ok(Reply::Json { body, .. })) => Ok(body),
      Ok(Ok(other)) => Err(format!("HTTP {}", other.status())),
      Ok(Err(err)) => Err(err.to_string()),
      Err(_) => Err("timeout".to_string()),
    };
    Message::Ui(UiMessage::Reply(tag, result))
  })
}

/// Autoplay: the radio of the seed, from the core. A failure or a timeout finds nothing.
async fn autoplay_candidates(backend: Arc<Backend>, seed: Track, body: Value) -> AutoplayFound {
  let call = backend.call("/api/radio", HashMap::new(), Some(body.to_string().into()));
  match tokio::time::timeout(AUTOPLAY_RADIO_TIMEOUT, call).await {
    Ok(Ok(Reply::Json { body, .. })) => AutoplayFound {
      tracks: tracks_from(&body["tracks"]),
      continuation: body["continuation"].as_str().map(str::to_string),
      seed: Some(seed),
    },
    _ => AutoplayFound {
      seed: Some(seed),
      ..AutoplayFound::default()
    },
  }
}

/// Native picker attached to the window.
fn pick_dialog() -> Task<rfd::AsyncFileDialog> {
  window::oldest()
    .and_then(|id| window::run(id, |window| rfd::AsyncFileDialog::new().set_parent(&window)))
}

/// Remembers which widget had focus before opening an overlay.
fn save_focus_task() -> Task<Message> {
  let (operation, slot) = crate::widgets::focus::focused_ordinal();
  operate(operation).discard().chain(Task::future(async move {
    Message::Ui(UiMessage::FocusSaved(
      slot.lock().ok().and_then(|value| *value),
    ))
  }))
}

fn cover_message(bytes: Result<Vec<u8>, String>) -> Message {
  match bytes {
    Ok(bytes) => Message::CoverBytes(bytes.into()),
    Err(reason) => Message::ShowToast(reason, ToastKind::Error, None),
  }
}

/// A widget operation does not request a frame from `iced_winit`: the following message shows the focus ring.
fn focus_task(focus: impl Operation<()> + 'static) -> Task<Message> {
  operate(focus).discard().chain(Task::done(Message::NoOp))
}

/// Focus operation limited to the open overlay.
fn scoped_focus(focus: impl Operation<()> + 'static) -> Task<Message> {
  focus_task(operation::scope(OVERLAY_ID.into(), focus))
}

/// Log out: the browser data of the sign-in window goes too (best effort, a closing window may still hold files).
/// Closes the hidden page, then deletes the session.
#[cfg(windows)]
fn forget_account(worker: Option<AccountWorker>) -> Task<Message> {
  Task::future(async move {
    if let Some(worker) = worker {
      worker.stop().await;
    }
    let deleted = tokio::task::spawn_blocking(crate::system::ytm_page::delete_profile).await;
    let deleted = match deleted {
      Ok(Ok(())) => true,
      Ok(Err(error)) => {
        tracing::warn!(%error, "cannot delete the YouTube Music session");
        false
      }
      Err(_) => false,
    };
    Message::Manage(ManageMessage::YtmForgotten(deleted))
  })
}

/// Reads a Google Takeout file. YouTube Music is asked for names only when the file does not hold them.
async fn read_takeout(
  path: std::path::PathBuf,
  backend: Arc<Backend>,
) -> Result<TakeoutSongs, String> {
  use riff_core::services::takeout::{self, Takeout};
  let read = tokio::task::spawn_blocking(move || {
    let size = std::fs::metadata(&path)
      .map_err(|err| err.to_string())?
      .len();
    if size > takeout::MAX_FILE_BYTES {
      return Err("This file is too large (64 MB at most).".to_string());
    }
    let bytes = std::fs::read(&path).map_err(|err| err.to_string())?;
    takeout::parse(&bytes).map_err(|err| err.to_string())
  });
  let file = read.await.map_err(|err| err.to_string())??;
  let (ids, listened) = match file {
    Takeout::Playlist(ids) => (ids, Vec::new()),
    Takeout::History { songs, names } if !names.is_empty() => {
      return Ok(TakeoutSongs::named_by_file(songs, names));
    }
    // The most heard first.
    Takeout::History { songs, .. } => (
      songs
        .iter()
        .take(takeout::MAX_SONGS)
        .map(|song| song.id.clone())
        .collect(),
      songs,
    ),
  };
  match name_takeout(ids, backend).await {
    Some((tracks, complete)) => Ok(TakeoutSongs {
      tracks,
      listened,
      complete,
    }),
    None => Err("YouTube Music did not answer. Try again later.".to_string()),
  }
}

/// Asks YouTube Music the songs of these ids, and whether all could be looked up.
async fn name_takeout(ids: Vec<String>, backend: Arc<Backend>) -> Option<(Vec<Track>, bool)> {
  let body = serde_json::json!({ "ids": ids }).to_string();
  match backend
    .call("/api/ytm-songs", HashMap::new(), Some(body.into()))
    .await
  {
    Ok(Reply::Json { body, .. }) => Some((tracks_from(&body["tracks"]), body["complete"] == true)),
    _ => None,
  }
}

/// Runs off the UI thread a write that may make a backup copy; the list is then read again.
fn after_copy(copy: impl FnOnce() -> bool + Send + 'static) -> Task<Message> {
  Task::future(tokio::task::spawn_blocking(copy)).then(|made| match made {
    Ok(true) => Task::done(Message::Manage(ManageMessage::RefreshBackups)),
    _ => Task::none(),
  })
}

/// Runs `work` on a detached thread: closing the application does not wait for a silent network drive, as tokio
/// would for a blocking task. Gives the default value if the work could not be done.
fn off_thread<T: Default + Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Task<T> {
  let (done, result) = tokio::sync::oneshot::channel();
  let spawned = std::thread::Builder::new()
    .name("riff-folders".to_string())
    .spawn(move || done.send(work()).is_ok());
  if let Err(err) = spawned {
    tracing::warn!(error = %err, "reading folders");
  }
  Task::future(async move { result.await.unwrap_or_default() })
}

fn run(effect: Effect, backend: &Arc<Backend>) -> Task<Message> {
  // The main window is always the oldest: the mini lyrics do not receive these actions.
  let latest = window::oldest();
  match effect {
    Effect::LyricsScroll(y) => iced::widget::operation::scroll_to(
      SCROLL_ID,
      scrollable::AbsoluteOffset {
        x: None,
        y: Some(y),
      },
    ),
    Effect::FocusList { list, key } => focus_task(list_focus::focus_list(list.focus_id(), key)),
    Effect::RevealRow(target) => focus_task(list_focus::reveal(target)),
    Effect::ScrollPage(page, y) => {
      iced::widget::operation::scroll_by(page, scrollable::AbsoluteOffset { x: 0.0, y })
    }
    Effect::NextUpScroll(y) => iced::widget::operation::scroll_to(
      ListId::Queue.scroll_id(),
      scrollable::AbsoluteOffset {
        x: None,
        y: Some(y),
      },
    ),
    Effect::SearchPanelScroll(y) => iced::widget::operation::scroll_to(
      crate::screens::search_panel::SCROLL_ID,
      scrollable::AbsoluteOffset {
        x: None,
        y: Some(y),
      },
    ),
    Effect::SuggestWait(token, delay) => Task::future(async move {
      tokio::time::sleep(delay).await;
      Message::Ui(UiMessage::SuggestDue(token))
    }),
    Effect::SearchTop => iced::widget::operation::scroll_to(
      ListId::Search.scroll_id(),
      scrollable::AbsoluteOffset {
        x: None,
        y: Some(0.0),
      },
    ),
    Effect::SettingsTop => iced::widget::operation::scroll_to(
      crate::screens::settings::PANE_ID,
      scrollable::AbsoluteOffset {
        x: None,
        y: Some(0.0),
      },
    ),
    Effect::SidebarFeedTop => iced::widget::operation::scroll_to(
      crate::screens::sidebar::FEED_ID,
      scrollable::AbsoluteOffset {
        x: None,
        y: Some(0.0),
      },
    ),
    Effect::OpenMini(_)
    | Effect::CloseMini
    | Effect::MiniLevel(_)
    | Effect::MainLevel(_)
    | Effect::MiniDrag
    | Effect::JamHost { .. }
    | Effect::JamJoin { .. }
    | Effect::JamSend(_)
    | Effect::JamPaste
    | Effect::PluginPick { .. }
    | Effect::ActivatePlugin(_)
    | Effect::DeactivatePlugin(_) => Task::none(),
    Effect::ScanPlugins(id) => Task::future(tokio::task::spawn_blocking(|| {
      riff_plugins::store::scan(&crate::plugins::plugins_dir())
    }))
    .then(move |scan| match scan {
      Ok(scan) => Task::done(Message::Plugin(PluginMessage::Scanned(id, Box::new(scan)))),
      Err(err) => Task::done(Message::ShowToast(err.to_string(), ToastKind::Error, None)),
    }),
    Effect::LoadPlugin(file) => Task::future(tokio::task::spawn_blocking(move || {
      riff_plugins::manifest::load(&crate::plugins::plugins_dir(), &file)
        .map(Box::new)
        .map_err(|err| format!("{file} : {err}"))
    }))
    .map(|loaded| {
      Message::Plugin(PluginMessage::Loaded(
        loaded.unwrap_or_else(|err| Err(err.to_string())),
      ))
    }),
    Effect::ErasePluginState(file) => Task::future(tokio::task::spawn_blocking(move || {
      riff_plugins::store::erase_state(&crate::plugins::state_dir(), &file);
    }))
    .discard(),
    Effect::RemovePlugin(file) => {
      let name = file.clone();
      Task::future(tokio::task::spawn_blocking(move || {
        riff_plugins::store::remove(&crate::plugins::plugins_dir(), &file)
      }))
      .map(move |result| {
        Message::Plugin(PluginMessage::Removed(
          name.clone(),
          result.unwrap_or_else(|err| Err(err.to_string())),
        ))
      })
    }
    Effect::PickPlugins => pick_dialog().then(|dialog| {
      Task::future(async move {
        let files = dialog
          .add_filter("Rhai", &["rhai"])
          .pick_files()
          .await
          .unwrap_or_default();
        let paths: Vec<PathBuf> = files.iter().map(|file| file.path().to_path_buf()).collect();
        let results = tokio::task::spawn_blocking(move || {
          let dir = crate::plugins::plugins_dir();
          paths
            .iter()
            .map(|path| riff_plugins::store::import(&dir, path))
            .collect()
        })
        .await
        .unwrap_or_default();
        Message::Plugin(PluginMessage::Imported(results))
      })
    }),
    Effect::OpenEditorFile(target) => {
      let opened = target.clone();
      Task::future(tokio::task::spawn_blocking(move || {
        target
          .path()
          .and_then(|path| crate::code_editor::read_capped(&path))
      }))
      .map(move |result| {
        Message::Editor(crate::code_editor::EditorMessage::Opened(
          opened.clone(),
          result.unwrap_or_else(|err| Err(EditorError::Io(err.to_string()))),
        ))
      })
    }
    Effect::SaveEditorFile(target, text) => {
      let saved = target.clone();
      Task::future(tokio::task::spawn_blocking(move || {
        let path = target.path()?;
        crate::code_editor::write_capped(&path, &text)?;
        Ok(crate::code_editor::check(&target, &text))
      }))
      .map(move |result| {
        Message::Editor(crate::code_editor::EditorMessage::Saved(
          saved.clone(),
          result.unwrap_or_else(|err| Err(EditorError::Io(err.to_string()))),
        ))
      })
    }
    Effect::ReadThemeDraft(id) => {
      let read = id.clone();
      Task::future(tokio::task::spawn_blocking(move || {
        crate::code_editor::EditorTarget::Theme(id)
          .path()
          .and_then(|path| crate::code_editor::read_capped(&path))
      }))
      .map(move |result| {
        Message::ThemeEditor(crate::theme_editor::ThemeEditorMessage::Loaded(
          read.clone(),
          result.unwrap_or_else(|err| Err(EditorError::Io(err.to_string()))),
        ))
      })
    }
    Effect::SaveThemeDraft(id, json, is_new) => {
      Task::future(tokio::task::spawn_blocking(move || {
        if is_new {
          return crate::code_editor::write_new_theme(&id, &json).map(|free| (free, Ok(())));
        }
        let path = crate::code_editor::EditorTarget::Theme(id.clone()).path()?;
        Ok((id, crate::code_editor::write_capped(&path, &json)))
      }))
      .map(|result| {
        let (id, saved) = match result {
          Ok(Ok(done)) => done,
          Ok(Err(err)) => (String::new(), Err(err)),
          Err(err) => (String::new(), Err(EditorError::Io(err.to_string()))),
        };
        Message::ThemeEditor(crate::theme_editor::ThemeEditorMessage::Saved(id, saved))
      })
    }
    Effect::OpenToolsFolder => Task::future(tokio::task::spawn_blocking(|| {
      riff_core::os::open_folder(&riff_core::services::tools::bin_dir());
    }))
    .discard(),
    Effect::OpenDownloadsFolder => Task::future(tokio::task::spawn_blocking(|| {
      riff_core::os::open_folder(&riff_core::services::playback::downloads_dir());
    }))
    .discard(),
    Effect::OpenPluginsFolder => Task::future(tokio::task::spawn_blocking(|| {
      let dir = crate::plugins::plugins_dir();
      let _ = std::fs::create_dir_all(&dir);
      riff_core::os::open_folder(&dir);
    }))
    .discard(),
    Effect::QueryScale => latest
      .and_then(window::scale_factor)
      .map(Message::ScaleKnown),
    Effect::QueryMaximized => latest
      .and_then(window::is_maximized)
      .map(Message::MaximizedState),
    Effect::CheckMaximizedLater(delay) => Task::future(async move {
      tokio::time::sleep(delay).await;
      Message::MaximizedCheckDue
    }),
    Effect::QueryMonitorSize => latest
      .and_then(window::monitor_size)
      .map(Message::MonitorSizeKnown),
    Effect::SetMinSize(size) => latest.and_then(move |id| window::set_min_size(id, Some(size))),
    Effect::ApplyBounds(position, size) => latest
      .and_then(move |id| Task::batch([window::resize(id, size), window::move_to(id, position)])),
    Effect::QueryCloseState => latest.and_then(|id| {
      window::is_maximized(id).then(move |is_maximized| {
        window::mode(id).map(move |mode| Message::CloseStateKnown {
          is_maximized,
          is_full_screen: mode == window::Mode::Fullscreen,
        })
      })
    }),
    Effect::SaveWindowAndExit(state, data) => {
      if let Err(err) = state.write(&paths::window_state_path()) {
        tracing::warn!(error = %err, "writing window-state.json");
      }
      if let Some(data) = data {
        if let Err(err) = data.save_final(&user_data::user_data_path()) {
          tracing::warn!(error = %err, "writing user-data.json");
        }
        crate::resume::flush();
      }
      iced::exit()
    }
    Effect::ImportChoice(choice, storage) => {
      let core = Arc::clone(&backend.core);
      Task::future(tokio::task::spawn_blocking(move || {
        let outcome = import_flow::run_choice(
          choice,
          &storage,
          &settings::settings_path(),
          &user_data::user_data_path(),
          core.auth.secrets.as_ref(),
          riff_core::util::now_millis() as i64,
        );
        // Last.fm API key: taken over only if the core config has none.
        if let Some(key) = &outcome.lastfm_api_key
          && let Err(err) = config::update_config(|map| {
            if let Some(Value::Object(merged)) =
              import_flow::with_lastfm_key(&Value::Object(map.clone()), key)
            {
              *map = merged;
            }
          })
        {
          tracing::warn!(error = %err, "writing config.json");
        }
        outcome
      }))
      .map(|result| match result {
        Ok(outcome) => Message::Import(ImportMessage::Done(Box::new(outcome))),
        Err(err) => {
          tracing::warn!(error = %err, "import from Riff");
          Message::Import(ImportMessage::Failed)
        }
      })
    }
    Effect::Chrome(action) => chrome_task(action),
    Effect::KeepGraphics(entry) => Task::future(tokio::task::spawn_blocking(move || {
      crate::system::graphics::keep(entry);
    }))
    .discard(),
    Effect::SaveSettings(settings) => {
      static SETTINGS_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
      let generation = SETTINGS_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
      // Path resolved once, store generation taken now (UI thread): the order of the snapshots is the order of the writes.
      let path = settings::settings_path();
      let store_generation = riff_core::persist::Store::for_path(&path).generation();
      Task::future(async move {
        tokio::time::sleep(Duration::from_millis(120)).await;
        if SETTINGS_GEN.load(std::sync::atomic::Ordering::Relaxed) != generation {
          return;
        }
        let _ = tokio::task::spawn_blocking(move || {
          if SETTINGS_GEN.load(std::sync::atomic::Ordering::Relaxed) == generation
            && let Err(err) = settings.save_with_generation(&path, store_generation)
          {
            tracing::warn!(error = %err, "writing native-settings.json");
          }
        })
        .await;
      })
      .discard()
    }
    Effect::ListBackups => Task::future(tokio::task::spawn_blocking(|| {
      riff_core::backup::list(&backups::data_dir())
    }))
    .then(|list| match list {
      Ok(list) => Task::done(Message::Manage(ManageMessage::BackupsListed(list))),
      Err(_) => Task::none(),
    }),
    Effect::BackupLibrary(current) => {
      after_copy(move || backups::copy_before_import(&backups::data_dir(), &current))
    }
    Effect::RestoreBackup(job) => {
      Task::future(tokio::task::spawn_blocking(move || backups::restore(&job))).map(|result| {
        let result = result.unwrap_or_else(|err| {
          tracing::warn!(error = %err, "restoring a backup");
          Err(backups::FAILED)
        });
        Message::Manage(ManageMessage::BackupRestored(result.map(Box::new)))
      })
    }
    Effect::ExtractCover(bytes) => Task::future(tokio::task::spawn_blocking(move || {
      cover::source_from_image(&bytes)
    }))
    .map(|result| match result {
      Ok(Ok(source)) => Message::CoverColor(source),
      Ok(Err(err)) => {
        tracing::warn!(error = %err, "pochette illisible");
        Message::NoOp
      }
      Err(err) => {
        tracing::warn!(error = %err, "colour extraction");
        Message::NoOp
      }
    }),
    Effect::FocusOverlay => save_focus_task()
      .chain(focus_task(focusable::unfocus()))
      .chain(scoped_focus(focusable::focus_next())),
    Effect::FocusNext { in_overlay: false } => focus_task(crate::widgets::focus::cycle_next()),
    Effect::FocusPrevious { in_overlay: false } => {
      focus_task(crate::widgets::focus::cycle_previous())
    }
    Effect::FocusNext { in_overlay: true } => scoped_focus(crate::widgets::focus::cycle_next()),
    Effect::FocusPrevious { in_overlay: true } => {
      scoped_focus(crate::widgets::focus::cycle_previous())
    }
    Effect::Unfocus => focus_task(focusable::unfocus()),
    Effect::ToastTimer(id, generation, duration) => Task::future(async move {
      tokio::time::sleep(duration).await;
      Message::ToastTimeout(id, generation, Instant::now())
    }),
    Effect::AudioPlay => {
      backend.engine.play();
      Task::none()
    }
    Effect::AudioPause => {
      backend.engine.pause();
      Task::none()
    }
    Effect::AudioSeek(target) => {
      backend.engine.seek(target);
      Task::none()
    }
    Effect::AudioVolume(volume) => {
      backend.engine.set_volume(volume, false);
      Task::none()
    }
    Effect::AudioFadeOut(seconds) => {
      backend.engine.fade_out(seconds);
      Task::none()
    }
    Effect::AudioFadeIn(seconds) => {
      backend.engine.fade_in(seconds);
      Task::none()
    }
    Effect::SleepAlarm(generation, delay) => Task::future(async move {
      tokio::time::sleep(delay).await;
      Message::AudioPrefs(AudioMessage::SleepDue(generation))
    }),
    Effect::SleepFadeWait(delay) => Task::future(async move {
      tokio::time::sleep(delay).await;
      Message::AudioPrefs(AudioMessage::SleepFaded)
    }),
    Effect::AudioDevice(id) => {
      backend.engine.set_output_device(id);
      Task::none()
    }
    Effect::DevSearch(query, limit) => {
      let backend = Arc::clone(backend);
      Task::future(async move {
        Message::Dev(DevMessage::SearchDone(
          dev_search(&backend, query, limit).await,
        ))
      })
    }
    Effect::ListDevices => Task::future(tokio::task::spawn_blocking(
      riff_audio::Engine::list_devices,
    ))
    .map(|devices| Message::Dev(DevMessage::DevicesLoaded(devices.unwrap_or_default()))),
    Effect::ListThemes => Task::future(tokio::task::spawn_blocking(|| {
      let css: Vec<String> = riff_core::themes::list_themes()
        .iter()
        .filter_map(|theme| {
          theme
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string)
        })
        .collect();
      file::list_themes(&paths::themes_dir(), &css)
    }))
    .map(|themes| Message::Dev(DevMessage::ThemesLoaded(themes.unwrap_or_default()))),
    Effect::FetchCover(url) => {
      let backend = Arc::clone(backend);
      Task::future(async move { cover_message(images::fetch_bytes(&backend, &url).await) })
    }
    Effect::ReadCoverFile(path) => Task::future(tokio::task::spawn_blocking(move || {
      images::read_cover_file(&path)
    }))
    .map(|read| match read {
      Ok(result) => cover_message(result),
      Err(err) => cover_message(Err(err.to_string())),
    }),
    Effect::PublishState => {
      let backend = Arc::clone(backend);
      Task::future(async move {
        let body = json!({ "source": "--dev", "at": riff_core::util::now_millis() }).to_string();
        if let Err(err) = backend
          .call("/api/state", HashMap::new(), Some(body.into()))
          .await
        {
          tracing::warn!(error = %err, "publishing state");
        }
        Message::NoOp
      })
    }
    Effect::RestoreFocus(Some(ordinal)) => focus_task(crate::widgets::focus::focus_nth(ordinal)),
    Effect::RestoreFocus(None) => focus_task(focusable::unfocus()),
    Effect::AudioMix(volume, muted) => {
      backend.engine.set_volume(volume, muted);
      Task::none()
    }
    Effect::TrackGain(gain) => {
      backend.engine.set_track_gain_db(gain);
      Task::none()
    }
    Effect::AudioLoadSource(source, start, level) => {
      backend.engine.load(source.0, start, true, level);
      Task::none()
    }
    Effect::AudioCrossfade(source, seconds, level) => {
      backend.engine.crossfade_to(source.0, seconds as f32, level);
      Task::none()
    }
    Effect::WriteLoudness(table, path, generation) => {
      Task::future(tokio::task::spawn_blocking(move || {
        let store = riff_core::persist::Store::for_path(&path);
        if let Err(err) = store.write(generation, &table.to_json()) {
          tracing::warn!(error = %err, "writing loudness.json");
        }
      }))
      .discard()
    }
    Effect::AudioSound(settings) => {
      backend.engine.set_settings(*settings);
      Task::none()
    }
    Effect::AudioHq(enabled, settings) => {
      backend.engine.set_hq(enabled, settings);
      Task::none()
    }
    Effect::AudioVocals(lowered) => {
      backend.engine.set_vocals_lowered(lowered);
      Task::none()
    }
    Effect::AudioVocalCut(cut) => {
      backend.engine.set_vocal_cut(cut);
      Task::none()
    }
    Effect::ListSettingsDevices => Task::future(tokio::task::spawn_blocking(
      riff_audio::Engine::list_devices,
    ))
    .map(|devices| Message::AudioPrefs(AudioMessage::Devices(devices.unwrap_or_default()))),
    Effect::LoadWave { token, track } => {
      let backend = Arc::clone(backend);
      Task::future(async move {
        let result = load_wave(backend, *track).await;
        Message::Download(DownloadMessage::WaveReady(token, result))
      })
    }
    Effect::LoadLocalInfo => {
      let backend = Arc::clone(backend);
      Task::future(tokio::task::spawn_blocking(move || {
        manage::read_local_info(&backend.core)
      }))
      .then(|info| match info {
        Ok(info) => Task::done(Message::Manage(ManageMessage::LocalLoaded(Box::new(info)))),
        Err(_) => Task::none(),
      })
    }
    Effect::OpenUrl(url) => {
      riff_core::os::open_external_url(&url);
      Task::none()
    }
    Effect::SpotifyLogin(client_id) => {
      let core = Arc::clone(&backend.core);
      Task::future(async move {
        let started = riff_core::services::spotify::start_login(&core, &client_id).await;
        Message::Manage(ManageMessage::SpotifyStarted(
          started
            .map(|login| (login.url, login.redirect_uri))
            .map_err(|err| err.to_string()),
        ))
      })
    }
    Effect::SaveLastfmKeys { key, secret } => {
      let core = Arc::clone(&backend.core);
      Task::future(tokio::task::spawn_blocking(move || {
        if !key.is_empty()
          && let Err(err) = riff_core::config::update_config(|map| {
            map.insert("lastfmApiKey".to_string(), Value::String(key));
          })
        {
          tracing::warn!(error = %err, "writing config.json");
        }
        if !secret.is_empty()
          && let Err(err) = core
            .auth
            .secrets
            .set(riff_core::secrets::SecretName::LastfmApiSecret, &secret)
        {
          tracing::warn!(error = %err, "saving the Last.fm secret");
          return Message::Manage(ManageMessage::LastfmVaultFailed(LastfmVaultItem::ApiSecret));
        }
        Message::NoOp
      }))
      .map(|result| result.unwrap_or(Message::NoOp))
    }
    Effect::SaveLastfmSession(session) => {
      use riff_core::secrets::SecretName::LastfmSession;
      let saving = session.is_some();
      let result = match session {
        Some(key) => backend.core.auth.secrets.set(LastfmSession, &key),
        None => backend.core.auth.secrets.delete(LastfmSession),
      };
      if let Err(err) = result {
        tracing::warn!(error = %err, "Last.fm session in the vault");
        if saving {
          return Task::done(Message::Manage(ManageMessage::LastfmVaultFailed(
            LastfmVaultItem::Session,
          )));
        }
      }
      Task::none()
    }
    Effect::PickTakeout => {
      let backend = Arc::clone(backend);
      pick_dialog().then(move |dialog| {
        let backend = Arc::clone(&backend);
        Task::future(async move {
          let picked = dialog
            .add_filter("Google Takeout", &["json", "csv"])
            .pick_file()
            .await;
          let read = match picked {
            Some(file) => Some(read_takeout(file.path().to_path_buf(), backend).await),
            None => None,
          };
          Message::Manage(ManageMessage::TakeoutRead(
            read.map(|read| read.map(Box::new)),
          ))
        })
      })
    }
    Effect::OpenBrowser(url) => {
      if !riff_core::os::open_https_in_browser(&url) {
        tracing::warn!("could not open a page in the browser");
      }
      Task::none()
    }
    // Handled by `Program::run_effect`, which owns the window handle.
    Effect::YtmSignIn
    | Effect::YtmSignInCancel
    | Effect::YtmForget
    | Effect::YtmRate(..)
    | Effect::YtmLikes
    | Effect::YtmVisit(..) => Task::none(),
    Effect::YtmDailyWait(delay) => Task::future(async move {
      tokio::time::sleep(delay).await;
      Message::Manage(ManageMessage::YtmDailyDue)
    }),
    Effect::PickPlaylistsJson => pick_dialog().then(|dialog| {
      Task::future(async move {
        let Some(file) = dialog.add_filter("JSON", &["json"]).pick_file().await else {
          return Message::Manage(ManageMessage::ImportJsonRead(Ok(None)));
        };
        Message::Manage(ManageMessage::ImportJsonRead(
          manage::read_playlists_file(file.path()).map(Some),
        ))
      })
    }),
    Effect::PickExportFiles(source) => pick_dialog().then(move |dialog| {
      Task::future(async move {
        let extensions: &[&str] = match source {
          riff_core::import_files::ExportSource::Spotify => &["json"],
          riff_core::import_files::ExportSource::Apple => &["csv", "json"],
        };
        let Some(files) = dialog.add_filter("Export", extensions).pick_files().await else {
          return Message::Manage(ManageMessage::ImportFilesRead(None));
        };
        let paths: Vec<std::path::PathBuf> =
          files.iter().map(|file| file.path().to_path_buf()).collect();
        let read =
          tokio::task::spawn_blocking(move || riff_core::import_files::read_files(source, &paths))
            .await
            .ok();
        Message::Manage(ManageMessage::ImportFilesRead(read.map(Box::new)))
      })
    }),
    Effect::ClearCache(keep) => Task::future(tokio::task::spawn_blocking(move || {
      riff_core::maintenance::clear_cache(keep.as_ref());
    }))
    .map(|_| Message::Manage(ManageMessage::RefreshLocal)),
    Effect::PickDataFolder(kind) => pick_dialog().then(move |dialog| {
      Task::future(async move {
        let Some(folder) = dialog.pick_folder().await else {
          return Message::Manage(ManageMessage::FolderChanged(kind, Ok(String::new())));
        };
        let path = folder.path().to_path_buf();
        let result = tokio::task::spawn_blocking(move || match kind {
          manage::FolderKind::Data { move_data } => manage::change_data_dir(&path, move_data),
          manage::FolderKind::Download => Ok(
            riff_core::config::set_download_dir_config(Some(&path.to_string_lossy()))
              .map_or_else(String::new, |dir| dir.display().to_string()),
          ),
        })
        .await
        .unwrap_or_else(|err| Err(err.to_string()));
        Message::Manage(ManageMessage::FolderChanged(kind, result))
      })
    }),
    Effect::ResetDownloadFolder => {
      let _ = config::set_download_dir_config(None);
      Task::done(Message::Manage(ManageMessage::RefreshLocal))
    }
    Effect::OpenCrashReport(report) => {
      let report = report.or_else(|| crate::crash::latest_report(&manage::logs_dir()));
      if report.is_some_and(|report| riff_core::os::open_text_file(&report)) {
        Task::none()
      } else {
        Task::done(Message::ShowToast(
          "Crash report not found".to_string(),
          ToastKind::Error,
          None,
        ))
      }
    }
    Effect::OpenLogs => {
      riff_core::os::open_folder(&manage::logs_dir());
      Task::none()
    }
    Effect::CopyDiagnostics => iced::clipboard::write(riff_core::maintenance::diagnostics(env!(
      "CARGO_PKG_VERSION"
    ))),
    Effect::ExportAccount(payload) => pick_dialog().then(move |dialog| {
      let payload = payload.clone();
      Task::future(async move {
        let name = riff_core::local_media::account_export_name(&payload);
        let Some(file) = dialog
          .set_file_name(name)
          .add_filter("Riff", &["rfacc"])
          .save_file()
          .await
        else {
          return Message::Manage(ManageMessage::ExportedAccount(Ok(String::new())));
        };
        let written = riff_core::local_media::write_account_export(file.path(), &payload);
        let result = if written["success"] == true {
          Ok(file.path().display().to_string())
        } else {
          Err(
            written["error"]
              .as_str()
              .unwrap_or("Account export failed")
              .to_string(),
          )
        };
        Message::Manage(ManageMessage::ExportedAccount(result))
      })
    }),
    Effect::PickAccount => pick_dialog().then(|dialog| {
      Task::future(async move {
        let Some(file) = dialog
          .add_filter("Riff", &["rfacc", "json"])
          .pick_file()
          .await
        else {
          return Message::Manage(ManageMessage::AccountRead(Ok(None)));
        };
        Message::Manage(ManageMessage::AccountRead(
          manage::read_account(file.path()).map(Some),
        ))
      })
    }),
    Effect::SetYtDlpAutoUpdate(enabled) => {
      config::set_yt_dlp_auto_update(enabled);
      Task::none()
    }
    Effect::SetTranslation(enabled) => {
      backend.core.set_translation_enabled(enabled);
      Task::none()
    }
    Effect::SavePluginConsent(change) => {
      crate::plugins::CONSENT.push(change);
      Task::future(tokio::task::spawn_blocking(|| {
        crate::plugins::CONSENT.flush(&crate::plugins::consent_path())
      }))
      .then(|result| match result {
        Ok(Ok(())) => Task::none(),
        Ok(Err(err)) => Task::done(Message::ShowToast(
          format!("Plugins: {err}"),
          ToastKind::Error,
          None,
        )),
        Err(err) => Task::done(Message::ShowToast(err.to_string(), ToastKind::Error, None)),
      })
    }
    Effect::ListSettingsThemes => Task::future(tokio::task::spawn_blocking(|| {
      let css: Vec<String> = riff_core::themes::list_themes()
        .iter()
        .filter_map(|theme| {
          theme
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string)
        })
        .collect();
      file::list_themes(&paths::themes_dir(), &css)
    }))
    .map(|themes| Message::Settings(SettingsMessage::ThemesListed(themes.unwrap_or_default()))),
    Effect::PublishAppState(state) => {
      let backend = Arc::clone(backend);
      Task::future(async move {
        if let Err(err) = backend
          .call("/api/state", HashMap::new(), Some(state.to_string().into()))
          .await
        {
          tracing::warn!(error = %err, "publishing state");
        }
        Message::NoOp
      })
    }
    Effect::ResolveTrack {
      token,
      track,
      options,
      start,
      crossfade,
    } => {
      let backend = Arc::clone(backend);
      Task::future(async move {
        let result = tokio::time::timeout(
          options.timeout(),
          stream::resolve_source(backend, *track, options),
        )
        .await
        .unwrap_or_else(|_| Err("Stream request timed out".into()));
        Message::Player(PlayerMessage::Resolved {
          token,
          start,
          crossfade,
          result,
        })
      })
    }
    Effect::BlindLookup { game, index, track } => {
      let backend = Arc::clone(backend);
      Task::future(async move {
        let video = tokio::time::timeout(
          stream::RESOLVE_TIMEOUT,
          stream::youtube_id_of(&backend, &track),
        )
        .await
        .ok()
        .flatten();
        Message::BlindTest(BlindMessage::Found { game, index, video })
      })
    }
    Effect::BlindTimer { game, round } => Task::future(async move {
      tokio::time::sleep(crate::blind_test::REVEAL).await;
      Message::BlindTest(BlindMessage::RevealOver { game, round })
    }),
    Effect::Prepare {
      id,
      track,
      options,
      start,
    } => {
      let backend = Arc::clone(backend);
      Task::future(async move {
        let result = stream::prepare_source(backend, *track, options, start).await;
        Message::Player(PlayerMessage::Prepared { id, result })
      })
    }
    Effect::ServeTrack {
      token,
      start,
      crossfade,
      source,
      loudness,
    } => Task::done(Message::Player(PlayerMessage::Resolved {
      token,
      start,
      crossfade,
      result: Ok(stream::Playable {
        source: source.0,
        loudness,
      }),
    })),
    Effect::ServeNext {
      id,
      source,
      loudness,
    } => Task::done(Message::Player(PlayerMessage::NextResolved {
      id,
      result: Ok(stream::Playable {
        source: source.0,
        loudness,
      }),
    })),
    Effect::ResolveNext { id, track, options } => {
      let backend = Arc::clone(backend);
      Task::future(async move {
        let result = tokio::time::timeout(
          stream::RESOLVE_TIMEOUT,
          stream::resolve_source(backend, *track, options),
        )
        .await
        .unwrap_or_else(|_| Err("Stream request timed out".into()));
        Message::Player(PlayerMessage::NextResolved { id, result })
      })
    }
    Effect::AudioPrepareNext(id, source, start, level) => {
      backend.engine.prepare_next(id, source.0, start, level);
      Task::none()
    }
    Effect::AudioDropNext => {
      backend.engine.drop_next();
      Task::none()
    }
    effect @ (Effect::OfflineSave(_)
    | Effect::OfflineWake(..)
    | Effect::OfflineSettleLater(_)
    | Effect::OfflineErase(..)
    | Effect::OfflineWrite(..)) => offline::run(effect, backend),
    Effect::AbortSearch
    | Effect::AbortDownload
    | Effect::RunDownload(_)
    | Effect::CoreJson { .. } => Task::none(),
    Effect::RetryImages(delay) => Task::future(async move {
      tokio::time::sleep(delay).await;
      Message::RetryImages
    }),
    Effect::AskNeighbours(id, video) => {
      let core = Arc::clone(&backend.core);
      Task::future(async move {
        let page = riff_core::radio::neighbours(&core, &video).await;
        Message::Neighbours(neighbours::Reply::Page(id, page.map(Arc::new)))
      })
    }
    Effect::WriteReserve(reserve, path, generation) => {
      Task::future(tokio::task::spawn_blocking(move || {
        let store = riff_core::persist::Store::for_path(&path);
        if let Err(err) = store.write(generation, &reserve.to_json()) {
          tracing::warn!(error = %err, "writing neighbours.json");
        }
      }))
      .discard()
    }
    Effect::CloseReserve(reserve) => {
      let store = riff_core::persist::Store::for_path(&neighbours::path());
      if let Err(err) = store.write_final(&reserve.to_json()) {
        tracing::warn!(error = %err, "writing neighbours.json");
      }
      Task::none()
    }
    Effect::Taste(job) => {
      let epoch = job.epoch();
      Task::future(tokio::task::spawn_blocking(move || job.run())).map(move |done| {
        Message::Taste(Box::new(done.unwrap_or_else(|_| taste::Done::lost(epoch))))
      })
    }
    Effect::WriteTaste(job) => {
      Task::future(tokio::task::spawn_blocking(move || job.run())).discard()
    }
    Effect::CloseTaste(job) => {
      job.close();
      Task::none()
    }
    Effect::ScheduleSave(generation) => Task::future(async move {
      tokio::time::sleep(SAVE_DELAY).await;
      Message::Ui(UiMessage::SaveDue(generation))
    }),
    Effect::WriteUserData(data, path, generation) => {
      after_copy(move || backups::write_user_data(&data, &path, generation, &backups::DAILY))
    }
    Effect::SaveResume(_) | Effect::SaveResumePosition(_) if !crate::resume::installed() => {
      Task::none()
    }
    Effect::SaveResume(state) => {
      crate::resume::set_state(*state);
      Task::future(tokio::task::spawn_blocking(crate::resume::flush)).discard()
    }
    Effect::SaveResumePosition(position) => {
      crate::resume::set_position(position);
      Task::future(tokio::task::spawn_blocking(crate::resume::flush)).discard()
    }
    Effect::TvkPanelGrace(generation, delay) => Task::future(async move {
      tokio::time::sleep(delay).await;
      Message::Lyrics(LyricsMessage::Tvk(
        crate::lyrics::tvk::TvkMessage::PanelGrace(generation),
      ))
    }),
    Effect::ResumeRetry(token, delay) => Task::future(async move {
      tokio::time::sleep(delay).await;
      Message::Player(PlayerMessage::ResumeRetry(token))
    }),
    Effect::HoverRest(delay) => Task::future(async move {
      tokio::time::sleep(delay).await;
      Message::Ui(UiMessage::RowRested(Instant::now()))
    }),
    Effect::ResolveRetry {
      token,
      delay,
      start,
      crossfade,
    } => Task::future(async move {
      tokio::time::sleep(delay).await;
      Message::Player(PlayerMessage::ResolveRetry {
        token,
        start,
        crossfade,
      })
    }),
    Effect::Toast(text, kind) => Task::done(Message::ShowToast(text, kind, None)),
    Effect::LastingToast(text, kind, duration) => {
      Task::done(Message::ShowToast(text, kind, Some(duration)))
    }
    Effect::PrepareAutoplay { seed, body } => {
      let backend = Arc::clone(backend);
      Task::future(async move {
        Message::Player(PlayerMessage::AutoplayReady(Box::new(
          autoplay_candidates(backend, *seed, body).await,
        )))
      })
    }
    Effect::GenerateSongMixes(job) => {
      let backend = Arc::clone(backend);
      Task::future(async move {
        let token = job.token;
        let mixes = job
          .run(|body| radio_tracks(Arc::clone(&backend), body))
          .await;
        Message::Ui(UiMessage::SongMixesReady {
          token,
          mixes: Box::new(mixes),
        })
      })
    }
    Effect::CheckNetwork => Task::future(tokio::task::spawn_blocking(
      crate::system::network::is_online,
    ))
    .map(|online| Message::Ui(UiMessage::NetworkStatus(online.unwrap_or(true)))),
    Effect::FindDesktopCover => Task::future(tokio::task::spawn_blocking(
      crate::system::wallpaper::desktop_cover,
    ))
    .map(|cover| Message::Settings(SettingsMessage::WallpaperCover(cover.unwrap_or(None)))),
    Effect::SystemRegion => Task::future(tokio::task::spawn_blocking(
      crate::system::platform::system_region,
    ))
    .map(|region| {
      let message = ExploreMessage::SystemRegion(region.unwrap_or(None));
      Message::Ui(UiMessage::Explore(message))
    }),
    Effect::WriteListenStats(stats, path, generation) => {
      Task::future(tokio::task::spawn_blocking(move || {
        let store = riff_core::persist::Store::for_path(&path);
        if let Err(err) = store.write(generation, &stats.to_json()) {
          tracing::warn!(error = %err, "writing listen-stats.json");
        }
      }))
      .discard()
    }
    Effect::CloseListenStats(stats) => {
      let store = riff_core::persist::Store::for_path(&listen_stats::path());
      if let Err(err) = store.write_final(&stats.to_json()) {
        tracing::warn!(error = %err, "writing listen-stats.json");
      }
      Task::none()
    }
    Effect::WriteListenMonths(months, path, generation) => {
      Task::future(tokio::task::spawn_blocking(move || {
        let store = riff_core::persist::Store::for_path(&path);
        if let Err(err) = store.write(generation, &months.to_json()) {
          tracing::warn!(error = %err, "writing listen-months.json");
        }
      }))
      .discard()
    }
    Effect::CloseListenMonths(months) => {
      let store = riff_core::persist::Store::for_path(&listen_months::path());
      if let Err(err) = store.write_final(&months.to_json()) {
        tracing::warn!(error = %err, "writing listen-months.json");
      }
      Task::none()
    }
    Effect::ReadListenLog(job) => Task::future(tokio::task::spawn_blocking(move || job.run()))
      .then(|read| match read {
        Ok(read) => Task::done(Message::ListenLogRead(Box::new(read))),
        Err(err) => {
          tracing::warn!(error = %err, "reading the listening log");
          Task::none()
        }
      }),
    Effect::WriteListenLog(job) => Task::future(tokio::task::spawn_blocking(move || job.run()))
      .map(|moved| Message::ListenLogRolled(moved.unwrap_or_default())),
    Effect::ReplaceListenLog(job) => Task::future(tokio::task::spawn_blocking(move || job.run()))
      .map(|_| Message::ListenLogReplaced),
    Effect::ForgetListens(job) => {
      let had = job.had;
      Task::future(tokio::task::spawn_blocking(move || job.run()))
        .map(move |gone| Message::ListensForgotten(had || gone.unwrap_or(false)))
    }
    Effect::ImportListens(from, job) => {
      Task::future(tokio::task::spawn_blocking(move || job.run())).map(move |done| {
        let done = done.unwrap_or(Err(listen_log::ImportFailure::Unwritable));
        Message::ListenLogImported(from, done.map(Box::new))
      })
    }
    Effect::CloseListenLog(job) => {
      job.run();
      Task::none()
    }
    Effect::FocusId(id) => iced::widget::operation::focus(id),
    Effect::CopyText(text) => iced::clipboard::write(text),
    Effect::ShareLinesScroll(y) => iced::widget::operation::scroll_to(
      crate::screens::share_card::LINES_ID,
      scrollable::AbsoluteOffset {
        x: None,
        y: Some(y),
      },
    ),
    Effect::RenderCard(token, output, data) => Task::future(async move {
      let drawn = crate::share_card::render_within(*data).await;
      let drawn = drawn.map(|image| CardImage(Arc::new(image)));
      Message::Share(ShareMessage::Rendered(token, output, drawn))
    }),
    Effect::CopyCard(card) => Task::future(tokio::task::spawn_blocking(move || {
      output::copy(&mut output::SystemClipboard, &card.0)
    }))
    .map(|done| {
      let done = done.unwrap_or_else(|err| Err(ClipboardError::Failed(err.to_string())));
      Message::Share(ShareMessage::Copied(done))
    }),
    Effect::SaveCard(card, name) => pick_dialog().then(move |dialog| {
      let (card, name) = (card.clone(), name.clone());
      Task::future(async move {
        let Some(file) = dialog
          .set_file_name(name)
          .add_filter("PNG", &["png"])
          .save_file()
          .await
        else {
          return Message::Share(ShareMessage::Saved(Ok(false)));
        };
        let path = file.path().to_path_buf();
        let done = tokio::task::spawn_blocking(move || output::save_png(path, &card.0))
          .await
          .unwrap_or_else(|err| Err(err.to_string()));
        Message::Share(ShareMessage::Saved(done.map(|_| true)))
      })
    }),
    Effect::PickFiles => pick_dialog().then(|dialog| {
      Task::future(async move {
        let files = dialog
          .add_filter("Audio", &riff_core::services::playback::PLAYABLE)
          .pick_files()
          .await
          .unwrap_or_default();
        Message::Ui(UiMessage::LocalPicked(
          files.iter().map(|file| file.path().to_path_buf()).collect(),
          false,
        ))
      })
    }),
    Effect::PickFolder => pick_dialog().then(|dialog| {
      Task::future(async move {
        let folder = dialog.pick_folder().await;
        Message::Ui(UiMessage::LocalPicked(
          folder
            .iter()
            .map(|folder| folder.path().to_path_buf())
            .collect(),
          true,
        ))
      })
    }),
    Effect::PickPlaylistCover(id) => pick_dialog().then(move |dialog| {
      let id = id.clone();
      Task::future(async move {
        let file = dialog
          .add_filter("Image", &["png", "jpg", "jpeg"])
          .pick_file()
          .await;
        Message::Ui(UiMessage::PlaylistCoverPicked(
          id,
          file.map(|file| file.path().to_path_buf()),
        ))
      })
    }),
    Effect::PickFavoritesCover => pick_dialog().then(|dialog| {
      Task::future(async move {
        let file = dialog
          .add_filter("Image", &["png", "jpg", "jpeg"])
          .pick_file()
          .await;
        Message::Ui(UiMessage::FavoritesCoverPicked(
          file.map(|file| file.path().to_path_buf()),
        ))
      })
    }),
    Effect::PickBackground => pick_dialog().then(move |dialog| {
      Task::future(async move {
        let file = dialog
          .add_filter("Image", &["png", "jpg", "jpeg"])
          .pick_file()
          .await;
        Message::Settings(SettingsMessage::Visual(VisualMessage::BackgroundPicked(
          file.map(|file| file.path().to_path_buf()),
        )))
      })
    }),
    Effect::ExportPlaylist { name, content } => pick_dialog().then(move |dialog| {
      let (name, content) = (name.clone(), content.clone());
      Task::future(async move {
        let Some(file) = dialog
          .set_file_name(name)
          .add_filter("JSON", &["json"])
          .save_file()
          .await
        else {
          return Message::NoOp;
        };
        let written = riff_core::local_media::write_playlists_export(file.path(), &content);
        let result = if written["success"] == true {
          Ok(file.path().display().to_string())
        } else {
          Err(
            written["error"]
              .as_str()
              .unwrap_or("Export failed")
              .to_string(),
          )
        };
        Message::Ui(UiMessage::PlaylistExported(result))
      })
    }),
    Effect::ScanLocal(paths) => Task::future(tokio::task::spawn_blocking(move || {
      riff_core::local_media::local_files_metadata(paths)
    }))
    .map(|found| {
      Message::Ui(UiMessage::LocalFound(tracks_from(&Value::Array(
        found.unwrap_or_default(),
      ))))
    }),
    Effect::ScanDropped(paths) => off_thread(move || {
      let (folders, files): (Vec<PathBuf>, Vec<PathBuf>) =
        paths.into_iter().partition(|path| path.is_dir());
      let files = files
        .into_iter()
        .filter(|path| riff_core::local_media::is_audio_file(path))
        .collect();
      (folders, files)
    })
    .map(|(folders, files)| Message::Ui(UiMessage::DroppedSorted(folders, files))),
    Effect::ScanFolders {
      folders,
      known,
      room,
    } => {
      off_thread(move || riff_core::local_media::scan_folders(&folders, &known, room)).map(|scan| {
        Message::Ui(UiMessage::FoldersRead {
          added: tracks_from(&Value::Array(scan.added)),
          changed: tracks_from(&Value::Array(scan.changed)),
          missing: scan.missing,
          truncated: scan.truncated,
        })
      })
    }
    Effect::RescanLocal(paths) => Task::future(tokio::task::spawn_blocking(move || {
      riff_core::local_media::rescan_local_metadata(paths)
    }))
    .map(|found| {
      Message::Ui(UiMessage::LocalRescanned(tracks_from(&Value::Array(
        found.unwrap_or_default(),
      ))))
    }),
    Effect::CheckUpdate => Task::future(updates::check_latest()).map(Message::UpdateChecked),
    // After `Launched`, the application closes (`Quit` path) so the installer replaces the binary.
    Effect::InstallUpdate(release) => {
      Task::stream(update_install::run(release).flat_map(|event| {
        let launched = event == update_install::InstallEvent::Launched;
        iced::futures::stream::iter(
          std::iter::once(Message::UpdateInstallEvent(event))
            .chain(launched.then_some(Message::System(SystemEvent::Quit))),
        )
      }))
    }
    Effect::EnterMiniWindow => latest.and_then(|id| {
      Task::batch([
        window::maximize(id, false),
        window::set_min_size(id, Some(MINI_MIN)),
        window::resize(id, MINI_SIZE),
        window::set_level(id, window::Level::AlwaysOnTop),
      ])
    }),
    Effect::ResizeMini(min, size) => latest.and_then(move |id| {
      Task::batch([
        window::set_min_size(id, Some(min)),
        window::resize(id, size),
      ])
    }),
    Effect::LeaveMiniWindow(position, size, maximized, minimum) => latest.and_then(move |id| {
      Task::batch([
        window::set_level(id, window::Level::Normal),
        window::set_min_size(id, Some(minimum)),
        window::resize(id, size),
        window::move_to(id, position),
        window::maximize(id, maximized),
      ])
    }),
    Effect::UpdateYtDlp => {
      let core = Arc::clone(&backend.core);
      Task::future(riff_core::services::tools::update_yt_dlp_if_managed(core)).discard()
    }
    Effect::PanelControlsTimer(generation, delay) => Task::future(async move {
      tokio::time::sleep(delay).await;
      Message::Ui(UiMessage::PanelControlsDue(generation))
    }),
    Effect::DropTimer(generation) => Task::future(async move {
      tokio::time::sleep(DROP_DELAY).await;
      Message::Ui(UiMessage::DropFlush(generation))
    }),
    Effect::AudioLoad(path) => {
      let level = TrackLevel::default();
      backend
        .engine
        .load(Source::File(path), Duration::ZERO, true, level);
      Task::none()
    }
    Effect::LoadLanguage(lang) => {
      Task::future(load_language(Arc::clone(backend), lang)).map(Message::LanguageLoaded)
    }
    Effect::LoadThemeFile(id) => Task::future(async move {
      let loaded = file::load(&paths::themes_dir(), &id)
        .map(Box::new)
        .map_err(|err| err.to_string());
      Message::ThemeFileLoaded(id, loaded)
    }),
  }
}

fn chrome_task(action: chrome::Action) -> Task<Message> {
  let latest = window::latest();
  match action {
    chrome::Action::Drag => latest.and_then(window::drag),
    chrome::Action::Resize(direction) => {
      latest.and_then(move |id| window::drag_resize(id, direction))
    }
    chrome::Action::ToggleMaximize => latest.and_then(window::toggle_maximize),
    chrome::Action::Minimize => latest.and_then(|id| window::minimize(id, true)),
    chrome::Action::Close => Task::none(),
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::theme::{ThemeSource, contrast};
  use crate::widgets::menu::MenuItem;

  /// Message of a shortcut, without the `Shortcut` wrapper of letters.
  fn pressed(key: keyboard::Key, modifiers: keyboard::Modifiers) -> Option<Message> {
    match shortcut(&key, modifiers) {
      Some(Message::Shortcut(message)) => Some(*message),
      other => other,
    }
  }

  /// State touched by the six letters.
  fn letter_state(app: &App) -> String {
    format!(
      "{} {} {} {:?} {} {}",
      app.data.muted,
      app.player.shuffle,
      app.player.repeat,
      app.settings.side_panel,
      app.lyrics.tvk_open,
      app.window.mini.is_some()
    )
  }

  #[test]
  fn the_compact_mode_keeps_the_main_window_on_top() {
    assert!(main_on_top(true, false));
    assert!(main_on_top(false, true));
    assert!(!main_on_top(false, false));
    let mut app = app();
    app.window.mini = Some(crate::window::PreMini {
      bounds: crate::window::WindowBounds::default(),
      is_maximized: false,
    });
    for _ in 0..2 {
      let effects = app.update(Message::ToggleMainAlwaysOnTop);
      assert!(!effects.contains(&Effect::MainLevel(false)));
      assert!(effects.contains(&Effect::MainLevel(true)));
    }
  }

  #[test]
  fn the_tray_toggle_flips_the_main_window_level_and_saves() {
    let mut app = app();
    assert!(!app.settings.main_always_on_top);
    let on = app.update(Message::ToggleMainAlwaysOnTop);
    assert!(app.settings.main_always_on_top);
    assert!(on.contains(&Effect::MainLevel(true)));
    assert!(on.iter().any(|effect| matches!(
      effect,
      Effect::SaveSettings(settings) if settings.main_always_on_top
    )));
    let off = app.update(Message::ToggleMainAlwaysOnTop);
    assert!(!app.settings.main_always_on_top);
    assert!(off.contains(&Effect::MainLevel(false)));
  }

  #[test]
  fn the_always_on_top_setting_maps_to_the_window_level() {
    assert_eq!(mini_level(true), window::Level::AlwaysOnTop);
    assert_eq!(mini_level(false), window::Level::Normal);
  }

  fn app_playing() -> App {
    let mut app = app();
    app.player.current = Some(crate::user_data::Track {
      id: Some("a".to_string()),
      title: Some("Titre".to_string()),
      ..crate::user_data::Track::default()
    });
    app.mark_resume_saved();
    app
  }

  #[test]
  fn the_six_letters_act_without_a_dialog_box() {
    use keyboard::Modifiers as M;
    for key in ["m", "h", "r", "l", "f", "p"] {
      let mut app = app_playing();
      app.lyrics.lyrics = Some(crate::lyrics::model::Lyrics::parse("[00:01.00]one", false));
      let before = letter_state(&app);
      let message = shortcut(&letter(key), M::empty()).expect(key);
      let effects = app.update(message);
      assert!(
        letter_state(&app) != before || !effects.is_empty(),
        "{key} has no effect"
      );
    }
  }

  #[test]
  fn the_six_letters_do_nothing_under_a_dialog_box() {
    use keyboard::Modifiers as M;
    let openers: [fn(&mut App); 2] = [
      |app| {
        app.update(Message::OpenDialog(sample_dialog(), None));
      },
      |app| {
        app.open_modal(crate::ui::Modal::Audio);
      },
    ];
    for open in openers {
      for key in ["m", "h", "r", "l", "f", "p"] {
        let mut app = app_playing();
        open(&mut app);
        let before = letter_state(&app);
        let message = shortcut(&letter(key), M::empty()).expect(key);
        let effects = app.update(message);
        assert_eq!(letter_state(&app), before, "{key} under a dialog");
        assert!(effects.is_empty(), "{key} under a dialog: {effects:?}");
      }
    }
  }

  #[test]
  fn the_other_shortcuts_are_unchanged_under_a_dialog_box() {
    use keyboard::Modifiers as M;
    assert!(matches!(
      shortcut(&named(key::Named::Space), M::empty()),
      Some(Message::Player(PlayerMessage::TogglePlay))
    ));
    assert!(matches!(
      shortcut(&named(key::Named::Tab), M::empty()),
      Some(Message::FocusMove { back: false })
    ));
    assert!(matches!(
      shortcut(&letter("k"), M::CTRL),
      Some(Message::Ui(UiMessage::FocusSearch))
    ));
    let mut app = app_playing();
    app.update(Message::OpenDialog(sample_dialog(), None));
    app.update(Message::Escape);
    assert!(app.dialog.is_none(), "Escape always closes the dialog");
  }

  fn named(key: key::Named) -> keyboard::Key {
    keyboard::Key::Named(key)
  }

  fn letter(text: &str) -> keyboard::Key {
    keyboard::Key::Character(text.into())
  }

  #[test]
  fn a_settings_scene_opens_the_page_on_its_category() {
    let mut app = App::new(
      PersistedWindowState::default(),
      NativeSettings::default(),
      I18n::default(),
    );
    apply_scene(
      &mut app,
      "settings-storage",
      std::path::Path::new("scene.mp3"),
    );
    assert_eq!(app.screen, Screen::Settings);
    assert_eq!(app.settings.settings_cat, "storage");
    apply_scene(&mut app, "settings", std::path::Path::new("scene.mp3"));
    assert_eq!(
      app.settings.settings_cat, "storage",
      "without category, the saved one stays"
    );
    apply_scene(
      &mut app,
      "settings-find-lyrics",
      std::path::Path::new("scene.mp3"),
    );
    assert_eq!(app.ui.prefs.query, "lyrics");
    assert_eq!(app.settings.settings_cat, "storage");
  }

  #[test]
  fn the_shortcuts_of_riff_are_mapped() {
    use keyboard::Modifiers as M;
    let player = |key, modifiers| match pressed(key, modifiers) {
      Some(Message::Player(message)) => format!("{message:?}"),
      other => format!("{other:?}"),
    };
    assert_eq!(player(named(key::Named::Space), M::empty()), "TogglePlay");
    assert_eq!(player(named(key::Named::ArrowRight), M::CTRL), "Next");
    assert_eq!(player(named(key::Named::ArrowLeft), M::CTRL), "Prev");
    assert_eq!(
      player(named(key::Named::ArrowRight), M::SHIFT),
      "SeekBy(5.0)"
    );
    assert_eq!(
      player(named(key::Named::ArrowLeft), M::SHIFT),
      "SeekBy(-5.0)"
    );
    assert_eq!(player(named(key::Named::ArrowUp), M::CTRL), "VolumeBy(1.0)");
    assert_eq!(
      player(named(key::Named::ArrowDown), M::CTRL),
      "VolumeBy(-1.0)"
    );
    assert_eq!(player(letter("m"), M::empty()), "ToggleMute");
    assert_eq!(player(letter("H"), M::empty()), "ToggleShuffle");
    assert_eq!(player(letter("r"), M::empty()), "ToggleRepeat");
    assert!(matches!(
      pressed(letter("k"), M::CTRL),
      Some(Message::Ui(UiMessage::FocusSearch))
    ));
    assert!(pressed(letter("k"), M::empty()).is_none());
    assert!(pressed(letter("m"), M::CTRL).is_none());
    assert!(pressed(named(key::Named::ArrowRight), M::empty()).is_none());
    assert!(matches!(
      pressed(named(key::Named::Escape), M::empty()),
      Some(Message::Escape)
    ));
    assert!(matches!(
      pressed(named(key::Named::ArrowLeft), M::ALT),
      Some(Message::Back)
    ));
  }

  #[test]
  fn l_f_and_p_open_the_lyrics_the_karaoke_and_the_compact_mode() {
    use keyboard::Modifiers as M;
    assert!(matches!(
      pressed(letter("l"), M::empty()),
      Some(Message::Ui(UiMessage::Side(SidePanel::Lyrics)))
    ));
    assert!(matches!(
      pressed(letter("F"), M::empty()),
      Some(Message::Lyrics(LyricsMessage::OpenTvk))
    ));
    assert!(matches!(
      pressed(letter("p"), M::empty()),
      Some(Message::ToggleMiniMode)
    ));
    for key in ["l", "f", "p"] {
      assert!(pressed(letter(key), M::CTRL).is_none(), "Ctrl+{key}");
    }
  }

  #[test]
  fn l_f_and_p_do_nothing_when_a_text_field_has_taken_the_key() {
    let key_event = |key: &str| {
      Event::Keyboard(keyboard::Event::KeyPressed {
        key: letter(key),
        modified_key: letter(key),
        physical_key: key::Physical::Unidentified(key::NativeCode::Unidentified),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::empty(),
        text: None,
        repeat: false,
      })
    };
    for key in ["l", "f", "p"] {
      assert!(
        window_event(
          key_event(key),
          event::Status::Captured,
          window::Id::unique()
        )
        .is_none(),
        "{key} in a field"
      );
      assert!(
        window_event(key_event(key), event::Status::Ignored, window::Id::unique()).is_some(),
        "{key} outside a field"
      );
    }
  }

  #[test]
  fn p_leaves_an_open_mini_lyrics_window_as_it_is() {
    let mut app = app();
    app.settings.visual.mini_lyrics = true;
    app.lyrics.mini_open = true;
    let effects = app.update(Message::ToggleMiniMode);
    assert_eq!(effects, vec![Effect::EnterMiniWindow]);
    assert!(app.lyrics.mini_open && app.settings.visual.mini_lyrics);
    let effects = app.update(Message::ToggleMiniMode);
    assert!(
      matches!(effects.as_slice(), [Effect::LeaveMiniWindow(..)]),
      "{effects:?}"
    );
    assert!(app.lyrics.mini_open && app.settings.visual.mini_lyrics);
  }

  #[test]
  fn the_ticker_has_a_size_or_iced_drops_it() {
    assert!(
      !ticker(crate::widgets::ticker::PERIOD)
        .as_widget()
        .size_hint()
        .is_void()
    );
  }

  #[test]
  fn start_args_read_a_scene() {
    let args = StartArgs::parse(
      [
        "--scene",
        "b",
        "--scene-file",
        "f.mp3",
        "--scene-log",
        "l.csv",
        "--scene-seconds",
        "72",
        "--scene-pause",
        "20",
      ]
      .map(String::from),
    );
    assert_eq!(
      args.scene,
      Some(SceneArgs {
        name: "b".into(),
        file: "f.mp3".into(),
        log: "l.csv".into(),
        seconds: 72,
        pause_after: Some(20),
        unthrottled: false
      })
    );
    assert_eq!(StartArgs::parse(["--dev".to_string()]).scene, None);
  }

  #[test]
  fn arrows_and_a_captured_escape_reach_the_search_panel() {
    for (key, down) in [(key::Named::ArrowDown, true), (key::Named::ArrowUp, false)] {
      assert!(matches!(
        pressed(named(key), keyboard::Modifiers::empty()),
        Some(Message::Ui(UiMessage::SearchMove(moved))) if moved == down
      ));
    }
    let escape = |status| {
      window_event(
        Event::Keyboard(keyboard::Event::KeyPressed {
          key: named(key::Named::Escape),
          modified_key: named(key::Named::Escape),
          physical_key: keyboard::key::Physical::Unidentified(
            keyboard::key::NativeCode::Unidentified,
          ),
          location: keyboard::Location::Standard,
          modifiers: keyboard::Modifiers::empty(),
          text: None,
          repeat: false,
        }),
        status,
        window::Id::unique(),
      )
    };
    assert!(matches!(
      escape(event::Status::Captured),
      Some(Message::Ui(UiMessage::SearchEscape))
    ));
    assert!(matches!(
      escape(event::Status::Ignored),
      Some(Message::Escape)
    ));
  }

  /// `key` is the key without its modifiers: "?" is only in `modified_key`, whatever the layout.
  #[test]
  fn a_question_mark_asks_for_the_shortcuts_window() {
    let pressed = |key: &str, modified: &str, status| {
      window_event(
        Event::Keyboard(keyboard::Event::KeyPressed {
          key: letter(key),
          modified_key: letter(modified),
          physical_key: key::Physical::Unidentified(key::NativeCode::Unidentified),
          location: keyboard::Location::Standard,
          modifiers: keyboard::Modifiers::SHIFT,
          text: None,
          repeat: false,
        }),
        status,
        window::Id::unique(),
      )
    };
    for base in [",", "/"] {
      assert!(
        matches!(
          pressed(base, "?", event::Status::Ignored),
          Some(Message::Shortcut(inner))
            if matches!(*inner, Message::Ui(UiMessage::ShowShortcuts))
        ),
        "{base}"
      );
      assert!(pressed(base, "?", event::Status::Captured).is_none());
      assert!(pressed(base, base, event::Status::Ignored).is_none());
    }
  }

  #[test]
  fn the_shortcuts_window_opens_and_escape_closes_it() {
    let mut app = app();
    let ask = || Message::Shortcut(Box::new(Message::Ui(UiMessage::ShowShortcuts)));
    assert_eq!(app.update(ask()), vec![Effect::FocusOverlay]);
    assert_eq!(app.ui.modal, Some(crate::ui::Modal::Shortcuts));
    // Keys meant for the page behind do nothing.
    assert!(app.update(ask()).is_empty());
    app.update(Message::Escape);
    assert_eq!(app.ui.modal, None);
  }

  /// The compact window draws no modal: an invisible one would swallow every letter.
  #[test]
  fn the_compact_window_has_no_shortcuts_window() {
    let mut app = app();
    let side = crate::theme::tokens::compact::LAYOUT_MAX_WIDTH;
    app.window.resized(iced::Size::new(side, side));
    assert!(app.compact_layout());
    app.update(Message::Ui(UiMessage::ShowShortcuts));
    assert_eq!(app.ui.modal, None);
  }

  #[test]
  fn window_events_are_tagged_with_their_window() {
    let id = window::Id::unique();
    let message = window_event(
      Event::Window(window::Event::CloseRequested),
      event::Status::Ignored,
      id,
    );
    assert!(
      matches!(message, Some(Message::ForWindow(from, inner)) if from == id && matches!(*inner, Message::CloseRequested))
    );
  }

  #[test]
  fn the_mini_window_only_listens_to_its_own_bounds_and_close() {
    assert!(matches!(
      mini_message(Message::CloseRequested),
      Some(Message::Lyrics(LyricsMessage::MiniClosed))
    ));
    assert!(matches!(
      mini_message(Message::WindowResized(Size::new(1.0, 2.0))),
      Some(Message::Lyrics(LyricsMessage::MiniResized(_)))
    ));
    assert!(
      mini_message(Message::WindowMoved(Point::new(-32000.0, -32000.0))).is_none(),
      "reduced window"
    );
    assert!(mini_message(Message::WindowRescaled(2.0)).is_none());
  }

  fn saved_window_settings() -> window::Settings {
    PersistedWindowState {
      is_maximized: true,
      ..PersistedWindowState::default()
    }
    .settings()
  }

  #[test]
  fn a_tray_launch_hides_the_window_and_holds_back_the_mini_window_and_the_splash() {
    let mut settings = saved_window_settings();
    let plan = boot_plan(true, true, true, &mut settings);
    assert!(plan.start_hidden && !settings.visible && !settings.maximized);
    assert!(!plan.open_mini && !plan.splash);
    assert_eq!(
      plan.deferred,
      crate::window::DeferredMode {
        maximized: true,
        fullscreen: false,
        mini_lyrics: true
      }
    );
  }

  #[test]
  fn a_normal_launch_or_a_missing_tray_shows_the_window() {
    for (tray_arg, tray_expected) in [(false, true), (true, false), (false, false)] {
      let mut settings = saved_window_settings();
      let plan = boot_plan(tray_arg, tray_expected, true, &mut settings);
      assert!(!plan.start_hidden && settings.visible && settings.maximized);
      assert!(plan.open_mini && plan.splash);
      assert_eq!(plan.deferred, crate::window::DeferredMode::default());
    }
    let mut settings = saved_window_settings();
    assert!(!boot_plan(false, true, false, &mut settings).open_mini);
  }

  #[test]
  fn quitting_a_tray_session_keeps_the_saved_maximized_and_fullscreen_states() {
    let deferred = crate::window::DeferredMode {
      maximized: true,
      fullscreen: false,
      mini_lyrics: false,
    };
    let known = |is_maximized, is_full_screen| Message::CloseStateKnown {
      is_maximized,
      is_full_screen,
    };
    let flags = |message: Message| match message {
      Message::CloseStateKnown {
        is_maximized,
        is_full_screen,
      } => Some((is_maximized, is_full_screen)),
      _ => None,
    };
    assert_eq!(
      flags(with_deferred_close_state(deferred, known(false, false))),
      Some((true, false))
    );
    assert_eq!(
      flags(with_deferred_close_state(
        crate::window::DeferredMode::default(),
        known(false, false)
      )),
      Some((false, false))
    );
    assert!(flags(with_deferred_close_state(deferred, Message::CloseRequested)).is_none());
    let mut app = app();
    let effects = app.update(with_deferred_close_state(deferred, known(false, false)));
    let [Effect::SaveWindowAndExit(state, _)] = effects.as_slice() else {
      panic!("{effects:?}")
    };
    assert!(state.is_maximized && !state.is_full_screen);
  }

  #[test]
  fn start_args_read_the_tray_launch_and_keep_the_other_arguments() {
    let args = |list: &[&str]| StartArgs::parse(list.iter().map(|arg| (*arg).to_string()));
    assert!(!args(&[]).tray);
    assert!(args(&["--tray"]).tray);
    let both = args(&["--tray", "--dev", "a.mp3"]);
    assert!(both.tray && both.dev);
    assert_eq!(both.files, vec![PathBuf::from("a.mp3")]);
  }

  #[test]
  fn start_args_read_the_measures() {
    let args =
      StartArgs::parse(["--bench-scroll", "a.csv", "--latency-log", "b.csv"].map(str::to_string));
    assert_eq!(args.bench_scroll, Some(PathBuf::from("a.csv")));
    assert_eq!(args.latency_log, Some(PathBuf::from("b.csv")));
  }

  #[test]
  fn start_args_read_dev_and_the_startup_probe() {
    let args = |list: &[&str]| StartArgs::parse(list.iter().map(|arg| (*arg).to_string()));
    assert_eq!(args(&[]), StartArgs::default());
    assert!(args(&["--dev"]).dev);
    assert_eq!(
      args(&["--t0", "12", "--startup-log", "a.csv"]).startup_probe,
      Some((12, PathBuf::from("a.csv")))
    );
    assert_eq!(
      args(&["--t0", "not a number", "--startup-log", "a.csv"]).startup_probe,
      None
    );
    assert_eq!(args(&["--t0", "12"]).startup_probe, None);
  }

  fn app() -> App {
    App::new(
      PersistedWindowState::default(),
      NativeSettings::default(),
      I18n::default(),
    )
  }

  fn sample_menu() -> Box<Menu<Message>> {
    Box::new(Menu {
      position: Point::new(10.0, 20.0),
      items: vec![MenuItem::new(
        "Aller aux albums",
        Message::Navigate(Screen::Albums),
      )],
    })
  }

  fn sample_dialog() -> Dialog {
    Dialog {
      title: "Titre".to_string(),
      body: "Texte".to_string(),
      cancel: "Non".to_string(),
      confirm: Some("Oui".to_string()),
    }
  }

  #[test]
  fn opening_a_menu_moves_the_focus_into_it() {
    let mut app = app();
    assert_eq!(
      app.update(Message::OpenMenu(sample_menu())),
      vec![Effect::FocusOverlay]
    );
    assert!(app.menu.is_some());
  }

  #[test]
  fn escape_closes_the_menu_first() {
    let mut app = app();
    app.update(Message::OpenDialog(sample_dialog(), None));
    app.update(Message::OpenMenu(sample_menu()));
    assert_eq!(
      app.update(Message::Escape),
      vec![Effect::RestoreFocus(None)]
    );
    assert!(app.menu.is_none());
    assert!(app.dialog.is_some());
  }

  #[test]
  fn a_click_outside_closes_the_menu() {
    let mut app = app();
    app.update(Message::OpenMenu(sample_menu()));
    app.update(Message::CloseMenu);
    assert!(app.menu.is_none());
  }

  #[test]
  fn choosing_an_entry_closes_the_menu_and_runs_its_message() {
    let mut app = app();
    app.update(Message::OpenMenu(sample_menu()));
    let effects = app.update(Message::MenuChoose(Box::new(Message::Navigate(
      Screen::Albums,
    ))));
    assert!(app.menu.is_none());
    assert_eq!(app.screen, Screen::Albums);
    assert_eq!(
      effects,
      vec![
        Effect::RestoreFocus(None),
        Effect::SaveSettings(Box::new(app.settings.clone()))
      ]
    );
  }

  #[test]
  fn opening_a_dialog_moves_the_focus_into_it() {
    let mut app = app();
    assert_eq!(
      app.update(Message::OpenDialog(sample_dialog(), None)),
      vec![Effect::FocusOverlay]
    );
    assert!(app.dialog.is_some());
  }

  #[test]
  fn escape_closes_the_dialog_without_confirming() {
    let mut app = app();
    app.update(Message::OpenDialog(
      sample_dialog(),
      Some(Box::new(Message::Navigate(Screen::Albums))),
    ));
    assert_eq!(
      app.update(Message::Escape),
      vec![Effect::RestoreFocus(None)]
    );
    assert!(app.dialog.is_none());
    assert_eq!(app.screen, Screen::Home);
  }

  #[test]
  fn confirming_a_dialog_closes_it_and_runs_its_message() {
    let mut app = app();
    app.update(Message::OpenDialog(
      sample_dialog(),
      Some(Box::new(Message::Navigate(Screen::Albums))),
    ));
    app.update(Message::ConfirmDialog);
    assert!(app.dialog.is_none());
    assert_eq!(app.screen, Screen::Albums);
  }

  #[test]
  fn closing_a_dialog_does_not_run_its_message() {
    let mut app = app();
    app.update(Message::OpenDialog(
      sample_dialog(),
      Some(Box::new(Message::Navigate(Screen::Albums))),
    ));
    app.update(Message::CloseDialog);
    app.update(Message::ConfirmDialog);
    assert_eq!(app.screen, Screen::Home);
  }

  #[test]
  fn tab_stays_inside_an_open_overlay() {
    let mut app = app();
    let forward = Message::FocusMove { back: false };
    let backward = Message::FocusMove { back: true };
    assert_eq!(
      app.update(forward.clone()),
      vec![Effect::FocusNext { in_overlay: false }]
    );
    assert_eq!(
      app.update(backward.clone()),
      vec![Effect::FocusPrevious { in_overlay: false }]
    );
    app.update(Message::OpenDialog(sample_dialog(), None));
    assert_eq!(
      app.update(forward),
      vec![Effect::FocusNext { in_overlay: true }]
    );
    assert_eq!(
      app.update(backward),
      vec![Effect::FocusPrevious { in_overlay: true }]
    );
  }

  #[test]
  fn escape_dismisses_the_toast_after_the_overlays() {
    let mut app = app();
    app.update(Message::ShowToast(
      "note".to_string(),
      ToastKind::Info,
      None,
    ));
    assert!(app.toasts.active.is_some());
    app.update(Message::Escape);
    assert!(app.toasts.active.is_none());
  }

  #[test]
  fn escape_closes_the_code_editor_before_the_settings_under_it() {
    use crate::code_editor::{CodeEditor, EditorTarget};
    let mut app = app();
    app.screen = Screen::Settings;
    app.ui.editor = Some(CodeEditor::new(
      EditorTarget::Plugin("a.rhai".into()),
      "let x = 1;",
    ));
    app.update(Message::Escape);
    assert!(app.ui.editor.is_none());
    assert_eq!(app.screen, Screen::Settings);
  }

  #[test]
  fn escape_without_anything_open_removes_the_focus() {
    assert_eq!(app().update(Message::Escape), vec![Effect::Unfocus]);
  }

  #[test]
  fn a_toast_starts_its_timer_and_the_next_one_follows() {
    let mut app = app();
    let effects = app.update(Message::ShowToast("un".to_string(), ToastKind::Info, None));
    let first = app.toasts.active.clone().unwrap();
    assert_eq!(
      effects,
      vec![Effect::ToastTimer(
        first.id,
        first.timer_gen,
        first.duration
      )]
    );
    assert_eq!(
      app.update(Message::ShowToast(
        "deux".to_string(),
        ToastKind::Error,
        None
      )),
      Vec::new()
    );
    // The duration end starts the exit; the next one appears only once the exit is done (200 ms).
    assert_eq!(app.update(Message::ToastExpired(first.id)), Vec::new());
    assert_eq!(app.toasts.active.as_ref().map(|t| t.id), Some(first.id));
    let left = app.now;
    assert_eq!(
      app.toast_frame(left + Duration::from_millis(199)),
      Vec::new()
    );
    let effects = app.toast_frame(left + Duration::from_millis(200));
    let second = app.toasts.active.clone().unwrap();
    assert_eq!(second.message, "Deux");
    assert_eq!(
      effects,
      vec![Effect::ToastTimer(
        second.id,
        second.timer_gen,
        second.duration
      )]
    );
    assert_eq!(second.shown_at, Some(left + Duration::from_millis(200)));
  }

  #[test]
  fn hovering_a_toast_pauses_its_timer_and_leaving_resumes_it() {
    let mut app = app();
    let effects = app.update(Message::ShowToast(
      "un".to_string(),
      ToastKind::Info,
      Some(Duration::from_secs(3)),
    ));
    let toast = app.toasts.active.clone().unwrap();
    let start = toast.shown_at.unwrap();
    assert_eq!(
      effects,
      vec![Effect::ToastTimer(
        toast.id,
        toast.timer_gen,
        Duration::from_secs(3)
      )]
    );
    let at = |ms: u64| start + Duration::from_millis(ms);
    assert_eq!(
      app.update(Message::ToastHover(toast.id, true, at(1000))),
      Vec::new()
    );
    // The start timer fires during the hover: the notification stays.
    app.update(Message::ToastTimeout(toast.id, toast.timer_gen, at(3000)));
    assert_eq!(app.toasts.active.as_ref().unwrap().leaving_at, None);
    let effects = app.update(Message::ToastHover(toast.id, false, at(10_000)));
    let resumed = app.toasts.active.clone().unwrap();
    assert_eq!(
      effects,
      vec![Effect::ToastTimer(
        resumed.id,
        resumed.timer_gen,
        Duration::from_secs(2)
      )]
    );
    app.update(Message::ToastTimeout(
      resumed.id,
      resumed.timer_gen,
      at(12_000),
    ));
    assert_eq!(
      app.toasts.active.as_ref().unwrap().leaving_at,
      Some(at(12_000))
    );
  }

  #[test]
  fn a_hover_during_the_exit_changes_nothing_and_a_hovered_toast_asks_for_no_frames() {
    let mut app = app();
    app.update(Message::ShowToast("un".to_string(), ToastKind::Info, None));
    let toast = app.toasts.active.clone().unwrap();
    let start = toast.shown_at.unwrap();
    app.now = start + Duration::from_secs(1);
    app.update(Message::ToastHover(toast.id, true, app.now));
    assert!(
      !app.animation_needed(),
      "hovered and set: the frame bench stops"
    );
    app.update(Message::ToastHover(toast.id, false, app.now));
    let generation = app.toasts.active.as_ref().unwrap().timer_gen;
    let leaving = start + Duration::from_secs(4);
    app.update(Message::ToastTimeout(toast.id, generation, leaving));
    let before = app.toasts.clone();
    assert_eq!(
      app.update(Message::ToastHover(toast.id, true, leaving)),
      Vec::new()
    );
    assert_eq!(
      app.update(Message::ToastHover(toast.id, false, leaving)),
      Vec::new()
    );
    assert_eq!(app.toasts, before);
    app.now = leaving;
    assert!(app.animation_needed());
  }

  #[test]
  fn a_toast_asks_for_frames_until_it_has_settled_and_again_while_it_leaves() {
    let mut app = app();
    assert!(!app.animation_needed());
    app.update(Message::ShowToast("un".to_string(), ToastKind::Info, None));
    let shown = app.toasts.active.as_ref().and_then(|t| t.shown_at).unwrap();
    assert!(app.animation_needed());
    app.now = shown + Duration::from_millis(340);
    assert!(!app.animation_needed(), "set: the subscription stops");
    let id = app.toasts.active.as_ref().map(|t| t.id).unwrap();
    app.update(Message::ToastExpired(id));
    assert!(app.animation_needed(), "sortie en cours");
    app.toast_frame(app.now + Duration::from_millis(200));
    assert!(app.toasts.active.is_none() && !app.animation_needed());
  }

  #[test]
  fn the_spinner_toast_has_no_timer_and_keeps_asking_for_frames() {
    let mut app = app();
    let effects = app.update(Message::ShowToast(String::new(), ToastKind::Spinner, None));
    assert_eq!(effects, Vec::new());
    app.now += Duration::from_secs(60);
    assert!(app.animation_needed());
  }

  #[test]
  fn the_toast_queue_overflows_like_show_toast() {
    let mut app = app();
    for index in 0..15 {
      app.update(Message::ShowToast(
        format!("n{index}"),
        ToastKind::Info,
        None,
      ));
    }
    assert_eq!(app.toasts.queue.len(), toast::MAX_QUEUED);
    assert_eq!(
      app.toasts.queue.front().map(|t| t.message.as_str()),
      Some("N5")
    );
  }

  #[test]
  fn toasts_are_translated() {
    let cache = std::env::temp_dir().join("riff-app-i18n-absent");
    let mut app = App::new(
      PersistedWindowState::default(),
      NativeSettings::default(),
      I18n::load("ru", &cache),
    );
    app.update(Message::ShowToast(
      "Settings".to_string(),
      ToastKind::Info,
      None,
    ));
    assert_eq!(
      app.toasts.active.map(|t| t.message),
      Some("Настройки".to_string())
    );
  }

  #[test]
  fn each_navigation_changes_the_screen_and_remembers_it() {
    for screen in Screen::NAV.into_iter().chain(Screen::SECONDARY) {
      let mut app = app();
      app.update(Message::Navigate(Screen::History));
      let effects = app.update(Message::Navigate(screen));
      assert_eq!(app.screen, screen);
      assert_eq!(app.settings.screen, screen);
      if matches!(screen, Screen::Settings | Screen::Explore) {
        // Opening them also asks for what they show.
        assert_eq!(
          effects[0],
          Effect::SaveSettings(Box::new(app.settings.clone()))
        );
      } else if screen != Screen::History {
        assert_eq!(
          effects,
          vec![Effect::SaveSettings(Box::new(app.settings.clone()))]
        );
      }
    }
  }

  #[test]
  fn navigating_to_the_current_screen_keeps_the_history() {
    let mut app = app();
    assert_eq!(app.update(Message::Navigate(Screen::Home)), Vec::new());
    assert!(app.back_stack.is_empty());
  }

  #[test]
  fn back_returns_to_the_previous_screens() {
    let mut app = app();
    app.update(Message::Navigate(Screen::Albums));
    app.update(Message::Navigate(Screen::History));
    let effects = app.update(Message::Back);
    assert_eq!(app.screen, Screen::Albums);
    assert_eq!(app.settings.screen, Screen::Albums);
    assert_eq!(
      effects,
      vec![Effect::SaveSettings(Box::new(app.settings.clone()))]
    );
    app.update(Message::Back);
    assert_eq!(app.screen, Screen::Home);
  }

  #[test]
  fn back_without_history_does_nothing() {
    let mut app = app();
    assert_eq!(app.update(Message::Back), Vec::new());
    assert_eq!(app.screen, Screen::Home);
  }

  #[test]
  fn back_from_settings_without_history_returns_to_home() {
    let settings = NativeSettings {
      screen: Screen::Settings,
      ..NativeSettings::default()
    };
    let mut app = App::new(PersistedWindowState::default(), settings, I18n::default());
    let effects = app.update(Message::Back);
    assert_eq!(app.screen, Screen::Home);
    assert_eq!(app.settings.screen, Screen::Home);
    assert!(
      effects
        .iter()
        .any(|effect| matches!(effect, Effect::SaveSettings(_)))
    );
  }

  #[test]
  fn the_history_stays_bounded() {
    let mut app = app();
    for _ in 0..200 {
      app.update(Message::Navigate(Screen::Albums));
      app.update(Message::Navigate(Screen::History));
    }
    assert!(app.back_stack.len() <= MAX_BACK_STACK);
  }

  #[test]
  fn the_app_opens_on_the_remembered_screen() {
    let settings = NativeSettings {
      screen: Screen::History,
      ..NativeSettings::default()
    };
    let app = App::new(PersistedWindowState::default(), settings, I18n::default());
    assert_eq!(app.screen, Screen::History);
  }

  #[test]
  fn loaded_sets_the_duration_and_keeps_the_position_after_a_device_change() {
    let mut app = app();
    app.update(Message::Audio(AudioEvent::Position(Duration::from_secs(
      42,
    ))));
    app.update(Message::Audio(AudioEvent::Loaded {
      duration: Some(Duration::from_secs(200)),
      sample_rate: 48_000,
    }));
    assert_eq!(app.playback.position, Duration::from_secs(42));
    assert_eq!(app.playback.duration, Some(Duration::from_secs(200)));
  }

  #[test]
  fn loading_a_new_file_resets_the_position() {
    let mut app = app();
    app.update(Message::Audio(AudioEvent::Position(Duration::from_secs(
      42,
    ))));
    let path = std::path::PathBuf::from("titre.mp3");
    let effects = app.update(Message::LoadFile(path.clone()));
    assert_eq!(app.playback.position, Duration::ZERO);
    assert_eq!(app.playback.duration, None);
    assert_eq!(effects, vec![Effect::AudioLoad(path)]);
  }

  #[test]
  fn changing_the_language_loads_it_outside_of_update_and_saves() {
    let mut app = app();
    let effects = app.update(Message::SetLanguage("ru".into()));
    assert_eq!(app.settings.ui_lang, "ru");
    assert_eq!(
      effects,
      vec![
        Effect::LoadLanguage("ru".into()),
        Effect::SaveSettings(Box::new(app.settings.clone()))
      ]
    );
  }

  #[test]
  fn a_loaded_language_applies_without_restart() {
    let mut app = app();
    assert_eq!(app.i18n.t("Settings"), "Settings");
    let cache = std::env::temp_dir().join("riff-app-i18n-absent");
    app.update(Message::SetLanguage("ru".into()));
    app.update(Message::LanguageLoaded(Arc::new(I18n::load("ru", &cache))));
    assert_eq!(app.i18n.t("Settings"), "Настройки");
    assert_eq!(app.i18n.t("Not in the dictionary"), "Not in the dictionary");
  }

  #[test]
  fn a_late_language_does_not_replace_the_current_one() {
    let mut app = app();
    let cache = std::env::temp_dir().join("riff-app-i18n-absent");
    app.update(Message::SetLanguage("uk".into()));
    app.update(Message::SetLanguage("ru".into()));
    app.update(Message::LanguageLoaded(Arc::new(I18n::load("uk", &cache))));
    assert_eq!(app.i18n.lang(), "");
    app.update(Message::LanguageLoaded(Arc::new(I18n::load("ru", &cache))));
    assert_eq!(app.i18n.lang(), "ru");
  }

  fn dark_theme_file(name: &str) -> LoadedTheme {
    file::parse(&format!(
      r##"{{ "name": "{name}", "mode": "dark", "source": "#5247D1" }}"##
    ))
    .unwrap()
  }

  #[test]
  fn default_theme_comes_from_the_accent() {
    let app = app();
    assert_eq!(app.theme.source, ThemeSource::Accent);
    // Blank Riff: accent `#5247d1`, `hslToHex(245, 51, 75)`, computed and not measured.
    assert_eq!(app.theme.scheme.primary, Rgb::new(164, 159, 224));
  }

  #[test]
  fn switching_to_light_changes_the_theme_and_saves() {
    let mut app = app();
    let effects = app.update(Message::SetThemeMode(ThemeMode::Light));
    assert!(!app.theme.dark);
    assert!(!app.theme.theme.extended_palette().is_dark);
    assert_eq!(
      effects,
      vec![Effect::SaveSettings(Box::new(app.settings.clone()))]
    );
    assert_eq!(app.settings.theme_mode, ThemeMode::Light);
  }

  #[test]
  fn a_cover_only_changes_the_theme_in_auto_mode() {
    let mut app = app();
    let source = Rgb::new(0x80, 0x20, 0x20);
    let before = app.theme.scheme;
    app.update(Message::CoverColor(source));
    assert_eq!(app.theme.scheme, before);
    app.update(Message::SetThemeMode(ThemeMode::Auto));
    app.update(Message::CoverColor(source));
    assert_eq!(app.theme.source, ThemeSource::Cover(source));
    assert_ne!(app.theme.scheme, before);
    assert_eq!(contrast::check(&app.theme.scheme), Ok(()));
  }

  #[test]
  fn a_new_cover_gives_a_new_scheme() {
    let mut app = app();
    app.update(Message::SetThemeMode(ThemeMode::Auto));
    app.update(Message::CoverColor(Rgb::new(0x80, 0x20, 0x20)));
    let first = app.theme.scheme;
    app.update(Message::CoverColor(Rgb::new(0x20, 0x20, 0x80)));
    assert_ne!(app.theme.scheme, first);
  }

  /// App at rest in the colors of a first cover, its theme fading as in the running application.
  fn app_fading_between_covers() -> App {
    let mut app = app();
    app.update(Message::SetThemeMode(ThemeMode::Immersive));
    app.update(Message::CoverColor(Rgb::new(0x20, 0x80, 0x20)));
    app.visuals.warmup_frames = 0;
    app.splash = None;
    app.theme_fade.enabled = true;
    assert!(!app.animation_needed(), "at rest");
    app
  }

  #[test]
  fn a_new_cover_fades_every_color_then_asks_for_no_frame() {
    let mut app = app_fading_between_covers();
    let before = app.theme.scheme;
    let source = Rgb::new(0x80, 0x20, 0x20);
    let after = ActiveTheme::from_cover(source, &app.settings).scheme;
    app.update(Message::CoverColor(source));
    let start = app.now;
    assert_eq!(app.theme.scheme, before, "start");
    assert_eq!(app.theme.source, ThemeSource::Cover(source));
    assert!(app.animation_needed());
    let frame = |app: &mut App, ms| {
      app.now = start + Duration::from_millis(ms);
      app.update(Message::NoOp);
    };
    frame(&mut app, 500);
    // The button of the bar, and the widgets that read the iced theme.
    let shown = app.theme.scheme;
    for (from, now, to) in [
      (before.primary, shown.primary, after.primary),
      (
        before.secondary_container,
        shown.secondary_container,
        after.secondary_container,
      ),
    ] {
      assert!(now != from && now != to, "{from:?} {now:?} {to:?}");
    }
    assert_eq!(
      app.theme.theme.palette().primary,
      Color::from_rgb8(shown.primary.red, shown.primary.green, shown.primary.blue)
    );
    assert!(app.animation_needed());
    frame(&mut app, 1000);
    assert_eq!(app.theme.scheme, after);
    assert!(!app.animation_needed(), "the frames stop");
    // A message without theme change restarts nothing.
    app.update(Message::CoverColor(source));
    assert!(!app.theme_fade.running(app.now));
  }

  #[test]
  fn a_cover_change_during_a_fade_starts_from_the_displayed_color() {
    let mut app = app_fading_between_covers();
    let first = app.theme.source.clone();
    app.update(Message::CoverColor(Rgb::new(0x80, 0x20, 0x20)));
    app.now += Duration::from_millis(400);
    app.update(Message::NoOp);
    let shown = app.theme.scheme;
    // Back to the first cover before the end: its colors come back, and stay.
    let ThemeSource::Cover(source) = first else {
      panic!("no cover")
    };
    app.update(Message::CoverColor(source));
    assert_eq!(app.theme.scheme, shown);
    app.now += Duration::from_millis(1000);
    app.update(Message::NoOp);
    let expected = ActiveTheme::from_cover(source, &app.settings).scheme;
    assert_eq!(app.theme.scheme, expected);
  }

  #[test]
  fn reduced_motion_changes_the_colors_at_once() {
    let mut app = app_fading_between_covers();
    crate::motion::set_reduced(true);
    let source = Rgb::new(0x80, 0x20, 0x20);
    app.update(Message::CoverColor(source));
    crate::motion::set_reduced(false);
    let expected = ActiveTheme::from_cover(source, &app.settings).scheme;
    assert_eq!(app.theme.scheme, expected);
    assert!(!app.animation_needed());
  }

  #[test]
  fn cover_bytes_are_decoded_outside_of_update() {
    let mut app = app();
    assert_eq!(
      app.update(Message::CoverBytes(vec![1, 2].into())),
      Vec::new()
    );
    app.update(Message::SetThemeMode(ThemeMode::Auto));
    assert_eq!(
      app.update(Message::CoverBytes(vec![1, 2].into())),
      vec![Effect::ExtractCover(vec![1, 2].into())]
    );
  }

  #[test]
  fn a_theme_file_applies_without_restart_and_is_remembered() {
    let mut app = app();
    assert_eq!(
      app.update(Message::SelectThemeFile("nuit".into())),
      vec![Effect::LoadThemeFile("nuit".into())]
    );
    let effects = app.update(Message::ThemeFileLoaded(
      "nuit".into(),
      Ok(Box::new(dark_theme_file("Nuit"))),
    ));
    assert_eq!(app.theme.source, ThemeSource::File("nuit".into()));
    assert_eq!(app.settings.native_theme.as_deref(), Some("nuit"));
    assert_eq!(
      effects,
      vec![Effect::SaveSettings(Box::new(app.settings.clone()))]
    );
  }

  #[test]
  fn a_refused_theme_file_keeps_the_current_theme() {
    let mut app = app();
    app.update(Message::ThemeFileLoaded(
      "casse".into(),
      Err("contraste".to_string()),
    ));
    assert_eq!(app.theme.source, ThemeSource::Accent);
    assert_eq!(app.settings.native_theme, None);
    assert_eq!(app.last_theme_error.as_deref(), Some("contraste"));
  }

  #[test]
  fn a_cover_does_not_replace_a_theme_file() {
    let mut app = app();
    app.update(Message::SetThemeMode(ThemeMode::Auto));
    app.update(Message::ThemeFileLoaded(
      "nuit".into(),
      Ok(Box::new(dark_theme_file("Nuit"))),
    ));
    app.update(Message::CoverColor(Rgb::new(0x80, 0x20, 0x20)));
    assert_eq!(app.theme.source, ThemeSource::File("nuit".into()));
  }

  #[test]
  fn clearing_the_theme_file_returns_to_the_accent() {
    let mut app = app();
    app.update(Message::ThemeFileLoaded(
      "nuit".into(),
      Ok(Box::new(dark_theme_file("Nuit"))),
    ));
    let effects = app.update(Message::ClearThemeFile);
    assert_eq!(app.theme.source, ThemeSource::Accent);
    assert_eq!(
      effects,
      vec![Effect::SaveSettings(Box::new(app.settings.clone()))]
    );
  }

  #[test]
  fn opening_asks_for_the_scale() {
    let mut app = app();
    let effects = app.update(Message::WindowOpened {
      position: None,
      size: Size::new(1280.0, 800.0),
    });
    assert_eq!(effects[0], Effect::QueryScale);
    assert!(effects.contains(&Effect::UpdateYtDlp));
    assert!(effects.contains(&Effect::AudioMix(app.data.volume, app.data.muted)));
  }

  fn available() -> updates::Outcome {
    updates::Outcome::Available(updates::Release {
      version: "9.9.9".into(),
      notes: String::new(),
      url: "https://github.com/pouskit/riff-rs/releases/tag/v9.9.9".into(),
    })
  }

  #[test]
  fn the_update_check_runs_once_per_launch_and_again_on_click() {
    let mut app = app();
    assert_eq!(app.update, updates::UpdateState::Idle);
    assert_eq!(
      app.update(Message::UpdateLaunchCheck),
      vec![Effect::CheckUpdate]
    );
    assert_eq!(app.update, updates::UpdateState::Checking);
    assert!(
      app.update(Message::UpdateCheck).is_empty(),
      "no second request during the first"
    );
    let up_to_date = Ok(updates::Outcome::UpToDate);
    app.update(Message::UpdateChecked(up_to_date));
    assert!(app.update(Message::UpdateLaunchCheck).is_empty());
    assert_eq!(app.update(Message::UpdateCheck), vec![Effect::CheckUpdate]);
    assert!(app.update(Message::UpdateLaunchCheck).is_empty());
  }

  #[test]
  fn a_check_asked_by_hand_first_stands_for_the_one_of_the_launch() {
    let mut app = app();
    assert_eq!(app.update(Message::UpdateCheck), vec![Effect::CheckUpdate]);
    app.update(Message::UpdateChecked(Ok(updates::Outcome::UpToDate)));
    assert!(app.update(Message::UpdateLaunchCheck).is_empty());
  }

  #[test]
  fn only_a_launch_by_the_listener_looks_for_an_update() {
    let args = |line: &str| StartArgs::parse(line.split_whitespace().map(str::to_string));
    for line in ["", "--tray", "--dev song.mp3"] {
      assert!(args(line).real_start(), "{line}");
    }
    for line in [
      "--scene a",
      "--bench-scroll frames.csv",
      "--t0 1 --startup-log startup.log",
      "--latency-log latency.csv",
    ] {
      assert!(!args(line).real_start(), "{line}");
    }
  }

  #[test]
  fn an_update_check_that_finds_nothing_says_nothing_on_the_home() {
    let failures = [
      Ok(updates::Outcome::UpToDate),
      Ok(updates::Outcome::NoRelease),
      Err(updates::CheckError::Network("offline".to_string())),
      Err(updates::CheckError::RateLimited),
      Err(updates::CheckError::Status(500)),
      Err(updates::CheckError::Malformed),
    ];
    for result in failures {
      let mut app = app();
      app.update(Message::UpdateLaunchCheck);
      assert!(
        app
          .update(Message::UpdateChecked(result.clone()))
          .is_empty(),
        "{result:?}"
      );
      assert!(app.update_notice().is_none(), "{result:?}");
      assert!(crate::screens::home::update_notice(&app).is_none());
      assert!(app.toast_layer().is_none(), "{result:?}");
    }
  }

  #[test]
  fn the_notice_of_a_newer_version_stays_closed_until_the_next_launch() {
    let mut app = app();
    app.update(Message::UpdateLaunchCheck);
    assert!(app.update_notice().is_none());
    app.update(Message::UpdateChecked(Ok(available())));
    assert_eq!(
      app.update_notice().map(|release| release.version.as_str()),
      Some("9.9.9")
    );
    assert!(crate::screens::home::update_notice(&app).is_some());
    assert!(app.update(Message::UpdateNoticeClose).is_empty());
    assert!(app.update_notice().is_none());
    app.update(Message::UpdateCheck);
    app.update(Message::UpdateChecked(Ok(available())));
    assert!(app.update_notice().is_none());
    assert!(crate::screens::home::update_notice(&app).is_none());
  }

  #[test]
  fn the_compact_mode_toggles_between_two_window_effects() {
    let mut app = app();
    assert_eq!(
      app.update(Message::ToggleMiniMode),
      vec![Effect::EnterMiniWindow]
    );
    let effects = app.update(Message::ToggleMiniMode);
    assert!(
      matches!(
        effects.as_slice(),
        [Effect::LeaveMiniWindow(_, _, false, _)]
      ),
      "{effects:?}"
    );
    assert_eq!(
      app.update(Message::ToggleMiniMode),
      vec![Effect::EnterMiniWindow]
    );
  }

  /// `checkCompactLayout`: the layout follows the received width (<= 520 px CSS), not the order of entry.
  #[test]
  fn the_compact_layout_follows_the_window_width_like_riff() {
    let mut app = app();
    let width = |app: &mut App, w: f32| app.update(Message::WindowResized(Size::new(w, 160.0)));
    width(&mut app, 1920.0);
    app.update(Message::ToggleMiniMode);
    assert!(
      !app.compact_layout(),
      "the window keeps 1920 px until the new size"
    );
    width(&mut app, 380.0);
    assert!(app.compact_layout());
    // Compact window widened: 520 px CSS = 491.4 logical px.
    width(&mut app, 600.0);
    assert!(app.window.mini.is_some() && !app.compact_layout());
    width(&mut app, 491.0);
    assert!(app.compact_layout());
    width(&mut app, 492.0);
    assert!(!app.compact_layout());
    // Exit: the compact layout stays until the window has resumed its size.
    width(&mut app, 380.0);
    app.update(Message::ToggleMiniMode);
    assert!(app.window.mini.is_none() && app.compact_layout());
    width(&mut app, 1920.0);
    assert!(!app.compact_layout());
  }

  /// Windows sends `Resized` as 0x0 on minimize (unfiltered WM_SIZE): the layout does not change, like Chromium's `innerWidth`.
  #[test]
  fn the_compact_layout_ignores_a_zero_sized_window_while_minimized() {
    let mut app = app();
    let resize =
      |app: &mut App, w: f32, h: f32| app.update(Message::WindowResized(Size::new(w, h)));
    resize(&mut app, 1920.0, 1080.0);
    assert!(!app.compact_layout());
    resize(&mut app, 0.0, 0.0);
    assert!(!app.compact_layout());
    resize(&mut app, 1920.0, 1080.0);
    assert!(!app.compact_layout());
    app.update(Message::ToggleMiniMode);
    resize(&mut app, 380.0, 160.0);
    assert!(app.compact_layout());
    resize(&mut app, 0.0, 0.0);
    assert!(app.compact_layout());
    resize(&mut app, 380.0, 160.0);
    assert!(app.compact_layout());
  }
  #[test]
  fn the_compact_layout_keeps_the_window_state_while_the_size_is_unknown() {
    let mut app = app();
    app.window.size = None;
    assert!(!app.compact_layout());
    app.update(Message::ToggleMiniMode);
    assert!(app.compact_layout());
  }

  #[test]
  fn the_compact_lyrics_button_only_works_in_the_compact_mode_and_resizes_the_window() {
    let mut app = app();
    assert!(app.update(Message::ToggleMiniLyrics).is_empty());
    app.update(Message::ToggleMiniMode);
    app.update(Message::WindowOpened {
      position: None,
      size: MINI_SIZE,
    });
    let effects = app.update(Message::ToggleMiniLyrics);
    assert_eq!(
      effects,
      vec![Effect::ResizeMini(
        crate::window::MINI_LYRICS_MIN,
        Size::new(380.0, 360.0)
      )]
    );
    assert!(app.window.mini_lyrics);
    // The lyrics stay requested on exit, and the window finds them again on return.
    app.update(Message::ToggleMiniMode);
    let effects = app.update(Message::ToggleMiniMode);
    assert_eq!(
      effects,
      vec![
        Effect::EnterMiniWindow,
        Effect::ResizeMini(crate::window::MINI_LYRICS_MIN, Size::new(380.0, 360.0))
      ]
    );
  }

  /// The switch that hid the button is gone: a file where it was off still reads, and the click asks.
  #[test]
  fn an_update_check_switched_off_by_an_older_version_answers_the_click() {
    let mut app = app();
    app.settings = serde_json::from_str(r#"{ "updateCheck": false }"#).expect("older settings");
    assert_eq!(app.update, updates::UpdateState::Idle);
    assert_eq!(app.update(Message::UpdateCheck), vec![Effect::CheckUpdate]);
  }

  #[test]
  fn the_update_result_is_kept_and_the_release_page_opens_only_for_an_offered_release() {
    let mut app = app();
    assert!(app.update(Message::OpenReleasePage).is_empty());
    app.update(Message::UpdateChecked(Ok(updates::Outcome::UpToDate)));
    assert!(app.update(Message::OpenReleasePage).is_empty());
    app.update(Message::UpdateChecked(Err(
      updates::CheckError::RateLimited,
    )));
    assert_eq!(
      app.update,
      updates::UpdateState::Failed(updates::CheckError::RateLimited)
    );
    app.update(Message::UpdateChecked(Ok(available())));
    assert_eq!(
      app.update(Message::OpenReleasePage),
      vec![Effect::OpenUrl(
        "https://github.com/pouskit/riff-rs/releases/tag/v9.9.9".into()
      )]
    );
  }

  #[test]
  fn the_install_starts_only_for_an_offered_release_and_only_on_click() {
    let mut app = app();
    assert!(
      app.update(Message::UpdateInstall).is_empty(),
      "nothing offered"
    );
    assert_eq!(app.install, update_install::InstallState::Idle);
    app.update(Message::UpdateChecked(Ok(available())));
    let effects = app.update(Message::UpdateInstall);
    if update_install::can_install() {
      assert!(matches!(effects.as_slice(), [Effect::InstallUpdate(r)] if r.version == "9.9.9"));
      assert_eq!(app.install, update_install::InstallState::Downloading(0));
      assert!(
        app.update(Message::UpdateInstall).is_empty(),
        "no second download during the first"
      );
    } else {
      assert!(effects.is_empty(), "Linux and macOS: release page");
      assert_eq!(app.install, update_install::InstallState::Idle);
    }
    app.update(Message::UpdateChecked(Ok(updates::Outcome::UpToDate)));
    app.install = update_install::InstallState::Idle;
    assert!(app.update(Message::UpdateInstall).is_empty());
  }

  #[test]
  fn install_events_drive_the_state_and_a_failure_can_be_retried() {
    use update_install::{InstallError, InstallEvent, InstallState, VerifyError};
    let mut app = app();
    app.update(Message::UpdateInstallEvent(InstallEvent::Progress(40)));
    assert_eq!(app.install, InstallState::Downloading(40));
    app.update(Message::UpdateInstallEvent(InstallEvent::Verifying));
    assert_eq!(app.install, InstallState::Verifying);
    app.update(Message::UpdateInstallEvent(InstallEvent::Failed(
      InstallError::Verify(VerifyError::SignatureMissing),
    )));
    let InstallState::Failed(message) = &app.install else {
      panic!("expected failure")
    };
    assert!(message.contains("nothing was run"));
    app.update(Message::UpdateInstallEvent(InstallEvent::Launched));
    assert_eq!(app.install, InstallState::Launched);
  }

  #[test]
  fn close_button_and_system_close_save_the_window_then_exit() {
    let mut app = app();
    assert_eq!(
      app.update(Message::CloseRequested),
      vec![Effect::QueryCloseState]
    );
    assert_eq!(
      app.update(Message::Chrome(chrome::Action::Close)),
      vec![Effect::QueryCloseState]
    );
    let effects = app.update(Message::CloseStateKnown {
      is_maximized: true,
      is_full_screen: false,
    });
    let [Effect::SaveWindowAndExit(state, _)] = effects.as_slice() else {
      panic!("{effects:?}")
    };
    assert!(state.is_maximized);
  }

  #[test]
  fn a_scale_other_than_one_restores_the_physical_bounds() {
    let mut app = app();
    let effects = app.update(Message::ScaleKnown(2.0));
    assert_eq!(
      effects,
      vec![
        Effect::ApplyBounds(Point::new(50.0, 40.0), Size::new(800.0, 540.0)),
        Effect::QueryMonitorSize
      ]
    );
  }

  #[test]
  fn the_same_size_twice_asks_about_maximizing_once() {
    let mut app = app();
    let resized = Message::WindowResized(Size::new(1000.0, 700.0));
    assert_eq!(app.update(resized.clone()), vec![Effect::QueryMaximized]);
    assert!(app.update(resized).is_empty());
  }

  #[test]
  fn a_first_launch_fits_the_logical_default_size_to_the_screen() {
    let apply = |screen| {
      let mut app = app();
      app.window.first_launch = true;
      assert_eq!(
        app.update(Message::ScaleKnown(2.0)),
        vec![Effect::QueryMonitorSize]
      );
      app.update(Message::MonitorSizeKnown(screen))
    };
    let to = |minimum_height, x, y, width, height| {
      vec![
        Effect::SetMinSize(Size::new(800.0, minimum_height)),
        Effect::ApplyBounds(Point::new(x, y), Size::new(width, height)),
      ]
    };
    let screen = |width, height| Some(Size::new(width, height));
    assert_eq!(apply(None), to(540.0, 100.0, 80.0, 1280.0, 800.0));
    assert_eq!(
      apply(screen(1920.0, 1080.0)),
      to(540.0, 320.0, 140.0, 1280.0, 800.0)
    );
    assert_eq!(
      apply(screen(1280.0, 720.0)),
      to(540.0, 64.0, 36.0, 1152.0, 648.0)
    );
    assert_eq!(
      apply(screen(800.0, 480.0)),
      to(432.0, 0.0, 24.0, 800.0, 432.0)
    );
  }

  #[test]
  fn a_first_launch_on_a_wide_screen_starts_with_a_larger_interface() {
    let start = |first_launch, percent, width| {
      let mut app = app();
      app.window.first_launch = first_launch;
      app.settings.ui_scale = percent;
      app.update(Message::ScaleKnown(1.0));
      let effects = app.update(Message::MonitorSizeKnown(Some(Size::new(width, 1440.0))));
      (app.settings.ui_scale, effects)
    };
    let (percent, effects) = start(true, DEFAULT_UI_SCALE, 2560.0);
    assert_eq!(percent, 120);
    assert!(
      matches!(effects.first(), Some(Effect::SaveSettings(_))),
      "{effects:?}"
    );
    // Centered: 1280 x 800 at this scale is 1463 x 914 of the screen.
    let Some(Effect::ApplyBounds(position, size)) = effects.last() else {
      panic!("no bounds: {effects:?}")
    };
    assert_eq!(*size, Size::new(1280.0, 800.0));
    assert!((position.x - 548.57).abs() < 0.1 && (position.y - 262.86).abs() < 0.1);
    assert_eq!(
      start(true, DEFAULT_UI_SCALE, 2048.0).0,
      105,
      "ordinary screen"
    );
    assert_eq!(
      start(false, DEFAULT_UI_SCALE, 2560.0).0,
      105,
      "not a first launch"
    );
    assert_eq!(start(true, 90, 2560.0).0, 90, "already chosen");
  }

  /// Vertical offset of each scrolling list of the view, in tree order.
  struct ScrollOffsets(Vec<f32>);

  impl iced::advanced::widget::Operation for ScrollOffsets {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn iced::advanced::widget::Operation)) {
      operate(self);
    }

    fn scrollable(
      &mut self,
      _id: Option<&iced::advanced::widget::Id>,
      _bounds: iced::Rectangle,
      _content_bounds: iced::Rectangle,
      translation: iced::Vector,
      _state: &mut dyn iced::advanced::widget::operation::Scrollable,
    ) {
      self.0.push(translation.y);
    }
  }

  /// Settings bug: the animation timer (`ticker`) entered the root stack before the settings window. A hover
  /// starts a transition, the timer appears, the window changes index and iced recreates its whole state (scrolling, hover, press).
  #[test]
  fn the_settings_window_keeps_its_scroll_when_the_animation_ticker_toggles() {
    use iced::advanced::renderer::Headless;
    use iced_test::runtime::user_interface::{Cache, UserInterface};
    let mut app = app();
    app.screen = Screen::Settings;
    // A page taller than the window.
    app.settings.settings_cat = "appearance".to_string();
    app.splash = None;
    app.visuals.warmup_frames = 0;
    assert!(!app.main_ticker(), "no animation at the start");
    let mut renderer = iced_test::futures::futures::executor::block_on(iced::Renderer::new(
      iced::Font::DEFAULT,
      iced::Pixels(16.0),
      None,
    ))
    .expect("test render engine");
    // In the right pane of the centered window, right of the navigation.
    let cursor = iced::mouse::Cursor::Available(Point::new(
      DEFAULT_WINDOW.width / 2.0 + 150.0,
      DEFAULT_WINDOW.height / 2.0,
    ));
    let offsets = |ui: &mut UserInterface<'_, Message, Theme, iced::Renderer>,
                   renderer: &iced::Renderer| {
      let mut operation = ScrollOffsets(Vec::new());
      ui.operate(renderer, &mut operation);
      operation.0
    };
    let mut ui = UserInterface::build(app.view(), DEFAULT_WINDOW, Cache::default(), &mut renderer);
    let wheel = iced::Event::Mouse(iced::mouse::Event::WheelScrolled {
      delta: iced::mouse::ScrollDelta::Pixels { x: 0.0, y: -300.0 },
    });
    let _ = ui.update(
      &[wheel],
      cursor,
      &mut renderer,
      &mut iced::advanced::clipboard::Null,
      &mut Vec::new(),
    );
    let scrolled = offsets(&mut ui, &renderer);
    assert!(
      scrolled.iter().any(|y| *y != 0.0),
      "the pane scrolled: {scrolled:?}"
    );
    let cache = ui.into_cache();
    app.visuals.warmup_frames = 1;
    assert!(app.main_ticker(), "an animation is running");
    let mut ui = UserInterface::build(app.view(), DEFAULT_WINDOW, cache, &mut renderer);
    assert_eq!(offsets(&mut ui, &renderer), scrolled);
  }

  #[test]
  fn an_unreadable_config_locks_the_data_files_and_shows_a_lasting_error_toast() {
    let dir = crate::test_temp::TempDir::new("locked-toast");
    let (free, locked) = (dir.join("free.json"), dir.join("locked.json"));
    guard_data_files(false, std::slice::from_ref(&locked));
    assert!(data_locked_toast(std::slice::from_ref(&free)).is_none());
    assert!(data_locked_toast(std::slice::from_ref(&locked)).is_none());
    guard_data_files(true, std::slice::from_ref(&locked));
    assert!(matches!(
      data_locked_toast(&[free, locked]),
      Some(Message::ShowToast(text, ToastKind::Error, Some(duration)))
        if text == DATA_LOCKED && duration > crate::widgets::toast::DEFAULT_DURATION
    ));
  }
}
