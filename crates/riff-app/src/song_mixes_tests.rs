use super::*;
use crate::account_worker::PageError;
use crate::app::Message;
use crate::clock::Clock;
use crate::i18n::I18n;
use crate::listen_log::{ListenLog, Read, SongInfo};
use crate::neighbours::{Reply, Reserve};
use crate::screens::Screen;
use crate::settings::NativeSettings;
use crate::taste::Order;
use crate::test_temp::TempDir;
use crate::ui::{PlayerMessage, UiMessage};
use crate::user_data::StarterArtist;
use crate::window::PersistedWindowState;
use iced::futures::executor::block_on;
use riff_core::services::ytm_radio::{Kind, Listed, Panel};
use riff_taste::{Device, DeviceId, DeviceKind, End, Listen, Moment, Origin, Source};
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};

const NOW: i64 = 1_800_000_000_000;
const DAY_MS: i64 = 86_400_000;

fn track(name: &str, artist: &str) -> Track {
  Track {
    id: Some(format!("{name:x<11}")),
    title: Some(format!("Song {name}")),
    artist: Some(artist.to_string()),
    platform: Some("youtube".to_string()),
    ..Track::default()
  }
}

fn tracks(prefix: &str, count: usize) -> Vec<Track> {
  (0..count)
    .map(|index| {
      track(
        &format!("{prefix}{index}"),
        &format!("{prefix} artist {index}"),
      )
    })
    .collect()
}

fn library() -> UserData {
  let dated = |tracks: Vec<Track>, days: i64| -> Vec<Track> {
    tracks
      .into_iter()
      .map(|track| Track {
        added_at: Some(NOW - days * DAY_MS),
        played_at: Some(NOW - days * DAY_MS),
        ..track
      })
      .collect()
  };
  let mut favorites = dated(tracks("new", 4), 1);
  favorites.extend(dated(tracks("old", 4), 60));
  UserData {
    favorites,
    history: dated(tracks("heard", 4), 1),
    ..UserData::default()
  }
}

fn job(data: &UserData) -> Job {
  let avoid = data.wave_avoid(NOW);
  let rules = Rules::new(data, &ListenStats::default(), &avoid);
  let seeds = choose_seeds(data, &rules);
  Job {
    token: 1,
    day: "2027-01-15".to_string(),
    refresh: 0,
    seeds,
    avoid,
    rules,
  }
}

fn starter(n: u8) -> StarterArtist {
  StarterArtist {
    ytm_id: format!("UCstarter{n:015}"),
    name: format!("Starter {n} & Friends"),
    avatar: None,
  }
}

fn beginner(count: u8) -> UserData {
  UserData {
    starter_artists: (1..=count).map(starter).collect(),
    ..UserData::default()
  }
}

/// `library` with `count` picked artists.
fn picked(count: u8) -> UserData {
  UserData {
    starter_artists: (1..=count).map(starter).collect(),
    ..library()
  }
}

fn artist_counts(tracks: &[Track]) -> HashMap<&str, usize> {
  let mut counts = HashMap::new();
  for track in tracks {
    *counts
      .entry(track.artist.as_deref().unwrap_or(""))
      .or_default() += 1;
  }
  counts
}

#[test]
fn the_row_holds_only_discoveries_in_whole_columns_with_their_artist() {
  let data = picked(3);
  let calls = Cell::new(0);
  let job = job(&data);
  let mixes = block_on(job.run(|body| {
    let index = calls.replace(calls.get() + 1);
    assert!(body.contains("\"youtubeOnly\":true"));
    assert!(body.contains("\"artistFallback\":true"));
    let mut page = vec![data.favorites[0].clone()];
    let mut remix = data.favorites[1].clone();
    remix.id = Some("remixremix0".to_string());
    remix.title = Some(format!("{} (Radio Edit)", remix.title_text()));
    page.push(remix);
    page.extend(tracks(&format!("r{index}-"), 10));
    async move { page }
  }));
  assert_eq!(calls.get(), 3, "one radio an artist");
  assert_eq!(mixes.tracks.len(), SONG_MIX_MAX);
  assert_eq!(mixes.source.as_deref(), Some("local"));
  assert_eq!(mixes.because.len(), SONG_MIX_MAX);
  assert!(
    mixes
      .tracks
      .iter()
      .all(|track| track.title_text().starts_with("Song r"))
  );
  let columns = columns(&mixes.tracks, &mixes.because);
  assert!(columns.iter().all(|(range, _)| range.len() == COLUMN));
  for n in 1..=3 {
    let name = starter(n).name;
    let of_artist = columns
      .iter()
      .filter(|(_, reason)| *reason == Some(name.as_str()));
    assert_eq!(of_artist.count(), 2);
  }
}

