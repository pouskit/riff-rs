//! YouTube Music radio: `services::ytm_radio` and `radio::radio_tracks`, over recorded InnerTube bodies.
//!
//! Fixtures are keyed by the exact request body: the helpers below rebuild the bytes the code sends.

use crate::common::{
  body, core_hand_written, core_offline, core_slow, json_of, misses, write_fixture,
  write_fixture_with_body,
};
use riff_core::core::{Core, MAX_BODY_BYTES};
use riff_core::radio;
use riff_core::services::search::{YTM_CLIENT_VERSION, YTM_SONGS_PARAMS};
use riff_core::services::ytm_radio::{parse_ytm_radio, ytm_next_request};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

const NEXT_URL: &str = "https://music.youtube.com/youtubei/v1/next?prettyPrint=false";
const SEARCH_URL: &str = "https://music.youtube.com/youtubei/v1/search?prettyPrint=false";
const SONG: &str = include_str!("../fixtures/ytm_next_radio_song.json");
const VIDEO: &str = include_str!("../fixtures/ytm_next_radio_video.json");
const CONTINUATION: &str = include_str!("../fixtures/ytm_next_radio_continuation.json");
const SEED_ID: &str = "SXoQHp2cQQc";

fn client() -> Value {
  json!({ "clientName": "WEB_REMIX", "clientVersion": YTM_CLIENT_VERSION, "hl": "en", "gl": "US" })
}

fn initial_body(id: &str) -> Vec<u8> {
  let payload = json!({
    "context": { "client": client() },
    "videoId": id,
    "playlistId": format!("RDAMVM{id}"),
    "isAudioOnly": true
  });
  serde_json::to_vec(&payload).expect("JSON")
}

fn continuation_body(token: &str) -> Vec<u8> {
  let payload = json!({ "context": { "client": client() }, "continuation": token });
  serde_json::to_vec(&payload).expect("JSON")
}

fn json_of_str(text: &str) -> Value {
  serde_json::from_str(text).expect("fixture JSON")
}

fn song_token() -> String {
  parse_ytm_radio(&json_of_str(SONG)).1.expect("continuation")
}

fn write_next(dir: &Path, request: &[u8], status: u16, response: &str) {
  write_fixture_with_body(
    dir,
    "POST",
    NEXT_URL,
    request,
    status,
    response,
    "application/json",
  );
}

/// Hand-written "songs" search answering `query`, with the exact payload of `ytm_search_request`.
fn write_search(dir: &Path, query: &str, songs: &[(&str, &str, &str, &str)]) {
  let mut payload = json!({ "context": { "client": client() }, "query": query });
  payload["params"] = json!(YTM_SONGS_PARAMS);
  let items: Vec<Value> = songs
    .iter()
    .map(|(id, title, artist, length)| {
      json!({ "musicResponsiveListItemRenderer": {
        "playlistItemData": { "videoId": id },
        "flexColumns": [
          { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": title }] } } },
          { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [
            { "text": artist }, { "text": " • " }, { "text": "Album" }, { "text": " • " }, { "text": length }
          ] } } }
        ]
      } })
    })
    .collect();
  let response = json!({ "contents": { "tabbedSearchResultsRenderer": { "tabs": [{ "tabRenderer": { "content": {
    "sectionListRenderer": { "contents": [{ "musicShelfRenderer": { "contents": items } }] }
  } } }] } } });
  write_fixture_with_body(
    dir,
    "POST",
    SEARCH_URL,
    &serde_json::to_vec(&payload).expect("JSON"),
    200,
    &response.to_string(),
    "application/json",
  );
}

fn no_next_request() {
  let m = misses();
  assert!(
    m.iter().all(|line| !line.contains("/v1/next")),
    "unexpected radio request:\n{}",
    m.join("\n")
  );
}

fn ids(body: &Value) -> Vec<String> {
  body["tracks"]
    .as_array()
    .expect("tracks")
    .iter()
    .map(|t| t["id"].as_str().expect("id").to_string())
    .collect()
}

async fn radio_of(core: &Arc<Core>, request: Value) -> (u16, Value) {
  json_of(radio::radio_tracks(core, body(&request.to_string())).await)
}

