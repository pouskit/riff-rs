use super::*;
use crate::app::{App, Effect, Message};
use crate::i18n::I18n;
use crate::listen_months::ListenMonths;
use crate::listen_stats::{ListenStats, Stat};
use crate::player::Asked;
use crate::prefs::{BoolKey, SettingsMessage};
use crate::settings::NativeSettings;
use crate::test_temp::TempDir;
use crate::ui::{ListId, PlayerMessage, UiMessage};
use crate::user_data::{Track, UserData};
use crate::window::PersistedWindowState;
use riff_audio::Event as AudioEvent;
use riff_core::backup::{self, Reason};
use riff_taste::{DeviceKind, End, Listen, Moment, Origin, Source};
use serde_json::{Value, json};
use std::fs;
use std::io::Write as _;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// 2026-12-29 at 08:00 in Paris.
const NOW_MS: i64 = 1_798_527_600_000;
const DAY: i64 = 86_400_000;

fn moment(ms: i64) -> Moment {
  Moment {
    ms,
    offset_minutes: 60,
  }
}

fn listen(id: &str, ms: i64) -> Listen {
  Listen {
    song: SongId::new(id),
    device: Device {
      id: DeviceId(0),
      kind: DeviceKind::Computer,
    },
    source: Source::Riff,
    start: moment(ms),
    estimated: false,
    lasted: Some(213),
    heard: Some(213),
    idle_start: Some(4),
    idle_end: Some(9),
    muted: false,
    end: Some(End::Ended),
    origin: Origin::List,
    picked: false,
    kept: false,
  }
}

fn info(title: &str) -> SongInfo {
  SongInfo {
    title: title.to_string(),
    artist: "Nova, Vela".to_string(),
    seconds: Some(213),
  }
}

fn log_of(listens: &[(&str, i64)]) -> ListenLog {
  let mut log = ListenLog::new(7);
  for &(id, ms) in listens {
    log.push(listen(id, ms), info(id));
  }
  log
}

fn ids(log: &ListenLog) -> Vec<&str> {
  log
    .listens()
    .iter()
    .map(|listen| listen.song.as_str())
    .collect()
}

fn parsed(bytes: &[u8]) -> ListenLog {
  match parse(bytes) {
    Some(Parsed::Log(log)) => log,
    other => panic!("{other:?}"),
  }
}

fn file(dir: &Path, name: &str) -> ListenLog {
  parsed(&fs::read(dir.join(name)).expect("the file"))
}

fn write(dir: &Path, log: &ListenLog, now_ms: i64) -> Vec<Key> {
  WriteJob::new(
    dir.to_path_buf(),
    Arc::new(log.clone()),
    moment(now_ms),
    None,
  )
  .run()
}

fn read(dir: &Path, now_ms: i64) -> Read {
  ReadJob {
    dir: dir.to_path_buf(),
    clock: Clock::fixed(now_ms, 60),
    platform: "ytmusic".to_string(),
    history: Vec::new(),
    stats: ListenStats::default(),
  }
  .run()
}

#[test]
fn the_log_reads_back_what_it_wrote() {
  let mut log = log_of(&[("ytmusic:a", NOW_MS)]);
  let mut full = listen("ytmusic:b", NOW_MS + 1);
  full.estimated = true;
  full.muted = true;
  full.picked = true;
  full.kept = true;
  full.source = Source::Takeout;
  full.device = Device {
    id: DeviceId(0),
    kind: DeviceKind::Unknown,
  };
  full.lasted = None;
  full.heard = None;
  full.idle_start = None;
  full.idle_end = None;
  full.end = None;
  full.origin = Origin::Import;
  log.push(full, info("Second"));
  let back = parsed(&log.to_json());
  assert_eq!(back, log);
  assert_eq!(back.device(), 7);
  assert_eq!(back.listens()[0].device.id, DeviceId(7), "this computer");
  assert_eq!(back.listens()[1].device.id, DeviceId(0), "not told");
  assert_eq!(back.song(&SongId::new("ytmusic:b")), Some(&info("Second")));
}

#[test]
fn a_listen_takes_sixty_bytes_at_most() {
  let mut log = ListenLog::new(u64::MAX);
  let empty = log.to_json().len();
  let origins = [Origin::List, Origin::Radio, Origin::ForYou, Origin::Shuffle];
  for n in 0..1_000_i64 {
    let mut listen = listen("ytmusic:dQw4w9WgXcQ", NOW_MS + n * 200_000);
    listen.origin = origins[(n % 4) as usize];
    listen.picked = n % 5 == 0;
    listen.end = Some(if n % 3 == 0 { End::Next } else { End::Ended });
    log.push(listen, info("One"));
  }
  let rows = log.to_json().len() - empty;
  assert!(rows / 1_000 <= 60, "{} bytes", rows / 1_000);
}

#[test]
fn the_same_listen_is_noted_once() {
  let mut log = log_of(&[("a", NOW_MS), ("b", NOW_MS + 5)]);
  let mut again = listen("a", NOW_MS);
  again.end = Some(End::Stop);
  log.push(again, info("a"));
  assert_eq!(ids(&log), ["a", "b"]);
  assert_eq!(
    log.listens()[0].end,
    Some(End::Ended),
    "the first one stays"
  );
}

#[test]
fn an_unreadable_row_is_skipped_and_the_others_stay() {
  let bytes = log_of(&[("a", NOW_MS), ("b", NOW_MS + 1)]).to_json();
  let mut value: Value = serde_json::from_slice(&bytes).unwrap();
  let good = value["listens"][0].clone();
  let bad = |at: usize, with: Value| {
    let mut row = good.as_array().unwrap().clone();
    row[at] = with;
    Value::Array(row)
  };
  let rows = value["listens"].as_array_mut().unwrap();
  rows.extend([
    json!("row"),
    json!([]),
    bad(0, json!(99)),
    bad(1, json!(-1)),
    bad(2, json!("noon")),
    bad(2, json!(-5)),
    bad(2, json!(u64::MAX)),
    bad(3, json!(100_000)),
    bad(4, json!("long")),
    bad(8, json!("vanished")),
    bad(9, json!("later")),
  ]);
  assert_eq!(
    ids(&parsed(&serde_json::to_vec(&value).unwrap())),
    ["a", "b"]
  );
}

