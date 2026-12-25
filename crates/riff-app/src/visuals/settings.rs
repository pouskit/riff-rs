//! Lyrics, visualizer and background settings, read from `native-settings.json`. The controls are in `prefs_visual.rs`.

use crate::settings::LegacyStorage;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Full-screen view lyrics alignment (`data-tvk-align`). Any other value gives `center`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TvkAlign {
  Left,
  #[default]
  Center,
  Right,
}

impl TvkAlign {
  pub const ALL: [Self; 3] = [Self::Left, Self::Center, Self::Right];

  #[must_use]
  pub fn from_key(key: &str) -> Self {
    Self::ALL
      .into_iter()
      .find(|align| align.key() == key)
      .unwrap_or_default()
  }

  #[must_use]
  pub const fn key(self) -> &'static str {
    match self {
      Self::Left => "left",
      Self::Center => "center",
      Self::Right => "right",
    }
  }
}

impl<'de> Deserialize<'de> for TvkAlign {
  fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
    Ok(Self::from_key(&String::deserialize(deserializer)?))
  }
}

/// Full-screen view line animation (`data-tvk-anim`). Any other value gives `slide`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TvkAnim {
  Smooth,
  #[default]
  Slide,
  Fade,
  Pop,
  None,
}

impl TvkAnim {
  pub const ALL: [Self; 5] = [Self::Smooth, Self::Slide, Self::Fade, Self::Pop, Self::None];

  #[must_use]
  pub fn from_key(key: &str) -> Self {
    Self::ALL
      .into_iter()
      .find(|anim| anim.key() == key)
      .unwrap_or_default()
  }

  #[must_use]
  pub const fn key(self) -> &'static str {
    match self {
      Self::Smooth => "smooth",
      Self::Slide => "slide",
      Self::Fade => "fade",
      Self::Pop => "pop",
      Self::None => "none",
    }
  }
}

impl<'de> Deserialize<'de> for TvkAnim {
  fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
    Ok(Self::from_key(&String::deserialize(deserializer)?))
  }
}

/// `riff_tvk`: full-screen lyrics style. Default values of `TVK_DEFAULTS`, not those of the HTML.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TvkStyle {
  /// Riff value: `inherit`, an alias (`serif`) or a CSS stack. Kept as is.
  pub font: String,
  pub align: TvkAlign,
  pub size: u32,
  pub weight: u32,
  pub gap: u32,
  pub anim: TvkAnim,
  pub speed: u32,
  /// Percent of the middle of the stereo image taken away while the vocals are lowered.
  pub vocals: u32,
  /// Unknown keys of `riff_tvk`: kept on write.
  #[serde(flatten)]
  pub extra: serde_json::Map<String, Value>,
}

impl Default for TvkStyle {
  fn default() -> Self {
    Self {
      font: "inherit".to_string(),
      align: TvkAlign::Center,
      size: 100,
      weight: 700,
      gap: 16,
      anim: TvkAnim::Slide,
      speed: 900,
      vocals: 90,
      extra: serde_json::Map::new(),
    }
  }
}

impl TvkStyle {
  /// Bounds of the sliders of Riff.
  pub const SIZE: (u32, u32) = (60, 160);
  pub const WEIGHT: (u32, u32) = (400, 900);
  pub const GAP: (u32, u32) = (4, 40);
  pub const SPEED: (u32, u32) = (150, 900);
  pub const VOCALS: (u32, u32) = (30, 100);

  /// Values brought back within the slider bounds.
  #[must_use]
  pub fn bounded(&self) -> Self {
    let fit = |value: u32, (low, high): (u32, u32)| value.clamp(low, high);
    Self {
      size: fit(self.size, Self::SIZE),
      weight: fit(self.weight, Self::WEIGHT),
      gap: fit(self.gap, Self::GAP),
      speed: fit(self.speed, Self::SPEED),
      vocals: fit(self.vocals, Self::VOCALS),
      ..self.clone()
    }
  }

