use super::*;
use crate::app::{App, Effect, Message};
use crate::i18n::I18n;
use crate::listen_stats::ListenStats;
use crate::screens::Screen;
use crate::settings::NativeSettings;
use crate::test_temp::TempDir;
use crate::ui::{ListId, PlayerMessage, UiMessage};
use crate::user_data::UserData;
use crate::window::PersistedWindowState;
use jiff::tz::{TimeZone, offset};
use riff_audio::Event as AudioEvent;
use serde_json::{Value, json};
use std::fs;
use std::time::Duration;

fn track(id: &str) -> Track {
  Track {
    id: Some(id.to_string()),
    title: Some(format!("Title {id}")),
    artist: Some(format!("Artist {id}")),
    platform: Some("ytmusic".to_string()),
    duration: Some(200.0),
    ..Track::default()
  }
}

fn key(year: i16, month: i8) -> MonthKey {
  MonthKey::new(year, month).expect("valid month")
}

fn local_ms(year: i16, month: i8, day: i8, hour: i8, zone: &TimeZone) -> i64 {
  zone
    .to_timestamp(jiff::civil::date(year, month, day).at(hour, 0, 0, 0))
    .expect("existing time")
    .as_millisecond()
}

#[test]
fn the_month_is_the_local_one_east_and_west_of_utc() {
  for hours in [-11, -5, 0, 2, 13] {
    let zone = TimeZone::fixed(offset(hours));
    let midnight = local_ms(2027, 1, 1, 0, &zone);
    assert_eq!(MonthKey::at(midnight - 1, &zone), Some(key(2026, 12)));
    assert_eq!(MonthKey::at(midnight, &zone), Some(key(2027, 1)));
  }
  let utc = local_ms(2026, 12, 31, 23, &TimeZone::UTC);
  assert_eq!(
    MonthKey::at(utc, &TimeZone::fixed(offset(2))),
    Some(key(2027, 1))
  );
  assert_eq!(
    MonthKey::at(utc, &TimeZone::fixed(offset(-5))),
    Some(key(2026, 12))
  );
}

#[test]
fn a_crazy_year_counts_nothing() {
  for year in [1970, 1999, 2101, 9000] {
    assert_eq!(
      MonthKey::at(local_ms(year, 6, 1, 0, &TimeZone::UTC), &TimeZone::UTC),
      None
    );
  }
  assert_eq!(MonthKey::at(i64::MAX, &TimeZone::UTC), None);
  assert_eq!(MonthKey::at(i64::MIN, &TimeZone::UTC), None);
}

#[test]
fn a_clock_moved_back_or_forward_erases_no_month() {
  let mut months = ListenMonths::default();
  for at in [key(2026, 12), key(2099, 1), key(2001, 3), key(2026, 12)] {
    months.record_play(&track("a"), "ytmusic", 30.0, at);
  }
  assert_eq!(
    months.months.keys().copied().collect::<Vec<_>>(),
    [key(2001, 3), key(2026, 12), key(2099, 1)]
  );
  assert_eq!(months.months[&key(2026, 12)].tally.plays, 2);
}

#[test]
fn seconds_heard_after_midnight_go_to_the_new_month() {
  let mut months = ListenMonths::default();
  months.record_play(&track("a"), "ytmusic", 30.0, key(2026, 12));
  months.add_seconds(&track("a"), "ytmusic", 1.0, key(2027, 1));
  let december = &months.months[&key(2026, 12)];
  assert_eq!((december.tally.plays, december.tally.seconds), (1, 30.0));
  let january = &months.months[&key(2027, 1)];
  assert_eq!((january.tally.plays, january.tally.seconds), (0, 1.0));
  assert_eq!(january.tracks["ytmusic:a"].tally.plays, 0);
}

fn crowded(at: MonthKey, count: usize) -> ListenMonths {
  let mut months = ListenMonths::default();
  for index in 0..count {
    let song = track(&format!("{index:05}"));
    for _ in 0..=usize::from(index % 100 == 0) {
      months.record_play(&song, "ytmusic", 30.0, at);
    }
  }
  months
}

