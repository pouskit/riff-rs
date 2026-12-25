//! Sound of one track: slowed, nightcore or rain for this title, the general sound coming back with the next one.
//!
//! `ui.audio.track` holds the choice of the current track and the general sound set aside meanwhile; a pinned choice is
//! an entry of `trackSounds` in `user-data.json`. Only the general sound is ever written as the sound settings.

use crate::app::{App, Effect};
use crate::audio_prefs::{DEFAULT_PRESET, Sound, default_presets};
use crate::user_data::{Track, UserData};
use serde::{Deserialize, Serialize};

/// Most tracks with a pinned sound: past it, the oldest leaves.
pub const MAX_TRACK_SOUNDS: usize = 5_000;

/// Pills of a track, in order: preset and label.
pub const TRACK_PILLS: [(&str, &str); 7] = [
  (DEFAULT_PRESET, "Original"),
  ("p_slowed_plain", "Slowed"),
  ("p_slowed", "Slowed + reverb"),
  ("p_slowed_rain", "Slowed + reverb + rain"),
  ("p_speedup_pitch", "Sped up"),
  ("p_nightcore", "Nightcore"),
  ("p_bathroom", "Bathroom"),
];

/// The part of a sound that belongs to a track: never the volume nor the equalizer.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TrackEffects {
  pub speed: f32,
  pub speed_pitch: f32,
  pub pitch: f32,
  pub reverb: f32,
  pub distortion: f32,
  pub echo: f32,
  pub muffled: f32,
  pub rain: f32,
  pub vinyl: f32,
}

impl Default for TrackEffects {
  fn default() -> Self {
    Self::of(&Sound::default())
  }
}

impl TrackEffects {
  #[must_use]
  pub const fn of(sound: &Sound) -> Self {
    Self {
      speed: sound.speed,
      speed_pitch: sound.speed_pitch,
      pitch: sound.pitch,
      reverb: sound.reverb,
      distortion: sound.distortion,
      echo: sound.echo,
      muffled: sound.muffled,
      rain: sound.rain,
      vinyl: sound.vinyl,
    }
  }

  /// `base` with these effects: its volume and equalizer are kept.
  #[must_use]
  pub const fn apply_to(self, mut base: Sound) -> Sound {
    base.speed = self.speed;
    base.speed_pitch = self.speed_pitch;
    base.pitch = self.pitch;
    base.reverb = self.reverb;
    base.distortion = self.distortion;
    base.echo = self.echo;
    base.muffled = self.muffled;
    base.rain = self.rain;
    base.vinyl = self.vinyl;
    base
  }
}

/// `{ preset }` or `{ effects }`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrackChoice {
  Preset(String),
  Effects(TrackEffects),
}

impl TrackChoice {
  /// Effects to play, bounded like the sliders. `None`: a preset this version does not know.
  #[must_use]
  pub fn effects(&self) -> Option<TrackEffects> {
    match self {
      Self::Preset(id) => default_presets()
        .into_iter()
        .find(|preset| preset.id == *id)
        .map(|preset| TrackEffects::of(&preset.settings)),
      Self::Effects(effects) => Some(TrackEffects::of(
        &effects.apply_to(Sound::default()).clamped(),
      )),
    }
  }
}

/// Entry of `trackSounds`, `id` being the canonical ID of the track.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PinnedSound {
  pub id: String,
  #[serde(flatten)]
  pub choice: TrackChoice,
}

/// The current track has a sound of its own.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackSound {
  pub id: String,
  pub choice: TrackChoice,
  pub pinned: bool,
  /// General sound as it was; its volume and equalizer are read from the current sound.
  pub general: Sound,
}

impl UserData {
  #[must_use]
  pub fn track_sound(&self, id: &str) -> Option<&TrackChoice> {
    self
      .track_sounds
      .iter()
      .find(|entry| entry.id == id)
      .map(|entry| &entry.choice)
  }

  /// Most recent first, at most [`MAX_TRACK_SOUNDS`].
  pub fn pin_track_sound(&mut self, id: String, choice: TrackChoice) {
    self.unpin_track_sound(&id);
    self.track_sounds.insert(0, PinnedSound { id, choice });
    self.track_sounds.truncate(MAX_TRACK_SOUNDS);
  }

  /// True if there was an entry.
  pub fn unpin_track_sound(&mut self, id: &str) -> bool {
    let before = self.track_sounds.len();
    self.track_sounds.retain(|entry| entry.id != id);
    self.track_sounds.len() != before
  }
}

