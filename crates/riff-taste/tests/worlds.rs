//! The groups of songs listened to together: who lands in which, what each takes of a list on each device.

mod support;

use riff_taste::{
  Device, DeviceId, DeviceKind, Engine, Listen, Moment, Now, Page, Pick, Usage, Weights,
};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use support::{HERE, World, at, home, id, listen, song};

const PHONE: Device = Device {
  id: DeviceId(2),
  kind: DeviceKind::Phone,
};
const PLACES: usize = 24;
const SEEDS: u32 = 12;

fn noon() -> Moment {
  at(0, 12.0)
}

/// One listen yesterday: the worlds are made of the days before the latest one, here all the others.
fn close(world: &mut World) {
  world.add("yesterday");
  world.play("yesterday", at(1, 23.0));
}

/// The world of each known song.
fn worlds(engine: &Engine) -> BTreeMap<String, u32> {
  engine
    .known(&home(noon()), 100_000)
    .into_iter()
    .map(|p| (p.song.as_str().to_string(), p.world.0))
    .collect()
}

fn of_prefix(map: &BTreeMap<String, u32>, prefix: &str) -> BTreeSet<u32> {
  map
    .iter()
    .filter(|(key, _)| key.starts_with(prefix))
    .map(|(_, &world)| world)
    .collect()
}

/// Numbers below `n`, the same for the same seed.
fn draws(mut seed: u64) -> impl FnMut(u64) -> u64 {
  move |n| {
    seed ^= seed << 13;
    seed ^= seed >> 7;
    seed ^= seed << 17;
    seed % n
  }
}

/// Songs played one after the other, in one session.
fn session(world: &mut World, keys: &[String], day: i64, hour: f64) {
  for (i, key) in keys.iter().enumerate() {
    world.play(key, at(day, hour + i as f64 * 0.06));
  }
}

/// `count` songs named `name` and a number, one artist for four, each page listing ten of the `2 count` songs
/// found around this genre.
fn genre(world: &mut World, name: &str, count: usize) -> Vec<String> {
  let seed = name.bytes().fold(1, |h, b| h * 257 + u64::from(b));
  let mut below = draws(seed);
  (0..count)
    .map(|n| {
      let key = format!("{name}{n:03}");
      let artist = format!("Artist {name} {}", n / 4);
      world.songs.push(song(&key, &key, &artist, 200));
      let found: Vec<_> = (0..10)
        .map(|_| id(&format!("{name}-near{}", below(2 * count as u64))))
        .collect();
      world.pages.extend(Page::new(id(&key), 0, found));
      key
    })
    .collect()
}

/// `plays` listens of each device, spread evenly over the songs, an hour apart so that none links two songs.
fn spread(world: &mut World, device: Device, plays: &[(&[String], usize)]) {
  let mut queue: Vec<&String> = plays
    .iter()
    .flat_map(|&(keys, count)| keys.iter().cycle().take(count))
    .collect();
  let mut below = draws(0x9E37_79B9_7F4A_7C15 ^ device.id.0);
  for i in (1..queue.len()).rev() {
    queue.swap(i, below(i as u64 + 1) as usize);
  }
  for (n, key) in queue.into_iter().enumerate() {
    let start = at(1 + (n / 14) as i64, 8.0 + (n % 14) as f64);
    world.listens.push(Listen {
      device,
      ..listen(key, start)
    });
  }
}

/// On the computer: rap 15 %, beats 62 %, film 18 %, funk 5 %. On the phone: rap 95 %, funk 5 %.
fn two_devices() -> World {
  let mut world = World::default();
  let rap = genre(&mut world, "rap", 100);
  let beats = genre(&mut world, "beat", 124);
  let film = genre(&mut world, "film", 36);
  let funk = genre(&mut world, "funk", 12);
  spread(
    &mut world,
    HERE,
    &[(&rap, 60), (&beats, 248), (&film, 72), (&funk, 20)],
  );
  spread(&mut world, PHONE, &[(&rap, 380), (&funk, 20)]);
  world
}

fn engine_on(world: &World, device: Device) -> Engine {
  let mut facts = world.facts(noon());
  facts.device = device.id;
  Engine::rebuild(&facts, Weights::default())
}

fn count(picks: &[Pick], prefix: &str) -> usize {
  picks
    .iter()
    .filter(|p| p.song.as_str().starts_with(prefix))
    .count()
}

