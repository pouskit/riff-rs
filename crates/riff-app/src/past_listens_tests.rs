use super::*;
use crate::app::{App, Effect, Message};
use crate::i18n::I18n;
use crate::listen_log::{
  ARCHIVE_NAME, Cancel, FILE_NAME, ImportFailure, ImportFrom, ImportJob, Imported, MAX_LISTENS,
  Parsed, Read, WriteJob, parse,
};
use crate::listen_stats::ListenStats;
use crate::manage::{ImportKind, ImportMode, ManageMessage, Progress};
use crate::settings::NativeSettings;
use crate::test_temp::TempDir;
use crate::ui::Modal;
use crate::window::PersistedWindowState;
use crate::ytm_sync::TakeoutSongs;
use riff_core::import_files::{ExportSource, FilesRead, read_files};
use riff_taste::{Moment, Total};
use std::fs;
use std::path::Path;

/// 2026-12-29 at 08:00 in Paris.
const NOW_MS: i64 = 1_798_527_600_000;
const DAY: i64 = 86_400_000;
const CLOCK: Clock = Clock::fixed(NOW_MS, 60);

fn extended(title: &str, end_ms: i64, played_ms: u64) -> Played {
  Played {
    end_ms,
    title: title.to_string(),
    artist: "Les Lunes".to_string(),
    played_ms,
    device: Some(PlayedOn::Phone),
    picked: false,
    end: Some(PlayedEnd::Finished),
    full: true,
  }
}

/// A row of the account data: minute precision, no device, no reason.
fn account(title: &str, end_ms: i64, played_ms: u64) -> Played {
  Played {
    end_ms: end_ms - end_ms % 60_000,
    device: None,
    end: None,
    full: false,
    ..extended(title, end_ms, played_ms)
  }
}

fn spotify_past(played: Vec<Played>, mostly: Mostly, library: Vec<Track>) -> Past {
  Past::Spotify {
    played: Arc::new(played),
    mostly,
    library,
  }
}

fn spotify_of(played: Vec<Played>) -> Past {
  spotify_past(played, Mostly::Computer, Vec::new())
}

fn video(id: &str, title: &str) -> Track {
  Track {
    id: Some(id.to_string()),
    title: Some(title.to_string()),
    artist: Some("Les Lunes".to_string()),
    platform: Some("youtube".to_string()),
    duration: Some(200.0),
    ..Track::default()
  }
}

fn heard(id: &str, times: &[i64]) -> Listened {
  Listened {
    id: id.to_string(),
    plays: times.len() as u64,
    first: times[0],
    last: times[times.len() - 1],
    times: times.to_vec(),
  }
}

fn takeout_of(tracks: Vec<Track>, listened: Vec<Listened>, mostly: Mostly) -> Past {
  Past::Takeout {
    tracks,
    listened: Arc::new(listened),
    mostly,
    library: Vec::new(),
  }
}

fn job(dir: &Path, log: &ListenLog, clock: Clock, past: Past) -> ImportJob {
  ImportJob::new(
    dir.to_path_buf(),
    clock,
    "ytmusic".to_string(),
    Arc::new(log.clone()),
    past,
    Cancel::default(),
  )
}

/// What the application does with the answer: the recent rows enter the log in memory, which is written.
fn apply(dir: &Path, log: &mut ListenLog, imported: &Imported) {
  imported.replaced.apply(log);
  log.extend(imported.recent.clone());
  let moved = WriteJob::new(
    dir.to_path_buf(),
    Arc::new(log.clone()),
    CLOCK.moment(),
    None,
  )
  .run();
  log.remove(&moved);
}

fn import(dir: &Path, log: &mut ListenLog, past: Past) -> Imported {
  let imported = job(dir, log, CLOCK, past).run().expect("imported");
  apply(dir, log, &imported);
  imported
}

fn rows(dir: &Path) -> Vec<Listen> {
  ListenLog::read_all(dir).1
}

fn totals(dir: &Path) -> Vec<Total> {
  ListenLog::read_all(dir).2
}

fn plays(dir: &Path) -> usize {
  let (_, listens, totals) = ListenLog::read_all(dir);
  listens.len()
    + totals
      .iter()
      .map(|total| total.plays as usize)
      .sum::<usize>()
}

fn file(dir: &Path, name: &str) -> ListenLog {
  match parse(&fs::read(dir.join(name)).expect("the file")) {
    Some(Parsed::Log(log)) => log,
    other => panic!("{other:?}"),
  }
}