#[test]
fn hostile_content_is_bounded_and_never_panics() {
  for bytes in [
    &b""[..],
    b"[]",
    b"{}",
    br#"{"version":0,"songs":[],"listens":[]}"#,
    br#"{"version":"1","songs":[],"listens":[]}"#,
    br#"{"version":1,"songs":{},"listens":[]}"#,
    br#"{"version":1,"songs":[]}"#,
  ] {
    assert!(parse(bytes).is_none(), "{}", String::from_utf8_lossy(bytes));
  }
  let long = "x".repeat(5_000);
  let value = json!({
    "version": 1,
    "device": "zz",
    "songs": [[long, long, long, 5], 3, ["b", null, [], -2]],
    "devices": [["0000000000000001", "computer"], [1, "toaster"]],
    "listens": [
      [0, 0, NOW_MS, 0, 4_000_000_000_u64, 10, null, null, null, "list"],
      [1, 0, NOW_MS, 0, null, null, null, null, null, "list"],
      [2, 1, NOW_MS, 0, null, null, null, null, null, "list"],
    ],
    "totals": [[9, "riff", 1, 0, 0], [0, "riff", 1e30, "a", 0]],
    "folded": [[0], "x"],
  });
  let log = parsed(&serde_json::to_vec(&value).unwrap());
  assert_eq!(log.listens().len(), 1);
  let listen = &log.listens()[0];
  assert_eq!(listen.song.as_str().chars().count(), MAX_KEY);
  assert_eq!(listen.lasted, Some(10 + 86_400), "heard and a day at most");
  assert_eq!(
    log
      .song(&listen.song)
      .map(|song| song.title.chars().count()),
    Some(MAX_TEXT)
  );
}

#[test]
fn the_log_keeps_the_latest_listens_within_its_bound() {
  let mut log = ListenLog::new(1);
  let many = (0..MAX_LISTENS as i64 + 10)
    .map(|n| (listen("a", NOW_MS + n), info("a")))
    .collect::<Vec<_>>();
  log.extend(many);
  assert_eq!(log.listens().len(), MAX_LISTENS);
  assert_eq!(log.listens()[0].start.ms, NOW_MS + 10);
}

#[test]
fn a_newer_file_is_never_overwritten() {
  let dir = TempDir::new("log-newer");
  let newer = br#"{"version":2,"songs":[],"listens":[],"more":true}"#;
  fs::write(dir.join(FILE_NAME), newer).unwrap();
  let got = read(&dir, NOW_MS);
  assert!(got.log.listens().is_empty());
  let mut log = got.log;
  log.push(listen("a", NOW_MS), info("a"));
  write(&dir, &log, NOW_MS);
  ReplaceJob::clear(dir.to_path_buf(), Arc::new(log.clone())).run();
  CloseJob::new(dir.to_path_buf(), Arc::new(log), None).run();
  assert_eq!(fs::read(dir.join(FILE_NAME)).unwrap(), newer);
  assert!(!dir.join(ARCHIVE_NAME).exists());
}

#[test]
fn a_damaged_file_is_set_aside_and_taken_from_the_latest_copy_that_has_it() {
  let dir = TempDir::new("log-damaged");
  UserData::default()
    .save(&dir.join(backup::USER_DATA))
    .unwrap();
  let now = jiff::ZonedDateTime::now();
  backup::create_from_disk(&dir, Reason::Daily).unwrap();
  fs::write(dir.join(FILE_NAME), log_of(&[("saved", NOW_MS)]).to_json()).unwrap();
  backup::create(
    &dir,
    Reason::Import,
    backup::read_files(&dir).unwrap(),
    &now,
  )
  .unwrap();
  fs::write(dir.join(FILE_NAME), "{\"version\":1,\"lis").unwrap();
  let got = read(&dir, NOW_MS);
  assert_eq!(ids(&got.log), ["saved"]);
  assert_eq!(got.log.device(), 7, "the number of this computer stays");
  assert!(got.dirty, "written back at once");
  assert!(fs::read_dir(&*dir).unwrap().any(|entry| {
    entry
      .unwrap()
      .file_name()
      .to_string_lossy()
      .starts_with("listen-log.json.corrupt-")
  }));
}

#[test]
fn a_month_that_is_neither_this_one_nor_the_last_moves_to_the_archive() {
  let dir = TempDir::new("log-month");
  // October, November, December 2026 and January 2027.
  let (october, november) = (NOW_MS - 75 * DAY, NOW_MS - 40 * DAY);
  let january = NOW_MS + 10 * DAY;
  let mut log = log_of(&[("oct", october), ("nov", november), ("dec", NOW_MS)]);
  let moved = write(&dir, &log, NOW_MS);
  assert_eq!(moved.len(), 1);
  assert_eq!(ids(&file(&dir, FILE_NAME)), ["nov", "dec"]);
  assert_eq!(ids(&file(&dir, ARCHIVE_NAME)), ["oct"]);
  log.remove(&moved);
  assert_eq!(ids(&log), ["nov", "dec"]);
  // The year turns: December stays.
  log.push(listen("jan", january), info("jan"));
  log.remove(&write(&dir, &log, january));
  assert_eq!(ids(&file(&dir, FILE_NAME)), ["dec", "jan"]);
  assert_eq!(ids(&file(&dir, ARCHIVE_NAME)), ["oct", "nov"]);
}

#[test]
fn a_stop_between_the_archive_and_the_log_counts_nothing_twice() {
  let dir = TempDir::new("log-cut");
  let old = NOW_MS - 75 * DAY;
  let log = log_of(&[("old", old), ("new", NOW_MS)]);
  write(&dir, &log, NOW_MS);
  // The log of before the stop is still the whole one.
  fs::write(dir.join(FILE_NAME), log.to_json()).unwrap();
  let (songs, listens, totals) = ListenLog::read_all(&dir);
  assert_eq!(listens.len(), 2);
  assert_eq!(songs.len(), 2);
  assert!(totals.is_empty());
  write(&dir, &log, NOW_MS);
  assert_eq!(ids(&file(&dir, ARCHIVE_NAME)), ["old"]);
}

#[test]
fn an_archive_that_cannot_be_written_leaves_everything_in_the_log() {
  let dir = TempDir::new("log-noarchive");
  fs::write(
    dir.join(ARCHIVE_NAME),
    br#"{"version":9,"songs":[],"listens":[]}"#,
  )
  .unwrap();
  let log = log_of(&[("old", NOW_MS - 75 * DAY), ("new", NOW_MS)]);
  assert!(write(&dir, &log, NOW_MS).is_empty());
  assert_eq!(ids(&file(&dir, FILE_NAME)), ["old", "new"]);
}

