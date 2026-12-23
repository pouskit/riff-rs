//! Settings page: settings catalog, read, write and effects. The view is in `screens/settings.rs`.

use crate::app::{App, Effect, Message};
use crate::manage::ImportKind;
use crate::prefs_visual::{VisualBool, VisualChoice, VisualInt};
use crate::screens::Screen;
use crate::settings::{DEFAULT_HOME_ORDER, DiscordStatus, DiscordTime, ThemeMode, UI_SCALE_RANGE};
use crate::system::wallpaper::{OutputMode, TransitionAnchor, TransitionEasing};
use crate::theme::fonts::UiFont;
use crate::theme::{ActiveTheme, ThemeSource};
use crate::update::DEFAULT_SIDEBAR_ORDER;
use material_colors::color::Rgb;
use material_colors::hct::Hct;

const TONE_RANGE: (i32, i32) = (0, 100);
const CROSSFADE_RANGE: (i32, i32) = (0, 12);
const HUE_RANGE: (i32, i32) = (0, 360);
/// Scale for which the native UI sizes were written: Riff default.
const REFERENCE_SCALE: f32 = 105.0;

/// Categories of the settings page, in navigation order. Each setting lives in the category of the feature it controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
  Interface,
  Theme,
  Banners,
  Home,
  Tracks,
  Playback,
  Lyrics,
  Integrations,
  Storage,
  Advanced,
  About,
  CustomThemes,
  Plugins,
  Account,
}

impl Category {
  pub const ALL: [Self; 14] = [
    Self::Interface,
    Self::Theme,
    Self::Banners,
    Self::Home,
    Self::Tracks,
    Self::Playback,
    Self::Lyrics,
    Self::Integrations,
    Self::Storage,
    Self::Advanced,
    Self::About,
    Self::CustomThemes,
    Self::Plugins,
    Self::Account,
  ];

  /// Value of `data-cat`, kept in `settings_cat`.
  #[must_use]
  pub const fn key(self) -> &'static str {
    match self {
      Self::Interface => "interface",
      Self::Theme => "theme",
      Self::Banners => "banners",
      Self::Home => "home",
      Self::Tracks => "tracks",
      Self::Playback => "playback",
      Self::Lyrics => "lyrics",
      Self::Integrations => "integrations",
      Self::Storage => "storage",
      Self::Advanced => "advanced",
      Self::About => "about",
      Self::CustomThemes => "custom-themes",
      Self::Plugins => "plugins",
      Self::Account => "account",
    }
  }

  #[must_use]
  pub const fn label(self) -> &'static str {
    match self {
      Self::Interface => "Interface",
      Self::Theme => "Theme",
      Self::Banners => "Banners",
      Self::Home => "Home",
      Self::Tracks => "Tracks",
      Self::Playback => "Playback",
      Self::Lyrics => "Lyrics",
      Self::Integrations => "Integrations",
      Self::Storage => "Storage",
      Self::Advanced => "Advanced",
      Self::About => "About",
      Self::CustomThemes => "Custom themes",
      Self::Plugins => "Plugins",
      Self::Account => "Account",
    }
  }

  /// Unknown value: `interface`.
  #[must_use]
  pub fn parse(value: &str) -> Self {
    Self::ALL
      .into_iter()
      .find(|category| category.key() == value)
      .unwrap_or(Self::Interface)
  }
}

/// Two-state settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoolKey {
  CompactEngine,
  HideEngine,
  PlayBtnBg,
  ShowExplicit,
  IntensityBg,
  HighlightButtons,
  SearchAlbums,
  ClassicRows,
  ShowLocal,
  ShowAlbums,
  HideTitlebar,
  PerfMode,
  ReduceMotion,
  HomeWave,
  HomeRecent,
  HomeArtists,
  ShowYtPlatform,
  SearchArtists,
  LikeAlbumTracks,
  Autoplay,
  Discovery,
  Normalize,
  Translation,
  SmoothPresets,
  PersistSound,
  TrayOnClose,
  MediaSession,
  DiscordRpc,
  DiscordCover,
  DiscordPaused,
  DiscordAlbum,
  UpdateCheck,
  ReleaseCheck,
  WallpaperSync,
}

/// Numeric settings, with their bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntKey {
  UiScale,
  Brightness,
  Intensity,
  Hue,
  Crossfade,
}

impl IntKey {
  /// Slider bounds of `index.html`.
  #[must_use]
  pub const fn range(self) -> (i32, i32) {
    match self {
      Self::UiScale => (UI_SCALE_RANGE.0 as i32, UI_SCALE_RANGE.1 as i32),
      Self::Brightness | Self::Intensity => TONE_RANGE,
      Self::Hue => HUE_RANGE,
      Self::Crossfade => CROSSFADE_RANGE,
    }
  }
}

/// Settings with choices or free input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextKey {
  UiLang,
  UiFont,
  TrLang,
  ThemeMode,
  PaletteStyle,
  SearchPos,
  HomeLayout,
  AudioQuality,
  Nickname,
  JamRelay,
  JamRendezvous,
  DiscordStatus,
  DiscordTime,
}

/// Page blocks that are not simple controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
  SidebarOrder,
  Blocked,
  NativeThemes,
  BannerMedia,
  BackgroundMedia,
  Plugins,
  Version,
  AudioWindow,
  Tools,
  Spotify,
  Lastfm,
  YoutubeSignIn,
  Folders,
  Cache,
  Backups,
  Proxy,
  YtDlp,
  MultiInstance,
  Diagnostics,
  AccountBackup,
  Shortcuts,
  Launcher,
  MiniWindow,
}

/// Control of a setting.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Control {
  Toggle(BoolKey),
  Slider(IntKey),
  Choice(TextKey, &'static [(&'static str, &'static str)]),
  Languages(TextKey),
  Accent,
  Input(TextKey),
  Panel(Panel),
  /// Lyrics, visualizers and backgrounds.
  VisualToggle(VisualBool),
  VisualSlider(VisualInt),
  VisualChoice(VisualChoice),
  /// Choice with side-by-side buttons (`.theme-mode-toggle`) rather than a list.
  Segmented(TextKey, &'static [(&'static str, &'static str)]),
  /// Platform row with its `Import` button (`#card-*-import`).
  Import(ImportKind),
}

/// Page entry. `label` and `hint` are translation keys.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Entry {
  pub category: Category,
  pub label: &'static str,
  pub hint: &'static str,
  pub control: Control,
}

const fn entry(
  category: Category,
  label: &'static str,
  hint: &'static str,
  control: Control,
) -> Entry {
  Entry {
    category,
    label,
    hint,
    control,
  }
}

/// YouTube playback connection.
pub const YOUTUBE_HINT: &str =
  "Send your ratings to YouTube Music, read your likes and Song mixes. Off by default.";

/// Text shown for the translation: decision 5 of the spec.
pub const TRANSLATION_HINT: &str = "Off by default. When on, lyrics and interface texts are sent to Google, or to DeepL if a key is set.";

/// Text shown for lyrics translation: nothing is sent without the `Translation` setting of the UI.
pub const LYRICS_TRANSLATION_HINT: &str = "Lyrics are sent to Google, or to DeepL if a key is set. Needs the Translation switch in Interface.";

const THEME_MODES: &[(&str, &str)] = &[
  ("light", "Light"),
  ("dark", "Dark"),
  ("auto", "Auto (album)"),
  ("immersive", "Immersive"),
];
const PALETTES: &[(&str, &str)] = &[
  ("classic", "Classic"),
  ("tonal-spot", "Tonal spot"),
  ("expressive", "Expressive"),
  ("vibrant", "Vibrant"),
  ("neutral", "Neutral"),
];
/// Values of `UiFont::key`.
const UI_FONTS: &[(&str, &str)] = &[
  ("google-sans", "Google Sans"),
  ("system", "System"),
  ("segoe-ui", "Segoe UI"),
  ("bahnschrift", "Bahnschrift"),
  ("arial", "Arial"),
  ("verdana", "Verdana"),
];
const SEARCH_POSITIONS: &[(&str, &str)] =
  &[("left", "Left"), ("middle", "Middle"), ("right", "Right")];
const HOME_LAYOUTS: &[(&str, &str)] = &[("spotify", "Spotify"), ("riff", "Riff")];
const QUALITIES: &[(&str, &str)] = &[("low", "Low"), ("medium", "Medium"), ("high", "High")];
/// Values of `DiscordStatus::key` et `DiscordTime::key`.
const DISCORD_STATUSES: &[(&str, &str)] = &[
  ("riff", "Riff"),
  ("artist", "Artist"),
  ("track", "Track"),
  ("track-artist", "Track - Artist"),
];
const DISCORD_TIMES: &[(&str, &str)] = &[
  ("progress", "Progress bar"),
  ("elapsed", "Elapsed"),
  ("hidden", "Hidden"),
];

