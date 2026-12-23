//! `riff_core::services::search`.
//!
//! POST requests (YouTube) carry a JSON body: the handwritten fixtures rebuild this body with
//! the same payload as the code (same key order), otherwise the fixture key does not match.

use crate::common::{
  core_hand_written, core_offline, core_recorded, core_search_families, core_slow, json_of, misses,
  query, requests, write_fixture, write_fixture_with_body,
};
use riff_core::net::Family;
use riff_core::services::search::{
  self, YTM_CLIENT_VERSION, YTM_SONGS_PARAMS, direct_youtube_search, parse_ytm_songs,
  ytm_search_request, ytmusic_search,
};
use serde_json::{Value, json};

const YTM_URL: &str = "https://music.youtube.com/youtubei/v1/search?prettyPrint=false";
const YT_URL: &str = "https://www.youtube.com/youtubei/v1/search?prettyPrint=false";

fn no_misses() {
  let m = misses();
  assert!(m.is_empty(), "fixtures manquantes :\n{}", m.join("\n"));
}

/// Exact body sent by `ytm_search_request`.
fn ytm_payload(query: &str) -> Vec<u8> {
  let mut payload = json!({
    "context": { "client": { "clientName": "WEB_REMIX", "clientVersion": YTM_CLIENT_VERSION, "hl": "en", "gl": "US" } },
    "query": query
  });
  payload["params"] = json!(YTM_SONGS_PARAMS);
  serde_json::to_vec(&payload).expect("JSON")
}

/// Exact body sent by `direct_youtube_search`.
pub(crate) fn yt_payload(query: &str) -> Vec<u8> {
  let payload = json!({
    "context": { "client": { "clientName": "WEB", "clientVersion": "2.20250101.00.00", "hl": "en", "gl": "US" } },
    "query": query
  });
  serde_json::to_vec(&payload).expect("JSON")
}

/// Minimal YouTube search response: a music video.
const YT_RESULT: &str = r#"{"contents":{"twoColumnSearchResultsRenderer":{"primaryContents":{"sectionListRenderer":{"contents":[{"itemSectionRenderer":{"contents":[
  {"videoRenderer":{"videoId":"hw0000000aa","title":{"runs":[{"text":"Fake Song"}]},"ownerText":{"runs":[{"text":"Fake Artist - Topic"}]},"lengthText":{"simpleText":"3:21"},"thumbnail":{"thumbnails":[{"url":"https://i.ytimg.com/vi/hw0000000aa/hq.jpg"}]}}},
  {"adSlotRenderer":{}}
]}}]}}}}}"#;

#[tokio::test]
async fn search_returns_recorded_youtube_music_results() {
  let core = core_recorded();
  let (status, body) =
    json_of(search::search(&core, query(&[("q", "daft punk"), ("limit", "5")])).await);
  no_misses();
  assert_eq!(status, 200);
  assert_eq!(body["success"], true);
  let tracks = body["tracks"].as_array().expect("tracks");
  assert!(!tracks.is_empty() && tracks.len() <= 5);
  assert!(
    tracks
      .iter()
      .all(|t| t["platform"] == "youtube" && t["isCached"] == false)
  );
  assert!(body["hasMore"].is_boolean());
}

#[tokio::test]
async fn search_with_an_empty_query_returns_nothing() {
  let core = core_offline();
  let (status, body) = json_of(search::search(&core, query(&[("q", "  ")])).await);
  assert_eq!(
    (status, body),
    (
      200,
      json!({"success": true, "tracks": [], "hasMore": false})
    )
  );
  assert!(misses().is_empty());
}

#[tokio::test]
async fn search_without_network_reports_offline_and_tries_every_source() {
  let core = core_offline();
  let (status, body) = json_of(search::search(&core, query(&[("q", "zzz introuvable")])).await);
  assert_eq!(status, 200);
  assert_eq!(body["offline"], true);
  assert_eq!(body["success"], false);
  let missed = misses().join("\n");
  assert!(missed.contains("music.youtube.com") && missed.contains("api.deezer.com"));
}

#[tokio::test]
async fn parse_ytm_songs_reads_the_recorded_response() {
  // Recorded response read back via the replay transport.
  let core = core_recorded();
  let json_val = ytm_search_request(&core, "daft punk", Some(YTM_SONGS_PARAMS), 10_000, 0)
    .await
    .expect("recorded response");
  no_misses();
  let songs = parse_ytm_songs(&json_val);
  assert!(!songs.is_empty());
  assert!(
    songs
      .iter()
      .all(|s| s["id"].as_str().is_some_and(|id| !id.is_empty()))
  );
}