#[test]
fn a_past_month_is_cut_and_cutting_it_again_changes_nothing() {
  let mut months = crowded(key(2026, 11), 500);
  assert_eq!(months.months[&key(2026, 11)].tracks.len(), 500);
  months.record_play(&track("new"), "ytmusic", 30.0, key(2026, 12));
  let past = months.months[&key(2026, 11)].clone();
  assert_eq!(past.tracks.len(), PAST_TRACKS);
  assert_eq!(past.artists.len(), PAST_ARTISTS);
  assert_eq!((past.tally.plays, past.tally.seconds), (505, 505.0 * 30.0));
  // The five tracks heard twice stay, then the smallest keys.
  for kept in ["00400", "00000", "00001"] {
    assert!(
      past.tracks.contains_key(&format!("ytmusic:{kept}")),
      "{kept}"
    );
  }
  assert!(!past.tracks.contains_key("ytmusic:00499"));
  months.record_play(&track("new"), "ytmusic", 30.0, key(2027, 1));
  assert_eq!(months.months[&key(2026, 11)], past);
}

#[test]
fn the_current_month_is_bounded() {
  let months = crowded(key(2026, 12), MAX_TRACKS + 100);
  let month = &months.months[&key(2026, 12)];
  assert_eq!(month.tracks.len(), MAX_TRACKS);
  assert_eq!(month.artists.len(), MAX_ARTISTS);
  assert_eq!(month.tally.plays as usize, MAX_TRACKS + 100 + 21);
}

#[test]
fn each_credited_artist_is_counted_and_unknown_is_not() {
  let mut months = ListenMonths::default();
  let duet = Track {
    artist: Some("Alpha, Beta".to_string()),
    ..track("a")
  };
  let nobody = Track {
    artist: None,
    ..track("b")
  };
  months.record_play(&duet, "ytmusic", 30.0, key(2026, 12));
  months.record_play(&nobody, "ytmusic", 30.0, key(2026, 12));
  let names: Vec<&str> = months.months[&key(2026, 12)]
    .artists
    .values()
    .map(|artist| artist.name.as_str())
    .collect();
  assert_eq!(names, ["Alpha", "Beta"]);
}

#[test]
fn the_file_is_read_back_with_the_tracks_without_a_video_id() {
  let dir = TempDir::new("months-roundtrip");
  let path = dir.join(FILE_NAME);
  let mut months = ListenMonths::default();
  let local = Track {
    id: None,
    url: Some("file:///music/a.mp3".to_string()),
    platform: Some("local".to_string()),
    ..track("x")
  };
  let cloud = Track {
    platform: Some("soundcloud".to_string()),
    ..track("42")
  };
  for song in [&track("dQw4w9WgXcQ"), &local, &cloud] {
    months.record_play(song, "ytmusic", 30.0, key(2026, 12));
  }
  fs::write(&path, months.to_json()).unwrap();
  assert_eq!(ListenMonths::load(&path, 0), months);
}

#[test]
fn a_file_of_a_newer_version_is_left_alone() {
  let dir = TempDir::new("months-newer");
  let path = dir.join(FILE_NAME);
  let newer = r#"{"version":2,"months":{}}"#;
  fs::write(&path, newer).unwrap();
  let mut months = ListenMonths::load(&path, 0);
  assert!(months.is_empty());
  months.record_play(&track("a"), "ytmusic", 30.0, key(2026, 12));
  let store = Store::for_path(&path);
  store.write(store.generation(), &months.to_json()).unwrap();
  store.write_final(&months.to_json()).unwrap();
  assert_eq!(fs::read_to_string(&path).unwrap(), newer);
}

#[test]
fn a_damaged_file_is_set_aside() {
  let dir = TempDir::new("months-damaged");
  let path = dir.join(FILE_NAME);
  fs::write(&path, "{ not json").unwrap();
  assert!(ListenMonths::load(&path, 1).is_empty());
  assert!(!path.exists(), "moved aside, not overwritten");
}

