//! Sound settings: effects, equalizer, HQ, presets and audio output. The view is in `screens/audio_window.rs`.

use crate::app::{App, Effect};
use crate::settings::LegacyStorage;
use crate::track_sound::TrackSound;
use crate::visuals::settings::TvkStyle;
use crate::widgets::toast::ToastKind;
use riff_audio::output::DeviceInfo;
use riff_audio::{AudioSettings, EqGains, HqEngine, HqSettings};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::{Duration, Instant};

/// Duration of the transition between two presets (`applyPreset`).
pub const TWEEN: Duration = Duration::from_millis(400);
/// Step of the transition.
pub const TWEEN_TICK: Duration = Duration::from_millis(16);
pub(crate) const DEFAULT_PRESET: &str = "p_default";

/// Slider bounds of `#audio-settings-modal`.
pub const SPEED_RANGE: (f32, f32) = (0.5, 2.0);
pub const PITCH_RANGE: (f32, f32) = (-12.0, 12.0);
pub const VOLUME_RANGE: (f32, f32) = (0.0, 2.0);
pub const EFFECT_RANGE: (f32, f32) = (0.0, 100.0);
pub const EQ_RANGE: (f32, f32) = (-12.0, 12.0);
pub const HQ_RANGE: (f32, f32) = (-50.0, 50.0);

/// Gain of each of the ten bands for 1 dB of each slider of [`Eq3`]: least squares at the ten frequencies, within
/// 0.9 dB of the old curve up to 12 kHz at ±12 dB.
const LOW_IN_BANDS: [f32; 10] = [0.80, 0.58, 0.62, 0.09, -0.05, 0.0, 0.0, 0.0, 0.0, 0.0];
const MID_IN_BANDS: [f32; 10] = [0.0, 0.0, 0.0, 0.0, 0.09, 0.95, 0.09, 0.0, 0.0, 0.0];
const HIGH_IN_BANDS: [f32; 10] = [0.0, 0.0, 0.0, 0.0, 0.0, -0.01, -0.07, 0.32, 0.78, 0.91];

/// `eq` of `audioSettings`: the three sliders of Riff. No longer shown: [`Sound::clamped`] turns them into bands.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Eq3 {
  pub low: f32,
  pub mid: f32,
  pub high: f32,
}

/// `audioSettings` from Riff, same field names.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Sound {
  pub speed: f32,
  pub speed_pitch: f32,
  pub pitch: f32,
  pub reverb: f32,
  pub distortion: f32,
  pub volume: f32,
  pub echo: f32,
  pub muffled: f32,
  pub rain: f32,
  pub vinyl: f32,
  pub eq: Eq3,
  pub eq_bands: [f32; 10],
}

impl Default for Sound {
  fn default() -> Self {
    Self {
      speed: 1.0,
      speed_pitch: 1.0,
      pitch: 0.0,
      reverb: 0.0,
      distortion: 0.0,
      volume: 1.0,
      echo: 0.0,
      muffled: 0.0,
      rain: 0.0,
      vinyl: 0.0,
      eq: Eq3::default(),
      eq_bands: [0.0; 10],
    }
  }
}

fn bounded(value: f32, (low, high): (f32, f32), default: f32) -> f32 {
  if value.is_finite() {
    value.clamp(low, high)
  } else {
    default
  }
}

impl Sound {
  /// Values clamped to the slider bounds, a non-finite value falling back to the default; `eq` folded into the bands.
  /// Every sound read from a file or a peer goes through here.
  #[must_use]
  pub fn clamped(mut self) -> Self {
    self.speed = bounded(self.speed, SPEED_RANGE, 1.0);
    self.speed_pitch = bounded(self.speed_pitch, SPEED_RANGE, 1.0);
    self.pitch = bounded(self.pitch, PITCH_RANGE, 0.0);
    self.volume = bounded(self.volume, VOLUME_RANGE, 1.0);
    self.reverb = bounded(self.reverb, EFFECT_RANGE, 0.0);
    self.distortion = bounded(self.distortion, EFFECT_RANGE, 0.0);
    self.echo = bounded(self.echo, EFFECT_RANGE, 0.0);
    self.muffled = bounded(self.muffled, EFFECT_RANGE, 0.0);
    self.rain = bounded(self.rain, EFFECT_RANGE, 0.0);
    self.vinyl = bounded(self.vinyl, EFFECT_RANGE, 0.0);
    self.eq.low = bounded(self.eq.low, EQ_RANGE, 0.0);
    self.eq.mid = bounded(self.eq.mid, EQ_RANGE, 0.0);
    self.eq.high = bounded(self.eq.high, EQ_RANGE, 0.0);
    self.eq_bands = self.eq_bands.map(|band| bounded(band, EQ_RANGE, 0.0));
    self.fold_eq3();
    self
  }

  /// Adds `eq` to the ten bands, on the step of their sliders, and zeroes it: a second call changes nothing.
  fn fold_eq3(&mut self) {
    if self.eq == Eq3::default() {
      return;
    }
    let Eq3 { low, mid, high } = std::mem::take(&mut self.eq);
    let weights = LOW_IN_BANDS.iter().zip(MID_IN_BANDS).zip(HIGH_IN_BANDS);
    for (band, ((l, m), h)) in self.eq_bands.iter_mut().zip(weights) {
      let sum = *band + low * l + mid * m + high * h;
      // `+ 0.0` turns a `-0.0` into `0.0`.
      *band = sum.clamp(EQ_RANGE.0, EQ_RANGE.1).round() + 0.0;
    }
  }

  /// Engine settings.
  #[must_use]
  pub const fn to_engine(&self) -> AudioSettings {
    AudioSettings {
      speed: self.speed,
      speed_pitch: self.speed_pitch,
      pitch: self.pitch,
      reverb: self.reverb,
      distortion: self.distortion,
      volume: self.volume,
      echo: self.echo,
      muffled: self.muffled,
      rain: self.rain,
      vinyl: self.vinyl,
      eq: EqGains {
        low: self.eq.low,
        mid: self.eq.mid,
        high: self.eq.high,
        bands: self.eq_bands,
      },
    }
  }

  /// `normalizePreset`: `settings` or `values`, `pitchSemitones` for `pitch`, `gain` for `volume`.
  fn from_legacy(value: &Value) -> Self {
    let source = value
      .get("settings")
      .or_else(|| value.get("values"))
      .unwrap_or(value);
    let number = |key: &str, default: f32| {
      source
        .get(key)
        .and_then(Value::as_f64)
        .map_or(default, |n| n as f32)
    };
    let eq = source.get("eq").cloned().unwrap_or(Value::Null);
    let band = |key: &str| {
      eq.get(key)
        .and_then(Value::as_f64)
        .map_or(0.0, |n| n as f32)
    };
    let mut bands = [0.0; 10];
    if let Some(list) = source.get("eqBands").and_then(Value::as_array)
      && list.len() == 10
    {
      for (slot, item) in bands.iter_mut().zip(list) {
        *slot = item.as_f64().map_or(0.0, |n| n as f32);
      }
    }
    Self {
      speed: number("speed", 1.0),
      speed_pitch: number("speedPitch", 1.0),
      pitch: source
        .get("pitch")
        .and_then(Value::as_f64)
        .map_or_else(|| number("pitchSemitones", 0.0), |n| n as f32),
      reverb: number("reverb", 0.0),
      distortion: number("distortion", 0.0),
      volume: source
        .get("volume")
        .and_then(Value::as_f64)
        .map_or_else(|| number("gain", 1.0), |n| n as f32),
      echo: number("echo", 0.0),
      muffled: number("muffled", 0.0),
      rain: number("rain", 0.0),
      vinyl: number("vinyl", 0.0),
      eq: Eq3 {
        low: band("low"),
        mid: band("mid"),
        high: band("high"),
      },
      eq_bands: bands,
    }
    .clamped()
  }

  /// `tweenSettings`: `progress` goes from 0 to 1, curve `k * k * (3 - 2 * k)`.
  #[must_use]
  pub fn tweened(&self, to: &Self, progress: f32) -> Self {
    let k = progress.clamp(0.0, 1.0);
    let e = k * k * (3.0 - 2.0 * k);
    let mix = |a: f32, b: f32| a + (b - a) * e;
    let mut bands = self.eq_bands;
    for (band, target) in bands.iter_mut().zip(to.eq_bands) {
      *band = mix(*band, target);
    }
    Self {
      speed: mix(self.speed, to.speed),
      speed_pitch: mix(self.speed_pitch, to.speed_pitch),
      pitch: mix(self.pitch, to.pitch),
      reverb: mix(self.reverb, to.reverb),
      distortion: mix(self.distortion, to.distortion),
      volume: mix(self.volume, to.volume),
      echo: mix(self.echo, to.echo),
      muffled: mix(self.muffled, to.muffled),
      rain: mix(self.rain, to.rain),
      vinyl: mix(self.vinyl, to.vinyl),
      eq: Eq3 {
        low: mix(self.eq.low, to.eq.low),
        mid: mix(self.eq.mid, to.eq.mid),
        high: mix(self.eq.high, to.eq.high),
      },
      eq_bands: bands,
    }
  }
}

/// `riff_hq_settings`: the `preset` field of Riff has no effect on the sound, it is kept.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Hq {
  pub engine: String,
  pub preset: String,
  pub vocal: f32,
  pub air: f32,
  pub bass: f32,
}

