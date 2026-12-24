//! `riff_core::discovery`: one success test and one error test per public function.
//!
//! Success: recorded responses (`tests/fixtures/http`), zero missing fixtures required, value taken from the fixture.
//! Error: invalid input, missing fixture (network unavailable) or handwritten 500 response. Several
//! functions swallow the network failure and return an empty result: the test then checks that the request did
//! go out (`misses()` non-empty or 500 replayed).

use crate::common::{
  body, core_hand_written, core_http_500, core_offline, core_recorded, json_of, misses, requests,
  write_fixture, write_fixture_with_body,
};
use crate::radio::{client, initial_body, panel_doc, write_next};
use riff_core::discovery;
use riff_core::services::search::{YTM_CLIENT_VERSION, YTM_SONGS_PARAMS};
use serde_json::{Value, json};
use std::collections::HashSet;

fn no_misses() {
  let m = misses();
  assert!(m.is_empty(), "fixtures manquantes :\n{}", m.join("\n"));
}

/// Deezer candidates are matched on YouTube Music by a search whose query depends on the random draw of
/// the related tracks: no recorded fixture can cover it. Any other missing fixture still fails.
fn no_misses_but_deezer_matches() {
  let m: Vec<String> = misses()
    .into_iter()
    .filter(|line| !line.contains("youtube.com/youtubei/v1/search"))
    .collect();
  assert!(m.is_empty(), "fixtures manquantes :\n{}", m.join("\n"));
}

fn tracks_of(body: &Value) -> &Vec<Value> {
  body["tracks"].as_array().expect("tracks")
}

const DAFT_SEED: &str = r#"{"seeds":[{"title":"One More Time","artist":"Daft Punk"}],"limit":5}"#;

fn daft_seed() -> Value {
  json!({ "artist": "Daft Punk", "title": "One More Time", "id": "seed-id" })
}

// ------------------------------------------------------ resolve_candidate_obj

#[test]
fn resolve_candidate_obj_cleans_and_completes_the_candidate() {
  let cand =
    json!({"artist":"A","title":"T","match":0.9,"source":"deezer","seedWeight":3,"key":"k"});
  let out = discovery::resolve_candidate_obj(&cand).expect("objet");
  assert_eq!(out["searchQuery"], "A - T");
  assert_eq!(out["platform"], "youtube");
  assert!(!out["id"].as_str().unwrap_or("").is_empty());
  for dropped in ["match", "source", "seedWeight", "key"] {
    assert!(out.get(dropped).is_none(), "{dropped} must disappear");
  }
}

