use super::*;
use crate::app::Message;
use crate::i18n::I18n;
use crate::listen_stats::Stat;
use crate::settings::LegacyStorage;
use crate::settings::NativeSettings;
use crate::user_data::{SongMixes, Track, UserData};
use crate::window::PersistedWindowState;
use serde_json::json;

fn app_with(data: UserData) -> App {
  let mut app = App::new(
    PersistedWindowState::default(),
    NativeSettings::default(),
    I18n::default(),
  )
  .with_data(data);
  app.ui.explore.system_region = Some(Some("FR".to_string()));
  app
}

fn newcomer() -> App {
  let mut app = app_with(UserData::default());
  app.start_home();
  app
}

fn ui(app: &mut App, message: UiMessage) -> Vec<Effect> {
  app.update(Message::Ui(message))
}

fn asked(effects: &[Effect]) -> Vec<(&str, &[(String, String)])> {
  effects
    .iter()
    .filter_map(|effect| match effect {
      Effect::CoreJson { path, query, .. } => Some((*path, query.as_slice())),
      _ => None,
    })
    .collect()
}

fn job(effects: &[Effect]) -> Option<crate::song_mixes::Job> {
  effects.iter().find_map(|effect| match effect {
    Effect::GenerateSongMixes(job) => Some((**job).clone()),
    _ => None,
  })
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

fn id(n: u32) -> String {
  format!("UCstarter{n:015}")
}

fn found(n: u32) -> Value {
  json!({ "kind": "artist", "id": id(n), "name": format!("Artist {n}") })
}

fn search(app: &mut App, query: &str) -> u64 {
  ui(app, UiMessage::StarterInput(query.to_string()));
  ui(app, UiMessage::StarterSearch);
  app.ui.home.starter.token
}

fn answer(app: &mut App, token: u64, result: Result<Value, String>) {
  let tag = ReplyTag::StarterSearch { token };
  ui(app, UiMessage::Reply(tag, result));
}

fn results(app: &mut App, items: Vec<Value>) {
  let token = search(app, "daft");
  answer(app, token, Ok(json!({ "success": true, "items": items })));
}

fn pick(app: &mut App, n: u32) -> Vec<Effect> {
  results(app, vec![found(n)]);
  ui(app, UiMessage::StarterPick(0))
}

fn row(app: &mut App, job: &crate::song_mixes::Job, songs: usize) -> Vec<Effect> {
  let tracks = (0..songs)
    .map(|n| Track {
      id: Some(format!("song{n:07}")),
      title: Some(format!("Song {n}")),
      ..Track::default()
    })
    .collect();
  let mixes = Box::new(SongMixes {
    day: Some(job.day.clone()),
    tracks,
    ..SongMixes::default()
  });
  ui(
    app,
    UiMessage::SongMixesReady {
      token: job.token,
      mixes,
    },
  )
}

fn listened(app: &mut App, plays: u64) {
  app.stats.tracks.insert(
    "youtube:counted0000".to_string(),
    Stat {
      plays,
      ..Stat::default()
    },
  );
}

#[test]
fn an_empty_profile_is_offered_the_card_and_nothing_is_asked() {
  let mut app = app_with(UserData::default());
  let effects = app.start_home();
  assert!(app.starter_card_shown());
  assert!(job(&effects).is_none());
  assert!(
    asked(&effects)
      .iter()
      .all(|(path, _)| !path.contains("search"))
  );
}

#[test]
fn the_card_leaves_the_others_alone() {
  let mut app = newcomer();
  app.data.favorites = vec![Track::default()];
  assert!(!app.starter_card_shown(), "a liked song");
  let mut app = newcomer();
  listened(&mut app, 29);
  assert!(app.starter_card_shown());
  listened(&mut app, 30);
  assert!(!app.starter_card_shown(), "thirty listens");
  let mut app = newcomer();
  app.ui.home.offline = true;
  assert!(!app.starter_card_shown(), "offline");
  let mut app = newcomer();
  app.settings.home_wave = false;
  assert!(!app.starter_card_shown(), "For you hidden");
  let mut app = newcomer();
  app.data.song_mixes = Some(SongMixes {
    tracks: vec![Track::default()],
    ..SongMixes::default()
  });
  assert!(!app.starter_card_shown(), "a row is shown");
}

#[test]
fn typing_sends_nothing_and_a_search_is_asked_once() {
  let mut app = newcomer();
  for text in ["d", "da", "daft"] {
    assert!(ui(&mut app, UiMessage::StarterInput(text.to_string())).is_empty());
  }
  let effects = ui(&mut app, UiMessage::StarterSearch);
  let wanted = pairs(&[("q", "daft"), ("filter", "artists")]);
  assert_eq!(asked(&effects), [("/api/ytm/search", wanted.as_slice())]);
  assert!(
    ui(&mut app, UiMessage::StarterSearch).is_empty(),
    "in flight"
  );
  ui(&mut app, UiMessage::StarterInput("   ".to_string()));
  assert!(ui(&mut app, UiMessage::StarterSearch).is_empty(), "blank");
  ui(&mut app, UiMessage::StarterInput("é".repeat(500)));
  assert_eq!(app.ui.home.starter.query.chars().count(), 100);
}

#[test]
fn only_the_awaited_artists_are_listed() {
  let mut app = newcomer();
  app.data.blocked_artists = vec!["artist 2".to_string()];
  let mut items = vec![
    json!({ "kind": "song", "id": id(0), "name": "A song" }),
    json!({ "kind": "artist", "id": "nope", "name": "Bad id" }),
    json!({ "kind": "artist", "id": id(20), "name": "  " }),
    found(1),
    found(1),
  ];
  items.extend((2..12).map(found));
  results(&mut app, items);
  let names: Vec<&str> = app
    .ui
    .home
    .starter
    .results
    .iter()
    .map(|hit| hit.name.as_str())
    .collect();
  assert_eq!(
    names,
    [
      "Artist 1", "Artist 3", "Artist 4", "Artist 5", "Artist 6", "Artist 7"
    ]
  );
}

#[test]
fn a_search_says_what_happened_and_a_stale_reply_says_nothing() {
  let mut app = newcomer();
  let stale = search(&mut app, "a");
  let token = search(&mut app, "b");
  assert_eq!(app.ui.home.starter.search, StarterSearch::Searching);
  answer(
    &mut app,
    stale,
    Ok(json!({ "success": true, "items": [found(1)] })),
  );
  assert_eq!(app.ui.home.starter.search, StarterSearch::Searching);
  assert!(app.ui.home.starter.results.is_empty());
  answer(&mut app, token, Ok(json!({ "success": true, "items": [] })));
  assert_eq!(app.ui.home.starter.search, StarterSearch::Empty);
  for bad in [
    Err("offline".to_string()),
    Ok(json!({ "success": false, "offline": true })),
    Ok(json!({ "success": true, "items": 3 })),
  ] {
    let token = search(&mut app, "c");
    answer(&mut app, token, bad);
    assert_eq!(app.ui.home.starter.search, StarterSearch::Failed);
  }
}

#[test]
fn three_artists_at_most_and_the_field_stays_ready() {
  let mut app = newcomer();
  let effects = pick(&mut app, 1);
  assert!(matches!(effects[..], [Effect::FocusId(FIELD_ID)]));
  assert!(app.ui.home.starter.query.is_empty() && app.ui.home.starter.results.is_empty());
  pick(&mut app, 2);
  assert!(pick(&mut app, 3).is_empty());
  assert!(app.starter_full());
  ui(&mut app, UiMessage::StarterInput("more".to_string()));
  assert!(ui(&mut app, UiMessage::StarterSearch).is_empty());
  assert_eq!(app.starter_picked().len(), 3);
  ui(&mut app, UiMessage::StarterRemove(1));
  ui(&mut app, UiMessage::StarterRemove(7));
  let ids: Vec<&str> = app
    .starter_picked()
    .iter()
    .map(|artist| artist.ytm_id.as_str())
    .collect();
  assert_eq!(ids, [id(1), id(3)]);
  assert!(app.data.starter_artists.is_empty(), "nothing saved yet");
}

#[test]
fn the_chosen_artists_are_saved_and_the_row_asked() {
  let mut app = newcomer();
  assert!(
    ui(&mut app, UiMessage::StarterCreate).is_empty(),
    "none chosen"
  );
  pick(&mut app, 1);
  let effects = ui(&mut app, UiMessage::StarterCreate);
  assert!(effects.iter().any(|e| matches!(e, Effect::ScheduleSave(_))));
  assert_eq!(app.data.starter_artists[0].ytm_id, id(1));
  let job = job(&effects).expect("the row is asked");
  assert_eq!(job.seeds.len(), 1);
  assert!(app.ui.home.songs_busy && !app.starter_card_shown());
  assert!(toasts(&row(&mut app, &job, 8)).is_empty());
  assert_eq!(app.song_tracks().len(), 8);
  assert!(!app.starter_card_shown());
}

#[test]
fn a_row_that_does_not_come_brings_the_card_back_with_its_artists() {
  let mut app = newcomer();
  pick(&mut app, 1);
  let first = job(&ui(&mut app, UiMessage::StarterCreate)).expect("asked");
  let effects = row(&mut app, &first, 7);
  assert_eq!(toasts(&effects), ["Couldn't load recommendations"]);
  assert!(app.starter_card_shown());
  assert_eq!(app.starter_picked()[0].ytm_id, id(1));
  let again = job(&ui(&mut app, UiMessage::StarterCreate)).expect("asked again");
  assert!(again.token > first.token && !app.starter_card_shown());
}

#[test]
fn the_row_of_a_later_launch_that_fails_brings_the_card_back() {
  let data = UserData {
    starter_artists: vec![StarterArtist {
      ytm_id: id(1),
      name: "Artist 1".to_string(),
      avatar: None,
    }],
    ..UserData::default()
  };
  let mut app = app_with(data);
  let effects = app.start_home();
  assert!(!app.starter_card_shown());
  let job = job(&effects).expect("asked at launch");
  assert_eq!(toasts(&row(&mut app, &job, 0)).len(), 1);
  assert!(app.starter_card_shown());
  assert_eq!(app.starter_picked().len(), 1);
  app.data.blocked_artists = vec!["artist 1".to_string()];
  app.ui.home.starter.failed = false;
  assert!(app.generate_song_mixes(false).is_empty(), "nothing to ask");
  assert!(app.starter_card_shown(), "and the home is not left empty");
}

#[test]
fn a_row_of_other_seeds_in_flight_gives_way_to_the_chosen_artists() {
  let data = UserData {
    history: vec![Track {
      id: Some("heardheard1".to_string()),
      title: Some("Heard".to_string()),
      artist: Some("Someone".to_string()),
      platform: Some("youtube".to_string()),
      ..Track::default()
    }],
    ..UserData::default()
  };
  let mut app = app_with(data);
  let old = job(&app.start_home()).expect("the history is a seed");
  assert!(app.starter_card_shown());
  let mut silent = app_with(app.data.clone());
  let lost = job(&silent.start_home()).expect("asked");
  assert!(
    toasts(&row(&mut silent, &lost, 0)).is_empty(),
    "nothing chosen"
  );
  pick(&mut app, 1);
  let new = job(&ui(&mut app, UiMessage::StarterCreate)).expect("asked anew");
  assert_eq!(new.seeds[0].artist.as_deref(), Some("Artist 1"));
  assert!(row(&mut app, &old, 8).is_empty());
  assert!(app.song_tracks().is_empty() && app.ui.home.songs_busy);
}

#[test]
fn a_closed_card_stays_closed_at_the_next_launch() {
  let mut app = newcomer();
  let effects = ui(&mut app, UiMessage::StarterDismiss);
  let settings = effects
    .iter()
    .find_map(|effect| match effect {
      Effect::SaveSettings(settings) => Some(settings),
      _ => None,
    })
    .expect("saved");
  assert!(!app.starter_card_shown());
  let dir = crate::test_temp::TempDir::new("starter");
  let path = dir.join("native-settings.json");
  settings.save(&path).unwrap();
  let loaded = NativeSettings::load_or_import(&path, &LegacyStorage::default());
  assert!(loaded.starter_dismissed);
}

#[test]
fn replaced_data_leaves_nothing_of_the_card() {
  let mut app = newcomer();
  pick(&mut app, 1);
  let token = search(&mut app, "next");
  app.data_replaced();
  answer(
    &mut app,
    token,
    Ok(json!({ "success": true, "items": [found(2)] })),
  );
  assert!(app.starter_picked().is_empty() && app.ui.home.starter.results.is_empty());
}