#[test]
fn parse_ytm_songs_of_an_unexpected_document_is_empty() {
  assert!(parse_ytm_songs(&json!({})).is_empty());
  assert!(parse_ytm_songs(&json!({"contents": 3})).is_empty());
  assert!(parse_ytm_songs(&Value::Null).is_empty());
}

#[tokio::test]
async fn ytmusic_search_maps_the_recorded_songs() {
  let core = core_recorded();
  let tracks = ytmusic_search(&core, "daft punk", 10_000, 0, false).await;
  no_misses();
  assert!(!tracks.is_empty());
  assert!(
    tracks
      .iter()
      .all(|t| t["url"].as_str().is_some_and(|u| u.contains("watch?v=")))
  );
}

#[tokio::test]
async fn ytmusic_search_without_network_is_empty_with_and_without_fallback() {
  let core = core_offline();
  assert!(
    ytmusic_search(&core, "rien", 1000, 1, false)
      .await
      .is_empty()
  );
  assert_eq!(misses().len(), 2, "one attempt plus one retry");
  assert!(
    ytmusic_search(&core, "rien", 1000, 0, true)
      .await
      .is_empty()
  );
  let missed = misses().join("\n");
  assert!(
    missed.contains("www.youtube.com"),
    "fallback to the direct search"
  );
}

#[tokio::test]
async fn ytm_search_request_returns_the_recorded_document() {
  let core = core_recorded();
  let value = ytm_search_request(&core, "daft punk", Some(YTM_SONGS_PARAMS), 10_000, 0).await;
  no_misses();
  assert!(value.is_some_and(|v| v.is_object()));
}

#[tokio::test]
async fn ytm_search_request_http_500_retries_then_gives_up() {
  let core = core_hand_written(|dir| {
    write_fixture_with_body(
      dir,
      "POST",
      YTM_URL,
      &ytm_payload("err500"),
      500,
      "Internal Server Error",
      "text/plain",
    );
  });
  let value = ytm_search_request(&core, "err500", Some(YTM_SONGS_PARAMS), 1000, 2).await;
  no_misses();
  assert!(value.is_none());
}

fn write_ytm(dir: &std::path::Path, q: &str, status: u16, body: &str) {
  write_fixture_with_body(
    dir,
    "POST",
    YTM_URL,
    &ytm_payload(q),
    status,
    body,
    "application/json",
  );
}

/// Folder and host of each request.
fn hosts() -> Vec<String> {
  requests()
    .iter()
    .map(|line| {
      let folder = line.split(' ').next().unwrap_or("");
      let host = line.split('/').nth(2).unwrap_or("");
      format!("{folder} {host}")
    })
    .collect()
}

const MAIN_YTM: &str = "main music.youtube.com";
const V4_YTM: &str = "v4 music.youtube.com";
const V6_YTM: &str = "v6 music.youtube.com";

async fn ask(core: &riff_core::core::Core, q: &str, retries: u32) -> Option<Value> {
  ytm_search_request(core, q, Some(YTM_SONGS_PARAMS), 1000, retries).await
}

#[tokio::test]
async fn a_search_refused_twice_stops_at_two_requests_then_falls_back() {
  for code in [403, 429] {
    let core = core_search_families(|main, v4, _| {
      write_ytm(main, "fake song", code, "Sorry");
      write_ytm(v4, "fake song", code, "Sorry");
      write_fixture_with_body(
        main,
        "POST",
        YT_URL,
        &yt_payload("fake song"),
        200,
        YT_RESULT,
        "application/json",
      );
    });
    let tracks = ytmusic_search(&core, "fake song", 1000, 2, true).await;
    assert_eq!(tracks.len(), 1, "{code}");
    assert_eq!(
      hosts(),
      [MAIN_YTM, V4_YTM, "main www.youtube.com"],
      "{code}"
    );
  }
}

