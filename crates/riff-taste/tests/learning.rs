//! What the choices of a listener change in the weights, and what changes nothing.

mod support;

use riff_taste::{
  Device, DeviceId, DeviceKind, Engine, Listen, Moment, Now, Origin, Signal, SongId, Usage, Weights,
};
use support::{HERE, HOUR, World, at, home, id, listen};

fn draws(mut seed: u64) -> impl FnMut(usize) -> usize {
  move |n| {
    seed ^= seed << 13;
    seed ^= seed >> 7;
    seed ^= seed << 17;
    (seed % n as u64) as usize
  }
}

/// `days` days of two sessions of eight songs among sixty, half of them asked for.
fn months(days: i64) -> World {
  let mut world = World::default();
  let mut below = draws(0x9E37_79B9_7F4A_7C15);
  for n in 0..60 {
    world.add(&format!("s{n}"));
  }
  world.liked = vec![id("s3"), id("s40")];
  for day in (1..=days).rev() {
    for hour in [8.0, 20.0] {
      for n in 0..8 {
        let top = below(60) + 1;
        let start = at(day, hour + f64::from(n) * 0.06);
        world.listens.push(Listen {
          picked: n == 0 || below(2) == 0,
          ..listen(&format!("s{}", below(top)), start)
        });
      }
    }
  }
  world
}

fn weights(engine: &Engine) -> Vec<f64> {
  [Usage::Home, Usage::Next]
    .into_iter()
    .flat_map(|usage| Signal::ALL.map(|signal| engine.weights().get(signal, usage)))
    .collect()
}

#[test]
fn one_replay_or_listen_by_listen_give_the_same_weights_and_notes() {
  let world = months(80);
  let noon = at(0, 12.0);
  let whole = Engine::replay(&world.facts(noon), Weights::default(), 0);
  assert_ne!(whole.weights(), &Weights::default());
  // The songs come one by one, in another order than in the table of the replay.
  let nothing = World {
    liked: world.liked.clone(),
    ..World::default()
  };
  let mut one = nothing.engine(noon);
  for listen in &world.listens {
    let song = world.songs.iter().find(|s| s.id == listen.song).unwrap();
    one.meet(song);
    one.lesson(listen, &[]);
    one.hear(listen);
  }
  for song in &world.songs {
    one.meet(song);
  }
  assert_eq!(whole.weights(), one.weights());
  assert_eq!(whole.notes(&home(noon)), one.notes(&home(noon)));
}

#[test]
fn a_replay_starts_after_the_last_choice_already_learned() {
  let world = months(60);
  let noon = at(0, 12.0);
  let whole = Engine::replay(&world.facts(noon), Weights::default(), 0);
  let past = World {
    listens: world.listens[..500].to_vec(),
    ..world.clone()
  };
  let half = Engine::replay(&past.facts(noon), Weights::default(), 0);
  let learned = half.weights().learned;
  assert!(world.listens[..500].iter().any(|l| l.start.ms == learned));
  let caught_up = Engine::replay(&world.facts(noon), half.weights().clone(), learned);
  assert_eq!(caught_up.weights(), whole.weights());
  let again = whole.weights();
  let nothing_new = Engine::replay(&world.facts(noon), again.clone(), again.learned);
  assert_eq!(nothing_new.weights(), again);
  assert_eq!(
    Engine::rebuild(&world.facts(noon), again.clone()).weights(),
    again
  );
}

#[test]
fn only_the_last_three_thousand_choices_are_replayed() {
  let mut world = months(300);
  for listen in &mut world.listens {
    listen.picked = true;
  }
  let noon = at(0, 12.0);
  // Read from the memory and from the disk: each listen comes twice.
  let mut twice = world.clone();
  twice.listens.extend(world.listens.iter().cloned());
  let last = world.listens[world.listens.len() - 3000].start.ms;
  let whole = Engine::replay(&twice.facts(noon), Weights::default(), 0);
  let recent = Engine::replay(&world.facts(noon), Weights::default(), last - 1);
  assert_eq!(whole.weights(), recent.weights());
  let more = Engine::replay(&world.facts(noon), Weights::default(), last);
  assert_ne!(whole.weights(), more.weights());
}

