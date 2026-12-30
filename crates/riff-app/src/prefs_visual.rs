//! Lyrics controls, visualizers and backgrounds. The catalog is in `prefs.rs`, the view in `screens/settings.rs`.

use crate::app::{App, Effect};
use crate::images::{ImageOrigin, origin_of};
use crate::lyrics::update::LyricsMessage;
use crate::widgets::toast::ToastKind;
use std::path::{Path, PathBuf};
use url::Url;

/// Two-state settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisualBool {
  OnlineLyrics,
  KaraokeWords,
  MiniLyrics,
  MiniOnTop,
}

impl VisualBool {
  pub const ALL: [Self; 4] = [
    Self::OnlineLyrics,
    Self::KaraokeWords,
    Self::MiniLyrics,
    Self::MiniOnTop,
  ];
}

/// Numeric settings, with the bounds and slider step of Riff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisualInt {
  BgBlur,
}

impl VisualInt {
  pub const ALL: [Self; 1] = [Self::BgBlur];

  /// Slider bounds of Riff.
  #[must_use]
  pub const fn range(self) -> (i32, i32) {
    match self {
      Self::BgBlur => (0, 40),
    }
  }

  /// Slider step of Riff.
  #[must_use]
  pub const fn step(self) -> i32 {
    match self {
      Self::BgBlur => 1,
    }
  }

  /// Value shown next to the slider.
  #[must_use]
  pub fn format(self, value: i32) -> String {
    match self {
      Self::BgBlur => format!("{value}px"),
    }
  }
}

/// Settings with choices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisualChoice {
  LyricsEase,
  BarProgress,
  BarCover,
  /// The visualizer of the playback bar: `riff_bar_wave` and `riff_bar_viz_pos`.
  BarViz,
}

impl VisualChoice {
  pub const ALL: [Self; 4] = [
    Self::LyricsEase,
    Self::BarProgress,
    Self::BarCover,
    Self::BarViz,
  ];

  /// Value and label of each option.
  #[must_use]
  pub const fn options(self) -> &'static [(&'static str, &'static str)] {
    match self {
      Self::LyricsEase => &[
        ("inout", "Ease in-out (Cubic)"),
        ("quad", "Smooth (Quad)"),
        ("sine", "Gentle (Sine)"),
        ("out", "Ease out (Quart)"),
        ("outsine", "Soft ease out"),
        ("expo", "Snappy (Expo)"),
        ("linear", "Linear"),
      ],
      Self::BarProgress => &[("straight", "Straight"), ("wavy", "Wavy")],
      Self::BarCover => &[("normal", "Normal"), ("animated", "Animated")],
      Self::BarViz => &[("off", "Off"), ("small", "Small"), ("wide", "Wide")],
    }
  }
}

/// Messages of the visual controls.
#[derive(Debug, Clone)]
pub enum VisualMessage {
  Bool(VisualBool, bool),
  /// Slider move: applied without writing. The write follows on release (`SettingsMessage::CommitInt`).
  Int(VisualInt, i32),
  Choice(VisualChoice, String),
  /// Asks for the file of the background image.
  PickBackground,
  BackgroundPicked(Option<PathBuf>),
  ClearBackground,
}

/// Files the app's image decoder can read.
fn is_supported_image(path: &Path) -> bool {
  path
    .extension()
    .and_then(|extension| extension.to_str())
    .is_some_and(|extension| {
      ["png", "jpg", "jpeg"]
        .iter()
        .any(|known| extension.eq_ignore_ascii_case(known))
    })
}

/// Adresse relue par `images::origin_of`.
fn file_url(path: &Path) -> Option<String> {
  is_supported_image(path)
    .then(|| Url::from_file_path(path).ok())
    .flatten()
    .map(String::from)
}

/// Displayed name of the chosen file: the local file name, otherwise the address as is.
#[must_use]
pub fn media_label(url: &str) -> String {
  match origin_of(url) {
    Some(ImageOrigin::File(path)) if url.starts_with("file:") => path.file_name().map_or_else(
      || url.to_string(),
      |name| name.to_string_lossy().into_owned(),
    ),
    _ => url.to_string(),
  }
}