/// Some listens of this month, of two months ago and of four years ago.
fn spread() -> Vec<Played> {
  vec![
    extended("Aube", NOW_MS - DAY, 200_000),
    extended("Brume", NOW_MS - 100 * DAY, 200_000),
    extended("Aube", NOW_MS - 1_500 * DAY, 200_000),
    extended("Aube", NOW_MS - 1_499 * DAY, 200_000),
  ]
}

#[test]
fn recent_rows_go_to_the_log_older_ones_to_the_archive_and_the_oldest_become_totals() {
  let dir = TempDir::new("past-split");
  let mut log = ListenLog::new(7);
  let imported = import(&dir, &mut log, spotify_of(spread()));
  assert_eq!(imported.count, 4);
  assert_eq!(imported.recent.len(), 1);
  assert_eq!(file(&dir, FILE_NAME).listens().len(), 1);
  let archive = file(&dir, ARCHIVE_NAME);
  assert_eq!(archive.listens().len(), 1);
  assert_eq!(archive.totals().len(), 1);
  let total = &archive.totals()[0];
  assert_eq!((total.plays, total.source), (2, Source::Spotify));
  assert!(total.first_ms < total.last_ms);
}

#[test]
fn the_same_file_twice_counts_once() {
  let dir = TempDir::new("past-twice");
  let mut log = ListenLog::new(7);
  import(&dir, &mut log, spotify_of(spread()));
  let (first_rows, first_totals) = (rows(&dir), totals(&dir));
  import(&dir, &mut log, spotify_of(spread()));
  assert_eq!(rows(&dir), first_rows);
  assert_eq!(totals(&dir), first_totals);
  assert_eq!(log.listens().len(), 1);
}

#[test]
fn files_of_different_periods_add_up_and_one_of_them_again_changes_nothing() {
  let dir = TempDir::new("past-periods");
  let mut log = ListenLog::new(7);
  let year = |day: i64| {
    vec![
      extended("Aube", NOW_MS - day * DAY, 200_000),
      extended("Aube", NOW_MS - (day - 1) * DAY, 200_000),
    ]
  };
  import(&dir, &mut log, spotify_of(year(1_600)));
  import(&dir, &mut log, spotify_of(year(1_300)));
  import(&dir, &mut log, spotify_of(year(200)));
  assert_eq!(plays(&dir), 6);
  assert_eq!(totals(&dir)[0].plays, 4);
  import(&dir, &mut log, spotify_of(year(1_600)));
  import(&dir, &mut log, spotify_of(year(200)));
  assert_eq!(plays(&dir), 6);
}

#[test]
fn the_extended_history_replaces_the_account_data_of_its_period() {
  let account_rows = || {
    vec![
      account("Aube", NOW_MS - DAY, 200_000),
      account("Aube", NOW_MS - 100 * DAY, 200_000),
    ]
  };
  let extended_rows = || {
    let mut unknown_end = extended("Aube", NOW_MS - 80 * DAY, 9_000);
    unknown_end.end = None;
    vec![
      extended("Aube", NOW_MS - DAY + 12_000, 200_000),
      unknown_end,
      extended("Aube", NOW_MS - 100 * DAY + 12_000, 200_000),
    ]
  };
  for account_first in [true, false] {
    let dir = TempDir::new("past-extended");
    let mut log = ListenLog::new(7);
    if account_first {
      import(&dir, &mut log, spotify_of(account_rows()));
      assert_eq!(rows(&dir).len(), 2);
      import(&dir, &mut log, spotify_of(extended_rows()));
    } else {
      import(&dir, &mut log, spotify_of(extended_rows()));
      import(&dir, &mut log, spotify_of(account_rows()));
    }
    let left = rows(&dir);
    assert_eq!(left.len(), 3, "account first: {account_first}");
    assert!(left.iter().all(|listen| listen.lasted.is_some()));
    assert_eq!(log.listens().len(), 1);
  }
  // Both at once.
  let dir = TempDir::new("past-both");
  let mut log = ListenLog::new(7);
  let all = account_rows().into_iter().chain(extended_rows()).collect();
  assert_eq!(import(&dir, &mut log, spotify_of(all)).count, 3);
  assert_eq!(rows(&dir).len(), 3);
}