/// Panel with the given renderers, in the initial response shape.
fn panel_doc(contents: Value, continuation: Option<&str>) -> Value {
  let mut panel = json!({ "contents": contents });
  if let Some(token) = continuation {
    panel["continuations"] = json!([{ "nextRadioContinuationData": { "continuation": token } }]);
  }
  json!({ "contents": { "singleColumnMusicWatchNextResultsRenderer": { "tabbedRenderer": {
    "watchNextTabbedResultsRenderer": { "tabs": [{ "tabRenderer": { "content": {
      "musicQueueRenderer": { "content": { "playlistPanelRenderer": panel } }
    } } }] }
  } } } })
}

fn renderer(id: &str, title: &str, length: &str, kind: &str) -> Value {
  json!({ "playlistPanelVideoRenderer": {
    "videoId": id,
    "title": { "runs": [{ "text": title }] },
    "longBylineText": { "runs": [{ "text": "Some Artist" }, { "text": " • " }, { "text": "Some Album" }] },
    "lengthText": { "runs": [{ "text": length }] },
    "navigationEndpoint": { "watchEndpoint": { "videoId": id, "watchEndpointMusicSupportedConfigs": {
      "watchEndpointMusicConfig": { "musicVideoType": kind }
    } } }
  } })
}

// ------------------------------------------------------------------ parse_ytm_radio

#[test]
fn parse_song_fixture_reads_ten_tracks_with_album_and_continuation() {
  let (tracks, token) = parse_ytm_radio(&json_of_str(SONG));
  assert_eq!(tracks.len(), 10);
  let seed = &tracks[0];
  assert_eq!(seed["id"], SEED_ID);
  assert_eq!(seed["title"], "Alors on danse (Radio Edit)");
  assert_eq!(seed["artist"], "Stromae");
  assert_eq!(seed["album"], "Alors On Danse");
  assert_eq!(seed["duration"], 208);
  assert_eq!(seed["platform"], "youtube");
  assert!(
    seed["thumbnail"]
      .as_str()
      .is_some_and(|t| t.contains("w544-h544"))
  );
  let token = token.expect("continuation");
  assert!(token.starts_with("CDISOB"));
  let collab = tracks
    .iter()
    .find(|t| t["id"] == "cpAG-yY-34o")
    .expect("collab");
  assert_eq!(collab["artist"], "Martin Solveig & Good Times Ahead");
  assert_eq!(collab["album"], "Intoxicated (Edit)");
}

#[test]
fn parse_video_fixture_has_no_album_and_rejects_ugc() {
  let (tracks, token) = parse_ytm_radio(&json_of_str(VIDEO));
  assert_eq!(tracks.len(), 9);
  assert!(tracks.iter().all(|t| t["id"] != "kqrS_HQawaI"));
  let first = &tracks[0];
  assert_eq!(first["id"], "dQw4w9WgXcQ");
  assert_eq!(first["artist"], "Rick Astley");
  assert!(first.get("album").is_none());
  assert!(token.is_some());
}

#[test]
fn parse_continuation_fixture_reads_the_continuation_shape() {
  let (tracks, token) = parse_ytm_radio(&json_of_str(CONTINUATION));
  assert_eq!(tracks.len(), 10);
  assert_eq!(tracks[0]["id"], "xHxaa2pdLDE");
  assert!(token.is_some_and(|t| t.starts_with("CDISOB")));
}

#[test]
fn parse_unexpected_documents_are_empty() {
  for doc in [
    Value::Null,
    json!([]),
    json!({ "a": 1 }),
    json!({ "contents": 3 }),
    json!({ "continuationContents": { "playlistPanelContinuation": { "contents": "x" } } }),
    panel_doc(json!([{ "unknownRenderer": {} }, 5, null]), Some("tok")),
  ] {
    let (tracks, _) = parse_ytm_radio(&doc);
    assert!(tracks.is_empty(), "{doc}");
  }
  assert_eq!(parse_ytm_radio(&json!({ "a": 1 })), (vec![], None));
}

