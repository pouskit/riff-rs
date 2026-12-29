//! Tests of the preparation of the track that "Next" would give.

use crate::app::{App, Effect, Message};
use crate::i18n::I18n;
use crate::settings::NativeSettings;
use crate::stream::{Playable, Prepared, ResolveError};
use crate::ui::{ListId, PlayerMessage, TrackCommand, UiMessage};
use crate::user_data::{Track, UserData};
use crate::window::PersistedWindowState;
use riff_audio::{Event as AudioEvent, Source};
use std::path::PathBuf;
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

fn app_with(favorites: Vec<Track>) -> App {
  let data = UserData {
    favorites,
    autoplay: false,
    ..UserData::default()
  };
  let mut app = App::new(
    PersistedWindowState::default(),
    NativeSettings::default(),
    I18n::default(),
  )
  .with_data(data);
  app.ui.explore.system_region = Some(Some("FR".to_string()));
  app
}

fn ui(app: &mut App, message: UiMessage) -> Vec<Effect> {
  app.update(Message::Ui(message))
}

fn player(app: &mut App, message: PlayerMessage) -> Vec<Effect> {
  app.update(Message::Player(message))
}

fn loaded(app: &mut App) {
  app.update(Message::Audio(AudioEvent::Loaded {
    duration: Some(Duration::from_secs(200)),
    sample_rate: 48_000,
  }));
}

fn at(app: &mut App, seconds: u64) -> Vec<Effect> {
  app.update(Message::Audio(AudioEvent::Position(Duration::from_secs(
    seconds,
  ))))
}

fn playing_over(favorites: Vec<Track>) -> App {
  let mut app = app_with(favorites);
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 0));
  loaded(&mut app);
  app
}

/// "a" playing, "b" and "c" behind it.
fn playing() -> App {
  playing_over(vec![track("a"), track("b"), track("c")])
}

fn asked(effects: &[Effect]) -> Option<(u64, String)> {
  effects.iter().find_map(|effect| match effect {
    Effect::Prepare { id, track, .. } => Some((*id, track.id.clone().unwrap_or_default())),
    _ => None,
  })
}

fn answer(app: &mut App, id: u64, expires: Option<u64>) -> Vec<Effect> {
  let playable = Playable {
    source: Source::File(PathBuf::from("prepared")),
    loudness: Some(-9.0),
  };
  player(
    app,
    PlayerMessage::Prepared {
      id,
      result: Ok(Prepared { playable, expires }),
    },
  )
}

/// "a" playing and "b" prepared.
fn prepared() -> App {
  let mut app = playing();
  let (id, next) = asked(&at(&mut app, 6)).expect("preparation");
  assert_eq!(next, "b");
  answer(&mut app, id, None);
  app
}

fn served(effects: &[Effect]) -> bool {
  effects
    .iter()
    .any(|effect| matches!(effect, Effect::ServeTrack { .. }))
}

fn resolves(effects: &[Effect]) -> Option<String> {
  effects.iter().find_map(|effect| match effect {
    Effect::ResolveTrack { track, .. } => track.id.clone(),
    _ => None,
  })
}

fn now_secs() -> u64 {
  std::time::SystemTime::now()
    .duration_since(std::time::UNIX_EPOCH)
    .map_or(0, |since| since.as_secs())
}

#[test]
fn the_next_track_is_prepared_once_five_seconds_are_heard() {
  let mut app = playing();
  assert_eq!(asked(&at(&mut app, 4)), None);
  let effects = at(&mut app, 6);
  assert_eq!(asked(&effects).expect("preparation").1, "b");
  assert!(!effects.iter().any(|effect| matches!(
    effect,
    Effect::CoreJson {
      path: "/api/prefetch",
      ..
    }
  )));
  assert_eq!(asked(&at(&mut app, 7)), None);
}

#[test]
fn next_is_served_at_once_and_a_single_time() {
  let mut app = prepared();
  let effects = player(&mut app, PlayerMessage::Next);
  let token = app.player.token;
  assert!(
    effects.iter().any(|effect| matches!(
      effect,
      Effect::ServeTrack {
        token: served,
        start: Duration::ZERO,
        crossfade: None,
        loudness: Some(_),
        ..
      } if *served == token
    )),
    "{effects:?}"
  );
  assert_eq!(resolves(&effects), None);
  player(&mut app, PlayerMessage::Prev);
  let again = player(&mut app, PlayerMessage::Next);
  assert_eq!(resolves(&again).as_deref(), Some("b"));
}

#[test]
fn without_an_answer_next_resolves_as_before() {
  let mut app = playing();
  asked(&at(&mut app, 6)).expect("preparation");
  let effects = player(&mut app, PlayerMessage::Next);
  assert_eq!(resolves(&effects).as_deref(), Some("b"));
  assert!(!served(&effects));
}

