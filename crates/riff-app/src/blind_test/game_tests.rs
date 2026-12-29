//! Games at the `App` level: no window, no network, the engine's events are injected.

use super::*;
use crate::i18n::I18n;
use crate::plugins::PluginAnswer;
use crate::screens::Screen;
use crate::settings::NativeSettings;
use crate::stream::{Playable, ResolveError};
use crate::system::bridge;
use crate::ui::{PlayerMessage, SidePanel, TrackCommand};
use crate::update::Told;
use crate::user_data::{Playlist, UserData};
use crate::window::PersistedWindowState;
use iced_test::selector::Candidate;
use riff_audio::Source as AudioSource;
use riff_plugins::{HostRequest, HostResponse};
use riff_taste::End;

/// Names found nowhere else in the app.
const NAMES: [(&str, &str); 6] = [
  ("Zorblat", "Quennivar"),
  ("Fimsquill", "Vadrosk"),
  ("Plomadent", "Ysterby"),
  ("Krellow", "Nimbrasc"),
  ("Oxenvale", "Drupple"),
  ("Mirthgale", "Sowcrest"),
];

pub(super) fn track(n: usize) -> Track {
  let (title, artist) = NAMES
    .get(n)
    .map(|&(title, artist)| (title.to_string(), artist.to_string()))
    .unwrap_or_else(|| (format!("Vellmar {n}"), format!("Quorin {n}")));
  Track {
    id: Some(format!("video{n:06}")),
    title: Some(title),
    artist: Some(artist),
    duration: Some(240.0),
    platform: Some("ytmusic".to_string()),
    ..Track::default()
  }
}

fn earlier() -> Track {
  Track {
    id: Some("earlier0000".to_string()),
    title: Some("Before".to_string()),
    artist: Some("Somebody".to_string()),
    duration: Some(300.0),
    platform: Some("ytmusic".to_string()),
    ..Track::default()
  }
}

pub(super) fn app_with(tracks: Vec<Track>) -> App {
  App::new(
    PersistedWindowState::default(),
    NativeSettings::default(),
    I18n::default(),
  )
  .with_data(UserData {
    playlists: vec![Playlist {
      id: Some("pl".to_string()),
      name: Some("Night road".to_string()),
      tracks,
      ..Playlist::default()
    }],
    ..UserData::default()
  })
}

/// A queue of its own, its second track heard up to 42 s.
pub(super) fn listening(tracks: usize) -> App {
  let mut app = app_with((0..tracks).map(track).collect());
  let queue = vec![track(100), earlier(), track(101)];
  app.player.play_list(earlier(), queue, 1, "ytmusic");
  app.start_current(None);
  loaded(&mut app);
  position(&mut app, 42.0);
  app
}

pub(super) fn blind(app: &mut App, message: BlindMessage) -> Vec<Effect> {
  app.update(Message::BlindTest(message))
}

pub(super) fn start(app: &mut App) -> Vec<Effect> {
  blind(
    app,
    BlindMessage::Start(Box::new(ListRef::Playlist("pl".to_string()))),
  )
}

pub(super) fn loaded(app: &mut App) -> Vec<Effect> {
  app.update(Message::Audio(AudioEvent::Loaded {
    duration: Some(Duration::from_secs(240)),
    sample_rate: 48_000,
  }))
}

pub(super) fn position(app: &mut App, seconds: f64) -> Vec<Effect> {
  app.update(Message::Audio(AudioEvent::Position(
    Duration::from_secs_f64(seconds),
  )))
}

fn game(app: &App) -> &BlindTest {
  app.blind.as_deref().unwrap()
}

/// Heard `seconds` into the extract.
pub(super) fn heard(app: &mut App, seconds: f64) -> Vec<Effect> {
  let start = game(app).start.as_secs_f64();
  position(app, start + seconds)
}

/// The extract loads and is heard from its start.
pub(super) fn sound(app: &mut App) -> Vec<Effect> {
  let mut effects = loaded(app);
  effects.extend(heard(app, 0.0));
  effects
}

pub(super) fn right_place(app: &App) -> usize {
  game(app).right.unwrap()
}

/// Source of the extract being played.
fn source(app: &App) -> Track {
  app
    .blind_source(app.player.current.as_ref().unwrap())
    .unwrap()
    .0
}

pub(super) fn resolved_track(effects: &[Effect]) -> Option<(&Track, Duration)> {
  effects.iter().find_map(|effect| match effect {
    Effect::ResolveTrack { track, start, .. } => Some((&**track, *start)),
    _ => None,
  })
}

