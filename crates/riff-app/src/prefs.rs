//! Settings page: settings catalog, read, write and effects. The view is in `screens/settings.rs`.

use crate::app::{App, Effect, Message};
use crate::languages::LANGUAGES;
use crate::prefs_visual::{VisualBool, VisualChoice, VisualInt};
use crate::settings::{
  DEFAULT_HOME_ORDER, DEFAULT_UI_SCALE, DiscordStatus, ThemeMode, UI_SCALE_RANGE,
};
use crate::system::wallpaper::{OutputMode, TransitionAnchor, TransitionEasing};
use crate::theme::fonts::UiFont;
use crate::theme::{ActiveTheme, ThemeSource};
use crate::update::DEFAULT_SIDEBAR_ORDER;
use material_colors::color::Rgb;

const TONE_RANGE: (i32, i32) = (0, 100);
const CROSSFADE_RANGE: (i32, i32) = (0, 12);
/// Scale for which the native UI sizes were written: Riff default.
const REFERENCE_SCALE: f32 = 105.0;
/// Step of the UI scale, in percent: its slider, the keys and the wheel.
pub(crate) const UI_SCALE_STEP: i32 = 5;
/// Home section "For you": its songs, its radio and the button of the discovery mode.
pub(crate) const FOR_YOU: &str = "sp-made-sec";
pub(crate) const DAILY_MIXES: &str = "sp-songs-sec";
pub(crate) const TRENDING: &str = "sp-trend-sec";
/// The row of the moment.
pub(crate) const NOW_SECTION: &str = "sp-now-sec";
/// Sections of recommendations, the only ones that ask for something.
const WAVE_SECTIONS: [&str; 4] = [NOW_SECTION, FOR_YOU, DAILY_MIXES, TRENDING];

/// Categories of the settings page, in navigation order. Each setting lives in the category of the feature it controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
  General,
  Appearance,
  HomeLayout,
  Playback,
  Lyrics,
  Integrations,
  Storage,
  Advanced,
  Plugins,
  Account,
  About,
}

impl Category {
  pub const ALL: [Self; 11] = [
    Self::General,
    Self::Appearance,
    Self::HomeLayout,
    Self::Playback,
    Self::Lyrics,
    Self::Integrations,
    Self::Storage,
    Self::Advanced,
    Self::Plugins,
    Self::Account,
    Self::About,
  ];

  /// Value of `data-cat`, kept in `settings_cat`.
  #[must_use]
  pub const fn key(self) -> &'static str {
    match self {
      Self::General => "general",
      Self::Appearance => "appearance",
      Self::HomeLayout => "home-layout",
      Self::Playback => "playback",
      Self::Lyrics => "lyrics",
      Self::Integrations => "integrations",
      Self::Storage => "storage",
      Self::Advanced => "advanced",
      Self::Plugins => "plugins",
      Self::Account => "account",
      Self::About => "about",
    }
  }

  #[must_use]
  pub const fn label(self) -> &'static str {
    match self {
      Self::General => "General",
      Self::Appearance => "Appearance",
      Self::HomeLayout => "Home and sidebar",
      Self::Playback => "Playback",
      Self::Lyrics => "Lyrics",
      Self::Integrations => "Integrations",
      Self::Storage => "Storage",
      Self::Advanced => "Advanced",
      Self::Plugins => "Plugins",
      Self::Account => "Account",
      Self::About => "About",
    }
  }

  /// Page of a saved `settings_cat`: a merged page opens the one that absorbed it. Unknown value: the first page.
  #[must_use]
  pub fn parse(value: &str) -> Self {
    let value = match value {
      "tracks" => "playback",
      "home" => "home-layout",
      "theme" | "banners" | "custom-themes" => "appearance",
      other => other,
    };
    Self::ALL
      .into_iter()
      .find(|category| category.key() == value)
      .unwrap_or(Self::General)
  }
}

/// Two-state settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoolKey {
  ShowExplicit,
  PerfMode,
  ReduceMotion,
  Autoplay,
  Discovery,
  Normalize,
  TrayOnClose,
  MediaSession,
  DiscordRpc,
  DiscordPaused,
  ReleaseCheck,
  SearchSuggestions,
  WallpaperSync,
}

/// Numeric settings, with their bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntKey {
  UiScale,
  Brightness,
  Intensity,
  Crossfade,
}

