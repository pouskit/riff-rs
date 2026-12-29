use super::*;
use crate::app::Message;
use crate::clock::Clock;
use crate::i18n::I18n;
use crate::listen_log::{
  ARCHIVE_NAME, Cancel, ForgetJob, ImportJob, ListenLog, Parsed, Read, SongInfo, parse,
};
use crate::past_listens::{Past, name_key};
use crate::test_temp::TempDir;
use crate::ui::UiMessage;
use crate::user_data::UserData;
use crate::window::PersistedWindowState;
use riff_core::import_files::Played;
use riff_taste::{Device, DeviceId, DeviceKind, Listen, Moment, Origin, SongId, Source};
use std::path::Path;
use std::sync::Arc;

/// 2026-12-29 at 08:00 in Paris.
const NOW_MS: i64 = 1_798_527_600_000;
const NOW_S: i64 = NOW_MS / 1000;
const HOUR: i64 = 3_600_000;
const DAY: i64 = 86_400_000;
const CLOCK: Clock = Clock::fixed(NOW_MS, 60);

fn app_with(log: ListenLog) -> App {
  let mut app = App::new(
    PersistedWindowState::default(),
    NativeSettings::default(),
    I18n::default(),
  )
  .with_data(UserData::default());
  app.clock = CLOCK;
  app.ui.manage.lastfm.connected = true;
  app.settings.lastfm_user = "nova".to_string();
  app.update(Message::ListenLogRead(Box::new(Read { log, dirty: false })));
  app
}

fn app() -> App {
  app_with(ListenLog::new(7))
}

fn send(app: &mut App, message: ManageMessage) -> Vec<Effect> {
  app.update(Message::Manage(message))
}

fn scrobble(title: &str, at: i64) -> Scrobble {
  Scrobble {
    artist: "Les Lunes".to_string(),
    title: title.to_string(),
    at,
  }
}

fn page(number: u32, pages: u64, listens: &[Scrobble]) -> Value {
  json!({ "success": true, "page": number, "pages": pages, "total": 9, "listens": listens, "code": 0, "error": "" })
}

/// The request for a page: its token and its body.
fn asked(effects: &[Effect]) -> Option<(u64, Value)> {
  effects.iter().find_map(|effect| match effect {
    Effect::CoreJson {
      tag: ReplyTag::Manage(ManageReply::LastfmHistory(token)),
      path: "/api/lastfm/history",
      body: Some(body),
      ..
    } => Some((*token, serde_json::from_str(body).expect("JSON"))),
    _ => None,
  })
}

fn reply(app: &mut App, token: u64, value: Value) -> Vec<Effect> {
  app.update(Message::Ui(UiMessage::Reply(
    ReplyTag::Manage(ManageReply::LastfmHistory(token)),
    Ok(value),
  )))
}

fn start(app: &mut App) -> (u64, Value) {
  asked(&send(app, ManageMessage::LastfmReadHistory)).expect("a first page")
}

fn import_of(effects: Vec<Effect>) -> Option<ImportJob> {
  effects.into_iter().find_map(|effect| match effect {
    Effect::ImportListens(ImportFrom::Lastfm, job) => Some(*job),
    _ => None,
  })
}

/// Runs the job in `dir` and hands its answer to the application.
fn finish(app: &mut App, mut job: ImportJob, dir: &Path) -> Vec<Effect> {
  job.dir = dir.to_path_buf();
  let done = job.run().map(Box::new);
  let effects = app.update(Message::ListenLogImported(ImportFrom::Lastfm, done));
  write(&effects, dir);
  effects
}

fn write(effects: &[Effect], dir: &Path) {
  for effect in effects {
    if let Effect::WriteListenLog(job) = effect {
      let mut job = job.clone();
      job.dir = dir.to_path_buf();
      job.run();
    }
  }
}

fn read_whole(app: &mut App, dir: &Path, listens: &[Scrobble]) {
  let (token, _) = start(app);
  let job = import_of(reply(app, token, page(1, 1, listens))).expect("an import");
  finish(app, job, dir);
}

