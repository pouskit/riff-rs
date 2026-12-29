//! Tests of what the YouTube Music account brings to the home. The page is simulated: its answers are injected.

use super::*;
use crate::account_worker::Visit;
use crate::app::Message;
use crate::clock::Clock;
use crate::i18n::I18n;
use crate::listen_log::{ImportJob, ListenLog, Read, SongInfo};
use crate::manage::ManageMessage;
use crate::neighbours::{Reply, Reserve};
use crate::refusals::Refusal;
use crate::settings::NativeSettings;
use crate::taste::Order;
use crate::test_temp::TempDir;
use crate::user_data::UserData;
use crate::window::PersistedWindowState;
use riff_core::radio::NoPage;
use riff_core::services::ytm_radio::{Kind, Listed, Panel};
use riff_taste::{Device, DeviceId, DeviceKind, Listen, Moment, Origin, Source};
use serde_json::json;
use std::path::Path;

/// 2026-12-29 at 08:00 in Paris.
const NOW_MS: i64 = 1_798_527_600_000;
const HOUR: i64 = 3_600_000;

fn video_id(n: usize) -> String {
  format!("vid{n:08}")
}

fn track(n: usize) -> Track {
  Track {
    id: Some(video_id(n)),
    title: Some(format!("Invented {n}")),
    artist: Some(format!("Painter {n}")),
    duration: Some(200.0),
    platform: Some("ytmusic".to_string()),
    ..Track::default()
  }
}

fn item(n: usize) -> Value {
  json!({ "id": video_id(n), "title": format!("Invented {n}"), "artist": format!("Painter {n}"),
    "duration": 200, "platform": "ytmusic" })
}

fn shelves(of: &[&[usize]]) -> Vec<Vec<Track>> {
  of.iter()
    .map(|shelf| shelf.iter().map(|&n| track(n)).collect())
    .collect()
}

fn clock_at(app: &mut App, ms: i64) {
  app.clock = Clock::fixed(ms, 60);
}

/// A folder without any file of Riff.
fn nowhere() -> std::path::PathBuf {
  std::env::temp_dir().join(format!("riff-none-{}", std::process::id()))
}

/// Signed in, everything read, the home on screen.
fn app_with(data: UserData, log: ListenLog) -> App {
  let mut app = App::new(
    PersistedWindowState::default(),
    NativeSettings::default(),
    I18n::default(),
  )
  .with_data(data);
  clock_at(&mut app, NOW_MS);
  app.settings.ytm_account = true;
  app.settings.ytm_daily = true;
  app.ui.explore.system_region = Some(Some("FR".to_string()));
  app.ui.home.started = true;
  app.screen = Screen::Home;
  let none = nowhere();
  let mut effects = app.update(Message::ListenLogRead(Box::new(Read { log, dirty: false })));
  let reserve = Reserve::load(&none.join("neighbours.json"), 0);
  effects.extend(app.update(Message::Neighbours(Reply::Loaded(Box::new(reserve)))));
  // The engine is built: a task left unanswered would keep it from any question.
  play_out(&mut app, effects, &none);
  app
}

fn app() -> App {
  app_with(UserData::default(), ListenLog::new(7))
}

/// The serial of an opening among `effects`, and whether it reads the history.
fn opening(effects: &[Effect]) -> Option<(u64, bool)> {
  effects.iter().find_map(|effect| match effect {
    Effect::YtmVisit(serial, history) => Some((*serial, *history)),
    _ => None,
  })
}

fn refresh(app: &mut App) -> (u64, bool) {
  // The row the engine of a test never drew.
  app.ui.home.songs_busy = false;
  let effects = app.update(Message::Ui(UiMessage::HomeRefresh));
  // The mixes are drawn again too.
  let effects = play_out(app, effects, &nowhere());
  opening(&effects).expect("the page is opened")
}

fn answer(app: &mut App, serial: u64, result: Result<Visit, PageError>) -> Vec<Effect> {
  app.update(Message::Manage(ManageMessage::YtmVisited(
    serial,
    result.map(Box::new),
  )))
}