#[test]
fn resolve_candidate_obj_rejects_non_objects() {
  assert!(discovery::resolve_candidate_obj(&json!("text")).is_none());
  assert!(discovery::resolve_candidate_obj(&json!([1])).is_none());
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

#[test]
fn build_discovery_queries_uses_top_artists() {
  let profile = json!({ "topArtists": ["Daft Punk", {"name": "Justice"}] });
  let queries = discovery::build_discovery_queries(&profile);
  assert_eq!(queries.len(), 2);
  assert!(queries.contains(&"Daft Punk".to_string()));
  assert!(queries.contains(&"Justice".to_string()));
  let cyrillic = json!({ "topArtists": ["Кино"], "dominantScript": "Cyrillic" });
  assert_eq!(
    discovery::build_discovery_queries(&cyrillic),
    vec!["Кино".to_string(), "Кино похожие песни".to_string()]
  );
}

#[test]
fn build_discovery_queries_without_artists_falls_back_to_generic_queries() {
  assert_eq!(
    discovery::build_discovery_queries(&json!({})),
    vec![
      "synthwave chill".to_string(),
      "indie electronic".to_string()
    ]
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

// ------------------------------------------------------------------ dz_artist_id

#[tokio::test]
async fn dz_artist_id_finds_the_recorded_artist() {
  let core = core_recorded();
  assert_eq!(
    discovery::dz_artist_id(&core, "Daft Punk").await.as_deref(),
    Some("27")
  );
  no_misses();
}

#[tokio::test]
async fn dz_artist_id_fails_on_blank_name_and_on_http_500() {
  let core = core_offline();
  assert_eq!(discovery::dz_artist_id(&core, " VEVO ").await, None);
  assert!(misses().is_empty(), "empty name: no request");
  let core = core_http_500(&[(
    "GET",
    "https://api.deezer.com/search/artist?q=Daft%20Punk&limit=1",
  )]);
  assert_eq!(discovery::dz_artist_id(&core, "Daft Punk").await, None);
  no_misses();
}

// ------------------------------------------------------------ dz_related_tracks

#[tokio::test]
async fn dz_related_tracks_returns_deezer_candidates() {
  let core = core_recorded();
  let tracks = discovery::dz_related_tracks(&core, "Daft Punk").await;
  no_misses();
  assert!(!tracks.is_empty() && tracks.len() <= 24);
  assert!(tracks.iter().all(|t| t["source"] == "deezer"));
}

#[tokio::test]
async fn dz_related_tracks_without_network_is_empty() {
  let core = core_offline();
  assert!(
    discovery::dz_related_tracks(&core, "Daft Punk")
      .await
      .is_empty()
  );
  assert_eq!(misses().len(), 1, "only the artist search went out");
}

// -------------------------------------------------------------- dz_radio_tracks

#[tokio::test]
async fn dz_radio_tracks_returns_deezer_candidates() {
  let core = core_recorded();
  let tracks = discovery::dz_radio_tracks(&core, "Daft Punk").await;
  no_misses();
  assert!(!tracks.is_empty() && tracks.len() <= 25);
  assert!(tracks.iter().all(|t| t["match"] == 0.7));
}

#[tokio::test]
async fn dz_radio_tracks_http_500_on_the_radio_is_empty() {
  let core = core_hand_written(|dir| {
    write_fixture(
      dir,
      "GET",
      "https://api.deezer.com/search/artist?q=Daft%20Punk&limit=1",
      200,
      r#"{"data":[{"id":27}]}"#,
      "application/json",
    );
    write_fixture(
      dir,
      "GET",
      "https://api.deezer.com/artist/27/radio?limit=40",
      500,
      "Internal Server Error",
      "text/plain",
    );
  });
  assert!(
    discovery::dz_radio_tracks(&core, "Daft Punk")
      .await
      .is_empty()
  );
  no_misses();
}

// ---------------------------------------------------------------- yt_mix_tracks

#[tokio::test]
async fn yt_mix_tracks_returns_recorded_mix_entries() {
  let core = core_recorded();
  let tracks = discovery::yt_mix_tracks(&core, &daft_seed()).await;
  no_misses();
  assert!(!tracks.is_empty());
  assert!(
    tracks
      .iter()
      .all(|t| t["source"] == "ytmix" && t["playable"] == true)
  );
  assert!(tracks.iter().all(|t| t["id"] != "seed-id"));
}

#[tokio::test]
async fn yt_mix_tracks_with_empty_seed_or_without_network_is_empty() {
  let core = core_offline();
  assert!(discovery::yt_mix_tracks(&core, &json!({})).await.is_empty());
  assert!(misses().is_empty());
  assert!(
    discovery::yt_mix_tracks(&core, &daft_seed())
      .await
      .is_empty()
  );
  assert!(!misses().is_empty());
}

// ------------------------------------------------------------- gather_candidates

#[tokio::test]
async fn gather_candidates_merges_the_three_sources() {
  let core = core_recorded();
  let cands = discovery::gather_candidates(
    &core,
    &[json!({"artist":"Daft Punk","title":"One More Time","weight":2.0})],
  )
  .await;
  no_misses();
  assert!(cands.iter().any(|c| c["source"] == "ytmix"));
  assert!(cands.iter().any(|c| c["source"] == "deezer"));
  assert!(cands.iter().all(|c| c["seedWeight"] == 2.0));
}

#[tokio::test]
async fn gather_candidates_without_seeds_or_network_is_empty() {
  let core = core_offline();
  assert!(discovery::gather_candidates(&core, &[]).await.is_empty());
  let seeds = [daft_seed()];
  assert!(discovery::gather_candidates(&core, &seeds).await.is_empty());
  assert!(!misses().is_empty());
}

// -------------------------------------------------------------- rank_candidates

#[tokio::test]
async fn rank_candidates_groups_by_track_and_skips_heard_ones() {
  let core = core_offline();
  let cands = [
    json!({"artist":"Artist A","title":"Song One","match":1.0,"source":"deezer"}),
    json!({"artist":"Artist A","title":"Song One","match":1.0,"source":"deezer"}),
    json!({"artist":"Artist B","title":"Song Two","match":0.5,"source":"deezer"}),
    json!({"artist":"Artist C","title":"Heard","match":1.0,"source":"deezer"}),
  ];
  let heard: HashSet<String> = [riff_core::util::get_track_normalized_key(
    "Artist C", "Heard",
  )]
  .into_iter()
  .collect();
  let none = HashSet::new();
  let ranked = discovery::rank_candidates(&core, &cands, &json!({}), &heard, &none, &none, 4);
  assert_eq!(ranked.len(), 2);
  assert!(ranked.iter().all(|c| c["title"] != "Heard"));
  assert!(
    ranked
      .iter()
      .all(|c| c["rankScore"].is_number() && c["isTop"] == false)
  );
}

#[tokio::test]
async fn rank_candidates_of_nothing_is_empty() {
  let core = core_offline();
  let none = HashSet::new();
  assert!(discovery::rank_candidates(&core, &[], &json!({}), &none, &none, &none, 4).is_empty());
  let avoided: HashSet<String> = ["artist a".to_string()].into_iter().collect();
  let cands = [json!({"artist":"Artist A","title":"Song","match":1.0})];
  assert!(
    discovery::rank_candidates(&core, &cands, &json!({}), &none, &none, &avoided, 4).is_empty()
  );
}

// ---------------------------------------------------- score_discovery_candidate

fn candidate() -> Value {
  json!({
    "id": "abc123", "title": "Song One", "artist": "Artist A", "duration": 200,
    "url": "https://www.youtube.com/watch?v=abc123", "platform": "youtube"
  })
}

#[tokio::test]
async fn score_discovery_candidate_scores_a_playable_track() {
  let core = core_offline();
  let none = HashSet::new();
  let profile =
    json!({ "topArtists": ["artist a"], "dominantScript": "Latin", "typicalDuration": 200 });
  let (score, track) =
    discovery::score_discovery_candidate(&core, &candidate(), &profile, &none, &none)
      .expect("candidat retenu");
  // 1 (base) + 3 (known artist) + 1 (script) + 2 (duration) before the random draw [0, 1.5).
  assert!((7.0..8.5).contains(&score), "score {score}");
  assert_eq!(track["score"], json!(score));
}

#[tokio::test]
async fn score_discovery_candidate_rejects_heard_or_incomplete_tracks() {
  let core = core_offline();
  let none = HashSet::new();
  let heard_ids: HashSet<String> = ["abc123".to_string()].into_iter().collect();
  assert!(
    discovery::score_discovery_candidate(&core, &candidate(), &json!({}), &none, &heard_ids)
      .is_none()
  );
  let mut no_url = candidate();
  no_url["url"] = json!("");
  assert!(discovery::score_discovery_candidate(&core, &no_url, &json!({}), &none, &none).is_none());
  assert!(
    discovery::score_discovery_candidate(&core, &json!("x"), &json!({}), &none, &none).is_none()
  );
}

// ---------------------------------------------------------- recommend_vibe_tracks

#[tokio::test]
async fn recommend_vibe_tracks_returns_recorded_recommendations() {
  let core = core_recorded();
  let extra = json!({ "seeds": [daft_seed()] });
  let result = discovery::recommend_vibe_tracks(&core, &[], &[], 5, None, &extra).await;
  no_misses_but_deezer_matches();
  let tracks = tracks_of(&result);
  assert!(!tracks.is_empty() && tracks.len() <= 5);
  assert!(
    tracks
      .iter()
      .all(|t| t["id"].as_str().is_some_and(|s| !s.is_empty()))
  );
  assert_eq!(result["profile"]["dominantScript"], "Latin");
}

/// Liked seed: neither it nor one of its versions (live, extended, karaoke) comes back as a recommendation.
#[tokio::test]
async fn recommend_vibe_tracks_never_returns_a_version_of_a_liked_seed() {
  let core = core_recorded();
  let liked = json!({
    "id": "seed-id", "title": "One More Time", "artist": "Daft Punk", "platform": "youtube",
    "url": "https://www.youtube.com/watch?v=seed-id"
  });
  let extra = json!({ "seeds": [daft_seed()] });
  let result = discovery::recommend_vibe_tracks(&core, &[], &[liked], 10, None, &extra).await;
  no_misses_but_deezer_matches();
  let tracks = tracks_of(&result);
  let shown: Vec<String> = tracks
    .iter()
    .map(|t| format!("{} | {}", t["artist"], t["title"]))
    .collect();
  assert!(!tracks.is_empty());
  assert!(
    tracks
      .iter()
      .all(|t| riff_core::util::base_title(t["title"].as_str().unwrap_or("")) != "one more time"),
    "{shown:#?}"
  );
}

#[tokio::test]
async fn recommend_vibe_tracks_in_discovery_mode_skips_the_favorite_artists() {
  let core = core_recorded();
  let profile = json!({ "topArtists": ["Daft Punk", "Martin Solveig"] });
  let extra = json!({ "seeds": [daft_seed()], "discovery": true });
  let result = discovery::recommend_vibe_tracks(&core, &[], &[], 10, Some(&profile), &extra).await;
  no_misses_but_deezer_matches();
  let tracks = tracks_of(&result);
  let artists: Vec<String> = tracks
    .iter()
    .map(|t| discovery::normalize_artist_name(t["artist"].as_str().unwrap_or("")))
    .collect();
  assert!(!tracks.is_empty());
  assert!(
    artists
      .iter()
      .all(|a| a != "daft punk" && a != "martin solveig"),
    "{artists:?}"
  );
}

const YTM_URL: &str = "https://music.youtube.com/youtubei/v1/search?prettyPrint=false";

/// Hand-written YouTube Music "songs" search answering `query`, with the exact payload of `ytm_search_request`.
fn write_ytm_songs(dir: &std::path::Path, query: &str, songs: &[(&str, &str, &str)]) {
  let mut payload = json!({
    "context": { "client": { "clientName": "WEB_REMIX", "clientVersion": YTM_CLIENT_VERSION, "hl": "en", "gl": "US" } },
    "query": query
  });
  payload["params"] = json!(YTM_SONGS_PARAMS);
  let items: Vec<Value> = songs
    .iter()
    .map(|(id, title, artist)| {
      json!({ "musicResponsiveListItemRenderer": {
        "playlistItemData": { "videoId": id },
        "flexColumns": [
          { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": title }] } } },
          { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [
            { "text": artist }, { "text": " • " }, { "text": "Album" }, { "text": " • " }, { "text": "3:20" }
          ] } } }
        ]
      } })
    })
    .collect();
  let response = json!({ "contents": { "tabbedSearchResultsRenderer": { "tabs": [{ "tabRenderer": { "content": {
    "sectionListRenderer": { "contents": [{ "musicShelfRenderer": { "contents": items } }] }
  } } }] } } });
  let body = serde_json::to_vec(&payload).expect("JSON");
  write_fixture_with_body(
    dir,
    "POST",
    YTM_URL,
    &body,
    200,
    &response.to_string(),
    "application/json",
  );
}

/// Five liked tracks, the first by "Fav Artist": enough history for a recommendation.
fn liked_tracks() -> Vec<Value> {
  let mut liked = vec![json!({
    "id": "lovedsong01", "title": "Loved Song", "artist": "Fav Artist", "platform": "youtube",
    "url": "https://www.youtube.com/watch?v=lovedsong01"
  })];
  liked.extend((1..5).map(|n| {
    json!({
      "id": format!("likedtrack{n}"), "title": format!("Song {n}"), "artist": format!("Other Artist {n}"),
      "platform": "youtube", "url": format!("https://www.youtube.com/watch?v=likedtrack{n}")
    })
  }));
  liked
}

/// Fallback (no mix nor Deezer answer): the search for a favorite artist returns a liked track and another version
/// of it. Neither comes back, even when the search finds fewer tracks than the limit.
#[tokio::test]
async fn recommend_vibe_tracks_fallback_never_returns_a_liked_track_or_a_version_of_it() {
  let core = core_hand_written(|dir| {
    write_ytm_songs(
      dir,
      "Fav Artist",
      &[
        ("lovedsong01", "Loved Song", "Fav Artist"),
        ("lovededit01", "Loved Song (Radio Edit)", "Fav Artist"),
        ("newsong0001", "New Song", "Fav Artist"),
      ],
    );
  });
  let profile = json!({ "topArtists": ["Fav Artist"] });
  let result =
    discovery::recommend_vibe_tracks(&core, &[], &liked_tracks(), 5, Some(&profile), &json!({}))
      .await;
  let ids: Vec<&str> = tracks_of(&result)
    .iter()
    .filter_map(|t| t["id"].as_str())
    .collect();
  assert_eq!(ids, ["newsong0001"]);
}

/// Discovery mode without any candidate: no generic search ("Top Hits") fills the gap, even when it would answer.
#[tokio::test]
async fn recommend_vibe_tracks_without_candidates_runs_no_generic_search() {
  let core = core_hand_written(|dir| {
    write_ytm_songs(
      dir,
      "Fav Artist",
      &[("favsong0001", "Fav Song", "Fav Artist")],
    );
    write_ytm_songs(
      dir,
      "Top Hits",
      &[("hitsong0001", "Neon Drive", "New Artist")],
    );
  });
  let profile = json!({ "topArtists": ["Fav Artist"] });
  let extra = json!({ "discovery": true });
  let result =
    discovery::recommend_vibe_tracks(&core, &[], &liked_tracks(), 5, Some(&profile), &extra).await;
  assert_eq!(result["tracks"], json!([]));
}

#[tokio::test]
async fn recommend_vibe_tracks_with_too_little_history_returns_no_tracks() {
  let core = core_offline();
  let history = [
    json!({"id":"a1","title":"T","artist":"A","platform":"youtube","url":"https://www.youtube.com/watch?v=a1"}),
  ];
  let result = discovery::recommend_vibe_tracks(&core, &history, &[], 5, None, &json!({})).await;
  assert_eq!(result["tracks"], json!([]));
  assert_eq!(result["profile"]["trackCount"], 1);
  assert!(
    misses().is_empty(),
    "no request below the threshold of 5 tracks"
  );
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
    assert_ne!(&pair[0][..6], &pair[1][..6], "{ids:?}");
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