/// The whole catalog, in page order.
pub const ENTRIES: &[Entry] = &[
  // Interface: window, bar, visualizers and motion. Common settings first; a switch sits right above what it conditions.
  entry(
    Category::Interface,
    "Interface language",
    "",
    Control::Languages(TextKey::UiLang),
  ),
  entry(
    Category::Interface,
    "Translation",
    TRANSLATION_HINT,
    Control::Toggle(BoolKey::Translation),
  ),
  entry(
    Category::Interface,
    "Interface font",
    "Restart Riff to apply",
    Control::Choice(TextKey::UiFont, UI_FONTS),
  ),
  entry(
    Category::Interface,
    "UI scale",
    "",
    Control::Slider(IntKey::UiScale),
  ),
  entry(
    Category::Interface,
    "Hide top titlebar",
    "Hide the window titlebar and reveal it on top edge hover",
    Control::Toggle(BoolKey::HideTitlebar),
  ),
  entry(
    Category::Interface,
    "Position of searchbar",
    "",
    Control::Choice(TextKey::SearchPos, SEARCH_POSITIONS),
  ),
  entry(
    Category::Interface,
    "Show YouTube platform",
    "Not recommended: regular YouTube includes non-music videos and loads slower than YouTube Music",
    Control::Toggle(BoolKey::ShowYtPlatform),
  ),
  entry(
    Category::Interface,
    "Hide engine buttons",
    "Hide search engine buttons from the top bar",
    Control::Toggle(BoolKey::HideEngine),
  ),
  entry(
    Category::Interface,
    "Compact engine buttons",
    "Show only icons for YouTube, YouTube Music, and SoundCloud in the top bar",
    Control::Toggle(BoolKey::CompactEngine),
  ),
  entry(
    Category::Interface,
    "Play/Pause button background",
    "Show or hide the rounded background behind the main play/pause button",
    Control::Toggle(BoolKey::PlayBtnBg),
  ),
  entry(
    Category::Interface,
    "Shaped cover in the bottom bar",
    "Morphing Material 3 shape with a wavy progress ring around the cover",
    Control::VisualToggle(VisualBool::M3Cover),
  ),
  entry(
    Category::Interface,
    "Show wave visualizer in bottom bar",
    "",
    Control::VisualToggle(VisualBool::BarWave),
  ),
  entry(
    Category::Interface,
    "Playbar visualizer position",
    "Show visualizer as a small icon on the right or wide behind the playbar",
    Control::VisualChoice(VisualChoice::BarVizPos),
  ),
  entry(
    Category::Interface,
    "Playbar visualizer opacity",
    "",
    Control::VisualSlider(VisualInt::BarVizOpacity),
  ),
  entry(
    Category::Interface,
    "Connected liquid visualizer",
    "Draw a smooth connected liquid wave instead of separate bars",
    Control::VisualToggle(VisualBool::VizConnected),
  ),
  entry(
    Category::Interface,
    "Visualizer smoothness",
    "Higher = calmer, slower bars",
    Control::VisualSlider(VisualInt::VizSmooth),
  ),
  entry(
    Category::Interface,
    "Visualizer sensitivity",
    "Higher = taller bars",
    Control::VisualSlider(VisualInt::VizSens),
  ),
  entry(
    Category::Interface,
    "Performance mode",
    "Disables visualizers, animated gradient and blur effects, limits animations to 30 FPS",
    Control::Toggle(BoolKey::PerfMode),
  ),
  entry(
    Category::Interface,
    "Reduce motion",
    "Replace spring animations with simple fades",
    Control::Toggle(BoolKey::ReduceMotion),
  ),
  entry(
    Category::Interface,
    "Minimize to tray on close",
    "Keep running in background when window is closed",
    Control::Toggle(BoolKey::TrayOnClose),
  ),
  entry(
    Category::Interface,
    "Compact window",
    "",
    Control::Panel(Panel::MiniWindow),
  ),
  entry(
    Category::Interface,
    "Customize sidebar & home layout",
    "Drag and drop to reorder sidebar navigation items and home page sections",
    Control::Panel(Panel::SidebarOrder),
  ),
  // Theme: colors first, then the mesh switch with the two settings it conditions.
  entry(
    Category::Theme,
    "Theme mode",
    "",
    Control::Segmented(TextKey::ThemeMode, THEME_MODES),
  ),
  entry(
    Category::Theme,
    "Sync Windows wallpaper",
    "Syncs the Windows desktop wallpaper with the album art of the song playing",
    Control::Toggle(BoolKey::WallpaperSync),
  ),
  entry(
    Category::Theme,
    "Palette style",
    "",
    Control::Choice(TextKey::PaletteStyle, PALETTES),
  ),
  entry(Category::Theme, "Accent color", "", Control::Accent),
  entry(Category::Theme, "Hue", "", Control::Slider(IntKey::Hue)),
  entry(
    Category::Theme,
    "Intensity",
    "",
    Control::Slider(IntKey::Intensity),
  ),
  entry(
    Category::Theme,
    "Apply intensity to background",
    "Tint background and surface panels with the accent color and intensity",
    Control::Toggle(BoolKey::IntensityBg),
  ),
  entry(
    Category::Theme,
    "Brightness",
    "",
    Control::Slider(IntKey::Brightness),
  ),
  entry(
    Category::Theme,
    "Highlight buttons",
    "Fill the main button of each screen with the accent color",
    Control::Toggle(BoolKey::HighlightButtons),
  ),
  entry(
    Category::Theme,
    "Background mesh gradient",
    "Show dynamic ambient color gradients behind interface panels",
    Control::VisualToggle(VisualBool::MeshGradient),
  ),
  entry(
    Category::Theme,
    "Mesh gradient brightness",
    "",
    Control::VisualSlider(VisualInt::MeshBrightness),
  ),
  entry(
    Category::Theme,
    "Mesh follows theme intensity",
    "Low intensity makes the gradient colors grayer",
    Control::VisualToggle(VisualBool::MeshFollowIntensity),
  ),
  entry(
    Category::Banners,
    "Enable banners",
    "Show artwork backdrop banners in Now playing and playlists",
    Control::VisualToggle(VisualBool::Banners),
  ),
  entry(
    Category::Banners,
    "Track banners",
    "Show artwork backdrop banner for currently playing track",
    Control::VisualToggle(VisualBool::TrackBanners),
  ),
  entry(
    Category::Banners,
    "Banner media",
    "",
    Control::Panel(Panel::BannerMedia),
  ),
  entry(
    Category::Banners,
    "Banner fit",
    "",
    Control::VisualChoice(VisualChoice::BannerFit),
  ),
  entry(
    Category::Banners,
    "Banner blur",
    "",
    Control::VisualSlider(VisualInt::BannerBlur),
  ),
  entry(
    Category::Banners,
    "Banner opacity",
    "",
    Control::VisualSlider(VisualInt::BannerOpacity),
  ),
  entry(
    Category::Banners,
    "Banner fade",
    "",
    Control::VisualSlider(VisualInt::BannerFade),
  ),
  entry(
    Category::Banners,
    "Background media",
    "",
    Control::Panel(Panel::BackgroundMedia),
  ),
  entry(
    Category::Banners,
    "Opacity",
    "",
    Control::VisualSlider(VisualInt::BgOpacity),
  ),
  entry(
    Category::Banners,
    "Blur",
    "",
    Control::VisualSlider(VisualInt::BgBlur),
  ),
  entry(
    Category::Banners,
    "Cover background",
    "Uses a blurred version of the current cover as the background",
    Control::VisualToggle(VisualBool::CoverBg),
  ),
  entry(
    Category::Banners,
    "Cover background brightness",
    "",
    Control::VisualSlider(VisualInt::CoverBgBrightness),
  ),
  // Home: the layout first, then the sections it can show.
  entry(
    Category::Home,
    "Home layout",
    "Spotify: rows of mixes and quick access. Riff: the carousel.",
    Control::Choice(TextKey::HomeLayout, HOME_LAYOUTS),
  ),
  entry(
    Category::Home,
    "My Wave recommendations",
    "Show personal recommendations on the home page",
    Control::Toggle(BoolKey::HomeWave),
  ),
  entry(
    Category::Home,
    "Jump back in",
    "Recently played tracks on the home page",
    Control::Toggle(BoolKey::HomeRecent),
  ),
  entry(
    Category::Home,
    "Favorite artists",
    "Favorite artists on home page",
    Control::Toggle(BoolKey::HomeArtists),
  ),
  // Tracks: how tracks, albums and search results appear in the library.
  entry(
    Category::Tracks,
    "Classic rounded track cards",
    "Use rounder 20px corners and press animation on track rows",
    Control::Toggle(BoolKey::ClassicRows),
  ),
  entry(
    Category::Tracks,
    "Show explicit tag [E] on tracks",
    "Displays [E] badge next to tracks with explicit content",
    Control::Toggle(BoolKey::ShowExplicit),
  ),
  entry(
    Category::Tracks,
    "Show My files tab",
    "",
    Control::Toggle(BoolKey::ShowLocal),
  ),
  entry(
    Category::Tracks,
    "Show Albums tab",
    "Display saved albums in the sidebar and album page",
    Control::Toggle(BoolKey::ShowAlbums),
  ),
  entry(
    Category::Tracks,
    "Like all album tracks when saving album",
    "Automatically add all tracks of an album to favorites when saving it",
    Control::Toggle(BoolKey::LikeAlbumTracks),
  ),
  entry(
    Category::Tracks,
    "Show artists in search",
    "",
    Control::Toggle(BoolKey::SearchArtists),
  ),
  entry(
    Category::Tracks,
    "Albums",
    "Shows albums in search results",
    Control::Toggle(BoolKey::SearchAlbums),
  ),
  entry(
    Category::Tracks,
    "Blocked artists & tracks",
    "Blocked items are hidden from recommendations and auto-skipped",
    Control::Panel(Panel::Blocked),
  ),
  // Playback: what plays next, then sound.
  entry(
    Category::Playback,
    "Song quality",
    "Audio bitrate and streaming format selection",
    Control::Choice(TextKey::AudioQuality, QUALITIES),
  ),
  entry(
    Category::Playback,
    "Autoplay similar tracks",
    "When the queue ends, keep playing more from the same artists, then your wave",
    Control::Toggle(BoolKey::Autoplay),
  ),
  entry(
    Category::Playback,
    "Discovery mode",
    "For you and the radio skip your liked tracks and favorite artists, only similar ones",
    Control::Toggle(BoolKey::Discovery),
  ),
  entry(
    Category::Playback,
    "Crossfade",
    "",
    Control::Slider(IntKey::Crossfade),
  ),
  entry(
    Category::Playback,
    "Volume normalization",
    "",
    Control::Toggle(BoolKey::Normalize),
  ),
  entry(
    Category::Playback,
    "Audio settings",
    "",
    Control::Panel(Panel::AudioWindow),
  ),
  entry(
    Category::Playback,
    "Smooth preset transitions",
    "",
    Control::Toggle(BoolKey::SmoothPresets),
  ),
  entry(
    Category::Playback,
    "Save sound settings",
    "Automatically save High Quality, effects and the active preset",
    Control::Toggle(BoolKey::PersistSound),
  ),
  // Lyrics: where they come from, how they scroll and highlight, then translation and the other windows.
  entry(
    Category::Lyrics,
    "Online lyrics lookup",
    "Fetch synced and plain lyrics from network providers",
    Control::VisualToggle(VisualBool::OnlineLyrics),
  ),
  entry(
    Category::Lyrics,
    "Lyrics source",
    "Preferred lyrics provider with automatic fallback",
    Control::VisualChoice(VisualChoice::LyricsSource),
  ),
  entry(
    Category::Lyrics,
    "Auto-scroll synced lyrics",
    "Smoothly follow the active lyric line during playback",
    Control::VisualToggle(VisualBool::LyricsAutoscroll),
  ),
  entry(
    Category::Lyrics,
    "Lyrics animation",
    "How the active line moves",
    Control::VisualChoice(VisualChoice::LyricsEase),
  ),
  entry(
    Category::Lyrics,
    "Lyrics animation speed",
    "",
    Control::VisualSlider(VisualInt::LyricsSpeed),
  ),
  entry(
    Category::Lyrics,
    "Mini lyrics window",
    "",
    Control::VisualToggle(VisualBool::MiniLyrics),
  ),
  entry(
    Category::Lyrics,
    "Mini lyrics always on top",
    "",
    Control::VisualToggle(VisualBool::MiniOnTop),
  ),
  entry(
    Category::Lyrics,
    "Karaoke word highlighting",
    "Highlight individual words in synchronized lyrics",
    Control::VisualToggle(VisualBool::KaraokeWords),
  ),
  entry(
    Category::Lyrics,
    "Word-by-word source",
    "Source for karaoke word timings",
    Control::VisualChoice(VisualChoice::WordSource),
  ),
  entry(
    Category::Lyrics,
    "Word mode style",
    "How the active line is highlighted in Word mode",
    Control::VisualChoice(VisualChoice::WordStyle),
  ),
  entry(
    Category::Lyrics,
    "Gradient tightness",
    "",
    Control::VisualSlider(VisualInt::LyricsTightness),
  ),
  entry(
    Category::Lyrics,
    "Lyrics translation",
    LYRICS_TRANSLATION_HINT,
    Control::VisualToggle(VisualBool::TrEnabled),
  ),
  entry(
    Category::Lyrics,
    "Translation language",
    "",
    Control::Languages(TextKey::TrLang),
  ),
  entry(
    Category::Lyrics,
    "Auto-translate",
    LYRICS_TRANSLATION_HINT,
    Control::VisualToggle(VisualBool::TrAuto),
  ),
  entry(
    Category::Lyrics,
    "Visualizer with lyrics",
    "Show wave visualizer at the bottom even when track has lyrics",
    Control::VisualToggle(VisualBool::TvkVisualizerLyrics),
  ),
  entry(
    Category::Lyrics,
    "Visualizer opacity",
    "Adjust transparency of the TV karaoke visualizer",
    Control::VisualSlider(VisualInt::TvkVisualizerOpacity),
  ),
  entry(
    Category::Lyrics,
    "Background blur",
    "Blur of the ambient background in fullscreen karaoke",
    Control::VisualSlider(VisualInt::TvkBgBlur),
  ),
  entry(
    Category::Integrations,
    "Discord RPC",
    "",
    Control::Toggle(BoolKey::DiscordRpc),
  ),
  entry(
    Category::Integrations,
    "Last.fm Scrobbling",
    "",
    Control::Panel(Panel::Lastfm),
  ),
  entry(
    Category::Integrations,
    "Discord status",
    "",
    Control::Choice(TextKey::DiscordStatus, DISCORD_STATUSES),
  ),
  entry(
    Category::Integrations,
    "Discord time",
    "",
    Control::Choice(TextKey::DiscordTime, DISCORD_TIMES),
  ),
  entry(
    Category::Integrations,
    "Discord cover",
    "",
    Control::Toggle(BoolKey::DiscordCover),
  ),
  entry(
    Category::Integrations,
    "Show when paused",
    "",
    Control::Toggle(BoolKey::DiscordPaused),
  ),
  entry(
    Category::Integrations,
    "Album on cover hover",
    "",
    Control::Toggle(BoolKey::DiscordAlbum),
  ),
  entry(
    Category::Integrations,
    "Release notifications",
    "Looks for new releases of followed artists on MusicBrainz at launch, then every 6 hours. Sends the artist names and your IP address.",
    Control::Toggle(BoolKey::ReleaseCheck),
  ),
  entry(
    Category::Integrations,
    "Spotify",
    "",
    Control::Panel(Panel::Spotify),
  ),
  entry(
    Category::Integrations,
    "YouTube Account",
    YOUTUBE_HINT,
    Control::Panel(Panel::YoutubeSignIn),
  ),
  entry(
    Category::Integrations,
    "YouTube",
    "",
    Control::Import(ImportKind::Link),
  ),
  entry(
    Category::Integrations,
    "YouTube Music",
    "",
    Control::Import(ImportKind::Link),
  ),
  entry(
    Category::Integrations,
    "SoundCloud",
    "",
    Control::Import(ImportKind::Link),
  ),
  entry(
    Category::Integrations,
    "Apple Music",
    "",
    Control::Import(ImportKind::Apple),
  ),
  entry(
    Category::Integrations,
    "Deezer",
    "",
    Control::Import(ImportKind::Link),
  ),
  entry(
    Category::Integrations,
    "Yandex Music",
    "",
    Control::Import(ImportKind::Yandex),
  ),
  entry(
    Category::Storage,
    "Clear cache",
    "Temporary web and partial data",
    Control::Panel(Panel::Cache),
  ),
  entry(
    Category::Storage,
    "Tools for downloads",
    "yt-dlp and ffmpeg",
    Control::Panel(Panel::Tools),
  ),
  entry(
    Category::Storage,
    "Music folder",
    "",
    Control::Panel(Panel::Folders),
  ),
  entry(
    Category::Storage,
    "Download folder",
    "",
    Control::Panel(Panel::Folders),
  ),
  entry(
    Category::Storage,
    "Export all playlists (JSON)",
    "Backup all playlists to a JSON file",
    Control::Panel(Panel::Backups),
  ),
  entry(
    Category::Storage,
    "Import playlists (JSON)",
    "Restore playlists from exported JSON file",
    Control::Panel(Panel::Backups),
  ),
  entry(
    Category::Storage,
    "Backups",
    "Riff keeps a copy of your library every day",
    Control::Panel(Panel::Backups),
  ),
  // Advanced: technical settings only.
  entry(
    Category::Advanced,
    "In-app proxy (YouTube / SoundCloud bypass)",
    "Route Riff audio and stream extraction through a proxy without slowing down your whole system",
    Control::Panel(Panel::Proxy),
  ),
  entry(
    Category::Advanced,
    "Update yt-dlp automatically",
    "At most one check per day, contacts github.com.",
    Control::Panel(Panel::YtDlp),
  ),
  entry(
    Category::Advanced,
    "Legacy media key capture (Windows)",
    "Leave off to use the Windows media overlay and lock screen controls. Turning this on takes media keys away from the overlay",
    Control::Toggle(BoolKey::MediaSession),
  ),
  entry(
    Category::Advanced,
    "Global shortcuts",
    "",
    Control::Panel(Panel::Shortcuts),
  ),
  entry(
    Category::Advanced,
    "Allow multiple instances",
    "For testing: lets you start a second Riff window. Applies after restart. The second window uses its own clean profile.",
    Control::Panel(Panel::MultiInstance),
  ),
  entry(
    Category::Advanced,
    "Create desktop & app menu shortcut",
    "Add Riff shortcut to your desktop and system applications menu",
    Control::Panel(Panel::Launcher),
  ),
  entry(
    Category::Advanced,
    "Jam relay URL",
    "Leave empty to use the default encrypted relays",
    Control::Input(TextKey::JamRelay),
  ),
  entry(
    Category::Advanced,
    "Jam rendezvous URL",
    "Leave empty to use the default server that resolves Jam codes",
    Control::Input(TextKey::JamRendezvous),
  ),
  entry(Category::About, "Riff", "", Control::Panel(Panel::Version)),
  entry(
    Category::About,
    "Diagnostics",
    "",
    Control::Panel(Panel::Diagnostics),
  ),
  entry(
    Category::About,
    "Logs",
    "",
    Control::Panel(Panel::Diagnostics),
  ),
  entry(
    Category::About,
    "Update check",
    "Adds a button that asks GitHub for the latest release. Nothing is sent and nothing is checked on its own.",
    Control::Toggle(BoolKey::UpdateCheck),
  ),
  entry(
    Category::CustomThemes,
    "Native themes",
    "",
    Control::Panel(Panel::NativeThemes),
  ),
  entry(
    Category::Plugins,
    "Plugins",
    "",
    Control::Panel(Panel::Plugins),
  ),
  entry(
    Category::Account,
    "Nickname",
    "",
    Control::Input(TextKey::Nickname),
  ),
  entry(
    Category::Account,
    "Profile avatar",
    "Click your avatar above to pick a custom photo or reset to default",
    Control::Panel(Panel::AccountBackup),
  ),
  entry(
    Category::Account,
    "Export Riff account (.rfacc)",
    "Save your profile, playlists, favorites, history, and settings to a file",
    Control::Panel(Panel::AccountBackup),
  ),
  entry(
    Category::Account,
    "Import Riff account (.rfacc)",
    "Restore your entire Riff account from a .rfacc backup file",
    Control::Panel(Panel::AccountBackup),
  ),
  entry(
    Category::Account,
    "Connected services",
    "Manage your accounts, import playlists and stream from linked platforms",
    Control::Panel(Panel::AccountBackup),
  ),
];