#[test]
fn an_artist_takes_three_places_at_most() {
  let calls = Cell::new(0);
  let mixes = block_on(job(&beginner(3)).run(|_| {
    let index = calls.replace(calls.get() + 1);
    let mut page: Vec<Track> = (0..6)
      .map(|n| track(&format!("z{index}{n}"), "Everywhere"))
      .collect();
    page.extend(tracks(&format!("p{index}-"), 10));
    async move { page }
  }));
  assert_eq!(mixes.tracks.len(), SONG_MIX_MAX);
  assert_eq!(artist_counts(&mixes.tracks)["Everywhere"], 3);
  assert!(artist_counts(&mixes.tracks).values().all(|&n| n <= 3));
}

#[test]
fn a_cover_of_a_like_stays_out_of_the_row() {
  let mut data = picked(1);
  data.favorites[0].title = Some("Get Lucky".to_string());
  data.favorites[0].artist = Some("Daft Punk".to_string());
  let mixes = block_on(job(&data).run(|_| {
    let mut cover = track("cover", "Tribute");
    cover.title = Some("Get Lucky".to_string());
    let mut named = track("named", "Somebody");
    named.title = Some("Get Lucky (Daft Punk cover)".to_string());
    let mut page = vec![cover, named];
    page.extend(tracks("ok", 4));
    async move { page }
  }));
  assert!(!mixes.tracks.is_empty());
  assert!(
    mixes
      .tracks
      .iter()
      .all(|track| track.title_text().starts_with("Song ok"))
  );
}

#[test]
fn discovery_mode_leaves_the_favorite_artists_out() {
  let mut data = picked(1);
  let page = || {
    let mut page = vec![
      track("same", "new artist 0"),
      track("both", "x & old artist 1"),
    ];
    page.extend(tracks("fresh", 2));
    page
  };
  let found = |data: &UserData| {
    let mixes = block_on(job(data).run(|_| {
      let page = page();
      async move { page }
    }));
    mixes
      .tracks
      .iter()
      .filter(|track| !track.title_text().starts_with("Song fresh"))
      .count()
  };
  assert_eq!(found(&data), 2);
  data.discovery = true;
  assert_eq!(found(&data), 0);
}

fn reasons(names: &[(&str, &[&str])]) -> BTreeMap<String, String> {
  names
    .iter()
    .flat_map(|(artist, ids)| {
      ids
        .iter()
        .map(|id| (format!("{id:x<11}"), (*artist).to_string()))
    })
    .collect()
}

#[test]
fn the_columns_hold_four_songs_of_one_seed() {
  let mut row = tracks("t", 10);
  let because = reasons(&[
    ("Justice", &["t0", "t1", "t2", "t3", "t4", "t5"]),
    ("Air", &["t6", "t7", "t8", "t9"]),
  ]);
  assert_eq!(
    columns(&row, &because),
    [
      (0..4, Some("Justice")),
      (4..6, Some("Justice")),
      (6..10, Some("Air"))
    ]
  );
  // A blocked song leaves: its column closes up.
  row.remove(1);
  assert_eq!(
    columns(&row, &because),
    [
      (0..4, Some("Justice")),
      (4..5, Some("Justice")),
      (5..9, Some("Air"))
    ]
  );
  // The row of the account, or a file written before the reasons.
  assert_eq!(
    columns(&row, &BTreeMap::new()),
    [(0..4, None), (4..8, None), (8..9, None)]
  );
  assert!(columns(&[], &because).is_empty());
}