#[test]
fn each_device_gets_the_genres_it_listens_to() {
  let world = two_devices();
  for (device, shares) in [
    (
      HERE,
      [("rap", 15.0), ("beat", 62.0), ("film", 18.0), ("funk", 5.0)],
    ),
    (
      PHONE,
      [("rap", 95.0), ("beat", 0.0), ("film", 0.0), ("funk", 5.0)],
    ),
  ] {
    let engine = engine_on(&world, device);
    let map = worlds(&engine);
    let mut named = BTreeSet::new();
    for (name, _) in shares {
      let of = of_prefix(&map, name);
      assert!(of.iter().all(|&w| w != 0), "{name}: {of:?}");
      assert!(of.iter().all(|&w| named.insert(w)), "{name} shares a world");
    }
    let lists: Vec<_> = (0..SEEDS)
      .map(|refreshes| {
        let now = Now {
          refreshes,
          ..home(noon())
        };
        engine.known(&now, PLACES)
      })
      .collect();
    for (name, share) in shares {
      let taken: usize = lists.iter().map(|l| count(l, name)).sum();
      let got = 100.0 * taken as f64 / (PLACES as f64 * f64::from(SEEDS));
      println!("{:?} {name}: {got:.1} % for {share} %", device.kind);
      assert!((got - share).abs() < 10.0, "{name}: {got} for {share}");
      let most = lists.iter().map(|l| count(l, name)).max().unwrap();
      if share == 0.0 {
        assert!(most <= 1, "{name} never heard here takes {most} places");
      } else if share <= 5.0 {
        assert!(most <= 3, "{name} takes {most} places");
      }
    }
  }
}

#[test]
fn the_world_of_the_current_song_has_no_cap() {
  let world = two_devices();
  let engine = engine_on(&world, HERE);
  let session = [id("funk000")];
  let now = Now {
    usage: Usage::Next,
    session: &session,
    ..home(noon())
  };
  let funk = count(&engine.known(&now, PLACES), "funk");
  assert!(funk > 3, "{funk}");
}

#[derive(Deserialize)]
struct Seen {
  genre: String,
  seed: String,
  lyrics: bool,
  neighbours: Vec<Neighbour>,
}

#[derive(Deserialize)]
struct Neighbour {
  id: String,
}

#[test]
fn eight_real_pages_make_one_world_for_each_genre() {
  let pages: Vec<Seen> = serde_json::from_str(include_str!("fixtures/pages.json")).unwrap();
  assert_eq!(pages.len(), 8);
  let mut world = World::default();
  let mut keys = BTreeSet::new();
  let mut genres: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
  for page in &pages {
    let near = page.neighbours.iter().map(|n| n.id.as_str());
    for key in std::iter::once(page.seed.as_str()).chain(near.clone()) {
      genres.entry(&page.genre).or_default().insert(key);
      if keys.insert(key) {
        world.add(key);
      }
    }
    let seed = world.songs.iter_mut().find(|s| s.id == id(&page.seed));
    seed.unwrap().lyrics = Some(page.lyrics);
    world
      .pages
      .extend(Page::new(id(&page.seed), 0, near.map(id)));
  }
  for (n, key) in keys.iter().enumerate() {
    world.play(key, at(2 + (n / 14) as i64, 8.0 + (n % 14) as f64));
  }
  close(&mut world);
  let map = worlds(&world.engine(noon()));
  let mut taken = BTreeSet::new();
  for (name, songs) in &genres {
    let of: BTreeSet<u32> = songs.iter().map(|&key| map[key]).collect();
    assert!(!of.contains(&0), "{name}: {of:?}");
    assert!(of.iter().all(|&w| taken.insert(w)), "{name} shares a world");
  }
  assert_eq!(genres.len(), 4);
  // Two beats listed beside one, with nothing in common but what the whole graph says.
  let others: BTreeSet<&str> = pages[1..]
    .iter()
    .flat_map(|p| p.neighbours.iter().map(|n| n.id.as_str()))
    .collect();
  let alone: Vec<&str> = pages[0]
    .neighbours
    .iter()
    .map(|n| n.id.as_str())
    .filter(|&n| n != pages[0].seed && !others.contains(n))
    .take(2)
    .collect();
  assert_eq!(map[alone[0]], map[alone[1]]);
}

#[test]
fn the_same_log_in_any_order_gives_the_same_numbers_and_lists() {
  let mut world = two_devices();
  let first = world.engine(noon());
  let second = world.engine(noon());
  world.listens.reverse();
  world.songs.reverse();
  world.pages.reverse();
  let turned = world.engine(noon());
  for refreshes in 0..3 {
    let now = Now {
      refreshes,
      ..home(noon())
    };
    let list: Vec<_> = first
      .known(&now, PLACES)
      .into_iter()
      .map(|p| (p.song, p.world))
      .collect();
    for engine in [&second, &turned] {
      let again: Vec<_> = engine
        .known(&now, PLACES)
        .into_iter()
        .map(|p| (p.song, p.world))
        .collect();
      assert_eq!(again, list);
    }
  }
  assert_eq!(worlds(&turned), worlds(&first));
}

