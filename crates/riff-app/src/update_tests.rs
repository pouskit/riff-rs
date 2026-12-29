//! Tests of `update`: playback, search, lists, playlists.

use crate::app::{App, Effect, Message};
use crate::audio_prefs::{AudioMessage, SleepChoice, SleepTimer};
use crate::clock::Clock;
use crate::download_ui::DownloadMessage;
use crate::i18n::I18n;
use crate::images::{self, ImageKey};
use crate::library::FAVORITES_SCOPE;
use crate::lyrics::tvk::TvkMessage;
use crate::lyrics::update::LyricsMessage;
use crate::manage::ManageReply;
use crate::player::Asked;
use crate::prefs::{BoolKey, SettingsMessage};
use crate::resume::ResumePosition;
use crate::screens::Screen;
use crate::settings::NativeSettings;
use crate::stream::{Playable, ResolveError};
use crate::system::idle::Gestures;
use crate::system::idle::tests::Fake;
use crate::ui::{
  ArtistHit, ListCommand, ListId, ListRef, Modal, PlayerMessage, ReplyTag, SearchFilter,
  SearchNext, SidePanel, SidebarTab, TrackCommand, UiMessage, VersionList,
};
use crate::update::{Told, toast_effect};
use crate::user_data::{
  DailyMix, DailyMixes, NewRelease, Playlist, SavedAlbum, SortMode, Track, UserData,
};
use crate::window::PersistedWindowState;
use iced::Point;
use iced::keyboard::Modifiers;
use riff_audio::{AudioError, Event as AudioEvent, Source};
use riff_taste::{End, Moment, Origin};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

fn track(id: &str) -> Track {
  Track {
    id: Some(id.to_string()),
    title: Some(format!("Track {id}")),
    artist: Some(format!("Artiste {id}")),
    duration: Some(200.0),
    url: Some(format!("https://exemple.org/{id}")),
    platform: Some("ytmusic".to_string()),
    ..Track::default()
  }
}

fn tracks(ids: &[&str]) -> Vec<Track> {
  ids.iter().map(|id| track(id)).collect()
}

/// The "For you" row of today, made of these songs.
fn set_row(app: &mut App, ids: &[&str]) {
  app.data.song_mixes = Some(crate::user_data::SongMixes {
    day: Some(app.today()),
    tracks: tracks(ids),
    ..Default::default()
  });
}

fn app_with(data: UserData) -> App {
  let mut app = App::new(
    PersistedWindowState::default(),
    NativeSettings::default(),
    I18n::default(),
  )
  .with_data(data);
  // As once the system has told its country.
  app.ui.explore.system_region = Some(Some("FR".to_string()));
  app
}

fn app() -> App {
  let data = UserData {
    favorites: tracks(&["a", "b", "c"]),
    autoplay: false,
    ..UserData::default()
  };
  app_with(data)
}

fn ui(app: &mut App, message: UiMessage) -> Vec<Effect> {
  app.update(Message::Ui(message))
}

fn player(app: &mut App, message: PlayerMessage) -> Vec<Effect> {
  app.update(Message::Player(message))
}

fn audio(app: &mut App, event: AudioEvent) -> Vec<Effect> {
  app.update(Message::Audio(event))
}

fn current_id(app: &App) -> &str {
  app
    .player
    .current
    .as_ref()
    .and_then(|track| track.id.as_deref())
    .unwrap_or("")
}

fn resolved(effects: &[Effect]) -> Option<(u64, Option<u32>, Duration, bool)> {
  effects.iter().find_map(|effect| match effect {
    Effect::ResolveTrack {
      token,
      crossfade,
      start,
      options,
      ..
    } => Some((*token, *crossfade, *start, options.force_yt_dlp)),
    _ => None,
  })
}

/// `(force_yt_dlp, fresh)` of the requested resolution.
fn modes(effects: &[Effect]) -> Option<(bool, bool)> {
  effects.iter().find_map(|effect| match effect {
    Effect::ResolveTrack { options, .. } => Some((options.force_yt_dlp, options.fresh)),
    _ => None,
  })
}

fn loaded(app: &mut App) {
  audio(
    app,
    AudioEvent::Loaded {
      duration: Some(Duration::from_secs(200)),
      sample_rate: 48_000,
    },
  );
}

fn play_first(app: &mut App) -> Vec<Effect> {
  ui(app, UiMessage::RowActivated(ListId::Favorites, 0))
}

fn source() -> Source {
  Source::File(PathBuf::from("a.mp3"))
}

fn playable() -> Playable {
  source().into()
}

#[test]
fn clicking_a_row_makes_the_list_the_queue_and_asks_for_the_stream() {
  let mut app = app();
  let effects = play_first(&mut app);
  assert_eq!(current_id(&app), "a");
  assert_eq!(app.player.queue.len(), 3);
  assert_eq!(app.player.index, Some(0));
  assert!(app.player.loading);
  let (token, crossfade, start, force) = resolved(&effects).unwrap();
  assert_eq!(
    (token, crossfade, start, force),
    (app.player.token, None, Duration::ZERO, false)
  );
  assert!(effects.contains(&Effect::AudioPause));
  assert!(effects.iter().any(|effect| matches!(effect, Effect::PublishAppState(state) if state["title"] == "Track a" &&state["isPlaying"] == false)));
  assert_eq!(app.data.history[0].id.as_deref(), Some("a"));
}

#[test]
fn the_resolved_stream_is_loaded_and_a_late_one_is_ignored() {
  let mut app = app();
  play_first(&mut app);
  let old = app.player.token;
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 1));
  let start = Duration::ZERO;
  let late = PlayerMessage::Resolved {
    token: old,
    start,
    crossfade: None,
    result: Ok(playable()),
  };
  assert_eq!(player(&mut app, late), Vec::new());
  let now = PlayerMessage::Resolved {
    token: app.player.token,
    start,
    crossfade: None,
    result: Ok(playable()),
  };
  assert!(matches!(
    player(&mut app, now).as_slice(),
    [Effect::AudioLoadSource(_, _, _)]
  ));
}

#[test]
fn a_failed_resolution_stops_and_says_why() {
  let mut app = app();
  play_first(&mut app);
  let message = PlayerMessage::Resolved {
    token: app.player.token,
    start: Duration::ZERO,
    crossfade: None,
    result: Err("raison".into()),
  };
  // Retries already used up: this failure is the last one.
  app.player.resolve_failures = 2;
  let effects = player(&mut app, message);
  assert!(!app.player.loading);
  assert!(!app.playback.is_playing);
  assert!(matches!(effects.as_slice(), [Effect::Toast(text, _)] if text == "raison"));
}

#[test]
fn loaded_starts_playing_once_and_a_device_change_keeps_the_position() {
  let mut app = app();
  play_first(&mut app);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(99)));
  assert_eq!(
    app.playback.position,
    Duration::ZERO,
    "old track position ignored"
  );
  loaded(&mut app);
  assert!(app.playback.is_playing);
  assert!(!app.player.loading);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(42)));
  let effects = audio(
    &mut app,
    AudioEvent::Loaded {
      duration: Some(Duration::from_secs(200)),
      sample_rate: 44_100,
    },
  );
  assert_eq!(app.playback.position, Duration::from_secs(42));
  assert_eq!(effects, Vec::new());
}

#[test]
fn a_track_without_a_duration_gets_the_one_of_its_stream() {
  let file = Track {
    platform: Some("local".to_string()),
    path: Some("a.wav".to_string()),
    id: Some("l".to_string()),
    ..Track::default()
  };
  let mut app = app_with(UserData {
    local_files: vec![file],
    ..UserData::default()
  });
  ui(&mut app, UiMessage::RowActivated(ListId::Local, 0));
  loaded(&mut app);
  assert_eq!(app.data.local_files[0].duration, Some(200.0));
  assert_eq!(app.data.history[0].duration, Some(200.0));
  assert_eq!(app.player.queue[0].duration, Some(200.0));
  assert_eq!(app.player.current.as_ref().unwrap().duration, Some(200.0));
}

#[test]
fn the_end_of_a_track_plays_the_next_one() {
  let mut app = app();
  play_first(&mut app);
  loaded(&mut app);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(199)));
  let effects = audio(&mut app, AudioEvent::Ended);
  assert_eq!(current_id(&app), "b");
  assert!(resolved(&effects).is_some());
}

#[test]
fn the_end_of_the_queue_without_autoplay_or_repeat_goes_back_to_the_start() {
  let mut app = app();
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 2));
  loaded(&mut app);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(199)));
  audio(&mut app, AudioEvent::Ended);
  assert_eq!(current_id(&app), "a");
}

#[test]
fn the_end_of_the_queue_with_repeat_reloads_the_same_track() {
  let mut app = app();
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 2));
  loaded(&mut app);
  player(&mut app, PlayerMessage::ToggleRepeat);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(199)));
  let effects = audio(&mut app, AudioEvent::Ended);
  assert_eq!(current_id(&app), "c");
  assert_eq!(resolved(&effects).unwrap().2, Duration::ZERO);
  assert_eq!(app.playback.position, Duration::ZERO);
}

#[test]
fn the_end_of_the_queue_with_autoplay_appends_tracks() {
  let mut app = app();
  app.data.autoplay = true;
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 2));
  loaded(&mut app);
  let effects = audio(&mut app, AudioEvent::Position(Duration::from_secs(199)));
  assert!(
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::PrepareAutoplay { .. }))
  );
  assert_eq!(
    audio(&mut app, AudioEvent::Ended),
    Vec::new(),
    "preparation already running: wait for it"
  );
  assert_eq!(current_id(&app), "c");
  let effects = player(
    &mut app,
    PlayerMessage::AutoplayReady(tracks(&["a", "x"]).into()),
  );
  assert_eq!(
    current_id(&app),
    "x",
    "a track already in the queue is not resumed"
  );
  assert!(app.player.radio);
  assert!(resolved(&effects).is_some());
}

#[test]
fn autoplay_proposes_neither_liked_nor_blocked_tracks() {
  let mut app = app();
  app.data.autoplay = true;
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 2));
  loaded(&mut app);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(199)));
  audio(&mut app, AudioEvent::Ended);
  app.data.favorites.push(track("l"));
  app.data.toggle_block_track(&track("x"));
  player(
    &mut app,
    PlayerMessage::AutoplayReady(tracks(&["l", "x", "new"]).into()),
  );
  assert_eq!(current_id(&app), "new");
}

#[test]
fn autoplay_skips_another_version_of_a_liked_track() {
  let mut app = app();
  app.data.autoplay = true;
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 2));
  loaded(&mut app);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(199)));
  audio(&mut app, AudioEvent::Ended);
  let mut live = track("l-live");
  live.title = Some("Track l (Live)".to_string());
  live.artist = Some("Artiste l".to_string());
  app.data.favorites.push(track("l"));
  player(
    &mut app,
    PlayerMessage::AutoplayReady(vec![live, track("new")].into()),
  );
  assert_eq!(current_id(&app), "new");
}

#[test]
fn autoplay_without_a_result_loops_like_riff() {
  let mut app = app();
  app.data.autoplay = true;
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 2));
  loaded(&mut app);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(199)));
  audio(&mut app, AudioEvent::Ended);
  player(&mut app, PlayerMessage::AutoplayReady(Vec::new().into()));
  assert_eq!(current_id(&app), "a");
}

#[test]
fn autoplay_prepared_in_advance_starts_at_once_at_the_end() {
  let mut app = app();
  app.data.autoplay = true;
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 2));
  loaded(&mut app);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(6)));
  player(
    &mut app,
    PlayerMessage::AutoplayReady(tracks(&["x"]).into()),
  );
  assert_eq!(current_id(&app), "c", "not yet the end of the track");
  audio(&mut app, AudioEvent::Position(Duration::from_secs(199)));
  let effects = audio(&mut app, AudioEvent::Ended);
  assert_eq!(current_id(&app), "x");
  assert!(resolved(&effects).is_some());
}

#[test]
fn autoplay_is_prepared_after_five_seconds_on_the_last_track() {
  let mut app = app();
  app.data.autoplay = true;
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 2));
  loaded(&mut app);
  let effects = audio(&mut app, AudioEvent::Position(Duration::from_secs(6)));
  assert!(
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::PrepareAutoplay { .. }))
  );
}

#[test]
fn the_next_track_is_prefetched_after_five_seconds() {
  let mut app = app();
  play_first(&mut app);
  loaded(&mut app);
  // What is prepared (`ready_tests`) takes the place of the prefetch: repeating prepares nothing.
  player(&mut app, PlayerMessage::ToggleRepeat);
  let effects = audio(&mut app, AudioEvent::Position(Duration::from_secs(6)));
  assert!(effects.iter().any(|effect| matches!(effect, Effect::CoreJson { path: "/api/prefetch", query, .. } if query.contains(&("id".to_string(), "b".to_string())))));
}

#[test]
fn a_stream_cut_is_recovered_at_the_same_position() {
  let mut app = app();
  play_first(&mut app);
  loaded(&mut app);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(60)));
  let effects = audio(&mut app, AudioEvent::Ended);
  let (_, _, start, _) = resolved(&effects).unwrap();
  assert_eq!(start, Duration::from_secs(60));
  assert_eq!(modes(&effects), Some((false, true)));
  assert_eq!(current_id(&app), "a");
}

#[test]
fn a_premature_end_then_an_error_escalates_to_yt_dlp() {
  let mut app = app();
  play_first(&mut app);
  loaded(&mut app);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(60)));
  let effects = audio(&mut app, AudioEvent::Ended);
  assert_eq!(modes(&effects), Some((false, true)));
  let error = AudioEvent::Error(AudioError::Source("x".to_string()));
  assert_eq!(modes(&audio(&mut app, error)), Some((true, false)));
}

#[test]
fn an_engine_error_retries_twice_then_tells_the_user() {
  let mut app = app();
  play_first(&mut app);
  loaded(&mut app);
  let error = || AudioEvent::Error(AudioError::Source("x".to_string()));
  // First retry: fresh resolution (innertube first). Second: forced `yt-dlp`, last resort.
  assert_eq!(modes(&audio(&mut app, error())), Some((false, true)));
  assert_eq!(modes(&audio(&mut app, error())), Some((true, false)));
  let effects = audio(&mut app, error());
  assert!(
    matches!(effects.as_slice(), [Effect::Toast(text, _)] if text == "Could not load audio stream")
  );
}

#[test]
fn a_dead_audio_engine_stops_playback_and_retries_nothing() {
  let mut app = app();
  play_first(&mut app);
  loaded(&mut app);
  for _ in 0..3 {
    let effects = audio(&mut app, AudioEvent::Error(AudioError::Stopped));
    assert_eq!(modes(&effects), None, "{effects:?}");
    assert!(
      matches!(&effects[0], Effect::Toast(text, _) if text == "Sound stopped working. Restart Riff."),
      "{effects:?}"
    );
    assert!(!app.playback.is_playing && !app.player.loading);
    assert!(!app.playback.resume_on_device);
  }
}

#[test]
fn thirty_seconds_of_playback_after_a_retry_restores_the_retries() {
  let mut app = app();
  play_first(&mut app);
  loaded(&mut app);
  let error = || AudioEvent::Error(AudioError::Source("x".to_string()));
  for _ in 0..3 {
    audio(&mut app, AudioEvent::Position(Duration::from_secs(10)));
    assert_eq!(modes(&audio(&mut app, error())), Some((false, true)));
    loaded(&mut app);
    audio(&mut app, AudioEvent::Position(Duration::from_secs(10)));
    audio(&mut app, AudioEvent::Position(Duration::from_secs(39)));
    assert_eq!(app.player.stream_retries, 1, "29 s: not enough");
    audio(&mut app, AudioEvent::Position(Duration::from_secs(40)));
    assert_eq!(app.player.stream_retries, 0);
  }
}

#[test]
fn a_missing_local_file_says_so() {
  let mut app = app();
  let local = Track {
    platform: Some("local".to_string()),
    path: Some("a.mp3".to_string()),
    ..track("l")
  };
  app.data.local_files = vec![local];
  app.refresh_orders();
  ui(&mut app, UiMessage::RowActivated(ListId::Local, 0));
  let effects = audio(
    &mut app,
    AudioEvent::Error(AudioError::Source("x".to_string())),
  );
  assert!(
    matches!(effects.as_slice(), [Effect::Toast(text, _)] if text == "File missing from library")
  );
}

#[test]
fn the_crossfade_starts_the_next_track_without_stopping_the_current_one() {
  let mut app = app();
  app.player.crossfade = 6;
  play_first(&mut app);
  loaded(&mut app);
  let effects = audio(&mut app, AudioEvent::Position(Duration::from_secs(194)));
  assert_eq!(current_id(&app), "b");
  assert_eq!(resolved(&effects).unwrap().1, Some(6));
  assert!(!effects.contains(&Effect::AudioPause));
  assert!(app.player.crossfade_pending);
  assert_eq!(
    audio(&mut app, AudioEvent::Ended),
    Vec::new(),
    "old track end ignored"
  );
  let message = PlayerMessage::Resolved {
    token: app.player.token,
    start: Duration::ZERO,
    crossfade: Some(6),
    result: Ok(playable()),
  };
  assert!(matches!(
    player(&mut app, message).as_slice(),
    [Effect::AudioCrossfade(_, 6, _)]
  ));
  loaded(&mut app);
  assert!(!app.player.crossfade_pending);
}

#[test]
fn the_crossfade_also_applies_to_autoplay_prepared_in_advance() {
  let mut app = app();
  app.data.autoplay = true;
  app.player.crossfade = 6;
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 2));
  loaded(&mut app);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(6)));
  player(
    &mut app,
    PlayerMessage::AutoplayReady(tracks(&["x"]).into()),
  );
  let effects = audio(&mut app, AudioEvent::Position(Duration::from_secs(194)));
  assert_eq!(current_id(&app), "x");
  assert_eq!(resolved(&effects).unwrap().1, Some(6));
  assert!(!effects.contains(&Effect::AudioPause));
}

#[test]
fn the_crossfade_waits_for_autoplay_results() {
  let mut app = app();
  app.data.autoplay = true;
  app.player.crossfade = 6;
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 2));
  loaded(&mut app);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(194)));
  assert_eq!(
    current_id(&app),
    "c",
    "the track continues during the search"
  );
  audio(&mut app, AudioEvent::Ended);
  let effects = player(
    &mut app,
    PlayerMessage::AutoplayReady(tracks(&["x"]).into()),
  );
  assert_eq!(current_id(&app), "x");
  assert_eq!(resolved(&effects).unwrap().1, Some(6));
  assert!(!effects.contains(&Effect::AudioPause));
}

#[test]
fn the_crossfade_also_applies_to_the_radio_refill() {
  let mut app = app();
  app.player.crossfade = 6;
  set_row(&mut app, &["w"]);
  player(&mut app, PlayerMessage::PlayMyWave);
  loaded(&mut app);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(194)));
  assert!(app.ui.radio_waiting);
  let reply = json!({ "tracks": tracks(&["w", "new"]) });
  let effects = radio_reply(&mut app, reply);
  assert_eq!(current_id(&app), "new");
  assert_eq!(resolved(&effects).unwrap().1, Some(6));
  assert!(!effects.contains(&Effect::AudioPause));
}

#[test]
fn a_manual_choice_cancels_the_crossfade_in_waiting() {
  let mut app = app();
  app.data.autoplay = true;
  app.player.crossfade = 6;
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 2));
  loaded(&mut app);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(194)));
  let effects = play_first(&mut app);
  assert_eq!(resolved(&effects).unwrap().1, None);
  loaded(&mut app);
  player(
    &mut app,
    PlayerMessage::AutoplayReady(tracks(&["x"]).into()),
  );
  assert_eq!(
    current_id(&app),
    "a",
    "a late response does not replace the user's choice"
  );
  app.player.crossfade = 0;
  audio(&mut app, AudioEvent::Position(Duration::from_secs(199)));
  let effects = audio(&mut app, AudioEvent::Ended);
  assert_eq!(current_id(&app), "b");
  assert_eq!(
    resolved(&effects).unwrap().1,
    None,
    "normal end, no fade left pending"
  );
}

#[test]
fn a_manual_choice_cancels_a_radio_refill_in_waiting() {
  let mut app = app();
  set_row(&mut app, &["w"]);
  player(&mut app, PlayerMessage::PlayMyWave);
  loaded(&mut app);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(199)));
  audio(&mut app, AudioEvent::Ended);
  assert!(app.ui.radio_waiting);
  play_first(&mut app);
  assert!(!app.ui.radio_waiting);
}

#[test]
fn previous_after_three_seconds_seeks_to_the_start() {
  let mut app = app();
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 1));
  loaded(&mut app);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(10)));
  assert_eq!(
    player(&mut app, PlayerMessage::Prev),
    vec![Effect::AudioSeek(Duration::ZERO),]
  );
  assert_eq!(current_id(&app), "b");
  let effects = player(&mut app, PlayerMessage::Prev);
  assert_eq!(current_id(&app), "a");
  assert!(resolved(&effects).is_some());
}

#[test]
fn previous_skips_the_blocked_tracks_of_the_history() {
  let mut app = app();
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 0));
  player(&mut app, PlayerMessage::Next);
  player(&mut app, PlayerMessage::Next);
  assert_eq!(current_id(&app), "c");
  app.data.toggle_block_track(&track("b"));
  player(&mut app, PlayerMessage::Prev);
  assert_eq!(current_id(&app), "a");
}

#[test]
fn previous_skips_the_blocked_tracks_of_the_queue() {
  let mut app = app();
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 2));
  app.data.toggle_block_track(&track("b"));
  player(&mut app, PlayerMessage::Prev);
  assert_eq!(current_id(&app), "a");
}

#[test]
fn previous_does_nothing_when_every_other_track_is_blocked() {
  let mut app = app();
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 2));
  app.data.toggle_block_track(&track("a"));
  app.data.toggle_block_track(&track("b"));
  assert_eq!(player(&mut app, PlayerMessage::Prev), Vec::new());
  assert_eq!(current_id(&app), "c");
}

#[test]
fn shuffle_and_repeat_are_remembered() {
  let mut app = app();
  let effects = player(&mut app, PlayerMessage::ToggleShuffle);
  assert!(app.player.shuffle && app.data.shuffle);
  assert!(matches!(effects.as_slice(), [Effect::ScheduleSave(_)]));
  player(&mut app, PlayerMessage::ToggleRepeat);
  assert!(app.player.repeat && app.data.repeat);
}

#[test]
fn play_pause_toggles_and_without_a_track_starts_the_radio() {
  let mut app = app();
  assert_eq!(player(&mut app, PlayerMessage::TogglePlay), Vec::new());
  set_row(&mut app, &["w", "x"]);
  player(&mut app, PlayerMessage::TogglePlay);
  assert_eq!(current_id(&app), "w");
  assert!(app.player.radio);
  loaded(&mut app);
  let effects = player(&mut app, PlayerMessage::TogglePlay);
  assert!(effects.contains(&Effect::AudioPause));
  assert!(!app.playback.is_playing);
  let effects = player(&mut app, PlayerMessage::TogglePlay);
  assert!(effects.contains(&Effect::AudioPlay));
  assert!(app.playback.is_playing);
}

#[test]
fn seeking_by_keyboard_stays_inside_the_track() {
  let mut app = app();
  play_first(&mut app);
  loaded(&mut app);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(3)));
  assert_eq!(
    player(&mut app, PlayerMessage::SeekBy(-5.0)),
    vec![Effect::AudioSeek(Duration::ZERO),]
  );
  audio(&mut app, AudioEvent::Position(Duration::from_secs(198)));
  assert_eq!(
    player(&mut app, PlayerMessage::SeekBy(5.0)),
    vec![Effect::AudioSeek(Duration::from_secs(200)),]
  );
}

#[test]
fn volume_and_mute_reach_the_engine_and_are_saved() {
  let mut app = app();
  let effects = player(&mut app, PlayerMessage::Volume(0.5));
  assert_eq!(effects[0], Effect::AudioMix(0.5, false));
  player(&mut app, PlayerMessage::VolumeBy(1.0));
  assert!((app.data.volume - 0.55).abs() < 1e-6);
  let effects = player(&mut app, PlayerMessage::ToggleMute);
  assert!(app.data.muted);
  assert_eq!(effects[0], Effect::AudioMix(app.data.volume, true));
  player(&mut app, PlayerMessage::Volume(0.2));
  assert!(!app.data.muted, "moving the volume restores the sound");
}

fn resolved_with(app: &mut App, loudness: Option<f64>, crossfade: Option<u32>) -> Vec<Effect> {
  let message = PlayerMessage::Resolved {
    token: app.player.token,
    start: Duration::ZERO,
    crossfade,
    result: Ok(Playable {
      source: source(),
      loudness,
    }),
  };
  player(app, message)
}

/// Gain and measure asked of the engine for the loaded source.
fn level_of(effects: &[Effect]) -> (f32, Option<String>) {
  effects
    .iter()
    .find_map(|effect| match effect {
      Effect::AudioLoadSource(_, _, level) | Effect::AudioCrossfade(_, _, level) => {
        Some((level.gain_db, level.measure.as_deref().map(str::to_string)))
      }
      _ => None,
    })
    .expect("a source was loaded")
}

fn writes_loudness(effects: &[Effect]) -> bool {
  effects
    .iter()
    .any(|effect| matches!(effect, Effect::WriteLoudness(..)))
}

fn measured(app: &mut App, key: &str, lkfs: f64) -> Vec<Effect> {
  audio(
    app,
    AudioEvent::Loudness {
      key: key.into(),
      lkfs,
    },
  )
}

#[test]
fn a_track_never_met_plays_as_is_and_is_measured() {
  let mut app = app();
  play_first(&mut app);
  let effects = resolved_with(&mut app, None, None);
  assert_eq!(level_of(&effects), (0.0, Some("ytmusic:a".to_string())));
  assert!(!writes_loudness(&effects));
  // The measure is for the next time: nothing changes now.
  let effects = measured(&mut app, "ytmusic:a", -10.0);
  assert!(writes_loudness(&effects), "{effects:?}");
  assert!(
    !effects
      .iter()
      .any(|effect| matches!(effect, Effect::TrackGain(_)))
  );
  play_first(&mut app);
  assert_eq!(level_of(&resolved_with(&mut app, None, None)), (-4.0, None));
}

#[test]
fn the_loudness_of_the_stream_sets_the_gain_and_is_kept() {
  let mut app = app();
  app.data.crossfade = 6;
  play_first(&mut app);
  let effects = resolved_with(&mut app, Some(-18.0), Some(6));
  assert_eq!(level_of(&effects), (4.0, None));
  assert!(writes_loudness(&effects));
  assert_eq!(app.loudness.get("ytmusic:a"), Some(-18.0));
  // A downloaded copy later resolves without a level.
  play_first(&mut app);
  assert_eq!(level_of(&resolved_with(&mut app, None, None)), (4.0, None));
}

#[test]
fn a_chosen_version_has_its_own_loudness() {
  let mut app = app();
  app.data.favorites[0].set_chosen_video(Some("bbbbbbbbbbb"));
  assert!(app.loudness.record("ytmusic:a", -18.0));
  play_first(&mut app);
  let effects = resolved_with(&mut app, None, None);
  assert_eq!(
    level_of(&effects),
    (0.0, Some("youtube:bbbbbbbbbbb".to_string()))
  );
}

#[test]
fn normalization_off_plays_as_is_but_still_measures() {
  let mut app = app();
  app.data.normalize = false;
  play_first(&mut app);
  let effects = resolved_with(&mut app, None, None);
  assert_eq!(level_of(&effects), (0.0, Some("ytmusic:a".to_string())));
  play_first(&mut app);
  let effects = resolved_with(&mut app, Some(-10.0), None);
  assert_eq!(level_of(&effects), (0.0, None));
  let on = app.update(Message::Settings(SettingsMessage::SetBool(
    BoolKey::Normalize,
    true,
  )));
  assert!(on.contains(&Effect::TrackGain(-4.0)), "{on:?}");
}

#[test]
fn a_cover_is_only_fetched_for_the_theme_in_auto_mode() {
  let mut app = app();
  app.data.favorites[0].thumbnail = Some("https://x/y.jpg".to_string());
  app.refresh_orders();
  let effects = play_first(&mut app);
  assert!(
    !effects
      .iter()
      .any(|effect| matches!(effect, Effect::FetchCover(_)))
  );
  app.settings.theme_mode = crate::settings::ThemeMode::Auto;
  let effects = play_first(&mut app);
  assert!(effects.contains(&Effect::FetchCover("https://x/y.jpg".to_string())));
}

#[test]
fn a_track_without_a_cover_asks_for_one_and_applies_it() {
  let mut app = app();
  app.data.favorites[0].id = Some("sans-pochette".to_string());
  app.refresh_orders();
  let effects = play_first(&mut app);
  assert!(effects.iter().any(|effect| matches!(
    effect,
    Effect::CoreJson {
      path: "/api/track-cover",
      ..
    }
  )));
  let token = app.player.token;
  ui(
    &mut app,
    UiMessage::Reply(
      ReplyTag::TrackCover { token },
      Ok(json!({ "cover": "c.png" })),
    ),
  );
  assert_eq!(
    app.player.current.as_ref().unwrap().thumbnail.as_deref(),
    Some("c.png")
  );
}

fn track_cover_requests(effects: &[Effect]) -> usize {
  effects
    .iter()
    .filter(|effect| {
      matches!(
        effect,
        Effect::CoreJson {
          path: "/api/track-cover",
          ..
        }
      )
    })
    .count()
}

fn cover_failed(app: &mut App, url: &str) -> Vec<Effect> {
  app.update(Message::ImageLoaded(
    ImageKey::new(url, images::SIZE_ROW),
    Err("boom".to_string()),
  ))
}

#[test]
fn a_failed_now_playing_cover_asks_for_the_fallback_once_per_token() {
  let mut app = app();
  app.data.favorites[0].thumbnail = Some("https://x/dead.jpg".to_string());
  play_first(&mut app);
  assert_eq!(
    track_cover_requests(&cover_failed(&mut app, "https://x/other.jpg")),
    0
  );
  assert_eq!(
    track_cover_requests(&cover_failed(&mut app, "https://x/dead.jpg")),
    1
  );
  assert_eq!(
    track_cover_requests(&cover_failed(&mut app, "https://x/dead.jpg")),
    0
  );
  // A new track gets its own attempt.
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 1));
  app.data.favorites[1].thumbnail = None;
  app.player.current.as_mut().unwrap().thumbnail = Some("https://x/dead2.jpg".to_string());
  assert_eq!(
    track_cover_requests(&cover_failed(&mut app, "https://x/dead2.jpg")),
    1
  );
}

#[test]
fn a_failed_cover_of_a_local_track_has_no_fallback() {
  let mut app = app();
  app.data.favorites[0].thumbnail = Some("https://x/dead.jpg".to_string());
  app.data.favorites[0].platform = Some("local".to_string());
  play_first(&mut app);
  assert_eq!(
    track_cover_requests(&cover_failed(&mut app, "https://x/dead.jpg")),
    0
  );
}

#[test]
fn the_fallback_reply_ignores_the_url_that_just_failed() {
  let mut app = app();
  app.data.favorites[0].cover = Some("https://x/dead.jpg".to_string());
  play_first(&mut app);
  cover_failed(&mut app, "https://x/dead.jpg");
  let token = app.player.token;
  ui(
    &mut app,
    UiMessage::Reply(
      ReplyTag::TrackCover { token },
      Ok(json!({ "cover": "https://x/dead.jpg" })),
    ),
  );
  assert_eq!(app.player.current.as_ref().unwrap().thumbnail, None);
  ui(
    &mut app,
    UiMessage::Reply(
      ReplyTag::TrackCover { token },
      Ok(json!({ "cover": "https://x/itunes.jpg" })),
    ),
  );
  assert_eq!(
    app.player.current.as_ref().unwrap().thumbnail.as_deref(),
    Some("https://x/itunes.jpg")
  );
}

#[test]
fn saving_waits_for_the_last_change() {
  let mut app = app();
  let first = player(&mut app, PlayerMessage::ToggleShuffle);
  let second = player(&mut app, PlayerMessage::ToggleRepeat);
  let [Effect::ScheduleSave(old)] = first.as_slice() else {
    panic!()
  };
  let [Effect::ScheduleSave(new)] = second.as_slice() else {
    panic!()
  };
  assert_eq!(ui(&mut app, UiMessage::SaveDue(*old)), Vec::new());
  assert!(matches!(
    ui(&mut app, UiMessage::SaveDue(*new)).as_slice(),
    [Effect::WriteUserData(..)]
  ));
}

#[test]
fn a_due_save_carries_the_resolved_path_and_a_generation_taken_on_that_path() {
  let mut app = app();
  let scheduled = player(&mut app, PlayerMessage::ToggleShuffle);
  let [Effect::ScheduleSave(generation)] = scheduled.as_slice() else {
    panic!()
  };
  let effects = ui(&mut app, UiMessage::SaveDue(*generation));
  let [Effect::WriteUserData(_, path, taken)] = effects.as_slice() else {
    panic!()
  };
  assert_eq!(path.file_name().unwrap(), "user-data.json");
  assert_eq!(
    riff_core::persist::Store::for_path(path).generation(),
    taken + 1
  );
}

#[test]
fn closing_writes_the_data_at_once() {
  let mut app = app();
  let effects = app.update(Message::CloseStateKnown {
    is_maximized: false,
    is_full_screen: false,
  });
  assert!(
    matches!(effects.as_slice(), [Effect::SaveWindowAndExit(_, Some(data))] if data.favorites.len() == 3)
  );
}

fn searching(app: &mut App, text: &str) -> Vec<Effect> {
  ui(app, UiMessage::SearchInput(text.to_string()));
  ui(app, UiMessage::SearchSubmit)
}

#[test]
fn a_search_cancels_the_previous_one_and_opens_the_results() {
  let mut app = app();
  let effects = searching(&mut app, "daft punk");
  assert_eq!(app.screen, Screen::Search);
  assert_eq!(effects[0], Effect::AbortSearch);
  let calls: Vec<&str> = effects
    .iter()
    .filter_map(|effect| match effect {
      Effect::CoreJson {
        path, search: true, ..
      } => Some(*path),
      _ => None,
    })
    .collect();
  assert_eq!(calls, ["/api/ytm/search"]);
  assert!(effects.iter().any(|effect| matches!(effect, Effect::CoreJson { query, .. } if query.contains(&("filter".to_string(), "all".to_string())))));
}

/// The first page of the All tab, without a top result.
fn results(ids: &[&str]) -> Value {
  let items: Vec<Value> = tracks(ids)
    .into_iter()
    .map(|track| {
      let mut item = serde_json::to_value(track).expect("JSON");
      item["kind"] = json!("song");
      item
    })
    .collect();
  json!({ "success": true, "top": null, "items": items, "continuation": null })
}

fn search_tag(token: u64) -> ReplyTag {
  ReplyTag::Search {
    token,
    filter: SearchFilter::All,
  }
}

fn more_tag(token: u64) -> ReplyTag {
  ReplyTag::SearchMore {
    token,
    filter: SearchFilter::All,
  }
}

#[test]
fn a_late_answer_of_an_old_search_is_ignored() {
  let mut app = app();
  searching(&mut app, "premier");
  let old = app.ui.search.token;
  searching(&mut app, "second");
  ui(
    &mut app,
    UiMessage::Reply(search_tag(old), Ok(results(&["x"]))),
  );
  assert!(app.ui.search.page().tracks.is_empty());
  assert!(app.ui.search.page().loading);
  let token = app.ui.search.token;
  ui(
    &mut app,
    UiMessage::Reply(search_tag(token), Ok(results(&["y"]))),
  );
  assert_eq!(app.ui.search.page().tracks[0].id.as_deref(), Some("y"));
  assert!(!app.ui.search.page().loading);
  assert_eq!(app.data.search_history[0].title.as_deref(), Some("second"));
}

#[test]
fn a_search_starts_the_shared_spinner_loop_and_asks_for_frames_until_the_answer() {
  let mut app = app();
  app.screen = Screen::Search;
  assert!(!app.animation_needed());
  searching(&mut app, "premier");
  assert!(app.shape_loop.shown());
  assert!(app.animation_needed());
  let token = app.ui.search.token;
  ui(
    &mut app,
    UiMessage::Reply(search_tag(token), Err("coupure".into())),
  );
  // The error keeps the spinning shape: the loop keeps running and the frames continue.
  assert!(app.shape_loop.shown());
  assert!(app.animation_needed());
  searching(&mut app, "second");
  let token = app.ui.search.token;
  ui(
    &mut app,
    UiMessage::Reply(search_tag(token), Ok(results(&["y"]))),
  );
  assert!(!app.shape_loop.shown());
}

#[test]
fn a_new_search_keeps_the_loop_steps_while_a_spinner_is_still_shown() {
  let mut app = app();
  app.screen = Screen::Search;
  searching(&mut app, "premier");
  let first = app.shape_loop;
  std::thread::sleep(Duration::from_millis(3));
  // Restarted during the wait: the node is recreated but `stepStart` of `startButtonShapeSpinners` continues.
  searching(&mut app, "deuxième");
  assert_eq!(app.shape_loop, first);
  // Same when the loader stays shown on the error.
  let token = app.ui.search.token;
  ui(
    &mut app,
    UiMessage::Reply(search_tag(token), Err("coupure".into())),
  );
  searching(&mut app, "troisième");
  assert_eq!(app.shape_loop, first);
  // Results shown: no spinner left, the loop stops; a short idle time keeps the current step.
  let token = app.ui.search.token;
  ui(
    &mut app,
    UiMessage::Reply(search_tag(token), Ok(results(&["y"]))),
  );
  assert!(!app.shape_loop.shown());
  searching(&mut app, "quatrième");
  assert!(app.shape_loop.shown());
}

#[test]
fn the_play_spinner_and_the_search_loader_share_one_loop() {
  let mut app = app();
  let t0 = Instant::now();
  app.now = t0;
  app.play_wait.track(true, t0);
  app.sync_shape_loop(t0 + Duration::from_millis(499));
  assert!(!app.shape_loop.shown());
  app.sync_shape_loop(t0 + Duration::from_millis(500));
  assert!(app.shape_loop.shown());
  // The loader appears while the playback spinner runs: same loop, no new step.
  let running = app.shape_loop;
  app.ui.search.page_mut(SearchFilter::All).loading = true;
  app.sync_shape_loop(t0 + Duration::from_millis(900));
  assert_eq!(app.shape_loop, running);
  // The loop stops only with the last of the two.
  app.play_wait.track(false, t0 + Duration::from_millis(1000));
  app.sync_shape_loop(t0 + Duration::from_millis(1000));
  assert!(app.shape_loop.shown());
  app.ui.search.page_mut(SearchFilter::All).loading = false;
  app.sync_shape_loop(t0 + Duration::from_millis(1100));
  assert!(!app.shape_loop.shown());
}