#[test]
fn a_hostile_file_is_validated_and_bounded() {
  let dir = TempDir::new("months-hostile");
  let path = dir.join(FILE_NAME);
  let long = "é".repeat(100_000);
  let mut months = serde_json::Map::new();
  for name in [
    "9999-99", "2026-13", "2026-00", "1999-01", "26-1", "abcd-ef",
  ] {
    months.insert(name.to_string(), json!({ "s": 10, "n": 1 }));
  }
  months.insert("2001-01".to_string(), json!([]));
  months.insert(
    "2001-02".to_string(),
    json!({ "s": -5, "n": 1e300, "t": [{ "t": "array" }], "a": "x" }),
  );
  let mut tracks = serde_json::Map::new();
  for (name, entry) in [
    ("", json!({ "n": 1 })),
    ("null", Value::Null),
    ("number", json!(3)),
    ("array", json!([1])),
    (
      long.as_str(),
      json!({ "i": long, "t": long, "a": long, "n": -1, "s": u64::MAX }),
    ),
    ("ok", json!({ "n": 2.9, "t": long, "a": long })),
  ] {
    tracks.insert(name.to_string(), entry);
  }
  tracks.insert(format!("local:{long}"), json!({ "n": 1 }));
  let mut artists = serde_json::Map::new();
  artists.insert(String::new(), json!({ "n": 1 }));
  artists.insert("array".to_string(), json!([]));
  artists.insert(long.clone(), json!({ "n": u64::MAX, "s": -1 }));
  months.insert(
    "2001-03".to_string(),
    json!({ "s": "10", "n": [], "t": tracks, "a": artists }),
  );
  fs::write(&path, json!({ "version": 1, "months": months }).to_string()).unwrap();
  let read = ListenMonths::load(&path, 0);
  assert_eq!(
    read.months.keys().copied().collect::<Vec<_>>(),
    [key(2001, 2), key(2001, 3)]
  );
  let second = &read.months[&key(2001, 2)];
  assert_eq!(
    (second.tally.plays, second.tally.seconds),
    (MAX_NUMBER, 0.0)
  );
  let third = &read.months[&key(2001, 3)];
  assert_eq!(third.tally, Tally::default());
  assert_eq!(
    third.tracks.len(),
    1,
    "no name, no object or too long a name"
  );
  let kept = &third.tracks["ytmusic:ok"];
  assert_eq!(
    (
      kept.id.as_str(),
      kept.title.chars().count(),
      kept.tally.plays
    ),
    ("ok", 300, 2)
  );
  let artist = third.artists.values().next().expect("one artist");
  assert_eq!(artist.name.chars().count(), 300);
  assert_eq!(
    (artist.tally.plays, artist.tally.seconds),
    (MAX_NUMBER, 0.0)
  );
  let _ = read.summary(Period::ThisYear, Some(key(2001, 3)));
  for body in [
    r#"{"version":1,"months":[1,2]}"#,
    r#"{"version":"9","months":null}"#,
    r#"{}"#,
  ] {
    fs::write(&path, body).unwrap();
    assert!(ListenMonths::load(&path, 0).is_empty(), "{body}");
  }
}

#[test]
fn a_file_holds_240_months_at_most() {
  let dir = TempDir::new("months-many");
  let path = dir.join(FILE_NAME);
  let months: serde_json::Map<String, Value> = (0..300)
    .map(|index| {
      (
        format!("{}-{:02}", 2000 + index / 12, index % 12 + 1),
        json!({ "n": 1 }),
      )
    })
    .collect();
  fs::write(&path, json!({ "version": 1, "months": months }).to_string()).unwrap();
  let mut read = ListenMonths::load(&path, 0);
  assert_eq!(read.months.len(), MAX_MONTHS);
  assert!(read.months.contains_key(&key(2024, 12)), "the newest stay");
  read.record_play(&track("a"), "ytmusic", 30.0, key(2050, 1));
  assert_eq!(read.months.len(), MAX_MONTHS, "full: nothing erased");
  assert!(!read.months.contains_key(&key(2050, 1)));
}

#[test]
fn a_year_of_listening_stays_under_300_kb() {
  // 40 listens a day among 1500 titles of 300 artists, titles of 22 characters, artists of 13.
  let mut months = ListenMonths::default();
  let mut seed = 0x2545_f491_4f6c_dd1d_u64;
  for month in 1..=12_i8 {
    for _ in 0..30 * 40 {
      seed ^= seed << 13;
      seed ^= seed >> 7;
      seed ^= seed << 17;
      let pick = seed % 1500;
      let song = Track {
        id: Some(format!("vid{pick:08}")),
        title: Some(format!("A song title no. {pick:05}")),
        artist: Some(format!("The band {:04}", pick % 300)),
        ..track("x")
      };
      months.record_play(&song, "ytmusic", 200.0, key(2027, month));
    }
  }
  let size = months.to_json().len();
  assert!(size < 300_000, "{size} bytes");
}

