//! Native app settings, import from `storage.json`, and read-only access to that file.

use crate::audio_prefs::SoundPrefs;
use crate::import_report;
use crate::screens::Screen;
use crate::theme::fonts::UiFont;
use crate::ui::SidePanel;
use crate::user_data::UserData;
use crate::visuals::settings::VisualSettings;
use material_colors::color::Rgb;
use riff_core::persist::{CURRENT_VERSION, Loaded, Store, lenient};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

const FILE_NAME: &str = "native-settings.json";
const DEFAULT_LANG: &str = "en";
/// Accent of a fresh Riff: the migration `riff_defaults_v44_hue246` sets it, like
/// the initial value of `state.themeAccent`.
const DEFAULT_ACCENT: &str = "#5247D1";
/// Brightness of a fresh Riff.
const DEFAULT_BRIGHTNESS: u8 = 20;
/// Intensity of a fresh Riff.
const DEFAULT_INTENSITY: u8 = 85;
const DEFAULT_PALETTE_STYLE: &str = "classic";
/// Bornes de `settings-slider-scale`.
pub const UI_SCALE_RANGE: (u32, u32) = (80, 150);
/// Value of `settings-slider-scale` in Riff.
pub const DEFAULT_UI_SCALE: u32 = 105;
const DEFAULT_NICKNAME: &str = "User";
const DEFAULT_CATEGORY: &str = "general";
const DEFAULT_DOWNLOAD_FORMAT: &str = "mp3";
/// Home sections, in the order of `DEFAULT_HOME_ORDER`.
pub const DEFAULT_HOME_ORDER: [&str; 6] = [
  "sp-now-sec",
  "sp-made-sec",
  "sp-songs-sec",
  "sp-quick-sec",
  "sp-trend-sec",
  "sp-artists-sec",
];

/// Theme mode. `Auto` (`Auto (album)` in Riff) follows the cover of the current track, on a dark base.
/// `Immersive` extends this to a full-frame ambient wallpaper-style background and translucent panels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
  #[default]
  Dark,
  Light,
  Auto,
  Immersive,
}

/// Immersive background mode settings (`native-settings.json`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ImmersiveConfig {
  /// Background brightness percentage (`20..=100`, default `55`).
  pub brightness: u8,
  /// Blur radius (`30..=200` at 1920 px reference width, default `100`).
  pub blur: u16,
  /// Blend ratio with the darkened cover dominant color (`0..=100`, default `50`).
  pub color_mix: u8,
  /// Opacity of translucent UI panels (`0..=90`, default `55`).
  pub panel_opacity: u8,
  /// Secondary buttons let the backdrop through (default `true`).
  pub glass_buttons: bool,
}

impl Default for ImmersiveConfig {
  fn default() -> Self {
    Self {
      brightness: 55,
      blur: 100,
      color_mix: 50,
      panel_opacity: 55,
      glass_buttons: true,
    }
  }
}

impl ImmersiveConfig {
  /// Resets the visual settings of the immersive mode to their defaults.
  pub fn reset(&mut self) {
    *self = Self::default();
  }
}

/// Origin of the settings at first launch: `Fresh` forbids any completion from `storage.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImportSource {
  Fresh,
  #[default]
  #[serde(other)]
  Riff,
}

impl ImportSource {
  fn is_default(&self) -> bool {
    *self == Self::Riff
  }
}

/// Discord status row (`Discord status`). Intended difference from Riff (requested by Hugo), which only has
/// the `Show artist in Discord status` toggle: `Riff` and `Artist` are its two positions.
/// The default is last: `serde(other)` requires it, an unknown value yields it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiscordStatus {
  /// `Listening to Riff`.
  Riff,
  Track,
  /// Track and artist.
  TrackArtist,
  /// The line being sung, the artist without one.
  Lyrics,
  #[default]
  #[serde(other)]
  Artist,
}

impl DiscordStatus {
  pub const ALL: [Self; 5] = [
    Self::Riff,
    Self::Artist,
    Self::Track,
    Self::TrackArtist,
    Self::Lyrics,
  ];

  /// Value stored and sent to `riff_core::discord`.
  #[must_use]
  pub const fn key(self) -> &'static str {
    match self {
      Self::Riff => "riff",
      Self::Artist => "artist",
      Self::Track => "track",
      Self::TrackArtist => "track-artist",
      Self::Lyrics => "lyrics",
    }
  }

  #[must_use]
  pub fn parse(value: &str) -> Option<Self> {
    Self::ALL.into_iter().find(|status| status.key() == value)
  }
}

/// Settings of `native-settings.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NativeSettings {
  /// Format version of the file; always written as the current one.
  pub version: u64,
  pub ui_lang: String,
  pub tr_lang: String,
  pub theme_mode: ThemeMode,
  pub theme_accent: String,
  pub theme_brightness: u8,
  pub theme_intensity: u8,
  pub palette_style: String,
  /// ID of the chosen file theme.
  pub native_theme: Option<String>,
  /// Last screen shown.
  pub screen: Screen,
  /// Country of the charts, the one of the system when absent.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub explore_country: Option<String>,
  /// UI scale in percent, over [`UI_SCALE_RANGE`].
  pub ui_scale: u32,
  pub show_explicit: bool,
  pub home_order: Vec<String>,
  /// Interface font, applied at the next launch (`theme::fonts::apply`). Not a Riff setting: no `riff_*` key.
  pub ui_font: UiFont,
  pub home_wave: bool,
  /// Sections of recommendations hidden one by one, `home_wave` on. Not a Riff setting: no `riff_*` key.
  pub home_hidden: Vec<String>,
  pub home_recent: bool,
  pub home_artists: bool,
  pub nickname: String,
  /// Name shown in a jam; empty: default name.
  pub jam_name: String,
  /// Jam relay chosen by the user; empty: default relay.
  pub jam_relay: String,
  /// Pkarr relay for short-code rendezvous; empty: the n0 one.
  pub jam_rendezvous: String,
  pub avatar: Option<String>,
  /// View of the right column, kept from one launch to the next.
  pub side_panel: SidePanel,
  /// Open category of the settings page.
  pub settings_cat: String,
  /// Advanced section expanded (`riff_adv_open`, absent = collapsed).
  pub adv_open: bool,
  /// Download window format.
  pub download_format: String,
  pub proxy_list: Vec<String>,
  pub proxy_enabled: bool,
  pub proxy_active: Option<String>,
  pub spotify_client_id: String,
  pub spotify_promo_dismissed: bool,
  /// The card that asks a new listener for artists was closed for good. Not a Riff setting: no `riff_*` key.
  pub starter_dismissed: bool,
  pub lastfm_enabled: bool,
  pub lastfm_user: String,
  /// Closing the window keeps it in the notification area (`riff_tray_on_close`, true except on Linux).
  pub tray_on_close: bool,
  /// Main window on top, toggled from the notification area menu (`riff_main_always_on_top`, false by default).
  pub main_always_on_top: bool,
  /// System media session: media keys and overlay.
  pub media_session: bool,
  /// Discord presence (`devsize_discord_rpc`).
  pub discord_rpc: bool,
  /// Discord status row (`riff_rs_discord_status`; absent: from `riff_discord_artist_status`).
  pub discord_status: DiscordStatus,
  /// Activity kept while paused (`riff_rs_discord_paused`); disabled: cleared, as in Riff.
  pub discord_paused: bool,
  /// Reduce motion (`riff_adv_reduce_motion`). Absent: the system preference, reread at each launch
  /// (`systemPrefersReducedMotion`), comme un Riff vierge.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub reduce_motion: Option<bool>,
  /// Performance mode (`riff_perf_mode`): absent or other than `1` = disabled.
  pub perf_mode: bool,
  /// Looks for new releases of followed artists on MusicBrainz, at launch then every 6 h. Off by default.
  pub release_check: bool,
  /// The typed text of the search bar may be sent to YouTube for ideas. `None` until the question is answered.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub search_suggestions: Option<bool>,
  /// A YouTube Music account is connected: ratings are sent on click, likes and `Song mixes` read on demand. Off by
  /// default, on only after the risk was accepted.
  pub ytm_account: bool,
  /// The account page is also opened once a day without a click, to read the home page and the history. Off unless
  /// the warning that says so was accepted.
  pub ytm_daily: bool,
  /// Sync of the Windows wallpaper with the cover of the current track.
  pub wallpaper_sync: crate::system::wallpaper::WallpaperSyncConfig,
  /// Full-frame ambient background and translucent panels for immersive mode.
  pub immersive: ImmersiveConfig,
  /// "Sound" view of the right column.
  pub sound: SoundPrefs,
  /// Lyrics, visualizers and backgrounds.
  pub visual: Box<VisualSettings>,
  /// Riff keys with no native equivalent, kept as is and rewritten by the account export.
  /// Jamais de secret ni de cache (voir `import_report`).
  #[serde(skip_serializing_if = "Map::is_empty")]
  pub legacy: Map<String, Value>,
  /// `Fresh` after `Start fresh`: `load_or_import` no longer completes anything from `storage.json`.
  #[serde(skip_serializing_if = "ImportSource::is_default")]
  pub import_source: ImportSource,
  /// Keys written by another version: kept as is on write.
  #[serde(flatten)]
  pub extra: Map<String, Value>,
}

