//! What one listen is worth, row by row and edge by edge: who was there, and how much was heard.

mod support;

use riff_taste::{DeviceId, End, Listen, Moment, Origin};
use support::{World, at, home, id, listen};

/// Gestures at these hours of the listener for the twenty days before the day under test, two days back.
fn presence(hours: impl IntoIterator<Item = u8> + Clone, offset_minutes: i16) -> World {
  let mut world = World::default();
  world.add("filler");
  world.add("x");
  world.add("y");
  for day in 3..23 {
    for hour in hours.clone() {
      let start = local(day, f64::from(hour), offset_minutes);
      world.listens.push(gesture(start));
    }
  }
  world
}

/// By day: the quiet hours are midnight to 8, and 22 and 23 are the two before them.
fn days() -> World {
  presence(8..24, 0)
}

fn local(day: i64, hour: f64, offset_minutes: i16) -> Moment {
  Moment {
    ms: at(day, hour).ms - i64::from(offset_minutes) * 60_000,
    offset_minutes,
  }
}

/// A listen that shows one gesture, at its first sound.
fn gesture(start: Moment) -> Listen {
  Listen {
    idle_end: Some(200),
    ..listen("filler", start)
  }
}

/// A listen started `idle` seconds after the last gesture, untouched while it played.
fn away(key: &str, start: Moment, idle: u32) -> Listen {
  Listen {
    picked: false,
    idle_start: Some(idle),
    idle_end: Some(idle + 200),
    ..listen(key, start)
  }
}

fn after(start: Moment, seconds: i64) -> Moment {
  Moment {
    ms: start.ms + seconds * 1000,
    ..start
  }
}

fn note_of(world: &World, key: &str) -> Option<f64> {
  let noon = at(0, 12.0);
  let notes = world.engine(noon).notes(&home(noon));
  notes.iter().find(|(s, _)| s.as_str() == key).map(|n| n.1)
}

/// `x` alone, heard two days back at this hour, `idle` seconds after a gesture.
fn alone(world: &World, hour: f64, idle: u32) -> World {
  let mut world = world.clone();
  let start = at(2, hour);
  world.listens.push(gesture(after(start, -i64::from(idle))));
  world.listens.push(away("x", start, idle));
  world
}

/// The same, then a return `back` seconds after the first gesture.
fn returned(world: &World, hour: f64, idle: u32, back: i64) -> bool {
  let mut world = alone(world, hour, idle);
  world
    .listens
    .push(gesture(after(at(2, hour), back - i64::from(idle))));
  note_of(&world, "x").is_some()
}

#[test]
fn a_listen_counts_within_fifteen_minutes_of_a_gesture() {
  assert!(note_of(&alone(&days(), 1.25, 899), "x").is_some());
  assert!(note_of(&alone(&days(), 1.25, 900), "x").is_none());
}

#[test]
fn ninety_minutes_away_in_a_quiet_hour_is_sleep() {
  assert!(returned(&days(), 1.25, 1200, 5399));
  assert!(!returned(&days(), 1.25, 1200, 5400));
}

#[test]
fn six_hours_away_is_sleep_in_the_two_hours_before_the_quiet_ones() {
  assert!(returned(&days(), 22.5, 1200, 21_599));
  assert!(!returned(&days(), 22.5, 1200, 21_600));
  assert!(returned(&days(), 14.0, 1200, 36_000));
}

/// Music from 9 o'clock, one song after the other, `x` at noon.
fn all_day(songs: u32) -> World {
  let mut world = days();
  world.listens.push(gesture(at(2, 9.0)));
  for n in 1..songs {
    let key = if n == 54 { "x" } else { "y" };
    world
      .listens
      .push(away(key, after(at(2, 9.0), 200 * i64::from(n)), 200 * n));
  }
  world
}