#[tokio::test]
async fn the_family_that_answered_after_a_refusal_is_asked_first() {
  let core = core_search_families(|main, v4, v6| {
    write_ytm(main, "one", 403, "Sorry");
    write_ytm(v4, "one", 200, "{}");
    write_ytm(v4, "two", 403, "Sorry");
    write_ytm(v6, "two", 200, "{}");
    write_ytm(v6, "three", 200, "{}");
  });
  assert!(ask(&core, "one", 0).await.is_some());
  assert_eq!(hosts(), [MAIN_YTM, V4_YTM]);
  assert!(ask(&core, "two", 0).await.is_some());
  assert_eq!(hosts(), [V4_YTM, V6_YTM]);
  assert!(ask(&core, "three", 0).await.is_some());
  assert_eq!(hosts(), [V6_YTM]);
  assert_eq!(
    core.net.yt.preferred(),
    Family::V4,
    "playback keeps its own"
  );
}

#[tokio::test]
async fn a_remembered_family_that_stops_answering_is_forgotten() {
  let core = core_search_families(|main, v4, _| {
    write_ytm(main, "one", 403, "Sorry");
    write_ytm(v4, "one", 200, "{}");
    write_ytm(main, "two", 200, "{}");
  });
  assert!(ask(&core, "one", 0).await.is_some());
  let _ = requests();
  assert!(ask(&core, "two", 1).await.is_some());
  assert_eq!(hosts(), [V4_YTM, MAIN_YTM]);
}

#[tokio::test(start_paused = true)]
async fn a_slow_search_is_given_up_after_8_seconds() {
  let core = core_slow(std::time::Duration::from_secs(3), |dir| {
    write_ytm(dir, "slow", 500, "{}");
  });
  let started = tokio::time::Instant::now();
  assert!(ask(&core, "slow", 5).await.is_none());
  assert_eq!(started.elapsed().as_secs(), 8);
}

#[tokio::test]
async fn direct_youtube_search_parses_a_hand_written_response() {
  let core = core_hand_written(|dir| {
    write_fixture_with_body(
      dir,
      "POST",
      YT_URL,
      &yt_payload("fake song"),
      200,
      YT_RESULT,
      "application/json",
    );
  });
  let tracks = direct_youtube_search(&core.net.http_client, "fake song", true, 10).await;
  no_misses();
  assert_eq!(tracks.len(), 1);
  assert_eq!(tracks[0]["id"], "hw0000000aa");
  assert_eq!(tracks[0]["title"], "Fake Song");
  assert_eq!(tracks[0]["artist"], "Fake Artist");
  assert_eq!(tracks[0]["duration"], 201);
  assert_eq!(
    tracks[0]["url"],
    "https://www.youtube.com/watch?v=hw0000000aa"
  );
}

#[tokio::test]
async fn direct_youtube_search_http_500_and_missing_fixture_are_empty() {
  let core = core_hand_written(|dir| {
    write_fixture_with_body(
      dir,
      "POST",
      YT_URL,
      &yt_payload("err500"),
      500,
      "Internal Server Error",
      "text/plain",
    );
  });
  assert!(
    direct_youtube_search(&core.net.http_client, "err500", true, 10)
      .await
      .is_empty()
  );
  no_misses();
  assert!(
    direct_youtube_search(&core.net.http_client, "inconnu", true, 10)
      .await
      .is_empty()
  );
  assert_eq!(misses().len(), 1);
}

#[tokio::test]
async fn search_without_transport_reports_offline_for_each_youtube_platform() {
  for platform in ["ytmusic", "youtube"] {
    let core = core_offline();
    let (status, body) = json_of(
      search::search(
        &core,
        query(&[("q", "zzz introuvable"), ("platform", platform)]),
      )
      .await,
    );
    assert_eq!(status, 200);
    assert_eq!(
      body,
      json!({"success": false, "error": "Offline: no internet connection", "offline": true}),
      "{platform}"
    );
  }
  misses();
}

#[tokio::test]
async fn search_with_a_response_but_no_result_stays_a_success() {
  // YouTube unreachable, but Deezer answers (empty): this is not a transport outage.
  let core = core_hand_written(|dir| {
    write_fixture(
      dir,
      "GET",
      "https://api.deezer.com/search?q=aucun&limit=30",
      200,
      r#"{"data":[]}"#,
      "application/json",
    );
  });
  let (status, body) = json_of(search::search(&core, query(&[("q", "aucun")])).await);
  misses();
  assert_eq!(status, 200);
  assert_eq!(body["success"], true);
  assert_eq!(body["tracks"], json!([]));
}