#[test]
fn a_write_that_fails_is_taken_up_by_the_next_one() {
  let dir = TempDir::new("log-full");
  // A folder in the place of the file: nothing can be written over it.
  fs::create_dir_all(dir.join(FILE_NAME).join("x")).unwrap();
  let log = log_of(&[("a", NOW_MS)]);
  assert!(write(&dir, &log, NOW_MS).is_empty());
  assert_eq!(ids(&log), ["a"]);
  fs::remove_dir_all(dir.join(FILE_NAME)).unwrap();
  write(&dir, &log, NOW_MS);
  assert_eq!(ids(&file(&dir, FILE_NAME)), ["a"]);
}

#[test]
fn an_older_write_that_ends_late_brings_nothing_back() {
  let dir = TempDir::new("log-late");
  let old = log_of(&[("old", NOW_MS - 75 * DAY), ("new", NOW_MS)]);
  let late = WriteJob::new(
    dir.to_path_buf(),
    Arc::new(old.clone()),
    moment(NOW_MS),
    None,
  );
  ReplaceJob::clear(dir.to_path_buf(), Arc::new(ListenLog::new(7))).run();
  assert!(late.run().is_empty());
  assert!(file(&dir, FILE_NAME).listens().is_empty());
  assert!(file(&dir, ARCHIVE_NAME).listens().is_empty());
}

#[test]
fn past_thirty_six_months_a_song_keeps_one_total_per_source() {
  let dir = TempDir::new("log-total");
  let ancient = NOW_MS - 37 * 31 * DAY;
  let mut log = log_of(&[
    ("a", ancient),
    ("a", ancient + DAY),
    ("a", NOW_MS - 20 * 31 * DAY),
    ("now", NOW_MS),
  ]);
  let mut taken = listen("a", ancient + 2 * DAY);
  taken.source = Source::Takeout;
  log.push(taken, info("a"));
  write(&dir, &log, NOW_MS);
  let totals = |archive: &ListenLog| {
    let mut totals: Vec<_> = archive
      .totals()
      .iter()
      .map(|total| (total.source, total.plays, total.first_ms, total.last_ms))
      .collect();
    totals.sort_by_key(|total| total.2);
    totals
  };
  let expected = vec![
    (Source::Riff, 2, ancient, ancient + DAY),
    (Source::Takeout, 1, ancient + 2 * DAY, ancient + 2 * DAY),
  ];
  assert_eq!(totals(&file(&dir, ARCHIVE_NAME)), expected);
  assert_eq!(file(&dir, ARCHIVE_NAME).listens().len(), 1);
  // The same batch again, the log not written last time.
  write(&dir, &log, NOW_MS);
  write(&dir, &log, NOW_MS);
  assert_eq!(totals(&file(&dir, ARCHIVE_NAME)), expected);
}

#[test]
fn the_archive_rounds_the_time_since_a_gesture_down_to_the_steps_of_the_rules() {
  let dir = TempDir::new("log-idle");
  let mut log = ListenLog::new(1);
  let idles = [
    (0, 0),
    (899, 0),
    (900, 900),
    (5_399, 900),
    (5_400, 5_400),
    (99_999, 21_600),
  ];
  for (n, (idle, _)) in (0..).zip(idles) {
    let mut old = listen("a", NOW_MS - 75 * DAY + n);
    old.idle_start = Some(idle);
    old.idle_end = Some(idle);
    log.push(old, info("a"));
  }
  write(&dir, &log, NOW_MS);
  let archived = file(&dir, ARCHIVE_NAME);
  for (listen, (_, rounded)) in archived.listens().iter().zip(idles) {
    assert_eq!(listen.idle_start, Some(rounded));
    assert_eq!(listen.idle_end, Some(rounded));
  }
}

#[test]
fn a_date_more_than_a_day_ahead_is_a_guess_dated_at_the_last_sure_listen() {
  let dir = TempDir::new("log-future");
  let log = log_of(&[
    ("sure", NOW_MS - DAY),
    ("soon", NOW_MS + DAY / 2),
    ("a", NOW_MS + 365 * DAY),
    ("a", NOW_MS + 365 * DAY + 5),
  ]);
  fs::write(dir.join(FILE_NAME), log.to_json()).unwrap();
  let got = read(&dir, NOW_MS).log;
  assert_eq!(got.listens().len(), 4);
  let guessed: Vec<_> = got
    .listens()
    .iter()
    .filter(|listen| listen.estimated)
    .collect();
  assert_eq!(guessed.len(), 2);
  for listen in guessed {
    assert!((listen.start.ms - (NOW_MS + DAY / 2)).abs() < 10);
  }
}

fn track(id: &str) -> Track {
  Track {
    id: Some(id.to_string()),
    title: Some(format!("Song {id}")),
    artist: Some("Nova".to_string()),
    duration: Some(180.0),
    platform: Some("ytmusic".to_string()),
    ..Track::default()
  }
}

fn played(id: &str, at: i64) -> Track {
  Track {
    played_at: Some(at),
    ..track(id)
  }
}

fn stat(id: &str, plays: u64, first: i64, last: i64) -> (String, Stat) {
  let stat = Stat {
    id: id.to_string(),
    title: format!("Song {id}"),
    artist: "Nova".to_string(),
    platform: "ytmusic".to_string(),
    duration: 180,
    plays,
    first,
    last,
    ..Stat::default()
  };
  (format!("ytmusic:{id}"), stat)
}

fn seeded(history: Vec<Track>, stats: ListenStats) -> ListenLog {
  let dir = TempDir::new("log-seed");
  let got = ReadJob {
    dir: dir.to_path_buf(),
    clock: Clock::fixed(NOW_MS, 60),
    platform: "ytmusic".to_string(),
    history,
    stats,
  }
  .run();
  assert!(got.dirty);
  got.log
}

#[test]
fn a_first_launch_takes_the_history_at_its_dates() {
  let history = (0..120)
    .map(|n| played(&format!("h{n}"), NOW_MS - n * DAY))
    .chain([track("undated")])
    .collect();
  let log = seeded(history, ListenStats::default());
  assert_eq!(log.listens().len(), 100);
  let latest = log.listens().last().unwrap();
  assert_eq!(latest.song.as_str(), "ytmusic:h0");
  assert_eq!(latest.start, moment(NOW_MS));
  assert_eq!(
    (latest.origin, latest.source, latest.estimated, latest.heard),
    (Origin::Import, Source::Riff, false, None)
  );
  assert_eq!(latest.device.kind, DeviceKind::Computer);
}