fn signed(value: u32) -> i32 {
  i32::try_from(value).unwrap_or(i32::MAX)
}

impl App {
  /// Value of a toggle.
  #[must_use]
  pub fn visual_bool(&self, key: VisualBool) -> bool {
    let visual = &self.settings.visual;
    match key {
      VisualBool::OnlineLyrics => visual.online_lyrics,
      VisualBool::KaraokeWords => visual.karaoke_words,
      VisualBool::MiniLyrics => self.lyrics.mini_open,
      VisualBool::MiniOnTop => visual.mini_window.always_on_top,
    }
  }

  /// Slider value, clamped to its bounds.
  #[must_use]
  pub fn visual_int(&self, key: VisualInt) -> i32 {
    let value = match key {
      VisualInt::BgBlur => signed(self.settings.visual.bg_blur),
    };
    let (low, high) = key.range();
    value.clamp(low, high)
  }

  /// Saved value of a choice.
  #[must_use]
  pub fn visual_choice(&self, key: VisualChoice) -> &str {
    let visual = &self.settings.visual;
    match key {
      VisualChoice::LyricsEase => &visual.lyrics_ease,
      VisualChoice::BarProgress if visual.wavy_progress => "wavy",
      VisualChoice::BarProgress => "straight",
      VisualChoice::BarCover if visual.animated_cover => "animated",
      VisualChoice::BarCover => "normal",
      VisualChoice::BarViz => match (visual.bar_wave, visual.bar_viz_behind) {
        (false, _) => "off",
        (true, false) => "small",
        (true, true) => "wide",
      },
    }
  }

  fn set_visual_bool(&mut self, key: VisualBool, value: bool) -> Vec<Effect> {
    match key {
      VisualBool::MiniLyrics => {
        return if value == self.lyrics.mini_open {
          Vec::new()
        } else {
          self.update_lyrics(LyricsMessage::ToggleMini)
        };
      }
      VisualBool::MiniOnTop => {
        return if value == self.settings.visual.mini_window.always_on_top {
          Vec::new()
        } else {
          self.update_lyrics(LyricsMessage::MiniOnTop)
        };
      }
      _ => {}
    }
    let visual = &mut self.settings.visual;
    match key {
      VisualBool::OnlineLyrics => visual.online_lyrics = value,
      VisualBool::KaraokeWords => {
        visual.karaoke_words = value;
        self.relayout();
      }
      VisualBool::MiniLyrics | VisualBool::MiniOnTop => {}
    }
    self.save_settings()
  }

  fn set_visual_int(&mut self, key: VisualInt, value: i32) {
    let (low, high) = key.range();
    let value = value.clamp(low, high) as u32;
    match key {
      VisualInt::BgBlur => self.settings.visual.bg_blur = value,
    }
  }

  fn set_visual_choice(&mut self, key: VisualChoice, value: &str) -> Vec<Effect> {
    if !key.options().iter().any(|(listed, _)| *listed == value) {
      return Vec::new();
    }
    let visual = &mut self.settings.visual;
    match key {
      VisualChoice::LyricsEase => visual.lyrics_ease = value.to_string(),
      VisualChoice::BarProgress => visual.wavy_progress = value == "wavy",
      VisualChoice::BarCover => visual.animated_cover = value == "animated",
      // `off` keeps the place of the visualizer, for Riff's export.
      VisualChoice::BarViz => {
        visual.bar_wave = value != "off";
        if visual.bar_wave {
          visual.bar_viz_behind = value == "wide";
        }
      }
    }
    self.save_settings()
  }

  /// Applies the chosen background, or its removal when `url` is empty.
  fn set_background(&mut self, url: String) -> Vec<Effect> {
    self.settings.visual.bg_url = url;
    self.save_settings()
  }

