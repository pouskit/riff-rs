use super::*;
use crate::app::Message;
use crate::audio_prefs::{AudioMessage, SoundField};
use crate::i18n::I18n;
use crate::jam::{JamEvent, JamMessage};
use crate::settings::{LegacyStorage, NativeSettings};
use crate::system::bridge;
use crate::ui::{ListId, PlayerMessage, UiMessage};
use crate::user_data::{Track, UserData};
use crate::window::PersistedWindowState;
use riff_audio::Event as AudioEvent;
use std::time::Duration;

fn track(id: &str) -> Track {
  Track {
    id: Some(id.to_string()),
    title: Some(format!("Track {id}")),
    artist: Some("Artist".to_string()),
    duration: Some(200.0),
    url: Some(format!("https://example.org/{id}")),
    platform: Some("ytmusic".to_string()),
    ..Track::default()
  }
}

fn key(id: &str) -> String {
  track(id).canonical_id("ytmusic")
}

/// Queue `a`, `b`, `c`, `a` playing.
fn app() -> App {
  let mut app = App::new(
    PersistedWindowState::default(),
    NativeSettings::default(),
    I18n::default(),
  )
  .with_data(UserData {
    autoplay: false,
    ..UserData::default()
  });
  app.player.queue = vec![track("a"), track("b"), track("c")];
  play(&mut app, 0);
  app
}

fn play(app: &mut App, index: usize) -> Vec<Effect> {
  app.player.index = Some(index);
  app.player.current = app.player.queue.get(index).cloned();
  app.start_current(None)
}

/// Sends, then lets the transition of a preset run to its end.
fn send(app: &mut App, message: AudioMessage) -> Vec<Effect> {
  let mut effects = app.update(Message::AudioPrefs(message));
  while app.ui.audio.tween.is_some() {
    effects.extend(app.update(Message::AudioPrefs(AudioMessage::TweenTick)));
  }
  effects
}

fn pick(app: &mut App, preset: &str) -> Vec<Effect> {
  send(app, AudioMessage::TrackPreset(preset.to_string()))
}

fn pin(app: &mut App) -> Vec<Effect> {
  send(app, AudioMessage::PinTrackSound)
}

fn set(app: &mut App, field: SoundField, value: f32) {
  send(app, AudioMessage::Set(field, value));
  send(app, AudioMessage::Commit);
}

fn engine(effects: &[Effect]) -> Option<riff_audio::AudioSettings> {
  effects.iter().rev().find_map(|effect| match effect {
    Effect::AudioSound(settings) => Some(**settings),
    _ => None,
  })
}

fn pinned(app: &App, id: &str) -> Option<TrackChoice> {
  app.data.track_sound(&key(id)).cloned()
}

fn preset_choice(id: &str) -> Option<TrackChoice> {
  Some(TrackChoice::Preset(id.to_string()))
}

#[track_caller]
fn assert_heard(app: &App, speed_pitch: f32, reverb: f32, rain: f32) {
  let live = app.ui.audio.live;
  assert_eq!(
    (live.speed_pitch, live.reverb, live.rain),
    (speed_pitch, reverb, rain)
  );
}

#[test]
fn a_pinned_sound_follows_its_track_and_only_it() {
  let mut app = app();
  let effects = pick(&mut app, "p_slowed_rain");
  assert_eq!(engine(&effects).map(|e| e.rain), Some(45.0));
  pin(&mut app);
  assert_eq!(pinned(&app, "a"), preset_choice("p_slowed_rain"));

  let effects = play(&mut app, 1);
  assert_heard(&app, 1.0, 0.0, 0.0);
  // After the pause of the old track, before the new one is asked for.
  let order: Vec<u8> = effects
    .iter()
    .filter_map(|effect| match effect {
      Effect::AudioPause => Some(0),
      Effect::AudioSound(_) => Some(1),
      Effect::ResolveTrack { .. } => Some(2),
      _ => None,
    })
    .collect();
  assert_eq!(order, [0, 1, 2]);

  let effects = play(&mut app, 0);
  assert_heard(&app, 0.82, 65.0, 45.0);
  assert!(app.ui.audio.tween.is_none());
  assert_eq!(engine(&effects).map(|e| e.speed_pitch), Some(0.82));
}

