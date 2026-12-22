use super::*;
use crate::test_temp::TempDir;
use serde_json::json;
use std::fs;

const NOW: i64 = 1_800_000_000_000;

fn track(id: &str) -> Track {
  Track {
    id: Some(id.to_string()),
    title: Some(format!("Title {id}")),
    artist: Some("Artist".to_string()),
    platform: Some("youtube".to_string()),
    duration: Some(200.0),
    ..Track::default()
  }
}

fn play(listen: &mut Listen, from: u32, to: u32, duration: f64) -> u32 {
  (from..=to)
    .map(|second| u32::from(listen.tick(f64::from(second), duration)))
    .sum()
}

#[test]
fn a_listen_qualifies_once_after_thirty_seconds_heard() {
  let mut listen = Listen::new(1);
  assert_eq!(play(&mut listen, 0, 29, 200.0), 0);
  assert_eq!(play(&mut listen, 30, 30, 200.0), 1);
  assert_eq!(play(&mut listen, 31, 200, 200.0), 0);
}

#[test]
fn a_short_track_qualifies_at_half_its_length() {
  let mut listen = Listen::new(1);
  assert_eq!(play(&mut listen, 0, 9, 20.0), 0);
  assert_eq!(play(&mut listen, 10, 10, 20.0), 1);
}

#[test]
fn an_unknown_duration_needs_thirty_seconds() {
  let mut listen = Listen::new(1);
  assert_eq!(play(&mut listen, 0, 29, 0.0), 0);
  assert_eq!(play(&mut listen, 30, 30, 0.0), 1);
}

#[test]
fn a_seek_is_not_heard_time() {
  let mut listen = Listen::new(1);
  assert_eq!(play(&mut listen, 0, 10, 200.0), 0);
  assert_eq!(play(&mut listen, 150, 169, 200.0), 0);
  assert_eq!(play(&mut listen, 170, 170, 200.0), 1);
}

#[test]
fn the_file_is_bounded_and_the_oldest_leaves_first() {
  let mut stats = ListenStats::default();
  for index in 0..=MAX_TRACKS {
    let now = NOW + index as i64;
    stats.record_play(&track(&format!("{index:011}")), "ytmusic", now);
  }
  assert_eq!(stats.tracks.len(), MAX_TRACKS);
  assert!(!stats.tracks.contains_key("ytmusic:00000000000"));
  // A skip on a full file is dated: it is not the first to leave.
  stats.record_skip(&track("zzzzzzzzzzz"), "ytmusic", NOW * 2);
  assert!(stats.tracks.contains_key("ytmusic:zzzzzzzzzzz"));
  assert!(stats.to_json().len() < 1024 * 1024);
}

#[test]
fn a_missing_file_is_seeded_from_the_history() {
  let dir = TempDir::new("listen-missing");
  let path = dir.join(FILE_NAME);
  let history = [Track {
    played_at: Some(NOW),
    ..track("aaaaaaaaaaa")
  }];
  let stats = ListenStats::load(&path, &history, "ytmusic", NOW);
  let stat = &stats.tracks["ytmusic:aaaaaaaaaaa"];
  assert_eq!((stat.last, stat.plays), (NOW, 0));
  assert!(!path.exists(), "loading writes nothing");
}

#[test]
fn a_saved_file_reads_back() {
  let dir = TempDir::new("listen-roundtrip");
  let path = dir.join(FILE_NAME);
  let mut stats = ListenStats::default();
  stats.record_play(&track("aaaaaaaaaaa"), "ytmusic", NOW);
  stats.record_skip(&track("aaaaaaaaaaa"), "ytmusic", NOW + 1);
  fs::write(&path, stats.to_json()).unwrap();
  assert_eq!(ListenStats::load(&path, &[], "ytmusic", NOW), stats);
}

#[test]
fn a_damaged_file_is_set_aside() {
  let dir = TempDir::new("listen-damaged");
  let path = dir.join(FILE_NAME);
  fs::write(&path, b"{ not json").unwrap();
  let stats = ListenStats::load(&path, &[track("aaaaaaaaaaa")], "ytmusic", NOW);
  assert_eq!(stats.tracks.len(), 1);
  assert!(!path.exists());
  assert!(dir.join(format!("{FILE_NAME}.corrupt-{NOW}")).exists());
}

#[test]
fn hostile_entries_are_dropped_or_bounded() {
  let dir = TempDir::new("listen-hostile");
  let path = dir.join(FILE_NAME);
  let huge = "x".repeat(3 * 1024 * 1024);
  let file = json!({ "version": 1, "tracks": {
    "a": 3,
    "": {},
    huge.clone(): {},
    "b": { "title": huge, "plays": -5, "skips": 1e300, "last": u64::MAX, "duration": "NaN" }
  } });
  fs::write(&path, file.to_string()).unwrap();
  let mut stats = ListenStats::load(&path, &[], "ytmusic", NOW);
  assert_eq!(stats.tracks.len(), 1);
  let stat = &stats.tracks["b"];
  assert_eq!(stat.title.len(), MAX_TEXT);
  assert_eq!((stat.plays, stat.duration, stat.last), (0, 0, i64::MAX));
  assert_eq!(stat.skips, u64::MAX);
  let mut full = stat.track();
  full.id = Some("b".to_string());
  stats.tracks.get_mut("b").unwrap().plays = u64::MAX;
  stats.record_play(&full, "ytmusic", NOW);
  stats.record_skip(&full, "ytmusic", NOW);
}

#[test]
fn a_newer_version_is_never_overwritten() {
  let dir = TempDir::new("listen-future");
  let path = dir.join(FILE_NAME);
  let newer = br#"{"version":2,"tracks":{"a":{}}}"#;
  fs::write(&path, newer).unwrap();
  let stats = ListenStats::load(&path, &[], "ytmusic", NOW);
  assert!(stats.is_empty());
  let store = Store::for_path(&path);
  store.write(store.generation(), &stats.to_json()).unwrap();
  assert_eq!(fs::read(&path).unwrap(), newer);
}

#[cfg(windows)]
#[test]
fn an_unreadable_file_is_never_written() {
  use std::os::windows::fs::OpenOptionsExt;
  let dir = TempDir::new("listen-unreadable");
  let path = dir.join(FILE_NAME);
  fs::write(&path, b"{}").unwrap();
  let lock = fs::OpenOptions::new()
    .read(true)
    .share_mode(0)
    .open(&path)
    .unwrap();
  let stats = ListenStats::load(&path, &[track("aaaaaaaaaaa")], "ytmusic", NOW);
  drop(lock);
  assert_eq!(stats.tracks.len(), 1);
  let store = Store::for_path(&path);
  store.write(store.generation(), &stats.to_json()).unwrap();
  assert_eq!(fs::read(&path).unwrap(), b"{}");
}

#[test]
fn an_absurd_duration_in_the_file_is_no_duration() {
  let of = |duration: Value| {
    Stat::from_value(&json!({ "title": "T", "id": "x", "duration": duration }))
      .unwrap()
      .track()
      .duration
  };
  assert_eq!(of(json!(1e300)), None);
  assert_eq!(of(json!(u64::MAX)), None);
  assert_eq!(of(json!(200)), Some(200.0));
}