impl IntKey {
  /// Slider bounds of Riff.
  #[must_use]
  pub const fn range(self) -> (i32, i32) {
    match self {
      Self::UiScale => (UI_SCALE_RANGE.0 as i32, UI_SCALE_RANGE.1 as i32),
      Self::Brightness | Self::Intensity => TONE_RANGE,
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
  AudioQuality,
  Nickname,
  JamRelay,
  JamRendezvous,
  DiscordStatus,
}

/// Page blocks that are not simple controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
  SidebarOrder,
  Blocked,
  NativeThemes,
  BackgroundMedia,
  Plugins,
  Version,
  /// The donation button.
  Support,
  AudioWindow,
  Tools,
  /// `Import`, unfolding to the services.
  Import,
  Lastfm,
  YoutubeSignIn,
  Folders,
  Cache,
  /// The music kept offline.
  Offline,
  Backups,
  Proxy,
  YtDlp,
  Diagnostics,
  AccountBackup,
  Shortcuts,
  /// `Jam servers`, unfolding to the two addresses.
  JamServers,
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
pub const YOUTUBE_HINT: &str = "Send your ratings to YouTube Music, read your liked songs, Song mixes and history. Off by default.";

/// Under `Import`: what the row unfolds to.
pub const IMPORT_HINT: &str =
  "Playlists from Spotify, YouTube, SoundCloud, Deezer, Apple Music and Yandex.";

/// Choice of `Lyrics translation` that sends nothing.
pub const TRANSLATION_OFF: &str = "off";

/// Shown under the interface language: what choosing a language sends, before the choice.
pub const LANGUAGE_HINT: &str = "Choosing a language other than English, French, Russian or Ukrainian sends interface texts to Google, or to DeepL if a key is set.";

/// Shown under the lyrics translation: what choosing a language sends, before the choice.
pub const LYRICS_TRANSLATION_HINT: &str = "Choosing a language sends lyrics to Google, or to DeepL if a key is set, and interface texts if the interface is not in English, French, Russian or Ukrainian.";

/// Interface languages shipped whole: showing them sends nothing.
fn needs_no_translation(lang: &str) -> bool {
  matches!(lang, "en" | "fr" | "ru" | "uk")
}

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
/// Values of the song quality, the only two the core tells apart.
const QUALITIES: &[(&str, &str)] = &[("low", "Data saver"), ("high", "Best quality")];
/// Values of `DiscordStatus::key`.
const DISCORD_STATUSES: &[(&str, &str)] = &[
  ("riff", "Riff"),
  ("artist", "Artist"),
  ("track", "Track"),
  ("track-artist", "Track - Artist"),
  ("lyrics", "Lyrics"),
];

/// The whole catalog, in page order.
pub const ENTRIES: &[Entry] = &[
  // General: language, size and font of the texts, then what the window does.
  entry(
    Category::General,
    "Interface language",
    LANGUAGE_HINT,
    Control::Languages(TextKey::UiLang),
  ),
  entry(
    Category::General,
    "UI scale",
    "Also with Ctrl and +, − or the mouse wheel. Ctrl + 0 goes back to the default size.",
    Control::Slider(IntKey::UiScale),
  ),
  entry(
    Category::General,
    "Interface font",
    "Restart Riff to apply",
    Control::Choice(TextKey::UiFont, UI_FONTS),
  ),
  entry(
    Category::General,
    "Minimize to tray on close",
    "Keep running in background when window is closed",
    Control::Toggle(BoolKey::TrayOnClose),
  ),
  entry(
    Category::General,
    "Performance mode",
    "Disables visualizers and blur effects, limits animations to 30 FPS",
    Control::Toggle(BoolKey::PerfMode),
  ),
  entry(
    Category::General,
    "Reduce motion",
    "Replace spring animations with simple fades",
    Control::Toggle(BoolKey::ReduceMotion),
  ),
  // Appearance, under the subtitles of [`subtitle`]: colors, images, the playback bar, then theme files.
  entry(
    Category::Appearance,
    "Theme mode",
    "",
    Control::Segmented(TextKey::ThemeMode, THEME_MODES),
  ),
  entry(
    Category::Appearance,
    "Sync Windows wallpaper",
    "Syncs the Windows desktop wallpaper with the album art of the song playing",
    Control::Toggle(BoolKey::WallpaperSync),
  ),
  entry(Category::Appearance, "Accent color", "", Control::Accent),
  entry(
    Category::Appearance,
    "Palette style",
    "",
    Control::Choice(TextKey::PaletteStyle, PALETTES),
  ),
  entry(
    Category::Appearance,
    "Intensity",
    "",
    Control::Slider(IntKey::Intensity),
  ),
  entry(
    Category::Appearance,
    "Brightness",
    "",
    Control::Slider(IntKey::Brightness),
  ),
  entry(
    Category::Appearance,
    "Background image",
    "",
    Control::Panel(Panel::BackgroundMedia),
  ),
  entry(
    Category::Appearance,
    "Background blur",
    "",
    Control::VisualSlider(VisualInt::BgBlur),
  ),
  entry(
    Category::Appearance,
    "Progress bar",
    "A plain line, or a wave that moves with the music",
    Control::VisualChoice(VisualChoice::BarProgress),
  ),
  entry(
    Category::Appearance,
    "Cover",
    "A still square, or a turning shape with a ring",
    Control::VisualChoice(VisualChoice::BarCover),
  ),
  entry(
    Category::Appearance,
    "Visualizer",
    "In the playback bar: small on the right, or wide behind it",
    Control::VisualChoice(VisualChoice::BarViz),
  ),
  entry(
    Category::Appearance,
    "Native themes",
    "",
    Control::Panel(Panel::NativeThemes),
  ),
  entry(
    Category::HomeLayout,
    "Customize sidebar & home layout",
    "Drag to reorder the sidebar and the home page, and show or hide its sections",
    Control::Panel(Panel::SidebarOrder),
  ),
  // Playback: what plays next, the sound, then what the lists show and skip.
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
    "Show explicit tag [E] on tracks",
    "Displays [E] badge next to tracks with explicit content",
    Control::Toggle(BoolKey::ShowExplicit),
  ),
  entry(
    Category::Playback,
    "Blocked artists & tracks",
    "Blocked items are hidden from recommendations and auto-skipped",
    Control::Panel(Panel::Blocked),
  ),
  // Lyrics: where they come from, how they highlight, the other windows, then translation.
  entry(
    Category::Lyrics,
    "Online lyrics lookup",
    "Fetch synced and plain lyrics from network providers",
    Control::VisualToggle(VisualBool::OnlineLyrics),
  ),
  entry(
    Category::Lyrics,
    "Lyrics animation",
    "How the active line moves",
    Control::VisualChoice(VisualChoice::LyricsEase),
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
    "Lyrics translation",
    LYRICS_TRANSLATION_HINT,
    Control::Languages(TextKey::TrLang),
  ),
  entry(
    Category::Integrations,
    "Discord RPC",
    "",
    Control::Toggle(BoolKey::DiscordRpc),
  ),
  entry(
    Category::Integrations,
    "Discord status",
    "",
    Control::Choice(TextKey::DiscordStatus, DISCORD_STATUSES),
  ),
  entry(
    Category::Integrations,
    "Show when paused",
    "",
    Control::Toggle(BoolKey::DiscordPaused),
  ),
  entry(
    Category::Integrations,
    "Last.fm Scrobbling",
    "",
    Control::Panel(Panel::Lastfm),
  ),
  entry(
    Category::Integrations,
    "Release notifications",
    "Looks for new releases of followed artists on MusicBrainz at launch, then every 6 hours. Sends the artist names and your IP address.",
    Control::Toggle(BoolKey::ReleaseCheck),
  ),
  entry(
    Category::Integrations,
    "YouTube suggestions",
    "Your typing in the search bar is sent to Google, without an account.",
    Control::Toggle(BoolKey::SearchSuggestions),
  ),
  entry(
    Category::Integrations,
    "YouTube Account",
    YOUTUBE_HINT,
    Control::Panel(Panel::YoutubeSignIn),
  ),
  entry(
    Category::Integrations,
    "Import",
    IMPORT_HINT,
    Control::Panel(Panel::Import),
  ),
  entry(
    Category::Storage,
    "Clear cache",
    "Temporary web and partial data",
    Control::Panel(Panel::Cache),
  ),
  entry(
    Category::Storage,
    "Offline music",
    "Playlists kept on this computer to play without a network",
    Control::Panel(Panel::Offline),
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
    "Backups",
    "Riff keeps a copy of your library every day",
    Control::Panel(Panel::Backups),
  ),
  entry(
    Category::Storage,
    "Playlists (JSON)",
    "Save all playlists to a JSON file, or restore them from one",
    Control::Panel(Panel::Backups),
  ),
  // Advanced: technical settings only.
  entry(
    Category::Advanced,
    "In-app proxy (YouTube / SoundCloud bypass)",
    "Everything Riff loads goes through it, except Jams and a few images. It replaces the proxy of your PC",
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
    "Jam servers",
    "Where jams connect: leave empty for the default relays and code server.",
    Control::Panel(Panel::JamServers),
  ),
  entry(Category::About, "Riff", "", Control::Panel(Panel::Version)),
  entry(
    Category::About,
    "Support Riff",
    "",
    Control::Panel(Panel::Support),
  ),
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
    "Save your profile, playlists, liked songs, history, and settings to a file",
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

/// Subtitle drawn above the row of `entry`, the first one of its group.
#[must_use]
pub fn subtitle(entry: &Entry) -> Option<&'static str> {
  match entry.label {
    "Theme mode" => Some("Theme"),
    "Background image" => Some("Images"),
    "Progress bar" => Some("Playback bar"),
    _ => None,
  }
}

/// Words that find an entry besides its label, in English and French: the names of the settings merged into it.
const KEYWORDS: &[(&str, &str)] = &[
  (
    "Support Riff",
    "donate donation ko-fi kofi · soutenir faire un don",
  ),
  (
    "UI scale",
    "text size zoom bigger smaller · texte taille zoom agrandir rapetisser",
  ),
  ("Interface font", "text letters · texte lettres"),
  ("Reduce motion", "animations · animations"),
  (
    "Minimize to tray on close",
    "background notification area · arrière-plan zone de notification",
  ),
  (
    "Progress bar",
    "playback bar playbar line wave wavy straight · barre de lecture ligne vague ondulée droite",
  ),
  (
    "Cover",
    "playback bar playbar shape ring animated artwork · barre de lecture pochette forme anneau animée",
  ),
  (
    "Visualizer",
    "bar visualizer position wave playbar · visualiseur barre de lecture position onde",
  ),
  (
    "Theme mode",
    "dark light auto immersive · sombre clair immersif",
  ),
  ("Accent color", "theme · couleur thème"),
  ("Background image", "media wallpaper · fond média"),
  (
    "Native themes",
    "custom themes json · thèmes personnalisés natifs",
  ),
  (
    "Customize sidebar & home layout",
    "albums tab my files home my wave recommendations jump back in favorite artists · onglet albums mes fichiers accueil recommandations reprendre artistes favoris",
  ),
  (
    "Audio settings",
    "equalizer sound preset output effects reverb slowed nightcore speed pitch sleep timer · égaliseur son préréglage sortie effets réverbération ralenti vitesse hauteur minuteur veille",
  ),
  ("Show explicit tag [E] on tracks", "tracks · morceaux"),
  ("Blocked artists & tracks", "tracks · morceaux bloqués"),
  ("Interface language", "translation · traduction"),
  (
    "Lyrics translation",
    "translate translation language · traduire traduction langue",
  ),
  (
    "Import",
    "spotify youtube link youtube music soundcloud deezer apple music yandex playlists · importer",
  ),
  ("Jam servers", "jam relay rendezvous url · relais serveurs"),
  (
    "Playlists (JSON)",
    "export import playlists backup restore · exporter importer sauvegarde",
  ),
];

/// Entries of a category.
pub fn in_category(category: Category) -> impl Iterator<Item = &'static Entry> {
  ENTRIES
    .iter()
    .filter(move |entry| entry.category == category)
}