impl Default for Hq {
  fn default() -> Self {
    Self {
      engine: HQ_ENGINES[0].0.to_string(),
      preset: "studio".to_string(),
      vocal: 0.0,
      air: 0.0,
      bass: 0.0,
    }
  }
}

/// HQ engines: stored value and label.
pub const HQ_ENGINES: [(&str, &str); 3] = [
  ("hqmusic-3", "hqmusic-3 (Harmonic Restorer)"),
  ("glyphs-7B", "glyphs-7B (High-End Upscaler)"),
  ("fyro1.1", "fyro1.1 (Dynamic Depth)"),
];

impl Hq {
  /// Values clamped to the slider bounds. A non-finite value falls back to the default.
  #[must_use]
  pub fn clamped(mut self) -> Self {
    for value in [&mut self.vocal, &mut self.air, &mut self.bass] {
      *value = bounded(*value, HQ_RANGE, 0.0);
    }
    self
  }

  /// Engine settings.
  #[must_use]
  pub fn to_engine(&self) -> HqSettings {
    HqSettings {
      engine: match self.engine.as_str() {
        "glyphs-7B" => HqEngine::Glyphs7B,
        "fyro1.1" => HqEngine::Fyro11,
        _ => HqEngine::HqMusic3,
      },
      bass: self.bass.clamp(HQ_RANGE.0, HQ_RANGE.1),
      vocal: self.vocal.clamp(HQ_RANGE.0, HQ_RANGE.1),
      air: self.air.clamp(HQ_RANGE.0, HQ_RANGE.1),
    }
  }
}

/// Sound preset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Preset {
  pub id: String,
  pub name: String,
  pub settings: Sound,
}

impl Preset {
  fn from_legacy(value: &Value) -> Option<Self> {
    let id = value.get("id")?.as_str()?.to_string();
    let name = value
      .get("name")
      .and_then(Value::as_str)
      .filter(|name| !name.is_empty())
      .unwrap_or("preset")
      .to_string();
    Some(Self {
      id,
      name,
      settings: Sound::from_legacy(value),
    })
  }
}

fn preset(id: &str, name: &str, settings: Sound) -> Preset {
  Preset {
    id: id.to_string(),
    name: name.to_string(),
    settings,
  }
}

/// Seven presets of Riff (`defaultPresets`, `app.js:651`), then the two added by riff-rs.
#[must_use]
pub fn default_presets() -> Vec<Preset> {
  let base = Sound::default();
  vec![
    preset(DEFAULT_PRESET, "Default", base),
    preset(
      "p_speedup",
      "Speed up (orig pitch)",
      Sound {
        speed: 1.35,
        ..base
      },
    ),
    preset(
      "p_speedup_pitch",
      "Speed up",
      Sound {
        speed_pitch: 1.30,
        ..base
      },
    ),
    preset(
      "p_slowed",
      "Slowed + reverb",
      Sound {
        speed_pitch: 0.82,
        reverb: 65.0,
        echo: 15.0,
        ..base
      },
    ),
    preset(
      "p_nightcore",
      "Nightcore",
      Sound {
        speed_pitch: 1.25,
        reverb: 20.0,
        ..base
      },
    ),
    preset(
      "p_distortion",
      "Distortion",
      Sound {
        distortion: 75.0,
        volume: 1.25,
        ..base
      },
    ),
    preset(
      "p_bathroom",
      "Party bathroom",
      Sound {
        muffled: 85.0,
        reverb: 18.0,
        volume: 1.15,
        ..base
      },
    ),
    preset(
      "p_slowed_plain",
      "Slowed",
      Sound {
        speed_pitch: 0.85,
        ..base
      },
    ),
    preset(
      "p_slowed_rain",
      "Slowed + reverb + rain",
      Sound {
        speed_pitch: 0.82,
        reverb: 65.0,
        echo: 15.0,
        rain: 45.0,
        ..base
      },
    ),
  ]
}

/// The id is that of a default preset: only those have meaning for the other participants of a jam.
#[must_use]
pub fn is_default_preset(id: &str) -> bool {
  default_presets().iter().any(|preset| preset.id == id)
}

/// Sound settings of `native-settings.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SoundPrefs {
  pub audio: Sound,
  pub hq: Hq,
  pub hq_enabled: bool,
  pub active_preset: String,
  pub custom_presets: Vec<Preset>,
  pub output_device: Option<String>,
  pub connected_audio: bool,
  /// Keys this version does not know, kept on write.
  #[serde(flatten)]
  pub extra: serde_json::Map<String, Value>,
}

impl Default for SoundPrefs {
  fn default() -> Self {
    Self {
      audio: Sound::default(),
      hq: Hq::default(),
      hq_enabled: false,
      active_preset: DEFAULT_PRESET.to_string(),
      custom_presets: Vec::new(),
      output_device: None,
      connected_audio: true,
      extra: serde_json::Map::new(),
    }
  }
}

impl SoundPrefs {
  /// Sounds read from a file: see [`Sound::clamped`].
  pub(crate) fn bound(&mut self) {
    self.audio = self.audio.clamped();
    for preset in &mut self.custom_presets {
      preset.settings = preset.settings.clamped();
    }
  }

  /// Riff keys: `riff_audio_settings`, `riff_hq_settings`, `riff_hq_enabled`, `riff_active_preset`,
  /// `devsize_custom_presets`, `riff_audio_output_device`, `riff_adv_connected_audio`.
  #[must_use]
  pub fn imported_from(storage: &LegacyStorage) -> Self {
    let text = |key: &str| storage.get(key).and_then(Value::as_str);
    let json = |key: &str| text(key).and_then(|raw| serde_json::from_str::<Value>(raw).ok());
    let defaults = Self::default();
    let presets = json("devsize_custom_presets").and_then(|value| {
      value
        .as_array()
        .map(|items| items.iter().filter_map(Preset::from_legacy).collect())
    });
    let hq = json("riff_hq_settings").and_then(|value| serde_json::from_value::<Hq>(value).ok());
    Self {
      audio: json("riff_audio_settings").map_or(defaults.audio, |value| Sound::from_legacy(&value)),
      hq: hq.map_or(defaults.hq, Hq::clamped),
      hq_enabled: text("riff_hq_enabled") == Some("1"),
      active_preset: text("riff_active_preset").map_or(defaults.active_preset, str::to_string),
      custom_presets: presets.unwrap_or_default(),
      output_device: text("riff_audio_output_device")
        .filter(|id| *id != "default")
        .map(str::to_string),
      connected_audio: text("riff_adv_connected_audio") != Some("false"),
      extra: serde_json::Map::new(),
    }
  }
}

/// Tabs of the audio window (`data-audio-tab`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AudioTab {
  Enhance,
  #[default]
  Tempo,
  Effects,
  Equalizer,
  Sleep,
  /// Not in Riff: audio output, fade and presets, after the five Riff tabs.
  Output,
}

impl AudioTab {
  pub const ALL: [Self; 6] = [
    Self::Enhance,
    Self::Tempo,
    Self::Effects,
    Self::Equalizer,
    Self::Sleep,
    Self::Output,
  ];

  #[must_use]
  pub const fn label(self) -> &'static str {
    match self {
      Self::Enhance => "Enhancer",
      Self::Tempo => "Speed & Pitch",
      Self::Effects => "Audio FX",
      Self::Equalizer => "Equalizer",
      Self::Output => "Output",
      Self::Sleep => "Sleep",
    }
  }
}

/// Fade duration of the sleep timer (`fadeOutAndPause`).
pub const SLEEP_FADE: Duration = Duration::from_secs(4);
/// Ramp that restores the master gain after the pause: `set_volume` would be ignored while the engine fade lasts.
const SLEEP_RESTORE: f32 = 0.05;
/// Offered durations, in minutes.
pub const SLEEP_MINUTES: [u32; 4] = [15, 30, 45, 60];

/// `state.sleepTimer`: in memory only.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SleepTimer {
  #[default]
  Off,
  Minutes {
    minutes: u32,
    ends_at: Instant,
  },
  EndOfTrack,
}

/// Bouton de l'onglet Sleep (`data-sleep-minutes`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SleepChoice {
  Minutes(u32),
  EndOfTrack,
  Off,
}

impl SleepTimer {
  /// Status text: `Off`, `m:ss` or `End of track` (`updateSleepTimerUI`).
  #[must_use]
  pub fn status(self, now: Instant, translate: impl Fn(&str) -> String) -> String {
    match self {
      Self::Off => translate("Off"),
      Self::EndOfTrack => translate("End of track"),
      Self::Minutes { ends_at, .. } => {
        let left = ends_at.saturating_duration_since(now).as_secs();
        format!("{}:{:02}", left / 60, left % 60)
      }
    }
  }

  /// The `choice` button is the one of the running sleep timer.
  #[must_use]
  pub fn selects(self, choice: SleepChoice) -> bool {
    match (self, choice) {
      (Self::Off, SleepChoice::Off) | (Self::EndOfTrack, SleepChoice::EndOfTrack) => true,
      (Self::Minutes { minutes, .. }, SleepChoice::Minutes(chosen)) => minutes == chosen,
      _ => false,
    }
  }
}