#[test]
fn search_results_page_when_their_end_comes_near() {
  let mut app = app();
  app.data.platform = "soundcloud".to_string();
  searching(&mut app, "daft");
  let token = app.ui.search.token;
  let first = json!({ "success": true, "hasMore": true, "tracks": tracks(&["a", "b"]) });
  ui(&mut app, UiMessage::Reply(search_tag(token), Ok(first)));
  let effects = ui(&mut app, UiMessage::SearchEnd);
  assert!(effects.iter().any(|effect| matches!(effect, Effect::CoreJson { query, .. } if query.contains(&("offset".to_string(), "2".to_string())))));
  assert_eq!(
    ui(&mut app, UiMessage::SearchEnd),
    Vec::new(),
    "one page at a time"
  );
  ui(
    &mut app,
    UiMessage::Reply(
      more_tag(token),
      Ok(json!({ "tracks": tracks(&["c"]), "hasMore": false })),
    ),
  );
  assert_eq!(app.ui.search.page().tracks.len(), 3);
  assert_eq!(app.ui.search.page().next, SearchNext::End);
}

#[test]
fn a_failed_search_shows_its_error() {
  let mut app = app();
  searching(&mut app, "daft");
  let token = app.ui.search.token;
  let effects = ui(
    &mut app,
    UiMessage::Reply(
      search_tag(token),
      Ok(json!({ "success": false, "error": "panne" })),
    ),
  );
  assert_eq!(app.ui.search.page().error.as_deref(), Some("panne"));
  assert!(
    matches!(effects.as_slice(), [Effect::Toast(text, _)] if text == "YouTube Music is unavailable")
  );
}

#[test]
fn an_offline_search_shows_the_message_without_the_unavailable_toast() {
  let mut app = app();
  searching(&mut app, "daft");
  let token = app.ui.search.token;
  let effects = ui(
    &mut app,
    UiMessage::Reply(
      search_tag(token),
      Ok(json!({ "success": false, "error": "Offline: no internet connection", "offline": true })),
    ),
  );
  assert_eq!(
    app.ui.search.page().error.as_deref(),
    Some("Offline: no internet connection")
  );
  assert!(effects.is_empty());
}
#[test]
fn clearing_the_search_goes_home() {
  let mut app = app();
  searching(&mut app, "daft");
  let effects = ui(&mut app, UiMessage::SearchInput(String::new()));
  assert_eq!(app.screen, Screen::Home);
  assert!(effects.contains(&Effect::AbortSearch));
}

#[test]
fn changing_the_platform_searches_again() {
  let mut app = app();
  searching(&mut app, "daft");
  let effects = ui(&mut app, UiMessage::SetPlatform("soundcloud".to_string()));
  assert_eq!(app.data.platform, "soundcloud");
  assert!(effects.iter().any(|effect| matches!(effect, Effect::CoreJson { query, .. } if query.contains(&("platform".to_string(), "soundcloud".to_string())))));
}

#[test]
fn playing_a_result_records_it_in_the_search_history() {
  let mut app = app();
  searching(&mut app, "daft");
  let token = app.ui.search.token;
  ui(
    &mut app,
    UiMessage::Reply(search_tag(token), Ok(results(&["a", "b"]))),
  );
  ui(&mut app, UiMessage::RowActivated(ListId::Search, 1));
  assert_eq!(current_id(&app), "b");
  assert_eq!(app.data.search_history[0].kind.as_deref(), Some("track"));
  assert_eq!(
    app.player.queue.len(),
    1,
    "the sound alone: its radio follows"
  );
}

#[test]
fn the_history_panel_opens_on_the_field_and_closes_elsewhere() {
  let mut app = app();
  ui(&mut app, UiMessage::SearchFocus);
  assert!(app.ui.search.history_open);
  ui(&mut app, UiMessage::PressedElsewhere);
  assert!(!app.ui.search.history_open);
  ui(&mut app, UiMessage::FocusSearch);
  assert!(app.ui.search.history_open);
  app.update(Message::Navigate(Screen::Liked));
  assert!(!app.ui.search.history_open, "changing screen closes it");
}

#[test]
fn the_history_hover_follows_the_pointer_and_resets_when_the_list_changes() {
  let mut app = app();
  ui(&mut app, UiMessage::HistoryHover(Some(2)));
  assert_eq!(app.ui.search.hover, Some(2));
  ui(&mut app, UiMessage::HistoryHover(None));
  assert_eq!(app.ui.search.hover, None);
  ui(&mut app, UiMessage::HistoryHover(Some(1)));
  ui(&mut app, UiMessage::SearchInput("a".to_string()));
  assert_eq!(app.ui.search.hover, None, "the filter changes the rows");
  ui(&mut app, UiMessage::HistoryHover(Some(1)));
  ui(&mut app, UiMessage::PressedElsewhere);
  assert_eq!(app.ui.search.hover, None);
}

#[test]
fn removing_and_clearing_history_rows_follow_the_filtered_list() {
  let mut app = app();
  app.data.record_search_query("alpha", None, 1);
  app.data.record_search_query("beta", None, 2);
  app.data.record_search_query("alphabet", None, 3);
  ui(&mut app, UiMessage::SearchInput("alpha".to_string()));
  // Visible rows: "alphabet" then "alpha"; index 1 targets "alpha", not "beta".
  ui(&mut app, UiMessage::HistoryRemove(1));
  let titles: Vec<_> = app
    .data
    .search_history
    .iter()
    .filter_map(|entry| entry.title.as_deref())
    .collect();
  assert_eq!(titles, ["alphabet", "beta"]);
  ui(&mut app, UiMessage::HistoryClear);
  assert!(app.data.search_history.is_empty());
  assert!(!app.ui.search.history_open, "\"Clear\" closes the panel");
}

#[test]
fn a_history_entry_reopens_its_query_track_or_artist() {
  let mut app = app();
  app.data.record_search_query("ma requete", None, 1);
  ui(&mut app, UiMessage::HistoryOpen(0));
  assert_eq!(app.ui.search.query, "ma requete");
  app.ui.search.input.clear();
  app.data.search_history.clear();
  app.data.record_search_artist("Justice", None, false, 1);
  ui(&mut app, UiMessage::HistoryOpen(0));
  assert_eq!(app.screen, Screen::Artist);
  assert_eq!(app.ui.artist.name, "Justice");
  app.data.search_history.clear();
  app.data.record_search_track(&track("z"), 1);
  ui(&mut app, UiMessage::HistoryOpen(0));
  assert_eq!(current_id(&app), "z");
}

#[test]
fn an_artist_result_opens_its_page_and_joins_the_history() {
  let mut app = app();
  searching(&mut app, "justice");
  let hit = ArtistHit {
    id: "UC1".to_string(),
    name: "Justice".to_string(),
    avatar: None,
    fans: 12,
  };
  let effects = ui(&mut app, UiMessage::OpenSearchArtist(Box::new(hit)));
  assert_eq!(app.screen, Screen::Artist);
  assert_eq!(app.ui.artist.name, "Justice");
  assert_eq!(app.data.search_history[0].kind.as_deref(), Some("artist"));
  assert!(effects.iter().any(|effect| matches!(
    effect,
    Effect::CoreJson {
      path: "/api/ytm/artist",
      ..
    }
  )));
}

#[test]
fn the_graphics_choice_is_written_once_and_only_after_a_retry() {
  let opened = || Message::WindowOpened {
    position: None,
    size: iced::Size::new(800.0, 600.0),
  };
  let written = |effects: Vec<Effect>| {
    effects
      .into_iter()
      .filter(|effect| matches!(effect, Effect::KeepGraphics(_)))
      .collect::<Vec<_>>()
  };
  let mut plain = app();
  assert_eq!(written(plain.update(opened())), []);
  let entry = json!({ "backend": "vulkan,gl", "version": "1.0.0" });
  let mut retried = app();
  retried.keep_graphics = Some(entry.clone());
  assert_eq!(
    written(retried.update(opened())),
    [Effect::KeepGraphics(entry)]
  );
  assert_eq!(written(retried.update(opened())), []);
}

#[test]
fn followed_artists_without_an_image_get_one() {
  let mut app = app();
  app.data.toggle_follow("Muse", None, None);
  let effects = app.update(Message::WindowOpened {
    position: None,
    size: iced::Size::new(800.0, 600.0),
  });
  assert!(effects.iter().any(|effect| matches!(effect, Effect::CoreJson { tag: ReplyTag::ArtistMeta { name }, .. } if name == "Muse")));
  ui(
    &mut app,
    UiMessage::Reply(
      ReplyTag::ArtistMeta {
        name: "Muse".to_string(),
      },
      Ok(json!({ "artist": { "avatar": "b.png", "fans": 4 } })),
    ),
  );
  assert_eq!(
    app.data.favorite_artists[0].avatar.as_deref(),
    Some("b.png")
  );
  assert_eq!(app.data.favorite_artists[0].fans, Some(4.0));
}

#[test]
fn the_home_loads_after_the_first_screen_only_once() {
  let mut app = song_library();
  let effects = app.update(Message::WindowOpened {
    position: None,
    size: iced::Size::new(800.0, 600.0),
  });
  assert!(song_job(&effects).is_some());
  assert!(!asks(&effects, "/api/vibe"));
  assert!(effects.iter().any(|effect| matches!(
    effect,
    Effect::CoreJson {
      path: "/api/ytm/charts",
      ..
    }
  )));
  let again = app.update(Message::WindowOpened {
    position: None,
    size: iced::Size::new(800.0, 600.0),
  });
  assert!(song_job(&again).is_none() && !asks(&again, "/api/ytm/charts"));
}

fn blocked_home() -> App {
  let mut app = app();
  set_row(&mut app, &["w1", "w2", "w3"]);
  app.ui.home.trending = tracks(&["t1", "w2"]);
  app.data.history = tracks(&["w2", "h1"]);
  app.data.daily_mixes = Some(DailyMixes {
    day: Some("2026-11-03".into()),
    mixes: vec![DailyMix {
      id: Some("daily-mix-1".into()),
      tracks: tracks(&["m1", "w2", "m2", "m3", "m4", "m5", "m6", "m7", "m8"]),
      artists: vec!["Artiste w2".into(), "Autre".into()],
      ..DailyMix::default()
    }],
  });
  app
}

fn assert_w2_is_gone(app: &App) {
  assert_eq!(ids(app.song_tracks()), ["w1", "w3"]);
  assert_eq!(ids(&app.ui.home.trending), ["t1"]);
  let mixes = app.data.daily_mixes.as_ref().unwrap();
  assert_eq!(
    ids(&mixes.mixes[0].tracks),
    ["m1", "m2", "m3", "m4", "m5", "m6", "m7", "m8"]
  );
  let recent: Vec<&str> = app
    .recent_tracks()
    .iter()
    .map(|track| track.id.as_deref().unwrap_or(""))
    .collect();
  assert_eq!(recent, ["h1"]);
}

#[test]
fn blocking_a_track_removes_it_from_every_home_list() {
  let mut app = blocked_home();
  ui(
    &mut app,
    UiMessage::Track(Box::new(track("w2")), TrackCommand::BlockTrack),
  );
  assert_w2_is_gone(&app);
}

#[test]
fn blocking_an_artist_from_a_track_removes_its_tracks_from_every_home_list() {
  let mut app = blocked_home();
  ui(
    &mut app,
    UiMessage::Track(Box::new(track("w2")), TrackCommand::BlockArtist),
  );
  assert_w2_is_gone(&app);
}

#[test]
fn blocking_an_artist_from_its_page_removes_its_tracks_from_every_home_list() {
  let mut app = blocked_home();
  app.ui.artist.name = "Artiste w2".to_string();
  ui(&mut app, UiMessage::ArtistBlock);
  assert_w2_is_gone(&app);
}

#[test]
fn a_daily_mix_shrunk_below_the_minimum_by_a_block_is_dropped() {
  let mut app = blocked_home();
  app.data.daily_mixes.as_mut().unwrap().mixes[0].tracks = tracks(&["m1", "w2", "m2"]);
  ui(
    &mut app,
    UiMessage::Track(Box::new(track("w2")), TrackCommand::BlockTrack),
  );
  assert!(app.data.daily_mixes.as_ref().unwrap().mixes.is_empty());
}

#[test]
fn a_blocked_artist_leaves_the_subtitle_of_the_daily_mixes() {
  let mut app = blocked_home();
  app.ui.artist.name = "Artiste w2".to_string();
  ui(&mut app, UiMessage::ArtistBlock);
  let mixes = app.data.daily_mixes.as_ref().unwrap();
  assert_eq!(mixes.mixes[0].artists, ["Autre"]);
}

#[test]
fn the_quick_tiles_never_show_a_blocked_track() {
  let mut app = blocked_home();
  app.data.toggle_block_track(&track("w2"));
  let recent = app.recent_tracks();
  assert_eq!(recent.len(), 1);
  assert_eq!(recent[0].id.as_deref(), Some("h1"));
}

#[test]
fn the_radio_never_starts_on_a_blocked_card() {
  let mut app = app();
  set_row(&mut app, &["w1", "w2", "w3"]);
  app.data.toggle_block_track(&track("w1"));
  player(&mut app, PlayerMessage::PlayMyWave);
  assert_eq!(current_id(&app), "w2");
  assert_eq!(ids(&app.player.queue), ["w2", "w3"]);
}

#[test]
fn the_radio_does_not_start_when_every_card_is_blocked() {
  let mut app = app();
  set_row(&mut app, &["w1"]);
  app.data.toggle_block_track(&track("w1"));
  player(&mut app, PlayerMessage::PlayMyWave);
  assert!(app.player.current.is_none());
}

#[test]
fn a_failed_refresh_keeps_the_daily_mixes_and_a_good_one_replaces_them() {
  let mut app = app_with(UserData {
    favorites: tracks(&["1", "2", "3", "4", "5", "6"]),
    ..UserData::default()
  });
  let old = DailyMixes {
    day: Some("2026-11-17".to_string()),
    mixes: vec![DailyMix {
      id: Some("old".to_string()),
      tracks: tracks(&["m1", "m2", "m3", "m4", "m5", "m6", "m7", "m8"]),
      ..DailyMix::default()
    }],
  };
  app.data.daily_mixes = Some(old.clone());
  let day = |effects: &[Effect]| {
    effects.iter().find_map(|effect| match effect {
      Effect::GenerateMixes { day, .. } => Some(day.clone()),
      _ => None,
    })
  };
  let ready = |day: &str, tracks: Vec<Track>| UiMessage::MixReady {
    day: day.to_string(),
    id: "new".to_string(),
    title: "Daily Mix 1".to_string(),
    artists: Vec::new(),
    tracks,
  };
  let today = day(&ui(&mut app, UiMessage::HomeRefresh)).expect("mixes asked");
  ui(&mut app, ready(&today, Vec::new()));
  ui(&mut app, UiMessage::MixesDone);
  assert_eq!(app.data.daily_mixes, Some(old.clone()));
  assert!(!app.ui.home.mixes_busy && app.ui.home.mixes_next.is_none());

  ui(&mut app, UiMessage::HomeRefresh);
  let eight = tracks(&["n1", "n2", "n3", "n4", "n5", "n6", "n7", "n8"]);
  ui(&mut app, ready(&today, eight));
  assert_eq!(app.data.daily_mixes, Some(old), "shown until the end");
  ui(&mut app, UiMessage::MixesDone);
  let mixes = app.data.daily_mixes.as_ref().unwrap();
  assert_eq!(mixes.mixes.len(), 1);
  assert_eq!(mixes.mixes[0].id.as_deref(), Some("new"));
}

#[test]
fn the_home_spinners_ask_for_frames_only_while_one_is_shown() {
  let mut app = launched_on(Screen::Home);
  app.home_spinner.enabled = true;
  app.trending_spinner.enabled = true;
  app.ui.home.trending.clear();
  app.ui.home.trending_loading = true;
  app.update(Message::Navigate(Screen::Home));
  let start = app.trending_spinner.start.expect("trends spinner");
  assert_eq!(app.home_spinner.start, None, "no reserved card");
  assert!(app.animation_needed());
  // It stays set while a spinner is shown, even when another data updates.
  app.update(Message::Navigate(Screen::Home));
  assert_eq!(app.trending_spinner.start, Some(start));
  // Leaving the home hides the view (`display: none`): the start is cleared and the subscription stops.
  app.update(Message::Navigate(Screen::Library));
  assert_eq!(app.trending_spinner.start, None);
  app.now += Duration::from_secs(5);
  assert!(!app.animation_needed());
  // Trends arrived: no spinner left, the subscription stays stopped.
  app.ui.home.trending_loading = false;
  app.update(Message::Navigate(Screen::Home));
  assert_eq!(app.trending_spinner.start, None);
  app.now += Duration::from_secs(5);
  assert!(!app.animation_needed());
}

#[test]
fn each_home_spinner_restarts_when_riff_recreates_its_node() {
  let pause = || std::thread::sleep(Duration::from_millis(3));
  let mut app = launched_on(Screen::Home);
  app.home_spinner.enabled = true;
  app.trending_spinner.enabled = true;
  app.ui.home.trending.clear();
  app.ui.home.trending_loading = true;
  app.ui.home.mixes_busy = true;
  app.ui.home.mixes_planned = 3;
  app.data.daily_mixes = Some(DailyMixes::default());
  // `renderSpotifyHome` inserts both families in the same render: common start.
  app.update(Message::Navigate(Screen::Home));
  let first = app.home_spinner.start.expect("reserved cards");
  assert_eq!(app.trending_spinner.start, Some(first));
  // A mix received restarts `renderMadeForYou`: the cards restart, the trends keep their node.
  pause();
  let ready = UiMessage::MixReady {
    day: "2026-11-03".into(),
    id: "daily-mix-1".into(),
    title: "Daily Mix 1".into(),
    artists: vec!["A".into()],
    tracks: tracks(&["1", "2", "3", "4", "5", "6", "7", "8"]),
  };
  ui(&mut app, ready);
  let second = app.home_spinner.start.expect("reserved cards");
  assert!(second > first, "recreated");
  assert_eq!(app.trending_spinner.start, Some(first), "kept");
  // An event without card render touches no start.
  pause();
  app.update(Message::Navigate(Screen::Home));
  assert_eq!(app.home_spinner.start, Some(second));
  assert_eq!(app.trending_spinner.start, Some(first));
  // The end of the generation renders the cards one last time: "For you" waiting for its songs restarts.
  app.ui.home.songs_busy = true;
  pause();
  ui(&mut app, UiMessage::MixesDone);
  let third = app.home_spinner.start.expect("\"For you\" row");
  assert!(third > second);
  assert_eq!(app.trending_spinner.start, Some(first));
  // Leaving the home then returning recreates everything (`display: none`), at the same instant.
  app.update(Message::Navigate(Screen::Library));
  pause();
  app.update(Message::Navigate(Screen::Home));
  let back = app.home_spinner.start.expect("retour");
  assert!(back > third);
  assert_eq!(app.trending_spinner.start, Some(back));
}

#[test]
fn only_the_card_under_the_pointer_clears_the_hover() {
  use crate::ui::HomeRow;
  let mut app = app();
  ui(&mut app, UiMessage::HomeHover(HomeRow::Made, 3, true));
  ui(&mut app, UiMessage::HomeHover(HomeRow::Made, 1, true));
  // The exit of card 3 arrives after the entry on card 1: it must erase nothing.
  ui(&mut app, UiMessage::HomeHover(HomeRow::Made, 3, false));
  assert_eq!(app.ui.home.hover, Some((HomeRow::Made, 1)));
  ui(&mut app, UiMessage::HomeHover(HomeRow::Made, 1, false));
  assert_eq!(app.ui.home.hover, None);
}

#[test]
fn card_hover_lifts_the_cover_over_180_ms_then_the_timer_stops() {
  use crate::ui::HomeRow;
  let mut app = app();
  let key = (HomeRow::Trending, 2);
  assert!(!app.animation_needed());
  ui(&mut app, UiMessage::HomeHover(key.0, key.1, true));
  let start = app.now;
  assert!(app.animation_needed());
  assert_eq!(app.ui.home.lift.value(key, start, 0.0), 0.0);
  assert_eq!(
    app
      .ui
      .home
      .lift
      .value(key, start + Duration::from_millis(180), 0.0),
    1.0
  );
  app.now = start + Duration::from_millis(181);
  assert!(!app.animation_needed(), "set: the subscription stops");
  // Exit right after the entry: the track restarts from the current value (~0), without jump.
  ui(&mut app, UiMessage::HomeHover(key.0, key.1, false));
  let leave = app.now;
  assert!(app.ui.home.lift.value(key, leave, 1.0) < 0.05);
  app.now = leave + Duration::from_millis(181);
  assert_eq!(app.ui.home.lift.value(key, app.now, 1.0), 0.0);
  assert!(!app.animation_needed());
}

#[test]
fn control_hover_animates_color_and_radius_separately() {
  let mut app = app();
  ui(&mut app, UiMessage::ControlHover("queue".into(), true));
  let start = app.now;
  let at = |ms| start + Duration::from_millis(ms);
  assert!(app.ui.controls.mix("queue", start).hovered);
  assert!(app.animation_needed());
  // `.18s` for the background, `.22s` for the radius.
  assert_eq!(app.ui.controls.mix("queue", at(180)).color, 1.0);
  assert!(app.ui.controls.mix("queue", at(180)).shape < 1.0);
  assert_eq!(app.ui.controls.mix("queue", at(220)).shape, 1.0);
  app.now = at(221);
  assert!(!app.animation_needed());
  ui(&mut app, UiMessage::ControlHover("queue".into(), false));
  assert!(!app.ui.controls.mix("queue", app.now).hovered);
}

#[test]
fn a_hovered_control_that_leaves_the_view_is_forgotten_before_the_next_message() {
  let mut app = app();
  ui(&mut app, UiMessage::ControlHover("queue".into(), true));
  assert!(app.ui.controls.mix("queue", app.now).hovered);
  // `Drop` of the hovered widget removed from the tree: no pointer exit will come.
  crate::motion::mark_gone("queue".into());
  ui(&mut app, UiMessage::CoverHover(false));
  let mix = app.ui.controls.mix("queue", app.now);
  assert!(!mix.hovered && !mix.tracked);
  assert_eq!(app.ui.controls.tracked(), 0);
  assert!(!app.animation_needed());
}

#[test]
fn control_gone_drops_hover_press_and_ripple_at_once() {
  let mut app = app();
  ui(&mut app, UiMessage::ControlHover("queue".into(), true));
  ui(
    &mut app,
    UiMessage::Touch(
      "queue".into(),
      Some((iced::Point::new(4.0, 10.0), iced::Size::new(34.0, 34.0))),
    ),
  );
  assert!(app.animation_needed());
  ui(&mut app, UiMessage::ControlGone("queue".into()));
  assert_eq!(app.ui.controls.tracked(), 0);
  assert!(!app.animation_needed(), "nothing animates anymore");
  // The other keys keep their state.
  ui(&mut app, UiMessage::ControlHover("other".into(), true));
  ui(&mut app, UiMessage::ControlGone("queue".into()));
  assert!(app.ui.controls.mix("other", app.now).hovered);
}

#[test]
fn a_click_starts_a_ripple_and_pressed_then_the_frames_stop() {
  let mut app = app();
  assert!(!app.animation_needed());
  ui(
    &mut app,
    UiMessage::Touch(
      "queue".into(),
      Some((iced::Point::new(4.0, 10.0), iced::Size::new(34.0, 34.0))),
    ),
  );
  let start = app.now;
  let at = |ms| start + Duration::from_millis(ms);
  assert!(app.animation_needed());
  assert_eq!(app.ui.controls.ripples_of("queue", start).len(), 1);
  assert!(!app.ui.controls.ripples_of("queue", at(549)).is_empty());
  assert_eq!(app.ui.controls.mix("queue", at(180)).press, 1.0);
  // Released at once: `.pressed` rises in 180 ms, leaves at 180 ms, then 180 ms of fade; the ripple lasts 550 ms.
  ui(&mut app, UiMessage::Touch("queue".into(), None));
  assert_eq!(app.ui.controls.mix("queue", at(180)).press, 1.0);
  assert_eq!(app.ui.controls.mix("queue", at(360)).press, 0.0);
  app.now = at(551);
  assert!(app.ui.controls.ripples_of("queue", app.now).is_empty());
  assert!(
    !app.animation_needed(),
    "ripple and press done: the subscription stops"
  );
}

#[test]
fn cover_hover_grows_the_halo_then_the_frames_stop_when_paused() {
  let mut app = app();
  app.player.current = Some(track("a"));
  app.playback.is_playing = false;
  let rest = app.visuals.shape.rotation_rate;
  assert_eq!(rest, 0.25);
  let mut at = app.now;
  let step = Duration::from_micros(4167);
  let freq = [0_u8; crate::visuals::viz::FREQ_BINS];
  for _ in 0..200 {
    at += step;
    app.animation_tick(at, &freq);
  }
  assert!(
    !app.visuals.shape.is_settling(false),
    "pause set: the loop is stopped"
  );
  ui(&mut app, UiMessage::CoverHover(true));
  assert!(
    app.visuals.shape.is_settling(false),
    "the hover restarts the loop"
  );
  for _ in 0..100 {
    at += step;
    app.animation_tick(at, &freq);
  }
  assert_eq!(app.visuals.shape.hover_progress, 1.0);
  assert!(
    app.visuals.shape.is_settling(false),
    "as long as the mouse stays over it"
  );
  ui(&mut app, UiMessage::CoverHover(false));
  for _ in 0..200 {
    at += step;
    app.animation_tick(at, &freq);
  }
  assert_eq!(app.visuals.shape.hover_progress, 0.0);
  assert!(
    !app.visuals.shape.is_settling(false),
    "exit set: the loop stops"
  );
}

#[test]
fn view_transition_starts_only_on_a_real_view_change_and_stops_after_400_ms() {
  let mut app = app();
  app.update(Message::Navigate(Screen::Liked));
  assert!(
    !app.animation_needed(),
    "outside the running application: at rest"
  );
  app.view_motion.enabled = true;
  app.update(Message::Navigate(Screen::Liked));
  assert!(!app.animation_needed(), "same screen: nothing");
  app.update(Message::Navigate(Screen::Albums));
  let start = app.now;
  assert!(app.animation_needed());
  assert!(app.view_motion.pose(start).is_some());
  app.now = start + Duration::from_millis(399);
  assert!(app.animation_needed());
  app.now = start + Duration::from_millis(400);
  assert!(!app.animation_needed());
  assert_eq!(app.view_motion.pose(app.now), None);
  // Settings are a modal: no view transition.
  app.update(Message::Navigate(Screen::Settings));
  app.now += Duration::from_secs(1);
  app.update(Message::Back);
  assert_eq!(app.view_motion.start, Some(start));
}

#[test]
fn list_screens_and_the_playlist_choice_start_their_fade_up_only_in_the_launched_app() {
  let mut app = app();
  app.update(Message::Navigate(Screen::Liked));
  let _ = app.open_modal(Modal::AddToPlaylist { tracks: Vec::new() });
  assert_eq!(
    app.entry_motion,
    crate::motion::EntryMotion::default(),
    "banc : au repos"
  );
  assert!(!app.animation_needed());
  app.entry_motion.enabled = true;
  app.update(Message::Navigate(Screen::Library));
  let start = app.now;
  assert_eq!(app.entry_motion.rows, Some(start));
  assert!(app.animation_needed());
  app.now = start + Duration::from_millis(559);
  assert!(app.animation_needed());
  app.now = start + Duration::from_millis(560);
  assert!(
    !app.animation_needed(),
    "last shifted row done: the subscription stops"
  );
  app.update(Message::Navigate(Screen::Home));
  assert_eq!(
    app.entry_motion.rows,
    Some(start),
    "the home has no track rows"
  );
  let _ = app.open_modal(Modal::AddToPlaylist { tracks: Vec::new() });
  assert!(app.entry_motion.picks.is_some());
  let artist = app.entry_motion.artist;
  assert_eq!(artist, None, "the artist card waits for its data");
}

/// Running app (animations active) set on `screen`, with no start in progress.
fn launched_on(screen: Screen) -> App {
  let mut app = app();
  app.entry_motion.enabled = true;
  app.update(Message::Navigate(screen));
  app.entry_motion.rows = None;
  app.entry_motion.more = None;
  app
}

#[test]
fn a_settings_category_change_replays_settings_in_but_opening_the_window_does_not() {
  use crate::prefs::Category;
  let open = |app: &mut App, category| {
    app.update(Message::Settings(SettingsMessage::OpenCategory(category)))
  };
  let mut app = launched_on(Screen::Home);
  assert_eq!(app.settings.settings_cat, "appearance");
  // Same category: the `cat-hidden` class does not change, nothing restarts.
  open(&mut app, Category::Appearance);
  assert_eq!(app.entry_motion.section, None);
  open(&mut app, Category::Playback);
  assert_eq!(app.settings.settings_cat, "playback");
  let start = app.entry_motion.section.expect("section that appears");
  assert!(app.entry_motion.section_pose(start).is_some());
  assert!(app.entry_motion.running(start, 0));
  open(&mut app, Category::Playback);
  assert_eq!(app.entry_motion.section, Some(start), "same category");
  // Opening the window on the last category replays nothing (`04-reglages`: the section stays at opacity 1).
  app.entry_motion.section = None;
  app.update(Message::Navigate(Screen::Settings));
  assert_eq!(app.entry_motion.section, None);
  // Opened from the home (Spotify): the category changes, the section animates during the opening.
  app.update(Message::Navigate(Screen::Home));
  ui(&mut app, UiMessage::SpotifyPromoOpen);
  assert_eq!(app.settings.settings_cat, "integrations");
  assert!(app.entry_motion.section.is_some());
}

#[test]
fn a_settings_category_change_starts_nothing_when_the_motion_is_off() {
  use crate::prefs::Category;
  let mut app = app();
  app.update(Message::Settings(SettingsMessage::OpenCategory(
    Category::Playback,
  )));
  assert_eq!(app.settings.settings_cat, "playback");
  assert_eq!(app.entry_motion.section, None);
}

#[test]
fn a_failed_search_starts_the_error_box_fade_on_the_search_screen_only() {
  let mut app = launched_on(Screen::Home);
  searching(&mut app, "daft");
  let token = app.ui.search.token;
  assert_eq!(app.entry_motion.error, None, "no error during the loader");
  ui(
    &mut app,
    UiMessage::Reply(
      search_tag(token),
      Ok(json!({ "success": false, "error": "panne" })),
    ),
  );
  let start = app.entry_motion.error.expect("error box created");
  assert_eq!(
    app.entry_motion.error_pose(start).map(|pose| pose.opacity),
    Some(0.0)
  );
  assert!(
    app
      .entry_motion
      .running(start + Duration::from_millis(539), 0)
  );
  assert!(
    !app
      .entry_motion
      .running(start + Duration::from_millis(540), 0)
  );
  // Network error on a new search: the box is recreated, the start changes.
  searching(&mut app, "daft punk");
  let token = app.ui.search.token;
  app.entry_motion.error = None;
  ui(
    &mut app,
    UiMessage::Reply(search_tag(token), Err("cut off".to_string())),
  );
  assert!(app.entry_motion.error.is_some());
  // Late response received on another page: nothing starts.
  searching(&mut app, "daft");
  let token = app.ui.search.token;
  app.update(Message::Navigate(Screen::Liked));
  app.entry_motion.error = None;
  ui(
    &mut app,
    UiMessage::Reply(search_tag(token), Err("cut off".to_string())),
  );
  assert_eq!(app.entry_motion.error, None);
}

#[test]
fn search_data_starts_the_fade_up_only_on_the_search_screen() {
  let mut app = launched_on(Screen::Home);
  searching(&mut app, "daft");
  let token = app.ui.search.token;
  app.update(Message::Navigate(Screen::Liked));
  let liked = app.entry_motion.rows;
  assert!(liked.is_some());
  ui(
    &mut app,
    UiMessage::Reply(search_tag(token), Ok(results(&["a", "b"]))),
  );
  assert_eq!(app.entry_motion.rows, liked, "response received on Liked");
  let artist_on_top = json!({
    "success": true,
    "top": { "kind": "artist", "id": "UC1", "name": "daft", "avatar": "", "fans": 1 },
    "items": [],
    "continuation": null
  });
  ui(
    &mut app,
    UiMessage::Reply(search_tag(token), Ok(artist_on_top.clone())),
  );
  assert_eq!(app.entry_motion.artist, None, "card received on Liked");
  app.update(Message::Back);
  assert_eq!(app.screen, Screen::Search);
  ui(
    &mut app,
    UiMessage::Reply(search_tag(token), Ok(artist_on_top)),
  );
  assert!(app.entry_motion.artist.is_some());
  ui(
    &mut app,
    UiMessage::Reply(search_tag(token), Ok(results(&["a", "b"]))),
  );
  assert_ne!(app.entry_motion.rows, liked);
  assert!(
    app.entry_motion.rows.is_some(),
    "response received on search"
  );
}

#[test]
fn album_and_artist_replies_start_the_fade_up_only_on_their_own_screen() {
  let mut app = launched_on(Screen::Home);
  ui(&mut app, UiMessage::OpenAlbum(Box::default()));
  let run = app.ui.album.run;
  let reply = || {
    UiMessage::Reply(
      ReplyTag::AlbumTracks { run },
      Ok(json!({ "success": true, "tracks": [{ "title": "X" }] })),
    )
  };
  app.update(Message::Navigate(Screen::Liked));
  let liked = app.entry_motion.rows;
  ui(&mut app, reply());
  assert_eq!(app.entry_motion.rows, liked, "album received on Liked");
  app.update(Message::Back);
  assert_eq!(app.screen, Screen::Album);
  ui(&mut app, reply());
  assert_ne!(app.entry_motion.rows, liked);
  assert!(app.entry_motion.rows.is_some());

  let mut app = launched_on(Screen::Home);
  ui(&mut app, UiMessage::OpenArtist("Muse".to_string()));
  let run = app.ui.artist.run;
  app.update(Message::Navigate(Screen::Liked));
  let liked = app.entry_motion.rows;
  ui(
    &mut app,
    UiMessage::Reply(ReplyTag::Artist { run }, Ok(artist_reply())),
  );
  assert_eq!(app.entry_motion.rows, liked, "artist received on Liked");
  app.update(Message::Back);
  ui(
    &mut app,
    UiMessage::Reply(ReplyTag::Artist { run }, Ok(artist_reply())),
  );
  assert_ne!(app.entry_motion.rows, liked);
  assert!(app.entry_motion.rows.is_some());
}

#[test]
fn the_player_bar_like_flips_the_heart_at_once_without_toast_or_fade_off_the_liked_screen() {
  // `toggleFavoriteTrack`: `renderFavoritesView` only if the current view is `favorites`, no toast.
  let mut app = launched_on(Screen::Home);
  app.player.current = Some(track("a"));
  assert!(app.data.is_favorite(&track("a")));
  let effects = ui(
    &mut app,
    UiMessage::CurrentCommand(TrackCommand::ToggleFavorite),
  );
  assert!(!app.data.is_favorite(&track("a")));
  assert!(effects.iter().all(|e| !matches!(e, Effect::Toast(..))));
  assert!(app.entry_motion.rows.is_none(), "no fade outside Liked");
  ui(
    &mut app,
    UiMessage::CurrentCommand(TrackCommand::ToggleFavorite),
  );
  assert!(app.data.is_favorite(&track("a")));
  assert!(app.entry_motion.rows.is_none());
  assert!(!app.animation_needed());

  let mut app = launched_on(Screen::Liked);
  app.player.current = Some(track("a"));
  ui(
    &mut app,
    UiMessage::CurrentCommand(TrackCommand::ToggleFavorite),
  );
  assert!(app.entry_motion.rows.is_some(), "replay on Liked");
}

#[test]
fn riff_re_renders_replay_the_fade_up_on_the_liked_screen() {
  let mut app = launched_on(Screen::Liked);
  ui(&mut app, UiMessage::FavoritesQuery("a".to_string()));
  assert!(
    app.entry_motion.rows.take().is_some(),
    "typing in the search"
  );
  ui(&mut app, UiMessage::SetFavoritesSort(SortMode::AddedDesc));
  assert!(app.entry_motion.rows.take().is_some(), "tri");
  ui(
    &mut app,
    UiMessage::Track(Box::new(track("a")), TrackCommand::ToggleFavorite),
  );
  assert!(app.entry_motion.rows.take().is_some(), "like ou unlike");
  let pin = TrackCommand::PinToTop(crate::library::FAVORITES_SCOPE.to_string());
  ui(&mut app, UiMessage::Track(Box::new(track("b")), pin));
  assert!(app.entry_motion.rows.take().is_some(), "pinning");
  ui(&mut app, UiMessage::LocalQuery("a".to_string()));
  assert!(
    app.entry_motion.rows.is_none(),
    "the local library is not shown"
  );
}

#[test]
fn riff_re_renders_replay_the_fade_up_on_the_other_lists() {
  let mut app = launched_on(Screen::Library);
  ui(&mut app, UiMessage::LocalQuery("a".to_string()));
  assert!(app.entry_motion.rows.take().is_some(), "filtre local");
  ui(&mut app, UiMessage::FavoritesQuery("a".to_string()));
  assert!(app.entry_motion.rows.is_none(), "Liked is not shown");

  let mut app = launched_on(Screen::Home);
  let first = with_playlist(&mut app);
  let second = app.data.create_playlist("Q", tracks(&["u"]), 1, 1).unwrap();
  app.entry_motion.rows = None;
  ui(&mut app, UiMessage::PlaylistQuery("x".to_string()));
  assert!(app.entry_motion.rows.take().is_some(), "playlist filter");
  ui(&mut app, UiMessage::SetPlaylistSort(SortMode::AddedAsc));
  assert!(app.entry_motion.rows.take().is_some(), "playlist sort");
  ui(&mut app, UiMessage::OpenPlaylist(second));
  assert_eq!(app.screen, Screen::PlaylistDetail);
  assert!(
    app.entry_motion.rows.take().is_some(),
    "from one playlist to the other"
  );
  ui(&mut app, UiMessage::OpenPlaylist(first));
  assert!(app.entry_motion.rows.is_some());

  let mut app = launched_on(Screen::Home);
  ui(&mut app, UiMessage::OpenArtist("Muse".to_string()));
  let run = app.ui.artist.run;
  ui(
    &mut app,
    UiMessage::Reply(ReplyTag::Artist { run }, Ok(artist_reply())),
  );
  app.entry_motion.rows = None;
  ui(&mut app, UiMessage::ArtistToggleExpanded);
  assert!(app.entry_motion.rows.is_some(), "artist's \"Show all\"");
}