#[test]
fn two_failures_in_a_row_stop_the_requests() {
  let calls = Cell::new(0);
  let mixes = block_on(job(&beginner(3)).run(|_| {
    calls.set(calls.get() + 1);
    async { Vec::new() }
  }));
  assert_eq!(calls.get(), 2);
  assert!(mixes.tracks.is_empty());
}

const ARTIST_RADIO: &str =
  include_str!("../../riff-core/tests/fixtures/ytm_next_radio_artist.json");

#[test]
fn a_chosen_artist_blocked_since_is_no_seed() {
  let mut data = beginner(2);
  data.blocked_artists = vec!["starter 1 & friends".to_string()];
  assert_eq!(job(&data).seeds, [starter(2)]);
  assert!(job(&UserData::default()).seeds.is_empty());
}

#[test]
fn a_chosen_artist_is_asked_by_id_and_nothing_of_the_library_is() {
  let data = picked(1);
  let job = job(&data);
  let body = job.body(&job.seeds[0]);
  assert_eq!(body["artistId"], json!(starter(1).ytm_id));
  assert_eq!(body["artist"], "Starter 1 & Friends");
  assert_eq!(body["limit"], 50);
  assert!(body["videoId"].is_null() && body["title"].is_null());
}

fn radio_fixture() -> Vec<Track> {
  let doc = serde_json::from_str(ARTIST_RADIO).expect("fixture JSON");
  riff_core::services::ytm_radio::parse_ytm_radio(&doc)
    .0
    .into_iter()
    .map(|item| serde_json::from_value(item).expect("track"))
    .collect()
}

#[test]
fn one_chosen_artist_fills_the_row_from_a_real_radio() {
  let mixes = block_on(job(&beginner(1)).run(|_| async { radio_fixture() }));
  assert!(mixes.tracks.len() >= SONG_MIX_MIN, "{}", mixes.tracks.len());
  assert!(
    mixes
      .because
      .values()
      .all(|name| name == "Starter 1 & Friends"),
    "the whole name, as chosen"
  );
}

#[test]
fn a_refresh_shows_other_songs_of_the_same_artists() {
  let row = |refresh| {
    let job = Job {
      refresh,
      ..job(&beginner(3))
    };
    let calls = Cell::new(0);
    let mixes = block_on(job.run(|_| {
      let page = tracks(&format!("p{}-", calls.replace(calls.get() + 1)), 25);
      async move { page }
    }));
    mixes.tracks
  };
  let (first, second, third) = (row(0), row(1), row(2));
  // The first row starts at the songs closest to each artist.
  let ids = |row: &[Track]| -> Vec<_> { row.iter().filter_map(|track| track.id.clone()).collect() };
  assert_eq!(ids(&first)[..2], ids(&tracks("p0-", 25))[..2],);
  assert_ne!(first, second);
  assert_ne!(second, third);
  assert_eq!(first, row(0));
}

#[test]
fn songs_of_one_reason_follow_each_other() {
  let song = |name: &str, reason: Option<&str>| (track(name, name), reason.map(str::to_string));
  let (row, because) = arrange(vec![
    song("a1", Some("Justice")),
    song("x1", Some("Air")),
    song("a2", Some("justice")),
    song("l1", Some(FROM_LIBRARY)),
    song("a3", Some("Justice")),
    song("y1", None),
    song("l2", Some(FROM_LIBRARY)),
    song("l3", Some(FROM_LIBRARY)),
    song("a4", Some("Justice")),
    song("a5", Some("Justice")),
    song("x2", Some("Air")),
  ]);
  let names: Vec<&str> = row
    .iter()
    .map(|track| track.artist.as_deref().unwrap_or(""))
    .collect();
  // The fifth song of an artist would be alone in its column.
  assert_eq!(
    names,
    [
      "a1", "a2", "a3", "a4", "l1", "l2", "l3", "x1", "y1", "a5", "x2"
    ]
  );
  assert_eq!(
    columns(&row, &because),
    [
      (0..4, Some("Justice")),
      (4..7, Some(FROM_LIBRARY)),
      (7..11, None)
    ]
  );
}