/// Effect field set by a slider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundField {
  Speed,
  SpeedPitch,
  Pitch,
  Volume,
  Reverb,
  Distortion,
  Echo,
  Muffled,
  Rain,
  Vinyl,
  Band(usize),
  HqVocal,
  HqAir,
  HqBass,
}

impl SoundField {
  /// Slider bounds and step.
  #[must_use]
  pub const fn range(self) -> (f32, f32, f32) {
    match self {
      Self::Speed | Self::SpeedPitch => (SPEED_RANGE.0, SPEED_RANGE.1, 0.05),
      Self::Pitch => (PITCH_RANGE.0, PITCH_RANGE.1, 1.0),
      Self::Volume => (VOLUME_RANGE.0, VOLUME_RANGE.1, 0.01),
      Self::Reverb | Self::Distortion | Self::Echo | Self::Muffled | Self::Rain | Self::Vinyl => {
        (EFFECT_RANGE.0, EFFECT_RANGE.1, 1.0)
      }
      Self::Band(_) => (EQ_RANGE.0, EQ_RANGE.1, 1.0),
      Self::HqVocal | Self::HqAir | Self::HqBass => (HQ_RANGE.0, HQ_RANGE.1, 1.0),
    }
  }
}

/// Ready-made curves of the equalizer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EqCurve {
  Flat,
  Bass,
  Vocal,
  Bright,
  /// Less bass, for the neighbours.
  Night,
}

impl EqCurve {
  pub const ALL: [Self; 5] = [
    Self::Flat,
    Self::Bass,
    Self::Vocal,
    Self::Bright,
    Self::Night,
  ];

  /// Translation key. Not "Bright": that key already is the brightness of the theme.
  #[must_use]
  pub const fn label(self) -> &'static str {
    match self {
      Self::Flat => "Flat",
      Self::Bass => "Bass",
      Self::Vocal => "Vocal",
      Self::Bright => "Crisp",
      Self::Night => "Night",
    }
  }

  /// Gains in dB, from 32 Hz to 16 kHz.
  #[must_use]
  pub const fn bands(self) -> [f32; 10] {
    match self {
      Self::Flat => [0.0; 10],
      Self::Bass => [4.0, 4.0, 3.0, 1.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
      Self::Vocal => [-3.0, -2.0, -1.0, 1.0, 2.0, 3.0, 3.0, 2.0, 0.0, -1.0],
      Self::Bright => [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 3.0, 4.0, 4.0],
      Self::Night => [-6.0, -5.0, -3.0, -1.0, 0.0, 1.0, 1.0, 0.0, -2.0, -3.0],
    }
  }
}

/// Preset name input: new, or renaming of `id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresetEdit {
  pub id: Option<String>,
  pub name: String,
}

/// Transition in progress between two presets.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tween {
  pub from: Sound,
  pub to: Sound,
  pub elapsed: Duration,
}

/// State of the audio window and its current settings.
#[derive(Debug, Clone, Default)]
pub struct AudioUi {
  pub tab: AudioTab,
  pub live: Sound,
  /// Set while the current track has a sound of its own, see [`crate::track_sound`].
  pub track: Option<TrackSound>,
  pub tween: Option<Tween>,
  pub edit: Option<PresetEdit>,
  pub devices: Vec<DeviceInfo>,
  pub sleep: SleepTimer,
  /// Number of the current deadline: an older deadline is ignored.
  pub sleep_generation: u64,
  /// Opening, closing, tab switch and timer point (`styles.css:7585-7592`, `7679`, `9887`).
  pub motion: crate::motion::AudioMotion,
}

/// Messages of the audio window.
#[derive(Debug, Clone)]
pub enum AudioMessage {
  Open,
  Tab(AudioTab),
  Set(SoundField, f32),
  Commit,
  ToggleHq(bool),
  HqEngine(String),
  ApplyPreset(String),
  /// Pill of the current track: its sound only.
  TrackPreset(String),
  /// "Keep for this track".
  PinTrackSound,
  TweenTick,
  NewPreset,
  RenamePreset(String),
  PresetName(String),
  PresetSave,
  PresetCancel,
  DeletePreset(String),
  /// Pill of the equalizer: its ten bands.
  Curve(EqCurve),
  /// `#btn-reset-audio`: settings, HQ, active preset and normalization reset to defaults.
  ResetAll,
  Devices(Vec<DeviceInfo>),
  Device(Option<String>),
  Sleep(SleepChoice),
  /// Deadline of the given generation.
  SleepDue(u64),
  /// End of the fade: pause, then gain restored.
  SleepFaded,
  /// Refreshes the displayed countdown.
  SleepTick,
}

impl App {
  /// Default presets, then user presets.
  #[must_use]
  pub fn all_presets(&self) -> Vec<Preset> {
    default_presets()
      .into_iter()
      .chain(self.settings.sound.custom_presets.iter().cloned())
      .collect()
  }

  /// Curve whose ten gains are exactly in place.
  #[must_use]
  pub fn active_curve(&self) -> Option<EqCurve> {
    let bands = self.ui.audio.live.eq_bands;
    EqCurve::ALL
      .into_iter()
      .find(|curve| curve.bands() == bands)
  }

  /// Valeur d'un curseur de son.
  #[must_use]
  pub fn sound_value(&self, field: SoundField) -> f32 {
    let live = &self.ui.audio.live;
    let hq = &self.settings.sound.hq;
    match field {
      SoundField::Speed => live.speed,
      SoundField::SpeedPitch => live.speed_pitch,
      SoundField::Pitch => live.pitch,
      SoundField::Volume => live.volume,
      SoundField::Reverb => live.reverb,
      SoundField::Distortion => live.distortion,
      SoundField::Echo => live.echo,
      SoundField::Muffled => live.muffled,
      SoundField::Rain => live.rain,
      SoundField::Vinyl => live.vinyl,
      SoundField::Band(index) => live.eq_bands.get(index).copied().unwrap_or(0.0),
      SoundField::HqVocal => hq.vocal,
      SoundField::HqAir => hq.air,
      SoundField::HqBass => hq.bass,
    }
  }

  /// `loadSoundSettings`: the sound of the last session.
  pub(crate) fn startup_sound(&mut self) -> Vec<Effect> {
    self.ui.audio.track = None;
    self.ui.audio.tween = None;
    self.ui.audio.live = self.settings.sound.audio;
    let mut effects = Vec::new();
    if self.ui.audio.live != Sound::default() {
      effects.push(Effect::AudioSound(Box::new(self.ui.audio.live.to_engine())));
    }
    if self.settings.sound.hq_enabled {
      effects.push(self.hq_effect());
    }
    if let Some(id) = self.settings.sound.output_device.clone() {
      effects.push(Effect::AudioDevice(Some(id)));
    }
    if self.settings.visual.tvk.vocals != TvkStyle::default().vocals {
      effects.push(self.vocal_cut_effect());
    }
    effects
  }

  /// Settings replaced as a whole while the engine runs: it no longer holds the defaults, everything is sent.
  pub(crate) fn replaced_sound(&mut self) -> Vec<Effect> {
    let _ = self.startup_sound();
    let mut effects = vec![
      Effect::AudioMix(self.data.volume, self.data.muted),
      Effect::AudioSound(Box::new(self.ui.audio.live.to_engine())),
      self.hq_effect(),
      self.vocal_cut_effect(),
    ];
    effects.extend(self.sync_track_sound());
    effects
  }

  fn hq_effect(&self) -> Effect {
    Effect::AudioHq(
      self.settings.sound.hq_enabled,
      self.settings.sound.hq.to_engine(),
    )
  }

  /// Sound to write to disk: the personal sound during a jam (an effect received from the jam is never saved),
  /// the general sound otherwise (never that of a track).
  fn personal_sound(&mut self) -> Sound {
    let live = self.ui.audio.live;
    let general = self.general_sound();
    match self.jam.as_mut().and_then(|jam| jam.personal.as_mut()) {
      Some(personal) => {
        personal.volume = live.volume;
        personal.eq = live.eq;
        personal.eq_bands = live.eq_bands;
        *personal
      }
      None => general,
    }
  }

  pub(crate) fn persist_sound(&mut self) -> Vec<Effect> {
    self.settings.sound.audio = self.personal_sound();
    vec![Effect::SaveSettings(Box::new(self.settings.clone()))]
  }

  /// Moves the current sound to `target`, with the 400 ms transition if `smooth`.
  /// Nothing is saved: a jam's sound must not reach the disk.
  pub(crate) fn move_sound_to(&mut self, target: Sound, smooth: bool) -> Vec<Effect> {
    let audio = &mut self.ui.audio;
    if audio.live == target {
      audio.tween = None;
      return Vec::new();
    }
    if audio.tween.is_some_and(|tween| tween.to == target) {
      return Vec::new();
    }
    if smooth {
      audio.tween = Some(Tween {
        from: audio.live,
        to: target,
        elapsed: Duration::ZERO,
      });
      return Vec::new();
    }
    audio.tween = None;
    audio.live = target;
    vec![Effect::AudioSound(Box::new(target.to_engine()))]
  }

  /// Current sound without a transition in progress: the target value if a transition is running.
  pub(crate) fn settled_sound(&mut self) -> Sound {
    if let Some(tween) = self.ui.audio.tween.take() {
      self.ui.audio.live = tween.to;
    }
    self.ui.audio.live
  }