#[test]
fn load_more_animates_only_the_new_search_rows() {
  let mut app = launched_on(Screen::Home);
  searching(&mut app, "daft");
  let token = app.ui.search.token;
  ui(
    &mut app,
    UiMessage::Reply(search_tag(token), Ok(results(&["a", "b"]))),
  );
  let rows = app.entry_motion.rows;
  app.update(Message::Navigate(Screen::Liked));
  app.entry_motion.rows = rows;
  let more = || UiMessage::Reply(more_tag(token), Ok(results(&["c", "d"])));
  ui(&mut app, more());
  assert_eq!(app.entry_motion.more, None, "response received on Liked");
  app.update(Message::Back);
  let before = app.ui.search.page().tracks.len();
  ui(&mut app, more());
  let (start, first) = app.entry_motion.more.expect("own start for the new rows");
  assert_eq!(first, before);
  assert_eq!(app.entry_motion.rows, rows, "the old rows stay at rest");
  let late = start + Duration::from_millis(1000);
  assert_eq!(app.entry_motion.row_pose(0, late), None);
  assert!(
    app
      .entry_motion
      .row_pose(2, start + Duration::from_millis(100))
      .is_some()
  );
  assert_eq!(app.entry_motion.row_pose(2, late), None);
}

#[test]
fn the_row_veil_choice_is_frozen_when_the_fade_starts() {
  let mut app = launched_on(Screen::Liked);
  let veil = |app: &App| crate::screens::common::fade_veil(app, iced::Color::BLACK);
  app.entry_motion.plain = Some(true);
  assert!(veil(&app).is_some());
  app.entry_motion.plain = Some(false);
  assert!(veil(&app).is_none());
  app.entry_motion.plain = None;
  assert!(veil(&app).is_some(), "no start: current state");
  app.update(Message::Navigate(Screen::Library));
  assert_eq!(
    app.entry_motion.plain,
    Some(true),
    "choice set at the start"
  );
}

#[test]
fn the_row_veil_follows_the_halo_of_the_screen_being_entered() {
  let veil = |app: &App| crate::screens::common::fade_veil(app, iced::Color::BLACK);
  let cover = || Track {
    thumbnail: Some("https://exemple.org/c.jpg".to_string()),
    ..track("x")
  };
  // (a) Album with halo towards Liked: the left halo does not remove the fade.
  let mut app = launched_on(Screen::Home);
  ui(&mut app, UiMessage::OpenAlbum(Box::default()));
  app.ui.album.album.cover = Some("https://exemple.org/c.jpg".to_string());
  assert!(app.hero_url().is_some());
  app.update(Message::Navigate(Screen::Liked));
  assert_eq!(app.entry_motion.plain, Some(true), "no halo on Liked");
  assert!(veil(&app).is_some());
  for screen in [Screen::Library, Screen::History] {
    app.update(Message::Navigate(screen));
    assert_eq!(app.entry_motion.plain, Some(true), "{screen:?}");
  }
  // (b) Home to a playlist with cover: the halo arrives, no veil on it.
  let mut app = launched_on(Screen::Home);
  let id = app.data.create_playlist("P", vec![cover()], 1, 1).unwrap();
  ui(&mut app, UiMessage::OpenPlaylist(id));
  assert_eq!(app.entry_motion.plain, Some(false), "halo cible");
  assert!(veil(&app).is_none());
  // Album tracks received before the cover: the frozen veil drops when the halo appears.
  let mut app = launched_on(Screen::Home);
  ui(&mut app, UiMessage::OpenAlbum(Box::default()));
  app.entered_rows(Screen::Album);
  assert_eq!(app.entry_motion.plain, Some(true));
  assert!(veil(&app).is_some());
  app.ui.album.album.cover = Some("https://exemple.org/c.jpg".to_string());
  assert!(veil(&app).is_none(), "never a veil on a halo");
}

#[test]
fn the_history_view_replays_the_fade_up_on_play_and_on_clear() {
  let mut app = launched_on(Screen::History);
  app.player.current = Some(track("a"));
  app.start_current(None);
  assert!(app.entry_motion.rows.take().is_some(), "playing a track");
  ui(&mut app, UiMessage::ClearHistory);
  assert!(app.entry_motion.rows.take().is_some(), "history cleared");
  app.update(Message::Navigate(Screen::Liked));
  app.entry_motion.rows = None;
  app.start_current(None);
  assert!(app.entry_motion.rows.is_none(), "history not shown");
}

#[test]
fn the_settings_modal_opens_and_closes_over_200_ms_then_the_timer_stops() {
  let mut app = app();
  app.update(Message::Navigate(Screen::Settings));
  assert!(
    !app.animation_needed(),
    "outside the running application: at rest"
  );
  assert_eq!(app.overlay_motion.settings_pose(app.now), None);
  app.update(Message::Back);
  app.overlay_motion.enabled = true;
  app.update(Message::Navigate(Screen::Settings));
  let opened = app.now;
  assert!(app.animation_needed());
  assert_eq!(
    app
      .overlay_motion
      .settings_pose(opened)
      .map(|pose| pose.scrim),
    Some(0.0)
  );
  app.now = opened + Duration::from_millis(200);
  assert!(!app.animation_needed(), "set: the subscription stops");
  assert_eq!(
    app.overlay_motion.settings_pose(app.now),
    None,
    "ouverte : au repos"
  );
  // Close (the `show` clock is the real instant: the modal has been set open for a long time): the screen comes back at once,
  // the modal stays drawn until the end of the fade.
  app.overlay_motion = crate::motion::OverlayMotion::launched();
  app.overlay_motion.navigate(
    Screen::Home,
    Screen::Settings,
    app.now - Duration::from_secs(1),
  );
  app.update(Message::Back);
  let closed = app.now;
  assert_ne!(app.screen, Screen::Settings);
  assert!(app.animation_needed());
  assert!(
    app
      .overlay_motion
      .settings_leaving(closed + Duration::from_millis(100))
  );
  app.now = closed + Duration::from_millis(200);
  assert!(!app.overlay_motion.settings_leaving(app.now) && !app.animation_needed());
}

#[test]
fn trending_is_hidden_with_the_wave_setting_like_in_riff() {
  let mut app = app();
  assert!(app.home_sections().contains(&"sp-trend-sec"));
  app.settings.home_wave = false;
  assert!(!app.home_sections().contains(&"sp-trend-sec"));
}

#[test]
fn my_wave_needs_enough_tracks_then_plays_as_a_radio() {
  let mut app = app_with(UserData::default());
  let effects = player(&mut app, PlayerMessage::PlayMyWave);
  assert!(matches!(effects.as_slice(), [Effect::Toast(text, _)] if text.contains("at least 5")));
  set_row(&mut app, &["w"]);
  player(&mut app, PlayerMessage::PlayMyWave);
  assert!(app.player.radio && app.player.my_wave);
  assert_eq!(current_id(&app), "w");
}

#[test]
fn the_radio_is_refilled_and_continues() {
  let mut app = app();
  set_row(&mut app, &["w"]);
  let effects = player(&mut app, PlayerMessage::PlayMyWave);
  assert!(effects.iter().any(|effect| matches!(
    effect,
    Effect::CoreJson {
      tag: ReplyTag::RadioRefill(_),
      ..
    }
  )));
  loaded(&mut app);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(199)));
  audio(&mut app, AudioEvent::Ended);
  assert!(app.ui.radio_waiting);
  let reply = json!({ "tracks": tracks(&["w", "new"]) });
  radio_reply(&mut app, reply);
  assert_eq!(current_id(&app), "new");
  assert_eq!(app.player.queue.len(), 2);
}

#[test]
fn the_radio_refill_adds_neither_blocked_nor_liked_tracks() {
  let mut app = app();
  set_row(&mut app, &["w"]);
  player(&mut app, PlayerMessage::PlayMyWave);
  app.data.toggle_block_track(&track("x"));
  app.data.toggle_block_artist("Artiste y");
  let reply = json!({ "tracks": tracks(&["a", "x", "y", "new"]) });
  radio_reply(&mut app, reply);
  assert_eq!(ids(&app.player.queue), ["w", "new"]);
}

/// Without liked tracks, the engine can neither exclude them nor recognize the artists already known.
#[test]
fn the_radio_refill_tells_the_core_which_tracks_are_liked() {
  let mut app = app();
  set_row(&mut app, &["w"]);
  let effects = player(&mut app, PlayerMessage::PlayMyWave);
  let body: Value = effects
    .iter()
    .find_map(|effect| match effect {
      Effect::CoreJson {
        tag: ReplyTag::RadioRefill(_),
        body: Some(body),
        ..
      } => serde_json::from_str(body).ok(),
      _ => None,
    })
    .expect("reload request");
  let liked: Vec<&str> = body["favorites"]
    .as_array()
    .expect("favorites")
    .iter()
    .filter_map(|track| track["id"].as_str())
    .collect();
  assert_eq!(liked, ["a", "b", "c"]);
  assert_eq!(body["limit"], 12);
  assert!(body["clientProfile"]["topArtists"].is_array());
}

#[test]
fn the_radio_refill_skips_another_version_of_a_liked_track() {
  let mut app = app();
  set_row(&mut app, &["w"]);
  player(&mut app, PlayerMessage::PlayMyWave);
  let mut edit = track("a-edit");
  edit.title = Some("Track a (Radio Edit)".to_string());
  edit.artist = Some("Artiste a".to_string());
  let reply = json!({ "tracks": [edit, track("new")] });
  radio_reply(&mut app, reply);
  assert_eq!(ids(&app.player.queue), ["w", "new"]);
}

#[test]
fn skipping_early_in_my_wave_is_remembered() {
  let mut app = app();
  set_row(&mut app, &["w", "x"]);
  player(&mut app, PlayerMessage::PlayMyWave);
  loaded(&mut app);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(3)));
  player(&mut app, PlayerMessage::Next);
  assert_eq!(app.data.wave_skips.len(), 1);
}

#[test]
fn mixes_are_kept_for_the_day_only_with_enough_tracks() {
  let mut app = app();
  let ready = |tracks: Vec<Track>| UiMessage::MixReady {
    day: "2026-11-03".into(),
    id: "daily-mix-1".into(),
    title: "Daily Mix 1".into(),
    artists: vec!["A".into()],
    tracks,
  };
  assert_eq!(ui(&mut app, ready(tracks(&["a"]))), Vec::new());
  assert!(app.data.daily_mixes.is_none());
  ui(
    &mut app,
    ready(tracks(&["1", "2", "3", "4", "5", "6", "7", "8"])),
  );
  assert_eq!(app.data.daily_mixes.as_ref().unwrap().mixes.len(), 1);
  ui(&mut app, UiMessage::OpenMix(0));
  assert_eq!(app.screen, Screen::Album);
  assert!(app.ui.album.is_mix());
  assert_eq!(app.ui.album.tracks.len(), 8);
  ui(&mut app, UiMessage::RateMix(false));
  assert_eq!(app.data.mix_rating("daily-mix-1"), Some("dislike"));
}

#[test]
fn a_daily_mix_drops_the_blocked_tracks_before_it_is_kept() {
  let mut app = app();
  app.data.toggle_block_track(&track("b1"));
  app.data.toggle_block_artist("Artiste b2");
  let ready = |tracks: Vec<Track>| UiMessage::MixReady {
    day: "2026-11-03".into(),
    id: "daily-mix-1".into(),
    title: "Daily Mix 1".into(),
    artists: vec!["A".into()],
    tracks,
  };
  ui(
    &mut app,
    ready(tracks(&[
      "1", "2", "3", "4", "5", "6", "7", "8", "b1", "b2",
    ])),
  );
  let mixes = app.data.daily_mixes.as_ref().unwrap();
  assert_eq!(mixes.mixes[0].tracks.len(), 8);
  ui(
    &mut app,
    ready(tracks(&["1", "2", "3", "4", "5", "6", "7", "b1"])),
  );
  assert_eq!(
    app.data.daily_mixes.as_ref().unwrap().mixes.len(),
    1,
    "seven healthy tracks are not enough"
  );
}

#[test]
fn opening_a_cached_daily_mix_hides_the_tracks_blocked_since() {
  let mut app = app();
  app.data.daily_mixes = Some(DailyMixes {
    day: Some("2026-11-03".into()),
    mixes: vec![DailyMix {
      id: Some("daily-mix-1".into()),
      tracks: tracks(&["1", "2", "3"]),
      ..DailyMix::default()
    }],
  });
  app.data.toggle_block_track(&track("2"));
  ui(&mut app, UiMessage::OpenMix(0));
  assert_eq!(ids(&app.ui.album.tracks), ["1", "3"]);
}

#[test]
fn the_play_button_of_a_daily_mix_plays_it_in_order_even_with_shuffle_on() {
  let mut app = app();
  app.data.shuffle = true;
  app.data.daily_mixes = Some(DailyMixes {
    day: Some("2026-11-03".into()),
    mixes: vec![DailyMix {
      id: Some("daily-mix-1".into()),
      tracks: tracks(&["1", "2", "3", "4"]),
      ..DailyMix::default()
    }],
  });
  app.data.toggle_block_track(&track("2"));
  let screen = app.screen;
  ui(&mut app, UiMessage::PlayMix(0));
  assert_eq!(ids(&app.player.queue), ["1", "3", "4"]);
  assert_eq!(app.player.index, Some(0));
  assert!(!app.player.shuffle, "queue in mix order");
  assert!(!app.player.radio);
  assert!(app.data.shuffle, "the global shuffle does not change");
  assert_eq!(app.screen, screen, "the page stays the home");
  assert!(ui(&mut app, UiMessage::PlayMix(5)).is_empty());
}

#[test]
fn opening_an_album_loads_its_tracks_and_a_late_answer_is_ignored() {
  let mut app = app();
  let album = SavedAlbum {
    id: Some("al".into()),
    title: Some("T".into()),
    artist: Some("A".into()),
    cover: Some("c".into()),
    ..SavedAlbum::default()
  };
  let effects = ui(&mut app, UiMessage::OpenAlbum(Box::new(album.clone())));
  assert_eq!(app.screen, Screen::Album);
  assert!(effects.iter().any(|effect| matches!(
    effect,
    Effect::CoreJson {
      path: "/api/ytm/album",
      ..
    }
  )));
  let old = app.ui.album.run;
  ui(&mut app, UiMessage::OpenAlbum(Box::new(album)));
  ui(
    &mut app,
    UiMessage::Reply(
      ReplyTag::AlbumTracks { run: old },
      Ok(json!({ "success": true, "tracks": [{ "title": "X" }] })),
    ),
  );
  assert!(app.ui.album.tracks.is_empty());
  let run = app.ui.album.run;
  let reply = json!({ "success": true, "album": { "year": "2001" }, "tracks": [{ "title": "X (feat. Y)", "durationMs": 61000 }] });
  ui(
    &mut app,
    UiMessage::Reply(ReplyTag::AlbumTracks { run }, Ok(reply)),
  );
  let first = &app.ui.album.tracks[0];
  assert_eq!(first.id.as_deref(), Some("alb_al_0"));
  assert_eq!(first.artist.as_deref(), Some("A"));
  assert_eq!(first.duration, Some(61.0));
  assert_eq!(first.cover.as_deref(), Some("c"));
  assert_eq!(first.search_query.as_deref(), Some("A X"));
  assert_eq!(app.ui.album.album.year.as_deref(), Some("2001"));
}

#[test]
fn saving_an_album_likes_none_of_its_tracks() {
  let mut app = app();
  app.ui.album.album = SavedAlbum {
    id: Some("al".into()),
    ..SavedAlbum::default()
  };
  app.ui.album.tracks = tracks(&["new"]);
  ui(&mut app, UiMessage::ToggleSaveAlbum);
  assert_eq!(app.data.saved_albums.len(), 1);
  assert!(!app.data.is_favorite(&track("new")));
  ui(&mut app, UiMessage::ToggleSaveAlbum);
  assert!(app.data.saved_albums.is_empty());
}

fn artist_reply() -> Value {
  json!({ "success": true, "artist": {
    "name": "Muse", "isVerified": true, "fans": 1234, "bio": "<b>Bio</b> ici", "avatar": "a.png",
    "tracks": tracks(&["1", "2", "3", "4", "5", "6"]),
    "albums": [{ "id": "MPREb_1", "title": "Bon", "artist": "Muse", "type": "Album" }]
  } })
}

#[test]
fn the_monthly_listeners_line_is_translated() {
  let mut app = app();
  app.i18n = std::sync::Arc::new(I18n::load("fr", std::path::Path::new("")));
  ui(&mut app, UiMessage::OpenArtist("Muse".to_string()));
  let run = app.ui.artist.run;
  let mut reply = artist_reply();
  reply["artist"]["fans"] = 75_800_000.into();
  ui(
    &mut app,
    UiMessage::Reply(ReplyTag::Artist { run }, Ok(reply)),
  );
  assert_eq!(
    app.ui.artist.fans_line,
    "75\u{a0}800\u{a0}000 auditeurs mensuels"
  );
}

#[test]
fn the_artist_page_shows_five_tracks_first() {
  let mut app = app();
  ui(&mut app, UiMessage::OpenArtist("Muse - Topic".to_string()));
  assert_eq!(app.ui.artist.name, "Muse");
  let run = app.ui.artist.run;
  ui(
    &mut app,
    UiMessage::Reply(ReplyTag::Artist { run }, Ok(artist_reply())),
  );
  let view = &app.ui.artist;
  assert_eq!(view.albums.len(), 1);
  assert_eq!(view.bio, "Bio ici");
  assert!(view.verified);
  assert_eq!(view.fans_line, "1,234 monthly listeners");
  assert_eq!(app.list_len(ListId::Artist), 5);
  ui(&mut app, UiMessage::ArtistToggleExpanded);
  assert_eq!(app.list_len(ListId::Artist), 6);
  ui(&mut app, UiMessage::ArtistBio);
  assert!(matches!(&app.ui.modal, Some(Modal::Biography { body, .. }) if body == "Bio ici"));
}

#[test]
fn playing_from_the_artist_page_starts_the_radio_of_the_track() {
  let mut app = app();
  ui(&mut app, UiMessage::OpenArtist("Muse".to_string()));
  let run = app.ui.artist.run;
  ui(
    &mut app,
    UiMessage::Reply(ReplyTag::Artist { run }, Ok(artist_reply())),
  );
  ui(&mut app, UiMessage::RowActivated(ListId::Artist, 1));
  assert_eq!(ids(&app.player.queue), ["2"]);
  assert_eq!(app.player.index, Some(0));
  assert!(app.player.radio && app.player.radio_seed.is_some());
}

#[test]
fn following_and_blocking_an_artist_from_its_page() {
  let mut app = app();
  ui(&mut app, UiMessage::OpenArtist("Muse".to_string()));
  ui(&mut app, UiMessage::ArtistFollow);
  assert!(app.data.is_followed("Muse"));
  ui(&mut app, UiMessage::ArtistBlock);
  assert!(app.data.is_artist_blocked("Muse"));
}

#[test]
fn a_failed_artist_page_says_so() {
  let mut app = app();
  ui(&mut app, UiMessage::OpenArtist("Muse".to_string()));
  let run = app.ui.artist.run;
  ui(
    &mut app,
    UiMessage::Reply(ReplyTag::Artist { run }, Err("panne".to_string())),
  );
  assert!(app.ui.artist.failed && !app.ui.artist.loading);
}

#[test]
fn the_artist_page_motion_starts_only_in_the_launched_app() {
  let mut app = app();
  ui(&mut app, UiMessage::OpenArtist("Muse".to_string()));
  assert_eq!(
    app.artist_motion,
    crate::motion::ArtistMotion::default(),
    "banc : au repos"
  );
  assert!(!app.animation_needed());
}

#[test]
fn the_artist_page_starts_its_pane_loader_and_badge_from_the_app_clock() {
  let mut app = app();
  app.artist_motion.enabled = true;
  ui(&mut app, UiMessage::OpenArtist("Muse".to_string()));
  let motion = app.artist_motion;
  // Opening: the panel enters (260 ms) and the loader restarts; the badge waits for the response.
  assert!(motion.pane.is_some() && motion.loader.is_some());
  assert_eq!(motion.badge, None);
  assert!(app.animation_needed(), "loader and panel entry");
  let opened = motion.pane.unwrap();
  app.now = opened + Duration::from_millis(260);
  assert!(
    app.animation_needed(),
    "the loader runs while the response is missing"
  );
  let run = app.ui.artist.run;
  ui(
    &mut app,
    UiMessage::Reply(ReplyTag::Artist { run }, Ok(artist_reply())),
  );
  // Verified artist: `hidden` removed, the badge starts from zero; the loader is no longer shown.
  let badge = app.artist_motion.badge.expect("badge started");
  assert!(app.animation_needed(), "the badge spins endlessly");
  app.now = badge + Duration::from_secs(14);
  assert!(app.animation_needed());
  // Back to the page from another screen: the panel and the badge replay their animation.
  app.update(Message::Navigate(Screen::Liked));
  let before = app.artist_motion;
  app.update(Message::Back);
  assert_eq!(app.screen, Screen::Artist);
  assert!(app.artist_motion.pane >= before.pane && app.artist_motion.badge >= before.badge);
  // End of the 260 ms and no verified artist: nothing requests an image anymore.
  app.ui.artist.verified = false;
  app.now = app.artist_motion.pane.unwrap() + Duration::from_millis(260);
  assert!(!app.animation_needed());
}

#[test]
fn detail_pages_are_not_remembered_for_the_next_launch() {
  let mut app = app();
  ui(&mut app, UiMessage::OpenArtist("Muse".to_string()));
  assert_eq!(app.settings.screen, Screen::Home);
}

#[test]
fn filtering_and_sorting_favorites_changes_the_rows_not_the_data() {
  let mut app = app();
  app.data.favorites[0].added_at = Some(1);
  app.data.favorites[1].added_at = Some(3);
  app.data.favorites[2].added_at = Some(2);
  ui(&mut app, UiMessage::SetFavoritesSort(SortMode::AddedDesc));
  assert_eq!(app.ui.favorites_order, [1, 2, 0]);
  assert_eq!(
    app.list_track(ListId::Favorites, 0).unwrap().id.as_deref(),
    Some("b")
  );
  ui(&mut app, UiMessage::FavoritesQuery("TRACK C".to_string()));
  assert_eq!(app.list_len(ListId::Favorites), 1);
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 0));
  assert_eq!(current_id(&app), "c");
  assert_eq!(
    app.player.queue.len(),
    3,
    "the queue follows the sort, not the filter"
  );
  assert_eq!(app.player.index, Some(1));
}

fn drag(app: &mut App, list: ListId, from: usize, to: usize) -> Vec<Effect> {
  ui(app, UiMessage::RowPressed(list, from));
  ui(app, UiMessage::RowEntered(list, to));
  ui(app, UiMessage::RowReleased)
}

fn ids(list: &[Track]) -> Vec<&str> {
  list
    .iter()
    .map(|track| track.id.as_deref().unwrap_or(""))
    .collect()
}

#[test]
fn dragging_a_favorite_reorders_and_goes_back_to_the_manual_order() {
  let mut app = app();
  app.data.favorites_sort = SortMode::AddedAsc;
  app.refresh_orders();
  drag(&mut app, ListId::Favorites, 0, 2);
  assert_eq!(app.data.favorites_sort, SortMode::Manual);
  assert_eq!(ids(&app.data.favorites), ["b", "c", "a"]);
  assert!(
    app.player.current.is_none(),
    "a drag does not start playback"
  );
}

#[test]
fn dragging_is_refused_while_filtering() {
  let mut app = app();
  ui(&mut app, UiMessage::FavoritesQuery("titre".to_string()));
  assert_eq!(drag(&mut app, ListId::Favorites, 0, 2), Vec::new());
  assert_eq!(ids(&app.data.favorites), ["a", "b", "c"]);
}

#[test]
fn dragging_in_the_queue_follows_the_current_track() {
  let mut app = app();
  play_first(&mut app);
  drag(&mut app, ListId::Queue, 0, 2);
  assert_eq!(ids(&app.player.queue), ["b", "c", "a"]);
  assert_eq!(app.player.index, Some(2));
}

#[test]
fn releasing_on_the_pressed_row_is_a_click() {
  let mut app = app();
  ui(&mut app, UiMessage::RowPressed(ListId::Favorites, 1));
  ui(&mut app, UiMessage::RowReleased);
  assert_eq!(current_id(&app), "b");
}

#[test]
fn a_release_outside_any_row_cancels_the_drag() {
  let mut app = app();
  ui(&mut app, UiMessage::RowPressed(ListId::Favorites, 1));
  ui(&mut app, UiMessage::MouseReleased);
  assert_eq!(ui(&mut app, UiMessage::RowReleased), Vec::new());
  assert!(app.player.current.is_none());
}

#[test]
fn resting_on_a_row_prefetches_its_stream() {
  let mut app = app();
  let effects = ui(&mut app, UiMessage::RowEntered(ListId::Favorites, 1));
  assert_eq!(prefetches(&effects), 0);
  assert_eq!(rest_timer(&effects), Some(Duration::from_millis(300)));
  let effects = rest(&mut app, Duration::from_millis(300));
  assert_eq!(prefetches(&effects), 1);
  assert_eq!(rest_timer(&effects), None, "nothing left pending");
}

fn prefetches(effects: &[Effect]) -> usize {
  effects
    .iter()
    .filter(|effect| {
      matches!(
        effect,
        Effect::CoreJson {
          path: "/api/prefetch",
          ..
        }
      )
    })
    .count()
}

fn rest_timer(effects: &[Effect]) -> Option<Duration> {
  effects.iter().find_map(|effect| match effect {
    Effect::HoverRest(delay) => Some(*delay),
    _ => None,
  })
}

/// The pending delay rings, `after` the pointer entered the last row.
fn rest(app: &mut App, after: Duration) -> Vec<Effect> {
  let at = app.now + after;
  ui(app, UiMessage::RowRested(at))
}

fn many_rows(count: usize) -> App {
  let favorites = (0..count).map(|i| track(&format!("t{i}"))).collect();
  app_with(UserData {
    favorites,
    autoplay: false,
    ..UserData::default()
  })
}

#[test]
fn rows_crossed_quickly_prepare_nothing_and_keep_a_single_delay() {
  let mut app = many_rows(50);
  let mut timers = 0;
  for row in 0..50 {
    let effects = ui(&mut app, UiMessage::RowEntered(ListId::Favorites, row));
    assert_eq!(prefetches(&effects), 0);
    timers += usize::from(rest_timer(&effects).is_some());
    if row % 8 == 7 {
      let effects = rest(&mut app, Duration::from_millis(40));
      assert_eq!(prefetches(&effects), 0);
      let left = rest_timer(&effects).expect("armed again");
      assert_eq!(left, Duration::from_millis(260));
    }
    if row > 0 {
      ui(&mut app, UiMessage::RowLeft(ListId::Favorites, row - 1));
    }
  }
  assert_eq!(timers, 1);
  ui(&mut app, UiMessage::RowLeft(ListId::Favorites, 49));
  let effects = rest(&mut app, Duration::from_millis(300));
  assert_eq!(prefetches(&effects), 0);
  assert_eq!(rest_timer(&effects), None, "off the rows, the delay stops");
  let effects = ui(&mut app, UiMessage::RowEntered(ListId::Favorites, 3));
  assert!(rest_timer(&effects).is_some());
}

#[test]
fn twenty_streams_a_minute_at_most_are_prepared_by_hovering() {
  let mut app = many_rows(30);
  for row in 0..20 {
    ui(&mut app, UiMessage::RowEntered(ListId::Favorites, row));
    let effects = rest(&mut app, Duration::from_millis(300));
    assert_eq!(prefetches(&effects), 1, "row {row}");
  }
  ui(&mut app, UiMessage::RowEntered(ListId::Favorites, 20));
  let effects = rest(&mut app, Duration::from_millis(300));
  assert_eq!(prefetches(&effects), 0);
  assert_eq!(rest_timer(&effects), None);
  ui(&mut app, UiMessage::RowEntered(ListId::Favorites, 21));
  let effects = rest(&mut app, Duration::from_secs(61));
  assert_eq!(prefetches(&effects), 1, "the window slides");
}

fn with_modifier(app: &mut App, modifiers: Modifiers) {
  ui(app, UiMessage::Modifiers(modifiers));
}

#[test]
fn ctrl_and_shift_select_instead_of_playing() {
  let mut app = app();
  with_modifier(&mut app, Modifiers::CTRL);
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 0));
  assert!(app.player.current.is_none());
  assert_eq!(app.ui.selection.len(), 1);
  with_modifier(&mut app, Modifiers::SHIFT);
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 2));
  assert_eq!(app.ui.selection.len(), 3);
  with_modifier(&mut app, Modifiers::CTRL);
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 1));
  assert_eq!(app.ui.selection.len(), 2);
  assert_eq!(app.update(Message::Escape), Vec::new());
  assert!(app.ui.selection.is_empty());
}

#[test]
fn select_all_toggles() {
  let mut app = app();
  with_modifier(&mut app, Modifiers::CTRL);
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 0));
  ui(&mut app, UiMessage::SelectAll);
  assert_eq!(app.ui.selection.len(), 3);
  ui(&mut app, UiMessage::SelectAll);
  assert!(app.ui.selection.is_empty());
}

#[test]
fn a_selection_goes_to_a_playlist_or_the_favorites() {
  let mut app = app();
  let id = app.data.create_playlist("P", Vec::new(), 1, 1).unwrap();
  with_modifier(&mut app, Modifiers::CTRL);
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 0));
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 1));
  ui(&mut app, UiMessage::SelectionToPlaylist);
  ui(&mut app, UiMessage::ModalChoose(id.clone()));
  assert_eq!(app.data.playlist(&id).unwrap().tracks.len(), 2);
  assert!(app.ui.modal.is_none());
  assert!(app.ui.selection.is_empty());
}

#[test]
fn the_queue_has_no_multiple_selection() {
  let mut app = app();
  play_first(&mut app);
  with_modifier(&mut app, Modifiers::CTRL);
  ui(&mut app, UiMessage::RowActivated(ListId::Queue, 1));
  assert!(app.ui.selection.is_empty());
  assert_eq!(current_id(&app), "b");
}

#[test]
fn the_row_menu_has_the_entries_of_riff_for_its_list() {
  let mut app = app();
  ui(
    &mut app,
    UiMessage::RowMenu(ListId::Favorites, 0, Point::new(1.0, 2.0)),
  );
  let labels: Vec<String> = app
    .menu
    .as_ref()
    .unwrap()
    .items
    .iter()
    .map(|item| item.label.clone())
    .collect();
  assert_eq!(
    labels,
    [
      "Remove from Favorites",
      "Add to playlist",
      "Play next",
      "Add to queue",
      "Start radio",
      "Pin to sidebar",
      "Choose another version",
      "Share link",
      "Create an image",
      "Download",
      "Change banner",
      "Rename track",
      "Block track",
      "Block artist"
    ]
  );
  let items = &app.menu.as_ref().unwrap().items;
  assert_ne!(items[2].icon, items[3].icon, "play next and add to queue");
  app.update(Message::CloseMenu);
  play_first(&mut app);
  ui(
    &mut app,
    UiMessage::RowMenu(ListId::Queue, 0, Point::ORIGIN),
  );
  assert!(
    app
      .menu
      .as_ref()
      .unwrap()
      .items
      .iter()
      .any(|item| item.label == "Remove from queue")
  );
}

#[test]
fn the_row_menu_marks_dividers_icons_and_danger_entries_like_riff() {
  let mut app = app();
  play_first(&mut app);
  ui(
    &mut app,
    UiMessage::RowMenu(ListId::Queue, 0, Point::ORIGIN),
  );
  let items = &app.menu.as_ref().unwrap().items;
  assert!(items.iter().all(|item| item.icon.is_some()));
  let divided: Vec<&str> = items
    .iter()
    .filter(|item| item.divider_before)
    .map(|item| item.label.as_str())
    .collect();
  assert_eq!(divided, ["Remove from queue", "Block track"]);
  let danger: Vec<&str> = items
    .iter()
    .filter(|item| item.danger)
    .map(|item| item.label.as_str())
    .collect();
  assert_eq!(danger, ["Remove from queue", "Block track", "Block artist"]);
}

#[test]
fn the_menu_fades_in_and_out_over_180_ms_then_the_timer_stops() {
  let mut app = app();
  ui(
    &mut app,
    UiMessage::RowMenu(ListId::Favorites, 0, Point::ORIGIN),
  );
  assert_eq!(
    app.overlay_motion.menu_opacity(app.now),
    1.0,
    "outside the running application: open right away"
  );
  assert!(!app.animation_needed());
  app.update(Message::CloseMenu);
  assert!(app.menu_leaving.is_none(), "bench: removed at once");
  app.overlay_motion.enabled = true;
  ui(
    &mut app,
    UiMessage::RowMenu(ListId::Favorites, 0, Point::ORIGIN),
  );
  let opened = app.now;
  assert_eq!(app.overlay_motion.menu_opacity(opened), 0.0);
  assert!(app.animation_needed());
  app.now = opened + Duration::from_millis(180);
  assert_eq!(app.overlay_motion.menu_opacity(app.now), 1.0);
  assert!(!app.animation_needed(), "set: the subscription stops");
  // Close, from a menu open for a long time (the `close_menu` clock is the real instant): the menu leaves `menu` but stays drawn until the end of the fade.
  app.update(Message::CloseMenu);
  app.update(Message::OpenMenu(Box::new(
    app.menu_leaving.clone().unwrap(),
  )));
  app.overlay_motion = crate::motion::OverlayMotion::launched();
  app
    .overlay_motion
    .open_menu(app.now - Duration::from_secs(1));
  app.update(Message::CloseMenu);
  let closed = app.now;
  assert!(app.menu.is_none() && app.menu_leaving.is_some());
  assert!(app.animation_needed());
  assert_eq!(app.overlay_motion.menu_opacity(closed), 1.0);
  app.animation_tick(
    closed + Duration::from_millis(100),
    &[0; crate::visuals::viz::FREQ_BINS],
  );
  assert!(app.menu_leaving.is_some());
  app.animation_tick(
    closed + Duration::from_millis(181),
    &[0; crate::visuals::viz::FREQ_BINS],
  );
  assert!(app.menu_leaving.is_none());
  app.now = closed + Duration::from_millis(181);
  assert!(!app.animation_needed());
}

#[test]
fn escape_and_a_choice_fade_the_menu_and_a_new_menu_replaces_the_fading_one() {
  let mut app = app();
  app.overlay_motion.enabled = true;
  ui(
    &mut app,
    UiMessage::RowMenu(ListId::Favorites, 0, Point::ORIGIN),
  );
  app.update(Message::Escape);
  assert!(app.menu.is_none() && app.menu_leaving.is_some());
  ui(
    &mut app,
    UiMessage::RowMenu(ListId::Favorites, 1, Point::ORIGIN),
  );
  assert!(app.menu.is_some() && app.menu_leaving.is_none());
  app.update(Message::MenuChoose(Box::new(Message::Back)));
  assert!(app.menu.is_none() && app.menu_leaving.is_some());
}

#[test]
fn pinning_to_top_is_offered_on_favorites_and_playlists() {
  let mut app = app();
  app.update(Message::Navigate(Screen::Liked));
  ui(
    &mut app,
    UiMessage::RowMenu(ListId::Favorites, 2, Point::ORIGIN),
  );
  assert!(
    app
      .menu
      .as_ref()
      .unwrap()
      .items
      .iter()
      .any(|item| item.label == "Pin to top")
  );
  let track = app.list_track(ListId::Favorites, 2).cloned().unwrap();
  ui(
    &mut app,
    UiMessage::Track(
      Box::new(track),
      TrackCommand::PinToTop(crate::library::FAVORITES_SCOPE.to_string()),
    ),
  );
  assert_eq!(
    app.list_track(ListId::Favorites, 0).unwrap().id.as_deref(),
    Some("c")
  );
}

#[test]
fn track_commands_do_what_their_label_says() {
  let mut app = app();
  let command = |app: &mut App, command: TrackCommand| {
    ui(app, UiMessage::RowCommand(ListId::Favorites, 0, command))
  };
  command(&mut app, TrackCommand::ToggleFavorite);
  assert_eq!(app.data.favorites.len(), 2);
  let effects = ui(
    &mut app,
    UiMessage::Track(Box::new(track("q")), TrackCommand::AddToQueue),
  );
  assert_eq!(current_id(&app), "q", "empty queue: the track starts");
  assert!(resolved(&effects).is_some());
  ui(
    &mut app,
    UiMessage::Track(Box::new(track("r")), TrackCommand::AddToQueue),
  );
  assert_eq!(current_id(&app), "q");
  assert_eq!(app.player.queue.len(), 2);
  let effects = command(&mut app, TrackCommand::Share);
  assert!(matches!(&effects[0], Effect::CopyText(url) if url.starts_with("https://exemple.org/")));
  let local = Track {
    platform: Some("local".to_string()),
    url: Some("http://127.0.0.1:1/x".to_string()),
    ..track("l")
  };
  let effects = ui(
    &mut app,
    UiMessage::Track(Box::new(local), TrackCommand::Share),
  );
  assert!(
    matches!(effects.as_slice(), [Effect::Toast(text, _)] if text == "No link to share for this track")
  );
  command(&mut app, TrackCommand::BlockTrack);
  assert_eq!(app.data.blocked_tracks.len(), 1);
  command(&mut app, TrackCommand::PinToSidebar);
  assert_eq!(app.data.sidebar_pinned_tracks.len(), 1);
  command(&mut app, TrackCommand::OpenArtist("Muse".to_string()));
  assert_eq!(app.screen, Screen::Artist);
}

#[test]
fn renaming_a_track_updates_the_playing_one_and_is_published() {
  let mut app = app();
  play_first(&mut app);
  ui(&mut app, UiMessage::CurrentCommand(TrackCommand::Rename));
  ui(&mut app, UiMessage::ModalTitle("Neuf".to_string()));
  ui(&mut app, UiMessage::ModalArtist("Autre".to_string()));
  let effects = ui(&mut app, UiMessage::ModalConfirm);
  assert_eq!(
    app.player.current.as_ref().unwrap().title.as_deref(),
    Some("Neuf")
  );
  assert_eq!(app.data.favorites[0].artist.as_deref(), Some("Autre"));
  assert_eq!(app.player.queue[0].title.as_deref(), Some("Neuf"));
  assert!(app.ui.modal.is_none());
  assert!(
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::PublishAppState(state) if state["title"] == "Neuf"))
  );
}

#[test]
fn a_playlist_is_created_from_the_dialog_and_opened() {
  let mut app = app();
  assert_eq!(
    ui(&mut app, UiMessage::NewPlaylist),
    vec![Effect::FocusOverlay]
  );
  assert_eq!(
    ui(&mut app, UiMessage::ModalConfirm),
    Vec::new(),
    "empty name rejected"
  );
  ui(&mut app, UiMessage::ModalName(" Liste ".to_string()));
  ui(&mut app, UiMessage::ModalConfirm);
  assert_eq!(app.data.playlists[0].name.as_deref(), Some("Liste"));
  assert_eq!(app.screen, Screen::PlaylistDetail);
  assert_eq!(app.ui.playlist_id, app.data.playlists[0].id);
  assert!(app.ui.modal.is_none());
}