fn video(n: usize) -> String {
  format!("video{n:06}")
}

fn known(n: usize) -> Track {
  Track {
    id: Some(video(n)),
    title: Some(format!("Invented {n}")),
    artist: Some(format!("Painter {n}")),
    duration: Some(200.0),
    platform: Some("ytmusic".to_string()),
    ..Track::default()
  }
}

/// A file of the library, never a video.
fn file(n: usize) -> Track {
  Track {
    id: Some(format!("local_{n}")),
    title: Some(format!("File {n}")),
    artist: Some("Home Band".to_string()),
    duration: Some(200.0),
    path: Some(format!("/music/album/{n}.mp3")),
    url: Some(format!("file:///music/album/{n}.mp3")),
    platform: Some("local".to_string()),
    ..Track::default()
  }
}

fn listen(song: &str, info: &Track, start_ms: i64) -> (Listen, SongInfo) {
  let listen = Listen {
    song: riff_taste::SongId::new(song),
    device: Device {
      id: DeviceId(0),
      kind: DeviceKind::Computer,
    },
    source: Source::Riff,
    start: Moment {
      ms: start_ms,
      offset_minutes: 60,
    },
    estimated: false,
    lasted: Some(200),
    heard: Some(200),
    idle_start: Some(0),
    idle_end: Some(0),
    muted: false,
    end: Some(End::Ended),
    origin: Origin::List,
    picked: true,
    kept: false,
  };
  let info = SongInfo {
    title: info.title.clone().unwrap_or_default(),
    artist: info.artist.clone().unwrap_or_default(),
    seconds: Some(200),
  };
  (listen, info)
}

/// Ten songs, each heard three times, and the radio page of each: twelve songs of as many strangers.
fn profile() -> (UserData, ListenLog, Reserve) {
  let data = UserData {
    favorites: (0..5).map(known).collect(),
    ..UserData::default()
  };
  let mut log = ListenLog::new(7);
  log.extend((0..30).map(|n| {
    let at = NOW - (1 + n as i64 / 3) * DAY_MS + n as i64 * 300_000;
    listen(&format!("ytmusic:{}", video(n % 10)), &known(n % 10), at)
  }));
  let mut reserve = Reserve::default();
  reserve.loaded = true;
  let listed = |n: usize| Listed {
    id: video(n),
    title: format!("Found {n}"),
    artist: format!("Stranger {n}"),
    album: None,
    seconds: Some(200),
    year: None,
    kind: Some(Kind::Audio),
    cover: format!("https://i.ytimg.com/vi/{}/mqdefault.jpg", video(n)),
  };
  for seed in 0..10 {
    let panel = Panel {
      seed: Some(video(seed)),
      lyrics: None,
      songs: std::iter::once(seed)
        .chain((0..12).map(|i| 1000 + seed * 100 + i))
        .map(listed)
        .collect(),
    };
    reserve.receive(
      &panel,
      Moment {
        ms: NOW - DAY_MS,
        offset_minutes: 60,
      },
    );
  }
  (data, log, reserve)
}

/// Adds to `effects` what every task of the engine, run in `dir`, brings.
fn play_out(app: &mut App, mut effects: Vec<Effect>, dir: &TempDir) -> Vec<Effect> {
  let mut at = 0;
  while at < effects.len() {
    if let Effect::Taste(job) = &effects[at] {
      let mut job = (**job).clone();
      for order in &mut job.orders {
        if let Order::Rebuild(input) = order {
          input.dir = dir.to_path_buf();
        }
      }
      let more = app.update(Message::Taste(Box::new(job.run())));
      effects.extend(more);
    }
    at += 1;
  }
  effects
}

fn unread(data: UserData) -> App {
  let mut app = App::new(
    PersistedWindowState::default(),
    NativeSettings::default(),
    I18n::default(),
  )
  .with_data(data);
  app.clock = Clock::fixed(NOW, 60);
  app.ui.explore.system_region = Some(Some("FR".to_string()));
  app
}