/// Entries of a category.
pub fn in_category(category: Category) -> impl Iterator<Item = &'static Entry> {
  ENTRIES
    .iter()
    .filter(move |entry| entry.category == category)
}

/// Setting search: English or translated label, case-insensitive. `translate` gives the displayed label.
pub fn matching(query: &str, translate: impl Fn(&str) -> String) -> Vec<&'static Entry> {
  let query = query.trim().to_lowercase();
  if query.is_empty() {
    return Vec::new();
  }
  ENTRIES
    .iter()
    .filter(|entry| {
      entry.label.to_lowercase().contains(&query)
        || translate(entry.label).to_lowercase().contains(&query)
    })
    .collect()
}

/// List reordered by dragging.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrderList {
  Sidebar,
  Home,
}

/// Page state, excluding saved settings.
#[derive(Debug, Clone, Default)]
pub struct SettingsUi {
  pub query: String,
  pub accent_input: Option<String>,
  /// Accent hex field expanded by the `+` button (Riff opens a native color picker instead).
  pub accent_open: bool,
  /// Mesh panel expanded by `Configure` (Riff opens `#mesh-customizer-modal`).
  pub mesh_open: bool,
  /// Panel opening instant: `.mesh-preview-bg` exists on screen only with the window, its `meshFloat` restarts from zero.
  pub mesh_opened: Option<std::time::Instant>,
  /// Sub-panel toggled by "Configure" on the "Sync Windows wallpaper" row.
  pub wallpaper_sync_open: bool,
  /// Sub-panel toggled by "Configure" on the "Theme mode" row when Immersive is selected.
  pub immersive_open: bool,
  pub order_drag: Option<(OrderList, usize)>,
  /// `translationEnabled` de `config.json`, lu au lancement.
  pub translation: bool,
  pub themes: Vec<crate::theme::file::ThemeEntry>,
}

/// Configuration updates for Windows wallpaper synchronization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WallpaperSyncMessage {
  OutputMode(OutputMode),
  BlurPx(u32),
  BlurRefWidth(u32),
  ColorMixRatio(u8),
  Brightness(u8),
  GlowSizePercent(u32),
  Dither(u8),
  GradientHeight(u32),
  TransitionEnabled(bool),
  TransitionDuration(u8),
  TransitionFps(u32),
  TransitionEasing(TransitionEasing),
  TransitionAnchor(TransitionAnchor),
  SkipWhenObscured(bool),
  PrefetchEnabled(bool),
  PrefetchEager(bool),
  CacheEnabled(bool),
  ForceFillStyle(bool),
  RestoreOnStop(bool),
  MatchImmersive,
  Reset,
}

/// Configuration updates for the immersive album background mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImmersiveMessage {
  Brightness(u8),
  Blur(u16),
  ColorMix(u8),
  PanelOpacity(u8),
  Reset,
}