fn rows(dir: &Path) -> Vec<Listen> {
  ListenLog::read_all(dir).1
}

fn titles(dir: &Path, source: Source) -> Vec<String> {
  let (songs, listens, _) = ListenLog::read_all(dir);
  listens
    .iter()
    .filter(|listen| listen.source == source)
    .map(|listen| {
      let song = songs.iter().find(|song| song.id == listen.song);
      song.expect("its song").title.clone()
    })
    .collect()
}

fn riff(ms: i64) -> (Listen, SongInfo) {
  let listen = Listen {
    song: SongId::new("ytmusic:riff"),
    device: Device {
      id: DeviceId(7),
      kind: DeviceKind::Computer,
    },
    source: Source::Riff,
    start: Moment {
      ms,
      offset_minutes: 60,
    },
    estimated: false,
    lasted: Some(200),
    heard: Some(200),
    idle_start: None,
    idle_end: None,
    muted: false,
    end: None,
    origin: Origin::Chosen,
    picked: true,
    kept: false,
  };
  let info = SongInfo {
    title: "As YouTube names it".to_string(),
    artist: "Les Lunes".to_string(),
    seconds: Some(200),
  };
  (listen, info)
}

#[test]
fn the_pages_come_one_at_a_time_and_nothing_is_written_before_the_last() {
  let dir = TempDir::new("lastfm-pages");
  let mut app = app();
  let (token, body) = start(&mut app);
  assert_eq!(
    body,
    json!({ "user": "nova", "from": 0, "to": NOW_S, "page": 1 })
  );
  assert!(
    asked(&send(&mut app, ManageMessage::LastfmReadHistory)).is_none(),
    "one read at a time"
  );
  app.clock = Clock::fixed(NOW_MS + HOUR, 60);
  let effects = reply(
    &mut app,
    token,
    page(1, 3, &[scrobble("Aube", NOW_S - 100)]),
  );
  let (_, body) = asked(&effects).expect("the second page");
  assert_eq!((&body["page"], &body["to"]), (&json!(2), &json!(NOW_S)));
  assert!(import_of(effects).is_none());
  let effects = reply(&mut app, token, page(2, 3, &[]));
  assert_eq!(asked(&effects).expect("the third page").1["page"], 3);
  let effects = reply(
    &mut app,
    token,
    page(3, 3, &[scrobble("Brume", NOW_S - 90_000)]),
  );
  assert!(asked(&effects).is_none());
  assert_eq!(app.data.lastfm_read_ms, 0, "not before it is written");
  finish(&mut app, import_of(effects).expect("the import"), &dir);
  assert_eq!(titles(&dir, Source::Lastfm), ["Brume", "Aube"]);
  let listen = &rows(&dir)[1];
  assert_eq!(listen.start.ms, NOW_MS - 100_000);
  assert_eq!(listen.device.kind, DeviceKind::Unknown);
  assert_eq!(
    (
      listen.lasted,
      listen.heard,
      listen.end,
      listen.picked,
      listen.origin
    ),
    (None, None, None, false, Origin::Import)
  );
  assert_eq!(app.data.lastfm_read_ms, NOW_MS);
  assert!(app.stats.tracks.is_empty() && app.data.history.is_empty());
  assert!(app.ui.manage.lastfm.read.is_none());
  assert_eq!(
    app.ui.manage.lastfm.history,
    Progress::Done("Imported 2 listens.".to_string())
  );
}

#[test]
fn a_history_never_runs_past_a_thousand_pages() {
  let mut app = app();
  let (token, _) = start(&mut app);
  let mut effects = reply(&mut app, token, page(1, u64::MAX, &[scrobble("Aube", 5)]));
  let mut pages = 1;
  while asked(&effects).is_some() {
    pages += 1;
    effects = reply(&mut app, token, page(pages, u64::MAX, &[]));
  }
  assert_eq!(pages, 1_000);
}