  /// Messages of the visual controls.
  pub fn update_visual(&mut self, message: VisualMessage) -> Vec<Effect> {
    match message {
      VisualMessage::Bool(key, value) => self.set_visual_bool(key, value),
      VisualMessage::Int(key, value) => {
        self.set_visual_int(key, value);
        Vec::new()
      }
      VisualMessage::Choice(key, value) => self.set_visual_choice(key, &value),
      VisualMessage::PickBackground => vec![Effect::PickBackground],
      VisualMessage::BackgroundPicked(None) => Vec::new(),
      VisualMessage::BackgroundPicked(Some(path)) => match file_url(&path) {
        Some(url) => self.set_background(url),
        None => vec![Effect::Toast(
          "Unsupported file: choose a PNG or JPEG image.".to_string(),
          ToastKind::Error,
        )],
      },
      VisualMessage::ClearBackground => self.set_background(String::new()),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::app::Message;
  use crate::i18n::I18n;
  use crate::lyrics::model::Lyrics;
  use crate::prefs::{SettingsMessage, TextKey};
  use crate::settings::{LegacyStorage, NativeSettings};
  use crate::user_data::{Track, UserData};
  use crate::visuals::viz::FREQ_BINS;
  use crate::window::PersistedWindowState;
  use iced::Size;
  use std::time::{Duration, Instant};

  fn track() -> Track {
    Track {
      id: Some("a".into()),
      title: Some("Track".into()),
      artist: Some("Artist".into()),
      duration: Some(200.0),
      url: Some("https://exemple.org/a".into()),
      thumbnail: Some("https://exemple.org/p.jpg".into()),
      platform: Some("ytmusic".into()),
      ..Track::default()
    }
  }

  fn app() -> App {
    let mut app = App::new(
      PersistedWindowState::default(),
      NativeSettings::default(),
      I18n::default(),
    )
    .with_data(UserData::default());
    app.window.size = Some(Size::new(1280.0, 800.0));
    app
  }

  fn playing() -> App {
    let mut app = app();
    app.player.current = Some(track());
    app.playback.is_playing = true;
    app.mark_resume_saved();
    app
  }

  fn with_lyrics() -> App {
    let mut app = playing();
    app.lyrics.lyrics = Some(Lyrics::parse(
      "[00:01.00]one\n[00:03.00]two\n[00:05.00]three\n[00:07.00]four",
      false,
    ));
    app.relayout();
    app
  }

  fn send(app: &mut App, message: VisualMessage) -> Vec<Effect> {
    app.update(Message::Settings(SettingsMessage::Visual(message)))
  }

  fn saved(effects: &[Effect]) -> bool {
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::SaveSettings(_)))
  }

  fn scratch_file(name: &str) -> (crate::test_temp::TempDir, PathBuf) {
    let dir = crate::test_temp::TempDir::new(&format!("app-prefs-visual-{name}"));
    let path = dir.join("native-settings.json");
    (dir, path)
  }

  const BOOL_DEFAULTS: [(VisualBool, bool); 4] = [
    (VisualBool::OnlineLyrics, true),
    (VisualBool::KaraokeWords, true),
    (VisualBool::MiniLyrics, false),
    (VisualBool::MiniOnTop, false),
  ];

  /// Key, bounds, step and default of the Riff setting.
  const INT_SPECS: [(VisualInt, i32, i32, i32, i32); 1] = [(VisualInt::BgBlur, 0, 40, 1, 0)];

  const CHOICE_DEFAULTS: [(VisualChoice, &str); 4] = [
    (VisualChoice::LyricsEase, "inout"),
    (VisualChoice::BarProgress, "straight"),
    (VisualChoice::BarCover, "normal"),
    (VisualChoice::BarViz, "off"),
  ];