  /// `getTvk`: a missing or invalid value keeps the default. A number is accepted as text, like `Number(...)`.
  fn parse(raw: &str) -> Self {
    let defaults = Self::default();
    let Ok(Value::Object(parsed)) = serde_json::from_str::<Value>(raw) else {
      return defaults;
    };
    let number = |key: &str| {
      let value = match parsed.get(key)? {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) => text.trim().parse::<f64>().ok()?,
        _ => return None,
      };
      value.is_finite().then(|| value.round().max(0.0) as u32)
    };
    // `Number(x) || default`: zero gives the default, except for the line height.
    let nonzero =
      |key: &str, default: u32| number(key).filter(|value| *value > 0).unwrap_or(default);
    let text = |key: &str| parsed.get(key).and_then(Value::as_str);
    let known: [&str; 8] = [
      "font", "align", "size", "weight", "gap", "anim", "speed", "vocals",
    ];
    Self {
      font: text("font")
        .filter(|font| !font.is_empty())
        .map_or(defaults.font, str::to_string),
      align: text("align").map_or(defaults.align, TvkAlign::from_key),
      size: nonzero("size", defaults.size),
      weight: nonzero("weight", defaults.weight),
      gap: number("gap").unwrap_or(defaults.gap),
      anim: text("anim").map_or(defaults.anim, TvkAnim::from_key),
      speed: nonzero("speed", defaults.speed),
      vocals: nonzero("vocals", defaults.vocals),
      extra: parsed
        .into_iter()
        .filter(|(key, _)| !known.contains(&key.as_str()))
        .collect(),
    }
    .bounded()
  }
}

/// Mini-lyrics window (decision 6), specific to the native application.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MiniWindow {
  pub x: f32,
  pub y: f32,
  pub width: f32,
  pub height: f32,
  pub always_on_top: bool,
}

impl Default for MiniWindow {
  fn default() -> Self {
    Self {
      x: 80.0,
      y: 80.0,
      width: 420.0,
      height: 240.0,
      always_on_top: false,
    }
  }
}

/// Visual settings. The names recall the `riff_*` keys.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct VisualSettings {
  pub online_lyrics: bool,
  pub karaoke_words: bool,
  pub lyrics_ease: String,
  /// `riff_tr_enabled`: the translation button is offered. Not consent: `translationEnabled` still takes precedence.
  pub tr_enabled: bool,
  pub right_panel_width: f32,
  pub mini_lyrics: bool,
  pub mini_window: MiniWindow,
  /// `riff_tvk_visualizer`: visualizer when the track has no lyrics.
  pub tvk_visualizer: bool,
  /// `riff_tvk_cover_mode`: cover in place of the lyrics.
  pub tvk_cover_mode: bool,
  /// `riff_tvk`.
  pub tvk: TvkStyle,
  pub bar_wave: bool,
  pub bar_viz_behind: bool,
  pub bg_url: String,
  pub bg_blur: u32,
  pub banners: bool,
  /// `riff_track_art`: banner and cover per track.
  pub track_art: Value,
  /// Keys written by another version: kept as is on write.
  #[serde(flatten)]
  pub extra: serde_json::Map<String, Value>,
}

impl Default for VisualSettings {
  fn default() -> Self {
    Self {
      online_lyrics: true,
      karaoke_words: true,
      lyrics_ease: "inout".to_string(),
      tr_enabled: false,
      right_panel_width: 340.0,
      mini_lyrics: false,
      mini_window: MiniWindow::default(),
      tvk_visualizer: true,
      tvk_cover_mode: false,
      tvk: TvkStyle::default(),
      bar_wave: false,
      bar_viz_behind: true,
      bg_url: String::new(),
      bg_blur: 0,
      banners: true,
      track_art: Value::Object(serde_json::Map::new()),
      extra: serde_json::Map::new(),
    }
  }
}

/// `parseInt`: leading digits, otherwise `None`.
fn parse_int(raw: &str) -> Option<u32> {
  raw
    .trim()
    .split(|ch: char| !ch.is_ascii_digit())
    .next()?
    .parse()
    .ok()
}

/// Banner effects of a track (`bannerCustomFx`, `bannerBlur`, `bannerOpacity`, `bannerFade`, then `bannerFx`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrackFx {
  pub enabled: bool,
  pub blur: u32,
  pub opacity: u32,
  pub fade: u32,
}

impl TrackFx {
  /// Riff values when a key is missing.
  pub const DEFAULT: Self = Self {
    enabled: false,
    blur: 3,
    opacity: 100,
    fade: 100,
  };
}
/// Width accepted for an imported right panel, in CSS pixels.
const PANEL_WIDTH_RANGE: (f32, f32) = (240.0, 800.0);