#[test]
fn an_empty_history_is_read_without_an_import() {
  let mut app = app();
  let (token, _) = start(&mut app);
  let effects = reply(&mut app, token, page(1, 0, &[]));
  assert!(import_of(effects).is_none());
  assert_eq!(app.data.lastfm_read_ms, NOW_MS);
  assert!(app.ui.manage.lastfm.read.is_none());
}

#[test]
fn cancel_drops_the_answer_on_its_way() {
  let mut app = app();
  let (token, _) = start(&mut app);
  send(&mut app, ManageMessage::LastfmCancelRead);
  assert!(app.ui.manage.lastfm.read.is_none());
  let effects = reply(&mut app, token, page(1, 1, &[scrobble("Aube", 5)]));
  assert!(effects.is_empty());
  let (second, _) = start(&mut app);
  assert_ne!(second, token);
  assert!(reply(&mut app, token, page(1, 1, &[scrobble("Aube", 5)])).is_empty());
  assert!(app.ui.manage.lastfm.read.is_some());
}

#[test]
fn a_refusal_says_what_to_do_and_keeps_nothing() {
  for (code, said) in [
    (
      17,
      "Your Last.fm history is hidden. Log out and connect again.",
    ),
    (9, "Your Last.fm session ended. Log out and connect again."),
    (29, "Last.fm could not be read. Try again later."),
  ] {
    let mut app = app();
    let (token, _) = start(&mut app);
    let refused = json!({ "success": false, "code": code, "listens": [] });
    assert!(reply(&mut app, token, refused).is_empty());
    assert_eq!(
      app.ui.manage.lastfm.history,
      Progress::Failed(said.to_string())
    );
    assert!(app.ui.manage.lastfm.read.is_none());
    assert_eq!(app.data.lastfm_read_ms, 0);
  }
}

#[test]
fn a_read_cut_short_goes_on_from_its_page() {
  let dir = TempDir::new("lastfm-cut");
  let mut app = app();
  let refused = json!({ "success": false, "code": 29, "listens": [] });
  let (token, first) = start(&mut app);
  let next = reply(
    &mut app,
    token,
    page(1, 3, &[scrobble("Aube", NOW_S - 300)]),
  );
  let (token, _) = asked(&next).expect("the second page");
  assert!(reply(&mut app, token, refused.clone()).is_empty());
  assert!(app.ui.manage.lastfm.read.is_none());
  assert!(
    matches!(&app.ui.manage.lastfm.history, Progress::Failed(said) if said.contains("go on"))
  );

  app.clock = Clock::fixed(NOW_MS + DAY, 60);
  let (again, body) = start(&mut app);
  assert_ne!(again, token);
  assert_eq!(
    (&body["page"], &body["to"]),
    (&json!(2), &first["to"]),
    "the pages have not moved"
  );
  let next = reply(
    &mut app,
    again,
    page(2, 3, &[scrobble("Midi", NOW_S - 600)]),
  );
  let (token, _) = asked(&next).expect("the third page");
  let job = import_of(reply(
    &mut app,
    token,
    page(3, 3, &[scrobble("Soir", NOW_S - 900)]),
  ));
  finish(&mut app, job.expect("an import"), &dir);
  assert_eq!(rows(&dir).len(), 3);

  // Cancelled or signed out, nothing is left to go on from.
  let mut app = self::app();
  let (token, _) = start(&mut app);
  let next = reply(&mut app, token, page(1, 3, &[scrobble("Aube", 5)]));
  let (token, _) = asked(&next).expect("the second page");
  reply(&mut app, token, refused);
  send(&mut app, ManageMessage::LastfmLogout);
  assert!(app.ui.manage.lastfm.cut.is_none());
}