/// Setting search: English or translated label, or a word of [`KEYWORDS`], case-insensitive. `translate` gives the
/// displayed label.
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
        || KEYWORDS
          .iter()
          .any(|(label, words)| *label == entry.label && words.contains(&query))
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
  /// Sub-panel toggled by "Configure" on the "Sync Windows wallpaper" row.
  pub wallpaper_sync_open: bool,
  /// Program that hides the Windows wallpaper, looked for when the sub-panel opens.
  pub wallpaper_cover: Option<String>,
  /// Sub-panel toggled by "Configure" on the "Theme mode" row when Immersive is selected.
  pub immersive_open: bool,
  pub order_drag: Option<(OrderList, usize)>,
  /// `translationEnabled` de `config.json`, lu au lancement.
  pub translation: bool,
  /// Row unfolded by its button (`Import`, `Jam servers`).
  pub unfolded: Option<Panel>,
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
  GlassButtons(bool),
  Reset,
}

/// Page messages.
#[derive(Debug, Clone)]
pub enum SettingsMessage {
  OpenCategory(Category),
  Search(String),
  SetBool(BoolKey, bool),
  /// Switch of a home section, by its id.
  HomeSection(String, bool),
  /// Slider move: applied without writing.
  SetInt(IntKey, i32),
  /// Slider release: write.
  CommitInt,
  /// Ctrl and `+`, `-` or the wheel: one step larger (1) or smaller (-1). Ctrl + 0: the default size (0).
  Zoom(i32),
  SetText(TextKey, String),
  AccentInput(String),
  /// `+` button of the accent swatches.
  AccentToggle,
  /// `Show` or `Hide` button of a row that unfolds.
  Unfold(Panel),
  /// `Configure` button of `Sync Windows wallpaper`.
  WallpaperSyncTogglePanel,
  WallpaperCover(Option<String>),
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

