//! A list must be there before the screen is drawn, even after three years of listening.

mod support;

use riff_taste::{End, Engine, Listen, Now, Page, Usage, Weights};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};
use support::{World, at, home, id, listen};

/// One measure at a time.
static TURN: Mutex<()> = Mutex::new(());

#[test]
fn twenty_thousand_songs_and_two_hundred_thousand_listens() {
  let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
  let mut world = World::default();
  for n in 0..20_000 {
    world.add(&format!("s{n}"));
    world.songs[n].artists = vec![format!("Artist {}", n % 3000)];
  }
  let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
  let mut below = |n: u64| {
    seed ^= seed << 13;
    seed ^= seed >> 7;
    seed ^= seed << 17;
    seed % n
  };
  for n in 0..200_000_u64 {
    // Three years in sessions of ten songs; every song at least once, then the small ids more often.
    let key = if n < 20_000 {
      n
    } else {
      {
        let top = below(20_000) + 1;
        below(top)
      }
    };
    let start = at(
      1095 - (n / 190) as i64,
      8.0 + (n % 190 / 10) as f64 * 0.7 + (n % 10) as f64 * 0.06,
    );
    world.play(&format!("s{key}"), start);
    let one: &mut Listen = world.listens.last_mut().unwrap();
    (one.idle_start, one.picked) = (Some(60 * below(12) as u32), n % 3 == 0);
  }
  let noon = at(0, 12.0);
  let clock = Instant::now();
  let mut engine = world.engine(noon);
  let built = clock.elapsed();
  let best = |engine: &Engine| {
    let session = [id("s1")];
    let next = Now {
      usage: Usage::Next,
      session: &session,
      ..home(noon)
    };
    [home(noon), next].map(|now| {
      (0..60)
        .map(|_| {
          let clock = Instant::now();
          assert_eq!(engine.known(&now, 24).len(), 24);
          clock.elapsed()
        })
        .min()
        .unwrap()
    })
  };
  let settled = best(&engine);
  // A song stopped waits to be taken up again: each question settles a copy of the state.
  engine.hear(&Listen {
    end: Some(End::Stop),
    ..listen("s2", at(0, 9.0))
  });
  let waiting = best(&engine);
  println!("rebuild {built:?}, home and next {settled:?}, with a listen waiting {waiting:?}");
  assert!(built < Duration::from_secs(3), "rebuild in {built:?}");
  for took in settled.into_iter().chain(waiting) {
    // 3 ms alone; the rest is for a machine that runs five test programs at once.
    assert!(took < Duration::from_millis(10), "known in {took:?}");
  }
}

#[test]
fn choices_are_learned_without_being_waited_for() {
  let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
  let mut world = World::default();
  for n in 0..20_000 {
    world.add(&format!("s{n}"));
    world.songs[n].artists = vec![format!("Artist {}", n % 3000)];
  }
  let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
  let mut below = |n: u64| {
    seed ^= seed << 13;
    seed ^= seed >> 7;
    seed ^= seed << 17;
    seed % n
  };
  for n in 0..60_000_u64 {
    let key = if n < 20_000 {
      n
    } else {
      let top = below(20_000) + 1;
      below(top)
    };
    let start = at(
      1000 - (n / 60) as i64,
      8.0 + (n % 60 / 10) as f64 * 2.0 + (n % 10) as f64 * 0.06,
    );
    world.play(&format!("s{key}"), start);
  }
  let noon = at(0, 12.0);
  let clock = Instant::now();
  let mut engine = Engine::replay(&world.facts(noon), Weights::default(), 0);
  let replayed = clock.elapsed();
  let learned = (0..50)
    .map(|n| {
      let session = [id("s1")];
      let now = Now {
        usage: Usage::Next,
        session: &session,
        ..home(at(0, 12.0 + f64::from(n) / 60.0))
      };
      let clock = Instant::now();
      engine.learn(&id("s2"), &[], &now);
      clock.elapsed()
    })
    .min()
    .unwrap();
  println!("replay {replayed:?}, one choice {learned:?}");
  // Once after an import, off the screen: most of it makes the worlds of twenty thousand songs again, fifty times.
  assert!(
    replayed < Duration::from_secs(15),
    "replayed in {replayed:?}"
  );
  assert!(learned < Duration::from_millis(1), "learned in {learned:?}");
}

#[test]
fn the_mixes_of_twenty_thousand_songs_are_not_waited_for() {
  let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
  let mut world = World::default();
  for n in 0..20_000 {
    world.add(&format!("s{n}"));
    world.songs[n].artists = vec![format!("Artist {}", n % 3000)];
  }
  // A full reserve: songs never heard listed around some of the known ones.
  for n in 0..5_000 {
    let near = (0..25).map(|i| id(&format!("new{}", (n * 4 + i) % 20_000)));
    let same = (1..25).map(|i| id(&format!("s{}", (n + i) % 20_000)));
    world
      .pages
      .extend(Page::new(id(&format!("s{n}")), 0, near.chain(same)));
  }
  for n in 0..20_000 {
    let mut new = support::song(&format!("new{n}"), &format!("New {n}"), "Someone", 200);
    new.artists = vec![format!("Artist {}", n % 3000)];
    world.songs.push(new);
  }
  for n in 0..60_000_u64 {
    let start = at(
      400 - (n / 150) as i64,
      8.0 + (n % 150 / 10) as f64 + (n % 10) as f64 * 0.06,
    );
    world.play(&format!("s{}", n * 7 % 20_000), start);
  }
  let noon = at(0, 12.0);
  let engine = world.engine(noon);
  let took = (0..10)
    .map(|_| {
      let clock = Instant::now();
      let mixes = engine.mixes(&home(noon), 20);
      assert!(!mixes.worlds.is_empty());
      clock.elapsed()
    })
    .min()
    .unwrap();
  println!("mixes {took:?}");
  assert!(took < Duration::from_millis(60), "mixes in {took:?}");
}
