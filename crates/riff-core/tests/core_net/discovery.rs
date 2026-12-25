//! `riff_core::discovery`: one success test and one error test per public function.
//!
//! Success: recorded responses (`tests/fixtures/http`), zero missing fixtures required, value taken from the fixture.
//! Error: invalid input, missing fixture (network unavailable) or handwritten 500 response. Several
//! functions swallow the network failure and return an empty result: the test then checks that the request did
//! go out (`misses()` non-empty or 500 replayed).

use crate::common::{
  body, core_hand_written, core_offline, core_recorded, json_of, misses, requests,
};
use crate::radio::{client, initial_body, panel_doc, write_next};
use riff_core::discovery;
use serde_json::{Value, json};
use std::collections::HashSet;

fn no_misses() {
  let m = misses();
  assert!(m.is_empty(), "fixtures manquantes :\n{}", m.join("\n"));
}

fn tracks_of(body: &Value) -> &Vec<Value> {
  body["tracks"].as_array().expect("tracks")
}

const DAFT_SEED: &str = r#"{"seeds":[{"title":"One More Time","artist":"Daft Punk"}],"limit":5}"#;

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
fn has_cyrillic_detects_the_script() {
  assert!(discovery::has_cyrillic("Привет"));
  assert!(discovery::has_cyrillic("mix Кино"));
}