/// Page messages.
#[derive(Debug, Clone)]
pub enum SettingsMessage {
  OpenCategory(Category),
  Search(String),
  SetBool(BoolKey, bool),
  /// Slider move: applied without writing.
  SetInt(IntKey, i32),
  /// Slider release: write.
  CommitInt,
  SetText(TextKey, String),
  AccentInput(String),
  /// `+` button of the accent swatches.
  AccentToggle,
  /// `Configure` button of `Mesh gradient brightness`.
  MeshToggle,
  /// `Configure` button of `Sync Windows wallpaper`.
  WallpaperSyncTogglePanel,
  WallpaperSync(WallpaperSyncMessage),
  /// "Configure" button of the immersive mode on the "Theme mode" row.
  ImmersiveTogglePanel,
  Immersive(ImmersiveMessage),
  OrderPress(OrderList, usize),
  OrderEnter(OrderList, usize),
  OrderRelease,
  OrderReset(OrderList),
  /// `up` and `down` buttons of a row: from position `from` to position `to`.
  OrderMove(OrderList, usize, usize),
  /// Single `Reset` button of `#btn-reset-sidebar-order`: restores the bar and home to their original order.
  OrderResetAll,
  /// `#btn-toggle-adv-section`: collapses or expands the Advanced section (`riff_adv_open`).
  ToggleAdvanced,
  /// `Reconnect` button of `Discord RPC`: restarts the local connection.
  DiscordReconnect,
  /// `Reset avatar` of the account: back to the default icon.
  ResetAvatar,
  UnblockArtist(usize),
  UnblockTrack(usize),
  ThemesListed(Vec<crate::theme::file::ThemeEntry>),
  /// Lyrics, visualizers and backgrounds.
  Visual(crate::prefs_visual::VisualMessage),
}

fn clamped(key: IntKey, value: i32) -> i32 {
  let (low, high) = key.range();
  value.clamp(low, high)
}

fn hex(color: Rgb) -> String {
  format!("#{:02X}{:02X}{:02X}", color.red, color.green, color.blue)
}

fn moved<T>(items: &mut Vec<T>, from: usize, to: usize) -> bool {
  if from == to || from >= items.len() || to >= items.len() {
    return false;
  }
  let item = items.remove(from);
  items.insert(to, item);
  true
}

impl App {
  /// UI scale. 105%, the Riff default, maps to 1.
  #[must_use]
  pub fn scale_factor(&self) -> f32 {
    self.settings.ui_scale as f32 / REFERENCE_SCALE
  }

  /// Value of a two-state setting.
  #[must_use]
  pub fn bool_pref(&self, key: BoolKey) -> bool {
    let settings = &self.settings;
    match key {
      BoolKey::CompactEngine => settings.compact_engine_btns,
      BoolKey::HideEngine => settings.hide_engine_btns,
      BoolKey::PlayBtnBg => settings.play_btn_bg,
      BoolKey::ShowExplicit => settings.show_explicit,
      BoolKey::IntensityBg => settings.intensity_bg,
      BoolKey::HighlightButtons => settings.highlight_buttons,
      BoolKey::SearchAlbums => settings.search_albums,
      BoolKey::ClassicRows => settings.classic_track_rows,
      BoolKey::ShowLocal => settings.show_local,
      BoolKey::ShowAlbums => settings.show_albums,
      BoolKey::HideTitlebar => settings.hide_titlebar,
      BoolKey::PerfMode => settings.perf_mode,
      BoolKey::ReduceMotion => crate::motion::reduced(),
      BoolKey::HomeWave => settings.home_wave,
      BoolKey::HomeRecent => settings.home_recent,
      BoolKey::HomeArtists => settings.home_artists,
      BoolKey::ShowYtPlatform => self.data.show_yt_platform,
      BoolKey::SearchArtists => self.data.search_artists,
      BoolKey::LikeAlbumTracks => self.data.like_album_tracks,
      BoolKey::Autoplay => self.data.autoplay,
      BoolKey::Discovery => self.data.discovery,
      BoolKey::Normalize => self.data.normalize,
      BoolKey::Translation => self.ui.prefs.translation,
      BoolKey::SmoothPresets => settings.sound.smooth_presets,
      BoolKey::PersistSound => settings.sound.persist,
      BoolKey::TrayOnClose => settings.tray_on_close,
      BoolKey::MediaSession => settings.media_session,
      BoolKey::DiscordRpc => settings.discord_rpc,
      BoolKey::DiscordCover => settings.discord_cover,
      BoolKey::DiscordPaused => settings.discord_paused,
      BoolKey::DiscordAlbum => settings.discord_album,
      BoolKey::UpdateCheck => settings.update_check,
      BoolKey::ReleaseCheck => settings.release_check,
      BoolKey::WallpaperSync => settings.wallpaper_sync.enabled,
    }
  }

  /// Value of a numeric setting.
  #[must_use]
  pub fn int_pref(&self, key: IntKey) -> i32 {
    match key {
      IntKey::UiScale => self.settings.ui_scale as i32,
      IntKey::Brightness => i32::from(self.settings.theme_brightness),
      IntKey::Intensity => i32::from(self.settings.theme_intensity),
      IntKey::Hue => self
        .settings
        .theme_accent
        .parse::<Rgb>()
        .map_or(0, |accent| Hct::new(accent).get_hue().round() as i32),
      IntKey::Crossfade => self.data.crossfade as i32,
    }
  }

  /// Value of a text setting.
  #[must_use]
  pub fn text_pref(&self, key: TextKey) -> &str {
    match key {
      TextKey::UiLang => &self.settings.ui_lang,
      TextKey::UiFont => self.settings.ui_font.key(),
      TextKey::TrLang => &self.settings.tr_lang,
      TextKey::ThemeMode => match self.settings.theme_mode {
        ThemeMode::Dark => "dark",
        ThemeMode::Light => "light",
        ThemeMode::Auto => "auto",
        ThemeMode::Immersive => "immersive",
      },
      TextKey::PaletteStyle => &self.settings.palette_style,
      TextKey::SearchPos => &self.data.search_pos,
      TextKey::HomeLayout => &self.settings.home_layout,
      TextKey::AudioQuality => &self.data.audio_quality,
      TextKey::Nickname => &self.settings.nickname,
      TextKey::JamRelay => &self.settings.jam_relay,
      TextKey::JamRendezvous => &self.settings.jam_rendezvous,
      TextKey::DiscordStatus => self.settings.discord_status.key(),
      TextKey::DiscordTime => self.settings.discord_time.key(),
    }
  }

  /// Target language for lyrics translation (`trLang`).
  #[must_use]
  pub fn translation_target(&self) -> &str {
    &self.settings.tr_lang
  }

  /// Recomputes the theme after a setting change. A file theme stays as is.
  pub(crate) fn refresh_theme(&mut self) {
    if self.settings.native_theme.is_some() {
      return;
    }
    self.theme = match (&self.theme.source, self.follows_cover()) {
      (ThemeSource::Cover(source), true) => ActiveTheme::from_cover(*source, &self.settings),
      _ => ActiveTheme::from_accent(&self.settings),
    };
  }

  pub(crate) fn save_settings(&self) -> Vec<Effect> {
    vec![Effect::SaveSettings(Box::new(self.settings.clone()))]
  }

  fn set_bool(&mut self, key: BoolKey, value: bool) -> Vec<Effect> {
    let settings = &mut self.settings;
    match key {
      BoolKey::SmoothPresets => settings.sound.smooth_presets = value,
      BoolKey::PersistSound => settings.sound.persist = value,
      BoolKey::TrayOnClose => settings.tray_on_close = value,
      BoolKey::MediaSession => settings.media_session = value,
      BoolKey::DiscordRpc => settings.discord_rpc = value,
      BoolKey::DiscordCover => settings.discord_cover = value,
      BoolKey::DiscordPaused => settings.discord_paused = value,
      BoolKey::DiscordAlbum => settings.discord_album = value,
      BoolKey::UpdateCheck => settings.update_check = value,
      BoolKey::ReleaseCheck => {
        settings.release_check = value;
        let mut effects = self.save_settings();
        if value {
          effects.extend(self.start_release_check());
        }
        return effects;
      }
      BoolKey::WallpaperSync => settings.wallpaper_sync.enabled = value,
      BoolKey::CompactEngine => settings.compact_engine_btns = value,
      BoolKey::HideEngine => settings.hide_engine_btns = value,
      BoolKey::PlayBtnBg => settings.play_btn_bg = value,
      BoolKey::ShowExplicit => settings.show_explicit = value,
      BoolKey::IntensityBg => {
        settings.intensity_bg = value;
        self.refresh_theme();
      }
      BoolKey::HighlightButtons => {
        settings.highlight_buttons = value;
        self.refresh_theme();
      }
      BoolKey::SearchAlbums => settings.search_albums = value,
      BoolKey::ClassicRows => settings.classic_track_rows = value,
      BoolKey::ShowLocal => {
        settings.show_local = value;
        return self.leave_hidden_tab(value, Screen::Library);
      }
      BoolKey::ShowAlbums => {
        settings.show_albums = value;
        return self.leave_hidden_tab(value, Screen::Albums);
      }
      BoolKey::HideTitlebar => settings.hide_titlebar = value,
      BoolKey::PerfMode => {
        settings.perf_mode = value;
        crate::motion::set_perf(value);
      }
      BoolKey::ReduceMotion => {
        settings.reduce_motion = Some(value);
        crate::motion::set_reduced(value);
      }
      BoolKey::HomeWave => {
        settings.home_wave = value;
        let mut effects = self.save_settings();
        if self.ui.home.started {
          effects.extend(self.home_loads());
        }
        return effects;
      }
      BoolKey::HomeRecent => settings.home_recent = value,
      BoolKey::HomeArtists => settings.home_artists = value,
      BoolKey::ShowYtPlatform => {
        self.data.show_yt_platform = value;
        return vec![self.data_changed()];
      }
      BoolKey::SearchArtists => {
        self.data.search_artists = value;
        return vec![self.data_changed()];
      }
      BoolKey::LikeAlbumTracks => {
        self.data.like_album_tracks = value;
        return vec![self.data_changed()];
      }
      BoolKey::Autoplay => {
        self.data.autoplay = value;
        return vec![self.data_changed()];
      }
      BoolKey::Discovery => {
        self.data.discovery = value;
        let mut effects = vec![self.data_changed()];
        if self.settings.home_wave {
          effects.extend(self.load_home(true));
        }
        return effects;
      }
      BoolKey::Normalize => {
        self.data.normalize = value;
        let mut effects = vec![self.data_changed()];
        if !value {
          self.normalize = riff_audio::normalize::NormalizeState::default();
          effects.push(Effect::NormalizeGain(0.0));
        }
        return effects;
      }
      BoolKey::Translation => {
        self.ui.prefs.translation = value;
        self.lyrics.translation_enabled = value;
        // The consent write goes before the request: the core rereads `translationEnabled` on each request.
        let mut effects = vec![Effect::SetTranslation(value)];
        if value && self.settings.ui_lang != "en" {
          effects.push(Effect::LoadLanguage(self.settings.ui_lang.clone()));
        }
        if !value {
          if self.lyrics.translate_on {
            self.stop_translation();
          }
        } else if self.settings.visual.tr_enabled
          && self.settings.visual.tr_auto
          && !self.lyrics.translate_on
        {
          effects.extend(self.start_translation());
        }
        return effects;
      }
    }
    self.save_settings()
  }