#[test]
fn what_nobody_asked_for_teaches_nothing() {
  let world = months(40);
  let noon = at(0, 12.0);
  let mut engine = world.engine(noon);
  let chosen = listen("s1", noon);
  let of = |origin| Listen {
    origin,
    ..chosen.clone()
  };
  for (what, listen) in [
    (
      "chained",
      Listen {
        picked: false,
        ..chosen.clone()
      },
    ),
    (
      "a guessed date",
      Listen {
        estimated: true,
        ..chosen.clone()
      },
    ),
    (
      "the sound off",
      Listen {
        muted: true,
        ..chosen.clone()
      },
    ),
    (
      "left at once",
      Listen {
        heard: Some(9),
        ..chosen.clone()
      },
    ),
    ("a jam", of(Origin::Jam)),
    ("a row no longer known", of(Origin::Now)),
    ("for you", of(Origin::ForYou)),
    ("a mix", of(Origin::Mix)),
    ("a radio", of(Origin::Radio)),
    ("autoplay", of(Origin::Autoplay)),
    (
      "a song never heard",
      Listen {
        song: id("unknown"),
        ..chosen.clone()
      },
    ),
    ("already in the log", world.listens[600].clone()),
  ] {
    assert!(!engine.lesson(&listen, &[]), "{what}");
    assert_eq!(engine.weights(), &Weights::default(), "{what}");
  }
  let unsaid = Listen {
    heard: None,
    ..chosen
  };
  assert!(engine.lesson(&unsaid, &[]));
  assert_eq!(engine.weights().learned, noon.ms);
}

#[test]
fn too_few_songs_teach_nothing() {
  let noon = at(0, 12.0);
  let mut world = World::default();
  for n in 0..17 {
    world.add(&format!("s{n}"));
    world.play(&format!("s{n}"), at(2 + n, 10.0));
  }
  let mut engine = world.engine(noon);
  assert!(engine.lesson(&listen("s1", noon), &[]));
  world.listens.pop();
  let mut engine = world.engine(noon);
  assert!(!engine.lesson(&listen("s1", noon), &[]));
}

#[test]
fn a_choice_in_a_row_is_compared_with_that_row_only() {
  let noon = at(0, 12.0);
  let world = months(60);
  // Songs liked and never heard change no signal of the others.
  let mut wider = world.clone();
  for n in 0..500 {
    wider.add(&format!("liked{n}"));
    wider.liked.push(id(&format!("liked{n}")));
  }
  let mut row: Vec<SongId> = (10..34).map(|n| id(&format!("s{n}"))).collect();
  row.push(id("never heard"));
  let learned = |world: &World, shown: &[SongId]| {
    let mut engine = world.engine(noon);
    let chosen = Listen {
      origin: Origin::Now,
      ..listen("s12", noon)
    };
    let taught = engine.lesson(&chosen, shown);
    (taught, engine.weights().clone())
  };
  let (taught, narrow) = learned(&world, &row);
  assert!(taught);
  assert_eq!(narrow, learned(&wider, &row).1);
  assert!(!learned(&world, &row[..10]).0, "too short a row");
  let outside = |world: &World| {
    let mut engine = world.engine(noon);
    engine.learn(&id("s12"), &[], &home(noon));
    engine.weights().clone()
  };
  assert_ne!(outside(&world), outside(&wider));
  assert_ne!(outside(&world), narrow);
}

#[test]
fn the_first_song_of_a_session_teaches_home_and_the_others_what_follows() {
  let world = months(60);
  let noon = at(0, 12.0);
  let mut engine = world.engine(noon);
  let start = Weights::default();
  let moved = |engine: &Engine, usage| {
    Signal::ALL
      .iter()
      .any(|&s| engine.weights().get(s, usage) != start.get(s, usage))
  };
  assert!(engine.session(noon).is_empty());
  let first = listen("s1", noon);
  assert!(engine.lesson(&first, &[]));
  engine.hear(&first);
  assert!(moved(&engine, Usage::Home) && !moved(&engine, Usage::Next));
  let next = listen("s2", at(0, 12.1));
  assert_eq!(engine.session(next.start), [id("s1")]);
  assert!(engine.lesson(&next, &[]));
  engine.hear(&next);
  assert!(moved(&engine, Usage::Next));
  // Half an hour of silence after its 200 seconds.
  let over = Moment {
    ms: next.start.ms + 200_000 + HOUR / 2,
    ..noon
  };
  assert_eq!(engine.session(over).len(), 2);
  let over = Moment {
    ms: over.ms + 1,
    ..over
  };
  assert!(engine.session(over).is_empty());
  // The same after a restart.
  let mut heard = world;
  heard.listens.extend([first, next.clone()]);
  assert_eq!(heard.engine(at(0, 12.2)).session(next.start).len(), 2);
}