impl App {
  /// The sound, a transition in progress counted as done.
  pub(crate) fn sound_target(&self) -> Sound {
    let audio = &self.ui.audio;
    audio.tween.map_or(audio.live, |tween| tween.to)
  }

  /// The general sound: what plays without a sound of the track, with the volume and the equalizer as they are now.
  pub(crate) fn general_sound(&self) -> Sound {
    let now = self.sound_target();
    match &self.ui.audio.track {
      Some(track) => Sound {
        volume: now.volume,
        eq: now.eq,
        eq_bands: now.eq_bands,
        ..track.general
      },
      None => now,
    }
  }

  /// Canonical ID of the current track, outside a jam: the only time a track has a sound of its own.
  fn sound_track_id(&self) -> Option<String> {
    self
      .player
      .current
      .as_ref()
      .filter(|_| self.jam.is_none() && !self.blind_active())
      .map(|track| track.canonical_id(&self.data.platform))
  }

  /// A general transition cut short by a track sound would never be written: it is, at its target.
  fn keep_general_transition(&mut self) -> Vec<Effect> {
    if self.ui.audio.track.is_none() && self.ui.audio.tween.is_some() {
      self.persist_sound()
    } else {
      Vec::new()
    }
  }

  /// Follows the current track, at once: its pinned sound, the general one otherwise. The same track keeps what it has.
  pub(crate) fn sync_track_sound(&mut self) -> Vec<Effect> {
    let id = self.sound_track_id();
    if let (Some(track), Some(id)) = (&self.ui.audio.track, &id)
      && track.id == *id
    {
      return Vec::new();
    }
    let pinned = id.and_then(|id| {
      let choice = self.data.track_sound(&id)?.clone();
      let effects = choice.effects()?;
      Some((id, choice, effects))
    });
    if pinned.is_none() && self.ui.audio.track.is_none() {
      return Vec::new();
    }
    let mut effects = self.keep_general_transition();
    let general = self.general_sound();
    let target = match pinned {
      Some((id, choice, own)) => {
        self.ui.audio.track = Some(TrackSound {
          id,
          choice,
          pinned: true,
          general,
        });
        own.apply_to(general)
      }
      None => {
        self.ui.audio.track = None;
        general
      }
    };
    effects.extend(self.move_sound_to(target, false));
    effects
  }

  /// Pill of the current track.
  pub(crate) fn pick_track_preset(&mut self, preset_id: &str) -> Vec<Effect> {
    let Some(preset) = default_presets()
      .into_iter()
      .find(|preset| preset.id == preset_id)
    else {
      return Vec::new();
    };
    if self.jam.is_some() {
      return self.jam_apply_preset(&preset);
    }
    let Some(id) = self.sound_track_id() else {
      return Vec::new();
    };
    let general = self.general_sound();
    // "Original" over a neutral general sound: nothing to keep for the track.
    if preset.id == DEFAULT_PRESET && TrackEffects::of(&general) == TrackEffects::default() {
      let mut effects = self.forget_track_sound();
      effects.extend(self.move_sound_to(general, true));
      return effects;
    }
    let mut effects = self.keep_general_transition();
    let pinned = self.ui.audio.track.as_ref().is_some_and(|t| t.pinned);
    let choice = TrackChoice::Preset(preset.id);
    if pinned {
      self.data.pin_track_sound(id.clone(), choice.clone());
      effects.push(self.data_changed());
    }
    self.ui.audio.track = Some(TrackSound {
      id,
      choice,
      pinned,
      general,
    });
    let target = TrackEffects::of(&preset.settings).apply_to(general);
    effects.extend(self.move_sound_to(target, true));
    effects
  }

  /// "Keep for this track". Unpinned, the sound stays until the next track.
  pub(crate) fn toggle_track_pin(&mut self) -> Vec<Effect> {
    let Some(id) = self.sound_track_id() else {
      return Vec::new();
    };
    let mut effects = Vec::new();
    if let Some(track) = &mut self.ui.audio.track {
      track.pinned = !track.pinned;
      if track.pinned {
        let choice = track.choice.clone();
        self.data.pin_track_sound(id, choice);
      } else {
        self.data.unpin_track_sound(&id);
      }
    } else {
      effects.extend(self.keep_general_transition());
      let general = self.general_sound();
      let heard = TrackEffects::of(&general);
      // The lit pill if it is exactly what is heard, else a free setting.
      let choice = self
        .lit_track_preset()
        .map(|preset| TrackChoice::Preset(preset.to_string()))
        .filter(|choice| choice.effects() == Some(heard))
        .unwrap_or(TrackChoice::Effects(heard));
      self.data.pin_track_sound(id.clone(), choice.clone());
      self.ui.audio.track = Some(TrackSound {
        id,
        choice,
        pinned: true,
        general,
      });
    }
    effects.push(self.data_changed());
    effects
  }