#[test]
fn a_first_launch_spreads_the_other_listens_of_the_statistics() {
  let mut stats = ListenStats::default();
  let (first, last) = (NOW_MS - 300 * DAY, NOW_MS - 2 * DAY);
  stats.tracks.extend([
    stat("often", 400, first, last),
    stat("known", 3, last, last),
  ]);
  let (key, mut imported) = stat("phone", 2, first, last);
  imported.imported = true;
  stats.tracks.insert(key, imported);
  let log = seeded(vec![played("known", last)], stats);
  let of = |id: &str| -> Vec<&Listen> {
    log
      .listens()
      .iter()
      .filter(|listen| listen.song.as_str() == format!("ytmusic:{id}"))
      .collect()
  };
  let often = of("often");
  assert_eq!(often.len(), 50);
  assert!(often.iter().all(|listen| listen.estimated));
  assert!((often[0].start.ms - first).abs() < 100);
  assert!((often[49].start.ms - last).abs() < 100);
  assert_eq!(of("known").len(), 3, "one from the history, two more");
  assert!(
    of("phone")
      .iter()
      .all(|listen| listen.device.kind == DeviceKind::Unknown)
  );
  assert!(
    often
      .iter()
      .all(|listen| listen.device.kind == DeviceKind::Computer)
  );
}

#[test]
fn a_log_that_exists_or_a_copy_of_it_is_never_seeded_again() {
  let dir = TempDir::new("log-seeded");
  let job = || ReadJob {
    dir: dir.to_path_buf(),
    clock: Clock::fixed(NOW_MS, 60),
    platform: "ytmusic".to_string(),
    history: vec![played("h", NOW_MS - DAY)],
    stats: ListenStats::default(),
  };
  fs::write(dir.join(FILE_NAME), ListenLog::new(3).to_json()).unwrap();
  assert!(job().run().log.listens().is_empty());
  UserData::default()
    .save(&dir.join(backup::USER_DATA))
    .unwrap();
  backup::create_from_disk(&dir, Reason::Daily).unwrap();
  fs::remove_file(dir.join(FILE_NAME)).unwrap();
  let got = job().run();
  assert!(got.log.listens().is_empty());
  assert_eq!(got.log.device(), 3);
}

#[test]
fn an_imported_statistic_says_so_in_its_file_and_the_others_do_not() {
  let mut stats = ListenStats::default();
  stats.import_listens(
    &[track("a")],
    &[riff_core::services::takeout::Listened {
      id: "a".to_string(),
      plays: 4,
      first: 1,
      last: 2,
      times: Vec::new(),
    }],
    "ytmusic",
  );
  stats.record_play(&track("b"), "ytmusic", NOW_MS);
  let value: Value = serde_json::from_slice(&stats.to_json()).unwrap();
  assert_eq!(value["tracks"]["ytmusic:a"]["imported"], true);
  assert!(value["tracks"]["ytmusic:b"].get("imported").is_none());
  let back = ListenStats::from_map(value.as_object().unwrap());
  assert_eq!(back, stats);
}

#[test]
fn a_clear_empties_both_files_and_keeps_the_number_of_the_computer() {
  let dir = TempDir::new("log-clear");
  write(
    &dir,
    &log_of(&[("old", NOW_MS - 75 * DAY), ("new", NOW_MS)]),
    NOW_MS,
  );
  // Damaged copies set aside hold listens too.
  for name in [FILE_NAME, ARCHIVE_NAME] {
    fs::write(dir.join(format!("{name}.corrupt-5")), "{ old").unwrap();
  }
  // Cleared before the log was read: the number is unknown to the application.
  ReplaceJob::clear(dir.to_path_buf(), Arc::new(ListenLog::default())).run();
  for name in [FILE_NAME, ARCHIVE_NAME] {
    let log = file(&dir, name);
    assert!(
      log.listens().is_empty() && log.totals().is_empty(),
      "{name}"
    );
  }
  assert_eq!(file(&dir, FILE_NAME).device(), 7);
  let text = fs::read_to_string(dir.join(ARCHIVE_NAME)).unwrap();
  assert!(!text.contains("old"), "{text}");
  let left: Vec<_> = fs::read_dir(&*dir)
    .unwrap()
    .filter_map(|entry| entry.unwrap().file_name().into_string().ok())
    .filter(|name| name.contains(".corrupt-"))
    .collect();
  assert!(left.is_empty(), "{left:?}");
}

fn app() -> App {
  let data = UserData {
    favorites: ["a", "b", "c"].into_iter().map(track).collect(),
    autoplay: false,
    ..UserData::default()
  };
  let mut app = App::new(
    PersistedWindowState::default(),
    NativeSettings::default(),
    I18n::default(),
  )
  .with_data(data);
  app.clock = Clock::fixed(NOW_MS, 60);
  app
}

/// The log as read: empty, of computer 7.
fn log_read(app: &mut App) -> Vec<Effect> {
  app.update(Message::ListenLogRead(Box::new(Read {
    log: ListenLog::new(7),
    dirty: false,
  })))
}

/// The current track sounds from its second `from` to `to`, on the clock.
fn hear(app: &mut App, seconds: std::ops::RangeInclusive<u64>) {
  app.update(Message::Audio(AudioEvent::Loaded {
    duration: Some(Duration::from_secs(200)),
    sample_rate: 48_000,
  }));
  for second in seconds {
    app.clock = Clock::fixed(app.clock.ms() + 1000, 60);
    app.update(Message::Audio(AudioEvent::Position(Duration::from_secs(
      second,
    ))));
  }
}

fn play_first(app: &mut App) {
  app.update(Message::Ui(UiMessage::RowActivated(ListId::Favorites, 0)));
}

fn next(app: &mut App) -> Vec<Effect> {
  app.update(Message::Player(PlayerMessage::Next))
}

fn close(app: &mut App) -> Vec<Effect> {
  app.update(Message::CloseStateKnown {
    is_maximized: false,
    is_full_screen: false,
  })
}