#[test]
fn escape_closes_the_playlist_dialog() {
  let mut app = app();
  ui(&mut app, UiMessage::NewPlaylist);
  app.update(Message::Escape);
  assert!(app.ui.modal.is_none());
}

fn with_playlist(app: &mut App) -> String {
  let id = app
    .data
    .create_playlist("P", tracks(&["x", "y", "z"]), 1, 1)
    .unwrap();
  ui(app, UiMessage::OpenPlaylist(id.clone()));
  id
}

#[test]
fn a_playlist_can_be_edited_sorted_and_reordered() {
  let mut app = app();
  let id = with_playlist(&mut app);
  ui(&mut app, UiMessage::PlaylistRename("Nouveau".to_string()));
  ui(
    &mut app,
    UiMessage::PlaylistDescription("Texte".to_string()),
  );
  assert_eq!(
    app.data.playlist(&id).unwrap().name.as_deref(),
    Some("Nouveau")
  );
  assert_eq!(
    app.data.playlist(&id).unwrap().description.as_deref(),
    Some("Texte")
  );
  drag(&mut app, ListId::Playlist, 2, 0);
  assert_eq!(
    ids(&app.data.playlist(&id).unwrap().tracks),
    ["z", "x", "y"]
  );
  ui(
    &mut app,
    UiMessage::RowCommand(ListId::Playlist, 0, TrackCommand::RemoveFromPlaylist),
  );
  assert_eq!(ids(&app.data.playlist(&id).unwrap().tracks), ["x", "y"]);
  ui(&mut app, UiMessage::PlaylistQuery("TRACK Y".to_string()));
  assert_eq!(app.list_len(ListId::Playlist), 1);
}

#[test]
fn deleting_a_playlist_asks_first() {
  let mut app = app();
  let id = with_playlist(&mut app);
  assert_eq!(
    ui(&mut app, UiMessage::PlaylistDelete),
    vec![Effect::FocusOverlay]
  );
  assert!(app.dialog.is_some());
  assert!(app.data.playlist(&id).is_some());
  app.update(Message::ConfirmDialog);
  assert!(app.data.playlist(&id).is_none());
  assert_eq!(app.screen, Screen::Home);
}

/// A button of the open playlist page.
fn playlist_button(app: &mut App, command: ListCommand) -> Vec<Effect> {
  let list = ListRef::Playlist(app.ui.playlist_id.clone().unwrap());
  ui(app, UiMessage::List(Box::new(list), command))
}

/// A button of the "Liked songs" page.
fn liked_button(app: &mut App, command: ListCommand) -> Vec<Effect> {
  ui(app, UiMessage::List(Box::new(ListRef::Liked), command))
}

#[test]
fn playing_a_playlist_keeps_its_order_while_its_shuffle_is_off() {
  let mut app = app();
  let id = with_playlist(&mut app);
  playlist_button(&mut app, ListCommand::Play);
  assert!(!app.player.shuffle && !app.data.shuffle);
  assert_eq!(ids(&app.player.queue), ["x", "y", "z"]);
  assert_eq!(app.player.scope, Some(format!("pl:{id}")));
}

#[test]
fn playing_a_playlist_with_shuffle_on_mixes_it_and_leaves_the_global_setting() {
  let mut app = app();
  let id = with_playlist(&mut app);
  playlist_button(&mut app, ListCommand::Shuffle);
  assert!(app.data.shuffle_on(&format!("pl:{id}")));
  assert!(app.player.shuffle && !app.data.shuffle);
  let mut queue = ids(&app.player.queue);
  queue.sort_unstable();
  assert_eq!(queue, ["x", "y", "z"]);
}

#[test]
fn playing_a_shuffled_list_starts_on_an_unblocked_track_after_the_mix() {
  for _ in 0..20 {
    let mut app = app();
    let id = with_playlist(&mut app);
    app.data.toggle_block_track(&track("x"));
    app.data.toggle_block_track(&track("y"));
    playlist_button(&mut app, ListCommand::Shuffle);
    assert!(app.data.shuffle_on(&format!("pl:{id}")));
    assert_eq!(current_id(&app), "z");
    assert_eq!(
      app.player.queue[app.player.index.unwrap()].id.as_deref(),
      Some("z")
    );
  }
}

#[test]
fn playing_a_list_starts_on_its_first_unblocked_track() {
  let mut app = app();
  with_playlist(&mut app);
  app.data.toggle_block_track(&track("x"));
  playlist_button(&mut app, ListCommand::Play);
  assert_eq!(current_id(&app), "y");
  assert_eq!(app.player.index, Some(1));
}

#[test]
fn playing_a_fully_blocked_list_tells_it_and_starts_nothing() {
  let mut app = app();
  with_playlist(&mut app);
  for id in ["x", "y", "z"] {
    app.data.toggle_block_track(&track(id));
  }
  let effects = playlist_button(&mut app, ListCommand::Play);
  assert!(app.player.current.is_none());
  assert!(app.player.queue.is_empty());
  assert!(matches!(
    effects.as_slice(),
    [Effect::Toast(text, _)] if text == "All these tracks are blocked"
  ));
}

#[test]
fn the_shuffle_of_a_list_does_not_touch_the_others() {
  let mut app = app();
  let first = with_playlist(&mut app);
  let second = app
    .data
    .create_playlist("Q", tracks(&["u", "v"]), 2, 2)
    .unwrap();
  app.data.favorites = tracks(&["a", "b"]);
  playlist_button(&mut app, ListCommand::Shuffle);
  assert_eq!(app.data.shuffle_lists, [format!("pl:{first}")]);
  ui(&mut app, UiMessage::OpenPlaylist(second.clone()));
  assert!(!app.data.shuffle_on(&format!("pl:{second}")));
  playlist_button(&mut app, ListCommand::Play);
  assert!(!app.player.shuffle);
  liked_button(&mut app, ListCommand::Shuffle);
  assert!(app.data.shuffle_on(FAVORITES_SCOPE));
  assert_eq!(app.data.shuffle_lists.len(), 2);
  liked_button(&mut app, ListCommand::Play);
  assert!(!app.data.shuffle_on(FAVORITES_SCOPE) && app.data.shuffle_on(&format!("pl:{first}")));
}

#[test]
fn a_row_clicked_after_the_buttons_follows_the_last_one() {
  let mut app = app();
  with_playlist(&mut app);
  playlist_button(&mut app, ListCommand::Shuffle);
  ui(&mut app, UiMessage::RowActivated(ListId::Playlist, 1));
  assert!(app.player.shuffle);
  playlist_button(&mut app, ListCommand::Play);
  ui(&mut app, UiMessage::RowActivated(ListId::Playlist, 1));
  assert!(!app.player.shuffle);
  assert_eq!(ids(&app.player.queue), ["x", "y", "z"]);
}

#[test]
fn a_row_of_a_list_applies_the_flag_of_that_list() {
  let mut app = app();
  app.data.favorites = tracks(&["a", "b", "c"]);
  app.data.shuffle_lists = vec![FAVORITES_SCOPE.to_string()];
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 1));
  assert!(app.player.shuffle && !app.data.shuffle);
  assert_eq!(app.player.scope.as_deref(), Some(FAVORITES_SCOPE));
  assert_eq!(app.player.index, Some(0), "the clicked track first");
  assert_eq!(current_id(&app), "b");
  let mut all = ids(&app.player.queue);
  all.sort_unstable();
  assert_eq!(all, ["a", "b", "c"]);
  app.data.shuffle_lists.clear();
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 1));
  assert!(!app.player.shuffle);
}

#[test]
fn the_playbar_toggle_follows_the_list_of_the_queue() {
  let mut app = app();
  app.data.favorites = tracks(&["a", "b"]);
  liked_button(&mut app, ListCommand::Play);
  player(&mut app, PlayerMessage::ToggleShuffle);
  assert!(app.player.shuffle && app.data.shuffle_on(FAVORITES_SCOPE));
  assert!(!app.data.shuffle, "the global setting stays intact");
  player(&mut app, PlayerMessage::ToggleShuffle);
  assert!(!app.player.shuffle && !app.data.shuffle_on(FAVORITES_SCOPE));
}

#[test]
fn outside_a_list_the_global_shuffle_applies_again() {
  let mut app = app();
  app.data.favorites = tracks(&["a", "b"]);
  app.data.shuffle_lists = vec![FAVORITES_SCOPE.to_string()];
  app.data.shuffle = false;
  liked_button(&mut app, ListCommand::Shuffle);
  assert!(app.player.shuffle);
  let single = tracks(&["s"]).remove(0);
  ui(&mut app, UiMessage::SidebarPlayTrack(Box::new(single)));
  assert!(!app.player.shuffle && app.player.scope.is_none());
  player(&mut app, PlayerMessage::ToggleShuffle);
  assert!(app.data.shuffle && app.data.shuffle_lists == [FAVORITES_SCOPE]);
}

#[test]
fn deleting_a_playlist_forgets_its_shuffle() {
  let mut app = app();
  let id = with_playlist(&mut app);
  playlist_button(&mut app, ListCommand::Shuffle);
  app.data.shuffle_lists.push(FAVORITES_SCOPE.to_string());
  ui(&mut app, UiMessage::PlaylistDeleted(id));
  assert_eq!(app.data.shuffle_lists, [FAVORITES_SCOPE]);
}

#[test]
fn toggling_shuffle_after_deleting_the_playing_playlist_leaves_no_orphan_scope() {
  let mut app = app();
  let id = with_playlist(&mut app);
  ui(&mut app, UiMessage::RowActivated(ListId::Playlist, 0));
  ui(&mut app, UiMessage::PlaylistDeleted(id));
  player(&mut app, PlayerMessage::ToggleShuffle);
  assert!(app.data.shuffle_lists.is_empty());
  assert!(app.data.shuffle);
}

#[test]
fn playing_the_favorites_follows_the_displayed_order_while_shuffle_is_off() {
  let mut app = app();
  app.data.favorites = tracks(&["a", "b", "c"]);
  app.data.shuffle = true;
  liked_button(&mut app, ListCommand::Play);
  assert!(
    !app.player.shuffle && app.data.shuffle,
    "global setting intact"
  );
  assert_eq!(ids(&app.player.queue), ["a", "b", "c"]);
  assert_eq!(
    app.player.current.as_ref().unwrap().id.as_deref(),
    Some("a")
  );
}

#[test]
fn playing_the_favorites_with_shuffle_on_keeps_every_title() {
  let mut app = app();
  app.data.favorites = tracks(&["a", "b", "c", "d", "e"]);
  liked_button(&mut app, ListCommand::Shuffle);
  assert!(app.player.shuffle);
  let mut queue: Vec<&str> = ids(&app.player.queue);
  assert_eq!(
    queue[0],
    app.player.current.as_ref().unwrap().id.as_deref().unwrap()
  );
  queue.sort_unstable();
  assert_eq!(queue, ["a", "b", "c", "d", "e"]);
}

#[test]
fn the_favorites_play_button_does_nothing_when_there_are_none() {
  let mut app = app();
  app.data.favorites.clear();
  let effects = liked_button(&mut app, ListCommand::Play);
  assert!(
    !effects
      .iter()
      .any(|effect| matches!(effect, Effect::AudioPlay))
  );
  assert!(app.player.queue.is_empty() && app.player.current.is_none());
  assert!(!app.player.shuffle);
}

#[test]
fn exporting_the_favorites_names_the_file_liked_songs() {
  let mut app = app();
  app.data.favorites = tracks(&["a", "b"]);
  let effects = liked_button(&mut app, ListCommand::Export);
  assert!(matches!(
    &effects[0],
    Effect::ExportPlaylist { name, content }
      if name == "Liked Songs.json"
        && content.contains("\"name\": \"Liked Songs\"")
        && content.contains("\"app\": \"Riff\"")
  ));
}

#[test]
fn exporting_a_playlist_prepares_its_file() {
  let mut app = app();
  let id = with_playlist(&mut app);
  assert_eq!(app.ui.playlist_id.as_deref(), Some(id.as_str()));
  let effects = playlist_button(&mut app, ListCommand::Export);
  assert!(
    matches!(&effects[0], Effect::ExportPlaylist { name, content } if name == "P.json" && content.contains("\"app\": \"Riff\""))
  );
}

#[test]
fn a_chosen_image_becomes_the_playlist_cover() {
  let mut app = app();
  let id = with_playlist(&mut app);
  assert_eq!(
    ui(&mut app, UiMessage::PlaylistPickCover),
    vec![Effect::PickPlaylistCover(id.clone())]
  );
  ui(
    &mut app,
    UiMessage::PlaylistCoverPicked(id.clone(), Some(PathBuf::from("c.png"))),
  );
  assert_eq!(
    app.data.playlist(&id).unwrap().cover.as_deref(),
    Some("c.png")
  );
}

#[test]
fn the_liked_songs_page_edits_like_a_playlist() {
  let mut app = app();
  assert_eq!(app.liked_title(), "Liked songs");
  ui(
    &mut app,
    UiMessage::FavoritesRename("Favorite picks".to_string()),
  );
  ui(
    &mut app,
    UiMessage::FavoritesDescription("Texte".to_string()),
  );
  assert_eq!(app.liked_title(), "Favorite picks");
  assert_eq!(app.data.liked_description.as_deref(), Some("Texte"));
  // Field cleared: back to the translated label.
  ui(&mut app, UiMessage::FavoritesRename(String::new()));
  assert_eq!(app.liked_title(), "Liked songs");
  assert_eq!(
    ui(&mut app, UiMessage::FavoritesPickCover),
    vec![Effect::PickFavoritesCover]
  );
  ui(
    &mut app,
    UiMessage::FavoritesCoverPicked(Some(PathBuf::from("c.png"))),
  );
  assert_eq!(app.data.liked_cover.as_deref(), Some("c.png"));
  assert_eq!(app.hero_url_on(Screen::Liked).as_deref(), Some("c.png"));
  // Picker cancelled: nothing changes.
  assert!(ui(&mut app, UiMessage::FavoritesCoverPicked(None)).is_empty());
  app.screen = Screen::Liked;
  ui(&mut app, UiMessage::CoverReset);
  assert_eq!(app.data.liked_cover, None);
  assert_eq!(app.hero_url_on(Screen::Liked), None);
}

#[test]
fn a_cover_can_be_reset_on_a_playlist_too() {
  let mut app = app();
  let id = with_playlist(&mut app);
  app.screen = Screen::PlaylistDetail;
  ui(
    &mut app,
    UiMessage::PlaylistCoverPicked(id.clone(), Some(PathBuf::from("c.png"))),
  );
  ui(&mut app, UiMessage::CoverReset);
  assert_eq!(app.data.playlist(&id).unwrap().cover, None);
}

#[test]
fn the_custom_liked_name_and_description_are_used_for_the_export() {
  let mut app = app();
  app.data.favorites = tracks(&["a"]);
  ui(
    &mut app,
    UiMessage::FavoritesRename("Favorite picks".to_string()),
  );
  ui(
    &mut app,
    UiMessage::FavoritesDescription("Texte".to_string()),
  );
  let effects = liked_button(&mut app, ListCommand::Export);
  assert!(matches!(
    &effects[0],
    Effect::ExportPlaylist { name, content }
      if name == "Favorite picks.json"
        && content.contains("\"name\": \"Favorite picks\"")
        && content.contains("\"description\": \"Texte\"")
  ));
}

#[test]
fn local_files_flow_from_the_picker_to_the_list() {
  let mut app = app();
  assert_eq!(
    ui(&mut app, UiMessage::PickFolder),
    vec![Effect::PickFolder]
  );
  let picked = vec![PathBuf::from("D:/m/a.mp3")];
  assert_eq!(
    ui(&mut app, UiMessage::LocalPicked(picked.clone(), false)),
    vec![Effect::ScanLocal(picked)]
  );
  let file = Track {
    path: Some("D:/m/a.mp3".into()),
    platform: Some("local".into()),
    id: Some("l".into()),
    ..Track::default()
  };
  let effects = ui(&mut app, UiMessage::LocalFound(vec![file]));
  assert_eq!(app.list_len(ListId::Local), 1);
  assert!(
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::Toast(text, _) if text == "Added 1 track"))
  );
  let effects = ui(
    &mut app,
    UiMessage::RowCommand(ListId::Local, 0, TrackCommand::RemoveLocal),
  );
  let removes = |effects: &[Effect]| {
    effects.iter().any(|effect| {
      matches!(
        effect,
        Effect::CoreJson {
          path: "/api/library-remove",
          ..
        }
      )
    })
  };
  assert!(!removes(&effects), "not while it can be undone");
  assert_eq!(app.list_len(ListId::Local), 0);
  assert!(removes(&app.update(Message::Escape)));
}

#[test]
fn opening_my_files_rescans_missing_metadata_once() {
  let mut app = app();
  app.data.local_files = vec![Track {
    path: Some("a".into()),
    ..Track::default()
  }];
  let effects = app.update(Message::Navigate(Screen::Library));
  assert!(effects.contains(&Effect::RescanLocal(vec!["a".to_string()])));
  app.update(Message::Navigate(Screen::Home));
  let effects = app.update(Message::Navigate(Screen::Library));
  assert!(
    !effects
      .iter()
      .any(|effect| matches!(effect, Effect::RescanLocal(_)))
  );
}

#[test]
fn local_albums_follow_the_library() {
  let mut app = app();
  let file = Track {
    path: Some("a".into()),
    album: Some("Alb".into()),
    ..Track::default()
  };
  ui(&mut app, UiMessage::LocalFound(vec![file]));
  assert_eq!(app.ui.local_albums.len(), 1);
  ui(
    &mut app,
    UiMessage::RowCommand(ListId::Local, 0, TrackCommand::RemoveLocal),
  );
  assert!(app.ui.local_albums.is_empty());
}

#[test]
fn local_albums_open_with_their_tracks_in_order() {
  let mut app = app();
  let file = |number: i64| {
    let mut track = Track {
      album: Some(" Alb ".into()),
      artist: Some("A".into()),
      id: Some(format!("t{number}")),
      ..Track::default()
    };
    track.extra.insert("trackNumber".to_string(), json!(number));
    track
  };
  app.data.local_files = vec![file(2), file(1)];
  ui(&mut app, UiMessage::OpenLocalAlbum("Alb".to_string()));
  assert_eq!(app.screen, Screen::Album);
  assert_eq!(ids(&app.ui.album.tracks), ["t1", "t2"]);
  assert_eq!(app.ui.album.album.kind.as_deref(), Some("Local Album"));
}

#[test]
fn dropped_files_are_gathered_then_scanned_together() {
  let mut app = app();
  ui(&mut app, UiMessage::FileDropped(PathBuf::from("a.mp3")));
  let effects = ui(&mut app, UiMessage::FileDropped(PathBuf::from("b.mp3")));
  let [Effect::DropTimer(generation)] = effects.as_slice() else {
    panic!("{effects:?}")
  };
  let generation = *generation;
  assert_eq!(
    ui(&mut app, UiMessage::DropFlush(generation - 1)),
    Vec::new()
  );
  let effects = ui(&mut app, UiMessage::DropFlush(generation));
  assert_eq!(app.screen, Screen::Library);
  assert!(effects.contains(&Effect::ScanDropped(vec![
    PathBuf::from("a.mp3"),
    PathBuf::from("b.mp3")
  ])));
}

#[test]
fn clearing_history_and_queue() {
  let mut app = app();
  play_first(&mut app);
  app.loudness.record("ytmusic:a", -10.0);
  let effects = ui(&mut app, UiMessage::ClearHistory);
  assert!(app.data.history.is_empty());
  assert!(app.loudness.is_empty(), "its keys name the tracks heard");
  assert!(
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::WriteLoudness(..)))
  );
  ui(&mut app, UiMessage::ClearQueue);
  assert!(app.player.queue.is_empty());
  assert!(app.player.current.is_some());
}

#[test]
fn dragging_the_sidebar_edge_resizes_and_saves_on_release_only() {
  let mut app = app();
  assert_eq!(app.data.sidebar_width, 288);
  assert!(ui(&mut app, UiMessage::SidebarDragMoved(500.0)).is_empty());
  assert_eq!(
    app.data.sidebar_width, 288,
    "no effect without a drag in progress"
  );
  assert!(ui(&mut app, UiMessage::SidebarDragStart).is_empty());
  assert!(ui(&mut app, UiMessage::SidebarDragMoved(290.0)).is_empty());
  assert_eq!(
    app.data.sidebar_width, 288,
    "the first move serves as reference"
  );
  assert!(ui(&mut app, UiMessage::SidebarDragMoved(310.0)).is_empty());
  assert_eq!(app.data.sidebar_width, 309, "20 screen px = 21.2 CSS px");
  assert!(ui(&mut app, UiMessage::SidebarDragMoved(100.0)).is_empty());
  assert_eq!(app.data.sidebar_width, 84, "under 180 px: collapsed");
  assert!(ui(&mut app, UiMessage::SidebarDragMoved(250.0)).is_empty());
  assert_eq!(
    app.data.sidebar_width, 256,
    "the reference stays the initial one"
  );
  let effects = ui(&mut app, UiMessage::SidebarDragEnd);
  assert!(matches!(effects.as_slice(), [Effect::ScheduleSave(_)]));
  assert_eq!(app.ui.sidebar_drag, None);
  assert!(
    ui(&mut app, UiMessage::SidebarDragEnd).is_empty(),
    "release without dragging"
  );
}

#[test]
fn a_double_click_on_the_sidebar_edge_folds_and_unfolds() {
  let mut app = app();
  // iced sequence: press, release, press, double click, release.
  ui(&mut app, UiMessage::SidebarDragStart);
  ui(&mut app, UiMessage::SidebarDragEnd);
  ui(&mut app, UiMessage::SidebarDragStart);
  let effects = ui(&mut app, UiMessage::SidebarToggle);
  assert!(matches!(effects.as_slice(), [Effect::ScheduleSave(_)]));
  assert_eq!(app.data.sidebar_width, 84);
  ui(&mut app, UiMessage::SidebarDragMoved(90.0));
  ui(&mut app, UiMessage::SidebarDragMoved(95.0));
  assert_eq!(app.data.sidebar_width, 84, "the double click ends the drag");
  ui(&mut app, UiMessage::SidebarDragEnd);
  ui(&mut app, UiMessage::SidebarToggle);
  assert_eq!(app.data.sidebar_width, 288);
}

#[test]
fn the_sidebar_edge_reports_its_hover() {
  let mut app = app();
  ui(&mut app, UiMessage::SidebarEdgeHover(true));
  assert!(app.ui.sidebar_edge_hovered);
  ui(&mut app, UiMessage::SidebarEdgeHover(false));
  assert!(!app.ui.sidebar_edge_hovered);
}

#[test]
fn the_sidebar_order_can_change_and_be_reset() {
  let mut app = app();
  let first = |app: &App| app.sidebar_screens()[0].1;
  assert_eq!(first(&app), Screen::Home);
  ui(
    &mut app,
    UiMessage::SidebarMove("favorites".to_string(), -1),
  );
  assert_eq!(first(&app), Screen::Liked);
  ui(
    &mut app,
    UiMessage::SidebarMove("favorites".to_string(), -1),
  );
  assert_eq!(first(&app), Screen::Liked, "already at the top");
  ui(&mut app, UiMessage::SidebarReset);
  assert_eq!(first(&app), Screen::Home);
  assert_eq!(app.sidebar_screens().len(), 5);
}

#[test]
fn every_tab_is_always_in_the_sidebar() {
  let app = app();
  let screens: Vec<Screen> = app
    .sidebar_screens()
    .into_iter()
    .map(|(_, screen)| screen)
    .collect();
  assert!(screens.contains(&Screen::Albums) && screens.contains(&Screen::Library));
}

#[test]
fn an_imported_order_keeps_known_entries_and_adds_the_missing_ones() {
  let mut app = app();
  // A saved "queue" entry is ignored: the rest keeps its order, nothing is lost.
  app.data.sidebar_order = ["history", "queue", "favorites", "inconnu"]
    .map(String::from)
    .to_vec();
  let screens: Vec<Screen> = app
    .sidebar_screens()
    .into_iter()
    .map(|(_, screen)| screen)
    .collect();
  assert_eq!(screens[..3], [Screen::History, Screen::Liked, Screen::Home]);
  assert_eq!(screens.len(), 5);
}

#[test]
fn the_sidebar_tab_changes_and_pinned_tracks_play() {
  let mut app = app();
  ui(&mut app, UiMessage::SidebarTab(SidebarTab::Albums));
  assert_eq!(app.ui.sidebar_tab, SidebarTab::Albums);
  app.data.sidebar_pinned_tracks = tracks(&["p"]);
  let pinned = app.data.sidebar_pinned_tracks[0].clone();
  ui(&mut app, UiMessage::SidebarPlayTrack(Box::new(pinned)));
  assert_eq!(current_id(&app), "p");
  assert_eq!(app.player.queue.len(), 1);
}

#[test]
fn changing_the_sidebar_tab_resets_the_feed() {
  let mut app = app();
  ui(&mut app, UiMessage::SidebarRowEntered(3));
  ui(&mut app, UiMessage::SidebarFeedScrolled(120.0));
  assert_eq!(app.ui.sidebar_hover, Some(3));
  assert_eq!(app.ui.sidebar_scroll, 120.0);
  let effects = ui(&mut app, UiMessage::SidebarTab(SidebarTab::Albums));
  assert_eq!(app.ui.sidebar_hover, None);
  assert_eq!(app.ui.sidebar_scroll, 0.0);
  assert!(
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::SidebarFeedTop))
  );
}

#[test]
fn a_sidebar_tab_click_replays_the_row_entry_only_in_the_launched_app() {
  let mut app = app();
  ui(&mut app, UiMessage::SidebarTab(SidebarTab::Albums));
  assert_eq!(app.entry_motion.sidebar, None, "banc : au repos");
  app.entry_motion.enabled = true;
  ui(&mut app, UiMessage::SidebarTab(SidebarTab::Playlists));
  let start = app.now;
  assert_eq!(app.entry_motion.sidebar, Some(start));
  assert!(app.animation_needed());
  app.now = start + Duration::from_millis(479);
  assert!(app.animation_needed());
  app.now = start + Duration::from_millis(480);
  assert!(
    !app.animation_needed(),
    "rank 12 done at 12 * 20 + 240 ms: the subscription stops"
  );
  // A click on the already active tab also replays (`renderSidebarLibraryFeed(true)`).
  ui(&mut app, UiMessage::SidebarTab(SidebarTab::Playlists));
  assert!(app.entry_motion.sidebar.is_some_and(|again| again > start));
}

#[test]
fn a_sidebar_row_stays_hovered_until_its_own_exit() {
  let mut app = app();
  ui(&mut app, UiMessage::SidebarRowEntered(1));
  ui(&mut app, UiMessage::SidebarRowEntered(2));
  // The exit of row 1 arrives after the entry into row 2: it must erase nothing.
  ui(&mut app, UiMessage::SidebarRowLeft(1));
  assert_eq!(app.ui.sidebar_hover, Some(2));
  ui(&mut app, UiMessage::SidebarRowLeft(2));
  assert_eq!(app.ui.sidebar_hover, None);
}

#[test]
fn a_sidebar_track_plays_alone_from_its_fullest_copy() {
  let mut app = app();
  let mut saved = track("f");
  saved.album = Some("Album complet".to_string());
  app.data.favorites = vec![saved];
  app
    .player
    .play_list(track("a"), tracks(&["a", "b"]), 0, "ytmusic");
  let mut light = track("f");
  light.album = None;
  ui(&mut app, UiMessage::SidebarPlayTrack(Box::new(light)));
  assert_eq!(current_id(&app), "f");
  assert_eq!(app.player.queue.len(), 1);
  assert_eq!(
    app
      .player
      .current
      .as_ref()
      .and_then(|track| track.album.as_deref()),
    Some("Album complet")
  );
}

#[test]
fn escape_goes_back_from_the_album_and_artist_pages() {
  let mut app = app();
  ui(&mut app, UiMessage::OpenArtist("Muse".to_string()));
  assert_eq!(app.screen, Screen::Artist);
  app.update(Message::Escape);
  assert_eq!(app.screen, Screen::Home);
}

#[test]
fn closing_a_menu_gives_the_focus_back() {
  let mut app = app();
  ui(&mut app, UiMessage::FocusSaved(Some(7)));
  ui(
    &mut app,
    UiMessage::RowMenu(ListId::Favorites, 0, Point::ORIGIN),
  );
  assert_eq!(
    app.update(Message::CloseMenu),
    vec![Effect::RestoreFocus(Some(7))]
  );
  assert_eq!(app.ui.saved_focus, None);
}

#[test]
fn wanted_images_cover_the_visible_rows_only() {
  let mut app = app();
  app.data.favorites = (0..1000)
    .map(|index| Track {
      thumbnail: Some(format!("u{index}")),
      ..track(&format!("i{index}"))
    })
    .collect();
  app.refresh_orders();
  app.update(Message::Navigate(Screen::Liked));
  let wanted = app.wanted_images();
  assert!(wanted.iter().any(|key| key.url == "u0"));
  assert!(!wanted.iter().any(|key| key.url == "u500"));
  assert!(wanted.len() < 40, "{}", wanted.len());
  ui(
    &mut app,
    UiMessage::ListScrolled(ListId::Favorites, crate::ui::ROW_HEIGHT * 500.0, 600.0),
  );
  assert!(app.wanted_images().iter().any(|key| key.url == "u500"));
}

#[test]
fn the_download_window_asks_for_the_cover_of_its_track() {
  let mut app = app();
  let wanted = Track {
    thumbnail: Some("cover".into()),
    ..track("other")
  };
  app.update(Message::Download(DownloadMessage::Open(Box::new(wanted))));
  let key = crate::images::ImageKey {
    url: "cover".into(),
    size: crate::images::SIZE_CARD,
  };
  assert!(app.wanted_images().contains(&key));
  app.ui.modal = None;
  assert!(!app.wanted_images().contains(&key));
}

fn saved_albums(count: usize) -> Vec<crate::user_data::SavedAlbum> {
  (0..count)
    .map(|index| crate::user_data::SavedAlbum {
      cover: Some(format!("c{index}")),
      ..crate::user_data::SavedAlbum::default()
    })
    .collect()
}

fn card_covers(app: &App) -> Vec<usize> {
  app
    .wanted_images()
    .iter()
    .filter(|key| key.size == crate::images::SIZE_CARD)
    .filter_map(|key| key.url.strip_prefix('c')?.parse().ok())
    .collect()
}

#[test]
fn the_albums_grid_asks_for_the_first_cards_before_any_scroll_event() {
  let mut app = app();
  app.data.saved_albums = saved_albums(500);
  app.update(Message::Navigate(Screen::Albums));
  let covers = card_covers(&app);
  assert_eq!(covers.len(), crate::screens::albums::INITIAL_WANTED);
  assert_eq!(covers[0], 0);
}

#[test]
fn the_albums_grid_asks_only_for_the_visible_rows_once_scrolled() {
  let mut app = app();
  app.data.saved_albums = saved_albums(500);
  app.update(Message::Navigate(Screen::Albums));
  let size = iced::Size::new(1318.0, 900.0);
  let (columns, side, _) = crate::screens::albums::layout(size, 500);
  let pitch = crate::screens::albums::row_pitch(side);
  ui(
    &mut app,
    UiMessage::SavedAlbumsScrolled {
      offset: 40.0 * pitch,
      width: size.width,
      height: size.height,
    },
  );
  let covers = card_covers(&app);
  assert!(!covers.is_empty());
  assert!(covers.contains(&(40 * columns)));
  assert!(
    covers
      .iter()
      .all(|index| *index >= 38 * columns && *index < 50 * columns)
  );
  assert!(!covers.contains(&0));
  app.update(Message::Navigate(Screen::Home));
  app.update(Message::Navigate(Screen::Albums));
  assert!(
    card_covers(&app).contains(&0),
    "reopening starts at the top"
  );
}

#[test]
fn the_sidebar_covers_stay_inside_the_budget_prefix_on_a_long_playlists_grid() {
  let mut app = app();
  app.data.playlists = (0..300)
    .map(|index| crate::user_data::Playlist {
      cover: Some(format!("p{index}")),
      ..crate::user_data::Playlist::default()
    })
    .collect();
  app.data.sidebar_pinned_tracks = vec![Track {
    thumbnail: Some("pinned".to_string()),
    ..track("pin")
  }];
  app.update(Message::Navigate(Screen::Playlists));
  let wanted = app.wanted_images();
  let position = wanted
    .iter()
    .position(|key| key.url == "pinned" && key.size == crate::images::SIZE_ROW)
    .expect("the pinned cover of the sidebar is wanted");
  let before: usize = wanted[..position]
    .iter()
    .map(|key| key.size as usize * key.size as usize * 4)
    .sum();
  assert!(before <= crate::images::BUDGET_BYTES, "{before}");
}

#[test]
fn the_albums_grid_asks_for_every_card_once_a_resize_shows_them_all() {
  let mut app = app();
  app.data.saved_albums = saved_albums(40);
  app.update(Message::Navigate(Screen::Albums));
  ui(
    &mut app,
    UiMessage::SavedAlbumsScrolled {
      offset: 0.0,
      width: 1280.0,
      height: 720.0,
    },
  );
  assert!(card_covers(&app).len() < 40);
  // The page grew until the 40 cards fit: the scrollable stays silent, the sensor reports the size.
  ui(
    &mut app,
    UiMessage::SavedAlbumsResized {
      width: 2400.0,
      height: 2000.0,
    },
  );
  assert_eq!(card_covers(&app).len(), 40);
}

#[test]
fn the_albums_grid_asks_past_the_initial_cards_when_the_page_fits_them_all() {
  let mut app = app();
  app.data.saved_albums = saved_albums(100);
  app.update(Message::Navigate(Screen::Albums));
  ui(
    &mut app,
    UiMessage::SavedAlbumsResized {
      width: 3800.0,
      height: 9000.0,
    },
  );
  assert_eq!(card_covers(&app).len(), 100);
}

fn playlists_with_covers(count: usize) -> Vec<crate::user_data::Playlist> {
  (0..count)
    .map(|index| crate::user_data::Playlist {
      id: Some(format!("id{index}")),
      cover: Some(format!("p{index}")),
      ..crate::user_data::Playlist::default()
    })
    .collect()
}

fn playlist_covers(app: &App) -> Vec<usize> {
  app
    .wanted_images()
    .iter()
    .filter(|key| key.size == crate::images::SIZE_CARD)
    .filter_map(|key| key.url.strip_prefix('p')?.parse().ok())
    .collect()
}

#[test]
fn the_playlists_page_asks_for_the_first_cards_before_any_event() {
  let mut app = app();
  app.data.playlists = playlists_with_covers(300);
  app.update(Message::Navigate(Screen::Playlists));
  let covers = playlist_covers(&app);
  assert_eq!(covers.len(), crate::screens::playlists::INITIAL_WANTED);
  assert_eq!(covers[0], 0);
}

#[test]
fn the_playlists_page_loads_the_cards_at_the_end_once_scrolled_there() {
  let mut app = app();
  app.data.playlists = playlists_with_covers(300);
  app.update(Message::Navigate(Screen::Playlists));
  ui(
    &mut app,
    UiMessage::PlaylistsResized {
      width: 1280.0,
      height: 720.0,
    },
  );
  ui(
    &mut app,
    UiMessage::PlaylistsScrolled {
      offset: 1.0e9,
      width: 1280.0,
      height: 720.0,
    },
  );
  let covers = playlist_covers(&app);
  assert!(covers.contains(&299), "{covers:?}");
  assert!(!covers.contains(&0));
  assert!(covers.len() < 80, "{}", covers.len());
  // The cache starts a few images per request: settle each batch until the end of the page is reached.
  let mut reached = false;
  for _ in 0..100 {
    let started = app.images.request(&app.wanted_images(), Instant::now());
    reached |= started.iter().any(|key| key.url == "p299");
    if started.is_empty() {
      break;
    }
    started
      .into_iter()
      .for_each(|key| app.images.failed(key, Instant::now()));
  }
  assert!(reached, "the cache never started the last card");
}

#[test]
fn the_playlists_page_asks_for_every_card_when_they_fit() {
  let mut app = app();
  app.data.playlists = playlists_with_covers(20);
  app.update(Message::Navigate(Screen::Playlists));
  ui(
    &mut app,
    UiMessage::PlaylistsResized {
      width: 1280.0,
      height: 720.0,
    },
  );
  assert_eq!(playlist_covers(&app).len(), 20);
  app.update(Message::Navigate(Screen::Home));
  app.update(Message::Navigate(Screen::Playlists));
  assert_eq!(
    playlist_covers(&app).len(),
    20,
    "reopening asks for the first cards again"
  );
}

#[test]
fn the_local_albums_strip_asks_for_the_cards_up_to_its_real_width() {
  let mut app = app();
  app.data.local_files = (0..500)
    .map(|index| Track {
      album: Some(format!("album {index}")),
      thumbnail: Some(format!("c{index}")),
      ..track(&format!("i{index}"))
    })
    .collect();
  app.update(Message::Navigate(Screen::Library));
  ui(&mut app, UiMessage::LocalAlbumsResized(5000.0));
  let (range, _, _) = crate::screens::search::strip_window(500, 0.0, 5000.0);
  let mut covers = card_covers(&app);
  covers.sort_unstable();
  assert_eq!(covers, range.collect::<Vec<_>>());
  app.update(Message::Navigate(Screen::Home));
  app.update(Message::Navigate(Screen::Library));
  assert_eq!(app.ui.local_albums_width, None);
}

#[test]
fn a_strip_scroll_that_moves_the_window_clears_the_card_hover() {
  let mut app = app();
  let pitch = crate::theme::tokens::search_results::CARD_WIDTH
    + crate::theme::tokens::search_results::ROW_GAP;
  app.ui.card_hover = Some((crate::ui::CardGrid::Local, 3));
  ui(&mut app, UiMessage::LocalAlbumsScrolled(2.0));
  assert_eq!(app.ui.card_hover, Some((crate::ui::CardGrid::Local, 3)));
  ui(&mut app, UiMessage::LocalAlbumsScrolled(100.0 * pitch));
  assert_eq!(app.ui.card_hover, None);
  app.ui.search.strips[0] = 100.0 * pitch;
  app.ui.search.card_hover = Some((SearchFilter::Albums, 3));
  ui(
    &mut app,
    UiMessage::SearchStripScrolled(SearchFilter::Albums, 0.0),
  );
  assert_eq!(app.ui.search.card_hover, None);
}

#[test]
fn the_local_albums_strip_asks_only_for_the_window_around_its_scroll() {
  let mut app = app();
  app.data.local_files = (0..500)
    .map(|index| Track {
      album: Some(format!("album {index}")),
      thumbnail: Some(format!("c{index}")),
      ..track(&format!("i{index}"))
    })
    .collect();
  app.update(Message::Navigate(Screen::Library));
  let at_start = card_covers(&app);
  assert!(
    at_start.contains(&0) && !at_start.contains(&200),
    "{at_start:?}"
  );
  assert!(at_start.len() < 40, "{}", at_start.len());
  app.ui.local_albums_scroll = 200.0
    * (crate::theme::tokens::search_results::CARD_WIDTH
      + crate::theme::tokens::search_results::ROW_GAP);
  let scrolled = card_covers(&app);
  assert!(
    scrolled.contains(&200) && !scrolled.contains(&0),
    "{scrolled:?}"
  );
  assert!(scrolled.len() < 40, "{}", scrolled.len());
}