impl VisualSettings {
  /// Takes Riff's values back. A missing or invalid value keeps Riff's default.
  #[must_use]
  pub fn imported_from(storage: &LegacyStorage) -> Self {
    let defaults = Self::default();
    let text = |key: &str| storage.text(key);
    let owned = |key: &str, default: &str| text(key).unwrap_or(default).to_string();
    let int =
      |key: &str, default: u32, max: u32| text(key).and_then(parse_int).unwrap_or(default).min(max);
    let adv = |name: &str, default: bool| {
      text(&format!("riff_adv_{name}")).map_or(default, |value| value == "true")
    };
    Self {
      online_lyrics: adv("online_lyrics", true),
      karaoke_words: adv("karaoke_words", true),
      lyrics_ease: owned("riff_lyrics_ease", &defaults.lyrics_ease),
      tr_enabled: text("riff_tr_enabled") == Some("true"),
      right_panel_width: text("riff_right_panel_width")
        .and_then(parse_int)
        .map_or(defaults.right_panel_width, |width| {
          (width as f32).clamp(PANEL_WIDTH_RANGE.0, PANEL_WIDTH_RANGE.1)
        }),
      mini_lyrics: text("riff_mini_lyrics") == Some("1"),
      mini_window: MiniWindow::default(),
      tvk_visualizer: text("riff_tvk_visualizer") != Some("false"),
      tvk_cover_mode: text("riff_tvk_cover_mode") == Some("1"),
      tvk: text("riff_tvk").map_or_else(TvkStyle::default, TvkStyle::parse),
      bar_wave: text("riff_bar_wave") == Some("1"),
      bar_viz_behind: text("riff_bar_viz_pos").is_none_or(|pos| pos == "behind"),
      bg_url: owned("riff_bg_url", ""),
      bg_blur: int("riff_bg_blur", 0, 100),
      banners: adv("banners", true),
      track_art: text("riff_track_art")
        .and_then(|raw| serde_json::from_str(raw).ok())
        .map(|mut art| {
          // Riff's keys predate the shared YouTube identity.
          crate::migrate::track_art_v2(&mut art);
          art
        })
        .unwrap_or(defaults.track_art),
      extra: serde_json::Map::new(),
    }
  }

  /// Values read from a file, brought back to what the interface can show.
  pub fn bound(&mut self) {
    self.right_panel_width = self
      .right_panel_width
      .clamp(PANEL_WIDTH_RANGE.0, PANEL_WIDTH_RANGE.1);
    self.bg_blur = self.bg_blur.min(100);
  }

  /// The track has a custom banner or cover in `riff_track_art`.
  #[must_use]
  pub fn track_banner(&self, canonical_id: &str) -> Option<&str> {
    self
      .track_art
      .get(canonical_id)?
      .get("banner")?
      .as_str()
      .filter(|url| !url.is_empty())
  }

  /// Track banner effects, read like `updateRightPanelBanner`: flat keys first, then `bannerFx`.
  #[must_use]
  pub fn track_fx(&self, canonical_id: &str) -> TrackFx {
    let Some(entry) = self.track_art.get(canonical_id) else {
      return TrackFx::DEFAULT;
    };
    let nested = entry.get("bannerFx");
    let number = |flat: &str, inner: &str, default: u32, max: u32| {
      entry
        .get(flat)
        .or_else(|| nested.and_then(|fx| fx.get(inner)))
        .and_then(Value::as_f64)
        .map_or(default, |value| {
          value.round().clamp(0.0, f64::from(max)) as u32
        })
    };
    let flag = |value: Option<&Value>| value.and_then(Value::as_bool).unwrap_or(false);
    TrackFx {
      enabled: flag(entry.get("bannerCustomFx")) || flag(nested.and_then(|fx| fx.get("enabled"))),
      blur: number("bannerBlur", "blur", 3, 20),
      opacity: number("bannerOpacity", "opacity", 100, 100),
      fade: number("bannerFade", "fade", 100, 100),
    }
  }

