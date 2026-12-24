//! Time taken by the library search on a large library. A test of its own binary: the unit tests of the crate do not
//! build with the release profiles.

use riff_app::library_search::LibraryIndex;
use riff_app::user_data::{BlockedTrack, Track, UserData};
use std::time::{Duration, Instant};

fn library() -> UserData {
  UserData {
    favorites: (0..10_000)
      .map(|n| Track {
        id: Some(format!("{n:011}")),
        title: Some(format!("Une chanson très longue numéro {n} (Remastered)")),
        artist: Some(format!("Artiste {} & Invité {}", n % 1_500, n % 300)),
        thumbnail: Some(format!("https://i.ytimg.com/vi/{n:011}/hqdefault.jpg")),
        ..Track::default()
      })
      .collect(),
    ..UserData::default()
  }
}

fn measure(label: &str, data: &UserData) {
  let start = Instant::now();
  let index = LibraryIndex::build(data);
  let built = start.elapsed();
  let mut slowest = Duration::ZERO;
  for typed in ["u", "chanson", "numero 9999", "artiste 12 chanson", "zzz"] {
    let start = Instant::now();
    std::hint::black_box(index.find(data, typed, 6));
    slowest = slowest.max(start.elapsed());
  }
  println!("{label}: build {built:?}, slowest find {slowest:?}");
  assert!(built < Duration::from_millis(20), "build {built:?}");
  assert!(slowest < Duration::from_millis(5), "find {slowest:?}");
}

#[test]
#[ignore = "timing: run once with --profile release-local -- --ignored --nocapture"]
fn ten_thousand_tracks_are_indexed_and_searched_in_time() {
  let mut data = library();
  measure("10 000 tracks", &data);
  data.blocked_artists = vec!["Someone".to_string()];
  data.blocked_tracks = vec![BlockedTrack {
    id: Some("none".to_string()),
    ..BlockedTrack::default()
  }];
  measure("10 000 tracks, blocks", &data);
}