pub(super) fn resolved(app: &mut App, result: Result<(), ResolveError>) -> Vec<Effect> {
  let token = app.player.token;
  app.update(Message::Player(PlayerMessage::Resolved {
    token,
    start: Duration::ZERO,
    crossfade: None,
    result: result.map(|()| Playable {
      source: AudioSource::File("extract".into()),
      loudness: Some(-9.0),
    }),
  }))
}

fn toasted(effects: &[Effect], message: &str) -> bool {
  effects
    .iter()
    .any(|effect| matches!(effect, Effect::Toast(toast, _) if toast == message))
}

fn writes(effects: &[Effect]) -> Vec<&Effect> {
  effects
    .iter()
    .filter(|effect| {
      matches!(
        effect,
        Effect::WriteLoudness(..)
          | Effect::ScheduleSave(_)
          | Effect::WriteUserData(..)
          | Effect::SaveResume(_)
          | Effect::SaveResumePosition(_)
          | Effect::SaveSettings(_)
          | Effect::WriteListenStats(..)
          | Effect::WriteListenMonths(..)
          | Effect::OfflineWrite(..)
      )
    })
    .collect()
}

#[test]
fn a_playlist_of_three_artists_is_refused_with_a_clear_message() {
  let tracks = (0..12)
    .map(|n| Track {
      artist: Some(format!("Quorin {}", n % 3)),
      ..track(n + 10)
    })
    .collect();
  let mut app = app_with(tracks);
  let effects = start(&mut app);
  assert!(toasted(
    &effects,
    "This playlist needs at least 4 different artists"
  ));
  assert!(app.blind.is_none());
  assert_eq!(app.screen, Screen::Home);
  assert!(app.player.current.is_none());
}

#[test]
fn the_game_plays_a_masked_track_and_only_the_resolution_sees_the_source() {
  let mut app = listening(6);
  let effects = start(&mut app);
  assert_eq!(app.screen, Screen::BlindTest);
  let current = app.player.current.clone().unwrap();
  assert_eq!(current.id.as_deref(), Some("blind_1"));
  assert_eq!(current.title.as_deref(), Some("Blind test"));
  assert_eq!(current.artist.as_deref(), Some("Extract 1 of 6"));
  assert_eq!(
    (
      current.duration,
      &current.thumbnail,
      &current.url,
      &current.path
    ),
    (None, &None, &None, &None)
  );
  let (sent, at) = resolved_track(&effects).unwrap();
  assert_eq!(at, Duration::from_secs(80));
  assert!(sent.title.is_none() && sent.artist.is_none());
  let id = sent.id.clone().unwrap();
  assert!(id.starts_with("video0000"), "{id}");
  assert_eq!(app.player.index, None);
  assert_eq!(app.player.queue.len(), 3);
}

/// Every text of the window, whatever is scrolled out of view.
fn texts(app: &App) -> Vec<String> {
  let mut sim = iced_test::Simulator::with_size(
    iced::Settings::default(),
    iced::Size::new(1600.0, 4000.0),
    app.view(),
  );
  let found = std::sync::Mutex::new(Vec::new());
  let _ = sim.find(|candidate: Candidate<'_>| -> Option<()> {
    match candidate {
      Candidate::Text { content, .. } => found.lock().unwrap().push(content.to_string()),
      Candidate::TextInput { state, .. } => found.lock().unwrap().push(state.text().to_string()),
      _ => {}
    }
    None
  });
  found.into_inner().unwrap()
}

/// How many of `texts` hold each name of the playlist.
fn told(texts: &[String]) -> Vec<usize> {
  NAMES
    .iter()
    .take(4)
    .flat_map(|(title, artist)| [title, artist])
    .map(|name| texts.iter().filter(|text| text.contains(name)).count())
    .collect()
}

fn silent(app: &App, where_: &str) {
  let texts = texts(app);
  assert!(
    told(&texts).iter().all(|&count| count == 0),
    "{where_} names a track of the game: {texts:?}"
  );
}