#[test]
fn a_choice_that_is_not_pinned_lasts_while_the_track_stays() {
  let mut app = app();
  pick(&mut app, "p_nightcore");
  // Same track started again: repeat, or the previous button at the head of the queue.
  let effects = play(&mut app, 0);
  assert!(engine(&effects).is_none());
  assert_heard(&app, 1.25, 20.0, 0.0);
  play(&mut app, 1);
  play(&mut app, 0);
  assert_heard(&app, 1.0, 0.0, 0.0);
  assert_eq!(pinned(&app, "a"), None);
}

#[test]
fn a_track_sound_is_never_written_as_the_general_one() {
  let mut app = app();
  set(&mut app, SoundField::Echo, 10.0);
  let general = app.settings.sound.audio;
  pick(&mut app, "p_slowed");
  pin(&mut app);
  let effects = send(&mut app, AudioMessage::Commit);
  let saved = effects.iter().find_map(|effect| match effect {
    Effect::SaveSettings(settings) => Some(settings.sound.audio),
    _ => None,
  });
  assert_eq!(saved, Some(general));
  set(&mut app, SoundField::Reverb, 30.0);
  assert_eq!(app.settings.sound.audio, general);
  assert_eq!(app.settings.sound.active_preset, "p_default");
  // What the account export and the Discord activity read.
  assert_eq!(app.settings.to_legacy_entries()["riff_audio_settings"], {
    serde_json::Value::String(serde_json::to_string(&general).unwrap())
  });
}

#[test]
fn an_effect_slider_sets_the_sound_of_the_track() {
  let mut app = app();
  pick(&mut app, "p_slowed");
  pin(&mut app);
  let generation = app.data_generation;
  set(&mut app, SoundField::Rain, 30.0);
  assert_eq!(app.data_generation, generation + 1, "one write per gesture");
  let Some(TrackChoice::Effects(effects)) = pinned(&app, "a") else {
    panic!("a free setting");
  };
  assert_eq!((effects.speed_pitch, effects.rain), (0.82, 30.0));
  play(&mut app, 1);
  assert_heard(&app, 1.0, 0.0, 0.0);
  play(&mut app, 0);
  assert_heard(&app, 0.82, 65.0, 30.0);
}

#[test]
fn the_volume_and_the_equalizer_stay_general_during_a_track_sound() {
  let mut app = app();
  pick(&mut app, "p_bathroom");
  assert_eq!(app.ui.audio.live.volume, 1.0, "not the preset volume");
  pin(&mut app);
  set(&mut app, SoundField::Band(1), 6.0);
  set(&mut app, SoundField::Volume, 1.4);
  assert_eq!(pinned(&app, "a"), preset_choice("p_bathroom"));
  assert_eq!(app.settings.sound.audio.eq_bands[1], 6.0);
  assert_eq!(app.settings.sound.audio.volume, 1.4);
  assert_eq!(app.settings.sound.audio.muffled, 0.0);
  play(&mut app, 1);
  assert_eq!(
    (app.ui.audio.live.eq_bands[1], app.ui.audio.live.volume),
    (6.0, 1.4)
  );
  play(&mut app, 0);
  assert_eq!(
    (app.ui.audio.live.eq_bands[1], app.ui.audio.live.muffled),
    (6.0, 85.0)
  );
}

#[test]
fn unpinning_forgets_the_entry_and_keeps_the_sound_until_the_next_track() {
  let mut app = app();
  pick(&mut app, "p_slowed");
  pin(&mut app);
  pick(&mut app, "p_nightcore");
  assert_eq!(pinned(&app, "a"), preset_choice("p_nightcore"), "replaced");
  pin(&mut app);
  assert_eq!(pinned(&app, "a"), None);
  assert_heard(&app, 1.25, 20.0, 0.0);
  play(&mut app, 1);
  play(&mut app, 0);
  assert_heard(&app, 1.0, 0.0, 0.0);
}

#[test]
fn keep_for_this_track_keeps_what_is_heard() {
  let mut app = app();
  send(
    &mut app,
    AudioMessage::ApplyPreset("p_nightcore".to_string()),
  );
  pin(&mut app);
  assert_eq!(pinned(&app, "a"), preset_choice("p_nightcore"));
  play(&mut app, 1);
  set(&mut app, SoundField::Echo, 33.0);
  pin(&mut app);
  assert!(matches!(
    pinned(&app, "b"),
    Some(TrackChoice::Effects(effects)) if effects.echo == 33.0
  ));
}