#[test]
fn six_hours_of_music_without_a_gesture_is_sleep_at_any_hour() {
  assert!(note_of(&all_day(108), "x").is_none());
  let mut back = all_day(107);
  back.listens.push(gesture(after(at(2, 9.0), 21_500)));
  assert!(note_of(&back, "x").is_some());
}

#[test]
fn a_gesture_while_it_plays_keeps_a_listen() {
  let mut world = alone(&days(), 1.5, 1200);
  world.listens.last_mut().unwrap().idle_end = Some(10);
  assert!(note_of(&world, "x").is_some());
}

/// The position that opens a listen comes a moment after its first sound, and seconds are cut: "Next" pressed by
/// someone back after hours would read as more of the same absence.
#[test]
fn a_gesture_read_a_moment_late_is_still_one() {
  let mut world = days();
  let night = local(2, 2.0, 0);
  world.listens.push(gesture(local(2, 0.0, 0)));
  world.listens.push(away("x", night, 7200));
  // 0.9 s of silence, and one whole second since the key was pressed.
  let mut back = away("y", after(night, 200), 1);
  back.start.ms += 900;
  back.idle_end = Some(201);
  world.listens.push(back);
  assert!(note_of(&world, "x").is_none(), "nobody was there");
  assert!(note_of(&world, "y").is_some(), "someone pressed the key");
}

#[test]
fn a_listen_without_a_known_gesture_counts() {
  let mut world = days();
  world.listens.push(Listen {
    idle_start: None,
    idle_end: None,
    ..listen("x", at(2, 2.0))
  });
  assert!(note_of(&world, "x").is_some());
}

#[test]
fn before_seven_days_of_gestures_the_night_is_eleven_to_seven() {
  let mut world = World::default();
  world.add("filler");
  world.add("x");
  assert!(!returned(&world, 6.5, 1200, 7200));
  assert!(!returned(&world, 23.5, 1200, 7200));
  assert!(returned(&world, 7.5, 1200, 7200));
  assert!(returned(&world, 22.5, 1200, 7200));
}

#[test]
fn a_night_worker_sleeps_by_day() {
  let nights = presence((0..8).chain(20..24), 0);
  assert!(!returned(&nights, 13.0, 1200, 7200));
  assert!(returned(&nights, 3.0, 1200, 7200));
}

#[test]
fn quiet_hours_follow_the_clock_through_summer_time() {
  let world = presence(8..24, 60);
  let slept = |hour: f64| {
    let mut world = world.clone();
    let start = local(2, hour, 120);
    world.listens.push(gesture(after(start, -1200)));
    world.listens.push(away("x", start, 1200));
    world.listens.push(gesture(after(start, 6000)));
    note_of(&world, "x").is_none()
  };
  assert!(slept(1.0));
  assert!(slept(7.5));
  assert!(!slept(8.5));
}

/// The same night told with exact seconds, or rounded down to the steps of the archive.
#[test]
fn rounded_gestures_give_the_same_values() {
  let mut exact = days();
  exact.listens.push(gesture(at(2, 1.0)));
  for n in 1..120 {
    let key = format!("n{n}");
    exact.add(&key);
    // Each song fades into the next: it ends after the other has started.
    exact.listens.push(Listen {
      lasted: Some(230),
      idle_end: Some(216 * n + 230),
      ..away(&key, after(at(2, 1.0), 216 * i64::from(n)), 216 * n)
    });
  }
  // Far from the computer in the afternoon, and back after a while.
  exact.listens.push(away("x", at(2, 16.0), 6000));
  exact.listens.push(gesture(at(2, 17.0)));
  let mut rounded = exact.clone();
  let floor = |idle: Option<u32>| {
    idle.map(|idle| {
      [21_600, 5400, 900, 0]
        .into_iter()
        .find(|step| *step <= idle)
        .unwrap()
    })
  };
  for one in &mut rounded.listens {
    one.idle_start = floor(one.idle_start);
    one.idle_end = floor(one.idle_end);
  }
  let noon = at(0, 12.0);
  let [a, b] = [exact, rounded].map(|world| world.engine(noon).notes(&home(noon)));
  assert!(a.iter().any(|(s, _)| s.as_str() == "n4"));
  assert!(!a.iter().any(|(s, _)| s.as_str() == "n5"));
  assert_eq!(a.len(), b.len());
  for (a, b) in a.iter().zip(&b) {
    assert!(a.0 == b.0 && (a.1 - b.1).abs() < 1e-9, "{a:?} and {b:?}");
  }
}