#[test]
fn logging_out_while_reading_drops_the_read_and_the_import_under_way() {
  let dir = TempDir::new("lastfm-logout");
  let mut app = app();
  let (token, _) = start(&mut app);
  send(&mut app, ManageMessage::LastfmLogout);
  assert!(reply(&mut app, token, page(1, 1, &[scrobble("Aube", 5)])).is_empty());

  app.ui.manage.lastfm.connected = true;
  app.settings.lastfm_user = "nova".to_string();
  let (token, _) = start(&mut app);
  let mut job =
    import_of(reply(&mut app, token, page(1, 1, &[scrobble("Aube", 5)]))).expect("an import");
  send(&mut app, ManageMessage::LastfmLogout);
  job.dir = dir.to_path_buf();
  assert!(job.run().is_err());
  assert!(rows(&dir).is_empty());
}

#[test]
fn logging_out_forgets_what_came_from_last_fm() {
  let dir = TempDir::new("lastfm-forget");
  let mut log = ListenLog::new(7);
  log.extend([riff(NOW_MS - DAY)]);
  let mut app = app_with(log);
  let old = NOW_S - 400 * 86_400;
  let ancient = NOW_S - 1_500 * 86_400;
  read_whole(
    &mut app,
    &dir,
    &[
      scrobble("Aube", NOW_S - 50),
      scrobble("Brume", old),
      scrobble("Cime", ancient),
    ],
  );
  assert_eq!(ListenLog::read_all(&dir).2.len(), 1, "a total");
  let effects = send(&mut app, ManageMessage::LastfmLogout);
  assert_eq!(effects[0], Effect::SaveLastfmSession(None));
  assert_eq!(app.data.lastfm_read_ms, 0);
  assert!(
    app
      .journal
      .log
      .listens()
      .iter()
      .all(|listen| listen.source == Source::Riff)
  );
  write(&effects, &dir);
  let job: ForgetJob = effects
    .into_iter()
    .find_map(|effect| match effect {
      Effect::ForgetListens(job) => Some(*job),
      _ => None,
    })
    .expect("the archive follows");
  let job = job.in_dir(dir.to_path_buf());
  assert!(job.run());
  assert_eq!(rows(&dir).len(), 1);
  assert_eq!(rows(&dir)[0].source, Source::Riff);
  assert!(ListenLog::read_all(&dir).2.is_empty());
  let archive = std::fs::read_to_string(dir.join(ARCHIVE_NAME)).expect("the archive");
  assert!(!archive.contains("Brume") && !archive.contains("Cime"));
  assert!(matches!(parse(archive.as_bytes()), Some(Parsed::Log(_))));
  assert!(!job.run(), "nothing left");
}

#[test]
fn a_log_read_after_logging_out_is_forgotten_too() {
  let mut app = App::new(
    PersistedWindowState::default(),
    NativeSettings::default(),
    I18n::default(),
  );
  app.clock = CLOCK;
  send(&mut app, ManageMessage::LastfmLogout);
  let mut log = ListenLog::new(7);
  let (mut listen, info) = riff(NOW_MS - DAY);
  listen.source = Source::Lastfm;
  log.extend([(listen, info)]);
  app.update(Message::ListenLogRead(Box::new(Read { log, dirty: false })));
  assert!(app.journal.log.listens().is_empty());
}

#[test]
fn a_scrobble_within_five_seconds_of_a_listen_of_riff_is_that_listen() {
  let dir = TempDir::new("lastfm-echo-riff");
  let mut log = ListenLog::new(7);
  log.extend([
    riff(NOW_MS - 1_000_000),
    riff(NOW_MS - 2_000_000),
    riff(NOW_MS - 100 * DAY),
  ]);
  let mut app = app_with(log);
  let at = |ms: i64| ms / 1000;
  read_whole(
    &mut app,
    &dir,
    &[
      scrobble("Five after", at(NOW_MS - 1_000_000) + 5),
      scrobble("Six after", at(NOW_MS - 2_000_000) + 6),
      scrobble("Five before", at(NOW_MS - 100 * DAY) - 5),
    ],
  );
  assert_eq!(titles(&dir, Source::Lastfm), ["Six after"]);
  assert_eq!(
    app.ui.manage.lastfm.history,
    Progress::Done("Imported 1 listen.".to_string())
  );
}