#[test]
fn worlds_are_numbered_from_the_most_listened() {
  let engine = engine_on(&two_devices(), HERE);
  let map = worlds(&engine);
  // Over both devices: rap 440 listens, beats 248, film 72, funk 40.
  for (name, number) in [("rap", 1), ("beat", 2), ("film", 3), ("funk", 4)] {
    assert_eq!(of_prefix(&map, name), BTreeSet::from([number]), "{name}");
  }
}

#[test]
fn songs_without_a_page_are_not_all_one_world() {
  let mut world = World::default();
  let keys = |artist: usize| -> Vec<String> { (0..8).map(|n| format!("a{artist}-{n}")).collect() };
  for artist in 0..5 {
    for key in keys(artist) {
      world
        .songs
        .push(song(&key, &key, &format!("Artist {artist}"), 200));
    }
  }
  for day in 1..11 {
    for artist in 0..5 {
      session(&mut world, &keys(artist), day, 8.0 + 2.0 * artist as f64);
    }
  }
  // One evening where everything is mixed.
  let mixed: Vec<String> = (0..40).map(|n| format!("a{}-{}", n % 5, n / 5)).collect();
  session(&mut world, &mixed, 11, 18.0);
  let map = worlds(&world.engine(noon()));
  assert_eq!(map.len(), 40);
  let of: BTreeSet<u32> = (0..5).map(|a| map[&format!("a{a}-0")]).collect();
  assert_eq!(of.len(), 5, "{map:?}");
  assert!(!of.contains(&0));
}

#[test]
fn a_chain_of_pages_does_not_join_its_ends() {
  let mut world = World::default();
  let key = |n: usize| format!("c{n:02}");
  for n in 0..40 {
    world.add(&key(n));
    world
      .pages
      .extend(Page::new(id(&key(n)), 0, [id(&key(n + 1))]));
    world.play(&key(n), at(2 + (n % 9) as i64, 8.0 + (n / 9) as f64));
  }
  close(&mut world);
  let map = worlds(&world.engine(noon()));
  assert_ne!(map[&key(0)], map[&key(39)]);
  let of = of_prefix(&map, "c");
  assert!(of.len() > 3 && !of.contains(&0), "{of:?}");
}

#[test]
fn one_evening_of_a_new_genre_stays_apart() {
  let mut world = two_devices();
  let before = worlds(&world.engine(noon()));
  let new = genre(&mut world, "new", 12);
  session(&mut world, &new, 2, 22.5);
  let after = worlds(&world.engine(noon()));
  assert_eq!(of_prefix(&after, "new"), BTreeSet::from([0]));
  for (key, number) in &before {
    assert_eq!(after[key], *number, "{key}");
  }
  // Liked, it is a world of its own.
  world.liked.push(id("new000"));
  let liked = worlds(&world.engine(noon()));
  assert!(!of_prefix(&liked, "new").contains(&0), "{liked:?}");
}

#[test]
fn songs_discovered_these_last_days_are_not_capped() {
  let mut world = two_devices();
  let new: Vec<String> = (0..8).map(|n| format!("fresh{n}")).collect();
  for key in &new {
    world.add(key);
    for hour in [9.0, 13.0, 18.0] {
      world.play(key, at(1, hour));
    }
  }
  let engine = world.engine(noon());
  assert_eq!(
    of_prefix(&worlds(&engine), "fresh"),
    BTreeSet::from([0]),
    "one day makes no world"
  );
  let list = engine.known(&home(noon()), PLACES);
  assert!(count(&list, "fresh") >= 6, "{list:?}");
}

#[test]
fn a_passion_of_these_last_days_is_not_held_to_its_share_of_the_month() {
  let mut world = two_devices();
  // Funk, 5 % of the month here, fills the evenings of the last three days.
  for day in 1..4 {
    let funk: Vec<String> = (0..12).map(|n| format!("funk{n:03}")).collect();
    session(&mut world, &funk, day, 22.5);
  }
  let engine = engine_on(&world, HERE);
  let funk = count(&engine.known(&home(noon()), PLACES), "funk");
  assert!(funk >= 5, "{funk}");
}

#[test]
fn a_song_told_during_the_day_takes_the_world_of_its_artist() {
  let world = two_devices();
  let mut engine = world.engine(noon());
  let funk = worlds(&engine)["funk000"];
  engine.meet(&song("late", "Late", "Artist funk 0", 200));
  engine.hear(&listen("late", at(1, 23.5)));
  assert_eq!(worlds(&engine)["late"], funk);
}