  #[test]
  fn every_control_is_listed_once() {
    assert_eq!(VisualBool::ALL.len(), BOOL_DEFAULTS.len());
    assert!(
      VisualBool::ALL
        .iter()
        .all(|key| BOOL_DEFAULTS.iter().any(|(listed, _)| listed == key))
    );
    assert!(
      VisualInt::ALL
        .iter()
        .all(|key| INT_SPECS.iter().any(|(listed, ..)| listed == key))
    );
    assert!(
      VisualChoice::ALL
        .iter()
        .all(|key| CHOICE_DEFAULTS.iter().any(|(listed, _)| listed == key))
    );
  }

  #[test]
  fn the_defaults_are_the_defaults_of_riff() {
    let app = app();
    for (key, expected) in BOOL_DEFAULTS {
      assert_eq!(app.visual_bool(key), expected, "{key:?}");
    }
    for (key, _, _, _, expected) in INT_SPECS {
      assert_eq!(app.visual_int(key), expected, "{key:?}");
    }
    for (key, expected) in CHOICE_DEFAULTS {
      assert_eq!(app.visual_choice(key), expected, "{key:?}");
    }
  }

  #[test]
  fn bounds_and_steps_are_the_ones_of_the_page_of_riff() {
    for (key, low, high, step, default) in INT_SPECS {
      assert_eq!(key.range(), (low, high), "{key:?}");
      assert_eq!(key.step(), step, "{key:?}");
      assert!(
        (default - low) % step == 0,
        "{key:?}: the default is outside the slider grid"
      );
    }
  }

  #[test]
  fn sliders_stay_inside_their_bounds() {
    let mut app = app();
    for (key, low, high, ..) in INT_SPECS {
      send(&mut app, VisualMessage::Int(key, high + 500));
      assert_eq!(app.visual_int(key), high, "{key:?}");
      send(&mut app, VisualMessage::Int(key, low - 500));
      assert_eq!(app.visual_int(key), low, "{key:?}");
    }
  }

  #[test]
  fn a_slider_applies_at_once_and_writes_on_release() {
    let mut app = app();
    assert!(send(&mut app, VisualMessage::Int(VisualInt::BgBlur, 12)).is_empty());
    assert_eq!(app.settings.visual.bg_blur, 12);
    assert!(saved(
      &app.update(Message::Settings(SettingsMessage::CommitInt))
    ));
  }

  #[test]
  fn the_values_are_shown_with_their_unit() {
    assert_eq!(VisualInt::BgBlur.format(3), "3px");
  }

  #[test]
  fn every_switch_reads_back_and_persists() {
    for key in VisualBool::ALL {
      let mut app = app();
      let next = !app.visual_bool(key);
      let effects = send(&mut app, VisualMessage::Bool(key, next));
      assert_eq!(app.visual_bool(key), next, "{key:?}");
      assert!(saved(&effects), "{key:?} : {effects:?}");
      send(&mut app, VisualMessage::Bool(key, !next));
      assert_eq!(app.visual_bool(key), !next, "{key:?}");
    }
  }

  #[test]
  fn every_choice_offers_its_default_and_refuses_other_values() {
    for (key, default) in CHOICE_DEFAULTS {
      assert!(
        key.options().iter().any(|(value, _)| *value == default),
        "{key:?}"
      );
      let mut app = app();
      let effects = send(&mut app, VisualMessage::Choice(key, "inconnu".into()));
      assert!(effects.is_empty(), "{key:?}");
      assert_eq!(app.visual_choice(key), default, "{key:?}");
      for (value, _) in key.options() {
        assert!(
          saved(&send(&mut app, VisualMessage::Choice(key, (*value).into()))),
          "{key:?} {value}"
        );
        assert_eq!(app.visual_choice(key), *value);
      }
    }
  }

  #[test]
  fn the_choices_of_riff_are_all_there() {
    let values = |key: VisualChoice| {
      key
        .options()
        .iter()
        .map(|(value, _)| *value)
        .collect::<Vec<_>>()
    };
    assert_eq!(
      values(VisualChoice::LyricsEase),
      ["inout", "quad", "sine", "out", "outsine", "expo", "linear"]
    );
    assert_eq!(values(VisualChoice::BarViz), ["off", "small", "wide"]);
  }

