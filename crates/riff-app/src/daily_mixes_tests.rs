use super::*;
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
    body: json!({ "platform": "youtube" }),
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
  let jobs = job
    .plan(|body| {
      let body: Value = serde_json::from_str(&body).unwrap();
      let tracks: Vec<Track> = radio(body["artist"].as_str().unwrap())
        .into_iter()
        .map(by)
        .collect();
      async move { tracks }
    })
    .await;
  jobs.into_iter().map(|job| job.artists).collect()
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
  let jobs = job(&names).plan(answer(vec![by("x")])).await;
  assert_eq!(jobs.len(), 5);
  assert_eq!(asked.borrow().len(), MAX_RADIOS);
  assert!(
    asked
      .borrow()
      .iter()
      .all(|body| body.contains("\"youtubeOnly\":true"))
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
async fn a_mix_starts_from_a_song_of_each_of_its_artists() {
  let mut job = job(&["a", "b", "c", "d"]);
  for artist in &mut job.artists {
    let mut second = artist.seeds[0].clone();
    second["title"] = json!("Second");
    artist.seeds.push(second);
  }
  let jobs = job
    .plan(|_| async { vec![by("a"), by("b"), by("c"), by("d")] })
    .await;
  assert_eq!(jobs[0].id, "daily-mix-1");
  assert_eq!(jobs[0].title, "Daily Mix 1");
  assert_eq!(jobs[0].artists, ["a", "b", "c", "d"]);
  let body: Value = serde_json::from_str(&jobs[0].body).unwrap();
  assert_eq!(body["platform"], "youtube");
  let seeds = body["seeds"].as_array().unwrap();
  let artists: Vec<&str> = seeds
    .iter()
    .map(|seed| value_text(seed, "artist"))
    .collect();
  assert_eq!(artists, ["a", "b", "c", "d", "a", "b"]);
}
