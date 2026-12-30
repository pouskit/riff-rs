use crate::app::App;
use crate::clock::Clock;
use crate::i18n::I18n;
use crate::listen_stats::Stat;
use crate::plugins::PluginAnswer;
use crate::refusals::Refusal;
use crate::settings::NativeSettings;
use crate::user_data::{Playlist, Track, UserData};
use crate::window::PersistedWindowState;
use riff_core::services::ytm_radio::{Kind, Listed, Panel};
use riff_core::util::get_track_normalized_key;
use riff_plugins::{HostRequest, HostResponse};
use riff_taste::SongId;
use serde_json::{Value, json};

/// 2026-12-29 at 08:00 in Paris.
const NOW_MS: i64 = 1_798_527_600_000;

fn video(n: usize) -> String {
  format!("video{n:06}")
}

fn song(n: usize) -> SongId {
  SongId::new(&format!("ytmusic:{}", video(n)))
}

fn track(n: usize) -> Track {
  Track {
    id: Some(video(n)),
    title: Some(format!("Invented {n}")),
    artist: Some(format!("Painter {n}")),
    platform: Some("youtube".to_string()),
    ..Track::default()
  }
}

/// A title as a plugin writes it, without a platform.
fn given(n: usize) -> Value {
  json!({ "id": video(n), "title": format!("Invented {n}"), "artist": format!("Painter {n}") })
}

fn givens(numbers: impl IntoIterator<Item = usize>) -> Vec<Value> {
  numbers.into_iter().map(given).collect()
}

fn app_of(data: UserData) -> App {
  let mut app = App::new(
    PersistedWindowState::default(),
    NativeSettings::default(),
    I18n::default(),
  )
  .with_data(data);
  app.clock = Clock::fixed(NOW_MS, 60);
  app.reserve.loaded = true;
  app
}

/// Gives `seed` a page of neighbours in the reserve.
fn page(app: &mut App, seed: usize, neighbours: &[usize]) {
  let listed = |n: usize| Listed {
    id: video(n),
    title: format!("Invented {n}"),
    artist: format!("Painter {n}"),
    album: None,
    seconds: Some(200),
    year: None,
    kind: Some(Kind::Audio),
    cover: String::new(),
  };
  let panel = Panel {
    seed: Some(video(seed)),
    lyrics: None,
    songs: std::iter::once(seed)
      .chain(neighbours.iter().copied())
      .map(listed)
      .collect(),
  };
  let now = app.clock.moment();
  app.reserve.receive(&panel, now);
}

fn ask(app: &mut App, body: &Value, library: bool) -> Vec<Value> {
  let request = HostRequest::Vibe {
    body: body.clone(),
    library,
  };
  match app.answer_plugin("vibe.rhai", &request) {
    PluginAnswer::Now(HostResponse::Value(Value::Array(tracks)), effects) => {
      assert!(effects.is_empty(), "{effects:?}");
      tracks
    }
    other => panic!("expected an answer on the spot, {other:?}"),
  }
}

fn ids(tracks: &[Value]) -> Vec<String> {
  tracks
    .iter()
    .map(|track| track["id"].as_str().unwrap_or("").to_string())
    .collect()
}

fn videos(numbers: impl IntoIterator<Item = usize>) -> Vec<String> {
  numbers.into_iter().map(video).collect()
}

/// An application that knows a lot about its listener, around the very titles 1 to 8.
fn full_app() -> App {
  let cached = Track {
    is_cached: true,
    ..track(108)
  };
  let mut data = UserData {
    favorites: vec![track(1), track(101)],
    history: vec![track(2), track(3), cached],
    platform: "soundcloud".to_string(),
    ..UserData::default()
  };
  data.toggle_block_artist("Painter 4");
  data.toggle_block_track(&track(5));
  let mut app = app_of(data);
  app.stats.tracks.insert(
    song(6).as_str().to_string(),
    Stat {
      skips: 3,
      ..Stat::default()
    },
  );
  app.taste_refuse(&song(7), Refusal::Less);
  for n in 1..=8 {
    page(&mut app, n, &[100 + n, 200 + n]);
  }
  let now = app.clock.moment();
  app.reserve.lost(&song(8), now);
  app
}

