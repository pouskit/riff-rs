use super::*;
use crate::listen_stats::ListenStats;
use crate::user_data::UserData;
use std::cell::RefCell;

/// One song per name, the first the heaviest, with a video id made of the name.
fn job(names: &[&str]) -> Job {
  let seeds: Vec<Value> = names
    .iter()
    .enumerate()
    .map(|(rank, name)| {
      json!({
        "artist": name,
        "title": "T",
        "platform": "youtube",
        "id": format!("{name:_<11}"),
        "weight": 100 - rank,
      })
    })
    .collect();
  Job {
    artists: rank_artists(&json!({ "seeds": seeds })),
    rules: Rules::default(),
  }
}

fn by(artist: &str) -> Track {
  Track {
    artist: Some(artist.to_string()),
    ..Track::default()
  }
}

/// Artists of each mix, when the radio of `name` plays `radio(name)`.
async fn mixes(job: Job, radio: impl Fn(&str) -> Vec<&'static str>) -> Vec<Vec<String>> {
  let pages = job
    .read(|body| {
      let body: Value = serde_json::from_str(&body).unwrap();
      let tracks: Vec<Track> = radio(body["artist"].as_str().unwrap())
        .into_iter()
        .map(by)
        .collect();
      async move { tracks }
    })
    .await;
  group(&job.artists, &likeness_sets(&job.artists, &pages))
    .into_iter()
    .map(|group| {
      group
        .into_iter()
        .map(|at| job.artists[at].name.clone())
        .collect()
    })
    .collect()
}

/// A radio of `count` new songs, each by another artist.
fn songs(name: &str, count: usize) -> Vec<Track> {
  (0..count)
    .map(|n| Track {
      id: Some(format!("{name}{n}")),
      title: Some(format!("Song {name}{n}")),
      artist: Some(format!("{name} friend {n}")),
      ..Track::default()
    })
    .collect()
}

async fn filled(job: Job, radio: impl Fn(&str) -> Vec<Track>) -> Vec<MixJob> {
  job
    .plan(|body| {
      let body: Value = serde_json::from_str(&body).unwrap();
      let tracks = radio(body["artist"].as_str().unwrap());
      async move { tracks }
    })
    .await
}

fn ids(mix: &MixJob) -> Vec<&str> {
  mix
    .tracks
    .iter()
    .filter_map(|track| track.id.as_deref())
    .collect()
}

#[test]
fn artists_are_ranked_by_weight_with_two_songs_each() {
  let seed = |artist: &str, weight: f64| json!({ "artist": artist, "weight": weight });
  let few = [seed("A", 1.0), seed("B", 1.0), seed("C", 1.0)];
  assert!(rank_artists(&json!({ "seeds": few })).is_empty());
  let seeds = [
    seed("A", 2.0),
    seed("B", 7.0),
    seed("C", 6.0),
    seed("D", 5.0),
    seed("a", 7.0),
    seed("A", 90.0),
    seed("", 99.0),
  ];
  let artists = rank_artists(&json!({ "seeds": seeds }));
  let names: Vec<&str> = artists.iter().map(|artist| artist.name.as_str()).collect();
  assert_eq!(names, ["A", "B", "C", "D"]);
  assert_eq!(artists[0].seeds.len(), 2);
}

#[tokio::test]
async fn artists_that_play_in_the_same_radio_share_a_mix() {
  let found = mixes(
    job(&["rap1", "jazz1", "rap2", "jazz2", "rap3", "jazz3"]),
    |name| match name {
      "rap1" => vec!["Rap2", "x"],
      "rap3" => vec!["y & rap1"],
      "jazz2" => vec!["jazz1 - Topic", "jazz3"],
      "jazz3" => vec!["jazz1"],
      _ => vec!["z"],
    },
  )
  .await;
  assert_eq!(
    found,
    [
      vec!["rap1", "rap2", "rap3"],
      vec!["jazz1", "jazz2", "jazz3"]
    ]
  );
}

#[tokio::test]
async fn artists_whose_radios_play_the_same_names_share_a_mix() {
  let found = mixes(job(&["a", "b", "c", "d"]), |name| match name {
    "a" | "d" => vec!["p", "q", "r", "s", "t", "u"],
    // One common name out of six is not enough.
    "b" => vec!["p", "1", "2", "3", "4", "5"],
    _ => vec!["6", "7", "8", "9", "10"],
  })
  .await;
  assert_eq!(found, [vec!["a", "d"], vec!["b"]]);
}