/// The "Liked tracks" page scrolls as one block: the list scrolling is that of the page minus the header.
#[test]
fn the_favorites_page_scroll_is_relative_to_the_list() {
  let mut app = app();
  let top = crate::screens::liked::list_top();
  ui(&mut app, UiMessage::FavoritesScrolled(top - 10.0, 600.0));
  assert_eq!(app.ui.list(ListId::Favorites).offset, 0.0, "above the list");
  ui(&mut app, UiMessage::FavoritesScrolled(top + 500.0, 600.0));
  assert!((app.ui.list(ListId::Favorites).offset - 500.0).abs() < 0.01);
  assert_eq!(app.ui.list(ListId::Favorites).viewport_height, 600.0);
}

/// The album page scrolls as one block: the list scrolling is that of the page minus the top of the page, and the
/// list is virtualized at the step of album rows.
#[test]
fn the_album_page_scroll_is_relative_to_the_list() {
  let mut app = app();
  let top = crate::screens::album::list_top(false);
  ui(&mut app, UiMessage::AlbumScrolled(top - 10.0, 600.0, false));
  assert_eq!(app.ui.list(ListId::Album).offset, 0.0);
  ui(
    &mut app,
    UiMessage::AlbumScrolled(top + 500.0, 600.0, false),
  );
  let list = app.ui.list(ListId::Album);
  assert!((list.offset - 500.0).abs() < 0.01);
  assert!(
    list.row_height < crate::ui::ROW_HEIGHT,
    "{}",
    list.row_height
  );
}

/// The "History" page scrolls as one block: the list scrolling is that of the page minus the header.
#[test]
fn the_history_page_scroll_is_relative_to_the_list() {
  let mut app = app();
  let top = crate::screens::history::list_top();
  ui(&mut app, UiMessage::HistoryScrolled(top - 10.0, 600.0));
  assert_eq!(app.ui.list(ListId::History).offset, 0.0, "above the list");
  ui(&mut app, UiMessage::HistoryScrolled(top + 500.0, 600.0));
  assert!((app.ui.list(ListId::History).offset - 500.0).abs() < 0.01);
  assert_eq!(app.ui.list(ListId::History).viewport_height, 600.0);
}

/// "Clear history" empties the listening history without touching favorites.
#[test]
fn clear_history_empties_only_the_history() {
  let mut app = app();
  app.data.history = vec![track("h0")];
  let favorites = app.data.favorites.len();
  ui(&mut app, UiMessage::ClearHistory);
  assert!(app.data.history.is_empty());
  assert_eq!(app.data.favorites.len(), favorites);
}

/// `renderFavoritesView`: the search covers the title and the artist, ignoring case.
#[test]
fn the_favorites_search_matches_title_and_artist() {
  let mut app = app();
  app.data.favorites = vec![
    Track {
      title: Some("Hyrule".into()),
      artist: Some("LuvResval".into()),
      ..track("a")
    },
    Track {
      title: Some("Céleste".into()),
      artist: Some("Autre".into()),
      ..track("b")
    },
  ];
  ui(&mut app, UiMessage::FavoritesQuery("LUV".into()));
  assert_eq!(app.list_len(ListId::Favorites), 1);
  ui(&mut app, UiMessage::FavoritesQuery("célest".into()));
  assert_eq!(app.list_len(ListId::Favorites), 1);
  ui(&mut app, UiMessage::FavoritesQuery("zzz".into()));
  assert_eq!(app.list_len(ListId::Favorites), 0);
  ui(&mut app, UiMessage::FavoritesQuery(String::new()));
  assert_eq!(app.list_len(ListId::Favorites), 2);
}

/// The playlist detail page scrolls as one block: the list scrolling is that of the page minus the header.
#[test]
fn the_playlist_page_scroll_is_relative_to_the_list() {
  let mut app = app();
  let top = crate::screens::playlist_detail::list_top();
  ui(&mut app, UiMessage::PlaylistScrolled(top - 10.0, 600.0));
  assert_eq!(app.ui.list(ListId::Playlist).offset, 0.0);
  ui(&mut app, UiMessage::PlaylistScrolled(top + 500.0, 600.0));
  assert!((app.ui.list(ListId::Playlist).offset - 500.0).abs() < 0.01);
}

/// The sort menu opens; choosing a sort closes it, opening a playlist closes it too.
#[test]
fn the_playlist_sort_menu_closes_on_choice_and_on_open() {
  let mut app = app();
  ui(&mut app, UiMessage::PlaylistSortOpen(true));
  assert!(app.ui.playlist_sort_open);
  ui(&mut app, UiMessage::SetPlaylistSort(SortMode::AddedDesc));
  assert!(!app.ui.playlist_sort_open);
  assert_eq!(app.data.playlist_sort, SortMode::AddedDesc);
  let id = "pl-test".to_string();
  app.data.playlists.push(crate::user_data::Playlist {
    id: Some(id.clone()),
    ..Default::default()
  });
  ui(&mut app, UiMessage::PlaylistSortOpen(true));
  ui(&mut app, UiMessage::OpenPlaylist(id));
  assert!(!app.ui.playlist_sort_open);
}

fn sleep_at_end(app: &mut App) {
  app.update(Message::AudioPrefs(AudioMessage::Sleep(
    SleepChoice::EndOfTrack,
  )));
}

#[test]
fn the_end_of_track_timer_pauses_instead_of_playing_the_next_track() {
  let mut app = app();
  play_first(&mut app);
  loaded(&mut app);
  sleep_at_end(&mut app);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(199)));
  let effects = audio(&mut app, AudioEvent::Ended);
  assert_eq!(current_id(&app), "a");
  assert!(resolved(&effects).is_none());
  assert!(effects.contains(&Effect::AudioPause));
  assert!(!app.playback.is_playing);
  assert_eq!(app.ui.audio.sleep, SleepTimer::Off);
}

#[test]
fn the_end_of_track_timer_also_pauses_in_repeat_mode() {
  let mut app = app();
  play_first(&mut app);
  loaded(&mut app);
  player(&mut app, PlayerMessage::ToggleRepeat);
  sleep_at_end(&mut app);
  let effects = audio(&mut app, AudioEvent::Ended);
  assert!(resolved(&effects).is_none());
  assert!(effects.contains(&Effect::AudioPause));
  assert_eq!(app.ui.audio.sleep, SleepTimer::Off);
}

#[test]
fn the_end_of_track_timer_pauses_at_the_end_of_a_trim() {
  for repeat in [false, true] {
    let mut app = app();
    play_first(&mut app);
    loaded(&mut app);
    if repeat {
      player(&mut app, PlayerMessage::ToggleRepeat);
    }
    let id = app
      .player
      .current
      .as_ref()
      .unwrap()
      .canonical_id(&app.data.platform);
    app
      .data
      .track_trims
      .insert(id, json!({ "start": 5.0, "end": 100.0 }));
    sleep_at_end(&mut app);
    let effects = audio(&mut app, AudioEvent::Position(Duration::from_secs(100)));
    assert!(effects.contains(&Effect::AudioPause), "repeat={repeat}");
    assert!(resolved(&effects).is_none());
    assert!(
      !effects
        .iter()
        .any(|effect| matches!(effect, Effect::AudioSeek(_)))
    );
    assert_eq!(current_id(&app), "a");
    assert_eq!(app.ui.audio.sleep, SleepTimer::Off);
  }
}

fn trim_current(app: &mut App, start: f64, end: f64) {
  let id = app
    .player
    .current
    .as_ref()
    .unwrap()
    .canonical_id(&app.data.platform);
  app
    .data
    .track_trims
    .insert(id, json!({ "start": start, "end": end }));
}

#[test]
fn the_end_of_a_trim_loops_back_to_its_start_in_repeat_mode() {
  let mut app = app();
  play_first(&mut app);
  loaded(&mut app);
  player(&mut app, PlayerMessage::ToggleRepeat);
  trim_current(&mut app, 5.0, 100.0);
  let before = audio(&mut app, AudioEvent::Position(Duration::from_secs(99)));
  assert!(!before.contains(&Effect::AudioSeek(Duration::from_secs(5))));
  let effects = audio(&mut app, AudioEvent::Position(Duration::from_secs(100)));
  assert_eq!(
    effects,
    vec![
      Effect::AudioSeek(Duration::from_secs(5)),
      Effect::SaveResumePosition(ResumePosition {
        open: app.open_listen(),
        ..ResumePosition::new("ytmusic:a".into(), Duration::from_secs(5))
      }),
    ]
  );
  assert_eq!(current_id(&app), "a");
}

#[test]
fn the_end_of_a_trim_plays_the_next_track_without_repeat() {
  let mut app = app();
  play_first(&mut app);
  loaded(&mut app);
  trim_current(&mut app, 5.0, 100.0);
  let before = audio(&mut app, AudioEvent::Position(Duration::from_secs(99)));
  assert!(resolved(&before).is_none());
  assert_eq!(current_id(&app), "a");
  let effects = audio(&mut app, AudioEvent::Position(Duration::from_secs(100)));
  assert_eq!(current_id(&app), "b");
  assert!(resolved(&effects).is_some());
  assert!(
    !effects
      .iter()
      .any(|effect| matches!(effect, Effect::AudioSeek(_)))
  );
}

#[test]
fn the_end_of_track_timer_blocks_the_crossfade_until_it_is_turned_off() {
  let mut app = app();
  app.player.crossfade = 6;
  play_first(&mut app);
  loaded(&mut app);
  sleep_at_end(&mut app);
  let effects = audio(&mut app, AudioEvent::Position(Duration::from_secs(194)));
  assert_eq!(current_id(&app), "a");
  assert!(resolved(&effects).is_none());
  app.update(Message::AudioPrefs(AudioMessage::Sleep(SleepChoice::Off)));
  let effects = audio(&mut app, AudioEvent::Position(Duration::from_secs(195)));
  assert_eq!(
    current_id(&app),
    "b",
    "the fade stays possible once the timer is cut"
  );
  assert_eq!(resolved(&effects).unwrap().1, Some(6));
}

#[test]
fn the_art_command_opens_the_art_window_for_its_track() {
  let mut app = app();
  let effects = ui(
    &mut app,
    UiMessage::RowCommand(ListId::Favorites, 1, TrackCommand::Art),
  );
  assert_eq!(effects, [Effect::FocusOverlay]);
  assert_eq!(app.ui.modal, Some(Modal::TrackArt(Box::new(track("b")))));
}

fn numbered(count: usize) -> Vec<Track> {
  (0..count)
    .map(|index| track(&format!("t{index}")))
    .collect()
}

fn with_queue(count: usize, playing: usize) -> App {
  let mut app = app_with(UserData {
    favorites: numbered(count),
    autoplay: false,
    ..UserData::default()
  });
  ui(
    &mut app,
    UiMessage::RowActivated(ListId::Favorites, playing),
  );
  app
}

/// A track playing in a window `width` wide.
fn playing_in(width: f32) -> App {
  let mut app = with_queue(10, 0);
  app.update(Message::WindowResized(iced::Size::new(width, 720.0)));
  app
}

fn side(app: &mut App, view: SidePanel) -> Vec<Effect> {
  ui(app, UiMessage::Side(view))
}

fn saves_settings(effects: &[Effect]) -> bool {
  effects
    .iter()
    .any(|effect| matches!(effect, Effect::SaveSettings(_)))
}

#[test]
fn each_side_button_opens_its_view_and_closes_it_when_shown() {
  // Column at 1280, over the page at 1100.
  for width in [1280.0, 1100.0] {
    let mut app = playing_in(width);
    if app.side_shown() == SidePanel::Lyrics {
      side(&mut app, SidePanel::Lyrics);
    }
    assert_eq!(app.side_shown(), SidePanel::Closed, "{width}");
    for (button, shown) in [
      (SidePanel::Next, SidePanel::Next),
      (SidePanel::Next, SidePanel::Closed),
      (SidePanel::Lyrics, SidePanel::Lyrics),
      (SidePanel::Lyrics, SidePanel::Closed),
      (SidePanel::Next, SidePanel::Next),
      (SidePanel::Lyrics, SidePanel::Lyrics),
      (SidePanel::Next, SidePanel::Next),
      (SidePanel::Closed, SidePanel::Closed),
    ] {
      side(&mut app, button);
      assert_eq!(app.side_shown(), shown, "{width}: {button:?}");
      assert_eq!(app.panel_shown(), shown != SidePanel::Closed);
      assert_eq!(app.panel_visible(), shown == SidePanel::Lyrics);
    }
  }
}

#[test]
fn only_the_docked_column_writes_the_kept_view() {
  let mut app = playing_in(1280.0);
  assert!(saves_settings(&side(&mut app, SidePanel::Next)));
  assert_eq!(app.settings.side_panel, SidePanel::Next);
  app.update(Message::WindowResized(iced::Size::new(1100.0, 720.0)));
  assert!(!saves_settings(&side(&mut app, SidePanel::Lyrics)));
  assert_eq!(app.settings.side_panel, SidePanel::Next);
  app.update(Message::Escape);
  assert_eq!(app.side_shown(), SidePanel::Closed);
  app.update(Message::WindowResized(iced::Size::new(1280.0, 720.0)));
  assert_eq!(app.side_shown(), SidePanel::Next, "the column is as it was");
}

#[test]
fn without_a_track_there_is_no_column_and_the_buttons_do_nothing() {
  for width in [1280.0, 1100.0] {
    let mut app = app();
    app.update(Message::WindowResized(iced::Size::new(width, 720.0)));
    for view in [SidePanel::Next, SidePanel::Lyrics] {
      assert!(side(&mut app, view).is_empty());
      assert_eq!(app.side_shown(), SidePanel::Closed);
      assert!(!app.panel_shown());
    }
    assert_eq!(app.settings.side_panel, SidePanel::Lyrics);
  }
}

#[test]
fn the_column_closes_with_the_music_and_the_same_view_comes_back() {
  for width in [1280.0, 1100.0] {
    let mut app = playing_in(width);
    if app.side_shown() != SidePanel::Next {
      side(&mut app, SidePanel::Next);
    }
    let current = app.player.current.take();
    assert_eq!(app.side_shown(), SidePanel::Closed);
    assert!(!app.panel_shown());
    app.player.current = current;
    assert_eq!(app.side_shown(), SidePanel::Next, "{width}");
  }
}

#[test]
fn the_column_view_is_read_back_at_the_next_launch() {
  for (view, key) in [
    (SidePanel::Closed, "closed"),
    (SidePanel::Next, "next"),
    (SidePanel::Lyrics, "lyrics"),
  ] {
    let settings = NativeSettings {
      side_panel: view,
      ..NativeSettings::default()
    };
    let json = serde_json::to_value(&settings).unwrap();
    assert_eq!(json["sidePanel"], key);
    let back: NativeSettings = serde_json::from_value(json).unwrap();
    let mut app = App::new(PersistedWindowState::default(), back, I18n::default());
    app.player.current = Some(track("a"));
    assert_eq!(app.side_shown(), view);
  }
  // A file from before this setting.
  let old: NativeSettings = serde_json::from_str("{}").unwrap();
  assert_eq!(old.side_panel, SidePanel::Lyrics);
}

#[test]
fn the_expanded_player_buttons_close_it_and_open_their_view() {
  let mut app = playing_in(1280.0);
  for view in [
    SidePanel::Next,
    SidePanel::Next,
    SidePanel::Lyrics,
    SidePanel::Lyrics,
  ] {
    ui(&mut app, UiMessage::ExpandPlayer);
    assert!(app.ui.expanded.open);
    ui(&mut app, UiMessage::ExpandedSide(view));
    assert!(!app.ui.expanded.open);
    assert_eq!(app.side_shown(), view, "never closes");
  }
  // The letter L says the same over the pane, where the column cannot be seen.
  ui(&mut app, UiMessage::ExpandPlayer);
  ui(&mut app, UiMessage::Side(SidePanel::Lyrics));
  assert!(!app.ui.expanded.open);
  assert_eq!(app.side_shown(), SidePanel::Lyrics);
}

fn audio_msg(app: &mut App, message: AudioMessage) -> Vec<Effect> {
  app.update(Message::AudioPrefs(message))
}

#[test]
fn the_audio_card_unveils_then_stops_the_frames() {
  let mut app = app();
  app.visuals.warmup_frames = 0;
  app.overlay_motion = crate::motion::OverlayMotion::launched();
  assert!(!app.animation_needed());
  audio_msg(&mut app, AudioMessage::Open);
  let t0 = app.now;
  assert!(app.animation_needed(), "ouverture en cours");
  assert!(app.ui.audio.motion.card_pose(t0).is_some());
  app.now = t0 + Duration::from_millis(319);
  assert!(app.animation_needed());
  app.now = t0 + Duration::from_millis(320);
  assert!(app.ui.audio.motion.card_pose(app.now).is_none());
  assert!(!app.animation_needed(), "set: the subscription stops");
}

#[test]
fn the_audio_card_stays_drawn_for_200_ms_after_closing() {
  let mut app = app();
  app.visuals.warmup_frames = 0;
  app.overlay_motion = crate::motion::OverlayMotion::launched();
  audio_msg(&mut app, AudioMessage::Open);
  app.now += Duration::from_secs(1);
  assert!(crate::screens::audio_window::closing(&app).is_none());
  ui(&mut app, UiMessage::ModalClose);
  assert!(app.ui.modal.is_none());
  let t0 = app.now;
  assert!(app.animation_needed());
  assert!(
    crate::screens::audio_window::closing(&app).is_some(),
    "visible until the end of the collapse"
  );
  app.now = t0 + Duration::from_millis(199);
  assert!(crate::screens::audio_window::closing(&app).is_some());
  app.now = t0 + Duration::from_millis(200);
  assert!(crate::screens::audio_window::closing(&app).is_none());
  assert!(!app.animation_needed());
}

#[test]
fn the_audio_card_has_no_motion_outside_the_launched_app() {
  let mut app = app();
  app.visuals.warmup_frames = 0;
  audio_msg(&mut app, AudioMessage::Open);
  ui(&mut app, UiMessage::ModalClose);
  assert!(crate::screens::audio_window::closing(&app).is_none());
  assert!(!app.animation_needed());
}

#[test]
fn only_a_new_audio_tab_replays_the_panel_animation() {
  use crate::audio_prefs::AudioTab;
  let mut app = app();
  app.visuals.warmup_frames = 0;
  app.overlay_motion = crate::motion::OverlayMotion::launched();
  app.ui.modal = Some(crate::ui::Modal::Audio);
  app.ui.audio.tab = AudioTab::Tempo;
  audio_msg(&mut app, AudioMessage::Tab(AudioTab::Tempo));
  assert!(!app.animation_needed(), "same tab: no class changes");
  audio_msg(&mut app, AudioMessage::Tab(AudioTab::Effects));
  assert!(app.animation_needed());
  assert!(app.ui.audio.motion.panel_pose(app.now).is_some());
  app.now += Duration::from_millis(220);
  assert!(!app.animation_needed());
}

#[test]
fn the_sleep_dot_starts_with_the_timer_and_keeps_the_frames_while_shown() {
  use crate::audio_prefs::AudioTab;
  let mut app = app();
  app.visuals.warmup_frames = 0;
  app.overlay_motion = crate::motion::OverlayMotion::launched();
  app.ui.modal = Some(crate::ui::Modal::Audio);
  app.ui.audio.tab = AudioTab::Sleep;
  assert!(!app.animation_needed());
  audio_msg(&mut app, AudioMessage::Sleep(SleepChoice::Minutes(15)));
  let started = app.now;
  app.now = started + Duration::from_secs(30);
  assert!(app.animation_needed(), "the dot pulses while it is shown");
  // Another timer choice does not restart `sleepDot` (the `.active` class stays set).
  audio_msg(&mut app, AudioMessage::Sleep(SleepChoice::Minutes(30)));
  assert_eq!(app.ui.audio.motion.dot_pose(app.now), {
    let mut again = app.ui.audio.motion;
    again.start_dot(started);
    again.dot_pose(app.now)
  });
  app.ui.audio.tab = AudioTab::Tempo;
  assert!(!app.animation_needed(), "tab hidden: no more dot");
  audio_msg(&mut app, AudioMessage::Sleep(SleepChoice::Off));
  assert!(!app.animation_needed());
}

#[test]
fn a_new_app_has_no_splash_and_needs_no_frames_for_it() {
  let mut app = app();
  assert!(app.splash.is_none());
  app.visuals.warmup_frames = 0;
  assert!(!app.animation_needed());
}

#[test]
fn the_splash_starts_at_the_first_frame_and_is_removed_after_1340_ms() {
  let mut app = app();
  app.visuals.warmup_frames = 0;
  app.splash = Some(crate::splash::Splash::default());
  assert!(app.animation_needed() && app.main_ticker());
  let t0 = std::time::Instant::now();
  app.splash_frame(t0);
  assert_eq!(app.splash.map(|splash| splash.start), Some(Some(t0)));
  app.splash_frame(t0 + Duration::from_millis(900));
  assert_eq!(app.splash.map(|splash| splash.start), Some(Some(t0)));
  app.splash_frame(t0 + Duration::from_millis(1339));
  assert!(app.splash.is_some());
  app.splash_frame(t0 + Duration::from_millis(1340));
  assert!(app.splash.is_none());
  assert!(!app.animation_needed() && !app.main_ticker());
}

#[test]
fn the_wave_asks_for_frames_while_playing_and_the_button_transition_ends_at_rest() {
  let mut app = app();
  app.visuals.warmup_frames = 0;
  app.player.current = Some(track("a"));
  app.playback.is_playing = true;
  // The first observed state is not animated; the wave advances with the clock during playback.
  app.update(Message::NoOp);
  assert!(!app.playbar_motion.button.animating(app.now));
  assert!(app.animation_needed());
  // Pause: the button transforms for 400 ms, the wave stops, then no frame is requested anymore.
  app.playback.is_playing = false;
  app.update(Message::NoOp);
  let click = app.now;
  assert!(
    app
      .playbar_motion
      .button
      .animating(click + Duration::from_millis(399))
  );
  assert!(app.animation_needed());
  app.now = click + Duration::from_millis(401);
  assert!(!app.playbar_motion.button.animating(app.now));
  assert!(!app.animation_needed());
  // Two pauses in a row restart nothing; resume restarts the button and the wave.
  app.update(Message::NoOp);
  assert!(!app.animation_needed());
  app.playback.is_playing = true;
  app.update(Message::NoOp);
  assert!(app.animation_needed());
}

#[test]
fn the_wave_phase_freezes_in_pause_and_resumes_from_the_same_phase() {
  let mut app = app();
  app.player.current = Some(track("a"));
  app.playback.is_playing = true;
  app.update(Message::NoOp);
  let start = std::time::Instant::now();
  app.now = start + Duration::from_millis(1000);
  let playing = app.wave_phase();
  assert!(playing > 0.0 && playing < std::f32::consts::TAU);
  app.playback.is_playing = false;
  app.update(Message::NoOp);
  let frozen = app.wave_phase();
  app.now += Duration::from_secs(30);
  assert_eq!(app.wave_phase(), frozen);
}

#[test]
fn next_up_is_the_whole_rest_of_the_queue() {
  let app = with_queue(80, 10);
  let upcoming = app.player.up_next();
  assert_eq!(upcoming.len(), 69);
  assert_eq!(upcoming[0].id.as_deref(), Some("t11"));
  assert!(with_queue(3, 2).player.up_next().is_empty());
}

#[test]
fn a_click_on_an_upcoming_title_plays_that_index_of_the_queue() {
  let mut app = with_queue(10, 2);
  ui(&mut app, UiMessage::RowPressed(ListId::Queue, 6));
  let effects = ui(&mut app, UiMessage::RowReleased);
  assert_eq!(current_id(&app), "t6");
  assert_eq!(app.player.index, Some(6));
  assert_eq!(app.player.queue.len(), 10, "the queue stays the same");
  assert!(resolved(&effects).is_some());
}

#[test]
fn a_row_outside_the_queue_does_nothing() {
  let mut app = app();
  assert!(ui(&mut app, UiMessage::RowActivated(ListId::Queue, 9)).is_empty());
  assert!(app.player.current.is_none());
}

#[test]
fn dragging_the_third_upcoming_title_onto_the_first_moves_it_there() {
  let mut app = with_queue(6, 0);
  drag(&mut app, ListId::Queue, 3, 1);
  assert_eq!(next_up(&app), ["t3", "t1", "t2", "t4", "t5"]);
  assert_eq!(current_id(&app), "t0");
}

#[test]
fn removing_an_upcoming_title_keeps_the_current_one() {
  let mut app = with_queue(5, 0);
  let remove = TrackCommand::RemoveFromQueue(2);
  ui(&mut app, UiMessage::RowCommand(ListId::Queue, 2, remove));
  assert_eq!(next_up(&app), ["t1", "t3", "t4"]);
  assert_eq!(current_id(&app), "t0");
}

#[test]
fn clear_empties_next_up_and_keeps_the_column() {
  let mut app = with_queue(5, 1);
  side(&mut app, SidePanel::Next);
  ui(&mut app, UiMessage::ClearQueue);
  assert!(app.player.up_next().is_empty());
  assert_eq!(current_id(&app), "t1");
  assert_eq!(app.side_shown(), SidePanel::Next);
}

/// "Next up" scrolled down in the column.
fn scrolled_next_up() -> App {
  let mut app = with_queue(50, 0);
  side(&mut app, SidePanel::Next);
  ui(
    &mut app,
    UiMessage::ListScrolled(ListId::Queue, 500.0, 300.0),
  );
  app
}

#[test]
fn a_new_track_sends_next_up_back_to_its_top() {
  let mut app = scrolled_next_up();
  let effects = player(&mut app, PlayerMessage::Next);
  assert!(effects.contains(&Effect::NextUpTop));
  assert_eq!(app.ui.list(ListId::Queue).offset, 0.0);
  // Not shown: nothing to scroll.
  side(&mut app, SidePanel::Lyrics);
  assert!(!player(&mut app, PlayerMessage::Next).contains(&Effect::NextUpTop));
}

#[test]
fn a_drag_keeps_the_place_of_next_up_and_drops_a_row_that_started_playing() {
  let mut app = scrolled_next_up();
  ui(&mut app, UiMessage::RowPressed(ListId::Queue, 3));
  let effects = player(&mut app, PlayerMessage::Next);
  assert!(!effects.contains(&Effect::NextUpTop));
  assert_eq!(app.ui.list(ListId::Queue).offset, 500.0);
  assert!(app.ui.press.is_some());
  ui(&mut app, UiMessage::RowPressed(ListId::Queue, 2));
  player(&mut app, PlayerMessage::Next);
  assert!(app.ui.press.is_none(), "the pressed row is the one playing");
  let before = next_up(&app);
  ui(&mut app, UiMessage::RowEntered(ListId::Queue, 4));
  ui(&mut app, UiMessage::RowReleased);
  assert_eq!(next_up(&app), before);
  assert_eq!(current_id(&app), "t2");
}

// Home Spotify import box

#[test]
fn the_import_card_shows_without_a_playlist_when_not_dismissed() {
  let app = app();
  assert!(app.spotify_promo_visible());
  assert!(crate::screens::home::spotify_promo(&app).is_some());
}

#[test]
fn the_import_card_is_hidden_once_dismissed() {
  let mut app = app();
  app.settings.spotify_promo_dismissed = true;
  assert!(!app.spotify_promo_visible());
  assert!(crate::screens::home::spotify_promo(&app).is_none());
}

#[test]
fn the_import_card_is_hidden_when_a_playlist_exists() {
  let mut app = app();
  app.data.create_playlist("P", Vec::new(), 1, 1).unwrap();
  assert!(!app.spotify_promo_visible());
  assert!(crate::screens::home::spotify_promo(&app).is_none());
}

#[test]
fn closing_the_import_card_is_saved() {
  let mut app = app();
  let effects = ui(&mut app, UiMessage::SpotifyPromoClose);
  assert!(app.settings.spotify_promo_dismissed);
  assert!(!app.spotify_promo_visible());
  assert!(effects.iter().any(
    |effect| matches!(effect, Effect::SaveSettings(settings) if settings.spotify_promo_dismissed)
  ));
  assert_eq!(app.screen, Screen::Home);
}

#[test]
fn the_import_button_opens_the_integrations_settings_and_dismisses_the_card() {
  let mut app = app();
  let effects = ui(&mut app, UiMessage::SpotifyPromoOpen);
  assert_eq!(app.screen, Screen::Settings);
  assert_eq!(app.settings.settings_cat, "integrations");
  assert!(app.settings.spotify_promo_dismissed);
  assert!(effects.iter().any(
    |effect| matches!(effect, Effect::SaveSettings(settings) if settings.spotify_promo_dismissed)
  ));
  assert!(effects.iter().any(|effect| matches!(
    effect,
    Effect::CoreJson {
      path: "/api/spotify-status",
      ..
    }
  )));
}

#[test]
fn the_results_page_scrolls_the_list_from_its_own_top() {
  let mut app = app();
  searching(&mut app, "daft");
  let token = app.ui.search.token;
  ui(&mut app, UiMessage::SetSearchFilter(SearchFilter::Songs));
  let many: Vec<String> = (0..60).map(|n| format!("t{n}")).collect();
  let ids: Vec<&str> = many.iter().map(String::as_str).collect();
  let songs = ReplyTag::Search {
    token,
    filter: SearchFilter::Songs,
  };
  ui(&mut app, UiMessage::Reply(songs, Ok(results(&ids))));
  let top = crate::screens::search::list_top(&app);
  ui(&mut app, UiMessage::SearchScrolled(top - 10.0, 600.0));
  assert_eq!(app.ui.list(ListId::Search).offset, 0.0, "above the list");
  ui(&mut app, UiMessage::SearchScrolled(top + 500.0, 600.0));
  assert_eq!(app.ui.list(ListId::Search).offset, 500.0);
  assert_eq!(app.ui.list(ListId::Search).viewport_height, 600.0);
}

#[test]
fn a_row_is_hovered_until_the_pointer_leaves_it() {
  let mut app = app();
  ui(&mut app, UiMessage::RowEntered(ListId::Favorites, 1));
  assert_eq!(app.ui.row_hover, Some((ListId::Favorites, 1)));
  ui(&mut app, UiMessage::RowEntered(ListId::Favorites, 2));
  ui(&mut app, UiMessage::RowLeft(ListId::Favorites, 1));
  assert_eq!(
    app.ui.row_hover,
    Some((ListId::Favorites, 2)),
    "the exit of an already left row does not remove the next one"
  );
  ui(&mut app, UiMessage::RowLeft(ListId::Favorites, 2));
  assert_eq!(app.ui.row_hover, None);
}

#[test]
fn row_hover_fades_the_background_over_140_ms_in_both_directions_then_the_timer_stops() {
  let mut app = app();
  let key = (ListId::Favorites, 1);
  assert!(!app.animation_needed());
  ui(&mut app, UiMessage::RowEntered(key.0, key.1));
  let start = app.now;
  let at = |ms| start + Duration::from_millis(ms);
  assert!(app.animation_needed());
  assert_eq!(app.ui.row_fade.value(key, start, 0.0), 0.0);
  // `ease`: at half duration the background is already past half (cubic-bezier(0.25, 0.1, 0.25, 1) equals 0.8024 at 0.5).
  let half = app.ui.row_fade.value(key, at(70), 0.0);
  assert!((half - 0.8024).abs() < 0.01, "{half}");
  assert_eq!(app.ui.row_fade.value(key, at(140), 0.0), 1.0);
  app.now = at(141);
  assert!(!app.animation_needed(), "set: the subscription stops");
  // Exit: restarts from the current value, same duration.
  ui(&mut app, UiMessage::RowLeft(key.0, key.1));
  let leave = app.now;
  assert!(app.animation_needed());
  assert!(
    app
      .ui
      .row_fade
      .value(key, leave + Duration::from_millis(70), 1.0)
      < 0.3
  );
  assert_eq!(
    app
      .ui
      .row_fade
      .value(key, leave + Duration::from_millis(140), 1.0),
    0.0
  );
  app.now = leave + Duration::from_millis(141);
  assert!(!app.animation_needed());
}

#[test]
fn the_current_row_bars_run_while_playing_and_stop_the_frames_when_paused() {
  let mut app = app();
  app.bars_motion.enabled = true;
  app.update(Message::Navigate(Screen::Liked));
  app.player.current = Some(track("a"));
  app.playback.is_playing = true;
  app.update(Message::NoOp);
  let start = app.now;
  assert!(app.bars_animating(), "row `a` shown while playing");
  assert!(app.animation_needed());
  // `b3` has no delay: 20 % at the start, the other bars wait at 100 %.
  let heights = app.bar_heights();
  assert!(
    (heights[2] - 0.2).abs() < 0.01 && [heights[0], heights[1], heights[3]] == [1.0; 3],
    "{heights:?}"
  );
  app.playback.is_playing = false;
  app.update(Message::NoOp);
  assert!(!app.bars_animating());
  assert_eq!(
    app.bar_heights(),
    [crate::theme::tokens::track_row::BAR_REST; 4]
  );
  // The play/pause button finishes its transition: no more frames requested by the bars.
  app.now += Duration::from_secs(1);
  assert!(!app.animation_needed(), "pause: no more frame requested");
  assert!(app.now >= start);
  // The track is no longer in the displayed list: no image for invisible bars.
  app.playback.is_playing = true;
  app.player.current = Some(track("zz"));
  app.update(Message::NoOp);
  assert!(!app.bars_animating());
  app.update(Message::Navigate(Screen::Home));
  app.player.current = Some(track("a"));
  app.update(Message::NoOp);
  assert!(!app.bars_animating(), "the home has no track row");
}

#[test]
fn the_bars_do_not_date_anything_outside_the_launched_application() {
  let mut app = app();
  app.update(Message::Navigate(Screen::Liked));
  app.player.current = Some(track("a"));
  app.playback.is_playing = true;
  app.update(Message::NoOp);
  assert_eq!(app.bars_motion, crate::motion::BarsMotion::default());
}

#[test]
fn recreated_rows_restart_the_bars_from_zero() {
  let mut app = app();
  app.entry_motion.enabled = true;
  app.bars_motion.enabled = true;
  app.player.current = Some(track("a"));
  app.playback.is_playing = true;
  app.update(Message::Navigate(Screen::Liked));
  app.now += Duration::from_millis(900);
  assert!(app.bars_motion.elapsed_ms(app.now) > 800.0);
  app.update(Message::Navigate(Screen::History));
  assert!(app.bars_motion.elapsed_ms(app.now) < 1.0, "list recreated");
}

#[test]
fn an_album_card_is_lifted_while_hovered_and_the_row_scroll_is_kept() {
  let mut app = app();
  let albums = SearchFilter::Albums;
  ui(&mut app, UiMessage::SearchCardHover(albums, 3, true));
  ui(&mut app, UiMessage::SearchCardHover(albums, 4, true));
  ui(&mut app, UiMessage::SearchCardHover(albums, 3, false));
  assert_eq!(app.ui.search.card_hover, Some((albums, 4)));
  ui(&mut app, UiMessage::SearchStripScrolled(albums, 120.0));
  assert_eq!(app.ui.search.strips, [120.0, 0.0, 0.0]);
  searching(&mut app, "autre");
  assert_eq!(
    app.ui.search.strips, [0.0; 3],
    "new search, row at the start"
  );
  assert_eq!(app.ui.search.card_hover, None);
}

#[test]
fn the_error_report_has_the_query_the_platform_and_the_diagnostics() {
  let mut app = app();
  searching(&mut app, "daft punk");
  app.ui.search.page_mut(SearchFilter::All).error = Some("panne".to_string());
  let effects = ui(&mut app, UiMessage::CopySearchError);
  let Some(Effect::CopyText(report)) = effects.first() else {
    panic!("rapport attendu : {effects:?}");
  };
  assert!(report.starts_with("Search Error: panne\nQuery: daft punk\nPlatform: ytmusic\n\n"));
  assert!(
    matches!(effects.get(1), Some(Effect::Toast(text, _)) if text == "Copied error & diagnostics to clipboard")
  );
}

#[test]
fn a_successful_search_puts_the_first_cover_in_the_search_field() {
  let mut app = app();
  searching(&mut app, "daft");
  let token = app.ui.search.token;
  assert_eq!(app.ui.search.icon_cover, None);
  let mut first = tracks(&["a"]);
  first[0].thumbnail = Some("https://c.invalid/a.jpg".to_string());
  let mut found = results(&["a"]);
  found["items"][0]["thumbnail"] = json!(first[0].thumbnail);
  ui(&mut app, UiMessage::Reply(search_tag(token), Ok(found)));
  assert_eq!(
    app.ui.search.icon_cover.as_deref(),
    Some("https://c.invalid/a.jpg")
  );
  searching(&mut app, "encore");
  assert_eq!(
    app.ui.search.icon_cover.as_deref(),
    Some("https://c.invalid/a.jpg"),
    "the thumbnail stays during the next search"
  );
  let token = app.ui.search.token;
  ui(
    &mut app,
    UiMessage::Reply(search_tag(token), Ok(results(&[]))),
  );
  assert_eq!(
    app.ui.search.icon_cover, None,
    "no result: back to the magnifier"
  );
}

fn playing_app() -> App {
  let mut app = app();
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 0));
  assert_eq!(current_id(&app), "a");
  app
}

#[test]
fn disliking_the_current_track_blocks_it_and_skips_to_the_next() {
  let mut app = playing_app();
  let effects = ui(
    &mut app,
    UiMessage::CurrentCommand(TrackCommand::BlockTrack),
  );
  assert!(app.data.is_track_blocked(&track("a")));
  assert_eq!(current_id(&app), "b");
  assert!(resolved(&effects).is_some());
  let toasts = effects
    .iter()
    .filter(|effect| matches!(effect, Effect::Toast(..)))
    .count();
  assert_eq!(toasts, 1);
}

#[test]
fn blocking_from_the_context_menu_of_the_current_track_skips_too() {
  let mut app = playing_app();
  ui(
    &mut app,
    UiMessage::Track(Box::new(track("a")), TrackCommand::BlockTrack),
  );
  assert_eq!(current_id(&app), "b");
}

#[test]
fn unblocking_or_blocking_another_track_does_not_skip() {
  let mut app = playing_app();
  ui(
    &mut app,
    UiMessage::Track(Box::new(track("c")), TrackCommand::BlockTrack),
  );
  assert_eq!(current_id(&app), "a", "autre titre");
  ui(
    &mut app,
    UiMessage::Track(Box::new(track("c")), TrackCommand::BlockTrack),
  );
  assert!(!app.data.is_track_blocked(&track("c")));
  assert_eq!(current_id(&app), "a", "unblock");
}