/// The note of `x`, heard once two days back at 14:00 by someone there, then changed.
fn one(change: impl FnOnce(&mut Listen)) -> Option<f64> {
  let mut world = days();
  let mut x = listen("x", at(2, 14.0));
  change(&mut x);
  world.listens.push(x);
  note_of(&world, "x")
}

#[test]
fn who_chose_the_song_sets_what_it_is_worth() {
  let of = |origin| {
    one(|l| {
      l.picked = false;
      l.origin = origin;
    })
  };
  let asked = one(|_| {}).unwrap();
  let listed = of(Origin::List).unwrap();
  let chained = of(Origin::Radio).unwrap();
  assert!(asked > listed && listed > chained);
  for origin in [Origin::Shuffle, Origin::Chosen, Origin::Import] {
    assert_eq!(of(origin), Some(listed), "{origin:?}");
  }
  for origin in [Origin::ForYou, Origin::Now, Origin::Mix, Origin::Autoplay] {
    assert_eq!(of(origin), Some(chained), "{origin:?}");
  }
  assert_eq!(of(Origin::Jam), None);
  assert_eq!(one(|l| l.muted = true), None);
}

#[test]
fn a_part_of_a_song_is_worth_twice_its_share() {
  let whole = one(|_| {}).unwrap();
  assert_eq!(one(|l| l.heard = Some(100)), Some(whole));
  assert_eq!(one(|l| l.heard = None), Some(whole));
  assert!(one(|l| l.heard = Some(60)).unwrap() < whole);
}

#[test]
fn far_from_the_device_a_listen_is_worth_half_after_ninety_minutes() {
  let idle = |seconds: u32| {
    let mut world = alone(&days(), 14.0, seconds);
    world.listens.last_mut().unwrap().picked = true;
    note_of(&world, "x").unwrap()
  };
  let half = one(|l| l.heard = Some(50)).unwrap();
  let whole = one(|_| {}).unwrap();
  assert!((idle(5399) - whole).abs() < 1e-9);
  assert!(
    (idle(5400) - half).abs() < 1e-9,
    "{} and {half}",
    idle(5400)
  );
}

#[test]
fn a_song_played_again_longer_or_kept_earns_half_a_listen_once() {
  let whole = one(|_| {}).unwrap();
  let kept = one(|l| l.kept = true).unwrap();
  assert!(kept > whole);
  assert_eq!(one(|l| l.heard = Some(300)), Some(kept));
  assert_eq!(one(|l| (l.kept, l.heard) = (true, Some(300))), Some(kept));
  assert_eq!(one(|l| (l.kept, l.muted) = (true, true)), None);
  let twice = |between: &str| {
    let mut world = days();
    world.play("x", at(2, 14.0));
    world.play(between, after(at(2, 14.0), 200));
    world.play("x", after(at(2, 14.0), 400));
    note_of(&world, "x").unwrap()
  };
  assert!(twice("filler") < twice("x"));
}

fn ended(end: End, heard: u32) -> Option<f64> {
  one(|l| (l.end, l.heard) = (Some(end), Some(heard)))
}

#[test]
fn a_song_replaced_before_ten_seconds_is_neither_heard_nor_skipped() {
  assert_eq!(ended(End::Other, 9), None);
  assert!(ended(End::Other, 10).is_some());
  let mut world = days();
  world.play("x", at(5, 14.0));
  let before = note_of(&world, "x");
  world.listens.push(Listen {
    end: Some(End::Other),
    heard: Some(9),
    ..listen("x", at(2, 14.0))
  });
  assert_eq!(note_of(&world, "x"), before);
}

