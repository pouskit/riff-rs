//! What goes into a list: who is never proposed, the caps, the draw and the new songs.

mod support;

use riff_taste::{End, Listen, Now, Origin, Owned, Page, Pick, Signal, Usage, Video, Why, WorldId};
use std::collections::BTreeSet;
use support::{World, at, home, id, listen, song};

fn names(picks: &[Pick]) -> Vec<&str> {
  picks.iter().map(|p| p.song.as_str()).collect()
}

/// `count` songs of as many artists, each heard `1 + n % 5` times.
fn heard(count: usize) -> World {
  let mut world = World::default();
  for n in 0..count {
    let key = format!("k{n:03}");
    world.add(&key);
    for i in 0..1 + n % 5 {
      world.play(&key, at(2 + i as i64, 9.0 + (n % 12) as f64));
    }
  }
  world
}

#[test]
fn the_same_question_gets_the_same_list_and_a_refresh_draws_again() {
  let world = heard(120);
  let noon = at(0, 12.0);
  let engine = world.engine(noon);
  let list = engine.known(&home(noon), 24);
  assert_eq!(list.len(), 24);
  assert_eq!(engine.known(&home(noon), 24), list);
  assert_eq!(world.engine(noon).known(&home(noon), 24), list);
  let again = Now {
    refreshes: 1,
    ..home(noon)
  };
  assert_ne!(engine.known(&again, 24), list);
  let best: BTreeSet<_> = engine
    .notes(&home(noon))
    .into_iter()
    .take(72)
    .map(|n| n.0)
    .collect();
  assert!(list.iter().all(|p| best.contains(&p.song)));
  let distinct: BTreeSet<_> = list.iter().map(|p| &p.song).collect();
  assert_eq!(distinct.len(), 24);
  assert!(list.iter().all(|p| matches!(p.why, Why::Signal(_))));
}

#[test]
fn some_songs_are_never_proposed() {
  let mut world = heard(8);
  world.refused.push(id("k000"));
  world.refused_artists.push("ARTIST K001".into());
  world.songs[2].artists.push("Guest".into());
  world.refused_artists.push("guest".into());
  world.play("k003", at(0, 11.0));
  let noon = at(0, 12.0);
  let playable = ["k000", "k001", "k002", "k003", "k004", "k005", "k006"]
    .map(id)
    .into_iter()
    .collect();
  let session = [id("k004")];
  let hidden = [id("k005")];
  let now = Now {
    session: &session,
    hidden: &hidden,
    playable: Some(&playable),
    ..home(noon)
  };
  let engine = world.engine(noon);
  assert_eq!(names(&engine.known(&now, 24)), ["k006"]);
  assert_eq!(engine.notes(&now).len(), 1);
  // Ninety minutes later it may come back.
  let later = Now {
    at: at(0, 12.6),
    ..now
  };
  assert_eq!(engine.notes(&later).len(), 2);
}

#[test]
fn an_artist_takes_three_places_unless_it_is_most_of_what_is_heard() {
  let mut world = heard(60);
  for n in 0..10 {
    let key = format!("big{n}");
    world.songs.push(song(&key, &key, "Big", 200));
    world.play(&key, at(1, 8.0 + n as f64));
    world.play(&key, at(2, 8.0 + n as f64));
  }
  let noon = at(0, 12.0);
  let of_big = |world: &World| {
    let picks = world.engine(noon).known(&home(noon), 24);
    names(&picks)
      .iter()
      .filter(|k| k.starts_with("big"))
      .count()
  };
  // 20 listens of 196: ceil(1.5 * share * 24) places.
  assert!((1..=4).contains(&of_big(&world)), "{}", of_big(&world));
}

/// Twelve known songs; the page of each cites ten songs of its own, the first four by new artists.
fn pages() -> World {
  let mut world = heard(12);
  for n in 0..12 {
    let found: Vec<_> = (0..10).map(|i| id(&format!("f{n:02}{i}"))).collect();
    for (i, key) in found.iter().enumerate() {
      let artist = if i < 4 {
        format!("New {n} {i}")
      } else {
        format!("Artist k{n:03}")
      };
      world
        .songs
        .push(song(key.as_str(), key.as_str(), &artist, 200));
    }
    world
      .pages
      .extend(Page::new(id(&format!("k{n:03}")), 0, found));
  }
  world
}

fn new_artists(picks: &[Pick]) -> usize {
  names(picks)
    .iter()
    .filter(|k| k.as_bytes()[3] < b'4')
    .count()
}