/// Song, origin, picked, end and seconds heard of a row.
type Noted<'a> = (&'a str, Origin, bool, Option<End>, Option<u32>);

fn rows(log: &ListenLog) -> Vec<Noted<'_>> {
  log
    .listens()
    .iter()
    .map(|listen| {
      (
        listen.song.as_str(),
        listen.origin,
        listen.picked,
        listen.end,
        listen.heard,
      )
    })
    .collect()
}

fn writes(effects: &[Effect]) -> usize {
  effects
    .iter()
    .filter(|effect| matches!(effect, Effect::WriteListenLog(_)))
    .count()
}

#[test]
fn a_day_of_listens_is_noted_from_the_click_to_the_close() {
  let mut app = app();
  assert!(log_read(&mut app).is_empty());
  play_first(&mut app);
  hear(&mut app, 0..=200);
  // Chained at its end, then skipped, then paused and resumed, then the app is closed.
  app.update(Message::Audio(AudioEvent::Ended));
  hear(&mut app, 0..=10);
  assert_eq!(writes(&next(&mut app)), 1);
  hear(&mut app, 0..=20);
  app.update(Message::Player(PlayerMessage::TogglePlay));
  app.clock = Clock::fixed(app.clock.ms() + 3_600_000, 60);
  app.update(Message::Player(PlayerMessage::TogglePlay));
  app.update(Message::Audio(AudioEvent::Position(Duration::from_secs(
    20,
  ))));
  hear(&mut app, 21..=30);
  let effects = close(&mut app);
  let Some(Effect::CloseListenLog(job)) = effects
    .iter()
    .find(|effect| matches!(effect, Effect::CloseListenLog(_)))
  else {
    panic!("{effects:?}");
  };
  assert!(matches!(
    effects.last(),
    Some(Effect::SaveWindowAndExit(..))
  ));
  assert_eq!(
    rows(&app.journal.log),
    [
      ("ytmusic:a", Origin::List, true, Some(End::Ended), Some(200)),
      ("ytmusic:b", Origin::List, false, Some(End::Next), Some(10)),
      ("ytmusic:c", Origin::List, false, Some(End::Stop), Some(30)),
    ]
  );
  let last = &app.journal.log.listens()[2];
  assert!(last.lasted.unwrap() > 3_600, "the pause is part of it");
  assert_eq!(
    app.journal.log.song(&last.song),
    Some(&SongInfo {
      title: "Song c".to_string(),
      artist: "Nova".to_string(),
      seconds: Some(200),
    })
  );
  let dir = TempDir::new("log-day");
  job.clone().in_dir(dir.to_path_buf()).run();
  assert_eq!(file(&dir, FILE_NAME).listens(), app.journal.log.listens());
}

#[test]
fn a_song_without_an_identity_is_not_noted() {
  let mut app = app();
  log_read(&mut app);
  app.data.favorites[0] = Track {
    platform: Some("ytmusic".to_string()),
    ..Track::default()
  };
  play_first(&mut app);
  hear(&mut app, 0..=40);
  next(&mut app);
  assert!(app.journal.log.listens().is_empty());
}

#[test]
fn listens_closed_before_the_log_is_read_wait_for_it() {
  let mut app = app();
  play_first(&mut app);
  hear(&mut app, 0..=40);
  assert_eq!(writes(&next(&mut app)), 0, "nothing is written before");
  let effects = log_read(&mut app);
  assert_eq!(writes(&effects), 1);
  assert_eq!(rows(&app.journal.log).len(), 1);
  assert_eq!(app.journal.log.listens()[0].device.id, DeviceId(7));
}

#[test]
fn a_close_before_the_log_is_read_loses_nothing() {
  let dir = TempDir::new("log-early");
  fs::write(
    dir.join(FILE_NAME),
    log_of(&[("before", NOW_MS - DAY)]).to_json(),
  )
  .unwrap();
  let mut app = app();
  play_first(&mut app);
  hear(&mut app, 0..=40);
  let effects = close(&mut app);
  let Some(Effect::CloseListenLog(job)) = effects
    .iter()
    .find(|effect| matches!(effect, Effect::CloseListenLog(_)))
  else {
    panic!("{effects:?}");
  };
  job.clone().in_dir(dir.to_path_buf()).run();
  assert_eq!(ids(&file(&dir, FILE_NAME)), ["before", "ytmusic:a"]);
}

#[test]
fn a_clear_during_a_song_forgets_what_sounded_and_the_rest_is_another_listen() {
  for message in [UiMessage::ClearHistory, UiMessage::ClearListening] {
    let mut app = app();
    log_read(&mut app);
    play_first(&mut app);
    hear(&mut app, 0..=40);
    next(&mut app);
    hear(&mut app, 0..=60);
    let effects = app.update(Message::Ui(message));
    assert!(
      effects
        .iter()
        .any(|effect| matches!(effect, Effect::ReplaceListenLog(_)))
    );
    assert!(app.journal.log.listens().is_empty());
    assert_eq!(app.journal.log.device(), 7);
    hear(&mut app, 60..=75);
    next(&mut app);
    assert_eq!(
      rows(&app.journal.log),
      [("ytmusic:b", Origin::List, false, Some(End::Next), Some(15))]
    );
  }
}

#[test]
fn a_read_that_ends_after_a_clear_brings_nothing_back() {
  let mut app = app();
  play_first(&mut app);
  hear(&mut app, 0..=40);
  next(&mut app);
  app.update(Message::Ui(UiMessage::ClearHistory));
  app.update(Message::ListenLogRead(Box::new(Read {
    log: log_of(&[("before", NOW_MS - DAY)]),
    dirty: false,
  })));
  assert!(app.journal.log.listens().is_empty());
  assert_eq!(app.journal.log.device(), 7);
}

fn open_listen() -> OpenListen {
  OpenListen::new(&listen("ytmusic:open", NOW_MS - DAY), &info("Open"))
}