#[test]
fn parse_rejects_invalid_items() {
  let doc = panel_doc(
    json!([
      renderer("short", "Bad id", "3:00", "MUSIC_VIDEO_TYPE_ATV"),
      renderer("abc$efghijk", "Bad char", "3:00", "MUSIC_VIDEO_TYPE_ATV"),
      renderer("aaaaaaaaaaa", "   ", "3:00", "MUSIC_VIDEO_TYPE_ATV"),
      renderer("bbbbbbbbbbb", "Too long", "15:01", "MUSIC_VIDEO_TYPE_OMV"),
      renderer("ccccccccccc", "User upload", "3:00", "MUSIC_VIDEO_TYPE_UGC"),
      renderer("ddddddddddd", "Limit", "15:00", "MUSIC_VIDEO_TYPE_ATV"),
      renderer("eeeeeeeeeee", "Hours", "1:00:00", "MUSIC_VIDEO_TYPE_ATV"),
      { "playlistPanelVideoWrapperRenderer": { "primaryRenderer":
        renderer("fffffffffff", "Wrapped", "2:30", "MUSIC_VIDEO_TYPE_ATV") } }
    ]),
    None,
  );
  let (tracks, token) = parse_ytm_radio(&doc);
  let found: Vec<&str> = tracks.iter().filter_map(|t| t["id"].as_str()).collect();
  assert_eq!(found, ["ddddddddddd", "fffffffffff"]);
  assert_eq!(tracks[1]["duration"], 150);
  assert_eq!(token, None);
}

#[test]
fn parse_survives_huge_thumbnail_sizes() {
  let mut item = renderer("aaaaaaaaaaa", "Song", "3:00", "MUSIC_VIDEO_TYPE_ATV");
  item["playlistPanelVideoRenderer"]["thumbnail"] = json!({ "thumbnails": [
    { "url": "https://i.ytimg.com/vi/aaaaaaaaaaa/huge.jpg", "width": u64::MAX, "height": u64::MAX },
    { "url": "https://i.ytimg.com/vi/aaaaaaaaaaa/small.jpg", "width": 10, "height": 10 }
  ] });
  let (tracks, _) = parse_ytm_radio(&panel_doc(json!([item]), None));
  assert_eq!(tracks.len(), 1);
  assert_eq!(
    tracks[0]["thumbnail"],
    "https://i.ytimg.com/vi/aaaaaaaaaaa/huge.jpg"
  );
}

#[test]
fn parse_validates_the_continuation_token() {
  let item = || {
    json!([renderer(
      "aaaaaaaaaaa",
      "Song",
      "3:00",
      "MUSIC_VIDEO_TYPE_ATV"
    )])
  };
  let long = "a".repeat(513);
  for bad in ["", "has space", "bad!token", "tok\u{e9}n", long.as_str()] {
    let (_, token) = parse_ytm_radio(&panel_doc(item(), Some(bad)));
    assert_eq!(token, None, "{bad:?}");
  }
  let max = "a".repeat(512);
  for good in ["abc-DEF_123%3D=", max.as_str()] {
    let (_, token) = parse_ytm_radio(&panel_doc(item(), Some(good)));
    assert_eq!(token.as_deref(), Some(good));
  }
}

// ------------------------------------------------------------------ ytm_next_request

#[tokio::test]
async fn next_request_returns_the_json_body() {
  let core = core_hand_written(|dir| write_next(dir, &initial_body(SEED_ID), 200, SONG));
  let payload = json_of_str(&String::from_utf8(initial_body(SEED_ID)).expect("utf8"));
  let value = ytm_next_request(&core.net.http_client, &payload, 5_000, 0).await;
  assert!(value.is_some_and(|v| v.get("contents").is_some()));
}