#[test]
fn original_is_neutral_and_drops_the_track_sound_over_a_neutral_general_one() {
  let mut app = app();
  pick(&mut app, "p_slowed");
  pin(&mut app);
  pick(&mut app, "p_default");
  assert_eq!(pinned(&app, "a"), None);
  assert!(app.ui.audio.track.is_none());
  assert_heard(&app, 1.0, 0.0, 0.0);

  // A general sound that is not neutral: "Original" is a choice like another.
  send(
    &mut app,
    AudioMessage::ApplyPreset("p_nightcore".to_string()),
  );
  pick(&mut app, "p_default");
  pin(&mut app);
  assert_eq!(pinned(&app, "a"), preset_choice("p_default"));
  assert_heard(&app, 1.0, 0.0, 0.0);
  play(&mut app, 1);
  assert_heard(&app, 1.25, 20.0, 0.0);
}

#[test]
fn a_general_preset_or_a_reset_drops_the_sound_of_the_track() {
  for message in [
    AudioMessage::ApplyPreset("p_nightcore".to_string()),
    AudioMessage::ResetAll,
  ] {
    let mut app = app();
    pick(&mut app, "p_slowed");
    pin(&mut app);
    send(&mut app, message.clone());
    assert_eq!(pinned(&app, "a"), None, "{message:?}");
    assert!(app.ui.audio.track.is_none(), "{message:?}");
    assert_eq!(app.settings.sound.audio, app.ui.audio.live, "{message:?}");
  }
}

#[test]
fn a_preset_saved_from_a_track_sound_does_not_become_the_general_one() {
  let mut app = app();
  pick(&mut app, "p_slowed");
  send(&mut app, AudioMessage::NewPreset);
  send(&mut app, AudioMessage::PresetName("Mine".to_string()));
  send(&mut app, AudioMessage::PresetSave);
  assert_eq!(app.settings.sound.custom_presets.len(), 1);
  assert_eq!(app.settings.sound.active_preset, "p_default");
  assert_eq!(app.settings.sound.audio.reverb, 0.0);
}

#[test]
fn a_write_or_a_slider_during_a_transition_keeps_the_general_sound() {
  let mut app = app();
  pick(&mut app, "p_slowed");
  // Back to the general sound, half way.
  app.update(Message::AudioPrefs(AudioMessage::TrackPreset(
    "p_default".to_string(),
  )));
  for _ in 0..10 {
    app.update(Message::AudioPrefs(AudioMessage::TweenTick));
  }
  assert!(app.ui.audio.live.reverb > 0.0);
  app.update(Message::AudioPrefs(AudioMessage::Commit));
  assert_eq!(app.settings.sound.audio.reverb, 0.0);
  set(&mut app, SoundField::Band(1), 3.0);
  assert_eq!(app.settings.sound.audio.reverb, 0.0);
  assert_heard(&app, 1.0, 0.0, 0.0);
}

#[test]
fn the_pill_lit_follows_the_track_then_the_general_preset() {
  let mut app = app();
  assert_eq!(app.lit_track_preset(), Some("p_default"));
  send(
    &mut app,
    AudioMessage::ApplyPreset("p_nightcore".to_string()),
  );
  assert_eq!(app.lit_track_preset(), Some("p_nightcore"));
  pick(&mut app, "p_slowed");
  assert_eq!(app.lit_track_preset(), Some("p_slowed"));
  set(&mut app, SoundField::Echo, 90.0);
  assert_eq!(app.lit_track_preset(), None);
  send(
    &mut app,
    AudioMessage::ApplyPreset("p_distortion".to_string()),
  );
  assert_eq!(app.lit_track_preset(), None, "not among the pills");
}