#[test]
fn a_listen_left_open_by_a_hard_stop_enters_once_as_stopped() {
  let dir = TempDir::new("log-open");
  let position =
    json!({ "version": 1, "track": "ytmusic:open", "positionMs": 5, "open": open_listen() });
  fs::write(
    dir.join(crate::resume::POSITION_FILE),
    serde_json::to_vec(&position).unwrap(),
  )
  .unwrap();
  for round in 0..2 {
    let recovered = crate::resume::open_listen(&dir);
    assert_eq!(recovered, Some(open_listen()), "round {round}");
    let mut app = app();
    app.journal.recover(recovered);
    let got = read(&dir, NOW_MS);
    let effects = app.update(Message::ListenLogRead(Box::new(got)));
    assert_eq!(rows(&app.journal.log).len(), 1, "round {round}");
    assert_eq!(app.journal.log.listens()[0].end, Some(End::Stop));
    assert_eq!(writes(&effects), 1);
    // The first round stops before the field is emptied.
    WriteJob::new(
      dir.to_path_buf(),
      app.journal.log.clone(),
      moment(NOW_MS),
      (round == 1).then_some(NOW_MS - DAY),
    )
    .run();
  }
  assert_eq!(file(&dir, FILE_NAME).listens().len(), 1);
  assert_eq!(crate::resume::open_listen(&dir), None);
}

#[test]
fn a_position_file_without_an_open_listen_or_with_a_bad_one_keeps_its_position() {
  let dir = TempDir::new("log-position");
  for position in [
    json!({ "version": 1, "track": "ytmusic:a", "positionMs": 5 }),
    json!({ "version": 1, "track": "ytmusic:a", "positionMs": 5, "open": { "song": 3 } }),
  ] {
    let read: crate::resume::ResumePosition = serde_json::from_value(position.clone()).unwrap();
    assert_eq!((read.position_ms, read.open), (5, None));
    fs::write(
      dir.join(crate::resume::POSITION_FILE),
      serde_json::to_vec(&position).unwrap(),
    )
    .unwrap();
    assert_eq!(crate::resume::open_listen(&dir), None);
  }
}

/// The open listen of each position write.
fn opens(effects: &[Effect]) -> Vec<Option<(String, u32)>> {
  effects
    .iter()
    .filter_map(|effect| match effect {
      Effect::SaveResumePosition(position) => Some(
        position
          .open
          .as_ref()
          .map(|open| (open.song.clone(), open.heard)),
      ),
      _ => None,
    })
    .collect()
}

#[test]
fn the_position_keeps_the_open_listen_and_drops_it_once_it_is_closed() {
  let mut app = app();
  log_read(&mut app);
  play_first(&mut app);
  app.update(Message::Audio(AudioEvent::Loaded {
    duration: Some(Duration::from_secs(200)),
    sample_rate: 48_000,
  }));
  let mut seen = Vec::new();
  for second in 0..=25 {
    app.clock = Clock::fixed(app.clock.ms() + 1000, 60);
    let effects = app.update(Message::Audio(AudioEvent::Position(Duration::from_secs(
      second,
    ))));
    seen.extend(opens(&effects));
  }
  let a = "ytmusic:a".to_string();
  assert_eq!(seen, [None, Some((a.clone(), 10)), Some((a.clone(), 20))]);
  let effects = app.update(Message::Player(PlayerMessage::TogglePlay));
  assert_eq!(opens(&effects), [Some((a, 25))]);
  // Closed with the app: the field leaves before the window goes.
  let effects = close(&mut app);
  assert_eq!(opens(&effects), [None]);
  assert!(matches!(
    effects.last(),
    Some(Effect::SaveWindowAndExit(..))
  ));
}

#[test]
fn a_copy_holds_both_files_and_one_without_them_leaves_the_log_alone() {
  let dir = TempDir::new("log-copy");
  write(
    &dir,
    &log_of(&[("old", NOW_MS - 75 * DAY), ("new", NOW_MS)]),
    NOW_MS,
  );
  let mut app = app();
  app.update(Message::ListenLogRead(Box::new(Read {
    log: file(&dir, FILE_NAME),
    dirty: false,
  })));
  assert!(crate::backups::copy_before_import(&dir, &app.snapshot()));
  let name = backup::list(&dir)[0].name.clone();
  let files = backup::read(&dir, &name).unwrap();
  let held: Vec<&str> = files.iter().map(|(name, _)| *name).collect();
  assert!(held.ends_with(&[FILE_NAME, ARCHIVE_NAME]), "{held:?}");

  app.journal.log = Arc::new(log_of(&[("later", NOW_MS + 1)]));
  let restored = crate::backups::restore(&crate::backups::RestoreJob {
    dir: dir.to_path_buf(),
    name,
    current: app.snapshot(),
  })
  .unwrap();
  let effects = app.update(Message::Manage(
    crate::manage::ManageMessage::BackupRestored(Ok(Box::new(restored.clone()))),
  ));
  assert_eq!(ids(&app.journal.log), ["new"]);
  assert!(
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::ReplaceListenLog(job) if job.archive.is_some()))
  );

  let mut without = restored;
  without.log = None;
  without.archive = None;
  app.journal.log = Arc::new(log_of(&[("kept", NOW_MS)]));
  let effects = app.update(Message::Manage(
    crate::manage::ManageMessage::BackupRestored(Ok(Box::new(without))),
  ));
  assert_eq!(ids(&app.journal.log), ["kept"]);
  assert!(
    !effects
      .iter()
      .any(|effect| matches!(effect, Effect::ReplaceListenLog(_)))
  );
}

#[test]
fn an_asked_value_reaches_the_log_of_a_jam_as_jam() {
  let mut app = app();
  log_read(&mut app);
  play_first(&mut app);
  app.player.asked = Asked::picked(Origin::Chosen);
  hear(&mut app, 0..=40);
  next(&mut app);
  assert_eq!(
    app.journal.log.listens()[0].origin,
    Origin::List,
    "copied at its start"
  );
}

#[derive(Clone, Default)]
struct Sink(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Sink {
  fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
    self
      .0
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .write(bytes)
  }

  fn flush(&mut self) -> std::io::Result<()> {
    Ok(())
  }
}