#[test]
fn account_data_outside_the_extended_period_stays() {
  let dir = TempDir::new("past-outside");
  let mut log = ListenLog::new(7);
  import(
    &dir,
    &mut log,
    spotify_of(vec![extended("Aube", NOW_MS - 100 * DAY, 200_000)]),
  );
  import(
    &dir,
    &mut log,
    spotify_of(vec![account("Aube", NOW_MS - DAY, 200_000)]),
  );
  assert_eq!(rows(&dir).len(), 2);
}

#[test]
fn another_answer_for_the_same_file_moves_its_rows() {
  let dir = TempDir::new("past-answer");
  let mut log = ListenLog::new(7);
  let times = [NOW_MS - 1_500 * DAY, NOW_MS - 100 * DAY, NOW_MS - DAY];
  let file_of = |mostly| {
    takeout_of(
      vec![video("aaaaaaaaaaa", "Aube")],
      vec![heard("aaaaaaaaaaa", &times)],
      mostly,
    )
  };
  import(&dir, &mut log, file_of(Mostly::Phone));
  let phone = rows(&dir);
  assert!(phone.iter().all(|row| row.device.kind == DeviceKind::Phone));
  import(&dir, &mut log, file_of(Mostly::Both));
  let both = rows(&dir);
  assert_eq!(both.len(), 2);
  assert!(
    both
      .iter()
      .all(|row| row.device.kind == DeviceKind::Unknown)
  );
  assert_eq!(plays(&dir), 3);
  import(&dir, &mut log, file_of(Mostly::Computer));
  assert!(rows(&dir).iter().all(|row| row.device.id == DeviceId(7)));
  assert_eq!(plays(&dir), 3);
  assert_ne!(phone[0].device.id, both[0].device.id);
  assert_eq!(phone[0].device.id, DeviceId(PHONE));
}

#[test]
fn a_spotify_row_carries_its_start_device_reasons_and_choice() {
  let dir = TempDir::new("past-row");
  let mut log = ListenLog::new(7);
  let mut chosen = extended("Aube", NOW_MS - DAY, 61_400);
  chosen.picked = true;
  chosen.end = Some(PlayedEnd::Next);
  chosen.device = Some(PlayedOn::Computer);
  let mut television = extended("Aube", NOW_MS - DAY + 90_000, 1_000);
  television.device = Some(PlayedOn::Other);
  let mut nowhere = extended("Aube", NOW_MS - DAY + 190_000, 1_000);
  nowhere.device = None;
  import(
    &dir,
    &mut log,
    spotify_of(vec![chosen, television, nowhere]),
  );
  let listens = rows(&dir);
  let first = &listens[0];
  assert_eq!(first.start.ms, NOW_MS - DAY - 61_400);
  assert_eq!(first.heard, Some(61));
  assert_eq!((first.picked, first.end), (true, Some(End::Next)));
  assert_eq!(
    (first.origin, first.source),
    (Origin::Import, Source::Spotify)
  );
  assert!(!first.estimated);
  let kinds: Vec<DeviceKind> = listens.iter().map(|row| row.device.kind).collect();
  assert_eq!(
    kinds,
    [DeviceKind::Computer, DeviceKind::Other, DeviceKind::Unknown]
  );
  assert_eq!(first.device.id, DeviceId(7));
}

#[test]
fn the_hour_is_the_local_one_of_that_date() {
  let dir = TempDir::new("past-summer");
  let mut log = ListenLog::new(7);
  // 2026-01-15 and 2026-07-15, at noon UTC.
  let dates = [1_768_478_400_000_i64, 1_784_116_800_000];
  let past = takeout_of(
    vec![video("aaaaaaaaaaa", "Aube")],
    vec![heard("aaaaaaaaaaa", &dates)],
    Mostly::Computer,
  );
  job(&dir, &log, Clock::System, past.clone())
    .run()
    .map(|imported| apply(&dir, &mut log, &imported))
    .expect("imported");
  let offsets: Vec<Moment> = rows(&dir).iter().map(|row| row.start).collect();
  let system: Vec<Moment> = dates.map(|ms| Clock::System.moment_at(ms)).to_vec();
  assert_eq!(offsets, system);
}

