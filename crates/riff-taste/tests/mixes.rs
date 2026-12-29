//! The mixes of the home: who is served first, what each holds, and the one per world.

mod support;

use riff_taste::{
  Device, DeviceId, DeviceKind, Listen, Mixes, Moment, Now, Page, Pick, Usage, Why, WorldMix,
};
use std::collections::BTreeSet;
use support::{World, at, home, id, listen, song};

const PLACES: usize = 20;
const PHONE: Device = Device {
  id: DeviceId(2),
  kind: DeviceKind::Phone,
};

fn names(picks: &[Pick]) -> BTreeSet<String> {
  picks.iter().map(|p| p.song.to_string()).collect()
}

/// Every mix, the moment first.
fn all(mixes: &Mixes) -> Vec<&[Pick]> {
  let mut all = vec![&mixes.moment[..], &mixes.repeat[..], &mixes.again[..]];
  all.extend(mixes.worlds.iter().map(|world| &world.picks[..]));
  all
}

fn mixes(world: &World, now: &Now) -> Mixes {
  world.engine(now.at).mixes(now, PLACES)
}

/// `count` songs named `prefix` and a number, each heard at `hour` on each of these days.
fn heard(world: &mut World, prefix: &str, count: usize, hour: f64, days: &[i64]) -> Vec<String> {
  (0..count)
    .map(|n| {
      let key = format!("{prefix}{n:03}");
      world.add(&key);
      for &day in days {
        world.play(&key, at(day, hour + n as f64 * 0.01));
      }
      key
    })
    .collect()
}

/// Morning songs and evening ones, all heard lately and often enough to be on repeat, and old favourites.
fn listener() -> World {
  let mut world = World::default();
  heard(&mut world, "morning", 30, 8.0, &[1, 2, 3]);
  heard(&mut world, "evening", 30, 20.0, &[1, 2, 3]);
  heard(&mut world, "old", 30, 15.0, &[60, 61, 62, 63, 64, 65]);
  world
}

#[test]
fn each_mix_holds_what_its_name_says() {
  let world = listener();
  let now = home(at(0, 8.0));
  let mixes = mixes(&world, &now);
  assert_eq!(mixes.moment.len(), PLACES);
  assert!(
    mixes
      .moment
      .iter()
      .all(|p| p.song.as_str().starts_with("morning"))
  );
  // The morning mix is served first: what is on repeat is what it left.
  assert_eq!(mixes.repeat.len(), PLACES);
  let lately = |p: &Pick| !p.song.as_str().starts_with("old");
  assert!(mixes.repeat.iter().all(lately));
  assert!(names(&mixes.moment).is_disjoint(&names(&mixes.repeat)));
  assert_eq!(mixes.again.len(), PLACES);
  assert!(
    mixes
      .again
      .iter()
      .all(|p| p.song.as_str().starts_with("old"))
  );
}

#[test]
fn no_song_is_in_two_mixes_of_a_library_large_enough() {
  let world = listener();
  let mixes = mixes(&world, &home(at(0, 8.0)));
  let served: usize = all(&mixes).iter().map(|mix| mix.len()).sum();
  let distinct: BTreeSet<String> = all(&mixes).into_iter().flat_map(names).collect();
  assert_eq!(served, distinct.len());
  for mix in all(&mixes) {
    assert!(mix.is_empty() || mix.len() >= 8, "{}", mix.len());
  }
}

#[test]
fn a_small_library_repeats_songs_but_never_the_hidden_ones() {
  let mut world = World::default();
  heard(&mut world, "morning", 20, 8.0, &[1, 2, 3]);
  heard(&mut world, "evening", 20, 20.0, &[20, 21]);
  let hidden: Vec<_> = (0..4).map(|n| id(&format!("morning{n:03}"))).collect();
  let now = Now {
    hidden: &hidden,
    ..home(at(0, 8.0))
  };
  let mixes = mixes(&world, &now);
  assert!(!names(&mixes.moment).is_disjoint(&names(&mixes.repeat)));
  for mix in all(&mixes) {
    assert!(mix.iter().all(|p| !hidden.contains(&p.song)));
  }
}

