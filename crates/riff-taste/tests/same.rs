//! Which entries are one song.

mod support;

use riff_taste::{Owned, SongId};
use support::{World, at, home, id, song};

fn keys(world: &World) -> Vec<SongId> {
  let noon = at(0, 12.0);
  let notes = world.engine(noon).notes(&home(noon));
  notes.into_iter().map(|n| n.0).collect()
}

/// Two entries of the same artist, each heard once: how many places they take.
fn places(one: (&str, u32), other: (&str, u32)) -> usize {
  let mut world = World {
    songs: vec![
      song("a", one.0, "Mira Vale", one.1),
      song("b", other.0, "Mira Vale", other.1),
    ],
    ..World::default()
  };
  world.play("a", at(3, 10.0));
  world.play("b", at(2, 10.0));
  keys(&world).len()
}

#[test]
fn audio_clip_remaster_and_local_file_of_a_title_are_one_song() {
  for other in [
    "Harbor (Official Audio)",
    "Harbor [Official Video]",
    "Harbor (2011 Remaster)",
    "Harbor - Remastered 2011",
    "Harbor - Remaster",
    "Harbor - Single Version",
    "Harbor - Album Version",
    "Harbor - Mono",
    "Harbor - Stereo",
    "HARBOR!",
    "Mira Vale - Harbor",
    "Harbor feat. Kole",
    "Harbor ft. Kole",
    "Harbor (feat. Kole)",
  ] {
    assert_eq!(places(("Harbor", 200), (other, 215)), 1, "{other}");
  }
  assert_eq!(
    places(
      ("Live Forever", 200),
      ("Live Forever (Official Video)", 200)
    ),
    1
  );
  assert_eq!(places(("Harbor (Remix)", 200), ("Harbor - Remix", 200)), 1);
}

#[test]
fn a_version_of_a_title_is_a_song_of_its_own() {
  for word in [
    "Remix",
    "Slowed",
    "Sped Up",
    "Nightcore",
    "Live",
    "Acoustic",
    "Instrumental",
    "Cover",
    "Karaoke",
    "Edit",
    "Reverb",
    "8D",
  ] {
    for other in [format!("Harbor ({word})"), format!("Harbor - {word}")] {
      assert_eq!(places(("Harbor", 200), (&other, 200)), 2, "{other}");
    }
  }
  assert_eq!(
    places(("Harbor (Kole Remix)", 200), ("Harbor (Arlo Remix)", 200)),
    2
  );
  assert_eq!(places(("Harbor", 200), ("Harbor - Part Two", 200)), 2);
  assert_eq!(places(("Harbor", 200), ("Harbor ft. Kole - Remix", 200)), 2);
  // "Liver" and "Alive" are not "live".
  assert_eq!(places(("Harbor", 200), ("Harbor (Alive)", 200)), 1);
}

#[test]
fn one_song_lasts_within_fifteen_seconds_of_its_shortest() {
  assert_eq!(places(("Harbor", 200), ("Harbor", 215)), 1);
  assert_eq!(places(("Harbor", 200), ("Harbor", 216)), 2);
  let mut world = World::default();
  for (key, seconds) in [("a", 200), ("b", 212), ("c", 224)] {
    world.songs.push(song(key, "Harbor", "Mira Vale", seconds));
    world.play(key, at(2, 10.0));
  }
  assert_eq!(keys(&world).len(), 2);
  world.songs[1].seconds = None;
  assert_eq!(keys(&world).len(), 3);
}

#[test]
fn another_artist_is_another_song() {
  let mut world = World {
    songs: vec![
      song("a", "Harbor", "Mira Vale", 200),
      song("b", "Harbor", "Kole", 200),
    ],
    ..World::default()
  };
  world.play("a", at(3, 10.0));
  world.play("b", at(2, 10.0));
  world.add("c");
  world.play("c", at(2, 11.0));
  assert_eq!(keys(&world).len(), 3);
}

/// A file heard five times that is gone, and files of the library that could be it.
fn moved(found: &[u32]) -> World {
  let mut world = World::default();
  world
    .songs
    .push(song("local:old", "Harbor", "Mira Vale", 200));
  world.gone.push(id("local:old"));
  for day in 2..7 {
    world.play("local:old", at(day, 10.0));
  }
  for (n, seconds) in found.iter().enumerate() {
    let key = format!("local:new{n}");
    world
      .songs
      .push(song(&key, "Harbor", "Mira Vale", *seconds));
    world.library.push(Owned {
      song: id(&key),
      folder: Some("music".into()),
    });
  }
  world
}

#[test]
fn the_listens_of_a_moved_file_follow_it() {
  assert_eq!(keys(&moved(&[202])), [id("local:new0")]);
  assert_eq!(keys(&moved(&[])), []);
}

#[test]
fn two_files_that_could_be_the_moved_one_get_nothing() {
  assert_eq!(keys(&moved(&[199, 201])), []);
}

#[test]
fn the_version_proposed_is_the_last_heard_among_those_that_play() {
  let mut world = World {
    songs: vec![
      song("b", "Harbor", "Mira Vale", 200),
      song("a", "Harbor (Official Video)", "Mira Vale", 200),
      song("c", "Harbor (Official Audio)", "Mira Vale", 200),
    ],
    ..World::default()
  };
  world.liked.push(id("c"));
  assert_eq!(keys(&world), [id("a")]);
  world.play("b", at(3, 10.0));
  world.play("c", at(4, 10.0));
  assert_eq!(keys(&world), [id("b")]);
  let noon = at(0, 12.0);
  let engine = world.engine(noon);
  let playable = [id("c")].into_iter().collect();
  let mut now = home(noon);
  now.playable = Some(&playable);
  assert_eq!(engine.notes(&now)[0].0, id("c"));
  world.refused.push(id("a"));
  assert_eq!(keys(&world), [], "a refused version refuses the song");
}

#[test]
fn a_song_described_late_joins_its_other_versions() {
  let mut world = World::default();
  world.songs.push(song("a", "Harbor", "Mira Vale", 200));
  world.play("a", at(3, 10.0));
  world.play("b", at(2, 10.0));
  let noon = at(0, 12.0);
  let mut engine = world.engine(noon);
  assert_eq!(
    engine.notes(&home(noon)).len(),
    1,
    "an unknown song is not proposed"
  );
  let late = song("b", "Harbor (Official Video)", "Mira Vale", 201);
  engine.meet(&late);
  world.songs.push(late);
  assert_eq!(
    engine.notes(&home(noon)),
    world.engine(noon).notes(&home(noon))
  );
}