#[test]
fn a_takeout_song_without_a_name_never_enters_the_log() {
  let dir = TempDir::new("past-unnamed");
  let mut log = ListenLog::new(7);
  let listened = || {
    vec![
      heard("aaaaaaaaaaa", &[NOW_MS - DAY]),
      heard("bbbbbbbbbbb", &[NOW_MS - 2 * DAY]),
    ]
  };
  let named = vec![video("bbbbbbbbbbb", "Brume")];
  let first = import(&dir, &mut log, takeout_of(named, listened(), Mostly::Phone));
  assert_eq!(first.unnamed, ["aaaaaaaaaaa"]);
  assert_eq!(first.count, 1);
  assert_eq!(rows(&dir)[0].song.as_str(), "ytmusic:bbbbbbbbbbb");
  // What the log already names is not asked again.
  let second = import(
    &dir,
    &mut log,
    takeout_of(
      vec![video("aaaaaaaaaaa", "Aube")],
      listened(),
      Mostly::Phone,
    ),
  );
  assert!(second.unnamed.is_empty());
  assert_eq!(rows(&dir).len(), 2);
}

#[test]
fn a_library_title_is_found_whatever_its_case_and_a_second_import_does_not_double_it() {
  let liked = video("aaaaaaaaaaa", "AUBE (Official Video)");
  let played = || vec![account("Aube", NOW_MS - DAY, 200_000)];
  for liked_first in [true, false] {
    let dir = TempDir::new("past-library");
    let mut log = ListenLog::new(7);
    let with = |library: bool| {
      let library = if library {
        vec![liked.clone()]
      } else {
        Vec::new()
      };
      spotify_past(played(), Mostly::Computer, library)
    };
    import(&dir, &mut log, with(liked_first));
    if liked_first {
      assert_eq!(rows(&dir)[0].song.as_str(), "ytmusic:aaaaaaaaaaa");
    }
    // The library changed between the two imports: the title moves to another id.
    import(&dir, &mut log, with(!liked_first));
    assert_eq!(rows(&dir).len(), 1, "liked first: {liked_first}");
    assert_eq!(log.listens().len(), 1);
  }
}

#[test]
fn an_old_total_follows_a_title_that_changed_id() {
  let dir = TempDir::new("past-moved");
  let mut log = ListenLog::new(7);
  let played = || vec![extended("Aube", NOW_MS - 1_500 * DAY, 200_000)];
  import(&dir, &mut log, spotify_of(played()));
  let library = vec![video("aaaaaaaaaaa", "Aube")];
  import(
    &dir,
    &mut log,
    spotify_past(played(), Mostly::Computer, library),
  );
  let totals = totals(&dir);
  assert_eq!(totals.len(), 1);
  assert_eq!(totals[0].song.as_str(), "ytmusic:aaaaaaaaaaa");
  assert_eq!(totals[0].plays, 1);
}

#[test]
fn the_length_comes_from_a_listen_to_the_end_or_a_time_seen_twice() {
  let dir = TempDir::new("past-length");
  let mut log = ListenLog::new(7);
  let mut skipped = extended("Aube", NOW_MS - DAY, 500_000);
  skipped.end = Some(PlayedEnd::Next);
  let played = vec![
    skipped,
    extended("Aube", NOW_MS - 2 * DAY, 201_000),
    extended("Aube", NOW_MS - 3 * DAY, 198_000),
    account("Brume", NOW_MS - 4 * DAY, 30_000),
    account("Brume", NOW_MS - 5 * DAY, 180_000),
    account("Brume", NOW_MS - 6 * DAY, 180_200),
    account("Ciel", NOW_MS - 7 * DAY, 30_000),
  ];
  import(&dir, &mut log, spotify_of(played));
  let (songs, ..) = ListenLog::read_all(&dir);
  let seconds = |title: &str| {
    songs
      .iter()
      .find(|song| song.title == title)
      .and_then(|song| song.seconds)
  };
  assert_eq!(seconds("Aube"), Some(201));
  assert_eq!(seconds("Brume"), Some(180));
  assert_eq!(seconds("Ciel"), None);
}

#[test]
fn spotify_titles_give_their_days_and_their_listens_of_thirty_seconds() {
  let library = vec![video("aaaaaaaaaaa", "Aube")];
  let played = vec![
    extended("Aube", NOW_MS - 1_500 * DAY, 30_000),
    extended("Aube", NOW_MS - DAY, 200_000),
    extended("Aube", NOW_MS - 2 * DAY, 29_999),
    extended("Brume", NOW_MS - DAY, 1_000),
  ];
  let out = translate(
    &spotify_past(played, Mostly::Both, library),
    &ListenLog::new(7),
    CLOCK,
    "ytmusic",
    7,
  );
  assert_eq!(out.rows.len(), 4);
  assert_eq!(out.tracks, [video("aaaaaaaaaaa", "Aube")]);
  let title = &out.listened[0];
  assert_eq!(title.id, "ytmusic:aaaaaaaaaaa");
  assert_eq!(title.plays, 2);
  assert_eq!(title.first, NOW_MS - 1_500 * DAY - 30_000);
  assert_eq!(title.last, NOW_MS - DAY - 200_000);
}