#[test]
fn new_songs_come_from_the_pages_of_known_ones() {
  let world = pages();
  let noon = at(0, 12.0);
  let engine = world.engine(noon);
  let picks = engine.fresh(&home(noon), 24);
  assert_eq!(picks.len(), 24);
  assert_eq!(
    new_artists(&picks),
    8,
    "a third for artists never heard: {:?}",
    names(&picks)
  );
  for pick in &picks {
    let number = pick.song.as_str().get(1..3).unwrap();
    let source = format!("k0{number}");
    assert_eq!(pick.why, Why::Beside(id(&source)), "{}", pick.song);
  }
  let discover = Now {
    discover: true,
    ..home(noon)
  };
  let found = engine.fresh(&discover, 24);
  assert_eq!((found.len(), new_artists(&found)), (24, 24));
}

#[test]
fn a_song_hidden_as_new_stays_when_it_is_known() {
  let mut world = pages();
  world.play("f000", at(3, 10.0));
  let noon = at(0, 12.0);
  let engine = world.engine(noon);
  let around = [id("f000"), id("f001"), id("f014")];
  let now = Now {
    hidden_new: &around,
    ..home(noon)
  };
  let (fresh, known) = (engine.fresh(&now, 200), engine.known(&now, 200));
  let (fresh, known) = (names(&fresh), names(&known));
  assert!(!fresh.contains(&"f001") && !fresh.contains(&"f014"));
  assert!(fresh.contains(&"f002"), "{fresh:?}");
  assert!(known.contains(&"f000"), "{known:?}");
}

#[test]
fn every_song_the_listener_met_has_a_note_even_one_never_proposed() {
  let mut world = heard(8);
  world.add("skipped");
  world.add("liked");
  world.add("unheard");
  world.liked.push(id("liked"));
  for days in 2..5 {
    world.listens.push(Listen {
      end: Some(End::Next),
      heard: Some(3),
      ..listen("skipped", at(days, 10.0))
    });
  }
  world.refused.push(id("k001"));
  world.play("k002", at(0, 11.5));
  let noon = at(0, 12.0);
  let engine = world.engine(noon);
  let asked = [
    "k004", "k001", "k002", "skipped", "liked", "unheard", "nobody",
  ]
  .map(id);
  let notes = engine.notes_of(&home(noon), &asked);
  assert_eq!(notes.len(), asked.len());
  let proposed = engine.notes(&home(noon));
  let same = proposed.iter().find(|note| note.0 == asked[0]);
  assert_eq!(notes[0], same.map(|note| note.1));
  assert!(notes[1].is_some_and(f64::is_finite), "refused, and rated");
  assert_eq!(notes[2], Some(f64::NEG_INFINITY), "heard a moment ago");
  assert!(notes[3] < notes[0] && notes[3].is_some_and(f64::is_finite));
  assert!(
    notes[3] < notes[4],
    "a skip weighs more than nothing at all"
  );
  assert_eq!((notes[5], notes[6]), (None, None));
}

#[test]
fn a_song_heard_liked_covered_or_too_long_is_not_new() {
  let mut world = pages();
  world.play("f000", at(3, 10.0));
  world.listens.push(Listen {
    end: Some(End::Next),
    heard: Some(3),
    ..listen("f001", at(3, 11.0))
  });
  world.liked.push(id("f002"));
  world.covers.push(id("f003"));
  let upload = |world: &mut World, key: &str, seconds| {
    let found = world.songs.iter_mut().find(|s| s.id == id(key)).unwrap();
    (found.video, found.seconds) = (Some(Video::Upload), seconds);
  };
  upload(&mut world, "f004", Some(59));
  upload(&mut world, "f005", Some(901));
  upload(&mut world, "f006", None);
  upload(&mut world, "f007", Some(900));
  let noon = at(0, 12.0);
  let picks = world.engine(noon).fresh(&home(noon), 200);
  let found = names(&picks);
  for key in ["f000", "f001", "f002", "f003", "f004", "f005", "f006"] {
    assert!(!found.contains(&key), "{key}");
  }
  assert!(found.contains(&"f007"), "{found:?}");
}

#[test]
fn an_artist_with_a_liked_song_is_not_new() {
  let mut world = pages();
  world.songs.push(song("liked-one", "Liked", "New 0 0", 200));
  world.liked.push(id("liked-one"));
  let noon = at(0, 12.0);
  let discover = Now {
    discover: true,
    ..home(noon)
  };
  let found = world.engine(noon).fresh(&discover, 200);
  let found = names(&found);
  assert!(!found.contains(&"f000"), "{found:?}");
  assert!(found.contains(&"f001"), "{found:?}");
}

#[test]
fn one_source_gives_eight_songs_at_most() {
  let mut world = heard(1);
  let found: Vec<_> = (0..20).map(|i| id(&format!("n{i}"))).collect();
  for key in &found {
    world
      .songs
      .push(song(key.as_str(), key.as_str(), key.as_str(), 200));
  }
  world.pages.extend(Page::new(id("k000"), 0, found));
  let noon = at(0, 12.0);
  assert_eq!(world.engine(noon).fresh(&home(noon), 24).len(), 8);
}