/// What the app tells the system, Discord, `riff status`, `riff lyrics` and the plugins.
fn outside(app: &mut App) -> String {
  let start = bridge::discord_start(app, 1_000_000);
  let mut told = vec![
    format!("{:?}", bridge::status(app)),
    format!("{:?}", bridge::now_playing(app, None)),
    format!("{:?}", bridge::lyrics_state(app)),
    format!("{:?}", bridge::discord_info(app, start, None)),
    format!("{:?}", bridge::discord_line(app)),
    format!("{:?}", app.state_effect(true)),
  ];
  app.plugins.active = true;
  told.push(format!("{:?}", app.plugin_events()));
  for request in [HostRequest::Track, HostRequest::Queue] {
    if let PluginAnswer::Now(HostResponse::Value(value), _) = app.answer_plugin("p.rhai", &request)
    {
      told.push(value.to_string());
    }
  }
  told.join("\n")
}

#[test]
fn nothing_but_the_four_answers_names_a_track_of_the_game() {
  // Four tracks: all four are answers of every extract.
  let mut app = app_with((0..4).map(track).collect());
  app.settings.side_panel = SidePanel::Closed;
  start(&mut app);
  sound(&mut app);
  heard(&mut app, 3.0);
  let secret = source(&app);
  let outside = outside(&mut app);
  for (title, artist) in NAMES.iter().take(4) {
    assert!(
      !outside.contains(title) && !outside.contains(artist),
      "{outside}"
    );
  }
  assert!(
    !outside.contains(secret.id.as_deref().unwrap()),
    "{outside}"
  );
  assert!(!outside.contains("240"), "the duration is told: {outside}");
  // The cover of the playlist in the sidebar is that of its first track, game or not: only what the game adds counts.
  assert_eq!(game(&app).cover, None);
  let images = app.wanted_images();
  let masked = app.player.current.take();
  assert_eq!(app.wanted_images(), images);
  app.player.current = masked;

  // The page: each answer once, and nothing marks the right one.
  assert_eq!(told(&texts(&app)), vec![1; 8]);
  assert_eq!(game(&app).revealed(), None);
  assert_eq!(game(&app).cover, None);

  for screen in [
    Screen::Home,
    Screen::Search,
    Screen::Liked,
    Screen::Albums,
    Screen::Library,
    Screen::History,
    Screen::Playlists,
    Screen::Settings,
    Screen::Listening,
    Screen::Explore,
  ] {
    app.update(Message::Navigate(screen));
    silent(&app, screen.title_key());
  }
  app.update(Message::Ui(UiMessage::Side(SidePanel::Next)));
  silent(&app, "queue panel");
  app.update(Message::ToggleMiniMode);
  assert!(app.window.mini.is_some());
  silent(&app, "compact mode");
  app.update(Message::ToggleMiniMode);

  app.ui.playlist_id = Some("pl".to_string());
  app.update(Message::Navigate(Screen::PlaylistDetail));
  let current = app.player.current.clone().unwrap();
  assert!(
    app
      .data
      .playlist("pl")
      .unwrap()
      .tracks
      .iter()
      .all(|track| !track.is_same(&current, "ytmusic")),
    "a row would be highlighted"
  );
}

#[test]
fn a_whole_game_and_every_refused_action_keep_the_data_as_it_was() {
  let mut app = listening(6);
  app.settings.lastfm_enabled = true;
  app.ui.manage.lastfm.connected = true;
  app.data.autoplay = true;
  app.player.radio = true;
  app.mark_resume_saved();
  let kept = |app: &App| {
    (
      serde_json::to_value(&app.data).unwrap(),
      app.stats.clone(),
      app.months.clone(),
      app.loudness.clone(),
      app.settings.clone(),
      app.data_generation,
    )
  };
  let before = kept(&app);
  let mut effects = start(&mut app);
  let mut rounds = 0;
  while game(&app).phase != Phase::Finished {
    rounds += 1;
    assert!(rounds <= 6, "one round per track");
    effects.extend(resolved(&mut app, Ok(())));
    effects.extend(sound(&mut app));
    for message in [
      PlayerMessage::Next,
      PlayerMessage::Prev,
      PlayerMessage::SeekBy(5.0),
      PlayerMessage::SeekRelease,
    ] {
      let refused = app.update(Message::Player(message));
      assert!(toasted(&refused, UNAVAILABLE), "{refused:?}");
      effects.extend(refused);
    }
    for command in [
      TrackCommand::ToggleFavorite,
      TrackCommand::AddToPlaylist,
      TrackCommand::Download,
      TrackCommand::Share,
      TrackCommand::ShareImage,
      TrackCommand::ChooseVersion,
      TrackCommand::StartRadio,
      TrackCommand::BlockTrack,
      TrackCommand::Rename,
    ] {
      let refused = app.update(Message::Ui(UiMessage::CurrentCommand(command)));
      assert!(toasted(&refused, UNAVAILABLE), "{refused:?}");
      effects.extend(refused);
    }
    for message in [
      Message::Ui(UiMessage::Side(SidePanel::Lyrics)),
      Message::Share(crate::share_card::window::ShareMessage::Open),
      Message::Lyrics(crate::lyrics::update::LyricsMessage::OpenEditor),
    ] {
      let refused = app.update(message);
      assert!(toasted(&refused, UNAVAILABLE), "{refused:?}");
      effects.extend(refused);
    }
    assert!(app.ui.modal.is_none() && app.lyrics.editor.is_none());
    let place = right_place(&app);
    effects.extend(blind(&mut app, BlindMessage::Answer(place)));
    effects.extend(heard(&mut app, 40.0));
  }
  assert_eq!(rounds, 6);
  assert_eq!(game(&app).score, 6000);
  assert_eq!(game(&app).outcomes.len(), 6);
  assert_eq!(writes(&effects), Vec::<&Effect>::new());
  assert!(
    effects
      .iter()
      .all(|effect| !matches!(effect, Effect::AudioPrepareNext(..))),
  );
  assert_eq!(kept(&app), before);
}

