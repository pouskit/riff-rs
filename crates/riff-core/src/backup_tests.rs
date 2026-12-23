use super::*;
use crate::test_temp::TempDir;
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use jiff::ToSpan;
use jiff::civil::date;
use jiff::tz::TimeZone;
use std::fs;

fn at(day: i64, hour: i8) -> ZonedDateTime {
  date(2026, 1, 1)
    .checked_add(day.days())
    .unwrap()
    .at(hour, 0, 0, 0)
    .to_zoned_datetime(TimeZone::UTC)
    .unwrap()
}

fn library(likes: usize) -> Vec<u8> {
  let favorites = vec![r#"{"id":"a"}"#; likes].join(",");
  format!(r#"{{"version":2,"favorites":[{favorites}],"playlists":[{{"id":"p"}}]}}"#).into_bytes()
}

fn files(likes: usize) -> Files {
  vec![(USER_DATA, library(likes))]
}

fn make(dir: &Path, reason: Reason, likes: usize, now: &ZonedDateTime) -> Option<String> {
  create(dir, reason, files(likes), now).unwrap()
}

fn count(dir: &Path, forced: bool) -> usize {
  list(dir)
    .iter()
    .filter(|entry| (entry.reason != Some(Reason::Daily)) == forced)
    .count()
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
  let mut out = GzEncoder::new(Vec::new(), Compression::default());
  out.write_all(bytes).unwrap();
  out.finish().unwrap()
}

fn plant(dir: &Path, name: &str, bytes: &[u8]) {
  fs::create_dir_all(dir.join(DIR_NAME)).unwrap();
  fs::write(dir.join(DIR_NAME).join(name), bytes).unwrap();
}

const HOSTILE: &str = "2030-01-01_00-00-00-000_import.riffbackup";

fn forged(header: &str, body: &[u8]) -> Vec<u8> {
  let mut plain = format!("{header}\n").into_bytes();
  plain.extend_from_slice(body);
  gzip(&plain)
}

#[test]
fn a_copy_gives_back_the_exact_bytes_and_its_counts() {
  let dir = TempDir::new("backup");
  let content: Files = vec![
    (USER_DATA, library(3)),
    (STATS, b"{\"version\":1,\"tracks\":{}}".to_vec()),
  ];
  let name = create(&dir, Reason::Daily, content.clone(), &at(0, 20))
    .unwrap()
    .unwrap();
  assert_eq!(read(&dir, &name).unwrap(), content);
  let entry = &list(&dir)[0];
  assert_eq!((entry.likes, entry.playlists), (3, 1));
  assert_eq!(entry.reason, Some(Reason::Daily));
  assert_eq!(entry.at, date(2026, 1, 1).at(20, 0, 0, 0));
  assert!(entry.restorable);
}

#[test]
fn sixty_days_of_daily_use_leave_eleven_copies() {
  let dir = TempDir::new("backup");
  for day in 0..60 {
    make(&dir, Reason::Daily, day as usize, &at(day, 9));
  }
  let days: Vec<i8> = list(&dir).iter().map(|entry| entry.at.day()).collect();
  assert_eq!(days.len(), 11, "{:?}", list(&dir));
  // The last 7 days (1 March is day 59), then one per calendar week.
  assert_eq!(days[..7], [1, 28, 27, 26, 25, 24, 23]);
  assert_eq!(days[7..], [22, 15, 8, 1]);
}

#[test]
fn holes_between_days_keep_the_last_seven_used_days_and_four_weeks() {
  let dir = TempDir::new("backup");
  for step in 0..20 {
    make(&dir, Reason::Daily, step as usize, &at(step * 10, 9));
  }
  assert_eq!(list(&dir).len(), 11);
  assert_eq!(list(&dir)[0].likes, 19);
  assert_eq!(list(&dir)[10].likes, 9);
}

#[test]
fn a_clock_moved_back_then_forward_never_loses_the_new_copy_nor_everything() {
  let dir = TempDir::new("backup");
  for day in 0..30 {
    make(&dir, Reason::Daily, day as usize, &at(day, 9));
  }
  let before = list(&dir).len();
  let back = make(&dir, Reason::Daily, 100, &at(-900, 9)).unwrap();
  assert!(list(&dir).iter().any(|entry| entry.name == back));
  assert!(list(&dir).len() >= before);
  let ahead = make(&dir, Reason::Daily, 101, &at(3000, 9)).unwrap();
  assert!(list(&dir).iter().any(|entry| entry.name == ahead));
  assert!(list(&dir).len() >= before - 1);
}

#[test]
fn the_five_last_forced_copies_are_kept_apart_from_the_daily_ones() {
  let dir = TempDir::new("backup");
  for day in 0..10 {
    make(&dir, Reason::Daily, day as usize, &at(day, 9));
    make(&dir, Reason::Import, 100 + day as usize, &at(day, 10));
  }
  assert_eq!(count(&dir, true), 5);
  assert_eq!(count(&dir, false), 8);
  let forced: Vec<u64> = list(&dir)
    .iter()
    .filter(|entry| entry.reason == Some(Reason::Import))
    .map(|entry| entry.likes)
    .collect();
  assert_eq!(forced, [109, 108, 107, 106, 105]);
}

#[test]
fn two_copies_of_the_same_instant_do_not_overwrite_each_other() {
  let dir = TempDir::new("backup");
  make(&dir, Reason::Import, 1, &at(0, 9)).unwrap();
  make(&dir, Reason::Import, 2, &at(0, 9)).unwrap();
  assert_eq!(list(&dir).len(), 2);
}

#[test]
fn an_identical_copy_is_not_made_again() {
  let dir = TempDir::new("backup");
  assert!(make(&dir, Reason::Daily, 1, &at(0, 9)).is_some());
  assert!(make(&dir, Reason::Import, 1, &at(1, 9)).is_none());
  assert!(make(&dir, Reason::Daily, 2, &at(2, 9)).is_some());
  assert_eq!(list(&dir).len(), 2);
}

#[test]
fn one_daily_copy_a_day_even_after_a_relaunch() {
  let dir = TempDir::new("backup");
  let user = dir.join(USER_DATA);
  fs::write(&user, library(1)).unwrap();
  let session = Daily::default();
  assert!(session.run(&dir, &at(0, 9)).unwrap().is_some());
  fs::write(&user, library(2)).unwrap();
  assert!(session.run(&dir, &at(0, 10)).unwrap().is_none());
  assert!(Daily::default().run(&dir, &at(0, 11)).unwrap().is_none());
  assert!(session.run(&dir, &at(1, 9)).unwrap().is_some());
  assert_eq!(list(&dir).len(), 2);
}

#[test]
fn a_failed_daily_copy_is_tried_once_per_session() {
  let dir = TempDir::new("backup");
  fs::write(dir.join(USER_DATA), library(1)).unwrap();
  fs::write(dir.join(DIR_NAME), b"not a folder").unwrap();
  let session = Daily::default();
  assert!(session.run(&dir, &at(0, 9)).is_err());
  assert!(session.run(&dir, &at(0, 10)).unwrap().is_none());
}

#[test]
fn a_damaged_library_is_never_copied_and_good_copies_stay() {
  let dir = TempDir::new("backup");
  fs::write(dir.join(USER_DATA), library(1)).unwrap();
  daily_if_missing(&dir, &at(0, 9)).unwrap().unwrap();
  for (day, bad) in [&b""[..], b"[1,2]", b"{\"favorites\":[", b"\0\0\0"]
    .into_iter()
    .enumerate()
  {
    fs::write(dir.join(USER_DATA), bad).unwrap();
    assert_eq!(
      daily_if_missing(&dir, &at(day as i64 + 1, 9)).unwrap(),
      None
    );
  }
  fs::remove_file(dir.join(USER_DATA)).unwrap();
  assert_eq!(daily_if_missing(&dir, &at(9, 9)).unwrap(), None);
  assert_eq!(list(&dir).len(), 1);
  assert_eq!(list(&dir)[0].likes, 1);
}

#[test]
fn no_proxy_password_reaches_a_copy() {
  let dir = TempDir::new("backup");
  let settings = br#"{"version":2,"proxyList":["socks5://me:hunter2@host:1"],"proxyEnabled":true,
    "proxyActive":"socks5://me:hunter2@host:1","jamRelay":"socks5://me:hunter2@relay",
    "jamRendezvous":"socks5://me:hunter2@rendezvous","nickname":"N",
    "legacy":{"riff_proxy_list":"hunter2","riff_proxy_active_id":"hunter2"}}"#;
  fs::write(dir.join(USER_DATA), library(1)).unwrap();
  fs::write(dir.join(SETTINGS), settings).unwrap();
  let name = daily_if_missing(&dir, &at(0, 9)).unwrap().unwrap();
  let mut plain = Vec::new();
  GzDecoder::new(fs::File::open(dir.join(DIR_NAME).join(&name)).unwrap())
    .read_to_end(&mut plain)
    .unwrap();
  let plain = String::from_utf8(plain).unwrap();
  assert!(!plain.contains("hunter2"), "{plain}");
  assert!(plain.contains("\"nickname\""));
}

#[test]
fn unreadable_settings_are_left_out_rather_than_copied_blindly() {
  let dir = TempDir::new("backup");
  let content: Files = vec![(USER_DATA, library(1)), (SETTINGS, b"hunter2 {".to_vec())];
  let name = create(&dir, Reason::Daily, content, &at(0, 9))
    .unwrap()
    .unwrap();
  assert_eq!(read(&dir, &name).unwrap(), files(1));
}

#[test]
fn a_foreign_file_is_never_listed_nor_removed() {
  let dir = TempDir::new("backup");
  let foreign = [
    "notes.txt",
    "2026-01-01_09-00-00-000_daily.riffbackup.1.0.tmp",
    "2026-13-01_09-00-00-000_daily.riffbackup",
    "copy of 2026-01-01_09-00-00-000_daily.riffbackup",
  ];
  for name in foreign {
    plant(&dir, name, b"mine");
  }
  plant(&dir, HOSTILE, b"not gzip");
  for day in 0..60 {
    make(&dir, Reason::Daily, day as usize, &at(day, 9));
  }
  for name in foreign.into_iter().chain([HOSTILE]) {
    assert!(dir.join(DIR_NAME).join(name).exists(), "{name} removed");
  }
  assert!(list(&dir).iter().all(|entry| entry.name != HOSTILE));
}

#[test]
fn hostile_copies_are_ignored_without_panic() {
  let dir = TempDir::new("backup");
  let body = library(1);
  let good = |name: &str, size: u64| {
    format!(
      r#"{{"format":1,"date":0,"likes":1,"playlists":1,"files":[{{"name":"{name}","size":{size}}}]}}"#
    )
  };
  let size = body.len() as u64;
  let mut truncated = forged(&good(USER_DATA, size), &body);
  truncated.truncate(truncated.len() - 5);
  let huge_header = forged(
    &format!(r#"{{"format":1,"x":"{}"}}"#, "a".repeat(100_000)),
    b"",
  );
  // Claims a small size, unpacks to far more.
  let bomb = forged(&good(USER_DATA, size), &vec![b' '; 4 << 20]);
  let declared_bomb = forged(&good(USER_DATA, u64::MAX), &body);
  let cases = [
    ("path", forged(&good("../x", size), &body)),
    ("unknown name", forged(&good("config.json", size), &body)),
    ("truncated", truncated),
    ("huge header", huge_header),
    ("bomb", bomb),
    ("declared bomb", declared_bomb),
    ("no newline", gzip(b"{")),
    ("empty", Vec::new()),
    ("not a header", forged("[1]", &body)),
    (
      "longer than declared",
      forged(&good(USER_DATA, size - 1), &body),
    ),
  ];
  for (case, bytes) in cases {
    plant(&dir, HOSTILE, &bytes);
    assert_eq!(read(&dir, HOSTILE), Err(ReadError::Damaged), "{case}");
    assert!(list(&dir).is_empty(), "{case} listed");
  }
  assert!(!dir.join("x").exists());
  plant(&dir, HOSTILE, &forged(&good(USER_DATA, size), &body));
  assert_eq!(read(&dir, HOSTILE).unwrap(), vec![(USER_DATA, body)]);
  for name in ["../user-data.json", "/etc/passwd", "a.riffbackup"] {
    assert_eq!(read(&dir, name), Err(ReadError::Damaged), "{name}");
  }
}

#[test]
fn a_copy_of_a_newer_format_is_listed_but_not_readable_nor_removed() {
  let dir = TempDir::new("backup");
  let name = "2020-01-01_00-00-00-000_weekly.riffbackup";
  plant(
    &dir,
    name,
    &forged(r#"{"format":9,"date":0,"likes":7,"playlists":2}"#, b"?"),
  );
  let entry = list(&dir)[0].clone();
  assert!(!entry.restorable);
  assert_eq!((entry.likes, entry.playlists, entry.reason), (7, 2, None));
  assert_eq!(read(&dir, name), Err(ReadError::Newer));
  for day in 0..60 {
    make(&dir, Reason::Daily, day as usize, &at(day, 9));
    make(&dir, Reason::Import, 100 + day as usize, &at(day, 10));
  }
  assert!(dir.join(DIR_NAME).join(name).exists());
}

#[test]
fn retention_depends_on_the_copies_only() {
  let day = |d: i8| date(2026, 1, d).at(9, 0, 0, 0);
  assert!(expired(&[]).is_empty());
  assert!(expired(&[(day(1), false), (day(2), true)]).is_empty());
  // A second daily copy of one day goes.
  assert_eq!(
    expired(&[(day(1), false), (date(2026, 1, 1).at(10, 0, 0, 0), false)]),
    [0]
  );
}
