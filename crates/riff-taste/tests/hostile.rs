//! Inputs no listener should send, and none that may panic.

mod support;

use riff_taste::{End, Engine, Listen, Moment, Now, Page, Signal, Source, Total, Usage, Weights};
use serde_json::{from_str, from_value, json, to_value};
use support::{World, at, home, id, listen, song};

/// Every list, both usages: finite notes, no panic.
fn ask(engine: &Engine, when: Moment) {
  let mut now = home(when);
  let session = [id("a"), id("unknown")];
  for usage in [Usage::Home, Usage::Next] {
    now = Now {
      usage,
      session: &session,
      ..now
    };
    for places in [0, 1, 24, usize::MAX] {
      assert!(engine.known(&now, places).len() <= places);
      assert!(engine.fresh(&now, places).len() <= places);
    }
    assert!(engine.notes(&now).iter().all(|n| n.1.is_finite()));
    let share = engine.fresh_share(&now);
    assert!((0.1..=0.65).contains(&share), "{share}");
  }
}

fn extremes() -> [Moment; 6] {
  let of = |ms, offset_minutes| Moment { ms, offset_minutes };
  [
    of(i64::MIN, i16::MIN),
    of(i64::MIN, i16::MAX),
    of(i64::MAX, i16::MIN),
    of(i64::MAX, i16::MAX),
    of(0, 0),
    of(4_070_908_800_000, 0),
  ]
}

#[test]
fn an_empty_log_and_a_single_song() {
  let noon = at(0, 12.0);
  let mut world = World::default();
  let engine = world.engine(noon);
  ask(&engine, noon);
  assert!(engine.known(&home(noon), 24).is_empty());
  world.add("a");
  world.play("a", at(1, 10.0));
  let engine = world.engine(noon);
  ask(&engine, noon);
  assert_eq!(engine.known(&home(noon), 24).len(), 1);
}

#[test]
fn dates_at_the_ends_of_time() {
  let mut world = World::default();
  world.add("a");
  world.add("b");
  for (n, start) in extremes().into_iter().enumerate() {
    world.play(["a", "b"][n % 2], start);
    world.totals.push(Total {
      song: id("b"),
      source: Source::Takeout,
      plays: u32::MAX,
      first_ms: start.ms,
      last_ms: if n % 2 == 0 { i64::MIN } else { i64::MAX },
    });
  }
  world.pages.extend(Page::new(id("a"), i64::MAX, [id("b")]));
  world.liked.push(id("a"));
  world.play("a", at(1, 10.0));
  for facts_now in extremes().into_iter().chain([at(0, 12.0)]) {
    let mut engine = world.engine(facts_now);
    for start in extremes() {
      engine.hear(&listen("a", start));
      engine.hear(&Listen {
        end: Some(End::Stop),
        ..listen("b", start)
      });
      ask(&engine, start);
    }
    ask(&engine, facts_now);
  }
}

#[test]
fn lengths_of_nothing_and_of_forever() {
  let mut world = World::default();
  let noon = at(0, 12.0);
  for (n, seconds) in [0, u32::MAX, 1].into_iter().enumerate() {
    let key = ["a", "b", "c"][n];
    world.songs.push(song(key, "Same", "One", seconds));
    for extreme in [None, Some(0), Some(u32::MAX)] {
      for end in [None, Some(End::Next), Some(End::Stop), Some(End::Other)] {
        world.listens.push(Listen {
          heard: extreme,
          lasted: extreme,
          idle_start: extreme,
          idle_end: extreme,
          end,
          ..listen(key, at(2, n as f64))
        });
      }
    }
    world.play(key, at(1, 10.0));
  }
  ask(&world.engine(noon), noon);
}

