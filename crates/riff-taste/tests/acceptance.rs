//! What a listener must see, on the made-up listener of the measures: 479 songs, 100 of them well heard, 60 draws.

mod support;

use riff_taste::{DeviceId, End, Engine, Listen, Moment, Signal, Usage, Weights};
use serde::Deserialize;
use serde::de::IntoDeserializer;
use serde::de::value::Error;
use serde_json::{from_str, json, to_value};
use std::collections::BTreeMap;
use support::{DAY, World, at, home, id, listen, song};

const SEEDS: u64 = 60;

struct Rng(u64);

impl Rng {
  fn new(seed: u64) -> Self {
    let mut rng = Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    for _ in 0..10 {
      rng.next();
    }
    rng
  }

  fn next(&mut self) -> u64 {
    self.0 ^= self.0 << 13;
    self.0 ^= self.0 >> 7;
    self.0 ^= self.0 << 17;
    self.0
  }

  fn below(&mut self, n: u64) -> u64 {
    self.next() % n
  }

  /// A moment of one of the last sixty days, between 7 and 23:54.
  fn lately(&mut self) -> Moment {
    let day = 1 + self.below(60) as i64;
    at(day, 7.0 + self.below(16_900) as f64 / 1000.0)
  }
}

/// The 470 songs around the ones under test: `heavy0` to `heavy99` well heard, half of them liked.
fn decor(seed: u64) -> (World, Rng) {
  let (mut world, mut rng) = (World::default(), Rng::new(seed));
  for n in 0..100 {
    let key = format!("heavy{n}");
    world.add(&key);
    if n % 2 == 0 {
      world.liked.push(id(&key));
    }
    for _ in 0..5 + rng.below(20) {
      let when = rng.lately();
      world.play(&key, when);
    }
  }
  for n in 0..370 {
    let key = format!("noise{n}");
    world.add(&key);
    for _ in 0..rng.below(3) {
      let when = rng.lately();
      world.play(&key, when);
    }
  }
  (world, rng)
}

fn special(world: &mut World, key: &str, times: impl IntoIterator<Item = Moment>) {
  world.add(key);
  for when in times {
    world.play(key, when);
  }
}

/// Place of a song in the notes, 1 for the best.
fn rank(engine: &Engine, when: Moment, key: &str) -> usize {
  let notes = engine.notes(&home(when));
  notes
    .iter()
    .position(|(song, _)| song.as_str() == key)
    .unwrap_or_else(|| panic!("{key} is not ranked"))
    + 1
}

fn median(mut values: Vec<i64>) -> i64 {
  values.sort_unstable();
  values[values.len() / 2]
}

/// Noon of the measures: three in the afternoon of today.
fn noon() -> Moment {
  at(0, 15.0)
}

#[test]
fn a_song_heard_twenty_times_stands_thirty_places_before_one_heard_once() {
  for seed in 1..=SEEDS {
    let (mut world, _) = decor(seed);
    let spread = (0..20).map(|i| at(3 + i * 5 / 2, 9.0 + (i * 5 % 13) as f64));
    special(&mut world, "twenty", spread);
    special(&mut world, "once", [at(3, 14.0)]);
    let engine = world.engine(noon());
    let (many, one) = (
      rank(&engine, noon(), "twenty"),
      rank(&engine, noon(), "once"),
    );
    assert!(one >= many + 30, "seed {seed}: {many} and {one}");
  }
}

#[test]
fn a_song_heard_every_day_beats_one_played_fourteen_times_in_a_day() {
  for seed in 1..=SEEDS {
    let (mut world, _) = decor(seed);
    let daily = (1..=14).map(|i| at(i, 8.0 + (i * 5 % 14) as f64));
    special(&mut world, "daily", daily);
    special(&mut world, "binge", (0..14).map(|i| at(13, 9.0 + i as f64)));
    let engine = world.engine(noon());
    let (daily, binge) = (
      rank(&engine, noon(), "daily"),
      rank(&engine, noon(), "binge"),
    );
    assert!(
      daily <= 10 && binge > daily + 40,
      "seed {seed}: {daily} and {binge}"
    );
  }
}