/// The application launched, its files read and the engine done.
fn launched(data: UserData, log: ListenLog, reserve: Reserve, dir: &TempDir) -> (App, Vec<Effect>) {
  let mut app = unread(data);
  let mut effects = app.start_home();
  effects.extend(app.update(Message::ListenLogRead(Box::new(Read { log, dirty: false }))));
  let loaded = Reply::Loaded(Box::new(reserve));
  effects.extend(app.update(Message::Neighbours(loaded)));
  let effects = play_out(&mut app, effects, dir);
  (app, effects)
}

fn send(app: &mut App, message: Message, dir: &TempDir) -> Vec<Effect> {
  let effects = app.update(message);
  play_out(app, effects, dir)
}

fn refresh(app: &mut App, dir: &TempDir) -> Vec<Effect> {
  send(app, Message::Ui(UiMessage::HomeRefresh), dir)
}

fn radios(effects: &[Effect]) -> Vec<&Job> {
  effects
    .iter()
    .filter_map(|effect| match effect {
      Effect::GenerateSongMixes(job) => Some(&**job),
      _ => None,
    })
    .collect()
}

/// No request of "For you" among `effects`.
fn asks_nothing(effects: &[Effect]) -> bool {
  radios(effects).is_empty()
    && !effects.iter().any(|effect| {
      matches!(effect, Effect::CoreJson { path, .. } if ["/api/radio", "/api/vibe"].contains(path))
    })
}

fn row_ids(app: &App) -> Vec<String> {
  let tracks = app.song_tracks().iter();
  tracks.filter_map(|track| track.id.clone()).collect()
}

#[test]
fn a_filled_profile_without_an_account_asks_nothing_for_the_row() {
  let dir = TempDir::new("for-you-quiet");
  let (data, log, reserve) = profile();
  let (mut app, mut effects) = launched(data, log, reserve, &dir);
  let mixes = app.data.song_mixes.as_ref().expect("row");
  assert_eq!(mixes.source.as_deref(), Some(SOURCE_TASTE));
  assert_eq!(mixes.tracks.len(), SONG_MIX_MAX);
  assert!(
    mixes
      .because
      .values()
      .all(|name| name.starts_with("Painter"))
  );
  assert!(!mixes.because.is_empty());
  effects.extend(refresh(&mut app, &dir));
  let discovery = crate::prefs::SettingsMessage::SetBool(crate::prefs::BoolKey::Discovery, true);
  effects.extend(send(&mut app, Message::Settings(discovery), &dir));
  let radio = Message::Player(PlayerMessage::PlayMyWave);
  effects.extend(send(&mut app, radio, &dir));
  assert!(app.player.radio && app.player.my_wave);
  assert!(asks_nothing(&effects), "{effects:?}");
  // Only the covers of the songs on screen.
  let covers = |app: &App| {
    let mut urls = Vec::new();
    crate::screens::home::song_cover_urls(app, &mut urls);
    urls
  };
  assert!(covers(&app).is_empty());
  let seen = UiMessage::HomeRowSeen(crate::ui::HomeRow::Songs, true);
  send(&mut app, Message::Ui(seen), &dir);
  assert!(!covers(&app).is_empty());
}

#[test]
fn each_refresh_draws_another_row_after_a_restart_too() {
  let dir = TempDir::new("for-you-draws");
  let (data, log, reserve) = profile();
  let (mut app, _) = launched(data, log.clone(), reserve.clone(), &dir);
  let first = row_ids(&app);
  refresh(&mut app, &dir);
  let second = row_ids(&app);
  assert_ne!(first, second);
  let (mut app, _) = launched(app.data.clone(), log, reserve, &dir);
  assert_eq!(row_ids(&app), second, "the row of the day stays");
  refresh(&mut app, &dir);
  assert_ne!(row_ids(&app), second);
  assert_eq!(
    app.data.song_mixes.as_ref().map(|mixes| mixes.refresh),
    Some(2)
  );
}