#[test]
fn unblocking_the_current_track_does_not_skip() {
  let mut app = playing_app();
  app.data.toggle_block_track(&track("a"));
  ui(
    &mut app,
    UiMessage::CurrentCommand(TrackCommand::BlockTrack),
  );
  assert!(!app.data.is_track_blocked(&track("a")));
  assert_eq!(current_id(&app), "a");
}

#[test]
fn disliking_a_track_already_covered_by_its_blocked_artist_still_skips() {
  let mut app = playing_app();
  app.data.blocked_artists.push("Artiste a".to_string());
  assert!(!app.data.is_track_blocked(&track("a")));
  ui(
    &mut app,
    UiMessage::CurrentCommand(TrackCommand::BlockTrack),
  );
  assert!(app.data.is_track_blocked(&track("a")));
  assert_eq!(current_id(&app), "b");
}

#[test]
fn blocking_the_artist_of_the_current_track_skips_it_and_drops_its_likes() {
  let mut app = playing_app();
  app.data.toggle_follow("Artiste a", None, None);
  let effects = ui(
    &mut app,
    UiMessage::CurrentCommand(TrackCommand::BlockArtist),
  );
  assert_eq!(current_id(&app), "b");
  assert!(resolved(&effects).is_some());
  assert_eq!(ids(&app.data.favorites), ["b", "c"]);
  assert!(!app.data.is_followed("Artiste a"));
}

#[test]
fn blocking_the_artist_from_its_page_skips_the_current_track_too() {
  let mut app = playing_app();
  app.ui.artist.name = "Artiste a".to_string();
  ui(&mut app, UiMessage::ArtistBlock);
  assert_eq!(current_id(&app), "b");
}

#[test]
fn unblocking_an_artist_does_not_skip() {
  let mut app = playing_app();
  app.data.toggle_block_artist("Artiste a");
  app.ui.artist.name = "Artiste a".to_string();
  ui(&mut app, UiMessage::ArtistBlock);
  assert!(!app.data.is_artist_blocked("Artiste a"));
  assert_eq!(current_id(&app), "a");
}

#[test]
fn disliking_the_only_track_without_autoplay_pauses() {
  let data = UserData {
    favorites: tracks(&["a"]),
    autoplay: false,
    ..UserData::default()
  };
  let mut app = app_with(data);
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 0));
  app.playback.is_playing = true;
  let effects = ui(
    &mut app,
    UiMessage::CurrentCommand(TrackCommand::BlockTrack),
  );
  assert!(effects.contains(&Effect::AudioPause));
  assert!(!app.playback.is_playing);
}

#[test]
fn blocking_removes_every_favorite_the_entry_matches() {
  let mut data = UserData {
    favorites: tracks(&["a"]),
    ..UserData::default()
  };
  let mut twin = track("a2");
  twin.title = track("a").title;
  twin.artist = track("a").artist;
  data.favorites.push(twin.clone());
  data.toggle_block_track(&track("a"));
  assert!(data.favorites.is_empty());
  data.toggle_favorite(&twin, 0);
  assert!(!data.is_track_blocked(&track("a")));
}

#[test]
fn blocking_removes_the_track_from_the_favorites_and_liking_unblocks_it() {
  let mut app = playing_app();
  ui(
    &mut app,
    UiMessage::Track(Box::new(track("c")), TrackCommand::BlockTrack),
  );
  assert!(!app.data.is_favorite(&track("c")));
  assert!(app.data.is_track_blocked(&track("c")));
  ui(
    &mut app,
    UiMessage::Track(Box::new(track("c")), TrackCommand::ToggleFavorite),
  );
  assert!(app.data.is_favorite(&track("c")));
  assert!(!app.data.is_track_blocked(&track("c")));
}

const MBID_TEST: &str = "056e4f3e-d505-4dad-8ec1-d04f521cbb56";

fn releases_app(enabled: bool, followed: &[&str]) -> App {
  let mut data = UserData::default();
  for name in followed {
    data.toggle_follow(name, None, None);
  }
  let mut app = app_with(data);
  app.settings.release_check = enabled;
  app
}

fn is_release_request(effects: &[Effect]) -> bool {
  matches!(
    effects,
    [Effect::CoreJson {
      tag: ReplyTag::Releases,
      path: "/api/releases",
      ..
    }]
  )
}

#[test]
fn a_disabled_setting_or_an_empty_list_starts_no_check() {
  for (enabled, followed) in [(false, &["A"][..]), (true, &[][..]), (false, &[][..])] {
    let mut app = releases_app(enabled, followed);
    assert!(!app.release_check_wanted());
    assert!(app.update(Message::ReleaseCheck).is_empty());
    assert!(!app.releases_checking);
  }
}

#[test]
fn the_release_check_runs_when_due_one_at_a_time() {
  let mut app = releases_app(true, &["A"]);
  assert!(app.release_check_wanted());
  assert!(is_release_request(&app.update(Message::ReleaseCheck)));
  assert!(app.releases_checking);
  assert!(
    app.update(Message::ReleaseCheck).is_empty(),
    "no second request during the first"
  );
}

#[test]
fn a_recent_check_is_not_repeated_by_the_timer() {
  let mut app = releases_app(true, &["A"]);
  app.data.last_release_check_ms = riff_core::util::now_millis() as i64;
  assert!(app.update(Message::ReleaseCheck).is_empty());
}

#[test]
fn enabling_the_setting_checks_at_once_and_disabling_does_nothing() {
  let mut app = releases_app(false, &["A"]);
  let effects = ui_settings(&mut app, true);
  assert!(effects.iter().any(|effect| matches!(
    effect,
    Effect::CoreJson {
      tag: ReplyTag::Releases,
      ..
    }
  )));
  assert!(app.settings.release_check);
  let effects = ui_settings(&mut app, false);
  assert!(
    effects
      .iter()
      .all(|effect| !matches!(effect, Effect::CoreJson { .. }))
  );
}

fn ui_settings(app: &mut App, value: bool) -> Vec<Effect> {
  app.update(Message::Settings(SettingsMessage::SetBool(
    BoolKey::ReleaseCheck,
    value,
  )))
}

#[test]
fn the_reply_stores_the_releases_and_shows_one_toast() {
  let mut app = releases_app(true, &["A"]);
  app.data.favorite_artists[0].mbid = Some(MBID_TEST.to_string());
  app.data.favorite_artists[0].releases_baseline_ms = Some(1);
  app.releases_checking = true;
  let reply = json!({
    "success": true, "complete": true, "checked": [MBID_TEST], "throttled": false, "resolved": [],
    "releases": [
      { "artistMbid": MBID_TEST, "rgid": "rg-1", "title": "One", "primaryType": "EP", "date": "2026-12-01" },
      { "artistMbid": MBID_TEST, "rgid": "rg-2", "title": "Two", "primaryType": "Album", "date": "2026-12-01" }
    ]
  });
  let effects = ui(&mut app, UiMessage::Reply(ReplyTag::Releases, Ok(reply)));
  assert!(!app.releases_checking);
  assert_eq!(app.data.new_releases.len(), 2);
  let toasts: Vec<&Effect> = effects
    .iter()
    .filter(|effect| matches!(effect, Effect::Toast(..)))
    .collect();
  assert_eq!(toasts.len(), 1);
  assert!(matches!(
    toasts[0],
    Effect::Toast(text, _) if text == "2 new releases from artists you follow"
  ));
}

#[test]
fn a_failed_reply_moves_only_the_attempt_and_shows_no_toast() {
  let mut app = releases_app(true, &["A"]);
  app.releases_checking = true;
  let effects = ui(
    &mut app,
    UiMessage::Reply(ReplyTag::Releases, Err("offline".to_string())),
  );
  assert!(!app.releases_checking);
  assert_eq!(app.data.last_release_check_ms, 0);
  assert!(app.data.last_release_attempt_ms > 0);
  assert!(
    effects
      .iter()
      .all(|effect| !matches!(effect, Effect::Toast(..)))
  );
}

#[test]
fn opening_a_release_searches_it_and_removes_it() {
  let mut app = releases_app(true, &["A"]);
  app.data.new_releases.push(NewRelease {
    artist: "A".to_string(),
    rgid: "rg-1".to_string(),
    title: "One".to_string(),
    ..NewRelease::default()
  });
  let effects = ui(&mut app, UiMessage::OpenRelease("rg-1".to_string()));
  assert!(app.data.new_releases.is_empty());
  assert_eq!(app.ui.search.query, "A One");
  assert!(effects.iter().any(|effect| matches!(
    effect,
    Effect::CoreJson {
      tag: ReplyTag::Search { .. },
      ..
    }
  )));
}

#[test]
fn dismissing_all_releases_empties_the_list() {
  let mut app = releases_app(true, &["A"]);
  app.data.new_releases = vec![NewRelease::default(), NewRelease::default()];
  ui(&mut app, UiMessage::DismissReleases);
  assert!(app.data.new_releases.is_empty());
}

fn resolve_failed(app: &mut App, token: u64) -> Vec<Effect> {
  player(
    app,
    PlayerMessage::Resolved {
      token,
      start: Duration::from_secs(30),
      crossfade: None,
      result: Err("offline".into()),
    },
  )
}

fn resolve_retry_of(effects: &[Effect]) -> Option<(u64, Duration)> {
  effects.iter().find_map(|effect| match effect {
    Effect::ResolveRetry { token, delay, .. } => Some((*token, *delay)),
    _ => None,
  })
}

fn retry_message(token: u64) -> PlayerMessage {
  PlayerMessage::ResolveRetry {
    token,
    start: Duration::from_secs(30),
    crossfade: None,
  }
}

fn is_toast(effects: &[Effect]) -> bool {
  matches!(effects, [Effect::Toast(..)])
}

#[test]
fn a_failed_resolution_is_retried_twice_then_shown_without_looping() {
  let mut app = playing_app();
  let mut token = app.player.token;
  let mut seen = Vec::new();
  for (attempt, expected) in [(0, Duration::from_secs(2)), (1, Duration::from_secs(6))] {
    let effects = resolve_failed(&mut app, token);
    assert_eq!(
      resolve_retry_of(&effects),
      Some((token, expected)),
      "{effects:?}"
    );
    assert!(app.player.loading, "attempt {attempt}");
    let effects = player(&mut app, retry_message(token));
    let (next, _, start, force) = resolved(&effects).expect("new resolution");
    assert!(next > token);
    assert_eq!(start, Duration::from_secs(30));
    seen.push((force, modes(&effects).map(|modes| modes.1)));
    token = next;
  }
  // Fresh direct resolution first, `yt-dlp` forced on the last attempt.
  assert_eq!(seen, vec![(false, Some(true)), (true, Some(false))]);
  let effects = resolve_failed(&mut app, token);
  assert!(is_toast(&effects), "{effects:?}");
  assert!(!app.player.loading);
  // No loop: a retry message of the final token starts nothing more.
  assert!(resolved(&player(&mut app, retry_message(token + 1))).is_none());
}

#[test]
fn a_track_change_during_the_wait_makes_the_retry_stale() {
  let mut app = playing_app();
  let token = app.player.token;
  let effects = resolve_failed(&mut app, token);
  assert!(resolve_retry_of(&effects).is_some());
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 1));
  assert_eq!(current_id(&app), "b");
  assert_eq!(player(&mut app, retry_message(token)), Vec::new());
}

#[test]
fn the_retry_counter_restarts_on_each_new_track() {
  let mut app = playing_app();
  let token = app.player.token;
  resolve_failed(&mut app, token);
  assert_eq!(app.player.resolve_failures, 1);
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 1));
  assert_eq!(app.player.resolve_failures, 0);
  let token = app.player.token;
  let effects = resolve_failed(&mut app, token);
  assert_eq!(
    resolve_retry_of(&effects).map(|retry| retry.1),
    Some(Duration::from_secs(2))
  );
}

#[test]
fn a_local_track_shows_its_resolution_error_at_once() {
  let mut app = playing_app();
  if let Some(track) = app.player.current.as_mut() {
    track.platform = Some("local".to_string());
  }
  let token = app.player.token;
  let effects = resolve_failed(&mut app, token);
  assert!(resolve_retry_of(&effects).is_none());
  assert!(
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::Toast(..)))
  );
}

#[test]
fn the_failure_counter_restarts_after_the_final_toast() {
  let mut app = playing_app();
  let mut token = app.player.token;
  for _ in 0..2 {
    let effects = resolve_failed(&mut app, token);
    token = resolved(&player(&mut app, retry_message(token)))
      .expect("new resolution")
      .0;
    assert!(resolve_retry_of(&effects).is_some());
  }
  assert!(is_toast(&resolve_failed(&mut app, token)));
  assert_eq!(app.player.resolve_failures, 0);
  let effects = resolve_failed(&mut app, token);
  assert!(resolve_retry_of(&effects).is_some(), "{effects:?}");
}

fn tools_read(app: &mut App, ytdlp: bool) -> Vec<Effect> {
  ui(
    app,
    UiMessage::Reply(
      ReplyTag::Manage(ManageReply::ToolsStatus),
      Ok(json!({ "ytdlp": ytdlp, "ffmpeg": false, "progress": { "status": "idle" } })),
    ),
  )
}

/// Fails the current track until no retry is left, with the given reason.
fn fail_for_good(app: &mut App, reason: &ResolveError) -> Vec<Effect> {
  let mut token = app.player.token;
  loop {
    let effects = player(
      app,
      PlayerMessage::Resolved {
        token,
        start: Duration::from_secs(30),
        crossfade: None,
        result: Err(reason.clone()),
      },
    );
    if resolve_retry_of(&effects).is_none() {
      return effects;
    }
    token = resolved(&player(app, retry_message(token)))
      .expect("new resolution")
      .0;
  }
}

#[test]
fn a_track_that_fails_without_yt_dlp_asks_for_it_once_per_session() {
  let mut app = playing_app();
  tools_read(&mut app, false);
  let failed = ResolveError::Failed("no stream".to_string());
  let effects = fail_for_good(&mut app, &failed);
  assert_eq!(effects, [Effect::CheckNetwork]);
  ui(&mut app, UiMessage::NetworkStatus(true));
  tools_read(&mut app, false);
  assert_eq!(app.ui.modal, Some(Modal::Tools));
  let effects = tools_read(&mut app, true);
  assert!(
    resolved(&effects).is_some(),
    "the track starts again: {effects:?}"
  );
  assert_eq!(app.ui.modal, None);

  tools_read(&mut app, false);
  assert!(is_toast(&fail_for_good(&mut app, &failed)));
  assert_eq!(app.ui.modal, None);
}

#[test]
fn no_network_shows_the_error_and_no_tools_window() {
  let mut app = playing_app();
  tools_read(&mut app, false);
  fail_for_good(&mut app, &ResolveError::Failed("no stream".to_string()));
  let effects = ui(&mut app, UiMessage::NetworkStatus(false));
  assert!(is_toast(&effects), "{effects:?}");
  assert!(tools_read(&mut app, false).is_empty());
  assert_eq!(app.ui.modal, None);
}

#[test]
fn a_proxy_in_the_way_never_asks_for_yt_dlp() {
  for reason in [
    "The proxy does not answer",
    "The proxy address cannot be read",
    "The proxy asks for a user name and a password",
  ] {
    let mut app = playing_app();
    tools_read(&mut app, false);
    let effects = fail_for_good(&mut app, &ResolveError::Failed(reason.to_string()));
    assert!(is_toast(&effects), "{reason}: {effects:?}");
    assert!(app.ui.manage.tools.ask.is_none(), "{reason}");
  }
}

#[test]
fn a_refusal_never_asks_for_yt_dlp() {
  for reason in [
    ResolveError::Refused,
    ResolveError::SignedIn,
    ResolveError::Gone,
    ResolveError::NotFound,
  ] {
    let mut app = playing_app();
    tools_read(&mut app, false);
    let effects = fail_for_good(&mut app, &reason);
    assert!(!effects.contains(&Effect::CheckNetwork), "{reason:?}");
    assert!(app.ui.manage.tools.ask.is_none(), "{reason:?}");
  }
}

#[test]
fn a_wake_leaves_the_stream_alone() {
  let mut app = app();
  assert_eq!(player(&mut app, PlayerMessage::Woke), Vec::new());
  let mut app = playing_app();
  loaded(&mut app);
  let token = app.player.token;
  assert_eq!(player(&mut app, PlayerMessage::Woke), Vec::new());
  assert_eq!(app.player.token, token);
  assert!(app.playback.is_playing && !app.player.loading);
}

/// `(path, body)` of the radio request among the effects.
fn radio_request(effects: &[Effect]) -> Option<(&'static str, Value)> {
  effects.iter().find_map(|effect| match effect {
    Effect::CoreJson {
      tag: ReplyTag::RadioRefill(_),
      path,
      body: Some(body),
      ..
    } => serde_json::from_str(body).ok().map(|body| (*path, body)),
    _ => None,
  })
}

/// Reply to the request of the current radio.
fn radio_reply(app: &mut App, reply: Value) -> Vec<Effect> {
  let tag = ReplyTag::RadioRefill(app.player.radio_gen);
  ui(app, UiMessage::Reply(tag, Ok(reply)))
}

fn youtube_track(id: &str) -> Track {
  Track {
    id: Some(id.to_string()),
    title: Some("Alors on danse".to_string()),
    artist: Some("Stromae".to_string()),
    duration: Some(206.0),
    platform: Some("ytmusic".to_string()),
    ..Track::default()
  }
}

fn start_radio(app: &mut App, track: Track) -> Vec<Effect> {
  ui(
    app,
    UiMessage::Track(Box::new(track), TrackCommand::StartRadio),
  )
}

#[test]
fn the_track_menu_offers_start_radio_for_rows_and_the_current_track() {
  let mut app = app();
  ui(
    &mut app,
    UiMessage::RowMenu(ListId::Favorites, 0, Point::ORIGIN),
  );
  let menu = app.menu.take().expect("row menu");
  let item = menu
    .items
    .iter()
    .find(|item| item.label == "Start radio")
    .expect("Start radio");
  assert!(item.icon.is_some());
  play_first(&mut app);
  ui(&mut app, UiMessage::CurrentMenu(Point::ORIGIN));
  assert!(
    app
      .menu
      .as_ref()
      .is_some_and(|menu| menu.items.iter().any(|item| item.label == "Start radio"))
  );
}

#[test]
fn start_radio_queues_the_track_alone_and_asks_the_core_for_its_radio() {
  let mut app = app();
  let effects = start_radio(&mut app, youtube_track("SXoQHp2cQQc"));
  assert_eq!(ids(&app.player.queue), ["SXoQHp2cQQc"]);
  assert!(app.player.radio && !app.player.my_wave);
  assert_eq!(
    app
      .player
      .radio_seed
      .as_ref()
      .and_then(|seed| seed.id.as_deref()),
    Some("SXoQHp2cQQc")
  );
  assert_eq!(app.player.radio_continuation, None);
  assert!(resolved(&effects).is_some());
  let (path, body) = radio_request(&effects).expect("radio request");
  assert_eq!(path, "/api/radio");
  assert_eq!(body["videoId"], "SXoQHp2cQQc");
  assert_eq!(body["artist"], "Stromae");
  assert_eq!(body["title"], "Alors on danse");
  assert_eq!(body["duration"], 206.0);
  assert_eq!(body["limit"], 25);
  assert!(body.get("continuation").is_none());
  assert!(
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::Toast(text, _) if text == "Radio: Alors on danse"))
  );
}

#[test]
fn a_local_track_radio_has_no_video_id() {
  let mut app = app();
  let mut local = youtube_track("local_1a2b3c");
  local.platform = Some("local".to_string());
  local.url = Some("C:/Music/song.mp3".to_string());
  let effects = start_radio(&mut app, local);
  let (path, body) = radio_request(&effects).expect("radio request");
  assert_eq!(path, "/api/radio");
  assert!(body.get("videoId").is_none());
  assert_eq!(body["artist"], "Stromae");
  assert_eq!(body["title"], "Alors on danse");
}

#[test]
fn a_radio_refill_sends_the_continuation_received_before() {
  let mut app = app();
  start_radio(&mut app, youtube_track("SXoQHp2cQQc"));
  loaded(&mut app);
  let reply =
    json!({ "success": true, "continuation": "TOKEN_1", "tracks": tracks(&["n1", "n2"]) });
  radio_reply(&mut app, reply);
  assert_eq!(app.player.radio_continuation.as_deref(), Some("TOKEN_1"));
  assert_eq!(ids(&app.player.queue), ["SXoQHp2cQQc", "n1", "n2"]);
  let effects = player(&mut app, PlayerMessage::Next);
  let (path, body) = radio_request(&effects).expect("refill after the next track");
  assert_eq!(path, "/api/radio");
  assert_eq!(body["continuation"], "TOKEN_1");
  assert_eq!(body["videoId"], "SXoQHp2cQQc");
  let reply = json!({ "success": true, "continuation": null, "tracks": tracks(&["n3"]) });
  radio_reply(&mut app, reply);
  assert_eq!(app.player.radio_continuation, None);
}

#[test]
fn an_empty_radio_reply_at_the_end_of_the_queue_says_so() {
  let mut app = app();
  start_radio(&mut app, youtube_track("SXoQHp2cQQc"));
  loaded(&mut app);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(199)));
  audio(&mut app, AudioEvent::Ended);
  assert!(app.ui.radio_waiting);
  let reply = json!({ "success": true, "source": "deezer", "tracks": [], "continuation": null });
  let effects = radio_reply(&mut app, reply);
  assert!(
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::Toast(text, _) if text == "Radio unavailable"))
  );
  assert!(!app.ui.radio_waiting);
  assert!(!app.playback.is_playing);
  assert!(!app.player.radio && app.player.radio_seed.is_none());
  assert!(radio_request(&effects).is_none());
  assert_eq!(ids(&app.player.queue), ["SXoQHp2cQQc"]);
}

#[test]
fn the_reply_of_a_replaced_radio_leaves_the_new_one_alone() {
  let mut app = app();
  start_radio(&mut app, youtube_track("SXoQHp2cQQc"));
  let old = app.player.radio_gen;
  assert!(app.ui.radio_loading);
  let effects = start_radio(&mut app, youtube_track("dQw4w9WgXcQ"));
  assert!(app.player.radio_gen != old);
  assert!(
    radio_request(&effects).is_some(),
    "the new radio sends its own request"
  );
  let reply = json!({ "success": true, "continuation": "OLD", "tracks": tracks(&["o1", "o2"]) });
  ui(
    &mut app,
    UiMessage::Reply(ReplyTag::RadioRefill(old), Ok(reply)),
  );
  assert_eq!(ids(&app.player.queue), ["dQw4w9WgXcQ"]);
  assert_eq!(app.player.radio_continuation, None);
  assert!(app.ui.radio_loading, "the new request is still in flight");
  let reply = json!({ "success": true, "continuation": "NEW", "tracks": tracks(&["n1"]) });
  let generation = app.player.radio_gen;
  ui(
    &mut app,
    UiMessage::Reply(ReplyTag::RadioRefill(generation), Ok(reply)),
  );
  assert_eq!(ids(&app.player.queue), ["dQw4w9WgXcQ", "n1"]);
  assert_eq!(app.player.radio_continuation.as_deref(), Some("NEW"));
  assert!(!app.ui.radio_loading);
}

#[test]
fn the_reply_of_a_stopped_radio_is_dropped() {
  let mut app = app();
  start_radio(&mut app, youtube_track("SXoQHp2cQQc"));
  let old = app.player.radio_gen;
  liked_button(&mut app, ListCommand::Play);
  let reply = json!({ "success": true, "tracks": tracks(&["o1"]) });
  ui(
    &mut app,
    UiMessage::Reply(ReplyTag::RadioRefill(old), Ok(reply)),
  );
  assert!(!ids(&app.player.queue).contains(&"o1"));
  assert!(!app.ui.radio_loading);
}

#[test]
fn an_empty_autoplay_radio_says_so_and_stops() {
  let mut app = app();
  app.data.autoplay = true;
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 2));
  loaded(&mut app);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(6)));
  audio(&mut app, AudioEvent::Position(Duration::from_secs(199)));
  audio(&mut app, AudioEvent::Ended);
  let found = crate::ui::AutoplayFound {
    tracks: Vec::new(),
    continuation: None,
    seed: Some(track("c")),
  };
  let effects = player(&mut app, PlayerMessage::AutoplayReady(Box::new(found)));
  assert!(
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::Toast(text, _) if text == "Radio unavailable"))
  );
  assert!(!app.playback.is_playing);
  assert_eq!(current_id(&app), "c");
}

#[test]
fn clicking_a_result_or_an_artist_track_starts_its_radio() {
  let mut app = app();
  searching(&mut app, "daft");
  let token = app.ui.search.token;
  ui(
    &mut app,
    UiMessage::Reply(search_tag(token), Ok(results(&["a", "b"]))),
  );
  let effects = ui(&mut app, UiMessage::RowActivated(ListId::Search, 1));
  assert_eq!(ids(&app.player.queue), ["b"]);
  assert!(app.player.radio);
  assert_eq!(radio_request(&effects).expect("radio").0, "/api/radio");
  radio_reply(&mut app, json!({}));
  ui(&mut app, UiMessage::OpenArtist("Muse".to_string()));
  let run = app.ui.artist.run;
  ui(
    &mut app,
    UiMessage::Reply(ReplyTag::Artist { run }, Ok(artist_reply())),
  );
  let effects = ui(&mut app, UiMessage::RowActivated(ListId::Artist, 0));
  assert_eq!(ids(&app.player.queue), ["1"]);
  assert_eq!(
    app
      .player
      .radio_seed
      .as_ref()
      .and_then(|seed| seed.id.as_deref()),
    Some("1")
  );
  assert_eq!(radio_request(&effects).expect("radio").0, "/api/radio");
}

#[test]
fn clicking_a_favorite_keeps_the_list_as_the_queue_without_radio() {
  let mut app = app();
  let effects = ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 1));
  assert_eq!(ids(&app.player.queue), ["a", "b", "c"]);
  assert!(!app.player.radio && app.player.radio_seed.is_none());
  assert!(radio_request(&effects).is_none());
}

#[test]
fn a_sidebar_track_starts_its_radio() {
  let mut app = app();
  let effects = ui(
    &mut app,
    UiMessage::SidebarPlayTrack(Box::new(youtube_track("SXoQHp2cQQc"))),
  );
  assert!(app.player.radio_seed.is_some());
  assert_eq!(radio_request(&effects).expect("radio").0, "/api/radio");
}

#[test]
fn playing_a_list_ends_the_track_radio() {
  let mut app = app();
  start_radio(&mut app, youtube_track("SXoQHp2cQQc"));
  radio_reply(
    &mut app,
    json!({ "continuation": "TOKEN_1", "tracks": tracks(&["n1"]) }),
  );
  liked_button(&mut app, ListCommand::Play);
  assert!(!app.player.radio);
  assert!(app.player.radio_seed.is_none() && app.player.radio_continuation.is_none());
}

#[test]
fn for_you_keeps_the_vibe_route_and_no_seed() {
  let mut app = app();
  set_row(&mut app, &["w"]);
  let effects = player(&mut app, PlayerMessage::PlayMyWave);
  assert!(app.player.radio && app.player.radio_seed.is_none());
  assert_eq!(radio_request(&effects).expect("refill").0, "/api/vibe");
}

#[test]
fn autoplay_at_the_end_of_a_list_uses_the_last_track_as_seed_not_the_profile() {
  let mut app = app();
  app.data.autoplay = true;
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 2));
  loaded(&mut app);
  let effects = audio(&mut app, AudioEvent::Position(Duration::from_secs(6)));
  let (seed, body) = effects
    .iter()
    .find_map(|effect| match effect {
      Effect::PrepareAutoplay { seed, body } => Some((seed, body)),
      _ => None,
    })
    .expect("autoplay preparation");
  assert_eq!(seed.id.as_deref(), Some("c"));
  assert_eq!(body["title"], "Track c");
  assert_eq!(body["artist"], "Artiste c");
  assert_eq!(body["limit"], 25);
  assert!(body.get("clientProfile").is_none() && body.get("seeds").is_none());
  assert!(body.get("favorites").is_none() && body.get("history").is_none());
}

#[test]
fn autoplay_found_makes_a_radio_that_keeps_its_seed_and_continuation() {
  let mut app = app();
  app.data.autoplay = true;
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 2));
  loaded(&mut app);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(6)));
  let found = crate::ui::AutoplayFound {
    tracks: tracks(&["x", "y"]),
    continuation: Some("TOKEN_A".to_string()),
    seed: Some(track("c")),
  };
  audio(&mut app, AudioEvent::Position(Duration::from_secs(199)));
  audio(&mut app, AudioEvent::Ended);
  let effects = player(&mut app, PlayerMessage::AutoplayReady(Box::new(found)));
  assert_eq!(current_id(&app), "x");
  assert!(app.player.radio);
  assert_eq!(
    app
      .player
      .radio_seed
      .as_ref()
      .and_then(|seed| seed.id.as_deref()),
    Some("c")
  );
  assert_eq!(app.player.radio_continuation.as_deref(), Some("TOKEN_A"));
  assert!(
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::Toast(text, _) if text == "Radio: Track c"))
  );
}

#[test]
fn the_queue_keys_stay_in_the_avoid_list_with_two_hundred_wave_skips() {
  let mut app = app();
  let now = riff_core::util::now_millis() as i64;
  for n in 0..200 {
    app.data.record_wave_skip(&track(&format!("s{n}")), now);
  }
  let effects = start_radio(&mut app, youtube_track("SXoQHp2cQQc"));
  let (_, body) = radio_request(&effects).expect("radio request");
  let keys = body["avoid"]["keys"].as_array().expect("keys");
  assert_eq!(keys[0], "stromae::alors on danse");
  assert_eq!(keys.len(), 120);
  let ids = body["avoid"]["ids"].as_array().expect("ids");
  assert_eq!(ids[0], "SXoQHp2cQQc");
  radio_reply(&mut app, json!({ "tracks": [] }));
  set_row(&mut app, &["w"]);
  let effects = player(&mut app, PlayerMessage::PlayMyWave);
  let (path, body) = radio_request(&effects).expect("vibe request");
  assert_eq!(path, "/api/vibe");
  assert_eq!(body["avoid"]["keys"][0], "artiste w::track w");
  assert_eq!(body["avoid"]["keys"].as_array().expect("keys").len(), 120);
}

#[test]
fn the_avoid_keys_are_the_ones_the_core_compares() {
  let mut app = app();
  let mut seed = youtube_track("SXoQHp2cQQc");
  seed.artist = Some("Stromae - Topic".to_string());
  seed.title = Some("Alors on danse (Official Video) [HD]".to_string());
  let effects = start_radio(&mut app, seed);
  let (_, body) = radio_request(&effects).expect("radio request");
  assert_eq!(
    body["avoid"]["keys"][0],
    riff_core::util::get_track_normalized_key("Stromae", "Alors on danse")
  );
}

#[test]
fn the_late_reply_of_for_you_does_not_reach_the_radio_of_a_track() {
  let mut app = app();
  set_row(&mut app, &["w"]);
  player(&mut app, PlayerMessage::PlayMyWave);
  let old = app.player.radio_gen;
  start_radio(&mut app, youtube_track("SXoQHp2cQQc"));
  let reply = json!({ "tracks": tracks(&["o1"]) });
  ui(
    &mut app,
    UiMessage::Reply(ReplyTag::RadioRefill(old), Ok(reply)),
  );
  assert_eq!(ids(&app.player.queue), ["SXoQHp2cQQc"]);
  assert!(app.ui.radio_loading, "the new request is still in flight");
  radio_reply(&mut app, json!({ "tracks": tracks(&["n1"]) }));
  assert_eq!(ids(&app.player.queue), ["SXoQHp2cQQc", "n1"]);
}

#[test]
fn an_autoplay_radio_refills_while_the_request_of_an_older_radio_is_in_flight() {
  let mut app = app();
  app.data.autoplay = true;
  start_radio(&mut app, youtube_track("SXoQHp2cQQc"));
  let old = app.player.radio_gen;
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 2));
  loaded(&mut app);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(6)));
  audio(&mut app, AudioEvent::Position(Duration::from_secs(199)));
  audio(&mut app, AudioEvent::Ended);
  let found = crate::ui::AutoplayFound {
    tracks: tracks(&["x"]),
    continuation: None,
    seed: Some(track("c")),
  };
  let effects = player(&mut app, PlayerMessage::AutoplayReady(Box::new(found)));
  assert!(radio_request(&effects).is_some(), "the new radio refills");
  ui(
    &mut app,
    UiMessage::Reply(
      ReplyTag::RadioRefill(old),
      Ok(json!({ "tracks": tracks(&["o1"]) })),
    ),
  );
  assert!(!ids(&app.player.queue).contains(&"o1"));
  radio_reply(&mut app, json!({ "tracks": tracks(&["n1"]) }));
  assert!(ids(&app.player.queue).contains(&"n1"));
}

#[test]
fn an_autoplay_radio_prepared_for_another_track_is_dropped() {
  let mut app = app();
  app.data.autoplay = true;
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 2));
  loaded(&mut app);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(6)));
  audio(&mut app, AudioEvent::Position(Duration::from_secs(199)));
  audio(&mut app, AudioEvent::Ended);
  let found = |seed: &str, id: &str| {
    PlayerMessage::AutoplayReady(Box::new(crate::ui::AutoplayFound {
      tracks: tracks(&[id]),
      continuation: None,
      seed: Some(track(seed)),
    }))
  };
  assert!(player(&mut app, found("a", "late")).is_empty());
  assert!(app.ui.autoplay_waiting && app.ui.autoplay_loading);
  player(&mut app, found("c", "x"));
  assert_eq!(current_id(&app), "x");
}

/// Liked songs with real video ids, one artist each.
fn song_library() -> App {
  app_with(UserData {
    favorites: tracks(&["aaaaaaaaaaa", "bbbbbbbbbbb", "ccccccccccc", "ddddddddddd"]),
    ..UserData::default()
  })
}

fn song_job(effects: &[Effect]) -> Option<crate::song_mixes::Job> {
  effects.iter().find_map(|effect| match effect {
    Effect::GenerateSongMixes(job) => Some((**job).clone()),
    _ => None,
  })
}

fn song_reply(token: u64, day: &str, count: usize) -> UiMessage {
  let names: Vec<String> = (0..count).map(|index| format!("s{index}")).collect();
  let names: Vec<&str> = names.iter().map(String::as_str).collect();
  UiMessage::SongMixesReady {
    token,
    mixes: Box::new(crate::user_data::SongMixes {
      day: Some(day.to_string()),
      source: Some("local".to_string()),
      refresh: 0,
      tracks: tracks(&names),
      ..Default::default()
    }),
  }
}

#[test]
fn song_mixes_take_only_the_current_reply_of_the_day() {
  let mut app = song_library();
  let job = song_job(&ui(&mut app, UiMessage::HomeRefresh)).expect("songs asked");
  assert_eq!(job.seeds.len(), 4);
  assert!(
    song_job(&ui(&mut app, UiMessage::HomeRefresh)).is_none(),
    "one at a time"
  );
  ui(&mut app, song_reply(job.token + 1, &job.day, 10));
  assert!(app.data.song_mixes.is_none() && app.ui.home.songs_busy);
  ui(&mut app, song_reply(job.token, "2001-01-01", 10));
  assert!(app.data.song_mixes.is_none() && !app.ui.home.songs_busy);

  let job = song_job(&ui(&mut app, UiMessage::HomeRefresh)).expect("asked again");
  app.data.toggle_block_track(&track("s0"));
  ui(&mut app, song_reply(job.token, &job.day, 10));
  assert_eq!(app.song_tracks().len(), 9);
  ui(
    &mut app,
    UiMessage::Track(Box::new(track("s1")), TrackCommand::BlockTrack),
  );
  assert_eq!(app.song_tracks().len(), 8, "a block applies at once");

  let next = song_job(&ui(&mut app, UiMessage::HomeRefresh)).expect("refresh");
  assert_eq!(next.refresh, 1);
  ui(&mut app, song_reply(next.token, &next.day, 7));
  assert_eq!(app.song_tracks().len(), 8, "too few keeps the row");
}

#[test]
fn song_mixes_ask_nothing_without_songs_or_with_recommendations_off() {
  let mut app = app_with(UserData::default());
  assert!(song_job(&ui(&mut app, UiMessage::HomeRefresh)).is_none());
  let mut app = song_library();
  app.settings.home_wave = false;
  assert!(song_job(&ui(&mut app, UiMessage::HomeRefresh)).is_none());
}

#[test]
fn a_click_on_a_song_starts_its_radio() {
  let mut app = song_library();
  let job = song_job(&ui(&mut app, UiMessage::HomeRefresh)).expect("songs asked");
  ui(&mut app, song_reply(job.token, &job.day, 10));
  ui(&mut app, UiMessage::RowActivated(ListId::SongMixes, 3));
  assert_eq!(current_id(&app), "s3");
  assert!(app.player.radio && !app.player.my_wave);
}

fn toast_of(effects: &[Effect]) -> Option<&str> {
  effects.iter().find_map(|effect| match effect {
    Effect::Toast(text, _) => Some(text.as_str()),
    _ => None,
  })
}

