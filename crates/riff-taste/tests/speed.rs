//! A list must be there before the screen is drawn, even after three years of listening.

mod support;

use riff_taste::{End, Engine, Listen, Now, Usage};
use std::time::{Duration, Instant};
use support::{World, at, home, id, listen};

#[test]
fn twenty_thousand_songs_and_two_hundred_thousand_listens() {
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
      (0..20)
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
    assert!(took < Duration::from_millis(5), "known in {took:?}");
  }
}