  /// Active preset: the jam's during a jam, the settings' otherwise.
  #[must_use]
  pub fn active_preset(&self) -> &str {
    match self.jam.as_ref() {
      Some(jam) => jam
        .shared
        .as_ref()
        .and_then(|shared| shared.preset.as_deref())
        .unwrap_or_default(),
      None => &self.settings.sound.active_preset,
    }
  }

  fn set_sound(&mut self, field: SoundField, value: f32) -> Vec<Effect> {
    let (low, high, _) = field.range();
    let value = if value.is_finite() {
      value.clamp(low, high)
    } else {
      return Vec::new();
    };
    let hq = matches!(
      field,
      SoundField::HqVocal | SoundField::HqAir | SoundField::HqBass
    );
    if !hq {
      // The slider starts from the target value: an intermediate effect of the jam or of a track is never kept.
      self.settled_sound();
    }
    let live = &mut self.ui.audio.live;
    match field {
      SoundField::Speed => live.speed = value,
      SoundField::SpeedPitch => live.speed_pitch = value,
      SoundField::Pitch => live.pitch = value,
      SoundField::Volume => live.volume = value,
      SoundField::Reverb => live.reverb = value,
      SoundField::Distortion => live.distortion = value,
      SoundField::Echo => live.echo = value,
      SoundField::Muffled => live.muffled = value,
      SoundField::Rain => live.rain = value,
      SoundField::Vinyl => live.vinyl = value,
      SoundField::Band(index) => {
        if let Some(band) = live.eq_bands.get_mut(index) {
          *band = value;
        }
      }
      SoundField::HqVocal => self.settings.sound.hq.vocal = value,
      SoundField::HqAir => self.settings.sound.hq.air = value,
      SoundField::HqBass => self.settings.sound.hq.bass = value,
    }
    if hq {
      return vec![self.hq_effect()];
    }
    self.adjust_track_sound();
    vec![Effect::AudioSound(Box::new(self.ui.audio.live.to_engine()))]
  }

  fn apply_preset(&mut self, id: &str) -> Vec<Effect> {
    let Some(preset) = self
      .all_presets()
      .into_iter()
      .find(|preset| preset.id == id)
    else {
      return Vec::new();
    };
    if self.jam.is_some() {
      return self.jam_apply_preset(&preset);
    }
    let mut effects = self.forget_track_sound();
    id.clone_into(&mut self.settings.sound.active_preset);
    self.ui.audio.tween = Some(Tween {
      from: self.ui.audio.live,
      to: preset.settings,
      elapsed: Duration::ZERO,
    });
    effects.push(Effect::SaveSettings(Box::new(self.settings.clone())));
    effects
  }

  fn tween_tick(&mut self) -> Vec<Effect> {
    let Some(tween) = &mut self.ui.audio.tween else {
      return Vec::new();
    };
    tween.elapsed += TWEEN_TICK;
    let progress = tween.elapsed.as_secs_f32() / TWEEN.as_secs_f32();
    let current = tween.from.tweened(&tween.to, progress);
    let done = progress >= 1.0;
    self.ui.audio.live = if done { tween.to } else { current };
    let mut effects = vec![Effect::AudioSound(Box::new(self.ui.audio.live.to_engine()))];
    if done {
      self.ui.audio.tween = None;
      effects.extend(self.persist_sound());
    }
    effects
  }

  fn save_preset_edit(&mut self) -> Vec<Effect> {
    let Some(edit) = self.ui.audio.edit.take() else {
      return Vec::new();
    };
    let name = edit.name.trim().to_string();
    if name.is_empty() {
      return Vec::new();
    }
    match edit.id {
      Some(id) => {
        if let Some(preset) = self
          .settings
          .sound
          .custom_presets
          .iter_mut()
          .find(|preset| preset.id == id)
        {
          preset.name = name;
        }
      }
      None => {
        // Unique id: `custom_` then a counter, like the random suffix of Riff.
        let id = format!(
          "custom_{:x}{:x}",
          riff_core::util::now_millis(),
          self.next_unique()
        );
        self.settings.sound.custom_presets.push(Preset {
          id: id.clone(),
          name,
          settings: self.ui.audio.live,
        });
        // Saved from a jam or from the sound of a track: the general sound is not that one.
        if self.jam.is_none() && self.ui.audio.track.is_none() {
          self.settings.sound.active_preset = id;
        }
      }
    }
    self.persist_sound()
  }

  /// `btn-reset-audio` (`app.js:18980`).
  fn reset_all(&mut self) -> Vec<Effect> {
    let sound = &mut self.settings.sound;
    sound.hq_enabled = false;
    sound.hq = Hq::default();
    if self.jam.is_none() {
      DEFAULT_PRESET.clone_into(&mut sound.active_preset);
    }
    let forgotten = self.forget_track_sound();
    self.ui.audio.tween = None;
    self.ui.audio.live = Sound::default();
    let mut effects = vec![
      Effect::AudioSound(Box::new(self.ui.audio.live.to_engine())),
      self.hq_effect(),
    ];
    effects.extend(forgotten);
    effects.extend(self.persist_sound());
    effects.extend(self.jam_reset_sound());
    effects.extend(self.update_settings(crate::prefs::SettingsMessage::SetBool(
      crate::prefs::BoolKey::Normalize,
      crate::user_data::UserData::default().normalize,
    )));
    effects.push(Effect::Toast(
      self.i18n.t("Audio settings reset"),
      ToastKind::Info,
    ));
    effects
  }

  /// Messages of the audio window.
  pub fn update_audio(&mut self, message: AudioMessage) -> Vec<Effect> {
    match message {
      AudioMessage::Open => {
        let mut effects = self.open_modal(crate::ui::Modal::Audio);
        if self.overlay_motion.enabled {
          self.now = Instant::now();
          self.ui.audio.motion.open(self.now);
        }
        effects.push(Effect::ListSettingsDevices);
        effects
      }
      AudioMessage::Tab(tab) => {
        // Clicking the already active tab changes no class: `audioPanelIn` does not replay.
        if self.overlay_motion.enabled && tab != self.ui.audio.tab {
          self.now = Instant::now();
          self
            .ui
            .audio
            .motion
            .switch_panel(self.now, tab == AudioTab::Sleep);
        }
        self.ui.audio.tab = tab;
        Vec::new()
      }
      AudioMessage::Set(field, value) => self.set_sound(field, value),
      AudioMessage::Commit => {
        let mut effects = self.jam_commit_sound();
        effects.extend(self.persist_sound());
        if self.track_sound_pinned() {
          effects.push(self.data_changed());
        }
        effects
      }
      AudioMessage::ToggleHq(enabled) => {
        self.settings.sound.hq_enabled = enabled;
        let mut effects = vec![self.hq_effect()];
        effects.extend(self.persist_sound());
        effects
      }
      AudioMessage::HqEngine(engine) => {
        self.settings.sound.hq.engine = engine;
        let mut effects = vec![self.hq_effect()];
        effects.extend(self.persist_sound());
        effects
      }
      AudioMessage::ApplyPreset(id) => self.apply_preset(&id),
      AudioMessage::TrackPreset(id) => self.pick_track_preset(&id),
      AudioMessage::PinTrackSound => self.toggle_track_pin(),
      AudioMessage::TweenTick => self.tween_tick(),
      AudioMessage::NewPreset => {
        self.ui.audio.edit = Some(PresetEdit {
          id: None,
          name: String::new(),
        });
        Vec::new()
      }
      AudioMessage::RenamePreset(id) => {
        let name = self
          .settings
          .sound
          .custom_presets
          .iter()
          .find(|preset| preset.id == id)
          .map(|preset| preset.name.clone());
        if let Some(name) = name {
          self.ui.audio.edit = Some(PresetEdit { id: Some(id), name });
        }
        Vec::new()
      }
      AudioMessage::PresetName(name) => {
        if let Some(edit) = &mut self.ui.audio.edit {
          edit.name = name;
        }
        Vec::new()
      }
      AudioMessage::PresetSave => self.save_preset_edit(),
      AudioMessage::PresetCancel => {
        self.ui.audio.edit = None;
        Vec::new()
      }
      AudioMessage::DeletePreset(id) => {
        self
          .settings
          .sound
          .custom_presets
          .retain(|preset| preset.id != id);
        if self.settings.sound.active_preset == id {
          DEFAULT_PRESET.clone_into(&mut self.settings.sound.active_preset);
        }
        self.persist_sound()
      }
      AudioMessage::Curve(curve) => {
        self.settled_sound();
        self.ui.audio.live.eq_bands = curve.bands();
        let mut effects = vec![Effect::AudioSound(Box::new(self.ui.audio.live.to_engine()))];
        effects.extend(self.persist_sound());
        effects
      }
      AudioMessage::ResetAll => self.reset_all(),
      AudioMessage::Devices(devices) => {
        self.ui.audio.devices = devices;
        Vec::new()
      }
      AudioMessage::Device(id) => {
        self.settings.sound.output_device.clone_from(&id);
        let mut effects = vec![Effect::AudioDevice(id)];
        effects.extend(self.persist_sound());
        effects
      }
      AudioMessage::Sleep(choice) => self.set_sleep(choice),
      AudioMessage::SleepDue(generation) => self.sleep_due(generation),
      AudioMessage::SleepFaded => {
        let mut effects = self.sleep_pause();
        effects.push(Effect::AudioFadeIn(SLEEP_RESTORE));
        effects
      }
      AudioMessage::SleepTick => Vec::new(),
    }
  }