#[test]
fn an_empty_reserve_keeps_the_row_of_the_day_before() {
  let dir = TempDir::new("for-you-empty");
  let (mut data, log, _) = profile();
  data.song_mixes = Some(SongMixes {
    day: Some("2027-01-14".to_string()),
    tracks: tracks("old", 8),
    ..SongMixes::default()
  });
  let mut reserve = Reserve::default();
  reserve.loaded = true;
  let (app, effects) = launched(data, log, reserve, &dir);
  assert!(asks_nothing(&effects));
  assert!(!app.ui.home.songs_busy);
  assert_eq!(app.song_tracks(), tracks("old", 8));
}

#[test]
fn a_new_listener_asks_the_radios_of_the_picked_artists_only() {
  let dir = TempDir::new("for-you-beginner");
  let mut reserve = Reserve::default();
  reserve.loaded = true;
  let (app, effects) = launched(beginner(2), ListenLog::new(7), reserve.clone(), &dir);
  let asked = radios(&effects);
  assert_eq!(asked.len(), 1);
  assert_eq!(asked[0].seeds, [starter(1), starter(2)]);
  assert_eq!(asked[0].token, app.ui.home.songs_token);
  assert!(app.ui.home.songs_busy);
  let (app, effects) = launched(UserData::default(), ListenLog::new(7), reserve, &dir);
  assert!(asks_nothing(&effects) && !app.ui.home.songs_busy);
}

#[test]
fn only_local_files_give_those_never_played_even_without_network() {
  let dir = TempDir::new("for-you-files");
  let data = UserData {
    local_files: (0..12).map(file).collect(),
    ..UserData::default()
  };
  let mut log = ListenLog::new(7);
  log.extend([listen("local:local_0", &file(0), NOW - DAY_MS)]);
  let mut reserve = Reserve::default();
  reserve.loaded = true;
  let (mut app, effects) = launched(data, log, reserve, &dir);
  assert!(asks_nothing(&effects));
  assert_eq!(app.song_tracks().len(), 11);
  let mixes = app.data.song_mixes.as_ref().expect("row");
  assert!(mixes.because.values().all(|reason| reason == FROM_LIBRARY));
  assert_eq!(mixes.because.len(), 11);
  send(&mut app, Message::Ui(UiMessage::NetworkStatus(false)), &dir);
  assert!(app.row_plays_offline());
  refresh(&mut app, &dir);
  assert_eq!(
    app.data.song_mixes.as_ref().map(|mixes| mixes.refresh),
    Some(1)
  );
}

#[test]
fn a_row_with_streamed_songs_does_not_play_without_network() {
  let mut app = unread(UserData::default());
  app.data.song_mixes = Some(SongMixes {
    tracks: vec![file(0), known(1)],
    ..SongMixes::default()
  });
  assert!(!app.row_plays_offline());
  app.data.song_mixes.as_mut().unwrap().tracks[1].is_cached = true;
  assert!(app.row_plays_offline());
}

#[test]
fn an_account_that_fails_hands_over_to_the_engine() {
  let dir = TempDir::new("for-you-account");
  let (data, log, reserve) = profile();
  let (mut app, _) = launched(data, log, reserve, &dir);
  app.data.song_mixes = None;
  app.ui.home.songs_busy = true;
  app.ui.home.songs_token += 1;
  app.ui.home.radio_wanted = true;
  let token = app.ui.home.songs_token;
  app.ui.manage.youtube.reads.opening = Some(crate::ytm_daily::Opening {
    serial: 1,
    token: Some(token),
    by_itself: false,
  });
  app.settings.ytm_account = true;
  let effects = app.ytm_visited(1, Err(PageError::Changed));
  assert!(app.ui.home.radio_wanted && app.ui.home.songs_busy);
  let effects = [effects, send(&mut app, Message::CloseMenu, &dir)].concat();
  assert!(asks_nothing(&effects));
  assert!(app.player.my_wave, "played as it arrives");
}

#[test]
fn a_failed_engine_leaves_the_row_and_no_radio_waiting() {
  let mut app = unread(library());
  app.update(Message::Player(PlayerMessage::PlayMyWave));
  assert!(app.ui.home.songs_busy && app.ui.home.radio_wanted);
  let effects = app.for_you_answered(false);
  assert!(!app.ui.home.songs_busy && !app.ui.home.radio_wanted);
  assert_eq!(effects, [toast_effect("Couldn't load recommendations")]);
  assert!(app.for_you_answered(true).is_empty(), "answered once");
}