#[test]
fn small_groups_of_beats_make_one_world() {
  let groups = |lyrics: Option<bool>| {
    let mut world = World::default();
    for group in ["x", "y"] {
      let keys: Vec<String> = (0..3).map(|n| format!("{group}{n}")).collect();
      for key in &keys {
        let mut one = song(key, key, &format!("Artist {group}"), 200);
        one.lyrics = lyrics;
        world.songs.push(one);
      }
      for day in 1..5 {
        let hour = if group == "x" { 9.0 } else { 15.0 };
        session(&mut world, &keys, day, hour);
      }
    }
    let map = worlds(&world.engine(noon()));
    (map["x0"], map["y0"])
  };
  let (x, y) = groups(Some(false));
  assert!(x == y && x != 0, "{x} {y}");
  for lyrics in [None, Some(true)] {
    let (x, y) = groups(lyrics);
    assert!(x != y && x != 0 && y != 0, "{x} {y}");
  }
}

#[test]
fn a_song_never_heard_takes_the_world_that_cites_it_or_that_of_its_artist() {
  let mut world = two_devices();
  // Cited first by two film songs, last by one rap song.
  for (key, rank) in [("film000", 0), ("film001", 0), ("rap000", 10)] {
    let page = world
      .pages
      .iter_mut()
      .find(|p| *p.song() == id(key))
      .unwrap();
    let mut found = page.neighbours().to_vec();
    found.insert(rank, id("between"));
    *page = Page::new(id(key), 0, found).unwrap();
  }
  world.add("between");
  // Cited only by a song that is in no world.
  world.add("lone");
  world.play("lone", at(2, 23.0));
  world
    .pages
    .extend(Page::new(id("lone"), 0, [id("by-artist"), id("nowhere")]));
  world
    .songs
    .push(song("by-artist", "By artist", "Artist funk 0", 200));
  world.add("nowhere");
  let engine = world.engine(noon());
  let map = worlds(&engine);
  let fresh: BTreeMap<String, u32> = engine
    .fresh(&home(noon()), 100_000)
    .into_iter()
    .map(|p| (p.song.as_str().to_string(), p.world.0))
    .collect();
  assert_eq!(map["lone"], 0);
  assert_eq!(fresh["between"], map["film000"]);
  assert_eq!(fresh["by-artist"], map["funk000"]);
  assert_eq!(fresh["nowhere"], 0);
}

#[test]
fn the_worlds_are_made_again_on_a_new_day() {
  let mut world = World::default();
  let old = genre(&mut world, "old", 12);
  let new = genre(&mut world, "new", 12);
  for day in 1..5 {
    session(&mut world, &old, day, 9.0);
  }
  let mut engine = world.engine(noon());
  for day in 1..5 {
    for (i, key) in new.iter().enumerate() {
      engine.hear(&listen(key, at(-day, 9.0 + i as f64 * 0.06)));
    }
  }
  let later = home(at(-6, 12.0));
  let found: BTreeSet<u32> = engine
    .known(&later, 100)
    .into_iter()
    .filter(|p| p.song.as_str().starts_with("new"))
    .map(|p| p.world.0)
    .collect();
  assert!(!found.is_empty() && !found.contains(&0), "{found:?}");
}

#[test]
fn nothing_to_group_breaks_nothing() {
  let empty = World::default();
  let engine = empty.engine(noon());
  assert!(engine.known(&home(noon()), PLACES).is_empty());
  assert!(engine.fresh(&home(noon()), PLACES).is_empty());

  let mut one = World::default();
  one.add("a");
  one.liked.push(id("a"));
  // A page that lists only itself is no page; this one lists itself among others.
  one.pages.extend(Page::new(id("a"), 0, [id("a"), id("b")]));
  let engine = one.engine(noon());
  assert_eq!(worlds(&engine), BTreeMap::from([("a".to_string(), 0)]));

  // Likes and pages, and a year without a listen.
  let mut silent = World::default();
  let songs = genre(&mut silent, "liked", 40);
  silent.liked.extend(songs.iter().map(|k| id(k)));
  let mut engine = silent.engine(noon());
  assert_eq!(engine.known(&home(noon()), PLACES).len(), PLACES);
  assert_eq!(engine.known(&home(at(-400, 12.0)), PLACES).len(), PLACES);
  engine.hear(&listen("liked000", at(-365, 9.0)));
  assert_eq!(engine.known(&home(at(-400, 12.0)), PLACES).len(), PLACES);

  // Listens from long before any clock.
  let mut far = World::default();
  let songs = genre(&mut far, "far", 12);
  for (i, key) in songs.iter().enumerate() {
    far.play(
      key,
      Moment {
        ms: i64::MIN / 2 + i as i64 * 86_400_000,
        offset_minutes: 0,
      },
    );
  }
  assert_eq!(far.engine(noon()).known(&home(noon()), PLACES).len(), 12);
}