#[test]
fn the_queue_the_track_and_the_position_come_back_paused() {
  let mut app = listening(6);
  let (queue, history) = (app.player.queue.clone(), app.player.play_history.clone());
  start(&mut app);
  sound(&mut app);
  heard(&mut app, 4.0);
  blind(&mut app, BlindMessage::Stop);
  assert_eq!(game(&app).phase, Phase::Finished);
  assert_eq!(app.player.current, Some(earlier()));
  assert_eq!(app.player.index, Some(1));
  assert_eq!(app.player.queue, queue);
  assert_eq!(app.player.play_history, history);
  assert_eq!(app.playback.position, Duration::from_secs(42));
  assert!(!app.playback.is_playing && !app.player.loading);
  let effects = app.update(Message::Player(PlayerMessage::TogglePlay));
  let (track, at) = resolved_track(&effects).unwrap();
  assert_eq!(track.id, earlier().id);
  assert_eq!(at, Duration::from_secs(42));
}

#[test]
fn an_extract_that_cannot_be_played_is_replaced() {
  let mut app = app_with((0..14).map(track).collect());
  start(&mut app);
  let first = source(&app).id;
  let effects = resolved(&mut app, Err(ResolveError::NotFound));
  assert_ne!(source(&app).id, first);
  assert_eq!((game(&app).round, game(&app).total()), (0, 10));
  assert!(
    resolved_track(&effects).is_some(),
    "the spare one is resolved"
  );
  assert!(
    !effects
      .iter()
      .any(|e| matches!(e, Effect::ResolveRetry { .. }))
  );
}

#[test]
fn without_a_spare_the_game_gets_shorter() {
  let mut app = app_with((0..6).map(track).collect());
  start(&mut app);
  resolved(&mut app, Err("Could not load audio stream".into()));
  assert_eq!((game(&app).round, game(&app).total()), (0, 5));
}

#[test]
fn five_failures_in_a_row_end_the_game() {
  let mut app = app_with((0..30).map(track).collect());
  start(&mut app);
  for failure in 1..MAX_FAILURES {
    resolved(&mut app, Err(ResolveError::Gone));
    assert!(app.blind_active(), "after {failure}");
  }
  let effects = resolved(&mut app, Err(ResolveError::Gone));
  assert!(!app.blind_active());
  assert!(toasted(
    &effects,
    "The extracts could not be played: blind test over"
  ));
}

#[test]
fn a_track_that_plays_again_forgets_the_earlier_failures() {
  let mut app = app_with((0..30).map(track).collect());
  start(&mut app);
  for _ in 0..3 {
    for _ in 1..MAX_FAILURES {
      resolved(&mut app, Err(ResolveError::Gone));
    }
    sound(&mut app);
    assert!(app.blind_active());
    heard(&mut app, 10.0);
    heard(&mut app, 14.0);
  }
}