#[test]
fn a_liked_song_comes_before_the_same_song_not_liked() {
  for seed in 1..=SEEDS {
    let (mut world, _) = decor(seed);
    let times = [at(20, 15.0), at(12, 10.0), at(6, 19.0)];
    special(&mut world, "liked", times);
    special(&mut world, "plain", times);
    world.liked.push(id("liked"));
    let engine = world.engine(noon());
    let (liked, plain) = (
      rank(&engine, noon(), "liked"),
      rank(&engine, noon(), "plain"),
    );
    assert!(liked < plain, "seed {seed}: {liked} and {plain}");
  }
}

#[test]
fn a_song_of_the_moment_is_at_the_top_then_steps_back() {
  for seed in 1..=SEEDS {
    let (mut world, _) = decor(seed);
    let burst = (0..20).map(|i| at(1 + i / 5, 9.0 + (i % 5) as f64 * 3.0));
    special(&mut world, "burst", burst);
    let engine = world.engine(noon());
    let (now, later) = (
      rank(&engine, noon(), "burst"),
      rank(&engine, at(-21, 15.0), "burst"),
    );
    assert!(
      now <= 10 && later > now + 5,
      "seed {seed}: {now} then {later}"
    );
  }
}

#[test]
fn a_morning_song_is_at_the_top_in_the_morning_only() {
  for seed in 1..=SEEDS {
    let (mut world, _) = decor(seed);
    let mornings = (0..12).map(|i| at(2 + i * 3, 7.5 + (i % 3) as f64 * 0.5));
    special(&mut world, "morning", mornings);
    let engine = world.engine(noon());
    let [eight, three, night] = [8.0, 15.0, 23.0].map(|hour| rank(&engine, at(0, hour), "morning"));
    assert!(
      eight <= 10 && three > 60 && night > 60,
      "seed {seed}: {eight}, {three}, {night}"
    );
  }
}

#[test]
fn a_song_of_any_hour_barely_moves_over_the_day() {
  for seed in 1..=SEEDS {
    let (mut world, _) = decor(seed);
    special(
      &mut world,
      "any",
      (0..12).map(|i| at(2 + i * 3, 7.0 + (i * 7 % 17) as f64)),
    );
    let engine = world.engine(noon());
    let ranks = [8.0, 15.0, 23.0].map(|hour| rank(&engine, at(0, hour), "any"));
    let spread = ranks.iter().max().unwrap() - ranks.iter().min().unwrap();
    assert!(spread <= 15, "seed {seed}: {ranks:?}");
  }
}

/// Gestures every hour from 8 to 23 for twenty days: the quiet hours are the night.
fn days_of_presence(world: &mut World, from: i64) {
  world.add("filler");
  for day in from..from + 20 {
    for hour in 8..24 {
      world.play("filler", at(day, f64::from(hour)));
    }
  }
}

/// A listen `minutes` after the last gesture.
fn untouched(key: &str, start: Moment, minutes: u32) -> Listen {
  Listen {
    idle_start: Some(minutes * 60),
    idle_end: Some(minutes * 60 + 200),
    picked: false,
    ..listen(key, start)
  }
}

fn heard(world: &World, key: &str) -> bool {
  world
    .engine(at(0, 12.0))
    .notes(&home(at(0, 12.0)))
    .iter()
    .any(|(song, _)| song.as_str() == key)
}

#[test]
fn music_cut_at_six_still_counts_the_next_day() {
  let mut world = World::default();
  days_of_presence(&mut world, 3);
  world.add("last");
  world.play("filler", at(2, 17.0));
  for minute in [20, 40] {
    world.listens.push(untouched(
      "filler",
      at(2, 17.0 + f64::from(minute) / 60.0),
      minute,
    ));
  }
  world.listens.push(untouched("last", at(2, 17.9), 54));
  world.play("filler", at(1, 18.0));
  assert!(heard(&world, "last"));
}

#[test]
fn a_saturday_of_music_after_weeks_of_work_counts() {
  let mut world = World::default();
  world.add("monday");
  world.add("saturday");
  // 2026-05-30 is a Saturday, and the Monday before it lies four weeks back.
  world.play("monday", at(28, 20.0));
  world.listens.push(untouched("saturday", at(2, 14.0), 50));
  assert!(heard(&world, "saturday"));
}