#[test]
fn a_mix_too_short_is_empty_and_frees_its_songs() {
  let mut world = World::default();
  // Seven morning songs are too few for the morning; sixty others make the library large.
  heard(&mut world, "morning", 7, 8.0, &[1, 2, 3]);
  heard(&mut world, "evening", 60, 20.0, &[1, 2, 3]);
  let hidden: Vec<_> = (0..53).map(|n| id(&format!("evening{n:03}"))).collect();
  let now = Now {
    hidden: &hidden,
    ..home(at(0, 8.0))
  };
  let mixes = mixes(&world, &now);
  assert!(mixes.moment.is_empty());
  assert_eq!(mixes.repeat.len(), 14, "the morning songs too");
}

#[test]
fn christmas_songs_are_never_to_be_heard_again_even_in_december() {
  // Monday 2026-06-01 plus 200 days: the middle of December.
  let now = home(at(-200, 12.0));
  let mut world = World::default();
  heard(&mut world, "old", 20, 15.0, &[-100, -101, -102, -103, -104]);
  for n in 0..10 {
    let key = format!("xmas{n}");
    world
      .songs
      .push(song(&key, &format!("Christmas Bells {n}"), &key, 200));
    for day in -105..-99 {
      world.play(&key, at(day, 18.0));
    }
    world.liked.push(id(&key));
  }
  let mixes = mixes(&world, &now);
  assert_eq!(mixes.again.len(), 20);
  assert!(
    mixes
      .again
      .iter()
      .all(|p| p.song.as_str().starts_with("old"))
  );
}

#[test]
fn what_is_heard_again_was_loved_and_left() {
  let mut world = World::default();
  heard(&mut world, "loved", 10, 15.0, &[60, 61, 62, 63, 64]);
  // Four listens are not enough, unless liked.
  heard(&mut world, "tried", 10, 15.0, &[60, 61]);
  let liked = heard(&mut world, "liked", 10, 15.0, &[90]);
  world.liked = liked.iter().map(|key| id(key)).collect();
  // Heard three weeks ago: not left.
  heard(&mut world, "recent", 10, 15.0, &[20, 61, 62, 63, 64]);
  let mixes = mixes(&world, &home(at(0, 12.0)));
  assert_eq!(mixes.again.len(), 20);
  let fits = |p: &Pick| {
    let key = p.song.as_str();
    key.starts_with("loved") || key.starts_with("liked")
  };
  assert!(mixes.again.iter().all(fits), "{:?}", names(&mixes.again));
}

#[test]
fn an_empty_log_gives_no_mix() {
  let mut world = World::default();
  let now = home(at(0, 12.0));
  assert_eq!(mixes(&world, &now), Mixes::default());
  for n in 0..30 {
    world.add(&format!("never{n}"));
    world.liked.push(id(&format!("never{n}")));
  }
  let mixes = mixes(&world, &now);
  assert!(mixes.moment.is_empty() && mixes.repeat.is_empty() && mixes.worlds.is_empty());
}

#[test]
fn the_same_question_gets_the_same_mixes_and_a_refresh_draws_again() {
  let world = listener();
  let now = home(at(0, 8.0));
  let engine = world.engine(now.at);
  let first = engine.mixes(&now, PLACES);
  assert_eq!(engine.mixes(&now, PLACES), first);
  assert_eq!(world.engine(now.at).mixes(&now, PLACES), first);
  let again = Now {
    refreshes: 1,
    ..now
  };
  assert_ne!(engine.mixes(&again, PLACES), first);
  // The current song and the session say nothing of the mixes of the day.
  let session = [id("evening001")];
  let playing = Now {
    session: &session,
    usage: Usage::Next,
    ..now
  };
  assert_eq!(engine.mixes(&playing, PLACES), first);
}

/// `count` songs of one genre, one artist for four, each page listing songs of the genre, heard or not.
fn genre(world: &mut World, name: &str, count: usize, lyrics: bool) -> Vec<String> {
  let keys: Vec<String> = (0..count).map(|n| format!("{name}{n:03}")).collect();
  for (n, key) in keys.iter().enumerate() {
    let artist = format!("Artist {name} {}", n / 4);
    let mut one = song(key, key, &artist, 200);
    one.lyrics = Some(lyrics);
    world.songs.push(one);
    let near = (1..6).map(|step| id(&keys[(n + step) % count]));
    let new = (0..2).map(|i| id(&format!("{name}-new{:03}", (n * 2 + i) % count)));
    world.pages.extend(Page::new(id(key), 0, near.chain(new)));
  }
  for n in 0..count {
    let key = format!("{name}-new{n:03}");
    let mut one = song(&key, &key, &format!("Guest {name} {}", n / 4), 200);
    one.lyrics = Some(lyrics);
    world.songs.push(one);
  }
  keys
}