  fn change_everything(app: &mut App) {
    for key in VisualBool::ALL {
      let next = !app.visual_bool(key);
      send(app, VisualMessage::Bool(key, next));
    }
    for (key, _, high, ..) in INT_SPECS {
      send(app, VisualMessage::Int(key, high));
    }
    for (key, default) in CHOICE_DEFAULTS {
      let other = key
        .options()
        .iter()
        .map(|(value, _)| *value)
        .find(|value| *value != default)
        .unwrap();
      send(app, VisualMessage::Choice(key, other.into()));
    }
  }

  #[test]
  fn every_control_survives_a_save_and_a_reload() {
    let mut app = app();
    let before = app.settings.visual.clone();
    change_everything(&mut app);
    assert_ne!(*app.settings.visual, *before);
    for key in VisualBool::ALL {
      assert_ne!(
        app.visual_bool(key),
        BOOL_DEFAULTS
          .iter()
          .find(|(listed, _)| *listed == key)
          .unwrap()
          .1,
        "{key:?}"
      );
    }
    let (_dir, path) = scratch_file("reload");
    app.settings.save(&path).unwrap();
    let loaded = NativeSettings::load_or_import(
      &path,
      &LegacyStorage::open(&path.with_file_name("absent.json")),
    );
    assert_eq!(*loaded.visual, *app.settings.visual);
  }

  #[test]
  fn an_unknown_key_of_the_visual_section_is_kept_on_save() {
    let (_dir, path) = scratch_file("unknown");
    std::fs::write(
      &path,
      r#"{ "visual": { "barWave": true, "futureKey": [1, 2] }, "otherFutureKey": 7 }"#,
    )
    .unwrap();
    let mut settings = NativeSettings::load_or_import(
      &path,
      &LegacyStorage::open(&path.with_file_name("absent.json")),
    );
    assert!(settings.visual.bar_wave);
    settings.visual.bg_blur = 9;
    settings.save(&path).unwrap();
    let written: serde_json::Value =
      serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(written["visual"]["futureKey"], serde_json::json!([1, 2]));
    assert_eq!(written["visual"]["bgBlur"], 9);
    assert_eq!(written["otherFutureKey"], 7);
  }

  #[test]
  fn the_karaoke_switch_lays_the_lyrics_out_again() {
    let mut app = with_lyrics();
    app.lyrics.active = Some(1);
    send(
      &mut app,
      VisualMessage::Bool(VisualBool::KaraokeWords, false),
    );
    assert_eq!(app.lyrics.active, None, "the layout was not redone");
  }

  #[test]
  fn the_next_lyrics_request_follows_the_online_switch() {
    let mut app = playing();
    send(
      &mut app,
      VisualMessage::Bool(VisualBool::OnlineLyrics, false),
    );
    let effects = app.load_lyrics();
    let Some(Effect::CoreJson { query, .. }) = effects.first() else {
      panic!("expected: lyrics request");
    };
    let value = |name: &str| {
      query
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
    };
    assert_eq!(value("online"), Some("0"));
  }

  fn first_scroll(app: &mut App) -> Option<crate::lyrics::scroll::ScrollAnimation> {
    app.playback.position = Duration::from_secs(5);
    app.animation_tick(Instant::now(), &[0; FREQ_BINS]);
    app.lyrics.animation
  }

  #[test]
  fn the_animation_curve_shapes_the_scroll() {
    let mut app = with_lyrics();
    send(
      &mut app,
      VisualMessage::Choice(VisualChoice::LyricsEase, "linear".into()),
    );
    let scroll = first_scroll(&mut app).unwrap();
    assert_eq!(scroll.easing, crate::lyrics::scroll::Easing::Linear);
  }