#[test]
fn what_no_longer_matches_is_not_served() {
  type Change = fn(&mut App);
  let cases: [(&str, Change, &str); 6] = [
    (
      "queue",
      |app| {
        ui(
          app,
          UiMessage::Track(Box::new(track("q")), TrackCommand::PlayNext),
        );
      },
      "q",
    ),
    ("quality", |app| app.data.audio_quality = "low".into(), "b"),
    (
      "version",
      |app| app.data.set_chosen_video(&track("b"), Some("abcdefghijk")),
      "b",
    ),
    (
      "cut",
      |app| {
        let key = track("b").canonical_id(&app.data.platform);
        let cut = serde_json::json!({ "start": 3.0, "end": 100.0 });
        app.data.track_trims.insert(key, cut);
      },
      "b",
    ),
    (
      "offline",
      |app| {
        ui(app, UiMessage::NetworkStatus(false));
      },
      "b",
    ),
    (
      "age",
      |app| {
        let ready = app.ready.as_mut().expect("ready");
        ready.at = Instant::now()
          .checked_sub(Duration::from_secs(3601))
          .expect("instant");
      },
      "b",
    ),
  ];
  for (name, change, next) in cases {
    let mut app = prepared();
    // Chosen versions are saved with a copy of the track in the lists.
    change(&mut app);
    let effects = player(&mut app, PlayerMessage::Next);
    assert!(!served(&effects), "{name}");
    assert_eq!(resolves(&effects).map(|_| ()), Some(()), "{name}");
    let playing = app.player.current.as_ref().and_then(|t| t.id.as_deref());
    assert_eq!(playing, Some(next), "{name}");
  }
}

#[test]
fn an_address_about_to_expire_is_not_served() {
  for (left, expected) in [(500, false), (700, true)] {
    let mut app = playing();
    let (id, _) = asked(&at(&mut app, 6)).expect("preparation");
    answer(&mut app, id, Some(now_secs() + left));
    let effects = player(&mut app, PlayerMessage::Next);
    assert_eq!(served(&effects), expected, "{left}");
  }
}

#[test]
fn one_preparation_at_a_time_and_a_stale_answer_starts_the_new_one() {
  let mut app = playing();
  let (first, _) = asked(&at(&mut app, 6)).expect("preparation");
  ui(
    &mut app,
    UiMessage::Track(Box::new(track("q")), TrackCommand::PlayNext),
  );
  assert_eq!(asked(&at(&mut app, 7)), None);
  let (second, next) = asked(&answer(&mut app, first, None)).expect("the new one");
  assert_eq!(next, "q");
  // An answer to nothing asked is ignored.
  assert_eq!(asked(&answer(&mut app, first, None)), None);
  answer(&mut app, second, None);
  assert!(served(&player(&mut app, PlayerMessage::Next)));
}

#[test]
fn a_failed_preparation_is_not_asked_again_and_next_resolves() {
  let mut app = playing();
  let (id, _) = asked(&at(&mut app, 6)).expect("preparation");
  let result: Result<Prepared, ResolveError> = Err("lost".into());
  player(&mut app, PlayerMessage::Prepared { id, result });
  assert_eq!(asked(&at(&mut app, 7)), None);
  let effects = player(&mut app, PlayerMessage::Next);
  assert_eq!(resolves(&effects).as_deref(), Some("b"));
}

#[test]
fn nothing_is_prepared_where_it_would_not_serve() {
  let local = Track {
    path: Some("C:/music/b.mp3".into()),
    url: None,
    platform: Some("local".into()),
    ..track("b")
  };
  let cached = Track {
    is_cached: true,
    ..track("b")
  };
  for second in [local, cached] {
    let mut app = playing_over(vec![track("a"), second]);
    assert_eq!(asked(&at(&mut app, 6)), None);
  }
  let mut app = playing();
  player(&mut app, PlayerMessage::ToggleRepeat);
  assert_eq!(asked(&at(&mut app, 6)), None);
  let mut app = playing();
  ui(&mut app, UiMessage::NetworkStatus(false));
  assert_eq!(asked(&at(&mut app, 6)), None);
  let mut app = playing();
  app.plugins.picks = true;
  player(&mut app, PlayerMessage::ToggleShuffle);
  assert_eq!(asked(&at(&mut app, 6)), None);
  // The end of the queue.
  let mut app = playing_over(vec![track("a")]);
  assert_eq!(asked(&at(&mut app, 6)), None);
}

#[test]
fn the_gapless_track_and_the_crossfade_take_the_prepared_one() {
  let mut app = prepared();
  let effects = at(&mut app, 181);
  let id = app.ahead.as_ref().expect("ahead").id;
  assert!(
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::ServeNext { id: served, .. } if *served == id)),
    "{effects:?}"
  );
  assert!(
    !effects
      .iter()
      .any(|effect| matches!(effect, Effect::ResolveNext { .. }))
  );
  // Taken: nothing is prepared again behind the same track.
  assert_eq!(asked(&at(&mut app, 182)), None);

  let mut app = prepared();
  app.player.crossfade = 6;
  let effects = at(&mut app, 195);
  assert!(
    effects.iter().any(|effect| matches!(
      effect,
      Effect::ServeTrack {
        crossfade: Some(6),
        ..
      }
    )),
    "{effects:?}"
  );
}