  /// `switchView('discover')` : on quitte un onglet qu'on vient de masquer.
  fn leave_hidden_tab(&mut self, shown: bool, screen: Screen) -> Vec<Effect> {
    let mut effects = self.save_settings();
    if !shown && self.screen == screen {
      effects.extend(self.update(Message::Navigate(Screen::Home)));
    }
    effects
  }

  fn set_int(&mut self, key: IntKey, value: i32) -> Vec<Effect> {
    let value = clamped(key, value);
    match key {
      IntKey::UiScale => self.settings.ui_scale = value as u32,
      IntKey::Brightness => {
        self.settings.theme_brightness = value as u8;
        self.refresh_theme();
      }
      IntKey::Intensity => {
        self.settings.theme_intensity = value as u8;
        self.refresh_theme();
      }
      IntKey::Hue => {
        if let Ok(accent) = self.settings.theme_accent.parse::<Rgb>() {
          let mut color = Hct::new(accent);
          color.set_hue(f64::from(value));
          self.settings.theme_accent = hex(color.into());
          self.ui.prefs.accent_input = None;
          self.refresh_theme();
        }
      }
      IntKey::Crossfade => {
        self.data.crossfade = value as u32;
        self.player.crossfade = value as u32;
      }
    }
    Vec::new()
  }

  fn set_text(&mut self, key: TextKey, value: String) -> Vec<Effect> {
    match key {
      TextKey::UiLang => return self.update(Message::SetLanguage(value)),
      // Applied at the next launch: the font system caches its matches.
      TextKey::UiFont => {
        let Some(font) = UiFont::parse(&value) else {
          return Vec::new();
        };
        self.settings.ui_font = font;
      }
      TextKey::ThemeMode => {
        let mode = match value.as_str() {
          "light" => ThemeMode::Light,
          "auto" => ThemeMode::Auto,
          "immersive" => ThemeMode::Immersive,
          _ => ThemeMode::Dark,
        };
        return self.update(Message::SetThemeMode(mode));
      }
      // `app.js:18512`: an ongoing translation restarts in the new language.
      TextKey::TrLang => {
        self.settings.tr_lang = value;
        let mut effects = self.save_settings();
        if self.lyrics.translate_on {
          effects.extend(self.request_translation());
        }
        return effects;
      }
      TextKey::PaletteStyle => {
        self.settings.palette_style = value;
        self.refresh_theme();
      }
      TextKey::SearchPos => {
        self.data.search_pos = value;
        return vec![self.data_changed()];
      }
      TextKey::HomeLayout => self.settings.home_layout = value,
      TextKey::AudioQuality => {
        self.data.audio_quality = value;
        return vec![self.data_changed()];
      }
      TextKey::Nickname => self.settings.nickname = value,
      TextKey::JamRelay => self.settings.jam_relay = value,
      TextKey::JamRendezvous => self.settings.jam_rendezvous = value,
      TextKey::DiscordStatus => {
        let Some(status) = DiscordStatus::parse(&value) else {
          return Vec::new();
        };
        self.settings.discord_status = status;
      }
      TextKey::DiscordTime => {
        let Some(time) = DiscordTime::parse(&value) else {
          return Vec::new();
        };
        self.settings.discord_time = time;
      }
    }
    self.save_settings()
  }

  fn order_entries(&self, list: OrderList) -> Vec<String> {
    match list {
      OrderList::Sidebar => self.sidebar_order(),
      OrderList::Home => self.settings.home_order.clone(),
    }
  }

  fn move_order(&mut self, list: OrderList, from: usize, to: usize) -> Vec<Effect> {
    let mut order = self.order_entries(list);
    if !moved(&mut order, from, to) {
      return Vec::new();
    }
    match list {
      OrderList::Sidebar => {
        self.data.sidebar_order = order;
        vec![self.data_changed()]
      }
      OrderList::Home => {
        self.settings.home_order = order;
        self.save_settings()
      }
    }
  }

  /// Page messages.
  pub fn update_settings(&mut self, message: SettingsMessage) -> Vec<Effect> {
    match message {
      SettingsMessage::OpenCategory(category) => {
        self.show_settings_category(category.key());
        self.ui.prefs.query.clear();
        let mut effects = self.save_settings();
        if category == Category::CustomThemes {
          effects.push(Effect::ListSettingsThemes);
        }
        if category == Category::Plugins {
          effects.push(self.scan_plugins());
        }
        if matches!(
          category,
          Category::Integrations | Category::Storage | Category::Advanced | Category::Account
        ) {
          effects.extend(self.settings_opened());
        }
        effects
      }
      SettingsMessage::Search(query) => {
        self.ui.prefs.query = query;
        Vec::new()
      }
      SettingsMessage::SetBool(key, value) => self.set_bool(key, value),
      SettingsMessage::SetInt(key, value) => self.set_int(key, value),
      SettingsMessage::CommitInt => {
        let mut effects = self.save_settings();
        effects.push(self.data_changed());
        effects
      }
      SettingsMessage::SetText(key, value) => self.set_text(key, value),
      SettingsMessage::AccentInput(value) => {
        let parsed = value.trim().parse::<Rgb>().ok();
        self.ui.prefs.accent_input = Some(value);
        match parsed {
          Some(color) => {
            self.settings.theme_accent = hex(color);
            self.refresh_theme();
            self.save_settings()
          }
          None => Vec::new(),
        }
      }
      SettingsMessage::AccentToggle => {
        self.ui.prefs.accent_open = !self.ui.prefs.accent_open;
        Vec::new()
      }
      SettingsMessage::MeshToggle => {
        self.ui.prefs.mesh_open = !self.ui.prefs.mesh_open;
        self.ui.prefs.mesh_opened = self.ui.prefs.mesh_open.then(|| {
          self.now = std::time::Instant::now();
          self.now
        });
        Vec::new()
      }
      SettingsMessage::WallpaperSyncTogglePanel => {
        self.ui.prefs.wallpaper_sync_open = !self.ui.prefs.wallpaper_sync_open;
        Vec::new()
      }
      SettingsMessage::WallpaperSync(msg) => {
        let im = self.settings.immersive;
        let ws = &mut self.settings.wallpaper_sync;
        match msg {
          WallpaperSyncMessage::OutputMode(mode) => ws.output_mode = mode,
          WallpaperSyncMessage::BlurPx(px) => ws.blur_px = px.clamp(30, 200),
          WallpaperSyncMessage::BlurRefWidth(px) => ws.blur_ref_width = px.max(1),
          WallpaperSyncMessage::ColorMixRatio(pct) => ws.color_mix_ratio = pct.min(100),
          WallpaperSyncMessage::Brightness(pct) => {
            ws.brightness = f32::from(pct.clamp(20, 100)) / 100.0;
          }
          WallpaperSyncMessage::GlowSizePercent(pct) => ws.glow_size_percent = pct.clamp(40, 100),
          WallpaperSyncMessage::Dither(tenths) => ws.dither = f32::from(tenths.min(20)) / 10.0,
          WallpaperSyncMessage::GradientHeight(px) => ws.gradient_height = px,
          WallpaperSyncMessage::TransitionEnabled(v) => ws.transition_enabled = v,
          WallpaperSyncMessage::TransitionDuration(tenths) => {
            ws.transition_duration = f32::from(tenths.clamp(5, 50)) / 10.0;
          }
          WallpaperSyncMessage::TransitionFps(fps) => ws.transition_fps = fps.clamp(1, 240),
          WallpaperSyncMessage::TransitionEasing(easing) => ws.transition_easing = easing,
          WallpaperSyncMessage::TransitionAnchor(anchor) => ws.transition_anchor = anchor,
          WallpaperSyncMessage::SkipWhenObscured(v) => ws.skip_when_obscured = v,
          WallpaperSyncMessage::PrefetchEnabled(v) => ws.prefetch_enabled = v,
          WallpaperSyncMessage::PrefetchEager(v) => ws.prefetch_eager = v,
          WallpaperSyncMessage::CacheEnabled(v) => ws.cache_enabled = v,
          WallpaperSyncMessage::ForceFillStyle(v) => ws.force_fill_style = v,
          WallpaperSyncMessage::RestoreOnStop(v) => ws.restore_on_stop = v,
          WallpaperSyncMessage::MatchImmersive => {
            ws.brightness = f32::from(im.brightness.clamp(20, 100)) / 100.0;
            ws.blur_px = u32::from(im.blur.clamp(30, 200));
            ws.blur_ref_width = 1920;
            ws.color_mix_ratio = im.color_mix.min(100);
            ws.glow_size_percent = 100;
            ws.gradient_height = 0;
          }
          WallpaperSyncMessage::Reset => ws.reset_options(),
        }
        self.save_settings()
      }
      SettingsMessage::ImmersiveTogglePanel => {
        self.ui.prefs.immersive_open = !self.ui.prefs.immersive_open;
        Vec::new()
      }
      SettingsMessage::Immersive(msg) => {
        let im = &mut self.settings.immersive;
        match msg {
          ImmersiveMessage::Brightness(pct) => im.brightness = pct.clamp(20, 100),
          ImmersiveMessage::Blur(px) => im.blur = px.clamp(30, 200),
          ImmersiveMessage::ColorMix(pct) => im.color_mix = pct.min(100),
          ImmersiveMessage::PanelOpacity(pct) => im.panel_opacity = pct.min(90),
          ImmersiveMessage::Reset => im.reset(),
        }
        self.save_settings()
      }
      SettingsMessage::OrderPress(list, index) => {
        self.ui.prefs.order_drag = Some((list, index));
        Vec::new()
      }
      SettingsMessage::OrderEnter(list, index) => match self.ui.prefs.order_drag {
        Some((dragged, from)) if dragged == list && from != index => {
          self.ui.prefs.order_drag = Some((list, index));
          self.move_order(list, from, index)
        }
        _ => Vec::new(),
      },
      SettingsMessage::OrderRelease => {
        self.ui.prefs.order_drag = None;
        Vec::new()
      }
      SettingsMessage::OrderReset(OrderList::Sidebar) => {
        self.data.sidebar_order.clear();
        vec![self.data_changed()]
      }
      SettingsMessage::OrderReset(OrderList::Home) => {
        self.settings.home_order = DEFAULT_HOME_ORDER.iter().map(ToString::to_string).collect();
        self.save_settings()
      }
      SettingsMessage::OrderMove(list, from, to) => self.move_order(list, from, to),
      SettingsMessage::OrderResetAll => {
        let mut effects = self.update_settings(SettingsMessage::OrderReset(OrderList::Sidebar));
        effects.extend(self.update_settings(SettingsMessage::OrderReset(OrderList::Home)));
        effects
      }
      SettingsMessage::DiscordReconnect => {
        riff_core::discord::reconnect();
        Vec::new()
      }
      SettingsMessage::ToggleAdvanced => {
        self.settings.adv_open = !self.settings.adv_open;
        self.save_settings()
      }
      SettingsMessage::ResetAvatar => {
        self.settings.avatar = None;
        self.save_settings()
      }
      SettingsMessage::UnblockArtist(index) => {
        if index < self.data.blocked_artists.len() {
          self.data.blocked_artists.remove(index);
        }
        vec![self.data_changed()]
      }
      SettingsMessage::UnblockTrack(index) => {
        let mut effects = Vec::new();
        if index < self.data.blocked_tracks.len() {
          let blocked = self.data.blocked_tracks.remove(index);
          let track = crate::user_data::Track {
            id: blocked.id.filter(|_| blocked.path.is_none()),
            ..crate::user_data::Track::default()
          };
          effects = self.ytm_rate(&track, crate::account_worker::Verb::Clear);
        }
        effects.push(self.data_changed());
        effects
      }
      SettingsMessage::ThemesListed(themes) => {
        self.ui.prefs.themes = themes;
        Vec::new()
      }
      SettingsMessage::Visual(message) => self.update_visual(message),
    }
  }