#[tokio::test]
async fn next_request_rejects_a_body_over_two_mebibytes() {
  let huge = format!(r#"{{"filler":"{}"}}"#, "a".repeat(2 * 1024 * 1024 + 16));
  let core = core_hand_written(|dir| write_next(dir, &initial_body(SEED_ID), 200, &huge));
  let payload = json_of_str(&String::from_utf8(initial_body(SEED_ID)).expect("utf8"));
  assert!(
    ytm_next_request(&core.net.http_client, &payload, 5_000, 0)
      .await
      .is_none()
  );
}

#[tokio::test]
async fn next_request_fails_on_http_500_and_without_network() {
  let core = core_hand_written(|dir| write_next(dir, &initial_body(SEED_ID), 500, "oops"));
  let payload = json_of_str(&String::from_utf8(initial_body(SEED_ID)).expect("utf8"));
  assert!(
    ytm_next_request(&core.net.http_client, &payload, 5_000, 1)
      .await
      .is_none()
  );
  let offline = core_offline();
  assert!(
    ytm_next_request(&offline.net.http_client, &payload, 5_000, 0)
      .await
      .is_none()
  );
}

// ------------------------------------------------------------------ radio_tracks

#[tokio::test]
async fn radio_rejects_an_oversized_body() {
  let core = core_offline();
  let huge = " ".repeat(MAX_BODY_BYTES + 1);
  let (status, body) = json_of(radio::radio_tracks(&core, body(&huge)).await);
  assert_eq!(status, 413);
  assert_eq!(body["success"], false);
}

#[tokio::test]
async fn radio_from_a_video_id_removes_the_seed_and_returns_the_continuation() {
  let core = core_hand_written(|dir| write_next(dir, &initial_body(SEED_ID), 200, SONG));
  let (status, out) = radio_of(&core, json!({ "videoId": SEED_ID, "artist": "Stromae" })).await;
  assert_eq!(status, 200);
  assert_eq!(out["success"], true);
  assert_eq!(out["source"], "youtube");
  assert_eq!(out["seedId"], SEED_ID);
  assert_eq!(out["continuation"], song_token());
  let found = ids(&out);
  assert!(!found.is_empty() && found.len() <= 25);
  assert!(!found.iter().any(|id| id == SEED_ID));
  let unique: std::collections::HashSet<_> = found.iter().collect();
  assert_eq!(unique.len(), found.len());
}

#[tokio::test]
async fn radio_limit_is_clamped_between_five_and_fifty() {
  let core = core_hand_written(|dir| write_next(dir, &initial_body(SEED_ID), 200, SONG));
  let (_, out) = radio_of(&core, json!({ "videoId": SEED_ID, "limit": 1 })).await;
  assert_eq!(ids(&out).len(), 5);
  let (_, out) = radio_of(&core, json!({ "videoId": SEED_ID, "limit": "6" })).await;
  assert_eq!(ids(&out).len(), 6);
}

#[tokio::test]
async fn radio_invalid_json_is_an_empty_request_with_an_empty_deezer_result() {
  let core = core_offline();
  let (status, out) = json_of(radio::radio_tracks(&core, body("not json")).await);
  assert_eq!(status, 200);
  assert_eq!(out["source"], "deezer");
  assert_eq!(out["tracks"], json!([]));
  assert_eq!(out["continuation"], Value::Null);
}

#[tokio::test]
async fn radio_ignores_an_invalid_continuation() {
  let core = core_hand_written(|dir| write_next(dir, &initial_body(SEED_ID), 200, SONG));
  let (_, out) = radio_of(
    &core,
    json!({ "videoId": SEED_ID, "continuation": "bad token!" }),
  )
  .await;
  assert_eq!(out["source"], "youtube");
  assert!(!ids(&out).is_empty());
  assert_eq!(out["continuation"], song_token());
  assert!(misses().is_empty(), "{:?}", misses());
}

#[tokio::test]
async fn radio_follows_a_valid_continuation() {
  let token = song_token();
  let core = core_hand_written(|dir| {
    write_next(dir, &continuation_body(&token), 200, CONTINUATION);
  });
  let (_, out) = radio_of(
    &core,
    json!({ "videoId": SEED_ID, "continuation": token, "limit": 50 }),
  )
  .await;
  assert_eq!(out["source"], "youtube");
  assert!(ids(&out).iter().any(|id| id == "xHxaa2pdLDE"));
  assert_ne!(out["continuation"], json!(token));
  assert!(out["continuation"].is_string());
  assert!(misses().is_empty(), "{:?}", misses());
}

#[tokio::test]
async fn radio_with_a_failing_continuation_calls_the_initial_request() {
  let token = song_token();
  let core = core_hand_written(|dir| {
    write_next(dir, &continuation_body(&token), 500, "expired");
    write_next(dir, &initial_body(SEED_ID), 200, SONG);
  });
  let (_, out) = radio_of(&core, json!({ "videoId": SEED_ID, "continuation": token })).await;
  assert_eq!(out["source"], "youtube");
  assert!(ids(&out).iter().any(|id| id == "m26VDyOKkVc"));
  assert_eq!(out["continuation"], json!(token));
}

#[tokio::test]
async fn radio_filters_avoided_keys_and_artists() {
  let core = core_hand_written(|dir| write_next(dir, &initial_body(SEED_ID), 200, SONG));
  let (_, out) = radio_of(
    &core,
    json!({ "videoId": SEED_ID, "limit": 50, "avoid": { "artists": ["Stromae"], "keys": ["O_d3DXVb430"] } }),
  )
  .await;
  let found = ids(&out);
  assert!(!found.is_empty());
  assert!(
    !found
      .iter()
      .any(|id| id == "m26VDyOKkVc" || id == "O_d3DXVb430")
  );
}

#[tokio::test]
async fn radio_filters_avoided_ids() {
  let core = core_hand_written(|dir| write_next(dir, &initial_body(SEED_ID), 200, SONG));
  let (_, out) = radio_of(
    &core,
    json!({ "videoId": SEED_ID, "limit": 50, "avoid": { "ids": ["O_d3DXVb430", "m26VDyOKkVc"] } }),
  )
  .await;
  let found = ids(&out);
  assert!(!found.is_empty());
  assert!(
    !found
      .iter()
      .any(|id| id == "m26VDyOKkVc" || id == "O_d3DXVb430")
  );
}

#[tokio::test]
async fn radio_is_cached_by_video_id() {
  let core = core_hand_written(|dir| write_next(dir, &initial_body(SEED_ID), 200, SONG));
  let (_, first) = radio_of(&core, json!({ "videoId": SEED_ID })).await;
  let (_, second) = radio_of(&core, json!({ "videoId": SEED_ID })).await;
  assert_eq!(ids(&first), ids(&second));
  assert!(misses().is_empty());
}

// Hand-written Deezer chain: seed artist -> id 27, related artist 99 with two top tracks.
fn write_deezer(dir: &Path, seed_artist: &str) {
  let q = seed_artist.replace(' ', "%20");
  let get = |url: &str, text: &str| write_fixture(dir, "GET", url, 200, text, "application/json");
  get(
    &format!("https://api.deezer.com/search/artist?q={q}&limit=1"),
    r#"{"data":[{"id":27}]}"#,
  );
  get(
    "https://api.deezer.com/artist/27/related?limit=25",
    r#"{"data":[{"id":99,"name":"Rel Artist"}]}"#,
  );
  get(
    "https://api.deezer.com/artist/99/top?limit=15",
    r#"{"data":[{"title":"Song A","artist":{"name":"Rel Artist"}},{"title":"Song B","artist":{"name":"Rel Artist"}}]}"#,
  );
  get(
    "https://api.deezer.com/artist/27/radio?limit=40",
    r#"{"data":[]}"#,
  );
}

#[tokio::test]
async fn radio_falls_back_to_deezer_when_youtube_music_fails() {
  let core = core_hand_written(|dir| {
    write_next(dir, &initial_body(SEED_ID), 500, "oops");
    write_deezer(dir, "Seed Artist");
    write_search(
      dir,
      "Rel Artist Song A",
      &[("abcdefghijk", "Song A", "Rel Artist", "3:10")],
    );
  });
  let (status, out) = radio_of(
    &core,
    json!({ "videoId": SEED_ID, "artist": "Seed Artist", "title": "Seed Song", "limit": 10 }),
  )
  .await;
  assert_eq!(status, 200);
  assert_eq!(out["success"], true);
  assert_eq!(out["source"], "deezer");
  assert_eq!(out["continuation"], Value::Null);
  // "Song B" has no match on YouTube Music: removed. "Song A" carries a real id.
  assert_eq!(ids(&out), ["abcdefghijk"]);
  assert!(out["tracks"][0]["thumbnail"].is_string());
}

#[tokio::test]
async fn radio_youtube_only_never_asks_deezer() {
  let core = core_hand_written(|dir| write_next(dir, &initial_body(SEED_ID), 500, "oops"));
  let (_, out) = radio_of(
    &core,
    json!({ "videoId": SEED_ID, "artist": "Seed Artist", "title": "Seed Song", "youtubeOnly": true }),
  )
  .await;
  assert_eq!(out["source"], "youtube");
  assert_eq!(out["tracks"], json!([]));
  let missed = misses();
  assert!(
    missed.iter().all(|line| line.contains("/v1/next")),
    "{missed:?}"
  );
}

#[tokio::test]
async fn radio_youtube_only_sends_one_request_when_the_whole_page_is_known() {
  let core = core_hand_written(|dir| write_next(dir, &initial_body(SEED_ID), 200, SONG));
  let known: Vec<String> = parse_ytm_radio(&json_of_str(SONG))
    .0
    .iter()
    .map(|track| track["id"].as_str().expect("id").to_string())
    .collect();
  let (_, out) = radio_of(
    &core,
    json!({ "videoId": SEED_ID, "youtubeOnly": true, "avoid": { "ids": known } }),
  )
  .await;
  assert_eq!(out["tracks"], json!([]));
  assert!(misses().is_empty(), "{:?}", misses());
}

#[tokio::test]
async fn radio_youtube_only_does_not_search_a_seed_without_video_id() {
  let core = core_offline();
  let (_, out) = radio_of(
    &core,
    json!({ "artist": "Seed Artist", "title": "Seed Song", "youtubeOnly": true }),
  )
  .await;
  assert_eq!(out["source"], "youtube");
  assert_eq!(out["tracks"], json!([]));
  assert!(misses().is_empty(), "{:?}", misses());
}

#[tokio::test]
async fn radio_for_a_local_file_searches_the_song_then_follows_the_radio() {
  let core = core_hand_written(|dir| {
    write_search(
      dir,
      "Stromae Alors on danse",
      &[
        ("wrongwrong1", "Alors on danse", "Cover Band", "3:28"),
        (SEED_ID, "Alors On Danse", "Stromae", "3:28"),
      ],
    );
    write_next(dir, &initial_body(SEED_ID), 200, SONG);
  });
  let (_, out) = radio_of(
    &core,
    json!({ "artist": "Stromae", "title": "Alors on danse", "duration": 205 }),
  )
  .await;
  assert_eq!(out["source"], "youtube");
  assert_eq!(out["seedId"], SEED_ID);
  assert!(!ids(&out).is_empty());
  assert!(!ids(&out).iter().any(|id| id == SEED_ID));
  assert!(misses().is_empty(), "{:?}", misses());
}

#[tokio::test]
async fn radio_for_a_local_file_rejects_a_far_duration() {
  let core = core_hand_written(|dir| {
    write_search(
      dir,
      "Stromae Alors on danse",
      &[(SEED_ID, "Alors On Danse", "Stromae", "3:28")],
    );
    write_next(dir, &initial_body(SEED_ID), 200, SONG);
  });
  let (_, out) = radio_of(
    &core,
    json!({ "artist": "Stromae", "title": "Alors on danse", "duration": 400 }),
  )
  .await;
  assert_eq!(out["source"], "deezer");
  no_next_request();
}

#[tokio::test]
async fn radio_for_a_local_file_by_another_artist_does_not_use_youtube_radio() {
  let core = core_hand_written(|dir| {
    write_search(
      dir,
      "Stromae Alors on danse",
      &[(SEED_ID, "Alors On Danse", "Somebody Else", "3:28")],
    );
    write_next(dir, &initial_body(SEED_ID), 200, SONG);
  });
  let (_, out) = radio_of(
    &core,
    json!({ "artist": "Stromae", "title": "Alors on danse" }),
  )
  .await;
  assert_eq!(out["source"], "deezer");
  assert_eq!(out["tracks"], json!([]));
  no_next_request();
}

#[tokio::test]
async fn radio_for_a_song_unknown_to_youtube_music_falls_back_to_deezer() {
  let core = core_hand_written(|dir| {
    write_search(dir, "Seed Artist Seed Song", &[]);
    write_deezer(dir, "Seed Artist");
    write_search(
      dir,
      "Rel Artist Song B",
      &[("lmnopqrstuv", "Song B", "Rel Artist", "2:58")],
    );
  });
  let (_, out) = radio_of(
    &core,
    json!({ "artist": "Seed Artist", "title": "Seed Song" }),
  )
  .await;
  assert_eq!(out["source"], "deezer");
  assert_eq!(ids(&out), ["lmnopqrstuv"]);
  no_next_request();
}

#[tokio::test]
async fn radio_without_tags_does_not_search_youtube_music() {
  let core = core_offline();
  for request in [
    json!({ "artist": "Unknown Artist", "title": "Track 01" }),
    json!({ "artist": "Stromae", "title": "  " }),
    json!({}),
  ] {
    let (status, out) = radio_of(&core, request).await;
    assert_eq!(status, 200);
    assert_eq!(out["source"], "deezer");
    assert_eq!(out["tracks"], json!([]));
  }
  let m = misses();
  assert!(
    m.iter().all(|line| !line.contains("youtubei/v1/search")),
    "{m:?}"
  );
}

// ------------------------------------------------------------------ deadline

/// Time spent by a request on the paused clock.
async fn timed(core: &Arc<Core>, request: Value) -> (Duration, Value) {
  let start = tokio::time::Instant::now();
  let (status, out) = radio_of(core, request).await;
  assert_eq!(status, 200);
  assert_eq!(out["success"], true);
  (start.elapsed(), out)
}

#[tokio::test(start_paused = true)]
async fn a_slow_youtube_music_stops_at_the_deadline_and_keeps_the_seed_it_found() {
  // Each answer under the 8 s budget of a search, four of them over the deadline.
  let core = core_slow(Duration::from_secs(7), |dir| {
    write_search(
      dir,
      "Stromae Alors on danse",
      &[(SEED_ID, "Alors On Danse", "Stromae", "3:28")],
    );
    let seed_only = panel_doc(
      json!([renderer(
        SEED_ID,
        "Alors On Danse",
        "3:28",
        "MUSIC_VIDEO_TYPE_ATV"
      )]),
      Some(&song_token()),
    );
    write_next(dir, &initial_body(SEED_ID), 200, &seed_only.to_string());
    write_next(dir, &continuation_body(&song_token()), 500, "oops");
  });
  let (elapsed, out) = timed(
    &core,
    json!({ "artist": "Stromae", "title": "Alors on danse" }),
  )
  .await;
  assert_eq!(elapsed.as_secs(), 25);
  assert_eq!(out["source"], "youtube");
  assert_eq!(out["seedId"], SEED_ID);
  assert_eq!(out["continuation"], Value::Null);
  assert_eq!(out["tracks"], json!([]));
}

#[tokio::test(start_paused = true)]
async fn a_slow_deezer_fallback_stops_at_the_deadline_and_says_deezer() {
  let core = core_slow(Duration::from_secs(9), |dir| {
    write_next(dir, &initial_body(SEED_ID), 500, "oops");
    write_deezer(dir, "Seed Artist");
  });
  let (elapsed, out) = timed(
    &core,
    json!({ "videoId": SEED_ID, "artist": "Seed Artist", "title": "Seed Song" }),
  )
  .await;
  assert_eq!(elapsed.as_secs(), 25);
  assert_eq!(out["source"], "deezer");
  assert_eq!(out["seedId"], SEED_ID);
  assert_eq!(out["tracks"], json!([]));
}

// ------------------------------------------------------------------ Deezer candidates matched on YouTube Music

/// Deezer chain with only these titles in the artist radio, three times each: they rank above any mix track.
fn write_deezer_radio(dir: &Path, titles: &[String]) {
  write_deezer(dir, "Seed Artist");
  let get = |url: &str, text: &str| write_fixture(dir, "GET", url, 200, text, "application/json");
  get(
    "https://api.deezer.com/artist/27/related?limit=25",
    r#"{"data":[]}"#,
  );
  let items: Vec<Value> = titles
    .iter()
    .enumerate()
    .map(|(n, title)| json!({ "title": title, "artist": { "name": format!("Artist {n}") } }))
    .flat_map(|item| [item.clone(), item.clone(), item])
    .collect();
  get(
    "https://api.deezer.com/artist/27/radio?limit=40",
    &json!({ "data": items }).to_string(),
  );
}

#[tokio::test]
async fn deezer_candidates_take_the_id_of_the_same_song_only() {
  let titles: Vec<String> = ["Right", "Cover", "Missing", "Remaster"]
    .map(String::from)
    .to_vec();
  let core = core_hand_written(|dir| {
    write_next(dir, &initial_body(SEED_ID), 500, "oops");
    write_deezer_radio(dir, &titles);
    write_search(
      dir,
      "Artist 0 Right",
      &[
        ("wrongwrong0", "Wrong", "Artist 0", "3:00"),
        ("rightright0", "Right", "Artist 0", "3:10"),
      ],
    );
    write_search(
      dir,
      "Artist 1 Cover",
      &[("covercover1", "Cover", "Somebody Else", "3:00")],
    );
    write_search(dir, "Artist 2 Missing", &[]);
    write_search(
      dir,
      "Artist 3 Remaster",
      &[("remasterrr3", "Remaster (2011)", "Artist 3", "4:00")],
    );
  });
  let (_, out) = radio_of(
    &core,
    json!({ "videoId": SEED_ID, "artist": "Seed Artist", "title": "Seed Song" }),
  )
  .await;
  let mut found = ids(&out);
  found.sort();
  assert_eq!(found, ["remasterrr3", "rightright0"]);
  let right = out["tracks"]
    .as_array()
    .and_then(|tracks| tracks.iter().find(|t| t["id"] == "rightright0"))
    .expect("match");
  assert_eq!(right["title"], "Right");
  assert_eq!(right["artist"], "Artist 0");
  assert_eq!(right["duration"], 190);
  assert_eq!(right["platform"], "youtube");
}

#[tokio::test]
async fn an_unreachable_youtube_music_stops_the_matching_after_a_few_songs() {
  let titles: Vec<String> = (0..20).map(|n| format!("Song {n}")).collect();
  let core = core_hand_written(|dir| {
    write_next(dir, &initial_body(SEED_ID), 500, "oops");
    write_deezer_radio(dir, &titles);
  });
  let (_, out) = radio_of(
    &core,
    json!({ "videoId": SEED_ID, "artist": "Seed Artist", "title": "Seed Song", "limit": 25 }),
  )
  .await;
  assert_eq!(out["source"], "deezer");
  assert_eq!(out["tracks"], json!([]));
  let searches = misses()
    .iter()
    .filter(|line| line.contains("www.youtube.com/youtubei/v1/search"))
    .count();
  // The mix of the seed, four dead lookups, and at most three already started behind them.
  assert!((4..=8).contains(&searches), "{searches} searches");
}

/// The mix answers, then every match fails: its tracks already have an id and are all kept.
#[tokio::test]
async fn an_unreachable_youtube_music_keeps_the_candidates_that_have_an_id() {
  let titles: Vec<String> = (0..5).map(|n| format!("Song {n}")).collect();
  let mix: Vec<[String; 3]> = (0..14)
    .map(|n| {
      [
        format!("mixmixmix{n:02}"),
        format!("Mix song {n}"),
        format!("Mix artist {n}"),
      ]
    })
    .collect();
  let core = core_hand_written(|dir| {
    write_next(dir, &initial_body(SEED_ID), 500, "oops");
    write_deezer_radio(dir, &titles);
    let songs: Vec<(&str, &str, &str, &str)> = mix
      .iter()
      .map(|[id, title, artist]| (id.as_str(), title.as_str(), artist.as_str(), "3:00"))
      .collect();
    write_search(dir, "Seed Artist Seed Song mix", &songs);
  });
  let (_, out) = radio_of(
    &core,
    json!({ "videoId": SEED_ID, "artist": "Seed Artist", "title": "Seed Song", "limit": 50 }),
  )
  .await;
  let mut found = ids(&out);
  found.sort();
  let expected: Vec<&String> = mix.iter().map(|[id, _, _]| id).collect();
  assert_eq!(found.iter().collect::<Vec<_>>(), expected);
}

#[tokio::test]
async fn an_unreachable_youtube_music_does_not_cache_an_empty_mix() {
  let core = core_offline();
  let seed = json!({ "artist": "Seed Artist", "title": "Seed Song" });
  assert!(
    riff_core::discovery::yt_mix_tracks(&core, &seed)
      .await
      .is_empty()
  );
  assert!(core.caches.yt_mix_cache.lock().expect("cache").is_empty());
}

#[tokio::test]
async fn a_first_page_already_known_gives_the_page_after_it() {
  let token = song_token();
  let core = core_hand_written(|dir| {
    write_next(dir, &initial_body(SEED_ID), 200, SONG);
    write_next(dir, &continuation_body(&token), 200, CONTINUATION);
  });
  let known: Vec<Value> = parse_ytm_radio(&json_of_str(SONG))
    .0
    .iter()
    .map(|t| t["id"].clone())
    .collect();
  let (_, out) = radio_of(
    &core,
    json!({ "videoId": SEED_ID, "artist": "Stromae", "title": "Alors on danse", "avoid": { "ids": known } }),
  )
  .await;
  assert_eq!(out["source"], "youtube");
  assert!(ids(&out).iter().any(|id| id == "xHxaa2pdLDE"));
  assert!(out["continuation"].is_string());
  assert_ne!(out["continuation"], json!(token));
}