/// A listen of a Spotify file that started at `ms`.
fn spotify(title: &str, ms: i64) -> Played {
  Played {
    end_ms: ms + 200_000,
    title: title.to_string(),
    artist: "Les Lunes".to_string(),
    played_ms: 200_000,
    device: None,
    picked: false,
    end: None,
    full: false,
  }
}

fn spotify_import(app: &mut App, dir: &Path, played: Vec<Played>) {
  let past = Past::Spotify {
    played: Arc::new(played),
    mostly: crate::past_listens::Mostly::Both,
    library: Vec::new(),
  };
  let Some(Effect::ImportListens(from, mut job)) = app.import_past(ImportFrom::Spotify, past)
  else {
    panic!("no import");
  };
  job.dir = dir.to_path_buf();
  let done = job.run().map(Box::new);
  let effects = app.update(Message::ListenLogImported(from, done));
  write(&effects, dir);
}

#[test]
fn a_file_and_last_fm_count_a_listen_once_in_either_order() {
  // Recent rows, then rows of the archive.
  for ago in [3 * DAY, 200 * DAY] {
    let start = NOW_MS - ago;
    let second = start / 1000;
    let scrobbles = [
      scrobble("Aube", second + 600),
      scrobble("Brume", second + DAY / 1000 + 601),
      scrobble("Cime", second),
    ];
    let file = || vec![spotify("Aube", start), spotify("Brume", start + DAY)];
    for file_first in [true, false] {
      let dir = TempDir::new("lastfm-echo-file");
      let mut app = app();
      if file_first {
        spotify_import(&mut app, &dir, file());
        read_whole(&mut app, &dir, &scrobbles);
      } else {
        read_whole(&mut app, &dir, &scrobbles);
        spotify_import(&mut app, &dir, file());
      }
      let mut kept = titles(&dir, Source::Lastfm);
      kept.sort_unstable();
      assert_eq!(kept, ["Brume", "Cime"], "{file_first} {ago}");
      assert_eq!(titles(&dir, Source::Spotify), ["Aube", "Brume"]);
    }
  }
  assert_eq!(name_key("Les Lunes", "Aube"), name_key("les lunes", "AUBE"));
}

#[test]
fn a_history_read_again_counts_once_and_old_totals_stay() {
  let dir = TempDir::new("lastfm-again");
  let mut app = app();
  let listens = [
    scrobble("Aube", NOW_S - 50),
    scrobble("Brume", NOW_S - 200 * 86_400),
    scrobble("Cime", NOW_S - 1_500 * 86_400),
    scrobble("Cime", NOW_S - 1_400 * 86_400),
  ];
  for _ in 0..2 {
    read_whole(&mut app, &dir, &listens);
    app.data.lastfm_read_ms = 0;
  }
  assert_eq!(rows(&dir).len(), 2);
  let totals = ListenLog::read_all(&dir).2;
  assert_eq!(
    (totals.len(), totals[0].plays, totals[0].source),
    (1, 2, Source::Lastfm)
  );
}

fn daily_app() -> App {
  let mut app = app();
  app.data.lastfm_read_ms = NOW_MS - 24 * HOUR;
  app
}