#[test]
fn a_choice_made_on_another_device_says_nothing_of_the_habits_of_this_one() {
  let mut world = months(60);
  let phone = Device {
    id: DeviceId(9),
    kind: DeviceKind::Phone,
  };
  for (n, listen) in world.listens.iter_mut().enumerate() {
    if n / 8 % 2 == 0 {
      listen.device = phone;
    }
  }
  let mut engine = world.engine(at(0, 12.0));
  let start = Weights::default();
  let device = |engine: &Engine| engine.weights().get(Signal::Device, Usage::Home);
  for n in 0..200 {
    let there = Listen {
      device: phone,
      ..listen(&format!("s{}", n % 5), at(0, 12.0 + f64::from(n)))
    };
    assert!(engine.lesson(&there, &[]));
  }
  assert_ne!(engine.weights(), &start);
  assert_eq!(device(&engine), start.get(Signal::Device, Usage::Home));
  assert_eq!(HERE.id, DeviceId(1));
}

#[test]
fn ten_thousand_absurd_choices_leave_weights_that_are_numbers_within_bounds() {
  let world = months(60);
  let noon = at(0, 12.0);
  let mut engine = world.engine(noon);
  // The song the engine rates last, always; then the best one, always.
  for round in 0..2 {
    let notes = engine.notes(&home(noon));
    let absurd = if round == 0 {
      notes.last().unwrap().0.clone()
    } else {
      notes[0].0.clone()
    };
    for n in 0..5000 {
      let session = [id("s3")];
      let when = Moment {
        ms: noon.ms + n,
        ..noon
      };
      let now = Now {
        session: if n % 2 == 0 { &[] } else { &session },
        usage: if n % 2 == 0 { Usage::Home } else { Usage::Next },
        ..home(when)
      };
      engine.learn(&absurd, &[], &now);
    }
    assert!(weights(&engine).iter().all(|w| (-5.0..=5.0).contains(w)));
    assert!(engine.notes(&home(noon)).iter().all(|n| n.1.is_finite()));
  }
  for start in [i64::MIN, 0, i64::MAX] {
    let when = Moment {
      ms: start,
      offset_minutes: 0,
    };
    engine.learn(&id("s1"), &[], &home(when));
    engine.lesson(&listen("s1", when), &[]);
  }
  assert!(weights(&engine).iter().all(|w| (-5.0..=5.0).contains(w)));
}

/// Two months of regular favourites, then someone who only wants what they have just discovered.
#[test]
fn a_change_of_taste_is_followed_faster_than_with_fixed_weights() {
  let mut world = World::default();
  let mut below = draws(77);
  for n in 0..200 {
    world.add(&format!("old{n}"));
    world.add(&format!("new{n}"));
  }
  for day in (31..=90).rev() {
    for n in 0..12 {
      let top = below(40) + 1;
      let key = format!("old{}", below(top));
      world.play(&key, at(day, 9.0 + f64::from(n)));
    }
  }
  // Each new song is asked for again a few times over some days, then left for another.
  for day in (1..=30).rev() {
    for n in 0..12 {
      let key = format!("new{}", (30 - day as usize) * 2 + below(8));
      world.play(&key, at(day, 9.0 + f64::from(n)));
    }
  }
  let noon = at(0, 12.0);
  let learns = Engine::replay(&world.facts(noon), Weights::default(), 0);
  let fixed = world.engine(noon);
  let wanted: Vec<SongId> = (60..68).map(|n| id(&format!("new{n}"))).collect();
  let place = |engine: &Engine| {
    let notes = engine.notes(&home(noon));
    let of = |song: &SongId| notes.iter().position(|n| n.0 == *song);
    wanted.iter().filter_map(of).sum::<usize>()
  };
  let (learned, kept) = (place(&learns), place(&fixed));
  println!("places of the wanted songs: {learned} learned, {kept} fixed");
  assert!(learned < kept, "{learned} against {kept}");
}