fn visit(mixes: &[usize], history: Option<&[&[usize]]>) -> Visit {
  Visit {
    mixes: mixes.iter().map(|&n| item(n)).collect(),
    history: history.map(|shelves| {
      Ok(
        shelves
          .iter()
          .map(|shelf| shelf.iter().map(|&n| item(n)).collect())
          .collect(),
      )
    }),
  }
}

fn import_of(effects: &[Effect]) -> Option<ImportJob> {
  effects.iter().find_map(|effect| match effect {
    Effect::ImportListens(ImportFrom::Youtube, job) => Some((**job).clone()),
    _ => None,
  })
}

/// Runs the import in `dir` and hands its answer to the application.
fn imported(app: &mut App, mut job: ImportJob, dir: &Path) -> Vec<Effect> {
  job.dir = dir.to_path_buf();
  let done = job.run().map(Box::new);
  app.update(Message::ListenLogImported(ImportFrom::Youtube, done))
}

/// A refresh which reads this history, imported in `dir`.
fn read_history(app: &mut App, dir: &Path, history: &[&[usize]]) {
  let (serial, asked) = refresh(app);
  assert!(asked, "the history is asked");
  let effects = answer(app, serial, Ok(visit(&[], Some(history))));
  if let Some(job) = import_of(&effects) {
    imported(app, job, dir);
  }
}