impl Default for NativeSettings {
  fn default() -> Self {
    Self {
      ui_lang: DEFAULT_LANG.to_string(),
      tr_lang: DEFAULT_LANG.to_string(),
      theme_mode: ThemeMode::default(),
      theme_accent: DEFAULT_ACCENT.to_string(),
      theme_brightness: DEFAULT_BRIGHTNESS,
      theme_intensity: DEFAULT_INTENSITY,
      palette_style: DEFAULT_PALETTE_STYLE.to_string(),
      native_theme: None,
      screen: Screen::default(),
      explore_country: None,
      ui_scale: DEFAULT_UI_SCALE,
      show_explicit: true,
      home_order: DEFAULT_HOME_ORDER.iter().map(ToString::to_string).collect(),
      ui_font: UiFont::default(),
      home_wave: true,
      home_hidden: Vec::new(),
      home_recent: true,
      home_artists: true,
      nickname: DEFAULT_NICKNAME.to_string(),
      jam_name: String::new(),
      jam_relay: String::new(),
      jam_rendezvous: String::new(),
      avatar: None,
      side_panel: SidePanel::Lyrics,
      settings_cat: DEFAULT_CATEGORY.to_string(),
      adv_open: false,
      download_format: DEFAULT_DOWNLOAD_FORMAT.to_string(),
      proxy_list: Vec::new(),
      proxy_enabled: false,
      proxy_active: None,
      spotify_client_id: String::new(),
      spotify_promo_dismissed: false,
      starter_dismissed: false,
      lastfm_enabled: true,
      lastfm_user: String::new(),
      tray_on_close: !cfg!(target_os = "linux"),
      main_always_on_top: false,
      media_session: true,
      discord_rpc: true,
      discord_status: DiscordStatus::default(),
      discord_paused: false,
      release_check: false,
      search_suggestions: None,
      ytm_account: false,
      ytm_daily: false,
      reduce_motion: None,
      perf_mode: false,
      wallpaper_sync: crate::system::wallpaper::WallpaperSyncConfig::default(),
      immersive: ImmersiveConfig::default(),
      sound: SoundPrefs::default(),
      visual: Box::default(),
      legacy: Map::new(),
      import_source: ImportSource::default(),
      extra: Map::new(),
      version: CURRENT_VERSION,
    }
  }
}

impl NativeSettings {
  /// `Start fresh` defaults: nothing is taken from `storage.json`, this choice is recorded.
  #[must_use]
  pub fn fresh() -> Self {
    Self {
      import_source: ImportSource::Fresh,
      ..Self::default()
    }
  }

  /// Address of the proxy typed in Riff, when it is switched on.
  #[must_use]
  pub fn proxy_wanted(&self) -> Option<&str> {
    self
      .proxy_active
      .as_deref()
      .filter(|address| self.proxy_enabled && !address.trim().is_empty())
  }

  /// Takes over Riff's settings: only known keys, an invalid value keeps the default.
  #[must_use]
  pub fn imported_from(storage: &LegacyStorage) -> Self {
    let defaults = Self::default();
    let text = |key: &str, default: String| storage.text(key).map_or(default, str::to_string);
    let percent = |key: &str, default: u8| {
      storage
        .text(key)
        .and_then(|v| v.trim().parse::<u8>().ok())
        .filter(|v| *v <= 100)
        .unwrap_or(default)
    };
    let mut settings = Self {
      ui_lang: text("riff_ui_lang", defaults.ui_lang),
      tr_lang: text("riff_tr_lang", defaults.tr_lang),
      theme_mode: match storage.text("riff_theme_mode") {
        Some("light") => ThemeMode::Light,
        Some("auto") => ThemeMode::Auto,
        Some("immersive") => ThemeMode::Immersive,
        _ => ThemeMode::Dark,
      },
      theme_accent: storage
        .text("riff_theme_accent")
        .filter(|v| v.parse::<Rgb>().is_ok())
        .map_or(defaults.theme_accent, str::to_string),
      theme_brightness: percent("riff_theme_brightness", defaults.theme_brightness),
      theme_intensity: percent("riff_theme_intensity", defaults.theme_intensity),
      palette_style: text("riff_palette_style", defaults.palette_style),
      native_theme: None,
      screen: Screen::default(),
      explore_country: None,
      ui_scale: storage
        .text("devsize_ui_scale")
        .and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|v| (UI_SCALE_RANGE.0..=UI_SCALE_RANGE.1).contains(v))
        .unwrap_or(defaults.ui_scale),
      show_explicit: storage.text("riff_show_explicit") != Some("0"),
      home_order: home_order_from(storage.text("riff_home_order")),
      ui_font: defaults.ui_font,
      home_wave: storage.text("riff_adv_my_wave") != Some("false"),
      home_hidden: Vec::new(),
      home_recent: storage.text("riff_adv_jump_back") != Some("false"),
      home_artists: storage.text("riff_adv_fav_artists") != Some("false"),
      nickname: storage
        .text("riff_user_nickname")
        .filter(|v| !v.trim().is_empty())
        .map_or(defaults.nickname, str::to_string),
      jam_name: defaults.jam_name,
      jam_relay: defaults.jam_relay,
      jam_rendezvous: defaults.jam_rendezvous,
      avatar: storage.text("riff_user_avatar").map(str::to_string),
      side_panel: defaults.side_panel,
      settings_cat: text("riff_settings_cat", defaults.settings_cat),
      adv_open: storage.text("riff_adv_open") == Some("true"),
      download_format: text("riff_download_format", defaults.download_format),
      proxy_list: storage
        .text("riff_proxy_list")
        .and_then(|raw| serde_json::from_str::<Vec<Value>>(raw).ok())
        .map_or_else(Vec::new, |items| {
          items
            .iter()
            .filter_map(|item| {
              item
                .as_str()
                .or_else(|| item.get("url").and_then(Value::as_str))
            })
            .map(str::to_string)
            .collect()
        }),
      proxy_enabled: storage.text("riff_proxy_enabled") == Some("true"),
      proxy_active: storage.text("riff_proxy_active_id").map(str::to_string),
      spotify_client_id: text("riff_spotify_client_id", defaults.spotify_client_id),
      spotify_promo_dismissed: storage.text("riff_spotify_promo_dismissed") == Some("1"),
      starter_dismissed: false,
      lastfm_enabled: storage.text("riff_lastfm_enabled") != Some("false"),
      lastfm_user: text("riff_lastfm_user", defaults.lastfm_user),
      tray_on_close: storage
        .text("riff_tray_on_close")
        .map_or(defaults.tray_on_close, |value| value == "true"),
      main_always_on_top: storage.text("riff_main_always_on_top") == Some("true"),
      media_session: storage
        .text("riff_win_global_media_keys")
        .map_or(defaults.media_session, |value| value == "true"),
      discord_rpc: storage.text("devsize_discord_rpc") != Some("false"),
      discord_status: discord_status_from(storage),
      discord_paused: storage.text("riff_rs_discord_paused") == Some("true"),
      release_check: defaults.release_check,
      search_suggestions: defaults.search_suggestions,
      ytm_account: defaults.ytm_account,
      ytm_daily: defaults.ytm_daily,
      reduce_motion: storage
        .text("riff_adv_reduce_motion")
        .map(|value| value == "true"),
      perf_mode: storage.text("riff_perf_mode") == Some("1"),
      wallpaper_sync: defaults.wallpaper_sync,
      immersive: defaults.immersive,
      sound: SoundPrefs::imported_from(storage),
      visual: Box::new(VisualSettings::imported_from(storage)),
      legacy: Map::new(),
      import_source: ImportSource::Riff,
      extra: Map::new(),
      version: CURRENT_VERSION,
    };
    // Data keys are read here so they do not pass as keys without an equivalent.
    let _ = UserData::imported_from(storage, 0);
    settings.legacy = import_report::legacy_entries(storage);
    settings
  }

  /// Reads the settings file (a leading UTF-8 BOM is ignored). Missing or invalid: import from `storage`, then write the file.
  /// Unreadable (lock, offline sync): imported in memory only, the file is never written this session.
  /// A field missing from the file, added by a recent version, also comes from `storage`.
  /// An invalid key is dropped alone; a copy of the file is kept before it can be rewritten.
  #[must_use]
  pub fn load_or_import(settings_path: &Path, storage: &LegacyStorage) -> Self {
    let imported = Self::imported_from(storage);
    let ms = riff_core::util::now_millis();
    match Store::for_path(settings_path).load_object(ms) {
      Loaded::Ok(mut saved) => {
        let file_version = saved.get("version").and_then(Value::as_u64);
        migrate_discord_status(&mut saved);
        // `Start fresh`: no missing field is completed from `storage.json`.
        let fresh_base;
        let base = if saved.get("importSource") == Some(&Value::String("fresh".to_string())) {
          fresh_base = Self::imported_from(&LegacyStorage::default());
          &fresh_base
        } else {
          &imported
        };
        let mut merged = match serde_json::to_value(base) {
          Ok(Value::Object(merged)) => merged,
          _ => Map::new(),
        };
        // A file without a `visual` section (previous version) takes Riff's, added by `imported`.
        merged.extend(saved);
        let (mut settings, dropped): (Self, Vec<String>) = lenient(merged);
        if !dropped.is_empty() {
          tracing::warn!(keys = ?dropped, "native-settings.json: invalid keys dropped");
          crate::user_data::keep_copy_or_lock(settings_path, ms);
        }
        if crate::migrate::is_before_identity(file_version)
          && crate::migrate::track_art_v2(&mut settings.visual.track_art)
        {
          crate::user_data::keep_version_backup(settings_path, file_version.unwrap_or(1));
        }
        if let Some(version) = file_version.filter(|v| *v > CURRENT_VERSION) {
          crate::user_data::keep_version_backup(settings_path, version);
        }
        settings.bound();
        return settings;
      }
      Loaded::Locked => return imported,
      Loaded::Missing | Loaded::SetAside(_) => {}
    }
    if let Err(err) = imported.save(settings_path) {
      tracing::warn!(error = %err, "writing native-settings.json");
    }
    imported
  }

  /// A file of a backup: missing fields take the defaults, invalid ones are dropped.
  pub(crate) fn from_backup(mut saved: Map<String, Value>) -> Self {
    let file_version = saved.get("version").and_then(Value::as_u64);
    migrate_discord_status(&mut saved);
    let mut merged = match serde_json::to_value(Self::imported_from(&LegacyStorage::default())) {
      Ok(Value::Object(merged)) => merged,
      _ => Map::new(),
    };
    merged.extend(saved);
    let (mut settings, _): (Self, _) = lenient(merged);
    if crate::migrate::is_before_identity(file_version) {
      crate::migrate::track_art_v2(&mut settings.visual.track_art);
    }
    settings.bound();
    settings
  }

  /// Current version and values within their limits.
  fn bound(&mut self) {
    self.version = CURRENT_VERSION;
    self.home_order = completed_home_order(std::mem::take(&mut self.home_order));
    if !(UI_SCALE_RANGE.0..=UI_SCALE_RANGE.1).contains(&self.ui_scale) {
      self.ui_scale = DEFAULT_UI_SCALE;
    }
    self.visual.bound();
    self.sound.bound();
  }

  /// Riff keys, for the account export.
  #[must_use]
  pub fn to_legacy_entries(&self) -> Map<String, Value> {
    let mut out = Map::new();
    let mut put = |key: &str, value: String| {
      out.insert(key.to_string(), Value::String(value));
    };
    let bit = |value: bool| {
      if value {
        "1".to_string()
      } else {
        "0".to_string()
      }
    };
    let word = |value: bool| value.to_string();
    put("riff_ui_lang", self.ui_lang.clone());
    put("riff_tr_lang", self.tr_lang.clone());
    put(
      "riff_theme_mode",
      match self.theme_mode {
        ThemeMode::Dark => "dark",
        ThemeMode::Light => "light",
        ThemeMode::Auto => "auto",
        ThemeMode::Immersive => "immersive",
      }
      .to_string(),
    );
    put("riff_theme_accent", self.theme_accent.clone());
    put("riff_theme_brightness", self.theme_brightness.to_string());
    put("riff_theme_intensity", self.theme_intensity.to_string());
    put("riff_palette_style", self.palette_style.clone());
    put("devsize_ui_scale", self.ui_scale.to_string());
    put("riff_show_explicit", bit(self.show_explicit));
    put(
      "riff_home_order",
      serde_json::to_string(&self.home_order).unwrap_or_default(),
    );
    put("riff_adv_my_wave", word(self.home_wave));
    put("riff_adv_jump_back", word(self.home_recent));
    put("riff_adv_fav_artists", word(self.home_artists));
    put("riff_user_nickname", self.nickname.clone());
    if let Some(avatar) = &self.avatar {
      put("riff_user_avatar", avatar.clone());
    }
    put("riff_settings_cat", self.settings_cat.clone());
    put("riff_adv_open", word(self.adv_open));
    put("riff_download_format", self.download_format.clone());
    put(
      "riff_proxy_list",
      serde_json::to_string(&self.proxy_list).unwrap_or_default(),
    );
    put("riff_proxy_enabled", word(self.proxy_enabled));
    if let Some(active) = &self.proxy_active {
      put("riff_proxy_active_id", active.clone());
    }
    put("riff_spotify_client_id", self.spotify_client_id.clone());
    put(
      "riff_spotify_promo_dismissed",
      bit(self.spotify_promo_dismissed),
    );
    put("riff_lastfm_enabled", word(self.lastfm_enabled));
    put("riff_lastfm_user", self.lastfm_user.clone());
    put("riff_tray_on_close", word(self.tray_on_close));
    put("riff_main_always_on_top", word(self.main_always_on_top));
    put("riff_win_global_media_keys", word(self.media_session));
    put("devsize_discord_rpc", word(self.discord_rpc));
    put(
      "riff_discord_artist_status",
      bit(self.discord_status != DiscordStatus::Riff),
    );
    put(
      "riff_rs_discord_status",
      self.discord_status.key().to_string(),
    );
    put("riff_rs_discord_paused", word(self.discord_paused));
    if let Some(reduced) = self.reduce_motion {
      put("riff_adv_reduce_motion", word(reduced));
    }
    put("riff_perf_mode", bit(self.perf_mode));
    put(
      "riff_audio_settings",
      serde_json::to_string(&self.sound.audio).unwrap_or_default(),
    );
    put(
      "riff_hq_settings",
      serde_json::to_string(&self.sound.hq).unwrap_or_default(),
    );
    put("riff_hq_enabled", bit(self.sound.hq_enabled));
    put("riff_active_preset", self.sound.active_preset.clone());
    put(
      "devsize_custom_presets",
      serde_json::to_string(&self.sound.custom_presets).unwrap_or_default(),
    );
    if let Some(device) = &self.sound.output_device {
      put("riff_audio_output_device", device.clone());
    }
    put("riff_adv_connected_audio", word(self.sound.connected_audio));
    out
  }

  /// Writes the file without ever leaving a half-written file.
  ///
  /// # Errors
  /// File system error.
  pub fn save(&self, path: &Path) -> std::io::Result<()> {
    self.save_with_generation(path, Store::for_path(path).generation())
  }

  /// Like [`Self::save`] with the generation taken when the snapshot was made: a snapshot older than the
  /// one already on disk is skipped.
  ///
  /// # Errors
  /// File system error.
  pub fn save_with_generation(&self, path: &Path, generation: u64) -> std::io::Result<()> {
    Store::for_path(path)
      .write(generation, serde_json::to_string_pretty(self)?.as_bytes())
      .map(|_| ())
  }
}