  /// `setSleepTimer`.
  fn set_sleep(&mut self, choice: SleepChoice) -> Vec<Effect> {
    // `.active` lands on `#sleep-timer-status` when the timer goes from off to set; it stays set from one choice to the next.
    if self.overlay_motion.enabled
      && self.ui.audio.sleep == SleepTimer::Off
      && choice != SleepChoice::Off
    {
      self.now = Instant::now();
      self.ui.audio.motion.start_dot(self.now);
    }
    let audio = &mut self.ui.audio;
    audio.sleep_generation += 1;
    match choice {
      SleepChoice::Off => {
        audio.sleep = SleepTimer::Off;
        Vec::new()
      }
      SleepChoice::EndOfTrack => {
        audio.sleep = SleepTimer::EndOfTrack;
        vec![Effect::Toast(
          self.i18n.t("Sleep timer: end of track"),
          ToastKind::Info,
        )]
      }
      SleepChoice::Minutes(minutes) => {
        let length = Duration::from_secs(u64::from(minutes) * 60);
        audio.sleep = SleepTimer::Minutes {
          minutes,
          ends_at: Instant::now() + length,
        };
        let text = format!(
          "{}: {minutes} {}",
          self.i18n.t("Sleep timer"),
          self.i18n.t("min")
        );
        vec![
          Effect::SleepAlarm(audio.sleep_generation, length),
          Effect::Toast(text, ToastKind::Info),
        ]
      }
    }
  }

  /// Deadline in minutes: `fadeOutAndPause`. With no sound to cut, pause right away.
  fn sleep_due(&mut self, generation: u64) -> Vec<Effect> {
    let audio = &mut self.ui.audio;
    if generation != audio.sleep_generation || !matches!(audio.sleep, SleepTimer::Minutes { .. }) {
      return Vec::new();
    }
    audio.sleep = SleepTimer::Off;
    if self.data.muted || self.data.volume <= 0.0 {
      return self.sleep_pause();
    }
    vec![
      Effect::AudioFadeOut(SLEEP_FADE.as_secs_f32()),
      Effect::SleepFadeWait(SLEEP_FADE),
    ]
  }

  fn sleep_pause(&mut self) -> Vec<Effect> {
    self.playback.is_playing = false;
    vec![Effect::AudioPause, self.state_effect(false)]
  }

  /// End-of-track timer armed.
  pub(crate) fn sleep_at_end(&self) -> bool {
    self.ui.audio.sleep == SleepTimer::EndOfTrack
  }

  /// End of track reached with the end-of-track timer: pause, timer cleared.
  pub(crate) fn sleep_stop(&mut self) -> Vec<Effect> {
    self.ui.audio.sleep = SleepTimer::Off;
    self.sleep_pause()
  }

  /// An animation of the audio window requests the next frame: card, panel, or timer point (endless while it is shown).
  #[must_use]
  pub fn audio_animating(&self) -> bool {
    let audio = &self.ui.audio;
    audio.motion.running(self.now)
      || (self.ui.modal == Some(crate::ui::Modal::Audio)
        && audio.tab == AudioTab::Sleep
        && audio.sleep != SleepTimer::Off
        && audio.motion.dot_started())
  }

