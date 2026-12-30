//! `riff_core::discovery`: one success test and one error test per public function.
//!
//! Success: recorded responses (`tests/fixtures/http`), zero missing fixtures required, value taken from the fixture.
//! Error: invalid input, missing fixture (network unavailable) or handwritten 500 response. Several
//! functions swallow the network failure and return an empty result: the test then checks that the request did
//! go out (`misses()` non-empty or 500 replayed).

use crate::common::{core_offline, core_recorded, misses};
use riff_core::discovery;

fn no_misses() {
  let m = misses();
  assert!(m.is_empty(), "fixtures manquantes :\n{}", m.join("\n"));
}

// ------------------------------------------------ pure text functions

#[test]
fn normalize_artist_name_strips_labels_and_symbols() {
  assert_eq!(
    discovery::normalize_artist_name("Daft Punk Official"),
    "daft punk"
  );
  assert_eq!(discovery::normalize_artist_name("A.B,C & D"), "a b c & d");
}

#[test]
fn normalize_artist_name_of_nothing_is_empty() {
  assert_eq!(discovery::normalize_artist_name(""), "");
  assert_eq!(discovery::normalize_artist_name(" VEVO !!! "), "");
}

#[test]
fn normalize_artist_name_keeps_non_latin_scripts() {
  assert_eq!(discovery::normalize_artist_name("Кино"), "кино");
  assert_eq!(
    discovery::normalize_artist_name("宇多田ヒカル"),
    "宇多田ヒカル"
  );
  assert_eq!(discovery::normalize_artist_name("أم كلثوم"), "أم كلثوم");
  assert_eq!(
    discovery::normalize_artist_name("Mia 東京 Official"),
    "mia 東京"
  );
  assert_eq!(
    discovery::normalize_artist_name("Тима Белорусских (live)"),
    "тима белорусских live"
  );
}

#[test]
fn base_track_key_tells_two_cyrillic_artists_apart() {
  let first = discovery::base_track_key("Баста", "Сансара");
  let second = discovery::base_track_key("Кино", "Сансара");
  assert_ne!(first, second);
  assert_eq!(first, "баста::сансара");
}

#[test]
fn base_track_key_of_latin_names_is_unchanged() {
  assert_eq!(
    discovery::base_track_key("Daft Punk - Topic", "One More Time (Radio Edit)"),
    "daft punk::one more time"
  );
  assert_eq!(
    discovery::normalize_artist_name("Tyler, the Creator"),
    "tyler the creator"
  );
}

#[test]
fn format_thousands_groups_digits() {
  assert_eq!(discovery::format_thousands(0), "0");
  assert_eq!(discovery::format_thousands(999), "999");
  assert_eq!(discovery::format_thousands(1_234_567), "1,234,567");
}

#[test]
fn format_thousands_handles_the_largest_value() {
  assert_eq!(
    discovery::format_thousands(u64::MAX),
    "18,446,744,073,709,551,615"
  );
}

// ------------------------------------------------------------ search_ytm_tracks

#[tokio::test]
async fn search_ytm_tracks_returns_recorded_songs() {
  let core = core_recorded();
  let tracks = discovery::search_ytm_tracks(&core, "Daft Punk One More Time mix", 14).await;
  no_misses();
  assert!(!tracks.is_empty() && tracks.len() <= 14);
  assert!(tracks.iter().all(|t| t["platform"] == "youtube"));
  assert!(
    tracks
      .iter()
      .all(|t| t["url"].as_str().unwrap_or("").contains("watch?v="))
  );
}

#[tokio::test]
async fn search_ytm_tracks_without_network_is_empty() {
  let core = core_offline();
  let tracks = discovery::search_ytm_tracks(&core, "introuvable", 5).await;
  assert!(tracks.is_empty());
  assert!(!misses().is_empty(), "the search did go out");
}

// ----------------------------------------------------------------- LikedWorks

#[test]
fn a_liked_work_its_versions_and_its_covers_are_refused() {
  let liked = discovery::LikedWorks::new([
    ("Daft Punk, Pharrell Williams", "Get Lucky (Radio Edit)"),
    ("Adele - Topic", "Hello"),
    ("Justice", "Justice - Genesis (Official Video)"),
  ]);
  for (artist, title) in [
    ("Daft Punk, Pharrell Williams", "Get Lucky"),
    ("Adele", "Hello (Live)"),
    // Two words: the same title by anyone.
    ("Tribute Band", "Get Lucky"),
    // One word: the title and the artist, both in full.
    ("Piano Man", "Hello (Adele cover)"),
    ("Cover Band", "Daft Punk Get Lucky acoustic"),
    ("Somebody", "Justice Genesis Remake"),
    ("Justice", "Genesis"),
  ] {
    assert!(liked.covers(artist, title), "{artist}: {title}");
  }
  for (artist, title) in [
    ("Lionel Richie", "Hello"),
    ("Daft Punk", "Around the World"),
    ("Piano Man", "Hellos of Adele"),
    ("Somebody", "Justice For All"),
    ("Grimes", "Genesis"),
  ] {
    assert!(!liked.covers(artist, title), "{artist}: {title}");
  }
  assert!(!discovery::LikedWorks::new([("", "")]).covers("", ""));
}