/// A row an earlier version made up from the statistics.
fn reprise(id: &str, ms: i64, kind: DeviceKind) -> (Listen, SongInfo) {
  let listen = Listen {
    song: SongId::new(id),
    device: Device {
      id: DeviceId(0),
      kind,
    },
    source: Source::Riff,
    start: CLOCK.moment_at(ms),
    estimated: true,
    lasted: None,
    heard: None,
    idle_start: None,
    idle_end: None,
    muted: false,
    end: None,
    origin: Origin::Import,
    picked: false,
    kept: false,
  };
  let info = SongInfo {
    title: "Aube".to_string(),
    artist: "Les Lunes".to_string(),
    seconds: None,
  };
  (listen, info)
}

#[test]
fn the_guesses_of_an_old_import_give_way_and_those_of_this_computer_stay() {
  let dir = TempDir::new("past-reprise");
  let mut log = ListenLog::new(7);
  log.extend([
    reprise("ytmusic:aaaaaaaaaaa", NOW_MS - 3 * DAY, DeviceKind::Unknown),
    reprise(
      "ytmusic:aaaaaaaaaaa",
      NOW_MS - 100 * DAY,
      DeviceKind::Unknown,
    ),
    reprise(
      "ytmusic:aaaaaaaaaaa",
      NOW_MS - 2 * DAY,
      DeviceKind::Computer,
    ),
    reprise("ytmusic:zzzzzzzzzzz", NOW_MS - 3 * DAY, DeviceKind::Unknown),
  ]);
  // The one of four months ago is in the archive.
  let moved = WriteJob::new(
    dir.to_path_buf(),
    Arc::new(log.clone()),
    CLOCK.moment(),
    None,
  )
  .run();
  log.remove(&moved);
  let mut other = reprise("ytmusic:zzzzzzzzzzz", 0, DeviceKind::Unknown).1;
  other.title = "Orage".to_string();
  log.extend([(
    reprise("ytmusic:zzzzzzzzzzz", NOW_MS - 3 * DAY, DeviceKind::Unknown).0,
    other,
  )]);
  let past = takeout_of(
    vec![video("aaaaaaaaaaa", "Aube")],
    vec![heard("aaaaaaaaaaa", &[NOW_MS - DAY])],
    Mostly::Phone,
  );
  import(&dir, &mut log, past);
  let left: Vec<(String, DeviceKind, Source)> = rows(&dir)
    .into_iter()
    .map(|row| (row.song.as_str().to_string(), row.device.kind, row.source))
    .collect();
  let row = |id: &str, kind, source| (format!("ytmusic:{id}"), kind, source);
  assert_eq!(
    left,
    [
      row("zzzzzzzzzzz", DeviceKind::Unknown, Source::Riff),
      row("aaaaaaaaaaa", DeviceKind::Computer, Source::Riff),
      row("aaaaaaaaaaa", DeviceKind::Phone, Source::Takeout),
    ]
  );
}

#[test]
fn a_locked_file_writes_nothing() {
  let newer = br#"{"version":2,"songs":[],"listens":[]}"#;
  for name in [ARCHIVE_NAME, FILE_NAME] {
    let dir = TempDir::new("past-locked");
    fs::write(dir.join(name), newer).unwrap();
    let log = ListenLog::new(7);
    let result = job(&dir, &log, CLOCK, spotify_of(spread())).run();
    assert_eq!(result.err(), Some(ImportFailure::Unwritable), "{name}");
    assert_eq!(fs::read(dir.join(name)).unwrap(), newer);
    assert_eq!(fs::read_dir(&*dir).unwrap().count(), 1, "{name}");
  }
}

#[test]
fn a_cancelled_import_writes_nothing() {
  let dir = TempDir::new("past-cancel");
  let log = ListenLog::new(7);
  let cancel = Cancel::default();
  let job = ImportJob::new(
    dir.to_path_buf(),
    CLOCK,
    "ytmusic".to_string(),
    Arc::new(log),
    spotify_of(spread()),
    cancel.clone(),
  );
  cancel.set();
  assert_eq!(job.run().err(), Some(ImportFailure::Cancelled));
  assert_eq!(fs::read_dir(&*dir).unwrap().count(), 0);
}