  /// The countdown is shown only in the Sleep tab of the audio window.
  #[must_use]
  pub fn sleep_countdown_visible(&self) -> bool {
    self.ui.modal == Some(crate::ui::Modal::Audio)
      && self.ui.audio.tab == AudioTab::Sleep
      && matches!(self.ui.audio.sleep, SleepTimer::Minutes { .. })
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::app::Message;
  use crate::i18n::I18n;
  use crate::settings::NativeSettings;
  use crate::window::PersistedWindowState;
  use riff_audio::dsp::biquad::BiquadCoeffs;
  use riff_audio::dsp::eq::BAND_FREQS;
  use std::fs;

  fn app() -> App {
    App::new(
      PersistedWindowState::default(),
      NativeSettings::default(),
      I18n::default(),
    )
  }

  fn send(app: &mut App, message: AudioMessage) -> Vec<Effect> {
    app.update(Message::AudioPrefs(message))
  }

  /// Infinity is written `null`, that the next launch refuses along with the whole section.
  #[test]
  fn imported_hq_values_can_be_written_and_read_again() {
    let prefs = SoundPrefs::imported_from(&storage(
      r#"{"riff_hq_settings":"{\"vocal\":1e39,\"air\":-1e39,\"bass\":900}"}"#,
    ));
    let text = serde_json::to_string(&prefs).unwrap();
    let back: SoundPrefs = serde_json::from_str(&text).unwrap();
    assert_eq!(back, prefs);
    assert_close(prefs.hq.bass, 50.0);
  }

  fn storage(content: &str) -> LegacyStorage {
    let dir = crate::test_temp::TempDir::new("audio-prefs");
    let path = dir.join(format!("{:x}.json", content.len()));
    fs::write(&path, content).unwrap();
    LegacyStorage::open(&path)
  }

  fn assert_close(a: f32, b: f32) {
    assert!((a - b).abs() < 1e-5, "{a} != {b}");
  }

  fn engine_of(effects: &[Effect]) -> AudioSettings {
    effects
      .iter()
      .find_map(|effect| match effect {
        Effect::AudioSound(settings) => Some(**settings),
        _ => None,
      })
      .expect("settings sent to the engine")
  }

  #[test]
  fn the_six_default_presets_match_riff_field_by_field() {
    let presets = default_presets();
    let names: Vec<&str> = presets.iter().map(|preset| preset.name.as_str()).collect();
    assert_eq!(
      names,
      [
        "Default",
        "Speed up (orig pitch)",
        "Speed up",
        "Slowed + reverb",
        "Nightcore",
        "Distortion",
        "Party bathroom",
        "Slowed",
        "Slowed + reverb + rain"
      ]
    );
    assert_eq!(presets[0].settings, Sound::default());
    assert_close(presets[1].settings.speed, 1.35);
    assert_close(presets[2].settings.speed_pitch, 1.30);
    assert_close(presets[3].settings.speed_pitch, 0.82);
    assert_close(presets[3].settings.reverb, 65.0);
    assert_close(presets[3].settings.echo, 15.0);
    assert_close(presets[4].settings.speed_pitch, 1.25);
    assert_close(presets[4].settings.reverb, 20.0);
    assert_close(presets[5].settings.distortion, 75.0);
    assert_close(presets[5].settings.volume, 1.25);
    assert_close(presets[6].settings.muffled, 85.0);
    assert_close(presets[6].settings.reverb, 18.0);
    assert_close(presets[6].settings.volume, 1.15);
    // Not in Riff: after its seven, whose ids and values do not move.
    assert_eq!(presets[7].id, "p_slowed_plain");
    assert_eq!(
      presets[7].settings,
      Sound {
        speed_pitch: 0.85,
        ..Sound::default()
      }
    );
    assert_eq!(presets[8].id, "p_slowed_rain");
    assert_eq!(
      presets[8].settings,
      Sound {
        rain: 45.0,
        ..presets[3].settings
      }
    );
  }

  #[test]
  fn the_rain_and_vinyl_sliders_reach_the_engine() {
    let mut app = app();
    let engine = engine_of(&send(&mut app, AudioMessage::Set(SoundField::Rain, 60.0)));
    assert_close(engine.rain, 60.0);
    let engine = engine_of(&send(&mut app, AudioMessage::Set(SoundField::Vinyl, 130.0)));
    assert_close(engine.vinyl, 100.0);
    assert_close(app.sound_value(SoundField::Rain), 60.0);
    assert_close(app.sound_value(SoundField::Vinyl), 100.0);
  }

  #[test]
  fn only_the_default_presets_are_known_to_the_other_participants_of_a_jam() {
    for preset in default_presets() {
      assert!(is_default_preset(&preset.id), "{}", preset.id);
    }
    assert!(!is_default_preset("custom_1f"));
    assert!(!is_default_preset(""));
  }

  #[test]
  fn moving_the_sound_writes_nothing_and_skips_a_no_op() {
    let mut app = app();
    let target = Sound {
      reverb: 30.0,
      ..Sound::default()
    };
    assert!(app.move_sound_to(Sound::default(), false).is_empty());
    let effects = app.move_sound_to(target, false);
    assert_close(engine_of(&effects).reverb, 30.0);
    assert!(
      !effects
        .iter()
        .any(|effect| matches!(effect, Effect::SaveSettings(_)))
    );
    assert_eq!(app.ui.audio.live, target);
    let back = app.move_sound_to(Sound::default(), true);
    assert!(back.is_empty());
    assert!(app.ui.audio.tween.is_some());
    assert!(app.move_sound_to(Sound::default(), true).is_empty());
  }

  #[test]
  fn outside_a_jam_the_active_preset_is_the_one_of_the_settings() {
    let mut app = app();
    assert_eq!(app.active_preset(), "p_default");
    send(&mut app, AudioMessage::ApplyPreset("p_slowed".to_string()));
    assert_eq!(app.active_preset(), "p_slowed");
    assert_eq!(app.settings.sound.active_preset, "p_slowed");
  }

  #[test]
  fn applying_a_preset_sends_each_field_to_the_engine() {
    let mut app = app();
    let custom = Sound {
      speed: 1.1,
      speed_pitch: 1.2,
      pitch: 3.0,
      reverb: 40.0,
      distortion: 10.0,
      volume: 0.9,
      echo: 5.0,
      muffled: 70.0,
      rain: 45.0,
      vinyl: 20.0,
      eq: Eq3 {
        low: 1.0,
        mid: 2.0,
        high: 3.0,
      },
      eq_bands: [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0],
    };
    app.settings.sound.custom_presets.push(Preset {
      id: "c".to_string(),
      name: "c".to_string(),
      settings: custom,
    });
    send(&mut app, AudioMessage::ApplyPreset("c".to_string()));
    let mut effects = Vec::new();
    while app.ui.audio.tween.is_some() {
      effects = send(&mut app, AudioMessage::TweenTick);
    }
    let engine = engine_of(&effects);
    assert_close(engine.speed, 1.1);
    assert_close(engine.speed_pitch, 1.2);
    assert_close(engine.pitch, 3.0);
    assert_close(engine.reverb, 40.0);
    assert_close(engine.distortion, 10.0);
    assert_close(engine.volume, 0.9);
    assert_close(engine.echo, 5.0);
    assert_close(engine.muffled, 70.0);
    assert_close(engine.rain, 45.0);
    assert_close(engine.vinyl, 20.0);
    assert_close(engine.eq.low, 1.0);
    assert_close(engine.eq.mid, 2.0);
    assert_close(engine.eq.high, 3.0);
    assert_eq!(engine.eq.bands, custom.eq_bands);
    assert_eq!(app.settings.sound.active_preset, "c");
  }

  #[test]
  fn rain_and_vinyl_are_bounded_tweened_and_absent_from_old_files() {
    let old: Sound = serde_json::from_str(r#"{"speedPitch":0.82,"reverb":65}"#).unwrap();
    assert_eq!((old.rain, old.vinyl), (0.0, 0.0));
    let read: Sound = serde_json::from_str(r#"{"rain":250,"vinyl":-3}"#).unwrap();
    assert_eq!((read.clamped().rain, read.clamped().vinyl), (100.0, 0.0));
    let legacy = Sound::from_legacy(&serde_json::json!({"rain": 40, "vinyl": 400}));
    assert_eq!((legacy.rain, legacy.vinyl), (40.0, 100.0));
    let half = Sound::default().tweened(&legacy, 0.5);
    assert_eq!((half.rain, half.vinyl), (20.0, 50.0));
    let written = serde_json::to_value(legacy).unwrap();
    assert_eq!(
      (&written["rain"], &written["vinyl"]),
      (&40.0.into(), &100.0.into())
    );
  }

  #[test]
  fn a_smooth_transition_reaches_the_preset_in_400_ms() {
    let mut app = app();
    send(
      &mut app,
      AudioMessage::ApplyPreset("p_distortion".to_string()),
    );
    assert!(app.ui.audio.tween.is_some());
    assert_close(app.ui.audio.live.distortion, 0.0);
    let mut ticks = 0;
    let mut middle = None;
    while app.ui.audio.tween.is_some() {
      send(&mut app, AudioMessage::TweenTick);
      ticks += 1;
      if ticks == 12 {
        middle = Some(app.ui.audio.live.distortion);
      }
    }
    assert_eq!(ticks, 25);
    let middle = middle.unwrap();
    assert!(middle > 10.0 && middle < 65.0, "{middle}");
    assert_close(app.ui.audio.live.distortion, 75.0);
    assert_close(app.ui.audio.live.volume, 1.25);
    assert_close(app.settings.sound.audio.distortion, 75.0);
  }

  #[test]
  fn applying_party_bathroom_preset_tweens_muffled_and_reverb() {
    let mut app = app();
    send(
      &mut app,
      AudioMessage::ApplyPreset("p_bathroom".to_string()),
    );
    while app.ui.audio.tween.is_some() {
      send(&mut app, AudioMessage::TweenTick);
    }
    assert_close(app.ui.audio.live.muffled, 85.0);
    assert_close(app.ui.audio.live.reverb, 18.0);
    assert_close(app.ui.audio.live.volume, 1.15);
    assert_eq!(app.settings.sound.active_preset, "p_bathroom");
  }

  #[test]
  fn the_curve_of_the_transition_is_the_one_of_riff() {
    let (from, to) = (
      Sound::default(),
      Sound {
        reverb: 100.0,
        ..Sound::default()
      },
    );
    assert_close(from.tweened(&to, 0.0).reverb, 0.0);
    assert_close(from.tweened(&to, 0.25).reverb, 15.625);
    assert_close(from.tweened(&to, 0.5).reverb, 50.0);
    assert_close(from.tweened(&to, 1.0).reverb, 100.0);
    assert_close(from.tweened(&to, 7.0).reverb, 100.0);
  }

  #[test]
  fn moving_a_slider_cancels_the_transition() {
    let mut app = app();
    send(
      &mut app,
      AudioMessage::ApplyPreset("p_distortion".to_string()),
    );
    send(&mut app, AudioMessage::Set(SoundField::Echo, 5.0));
    assert!(app.ui.audio.tween.is_none());
  }

  #[test]
  fn every_slider_stays_inside_its_bounds_and_reads_back() {
    let fields = [
      SoundField::Speed,
      SoundField::SpeedPitch,
      SoundField::Pitch,
      SoundField::Volume,
      SoundField::Reverb,
      SoundField::Distortion,
      SoundField::Echo,
      SoundField::Muffled,
      SoundField::Band(0),
      SoundField::Band(9),
      SoundField::HqVocal,
      SoundField::HqAir,
      SoundField::HqBass,
    ];
    let mut app = app();
    for field in fields {
      let (low, high, _) = field.range();
      send(&mut app, AudioMessage::Set(field, high + 100.0));
      assert_close(app.sound_value(field), high);
      send(&mut app, AudioMessage::Set(field, low - 100.0));
      assert_close(app.sound_value(field), low);
      let before = app.sound_value(field);
      send(&mut app, AudioMessage::Set(field, f32::NAN));
      assert_close(app.sound_value(field), before);
    }
  }

  #[test]
  fn the_equalizer_sends_its_gains_to_the_engine() {
    let mut app = app();
    let engine = engine_of(&send(&mut app, AudioMessage::Set(SoundField::Band(5), 6.0)));
    assert_close(engine.eq.bands[5], 6.0);
  }

  #[test]
  fn a_curve_sets_the_ten_bands_saves_them_and_lights_its_pill() {
    let mut app = app();
    assert_eq!(app.active_curve(), Some(EqCurve::Flat));
    for curve in EqCurve::ALL {
      let effects = send(&mut app, AudioMessage::Curve(curve));
      assert_eq!(engine_of(&effects).eq.bands, curve.bands());
      assert_eq!(app.settings.sound.audio.eq_bands, curve.bands());
      assert!(
        effects
          .iter()
          .any(|effect| matches!(effect, Effect::SaveSettings(_)))
      );
      assert_eq!(app.active_curve(), Some(curve));
    }
    send(&mut app, AudioMessage::Set(SoundField::Band(9), 1.0));
    assert_eq!(app.active_curve(), None);
  }

  #[test]
  fn the_curves_are_those_of_the_design() {
    assert_eq!(EqCurve::Flat.bands(), [0.0; 10]);
    assert_eq!(
      EqCurve::Bass.bands(),
      [4.0, 4.0, 3.0, 1.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]
    );
    assert_eq!(
      EqCurve::Vocal.bands(),
      [-3.0, -2.0, -1.0, 1.0, 2.0, 3.0, 3.0, 2.0, 0.0, -1.0]
    );
    assert_eq!(
      EqCurve::Bright.bands(),
      [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 3.0, 4.0, 4.0]
    );
    assert_eq!(
      EqCurve::Night.bands(),
      [-6.0, -5.0, -3.0, -1.0, 0.0, 1.0, 1.0, 0.0, -2.0, -3.0]
    );
  }

  #[test]
  fn a_curve_cancels_a_running_transition() {
    let mut app = app();
    app.settings.sound.custom_presets.push(Preset {
      id: "c".to_string(),
      name: "c".to_string(),
      settings: Sound {
        eq_bands: [6.0; 10],
        ..Sound::default()
      },
    });
    send(&mut app, AudioMessage::ApplyPreset("c".to_string()));
    send(&mut app, AudioMessage::TweenTick);
    assert!(app.ui.audio.tween.is_some());
    assert!(app.ui.audio.live.eq_bands[0] > 0.0);
    assert_eq!(app.active_curve(), None);
    send(&mut app, AudioMessage::Curve(EqCurve::Flat));
    assert!(app.ui.audio.tween.is_none());
    for _ in 0..30 {
      send(&mut app, AudioMessage::TweenTick);
      assert_eq!(app.ui.audio.live.eq_bands, [0.0; 10]);
    }
  }

  #[test]
  fn hq_sends_the_engine_and_its_settings() {
    let mut app = app();
    assert_eq!(
      send(&mut app, AudioMessage::ToggleHq(true))[0],
      Effect::AudioHq(true, HqSettings::default())
    );
    let effects = send(&mut app, AudioMessage::HqEngine("glyphs-7B".to_string()));
    assert!(matches!(
      effects[0],
      Effect::AudioHq(
        true,
        HqSettings {
          engine: HqEngine::Glyphs7B,
          ..
        }
      )
    ));
    let effects = send(&mut app, AudioMessage::Set(SoundField::HqBass, 20.0));
    assert!(
      matches!(effects[0], Effect::AudioHq(true, settings) if (settings.bass - 20.0).abs() < 1e-5)
    );
    assert_eq!(
      Hq {
        engine: "fyro1.1".to_string(),
        ..Hq::default()
      }
      .to_engine()
      .engine,
      HqEngine::Fyro11
    );
    assert_eq!(
      Hq {
        engine: "inconnu".to_string(),
        ..Hq::default()
      }
      .to_engine()
      .engine,
      HqEngine::HqMusic3
    );
  }

  #[test]
  fn a_preset_can_be_created_renamed_and_deleted() {
    let mut app = app();
    send(&mut app, AudioMessage::Set(SoundField::Reverb, 33.0));
    send(&mut app, AudioMessage::NewPreset);
    send(
      &mut app,
      AudioMessage::PresetName("  Mon son  ".to_string()),
    );
    let effects = send(&mut app, AudioMessage::PresetSave);
    assert!(
      effects
        .iter()
        .any(|effect| matches!(effect, Effect::SaveSettings(_)))
    );
    let created = app.settings.sound.custom_presets[0].clone();
    assert_eq!(created.name, "Mon son");
    assert_close(created.settings.reverb, 33.0);
    assert_eq!(app.settings.sound.active_preset, created.id);

    send(&mut app, AudioMessage::RenamePreset(created.id.clone()));
    assert_eq!(app.ui.audio.edit.as_ref().unwrap().name, "Mon son");
    send(&mut app, AudioMessage::PresetName("Autre".to_string()));
    send(&mut app, AudioMessage::PresetSave);
    assert_eq!(app.settings.sound.custom_presets[0].name, "Autre");

    send(&mut app, AudioMessage::DeletePreset(created.id));
    assert!(app.settings.sound.custom_presets.is_empty());
    assert_eq!(app.settings.sound.active_preset, DEFAULT_PRESET);
  }

  #[test]
  fn an_empty_name_creates_nothing() {
    let mut app = app();
    send(&mut app, AudioMessage::NewPreset);
    send(&mut app, AudioMessage::PresetName("   ".to_string()));
    send(&mut app, AudioMessage::PresetSave);
    assert!(app.settings.sound.custom_presets.is_empty());
    assert!(app.ui.audio.edit.is_none());
  }

  #[test]
  fn default_presets_cannot_be_renamed() {
    let mut app = app();
    send(
      &mut app,
      AudioMessage::RenamePreset(DEFAULT_PRESET.to_string()),
    );
    assert!(app.ui.audio.edit.is_none());
  }

  #[test]
  fn the_custom_presets_of_riff_are_imported() {
    let storage = storage(
      r#"{ "devsize_custom_presets": "[{\"id\":\"custom_a\",\"name\":\"My bass\",\"settings\":{\"speed\":1.1,\"speedPitch\":0.9,\"pitch\":2,\"reverb\":12,\"distortion\":3,\"volume\":1.5,\"echo\":4,\"eq\":{\"low\":5,\"mid\":-1,\"high\":2},\"eqBands\":[1,2,3,4,5,6,7,8,9,10]}},{\"id\":\"old\",\"values\":{\"pitchSemitones\":-3,\"gain\":0.5,\"eqBands\":[1,2]}},{\"name\":\"no id\"}]" }"#,
    );
    let presets = SoundPrefs::imported_from(&storage).custom_presets;
    assert_eq!(presets.len(), 2);
    assert_eq!(presets[0].name, "My bass");
    let sound = presets[0].settings;
    assert_close(sound.speed, 1.1);
    assert_close(sound.speed_pitch, 0.9);
    assert_close(sound.pitch, 2.0);
    assert_close(sound.reverb, 12.0);
    assert_close(sound.distortion, 3.0);
    assert_close(sound.volume, 1.5);
    assert_close(sound.echo, 4.0);
    assert_eq!(sound.eq, Eq3::default());
    assert_eq!(
      sound.eq_bands,
      [5.0, 5.0, 6.0, 4.0, 5.0, 5.0, 7.0, 9.0, 11.0, 12.0]
    );
    assert_eq!(presets[1].name, "preset");
    assert_close(presets[1].settings.pitch, -3.0);
    assert_close(presets[1].settings.volume, 0.5);
    assert_eq!(
      presets[1].settings.eq_bands, [0.0; 10],
      "eqBands with 2 values ignored, as in normalizePreset"
    );
  }

  #[test]
  fn the_sound_keys_of_riff_are_imported() {
    let storage = storage(
      r#"{
        "riff_audio_settings": "{\"reverb\":30,\"distortion\":900}",
        "riff_hq_settings": "{\"engine\":\"glyphs-7B\",\"bass\":12}",
        "riff_hq_enabled": "1",
        "riff_active_preset": "p_nightcore",
        "riff_audio_output_device": "sortie",
        "riff_adv_connected_audio": "false"
      }"#,
    );
    let sound = SoundPrefs::imported_from(&storage);
    assert_close(sound.audio.reverb, 30.0);
    assert_close(sound.audio.distortion, 100.0);
    assert_eq!(sound.hq.engine, "glyphs-7B");
    assert_close(sound.hq.bass, 12.0);
    assert!(sound.hq_enabled);
    assert_eq!(sound.active_preset, "p_nightcore");
    assert_eq!(sound.output_device.as_deref(), Some("sortie"));
    assert!(!sound.connected_audio);
  }

  #[test]
  fn the_sound_is_restored_at_startup() {
    let mut app = app();
    app.settings.sound.audio.reverb = 50.0;
    app.settings.sound.hq_enabled = true;
    app.settings.sound.output_device = Some("sortie".to_string());
    let effects = app.startup_sound();
    assert_close(engine_of(&effects).reverb, 50.0);
    assert!(
      effects
        .iter()
        .any(|effect| matches!(effect, Effect::AudioHq(true, _)))
    );
    assert!(effects.contains(&Effect::AudioDevice(Some("sortie".to_string()))));
  }

  #[test]
  fn choosing_an_output_device_applies_and_remembers_it() {
    let mut app = app();
    let effects = send(&mut app, AudioMessage::Device(Some("b".to_string())));
    assert_eq!(effects[0], Effect::AudioDevice(Some("b".to_string())));
    assert_eq!(app.settings.sound.output_device.as_deref(), Some("b"));
  }

  #[test]
  fn opening_the_window_lists_the_devices() {
    let mut app = app();
    let effects = send(&mut app, AudioMessage::Open);
    assert!(effects.contains(&Effect::ListSettingsDevices));
    assert_eq!(app.ui.modal, Some(crate::ui::Modal::Audio));
    app.update(Message::Escape);
    assert_eq!(app.ui.modal, None);
  }

  fn toast_text(effects: &[Effect]) -> Option<&str> {
    effects.iter().find_map(|effect| match effect {
      Effect::Toast(text, _) => Some(text.as_str()),
      _ => None,
    })
  }

  fn alarm_of(effects: &[Effect]) -> Option<(u64, Duration)> {
    effects.iter().find_map(|effect| match effect {
      Effect::SleepAlarm(generation, delay) => Some((*generation, *delay)),
      _ => None,
    })
  }

  #[test]
  fn the_five_tabs_of_riff_come_first_then_the_output_tab_of_riff_rs() {
    assert_eq!(
      AudioTab::ALL[..5],
      [
        AudioTab::Enhance,
        AudioTab::Tempo,
        AudioTab::Effects,
        AudioTab::Equalizer,
        AudioTab::Sleep
      ]
    );
    assert_eq!(AudioTab::ALL.last(), Some(&AudioTab::Output));
    assert_eq!(AudioTab::Sleep.label(), "Sleep");
    assert_eq!(AudioTab::Effects.label(), "Audio FX");
    assert_eq!(AudioTab::ALL.len(), 6);
  }

  #[test]
  fn reset_all_restores_the_defaults_like_btn_reset_audio() {
    let mut app = app();
    app.ui.audio.live.reverb = 50.0;
    app.ui.audio.live.eq_bands[3] = 4.0;
    app.settings.sound.hq_enabled = true;
    app.settings.sound.hq.vocal = 12.0;
    app.settings.sound.active_preset = "custom_1".to_string();
    app.data.normalize = false;
    let effects = send(&mut app, AudioMessage::ResetAll);
    assert_eq!(app.ui.audio.live, Sound::default());
    assert!(!app.settings.sound.hq_enabled);
    assert_eq!(app.settings.sound.hq, Hq::default());
    assert_eq!(app.settings.sound.active_preset, DEFAULT_PRESET);
    assert!(app.data.normalize);
    assert_eq!(engine_of(&effects), Sound::default().to_engine());
    assert!(
      effects
        .iter()
        .any(|effect| matches!(effect, Effect::AudioHq(false, _)))
    );
    assert!(effects.contains(&Effect::TrackGain(0.0)));
    assert_eq!(toast_text(&effects), Some("Audio settings reset"));
  }

  #[test]
  fn fifteen_minutes_arms_one_deadline_and_a_toast() {
    let mut app = app();
    let effects = send(&mut app, AudioMessage::Sleep(SleepChoice::Minutes(15)));
    let (generation, delay) = alarm_of(&effects).expect("deadline");
    assert_eq!(delay, Duration::from_secs(900));
    assert_eq!(generation, app.ui.audio.sleep_generation);
    assert_eq!(toast_text(&effects), Some("Sleep timer: 15 min"));
    assert!(matches!(
      app.ui.audio.sleep,
      SleepTimer::Minutes { minutes: 15, .. }
    ));
  }

  #[test]
  fn end_of_track_arms_no_deadline() {
    let mut app = app();
    let effects = send(&mut app, AudioMessage::Sleep(SleepChoice::EndOfTrack));
    assert_eq!(alarm_of(&effects), None);
    assert_eq!(toast_text(&effects), Some("Sleep timer: end of track"));
    assert_eq!(app.ui.audio.sleep, SleepTimer::EndOfTrack);
  }

  #[test]
  fn turn_off_cancels_the_deadline() {
    let mut app = app();
    let effects = send(&mut app, AudioMessage::Sleep(SleepChoice::Minutes(30)));
    let (generation, _) = alarm_of(&effects).unwrap();
    let off = send(&mut app, AudioMessage::Sleep(SleepChoice::Off));
    assert!(off.is_empty());
    assert_eq!(app.ui.audio.sleep, SleepTimer::Off);
    assert!(send(&mut app, AudioMessage::SleepDue(generation)).is_empty());
  }

  #[test]
  fn a_stale_deadline_does_nothing() {
    let mut app = app();
    let first = send(&mut app, AudioMessage::Sleep(SleepChoice::Minutes(15)));
    let second = send(&mut app, AudioMessage::Sleep(SleepChoice::Minutes(60)));
    let (old, _) = alarm_of(&first).unwrap();
    let (new, _) = alarm_of(&second).unwrap();
    assert_ne!(old, new);
    assert!(send(&mut app, AudioMessage::SleepDue(old)).is_empty());
    assert!(matches!(
      app.ui.audio.sleep,
      SleepTimer::Minutes { minutes: 60, .. }
    ));
    assert!(!send(&mut app, AudioMessage::SleepDue(new)).is_empty());
  }

  #[test]
  fn the_deadline_fades_out_then_pauses_then_restores_the_gain() {
    let mut app = app();
    app.playback.is_playing = true;
    let effects = send(&mut app, AudioMessage::Sleep(SleepChoice::Minutes(15)));
    let (generation, _) = alarm_of(&effects).unwrap();
    let due = send(&mut app, AudioMessage::SleepDue(generation));
    assert_eq!(
      due,
      vec![Effect::AudioFadeOut(4.0), Effect::SleepFadeWait(SLEEP_FADE)]
    );
    assert_eq!(app.ui.audio.sleep, SleepTimer::Off);
    assert!(app.playback.is_playing, "no pause before the fade ends");
    let faded = send(&mut app, AudioMessage::SleepFaded);
    assert_eq!(faded.first(), Some(&Effect::AudioPause));
    assert_eq!(faded.last(), Some(&Effect::AudioFadeIn(SLEEP_RESTORE)));
    assert!(!app.playback.is_playing);
  }

  #[test]
  fn a_muted_player_pauses_at_the_deadline_without_a_fade() {
    let mut app = app();
    app.data.muted = true;
    let effects = send(&mut app, AudioMessage::Sleep(SleepChoice::Minutes(15)));
    let (generation, _) = alarm_of(&effects).unwrap();
    let due = send(&mut app, AudioMessage::SleepDue(generation));
    assert_eq!(due.first(), Some(&Effect::AudioPause));
    assert!(
      !due
        .iter()
        .any(|effect| matches!(effect, Effect::AudioFadeOut(_)))
    );
  }

  #[test]
  fn the_status_shows_off_minutes_and_seconds_or_end_of_track() {
    let now = Instant::now();
    let same = |key: &str| key.to_string();
    assert_eq!(SleepTimer::Off.status(now, same), "Off");
    assert_eq!(SleepTimer::EndOfTrack.status(now, same), "End of track");
    let timer = SleepTimer::Minutes {
      minutes: 15,
      ends_at: now + Duration::from_millis(75_500),
    };
    assert_eq!(timer.status(now, same), "1:15");
    assert_eq!(timer.status(now + Duration::from_secs(80), same), "0:00");
    assert!(timer.selects(SleepChoice::Minutes(15)));
    assert!(!timer.selects(SleepChoice::Minutes(30)));
    assert!(SleepTimer::Off.selects(SleepChoice::Off));
  }

  #[test]
  fn only_a_running_countdown_on_the_open_sleep_tab_needs_a_tick() {
    let mut app = app();
    assert!(!app.sleep_countdown_visible(), "sleep timer off");
    send(&mut app, AudioMessage::Open);
    send(&mut app, AudioMessage::Tab(AudioTab::Sleep));
    assert!(!app.sleep_countdown_visible(), "sleep timer off");
    send(&mut app, AudioMessage::Sleep(SleepChoice::EndOfTrack));
    assert!(
      !app.sleep_countdown_visible(),
      "end of track: nothing to count"
    );
    send(&mut app, AudioMessage::Sleep(SleepChoice::Minutes(15)));
    assert!(app.sleep_countdown_visible());
    send(&mut app, AudioMessage::Tab(AudioTab::Output));
    assert!(!app.sleep_countdown_visible(), "autre onglet");
    send(&mut app, AudioMessage::Tab(AudioTab::Sleep));
    app.update(Message::Escape);
    assert!(!app.sleep_countdown_visible(), "window closed");
    send(&mut app, AudioMessage::Sleep(SleepChoice::Off));
    assert!(!app.sleep_countdown_visible());
  }

  /// Riff's three sliders at 6 / -3 / 4 on top of bands already set.
  fn three_band_sound() -> Sound {
    Sound {
      eq: Eq3 {
        low: 6.0,
        mid: -3.0,
        high: 4.0,
      },
      eq_bands: [10.0, 0.0, 0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0, -4.0],
      ..Sound::default()
    }
  }

  #[test]
  fn the_three_bands_are_folded_into_the_ten_bands_once() {
    let converted = three_band_sound().clamped();
    assert_eq!(converted.eq, Eq3::default());
    assert_eq!(
      converted.eq_bands,
      [12.0, 3.0, 4.0, 1.0, -1.0, -1.0, -1.0, 1.0, 3.0, 0.0]
    );
    assert!(converted.eq_bands[9].is_sign_positive(), "no -0 on disk");
    assert_eq!(converted.clamped(), converted);
  }

  #[test]
  fn non_finite_gains_are_dropped_and_bands_alone_are_left_as_they_are() {
    let wild = Sound {
      eq: Eq3 {
        low: f32::NAN,
        mid: f32::INFINITY,
        high: -1e30,
      },
      eq_bands: [
        f32::NEG_INFINITY,
        f32::NAN,
        0.5,
        99.0,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
      ],
      ..Sound::default()
    }
    .clamped();
    assert_eq!(wild.eq, Eq3::default());
    assert!(wild.eq_bands.iter().all(|gain| gain.abs() <= EQ_RANGE.1));
    // `high` clamped to -12 first, then folded.
    assert_eq!(wild.eq_bands[9], -11.0);
    let bands_only = Sound {
      eq_bands: [0.5; 10],
      ..Sound::default()
    };
    assert_eq!(bands_only.clamped(), bands_only);
  }

  /// Response of the three filters of `riff-audio` (`dsp/eq.rs`) then of the ten.
  fn response_db(sound: &Sound, freq: f64) -> f64 {
    const FS: f64 = 48_000.0;
    let eq = sound.to_engine().eq;
    let three = BiquadCoeffs::low_shelf(FS, 200.0, f64::from(eq.low)).magnitude_db(FS, freq)
      + BiquadCoeffs::peaking(FS, 1000.0, 0.9, f64::from(eq.mid)).magnitude_db(FS, freq)
      + BiquadCoeffs::high_shelf(FS, 4000.0, f64::from(eq.high)).magnitude_db(FS, freq);
    BAND_FREQS
      .iter()
      .zip(eq.bands)
      .fold(three, |sum, (band, gain)| {
        sum + BiquadCoeffs::peaking(FS, *band, 1.1, f64::from(gain)).magnitude_db(FS, freq)
      })
  }

  #[test]
  fn the_converted_curve_stays_within_one_db_of_the_old_one() {
    let gains = [-12.0, -6.0, -3.0, 0.0, 4.0, 6.0, 12.0];
    for low in gains {
      for mid in gains {
        for high in gains {
          let old = Sound {
            eq: Eq3 { low, mid, high },
            ..Sound::default()
          };
          let new = old.clamped();
          for freq in [32.0, 125.0, 1000.0, 8000.0] {
            let gap = response_db(&new, freq) - response_db(&old, freq);
            assert!(gap.abs() < 1.0, "{low}/{mid}/{high} at {freq} Hz: {gap}");
          }
        }
      }
    }
  }
}