  #[test]
  fn the_bar_visualizer_asks_for_the_analyser_and_the_frames() {
    let mut app = playing();
    assert!(!app.visualizer_visible());
    send(
      &mut app,
      VisualMessage::Choice(VisualChoice::BarViz, "small".into()),
    );
    assert!(app.visualizer_visible());
    assert!(app.animation_needed());
    send(
      &mut app,
      VisualMessage::Choice(VisualChoice::BarViz, "off".into()),
    );
    assert!(!app.visualizer_visible());
  }

  #[test]
  fn the_blur_sliders_change_the_blurs_that_are_asked_for() {
    let mut app = playing();
    app.settings.visual.bg_url = "file:///D:/background.png".into();
    send(&mut app, VisualMessage::Int(VisualInt::BgBlur, 0));
    assert!(app.custom_bg_key().is_none());
    send(&mut app, VisualMessage::Int(VisualInt::BgBlur, 10));
    let ten = app.custom_bg_key().expect("blurred background requested");
    send(&mut app, VisualMessage::Int(VisualInt::BgBlur, 20));
    assert_ne!(app.custom_bg_key().unwrap(), ten);
  }

  #[test]
  fn a_picked_image_becomes_a_file_url_that_the_loader_reads_back() {
    let mut app = app();
    let path = std::env::temp_dir().join("background test.PNG");
    let effects = send(
      &mut app,
      VisualMessage::BackgroundPicked(Some(path.clone())),
    );
    assert!(saved(&effects));
    let url = app.settings.visual.bg_url.clone();
    assert!(url.starts_with("file:///"), "{url}");
    assert_eq!(origin_of(&url), Some(ImageOrigin::File(path)));
    assert_eq!(app.background_url(), Some(url.as_str()));
    assert!(saved(&send(&mut app, VisualMessage::ClearBackground)));
    assert!(app.settings.visual.bg_url.is_empty());
  }

  #[test]
  fn a_video_or_a_non_image_is_refused_with_a_message() {
    for name in [
      "clip.mp4",
      "clip.webm",
      "notes.txt",
      "sans-extension",
      "animation.gif",
    ] {
      let mut app = app();
      let effects = send(
        &mut app,
        VisualMessage::BackgroundPicked(Some(PathBuf::from(name))),
      );
      assert!(app.settings.visual.bg_url.is_empty(), "{name}");
      assert!(
        effects
          .iter()
          .any(|effect| matches!(effect, Effect::Toast(..))),
        "{name} : {effects:?}"
      );
      assert!(!saved(&effects), "{name}");
    }
  }

  #[test]
  fn cancelling_the_file_dialog_changes_nothing() {
    let mut app = app();
    assert!(send(&mut app, VisualMessage::BackgroundPicked(None)).is_empty());
    assert_eq!(
      *app.settings.visual,
      NativeSettings::default().visual.as_ref().clone()
    );
  }

  #[test]
  fn the_chosen_file_is_shown_by_its_name() {
    assert_eq!(media_label(""), "");
    let path = std::env::temp_dir().join("my background.jpg");
    let url = file_url(&path).unwrap();
    assert_eq!(media_label(&url), "my background.jpg");
    assert_eq!(
      media_label("https://exemple.org/a/b.png"),
      "https://exemple.org/a/b.png"
    );
  }

  #[test]
  fn choosing_a_file_opens_the_dialog() {
    let mut app = app();
    assert_eq!(
      send(&mut app, VisualMessage::PickBackground),
      [Effect::PickBackground]
    );
  }

  #[test]
  fn the_mini_lyrics_switch_opens_and_closes_the_window_and_remembers_it() {
    let mut app = app();
    let effects = send(&mut app, VisualMessage::Bool(VisualBool::MiniLyrics, true));
    assert!(
      effects
        .iter()
        .any(|effect| matches!(effect, Effect::OpenMini(_)))
    );
    assert!(app.lyrics.mini_open && app.settings.visual.mini_lyrics);
    assert!(
      send(&mut app, VisualMessage::Bool(VisualBool::MiniLyrics, true)).is_empty(),
      "already open"
    );
    let effects = send(&mut app, VisualMessage::Bool(VisualBool::MiniLyrics, false));
    assert!(effects.contains(&Effect::CloseMini));
    assert!(!app.lyrics.mini_open && !app.settings.visual.mini_lyrics);
  }