  /// A background replaces the flat fill.
  #[must_use]
  pub fn has_background(&self) -> bool {
    !self.bg_url.is_empty()
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;
  use std::fs;

  fn storage(content: &str) -> LegacyStorage {
    let dir = crate::test_temp::TempDir::new("app-visual");
    let path = dir.join("storage.json");
    fs::write(&path, content).unwrap();
    LegacyStorage::open(&path)
  }

  #[test]
  fn an_empty_storage_gives_the_defaults_of_riff() {
    assert_eq!(
      VisualSettings::imported_from(&storage("{}")),
      VisualSettings::default()
    );
    let defaults = VisualSettings::default();
    assert!(!defaults.bar_wave);
  }

  #[test]
  fn an_imported_panel_width_stays_usable() {
    for (raw, expected) in [
      ("400px", 400.0),
      ("99999999", 800.0),
      ("-5", 340.0),
      ("0", 240.0),
    ] {
      let settings = VisualSettings::imported_from(&storage(&format!(
        r#"{{"riff_right_panel_width":"{raw}"}}"#
      )));
      assert_eq!(settings.right_panel_width, expected, "{raw}");
    }
  }

  #[test]
  fn a_former_lyrics_source_is_ignored_without_losing_the_rest() {
    let settings: VisualSettings =
      serde_json::from_str(r#"{ "lyricsSource": "kugou", "bgBlur": 9 }"#).unwrap();
    assert_eq!(settings.bg_blur, 9);
    let written = serde_json::to_value(&settings).unwrap();
    assert_eq!(written["lyricsSource"], "kugou", "kept as any unknown key");
    let imported = VisualSettings::imported_from(&storage(r#"{ "riff_lyrics_source": "kugou" }"#));
    assert_eq!(imported, VisualSettings::default());
  }

  #[test]
  fn present_keys_are_imported() {
    let settings = VisualSettings::imported_from(&storage(
      r#"{
        "riff_lyrics_source": "kugou", "riff_lyrics_ease": "sine",
        "riff_mini_lyrics": "1",
        "riff_bar_viz_pos": "above",
        "riff_bar_wave": "1",
        "riff_bg_url": "file:///a.png", "riff_bg_blur": "8",
        "riff_right_panel_width": "400px",
        "riff_track_art": "{\"id1\":{\"banner\":\"x.png\"}}"
      }"#,
    ));
    assert_eq!(settings.lyrics_ease, "sine");
    assert!(settings.mini_lyrics && !settings.bar_viz_behind && settings.bar_wave);
    assert_eq!(settings.bg_blur, 8);
    assert_eq!(settings.bg_url, "file:///a.png");
    assert_eq!(settings.right_panel_width, 400.0);
    assert_eq!(settings.track_banner("id1"), Some("x.png"));
    assert_eq!(settings.track_banner("other"), None);
  }

  #[test]
  fn the_translation_options_are_off_by_default_and_imported() {
    let defaults = VisualSettings::default();
    assert!(!defaults.tr_enabled);
    let settings = VisualSettings::imported_from(&storage(r#"{ "riff_tr_enabled": "true" }"#));
    assert!(settings.tr_enabled);
    let other = VisualSettings::imported_from(&storage(r#"{ "riff_tr_enabled": "1" }"#));
    assert!(!other.tr_enabled);
  }

  #[test]
  fn a_key_written_by_another_version_survives_a_round_trip() {
    let mut value = serde_json::to_value(VisualSettings::default()).unwrap();
    value["futureKey"] = serde_json::json!({ "a": [1, 2] });
    let settings: VisualSettings = serde_json::from_value(value).unwrap();
    assert_eq!(
      settings.extra.get("futureKey"),
      Some(&serde_json::json!({ "a": [1, 2] }))
    );
    let written = serde_json::to_value(&settings).unwrap();
    assert_eq!(written["futureKey"], serde_json::json!({ "a": [1, 2] }));
    assert_eq!(written["barWave"], serde_json::json!(false));
  }

  #[test]
  fn invalid_values_keep_the_defaults() {
    let settings = VisualSettings::imported_from(&storage(r#"{ "riff_track_art": "[" }"#));
    assert_eq!(settings, VisualSettings::default());
  }

  fn tvk(raw: &str) -> TvkStyle {
    let content = serde_json::to_string(&json!({ "riff_tvk": raw })).unwrap();
    VisualSettings::imported_from(&storage(&content)).tvk
  }

  #[test]
  fn the_karaoke_style_starts_with_the_defaults_of_the_js() {
    let settings = VisualSettings::imported_from(&storage("{}"));
    assert_eq!(settings.tvk, TvkStyle::default());
    let style = &settings.tvk;
    assert_eq!(style.font, "inherit");
    assert_eq!(
      (style.align, style.anim),
      (TvkAlign::Center, TvkAnim::Slide)
    );
    assert_eq!(
      (style.size, style.weight, style.gap, style.speed),
      (100, 700, 16, 900)
    );
    assert!(settings.tvk_visualizer && !settings.tvk_cover_mode);
  }

  #[test]
  fn a_complete_riff_tvk_is_imported() {
    let style = tvk(
      r#"{"font":"serif","align":"left","size":130,"weight":500,"gap":24,"anim":"pop","speed":300}"#,
    );
    assert_eq!(style.font, "serif");
    assert_eq!((style.align, style.anim), (TvkAlign::Left, TvkAnim::Pop));
    assert_eq!(
      (style.size, style.weight, style.gap, style.speed),
      (130, 500, 24, 300)
    );
  }

  #[test]
  fn a_partial_riff_tvk_keeps_the_defaults_for_the_rest() {
    let style = tvk(r#"{"size":"120","anim":"fade"}"#);
    assert_eq!((style.size, style.anim), (120, TvkAnim::Fade));
    assert_eq!(
      TvkStyle {
        size: 100,
        anim: TvkAnim::Slide,
        ..style
      },
      TvkStyle::default()
    );
  }

  #[test]
  fn an_invalid_riff_tvk_gives_the_defaults() {
    for raw in ["pas du json", "[1,2]", "null", "42", "\"texte\"", "{}"] {
      assert_eq!(tvk(raw), TvkStyle::default(), "{raw}");
    }
    let style = tvk(
      r#"{"font":"","align":"haut","size":"abc","weight":0,"gap":"x","anim":"zoom","speed":null}"#,
    );
    assert_eq!(style, TvkStyle::default());
  }

  #[test]
  fn the_values_of_riff_tvk_stay_inside_the_bounds_of_the_sliders() {
    let high = tvk(r#"{"size":999,"weight":1000,"gap":500,"speed":5000}"#);
    assert_eq!(
      (high.size, high.weight, high.gap, high.speed),
      (160, 900, 40, 900)
    );
    let low = tvk(r#"{"size":1,"weight":100,"gap":0,"speed":1}"#);
    assert_eq!(
      (low.size, low.weight, low.gap, low.speed),
      (60, 400, 4, 150)
    );
  }

  #[test]
  fn the_flags_of_the_karaoke_are_imported() {
    let settings = VisualSettings::imported_from(&storage(
      r#"{ "riff_tvk_visualizer": "false", "riff_tvk_cover_mode": "1" }"#,
    ));
    assert!(!settings.tvk_visualizer && settings.tvk_cover_mode);
    let other = VisualSettings::imported_from(&storage(
      r#"{ "riff_tvk_visualizer": "oui", "riff_tvk_cover_mode": "0" }"#,
    ));
    assert!(other.tvk_visualizer && !other.tvk_cover_mode);
  }

  #[test]
  fn an_unknown_key_of_riff_tvk_survives_the_import_and_a_round_trip() {
    let style = tvk(r#"{"size":110,"future":{"a":[1]}}"#);
    assert_eq!(style.extra.get("future"), Some(&json!({ "a": [1] })));
    let written = serde_json::to_value(VisualSettings {
      tvk: style,
      ..VisualSettings::default()
    })
    .unwrap();
    assert_eq!(written["tvk"]["future"], json!({ "a": [1] }));
    assert_eq!(written["tvk"]["size"], json!(110));
    assert_eq!(written["tvk"]["anim"], json!("slide"));
  }

  #[test]
  fn the_karaoke_style_is_written_in_the_visual_section() {
    let settings = VisualSettings {
      tvk: TvkStyle {
        align: TvkAlign::Right,
        anim: TvkAnim::None,
        size: 80,
        ..TvkStyle::default()
      },
      tvk_visualizer: false,
      tvk_cover_mode: true,
      ..VisualSettings::default()
    };
    let written = serde_json::to_value(&settings).unwrap();
    assert_eq!(written["tvk"]["align"], json!("right"));
    assert_eq!(written["tvk"]["anim"], json!("none"));
    assert_eq!(written["tvkVisualizer"], json!(false));
    assert_eq!(written["tvkCoverMode"], json!(true));
    let read: VisualSettings = serde_json::from_value(written).unwrap();
    assert_eq!(read, settings);
  }

  #[test]
  fn an_unknown_align_or_animation_in_the_file_does_not_break_the_section() {
    let read: VisualSettings =
      serde_json::from_value(json!({ "tvk": { "align": "haut", "anim": "zoom", "size": 90 } }))
        .unwrap();
    assert_eq!(
      (read.tvk.align, read.tvk.anim, read.tvk.size),
      (TvkAlign::Center, TvkAnim::Slide, 90)
    );
  }

  #[test]
  fn the_style_is_read_bounded_whatever_the_file_says() {
    let style = TvkStyle {
      size: 5000,
      weight: 1,
      gap: 0,
      speed: 0,
      ..TvkStyle::default()
    };
    let bounded = style.bounded();
    assert_eq!(
      (bounded.size, bounded.weight, bounded.gap, bounded.speed),
      (160, 400, 4, 150)
    );
  }

  #[test]
  fn a_background_image_replaces_the_plain_surface() {
    assert!(!VisualSettings::default().has_background());
    assert!(
      VisualSettings {
        bg_url: "a.png".into(),
        ..VisualSettings::default()
      }
      .has_background()
    );
  }

  #[test]
  fn leading_digits_are_read_before_any_script() {
    for (raw, value) in [
      ("12é", Some(12)),
      (" 7日", Some(7)),
      ("é7", None),
      ("日", None),
      ("", None),
    ] {
      assert_eq!(parse_int(raw), value, "{raw}");
    }
  }
}