#[test]
fn has_cyrillic_rejects_latin_and_empty() {
  assert!(!discovery::has_cyrillic("Daft Punk"));
  assert!(!discovery::has_cyrillic(""));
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

#[test]
fn pick_weighted_seeds_picks_distinct_seeds_up_to_the_count() {
  let seeds: Vec<Value> = (0..6)
    .map(|i| json!({ "title": i, "weight": 1.0 }))
    .collect();
  let picked = discovery::pick_weighted_seeds(&seeds, 4);
  assert_eq!(picked.len(), 4);
  let titles: HashSet<String> = picked.iter().map(|s| s["title"].to_string()).collect();
  assert_eq!(titles.len(), 4, "without replacement");
  assert_eq!(discovery::pick_weighted_seeds(&seeds, 99).len(), 6);
}

#[test]
fn pick_weighted_seeds_with_no_seed_or_count_is_empty() {
  assert!(discovery::pick_weighted_seeds(&[], 4).is_empty());
  assert!(discovery::pick_weighted_seeds(&[json!({"title":"a"})], 0).is_empty());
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

// ------------------------------------------------------- vibe_recommendations

const SEED_A: &str = "seedaaaaaaa";
const SEED_B: &str = "seedbbbbbbb";
const SEED_H: &str = "seedhhhhhhh";

/// A radio panel of `(id, title, artist)`.
fn radio_doc(tracks: &[(&str, &str, &str)], continuation: Option<&str>) -> String {
  let items: Vec<Value> = tracks
    .iter()
    .map(|(id, title, artist)| {
      json!({ "playlistPanelVideoRenderer": {
        "videoId": id,
        "title": { "runs": [{ "text": title }] },
        "longBylineText": { "runs": [{ "text": artist }] },
        "lengthText": { "runs": [{ "text": "3:00" }] },
        "navigationEndpoint": { "watchEndpoint": { "videoId": id, "watchEndpointMusicSupportedConfigs": {
          "watchEndpointMusicConfig": { "musicVideoType": "MUSIC_VIDEO_TYPE_ATV" }
        } } }
      } })
    })
    .collect();
  panel_doc(json!(items), continuation).to_string()
}

fn write_radio(dir: &std::path::Path, seed: &str, tracks: &[(&str, &str, &str)]) {
  write_next(dir, &initial_body(seed), 200, &radio_doc(tracks, None));
}

fn seed(id: &str, title: &str, artist: &str) -> Value {
  json!({ "id": id, "title": title, "artist": artist, "platform": "youtube" })
}

fn two_seeds() -> Value {
  json!([
    seed(SEED_A, "Seed A", "Artist A"),
    seed(SEED_B, "Seed B", "Artist B")
  ])
}

fn two_radios(dir: &std::path::Path) {
  write_radio(
    dir,
    SEED_A,
    &[
      ("trackaaaaa1", "Alpha One", "Alpha"),
      ("trackaaaaa2", "Alpha Two", "Banned"),
      ("trackaaaaa3", "Alpha Three", "Top Artist"),
    ],
  );
  write_radio(
    dir,
    SEED_B,
    &[
      ("trackbbbbb1", "Beta One", "Beta"),
      ("trackbbbbb2", "Beta Two", "Fav Artist & Friend"),
      ("trackbbbbb3", "Beta Three", "Gamma"),
    ],
  );
}

async fn vibe(core: &std::sync::Arc<riff_core::core::Core>, request: Value) -> Value {
  let (status, out) =
    json_of(discovery::vibe_recommendations(core, body(&request.to_string())).await);
  assert_eq!(status, 200);
  assert_eq!(out["success"], true);
  out
}

fn found(out: &Value) -> Vec<&str> {
  tracks_of(out)
    .iter()
    .filter_map(|track| track["id"].as_str())
    .collect()
}

fn sorted(out: &Value) -> Vec<&str> {
  let mut ids = found(out);
  ids.sort_unstable();
  ids
}

#[tokio::test]
async fn vibe_alternates_the_radios_of_two_seeds() {
  let core = core_hand_written(two_radios);
  let out = vibe(&core, json!({ "seeds": two_seeds() })).await;
  let ids = found(&out);
  assert_eq!(ids.len(), 6);
  for pair in ids.chunks(2) {
    assert_ne!(pair[0].split_at(6).0, pair[1].split_at(6).0, "{ids:?}");
  }
  assert_eq!(out["profile"], json!({}));
  let profile = json!({ "topArtists": ["Top Artist"], "trackCount": 9 });
  let out = vibe(
    &core,
    json!({ "seeds": two_seeds(), "clientProfile": profile, "limit": 1 }),
  )
  .await;
  assert_eq!(out["profile"], profile);
  assert_eq!(found(&out).len(), 4, "limit of 4 at least");
  no_misses();
}

#[tokio::test]
async fn vibe_respects_avoid_and_discovery() {
  let core = core_hand_written(two_radios);
  let request = json!({
    "seeds": two_seeds(),
    "avoid": { "artists": ["Banned"], "ids": ["trackbbbbb3"] },
    "favorites": [seed("favfavfavfa", "Loved", "Fav Artist")],
    "clientProfile": { "topArtists": ["Top Artist"] }
  });
  assert_eq!(
    sorted(&vibe(&core, request.clone()).await),
    ["trackaaaaa1", "trackaaaaa3", "trackbbbbb1", "trackbbbbb2"]
  );
  let mut discovery = request;
  discovery["discovery"] = json!(true);
  assert_eq!(
    sorted(&vibe(&core, discovery).await),
    ["trackaaaaa1", "trackbbbbb1"]
  );
}

#[tokio::test]
async fn vibe_never_returns_a_cover_of_the_favorites() {
  let favorites = json!([
    seed("likedaaaaaa", "Get Lucky", "Daft Punk"),
    seed("likedbbbbbb", "One More Time", "Daft Punk"),
    seed("likedcccccc", "Hello", "Adele"),
  ]);
  let core = core_hand_written(|dir| {
    for id in ["likedaaaaaa", "likedbbbbbb", "likedcccccc"] {
      write_radio(
        dir,
        id,
        &[
          ("coveraaaaa1", "Get Lucky (Daft Punk cover)", "Cover Band"),
          ("coveraaaaa2", "One More Time", "Tribute"),
          ("coveraaaaa3", "One More Time (Live)", "Daft Punk"),
          ("coveraaaaa4", "Daft Punk - Get Lucky", "Uploader"),
          ("coveraaaaa5", "Hello (Adele Cover)", "Singer"),
          ("newnewnewn1", "Hello", "Lionel Richie"),
          ("newnewnewn2", "Fresh Song", "New Artist"),
        ],
      );
    }
  });
  let out = vibe(&core, json!({ "favorites": favorites })).await;
  assert_eq!(sorted(&out), ["newnewnewn1", "newnewnewn2"]);
  no_misses();
}

#[tokio::test]
async fn vibe_goes_on_from_the_last_heard_track_when_nothing_is_new() {
  let heard = [("heardaaaaa1", "Heard One", "Alpha")];
  let core = core_hand_written(|dir| {
    write_radio(dir, SEED_A, &heard);
    write_radio(dir, SEED_B, &heard);
    write_next(
      dir,
      &initial_body(SEED_H),
      200,
      &radio_doc(&heard, Some("nextpage")),
    );
    let next = json!({ "context": { "client": client() }, "continuation": "nextpage" });
    let page = radio_doc(&[("freshfresh1", "Fresh", "Delta")], None);
    let items = serde_json::from_str::<Value>(&page).expect("JSON")["contents"]
      ["singleColumnMusicWatchNextResultsRenderer"]["tabbedRenderer"]["watchNextTabbedResultsRenderer"]
      ["tabs"][0]["tabRenderer"]["content"]["musicQueueRenderer"]["content"]["playlistPanelRenderer"]["contents"]
      .clone();
    let page =
      json!({ "continuationContents": { "playlistPanelContinuation": { "contents": items } } });
    write_next(
      dir,
      &serde_json::to_vec(&next).expect("JSON"),
      200,
      &page.to_string(),
    );
  });
  let history = json!([
    seed(SEED_H, "Last", "Artist H"),
    seed("heardaaaaa1", "Heard One", "Alpha"),
  ]);
  let out = vibe(&core, json!({ "seeds": two_seeds(), "history": history })).await;
  assert_eq!(found(&out), ["freshfresh1"]);
}

#[tokio::test]
async fn vibe_without_any_seed_asks_nothing() {
  let core = core_offline();
  let _ = requests();
  for request in [
    json!({}),
    json!({ "seeds": [{ "title": "No artist" }, 4, null] }),
  ] {
    let out = vibe(&core, request).await;
    assert_eq!(out["tracks"], json!([]));
  }
  assert!(requests().is_empty());
}

#[tokio::test]
async fn vibe_recommendations_answers_the_recorded_request() {
  let core = core_recorded();
  let request =
    r#"{"seeds":[{"title":"Alors on danse","artist":"Stromae","id":"SXoQHp2cQQc"}],"limit":5}"#;
  let (status, body) = json_of(discovery::vibe_recommendations(&core, body(request)).await);
  no_misses();
  assert_eq!(status, 200);
  assert_eq!(body["success"], true);
  assert_eq!(tracks_of(&body).len(), 5);
}

#[tokio::test]
async fn vibe_recommendations_rejects_an_oversized_body() {
  let core = core_offline();
  let huge = "x".repeat(riff_core::core::MAX_BODY_BYTES + 1);
  let (status, body) = json_of(discovery::vibe_recommendations(&core, body(&huge)).await);
  assert_eq!(status, 413);
  assert_eq!(body["error"], "payload too large");
}

#[tokio::test]
async fn vibe_recommendations_without_network_has_no_tracks() {
  let core = core_offline();
  let (status, body) = json_of(discovery::vibe_recommendations(&core, body(DAFT_SEED)).await);
  assert_eq!(status, 200);
  assert_eq!(tracks_of(&body).len(), 0);
  assert!(!misses().is_empty());
}