#[test]
fn past_its_room_the_archive_folds_the_oldest_rows_and_counts_them_once() {
  let dir = TempDir::new("past-room");
  let mut log = ListenLog::new(7);
  let many: Vec<Played> = (0..MAX_LISTENS as i64 + 10)
    .map(|n| extended("Aube", NOW_MS - 200 * DAY + n * 100, 1))
    .collect();
  import(&dir, &mut log, spotify_of(many.clone()));
  let archive = file(&dir, ARCHIVE_NAME);
  assert_eq!(archive.listens().len(), MAX_LISTENS);
  assert_eq!(archive.totals()[0].plays, 10);
  import(&dir, &mut log, spotify_of(many));
  assert_eq!(plays(&dir), MAX_LISTENS + 10);
  // A monthly move into a full archive folds instead of dropping.
  log.extend([reprise(
    "ytmusic:b",
    NOW_MS - 150 * DAY,
    DeviceKind::Computer,
  )]);
  WriteJob::new(dir.to_path_buf(), Arc::new(log), CLOCK.moment(), None).run();
  assert_eq!(file(&dir, ARCHIVE_NAME).totals()[0].plays, 11);
  assert_eq!(plays(&dir), MAX_LISTENS + 11);
}

#[test]
fn a_large_history_goes_in_and_folds_fast() {
  let dir = TempDir::new("past-large");
  let mut log = ListenLog::new(7);
  let many = || -> Vec<Played> {
    (0..100_000_i64)
      .map(|n| {
        let title = format!("Titre {}", n % 20_000);
        // Half of them older than the archive keeps one by one.
        extended(&title, NOW_MS - 1_600 * DAY + n * 800_000, 200_000)
      })
      .collect()
  };
  for round in 1..=2 {
    let start = std::time::Instant::now();
    import(&dir, &mut log, spotify_of(many()));
    let spent = start.elapsed();
    println!("import {round} of 100 000 rows: {spent:?}");
    // A scan of the totals for each row would take minutes.
    assert!(spent.as_secs() < 30, "{spent:?}");
  }
  assert_eq!(plays(&dir), 100_000);
}

#[test]
fn nothing_private_of_the_spotify_file_is_kept() {
  let dir = TempDir::new("past-private");
  let path = dir.join("Streaming_History_Audio.json");
  fs::write(
    &path,
    r#"[{"ts":"2026-12-28T10:00:00Z","username":"listener-name","ip_addr":"192.0.2.1",
      "ip_addr_decrypted":"192.0.2.1","conn_country":"ZZ","user_agent_decrypted":"agent-name",
      "platform":"windows","ms_played":200000,"master_metadata_track_name":"Aube",
      "master_metadata_album_artist_name":"Les Lunes","reason_start":"clickrow",
      "reason_end":"trackdone","incognito_mode":false}]"#,
  )
  .unwrap();
  let read = read_files(ExportSource::Spotify, std::slice::from_ref(&path));
  let mut log = ListenLog::new(7);
  let job = job(&dir, &log, CLOCK, spotify_of(read.played.clone()));
  let imported = job.run().expect("imported");
  apply(&dir, &mut log, &imported);
  let mut stats = ListenStats::default();
  stats.import_listens(&imported.tracks, &imported.listened, "ytmusic");
  assert_eq!(stats.tracks.len(), 1);
  fs::remove_file(path).unwrap();
  let mut kept = format!("{read:?}{job:?}{imported:?}");
  kept.push_str(&String::from_utf8(stats.to_json()).unwrap());
  for entry in fs::read_dir(&*dir).unwrap() {
    kept.push_str(&fs::read_to_string(entry.unwrap().path()).unwrap());
  }
  assert!(kept.contains("Aube"));
  for private in ["192.0.2.1", "listener-name", "agent-name", "\"ZZ\""] {
    assert!(!kept.contains(private), "{private}");
  }
}

fn app() -> App {
  let mut app = App::new(
    PersistedWindowState::default(),
    NativeSettings::default(),
    I18n::default(),
  )
  .with_data(UserData::default());
  app.clock = CLOCK;
  app.update(Message::ListenLogRead(Box::new(Read {
    log: ListenLog::new(7),
    dirty: false,
  })));
  app
}