#[test]
fn without_library_the_answer_says_nothing_of_the_profile() {
  let body = json!({ "seeds": givens(1..=8), "limit": 16 });
  let expected = givens(1..=8);
  assert_eq!(
    ask(&mut app_of(UserData::default()), &body, false),
    expected
  );
  assert_eq!(ask(&mut full_app(), &body, false), expected);
  let mut off = full_app();
  off.settings.home_wave = false;
  assert_eq!(ask(&mut off, &body, false), expected);
  let mut offline = full_app();
  offline.ui.home.offline = true;
  assert_eq!(ask(&mut offline, &body, false), expected);
  // Nothing given: nothing back, whatever the application holds.
  assert!(ask(&mut full_app(), &json!({}), false).is_empty());
  assert!(ask(&mut full_app(), &json!({ "library": true }), false).is_empty());
}

#[test]
fn without_library_the_titles_come_back_in_order_once_per_song_without_the_avoided() {
  let mut app = app_of(UserData::default());
  let live = json!({ "id": video(9), "title": "Invented 1 (Live)", "artist": "Painter 1" });
  let mut seeds = givens([3, 1]);
  seeds.push(live);
  seeds.extend(givens([2, 4, 5]));
  let body = json!({
    "seeds": seeds,
    "avoid": {
      "ids": [video(2)],
      "keys": [get_track_normalized_key("Painter 4", "Invented 4")],
      "artists": ["Painter 5"],
    },
  });
  assert_eq!(ids(&ask(&mut app, &body, false)), videos([3, 1]));

  let many = givens(1..=30);
  for (limit, expected) in [
    (json!(null), 10),
    (json!(2), 4),
    (json!(99), 16),
    (json!(5), 5),
    (json!(6.7), 6),
    (json!("7"), 7),
    (json!("NaN"), 10),
    (json!("many"), 10),
    (json!(-3), 4),
    (json!(1e300), 16),
  ] {
    let body = json!({ "seeds": many, "limit": limit });
    assert_eq!(ask(&mut app, &body, false).len(), expected, "{limit}");
  }

  // `seeds`, else `favorites`, else `history`.
  let mut body = json!({ "seeds": [], "favorites": givens([1]), "history": givens([2]) });
  assert_eq!(ids(&ask(&mut app, &body, false)), videos([1]));
  body["favorites"] = json!([{ "title": "no id" }]);
  assert_eq!(ids(&ask(&mut app, &body, false)), videos([2]));
  body["seeds"] = json!(givens([3]));
  assert_eq!(ids(&ask(&mut app, &body, false)), videos([3]));
}

#[test]
fn with_library_the_neighbours_of_the_given_titles_alternate_without_what_is_ruled_out() {
  let cover = Track {
    id: Some(video(900)),
    artist: Some("Someone else".to_string()),
    ..track(21)
  };
  let mut app = app_of(UserData::default());
  page(&mut app, 1, &[10, 11, 12, 13, 14, 15, 16]);
  page(&mut app, 2, &[20, 21, 22, 23, 10]);
  // Title 3 has no page.
  let body = json!({
    "seeds": givens([1, 2, 3]),
    "history": givens([13]),
    "avoid": { "ids": [video(14)] },
  });
  assert_eq!(
    ids(&ask(&mut app, &body, true)),
    videos([10, 20, 11, 21, 12, 22, 23, 15, 16])
  );

  app.data.favorites = vec![track(10), cover];
  app.data.toggle_block_artist("Painter 11");
  app.taste_refuse(&song(22), Refusal::Less);
  let now = app.clock.moment();
  app.reserve.lost(&song(12), now);
  let answer = ask(&mut app, &body, true);
  assert_eq!(ids(&answer), videos([20, 23, 15, 16]));
  assert_eq!(answer[0]["platform"], "ytmusic");
}

