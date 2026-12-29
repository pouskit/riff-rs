//! What the engine says of the rhythm of a listener.

mod support;

use riff_taste::Routine;
use support::{World, at, home, id};

/// A month of a listener who also plays other things at all hours.
fn month() -> World {
  let mut world = World::default();
  for key in ["morning", "daily", "weekend", "once"] {
    world.add(key);
  }
  for n in 0..40 {
    world.add(&format!("other{n}"));
  }
  for day in 1..=28 {
    for n in 0..4 {
      let key = format!("other{}", (day * 4 + n) % 40);
      world.play(&key, at(day, 11.0 + 3.0 * n as f64));
    }
  }
  for day in [2, 5, 9, 12, 16, 19, 23, 26] {
    world.play("morning", at(day, 7.0));
  }
  for day in 1..=12 {
    world.play("daily", at(day, [9.5, 13.5, 17.5, 21.5][day as usize % 4]));
  }
  // Today is a Monday: the Saturdays and Sundays behind it.
  for (n, day) in [1, 2, 8, 9, 15, 16, 22, 23].into_iter().enumerate() {
    world.play("weekend", at(day, [10.0, 15.0, 20.0, 22.5][n % 4]));
  }
  world.play("once", at(3, 12.0));
  world
}

#[test]
fn each_rhythm_is_told_and_a_song_without_one_is_not() {
  let now = at(0, 8.0);
  let engine = month().engine(now);
  let told = engine.habits(&home(now), 8);
  let of = |key: &str| {
    let song = id(key);
    told.iter().find(|one| one.0 == song).map(|one| one.1)
  };
  assert!(matches!(of("morning"), Some(Routine::Hour(7))), "{told:?}");
  assert_eq!(of("daily"), Some(Routine::Days), "{told:?}");
  assert_eq!(of("weekend"), Some(Routine::Weekends), "{told:?}");
  assert_eq!(of("once"), None, "{told:?}");
  assert_eq!(engine.habits(&home(now), 1).len(), 1);
  assert_eq!(told, engine.habits(&home(now), 8));
}

#[test]
fn days_long_gone_are_no_habit_of_these_days() {
  let now = at(-60, 8.0);
  let told = month().engine(now).habits(&home(now), 8);
  assert!(told.iter().all(|one| one.1 != Routine::Days), "{told:?}");
}

#[test]
fn nothing_heard_nothing_told() {
  let now = at(0, 8.0);
  assert!(
    World::default()
      .engine(now)
      .habits(&home(now), 8)
      .is_empty()
  );
}