#[test]
fn radio_with_nothing_to_play_says_what_for_you_learns_from() {
  let mut app = unread(UserData::default());
  app.update(Message::Player(PlayerMessage::PlayMyWave));
  assert_eq!(app.for_you_answered(true), [toast_effect(NOTHING_YET)]);
  assert!(!app.ui.home.songs_busy);
}

#[test]
fn thirty_counted_listens_end_the_radios_of_the_picked_artists() {
  for (plays, asked) in [(29, 1), (30, 0)] {
    let mut app = unread(beginner(1));
    let stat = crate::listen_stats::Stat {
      plays,
      ..Default::default()
    };
    app
      .stats
      .tracks
      .insert("youtube:counted0000".to_string(), stat);
    app.update(Message::Ui(UiMessage::HomeRefresh));
    assert_eq!(radios(&app.for_you_answered(true)).len(), asked, "{plays}");
  }
}

#[test]
fn an_answer_to_a_dropped_question_changes_nothing() {
  let mut app = unread(beginner(1));
  app.update(Message::Ui(UiMessage::HomeRefresh));
  app.drop_pending_mixes();
  assert!(app.for_you_answered(true).is_empty());
}

#[test]
fn a_question_is_still_answered_after_the_listens_are_cleared() {
  let dir = TempDir::new("for-you-cleared");
  let (data, log, reserve) = profile();
  let (mut app, _) = launched(data, log, reserve, &dir);
  // The task under way answers once the engine it asked is gone.
  let mut effects = app.update(Message::Ui(UiMessage::HomeRefresh));
  assert!(app.ui.home.songs_busy);
  effects.extend(app.update(Message::Ui(UiMessage::ClearListening)));
  let effects = play_out(&mut app, effects, &dir);
  let release = send(&mut app, Message::ListenLogReplaced, &dir);
  assert!(!app.ui.home.songs_busy, "never left waiting");
  assert!(radios(&effects).is_empty() && radios(&release).is_empty());
}

#[test]
fn the_home_shown_again_asks_for_an_empty_row_and_sends_nothing() {
  let mut app = unread(beginner(1));
  app.ui.home.started = true;
  app.ui.home.starter.failed = true;
  app.on_show(Screen::Home);
  assert!(app.ui.home.songs_busy && app.ui.home.starter.failed);
  assert!(app.for_you_answered(true).is_empty());
  assert!(!app.ui.home.songs_busy && app.ui.home.starter.failed);
  app.data.song_mixes = Some(SongMixes {
    tracks: tracks("row", 1),
    ..SongMixes::default()
  });
  app.on_show(Screen::Home);
  assert!(!app.ui.home.songs_busy);
}

#[test]
fn clearing_the_listens_takes_the_row_drawn_from_them_and_leaves_that_of_the_picked_artists() {
  let dir = TempDir::new("for-you-forgotten");
  let (data, log, reserve) = profile();
  let (mut app, _) = launched(data, log, reserve, &dir);
  let row = app.data.song_mixes.clone().expect("a row");
  assert!(!row.because.is_empty(), "named after what was listened to");
  app.data.ytm_sync.home.next_row = Some(row);
  send(&mut app, Message::Ui(UiMessage::ClearListening), &dir);
  send(&mut app, Message::ListenLogReplaced, &dir);
  let kept = serde_json::to_string(&app.data).expect("data");
  assert!(!kept.contains("Stranger"), "{kept}");
  send(&mut app, Message::Navigate(Screen::Home), &dir);
  assert!(app.data.song_mixes.is_none(), "nothing to draw it from");

  let mut app = unread(beginner(1));
  let picked = SongMixes {
    source: Some(SOURCE_LOCAL.to_string()),
    tracks: tracks("row", 8),
    ..SongMixes::default()
  };
  app.data.song_mixes = Some(picked.clone());
  app.update(Message::Ui(UiMessage::ClearListening));
  assert_eq!(app.data.song_mixes, Some(picked));
}