#[test]
fn the_crossfade_is_avoided_only_when_the_next_track_changes_the_sound() {
  let position = |app: &mut App| {
    app.update(Message::Audio(AudioEvent::Position(Duration::from_secs(
      196,
    ))));
    app
      .player
      .current
      .as_ref()
      .and_then(|track| track.id.clone())
  };
  let playing = || {
    let mut app = app();
    app.player.crossfade = 5;
    app.update(Message::Audio(AudioEvent::Loaded {
      duration: Some(Duration::from_secs(200)),
      sample_rate: 48_000,
    }));
    app
  };
  let mut plain = playing();
  assert_eq!(position(&mut plain).as_deref(), Some("b"), "same sound");

  let mut slowed = playing();
  pick(&mut slowed, "p_slowed");
  assert_eq!(position(&mut slowed).as_deref(), Some("a"));

  let mut next_pinned = playing();
  next_pinned
    .data
    .pin_track_sound(key("b"), TrackChoice::Preset("p_slowed".to_string()));
  assert_eq!(position(&mut next_pinned).as_deref(), Some("a"));

  // Both tracks pinned the same way: the sound does not change.
  let mut both = playing();
  pick(&mut both, "p_slowed");
  both
    .data
    .pin_track_sound(key("b"), TrackChoice::Preset("p_slowed".to_string()));
  assert_eq!(position(&mut both).as_deref(), Some("b"));
}

#[test]
fn a_download_with_effects_renders_the_sound_of_its_own_track() {
  let mut app = app();
  pick(&mut app, "p_slowed_rain");
  assert_eq!(app.download_sound(&track("a")).rain, 45.0);
  assert_eq!(app.download_sound(&track("b")).speed_pitch, 1.0);
  app
    .data
    .pin_track_sound(key("b"), TrackChoice::Preset("p_nightcore".to_string()));
  assert_eq!(app.download_sound(&track("b")).speed_pitch, 1.25);
  app.ui.download.track = Some(Box::new(track("a")));
  app.ui.download.with_effects = true;
  let job = app.download_job().expect("job");
  assert!(matches!(
    job.plan,
    crate::download_ui::DownloadPlan::Rendered { settings, .. } if settings.rain == 45.0
  ));
}

#[test]
fn the_discord_rate_is_that_of_the_track_sound() {
  let mut app = app();
  pick(&mut app, "p_slowed_plain");
  assert!((bridge::discord_rate(&app) - 0.85).abs() < 1e-6);
  play(&mut app, 1);
  assert!((bridge::discord_rate(&app) - 1.0).abs() < 1e-6);
}

#[test]
fn a_launch_gives_back_the_pinned_sound_of_the_resumed_track() {
  let mut app = app();
  app
    .data
    .pin_track_sound(key("a"), TrackChoice::Preset("p_slowed".to_string()));
  app.ui.audio.track = None;
  // Settings replaced as a whole (restore of a backup, account import), and the launch.
  for effects in [app.replaced_sound(), app.start_or_hold()] {
    assert_eq!(engine(&effects).map(|e| e.speed_pitch), Some(0.82));
    assert_heard(&app, 0.82, 65.0, 0.0);
    assert_eq!(app.settings.sound.audio.speed_pitch, 1.0);
  }
}

#[test]
fn a_jam_takes_the_general_sound_and_gives_the_track_its_own_back() {
  let mut app = app();
  app.data.favorites = vec![track("a"), track("b")];
  app.refresh_orders();
  app.update(Message::Ui(UiMessage::RowActivated(ListId::Favorites, 0)));
  set(&mut app, SoundField::Echo, 5.0);
  pick(&mut app, "p_slowed");
  pin(&mut app);
  app
    .data
    .pin_track_sound(key("b"), TrackChoice::Preset("p_nightcore".to_string()));
  app.update(Message::Jam(JamMessage::Start));
  app.update(Message::Jam(JamMessage::Event(
    1,
    Box::new(JamEvent::Hosting {
      ticket: "riffjam-test".to_string(),
    }),
  )));
  assert_eq!(
    (app.ui.audio.live.reverb, app.ui.audio.live.echo),
    (0.0, 5.0)
  );
  let jam = app.jam.as_ref().expect("jam");
  assert_eq!(jam.personal.expect("personal").reverb, 0.0);
  assert_eq!(app.settings.sound.audio.reverb, 0.0);
  // Pins are ignored: the pills set the shared sound, with a local ambience, and the pin does nothing.
  pick(&mut app, "p_slowed_rain");
  assert_heard(&app, 0.82, 65.0, 45.0);
  pin(&mut app);
  assert!(app.ui.audio.track.is_none());
  assert_eq!(pinned(&app, "a"), preset_choice("p_slowed"));
  assert_eq!(app.lit_track_preset(), Some("p_slowed_rain"));
  app.update(Message::Player(PlayerMessage::Next));
  assert_heard(&app, 0.82, 65.0, 45.0);
  app.update(Message::Jam(JamMessage::End));
  app.update(Message::Jam(JamMessage::TaskEnded(
    1,
    crate::jam::EndCause::Stopped,
  )));
  assert!(app.jam.is_none());
  assert_eq!(
    app.player.current.as_ref().and_then(|t| t.id.as_deref()),
    Some("b")
  );
  assert_heard(&app, 1.25, 20.0, 0.0);
  assert_eq!(app.settings.sound.audio.reverb, 0.0);
  assert_eq!(app.settings.sound.audio.echo, 5.0);
}