#[test]
fn songs_played_after_falling_asleep_leave_every_note_as_it_was() {
  for seed in 1..=SEEDS {
    let (mut world, mut rng) = decor(seed);
    let night = |i: u64, key: String| {
      let start = at(0, 0.5 + i as f64 * 0.06);
      match i {
        0 => listen(&key, start),
        _ => Listen {
          picked: false,
          idle_start: Some(i as u32 * 216),
          idle_end: Some(i as u32 * 216 + 200),
          ..listen(&key, start)
        },
      }
    };
    // Fifteen minutes after the gesture: the first five are heard by someone awake.
    for i in 0..5 {
      let key = format!("heavy{}", rng.below(100));
      world.listens.push(night(i, key));
    }
    let morning = at(-1, 8.0);
    let before = world.engine(at(0, 12.0)).notes(&home(morning));
    for i in 5..115 {
      let key = match rng.below(2) {
        0 => format!("heavy{}", rng.below(100)),
        _ => format!("noise{}", rng.below(370)),
      };
      world.listens.push(night(i, key));
    }
    let after = world.engine(at(0, 12.0)).notes(&home(morning));
    assert!(before.len() > 300, "seed {seed}: {}", before.len());
    assert_eq!(before, after, "seed {seed}");
  }
}

#[test]
fn the_first_song_of_a_playlist_gets_no_head_start() {
  for seed in 1..=SEEDS {
    let (mut world, _) = decor(seed);
    for key in ["first", "second", "third"] {
      world.add(key);
    }
    for day in 1..=20 {
      for (n, key) in ["first", "second", "third"].into_iter().enumerate() {
        world.listens.push(Listen {
          picked: false,
          ..listen(key, at(day, 8.0 + n as f64 * 200.0 / 3600.0))
        });
      }
    }
    let engine = world.engine(noon());
    let notes = engine.notes(&home(noon()));
    let note = |key: &str| notes.iter().find(|(s, _)| s.as_str() == key).unwrap().1;
    assert!(note("first") <= note("second"), "seed {seed}");
  }
}

fn skip(key: &str, start: Moment) -> Listen {
  Listen {
    heard: Some(5),
    lasted: Some(5),
    idle_end: Some(0),
    end: Some(End::Next),
    picked: false,
    ..listen(key, start)
  }
}

#[test]
fn a_daily_song_skipped_three_times_steps_back_ten_places() {
  let lost = (1..=SEEDS)
    .map(|seed| {
      let (mut world, _) = decor(seed);
      let daily = (4..=17).map(|i| at(i, 8.0 + (i * 5 % 14) as f64));
      special(&mut world, "daily", daily);
      let before = rank(&world.engine(noon()), noon(), "daily") as i64;
      for day in 1..=3 {
        world.listens.push(skip("daily", at(day, 10.0)));
      }
      rank(&world.engine(noon()), noon(), "daily") as i64 - before
    })
    .collect();
  let lost = median(lost);
  assert!(lost >= 10, "{lost} places lost in the middle");
}

#[test]
fn fifteen_skips_in_a_row_cost_three_places_at_most() {
  let lost = (1..=SEEDS)
    .map(|seed| {
      let (mut world, _) = decor(seed);
      let keys: Vec<String> = (0..15).map(|n| format!("heavy{n}")).collect();
      let ranks = |world: &World| {
        let engine = world.engine(noon());
        keys
          .iter()
          .map(|k| rank(&engine, noon(), k) as i64)
          .collect::<Vec<_>>()
      };
      let before = ranks(&world);
      for (n, key) in keys.iter().enumerate() {
        world
          .listens
          .push(skip(key, at(1, 12.0 + n as f64 * 6.0 / 3600.0)));
      }
      let after = ranks(&world);
      median(
        after
          .iter()
          .zip(&before)
          .map(|(a, b)| (a - b).max(0))
          .collect(),
      )
    })
    .collect();
  let lost = median(lost);
  assert!(lost <= 3, "{lost} places lost in the middle");
}

