use super::*;

fn track(title: &str, artist: &str) -> Track {
  Track {
    id: Some(format!("{title}-{artist}")),
    title: Some(title.to_string()),
    artist: Some(artist.to_string()),
    duration: Some(200.0),
    platform: Some("ytmusic".to_string()),
    ..Track::default()
  }
}

/// `count` tracks spread over `artists` artists.
fn list(count: usize, artists: usize) -> Vec<Track> {
  (0..count)
    .map(|n| {
      track(
        &format!("Vellmar {n}"),
        &format!("Quorin {}", n % artists.max(1)),
      )
    })
    .collect()
}

/// Deterministic draws.
fn random(seed: u64) -> impl FnMut(usize) -> usize {
  let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
  move |bound| {
    state ^= state << 13;
    state ^= state >> 7;
    state ^= state << 17;
    usize::try_from(state % bound.max(1) as u64).unwrap_or(0)
  }
}

fn none(_: &Track) -> bool {
  false
}

#[test]
fn a_list_of_three_artists_is_refused() {
  assert_eq!(
    draw(&list(30, 3), &none, &mut random(1)),
    Err(Refusal::FewArtists)
  );
}

#[test]
fn fewer_than_four_playable_tracks_are_refused() {
  assert_eq!(
    draw(&list(3, 3), &none, &mut random(1)),
    Err(Refusal::FewTracks)
  );
  let mut tracks = list(4, 4);
  tracks[0].duration = Some(44.0);
  assert_eq!(
    draw(&tracks, &none, &mut random(1)),
    Err(Refusal::FewTracks)
  );
  tracks[0].duration = None;
  assert_eq!(
    draw(&tracks, &none, &mut random(1)),
    Err(Refusal::FewTracks)
  );
  tracks[0].duration = Some(45.0);
  assert!(draw(&tracks, &none, &mut random(1)).is_ok());
}

#[test]
fn blocked_unnamed_and_repeated_tracks_are_not_drawn() {
  let mut tracks = list(8, 8);
  tracks[1].title = None;
  tracks[2].artist = Some(String::new());
  tracks.push(tracks[3].clone());
  let blocked = |t: &Track| t.title.as_deref() == Some("Vellmar 0");
  let drawn = draw(&tracks, &blocked, &mut random(3)).unwrap();
  assert_eq!(drawn.pool.len(), 5);
  assert_eq!(drawn.order.len(), 5);
}

#[test]
fn four_answers_never_share_an_artist_or_a_title() {
  let mut tracks = list(24, 7);
  tracks.push(track("Ostrel", "Quorin 0 & Quorin 1"));
  tracks.push(track("Brindel", "QUORIN 2 (Official)"));
  tracks.push(track("Vellmar 1", "Nadir Vole"));
  tracks.push(track("Vellmar 2 (feat. Ilo)", "Sable Orm"));
  let mut random = random(7);
  let drawn = draw(&tracks, &none, &mut random).unwrap();
  let mut places = HashSet::new();
  for turn in 0..1000 {
    let right = drawn.order[turn % drawn.order.len()];
    let four = answers(&drawn.pool, right, &mut random).unwrap();
    places.insert(four.iter().position(|&i| i == right).unwrap());
    for (n, &a) in four.iter().enumerate() {
      for &b in &four[n + 1..] {
        let (a, b) = (&drawn.pool[a], &drawn.pool[b]);
        assert_ne!(a.title, b.title);
        assert!(
          a.artists.iter().all(|artist| !b.artists.contains(artist)),
          "{:?} and {:?}",
          a.artists,
          b.artists
        );
      }
    }
  }
  assert_eq!(places.len(), ANSWERS);
}

#[test]
fn a_collaboration_of_every_artist_stays_a_wrong_answer_only() {
  let mut tracks = list(4, 4);
  tracks.push(track("Ostrel", "Quorin 0, Quorin 1, Quorin 2, Quorin 3"));
  let drawn = draw(&tracks, &none, &mut random(5)).unwrap();
  assert_eq!(drawn.pool.len(), 5);
  assert_eq!(drawn.order.len(), 4);
}

#[test]
fn a_right_answer_is_worth_more_the_sooner_it_comes() {
  assert_eq!(points(true, Duration::ZERO), 1000);
  assert_eq!(points(true, Duration::from_secs(5)), 750);
  assert_eq!(points(true, EXTRACT), 500);
  assert_eq!(points(true, Duration::from_secs(3600)), 500);
  assert_eq!(points(false, Duration::ZERO), 0);
}

#[test]
fn an_extract_begins_a_third_of_the_way_in() {
  assert_eq!(
    start_of(&track("Ostrel", "Nadir Vole")),
    Duration::from_secs_f64(200.0 / 3.0)
  );
}