#[test]
fn the_time_is_that_of_the_playback_so_a_pause_costs_nothing() {
  let mut app = listening(6);
  start(&mut app);
  sound(&mut app);
  heard(&mut app, 2.0);
  app.update(Message::Player(PlayerMessage::TogglePlay));
  assert!(!app.playback.is_playing);
  let effects = app.update(Message::Player(PlayerMessage::TogglePlay));
  assert!(effects.contains(&Effect::AudioPlay) && resolved_track(&effects).is_none());
  heard(&mut app, 2.0);
  assert_eq!(game(&app).phase, Phase::Playing);
  assert_eq!(
    app.blind_clock().map(|(at, _)| at),
    Some(Duration::from_secs(2))
  );
  let place = right_place(&app);
  blind(&mut app, BlindMessage::Answer(place));
  assert_eq!((game(&app).phase, game(&app).gained), (Phase::Reveal, 900));
  blind(&mut app, BlindMessage::Answer(place));
  assert_eq!(game(&app).score, 900, "one answer per extract");
}

#[test]
fn an_unanswered_extract_is_revealed_after_ten_seconds() {
  let mut app = listening(6);
  start(&mut app);
  sound(&mut app);
  heard(&mut app, 9.9);
  assert_eq!(game(&app).phase, Phase::Playing);
  heard(&mut app, 10.0);
  assert_eq!((game(&app).phase, game(&app).gained), (Phase::Reveal, 0));
  heard(&mut app, 13.9);
  assert_eq!(game(&app).round, 0);
  heard(&mut app, 14.0);
  assert_eq!((game(&app).round, game(&app).phase), (1, Phase::Preparing));
  assert_eq!(
    app.player.current.as_ref().unwrap().id.as_deref(),
    Some("blind_2")
  );
}

#[test]
fn a_track_that_stops_by_itself_ends_the_extract_like_the_time() {
  let mut app = listening(6);
  start(&mut app);
  sound(&mut app);
  let effects = app.update(Message::Audio(AudioEvent::Ended));
  assert_eq!(game(&app).phase, Phase::Reveal);
  let id = game(&app).game;
  assert!(effects.contains(&Effect::BlindTimer { game: id, round: 0 }));
  blind(&mut app, BlindMessage::RevealOver { game: id, round: 0 });
  assert_eq!(game(&app).round, 1);
  // A timer of an extract already left does nothing.
  blind(&mut app, BlindMessage::RevealOver { game: id, round: 0 });
  assert_eq!(game(&app).round, 1);
}

#[test]
fn another_track_started_ends_the_game_and_plays_as_usual() {
  let mut app = listening(6);
  start(&mut app);
  sound(&mut app);
  let other = track(3);
  let effects = app.play_alone(other.clone());
  assert_eq!(game(&app).phase, Phase::Finished);
  assert_eq!(app.player.current, Some(other.clone()));
  assert_eq!(app.data.history.first().map(|t| &t.id), Some(&other.id));
  assert!(app.player.play_history.iter().all(|t| !is_masked(t)));
  assert!(resolved_track(&effects).is_some());
}

#[test]
fn a_track_without_a_video_is_searched_for_before_it_plays_and_the_next_one_ahead() {
  let tracks = (0..6)
    .map(|n| Track {
      id: Some(format!("sp_{n}")),
      platform: Some("spotify".to_string()),
      ..track(n)
    })
    .collect();
  let mut app = app_with(tracks);
  let effects = start(&mut app);
  assert!(resolved_track(&effects).is_none());
  let (id, index) = lookup(&effects);
  assert_eq!(game(&app).phase, Phase::Preparing);
  let effects = blind(
    &mut app,
    BlindMessage::Found {
      game: id,
      index,
      video: Some("abcdefghijk".to_string()),
    },
  );
  assert_eq!(
    resolved_track(&effects).unwrap().0.id.as_deref(),
    Some("abcdefghijk")
  );
  resolved(&mut app, Ok(()));
  let effects = sound(&mut app);
  let (id, next) = lookup(&effects);
  assert_ne!(next, index);
  let effects = blind(
    &mut app,
    BlindMessage::Found {
      game: id,
      index: next,
      video: Some("lmnopqrstuv".to_string()),
    },
  );
  assert_eq!(
    prepared(&effects).expect("preparation").1,
    "lmnopqrstuv",
    "{effects:?}"
  );
}

/// The id of a preparation and the video it opens.
pub(super) fn prepared(effects: &[Effect]) -> Option<(u64, String)> {
  effects.iter().find_map(|effect| match effect {
    Effect::Prepare { id, track, .. } => Some((*id, track.id.clone().unwrap_or_default())),
    _ => None,
  })
}