/// Adds to `effects` what every task of the engine, run in `dir`, brings.
fn play_out(app: &mut App, mut effects: Vec<Effect>, dir: &Path) -> Vec<Effect> {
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

fn of_source(app: &App, source: Source) -> Vec<&Listen> {
  let listens = app.journal.log.listens().iter();
  listens.filter(|listen| listen.source == source).collect()
}

fn heard_ids(app: &App) -> Vec<&str> {
  let mut ids: Vec<&str> = of_source(app, Source::Youtube)
    .iter()
    .map(|listen| listen.song.as_str())
    .collect();
  ids.sort_unstable();
  ids
}

fn ids(tracks: &[Track]) -> Vec<&str> {
  tracks.iter().filter_map(|t| t.id.as_deref()).collect()
}

fn dates(plays: &[(Track, i64)]) -> Vec<(String, i64)> {
  plays
    .iter()
    .map(|(track, at)| (video(track).to_string(), *at))
    .collect()
}

#[test]
fn a_first_read_dates_by_the_rank_of_the_period() {
  let many: Vec<Vec<usize>> = (0..14).map(|n| vec![n]).collect();
  let many: Vec<&[usize]> = many.iter().map(Vec::as_slice).collect();
  let plays = dated(&shelves(&many), &[], 0, NOW_MS);
  assert_eq!(plays.len(), 12, "twelve periods at most");
  let ago: Vec<i64> = plays
    .iter()
    .map(|(_, at)| (NOW_MS - at + HOUR) / DAY_MS)
    .collect();
  assert_eq!(ago, [0, 1, 4, 10, 40, 70, 100, 130, 160, 190, 220, 250]);
  let twice = dated(&shelves(&[&[1, 2], &[1]]), &[], 0, NOW_MS);
  assert_eq!(twice.len(), 3, "one period, one listen");
  assert!(twice.iter().all(|(_, at)| *at < NOW_MS));
}

#[test]
fn what_is_above_the_old_start_was_heard_between_the_two_reads() {
  let seen = marker(&shelves(&[&[1, 2, 3], &[4, 5, 6]]));
  let then = NOW_MS - 8 * HOUR;
  let next = shelves(&[&[10, 11, 12, 1, 2, 3], &[4, 5, 6]]);
  let plays = dates(&dated(&next, &seen, then, NOW_MS));
  assert_eq!(
    plays,
    [
      (video_id(10), NOW_MS - 2 * HOUR),
      (video_id(11), NOW_MS - 4 * HOUR),
      (video_id(12), NOW_MS - 6 * HOUR),
    ]
  );
  assert!(dated(&shelves(&[&[1, 2, 3], &[4, 5, 6]]), &seen, then, NOW_MS).is_empty());
}

#[test]
fn a_song_played_again_does_not_hide_the_old_start() {
  let seen = marker(&shelves(&[&[1, 2, 3, 4, 5, 6, 7]]));
  let new = |order: &[usize]| {
    let plays = dated(&shelves(&[order]), &seen, NOW_MS - HOUR, NOW_MS);
    ids(&plays.into_iter().map(|play| play.0).collect::<Vec<_>>())
      .iter()
      .map(ToString::to_string)
      .collect::<Vec<_>>()
  };
  assert_eq!(new(&[3, 1, 2, 4, 5, 6, 7]), [video_id(3)]);
  assert_eq!(new(&[4, 20, 1, 2, 3, 5, 6, 7]), [video_id(4), video_id(20)]);
  // Short lists too.
  let seen = marker(&shelves(&[&[1, 2]]));
  let plays = dated(&shelves(&[&[2, 1]]), &seen, NOW_MS - HOUR, NOW_MS);
  assert_eq!(dates(&plays).len(), 1);
}

#[test]
fn a_lost_start_takes_the_new_songs_of_the_first_period_only() {
  let seen = marker(&shelves(&[&[1, 2, 3, 4, 5]]));
  let next = shelves(&[&[10, 1, 11], &[12, 13]]);
  let plays = dated(&next, &seen, NOW_MS - 30 * DAY_MS, NOW_MS);
  assert_eq!(
    ids(&plays.iter().map(|p| p.0.clone()).collect::<Vec<_>>()),
    [video_id(10), video_id(11)]
  );
  assert!(plays.iter().all(|(_, at)| NOW_MS - at < DAY_MS));
  // A date lost from the file spreads nothing over years.
  for seen_ms in [0, i64::MIN, 1] {
    let plays = dated(&next, &seen, seen_ms, NOW_MS);
    assert!(plays.iter().all(|(_, at)| NOW_MS - at < 31 * DAY_MS));
  }
  // A clock set back since the last read dates nothing ahead of now.
  let plays = dated(&next, &seen, NOW_MS + DAY_MS, NOW_MS);
  assert!(plays.iter().all(|(_, at)| *at < NOW_MS));
}

#[test]
fn the_history_enters_the_log_as_another_device_once() {
  let dir = TempDir::new("ytm-history");
  let mut app = app();
  read_history(&mut app, &dir, &[&[1, 2], &[3]]);
  let rows = of_source(&app, Source::Youtube);
  assert_eq!(rows.len(), 3);
  assert!(rows.iter().all(|row| row.estimated
    && !row.picked
    && row.origin == Origin::Import
    && row.device.kind == DeviceKind::Other));
  assert_eq!(app.data.ytm_sync.home.seen.len(), 3);
  assert!(
    app.data.history.is_empty(),
    "the statistics do not take them"
  );

  clock_at(&mut app, NOW_MS + DAY_MS);
  let (serial, _) = refresh(&mut app);
  let effects = answer(&mut app, serial, Ok(visit(&[], Some(&[&[1, 2], &[3]]))));
  assert!(import_of(&effects).is_none(), "the same page adds nothing");
  clock_at(&mut app, NOW_MS + 2 * DAY_MS);
  read_history(&mut app, &dir, &[&[4, 5, 1, 2], &[3]]);
  assert_eq!(of_source(&app, Source::Youtube).len(), 5);
}

#[test]
fn the_history_is_read_once_a_day() {
  let mut app = app();
  let (serial, history) = refresh(&mut app);
  assert!(history);
  answer(&mut app, serial, Err(PageError::TimedOut));
  app.ui.home.songs_busy = false;
  assert!(!refresh(&mut app).1, "failed or not");
  // A clock set back a day gives no second read.
  app.ui.home.songs_busy = false;
  app.ui.manage.youtube.reads.opening = None;
  clock_at(&mut app, NOW_MS - DAY_MS);
  assert!(!refresh(&mut app).1);
}

#[test]
fn an_import_that_cannot_be_written_keeps_the_old_start() {
  let mut app = app();
  let (serial, _) = refresh(&mut app);
  let effects = answer(&mut app, serial, Ok(visit(&[], Some(&[&[1]]))));
  assert!(import_of(&effects).is_some());
  app.update(Message::ListenLogImported(
    ImportFrom::Youtube,
    Err(ImportFailure::Unwritable),
  ));
  assert!(app.data.ytm_sync.home.seen.is_empty());
}

#[test]
fn what_was_cleared_does_not_come_back() {
  let dir = TempDir::new("ytm-clear");
  let mut app = app();
  read_history(&mut app, &dir, &[&[1, 2]]);
  app.clear_listen_log();
  clock_at(&mut app, NOW_MS + DAY_MS);
  read_history(&mut app, &dir, &[&[1, 2]]);
  assert!(app.journal.log.listens().is_empty());
}

#[test]
fn private_listening_notes_nothing_of_the_account() {
  let mut app = app();
  app.set_private(true);
  let (serial, history) = refresh(&mut app);
  assert!(!history, "not even asked");
  answer(&mut app, serial, Ok(visit(&[], Some(&[&[1]]))));

  // Switched on while the page is read, then off again.
  let mut app = self::app();
  let (serial, _) = refresh(&mut app);
  app.set_private(true);
  app.set_private(false);
  let effects = answer(&mut app, serial, Ok(visit(&[], Some(&[&[1]]))));
  assert!(import_of(&effects).is_none());
  assert!(app.data.ytm_sync.home.seen.is_empty());

  // By itself, the whole answer is dropped.
  let mut app = self::app();
  let (serial, _) = opening(&app.ytm_daily_due()).expect("opened");
  app.set_private(true);
  let mixes: Vec<usize> = (0..10).collect();
  answer(&mut app, serial, Ok(visit(&mixes, Some(&[&[1]]))));
  assert!(app.data.ytm_sync.home.next_row.is_none());
  assert!(app.ui.manage.youtube.reads.proposed.is_none());
  assert!(app.data.ytm_sync.home.seen.is_empty());
}

/// A listen of video `n` in the log, told by `source`.
fn told(n: usize, source: Source, ms: i64) -> (Listen, SongInfo) {
  let listen = Listen {
    song: SongId::new(&format!("ytmusic:other-{n}")),
    device: Device {
      id: DeviceId(7),
      kind: DeviceKind::Computer,
    },
    source,
    start: Moment {
      ms,
      offset_minutes: 60,
    },
    estimated: false,
    lasted: Some(200),
    heard: Some(200),
    idle_start: Some(0),
    idle_end: Some(0),
    muted: false,
    end: None,
    origin: Origin::List,
    picked: true,
    kept: false,
  };
  let info = SongInfo {
    title: format!("Invented {n}"),
    artist: format!("Painter {n}"),
    seconds: Some(200),
  };
  (listen, info)
}

#[test]
fn a_dated_listen_of_the_same_title_is_that_line_of_youtube() {
  for source in [
    Source::Riff,
    Source::Lastfm,
    Source::Takeout,
    Source::Spotify,
  ] {
    let dir = TempDir::new("ytm-doubles");
    let mut log = ListenLog::new(7);
    log.extend([
      told(1, source, NOW_MS - 20 * HOUR),
      told(2, source, NOW_MS - 3 * DAY_MS),
    ]);
    let mut app = app_with(UserData::default(), log);
    read_history(&mut app, &dir, &[&[1, 2, 3]]);
    assert_eq!(
      heard_ids(&app),
      ["ytmusic:vid00000002", "ytmusic:vid00000003"],
      "{source:?}"
    );
    assert_eq!(app.journal.log.listens().len(), 4, "nothing lost");
  }
}

#[test]
fn a_file_that_comes_after_takes_the_lines_of_youtube_it_doubles() {
  let dir = TempDir::new("ytm-after");
  let mut app = app();
  read_history(&mut app, &dir, &[&[1, 2]]);
  let scrobbles = vec![riff_core::services::lastfm::Scrobble {
    artist: "Painter 1".to_string(),
    title: "Invented 1".to_string(),
    at: (NOW_MS - 5 * HOUR) / 1000,
  }];
  let past = Past::Lastfm {
    scrobbles: Arc::new(scrobbles),
    library: Vec::new(),
  };
  let Some(Effect::ImportListens(from, mut job)) = app.import_past(ImportFrom::Lastfm, past) else {
    panic!("no import");
  };
  job.dir = dir.to_path_buf();
  let done = job.run().map(Box::new);
  app.update(Message::ListenLogImported(from, done));
  assert_eq!(heard_ids(&app), ["ytmusic:vid00000002"]);
  assert_eq!(of_source(&app, Source::Lastfm).len(), 1);
}

#[test]
fn the_share_of_youtube_follows_what_is_listened_to() {
  let mut home = YtmHome::default();
  assert_eq!(guest_places(&home), 16);
  (home.guests_shown, home.others_shown) = (160, 80);
  (home.guests_heard, home.others_heard) = (16, 8);
  assert!((14..=18).contains(&guest_places(&home)));
  home.guests_heard = 80;
  assert_eq!(guest_places(&home), 20);
  (home.guests_heard, home.others_heard) = (0, 60);
  assert_eq!(guest_places(&home), 8);
  // A damaged file gives no nonsense.
  home.guests_heard = i64::MIN;
  home.others_shown = i64::MAX;
  assert!((8..=20).contains(&guest_places(&home)));
}

/// The row "For you" after a refresh that read these mixes.
fn sorted(app: &mut App, dir: &Path, mixes: &[usize]) {
  let (serial, _) = refresh(app);
  let effects = answer(app, serial, Ok(visit(mixes, None)));
  play_out(app, effects, dir);
}

#[test]
fn the_row_opens_on_what_youtube_proposes_without_what_is_refused_or_already_shown() {
  let dir = TempDir::new("ytm-row");
  let mut app = app();
  app.data.toggle_block_track(&track(2));
  app.ui.home.now.list.tracks = vec![track(3)];
  let mixes: Vec<usize> = (0..30).collect();
  sorted(&mut app, &dir, &mixes);
  assert!(!app.ui.home.songs_busy);
  let row = app.data.song_mixes.clone().expect("a row");
  assert_eq!(row.source.as_deref(), Some(SOURCE_ACCOUNT));
  assert_eq!(row.tracks.len(), 16);
  assert_eq!(
    &ids(&row.tracks)[..3],
    [video_id(0), video_id(1), video_id(4)]
  );
  assert!(row.because.values().all(|reason| reason == FROM_ACCOUNT));
  assert_eq!(app.data.ytm_sync.home.guests_shown, 16);

  // Heard from the row: counted once, on its side.
  app.player.asked.origin = Origin::ForYou;
  assert!(app.ytm_heard(&row.tracks[0]).is_some());
  assert!(app.ytm_heard(&row.tracks[0]).is_none());
  assert!(app.ytm_heard(&track(99)).is_none());
  assert_eq!(app.data.ytm_sync.home.guests_heard, 1);
}

#[test]
fn a_silent_engine_leaves_the_list_of_youtube_as_it_came() {
  let mut app = app();
  let (serial, _) = refresh(&mut app);
  let mixes: Vec<usize> = (0..10).collect();
  answer(&mut app, serial, Ok(visit(&mixes, None)));
  app.guests_answered(false);
  let row = app.data.song_mixes.clone().expect("a row");
  assert_eq!(row.tracks.len(), 10);
  assert!(row.because.is_empty());
  assert_eq!(app.data.ytm_sync.home.guests_shown, 0, "nothing to compare");
}

#[test]
fn a_row_read_by_itself_waits_for_the_next_opening_of_the_home() {
  let dir = TempDir::new("ytm-next");
  let mut app = app();
  app.data.song_mixes = Some(SongMixes {
    day: Some(app.today()),
    tracks: (50..60).map(track).collect(),
    ..SongMixes::default()
  });
  let (serial, _) = opening(&app.ytm_daily_due()).expect("opened");
  assert!(!app.ui.home.songs_busy, "nothing shows on the home");
  let mixes: Vec<usize> = (0..12).collect();
  let effects = answer(&mut app, serial, Ok(visit(&mixes, None)));
  play_out(&mut app, effects, &dir);
  assert_eq!(
    ids(app.song_tracks())[0],
    video_id(50),
    "the row looked at stays"
  );
  assert!(app.data.ytm_sync.home.next_row.is_some());
  // Turned away while it waits.
  app.taste_refuse(&song_id(&track(3), "ytmusic"), Refusal::Less);
  app.on_show(Screen::Home);
  assert_eq!(ids(app.song_tracks())[0], video_id(0));
  assert!(!ids(app.song_tracks()).contains(&video_id(3).as_str()));
  assert!(app.data.ytm_sync.home.next_row.is_none());
}

type Set = fn(&mut App);

#[test]
fn each_condition_alone_keeps_the_page_closed() {
  assert!(opening(&app().ytm_daily_due()).is_some());
  let conditions: [(&str, Set); 11] = [
    ("signed out", |app| app.settings.ytm_account = false),
    ("switched off", |app| app.settings.ytm_daily = false),
    ("no recommendations", |app| app.settings.home_wave = false),
    ("section hidden", |app| {
      app.settings.home_hidden = vec![FOR_YOU.to_string()];
    }),
    ("private", |app| app.settings.private_listening = true),
    ("offline", |app| app.ui.home.offline = true),
    ("hidden window", |app| app.window.main_hidden = true),
    ("row being drawn", |app| app.ui.home.songs_busy = true),
    ("sync under way", |app| app.ui.manage.youtube.syncing = true),
    ("opened today", |app| {
      app.data.ytm_sync.home.visit_ms = NOW_MS - HOUR;
    }),
    ("stopped", |app| {
      app.data.ytm_sync.home.stop_ms = NOW_MS - 6 * DAY_MS;
    }),
  ];
  for (name, set) in conditions {
    let mut app = app();
    set(&mut app);
    assert!(opening(&app.ytm_daily_due()).is_none(), "{name}");
  }
}

#[test]
fn one_delay_of_one_to_ten_minutes_runs_at_a_time() {
  let mut app = app();
  let waits = |effects: Vec<Effect>| {
    effects
      .into_iter()
      .filter_map(|effect| match effect {
        Effect::YtmDailyWait(delay) => Some(delay.as_secs()),
        _ => None,
      })
      .collect::<Vec<_>>()
  };
  let first = waits(app.on_show(Screen::Home));
  assert!(matches!(first.as_slice(), [60..=600]), "{first:?}");
  assert!(waits(app.on_show(Screen::Home)).is_empty());
  app.window.main_hidden = true;
  assert!(app.ytm_daily_due().is_empty());
  app.window.main_hidden = false;
  assert_eq!(waits(app.window_shown()).len(), 1);
  app.ui.home.songs_busy = false;

  let (serial, _) = opening(&app.ytm_daily_due()).expect("opened");
  answer(&mut app, serial, Err(PageError::TimedOut));
  assert!(waits(app.on_show(Screen::Home)).is_empty(), "one a day");
  assert!(opening(&app.ytm_daily_due()).is_none(), "no retry");
  assert_eq!(app.data.ytm_sync.home.stops, 0, "the network is no sign");
  clock_at(&mut app, NOW_MS + DAY_MS);
  assert_eq!(waits(app.on_show(Screen::Home)).len(), 1);
}

#[test]
fn a_sign_of_google_stops_for_a_week_and_the_second_switches_off() {
  let mut app = app();
  let (serial, _) = opening(&app.ytm_daily_due()).expect("opened");
  answer(&mut app, serial, Err(PageError::Refused));
  assert!(app.settings.ytm_daily);
  clock_at(&mut app, NOW_MS + 6 * DAY_MS);
  assert!(opening(&app.ytm_daily_due()).is_none());
  clock_at(&mut app, NOW_MS + 8 * DAY_MS);
  let (serial, _) = opening(&app.ytm_daily_due()).expect("a week later");
  // The history alone is refused: the same sign.
  let mut refused = visit(&[], None);
  refused.history = Some(Err(PageError::Refused));
  let effects = answer(&mut app, serial, Ok(refused));
  assert!(!app.settings.ytm_daily);
  assert!(effects.iter().any(|effect| matches!(
    effect,
    Effect::Toast(text, ToastKind::Error) if text.starts_with("YouTube stopped Riff twice")
  )));

  app.update(Message::Manage(ManageMessage::YtmDaily(true)));
  assert!(app.settings.ytm_daily);
  assert_eq!(
    (app.data.ytm_sync.home.stops, app.data.ytm_sync.home.stop_ms),
    (0, 0)
  );
}

#[test]
fn a_refresh_takes_over_the_opening_under_way() {
  let mut app = app();
  let (serial, _) = opening(&app.ytm_daily_due()).expect("opened");
  let effects = app.update(Message::Ui(UiMessage::HomeRefresh));
  assert!(opening(&effects).is_none(), "no second page");
  assert!(app.ui.home.songs_busy);
  answer(
    &mut app,
    serial,
    Ok(visit(&(0..9).collect::<Vec<_>>(), None)),
  );
  app.guests_answered(false);
  assert!(!app.ui.home.songs_busy);
  assert_eq!(app.song_tracks().len(), 9);

  // A sign of Google still counts: nobody clicked when the page opened.
  let mut app = self::app();
  let (serial, _) = opening(&app.ytm_daily_due()).expect("opened");
  app.update(Message::Ui(UiMessage::HomeRefresh));
  answer(&mut app, serial, Err(PageError::Refused));
  assert_eq!(app.data.ytm_sync.home.stops, 1);
}

fn liked(n: usize) -> Track {
  Track {
    like_source: Some("youtube".to_string()),
    ..track(n)
  }
}

fn neighbour_asked(effects: &[Effect]) -> Option<(SongId, String)> {
  effects.iter().find_map(|effect| match effect {
    Effect::AskNeighbours(id, video) => Some((id.clone(), video.clone())),
    _ => None,
  })
}

fn page_of(video: &str) -> Arc<Panel> {
  let listed = |id: String| Listed {
    title: format!("Found {id}"),
    id,
    artist: "Stranger".to_string(),
    album: None,
    seconds: Some(200),
    year: None,
    kind: Some(Kind::Audio),
    cover: String::new(),
  };
  Arc::new(Panel {
    seed: Some(video.to_string()),
    lyrics: None,
    songs: vec![listed(video.to_string()), listed("near0000001".to_string())],
  })
}

#[test]
fn twenty_liked_songs_a_day_have_their_neighbours_asked_one_at_a_time() {
  let data = UserData {
    favorites: (0..30).map(liked).chain([track(40)]).collect(),
    ..UserData::default()
  };
  let mut app = app_with(data, ListenLog::new(7));
  let (serial, _) = refresh(&mut app);
  let mut next = neighbour_asked(&answer(&mut app, serial, Ok(visit(&[], None))));
  let mut asked = 0;
  while let Some((id, video)) = next {
    asked += 1;
    assert!(asked <= 20, "too many");
    let reply = Reply::Page(id, Ok(page_of(&video)));
    next = neighbour_asked(&app.update(Message::Neighbours(reply)));
  }
  assert_eq!(asked, 20);

  clock_at(&mut app, NOW_MS + DAY_MS);
  app.ui.home.songs_busy = false;
  let (serial, _) = refresh(&mut app);
  let (id, _) = neighbour_asked(&answer(&mut app, serial, Ok(visit(&[], None)))).expect("again");
  let effects = app.update(Message::Neighbours(Reply::Page(id, Err(NoPage::Refused))));
  assert!(
    neighbour_asked(&effects).is_none(),
    "a refusal ends the series"
  );
}

#[test]
fn a_failed_opening_asks_no_neighbours() {
  let data = UserData {
    favorites: vec![liked(1)],
    ..UserData::default()
  };
  let mut app = app_with(data, ListenLog::new(7));
  let (serial, _) = refresh(&mut app);
  let effects = answer(&mut app, serial, Err(PageError::Refused));
  assert!(neighbour_asked(&effects).is_none());

  // Nor one whose history was refused.
  clock_at(&mut app, NOW_MS + DAY_MS);
  let (serial, _) = refresh(&mut app);
  let mut refused = visit(&[], None);
  refused.history = Some(Err(PageError::Refused));
  assert!(neighbour_asked(&answer(&mut app, serial, Ok(refused))).is_none());
}

fn sign_out(app: &mut App) -> Vec<Effect> {
  app.update(Message::Manage(ManageMessage::YtmSignOut))
}

#[test]
fn signing_out_forgets_what_came_from_the_account() {
  let dir = TempDir::new("ytm-sign-out");
  let mut log = ListenLog::new(7);
  log.extend([told(9, Source::Riff, NOW_MS - DAY_MS)]);
  let data = UserData {
    favorites: vec![liked(1)],
    ..UserData::default()
  };
  let mut app = app_with(data, log);
  read_history(&mut app, &dir, &[&[1, 2]]);
  app.ui.home.songs_busy = false;
  clock_at(&mut app, NOW_MS + HOUR);
  sorted(&mut app, &dir, &(10..30).collect::<Vec<_>>());
  app.data.ytm_sync.home.next_row = app.data.song_mixes.clone();
  sign_out(&mut app);
  assert!(of_source(&app, Source::Youtube).is_empty());
  assert_eq!(of_source(&app, Source::Riff).len(), 1);
  let home = &app.data.ytm_sync.home;
  assert!(home.seen.is_empty() && home.next_row.is_none());
  assert_eq!((home.guests_shown, home.seen_ms), (0, 0));
  assert!(home.visit_ms > 0, "no second opening that day");
  assert!(
    app
      .data
      .song_mixes
      .as_ref()
      .is_none_or(|m| m.source.as_deref() != Some(SOURCE_ACCOUNT))
  );
  assert!(!app.settings.ytm_daily);
  assert_eq!(app.data.favorites.len(), 1, "the likes stay");
}

#[test]
fn signing_out_drops_the_read_and_the_import_under_way() {
  let dir = TempDir::new("ytm-under-way");
  let mut app = app();
  let (serial, _) = refresh(&mut app);
  sign_out(&mut app);
  assert!(!app.ui.home.songs_busy);
  let effects = answer(&mut app, serial, Ok(visit(&[], Some(&[&[1]]))));
  assert!(effects.is_empty(), "{effects:?}");

  let mut app = self::app();
  let (serial, _) = refresh(&mut app);
  let job = import_of(&answer(&mut app, serial, Ok(visit(&[], Some(&[&[1]]))))).expect("import");
  sign_out(&mut app);
  imported(&mut app, job, &dir);
  assert!(app.journal.log.listens().is_empty());
  assert!(app.data.ytm_sync.home.seen.is_empty());
  assert!(ListenLog::read_all(&dir).1.is_empty());
}

#[test]
fn both_sign_outs_before_the_log_is_read_are_kept() {
  let mut app = App::new(
    PersistedWindowState::default(),
    NativeSettings::default(),
    I18n::default(),
  );
  clock_at(&mut app, NOW_MS);
  app.update(Message::Manage(ManageMessage::LastfmLogout));
  let effects = sign_out(&mut app);
  let job = effects
    .iter()
    .find_map(|effect| match effect {
      Effect::ForgetListens(job) => Some((**job).clone()),
      _ => None,
    })
    .expect("the archive follows");

  // The archive, by the last job alone.
  let dir = TempDir::new("ytm-both");
  let mut archive = ListenLog::new(7);
  archive.extend([
    told(1, Source::Lastfm, NOW_MS - DAY_MS),
    told(2, Source::Youtube, NOW_MS - DAY_MS),
    told(3, Source::Spotify, NOW_MS - DAY_MS),
  ]);
  std::fs::write(dir.join(crate::listen_log::ARCHIVE_NAME), archive.to_json()).unwrap();
  assert!(job.in_dir(dir.to_path_buf()).run());
  let left = ListenLog::read_all(&dir).1;
  assert_eq!(left.len(), 1);
  assert_eq!(left[0].source, Source::Spotify);

  app.update(Message::ListenLogRead(Box::new(Read {
    log: archive,
    dirty: false,
  })));
  assert_eq!(app.journal.log.listens().len(), 1);
}