/// The job the application asks for, run in `dir`.
fn run_for(app: &App, dir: &Path) -> Imported {
  let effect = app.import_past(ImportFrom::Spotify, spotify_of(spread()));
  let Some(Effect::ImportListens(ImportFrom::Spotify, mut job)) = effect else {
    panic!("{effect:?}")
  };
  job.dir = dir.to_path_buf();
  job.run().expect("imported")
}

fn answer(app: &mut App, imported: Imported) -> Vec<Effect> {
  app.update(Message::ListenLogImported(
    ImportFrom::Spotify,
    Ok(Box::new(imported)),
  ))
}

#[test]
fn the_application_takes_the_recent_rows_writes_them_and_fills_history_and_statistics() {
  let dir = TempDir::new("past-app");
  let mut app = app();
  let imported = run_for(&app, &dir);
  let effects = answer(&mut app, imported);
  assert_eq!(app.journal.log.listens().len(), 1);
  assert!(
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::WriteListenLog(_)))
  );
  assert_eq!(app.stats.tracks.len(), 2);
  assert_eq!(app.data.history.len(), 2);
}

#[test]
fn a_clear_during_an_import_leaves_the_log_empty() {
  let dir = TempDir::new("past-app-clear");
  let mut app = app();
  let imported = run_for(&app, &dir);
  let _ = app.clear_listen_log();
  assert!(answer(&mut app, imported).is_empty());
  assert!(app.journal.log.listens().is_empty());
  assert!(app.data.history.is_empty());
}

fn send(app: &mut App, message: ManageMessage) -> Vec<Effect> {
  app.update(Message::Manage(message))
}

/// The job among `effects`, run in `dir`, and its answer given back.
fn finish(app: &mut App, dir: &Path, effects: Vec<Effect>) -> Vec<Effect> {
  let (from, mut job) = effects
    .into_iter()
    .find_map(|effect| match effect {
      Effect::ImportListens(from, job) => Some((from, job)),
      _ => None,
    })
    .expect("a job");
  job.dir = dir.to_path_buf();
  let done = job.run().map(Box::new);
  app.update(Message::ListenLogImported(from, done))
}

fn chosen(app: &mut App, played: Vec<Played>) {
  send(app, ManageMessage::OpenImport(ImportKind::Spotify));
  send(app, ManageMessage::ImportMode(ImportMode::File));
  let read = FilesRead {
    names: vec!["history.json".to_string()],
    played,
    ..FilesRead::default()
  };
  send(app, ManageMessage::ImportFilesRead(Some(Box::new(read))));
}

#[test]
fn account_data_waits_for_the_device_question_and_imports_alone() {
  let dir = TempDir::new("past-screen");
  let mut app = app();
  chosen(&mut app, vec![account("Aube", NOW_MS - DAY, 200_000)]);
  let import = &app.ui.manage.import;
  assert!(import.history && import.unanswered());
  assert_eq!(import.days.0, "2026-12-28");
  let start = ManageMessage::ImportStart(ImportKind::Spotify);
  assert!(send(&mut app, start.clone()).is_empty(), "not answered");
  send(&mut app, ManageMessage::ImportMostly(Mostly::Phone));
  let effects = send(&mut app, start.clone());
  assert_eq!(app.ui.manage.import.progress, Progress::Running);
  assert!(send(&mut app, start).is_empty(), "one at a time");
  finish(&mut app, &dir, effects);
  assert_eq!(app.journal.log.listens()[0].device.kind, DeviceKind::Phone);
  assert_eq!(
    app.ui.manage.import.progress,
    Progress::Done("Imported 1 listen.".to_string())
  );
  assert!(app.data.favorites.is_empty() && app.data.playlists.is_empty());
}

#[test]
fn the_extended_history_asks_nothing() {
  let mut app = app();
  chosen(&mut app, spread());
  assert!(!app.ui.manage.import.unanswered());
  send(&mut app, ManageMessage::ImportHistory(false));
  // Nothing else in the files: the usual message.
  assert!(send(&mut app, ManageMessage::ImportStart(ImportKind::Spotify)).is_empty());
  assert!(matches!(app.ui.manage.import.progress, Progress::Failed(_)));
}