#[test]
fn two_artists_still_fill_a_row_of_twenty_four() {
  for seed in 1..=SEEDS {
    let (mut world, mut rng) = (World::default(), Rng::new(seed));
    for n in 0..40 {
      let key = format!("s{n}");
      world.songs.push(song(
        &key,
        &format!("Title {n}"),
        ["One", "Two"][n % 2],
        200,
      ));
      for _ in 0..1 + rng.below(8) {
        let when = rng.lately();
        world.play(&key, when);
      }
    }
    let picks = world.engine(noon()).known(&home(noon()), 24);
    assert_eq!(picks.len(), 24, "seed {seed}");
  }
}

fn winter(year: i64, month_day: i64) -> Moment {
  // 2025-12-01 and 2026-12-01.
  let first = [1_764_547_200_000, 1_796_083_200_000][usize::from(year == 2026)];
  Moment {
    ms: first + month_day * DAY + DAY / 2,
    offset_minutes: 60,
  }
}

#[test]
fn christmas_songs_rest_in_january_and_come_back_in_december() {
  let titles = [
    "Silver Christmas",
    "Noël d'hiver",
    "Jingle Bells Again",
    "Santa Claus Road",
    "Weihnachtsnacht",
  ];
  let mut world = World::default();
  for (n, title) in titles.iter().enumerate() {
    world
      .songs
      .push(song(title, title, &format!("Choir {n}"), 200));
    for i in 0..40_i64 {
      let day = winter(2025, i % 30);
      let later = i64::from(i >= 30) * DAY / 8;
      world.play(
        title,
        Moment {
          ms: day.ms + later,
          ..day
        },
      );
    }
  }
  world.add("plain");
  world.play("plain", winter(2025, 3));
  // 2026-01-15.
  let january = winter(2025, 45);
  let engine = world.engine(january);
  let names = |when| {
    let mut names: Vec<String> = engine
      .known(&home(when), 24)
      .into_iter()
      .map(|p| p.song.to_string())
      .collect();
    names.sort();
    names
  };
  assert_eq!(names(january), ["plain"]);
  assert_eq!(names(winter(2026, 0)).len(), 6);
  assert_eq!(names(winter(2026, -17)), ["plain"], "14 November");
  assert_eq!(names(winter(2026, -16)).len(), 6, "15 November");
}

#[test]
fn a_listen_dated_2099_changes_nothing() {
  for seed in 1..=SEEDS {
    let (mut world, _) = decor(seed);
    let without = world.engine(noon()).known(&home(noon()), 24);
    let future = Moment {
      ms: 4_070_908_800_000,
      offset_minutes: 0,
    };
    world.play("noise7", future);
    assert_eq!(without.len(), 24);
    assert_eq!(
      world.engine(noon()).known(&home(noon()), 24),
      without,
      "seed {seed}"
    );
  }
}

#[test]
fn a_log_replayed_at_once_or_listen_by_listen_gives_the_same_notes() {
  for seed in 1..=8 {
    let (mut world, mut rng) = decor(seed);
    for (n, one) in world.listens.iter_mut().enumerate() {
      match n % 11 {
        0 => *one = skip(one.song.as_str(), one.start),
        1 => (one.end, one.heard) = (Some(End::Stop), Some(60)),
        2 => one.idle_start = Some(60 * rng.below(600) as u32),
        3 => one.device.id = DeviceId(2),
        _ => {}
      }
    }
    let at_once = world.engine(noon()).notes(&home(noon()));
    let mut log = std::mem::take(&mut world.listens);
    let mut by_one = world.engine(at(70, 0.0));
    log.sort_by_key(|l| (l.start.ms, l.device.id, l.song.clone()));
    for one in &log {
      by_one.hear(one);
    }
    let by_one = by_one.notes(&home(noon()));
    log.reverse();
    world.listens = log;
    assert_eq!(
      world.engine(noon()).notes(&home(noon())),
      at_once,
      "seed {seed}: order"
    );
    assert_eq!(at_once.len(), by_one.len(), "seed {seed}");
    for (a, b) in at_once.iter().zip(&by_one) {
      assert!(
        a.0 == b.0 && (a.1 - b.1).abs() < 1e-9,
        "seed {seed}: {a:?} and {b:?}"
      );
    }
  }
}