#[test]
fn files_never_played_are_new_to_a_listener_without_pages() {
  let mut world = heard(3);
  world
    .songs
    .push(song("same-artist", "Other", "Artist k000", 200));
  world
    .songs
    .push(song("same-folder", "Third", "Somebody", 200));
  world.songs.push(song("elsewhere", "Fourth", "Nobody", 200));
  for (key, folder) in [
    ("k001", "a"),
    ("same-artist", "b"),
    ("same-folder", "a"),
    ("elsewhere", "c"),
  ] {
    world.library.push(Owned {
      song: id(key),
      folder: Some(folder.into()),
    });
  }
  let noon = at(0, 12.0);
  let picks = world.engine(noon).fresh(&home(noon), 24);
  let found: BTreeSet<_> = names(&picks).into_iter().collect();
  assert_eq!(found, BTreeSet::from(["same-artist", "same-folder"]));
  assert!(picks.iter().all(|p| p.why == Why::Library));
}

#[test]
fn what_follows_a_song_leads_after_it() {
  // Forty songs heard as often; the twentieth always comes right after the tenth.
  let mut world = World::default();
  let mut order: Vec<usize> = (0..40).filter(|&n| n != 20).collect();
  order.insert(11, 20);
  for n in 0..40 {
    world.add(&format!("k{n:03}"));
  }
  for day in 1..15 {
    for (place, n) in order.iter().enumerate() {
      world.play(&format!("k{n:03}"), at(day, 10.0 + place as f64 * 0.06));
    }
  }
  let noon = at(0, 12.0);
  let engine = world.engine(noon);
  let session = [id("k010")];
  let next = Now {
    usage: Usage::Next,
    session: &session,
    ..home(noon)
  };
  assert_eq!(engine.notes(&next)[0].0, id("k020"));
  let list = engine.known(&next, 10);
  let follow = list
    .iter()
    .find(|p| p.song == id("k020"))
    .expect("in the list");
  assert!(
    matches!(follow.why, Why::Signal(Signal::Follows | Signal::Together)),
    "{:?}",
    follow.why
  );
}

/// Songs of two artists in turns, then the same list asked a hundred times.
fn doubled(album: bool) -> usize {
  let mut world = World::default();
  for n in 0..40 {
    let key = format!("s{n:02}");
    world.songs.push(song(
      &key,
      &key,
      ["One", "Two", "Three", "Four"][n % 4],
      200,
    ));
  }
  for day in 1..20 {
    for i in 0..10 {
      let n = if album {
        day % 4 + 4 * i
      } else {
        (day + i) % 40
      };
      world.play(&format!("s{n:02}"), at(day as i64, 10.0 + i as f64 * 0.06));
    }
  }
  let noon = at(0, 12.0);
  let engine = world.engine(noon);
  let session = [id("s00")];
  (0..100)
    .filter(|&refreshes| {
      let now = Now {
        usage: Usage::Next,
        session: &session,
        refreshes,
        ..home(noon)
      };
      let first = engine.known(&now, 4)[0]
        .song
        .as_str()
        .trim_start_matches('s')
        .parse::<u32>()
        .unwrap();
      first % 4 == 0
    })
    .count()
}

#[test]
fn an_artist_twice_in_a_row_as_often_as_the_listener_does_it() {
  let (albums, mixes) = (doubled(true), doubled(false));
  assert!(albums >= 80, "{albums}");
  assert!(mixes <= 20, "{mixes}");
}

#[test]
fn the_share_of_new_songs_follows_what_the_listener_takes() {
  let noon = at(0, 12.0);
  let share = |world: &World| world.engine(noon).fresh_share(&home(noon));
  let start = World::default();
  assert!((share(&start) - 0.27).abs() < 1e-9);
  let explorer = |chained: bool| {
    let mut world = World::default();
    for n in 0..300 {
      let key = format!("e{n}");
      world.add(&key);
      let mut one = listen(&key, at(1 + n / 10, 8.0 + (n % 10) as f64));
      if chained {
        (one.origin, one.picked) = (Origin::Autoplay, false);
      }
      world.listens.push(one);
    }
    world
  };
  assert!((share(&explorer(false)) - 0.65).abs() < 1e-9);
  // What Riff chained says nothing of the appetite for new songs, only of their success.
  assert!(share(&explorer(true)) > 0.27);
  let mut loyal = World::default();
  loyal.add("a");
  for n in 0..300 {
    loyal.play("a", at(1 + n / 10, 8.0 + (n % 10) as f64));
  }
  assert!((share(&loyal) - 0.1).abs() < 1e-9);
}

#[test]
fn the_world_of_a_song_is_the_one_of_its_pick() {
  let engine = heard(120).engine(at(0, 12.0));
  let list = engine.known(&home(at(0, 12.0)), 24);
  assert!(list.iter().all(|p| engine.world_of(&p.song) == p.world));
  assert_eq!(engine.world_of(&id("never met")), WorldId(0));
}