#[test]
fn with_library_and_nothing_to_add_the_answer_is_the_one_without() {
  let body = json!({ "seeds": givens([1, 2]) });
  let own = givens([1, 2]);
  assert_eq!(ask(&mut app_of(UserData::default()), &body, true), own);

  let cached = Track {
    is_cached: true,
    ..track(20)
  };
  let mut app = app_of(UserData {
    history: vec![cached],
    ..UserData::default()
  });
  page(&mut app, 1, &[10]);
  page(&mut app, 2, &[20]);
  assert_eq!(ids(&ask(&mut app, &body, true)), videos([10, 20]));
  app.ui.home.offline = true;
  assert_eq!(ids(&ask(&mut app, &body, true)), videos([20]));
  app.ui.home.offline = false;
  app.settings.home_wave = false;
  assert_eq!(ask(&mut app, &body, true), own);
  app.settings.home_wave = true;
  let avoided = json!({ "seeds": givens([1, 2]), "avoid": { "ids": [video(10), video(20)] } });
  assert_eq!(ask(&mut app, &avoided, true), own);
}

#[test]
fn a_hostile_body_is_bounded_and_never_panics() {
  let mut app = app_of(UserData {
    favorites: vec![track(1)],
    ..UserData::default()
  });
  page(&mut app, 1, &[10, 11]);
  for library in [false, true] {
    for body in [
      json!(null),
      json!([given(1)]),
      json!("seeds"),
      json!(12),
      json!({ "seeds": 7, "favorites": "x", "history": null, "avoid": [1], "limit": -3 }),
      json!({ "seeds": [null, 3, "x", [], {}, { "id": {}, "title": [] }] }),
      json!({ "avoid": { "ids": 3, "keys": [null, 4, {}], "artists": "x" }, "limit": {} }),
    ] {
      assert!(ask(&mut app, &body, library).is_empty(), "{body}");
    }
  }
  let huge = json!({ "seeds": givens(1..=10_000), "limit": "9999999999999999999999" });
  assert_eq!(ask(&mut app, &huge, false).len(), 16);
  // Only the first 200 titles and the first 2,000 texts of each list are read.
  let mut late = vec![json!({}); 200];
  late.push(given(1));
  assert!(ask(&mut app, &json!({ "seeds": late }), false).is_empty());
  let mut far = vec![json!("x"); 2_000];
  far.push(json!(video(1)));
  let body = json!({ "seeds": givens([1]), "avoid": { "ids": far } });
  assert_eq!(ids(&ask(&mut app, &body, false)), videos([1]));
}

#[test]
fn no_answer_carries_a_path_of_the_library() {
  let downloaded = Track {
    path: Some("C:/Music/ten.mp3".to_string()),
    thumbnail: Some("C:/Music/ten.jpg".to_string()),
    ..track(10)
  };
  let mut app = app_of(UserData {
    playlists: vec![Playlist {
      tracks: vec![downloaded],
      ..Playlist::default()
    }],
    ..UserData::default()
  });
  page(&mut app, 1, &[10]);
  let body = json!({ "seeds": givens([1]) });
  let answer = ask(&mut app, &body, true);
  assert_eq!(ids(&answer), videos([10]));
  assert!(!json!(answer).to_string().contains("C:"), "{answer:?}");

  let local = json!({
    "id": "file1", "title": "Recorded", "artist": "Singer", "platform": "local",
    "path": "C:/Music/one.mp3", "filePath": "C:/Music/one.mp3", "url": "file:///C:/Music/one.mp3",
  });
  for library in [false, true] {
    let answer = ask(&mut app, &json!({ "seeds": [local] }), library);
    assert_eq!(ids(&answer), ["file1"]);
    assert!(!json!(answer).to_string().contains("C:"), "{answer:?}");
  }
}

#[test]
fn only_the_first_two_hundred_neighbours_are_compared_with_the_likes() {
  let mut app = app_of(UserData::default());
  let neighbour = |seed: usize, rank: usize| 1_000 + seed * 50 + rank;
  for seed in 0..5 {
    let around: Vec<usize> = (0..50).map(|rank| neighbour(seed, rank)).collect();
    page(&mut app, seed, &around);
  }
  // Rank by rank, forty of each page make two hundred: all liked, and nothing after them is looked at.
  app.data.favorites = (0..5)
    .flat_map(|seed| (0..40).map(move |rank| track(neighbour(seed, rank))))
    .collect();
  let body = json!({ "seeds": givens(0..5) });
  assert_eq!(ask(&mut app, &body, true), givens(0..5));
  let last = app.data.favorites.pop().and_then(|track| track.id);
  assert_eq!(ids(&ask(&mut app, &body, true)), [last.expect("an id")]);
}
