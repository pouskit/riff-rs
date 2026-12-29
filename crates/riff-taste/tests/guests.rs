//! Songs proposed by the account: their order, the gate, and the caps of a world never heard on this device.

mod support;

use riff_taste::{Device, DeviceId, DeviceKind, Listen, Now, Page, Pick, SongId, Why};
use support::{HERE, World, at, home, id, listen, song};

const PHONE: Device = Device {
  id: DeviceId(2),
  kind: DeviceKind::Other,
};

fn ids(picks: &[Pick]) -> Vec<&str> {
  picks.iter().map(|pick| pick.song.as_str()).collect()
}

fn offered(keys: &[&str]) -> Vec<SongId> {
  keys.iter().map(|key| id(key)).collect()
}

/// Songs `a` to `f`, each of an artist of its own, never heard.
fn proposals() -> World {
  let mut world = World::default();
  for key in ["a", "b", "c", "d", "e", "f"] {
    world.add(key);
  }
  world
}

#[test]
fn the_order_of_the_account_holds_until_an_artist_is_known() {
  let mut world = proposals();
  let noon = at(0, 12.0);
  let all = offered(&["a", "b", "c", "d"]);
  let picks = world.engine(noon).guests(&home(noon), &all, 3);
  assert_eq!(ids(&picks), ["a", "b", "c"]);
  assert!(picks.iter().all(|pick| pick.why == Why::Guest));

  world.songs.push(song("other", "Other", "Artist d", 200));
  for day in 1..20 {
    world.play("other", at(day, 9.0));
  }
  let picks = world.engine(noon).guests(&home(noon), &all, 3);
  assert_eq!(ids(&picks)[0], "d", "{:?}", ids(&picks));
}

#[test]
fn a_refused_hidden_or_just_heard_song_and_an_unknown_one_stay_out() {
  let mut world = proposals();
  let noon = at(0, 12.0);
  world.refused = offered(&["a"]);
  world.play("d", at(0, 11.9));
  let hidden = offered(&["b"]);
  let engine = world.engine(noon);
  let now = Now {
    hidden: &hidden,
    ..home(noon)
  };
  let all = offered(&["a", "b", "nobody", "c", "d", "c", "e"]);
  assert_eq!(ids(&engine.guests(&now, &all, 24)), ["c", "e"]);
  assert_eq!(engine.guests(&now, &offered(&["nobody"]), 24), []);
  assert_eq!(engine.guests(&now, &all, 0), []);
}

/// `count` songs of one genre, one artist for four, each page listing all the others: one world.
fn genre(world: &mut World, name: &str, count: usize) -> Vec<String> {
  let keys: Vec<String> = (0..count).map(|n| format!("{name}{n:02}")).collect();
  for (n, key) in keys.iter().enumerate() {
    let artist = format!("Artist {name} {}", n / 4);
    world.songs.push(song(key, key, &artist, 200));
    let found = (1..count).map(|step| id(&keys[(n + step) % count]));
    world.pages.extend(Page::new(id(key), 0, found));
  }
  keys
}

#[test]
fn a_genre_heard_on_the_phone_alone_does_not_take_the_places_of_this_computer() {
  let mut world = World::default();
  let rap = genre(&mut world, "rap", 24);
  let beats = genre(&mut world, "beat", 24);
  for n in 0..200 {
    let start = at(1 + n / 10, 8.0 + (n % 10) as f64);
    world.listens.push(Listen {
      device: HERE,
      ..listen(&beats[n as usize % 16], start)
    });
    world.listens.push(Listen {
      device: PHONE,
      ..listen(&rap[n as usize % 16], at(1 + n / 10, 18.0))
    });
  }
  // Never heard, of artists of each genre: the first proposed are rap.
  let proposed: Vec<SongId> = rap[16..]
    .iter()
    .chain(&beats[16..])
    .map(|key| id(key))
    .collect();
  let noon = at(0, 12.0);
  let picks = world.engine(noon).guests(&home(noon), &proposed, 16);
  let of = |name: &str| {
    ids(&picks)
      .iter()
      .filter(|key| key.starts_with(name))
      .count()
  };
  assert!(of("rap") <= 1, "{:?}", ids(&picks));
  // Two artists never heard, three places each.
  assert_eq!(of("beat"), 6, "{:?}", ids(&picks));
}
