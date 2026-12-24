//! YouTube Music radio: `services::ytm_radio` and `radio::radio_tracks`, over recorded InnerTube bodies.
//!
//! Fixtures are keyed by the exact request body: the helpers below rebuild the bytes the code sends.

use crate::common::{
  body, core_hand_written, core_offline, core_slow, json_of, misses, requests,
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
const BROWSE_URL: &str = "https://music.youtube.com/youtubei/v1/browse?prettyPrint=false";
const ARTIST_PAGE: &str = include_str!("../fixtures/ytm_browse_artist.json");
const ARTIST_RADIO: &str = include_str!("../fixtures/ytm_next_radio_artist.json");
const ARTISTS_FILTER: &str = "EgWKAQIgAWoSEAUQCRAEEAMQChAOEBAQFRAR";
const DAFT_ID: &str = "UCRr1xG_2WIDs18a6cIiCxeA";
/// Radio list of the artist in `ARTIST_PAGE`.
const DAFT_RADIO: &str = "RDEMni3jl65KF37F9JYsJM8DGg";

pub(crate) fn client() -> Value {
  json!({ "clientName": "WEB_REMIX", "clientVersion": YTM_CLIENT_VERSION, "hl": "en", "gl": "US" })
}

pub(crate) fn initial_body(id: &str) -> Vec<u8> {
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

pub(crate) fn write_next(dir: &Path, request: &[u8], status: u16, response: &str) {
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
pub(crate) fn panel_doc(contents: Value, continuation: Option<&str>) -> Value {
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
async fn radio_invalid_json_is_an_empty_request_with_an_empty_result() {
  let core = core_offline();
  let (status, out) = json_of(radio::radio_tracks(&core, body("not json")).await);
  assert_eq!(status, 200);
  assert_eq!(out["source"], "youtube");
  assert_eq!(out["tracks"], json!([]));
  assert_eq!(out["continuation"], Value::Null);
  assert!(misses().is_empty(), "{:?}", misses());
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

// ------------------------------------------------------------------ radio of the artist

/// Search of the artist `name` answering these `(id, name)` rows.
fn write_artist_search(dir: &Path, name: &str, artists: &[(&str, &str)]) {
  let payload =
    json!({ "context": { "client": client() }, "query": name, "params": ARTISTS_FILTER });
  let rows: Vec<Value> = artists
    .iter()
    .map(|(id, name)| {
      json!({ "musicResponsiveListItemRenderer": {
        "flexColumns": [
          { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": name }] } } },
          { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Artist" }] } } }
        ],
        "navigationEndpoint": { "browseEndpoint": {
          "browseId": id,
          "browseEndpointContextSupportedConfigs": { "browseEndpointContextMusicConfig": {
            "pageType": "MUSIC_PAGE_TYPE_ARTIST"
          } }
        } }
      } })
    })
    .collect();
  let response = json!({ "contents": { "tabbedSearchResultsRenderer": { "tabs": [{ "tabRenderer": { "content": {
    "sectionListRenderer": { "contents": [{ "musicShelfRenderer": { "contents": rows } }] }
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

/// Search, page and radio of Daft Punk.
fn write_daft_artist(dir: &Path) {
  write_artist_search(dir, "Daft Punk", &[(DAFT_ID, "Daft Punk")]);
  write_fixture_with_body(
    dir,
    "POST",
    BROWSE_URL,
    &serde_json::to_vec(&json!({ "context": { "client": client() }, "browseId": DAFT_ID }))
      .expect("JSON"),
    200,
    ARTIST_PAGE,
    "application/json",
  );
  let list =
    json!({ "context": { "client": client() }, "playlistId": DAFT_RADIO, "isAudioOnly": true });
  write_next(
    dir,
    &serde_json::to_vec(&list).expect("JSON"),
    200,
    ARTIST_RADIO,
  );
}

/// The song radio answers nothing, the artist is known.
fn core_without_song_radio() -> Arc<Core> {
  core_hand_written(|dir| {
    let empty = panel_doc(json!([]), None).to_string();
    write_next(dir, &initial_body(SEED_ID), 200, &empty);
    write_daft_artist(dir);
  })
}

fn daft_request() -> Value {
  json!({ "videoId": SEED_ID, "artist": "Daft Punk", "title": "Seed Song" })
}

fn artist_radio_ids() -> Vec<String> {
  parse_ytm_radio(&json_of_str(ARTIST_RADIO))
    .0
    .iter()
    .map(|track| track["id"].as_str().expect("id").to_string())
    .collect()
}

#[tokio::test]
async fn a_song_without_a_radio_gets_the_radio_of_its_artist() {
  let core = core_without_song_radio();
  let _ = requests();
  let (_, out) = radio_of(&core, daft_request()).await;
  assert_eq!(out["source"], "youtube");
  assert_eq!(out["seedId"], SEED_ID);
  let found = ids(&out);
  assert!(!found.is_empty(), "{:?}", misses());
  assert!(found.iter().all(|id| artist_radio_ids().contains(id)));
  assert!(misses().is_empty(), "{:?}", misses());
  // The song radio, then three requests: search, page and radio of the artist.
  assert_eq!(requests().len(), 4);
  // The page and the radio are cached.
  let (_, again) = radio_of(&core, daft_request()).await;
  assert_eq!(ids(&again), found);
  assert_eq!(requests().len(), 1);
}

#[tokio::test]
async fn the_first_artist_of_a_collaboration_is_the_one_asked() {
  let core = core_without_song_radio();
  let (_, out) = radio_of(
    &core,
    json!({ "videoId": SEED_ID, "artist": "Daft Punk, Pharrell Williams - Topic", "title": "Seed Song" }),
  )
  .await;
  assert!(!ids(&out).is_empty());
  assert!(misses().is_empty(), "{:?}", misses());
}

#[tokio::test]
async fn a_background_radio_asks_the_artist_only_when_told_to() {
  let core = core_without_song_radio();
  let mut request = daft_request();
  request["youtubeOnly"] = json!(true);
  let _ = requests();
  let (_, out) = radio_of(&core, request.clone()).await;
  assert_eq!(out["source"], "youtube");
  assert_eq!(out["tracks"], json!([]));
  assert_eq!(requests().len(), 1);
  request["artistFallback"] = json!(true);
  let (_, out) = radio_of(&core, request).await;
  assert!(!ids(&out).is_empty());
  assert!(misses().is_empty(), "{:?}", misses());
}

#[tokio::test]
async fn an_artist_with_namesakes_gives_no_fallback() {
  let core = core_hand_written(|dir| {
    write_next(dir, &initial_body(SEED_ID), 500, "oops");
    write_daft_artist(dir);
    write_artist_search(
      dir,
      "Daft Punk",
      &[
        (DAFT_ID, "Daft Punk"),
        ("UCnamesake00000000000000", "Daft Punk"),
      ],
    );
  });
  let (_, out) = radio_of(&core, daft_request()).await;
  assert_eq!(out["source"], "youtube");
  assert_eq!(out["tracks"], json!([]));
  assert!(
    misses().iter().all(|line| !line.contains(DAFT_RADIO)),
    "no radio of an uncertain artist"
  );
}

// ------------------------------------------------------------------ radio of an artist by id

fn daft_page_body() -> Vec<u8> {
  serde_json::to_vec(&json!({ "context": { "client": client() }, "browseId": DAFT_ID }))
    .expect("JSON")
}

/// What the home row asks for a chosen artist.
fn chosen_request(id: &str) -> Value {
  json!({ "artistId": id, "artist": "Daft Punk", "youtubeOnly": true, "artistFallback": true })
}

#[tokio::test]
async fn an_artist_id_costs_the_page_and_its_radio() {
  let core = core_hand_written(write_daft_artist);
  let _ = requests();
  let (_, out) = radio_of(&core, chosen_request(DAFT_ID)).await;
  let found = ids(&out);
  assert!(!found.is_empty(), "{:?}", misses());
  assert!(found.iter().all(|id| artist_radio_ids().contains(id)));
  assert!(misses().is_empty(), "{:?}", misses());
  assert_eq!(requests().len(), 2);
}

#[tokio::test]
async fn an_artist_without_radio_gives_the_radio_of_their_first_track() {
  let mut page = json_of_str(ARTIST_PAGE);
  let header = page["header"]["musicImmersiveHeaderRenderer"]
    .as_object_mut()
    .expect("header");
  assert!(header.remove("startRadioButton").is_some());
  let first = page["contents"]["singleColumnBrowseResultsRenderer"]["tabs"][0]["tabRenderer"]
    ["content"]["sectionListRenderer"]["contents"][0]["musicShelfRenderer"]["contents"][0]
    ["musicResponsiveListItemRenderer"]["flexColumns"][0]
    ["musicResponsiveListItemFlexColumnRenderer"]["text"]["runs"][0]["navigationEndpoint"]
    ["watchEndpoint"]["videoId"]
    .as_str()
    .expect("first track")
    .to_string();
  let core = core_hand_written(|dir| {
    write_fixture_with_body(
      dir,
      "POST",
      BROWSE_URL,
      &daft_page_body(),
      200,
      &page.to_string(),
      "application/json",
    );
    write_next(dir, &initial_body(&first), 200, SONG);
  });
  let _ = requests();
  let (_, out) = radio_of(&core, chosen_request(DAFT_ID)).await;
  assert!(!ids(&out).is_empty(), "{:?}", misses());
  assert!(!ids(&out).contains(&first));
  assert!(misses().is_empty(), "{:?}", misses());
  assert_eq!(requests().len(), 2);
}

#[tokio::test]
async fn a_wrong_artist_id_is_ignored() {
  let core = core_without_song_radio();
  let mut request = daft_request();
  request["artistId"] = json!("UC../../evil");
  let (_, out) = radio_of(&core, request).await;
  assert!(!ids(&out).is_empty(), "as without the key");
  assert!(misses().is_empty(), "{:?}", misses());
}

#[tokio::test]
async fn a_failing_artist_page_gives_an_empty_radio() {
  let core = core_hand_written(|dir| {
    write_daft_artist(dir);
    write_fixture_with_body(
      dir,
      "POST",
      BROWSE_URL,
      &daft_page_body(),
      500,
      "oops",
      "application/json",
    );
  });
  let _ = requests();
  let (status, out) = radio_of(&core, chosen_request(DAFT_ID)).await;
  assert_eq!(status, 200);
  assert_eq!(out["tracks"], json!([]));
  assert!(
    requests()
      .iter()
      .all(|line| !line.contains("/v1/next") && !line.contains("/v1/search")),
    "no other source"
  );
}

#[tokio::test]
async fn an_unknown_artist_or_a_cut_network_gives_an_empty_radio() {
  let none = core_hand_written(|dir| write_artist_search(dir, "Daft Punk", &[]));
  for core in [none, core_offline()] {
    let (status, out) = radio_of(&core, daft_request()).await;
    assert_eq!(status, 200);
    assert_eq!(out["source"], "youtube");
    assert_eq!(out["tracks"], json!([]));
  }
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
  assert_eq!(out["source"], "youtube");
  assert_eq!(out["tracks"], json!([]));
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
  assert_eq!(out["source"], "youtube");
  assert_eq!(out["tracks"], json!([]));
  no_next_request();
}

#[tokio::test]
async fn radio_for_a_song_unknown_to_youtube_music_gets_the_radio_of_its_artist() {
  let core = core_hand_written(|dir| {
    write_search(dir, "Daft Punk Seed Song", &[]);
    write_daft_artist(dir);
  });
  let (_, out) = radio_of(
    &core,
    json!({ "artist": "Daft Punk", "title": "Seed Song" }),
  )
  .await;
  assert_eq!(out["source"], "youtube");
  assert_eq!(out["seedId"], Value::Null);
  assert!(!ids(&out).is_empty());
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
    assert_eq!(out["source"], "youtube");
    assert_eq!(out["tracks"], json!([]));
  }
  // A blank title searches no song: only the artist, by name, for the one that has a name.
  let searches = misses()
    .iter()
    .filter(|line| line.contains("youtubei/v1/search"))
    .count();
  assert_eq!(searches, 1);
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
async fn a_slow_artist_fallback_stops_at_the_deadline() {
  let core = core_slow(Duration::from_secs(9), |dir| {
    write_next(dir, &initial_body(SEED_ID), 500, "oops");
    write_daft_artist(dir);
  });
  let (elapsed, out) = timed(&core, daft_request()).await;
  assert_eq!(elapsed.as_secs(), 25);
  assert_eq!(out["source"], "youtube");
  assert_eq!(out["seedId"], SEED_ID);
  assert_eq!(out["tracks"], json!([]));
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