  fn translation_requests(effects: &[Effect]) -> Vec<serde_json::Value> {
    effects
      .iter()
      .filter_map(|effect| match effect {
        Effect::CoreJson {
          path: "/api/translate",
          body: Some(body),
          ..
        } => serde_json::from_str(body).ok(),
        _ => None,
      })
      .collect()
  }

  fn lyrics_arrive(app: &mut App) -> Vec<Effect> {
    app.lyrics.token = app.player.token;
    let tag = crate::ui::ReplyTag::Lyrics {
      token: app.lyrics.token,
    };
    app.lyrics_reply(
      &tag,
      Ok(serde_json::json!({ "success": true, "lyrics": "[00:01.00]one\n[00:03.00]two" })),
    )
  }

  fn consenting(mut app: App) -> App {
    app.lyrics.translation_enabled = true;
    app
  }

  #[test]
  fn the_translation_button_needs_the_consent_of_the_core_and_the_switch() {
    let mut app = app();
    assert!(!app.translation_available());
    app.settings.visual.tr_enabled = true;
    assert!(!app.translation_available(), "consent is missing");
    app.lyrics.translation_enabled = true;
    assert!(app.translation_available());
    app.settings.visual.tr_enabled = false;
    assert!(
      !app.translation_available(),
      "l'interrupteur de Riff manque"
    );
  }

  fn choose(app: &mut App, key: TextKey, value: &str) -> Vec<Effect> {
    app.update(Message::Settings(SettingsMessage::SetText(
      key,
      value.into(),
    )))
  }

  /// The consent writes and the language loads, in order.
  fn consent_effects(effects: &[Effect]) -> Vec<Effect> {
    effects
      .iter()
      .filter(|effect| matches!(effect, Effect::SetTranslation(_) | Effect::LoadLanguage(_)))
      .cloned()
      .collect()
  }

  #[test]
  fn choosing_a_translation_language_is_the_consent() {
    let mut app = playing();
    assert_eq!(app.text_pref(TextKey::TrLang), "off");
    lyrics_arrive(&mut app);
    let effects = choose(&mut app, TextKey::TrLang, "de");
    assert_eq!(consent_effects(&effects), [Effect::SetTranslation(true)]);
    assert_eq!(app.text_pref(TextKey::TrLang), "de");
    assert!(app.translation_available());
    assert!(saved(&effects));
    // Nothing is sent before the button of the lyrics.
    assert!(translation_requests(&effects).is_empty());
    assert_eq!(
      translation_requests(&app.update_lyrics(LyricsMessage::ToggleTranslate)).len(),
      1
    );
  }

  #[test]
  fn choosing_an_interface_language_to_translate_is_the_consent_for_the_interface_only() {
    for lang in ["en", "fr", "ru", "uk"] {
      let mut app = playing();
      let effects = choose(&mut app, TextKey::UiLang, lang);
      assert_eq!(
        consent_effects(&effects),
        [Effect::LoadLanguage(lang.into())],
        "{lang}"
      );
      assert!(!app.lyrics.translation_enabled);
    }
    let mut app = playing();
    // A switch left on without consent by an older version: the lyrics stay off.
    app.settings.visual.tr_enabled = true;
    let effects = choose(&mut app, TextKey::UiLang, "de");
    assert_eq!(
      consent_effects(&effects),
      [
        Effect::SetTranslation(true),
        Effect::LoadLanguage("de".into())
      ]
    );
    assert_eq!(app.text_pref(TextKey::TrLang), "off");
    assert!(!app.translation_available());
  }