#[test]
fn past_5000_tracks_the_oldest_sound_leaves() {
  let mut data = UserData::default();
  let choice = TrackChoice::Preset("p_slowed".to_string());
  for i in 0..=MAX_TRACK_SOUNDS {
    data.pin_track_sound(format!("ytmusic:{i}"), choice.clone());
  }
  assert_eq!(data.track_sounds.len(), MAX_TRACK_SOUNDS);
  assert_eq!(
    data.track_sounds[0].id,
    format!("ytmusic:{MAX_TRACK_SOUNDS}")
  );
  assert!(data.track_sound("ytmusic:0").is_none());
  assert!(data.track_sound("ytmusic:1").is_some());
  // Pinned again: moved to the head, not written twice.
  data.pin_track_sound("ytmusic:1".to_string(), choice);
  assert_eq!(data.track_sounds.len(), MAX_TRACK_SOUNDS);
  assert_eq!(data.track_sounds[0].id, "ytmusic:1");
}

#[test]
fn an_old_file_and_damaged_entries_are_read() {
  let dir = crate::test_temp::TempDir::new("track-sounds");
  let storage = LegacyStorage::from_entries(&serde_json::Map::new());
  let load = |content: String| {
    let path = dir.join(format!("{:x}.json", content.len()));
    std::fs::write(&path, content).unwrap();
    UserData::load_or_import(&path, &storage, 0)
  };
  let old = load(r#"{"version":2,"volume":0.3}"#.to_string());
  assert!(old.track_sounds.is_empty());
  assert!(
    serde_json::to_value(&old)
      .unwrap()
      .get("trackSounds")
      .is_none()
  );

  let data = load(
    r#"{"version":2,"trackSounds":[
      {"id":"ytmusic:a","preset":"p_slowed"},
      {"id":"ytmusic:b","effects":{"speedPitch":9,"rain":-4,"volume":2}},
      {"id":"ytmusic:c","preset":"p_from_later"},
      {"preset":"p_slowed"},
      {"id":"ytmusic:d"},
      {"id":"ytmusic:e","effects":"loud"},
      7
    ]}"#
      .to_string(),
  );
  assert_eq!(data.track_sounds.len(), 3);
  let effects = |id: &str| data.track_sound(id).and_then(TrackChoice::effects);
  assert_eq!(effects("ytmusic:a").map(|e| e.reverb), Some(65.0));
  assert_eq!(
    effects("ytmusic:b").map(|e| (e.speed_pitch, e.rain)),
    Some((2.0, 0.0))
  );
  // Unknown preset: kept, without effect.
  assert!(data.track_sound("ytmusic:c").is_some());
  assert_eq!(effects("ytmusic:c"), None);
  let written = serde_json::to_value(&data).unwrap();
  assert_eq!(
    written["trackSounds"][0],
    serde_json::json!({ "id": "ytmusic:a", "preset": "p_slowed" })
  );

  let many: Vec<String> = (0..=MAX_TRACK_SOUNDS)
    .map(|i| format!(r#"{{"id":"ytmusic:{i}","preset":"p_slowed"}}"#))
    .collect();
  let data = load(format!(
    r#"{{"version":2,"trackSounds":[{}]}}"#,
    many.join(",")
  ));
  assert_eq!(data.track_sounds.len(), MAX_TRACK_SOUNDS);
}