#[test]
fn radio_plays_the_row_and_asks_for_more_before_its_end() {
  let mut app = song_library();
  let names = ["s0", "s1", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9"];
  set_row(&mut app, &names);
  let effects = player(&mut app, PlayerMessage::PlayMyWave);
  assert!(app.player.radio && app.player.my_wave && app.player.radio_seed.is_none());
  assert_eq!(ids(&app.player.queue), names);
  assert_eq!(toast_of(&effects), Some("Playing For you"));
  assert!(!asks(&effects, "/api/vibe"));
  let asked = (1..names.len()).find(|_| asks(&app.go_next(false, None), "/api/vibe"));
  assert!(asked.is_some_and(|at| at < names.len() - 1), "{asked:?}");
}

#[test]
fn radio_on_an_empty_row_asks_for_it_and_plays_it_on_arrival() {
  let mut app = song_library();
  let job = song_job(&player(&mut app, PlayerMessage::PlayMyWave)).expect("row asked");
  assert!(app.player.current.is_none());
  assert!(
    player(&mut app, PlayerMessage::PlayMyWave).is_empty(),
    "asked once"
  );
  ui(&mut app, song_reply(job.token, &job.day, 10));
  assert!(app.player.radio && app.player.my_wave);
  assert_eq!(current_id(&app), "s0");
  assert_eq!(app.player.queue.len(), 10);
}

#[test]
fn radio_on_an_empty_row_says_why_it_cannot_play() {
  let mut app = app_with(UserData::default());
  let effects = player(&mut app, PlayerMessage::PlayMyWave);
  assert!(toast_of(&effects).is_some_and(|text| text.contains("at least 5")));
  assert!(song_job(&effects).is_none());

  let mut app = song_library();
  let job = song_job(&player(&mut app, PlayerMessage::PlayMyWave)).expect("row asked");
  let effects = ui(&mut app, song_reply(job.token, &job.day, 0));
  assert_eq!(toast_of(&effects), Some("Couldn't load recommendations"));
  assert!(app.player.current.is_none() && !app.ui.home.radio_wanted);
}

#[test]
fn a_radio_still_waiting_does_not_take_over_another_choice() {
  let mut app = song_library();
  let job = song_job(&player(&mut app, PlayerMessage::PlayMyWave)).expect("row asked");
  play_first(&mut app);
  let chosen = current_id(&app).to_string();
  ui(&mut app, song_reply(job.token, &job.day, 10));
  assert_eq!(current_id(&app), chosen);
  assert_eq!(app.song_tracks().len(), 10);
}

#[test]
fn play_without_a_track_starts_the_row() {
  let mut app = app();
  assert!(app.toggle_play().is_empty());
  set_row(&mut app, &["w", "x"]);
  app.toggle_play();
  assert_eq!(current_id(&app), "w");
  assert!(app.player.radio && !app.player.my_wave);
}

#[test]
fn the_endless_radio_adds_no_cover_of_a_like() {
  let mut app = app();
  set_row(&mut app, &["w"]);
  player(&mut app, PlayerMessage::PlayMyWave);
  app.data.favorites[0].title = Some("Get Lucky".to_string());
  let mut cover = track("cover");
  cover.title = Some("Get Lucky".to_string());
  radio_reply(&mut app, json!({ "tracks": [cover, track("new")] }));
  assert_eq!(ids(&app.player.queue), ["w", "new"]);
}

#[test]
fn a_blocked_song_takes_its_reason_with_it() {
  let mut app = app();
  set_row(&mut app, &["w1", "w2"]);
  let mixes = app.data.song_mixes.as_mut().unwrap();
  mixes.because = ["w1", "w2"]
    .map(|id| (id.to_string(), "Justice".to_string()))
    .into();
  ui(
    &mut app,
    UiMessage::Track(Box::new(track("w1")), TrackCommand::BlockTrack),
  );
  assert_eq!(ids(app.song_tracks()), ["w2"]);
  let because = &app.data.song_mixes.as_ref().unwrap().because;
  assert_eq!(because.keys().collect::<Vec<_>>(), ["w2"]);
}

#[test]
fn the_daily_mixes_are_asked_without_vibe() {
  let mut app = app_with(UserData {
    favorites: tracks(&["1", "2", "3", "4", "5", "6"]),
    ..UserData::default()
  });
  let effects = ui(&mut app, UiMessage::HomeRefresh);
  assert!(
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::GenerateMixes { .. }))
  );
  assert!(!asks(&effects, "/api/vibe"));
}

#[test]
fn a_hidden_section_asks_for_nothing() {
  let six = || {
    app_with(UserData {
      favorites: tracks(&[
        "aaaaaaaaaaa",
        "bbbbbbbbbbb",
        "ccccccccccc",
        "ddddddddddd",
        "eeeeeeeeeee",
      ]),
      ..UserData::default()
    })
  };
  let mixes = |effects: &[Effect]| {
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::GenerateMixes { .. }))
  };
  let mut app = six();
  app.settings.home_hidden = vec!["sp-made-sec".to_string()];
  let effects = ui(&mut app, UiMessage::HomeRefresh);
  assert!(song_job(&effects).is_none() && mixes(&effects));
  let mut app = six();
  app.settings.home_hidden = vec!["sp-songs-sec".to_string()];
  let effects = ui(&mut app, UiMessage::HomeRefresh);
  assert!(song_job(&effects).is_some() && !mixes(&effects));
}

#[test]
fn the_discovery_switch_draws_the_row_again() {
  let mut app = song_library();
  let old = song_job(&ui(&mut app, UiMessage::HomeRefresh)).expect("songs asked");
  let effects = app.update(Message::Settings(SettingsMessage::SetBool(
    BoolKey::Discovery,
    true,
  )));
  let job = song_job(&effects).expect("asked again in discovery mode");
  assert_ne!(job.token, old.token);
  ui(&mut app, song_reply(old.token, &old.day, 10));
  assert!(app.data.song_mixes.is_none(), "the former draw is dropped");
}

#[test]
fn without_network_nothing_is_asked_and_its_return_loads_the_home() {
  let mut app = song_library();
  app.ui.home.started = true;
  ui(&mut app, UiMessage::NetworkStatus(false));
  assert_eq!(ui(&mut app, UiMessage::HomeRefresh), [Effect::CheckNetwork]);
  let effects = ui(&mut app, UiMessage::NetworkStatus(true));
  assert!(song_job(&effects).is_some());
  assert!(effects.iter().any(|effect| matches!(
    effect,
    Effect::CoreJson {
      path: "/api/ytm/charts",
      ..
    }
  )));
  assert!(ui(&mut app, UiMessage::NetworkStatus(true)).is_empty());
}

fn listen(app: &mut App, seconds: std::ops::RangeInclusive<u64>) {
  for second in seconds {
    audio(app, AudioEvent::Position(Duration::from_secs(second)));
  }
}

fn counts(app: &App, id: &str) -> (u64, u64) {
  app
    .stats
    .tracks
    .values()
    .find(|stat| stat.id == id)
    .map_or((0, 0), |stat| (stat.plays, stat.skips))
}

#[test]
fn a_listen_counts_once_and_next_before_it_is_a_skip() {
  let mut app = app();
  play_first(&mut app);
  let first = current_id(&app).to_string();
  loaded(&mut app);
  listen(&mut app, 0..=120);
  assert_eq!(counts(&app, &first), (1, 0));
  player(&mut app, PlayerMessage::Next);
  assert_eq!(counts(&app, &first), (1, 0));

  let second = current_id(&app).to_string();
  loaded(&mut app);
  listen(&mut app, 0..=5);
  let effects = player(&mut app, PlayerMessage::Next);
  assert_eq!(counts(&app, &second), (0, 1));
  assert!(
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::WriteListenStats(..)))
  );
}

#[test]
fn an_error_an_end_or_another_choice_is_not_a_skip() {
  let mut app = app();
  play_first(&mut app);
  loaded(&mut app);
  app.playback.error = Some("broken".to_string());
  player(&mut app, PlayerMessage::Next);
  loaded(&mut app);
  audio(&mut app, AudioEvent::Ended);
  play_first(&mut app);
  assert!(app.stats.tracks.values().all(|stat| stat.skips == 0));
}

#[test]
fn clear_history_empties_the_statistics_and_closing_saves_them() {
  let mut app = app();
  app.stats.record_play(&track("a"), "ytmusic", 1);
  let close = app.update(Message::CloseStateKnown {
    is_maximized: false,
    is_full_screen: false,
  });
  assert!(matches!(close[0], Effect::CloseListenStats(_)));
  let effects = ui(&mut app, UiMessage::ClearHistory);
  assert!(app.stats.is_empty());
  let close = app.update(Message::CloseStateKnown {
    is_maximized: false,
    is_full_screen: false,
  });
  assert!(
    matches!(close[0], Effect::CloseListenStats(_)),
    "the emptied file is written even if the quit comes first"
  );
  assert!(
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::WriteListenStats(..)))
  );
}

#[test]
fn next_on_a_track_that_never_sounded_is_not_a_skip() {
  let mut app = app();
  play_first(&mut app);
  player(&mut app, PlayerMessage::Next);
  // The last attempt to resolve the stream failed: nothing loads and no error is left on the player.
  app.player.loading = false;
  player(&mut app, PlayerMessage::Next);
  assert!(app.stats.tracks.values().all(|stat| stat.skips == 0));
}

#[test]
fn a_listen_that_counts_as_the_preview_ends_is_written() {
  let mut app = app();
  play_first(&mut app);
  loaded(&mut app);
  listen(&mut app, 0..=29);
  app.ui.download.preview_end = Some(30.0);
  let effects = audio(&mut app, AudioEvent::Position(Duration::from_secs(30)));
  assert_eq!(counts(&app, "a"), (1, 0));
  assert!(
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::WriteListenStats(..)))
  );
  assert!(effects.contains(&Effect::AudioPause));
}

#[test]
fn a_listen_joined_in_the_middle_of_a_track_counts() {
  let mut app = app();
  play_first(&mut app);
  app.start_current_at(Duration::from_secs(45));
  loaded(&mut app);
  listen(&mut app, 45..=75);
  assert_eq!(counts(&app, "a"), (1, 0));
}

#[test]
fn playing_a_finished_track_again_is_another_listen() {
  let mut app = app();
  play_first(&mut app);
  loaded(&mut app);
  listen(&mut app, 0..=200);
  app.playback.is_playing = false;
  player(&mut app, PlayerMessage::TogglePlay);
  loaded(&mut app);
  listen(&mut app, 0..=30);
  assert_eq!(counts(&app, "a"), (2, 0));
}

fn asks(effects: &[Effect], wanted: &str) -> bool {
  effects
    .iter()
    .any(|effect| matches!(effect, Effect::CoreJson { path, .. } if *path == wanted))
}

#[test]
fn daily_mixes_of_replaced_data_are_dropped_and_asked_again() {
  let mut app = app_with(UserData {
    favorites: tracks(&["1", "2", "3", "4", "5", "6"]),
    ..UserData::default()
  });
  let generated = |effects: &[Effect]| {
    effects.iter().find_map(|effect| match effect {
      Effect::GenerateMixes { day, .. } => Some(day.clone()),
      _ => None,
    })
  };
  let day = generated(&ui(&mut app, UiMessage::HomeRefresh)).expect("mixes asked");
  app.data.daily_mixes = None;
  app.drop_pending_mixes();
  ui(
    &mut app,
    UiMessage::MixReady {
      day,
      id: "old".to_string(),
      title: "Daily Mix 1".to_string(),
      artists: Vec::new(),
      tracks: tracks(&["n1", "n2", "n3", "n4", "n5", "n6", "n7", "n8"]),
    },
  );
  assert!(
    app.data.daily_mixes.is_none(),
    "a mix of the previous library"
  );
  assert!(generated(&ui(&mut app, UiMessage::MixesDone)).is_some());
}

#[test]
fn a_block_that_empties_the_song_row_lets_it_be_asked_again() {
  let mut app = song_library();
  let job = song_job(&ui(&mut app, UiMessage::HomeRefresh)).expect("songs asked");
  ui(&mut app, song_reply(job.token, &job.day, 8));
  assert!(song_job(&app.home_loads()).is_none(), "row of the day");
  ui(
    &mut app,
    UiMessage::Track(Box::new(track("s1")), TrackCommand::BlockTrack),
  );
  assert!(song_job(&app.home_loads()).is_some());
}

#[test]
fn a_network_return_during_a_failing_request_asks_once_more() {
  let mut app = song_library();
  app.ui.home.started = true;
  let job = song_job(&app.home_loads()).expect("songs asked");
  ui(&mut app, UiMessage::NetworkStatus(false));
  ui(&mut app, UiMessage::NetworkStatus(true));
  let reply = |token| {
    let tag = ReplyTag::Charts { token };
    UiMessage::Reply(tag, Err("offline".to_string()))
  };
  let effects = ui(&mut app, reply(1));
  assert!(effects.is_empty(), "songs are still being asked");
  let mut effects = ui(&mut app, UiMessage::MixesDone);
  effects.extend(ui(&mut app, song_reply(job.token, &job.day, 0)));
  let job = song_job(&effects).expect("asked again");
  assert!(asks(&effects, "/api/ytm/charts"));
  ui(&mut app, reply(2));
  ui(&mut app, UiMessage::MixesDone);
  let effects = ui(&mut app, song_reply(job.token, &job.day, 0));
  assert!(effects.is_empty(), "only once per return");
}

#[test]
fn recommendations_off_ask_nothing_until_they_are_turned_on() {
  let mut app = song_library();
  app.settings.home_wave = false;
  let effects = app.start_home();
  assert!(song_job(&effects).is_none() && !asks(&effects, "/api/ytm/charts"));
  let mut show = |id: &str| {
    app.update(Message::Settings(SettingsMessage::HomeSection(
      id.to_string(),
      true,
    )))
  };
  let effects = show("sp-made-sec");
  assert!(song_job(&effects).is_some() && !asks(&effects, "/api/ytm/charts"));
  assert!(asks(&show("sp-trend-sec"), "/api/ytm/charts"));
}

#[test]
fn the_discovery_mode_stops_with_its_button() {
  let mut app = song_library();
  app.data.discovery = true;
  let sends = |app: &mut App| app.vibe_body().to_string().contains("discovery");
  assert!(sends(&mut app));
  app.settings.home_hidden = vec!["sp-made-sec".to_string()];
  assert!(!sends(&mut app));
  app.settings.home_hidden.clear();
  assert!(sends(&mut app), "back with the section");
}

fn failed(app: &mut App, crossfade: Option<u32>, error: ResolveError) -> Vec<Effect> {
  let token = app.player.token;
  player(
    app,
    PlayerMessage::Resolved {
      token,
      start: Duration::ZERO,
      crossfade,
      result: Err(error),
    },
  )
}

fn not_found(app: &mut App, crossfade: Option<u32>) -> Vec<Effect> {
  failed(app, crossfade, ResolveError::NotFound)
}

const REFUSED: &str =
  "YouTube refuses this connection for now. Try again later or on another network.";

#[test]
fn a_track_for_signed_in_users_or_gone_is_named_and_skipped_without_a_retry() {
  for (error, message) in [
    (
      ResolveError::SignedIn,
      "YouTube plays this track to signed-in users only: Track a",
    ),
    (
      ResolveError::Gone,
      "No longer available on YouTube: Track a",
    ),
  ] {
    let mut app = playing_app();
    let effects = failed(&mut app, None, error);
    assert_eq!(toasts(&effects), [message]);
    assert!(resolve_retry_of(&effects).is_none());
    assert_eq!(current_id(&app), "b");
    assert!(resolved(&effects).is_some());
  }
}

#[test]
fn an_age_limited_track_in_the_middle_of_a_list_leads_to_the_third_one() {
  let mut app = playing_app();
  loaded(&mut app);
  player(&mut app, PlayerMessage::Next);
  assert_eq!(current_id(&app), "b");
  let effects = failed(&mut app, None, ResolveError::SignedIn);
  assert_eq!(current_id(&app), "c");
  assert!(resolve_retry_of(&effects).is_none());
  assert!(resolved(&effects).is_some());
}

#[test]
fn the_third_unplayable_track_in_a_row_stops_whatever_the_reasons() {
  let mut app = playing_app();
  failed(&mut app, None, ResolveError::SignedIn);
  failed(&mut app, None, ResolveError::Gone);
  let effects = not_found(&mut app, None);
  assert!(resolved(&effects).is_none(), "{effects:?}");
  assert_eq!(current_id(&app), "c");
  assert!(!app.player.loading);
}

#[test]
fn a_refused_connection_stops_without_a_retry_and_play_asks_again() {
  let mut app = playing_app();
  let queue: Vec<_> = app.player.queue.iter().map(|t| t.id.clone()).collect();
  let effects = failed(&mut app, None, ResolveError::Refused);
  assert_eq!(toasts(&effects), [REFUSED]);
  assert!(resolve_retry_of(&effects).is_none());
  assert!(resolved(&effects).is_none(), "{effects:?}");
  assert_eq!(current_id(&app), "a");
  assert_eq!(app.player.index, Some(0));
  let kept: Vec<_> = app.player.queue.iter().map(|t| t.id.clone()).collect();
  assert_eq!(kept, queue);
  assert!(!app.player.loading);
  assert!(!app.playback.is_playing);
  let effects = player(&mut app, PlayerMessage::TogglePlay);
  assert!(resolved(&effects).is_some(), "{effects:?}");
  assert_eq!(current_id(&app), "a");
  loaded(&mut app);
  assert!(app.playback.is_playing, "what is heard can be paused");
}

#[test]
fn next_without_a_radio_to_follow_stops_the_sound_too() {
  let mut app = app();
  app.data.autoplay = true;
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 2));
  loaded(&mut app);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(6)));
  player(&mut app, PlayerMessage::Next);
  assert!(app.playback.is_playing, "heard until the radio answers");
  let found = crate::ui::AutoplayFound {
    tracks: Vec::new(),
    continuation: None,
    seed: Some(track("c")),
  };
  let effects = player(&mut app, PlayerMessage::AutoplayReady(Box::new(found)));
  assert!(!app.playback.is_playing);
  assert!(effects.contains(&Effect::AudioPause), "{effects:?}");
}

#[test]
fn play_after_the_end_of_the_queue_is_shown_as_playing() {
  let mut app = app();
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 2));
  loaded(&mut app);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(199)));
  app.player.loading = false;
  app.playback.is_playing = false;
  app.playback.duration = None;
  let effects = player(&mut app, PlayerMessage::TogglePlay);
  assert!(resolved(&effects).is_some(), "{effects:?}");
  loaded(&mut app);
  assert!(app.playback.is_playing);
}

#[test]
fn a_connection_refused_during_a_fade_stops_the_old_track() {
  let mut app = playing_app();
  let effects = failed(&mut app, Some(5), ResolveError::Refused);
  assert!(effects.contains(&Effect::AudioPause), "{effects:?}");
  assert!(resolved(&effects).is_none());
}

#[test]
fn a_connection_refused_on_the_retry_of_a_cut_stream_leaves_play_usable() {
  let mut app = playing_app();
  loaded(&mut app);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(60)));
  let effects = audio(
    &mut app,
    AudioEvent::Error(AudioError::Source("x".to_string())),
  );
  assert!(resolved(&effects).is_some());
  failed(&mut app, None, ResolveError::Refused);
  let effects = player(&mut app, PlayerMessage::TogglePlay);
  assert!(resolved(&effects).is_some(), "{effects:?}");
}

fn toasts(effects: &[Effect]) -> Vec<&str> {
  effects
    .iter()
    .filter_map(|effect| match effect {
      Effect::Toast(text, _) => Some(text.as_str()),
      _ => None,
    })
    .collect()
}

#[test]
fn a_track_not_found_is_named_and_skipped_without_a_retry() {
  let mut app = playing_app();
  let effects = not_found(&mut app, None);
  assert_eq!(toasts(&effects), ["Not found on YouTube Music: Track a"]);
  assert!(resolve_retry_of(&effects).is_none());
  assert_eq!(current_id(&app), "b");
  assert!(resolved(&effects).is_some());
}

#[test]
fn the_third_track_not_found_in_a_row_stops() {
  let mut app = playing_app();
  not_found(&mut app, None);
  not_found(&mut app, None);
  assert_eq!(current_id(&app), "c");
  let effects = not_found(&mut app, None);
  assert_eq!(toasts(&effects), ["Not found on YouTube Music: Track c"]);
  assert!(resolved(&effects).is_none(), "{effects:?}");
  assert_eq!(current_id(&app), "c");
  assert!(!app.player.loading);
  assert!(!app.playback.is_playing);
}

#[test]
fn a_track_that_plays_restarts_the_count_of_tracks_not_found() {
  let mut app = playing_app();
  not_found(&mut app, None);
  not_found(&mut app, None);
  loaded(&mut app);
  player(&mut app, PlayerMessage::Next);
  for _ in 0..2 {
    assert!(resolved(&not_found(&mut app, None)).is_some());
  }
}

#[test]
fn a_queue_of_one_track_not_found_does_not_loop() {
  let mut app = app_with(UserData {
    favorites: tracks(&["a"]),
    autoplay: false,
    ..UserData::default()
  });
  play_first(&mut app);
  let effects = not_found(&mut app, None);
  assert!(resolved(&effects).is_none(), "{effects:?}");
  assert_eq!(toasts(&effects).len(), 1);
  assert!(!app.player.loading);
}

#[test]
fn the_last_track_not_found_follows_the_queue() {
  let mut app = app();
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 2));
  let effects = not_found(&mut app, None);
  assert_eq!(current_id(&app), "a");
  assert!(resolved(&effects).is_some());
}

#[test]
fn a_crossfade_keeps_its_fade_over_a_track_not_found_and_stops_the_old_one_at_the_end() {
  let mut app = playing_app();
  let effects = not_found(&mut app, Some(5));
  assert_eq!(resolved(&effects).map(|found| found.1), Some(Some(5)));
  assert!(!effects.contains(&Effect::AudioPause));
  not_found(&mut app, Some(5));
  let effects = not_found(&mut app, Some(5));
  assert!(effects.contains(&Effect::AudioPause), "{effects:?}");
}

fn versions_token(effects: &[Effect]) -> u64 {
  effects
    .iter()
    .find_map(|effect| match effect {
      Effect::CoreJson {
        tag: ReplyTag::Versions { token },
        ..
      } => Some(*token),
      _ => None,
    })
    .expect("search of the versions")
}

fn open_versions(app: &mut App, id: &str) -> u64 {
  let effects = ui(
    app,
    UiMessage::Track(Box::new(track(id)), TrackCommand::ChooseVersion),
  );
  versions_token(&effects)
}

fn version_reply(app: &mut App, token: u64, ids: &[&str]) {
  let found: Vec<Value> = ids
    .iter()
    .map(|id| json!({ "id": id, "title": format!("Found {id}"), "platform": "youtube" }))
    .collect();
  ui(
    app,
    UiMessage::Reply(
      ReplyTag::Versions { token },
      Ok(json!({ "success": true, "tracks": found })),
    ),
  );
}

fn version_list(app: &App) -> &VersionList {
  match &app.ui.modal {
    Some(Modal::Versions { found, .. }) => found,
    other => panic!("no version window: {other:?}"),
  }
}

#[test]
fn the_versions_window_searches_ten_results_and_drops_a_stale_reply() {
  let mut app = app();
  let effects = ui(
    &mut app,
    UiMessage::Track(Box::new(track("a")), TrackCommand::ChooseVersion),
  );
  assert!(effects.iter().any(|effect| matches!(effect, Effect::CoreJson { path: "/api/search", query, .. } if query.contains(&("limit".to_string(), "10".to_string())) && query.contains(&("q".to_string(), "Artiste a - Track a".to_string())))));
  let old = versions_token(&effects);
  assert_eq!(version_list(&app), &VersionList::Loading);
  ui(&mut app, UiMessage::ModalClose);
  version_reply(&mut app, old, &["aaaaaaaaaaa"]);
  assert_eq!(app.ui.modal, None, "a reply after closing opens nothing");
  let new = open_versions(&mut app, "b");
  version_reply(&mut app, old, &["aaaaaaaaaaa"]);
  assert_eq!(version_list(&app), &VersionList::Loading);
  version_reply(&mut app, new, &["bbbbbbbbbbb", "not a video"]);
  let VersionList::Found(found) = version_list(&app) else {
    panic!("not found")
  };
  assert_eq!(found.len(), 1);
}

#[test]
fn a_failed_search_of_versions_says_why() {
  let mut app = app();
  let token = open_versions(&mut app, "a");
  ui(
    &mut app,
    UiMessage::Reply(ReplyTag::Versions { token }, Err("offline".into())),
  );
  assert_eq!(version_list(&app), &VersionList::Failed("offline".into()));
}

#[test]
fn the_chosen_version_is_written_in_every_copy_and_survives_a_save() {
  let mut app = playing_app();
  app.data.playlists = vec![Playlist {
    id: Some("p".to_string()),
    tracks: tracks(&["a", "b"]),
    ..Playlist::default()
  }];
  app.data.sidebar_pinned_tracks = tracks(&["a"]);
  open_versions(&mut app, "a");
  let effects = ui(
    &mut app,
    UiMessage::ChooseVersion(Some("bbbbbbbbbbb".to_string())),
  );
  assert_eq!(app.ui.modal, None);
  assert!(effects.iter().any(|effect| matches!(effect, Effect::ResolveTrack { track, .. } if track.chosen_video() == Some("bbbbbbbbbbb"))), "{effects:?}");
  let saved: UserData = serde_json::from_str(&serde_json::to_string(&app.data).unwrap()).unwrap();
  for copy in [
    &saved.favorites[0],
    &saved.playlists[0].tracks[0],
    &saved.history[0],
    &saved.sidebar_pinned_tracks[0],
    &app.player.queue[0],
    app.player.current.as_ref().unwrap(),
  ] {
    assert_eq!(copy.chosen_video(), Some("bbbbbbbbbbb"));
  }
  assert_eq!(saved.favorites[1].chosen_video(), None);

  // "Automatic" clears it everywhere.
  let favorite = app.data.favorites[0].clone();
  ui(
    &mut app,
    UiMessage::Track(Box::new(favorite), TrackCommand::ChooseVersion),
  );
  ui(&mut app, UiMessage::ChooseVersion(None));
  assert_eq!(app.data.favorites[0].chosen_video(), None);
  assert_eq!(app.player.queue[0].chosen_video(), None);
}

#[test]
fn choosing_for_another_track_leaves_the_playback_alone() {
  let mut app = playing_app();
  let token = app.player.token;
  open_versions(&mut app, "b");
  let effects = ui(
    &mut app,
    UiMessage::ChooseVersion(Some("bbbbbbbbbbb".to_string())),
  );
  assert_eq!(app.player.token, token);
  assert!(resolved(&effects).is_none());
  assert_eq!(app.player.queue[1].chosen_video(), Some("bbbbbbbbbbb"));
}

#[test]
fn only_an_online_track_outside_soundcloud_offers_another_version() {
  let mut app = app();
  app.data.favorites[1].platform = Some("local".to_string());
  app.data.favorites[2].platform = Some("soundcloud".to_string());
  app.refresh_orders();
  for (row, expected) in [(0, true), (1, false), (2, false)] {
    ui(
      &mut app,
      UiMessage::RowMenu(ListId::Favorites, row, Point::ORIGIN),
    );
    let menu = app.menu.take().expect("row menu");
    let offered = menu
      .items
      .iter()
      .any(|item| item.label == "Choose another version");
    assert_eq!(offered, expected, "row {row}");
  }
}

#[test]
fn a_fresh_copy_of_the_track_plays_the_chosen_version() {
  let chosen = || {
    let mut track = track("z");
    track.set_chosen_video(Some("bbbbbbbbbbb"));
    track
  };
  for place in ["favorites", "history", "playlist"] {
    let mut app = app();
    match place {
      "favorites" => app.data.favorites.push(chosen()),
      "history" => app.data.history.push(chosen()),
      _ => app.data.playlists.push(Playlist {
        tracks: vec![chosen()],
        ..Playlist::default()
      }),
    }
    // A search result or a home card: the same track, without the choice.
    let effects = ui(
      &mut app,
      UiMessage::Track(Box::new(track("z")), TrackCommand::StartRadio),
    );
    assert!(effects.iter().any(|effect| matches!(effect, Effect::ResolveTrack { track, .. } if track.chosen_video() == Some("bbbbbbbbbbb"))), "{place}: {effects:?}");
    // The new history entry and the queue keep it for the next launch.
    for copy in [
      &app.data.history[0],
      &app.player.queue[0],
      app.player.current.as_ref().unwrap(),
    ] {
      assert_eq!(copy.chosen_video(), Some("bbbbbbbbbbb"), "{place}");
    }
  }
}

#[test]
fn a_choice_held_only_by_the_queue_is_found_again() {
  let mut app = app();
  let mut queued = track("z");
  queued.set_chosen_video(Some("bbbbbbbbbbb"));
  app.player.queue.push(queued);
  let effects = ui(
    &mut app,
    UiMessage::Track(Box::new(track("z")), TrackCommand::Share),
  );
  assert!(effects.contains(&Effect::CopyText(
    "https://www.youtube.com/watch?v=bbbbbbbbbbb".to_string()
  )));
}

#[test]
fn share_and_download_use_the_version_chosen_elsewhere() {
  let mut app = app();
  app.data.favorites[1].set_chosen_video(Some("bbbbbbbbbbb"));
  let effects = ui(
    &mut app,
    UiMessage::Track(Box::new(track("b")), TrackCommand::Share),
  );
  assert!(effects.contains(&Effect::CopyText(
    "https://www.youtube.com/watch?v=bbbbbbbbbbb".to_string()
  )));
  ui(
    &mut app,
    UiMessage::Track(Box::new(track("b")), TrackCommand::Download),
  );
  let opened = app.ui.download.track.as_ref().unwrap();
  assert_eq!(opened.chosen_video(), Some("bbbbbbbbbbb"));
}

#[test]
fn a_batch_download_uses_the_version_chosen_elsewhere() {
  let mut app = app();
  let mut heard = track("b");
  heard.set_chosen_video(Some("bbbbbbbbbbb"));
  app.data.history.push(heard);
  liked_button(&mut app, ListCommand::DownloadAll);
  let batch = app.ui.download.batch.as_ref().expect("batch");
  let copy = batch
    .tracks
    .iter()
    .find(|track| track.id.as_deref() == Some("b"))
    .unwrap();
  assert_eq!(copy.chosen_video(), Some("bbbbbbbbbbb"));
}

fn history_ids(app: &App) -> Vec<&str> {
  ids(&app.data.history)
}

#[test]
fn previous_never_comes_back_to_a_track_not_found() {
  let mut app = playing_app();
  loaded(&mut app);
  player(&mut app, PlayerMessage::Next);
  not_found(&mut app, None);
  assert_eq!(current_id(&app), "c");
  loaded(&mut app);
  assert_eq!(history_ids(&app), ["c", "a"]);
  player(&mut app, PlayerMessage::Prev);
  assert_eq!(current_id(&app), "a");
  loaded(&mut app);
  player(&mut app, PlayerMessage::Prev);
  assert_ne!(current_id(&app), "b");
}

#[test]
fn a_track_not_found_keeps_its_older_listen_in_the_history() {
  let mut app = playing_app();
  loaded(&mut app);
  let older = Track {
    played_at: Some(5),
    ..track("b")
  };
  app.data.history.push(older);
  player(&mut app, PlayerMessage::Next);
  not_found(&mut app, None);
  assert_eq!(history_ids(&app), ["c", "a", "b"]);
  assert_eq!(app.data.history[2].played_at, Some(5));
}

fn queue_app(ids: &[&str]) -> App {
  let mut app = app_with(UserData {
    favorites: tracks(ids),
    autoplay: false,
    ..UserData::default()
  });
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 0));
  loaded(&mut app);
  app
}

fn add(app: &mut App, id: &str, command: TrackCommand) -> Vec<Effect> {
  ui(app, UiMessage::Track(Box::new(track(id)), command))
}

fn step(app: &mut App) -> String {
  player(app, PlayerMessage::Next);
  current_id(app).to_string()
}

fn next_up(app: &App) -> Vec<String> {
  app
    .player
    .up_next()
    .iter()
    .map(|track| track.id.clone().unwrap())
    .collect()
}

fn prefetched(effects: &[Effect]) -> Option<String> {
  effects.iter().find_map(|effect| match effect {
    Effect::CoreJson {
      path: "/api/prefetch",
      query,
      ..
    } => query
      .iter()
      .find(|(key, _)| key == "id")
      .map(|(_, id)| id.clone()),
    _ => None,
  })
}

const EIGHT: [&str; 8] = ["a", "b", "c", "d", "e", "f", "g", "h"];

#[test]
fn in_shuffle_next_up_says_what_plays_over_several_rounds() {
  let mut app = queue_app(&EIGHT);
  app.data.toggle_block_track(&track("c"));
  player(&mut app, PlayerMessage::ToggleShuffle);
  for _ in 0..30 {
    let expected = next_up(&app).into_iter().find(|id| id != "c");
    let played = step(&mut app);
    if let Some(expected) = expected {
      assert_eq!(played, expected);
    }
  }
}

#[test]
fn in_shuffle_the_next_track_is_prefetched_and_again_when_it_changes() {
  let mut app = queue_app(&EIGHT);
  player(&mut app, PlayerMessage::ToggleShuffle);
  player(&mut app, PlayerMessage::ToggleRepeat);
  let at = |app: &mut App, secs: u64| {
    prefetched(&audio(app, AudioEvent::Position(Duration::from_secs(secs))))
  };
  assert_eq!(at(&mut app, 4), None);
  let first = next_up(&app)[0].clone();
  assert_eq!(at(&mut app, 6), Some(first));
  assert_eq!(at(&mut app, 7), None);
  add(&mut app, "q", TrackCommand::PlayNext);
  assert_eq!(at(&mut app, 8).as_deref(), Some("q"));
  add(&mut app, "r", TrackCommand::AddToQueue);
  assert_eq!(at(&mut app, 9), None);
}

#[test]
fn added_tracks_play_right_after_the_current_one_in_their_order() {
  for shuffle in [false, true] {
    let mut app = queue_app(&EIGHT);
    if shuffle {
      player(&mut app, PlayerMessage::ToggleShuffle);
    }
    for id in ["q", "r", "s"] {
      add(&mut app, id, TrackCommand::AddToQueue);
    }
    add(&mut app, "n", TrackCommand::PlayNext);
    let played: Vec<String> = (0..4).map(|_| step(&mut app)).collect();
    assert_eq!(played, ["n", "q", "r", "s"], "shuffle {shuffle}");
  }
}

#[test]
fn shuffle_on_then_off_gives_back_the_order_and_keeps_the_current_track() {
  let mut app = queue_app(&EIGHT);
  step(&mut app);
  step(&mut app);
  player(&mut app, PlayerMessage::ToggleShuffle);
  assert_eq!(current_id(&app), "c");
  assert_eq!(
    app.player.queue[app.player.index.unwrap()].id.as_deref(),
    Some("c")
  );
  player(&mut app, PlayerMessage::ToggleShuffle);
  assert_eq!(ids(&app.player.queue), EIGHT);
  assert_eq!(app.player.index, Some(2));
}

#[test]
fn shuffle_turned_on_midway_brings_no_heard_track_back_before_the_round_ends() {
  let mut app = queue_app(&EIGHT);
  step(&mut app);
  step(&mut app);
  player(&mut app, PlayerMessage::ToggleShuffle);
  let mut rest: Vec<String> = (0..5).map(|_| step(&mut app)).collect();
  rest.sort();
  assert_eq!(rest, ["d", "e", "f", "g", "h"]);
}

#[test]
fn clicking_a_queue_row_keeps_the_order_of_the_queue() {
  let mut app = queue_app(&EIGHT);
  player(&mut app, PlayerMessage::ToggleShuffle);
  let before: Vec<String> = ids(&app.player.queue)
    .iter()
    .map(ToString::to_string)
    .collect();
  ui(&mut app, UiMessage::RowActivated(ListId::Queue, 5));
  assert_eq!(ids(&app.player.queue), before);
  assert_eq!(app.player.index, Some(5));
  assert_eq!(current_id(&app), before[5]);
}

#[test]
fn a_shuffled_list_starts_on_the_clicked_track_and_keeps_every_track() {
  let mut app = queue_app(&EIGHT);
  player(&mut app, PlayerMessage::ToggleShuffle);
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 4));
  assert_eq!(app.player.index, Some(0));
  assert_eq!(current_id(&app), "e");
  let mut all = ids(&app.player.queue);
  all.sort_unstable();
  assert_eq!(all, EIGHT);
}

// ---- Gapless ----

fn position(app: &mut App, secs: u64) -> Vec<Effect> {
  audio(app, AudioEvent::Position(Duration::from_secs(secs)))
}

/// Identifier and track of the preparation asked for.
fn asked_next(effects: &[Effect]) -> Option<(u64, String)> {
  effects.iter().find_map(|effect| match effect {
    Effect::ResolveNext { id, track, .. } => Some((*id, track.id.clone().unwrap_or_default())),
    _ => None,
  })
}

fn drops_next(effects: &[Effect]) -> bool {
  effects.contains(&Effect::AudioDropNext)
}

fn next_ready(app: &mut App, id: u64, loudness: Option<f64>) -> Vec<Effect> {
  let message = PlayerMessage::NextResolved {
    id,
    result: Ok(Playable {
      source: source(),
      loudness,
    }),
  };
  player(app, message)
}

/// The first favorite playing, a second from its end, the second one handed to the engine.
fn queued_ahead(app: &mut App) -> u64 {
  play_first(app);
  loaded(app);
  let (id, next) = asked_next(&position(app, 181)).expect("preparation");
  assert_eq!(next, "b");
  let effects = next_ready(app, id, Some(-10.0));
  assert!(
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::AudioPrepareNext(..))),
    "{effects:?}"
  );
  position(app, 199);
  id
}

#[test]
fn the_next_track_is_asked_for_once_near_the_end() {
  let mut app = app();
  play_first(&mut app);
  loaded(&mut app);
  assert_eq!(asked_next(&position(&mut app, 179)), None);
  let (id, next) = asked_next(&position(&mut app, 181)).expect("preparation");
  assert_eq!(next, "b");
  assert_eq!(asked_next(&position(&mut app, 182)), None);
  let effects = next_ready(&mut app, id, Some(-10.0));
  assert!(
    effects.iter().any(|effect| matches!(
      effect,
      Effect::AudioPrepareNext(got, _, start, level)
        if *got == id && start.is_zero() && level.gain_db == -4.0 && level.measure.is_none()
    )),
    "{effects:?}"
  );
  assert_eq!(asked_next(&position(&mut app, 183)), None);
}

#[test]
fn a_late_reply_for_a_dropped_preparation_is_ignored() {
  let mut app = app();
  play_first(&mut app);
  loaded(&mut app);
  let (id, _) = asked_next(&position(&mut app, 181)).expect("preparation");
  assert!(drops_next(&ui(&mut app, UiMessage::ClearQueue)));
  assert_eq!(next_ready(&mut app, id, None), Vec::new());
}

#[test]
fn what_changes_the_follower_drops_the_prepared_track() {
  type Change = fn(&mut App) -> Vec<Effect>;
  let cases: [(&str, Change, Option<&str>); 6] = [
    (
      "removed from the queue",
      |app| {
        ui(
          app,
          UiMessage::Track(Box::new(track("b")), TrackCommand::RemoveFromQueue(1)),
        )
      },
      Some("c"),
    ),
    (
      "another one next",
      |app| add(app, "n", TrackCommand::PlayNext),
      Some("n"),
    ),
    (
      "blocked",
      |app| add(app, "b", TrackCommand::BlockTrack),
      Some("c"),
    ),
    (
      "repeat",
      |app| player(app, PlayerMessage::ToggleRepeat),
      None,
    ),
    (
      "end-of-track timer",
      |app| {
        app.update(Message::AudioPrefs(AudioMessage::Sleep(
          SleepChoice::EndOfTrack,
        )))
      },
      None,
    ),
    (
      "normalization off",
      |app| {
        app.update(Message::Settings(SettingsMessage::SetBool(
          BoolKey::Normalize,
          false,
        )))
      },
      Some("b"),
    ),
  ];
  for (name, change, follower) in cases {
    let mut app = app();
    queued_ahead(&mut app);
    let effects = change(&mut app);
    assert!(drops_next(&effects), "{name}: {effects:?}");
    let again = asked_next(&position(&mut app, 183)).map(|(_, track)| track);
    assert_eq!(again.as_deref(), follower, "{name}");
  }
}