#[test]
fn the_periods_add_up_their_months() {
  let mut months = ListenMonths::default();
  let (a, b) = (track("a"), track("b"));
  months.record_play(&a, "ytmusic", 100.0, key(2025, 12));
  months.record_play(&a, "ytmusic", 100.0, key(2026, 1));
  months.record_play(&b, "ytmusic", 100.0, key(2026, 12));
  months.record_play(&b, "ytmusic", 100.0, key(2026, 12));
  months.record_play(&a, "ytmusic", 100.0, key(2026, 12));
  let ids = |summary: &Summary| -> Vec<(String, u64)> {
    summary
      .tracks
      .iter()
      .map(|top| (top.track.id.clone().unwrap_or_default(), top.plays))
      .collect()
  };
  let this = months.summary(Period::ThisMonth, Some(key(2026, 12)));
  assert_eq!((this.plays, this.seconds), (3, 300.0));
  assert_eq!(ids(&this), [("b".to_string(), 2), ("a".to_string(), 1)]);
  let last = months.summary(Period::LastMonth, Some(key(2026, 1)));
  assert_eq!(ids(&last), [("a".to_string(), 1)], "December 2025");
  let year = months.summary(Period::ThisYear, Some(key(2026, 12)));
  assert_eq!((year.plays, year.seconds), (4, 400.0));
  assert_eq!(ids(&year), [("a".to_string(), 2), ("b".to_string(), 2)]);
  assert_eq!(
    year.artists,
    [("Artist a".to_string(), 2), ("Artist b".to_string(), 2)]
  );
  assert_eq!(months.summary(Period::ThisMonth, None), Summary::default());
}

#[test]
fn all_time_comes_from_the_totals() {
  let mut stats = ListenStats::default();
  for _ in 0..3 {
    stats.record_play(&track("a"), "ytmusic", 1);
  }
  stats.record_play(&track("b"), "ytmusic", 2);
  stats.record_skip(&track("skipped"), "ytmusic", 3);
  let summary = all_time(&stats);
  assert_eq!((summary.plays, summary.seconds), (4, 800.0));
  assert_eq!(summary.tracks.len(), 2);
  assert_eq!(summary.tracks[0].plays, 3);
  assert_eq!(summary.artists[0], ("Artist a".to_string(), 3));
}

fn app() -> App {
  let data = UserData {
    favorites: vec![track("a"), track("b")],
    history: vec![track("h")],
    autoplay: false,
    ..UserData::default()
  };
  App::new(
    PersistedWindowState::default(),
    NativeSettings::default(),
    I18n::default(),
  )
  .with_data(data)
}

fn ui(app: &mut App, message: UiMessage) -> Vec<Effect> {
  app.update(Message::Ui(message))
}

fn loaded(app: &mut App) {
  app.update(Message::Audio(AudioEvent::Loaded {
    duration: Some(Duration::from_secs(200)),
    sample_rate: 48_000,
  }));
}

fn start(app: &mut App) {
  ui(app, UiMessage::RowActivated(ListId::Favorites, 0));
  loaded(app);
}

fn hear(app: &mut App, seconds: std::ops::RangeInclusive<u64>) -> Vec<Effect> {
  seconds
    .flat_map(|second| {
      app.update(Message::Audio(AudioEvent::Position(Duration::from_secs(
        second,
      ))))
    })
    .collect()
}

fn month_writes(effects: &[Effect]) -> usize {
  effects
    .iter()
    .filter(|effect| matches!(effect, Effect::WriteListenMonths(..)))
    .count()
}

/// The month the app writes to (the system one).
fn current(app: &App) -> &Month {
  let now = MonthKey::now().expect("clock between 2000 and 2100");
  &app.months.months[&now]
}

#[test]
fn a_listen_writes_once_and_counts_each_second_once() {
  let mut app = app();
  start(&mut app);
  let effects = hear(&mut app, 0..=40);
  assert_eq!(month_writes(&effects), 1);
  assert_eq!(
    (current(&app).tally.plays, current(&app).tally.seconds),
    (1, 40.0)
  );
  // A jump in the track is not heard time.
  let effects = hear(&mut app, 150..=160);
  assert_eq!(month_writes(&effects), 0);
  assert_eq!(current(&app).tally.seconds, 50.0);
  assert_eq!(current(&app).tracks["ytmusic:a"].tally.seconds, 50.0);
}

#[test]
fn a_listen_left_before_it_counts_leaves_nothing() {
  let mut app = app();
  start(&mut app);
  let effects = hear(&mut app, 0..=10);
  app.update(Message::Player(PlayerMessage::Next));
  assert_eq!(month_writes(&effects), 0);
  assert!(app.months.is_empty());
}

#[test]
fn a_repeated_track_is_two_listens() {
  let mut app = app();
  start(&mut app);
  app.player.repeat = true;
  hear(&mut app, 0..=40);
  app.update(Message::Audio(AudioEvent::Ended));
  loaded(&mut app);
  hear(&mut app, 0..=40);
  assert_eq!(current(&app).tracks["ytmusic:a"].tally.plays, 2);
}