#[test]
fn next_before_the_listen_counts_is_a_skip() {
  assert_eq!(ended(End::Next, 29), None);
  assert!(ended(End::Next, 30).is_some());
  let short = |heard: u32| {
    let mut world = days();
    world.songs[1].seconds = Some(40);
    world.listens.push(Listen {
      end: Some(End::Next),
      heard: Some(heard),
      ..listen("x", at(2, 14.0))
    });
    note_of(&world, "x")
  };
  assert_eq!(short(19), None);
  assert!(short(20).is_some());
}

fn skip(key: &str, start: Moment) -> Listen {
  Listen {
    end: Some(End::Next),
    heard: Some(5),
    lasted: Some(5),
    idle_end: Some(0),
    ..listen(key, start)
  }
}

#[test]
fn a_skip_nobody_meant_costs_nothing_and_a_run_of_skips_costs_less() {
  let mut world = days();
  world.play("x", at(5, 14.0));
  let before = note_of(&world, "x").unwrap();
  let after_one = |change: fn(&mut Listen)| {
    let mut world = world.clone();
    let mut one = skip("x", at(2, 14.0));
    change(&mut one);
    world.listens.push(one);
    note_of(&world, "x").unwrap()
  };
  let alone = after_one(|_| {});
  assert!(alone < before);
  assert_eq!(after_one(|l| l.muted = true), before);
  assert_eq!(after_one(|l| l.origin = Origin::Jam), before);
  assert_eq!(after_one(|l| l.device.id = DeviceId(2)), before);
  let mut run = world.clone();
  run.listens.push(skip("y", after(at(2, 14.0), -20)));
  run.listens.push(skip("filler", after(at(2, 14.0), -10)));
  run.listens.push(skip("x", at(2, 14.0)));
  let third = note_of(&run, "x").unwrap();
  assert!(
    third > alone && third < before,
    "{alone}, {third}, {before}"
  );
}

#[test]
fn a_listen_worth_less_than_a_quarter_keeps_the_dates() {
  let late = |heard: u32| {
    let mut world = days();
    world.songs[1].seconds = Some(400);
    world.play("x", at(10, 14.0));
    world.listens.push(Listen {
      heard: Some(heard),
      ..listen("x", at(1, 14.0))
    });
    note_of(&world, "x").unwrap()
  };
  // A quarter of a listen is an eighth of the song.
  assert!(late(50) - late(49) > 0.5, "{} and {}", late(50), late(49));
}

#[test]
fn a_song_stopped_and_taken_up_again_is_one_listen() {
  let parts = |first: u32, second: u32, device: u64| {
    let mut world = days();
    world.listens.push(Listen {
      heard: Some(first),
      end: Some(End::Stop),
      ..listen("x", at(2, 14.0))
    });
    world.listens.push(Listen {
      heard: Some(second),
      device: riff_taste::Device {
        id: DeviceId(device),
        ..support::HERE
      },
      ..listen("x", at(2, 14.5))
    });
    note_of(&world, "x").unwrap()
  };
  let whole = one(|_| {}).unwrap();
  assert!((parts(80, 120, 1) - whole).abs() < 1e-9);
  assert!((parts(80, 125, 1) - whole).abs() < 1e-9);
  assert!(parts(80, 126, 1) > whole);
  assert!(parts(80, 120, 2) > whole);
  // Nothing has followed it yet.
  assert!(ended(End::Stop, 80).is_some());
  let mut world = days();
  world.listens.push(Listen {
    heard: Some(80),
    end: Some(End::Stop),
    ..listen("x", at(2, 14.0))
  });
  assert!(
    world
      .engine(at(0, 12.0))
      .notes(&home(at(0, 12.0)))
      .iter()
      .any(|n| n.0 == id("x"))
  );
}