#[test]
fn once_a_day_the_listens_of_the_last_week_are_read() {
  let mut app = daily_app();
  let effects = app.lastfm_daily();
  let (_, body) = asked(&effects).expect("a day has passed");
  assert_eq!(body["from"], (NOW_MS - 8 * DAY) / 1000);
  assert!(app.lastfm_daily().is_empty(), "one read at a time");

  for (last, due) in [
    (NOW_MS - 24 * HOUR + 1, false),
    (NOW_MS + 1, true),
    (0, false),
  ] {
    let mut app = daily_app();
    app.data.lastfm_read_ms = last;
    assert_eq!(asked(&app.lastfm_daily()).is_some(), due, "{last}");
  }

  let cases: [fn(&mut App); 5] = [
    |app| app.ui.manage.lastfm.connected = false,
    |app| app.settings.home_wave = false,
    |app| app.settings.private_listening = true,
    |app| app.ui.home.offline = true,
    |app| app.settings.lastfm_user.clear(),
  ];
  for (n, change) in cases.iter().enumerate() {
    let mut app = daily_app();
    change(&mut app);
    assert!(app.lastfm_daily().is_empty(), "case {n}");
  }
}

#[test]
fn a_date_left_by_a_clock_that_was_ahead_skips_nothing() {
  let mut app = daily_app();
  app.data.lastfm_read_ms = NOW_MS + 365 * DAY;
  let (_, body) = asked(&app.lastfm_daily()).expect("due");
  assert_eq!(body["from"], (NOW_MS - 7 * DAY) / 1000);
}

#[test]
fn the_launch_asks_for_the_day() {
  let mut app = daily_app();
  assert!(asked(&app.start_home()).is_some());
}

#[test]
fn a_daily_read_that_fails_waits_an_hour_and_says_nothing() {
  let mut app = daily_app();
  let (token, _) = asked(&app.lastfm_daily()).expect("due");
  let refused = json!({ "success": false, "code": 29, "listens": [] });
  assert!(reply(&mut app, token, refused).is_empty());
  assert_eq!(app.ui.manage.lastfm.history, Progress::Idle);
  assert!(app.lastfm_daily().is_empty());
  app.clock = Clock::fixed(NOW_MS + HOUR, 60);
  assert!(asked(&app.lastfm_daily()).is_some());
}

#[test]
fn a_daily_read_is_silent() {
  let dir = TempDir::new("lastfm-daily");
  let mut app = daily_app();
  let (token, _) = asked(&app.lastfm_daily()).expect("due");
  let job = import_of(reply(
    &mut app,
    token,
    page(1, 1, &[scrobble("Aube", NOW_S - 50)]),
  ))
  .expect("an import");
  let effects = finish(&mut app, job, &dir);
  assert!(
    !effects
      .iter()
      .any(|effect| matches!(effect, Effect::Toast(..)))
  );
  assert_eq!(app.ui.manage.lastfm.history, Progress::Idle);
  assert_eq!(app.data.lastfm_read_ms, NOW_MS);
  assert_eq!(titles(&dir, Source::Lastfm), ["Aube"]);
}

#[test]
fn clearing_the_history_stops_the_daily_reads() {
  let mut app = daily_app();
  let (token, _) = asked(&app.lastfm_daily()).expect("due");
  let _ = app.clear_listening();
  assert_eq!(app.data.lastfm_read_ms, 0);
  assert!(reply(&mut app, token, page(1, 1, &[scrobble("Aube", 5)])).is_empty());
}

#[test]
fn a_hundred_thousand_listens_go_in_fast() {
  let dir = TempDir::new("lastfm-large");
  let listens: Vec<Scrobble> = (0..100_000_i64)
    .map(|n| {
      scrobble(
        &format!("Titre {}", n % 5_000),
        NOW_S - 100_000 * 900 + n * 900,
      )
    })
    .collect();
  let job = ImportJob::new(
    dir.to_path_buf(),
    CLOCK,
    "ytmusic".to_string(),
    Arc::new(ListenLog::new(7)),
    Past::Lastfm {
      scrobbles: Arc::new(listens),
      library: Vec::new(),
    },
    Cancel::default(),
  );
  let start = std::time::Instant::now();
  let imported = job.run().expect("imported");
  let spent = start.elapsed();
  println!("100 000 scrobbles: {spent:?}");
  assert_eq!(imported.count, 100_000);
  // Under 3 s wanted, 0.9 s alone: room for a busy machine.
  assert!(spent.as_secs() < 10, "{spent:?}");
}