/// `riff_rs_discord_status`, otherwise Riff's toggle: `"0"` gives `Riff`, any other value `Artist`.
/// Both keys are read: the old one, rewritten by the account export, does not pass for an unknown key.
fn discord_status_from(storage: &LegacyStorage) -> DiscordStatus {
  let artist_status = storage.text("riff_discord_artist_status");
  storage
    .text("riff_rs_discord_status")
    .and_then(DiscordStatus::parse)
    .unwrap_or(if artist_status == Some("0") {
      DiscordStatus::Riff
    } else {
      DiscordStatus::Artist
    })
}

/// File from before `Discord status`: the old `discordArtistStatus` toggle gives the mode, then disappears.
fn migrate_discord_status(saved: &mut Map<String, Value>) {
  if let Some(old) = saved.remove("discordArtistStatus")
    && !saved.contains_key("discordStatus")
  {
    let status = if old == Value::Bool(false) {
      DiscordStatus::Riff
    } else {
      DiscordStatus::Artist
    };
    saved.insert("discordStatus".to_string(), status.key().into());
  }
}

/// `getHomeSectionsOrder`: unknown sections are removed, missing ones added at the end.
fn home_order_from(raw: Option<&str>) -> Vec<String> {
  completed_home_order(
    raw
      .and_then(|raw| serde_json::from_str(raw).ok())
      .unwrap_or_default(),
  )
}

/// Known sections once each, the missing ones at the end, but "Right now" first. An order left at a former default
/// follows the new one, where "Daily Mixes" comes after "For you".
fn completed_home_order(saved: Vec<String>) -> Vec<String> {
  let former = DEFAULT_HOME_ORDER
    .iter()
    .filter(|id| !["sp-now-sec", "sp-songs-sec"].contains(id));
  let mut order: Vec<String> = Vec::new();
  if !saved.iter().map(String::as_str).eq(former.copied()) {
    for id in saved {
      if DEFAULT_HOME_ORDER.contains(&id.as_str()) && !order.contains(&id) {
        order.push(id);
      }
    }
  }
  if !order.iter().any(|known| known == "sp-now-sec") {
    order.insert(0, "sp-now-sec".to_string());
  }
  for id in DEFAULT_HOME_ORDER {
    if !order.iter().any(|known| known == id) {
      order.push(id.to_string());
    }
  }
  order
}

/// Chemin de `native-settings.json`.
#[must_use]
pub fn settings_path() -> PathBuf {
  riff_core::paths::resolve_data_dir().join(FILE_NAME)
}

/// Upper bound of the settings file read by [`read_early`].
const EARLY_READ_LIMIT: u64 = 8 * 1024 * 1024;

/// One string of the settings file, read before the interface starts, without importing or writing anything.
/// `None` for a file that is missing, unreadable or oversized.
fn read_early(path: &Path, key: &str) -> Option<String> {
  use std::io::Read;
  let mut bytes = Vec::new();
  fs::File::open(path)
    .and_then(|file| file.take(EARLY_READ_LIMIT + 1).read_to_end(&mut bytes))
    .ok()?;
  if bytes.len() as u64 > EARLY_READ_LIMIT {
    return None;
  }
  let text = String::from_utf8_lossy(&bytes);
  let value = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')).ok()?;
  value.get(key)?.as_str().map(str::to_string)
}

/// `uiFont` of the settings file. Missing or unknown: the default font.
#[must_use]
pub fn read_ui_font(path: &Path) -> UiFont {
  read_early(path, "uiFont")
    .and_then(|font| UiFont::parse(&font))
    .unwrap_or_default()
}

/// `uiLang` of the settings file, read like [`read_ui_font`]: the language of a message shown before the interface.
#[must_use]
pub fn read_ui_lang(path: &Path) -> String {
  read_early(path, "uiLang").unwrap_or_else(|| DEFAULT_LANG.to_string())
}

/// Keys requested from a [`LegacyStorage`]. All copies are equal: this tracking is not part of `PartialEq`.
#[derive(Debug, Default)]
struct ReadKeys(Mutex<BTreeSet<String>>);

impl ReadKeys {
  fn lock(&self) -> std::sync::MutexGuard<'_, BTreeSet<String>> {
    self.0.lock().unwrap_or_else(PoisonError::into_inner)
  }
}

impl Clone for ReadKeys {
  fn clone(&self) -> Self {
    Self(Mutex::new(self.lock().clone()))
  }
}

impl PartialEq for ReadKeys {
  fn eq(&self, _: &Self) -> bool {
    true
  }
}

/// Riff's `storage.json`, read-only: this file belongs to Riff (Tauri), which stays usable in parallel.
/// Each key requested by `get` and `text` is recorded: it is the basis of the import report.
#[derive(Clone, Default, PartialEq)]
pub struct LegacyStorage {
  entries: Map<String, Value>,
  read: ReadKeys,
}