#[test]
fn the_same_song_on_disk_and_on_youtube_takes_one_place_its_remix_its_own() {
  let mut world = World {
    songs: vec![
      song("local:harbor", "Neon Harbor", "Mira Vale", 200),
      song(
        "ytmusic:clip",
        "Neon Harbor (Official Video)",
        "Mira Vale",
        210,
      ),
      song(
        "ytmusic:remix",
        "Neon Harbor (Kole Remix)",
        "Mira Vale",
        205,
      ),
    ],
    ..World::default()
  };
  world.play("local:harbor", at(5, 10.0));
  world.play("ytmusic:clip", at(3, 10.0));
  world.play("ytmusic:remix", at(2, 10.0));
  let notes = world.engine(noon()).notes(&home(noon()));
  let keys: Vec<&str> = notes.iter().map(|(s, _)| s.as_str()).collect();
  assert_eq!(notes.len(), 2, "{keys:?}");
  assert!(
    keys.contains(&"ytmusic:clip") && keys.contains(&"ytmusic:remix"),
    "{keys:?}"
  );
  let joined = notes
    .iter()
    .find(|(s, _)| s.as_str() == "ytmusic:clip")
    .unwrap()
    .1;
  for one in &mut world.listens[..2] {
    one.song = id("local:harbor");
  }
  let alone = world.engine(noon()).notes(&home(noon()));
  let whole = alone
    .iter()
    .find(|(s, _)| s.as_str() == "local:harbor")
    .unwrap()
    .1;
  assert!((joined - whole).abs() < 1e-9, "{joined} and {whole}");
}

#[test]
fn the_names_of_the_signals_on_disk_never_change() {
  let names: Vec<&str> = Signal::ALL.iter().map(|s| s.name()).collect();
  assert_eq!(
    names,
    [
      "plays_30d",
      "plays_180d",
      "burst_3d",
      "regular",
      "just_heard",
      "heard_3d_ago",
      "heard_12d_ago",
      "due",
      "once",
      "liked",
      "skipped",
      "hour",
      "week",
      "device",
      "artist_burst",
      "world_device",
      "world_hour",
      "same_world",
      "same_artist",
      "session_artist",
      "follows",
      "together"
    ]
  );
  let start = to_value(Weights::default()).unwrap();
  assert_eq!(start["home"]["plays_30d"], json!(1.6));
  assert_eq!(start["next"]["plays_30d"], json!(1.4));
  assert_eq!(start["next"]["follows"], json!(0.8));
  assert_eq!(start["home"]["follows"], json!(0.0));
  assert_eq!(start["home"].as_object().unwrap().len(), 22);
}

#[test]
fn a_damaged_weights_file_falls_back_to_the_start() {
  let start = Weights::default();
  assert_eq!(start.get(Signal::Skipped, Usage::Home), 3.0);
  let read: Weights = from_str(
    r#"{"home": {"plays_30d": "NaN", "regular": null, "liked": 900, "skipped": -100.5, "hour": {}, "due": [1],
        "new_signal": 2, "once": true}, "next": 4, "other": []}"#,
  )
  .unwrap();
  for signal in Signal::ALL {
    let expected = match signal {
      Signal::Liked => 5.0,
      Signal::Skipped => -5.0,
      _ => start.get(signal, Usage::Home),
    };
    assert_eq!(read.get(signal, Usage::Home), expected, "{signal:?}");
    assert_eq!(
      read.get(signal, Usage::Next),
      start.get(signal, Usage::Next),
      "{signal:?}"
    );
  }
  for damaged in ["[1, 2]", "7", "null", "\"weights\"", "{}"] {
    assert_eq!(from_str::<Weights>(damaged).unwrap(), start, "{damaged}");
  }
  assert!(from_str::<Weights>("{\"home\": {\"due\": NaN}}").is_err());
  for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
    let file = BTreeMap::from([("home", BTreeMap::from([("due", bad)]))]);
    let read = Weights::deserialize(IntoDeserializer::<Error>::into_deserializer(file));
    assert!(read.is_ok_and(|w| w == start), "{bad}");
  }
  assert_eq!(
    from_str::<Weights>(&serde_json::to_string(&read).unwrap()).unwrap(),
    read
  );
}