#[test]
fn a_refused_write_says_so() {
  let dir = TempDir::new("past-refused");
  fs::write(
    dir.join(ARCHIVE_NAME),
    br#"{"version":2,"songs":[],"listens":[]}"#,
  )
  .unwrap();
  let mut app = app();
  chosen(&mut app, spread());
  let effects = send(&mut app, ManageMessage::ImportStart(ImportKind::Spotify));
  assert!(finish(&mut app, &dir, effects).is_empty());
  assert!(matches!(app.ui.manage.import.progress, Progress::Failed(_)));
  assert!(app.journal.log.listens().is_empty());
}

/// `count` songs, the first one named.
fn takeout_history(app: &mut App, count: usize) {
  let songs = TakeoutSongs {
    tracks: vec![video("00000000000", "Aube")],
    listened: (0..count)
      .map(|n| heard(&format!("{n:011}"), &[NOW_MS - DAY - n as i64]))
      .collect(),
    complete: true,
  };
  send(app, ManageMessage::TakeoutPick);
  send(app, ManageMessage::TakeoutRead(Some(Ok(Box::new(songs)))));
}

fn asked(effects: &[Effect]) -> Option<(u64, usize)> {
  effects.iter().find_map(|effect| match effect {
    Effect::NameTakeout(token, ids) => Some((*token, ids.len())),
    _ => None,
  })
}

#[test]
fn a_takeout_history_is_confirmed_by_the_device_and_the_rest_is_named_in_batches() {
  let dir = TempDir::new("past-batches");
  let mut app = app();
  takeout_history(&mut app, 2_000 + 500 + 3);
  assert_eq!(app.ui.modal, Some(Modal::ListenDevice));
  assert!(
    app
      .ui
      .manage
      .youtube
      .takeout_body
      .contains("Up to 503 more")
  );
  assert!(app.data.history.is_empty() && app.journal.log.listens().is_empty());

  let effects = send(&mut app, ManageMessage::TakeoutListens(Mostly::Computer));
  assert_eq!(app.ui.modal, None);
  assert!(app.ui.manage.youtube.takeout_busy);
  assert_eq!(app.data.history.len(), 1);
  let effects = finish(&mut app, &dir, effects);
  assert!(!app.ui.manage.youtube.takeout_busy);
  assert_eq!(
    app.ui.manage.youtube.progress,
    Progress::Done("Imported 1 listen.".to_string())
  );
  // The first request is not made again for those it could not name.
  let (token, ids) = asked(&effects).expect("a batch");
  assert_eq!(ids, 500);

  let named = vec![video("00000002000", "Brume")];
  let effects = send(
    &mut app,
    ManageMessage::TakeoutNamed(token, Some((named, true))),
  );
  assert_eq!(app.stats.tracks.len(), 2);
  let effects = finish(&mut app, &dir, effects);
  assert!(effects.contains(&Effect::TakeoutPause(token)));
  assert_eq!(app.journal.log.listens().len(), 2);
  let effects = send(&mut app, ManageMessage::TakeoutNext(token));
  assert_eq!(asked(&effects), Some((token, 3)));
  let effects = send(
    &mut app,
    ManageMessage::TakeoutNamed(token, Some((Vec::new(), true))),
  );
  assert!(effects.is_empty(), "nothing left");
  assert!(app.ui.manage.youtube.takeout_rest.is_none());
}

#[test]
fn no_batch_is_asked_in_private_listening_offline_or_after_a_failure() {
  let dir = TempDir::new("past-quiet");
  for case in 0..4 {
    let mut app = app();
    takeout_history(&mut app, 2_100);
    let effects = send(&mut app, ManageMessage::TakeoutListens(Mostly::Both));
    match case {
      0 => app.settings.private_listening = true,
      1 => app.ui.home.offline = true,
      2 => {
        let _ = app.clear_listen_log();
      }
      _ => {}
    }
    let effects = finish(&mut app, &dir, effects);
    let batch = asked(&effects);
    assert_eq!(batch.is_some(), case == 3, "case {case}");
    if let Some((token, _)) = batch {
      // A batch of an import since replaced stops nothing of this one.
      app.update(Message::ListenLogImported(
        ImportFrom::TakeoutRest(token - 1),
        Err(ImportFailure::Unwritable),
      ));
      assert!(app.ui.manage.youtube.takeout_rest.is_some());
      let effects = send(&mut app, ManageMessage::TakeoutNamed(token, None));
      assert!(effects.is_empty() && app.ui.manage.youtube.takeout_rest.is_none());
    }
  }
}