#[test]
fn the_technical_log_names_no_title_and_no_duration() {
  let dir = TempDir::new("log-quiet");
  let sink = Sink::default();
  let writer = sink.clone();
  // With a single subscriber alive, `tracing` asks the thread that met a warning first whether anyone listens.
  let _second = tracing::Dispatch::new(tracing_subscriber::fmt().finish());
  let subscriber = tracing_subscriber::fmt()
    .with_writer(move || writer.clone())
    .finish();
  tracing::subscriber::with_default(subscriber, || {
    let secret = "Secret Song";
    let mut log = ListenLog::new(1);
    let mut old = listen("ytmusic:secret", NOW_MS - 75 * DAY);
    old.heard = Some(987_654);
    log.push(old, info(secret));
    fs::write(dir.join(FILE_NAME), format!("{{\"version\":\"{secret}\"")).unwrap();
    read(&dir, NOW_MS);
    fs::remove_file(dir.join(FILE_NAME)).ok();
    fs::create_dir_all(dir.join(FILE_NAME).join("x")).unwrap();
    write(&dir, &log, NOW_MS);
    fs::write(
      dir.join(ARCHIVE_NAME),
      format!("{{\"version\":9,\"x\":\"{secret}\"}}"),
    )
    .unwrap();
    write(&dir, &log, NOW_MS);
  });
  let mut text = sink
    .0
    .lock()
    .unwrap_or_else(PoisonError::into_inner)
    .clone();
  text.flush().unwrap();
  let text = String::from_utf8_lossy(&text);
  assert!(!text.is_empty(), "the failures are told");
  for secret in ["Secret", "secret", "987654", "Nova"] {
    assert!(!text.contains(secret), "{text}");
  }
}

fn private(app: &mut App, on: bool) -> Vec<Effect> {
  app.update(Message::Settings(SettingsMessage::SetBool(
    BoolKey::PrivateListening,
    on,
  )))
}

/// Last.fm connected, and a song of the history from before.
fn listener() -> App {
  let mut app = app();
  log_read(&mut app);
  app.ui.manage.lastfm.connected = true;
  app.data.history = vec![played("c", 2), played("a", 1)];
  app
}

/// Everything a listen leaves behind.
fn traces(app: &App) -> (Vec<Track>, ListenStats, ListenMonths, usize, usize) {
  (
    app.data.history.clone(),
    app.stats.clone(),
    app.months.clone(),
    app.journal.log.listens().len(),
    app.data.wave_skips.len(),
  )
}

fn lastfm(effects: &[Effect]) -> usize {
  effects
    .iter()
    .filter(
      |effect| matches!(effect, Effect::CoreJson { path, .. } if path.starts_with("/api/lastfm")),
    )
    .count()
}

/// Every effect of `seconds` of the current song.
fn heard(app: &mut App, seconds: std::ops::RangeInclusive<u64>) -> Vec<Effect> {
  app.update(Message::Audio(AudioEvent::Loaded {
    duration: Some(Duration::from_secs(200)),
    sample_rate: 48_000,
  }));
  seconds
    .flat_map(|second| {
      app.clock = Clock::fixed(app.clock.ms() + 1000, 60);
      app.update(Message::Audio(AudioEvent::Position(Duration::from_secs(
        second,
      ))))
    })
    .collect()
}

#[test]
fn a_private_song_leaves_no_trace_and_goes_nowhere() {
  let mut app = listener();
  private(&mut app, true);
  let before = traces(&app);
  app.player.my_wave = true;
  play_first(&mut app);
  app.player.my_wave = true;
  // A skip before it counts, then a song heard well past it.
  let mut effects = heard(&mut app, 0..=10);
  effects.extend(next(&mut app));
  effects.extend(heard(&mut app, 0..=150));
  assert!(crate::system::bridge::discord_info(&app, 0, None).is_none());
  effects.extend(next(&mut app));
  effects.extend(close(&mut app));
  assert_eq!(traces(&app), before);
  assert_eq!(app.told, []);
  assert_eq!(lastfm(&effects), 0);
  assert_eq!(writes(&effects), 0);
  assert!(!effects.iter().any(|effect| matches!(
    effect,
    Effect::WriteListenStats(..) | Effect::WriteListenMonths(..)
  )));
  assert!(opens(&effects).iter().all(Option::is_none));
}

#[test]
fn switched_on_during_a_song_takes_back_what_the_song_left() {
  let mut app = listener();
  app.stats.tracks.extend([stat("a", 3, 10, 20)]);
  let before = traces(&app);
  play_first(&mut app);
  let effects = heard(&mut app, 0..=60);
  assert_eq!(lastfm(&effects), 1, "now playing");
  assert_ne!(traces(&app), before);
  assert_eq!(opens(&effects).iter().flatten().count(), 6);

  let effects = private(&mut app, true);
  assert_eq!(traces(&app), before);
  assert!(
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::WriteListenStats(..)))
  );
  assert!(
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::SaveSettings(_)))
  );
  assert_eq!(
    opens(&effects),
    [None],
    "the position file drops it at once"
  );
  assert!(crate::system::bridge::discord_info(&app, 0, None).is_none());

  let effects = heard(&mut app, 60..=190);
  assert_eq!(lastfm(&effects), 0, "no scrobble");
  next(&mut app);
  assert_eq!(traces(&app), before);
  assert_eq!(app.told, [crate::update::Told::Counted("a".to_string())]);
}

#[test]
fn switched_off_during_a_song_keeps_it_private_until_another_one() {
  let mut app = listener();
  private(&mut app, true);
  let before = traces(&app);
  play_first(&mut app);
  heard(&mut app, 0..=10);
  let effects = private(&mut app, false);
  assert!(
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::SaveSettings(_)))
  );
  let effects = heard(&mut app, 10..=150);
  assert_eq!(lastfm(&effects), 0);
  assert!(crate::system::bridge::discord_info(&app, 0, None).is_none());
  // Paused and played again, or on repeat: the same song.
  app.update(Message::Player(PlayerMessage::ToggleRepeat));
  app.update(Message::Audio(AudioEvent::Ended));
  heard(&mut app, 0..=60);
  assert_eq!(traces(&app), before);
  assert_eq!(app.told, []);

  app.update(Message::Player(PlayerMessage::ToggleRepeat));
  next(&mut app);
  assert!(crate::system::bridge::discord_info(&app, 0, None).is_some());
  let effects = heard(&mut app, 0..=40);
  assert_eq!(lastfm(&effects), 1);
  next(&mut app);
  assert_eq!(app.data.history[0].id.as_deref(), Some("c"));
  assert_eq!(
    app
      .journal
      .log
      .listens()
      .iter()
      .map(|listen| listen.song.as_str())
      .collect::<Vec<_>>(),
    ["ytmusic:b"]
  );
}

#[test]
fn a_song_that_is_over_stays_as_it_was_noted() {
  let mut app = listener();
  app.ui.audio.sleep = crate::audio_prefs::SleepTimer::EndOfTrack;
  play_first(&mut app);
  heard(&mut app, 0..=200);
  app.update(Message::Audio(AudioEvent::Ended));
  let after = traces(&app);
  assert_eq!(after.3, 1);
  private(&mut app, true);
  assert_eq!(traces(&app), after);
}