  /// Home sections to show, in the chosen order.
  #[must_use]
  pub fn home_sections(&self) -> Vec<&str> {
    self
      .settings
      .home_order
      .iter()
      .map(String::as_str)
      .filter(|id| match *id {
        "sp-made-sec" | "sp-songs-sec" | "sp-trend-sec" => self.settings.home_wave,
        "sp-quick-sec" => self.settings.home_recent,
        "sp-artists-sec" => self.settings.home_artists,
        _ => true,
      })
      .collect()
  }

  /// `generateDailyMixes`: neither a mix without `My Wave`, nor a mix in the `riff` layout.
  #[must_use]
  pub fn wants_daily_mixes(&self) -> bool {
    self.settings.home_wave && self.settings.home_layout != "riff"
  }
}

/// Displayed name of a bar entry.
#[must_use]
pub fn sidebar_entry_label(id: &str) -> &'static str {
  match id {
    "favorites" => "Liked songs",
    "albums" => "Albums",
    "local" => "My files",
    "history" => "History",
    "queue" => "Queue",
    _ => "Home",
  }
}

/// Displayed name of a home section.
#[must_use]
pub fn home_section_label(id: &str) -> &'static str {
  match id {
    "sp-made-sec" => "Made for you",
    "sp-songs-sec" => "Song mixes",
    "sp-quick-sec" => "Jump back in",
    "sp-trend-sec" => "Trending now",
    _ => "Favorite artists",
  }
}