#[test]
fn clear_history_empties_the_months_and_closing_saves_them() {
  let mut app = app();
  start(&mut app);
  hear(&mut app, 0..=40);
  let close = app.update(Message::CloseStateKnown {
    is_maximized: false,
    is_full_screen: false,
  });
  assert!(
    close
      .iter()
      .any(|effect| matches!(effect, Effect::CloseListenMonths(_)))
  );
  let effects = ui(&mut app, UiMessage::ClearHistory);
  assert!(app.months.is_empty() && app.stats.is_empty());
  assert_eq!(month_writes(&effects), 1);
  // The listen being heard was counted then erased: nothing of it comes back.
  hear(&mut app, 41..=60);
  assert!(app.months.is_empty());
  let close = app.update(Message::CloseStateKnown {
    is_maximized: false,
    is_full_screen: false,
  });
  assert!(
    close
      .iter()
      .any(|effect| matches!(effect, Effect::CloseListenMonths(_))),
    "the emptied file is written even if the quit comes first"
  );
}

#[test]
fn clear_on_the_page_keeps_the_history() {
  let mut app = app();
  start(&mut app);
  hear(&mut app, 0..=40);
  app.update(Message::Navigate(Screen::Listening));
  assert_eq!(app.ui.listening.plays, 1);
  let history = app.data.history.len();
  let effects = ui(&mut app, UiMessage::ClearListening);
  assert!(app.months.is_empty() && app.stats.is_empty());
  assert_eq!(app.data.history.len(), history);
  assert_eq!(month_writes(&effects), 1);
  assert!(
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::WriteListenStats(..)))
  );
  assert_eq!(app.ui.listening.plays, 0);
  assert!(app.ui.listening.tracks.is_empty());
}

#[test]
fn the_page_shows_ten_tracks_and_queues_them() {
  let mut app = app();
  let now = MonthKey::now().expect("clock between 2000 and 2100");
  for index in 0..12 {
    for _ in index..12 {
      app
        .months
        .record_play(&track(&format!("m{index}")), "ytmusic", 60.0, now);
    }
  }
  app.update(Message::Navigate(Screen::History));
  app.update(Message::Navigate(Screen::Listening));
  assert_eq!(app.settings.screen, Screen::History, "never remembered");
  assert_eq!(app.ui.listening.period, Period::ThisMonth);
  assert_eq!(app.ui.listening.plays, 78);
  assert_eq!(app.ui.listening.minutes, 78);
  assert_eq!(app.list_len(ListId::Listening), 10);
  assert_eq!(app.ui.listening.track_plays[0], 12);
  assert_eq!(app.ui.listening.artists.len(), 10);

  ui(&mut app, UiMessage::ListeningPeriod(Period::LastMonth));
  assert_eq!(app.ui.listening.plays, 0);
  assert_eq!(app.list_len(ListId::Listening), 0);
  ui(&mut app, UiMessage::ListeningPeriod(Period::ThisMonth));

  ui(&mut app, UiMessage::RowActivated(ListId::Listening, 2));
  assert_eq!(app.player.queue.len(), 10);
  assert_eq!(app.player.index, Some(2));
  assert!(!app.player.radio);
  loaded(&mut app);
  hear(&mut app, 0..=40);
  assert_eq!(app.ui.listening.plays, 79, "a counted listen shows at once");

  app.update(Message::Back);
  assert_eq!(app.screen, Screen::History);
}

#[test]
fn a_row_of_the_page_takes_the_saved_copy_of_the_track() {
  let mut app = app();
  let now = MonthKey::now().expect("clock between 2000 and 2100");
  let bare = Track {
    duration: None,
    ..track("b")
  };
  app.months.record_play(&bare, "ytmusic", 60.0, now);
  app.update(Message::Navigate(Screen::Listening));
  assert_eq!(
    app
      .list_track(ListId::Listening, 0)
      .and_then(|track| track.duration),
    Some(200.0)
  );
}

#[test]
fn a_period_is_dated_for_what_is_read_later() {
  let english = I18n::default();
  let french = I18n::load("fr", Path::new("absent"));
  let january = MonthKey::new(2027, 1).unwrap();
  let dates = |period: Period, i18n: &I18n| period.dates(january, i18n);
  assert_eq!(
    dates(Period::ThisMonth, &english).as_deref(),
    Some("January 2027")
  );
  assert_eq!(
    dates(Period::LastMonth, &french).as_deref(),
    Some("décembre 2026")
  );
  assert_eq!(dates(Period::ThisYear, &french).as_deref(), Some("2027"));
  assert_eq!(dates(Period::AllTime, &french), None);
}