#[test]
fn songs_nobody_described() {
  let noon = at(0, 12.0);
  let mut world = World::default();
  world.add("a");
  world.play("a", at(2, 10.0));
  world.play("unknown", at(2, 11.0));
  world.liked.push(id("ghost"));
  world.covers.push(id("ghost"));
  world.gone.push(id("ghost"));
  world
    .pages
    .extend(Page::new(id("a"), 0, [id("n1"), id("n2"), id("a")]));
  world.pages.extend(Page::new(id("n1"), 0, [id("n3")]));
  let mut engine = world.engine(noon);
  ask(&engine, noon);
  assert!(engine.fresh(&home(noon), 24).is_empty());
  assert_eq!(engine.known(&home(noon), 24).len(), 1);
  engine.hear(&listen("other", at(0, 11.0)));
  engine.open(&Page::new(id("nowhere"), 0, [id("a"), id("n9")]).unwrap());
  engine.meet(&song("n1", "", "", 0));
  engine.meet(&song("n2", "?!", "", 200));
  ask(&engine, noon);
  engine.learn(&id("a"), &[], &home(noon));
  assert_eq!(engine.weights(), &Weights::default());
}

#[test]
fn five_thousand_likes_and_no_listen() {
  let noon = at(0, 12.0);
  let mut world = World::default();
  for n in 0..5000 {
    let key = format!("l{n:04}");
    world.add(&key);
    world.liked.push(id(&key));
  }
  let engine = world.engine(noon);
  ask(&engine, noon);
  let notes = engine.notes(&home(noon));
  assert_eq!(notes.len(), 5000);
  // The most recent like first when nothing else tells them apart.
  assert_eq!(notes[0].0, id("l0000"));
  assert_eq!(notes[4999].0, id("l4999"));
  assert_eq!(engine.known(&home(noon), 24).len(), 24);
}

#[test]
fn a_damaged_file_of_learned_weights_loses_only_what_is_damaged() {
  let start = Weights::default();
  let get = |w: &Weights, signal| w.get(signal, Usage::Home);
  // As written before there were two models: both take the weights.
  let old: Weights = from_str(r#"{"home": {"due": 2.5}}"#).unwrap();
  assert_eq!(get(&old, Signal::Due), 2.5);
  let mut file = to_value(&old).unwrap();
  assert_eq!(file["quick"]["home"]["weights"]["due"], json!(2.5));
  assert_eq!(from_value::<Weights>(file.clone()).unwrap(), old);
  // The quick model errs less: it serves, but for its damaged values.
  file["steady"]["home"]["loss"] = json!(8.0);
  file["quick"]["home"]["loss"] = json!(3.0);
  file["quick"]["home"]["weights"] =
    json!({ "due": -1.5, "regular": "NaN", "hour": null, "liked": 40, "new": 2 });
  let quick: Weights = from_value(file.clone()).unwrap();
  for (signal, expected) in [
    (Signal::Due, -1.5),
    (Signal::Regular, get(&start, Signal::Regular)),
    (Signal::Hour, get(&start, Signal::Hour)),
    (Signal::Liked, 5.0),
  ] {
    assert_eq!(get(&quick, signal), expected, "{signal:?}");
  }
  // A loss that is no loss counts for nothing, and the steady one then serves again.
  for damaged in [json!(-1), json!(1e300), json!("8"), json!(null), json!({})] {
    file["quick"]["home"]["loss"] = damaged.clone();
    file["steady"]["home"]["loss"] = damaged;
    let read: Weights = from_value(file.clone()).unwrap();
    assert_eq!(get(&read, Signal::Due), 2.5);
  }
  // Each block of a wrong type, and each spread nothing could learn with.
  for wrong in [json!(7), json!([1]), json!(null), json!("x")] {
    for block in ["home", "next", "steady", "quick", "learned"] {
      let mut file = to_value(&start).unwrap();
      file[block] = if block == "learned" && wrong == json!(7) {
        json!(-7)
      } else {
        wrong.clone()
      };
      assert_eq!(
        from_value::<Weights>(file).unwrap(),
        start,
        "{block} {wrong}"
      );
    }
  }
  for spread in [json!(0), json!(-3), json!(1e300), json!(null)] {
    let mut file = to_value(&start).unwrap();
    file["steady"]["home"]["spread"]["due"] = spread.clone();
    file["quick"]["next"]["spread"] = json!({ "due": spread });
    assert_eq!(from_value::<Weights>(file).unwrap(), start);
  }
}