  /// Screen pixels of one point of the layout.
  #[must_use]
  pub fn pixel_scale(&self) -> f32 {
    self.window.scale.unwrap_or(1.0) * self.scale_factor()
  }

  /// Value of a two-state setting.
  #[must_use]
  pub fn bool_pref(&self, key: BoolKey) -> bool {
    let settings = &self.settings;
    match key {
      BoolKey::ShowExplicit => settings.show_explicit,
      BoolKey::PerfMode => settings.perf_mode,
      BoolKey::ReduceMotion => crate::motion::reduced(),
      BoolKey::Autoplay => self.data.autoplay,
      BoolKey::Discovery => self.data.discovery,
      BoolKey::Normalize => self.data.normalize,
      BoolKey::TrayOnClose => settings.tray_on_close,
      BoolKey::MediaSession => settings.media_session,
      BoolKey::DiscordRpc => settings.discord_rpc,
      BoolKey::DiscordPaused => settings.discord_paused,
      BoolKey::ReleaseCheck => settings.release_check,
      BoolKey::SearchSuggestions => settings.search_suggestions == Some(true),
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
      IntKey::Crossfade => self.data.crossfade as i32,
    }
  }

  /// Value of a text setting.
  #[must_use]
  pub fn text_pref(&self, key: TextKey) -> &str {
    match key {
      TextKey::UiLang => &self.settings.ui_lang,
      TextKey::UiFont => self.settings.ui_font.key(),
      // What is really sent: a switch left on without the consent reads as off.
      TextKey::TrLang if self.ui.prefs.translation && self.settings.visual.tr_enabled => {
        &self.settings.tr_lang
      }
      TextKey::TrLang => TRANSLATION_OFF,
      TextKey::ThemeMode => match self.settings.theme_mode {
        ThemeMode::Dark => "dark",
        ThemeMode::Light => "light",
        ThemeMode::Auto => "auto",
        ThemeMode::Immersive => "immersive",
      },
      TextKey::PaletteStyle => &self.settings.palette_style,
      TextKey::AudioQuality => &self.data.audio_quality,
      TextKey::Nickname => &self.settings.nickname,
      TextKey::JamRelay => &self.settings.jam_relay,
      TextKey::JamRendezvous => &self.settings.jam_rendezvous,
      TextKey::DiscordStatus => self.settings.discord_status.key(),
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
    self.set_theme(match (&self.theme.source, self.follows_cover()) {
      (ThemeSource::Cover(source), true) => ActiveTheme::from_cover(*source, &self.settings),
      _ => ActiveTheme::from_accent(&self.settings),
    });
  }

  pub(crate) fn save_settings(&self) -> Vec<Effect> {
    vec![Effect::SaveSettings(Box::new(self.settings.clone()))]
  }

  fn set_bool(&mut self, key: BoolKey, value: bool) -> Vec<Effect> {
    let settings = &mut self.settings;
    match key {
      BoolKey::TrayOnClose => settings.tray_on_close = value,
      BoolKey::MediaSession => settings.media_session = value,
      BoolKey::DiscordRpc => settings.discord_rpc = value,
      BoolKey::DiscordPaused => settings.discord_paused = value,
      BoolKey::ReleaseCheck => {
        settings.release_check = value;
        let mut effects = self.save_settings();
        if value {
          effects.extend(self.start_release_check());
        }
        return effects;
      }
      BoolKey::SearchSuggestions => {
        settings.search_suggestions = Some(value);
        // Ideas already received go with the refusal; no request until the next keystroke.
        self.ui.search.suggest_token += 1;
        self.ui.search.suggestions.clear();
        self.ui.search.ask = false;
      }
      BoolKey::WallpaperSync => settings.wallpaper_sync.enabled = value,
      BoolKey::ShowExplicit => settings.show_explicit = value,
      BoolKey::PerfMode => {
        settings.perf_mode = value;
        crate::motion::set_perf(value);
      }
      BoolKey::ReduceMotion => {
        settings.reduce_motion = Some(value);
        crate::motion::set_reduced(value);
      }
      BoolKey::Autoplay => {
        self.data.autoplay = value;
        return vec![self.data_changed()];
      }
      BoolKey::Discovery => {
        self.data.discovery = value;
        let effects = vec![self.data_changed()];
        if self.home_section_shown(FOR_YOU) {
          // A request made in the other mode would bring the wrong row.
          self.ui.home.songs_busy = false;
          self.ui.home.songs_token += 1;
          self.generate_song_mixes(true);
          self.ui.home.radio_wanted &= self.ui.home.songs_busy;
        }
        return effects;
      }
      BoolKey::Normalize => {
        self.data.normalize = value;
        return vec![self.data_changed(), Effect::TrackGain(self.track_gain_db())];
      }
    }
    self.save_settings()
  }

  fn set_int(&mut self, key: IntKey, value: i32) -> Vec<Effect> {
    let value = clamped(key, value);
    match key {
      IntKey::UiScale => return self.set_ui_scale(value as u32),
      IntKey::Brightness => {
        self.settings.theme_brightness = value as u8;
        self.refresh_theme();
      }
      IntKey::Intensity => {
        self.settings.theme_intensity = value as u8;
        self.refresh_theme();
      }
      IntKey::Crossfade => {
        self.data.crossfade = value as u32;
        self.player.crossfade = value as u32;
      }
    }
    Vec::new()
  }

  /// The window keeps its size on the screen: what changes is how much of the interface fits in it. iced tells
  /// nothing of it, so the layout learns its new size here.
  pub(crate) fn set_ui_scale(&mut self, percent: u32) -> Vec<Effect> {
    let before = self.scale_factor();
    self.settings.ui_scale = percent;
    let after = self.scale_factor();
    self.window.ui_scale = Some(after);
    if (before - after).abs() < f32::EPSILON {
      return Vec::new();
    }
    let mut effects = Vec::new();
    if let Some(size) = self.window.layout_size() {
      effects = self.update(Message::WindowResized(size * (before / after)));
    }
    if self.window.mini.is_none() {
      effects.push(Effect::SetMinSize(self.window.minimum()));
    }
    effects
  }

  fn set_text(&mut self, key: TextKey, value: String) -> Vec<Effect> {
    match key {
      TextKey::UiLang => return self.choose_language(value),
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
      TextKey::TrLang => return self.choose_translation(&value),
      TextKey::PaletteStyle => {
        self.settings.palette_style = value;
        self.refresh_theme();
      }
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
    }
    self.save_settings()
  }

  /// The consent of the core (`translationEnabled`) is only given by a choice made here, never by an update.
  fn set_consent(&mut self, value: bool) -> Vec<Effect> {
    self.ui.prefs.translation = value;
    self.lyrics.translation_enabled = value;
    vec![Effect::SetTranslation(value)]
  }

  /// A language not shipped whole is translated on the way: choosing it is the consent, for the interface only.
  fn choose_language(&mut self, lang: String) -> Vec<Effect> {
    let consent = self.ui.prefs.translation;
    let mut effects = Vec::new();
    // The consent write goes before the load: the core rereads it on each request.
    if !needs_no_translation(&lang) && !consent {
      // The lyrics stay off until their own language is chosen.
      self.settings.visual.tr_enabled = false;
      effects = self.set_consent(true);
    } else if needs_no_translation(&lang) && consent && !self.settings.visual.tr_enabled {
      effects = self.set_consent(false);
    }
    effects.extend(self.update(Message::SetLanguage(lang)));
    effects
  }

  /// [`TRANSLATION_OFF`], or the language of the translated lyrics, which is the consent to send them.
  fn choose_translation(&mut self, value: &str) -> Vec<Effect> {
    let consent = self.ui.prefs.translation;
    let mut effects = Vec::new();
    if value == TRANSLATION_OFF {
      self.settings.visual.tr_enabled = false;
      if self.lyrics.translate_on {
        self.stop_translation();
      }
      if consent && needs_no_translation(&self.settings.ui_lang) {
        effects = self.set_consent(false);
      }
      effects.extend(self.save_settings());
      return effects;
    }
    if !LANGUAGES.iter().any(|(code, _)| *code == value) {
      return effects;
    }
    value.clone_into(&mut self.settings.tr_lang);
    self.settings.visual.tr_enabled = true;
    if !consent {
      effects = self.set_consent(true);
      if !needs_no_translation(&self.settings.ui_lang) {
        effects.push(Effect::LoadLanguage(self.settings.ui_lang.clone()));
      }
    }
    effects.extend(self.save_settings());
    // An ongoing translation restarts in the new language.
    if self.lyrics.translate_on {
      effects.extend(self.request_translation());
    }
    effects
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
        effects.push(Effect::SettingsTop);
        if category == Category::Appearance {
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
        vec![Effect::SettingsTop]
      }
      SettingsMessage::SetBool(key, value) => self.set_bool(key, value),
      SettingsMessage::HomeSection(id, shown) => self.show_home_section(&id, shown),
      SettingsMessage::SetInt(key, value) => self.set_int(key, value),
      // The compact window has a fixed size: only its content would change.
      SettingsMessage::Zoom(_) if self.window.mini.is_some() => Vec::new(),
      SettingsMessage::Zoom(step) => {
        let current = self.settings.ui_scale as i32;
        let next = match step {
          0 => DEFAULT_UI_SCALE as i32,
          _ => current + step.signum() * UI_SCALE_STEP,
        };
        let mut effects = self.set_int(IntKey::UiScale, next);
        if self.settings.ui_scale as i32 != current {
          effects.extend(self.save_settings());
        }
        effects
      }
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
      SettingsMessage::Unfold(panel) => {
        self.ui.prefs.unfolded = (self.ui.prefs.unfolded != Some(panel)).then_some(panel);
        Vec::new()
      }
      SettingsMessage::AccentToggle => {
        self.ui.prefs.accent_open = !self.ui.prefs.accent_open;
        Vec::new()
      }
      SettingsMessage::WallpaperSyncTogglePanel => {
        self.ui.prefs.wallpaper_sync_open = !self.ui.prefs.wallpaper_sync_open;
        if self.ui.prefs.wallpaper_sync_open {
          vec![Effect::FindDesktopCover]
        } else {
          Vec::new()
        }
      }
      SettingsMessage::WallpaperCover(program) => {
        self.ui.prefs.wallpaper_cover = program;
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
          ImmersiveMessage::GlassButtons(on) => im.glass_buttons = on,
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
      .filter(|id| self.home_section_shown(id))
      .collect()
  }

  /// `riff_adv_my_wave` off hides the four sections of recommendations at once.
  #[must_use]
  pub fn home_section_shown(&self, id: &str) -> bool {
    let settings = &self.settings;
    match id {
      "sp-quick-sec" => settings.home_recent,
      "sp-artists-sec" => settings.home_artists,
      _ => settings.home_wave && !settings.home_hidden.iter().any(|hidden| hidden == id),
    }
  }

  /// A hidden section of recommendations asks for nothing; the last one hidden turns `home_wave` off.
  fn show_home_section(&mut self, id: &str, shown: bool) -> Vec<Effect> {
    match id {
      "sp-quick-sec" => self.settings.home_recent = shown,
      "sp-artists-sec" => self.settings.home_artists = shown,
      _ => {
        let hidden: Vec<String> = WAVE_SECTIONS
          .into_iter()
          .filter(|section| {
            if *section == id {
              !shown
            } else {
              !self.home_section_shown(section)
            }
          })
          .map(str::to_string)
          .collect();
        self.settings.home_wave = hidden.len() < WAVE_SECTIONS.len();
        self.settings.home_hidden = if self.settings.home_wave {
          hidden
        } else {
          Vec::new()
        };
      }
    }
    let mut effects = self.save_settings();
    if self.ui.home.started {
      effects.extend(self.home_loads());
    }
    effects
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
    _ => "Home",
  }
}

/// Displayed name of a home section.
#[must_use]
pub fn home_section_label(id: &str) -> &'static str {
  match id {
    "sp-now-sec" => "Right now",
    "sp-made-sec" => "For you",
    "sp-songs-sec" => "Daily Mixes",
    "sp-quick-sec" => "Jump back in",
    "sp-trend-sec" => "Trending now",
    _ => "Favorite artists",
  }
}

/// Default bar order, for tests and reset.
#[must_use]
pub const fn default_sidebar() -> [&'static str; 5] {
  DEFAULT_SIDEBAR_ORDER
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::i18n::{I18n, UI_KEYS};
  use crate::prefs_visual::VisualMessage;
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

  const ALL_BOOLS: [BoolKey; 13] = [
    BoolKey::TrayOnClose,
    BoolKey::MediaSession,
    BoolKey::DiscordRpc,
    BoolKey::DiscordPaused,
    BoolKey::ReleaseCheck,
    BoolKey::SearchSuggestions,
    BoolKey::WallpaperSync,
    BoolKey::ShowExplicit,
    BoolKey::PerfMode,
    BoolKey::ReduceMotion,
    BoolKey::Autoplay,
    BoolKey::Discovery,
    BoolKey::Normalize,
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
        effects
          .iter()
          .any(|effect| matches!(effect, Effect::SaveSettings(_) | Effect::ScheduleSave(_))),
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
  fn both_translation_choices_say_what_leaves_before_the_click() {
    for hint in [LANGUAGE_HINT, LYRICS_TRANSLATION_HINT] {
      assert!(hint.contains("Google") && hint.contains("DeepL"), "{hint}");
    }
    let hint_of = |label: &str| {
      ENTRIES
        .iter()
        .find(|entry| entry.label == label)
        .map(|entry| entry.hint)
    };
    assert_eq!(hint_of("Interface language"), Some(LANGUAGE_HINT));
    assert_eq!(hint_of("Lyrics translation"), Some(LYRICS_TRANSLATION_HINT));
  }

  #[test]
  fn the_lyrics_page_keeps_what_one_chooses() {
    assert_eq!(
      labels(Category::Lyrics),
      [
        "Online lyrics lookup",
        "Lyrics animation",
        "Mini lyrics window",
        "Mini lyrics always on top",
        "Karaoke word highlighting",
        "Lyrics translation",
      ]
    );
    for (query, label) in [
      ("translation language", "Lyrics translation"),
      ("traduction", "Lyrics translation"),
      ("traduction", "Interface language"),
    ] {
      assert!(found(query).contains(&label), "{query}: {:?}", found(query));
    }
  }

  #[test]
  fn switching_normalization_changes_the_gain_at_once() {
    let mut app = app();
    app.track_loudness = Some(-10.0);
    let off = send(
      &mut app,
      SettingsMessage::SetBool(BoolKey::Normalize, false),
    );
    assert!(off.contains(&Effect::TrackGain(0.0)), "{off:?}");
    let on = send(&mut app, SettingsMessage::SetBool(BoolKey::Normalize, true));
    assert!(on.contains(&Effect::TrackGain(-4.0)), "{on:?}");
  }

  #[test]
  fn the_scale_factor_is_one_at_the_default_of_riff() {
    let mut app = app();
    assert!((app.scale_factor() - 1.0).abs() < f32::EPSILON);
    send(&mut app, SettingsMessage::SetInt(IntKey::UiScale, 126));
    assert!((app.scale_factor() - 1.2).abs() < 1e-5);
  }

  #[test]
  fn ctrl_plus_minus_and_zero_change_the_size_of_the_interface() {
    let mut app = app();
    app.update(Message::WindowResized(iced::Size::new(1920.0, 1080.0)));
    let zoom = |app: &mut App, step| send(app, SettingsMessage::Zoom(step));
    assert!(saved(&zoom(&mut app, 1)));
    assert_eq!(app.settings.ui_scale, 110);
    let width = app.window.layout_size().expect("a size").width;
    assert!((width - 1920.0 * 105.0 / 110.0).abs() < 0.01, "{width}");
    zoom(&mut app, -1);
    assert!(saved(&zoom(&mut app, -1)));
    assert_eq!(app.settings.ui_scale, 100);
    assert!(saved(&zoom(&mut app, 0)));
    assert_eq!(app.settings.ui_scale, 105);
    assert!(zoom(&mut app, 0).is_empty(), "nothing to write");
    for _ in 0..30 {
      zoom(&mut app, 1);
    }
    assert_eq!(app.settings.ui_scale, 150);
    assert!(
      !saved(&zoom(&mut app, 1)),
      "the largest size stays as it is"
    );
    app.update(Message::ToggleMiniMode);
    assert!(zoom(&mut app, -1).is_empty(), "compact window");
    assert_eq!(app.settings.ui_scale, 150);
  }

  #[test]
  fn the_search_finds_the_donation_row() {
    for query in ["support", "donate", "ko-fi", "soutenir", "faire un don"] {
      assert!(found(query).contains(&"Support Riff"), "{query}");
    }
  }

  /// The first entry whose words contain `query`, in English.
  fn found(query: &str) -> Vec<&'static str> {
    matching(query, |label| label.to_string())
      .iter()
      .map(|entry| entry.label)
      .collect()
  }

  #[test]
  fn playback_absorbs_the_tracks_page() {
    assert_eq!(
      labels(Category::Playback),
      [
        "Song quality",
        "Autoplay similar tracks",
        "Crossfade",
        "Volume normalization",
        "Audio settings",
        "Show explicit tag [E] on tracks",
        "Blocked artists & tracks",
      ]
    );
    assert_eq!(Category::parse("tracks"), Category::Playback);
  }

  #[test]
  fn a_merged_setting_is_found_by_its_former_words() {
    for (query, label) in [
      ("albums tab", "Customize sidebar & home layout"),
      ("my files", "Customize sidebar & home layout"),
      ("tracks", "Blocked artists & tracks"),
      ("equalizer", "Audio settings"),
      ("préréglage", "Audio settings"),
    ] {
      assert!(found(query).contains(&label), "{query}: {:?}", found(query));
    }
  }

  #[test]
  fn every_search_word_belongs_to_an_entry() {
    for (label, _) in KEYWORDS {
      assert!(ENTRIES.iter().any(|entry| entry.label == *label), "{label}");
    }
  }

  #[test]
  fn integrations_keeps_one_import_row() {
    assert_eq!(
      labels(Category::Integrations),
      [
        "Discord RPC",
        "Discord status",
        "Show when paused",
        "Last.fm Scrobbling",
        "Release notifications",
        "YouTube suggestions",
        "YouTube Account",
        "Import",
      ]
    );
    for query in [
      "spotify",
      "youtube music",
      "soundcloud",
      "deezer",
      "apple",
      "yandex",
    ] {
      assert!(
        found(query).contains(&"Import"),
        "{query}: {:?}",
        found(query)
      );
    }
  }

  #[test]
  fn the_playlist_file_buttons_share_one_row() {
    for query in ["export", "import playlists", "exporter"] {
      assert!(
        found(query).contains(&"Playlists (JSON)"),
        "{query}: {:?}",
        found(query)
      );
    }
  }

  #[test]
  fn general_appearance_and_home_are_three_short_pages() {
    assert_eq!(
      labels(Category::General),
      [
        "Interface language",
        "UI scale",
        "Interface font",
        "Minimize to tray on close",
        "Performance mode",
        "Reduce motion",
      ]
    );
    assert_eq!(
      labels(Category::Appearance),
      [
        "Theme mode",
        "Sync Windows wallpaper",
        "Accent color",
        "Palette style",
        "Intensity",
        "Brightness",
        "Background image",
        "Background blur",
        "Progress bar",
        "Cover",
        "Visualizer",
        "Native themes",
      ]
    );
    assert_eq!(
      labels(Category::HomeLayout),
      ["Customize sidebar & home layout"]
    );
    // Pages of older versions, as saved in `settings_cat`.
    for (former, page) in [
      ("interface", Category::General),
      ("theme", Category::Appearance),
      ("banners", Category::Appearance),
      ("custom-themes", Category::Appearance),
      ("home", Category::HomeLayout),
    ] {
      assert_eq!(Category::parse(former), page, "{former}");
    }
    assert_eq!(Category::ALL.len(), 11);
    assert_eq!(ENTRIES.len(), 62);
  }

  #[test]
  fn everyday_words_find_their_setting() {
    for (query, label) in [
      ("texte", "UI scale"),
      ("text", "UI scale"),
      ("zoom", "UI scale"),
      ("veille", "Audio settings"),
      ("minuteur", "Audio settings"),
      ("timer", "Audio settings"),
      ("vitesse", "Audio settings"),
    ] {
      assert!(found(query).contains(&label), "{query}: {:?}", found(query));
    }
  }

  #[test]
  fn the_words_of_the_appearance_settings_lead_to_their_row() {
    for (query, label) in [
      ("bar visualizer position", "Visualizer"),
      ("barre", "Visualizer"),
      ("vague", "Progress bar"),
      ("pochette", "Cover"),
      ("home", "Customize sidebar & home layout"),
      ("accueil", "Customize sidebar & home layout"),
      ("my wave", "Customize sidebar & home layout"),
      ("immersive", "Theme mode"),
      ("wallpaper", "Sync Windows wallpaper"),
      ("background", "Background image"),
      ("custom themes", "Native themes"),
    ] {
      assert!(found(query).contains(&label), "{query}: {:?}", found(query));
    }
    for query in ["titlebar", "title bar", "mesh", "engine", "hue", "banner"] {
      assert_eq!(found(query), Vec::<&str>::new(), "{query}");
    }
  }

  #[test]
  fn the_visualizer_is_off_small_or_wide() {
    let mut app = app();
    let choose = |app: &mut App, value: &str| {
      send(
        app,
        SettingsMessage::Visual(VisualMessage::Choice(VisualChoice::BarViz, value.into())),
      )
    };
    assert_eq!(app.visual_choice(VisualChoice::BarViz), "off");
    for value in ["small", "wide", "off"] {
      assert!(saved(&choose(&mut app, value)));
      assert_eq!(app.visual_choice(VisualChoice::BarViz), value);
    }
  }

  #[test]
  fn each_home_section_has_its_own_switch() {
    let mut app = app();
    for id in DEFAULT_HOME_ORDER {
      assert!(saved(&show(&mut app, id, false)));
      let left: Vec<&str> = DEFAULT_HOME_ORDER
        .into_iter()
        .filter(|other| *other != id)
        .collect();
      assert_eq!(app.home_sections(), left, "{id}");
      show(&mut app, id, true);
      assert_eq!(app.home_sections(), DEFAULT_HOME_ORDER, "{id}");
    }
  }

  #[test]
  fn my_wave_goes_off_with_its_last_section_and_comes_back_with_one() {
    let mut app = app();
    show(&mut app, FOR_YOU, false);
    show(&mut app, TRENDING, false);
    assert!(app.settings.home_wave);
    assert_eq!(app.settings.home_hidden, [FOR_YOU, TRENDING]);
    show(&mut app, NOW_SECTION, false);
    show(&mut app, DAILY_MIXES, false);
    assert!(!app.settings.home_wave && app.settings.home_hidden.is_empty());
    // A profile with `My Wave` off, from Riff or from an older version, starts here.
    show(&mut app, TRENDING, true);
    assert!(app.settings.home_wave);
    assert_eq!(
      app.home_sections(),
      ["sp-quick-sec", TRENDING, "sp-artists-sec"]
    );
  }

  #[test]
  fn a_hidden_section_asks_for_nothing() {
    let asked = |hidden: &str| {
      let mut app = app();
      app.ui.explore.system_region = Some(Some("FR".to_string()));
      app.data.favorites = (0..12)
        .map(|n| crate::user_data::Track {
          id: Some(format!("abcdefghi{n:02}")),
          title: Some(format!("t{n}")),
          artist: Some(format!("a{n}")),
          ..crate::user_data::Track::default()
        })
        .collect();
      // Else the mixes wait for its answer.
      show(&mut app, NOW_SECTION, false);
      show(&mut app, hidden, false);
      let effects = format!("{:?}", app.start_home());
      (
        app.ui.home.songs_busy,
        effects.contains("/api/ytm/charts"),
        app.taste_waits(crate::taste::MIXES),
      )
    };
    assert_eq!(asked("sp-quick-sec"), (true, true, true));
    assert_eq!(asked(FOR_YOU), (false, true, true));
    assert_eq!(asked(TRENDING), (true, false, true));
    assert_eq!(asked(DAILY_MIXES), (true, true, false));
  }

  #[test]
  fn another_page_and_a_search_start_at_the_top() {
    let mut app = app();
    let opened = send(&mut app, SettingsMessage::OpenCategory(Category::Playback));
    assert!(opened.contains(&Effect::SettingsTop));
    let searched = send(&mut app, SettingsMessage::Search("cross".to_string()));
    assert_eq!(searched, [Effect::SettingsTop]);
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
  fn sync_windows_wallpaper_sits_right_below_theme_mode() {
    let labels: Vec<&str> = in_category(Category::Appearance)
      .map(|entry| entry.label)
      .collect();
    let mode_idx = labels.iter().position(|l| *l == "Theme mode").unwrap();
    assert_eq!(labels[mode_idx + 1], "Sync Windows wallpaper");
  }

  #[test]
  fn wallpaper_sync_panel_toggles_and_options_update_and_reset() {
    let mut app = app();
    assert!(!app.ui.prefs.wallpaper_sync_open);
    let opened = send(&mut app, SettingsMessage::WallpaperSyncTogglePanel);
    assert!(app.ui.prefs.wallpaper_sync_open);
    assert!(matches!(opened[..], [Effect::FindDesktopCover]));
    send(
      &mut app,
      SettingsMessage::WallpaperCover(Some("wallpaper64".to_string())),
    );
    assert_eq!(app.ui.prefs.wallpaper_cover.as_deref(), Some("wallpaper64"));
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
      glass_buttons: false,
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

    assert!(app.glass_buttons(), "on by default");
    app.settings.theme_mode = ThemeMode::Dark;
    assert!(!app.glass_buttons(), "an option of the immersive mode only");
    app.settings.theme_mode = ThemeMode::Immersive;
    let effects = send(
      &mut app,
      SettingsMessage::Immersive(ImmersiveMessage::GlassButtons(false)),
    );
    assert!(saved(&effects) && !app.glass_buttons());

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
  fn a_row_unfolds_and_folds_again() {
    let mut app = app();
    assert_eq!(app.ui.prefs.unfolded, None);
    send(&mut app, SettingsMessage::Unfold(Panel::Import));
    assert_eq!(app.ui.prefs.unfolded, Some(Panel::Import));
    send(&mut app, SettingsMessage::Unfold(Panel::Import));
    assert_eq!(app.ui.prefs.unfolded, None);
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
    let mut app = app();
    for (key, _) in DISCORD_STATUSES {
      let effects = send(
        &mut app,
        SettingsMessage::SetText(TextKey::DiscordStatus, (*key).to_string()),
      );
      assert!(saved(&effects));
      assert_eq!(app.text_pref(TextKey::DiscordStatus), *key);
    }
  }

  fn show(app: &mut App, id: &str, shown: bool) -> Vec<Effect> {
    send(app, SettingsMessage::HomeSection(id.to_string(), shown))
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
  fn the_motion_rows_sit_together_in_general() {
    assert_followed_by(Category::General, "Performance mode", "Reduce motion");
  }

  #[test]
  fn each_setting_lives_in_the_category_of_its_feature() {
    let playback = labels(Category::Playback);
    for label in ["Song quality", "Autoplay similar tracks", "Crossfade"] {
      assert!(playback.contains(&label), "{label}");
    }
    let lyrics = labels(Category::Lyrics);
    for label in [
      "Online lyrics lookup",
      "Karaoke word highlighting",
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
        "Jam servers",
      ]
    );
    for query in ["relay", "rendezvous", "relais"] {
      assert_eq!(found(query), ["Jam servers"], "{query}");
    }
  }

  #[test]
  fn a_category_has_at_least_three_settings_or_is_a_fixed_page() {
    for category in [Category::Playback, Category::Lyrics] {
      assert!(labels(category).len() >= 3, "{category:?}");
    }
  }

  #[test]
  fn the_interface_font_is_chosen_from_interface_and_waits_for_a_restart() {
    let entry = in_category(Category::General)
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
    assert_eq!(Category::parse("rose"), Category::General);
    assert_eq!(Category::parse("plugins"), Category::Plugins);
  }

  #[test]
  fn opening_a_category_is_remembered() {
    let mut app = app();
    let effects = send(&mut app, SettingsMessage::OpenCategory(Category::Playback));
    assert_eq!(app.settings.settings_cat, "playback");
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
  fn dragging_reorders_the_sidebar_and_stops_on_release() {
    let mut app = app();
    send(&mut app, SettingsMessage::OrderPress(OrderList::Sidebar, 0));
    send(&mut app, SettingsMessage::OrderEnter(OrderList::Sidebar, 2));
    assert_eq!(
      app.data.sidebar_order[..3],
      ["history", "local", "discover"]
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
    assert_eq!(app.sidebar_order()[..2], ["history", "discover"]);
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
    send(&mut app, SettingsMessage::OrderPress(OrderList::Home, 5));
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
    assert_eq!(app.home_sections().len(), 6);
    show(&mut app, "sp-quick-sec", false);
    assert!(!app.settings.home_recent);
    show(&mut app, "sp-artists-sec", false);
    assert!(!app.settings.home_artists);
    app.settings.home_wave = false;
    assert!(app.home_sections().is_empty());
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
      app.data.favorites = vec![crate::user_data::Track {
        id: Some("abcdefghijk".to_string()),
        title: Some("T".to_string()),
        artist: Some("A".to_string()),
        ..crate::user_data::Track::default()
      }];
      app.settings.home_wave = on;
      send(&mut app, SettingsMessage::SetBool(BoolKey::Discovery, true));
      app.ui.home.songs_busy
    };
    assert!(asks(true));
    assert!(!asks(false));
  }
}