/// Key names only: a `Debug` must never show a value (they may be secrets).
impl std::fmt::Debug for LegacyStorage {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("LegacyStorage")
      .field("keys", &self.entries.keys().collect::<Vec<_>>())
      .finish()
  }
}

impl LegacyStorage {
  fn new(entries: Map<String, Value>) -> Self {
    Self {
      entries,
      read: ReadKeys::default(),
    }
  }

  /// Storage from an account file: a non-text value is written as JSON, like `localStorage`.
  #[must_use]
  pub fn from_entries(entries: &serde_json::Map<String, Value>) -> Self {
    Self::new(
      entries
        .iter()
        .filter(|(_, value)| !value.is_null())
        .map(|(key, value)| {
          let text = value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_string);
          (key.clone(), Value::String(text))
        })
        .collect(),
    )
  }

  /// Reads the file. Missing or corrupt: empty storage.
  #[must_use]
  pub fn open(path: &Path) -> Self {
    let parsed = fs::read_to_string(path)
      .ok()
      .and_then(|raw| serde_json::from_str(&raw).ok());
    match parsed {
      Some(Value::Object(fields)) => Self::new(fields),
      _ => Self::default(),
    }
  }

  /// Value of a key.
  #[must_use]
  pub fn get(&self, key: &str) -> Option<&Value> {
    let mut read = self.read.lock();
    if !read.contains(key) {
      read.insert(key.to_string());
    }
    drop(read);
    self.entries.get(key)
  }

  pub(crate) fn text(&self, key: &str) -> Option<&str> {
    self.get(key).and_then(Value::as_str)
  }

  /// All entries, without marking them as read.
  #[must_use]
  pub fn entries(&self) -> &Map<String, Value> {
    &self.entries
  }

  /// No key.
  #[must_use]
  pub fn is_empty(&self) -> bool {
    self.entries.is_empty()
  }

  /// Keys requested so far (present or not), sorted.
  #[must_use]
  pub fn read_keys(&self) -> BTreeSet<String> {
    self.read.lock().clone()
  }

  /// Same entries, read tracking reset to zero.
  #[must_use]
  pub fn untracked_copy(&self) -> Self {
    Self::new(self.entries.clone())
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::test_temp::{TempDir, corrupt_copies, leftover_tmp};
  use serde_json::json;

  fn temp_dir() -> TempDir {
    TempDir::new("app-settings é ü")
  }

  fn storage_with(content: &str) -> (TempDir, LegacyStorage) {
    let dir = temp_dir();
    let path = dir.join("storage.json");
    fs::write(&path, content).unwrap();
    let storage = LegacyStorage::open(&path);
    (dir, storage)
  }

  const FIXTURE: &str = r##"{
    "riff_ui_lang": "ru",
    "riff_tr_lang": "uk",
    "riff_theme_mode": "light",
    "riff_theme_accent": "#5247d1",
    "riff_theme_brightness": "35",
    "riff_theme_intensity": "60",
    "riff_palette_style": "vibrant",
    "devsize_playlists": "[{\"name\":\"do not import\"}]",
    "riff_deepl_api_key": "token-for-test"
  }"##;

  #[test]
  fn an_unknown_side_panel_value_falls_back_to_the_lyrics() {
    let (dir, storage) = storage_with("{}");
    let path = dir.join("native-settings.json");
    fs::write(
      &path,
      r#"{"version":1,"sidePanel":"sideways","nickname":"Ana"}"#,
    )
    .unwrap();
    let settings = NativeSettings::load_or_import(&path, &storage);
    assert_eq!(settings.side_panel, crate::ui::SidePanel::Lyrics);
    assert_eq!(settings.nickname, "Ana", "the other keys are kept");
  }

  #[test]
  fn a_saved_queue_screen_opens_home_and_drops_nothing() {
    let (dir, storage) = storage_with("{}");
    let path = dir.join("native-settings.json");
    fs::write(&path, r#"{"version":1,"screen":"queue","nickname":"Ana"}"#).unwrap();
    let settings = NativeSettings::load_or_import(&path, &storage);
    assert_eq!(settings.screen, Screen::Home);
    assert_eq!(settings.nickname, "Ana");
    assert!(corrupt_copies(&dir).is_empty(), "not an invalid key");
  }

  #[test]
  fn present_keys_are_imported() {
    let (_, storage) = storage_with(FIXTURE);
    assert_eq!(
      NativeSettings::imported_from(&storage),
      NativeSettings {
        ui_lang: "ru".into(),
        tr_lang: "uk".into(),
        theme_mode: ThemeMode::Light,
        theme_accent: "#5247d1".into(),
        theme_brightness: 35,
        theme_intensity: 60,
        palette_style: "vibrant".into(),
        native_theme: None,
        screen: Screen::default(),
        ..NativeSettings::default()
      }
    );
  }

  #[test]
  fn absent_keys_keep_the_defaults() {
    let (_, storage) = storage_with(r#"{ "riff_ui_lang": "uk" }"#);
    let settings = NativeSettings::imported_from(&storage);
    assert_eq!(
      settings,
      NativeSettings {
        ui_lang: "uk".into(),
        ..NativeSettings::default()
      }
    );
  }

  #[test]
  fn values_of_the_wrong_type_keep_the_defaults() {
    let (_, storage) = storage_with(
      r#"{
        "riff_ui_lang": 12,
        "riff_tr_lang": null,
        "riff_theme_mode": "rose",
        "riff_theme_accent": "not a color",
        "riff_theme_brightness": "beaucoup",
        "riff_theme_intensity": "900",
        "riff_palette_style": ["a"]
      }"#,
    );
    assert_eq!(
      NativeSettings::imported_from(&storage),
      NativeSettings::default()
    );
  }

  #[test]
  fn a_corrupt_storage_gives_the_defaults() {
    let (_, storage) = storage_with("{ pas du json");
    assert_eq!(storage, LegacyStorage::default());
    assert_eq!(
      NativeSettings::imported_from(&storage),
      NativeSettings::default()
    );
  }

  #[test]
  fn a_storage_that_is_not_an_object_is_empty() {
    let (_, storage) = storage_with("[1, 2]");
    assert_eq!(storage, LegacyStorage::default());
  }

  #[test]
  fn a_missing_storage_is_empty() {
    assert_eq!(
      LegacyStorage::open(&temp_dir().join("absent.json")),
      LegacyStorage::default()
    );
  }

  #[test]
  fn first_launch_imports_only_the_listed_keys_and_writes_the_file() {
    let (dir, storage) = storage_with(FIXTURE);
    let path = dir.join(FILE_NAME);
    let settings = NativeSettings::load_or_import(&path, &storage);
    assert_eq!(settings.ui_lang, "ru");
    let written = fs::read_to_string(&path).unwrap();
    assert!(!written.contains("do not import"));
    assert!(!written.contains("token-for-test"));
    assert_eq!(leftover_tmp(&dir), 0);
  }

  #[test]
  fn the_storage_file_is_never_written() {
    let (dir, storage) = storage_with(FIXTURE);
    let storage_path = dir.join("storage.json");
    let before = fs::metadata(&storage_path).unwrap().modified().unwrap();
    let settings = NativeSettings::load_or_import(&dir.join(FILE_NAME), &storage);
    settings.save(&dir.join(FILE_NAME)).unwrap();
    assert_eq!(LegacyStorage::open(&storage_path), storage);
    assert_eq!(fs::read_to_string(&storage_path).unwrap(), FIXTURE);
    assert_eq!(
      fs::metadata(&storage_path).unwrap().modified().unwrap(),
      before
    );
  }

  #[test]
  fn the_next_launch_keeps_the_saved_settings() {
    let (dir, storage) = storage_with(FIXTURE);
    let path = dir.join(FILE_NAME);
    let mut settings = NativeSettings::load_or_import(&path, &storage);
    settings.ui_lang = "uk".into();
    settings.save(&path).unwrap();
    assert_eq!(
      NativeSettings::load_or_import(&path, &storage).ui_lang,
      "uk"
    );
  }

  #[test]
  fn the_interface_font_persists_and_an_unknown_value_gives_the_default() {
    let (dir, storage) = storage_with("{}");
    let path = dir.join(FILE_NAME);
    let mut settings = NativeSettings::load_or_import(&path, &storage);
    assert_eq!(settings.ui_font, UiFont::GoogleSans);
    settings.ui_font = UiFont::Bahnschrift;
    settings.save(&path).unwrap();
    assert_eq!(
      NativeSettings::load_or_import(&path, &storage).ui_font,
      UiFont::Bahnschrift
    );
    assert_eq!(read_ui_font(&path), UiFont::Bahnschrift);
    let written = fs::read_to_string(&path).unwrap();
    fs::write(&path, written.replace("\"bahnschrift\"", "\"comic-sans\"")).unwrap();
    assert_eq!(
      NativeSettings::load_or_import(&path, &storage).ui_font,
      UiFont::GoogleSans
    );
    assert_eq!(read_ui_font(&path), UiFont::GoogleSans);
  }

  #[test]
  fn the_early_font_read_never_fails_on_a_bad_file() {
    let dir = temp_dir();
    assert_eq!(read_ui_font(&dir.join("absent.json")), UiFont::GoogleSans);
    let path = dir.join(FILE_NAME);
    fs::write(&path, "{ pas du json").unwrap();
    assert_eq!(read_ui_font(&path), UiFont::GoogleSans);
    fs::write(&path, "\u{feff}{\"uiFont\": \"verdana\"}").unwrap();
    assert_eq!(read_ui_font(&path), UiFont::Verdana);
    fs::write(&path, "{\"uiFont\": 12}").unwrap();
    assert_eq!(read_ui_font(&path), UiFont::GoogleSans);
  }

  #[test]
  fn the_early_language_read_never_fails_on_a_bad_file() {
    let dir = temp_dir();
    assert_eq!(read_ui_lang(&dir.join("absent.json")), "en");
    let path = dir.join(FILE_NAME);
    for (content, lang) in [
      ("{ pas du json", "en"),
      ("\u{feff}{\"uiLang\": \"fr\"}", "fr"),
      ("{\"uiLang\": 12}", "en"),
      ("[]", "en"),
    ] {
      fs::write(&path, content).unwrap();
      assert_eq!(read_ui_lang(&path), lang, "{content}");
      assert_eq!(fs::read_to_string(&path).unwrap(), content);
    }
  }

  #[test]
  fn a_corrupt_settings_file_imports_again_without_panic() {
    let (dir, storage) = storage_with(FIXTURE);
    let path = dir.join(FILE_NAME);
    fs::write(&path, "{ pas du json").unwrap();
    assert_eq!(
      NativeSettings::load_or_import(&path, &storage).ui_lang,
      "ru"
    );
  }

  #[test]
  fn a_field_missing_from_the_settings_file_keeps_its_default() {
    let (dir, storage) = storage_with("{}");
    let path = dir.join(FILE_NAME);
    fs::write(&path, r#"{ "uiLang": "uk" }"#).unwrap();
    let settings = NativeSettings::load_or_import(&path, &storage);
    assert_eq!(
      settings,
      NativeSettings {
        ui_lang: "uk".into(),
        ..NativeSettings::default()
      }
    );
  }

  #[test]
  fn an_unknown_key_of_the_settings_file_is_kept_on_save() {
    let (dir, storage) = storage_with("{}");
    let path = dir.join(FILE_NAME);
    fs::write(&path, r#"{ "uiLang": "uk", "cleFuture": { "a": 1 } }"#).unwrap();
    let settings = NativeSettings::load_or_import(&path, &storage);
    settings.save(&path).unwrap();
    let written: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(written["cleFuture"], json!({ "a": 1 }));
    assert_eq!(written["uiLang"], "uk");
  }

  #[test]
  fn the_three_bands_of_the_file_and_of_a_custom_preset_are_converted_once() {
    let (dir, storage) = storage_with("{}");
    let path = dir.join(FILE_NAME);
    let old = json!({ "eq": { "low": 6, "mid": -3, "high": 4 }, "reverb": 900 });
    let file = json!({ "sound": {
      "audio": old,
      "customPresets": [{ "id": "custom_a", "name": "mine", "settings": old }],
    } });
    fs::write(&path, file.to_string()).unwrap();
    let converted = [5.0, 3.0, 4.0, 1.0, -1.0, -3.0, -1.0, 1.0, 3.0, 4.0];
    let check = |settings: &NativeSettings| {
      let sound = &settings.sound;
      for audio in [&sound.audio, &sound.custom_presets[0].settings] {
        assert_eq!(audio.eq_bands, converted);
        assert_eq!(audio.eq, crate::audio_prefs::Eq3::default());
        assert_eq!(audio.reverb, 100.0);
      }
    };
    let settings = NativeSettings::load_or_import(&path, &storage);
    check(&settings);
    settings.save(&path).unwrap();
    check(&NativeSettings::load_or_import(&path, &storage));
    let Ok(Value::Object(saved)) = serde_json::from_value(file) else {
      panic!("an object");
    };
    check(&NativeSettings::from_backup(saved));
  }

  #[test]
  fn a_field_added_later_comes_from_riff_and_a_saved_field_wins() {
    let (dir, storage) = storage_with(r#"{ "riff_user_nickname": "Hugo", "riff_ui_lang": "ru" }"#);
    let path = dir.join(FILE_NAME);
    fs::write(&path, r#"{ "uiLang": "uk" }"#).unwrap();
    let settings = NativeSettings::load_or_import(&path, &storage);
    assert_eq!(settings.nickname, "Hugo");
    assert_eq!(settings.ui_lang, "uk");
  }

  #[test]
  fn the_defaults_match_the_page_of_riff() {
    let settings = NativeSettings::default();
    assert_eq!(settings.ui_scale, 105);
    assert!(settings.show_explicit);
    assert_eq!(settings.nickname, "User");
    assert_eq!(settings.settings_cat, "general");
  }

  #[test]
  fn song_mixes_joins_the_former_default_order_after_for_you_and_a_custom_one_at_the_end() {
    let former = r#"["sp-made-sec","sp-quick-sec","sp-trend-sec","sp-artists-sec"]"#;
    assert_eq!(home_order_from(Some(former)), DEFAULT_HOME_ORDER);
    let custom = r#"["sp-artists-sec","sp-made-sec","sp-quick-sec","sp-trend-sec"]"#;
    assert_eq!(home_order_from(Some(custom))[5], "sp-songs-sec");
  }

  #[test]
  fn the_row_of_the_moment_comes_first_in_an_order_saved_without_it() {
    let former = r#"["sp-made-sec","sp-songs-sec","sp-quick-sec","sp-trend-sec","sp-artists-sec"]"#;
    assert_eq!(home_order_from(Some(former)), DEFAULT_HOME_ORDER);
    let custom = r#"["sp-artists-sec","sp-songs-sec","sp-made-sec","sp-quick-sec","sp-trend-sec"]"#;
    assert_eq!(
      home_order_from(Some(custom))[..3],
      ["sp-now-sec", "sp-artists-sec", "sp-songs-sec"]
    );
    let moved = r#"["sp-made-sec","sp-now-sec"]"#;
    assert_eq!(
      home_order_from(Some(moved))[..2],
      ["sp-made-sec", "sp-now-sec"]
    );
  }

  #[test]
  fn each_page_setting_is_imported_from_its_key() {
    let (_, storage) = storage_with(
      r#"{
        "devsize_ui_scale": "115",
        "riff_show_explicit": "0",
        "riff_home_order": "[\"sp-trend-sec\",\"inconnue\"]",
        "riff_adv_albums": "false",
        "riff_adv_my_wave": "false",
        "riff_adv_jump_back": "false",
        "riff_adv_fav_artists": "false",
        "riff_user_nickname": "Hugo",
        "riff_user_avatar": "a.png",
        "riff_settings_cat": "theme"
      }"#,
    );
    let settings = NativeSettings::imported_from(&storage);
    assert_eq!(settings.ui_scale, 115);
    assert!(!settings.show_explicit);
    assert_eq!(
      settings.home_order,
      [
        "sp-now-sec",
        "sp-trend-sec",
        "sp-made-sec",
        "sp-songs-sec",
        "sp-quick-sec",
        "sp-artists-sec"
      ]
    );
    assert!(!settings.home_wave);
    assert!(!settings.home_recent);
    assert!(!settings.home_artists);
    assert_eq!(settings.nickname, "Hugo");
    assert_eq!(settings.avatar.as_deref(), Some("a.png"));
    assert_eq!(settings.settings_cat, "theme");
  }

  #[test]
  fn the_settings_survive_an_account_round_trip() {
    let settings = NativeSettings {
      ui_lang: "uk".into(),
      theme_mode: ThemeMode::Light,
      theme_brightness: 33,
      ui_scale: 115,
      nickname: "Hugo".into(),
      download_format: "flac".into(),
      proxy_list: vec!["http://p:1".into()],
      proxy_enabled: true,
      spotify_client_id: "abc".into(),
      lastfm_user: "moi".into(),
      ..NativeSettings::default()
    };
    let read =
      NativeSettings::imported_from(&LegacyStorage::from_entries(&settings.to_legacy_entries()));
    assert_eq!(read, settings);
  }

  #[test]
  fn an_account_value_that_is_not_a_text_is_written_as_json() {
    let entries = json!({ "riff_x": [1, 2], "riff_y": "a", "riff_z": null });
    let storage = LegacyStorage::from_entries(entries.as_object().unwrap());
    assert_eq!(storage.get("riff_x"), Some(&json!("[1,2]")));
    assert_eq!(storage.get("riff_y"), Some(&json!("a")));
    assert_eq!(storage.get("riff_z"), None);
  }

  /// A file as written before the settings were cut in half, every removed setting away from its fixed value.
  fn retired_settings() -> Value {
    let mut settings = json!({
      "classicTrackRows": true,
      "showLocal": false,
      "showAlbums": false,
      "searchAlbums": false,
      "compactEngineBtns": true,
      "hideEngineBtns": true,
      "playBtnBg": false,
      "hideTitlebar": true,
      "intensityBg": true,
      "highlightButtons": false,
      "homeLayout": "riff",
      "homeWave": false,
      "discordTime": "hidden",
      "discordCover": false,
      "discordAlbum": false,
      "sound": { "persist": false, "smoothPresets": false, "audio": { "reverb": 40.0 } }
    });
    settings["visual"] = json!({
        "barWave": true,
        "barVizBehind": true,
        "barVizOpacity": 80,
        "vizSens": 200,
        "vizSmooth": 10,
        "vizConnected": true,
        "m3Cover": false,
        "meshGradient": true,
        "meshBrightness": 50,
        "meshFollowIntensity": false,
        "mesh": { "speed": 40.0 },
        "trackBanners": true,
        "bannerMedia": "file:///banner.png",
        "bannerFit": "stretch",
        "bannerBlur": 9,
        "bannerOpacity": 40,
        "bannerFade": 40,
        "bgOpacity": 40,
        "coverBg": true,
        "coverBgBrightness": 90,
        "wordSource": "estimate",
        "lyricsAutoscroll": false,
        "lyricsSpeed": 2.5,
        "lyricsWordStyle": "words",
        "lyricsGradientTightness": 20,
        "trAuto": true,
        "tvkVisualizerLyrics": false,
        "tvkVisualizerOpacity": 30,
        "tvkBgBlur": 50,
        "banners": false,
        "trackArt": { "ytmusic:a": { "banner": "file:///b.png", "bannerFx": { "blur": 5 }, "cover": "c.png" } }
    });
    settings
  }

  /// Every value of `expected` is in `saved`, at the same place.
  fn assert_kept(expected: &Value, saved: &Value, at: &str) {
    match expected {
      Value::Object(fields) => {
        for (key, value) in fields {
          assert_kept(value, &saved[key], &format!("{at}.{key}"));
        }
      }
      other => assert_eq!(other, saved, "{at}"),
    }
  }

  #[test]
  fn a_file_with_retired_settings_opens_keeps_them_and_ignores_them() {
    let (dir, storage) = storage_with("{}");
    let path = dir.join(FILE_NAME);
    fs::write(&path, retired_settings().to_string()).unwrap();
    let settings = NativeSettings::load_or_import(&path, &storage);
    settings.save(&path).unwrap();
    let saved: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_kept(&retired_settings(), &saved, "");

    let mut app = crate::app::App::new(
      crate::window::PersistedWindowState::default(),
      settings,
      crate::i18n::I18n::default(),
    );
    let tabs: Vec<String> = app
      .sidebar_screens()
      .into_iter()
      .map(|(id, _)| id)
      .collect();
    assert!(tabs.iter().any(|id| id == "local"), "{tabs:?}");
    assert!(tabs.iter().any(|id| id == "albums"), "{tabs:?}");
    app.player.current = Some(crate::user_data::Track {
      album: Some("Record".into()),
      thumbnail: Some("https://img/a.jpg".into()),
      ..crate::user_data::Track::default()
    });
    let own = crate::user_data::Track {
      id: Some("a".into()),
      ..crate::user_data::Track::default()
    };
    assert_eq!(app.cover_of(&own).as_deref(), Some("c.png"));
    app.playback.is_playing = true;
    let start = crate::system::bridge::discord_start(&app, 0);
    let activity = crate::system::bridge::discord_info(&app, start, None).expect("activity");
    assert_eq!(activity["album"], "Record");
    assert_eq!(activity["thumbnail"], "https://img/a.jpg");
    assert!(
      activity.get("timeDisplay").is_none(),
      "always the progress bar"
    );
    // No request for the home page, which `homeWave` cut.
    assert!(app.home_loads().is_empty());
    assert!(!app.has_backdrop(), "neither mesh nor blurred cover");
    assert!(!app.m3_cover_on(), "the plain cover until chosen");
    assert_eq!(
      app.visual_choice(crate::prefs_visual::VisualChoice::BarViz),
      "wide"
    );
    // The sound is always kept from one launch to the next.
    assert!(!app.startup_sound().is_empty());
    assert!((app.ui.audio.live.reverb - 40.0).abs() < 1e-3);
  }

  #[test]
  fn the_three_visualizers_of_an_older_file() {
    for (visual, expected) in [
      (json!({ "barWave": false, "barVizBehind": false }), "off"),
      (json!({ "barWave": true, "barVizBehind": false }), "small"),
      (json!({ "barWave": true, "barVizBehind": true }), "wide"),
    ] {
      let (dir, storage) = storage_with("{}");
      let path = dir.join(FILE_NAME);
      fs::write(&path, json!({ "visual": visual }).to_string()).unwrap();
      let app = crate::app::App::new(
        crate::window::PersistedWindowState::default(),
        NativeSettings::load_or_import(&path, &storage),
        crate::i18n::I18n::default(),
      );
      assert_eq!(
        app.visual_choice(crate::prefs_visual::VisualChoice::BarViz),
        expected
      );
    }
  }

  #[test]
  fn an_out_of_range_scale_keeps_the_default() {
    let (_, storage) = storage_with(r#"{ "devsize_ui_scale": "400" }"#);
    assert_eq!(NativeSettings::imported_from(&storage).ui_scale, 105);
  }

  #[test]
  fn a_settings_file_without_visual_section_imports_it_from_riff() {
    let (dir, storage) = storage_with(r#"{ "riff_bar_wave": "1" }"#);
    let path = dir.join(FILE_NAME);
    fs::write(&path, r#"{ "uiLang": "uk" }"#).unwrap();
    let settings = NativeSettings::load_or_import(&path, &storage);
    assert_eq!(settings.ui_lang, "uk");
    assert!(settings.visual.bar_wave);
  }

  #[test]
  fn a_saved_visual_section_wins_over_riff() {
    let (dir, storage) = storage_with(r#"{ "riff_bar_wave": "1" }"#);
    let path = dir.join(FILE_NAME);
    fs::write(&path, r#"{ "visual": { "barWave": false } }"#).unwrap();
    assert!(
      !NativeSettings::load_or_import(&path, &storage)
        .visual
        .bar_wave
    );
  }

  #[test]
  fn the_karaoke_style_is_saved_in_the_visual_section_and_its_unknown_key_kept() {
    let (dir, storage) = storage_with(r#"{ "riff_tvk": "{\"size\":120,\"future\":7}" }"#);
    let path = dir.join(FILE_NAME);
    let mut settings = NativeSettings::load_or_import(&path, &storage);
    assert_eq!(settings.visual.tvk.size, 120);
    settings.visual.tvk.anim = crate::visuals::settings::TvkAnim::Fade;
    settings.visual.tvk_cover_mode = true;
    settings.save(&path).unwrap();
    let file: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(file["visual"]["tvk"]["anim"], json!("fade"));
    assert_eq!(file["visual"]["tvk"]["future"], json!(7));
    assert_eq!(file["visual"]["tvkCoverMode"], json!(true));
    let read = NativeSettings::load_or_import(&path, &LegacyStorage::from_entries(&Map::new()));
    assert_eq!(read.visual.tvk, settings.visual.tvk);
    assert!(read.visual.tvk_cover_mode);
  }

  #[test]
  fn legacy_storage_reads_any_key() {
    let (_, storage) = storage_with(FIXTURE);
    assert_eq!(storage.get("riff_ui_lang"), Some(&json!("ru")));
    assert_eq!(storage.get("absente"), None);
  }

  #[test]
  fn a_corrupt_settings_file_is_kept_aside() {
    let (dir, storage) = storage_with(r#"{ "riff_ui_lang": "uk" }"#);
    let path = dir.join(FILE_NAME);
    fs::write(&path, b"{ broken json").unwrap();
    let settings = NativeSettings::load_or_import(&path, &storage);
    assert_eq!(settings.ui_lang, "uk");
    let aside = corrupt_copies(&path);
    assert_eq!(aside.len(), 1);
    assert_eq!(fs::read_to_string(&aside[0]).unwrap(), "{ broken json");
  }

  #[test]
  fn an_invalid_key_is_dropped_alone_and_a_newer_version_is_backed_up() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    let original = r#"{"version":7,"uiLang":"uk","uiScale":"big","futureKey":1}"#;
    fs::write(&path, original).unwrap();
    let settings = NativeSettings::load_or_import(&path, &LegacyStorage::default());
    assert_eq!(settings.ui_lang, "uk");
    assert_eq!(settings.ui_scale, NativeSettings::default().ui_scale);
    assert_eq!(settings.extra["futureKey"], json!(1));
    assert_eq!(settings.version, CURRENT_VERSION);
    let copies = corrupt_copies(&path);
    assert_eq!(copies.len(), 1);
    assert_eq!(fs::read_to_string(&copies[0]).unwrap(), original);
    assert_eq!(
      fs::read_to_string(dir.join("native-settings.json.v7.bak")).unwrap(),
      original
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
  }

  const VIDEO: &str = "dQw4w9WgXcQ";

  fn track_art_file(version: u64) -> String {
    json!({
      "version": version,
      "uiLang": "uk",
      "visual": { "trackArt": {
        format!("youtube:{VIDEO}"): { "banner": "https://i.ytimg.com/a.jpg", "cover": "c.png" },
        format!("ytmusic:{VIDEO}"): { "banner": "kept.png" },
      } },
    })
    .to_string()
  }

  #[test]
  fn track_art_of_a_version_1_settings_file_is_migrated_with_a_backup() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    let original = track_art_file(1);
    fs::write(&path, &original).unwrap();
    let settings = NativeSettings::load_or_import(&path, &LegacyStorage::default());
    assert_eq!(settings.ui_lang, "uk");
    assert_eq!(
      settings.visual.track_art,
      json!({ format!("ytmusic:{VIDEO}"): { "banner": "kept.png", "cover": "c.png" } })
    );
    assert_eq!(
      fs::read_to_string(dir.join("native-settings.json.v1.bak")).unwrap(),
      original
    );
    settings.save(&path).unwrap();
    let again = NativeSettings::load_or_import(&path, &LegacyStorage::default());
    assert_eq!(again.visual.track_art, settings.visual.track_art);
    assert_eq!(again.version, CURRENT_VERSION);
  }

  #[test]
  fn a_future_settings_file_keeps_its_track_art() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    fs::write(&path, track_art_file(99)).unwrap();
    let settings = NativeSettings::load_or_import(&path, &LegacyStorage::default());
    assert!(
      settings
        .visual
        .track_art
        .get(format!("youtube:{VIDEO}"))
        .is_some()
    );
    assert!(!dir.join("native-settings.json.v1.bak").exists());
  }

  #[test]
  fn a_riff_import_moves_the_youtube_track_art() {
    let (_, storage) = storage_with(
      &json!({ "riff_track_art": json!({ format!("youtube:{VIDEO}"): { "banner": "b.png" } }).to_string() })
        .to_string(),
    );
    let settings = NativeSettings::imported_from(&storage);
    assert_eq!(
      settings.visual.track_art,
      json!({ format!("ytmusic:{VIDEO}"): { "banner": "b.png" } })
    );
  }

  #[test]
  fn an_older_settings_snapshot_never_replaces_a_newer_one() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    let store = Store::for_path(&path);
    let (first, second) = (store.generation(), store.generation());
    let with_lang = |lang: &str| NativeSettings {
      ui_lang: lang.into(),
      ..NativeSettings::default()
    };
    with_lang("uk").save_with_generation(&path, second).unwrap();
    with_lang("ru").save_with_generation(&path, first).unwrap();
    assert!(fs::read_to_string(&path).unwrap().contains("\"uk\""));
  }

  #[test]
  fn a_utf8_bom_in_front_of_the_settings_file_is_ignored() {
    let (dir, storage) = storage_with(r#"{ "riff_ui_lang": "uk" }"#);
    let path = dir.join(FILE_NAME);
    fs::write(&path, "\u{feff}{ \"uiLang\": \"ru\" }").unwrap();
    let settings = NativeSettings::load_or_import(&path, &storage);
    assert_eq!(settings.ui_lang, "ru");
    assert!(corrupt_copies(&path).is_empty());
    settings.save(&path).unwrap();
    assert!(!fs::read(&path).unwrap().starts_with(&[0xEF, 0xBB, 0xBF]));
  }

  #[test]
  fn the_keys_read_are_tracked_but_not_compared() {
    let (_, storage) = storage_with(FIXTURE);
    let untouched = storage.untracked_copy();
    assert!(storage.read_keys().is_empty());
    let _ = storage.text("riff_ui_lang");
    let _ = storage.get("absente");
    assert_eq!(
      storage.read_keys().into_iter().collect::<Vec<_>>(),
      ["absente", "riff_ui_lang"]
    );
    assert_eq!(storage, untouched);
    assert!(untouched.read_keys().is_empty());
  }

  #[test]
  fn the_debug_of_a_storage_never_shows_a_value() {
    let (_, storage) = storage_with(FIXTURE);
    let shown = format!("{storage:?}");
    assert!(!shown.contains("token-for-test"));
    assert!(shown.contains("riff_deepl_api_key"));
  }

  #[test]
  fn the_global_media_keys_map_to_the_media_session() {
    let from = |content: &str| NativeSettings::imported_from(&storage_with(content).1);
    assert!(!from(r#"{ "riff_win_global_media_keys": "false" }"#).media_session);
    assert!(from(r#"{ "riff_win_global_media_keys": "true" }"#).media_session);
    assert!(from(r#"{ "riff_ui_lang": "uk" }"#).media_session);
  }

  #[test]
  fn the_media_session_survives_an_account_round_trip() {
    let settings = NativeSettings {
      media_session: false,
      ..NativeSettings::default()
    };
    let read =
      NativeSettings::imported_from(&LegacyStorage::from_entries(&settings.to_legacy_entries()));
    assert!(!read.media_session);
  }

  #[test]
  fn the_tray_on_close_import_follows_the_key_or_the_native_default() {
    let from = |content: &str| NativeSettings::imported_from(&storage_with(content).1);
    assert!(from(r#"{ "riff_tray_on_close": "true" }"#).tray_on_close);
    assert!(!from(r#"{ "riff_tray_on_close": "false" }"#).tray_on_close);
    assert_eq!(
      from(r#"{ "riff_ui_lang": "uk" }"#).tray_on_close,
      NativeSettings::default().tray_on_close
    );
  }

  #[test]
  fn the_main_always_on_top_setting_is_off_by_default_and_survives_a_round_trip() {
    assert!(!NativeSettings::default().main_always_on_top);
    let from = |content: &str| NativeSettings::imported_from(&storage_with(content).1);
    assert!(from(r#"{ "riff_main_always_on_top": "true" }"#).main_always_on_top);
    assert!(!from(r#"{ "riff_main_always_on_top": "false" }"#).main_always_on_top);
    assert!(!from(r#"{ "riff_ui_lang": "uk" }"#).main_always_on_top);
    let settings = NativeSettings {
      main_always_on_top: true,
      ..NativeSettings::default()
    };
    let read =
      NativeSettings::imported_from(&LegacyStorage::from_entries(&settings.to_legacy_entries()));
    assert!(read.main_always_on_top);
  }

  #[test]
  fn the_discord_presence_import_is_off_only_for_false() {
    let from = |content: &str| NativeSettings::imported_from(&storage_with(content).1);
    assert!(!from(r#"{ "devsize_discord_rpc": "false" }"#).discord_rpc);
    assert!(from(r#"{ "devsize_discord_rpc": "true" }"#).discord_rpc);
    assert!(from(r#"{ "riff_ui_lang": "uk" }"#).discord_rpc);
  }

  #[test]
  fn the_discord_status_comes_from_the_riff_switch_when_its_own_key_is_absent() {
    let from = |content: &str| NativeSettings::imported_from(&storage_with(content).1);
    let status = |content: &str| from(content).discord_status;
    assert_eq!(
      status(r#"{ "riff_discord_artist_status": "0" }"#),
      DiscordStatus::Riff
    );
    assert_eq!(
      status(r#"{ "riff_discord_artist_status": "1" }"#),
      DiscordStatus::Artist
    );
    assert_eq!(status(r#"{ "riff_ui_lang": "uk" }"#), DiscordStatus::Artist);
    assert_eq!(
      status(r#"{ "riff_discord_artist_status": "0", "riff_rs_discord_status": "track" }"#),
      DiscordStatus::Track
    );
    assert_eq!(
      status(r#"{ "riff_discord_artist_status": "0", "riff_rs_discord_status": "oops" }"#),
      DiscordStatus::Riff,
      "unknown value: the old key"
    );
    assert!(!from("{}").discord_paused);
  }

  #[test]
  fn reading_the_discord_status_marks_both_keys_as_read() {
    let (_, storage) = storage_with(
      r#"{ "riff_discord_artist_status": "1", "riff_rs_discord_status": "track-artist" }"#,
    );
    let settings = NativeSettings::imported_from(&storage);
    assert_eq!(settings.discord_status, DiscordStatus::TrackArtist);
    assert!(settings.legacy.is_empty(), "{:?}", settings.legacy);
  }

  #[test]
  fn the_tray_and_discord_settings_survive_an_account_round_trip() {
    let round_trip = |settings: NativeSettings| {
      NativeSettings::imported_from(&LegacyStorage::from_entries(&settings.to_legacy_entries()))
    };
    let off = round_trip(NativeSettings {
      tray_on_close: false,
      discord_rpc: false,
      discord_status: DiscordStatus::Riff,
      discord_paused: true,
      ..NativeSettings::default()
    });
    assert!(!off.tray_on_close && !off.discord_rpc);
    assert_eq!(off.discord_status, DiscordStatus::Riff);
    assert!(off.discord_paused);
    for status in [
      DiscordStatus::Artist,
      DiscordStatus::Track,
      DiscordStatus::TrackArtist,
      DiscordStatus::Lyrics,
    ] {
      let on = round_trip(NativeSettings {
        tray_on_close: true,
        discord_rpc: true,
        discord_status: status,
        ..NativeSettings::default()
      });
      assert!(on.tray_on_close && on.discord_rpc);
      assert_eq!(on.discord_status, status);
      assert!(!on.discord_paused);
    }
  }

  #[test]
  fn the_riff_switch_is_still_exported_for_riff() {
    let exported = |discord_status| {
      NativeSettings {
        discord_status,
        ..NativeSettings::default()
      }
      .to_legacy_entries()["riff_discord_artist_status"]
        .clone()
    };
    assert_eq!(exported(DiscordStatus::Riff), json!("0"));
    for status in [
      DiscordStatus::Artist,
      DiscordStatus::Track,
      DiscordStatus::TrackArtist,
      DiscordStatus::Lyrics,
    ] {
      assert_eq!(exported(status), json!("1"));
    }
  }

  #[test]
  fn an_older_settings_file_migrates_its_artist_switch_to_the_discord_status() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    let storage = storage_with(r#"{ "riff_discord_artist_status": "1" }"#).1;
    fs::write(&path, r#"{ "discordArtistStatus": false }"#).unwrap();
    let loaded = NativeSettings::load_or_import(&path, &storage);
    assert_eq!(loaded.discord_status, DiscordStatus::Riff);
    assert!(!loaded.extra.contains_key("discordArtistStatus"));
    fs::write(&path, r#"{ "discordArtistStatus": true }"#).unwrap();
    assert_eq!(
      NativeSettings::load_or_import(&path, &LegacyStorage::default()).discord_status,
      DiscordStatus::Artist
    );
    fs::write(
      &path,
      r#"{ "discordArtistStatus": false, "discordStatus": "track" }"#,
    )
    .unwrap();
    assert_eq!(
      NativeSettings::load_or_import(&path, &LegacyStorage::default()).discord_status,
      DiscordStatus::Track
    );
  }

  #[test]
  fn the_discord_settings_survive_a_save_and_an_unknown_value_keeps_the_default() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    let settings = NativeSettings {
      discord_status: DiscordStatus::TrackArtist,
      discord_paused: true,
      ..NativeSettings::default()
    };
    settings.save(&path).unwrap();
    let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(raw["discordStatus"], json!("track-artist"));
    assert_eq!(
      NativeSettings::load_or_import(&path, &LegacyStorage::default()),
      settings
    );
    fs::write(&path, r#"{ "discordStatus": "later" }"#).unwrap();
    let loaded = NativeSettings::load_or_import(&path, &LegacyStorage::default());
    assert_eq!(loaded.discord_status, DiscordStatus::Artist);
    assert!(corrupt_copies(&dir.join("native-settings.json")).is_empty());
  }

  #[test]
  fn the_lyrics_discord_status_is_off_by_default_and_saved() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    fs::write(&path, "{}").unwrap();
    let loaded = NativeSettings::load_or_import(&path, &LegacyStorage::default());
    assert_eq!(loaded.discord_status, DiscordStatus::Artist);
    let settings = NativeSettings {
      discord_status: DiscordStatus::Lyrics,
      ..NativeSettings::default()
    };
    settings.save(&path).unwrap();
    let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(raw["discordStatus"], json!("lyrics"));
    assert_eq!(
      NativeSettings::load_or_import(&path, &LegacyStorage::default()),
      settings
    );
  }

  #[test]
  fn the_motion_settings_come_from_their_keys_and_follow_the_system_when_absent() {
    let from = |content: &str| NativeSettings::imported_from(&storage_with(content).1);
    let blank = from("{}");
    assert_eq!(blank.reduce_motion, None, "absent: the system preference");
    assert!(!blank.perf_mode, "absent: performance mode disabled");
    assert_eq!(
      from(r#"{ "riff_adv_reduce_motion": "true" }"#).reduce_motion,
      Some(true)
    );
    assert_eq!(
      from(r#"{ "riff_adv_reduce_motion": "false" }"#).reduce_motion,
      Some(false)
    );
    assert!(from(r#"{ "riff_perf_mode": "1" }"#).perf_mode);
    assert!(!from(r#"{ "riff_perf_mode": "0" }"#).perf_mode);
    assert!(
      !from(r#"{ "riff_perf_mode": "true" }"#).perf_mode,
      "`=== '1'`, `app.js:17167`"
    );
    assert_eq!(NativeSettings::fresh().reduce_motion, None);
  }

  #[test]
  fn the_motion_settings_are_read_not_kept_in_legacy_and_survive_an_account_round_trip() {
    let (_, storage) =
      storage_with(r#"{ "riff_adv_reduce_motion": "true", "riff_perf_mode": "1" }"#);
    let settings = NativeSettings::imported_from(&storage);
    assert!(settings.legacy.is_empty());
    let report = import_report::ImportReport::new(&storage);
    assert!(report.not_ported.is_empty(), "{:?}", report.not_ported);
    assert_eq!(
      report.imported,
      ["riff_adv_reduce_motion", "riff_perf_mode"]
    );
    let entries = settings.to_legacy_entries();
    assert_eq!(entries["riff_adv_reduce_motion"], json!("true"));
    assert_eq!(entries["riff_perf_mode"], json!("1"));
    let again = NativeSettings::imported_from(&LegacyStorage::from_entries(&entries));
    assert_eq!((again.reduce_motion, again.perf_mode), (Some(true), true));
    // Choice never made: nothing is written for the reduction, the system still decides at the next launch.
    let untouched = NativeSettings::default().to_legacy_entries();
    assert!(!untouched.contains_key("riff_adv_reduce_motion"));
    assert_eq!(untouched["riff_perf_mode"], json!("0"));
  }

  #[test]
  fn an_unset_reduction_is_not_written_to_the_settings_file() {
    let value = serde_json::to_value(NativeSettings::default()).unwrap();
    assert!(value.get("reduceMotion").is_none());
    assert_eq!(value["perfMode"], json!(false));
    let chosen = serde_json::to_value(NativeSettings {
      reduce_motion: Some(false),
      ..NativeSettings::default()
    })
    .unwrap();
    assert_eq!(chosen["reduceMotion"], json!(false));
  }

  const DECISION_4_KEYS: [&str; 15] = [
    "riff_ignored_update_ver",
    "riff_font",
    "riff_font_scale",
    "riff_corner_radius",
    "riff_ui_alpha",
    "riff_panel_blur",
    "riff_icon_pack",
    "riff_app_icon",
    "riff_wavy_progress",
    "riff_progress_knob",
    "riff_progress_bg",
    "riff_no_hand_cursor",
    "riff_custom_css",
    "riff_m3_hero_covers",
    "riff_home_pane",
  ];

  #[test]
  fn legacy_keeps_the_keys_without_native_equivalent() {
    let mut entries = Map::new();
    for key in DECISION_4_KEYS {
      entries.insert(key.to_string(), json!(format!("value of {key}")));
    }
    entries.insert("riff_une_cle_future".to_string(), json!("x"));
    entries.insert("riff_ui_lang".to_string(), json!("uk"));
    let legacy = NativeSettings::imported_from(&LegacyStorage::from_entries(&entries)).legacy;
    for key in DECISION_4_KEYS {
      assert_eq!(legacy[key], json!(format!("value of {key}")), "{key}");
    }
    assert!(legacy.contains_key("riff_une_cle_future"));
    assert!(!legacy.contains_key("riff_ui_lang"), "key already imported");
  }

  #[test]
  fn legacy_leaves_out_secrets_caches_markers_and_the_queue_panel() {
    let (_, storage) = storage_with(
      r#"{
        "riff_lastfm_apisecret": "S-1", "riff_lastfm_sk": "S-2", "riff_deepl_api_key": "S-3",
        "riff_lastfm_apikey": "K-4",
        "riff_artist_meta_cache": "{}", "riff_i18n_fr": "{}", "riff_foo_cache": "{}",
        "riff_scale_rebased_v2": "1", "riff_defaults_v44_applied": "1", "riff_defaults_v44_hue246": "1",
        "riff_tvk_blur_reset_v1": "1", "riff_stats": "{}", "riff_keyboard_shortcuts": "{}",
        "riff_queue_panel_open": "true",
        "riff_font": "mono"
      }"#,
    );
    let settings = NativeSettings::imported_from(&storage);
    assert_eq!(settings.legacy.keys().collect::<Vec<_>>(), ["riff_font"]);
    let serialized = serde_json::to_string(&settings).unwrap();
    for secret in ["S-1", "S-2", "S-3", "K-4"] {
      assert!(!serialized.contains(secret), "{secret}");
    }
  }

  #[test]
  fn data_keys_never_reach_legacy() {
    let (_, storage) = storage_with(
      r#"{ "devsize_favorites": "[]", "riff_volume": "0.3", "riff_playlist_sort": "added-desc" }"#,
    );
    assert!(NativeSettings::imported_from(&storage).legacy.is_empty());
  }

  #[test]
  fn legacy_survives_a_save_and_a_load() {
    let (dir, storage) = storage_with(r#"{ "riff_font": "mono" }"#);
    let path = dir.join(FILE_NAME);
    let first = NativeSettings::load_or_import(&path, &storage);
    let again = NativeSettings::load_or_import(&path, &LegacyStorage::default());
    assert_eq!(again.legacy, first.legacy);
    assert_eq!(again.legacy["riff_font"], json!("mono"));
  }

  #[test]
  fn a_file_still_holding_the_removed_autohide_key_loads_and_keeps_the_other_settings() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    fs::write(
      &path,
      r#"{ "uiLang": "uk", "uiScale": 120, "autohideTimestamps": true }"#,
    )
    .unwrap();
    let settings = NativeSettings::load_or_import(&path, &LegacyStorage::default());
    assert_eq!(settings.ui_lang, "uk");
    assert_eq!(settings.ui_scale, 120);
    assert!(corrupt_copies(&path).is_empty());
  }

  #[test]
  fn an_old_settings_file_without_the_new_keys_round_trips_unchanged() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    fs::write(&path, r#"{ "uiLang": "uk", "futureKey": 3 }"#).unwrap();
    let settings = NativeSettings::load_or_import(&path, &LegacyStorage::default());
    assert!(settings.legacy.is_empty());
    assert_eq!(settings.import_source, ImportSource::Riff);
    let out = dir.join("out.json");
    settings.save(&out).unwrap();
    let file: Value = serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(file["uiLang"], json!("uk"));
    assert_eq!(file["futureKey"], json!(3));
    assert!(file.get("legacy").is_none());
    assert!(file.get("importSource").is_none());
  }

  #[test]
  fn the_import_source_is_saved_only_when_fresh() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    NativeSettings::fresh().save(&path).unwrap();
    let file: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(file["importSource"], json!("fresh"));
    let read: NativeSettings = serde_json::from_str(r#"{ "importSource": "autre" }"#).unwrap();
    assert_eq!(read.import_source, ImportSource::Riff);
  }

  #[test]
  fn a_fresh_start_never_completes_a_missing_field_from_riff() {
    let (dir, storage) = storage_with(
      r#"{ "riff_ui_lang": "ru", "riff_font": "mono", "riff_win_global_media_keys": "false" }"#,
    );
    let path = dir.join(FILE_NAME);
    fs::write(&path, r#"{ "importSource": "fresh", "trLang": "uk" }"#).unwrap();
    let fresh = NativeSettings::load_or_import(&path, &storage);
    assert_eq!(fresh.ui_lang, "en");
    assert!(fresh.media_session);
    assert!(fresh.legacy.is_empty());
    assert_eq!(fresh.tr_lang, "uk");
    assert_eq!(fresh.import_source, ImportSource::Fresh);
    fs::write(&path, r#"{ "importSource": "riff" }"#).unwrap();
    let riff = NativeSettings::load_or_import(&path, &storage);
    assert_eq!(riff.ui_lang, "ru");
    assert!(!riff.media_session);
    assert!(riff.legacy.contains_key("riff_font"));
  }

  #[test]
  fn immersive_mode_and_config_round_trip_with_defaults() {
    let mut settings = NativeSettings {
      theme_mode: ThemeMode::Immersive,
      immersive: ImmersiveConfig {
        brightness: 70,
        blur: 140,
        color_mix: 35,
        panel_opacity: 40,
        glass_buttons: false,
      },
      ..NativeSettings::default()
    };
    let json = serde_json::to_string(&settings).unwrap();
    let back: NativeSettings = serde_json::from_str(&json).unwrap();
    assert_eq!(back.theme_mode, ThemeMode::Immersive);
    assert_eq!(back.immersive, settings.immersive);

    let partial: NativeSettings = serde_json::from_str(r#"{"themeMode":"immersive"}"#).unwrap();
    assert_eq!(partial.theme_mode, ThemeMode::Immersive);
    assert_eq!(partial.immersive, ImmersiveConfig::default());

    settings.immersive.reset();
    assert_eq!(
      settings.immersive,
      ImmersiveConfig {
        brightness: 55,
        blur: 100,
        color_mix: 50,
        panel_opacity: 55,
        glass_buttons: true,
      }
    );
  }
}