/// Default bar order, for tests and reset.
#[must_use]
pub const fn default_sidebar() -> [&'static str; 6] {
  DEFAULT_SIDEBAR_ORDER
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::i18n::{I18n, UI_KEYS};
  use crate::settings::NativeSettings;
  use crate::window::PersistedWindowState;

  fn app() -> App {
    App::new(
      PersistedWindowState::default(),
      NativeSettings::default(),
      I18n::default(),
    )
  }

  /// Resets the motion toggles to zero when the test ends.
  fn motion_reset() -> impl Drop {
    struct Reset;
    impl Drop for Reset {
      fn drop(&mut self) {
        crate::motion::set_reduced(false);
        crate::motion::set_perf(false);
        crate::motion::inject_system_preference(None);
      }
    }
    Reset
  }

  fn send(app: &mut App, message: SettingsMessage) -> Vec<Effect> {
    app.update(Message::Settings(message))
  }

  fn saved(effects: &[Effect]) -> bool {
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::SaveSettings(_)))
  }

  const ALL_BOOLS: [BoolKey; 34] = [
    BoolKey::TrayOnClose,
    BoolKey::MediaSession,
    BoolKey::DiscordRpc,
    BoolKey::DiscordCover,
    BoolKey::DiscordPaused,
    BoolKey::DiscordAlbum,
    BoolKey::UpdateCheck,
    BoolKey::ReleaseCheck,
    BoolKey::WallpaperSync,
    BoolKey::SmoothPresets,
    BoolKey::PersistSound,
    BoolKey::CompactEngine,
    BoolKey::HideEngine,
    BoolKey::PlayBtnBg,
    BoolKey::ShowExplicit,
    BoolKey::IntensityBg,
    BoolKey::HighlightButtons,
    BoolKey::SearchAlbums,
    BoolKey::ClassicRows,
    BoolKey::ShowLocal,
    BoolKey::ShowAlbums,
    BoolKey::HideTitlebar,
    BoolKey::PerfMode,
    BoolKey::ReduceMotion,
    BoolKey::HomeWave,
    BoolKey::HomeRecent,
    BoolKey::HomeArtists,
    BoolKey::ShowYtPlatform,
    BoolKey::SearchArtists,
    BoolKey::LikeAlbumTracks,
    BoolKey::Autoplay,
    BoolKey::Discovery,
    BoolKey::Normalize,
    BoolKey::Translation,
  ];

  #[test]
  fn every_bool_setting_reads_back_what_was_written() {
    let mut app = app();
    for key in ALL_BOOLS {
      for value in [true, false] {
        send(&mut app, SettingsMessage::SetBool(key, value));
        assert_eq!(app.bool_pref(key), value, "{key:?}");
      }
    }
  }

  #[test]
  fn every_bool_setting_persists() {
    for key in ALL_BOOLS {
      let mut app = app();
      let next = !app.bool_pref(key);
      let effects = send(&mut app, SettingsMessage::SetBool(key, next));
      assert!(
        effects.iter().any(|effect| matches!(
          effect,
          Effect::SaveSettings(_) | Effect::ScheduleSave(_) | Effect::SetTranslation(_)
        )),
        "{key:?}: {effects:?}"
      );
    }
  }

  #[test]
  fn sliders_stay_inside_their_bounds() {
    let mut app = app();
    for key in [
      IntKey::UiScale,
      IntKey::Brightness,
      IntKey::Intensity,
      IntKey::Crossfade,
    ] {
      let (low, high) = key.range();
      send(&mut app, SettingsMessage::SetInt(key, high + 500));
      assert_eq!(app.int_pref(key), high, "{key:?}");
      send(&mut app, SettingsMessage::SetInt(key, low - 500));
      assert_eq!(app.int_pref(key), low, "{key:?}");
    }
  }

  #[test]
  fn a_slider_writes_only_on_release() {
    let mut app = app();
    assert!(send(&mut app, SettingsMessage::SetInt(IntKey::Brightness, 40)).is_empty());
    assert!(saved(&send(&mut app, SettingsMessage::CommitInt)));
  }

  #[test]
  fn brightness_changes_the_applied_theme() {
    let mut app = app();
    let before = app.theme.scheme.surface;
    send(&mut app, SettingsMessage::SetInt(IntKey::Brightness, 100));
    assert_ne!(app.theme.scheme.surface, before);
  }

  #[test]
  fn intensity_changes_the_applied_theme() {
    let mut app = app();
    let before = app.theme.scheme.primary;
    send(&mut app, SettingsMessage::SetInt(IntKey::Intensity, 20));
    assert_ne!(app.theme.scheme.primary, before);
  }

  #[test]
  fn the_palette_style_changes_the_applied_theme() {
    let mut app = app();
    let before = app.theme.scheme.secondary;
    let effects = send(
      &mut app,
      SettingsMessage::SetText(TextKey::PaletteStyle, "vibrant".to_string()),
    );
    assert_ne!(app.theme.scheme.secondary, before);
    assert!(saved(&effects));
  }

  #[test]
  fn a_theme_file_is_not_replaced_by_the_sliders() {
    let mut app = app();
    app.settings.native_theme = Some("fichier".to_string());
    let before = app.theme.scheme.surface;
    send(&mut app, SettingsMessage::SetInt(IntKey::Brightness, 100));
    assert_eq!(app.theme.scheme.surface, before);
  }

  #[test]
  fn the_translation_language_is_the_target() {
    let mut app = app();
    send(
      &mut app,
      SettingsMessage::SetText(TextKey::TrLang, "uk".to_string()),
    );
    assert_eq!(app.translation_target(), "uk");
  }

  #[test]
  fn the_translation_box_writes_the_core_config_and_loads_the_language() {
    let mut app = app();
    app.settings.ui_lang = "fr".to_string();
    let effects = send(
      &mut app,
      SettingsMessage::SetBool(BoolKey::Translation, true),
    );
    assert_eq!(
      effects,
      [
        Effect::SetTranslation(true),
        Effect::LoadLanguage("fr".to_string())
      ]
    );
    let effects = send(
      &mut app,
      SettingsMessage::SetBool(BoolKey::Translation, false),
    );
    assert_eq!(effects, [Effect::SetTranslation(false)]);
  }

  #[test]
  fn translation_is_off_by_default_and_explains_what_is_sent() {
    assert!(!app().bool_pref(BoolKey::Translation));
    assert!(TRANSLATION_HINT.contains("Google"));
    assert!(TRANSLATION_HINT.contains("DeepL"));
    assert!(TRANSLATION_HINT.contains("lyrics"));
  }

  #[test]
  fn turning_normalization_off_resets_the_gain() {
    let mut app = app();
    send(&mut app, SettingsMessage::SetBool(BoolKey::Normalize, true));
    let effects = send(
      &mut app,
      SettingsMessage::SetBool(BoolKey::Normalize, false),
    );
    assert!(effects.contains(&Effect::NormalizeGain(0.0)));
  }

  #[test]
  fn the_scale_factor_is_one_at_the_default_of_riff() {
    let mut app = app();
    assert!((app.scale_factor() - 1.0).abs() < f32::EPSILON);
    send(&mut app, SettingsMessage::SetInt(IntKey::UiScale, 126));
    assert!((app.scale_factor() - 1.2).abs() < 1e-5);
  }

  #[test]
  fn the_search_finds_a_setting_of_any_category() {
    let found = matching("crossf", |label| label.to_string());
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].category, Category::Playback);
    assert!(matching("   ", |label| label.to_string()).is_empty());
  }

  #[test]
  fn the_search_also_reads_the_translated_label() {
    let found = matching("Яркость", |label| {
      if label == "Brightness" {
        "Яркость".to_string()
      } else {
        label.to_string()
      }
    });
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].label, "Brightness");
  }

  #[test]
  fn each_category_has_at_least_one_entry() {
    for category in Category::ALL {
      assert!(in_category(category).next().is_some(), "{category:?}");
    }
  }

  #[test]
  fn the_mesh_switch_sits_under_theme_right_before_the_mesh_brightness() {
    let labels: Vec<&str> = in_category(Category::Theme)
      .map(|entry| entry.label)
      .collect();
    let brightness = labels.iter().position(|l| *l == "Brightness").unwrap();
    let switch = labels
      .iter()
      .position(|l| *l == "Background mesh gradient")
      .expect("sous Theme");
    assert!(switch > brightness, "after Brightness");
    assert_eq!(labels[switch + 1], "Mesh gradient brightness");
    assert!(
      in_category(Category::Advanced).all(|entry| entry.label != "Background mesh gradient"),
      "plus sous Advanced"
    );
  }

  #[test]
  fn sync_windows_wallpaper_sits_right_below_theme_mode() {
    let labels: Vec<&str> = in_category(Category::Theme)
      .map(|entry| entry.label)
      .collect();
    let mode_idx = labels.iter().position(|l| *l == "Theme mode").unwrap();
    assert_eq!(labels[mode_idx + 1], "Sync Windows wallpaper");
  }

  #[test]
  fn wallpaper_sync_panel_toggles_and_options_update_and_reset() {
    let mut app = app();
    assert!(!app.ui.prefs.wallpaper_sync_open);
    send(&mut app, SettingsMessage::WallpaperSyncTogglePanel);
    assert!(app.ui.prefs.wallpaper_sync_open);
    send(&mut app, SettingsMessage::WallpaperSyncTogglePanel);
    assert!(!app.ui.prefs.wallpaper_sync_open);

    send(
      &mut app,
      SettingsMessage::SetBool(BoolKey::WallpaperSync, true),
    );
    let effects = send(
      &mut app,
      SettingsMessage::WallpaperSync(WallpaperSyncMessage::OutputMode(OutputMode::Primary)),
    );
    assert!(saved(&effects));
    assert_eq!(app.settings.wallpaper_sync.output_mode, OutputMode::Primary);

    send(
      &mut app,
      SettingsMessage::WallpaperSync(WallpaperSyncMessage::Brightness(55)),
    );
    assert!((app.settings.wallpaper_sync.brightness - 0.55).abs() < 1e-6);

    send(
      &mut app,
      SettingsMessage::WallpaperSync(WallpaperSyncMessage::BlurPx(140)),
    );
    assert_eq!(app.settings.wallpaper_sync.blur_px, 140);
    send(
      &mut app,
      SettingsMessage::WallpaperSync(WallpaperSyncMessage::BlurPx(5)),
    );
    assert_eq!(app.settings.wallpaper_sync.blur_px, 30);

    app.settings.immersive = crate::settings::ImmersiveConfig {
      brightness: 65,
      blur: 130,
      color_mix: 35,
      panel_opacity: 40,
    };
    send(
      &mut app,
      SettingsMessage::WallpaperSync(WallpaperSyncMessage::BlurRefWidth(544)),
    );
    send(
      &mut app,
      SettingsMessage::WallpaperSync(WallpaperSyncMessage::GlowSizePercent(70)),
    );
    send(
      &mut app,
      SettingsMessage::WallpaperSync(WallpaperSyncMessage::GradientHeight(180)),
    );
    let effects = send(
      &mut app,
      SettingsMessage::WallpaperSync(WallpaperSyncMessage::MatchImmersive),
    );
    assert!(saved(&effects));
    assert!((app.settings.wallpaper_sync.brightness - 0.65).abs() < 1e-6);
    assert_eq!(app.settings.wallpaper_sync.blur_px, 130);
    assert_eq!(app.settings.wallpaper_sync.blur_ref_width, 1920);
    assert_eq!(app.settings.wallpaper_sync.color_mix_ratio, 35);
    assert_eq!(app.settings.wallpaper_sync.glow_size_percent, 100);
    assert_eq!(app.settings.wallpaper_sync.gradient_height, 0);

    send(
      &mut app,
      SettingsMessage::WallpaperSync(WallpaperSyncMessage::Reset),
    );
    assert!(app.settings.wallpaper_sync.enabled);
    assert_eq!(app.settings.wallpaper_sync.output_mode, OutputMode::Span);
    assert!((app.settings.wallpaper_sync.brightness - 0.6).abs() < 1e-6);
  }

  #[test]
  fn immersive_panel_toggles_and_options_update_clamp_and_reset() {
    let mut app = app();
    assert!(!app.ui.prefs.immersive_open);
    send(&mut app, SettingsMessage::ImmersiveTogglePanel);
    assert!(app.ui.prefs.immersive_open);
    send(&mut app, SettingsMessage::ImmersiveTogglePanel);
    assert!(!app.ui.prefs.immersive_open);

    send(
      &mut app,
      SettingsMessage::SetText(TextKey::ThemeMode, "immersive".into()),
    );
    assert_eq!(app.settings.theme_mode, ThemeMode::Immersive);
    assert_eq!(app.text_pref(TextKey::ThemeMode), "immersive");

    let effects = send(
      &mut app,
      SettingsMessage::Immersive(ImmersiveMessage::Brightness(10)),
    );
    assert!(saved(&effects));
    assert_eq!(app.settings.immersive.brightness, 20);

    send(
      &mut app,
      SettingsMessage::Immersive(ImmersiveMessage::Blur(250)),
    );
    assert_eq!(app.settings.immersive.blur, 200);

    send(
      &mut app,
      SettingsMessage::Immersive(ImmersiveMessage::ColorMix(120)),
    );
    assert_eq!(app.settings.immersive.color_mix, 100);

    send(
      &mut app,
      SettingsMessage::Immersive(ImmersiveMessage::PanelOpacity(99)),
    );
    assert_eq!(app.settings.immersive.panel_opacity, 90);

    send(
      &mut app,
      SettingsMessage::Immersive(ImmersiveMessage::Reset),
    );
    assert_eq!(
      app.settings.immersive,
      crate::settings::ImmersiveConfig::default()
    );
  }

  #[test]
  fn the_discord_rows_are_grouped_at_the_top_of_integrations() {
    let labels: Vec<&str> = in_category(Category::Integrations)
      .map(|entry| entry.label)
      .collect();
    assert_eq!(
      labels[..8],
      [
        "Discord RPC",
        "Last.fm Scrobbling",
        "Discord status",
        "Discord time",
        "Discord cover",
        "Show when paused",
        "Album on cover hover",
        "Release notifications"
      ]
    );
    assert!(in_category(Category::Advanced).all(|entry| !entry.label.contains("Discord")));
    assert!(
      ENTRIES
        .iter()
        .all(|entry| entry.label != "Show artist in Discord status")
    );
  }

  #[test]
  fn the_discord_choices_offer_every_mode_and_persist() {
    let keys = |options: &[(&str, &str)]| {
      options
        .iter()
        .map(|(key, _)| key.to_string())
        .collect::<Vec<_>>()
    };
    assert_eq!(
      keys(DISCORD_STATUSES),
      DiscordStatus::ALL.map(|status| status.key().to_string())
    );
    assert_eq!(
      keys(DISCORD_TIMES),
      DiscordTime::ALL.map(|time| time.key().to_string())
    );
    let mut app = app();
    for (key, _) in DISCORD_STATUSES {
      let effects = send(
        &mut app,
        SettingsMessage::SetText(TextKey::DiscordStatus, (*key).to_string()),
      );
      assert!(saved(&effects));
      assert_eq!(app.text_pref(TextKey::DiscordStatus), *key);
    }
    for (key, _) in DISCORD_TIMES {
      send(
        &mut app,
        SettingsMessage::SetText(TextKey::DiscordTime, (*key).to_string()),
      );
      assert_eq!(app.text_pref(TextKey::DiscordTime), *key);
    }
    let effects = send(
      &mut app,
      SettingsMessage::SetText(TextKey::DiscordTime, "oops".to_string()),
    );
    assert!(effects.is_empty());
    assert_eq!(app.settings.discord_time, DiscordTime::Hidden);
  }

  /// Labels of a category, in page order.
  fn labels(category: Category) -> Vec<&'static str> {
    in_category(category).map(|entry| entry.label).collect()
  }

  /// `label` is in `category`, and `next` is the very next row: a switch sits right above what it conditions.
  fn assert_followed_by(category: Category, label: &str, next: &str) {
    let rows = labels(category);
    let at = rows
      .iter()
      .position(|row| *row == label)
      .unwrap_or_else(|| panic!("{label} is not in {category:?}"));
    assert_eq!(rows.get(at + 1), Some(&next), "{label} then {next}");
  }

  #[test]
  fn the_translation_switch_lives_in_interface_because_it_also_translates_the_interface() {
    assert!(labels(Category::Interface).contains(&"Translation"));
    assert!(!labels(Category::Lyrics).contains(&"Translation"));
    assert!(LYRICS_TRANSLATION_HINT.contains("Translation switch in Interface"));
  }

  #[test]
  fn shortcuts_and_account_files_are_listed_once() {
    let count = |label: &str| ENTRIES.iter().filter(|entry| entry.label == label).count();
    assert_eq!(count("Global shortcuts"), 1);
    assert_eq!(count("Keyboard shortcuts"), 0);
    for label in [
      "Export Riff account (.rfacc)",
      "Import Riff account (.rfacc)",
    ] {
      assert_eq!(count(label), 1, "{label}");
      assert!(labels(Category::Account).contains(&label), "{label}");
    }
  }

  #[test]
  fn the_motion_rows_sit_together_in_interface() {
    assert_followed_by(
      Category::Interface,
      "Visualizer sensitivity",
      "Performance mode",
    );
    assert_followed_by(Category::Interface, "Performance mode", "Reduce motion");
  }

  #[test]
  fn each_setting_lives_in_the_category_of_its_feature() {
    let home = labels(Category::Home);
    assert_eq!(
      home,
      [
        "Home layout",
        "My Wave recommendations",
        "Jump back in",
        "Favorite artists"
      ]
    );
    let playback = labels(Category::Playback);
    for label in [
      "Song quality",
      "Autoplay similar tracks",
      "Discovery mode",
      "Crossfade",
    ] {
      assert!(playback.contains(&label), "{label}");
    }
    let lyrics = labels(Category::Lyrics);
    for label in [
      "Online lyrics lookup",
      "Karaoke word highlighting",
      "Auto-scroll synced lyrics",
      "Lyrics translation",
    ] {
      assert!(lyrics.contains(&label), "{label}");
    }
  }

  #[test]
  fn advanced_keeps_only_technical_settings() {
    assert_eq!(
      labels(Category::Advanced),
      [
        "In-app proxy (YouTube / SoundCloud bypass)",
        "Update yt-dlp automatically",
        "Legacy media key capture (Windows)",
        "Global shortcuts",
        "Allow multiple instances",
        "Create desktop & app menu shortcut",
        "Jam relay URL",
        "Jam rendezvous URL",
      ]
    );
  }

  #[test]
  fn a_switch_sits_right_above_what_it_conditions() {
    assert_followed_by(Category::Home, "Home layout", "My Wave recommendations");
    assert_followed_by(Category::Lyrics, "Online lyrics lookup", "Lyrics source");
    assert_followed_by(Category::Interface, "Interface language", "Translation");
    assert_followed_by(
      Category::Lyrics,
      "Karaoke word highlighting",
      "Word-by-word source",
    );
    assert_followed_by(
      Category::Interface,
      "Hide engine buttons",
      "Compact engine buttons",
    );
    assert_followed_by(
      Category::Theme,
      "Mesh gradient brightness",
      "Mesh follows theme intensity",
    );
  }

  #[test]
  fn a_category_has_at_least_three_settings_or_is_a_fixed_page() {
    for category in [Category::Home, Category::Playback, Category::Lyrics] {
      assert!(labels(category).len() >= 3, "{category:?}");
    }
  }

  #[test]
  fn the_interface_font_is_chosen_from_interface_and_waits_for_a_restart() {
    let entry = in_category(Category::Interface)
      .find(|entry| entry.label == "Interface font")
      .expect("font row");
    assert_eq!(entry.hint, "Restart Riff to apply");
    let mut app = app();
    assert_eq!(app.text_pref(TextKey::UiFont), "google-sans");
    let effects = send(
      &mut app,
      SettingsMessage::SetText(TextKey::UiFont, "verdana".into()),
    );
    assert!(saved(&effects));
    assert_eq!(app.settings.ui_font, UiFont::Verdana);
    assert_eq!(app.text_pref(TextKey::UiFont), "verdana");
    let effects = send(
      &mut app,
      SettingsMessage::SetText(TextKey::UiFont, "comic-sans".into()),
    );
    assert!(effects.is_empty());
    assert_eq!(app.settings.ui_font, UiFont::Verdana);
    for (value, _) in UI_FONTS {
      assert!(UiFont::parse(value).is_some(), "{value}");
    }
  }

  #[test]
  fn the_motion_switches_apply_at_once_and_are_saved() {
    let mut app = app();
    let _reset = motion_reset();
    assert!(!app.bool_pref(BoolKey::ReduceMotion) && !app.bool_pref(BoolKey::PerfMode));
    let effects = send(
      &mut app,
      SettingsMessage::SetBool(BoolKey::ReduceMotion, true),
    );
    assert!(saved(&effects));
    assert!(crate::motion::reduced() && app.settings.reduce_motion == Some(true));
    let effects = send(&mut app, SettingsMessage::SetBool(BoolKey::PerfMode, true));
    assert!(saved(&effects));
    assert!(crate::motion::perf() && app.settings.perf_mode);
    send(
      &mut app,
      SettingsMessage::SetBool(BoolKey::ReduceMotion, false),
    );
    assert!(!crate::motion::reduced());
    assert_eq!(
      app.settings.reduce_motion,
      Some(false),
      "explicit choice kept"
    );
  }

  #[test]
  fn a_new_app_applies_the_saved_settings_or_the_system_preference() {
    let _reset = motion_reset();
    let build = |settings: NativeSettings| {
      App::new(PersistedWindowState::default(), settings, I18n::default())
    };
    crate::motion::inject_system_preference(Some(true));
    let _app = build(NativeSettings::default());
    assert!(crate::motion::reduced(), "setting absent: the system");
    let _app = build(NativeSettings {
      reduce_motion: Some(false),
      perf_mode: true,
      ..NativeSettings::default()
    });
    assert!(!crate::motion::reduced() && crate::motion::perf());
  }

  #[test]
  fn an_unknown_category_opens_the_first_one() {
    assert_eq!(Category::parse("rose"), Category::Interface);
    assert_eq!(Category::parse("custom-themes"), Category::CustomThemes);
  }

  #[test]
  fn opening_a_category_is_remembered() {
    let mut app = app();
    let effects = send(&mut app, SettingsMessage::OpenCategory(Category::Theme));
    assert_eq!(app.settings.settings_cat, "theme");
    assert!(saved(&effects));
  }

  #[test]
  fn the_plus_button_opens_and_closes_the_hex_field_without_changing_the_accent() {
    let mut app = app();
    let before = app.settings.theme_accent.clone();
    assert!(!app.ui.prefs.accent_open);
    assert!(send(&mut app, SettingsMessage::AccentToggle).is_empty());
    assert!(app.ui.prefs.accent_open);
    send(&mut app, SettingsMessage::AccentToggle);
    assert!(!app.ui.prefs.accent_open);
    assert_eq!(app.settings.theme_accent, before);
  }

  #[test]
  fn configure_opens_and_closes_the_mesh_panel() {
    let mut app = app();
    assert!(!app.ui.prefs.mesh_open);
    send(&mut app, SettingsMessage::MeshToggle);
    assert!(app.ui.prefs.mesh_open);
    send(&mut app, SettingsMessage::MeshToggle);
    assert!(!app.ui.prefs.mesh_open);
  }

  #[test]
  fn a_valid_accent_applies_and_an_invalid_one_waits() {
    let mut app = app();
    let before = app.settings.theme_accent.clone();
    assert!(send(&mut app, SettingsMessage::AccentInput("#12".to_string())).is_empty());
    assert_eq!(app.settings.theme_accent, before);
    assert!(saved(&send(
      &mut app,
      SettingsMessage::AccentInput("#5247d1".to_string())
    )));
    assert_eq!(app.settings.theme_accent, "#5247D1");
  }

  #[test]
  fn the_hue_slider_moves_the_accent() {
    let mut app = app();
    let before = app.settings.theme_accent.clone();
    send(&mut app, SettingsMessage::SetInt(IntKey::Hue, 300));
    assert_ne!(app.settings.theme_accent, before);
    assert!(
      (app.int_pref(IntKey::Hue) - 300).abs() <= 3,
      "{}",
      app.int_pref(IntKey::Hue)
    );
  }

  #[test]
  fn dragging_reorders_the_sidebar_and_stops_on_release() {
    let mut app = app();
    send(&mut app, SettingsMessage::OrderPress(OrderList::Sidebar, 0));
    send(&mut app, SettingsMessage::OrderEnter(OrderList::Sidebar, 2));
    assert_eq!(
      app.data.sidebar_order[..3],
      ["favorites", "albums", "discover"]
    );
    send(&mut app, SettingsMessage::OrderRelease);
    let before = app.data.sidebar_order.clone();
    send(&mut app, SettingsMessage::OrderEnter(OrderList::Sidebar, 0));
    assert_eq!(app.data.sidebar_order, before);
  }

  #[test]
  fn resetting_the_sidebar_gives_the_order_of_riff() {
    let mut app = app();
    app.data.sidebar_order = vec!["queue".to_string()];
    send(&mut app, SettingsMessage::OrderReset(OrderList::Sidebar));
    assert_eq!(app.sidebar_order(), default_sidebar());
  }

  #[test]
  fn the_arrows_move_a_row_and_the_single_reset_restores_both_lists() {
    let mut app = app();
    send(
      &mut app,
      SettingsMessage::OrderMove(OrderList::Sidebar, 0, 1),
    );
    assert_eq!(app.sidebar_order()[..2], ["favorites", "discover"]);
    send(&mut app, SettingsMessage::OrderMove(OrderList::Home, 3, 2));
    assert_ne!(app.settings.home_order, DEFAULT_HOME_ORDER);
    send(&mut app, SettingsMessage::OrderResetAll);
    assert_eq!(app.sidebar_order(), default_sidebar());
    assert_eq!(app.settings.home_order, DEFAULT_HOME_ORDER);
  }

  #[test]
  fn an_arrow_on_the_edge_row_changes_nothing() {
    let mut app = app();
    let before = app.sidebar_order();
    let effects = send(
      &mut app,
      SettingsMessage::OrderMove(OrderList::Sidebar, 0, 0),
    );
    assert_eq!(app.sidebar_order(), before);
    assert!(effects.is_empty());
  }

  #[test]
  fn dragging_reorders_the_home_sections_and_saves() {
    let mut app = app();
    send(&mut app, SettingsMessage::OrderPress(OrderList::Home, 4));
    let effects = send(&mut app, SettingsMessage::OrderEnter(OrderList::Home, 0));
    assert_eq!(app.settings.home_order[0], "sp-artists-sec");
    assert!(saved(&effects));
    send(&mut app, SettingsMessage::OrderRelease);
    send(&mut app, SettingsMessage::OrderReset(OrderList::Home));
    assert_eq!(app.settings.home_order, DEFAULT_HOME_ORDER);
  }

  #[test]
  fn a_section_can_be_turned_off() {
    let mut app = app();
    assert_eq!(app.home_sections().len(), 5);
    send(
      &mut app,
      SettingsMessage::SetBool(BoolKey::HomeRecent, false),
    );
    assert!(!app.home_sections().contains(&"sp-quick-sec"));
    send(
      &mut app,
      SettingsMessage::SetBool(BoolKey::HomeArtists, false),
    );
    assert!(!app.home_sections().contains(&"sp-artists-sec"));
    send(&mut app, SettingsMessage::SetBool(BoolKey::HomeWave, false));
    assert!(!app.home_sections().contains(&"sp-made-sec"));
  }

  #[test]
  fn daily_mixes_need_the_sections_layout_and_my_wave() {
    let mut app = app();
    assert!(app.wants_daily_mixes());
    send(
      &mut app,
      SettingsMessage::SetText(TextKey::HomeLayout, "riff".to_string()),
    );
    assert!(!app.wants_daily_mixes());
    send(
      &mut app,
      SettingsMessage::SetText(TextKey::HomeLayout, "spotify".to_string()),
    );
    send(&mut app, SettingsMessage::SetBool(BoolKey::HomeWave, false));
    assert!(!app.wants_daily_mixes());
  }

  #[test]
  fn unblocking_removes_the_entry() {
    let mut app = app();
    app.data.blocked_artists = vec!["a".to_string(), "b".to_string()];
    send(&mut app, SettingsMessage::UnblockArtist(0));
    assert_eq!(app.data.blocked_artists, ["b"]);
    send(&mut app, SettingsMessage::UnblockArtist(9));
    assert_eq!(app.data.blocked_artists, ["b"]);
  }

  #[test]
  fn every_label_is_a_translation_key() {
    for entry in ENTRIES {
      assert!(UI_KEYS.contains(&entry.label), "{}", entry.label);
      assert!(
        entry.hint.is_empty() || UI_KEYS.contains(&entry.hint),
        "{}",
        entry.hint
      );
    }
    for category in Category::ALL {
      assert!(UI_KEYS.contains(&category.label()), "{}", category.label());
    }
  }

  #[test]
  fn discovery_mode_asks_for_nothing_with_the_recommendations_off() {
    let asks = |on: bool| {
      let mut app = app();
      app.settings.home_wave = on;
      send(&mut app, SettingsMessage::SetBool(BoolKey::Discovery, true))
        .iter()
        .any(|effect| {
          matches!(
            effect,
            Effect::CoreJson {
              path: "/api/vibe",
              ..
            }
          )
        })
    };
    assert!(asks(true));
    assert!(!asks(false));
  }
}