  #[test]
  fn the_consent_is_withdrawn_once_nothing_needs_it() {
    let mut app = playing();
    lyrics_arrive(&mut app);
    choose(&mut app, TextKey::TrLang, "de");
    app.update_lyrics(LyricsMessage::ToggleTranslate);
    app.lyrics.translations = Some(vec!["eins".into(), "zwei".into()]);
    let effects = choose(&mut app, TextKey::TrLang, "off");
    assert_eq!(consent_effects(&effects), [Effect::SetTranslation(false)]);
    assert!(!app.lyrics.translate_on && app.lyrics.translations.is_none());
    assert!(!app.translation_available());
    assert_eq!(app.text_pref(TextKey::TrLang), "off");

    // The interface still needs it.
    choose(&mut app, TextKey::UiLang, "de");
    choose(&mut app, TextKey::TrLang, "de");
    let effects = choose(&mut app, TextKey::TrLang, "off");
    assert_eq!(consent_effects(&effects), []);
    assert!(app.lyrics.translation_enabled);
    let effects = choose(&mut app, TextKey::UiLang, "fr");
    assert_eq!(
      consent_effects(&effects),
      [
        Effect::SetTranslation(false),
        Effect::LoadLanguage("fr".into())
      ]
    );

    // The lyrics still need it.
    choose(&mut app, TextKey::UiLang, "de");
    choose(&mut app, TextKey::TrLang, "de");
    let effects = choose(&mut app, TextKey::UiLang, "en");
    assert_eq!(
      consent_effects(&effects),
      [Effect::LoadLanguage("en".into())]
    );
    assert!(app.translation_available());
  }

  #[test]
  fn a_profile_with_the_translation_off_sends_nothing_after_the_update() {
    let mut app = playing();
    // What an older version could leave: the lyrics switches on, the consent never given.
    app.settings = serde_json::from_value(serde_json::json!({
      "uiLang": "ru",
      "trLang": "de",
      "visual": { "trEnabled": true, "trAuto": true }
    }))
    .unwrap();
    assert_eq!(app.text_pref(TextKey::TrLang), "off");
    let mut effects = lyrics_arrive(&mut app);
    effects.extend(app.update_lyrics(LyricsMessage::ToggleTranslate));
    assert!(translation_requests(&effects).is_empty(), "{effects:?}");
    assert!(consent_effects(&effects).is_empty(), "{effects:?}");
    assert!(!app.lyrics.translation_enabled && !app.lyrics.translate_on);
  }

  #[test]
  fn an_unlisted_translation_language_changes_nothing() {
    let mut app = playing();
    assert!(choose(&mut app, TextKey::TrLang, "tlh").is_empty());
    assert!(!app.lyrics.translation_enabled);
  }

  #[test]
  fn changing_the_language_while_translating_asks_again_in_the_new_language() {
    let mut app = consenting(playing());
    app.settings.visual.tr_enabled = true;
    lyrics_arrive(&mut app);
    app.update_lyrics(LyricsMessage::ToggleTranslate);
    let effects = app.update(Message::Settings(SettingsMessage::SetText(
      crate::prefs::TextKey::TrLang,
      "uk".into(),
    )));
    assert_eq!(
      translation_requests(&effects),
      [serde_json::json!({ "texts": ["one", "two"], "targetLang": "uk" })]
    );
    assert!(saved(&effects));
    app.lyrics.translate_on = false;
    let effects = app.update(Message::Settings(SettingsMessage::SetText(
      crate::prefs::TextKey::TrLang,
      "de".into(),
    )));
    assert!(
      translation_requests(&effects).is_empty(),
      "nothing to restart when translation is off"
    );
  }

  #[test]
  fn the_mini_window_can_stay_on_top() {
    let mut app = app();
    let effects = send(&mut app, VisualMessage::Bool(VisualBool::MiniOnTop, true));
    assert!(effects.contains(&Effect::MiniLevel(true)));
    assert!(app.settings.visual.mini_window.always_on_top);
    assert!(send(&mut app, VisualMessage::Bool(VisualBool::MiniOnTop, true)).is_empty());
    assert!(
      send(&mut app, VisualMessage::Bool(VisualBool::MiniOnTop, false))
        .contains(&Effect::MiniLevel(false))
    );
  }
}