fn play_on(world: &mut World, device: Device, keys: &[String], times: usize) {
  for time in 0..times {
    for (n, key) in keys.iter().enumerate() {
      let start = at(2 + time as i64 * 2, 9.0 + n as f64 * 0.06);
      world.listens.push(Listen {
        device,
        ..listen(key, start)
      });
    }
  }
}

/// Rap on the phone above all, beats on this computer.
fn computer_of_beats() -> World {
  let mut world = World::default();
  let rap = genre(&mut world, "rap", 40, true);
  let beats = genre(&mut world, "beat", 40, false);
  play_on(&mut world, PHONE, &rap, 6);
  play_on(&mut world, support::HERE, &beats, 4);
  // The worlds are made of the days before the latest one.
  world.add("yesterday");
  world.play("yesterday", at(1, 23.0));
  world
}

fn of<'a>(mix: &'a WorldMix, prefix: &str) -> Vec<&'a Pick> {
  let picks = mix.picks.iter();
  picks
    .filter(|p| p.song.as_str().starts_with(prefix))
    .collect()
}

#[test]
fn each_world_has_a_mix_the_first_being_that_of_this_computer() {
  let world = computer_of_beats();
  let now = home(at(0, 12.0));
  let found = mixes(&world, &now);
  assert_eq!(found.worlds.len(), 2);
  let [beats, rap] = &found.worlds[..] else {
    panic!("two worlds");
  };
  for (mix, prefix, without_lyrics) in [(beats, "beat", true), (rap, "rap", false)] {
    assert_eq!(of(mix, prefix).len(), mix.picks.len(), "{prefix} only");
    assert!(mix.picks.len() >= 8);
    assert_eq!(mix.beats, without_lyrics);
    assert!(mix.members.len() >= 16, "{}", mix.members.len());
    assert!(mix.members.iter().all(|m| m.as_str().starts_with(prefix)));
    // New songs among the known ones.
    let new = mix.picks.iter().filter(|p| matches!(p.why, Why::Beside(_)));
    let new = new.count();
    assert!((1..mix.picks.len()).contains(&new), "{new}");
  }
}

#[test]
fn the_members_of_a_world_are_the_most_heard_first() {
  let mut world = computer_of_beats();
  for day in 0..5 {
    world.play("beat007", at(3 + day, 18.0));
  }
  let found = mixes(&world, &home(at(0, 12.0)));
  let beats = found.worlds.iter().find(|w| w.beats).unwrap();
  assert_eq!(beats.members[0], id("beat007"));
}

#[test]
fn hidden_songs_are_in_no_mix() {
  let world = computer_of_beats();
  let hidden: Vec<_> = (0..20)
    .flat_map(|n| [id(&format!("beat{n:03}")), id(&format!("beat-new{n:03}"))])
    .collect();
  let now = Now {
    hidden: &hidden,
    ..home(at(0, 12.0))
  };
  let found = mixes(&world, &now);
  for mix in all(&found) {
    assert!(mix.iter().all(|p| !hidden.contains(&p.song)));
  }
}

#[test]
fn six_worlds_at_most() {
  let mut world = World::default();
  for n in 0..8 {
    let keys = genre(&mut world, &format!("g{n}x"), 24, true);
    // Days of its own: genres of one session would make one world.
    for (i, key) in keys.iter().enumerate() {
      for time in 0..3 {
        world.play(key, at(2 + n + time * 8, 9.0 + i as f64 * 0.06));
      }
    }
  }
  let found = mixes(&world, &home(at(0, 12.0)));
  assert_eq!(found.worlds.len(), 6);
}

#[test]
fn a_question_at_the_start_of_the_listening_has_no_panic_for_zero_places() {
  let world = listener();
  let now = home(Moment {
    ms: 0,
    offset_minutes: 0,
  });
  let engine = world.engine(at(0, 8.0));
  assert_eq!(engine.mixes(&now, 0), Mixes::default());
  let _ = engine.mixes(&now, PLACES);
}

#[test]
fn the_new_songs_are_spread_over_the_list() {
  assert_eq!(
    riff_taste::spread(vec![1, 2, 3, 4], vec![8, 9]),
    [1, 2, 8, 3, 4, 9]
  );
  assert_eq!(riff_taste::spread(vec![1], vec![8, 9]), [1, 8, 9]);
  assert_eq!(riff_taste::spread(Vec::<u8>::new(), vec![8]), [8]);
  assert_eq!(riff_taste::spread(vec![1], Vec::new()), [1]);
}