#[tokio::test]
async fn without_any_radio_the_artists_are_dealt_by_weight() {
  let found = mixes(job(&["a", "b", "c", "d", "e"]), |_| Vec::new()).await;
  assert_eq!(found, [vec!["a", "c", "e"], vec!["b", "d"]]);
}

#[tokio::test]
async fn the_radios_are_few_anonymous_and_stop_after_two_failures() {
  let names: Vec<String> = (0..20).map(|n| format!("n{n}")).collect();
  let names: Vec<&str> = names.iter().map(String::as_str).collect();
  let asked = RefCell::new(Vec::new());
  let answer = |tracks: Vec<Track>| {
    let asked = &asked;
    move |body: String| {
      asked.borrow_mut().push(body);
      let tracks = tracks.clone();
      async move { tracks }
    }
  };
  job(&names).plan(answer(vec![by("x")])).await;
  assert_eq!(asked.borrow().len(), MAX_RADIOS);
  assert!(
    asked
      .borrow()
      .iter()
      .all(|body| body.contains("\"youtubeOnly\":true") && !body.contains("artistFallback"))
  );
  asked.borrow_mut().clear();
  job(&names).plan(answer(Vec::new())).await;
  assert_eq!(asked.borrow().len(), MAX_FAILURES);
  asked.borrow_mut().clear();
  let mut local = job(&names);
  for artist in &mut local.artists {
    artist.seeds[0]["platform"] = json!("soundcloud");
  }
  local.plan(answer(vec![by("x")])).await;
  assert!(asked.borrow().is_empty(), "no video, no request");
}

#[tokio::test]
async fn a_mix_alternates_the_radios_of_its_artists() {
  // Without likeness: a and c, then b and d.
  let found = filled(job(&["a", "b", "c", "d"]), |name| songs(name, 15)).await;
  assert_eq!(found.len(), 2);
  assert_eq!(found[0].id, "daily-mix-1");
  assert_eq!(found[0].title, "Daily Mix 1");
  assert_eq!(found[0].artists, ["a", "c"]);
  assert_eq!(found[0].tracks.len(), MIX_LIMIT);
  assert_eq!(ids(&found[0])[..4], ["a0", "c0", "a1", "c1"]);
  assert_eq!(ids(&found[1])[..2], ["b0", "d0"]);
}

#[tokio::test]
async fn a_mix_refuses_likes_covers_a_fourth_song_of_an_artist_and_a_title_twice() {
  let mut liked = songs("liked", 1).remove(0);
  liked.title = Some("Get Lucky".to_string());
  liked.artist = Some("Daft Punk".to_string());
  let data = UserData {
    favorites: vec![liked.clone()],
    ..UserData::default()
  };
  let mut job = job(&["a", "b", "c", "d"]);
  job.rules = Rules::new(
    &data,
    &ListenStats::default(),
    &json!({ "keys": ["skipped"] }),
  );
  let found = filled(job, |_| {
    let mut cover = songs("cover", 1).remove(0);
    cover.title = Some("Get Lucky".to_string());
    let skipped = Track {
      id: Some("skipped".to_string()),
      ..songs("skip", 1).remove(0)
    };
    let mut page = vec![liked.clone(), cover, skipped];
    page.extend((0..5).map(|n| Track {
      id: Some(format!("one{n}")),
      title: Some(format!("One {n}")),
      artist: Some("Everywhere".to_string()),
      ..Track::default()
    }));
    // The same songs from every radio: the first mix takes them.
    page.extend(songs("shared", 10));
    page
  })
  .await;
  assert_eq!(found.len(), 1, "nothing is left for a second mix");
  let kept = ids(&found[0]);
  assert_eq!(kept.iter().filter(|id| id.starts_with("one")).count(), 3);
  assert_eq!(
    kept.iter().filter(|id| id.starts_with("shared")).count(),
    10
  );
  assert_eq!(kept.len(), 13);
}

#[tokio::test]
async fn a_group_without_a_radio_or_with_too_few_songs_makes_no_mix() {
  let found = filled(job(&["a", "b", "c", "d"]), |name| match name {
    "a" | "c" => songs(name, 2),
    _ => songs(name, 9),
  })
  .await;
  assert_eq!(found.len(), 1);
  assert_eq!(found[0].title, "Daily Mix 1", "numbered without a gap");
  assert_eq!(found[0].artists, ["b", "d"]);
  let found = filled(job(&["a", "b", "c", "d"]), |_| Vec::new()).await;
  assert!(found.is_empty());
}