  /// The effects moved while the track has its own sound: they set that one. The volume and the equalizer do not.
  pub(crate) fn adjust_track_sound(&mut self) {
    let now = TrackEffects::of(&self.ui.audio.live);
    let Some(track) = &mut self.ui.audio.track else {
      return;
    };
    if track.choice.effects() == Some(now) {
      return;
    }
    track.choice = TrackChoice::Effects(now);
    if track.pinned {
      // Written with the end of the gesture, or by any later write of the data.
      self
        .data
        .pin_track_sound(track.id.clone(), track.choice.clone());
    }
  }

  /// The general list acts on the general sound: the current track loses its own one, pin included.
  pub(crate) fn forget_track_sound(&mut self) -> Vec<Effect> {
    // Always `None` in a jam, where the pins stay.
    self.ui.audio.track = None;
    let Some(id) = self.sound_track_id() else {
      return Vec::new();
    };
    if self.data.unpin_track_sound(&id) {
      vec![self.data_changed()]
    } else {
      Vec::new()
    }
  }

  /// Entering a jam: the general sound comes back, the pins are left alone.
  pub(crate) fn leave_track_sound(&mut self) -> Vec<Effect> {
    if self.ui.audio.track.is_none() {
      return Vec::new();
    }
    let general = self.general_sound();
    self.ui.audio.track = None;
    self.move_sound_to(general, false)
  }

  /// The next track plays another sound than the one heard: no crossfade, the current one goes to its end.
  pub(crate) fn next_track_changes_sound(&self) -> bool {
    if self.jam.is_some() {
      return false;
    }
    let data = &self.data;
    // In shuffle, a plugin that picks leaves the next track unknown.
    let next = if self.plugins.picks && self.player.shuffle {
      None
    } else {
      self
        .player
        .upcoming(&|track| data.is_blocked(track))
        .map(|track| track.canonical_id(&data.platform))
    };
    if let (Some(track), Some(next)) = (&self.ui.audio.track, &next)
      && track.id == *next
    {
      return false;
    }
    let wanted = next
      .and_then(|id| data.track_sound(&id)?.effects())
      .unwrap_or_else(|| TrackEffects::of(&self.general_sound()));
    wanted != TrackEffects::of(&self.sound_target())
  }

  /// Sound a download "with effects" renders: what is heard for the current track, its own one for another.
  pub(crate) fn download_sound(&self, track: &Track) -> Sound {
    let current = self
      .player
      .current
      .as_ref()
      .is_some_and(|current| current.is_same(track, &self.data.platform));
    if current || self.jam.is_some() {
      return self.ui.audio.live;
    }
    let general = self.general_sound();
    self
      .data
      .track_sound(&track.canonical_id(&self.data.platform))
      .and_then(TrackChoice::effects)
      .map_or(general, |own| own.apply_to(general))
  }

  #[must_use]
  pub fn track_sound_pinned(&self) -> bool {
    self
      .ui
      .audio
      .track
      .as_ref()
      .is_some_and(|track| track.pinned)
  }

  /// Pill lit: that of the sound of the track, else that of the general preset, else "Original" over a neutral sound.
  #[must_use]
  pub fn lit_track_preset(&self) -> Option<&'static str> {
    let neutral =
      |effects: TrackEffects| (effects == TrackEffects::default()).then_some(DEFAULT_PRESET);
    let mut pills = TRACK_PILLS.iter().map(|(id, _)| *id);
    if let Some(track) = &self.ui.audio.track {
      return match &track.choice {
        TrackChoice::Preset(id) => pills.find(|pill| pill == id),
        TrackChoice::Effects(effects) => neutral(*effects),
      };
    }
    let active = self.active_preset();
    pills
      .find(|pill| *pill != DEFAULT_PRESET && *pill == active)
      .or_else(|| neutral(TrackEffects::of(&self.sound_target())))
  }
}

#[cfg(test)]
#[path = "track_sound_tests.rs"]
mod tests;