#[test]
fn the_next_extract_is_prepared_and_served_without_naming_it() {
  let mut app = app_with((0..6).map(track).collect());
  let mut told = start(&mut app);
  // Nothing before the current extract is heard.
  told.extend(resolved(&mut app, Ok(())));
  assert_eq!(prepared(&told), None);
  assert_eq!(prepared(&loaded(&mut app)), None);
  let images = app.wanted_images();
  let effects = heard(&mut app, 0.0);
  let (id, video) = prepared(&effects).expect("preparation");
  let next = game(&app).plan[game(&app).round + 1];
  let real = game(&app).draw.pool[next].track.clone();
  assert_eq!(real.id.as_deref(), Some(video.as_str()));
  let Some(Effect::Prepare { track, start, .. }) = effects
    .iter()
    .find(|effect| matches!(effect, Effect::Prepare { .. }))
  else {
    panic!("{effects:?}");
  };
  assert_eq!((&track.title, &track.artist), (&None, &None));
  assert_eq!(*start, crate::blind_test::start_of(&real));
  told.extend(
    effects
      .into_iter()
      .filter(|effect| !matches!(effect, Effect::Prepare { .. })),
  );
  told.extend(app.update(Message::Player(PlayerMessage::Prepared {
    id,
    result: Ok(crate::stream::Prepared {
      playable: AudioSource::File("next".into()).into(),
      expires: None,
    }),
  })));
  let told = format!("{told:?} {} {:?}", outside(&mut app), app.ready);
  assert!(!told.contains(&video), "{told}");
  silent_outside(&mut app);
  // The list itself may show the cover of any of its tracks: what counts is that nothing is asked for more.
  assert_eq!(app.wanted_images(), images);
  heard(&mut app, 16.0);
  let effects = heard(&mut app, 30.0);
  assert!(
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::ServeTrack { .. })),
    "{effects:?}"
  );
  assert_eq!(resolved_track(&effects), None);
}

fn silent_outside(app: &mut App) {
  let outside = outside(app);
  for (title, artist) in NAMES {
    assert!(
      !outside.contains(title) && !outside.contains(artist),
      "{outside}"
    );
  }
}

#[test]
fn a_finished_game_throws_the_prepared_extract_away() {
  let mut app = app_with((0..6).map(track).collect());
  start(&mut app);
  resolved(&mut app, Ok(()));
  prepared(&sound(&mut app)).expect("preparation");
  assert!(app.ready.is_some());
  blind(&mut app, BlindMessage::Stop);
  assert!(app.ready.is_none());
}

fn lookup(effects: &[Effect]) -> (u64, usize) {
  effects
    .iter()
    .find_map(|effect| match effect {
      Effect::BlindLookup { game, index, .. } => Some((*game, *index)),
      _ => None,
    })
    .unwrap()
}

#[test]
fn nothing_found_takes_a_spare_one() {
  let tracks = (0..14)
    .map(|n| Track {
      id: None,
      ..track(n)
    })
    .collect();
  let mut app = app_with(tracks);
  let effects = start(&mut app);
  let (id, index) = lookup(&effects);
  let effects = blind(
    &mut app,
    BlindMessage::Found {
      game: id,
      index,
      video: None,
    },
  );
  assert_ne!(lookup(&effects).1, index);
}

#[test]
fn the_title_of_the_bar_and_its_artist_line_go_back_to_the_game() {
  let mut app = listening(6);
  start(&mut app);
  for message in [
    UiMessage::ExpandPlayer,
    UiMessage::OpenArtist("Extract 1 of 6".to_string()),
  ] {
    app.update(Message::Navigate(Screen::Home));
    app.update(Message::Ui(message));
    assert_eq!(app.screen, Screen::BlindTest);
  }
}

#[test]
fn a_masked_track_is_never_told_as_a_listen() {
  let mut app = listening(6);
  position(&mut app, 43.0);
  start(&mut app);
  let before = app.told.clone();
  let [Told::Closed(heard, End::Other)] = before.as_slice() else {
    panic!("{before:?}");
  };
  assert_eq!(heard.track.id.as_deref(), Some("earlier0000"));
  sound(&mut app);
  for second in 1..=9 {
    super::tests::heard(&mut app, f64::from(second));
  }
  app.blind_finish();
  app.update(Message::CloseStateKnown {
    is_maximized: false,
    is_full_screen: false,
  });
  assert_eq!(app.told, before);
}