#[test]
fn a_private_song_stays_private_after_a_restart() {
  let mut before = listener();
  private(&mut before, true);
  play_first(&mut before);
  heard(&mut before, 0..=10);
  private(&mut before, false);
  let state = serde_json::to_vec(&crate::resume::capture(&before.player)).unwrap();

  let mut app = listener();
  let untouched = traces(&app);
  app.restore_playback(
    crate::resume::Restore {
      state: serde_json::from_slice(&state).unwrap(),
      position: Duration::from_secs(10),
      missing: false,
    },
    true,
  );
  app.update(Message::Player(PlayerMessage::TogglePlay));
  heard(&mut app, 10..=60);
  assert_eq!(traces(&app), untouched);
  assert!(app.private());
}

#[test]
fn private_listening_keeps_searches_and_levels_out() {
  let mut app = listener();
  private(&mut app, true);
  app.update(Message::Ui(UiMessage::OpenSearchArtist(Box::new(
    crate::ui::ArtistHit {
      id: "UC1".to_string(),
      name: "Nova".to_string(),
      ..crate::ui::ArtistHit::default()
    },
  ))));
  app.ui.search.library = vec![(
    crate::library_search::LibraryHit::Track(Box::new(track("z"))),
    Default::default(),
  )];
  app.open_library_line(0);
  assert_eq!(app.data.search_history, []);

  let effects = app.update(Message::Player(PlayerMessage::Resolved {
    token: app.player.token,
    start: Duration::ZERO,
    crossfade: None,
    result: Ok(crate::stream::Playable {
      source: riff_audio::Source::File("a.mp3".into()),
      loudness: Some(-9.0),
    }),
  }));
  let level = effects
    .iter()
    .find_map(|effect| match effect {
      Effect::AudioLoadSource(_, _, level) => Some(level),
      _ => None,
    })
    .expect("loaded");
  assert!(level.measure.is_none());
  app.update(Message::Audio(AudioEvent::Loudness {
    key: "ytmusic:z".into(),
    lkfs: -9.0,
  }));
  assert!(app.loudness.is_empty());
  // What was asked for still works.
  app.update(Message::Ui(UiMessage::Track(
    Box::new(track("z")),
    crate::ui::TrackCommand::ToggleFavorite,
  )));
  assert!(app.data.is_favorite(&track("z")));
}

#[test]
fn the_level_of_a_song_leaves_when_it_turns_private() {
  let mut app = listener();
  play_first(&mut app);
  app.loudness.record("ytmusic:a", -9.0);
  heard(&mut app, 0..=5);
  let effects = private(&mut app, true);
  assert!(app.loudness.is_empty());
  assert!(
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::WriteLoudness(..)))
  );
  // A measure asked for before the switch ends after it was turned off again.
  private(&mut app, false);
  app.update(Message::Audio(AudioEvent::Loudness {
    key: "ytmusic:a".into(),
    lkfs: -9.0,
  }));
  assert!(app.loudness.is_empty());
}

#[test]
fn a_listen_left_open_is_dropped_under_private_listening() {
  let mut app = app();
  app.settings.private_listening = true;
  app.journal.recover(Some(open_listen()));
  let effects = log_read(&mut app);
  assert!(app.journal.log.listens().is_empty());
  assert_eq!(writes(&effects), 1, "to empty the field");
}

#[test]
fn the_switch_survives_a_restart_a_restored_copy_and_an_imported_account() {
  let settings = NativeSettings {
    private_listening: true,
    ..NativeSettings::default()
  };
  let written = serde_json::to_string(&settings).unwrap();
  let read: NativeSettings = serde_json::from_str(&written).unwrap();
  assert!(read.private_listening);
  assert!(!NativeSettings::default().private_listening);

  let mut app = app();
  app.settings.private_listening = true;
  app.update(Message::Manage(
    crate::manage::ManageMessage::BackupRestored(Ok(Box::new(crate::backups::Restored {
      data: UserData::default(),
      settings: Some(NativeSettings::default()),
      stats: None,
      months: None,
      log: None,
      archive: None,
      taste: None,
    }))),
  ));
  assert!(app.settings.private_listening);
}

#[test]
fn the_current_track_menu_and_the_settings_search_offer_private_listening() {
  let mut app = app();
  play_first(&mut app);
  for on in [false, true] {
    app.settings.private_listening = on;
    app.update(Message::Ui(UiMessage::CurrentMenu(iced::Point::ORIGIN)));
    let menu = app.menu.take().expect("the menu of the track");
    let item = menu
      .items
      .iter()
      .find(|item| item.label == "Private listening")
      .expect("the entry");
    assert_eq!(item.active, on);
    assert!(matches!(
      item.message,
      Message::Settings(SettingsMessage::SetBool(BoolKey::PrivateListening, value)) if value != on
    ));
  }
  for query in [
    "private",
    "incognito",
    "statistics",
    "écoute privée",
    "vie privée",
  ] {
    let french = I18n::load("fr", std::path::Path::new("none"));
    assert!(
      crate::prefs::matching(query, |key| french.t(key))
        .iter()
        .any(|entry| entry.label == "Private listening"),
      "{query}"
    );
  }
}

#[test]
fn a_song_heard_before_private_listening_stays_after_being_played_again() {
  let mut app = listener();
  app.ui.audio.sleep = crate::audio_prefs::SleepTimer::EndOfTrack;
  play_first(&mut app);
  heard(&mut app, 0..=200);
  app.update(Message::Audio(AudioEvent::Ended));
  let after = traces(&app);
  private(&mut app, true);
  app.update(Message::Player(PlayerMessage::TogglePlay));
  heard(&mut app, 0..=10);
  private(&mut app, false);
  private(&mut app, true);
  assert_eq!(traces(&app), after);
}

#[test]
fn a_clock_set_far_back_leaves_every_date_as_it_was() {
  let dir = TempDir::new("log-back");
  let log = log_of(&[("a", NOW_MS), ("b", NOW_MS + DAY)]);
  fs::write(dir.join(FILE_NAME), log.to_json()).unwrap();
  let got = read(&dir, NOW_MS - 3_000 * DAY);
  assert_eq!(got.log, log);
  assert!(!got.dirty);
}