#[test]
fn a_crossfade_turned_on_and_a_cut_drop_the_prepared_track() {
  let mut app = app();
  queued_ahead(&mut app);
  app.player.crossfade = 6;
  assert!(drops_next(&position(&mut app, 182)));
  app.player.crossfade = 0;
  assert!(asked_next(&position(&mut app, 183)).is_some());

  // A cut saved for the current track ends it first.
  app.data.track_trims.insert(
    track("a").canonical_id("ytmusic"),
    json!({ "start": 0, "end": 190 }),
  );
  assert!(drops_next(&position(&mut app, 184)));
  assert_eq!(asked_next(&position(&mut app, 185)), None);
}

#[test]
fn another_version_of_the_next_track_drops_the_prepared_one() {
  let mut app = app();
  queued_ahead(&mut app);
  app.player.queue[1].set_chosen_video(Some("bbbbbbbbbbb"));
  assert!(drops_next(&position(&mut app, 199)));
  let effects = position(&mut app, 199);
  assert!(effects.iter().any(|effect| matches!(
    effect,
    Effect::ResolveNext { track, .. } if track.chosen_video() == Some("bbbbbbbbbbb")
  )));
}

#[test]
fn the_next_track_starts_at_its_cut() {
  let mut app = app();
  app.data.track_trims.insert(
    track("b").canonical_id("ytmusic"),
    json!({ "start": 7, "end": 150 }),
  );
  play_first(&mut app);
  loaded(&mut app);
  let (id, _) = asked_next(&position(&mut app, 181)).expect("preparation");
  let effects = next_ready(&mut app, id, None);
  assert!(
    effects.iter().any(|effect| matches!(
      effect,
      Effect::AudioPrepareNext(_, _, start, _) if *start == Duration::from_secs(7)
    )),
    "{effects:?}"
  );
}

#[test]
fn shuffle_drops_the_prepared_track_only_when_another_follows() {
  let mut app = app_with(UserData {
    favorites: numbered(40),
    autoplay: false,
    ..UserData::default()
  });
  play_first(&mut app);
  loaded(&mut app);
  let (id, next) = asked_next(&position(&mut app, 181)).expect("preparation");
  next_ready(&mut app, id, None);
  let effects = player(&mut app, PlayerMessage::ToggleShuffle);
  let now = app
    .player
    .upcoming(&|_| false)
    .and_then(|track| track.id.clone());
  assert_eq!(
    drops_next(&effects),
    now.as_deref() != Some(next.as_str()),
    "{effects:?}"
  );
}

#[test]
fn an_advance_moves_to_the_prepared_track_without_a_load() {
  let mut app = app();
  let id = queued_ahead(&mut app);
  let effects = audio(&mut app, AudioEvent::Advanced { id });
  assert_eq!(current_id(&app), "b");
  assert!(app.player.loading);
  assert_eq!(resolved(&effects), None);
  assert!(!effects.contains(&Effect::AudioPause), "{effects:?}");
  assert!(!drops_next(&effects), "{effects:?}");
  assert_eq!(app.data.history[0].id.as_deref(), Some("b"));
  loaded(&mut app);
  assert!(app.playback.is_playing);
  assert_eq!(app.track_gain_db(), -4.0);
  let (_, next) = asked_next(&position(&mut app, 181)).expect("preparation");
  assert_eq!(next, "c");
}

#[test]
fn an_advance_while_paused_stays_paused() {
  let mut app = app();
  let id = queued_ahead(&mut app);
  player(&mut app, PlayerMessage::TogglePlay);
  audio(&mut app, AudioEvent::Advanced { id });
  loaded(&mut app);
  assert_eq!(current_id(&app), "b");
  assert!(!app.playback.is_playing);
  let effects = player(&mut app, PlayerMessage::TogglePlay);
  assert!(effects.contains(&Effect::AudioPlay), "{effects:?}");
  // The next load says "playing" again.
  player(&mut app, PlayerMessage::Next);
  loaded(&mut app);
  assert!(app.playback.is_playing);
}

#[test]
fn an_advance_to_a_track_no_longer_wanted_is_paused_over() {
  let mut app = app();
  let id = queued_ahead(&mut app);
  let effects = audio(&mut app, AudioEvent::Advanced { id: id + 100 });
  assert_eq!(effects.first(), Some(&Effect::AudioPause));
  assert_eq!(current_id(&app), "b");
  assert!(resolved(&effects).is_some(), "{effects:?}");
}

#[test]
fn an_advance_after_the_queue_was_emptied_is_paused_over() {
  let mut app = app();
  let id = queued_ahead(&mut app);
  assert!(drops_next(&ui(&mut app, UiMessage::ClearQueue)));
  let effects = audio(&mut app, AudioEvent::Advanced { id });
  assert_eq!(effects.first(), Some(&Effect::AudioPause));
  assert_eq!(resolved(&effects), None);
  assert!(!app.playback.is_playing);
  // Play reloads the track shown, not the one the engine holds.
  let effects = player(&mut app, PlayerMessage::TogglePlay);
  assert!(resolved(&effects).is_some(), "{effects:?}");
}

#[test]
fn an_advance_long_before_the_end_resumes_the_same_track() {
  let mut app = app();
  let id = queued_ahead(&mut app);
  position(&mut app, 170);
  let effects = audio(&mut app, AudioEvent::Advanced { id });
  assert_eq!(effects.first(), Some(&Effect::AudioPause));
  assert_eq!(current_id(&app), "a");
  assert_eq!(
    resolved(&effects).map(|r| r.2),
    Some(Duration::from_secs(170))
  );
}

#[test]
fn an_advance_during_a_load_is_ignored() {
  let mut app = app();
  let id = queued_ahead(&mut app);
  assert!(drops_next(&player(&mut app, PlayerMessage::Next)));
  assert_eq!(audio(&mut app, AudioEvent::Advanced { id }), Vec::new());
}

#[test]
fn a_failed_preparation_shows_nothing_and_the_end_goes_on() {
  let mut app = app();
  play_first(&mut app);
  loaded(&mut app);
  let (id, _) = asked_next(&position(&mut app, 181)).expect("preparation");
  let message = PlayerMessage::NextResolved {
    id,
    result: Err("raison".into()),
  };
  assert_eq!(player(&mut app, message), Vec::new());
  assert_eq!(asked_next(&position(&mut app, 190)), None);
  let effects = audio(&mut app, AudioEvent::Ended);
  assert_eq!(current_id(&app), "b");
  assert!(resolved(&effects).is_some());
}

#[test]
fn the_last_track_of_the_queue_prepares_nothing() {
  let mut app = app();
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 2));
  loaded(&mut app);
  assert_eq!(asked_next(&position(&mut app, 190)), None);
}

#[test]
fn a_live_stream_prepares_nothing() {
  let mut app = app();
  play_first(&mut app);
  audio(
    &mut app,
    AudioEvent::Loaded {
      duration: None,
      sample_rate: 48_000,
    },
  );
  assert_eq!(asked_next(&position(&mut app, 190)), None);
}

#[test]
fn a_device_change_prepares_the_next_track_again() {
  let mut app = app();
  queued_ahead(&mut app);
  let effects = audio(&mut app, AudioEvent::DeviceChanged("x".into()));
  assert!(drops_next(&effects), "{effects:?}");
  assert!(asked_next(&position(&mut app, 183)).is_some());
}

#[test]
fn each_track_of_a_gapless_change_is_counted_once() {
  let mut app = app();
  play_first(&mut app);
  loaded(&mut app);
  let mut asked = None;
  for secs in 1..=199 {
    let effects = position(&mut app, secs);
    if let Some((id, _)) = asked_next(&effects) {
      next_ready(&mut app, id, None);
      asked = Some(id);
    }
  }
  let id = asked.expect("preparation");
  audio(&mut app, AudioEvent::Advanced { id });
  loaded(&mut app);
  for secs in 1..=170 {
    position(&mut app, secs);
  }
  assert_eq!(current_id(&app), "b");
  let plays: u64 = app.stats.tracks.values().map(|stat| stat.plays).sum();
  assert_eq!(app.stats.tracks.len(), 2);
  assert_eq!(plays, 2);
}

fn vocal_button(app: &mut App) -> Vec<Effect> {
  app.update(Message::Lyrics(LyricsMessage::Tvk(
    TvkMessage::ToggleVocals,
  )))
}

/// What the engine is told about the vocals.
fn vocals(effects: &[Effect]) -> Vec<bool> {
  effects
    .iter()
    .filter_map(|effect| match effect {
      Effect::AudioVocals(lowered) => Some(*lowered),
      _ => None,
    })
    .collect()
}

/// The first favorite playing with its vocals lowered.
fn singing() -> App {
  let mut app = app();
  play_first(&mut app);
  loaded(&mut app);
  app.lyrics.tvk_open = true;
  assert_eq!(vocals(&vocal_button(&mut app)), [true]);
  app
}

#[test]
fn the_vocal_button_tells_the_engine_and_saves_nothing() {
  let mut app = app();
  assert_eq!(vocal_button(&mut app), Vec::new(), "nothing playing");
  play_first(&mut app);
  loaded(&mut app);
  let settings = app.settings.clone();
  assert_eq!(vocal_button(&mut app), [Effect::AudioVocals(true)]);
  assert!(app.lyrics.vocals_lowered.is_some());
  assert_eq!(vocal_button(&mut app), [Effect::AudioVocals(false)]);
  assert!(app.lyrics.vocals_lowered.is_none());
  assert_eq!(app.settings, settings);
}

#[test]
fn another_track_gets_its_vocals_back() {
  type Start = fn(&mut App) -> Vec<Effect>;
  let starts: [(&str, Start); 4] = [
    ("next", |app| player(app, PlayerMessage::Next)),
    ("click", |app| {
      ui(app, UiMessage::RowActivated(ListId::Favorites, 2))
    }),
    ("end", |app| {
      audio(app, AudioEvent::Position(Duration::from_secs(199)));
      audio(app, AudioEvent::Ended)
    }),
    ("crossfade", |app| {
      app.player.crossfade = 6;
      audio(app, AudioEvent::Position(Duration::from_secs(194)))
    }),
  ];
  for (name, start) in starts {
    let mut app = singing();
    let effects = start(&mut app);
    assert_ne!(current_id(&app), "a", "{name}");
    assert_eq!(vocals(&effects), [false], "{name}");
    assert!(app.lyrics.vocals_lowered.is_none(), "{name}");
    assert_eq!(
      vocals(&player(&mut app, PlayerMessage::Next)),
      Vec::<bool>::new(),
      "{name}"
    );
  }
}

#[test]
fn a_gapless_advance_brings_the_vocals_back() {
  let mut app = app();
  let id = queued_ahead(&mut app);
  vocal_button(&mut app);
  let effects = audio(&mut app, AudioEvent::Advanced { id });
  assert_eq!(current_id(&app), "b");
  assert_eq!(vocals(&effects), [false]);
}

#[test]
fn the_same_track_again_keeps_the_vocals_lowered() {
  let mut app = singing();
  let effects = ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 0));
  assert_eq!(vocals(&effects), Vec::<bool>::new(), "clicked again");
  loaded(&mut app);
  player(&mut app, PlayerMessage::ToggleRepeat);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(199)));
  let effects = audio(&mut app, AudioEvent::Ended);
  assert_eq!(current_id(&app), "a");
  assert_eq!(vocals(&effects), Vec::<bool>::new(), "repeated");
  assert!(app.lyrics.vocals_lowered.is_some());
}

#[test]
fn closing_the_karaoke_brings_the_vocals_back() {
  let mut app = singing();
  let effects = app.update(Message::Lyrics(LyricsMessage::CloseTvk));
  assert_eq!(effects, [Effect::AudioVocals(false)]);
  let effects = app.update(Message::Lyrics(LyricsMessage::CloseTvk));
  assert_eq!(effects, Vec::new(), "told once");
  let mut app = singing();
  assert_eq!(app.update(Message::Escape), [Effect::AudioVocals(false)]);
}

#[test]
fn a_mono_track_switches_the_button_off_and_says_why() {
  let mut app = singing();
  let effects = audio(&mut app, AudioEvent::VocalsMono);
  assert_eq!(
    effects,
    [
      Effect::AudioVocals(false),
      toast_effect("This track is in mono: its vocals cannot be lowered")
    ]
  );
  assert!(app.lyrics.vocals_lowered.is_none());
  assert_eq!(audio(&mut app, AudioEvent::VocalsMono), Vec::new());
}

/// An absolute path of this system.
fn absolute(path: &str) -> PathBuf {
  PathBuf::from(format!("{}{path}", if cfg!(windows) { "C:" } else { "" }))
}

/// The folders of the reading that ends `effects`.
fn read_folders(effects: &[Effect]) -> &[PathBuf] {
  match effects.last() {
    Some(Effect::ScanFolders { folders, .. }) => folders,
    _ => panic!("{effects:?}"),
  }
}

#[test]
fn a_picked_folder_is_saved_before_it_is_read() {
  let mut app = app();
  let picked = vec![absolute("/music")];
  let effects = ui(&mut app, UiMessage::LocalPicked(picked.clone(), true));
  assert!(matches!(effects[0], Effect::ScheduleSave(_)), "{effects:?}");
  assert_eq!(read_folders(&effects), picked);
  assert_eq!(app.data.local_folders.len(), 1);
  // Picked files are not a followed folder.
  ui(
    &mut app,
    UiMessage::LocalPicked(vec![absolute("/other/a.mp3")], false),
  );
  assert_eq!(app.data.local_folders.len(), 1);
}

#[test]
fn a_dropped_folder_is_followed_too() {
  let mut app = app();
  let (folders, files) = (vec![absolute("/music")], vec![absolute("/a.mp3")]);
  let effects = ui(
    &mut app,
    UiMessage::DroppedSorted(folders.clone(), files.clone()),
  );
  assert!(matches!(effects[0], Effect::ScheduleSave(_)), "{effects:?}");
  assert!(effects.contains(&Effect::ScanLocal(files)), "{effects:?}");
  assert_eq!(read_folders(&effects), folders);
  assert_eq!(app.data.local_folders.len(), 1);
}

/// 2026-12-29 at 08:00 in Paris, plus `seconds`.
fn at(app: &mut App, seconds: i64) {
  app.clock = Clock::fixed(1_798_527_600_000 + seconds * 1000, 60);
}

/// Hears the current track, one second per second, from `from` on the clock.
fn hear(app: &mut App, from: i64, seconds: std::ops::RangeInclusive<u64>) {
  loaded(app);
  for (after, second) in (from..).zip(seconds) {
    at(app, after);
    audio(app, AudioEvent::Position(Duration::from_secs(second)));
  }
}

/// Track, seconds heard and end of each closed listen.
fn closed(app: &App) -> Vec<(String, u32, End)> {
  app
    .told
    .iter()
    .filter_map(|told| match told {
      Told::Closed(heard, end) => Some((
        heard.track.id.clone().unwrap_or_default(),
        heard.seconds.round() as u32,
        *end,
      )),
      Told::Counted(_) => None,
    })
    .collect()
}

fn one(id: &str, seconds: u32, end: End) -> Vec<(String, u32, End)> {
  vec![(id.to_string(), seconds, end)]
}

fn close_app(app: &mut App) {
  app.update(Message::CloseStateKnown {
    is_maximized: false,
    is_full_screen: false,
  });
}

#[test]
fn a_listen_is_told_once_when_it_counts() {
  let mut app = app();
  play_first(&mut app);
  hear(&mut app, 0, 0..=29);
  assert_eq!(app.told, []);
  hear(&mut app, 30, 29..=120);
  assert_eq!(app.told, [Told::Counted("a".to_string())]);
}

#[test]
fn a_closed_listen_knows_its_track_its_seconds_and_its_time() {
  let mut app = app();
  play_first(&mut app);
  hear(&mut app, 0, 0..=10);
  // Paused for an hour, then heard to 20 s.
  player(&mut app, PlayerMessage::TogglePlay);
  at(&mut app, 3600);
  player(&mut app, PlayerMessage::TogglePlay);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(10)));
  hear(&mut app, 3601, 11..=20);
  // The silence after the last sound is not part of it.
  at(&mut app, 9000);
  player(&mut app, PlayerMessage::Next);
  let [Told::Closed(heard, End::Next)] = app.told.as_slice() else {
    panic!("{:?}", app.told);
  };
  assert_eq!(heard.track.id.as_deref(), Some("a"));
  assert_eq!(heard.track.duration, Some(200.0));
  assert_eq!(
    heard.start,
    Moment {
      ms: 1_798_527_600_000,
      offset_minutes: 60
    }
  );
  assert_eq!(heard.until_ms - heard.start.ms, 3_610_000);
  assert_eq!(heard.seconds, 20.0);
}

#[test]
fn a_closed_listen_carries_the_length_the_engine_measured() {
  let mut app = app();
  // A length of the metadata that is only a default.
  app.data.favorites[0].duration = Some(180.0);
  play_first(&mut app);
  audio(
    &mut app,
    AudioEvent::Loaded {
      duration: Some(Duration::from_secs(240)),
      sample_rate: 48_000,
    },
  );
  for second in 0..=10 {
    audio(&mut app, AudioEvent::Position(Duration::from_secs(second)));
  }
  player(&mut app, PlayerMessage::Next);
  let [Told::Closed(heard, End::Next)] = app.told.as_slice() else {
    panic!("{:?}", app.told);
  };
  assert_eq!(heard.track.duration, Some(180.0));
  assert_eq!(heard.duration, 240.0);
}

#[test]
fn a_length_the_engine_does_not_know_is_not_taken_from_the_metadata() {
  let mut app = app();
  play_first(&mut app);
  audio(
    &mut app,
    AudioEvent::Loaded {
      duration: None,
      sample_rate: 48_000,
    },
  );
  for second in 0..=10 {
    audio(&mut app, AudioEvent::Position(Duration::from_secs(second)));
  }
  player(&mut app, PlayerMessage::Next);
  let [Told::Closed(heard, End::Next)] = app.told.as_slice() else {
    panic!("{:?}", app.told);
  };
  assert_eq!(heard.duration, 0.0);
}

#[test]
fn each_way_of_leaving_a_track_says_why() {
  type Leave = fn(&mut App);
  let ways: [(&str, Leave, End); 8] = [
    (
      "next",
      |app| drop(player(app, PlayerMessage::Next)),
      End::Next,
    ),
    (
      "natural end",
      |app| drop(audio(app, AudioEvent::Ended)),
      End::Ended,
    ),
    (
      "repeat",
      |app| {
        player(app, PlayerMessage::ToggleRepeat);
        audio(app, AudioEvent::Ended);
      },
      End::Ended,
    ),
    (
      "cleared queue",
      |app| {
        ui(app, UiMessage::ClearQueue);
        audio(app, AudioEvent::Ended);
      },
      End::Ended,
    ),
    (
      "another row",
      |app| drop(ui(app, UiMessage::RowActivated(ListId::Favorites, 2))),
      End::Other,
    ),
    (
      "error, then next",
      |app| {
        audio(app, AudioEvent::Error(AudioError::Stopped));
        player(app, PlayerMessage::Next);
      },
      End::Error,
    ),
    ("quit", close_app, End::Stop),
    (
      "played again from its end",
      |app| {
        app.playback.is_playing = false;
        player(app, PlayerMessage::TogglePlay);
      },
      End::Ended,
    ),
  ];
  for (name, leave, end) in ways {
    let mut app = app();
    play_first(&mut app);
    hear(&mut app, 0, 0..=200);
    app.told.clear();
    leave(&mut app);
    assert_eq!(closed(&app), one("a", 200, end), "{name}");
    // Whatever follows, the same listen is not told again.
    close_app(&mut app);
    assert_eq!(closed(&app), one("a", 200, end), "{name}, then quit");
  }
}

#[test]
fn a_crossfade_closes_the_track_as_heard_to_its_end() {
  let mut app = app();
  app.player.crossfade = 6;
  play_first(&mut app);
  hear(&mut app, 0, 0..=194);
  assert_eq!(current_id(&app), "b");
  assert_eq!(closed(&app), one("a", 194, End::Ended));
}

#[test]
fn a_track_that_never_sounded_is_not_told() {
  let mut app = app();
  play_first(&mut app);
  player(&mut app, PlayerMessage::Next);
  loaded(&mut app);
  player(&mut app, PlayerMessage::Next);
  close_app(&mut app);
  assert_eq!(app.told, []);
}

#[test]
fn a_stream_resolved_again_stays_the_same_listen() {
  let mut app = app();
  play_first(&mut app);
  hear(&mut app, 0, 0..=50);
  audio(
    &mut app,
    AudioEvent::Error(AudioError::Source("x".to_string())),
  );
  hear(&mut app, 60, 50..=80);
  player(&mut app, PlayerMessage::Next);
  assert_eq!(closed(&app), one("a", 80, End::Next));
}

#[test]
fn next_with_nothing_after_pauses_the_listen_without_closing_it() {
  let mut app = app();
  play_first(&mut app);
  hear(&mut app, 0, 0..=40);
  ui(&mut app, UiMessage::ClearQueue);
  player(&mut app, PlayerMessage::Next);
  assert!(!app.playback.is_playing);
  assert_eq!(closed(&app), []);
  player(&mut app, PlayerMessage::TogglePlay);
  hear(&mut app, 100, 40..=60);
  close_app(&mut app);
  assert_eq!(closed(&app), one("a", 60, End::Stop));
}

#[test]
fn a_track_heard_to_its_end_while_next_waits_for_the_radio_is_ended() {
  let mut app = app();
  app.start_track_radio(track("a"));
  hear(&mut app, 0, 0..=40);
  player(&mut app, PlayerMessage::Next);
  assert!(app.ui.radio_waiting && app.playback.is_playing);
  hear(&mut app, 41, 40..=60);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(199)));
  audio(&mut app, AudioEvent::Ended);
  assert_eq!(closed(&app), one("a", 60, End::Ended));
}

#[test]
fn the_dates_written_follow_the_clock_of_the_application() {
  let mut app = app();
  // 2026-07-31 at 23:30 UTC: already August two hours further east.
  app.clock = Clock::fixed(1_785_540_600_000, 120);
  assert_eq!(app.today(), "2026-08-01");
  play_first(&mut app);
  loaded(&mut app);
  listen(&mut app, 0..=40);
  assert_eq!(app.data.history[0].played_at, Some(1_785_540_600_000));
  assert_eq!(
    app.stats.tracks.values().next().map(|stat| stat.last),
    Some(1_785_540_600_000)
  );
  let august = crate::listen_months::MonthKey::new(2026, 8).unwrap();
  assert_eq!(app.months.months.keys().collect::<Vec<_>>(), [&august]);
  app.clock = Clock::fixed(1_785_540_600_000, 0);
  assert_eq!(app.today(), "2026-07-31");
}

#[test]
fn a_cut_stream_that_cannot_be_resolved_again_ends_on_an_error() {
  let mut app = app();
  play_first(&mut app);
  hear(&mut app, 0, 0..=90);
  audio(&mut app, AudioEvent::Ended);
  assert_eq!(closed(&app), [], "the stream was cut: the rest is asked");
  let message = PlayerMessage::Resolved {
    token: app.player.token,
    start: Duration::from_secs(90),
    crossfade: None,
    result: Err(ResolveError::Gone),
  };
  player(&mut app, message);
  assert_eq!(current_id(&app), "b");
  assert_eq!(closed(&app), one("a", 90, End::Error));
}

#[test]
fn next_still_waiting_for_the_radio_is_next_after_a_pause() {
  let mut app = app();
  app.start_track_radio(track("a"));
  hear(&mut app, 0, 0..=20);
  player(&mut app, PlayerMessage::Next);
  player(&mut app, PlayerMessage::TogglePlay);
  player(&mut app, PlayerMessage::TogglePlay);
  let generation = app.player.radio_gen;
  app.radio_reply(
    Ok(json!({ "tracks": [{ "id": "n", "title": "New", "artist": "One", "duration": 200 }] })),
    generation,
  );
  assert_eq!(current_id(&app), "n");
  assert_eq!(closed(&app), one("a", 20, End::Next));
}

#[test]
fn a_trimmed_track_stopped_by_the_sleep_timer_was_heard_to_its_end() {
  let mut app = app();
  play_first(&mut app);
  let id = track("a").canonical_id("ytmusic");
  app
    .data
    .track_trims
    .insert(id, json!({ "start": 0, "end": 50 }));
  app.ui.audio.sleep = SleepTimer::EndOfTrack;
  hear(&mut app, 0, 0..=50);
  assert!(!app.playback.is_playing);
  close_app(&mut app);
  assert_eq!(closed(&app), one("a", 50, End::Ended));
}

#[test]
fn a_clock_set_back_never_ends_a_listen_before_its_start() {
  let mut app = app();
  play_first(&mut app);
  hear(&mut app, 0, 0..=20);
  hear(&mut app, -3600, 20..=40);
  player(&mut app, PlayerMessage::Next);
  let Some(Told::Closed(heard, _)) = app.told.last() else {
    panic!("{:?}", app.told);
  };
  assert_eq!(heard.until_ms - heard.start.ms, 20_000);
}

#[test]
fn a_refused_connection_ends_a_cut_track_on_an_error() {
  let mut app = app();
  play_first(&mut app);
  hear(&mut app, 0, 0..=90);
  audio(&mut app, AudioEvent::Ended);
  let message = PlayerMessage::Resolved {
    token: app.player.token,
    start: Duration::from_secs(90),
    crossfade: None,
    result: Err(ResolveError::Refused),
  };
  player(&mut app, message);
  assert_eq!(current_id(&app), "a");
  assert_eq!(closed(&app), one("a", 90, End::Error));
}

fn asked(app: &App) -> (Origin, bool) {
  (app.player.asked.origin, app.player.asked.picked)
}

/// The end of the current track, then what the next one was asked for.
fn after_next(app: &mut App) -> (Origin, bool) {
  player(app, PlayerMessage::Next);
  asked(app)
}

fn radio_page(app: &mut App, ids: &[&str]) {
  let generation = app.player.radio_gen;
  let tracks: Vec<Value> = ids
    .iter()
    .map(|id| json!({ "id": id, "title": format!("Song {id}"), "artist": "One", "duration": 200 }))
    .collect();
  app.radio_reply(Ok(json!({ "tracks": tracks })), generation);
}

#[test]
fn a_clicked_title_is_picked_and_the_rest_of_its_list_is_not() {
  let mut app = app();
  play_first(&mut app);
  assert_eq!(asked(&app), (Origin::List, true));
  assert_eq!(after_next(&mut app), (Origin::List, false));
}

#[test]
fn play_and_shuffle_choose_the_list_and_not_its_first_song() {
  for (shuffle, origin) in [(false, Origin::List), (true, Origin::Shuffle)] {
    let mut app = app();
    app.play_all(tracks(&["a", "b", "c"]), "favorites".into(), shuffle);
    assert_eq!(asked(&app), (origin, false));
    assert_eq!(after_next(&mut app), (origin, false));
  }
}

#[test]
fn one_song_queued_by_hand_is_picked_when_it_plays_and_several_are_not() {
  for next in [true, false] {
    let mut app = app();
    play_first(&mut app);
    app.queue_by_hand(tracks(&["x"]), next);
    player(&mut app, PlayerMessage::Next);
    if !next {
      assert_eq!(current_id(&app), "x");
    }
    assert_eq!(asked(&app), (Origin::List, true), "next: {next}");

    let mut app = self::app();
    play_first(&mut app);
    app.queue_by_hand(tracks(&["x", "y"]), next);
    assert_eq!(after_next(&mut app), (Origin::List, false), "next: {next}");
  }
  let mut app = app();
  app.queue_by_hand(tracks(&["x"]), false);
  assert_eq!(asked(&app), (Origin::List, true), "nothing was playing");
}

#[test]
fn a_song_asked_alone_is_chosen_and_its_radio_is_radio() {
  let mut app = app();
  app.start_track_radio(track("a"));
  assert_eq!(asked(&app), (Origin::Chosen, true));
  radio_page(&mut app, &["n", "m"]);
  assert_eq!(after_next(&mut app), (Origin::Radio, false));

  let mut app = self::app();
  app.play_alone(track("a"));
  assert_eq!(asked(&app), (Origin::Chosen, true));
}

#[test]
fn the_radio_of_an_artist_is_radio_from_its_first_song() {
  let mut app = app();
  let mut seed = track("a");
  seed
    .extra
    .insert(crate::update::RADIO_ID.into(), "RDAO".into());
  app.start_track_radio(seed);
  assert_eq!(asked(&app), (Origin::Radio, false));
}

#[test]
fn a_song_of_the_for_you_row_is_for_you_and_what_follows_is_its_radio() {
  let mut app = app();
  set_row(&mut app, &["r", "s"]);
  ui(&mut app, UiMessage::RowActivated(ListId::SongMixes, 0));
  assert_eq!(asked(&app), (Origin::ForYou, true));
  radio_page(&mut app, &["n"]);
  assert_eq!(after_next(&mut app), (Origin::Radio, false));
}

#[test]
fn play_without_a_song_and_the_for_you_radio_are_for_you_and_picked_by_nobody() {
  for message in [PlayerMessage::TogglePlay, PlayerMessage::PlayMyWave] {
    let mut app = app();
    set_row(&mut app, &["r", "s"]);
    player(&mut app, message);
    assert_eq!(asked(&app), (Origin::ForYou, false));
    assert_eq!(after_next(&mut app), (Origin::ForYou, false));
    radio_page(&mut app, &["n"]);
    assert_eq!(
      after_next(&mut app),
      (Origin::ForYou, false),
      "a later page"
    );
  }
}

#[test]
fn what_autoplay_adds_and_what_follows_it_is_autoplay() {
  let mut app = app();
  app.data.autoplay = true;
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 2));
  loaded(&mut app);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(199)));
  audio(&mut app, AudioEvent::Ended);
  player(
    &mut app,
    PlayerMessage::AutoplayReady(tracks(&["x"]).into()),
  );
  assert_eq!(current_id(&app), "x");
  assert_eq!(asked(&app), (Origin::Autoplay, false));
  radio_page(&mut app, &["n"]);
  assert_eq!(after_next(&mut app), (Origin::Autoplay, false));
}

#[test]
fn a_daily_mix_is_mix_whether_played_or_clicked_in_its_page() {
  let mut app = app();
  app.data.daily_mixes = Some(DailyMixes {
    mixes: vec![DailyMix {
      tracks: tracks(&["m", "n"]),
      ..DailyMix::default()
    }],
    ..DailyMixes::default()
  });
  ui(&mut app, UiMessage::PlayMix(0));
  assert_eq!(asked(&app), (Origin::Mix, false));
  ui(&mut app, UiMessage::OpenMix(0));
  ui(&mut app, UiMessage::RowActivated(ListId::Album, 1));
  assert_eq!(asked(&app), (Origin::Mix, true));
  assert_eq!(after_next(&mut app), (Origin::Mix, false));
}

#[test]
fn a_click_in_the_queue_keeps_the_origin_of_the_place_and_previous_picks_nothing() {
  let mut app = app();
  app.play_all(tracks(&["a", "b", "c"]), "favorites".into(), false);
  app.data.shuffle = false;
  ui(&mut app, UiMessage::RowActivated(ListId::Queue, 2));
  assert_eq!(asked(&app), (Origin::List, true));
  player(&mut app, PlayerMessage::Prev);
  assert_eq!(current_id(&app), "a");
  assert_eq!(asked(&app), (Origin::List, false));

  let mut app = self::app();
  set_row(&mut app, &["r", "s"]);
  player(&mut app, PlayerMessage::PlayMyWave);
  player(&mut app, PlayerMessage::Next);
  player(&mut app, PlayerMessage::Prev);
  assert_eq!(asked(&app), (Origin::ForYou, false));
}

#[test]
fn a_track_on_repeat_keeps_what_it_was_asked_for() {
  let mut app = app();
  play_first(&mut app);
  player(&mut app, PlayerMessage::ToggleRepeat);
  loaded(&mut app);
  audio(&mut app, AudioEvent::Position(Duration::from_secs(199)));
  audio(&mut app, AudioEvent::Ended);
  assert_eq!(asked(&app), (Origin::List, true));
}

#[test]
fn a_shuffle_moves_each_origin_with_its_place() {
  let mut app = app();
  play_first(&mut app);
  app.queue_by_hand(tracks(&["x"]), true);
  player(&mut app, PlayerMessage::ToggleShuffle);
  player(&mut app, PlayerMessage::Next);
  assert_eq!(current_id(&app), "x");
  assert_eq!(asked(&app), (Origin::List, true));
  assert_eq!(after_next(&mut app), (Origin::List, false));
}

#[test]
fn a_cleared_queue_given_back_after_another_song_keeps_its_origins() {
  let mut app = app();
  set_row(&mut app, &["r", "s", "t"]);
  player(&mut app, PlayerMessage::PlayMyWave);
  let saved = app.player.clear_queue();
  app.play_alone(track("z"));
  assert!(!app.player.restore_queue(saved));
  assert_eq!(after_next(&mut app), (Origin::ForYou, false));
}

/// An app whose sources of gestures are set by the test.
fn watched() -> (App, Arc<Fake>) {
  let fake = Arc::new(Fake::default());
  let mut app = app();
  app.gestures = Gestures::new(fake.clone());
  (app, fake)
}

fn last_heard(app: &App) -> &crate::listen_stats::Heard {
  let Some(Told::Closed(heard, _)) = app.told.last() else {
    panic!("{:?}", app.told);
  };
  heard
}

#[test]
fn a_closed_listen_knows_what_it_was_asked_for_and_who_was_there() {
  let (mut app, fake) = watched();
  play_first(&mut app);
  fake.input(Some(120));
  hear(&mut app, 0, 0..=5);
  fake.input(Some(7));
  hear(&mut app, 6, 6..=25);
  // Read while it played, not at the end.
  fake.input(Some(0));
  at(&mut app, 500);
  player(&mut app, PlayerMessage::Next);
  let heard = last_heard(&app);
  assert_eq!(heard.asked, Asked::picked(Origin::List));
  assert_eq!(heard.idle_start, Some(120));
  assert_eq!(heard.idle_end, Some(7));
  assert!(!heard.muted && !heard.kept);
}

#[test]
fn the_gestures_are_read_at_the_first_sound_then_every_ten_seconds_at_most() {
  let (mut app, fake) = watched();
  play_first(&mut app);
  loaded(&mut app);
  assert_eq!(fake.reads.load(Ordering::Relaxed), 0, "nothing sounds yet");
  hear(&mut app, 0, 0..=1);
  assert_eq!(fake.reads.load(Ordering::Relaxed), 1);
  hear(&mut app, 2, 2..=31);
  assert_eq!(fake.reads.load(Ordering::Relaxed), 4);
  // Paused: no position, no reading.
  player(&mut app, PlayerMessage::TogglePlay);
  at(&mut app, 4_000);
  player(&mut app, PlayerMessage::Next);
  assert_eq!(fake.reads.load(Ordering::Relaxed), 4);
}

#[test]
fn a_listen_with_the_sound_off_says_so() {
  let ways: [fn(&mut App); 2] = [
    |app| drop(player(app, PlayerMessage::ToggleMute)),
    |app| drop(player(app, PlayerMessage::Volume(0.0))),
  ];
  for off in ways {
    let (mut app, _fake) = watched();
    play_first(&mut app);
    off(&mut app);
    hear(&mut app, 0, 0..=10);
    player(&mut app, PlayerMessage::Next);
    assert!(last_heard(&app).muted);
  }
}

#[test]
fn sharing_or_adding_to_a_playlist_the_song_that_plays_keeps_it() {
  let share: fn(&mut App) = |app| {
    let current = app.player.current.clone().unwrap();
    ui(
      app,
      UiMessage::Track(Box::new(current), TrackCommand::Share),
    );
  };
  let picture: fn(&mut App) = |app| {
    let current = app.player.current.clone().unwrap();
    ui(
      app,
      UiMessage::Track(Box::new(current), TrackCommand::ShareImage),
    );
  };
  let add: fn(&mut App) = |app| {
    let current = app.player.current.clone().unwrap();
    app.data.playlists.push(Playlist {
      id: Some("p".to_string()),
      ..Playlist::default()
    });
    ui(
      app,
      UiMessage::Track(Box::new(current), TrackCommand::AddToPlaylist),
    );
    ui(app, UiMessage::ModalChoose("p".to_string()));
  };
  for (name, keep) in [("link", share), ("picture", picture), ("playlist", add)] {
    let (mut app, _fake) = watched();
    play_first(&mut app);
    hear(&mut app, 0, 0..=10);
    app.playback.is_playing = true;
    keep(&mut app);
    player(&mut app, PlayerMessage::Next);
    assert!(last_heard(&app).kept, "{name}");

    let (mut app, _fake) = watched();
    play_first(&mut app);
    hear(&mut app, 0, 0..=10);
    player(&mut app, PlayerMessage::TogglePlay);
    keep(&mut app);
    player(&mut app, PlayerMessage::Next);
    assert!(!last_heard(&app).kept, "{name}, paused");
  }
  let (mut app, _fake) = watched();
  play_first(&mut app);
  hear(&mut app, 0, 0..=10);
  ui(
    &mut app,
    UiMessage::Track(Box::new(track("b")), TrackCommand::Share),
  );
  player(&mut app, PlayerMessage::Next);
  assert!(!last_heard(&app).kept, "another song");
}

#[test]
fn only_a_command_given_by_a_person_is_a_gesture() {
  let by_hand = [
    PlayerMessage::TogglePlay,
    PlayerMessage::Next,
    PlayerMessage::Prev,
    PlayerMessage::ToggleShuffle,
    PlayerMessage::ToggleRepeat,
    PlayerMessage::SeekPreview(1.0),
    PlayerMessage::SeekRelease,
    PlayerMessage::SeekBy(1.0),
    PlayerMessage::Volume(0.5),
    PlayerMessage::VolumeBy(1.0),
    PlayerMessage::ToggleMute,
    PlayerMessage::PlayMyWave,
  ];
  for message in by_hand {
    let (mut app, _fake) = watched();
    at(&mut app, 0);
    let name = format!("{message:?}");
    player(&mut app, message.clone());
    assert_eq!(app.gestures.since(app.clock.ms()), Some(0), "{name}");

    let (mut app, _fake) = watched();
    at(&mut app, 0);
    app.scripted = true;
    player(&mut app, message);
    assert_eq!(
      app.gestures.since(app.clock.ms()),
      None,
      "{name} of a script"
    );
  }
  let (mut app, _fake) = watched();
  at(&mut app, 0);
  play_first(&mut app);
  hear(&mut app, 0, 0..=200);
  audio(&mut app, AudioEvent::Ended);
  player(&mut app, PlayerMessage::Woke);
  player(&mut app, PlayerMessage::Resume);
  app.go_next(false, None);
  app.toggle_play();
  assert_eq!(app.gestures.since(app.clock.ms()), None);
}

#[test]
fn the_radio_of_a_whole_list_asks_for_no_song() {
  let mut app = app();
  app.list_command(ListRef::Liked, ListCommand::Radio);
  assert_eq!(asked(&app), (Origin::Radio, false));
}
