//! `/api/ytm/search` and the YouTube Music albums and playlists of `/api/albums/tracks`, on the responses recorded
//! on 2026-12-23 (`tests/fixtures/ytm_*.json`).

use crate::common::{
  core_hand_written, core_offline, core_search_families, json_of, misses, query, requests,
  write_fixture, write_fixture_with_body,
};
use crate::search::yt_payload;
use riff_core::core::Core;
use riff_core::reply::Method;
use riff_core::services::search::YTM_CLIENT_VERSION;
use riff_core::{discovery, dispatch};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

const SEARCH_URL: &str = "https://music.youtube.com/youtubei/v1/search?prettyPrint=false";
const BROWSE_URL: &str = "https://music.youtube.com/youtubei/v1/browse?prettyPrint=false";
const YT_URL: &str = "https://www.youtube.com/youtubei/v1/search?prettyPrint=false";

const ALL_ARTIST: &str = include_str!("../fixtures/ytm_search_all-artist.json");
const ALL_SONG: &str = include_str!("../fixtures/ytm_search_all-song.json");
const SONGS1: &str = include_str!("../fixtures/ytm_search_songs1.json");
const SONGS2: &str = include_str!("../fixtures/ytm_search_songs2.json");
const VIDEOS: &str = include_str!("../fixtures/ytm_search_videos.json");
const ALBUMS: &str = include_str!("../fixtures/ytm_search_albums.json");
const ALBUM: &str = include_str!("../fixtures/ytm_browse_album.json");
const PLAYLIST: &str = include_str!("../fixtures/ytm_browse_playlist.json");

const SONGS: &str = "EgWKAQIIAWoSEAUQCRAEEAMQChAOEBAQFRAR";
const VIDEOS_FILTER: &str = "EgWKAQIQAWoSEAUQCRAEEAMQChAOEBAQFRAR";
const ALBUMS_FILTER: &str = "EgWKAQIYAWoSEAUQCRAEEAMQChAOEBAQFRAR";
const ARTISTS_FILTER: &str = "EgWKAQIgAWoSEAUQCRAEEAMQChAOEBAQFRAR";
const PLAYLISTS_FILTER: &str = "EgeKAQQoAEABahIQBRAJEAQQAxAKEA4QEBAVEBE%3D";

const ALBUM_ID: &str = "MPREb_K8qWMWVqXGi";
const PLAYLIST_ID: &str = "VLRDCLAK5uy_n20FRYQXNt1p1wS55Nj2r14IouO5weaYU";

const YT_RESULT: &str = r#"{"contents":{"twoColumnSearchResultsRenderer":{"primaryContents":{"sectionListRenderer":{"contents":[{"itemSectionRenderer":{"contents":[
  {"videoRenderer":{"videoId":"hw0000000aa","title":{"runs":[{"text":"Fake Song"}]},"ownerText":{"runs":[{"text":"Fake Artist - Topic"}]},"lengthText":{"simpleText":"3:21"},"thumbnail":{"thumbnails":[{"url":"https://i.ytimg.com/vi/hw0000000aa/hq.jpg"}]}}}
]}}]}}}}}"#;

fn context() -> Value {
  json!({ "client": { "clientName": "WEB_REMIX", "clientVersion": YTM_CLIENT_VERSION, "hl": "en", "gl": "US" } })
}

fn write_json(dir: &Path, url: &str, body: &Value, status: u16, response: &str) {
  write_fixture_with_body(
    dir,
    "POST",
    url,
    &serde_json::to_vec(body).expect("JSON"),
    status,
    response,
    "application/json",
  );
}

fn write_search(dir: &Path, q: &str, params: Option<&str>, status: u16, response: &str) {
  let mut body = json!({ "context": context(), "query": q });
  if let Some(params) = params {
    body["params"] = json!(params);
  }
  write_json(dir, SEARCH_URL, &body, status, response);
}

fn write_next(dir: &Path, token: &str, status: u16, response: &str) {
  let body = json!({ "context": context(), "continuation": token });
  write_json(dir, SEARCH_URL, &body, status, response);
}

fn write_browse(dir: &Path, id: &str, status: u16, response: &str) {
  let body = json!({ "context": context(), "browseId": id });
  write_json(dir, BROWSE_URL, &body, status, response);
}

async fn call(core: &Arc<Core>, pairs: &[(&str, &str)]) -> (u16, Value) {
  let result = dispatch::call(core, Method::Get, "/api/ytm/search", query(pairs))
    .await
    .expect("route");
  json_of(result)
}

async fn found(q: &str, filter: &str, params: Option<&str>, response: &str) -> Value {
  let core = core_hand_written(|dir| write_search(dir, q, params, 200, response));
  let (status, body) = call(&core, &[("q", q), ("filter", filter)]).await;
  assert_eq!(misses(), Vec::<String>::new());
  assert_eq!((status, &body["success"]), (200, &json!(true)));
  body
}

fn list<'a>(body: &'a Value, key: &str) -> &'a [Value] {
  body[key].as_array().map_or(&[], Vec::as_slice)
}

fn of_kind<'a>(body: &'a Value, kind: &str) -> Vec<&'a Value> {
  list(body, "items")
    .iter()
    .filter(|item| item["kind"] == kind)
    .collect()
}

fn named<'a>(body: &'a Value, title: &str) -> &'a Value {
  list(body, "items")
    .iter()
    .find(|item| item["title"] == title)
    .unwrap_or_else(|| panic!("{title} missing"))
}

fn continuation_of(response: &str) -> String {
  let doc: Value = serde_json::from_str(response).expect("fixture");
  let shelf = doc
    .pointer("/continuationContents/musicShelfContinuation")
    .or_else(|| {
      doc
        .pointer(
          "/contents/tabbedSearchResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents",
        )?
        .as_array()?
        .iter()
        .find_map(|section| section.get("musicShelfRenderer"))
    })
    .expect("shelf");
  shelf
    .pointer("/continuations/0/nextContinuationData/continuation")
    .and_then(Value::as_str)
    .expect("token")
    .to_string()
}

#[tokio::test]
async fn all_shows_the_artist_card_then_every_type_but_episodes_profiles_and_podcasts() {
  let body = found("daft punk", "all", None, ALL_ARTIST).await;

  let top = &body["top"];
  assert_eq!(top["kind"], "artist");
  assert_eq!(top["id"], "UCRr1xG_2WIDs18a6cIiCxeA");
  assert_eq!(top["name"], "Daft Punk");
  assert_eq!(top["fans"], 75_800_000);
  assert!(
    top["avatar"]
      .as_str()
      .is_some_and(|url| url.ends_with("=w544-h544"))
  );
  assert_eq!(body["continuation"], Value::Null);
  assert_eq!(list(&body, "items").len(), 23);

  let first = &list(&body, "items")[..3];
  assert_eq!(
    first[0],
    json!({
      "kind": "song", "id": "khnokW3Mw24", "title": "Instant Crush (feat. Julian Casablancas)",
      "artist": "Daft Punk", "album": "", "duration": 338,
      "thumbnail": first[0]["thumbnail"], "url": "https://www.youtube.com/watch?v=khnokW3Mw24",
      "platform": "youtube", "isExplicit": false, "isCached": false
    })
  );
  assert!(
    first
      .iter()
      .all(|t| t["kind"] == "song" && t["artist"] == "Daft Punk")
  );

  let ram = named(&body, "Random Access Memories");
  assert_eq!(
    *ram,
    json!({
      "kind": "album", "id": ALBUM_ID, "title": "Random Access Memories", "artist": "Daft Punk",
      "year": "2013", "cover": ram["cover"], "type": "Album"
    })
  );
  assert!(!ram["cover"].as_str().unwrap_or("").is_empty());
  let best = named(&body, "Best Of Daft Punk");
  assert_eq!(best["kind"], "playlist");
  assert_eq!(best["artist"], "misterepicpants");
  assert_eq!(best["type"], "Playlist");
  assert_eq!(
    named(&body, "Presenting Daft Punk")["artist"],
    "YouTube Music"
  );
  assert_eq!(of_kind(&body, "artist").len(), 3);
  assert_eq!(of_kind(&body, "album").len(), 3);
  assert_eq!(of_kind(&body, "playlist").len(), 6);
  assert_eq!(of_kind(&body, "video").len(), 3);
  assert_eq!(of_kind(&body, "song").len(), 8);
}

#[tokio::test]
async fn a_video_card_and_rows_without_a_type_word_keep_artist_and_duration() {
  let body = found("get lucky daft punk", "all", None, ALL_SONG).await;

  let top = &body["top"];
  assert_eq!(top["kind"], "video");
  assert_eq!(top["id"], "5NV6Rdv1a3I");
  assert_eq!(top["artist"], "Daft Punk");
  assert_eq!(top["duration"], 249);
  assert_eq!(top["isCached"], false);

  let expected = [
    ("gx7GyiDZQms", "Nile Rodgers, Pharrell & Daft Punk", 370),
    ("oPkaHxvxoso", "Martin Miller", 460),
    ("eshT4OVu1N4", "Robot Remakes", 331),
  ];
  for (item, (id, artist, duration)) in list(&body, "items").iter().zip(expected) {
    assert_eq!(
      (
        &item["kind"],
        &item["id"],
        &item["artist"],
        &item["duration"]
      ),
      (
        &json!("video"),
        &json!(id),
        &json!(artist),
        &json!(duration)
      )
    );
  }
  let briar = list(&body, "items")
    .iter()
    .find(|i| i["id"] == "VJ5aMSqNkJc")
    .expect("row");
  assert_eq!(
    (&briar["artist"], &briar["duration"]),
    (&json!("Briar Finch"), &json!(0))
  );
  let karaoke = of_kind(&body, "album")
    .into_iter()
    .find(|a| a["type"] == "Single")
    .expect("single");
  assert_eq!(karaoke["year"], "2014");
}

#[tokio::test]
async fn songs_pages_chain_through_their_continuation_token() {
  let token = continuation_of(SONGS1);
  assert_eq!(token.len(), 582);
  let core = core_hand_written(|dir| {
    write_search(dir, "daft punk", Some(SONGS), 200, SONGS1);
    write_next(dir, &token, 200, SONGS2);
  });
  let (_, first) = call(&core, &[("q", "daft punk"), ("filter", "songs")]).await;
  assert_eq!(first["top"], Value::Null);
  assert_eq!(first["continuation"], token.as_str());
  assert_eq!(of_kind(&first, "song").len(), 20);
  let one_more = named(&first, "One More Time");
  assert_eq!(
    (
      &one_more["artist"],
      &one_more["album"],
      &one_more["duration"]
    ),
    (&json!("Daft Punk"), &json!("Discovery"), &json!(321))
  );
  assert_eq!(
    list(&first, "items")[0]["artist"],
    "Daft Punk & Julian Casablancas"
  );

  let (status, next) = call(
    &core,
    &[
      ("q", "daft punk"),
      ("filter", "songs"),
      ("continuation", &token),
    ],
  )
  .await;
  assert_eq!(status, 200);
  assert_eq!(next["success"], true);
  assert_eq!(of_kind(&next, "song").len(), 20);
  assert_eq!(next["continuation"], continuation_of(SONGS2).as_str());
  let ids = |body: &Value| -> Vec<String> {
    list(body, "items")
      .iter()
      .filter_map(|i| i["id"].as_str().map(str::to_string))
      .collect()
  };
  let second = ids(&next);
  assert_eq!(
    ids(&first).iter().filter(|id| second.contains(id)).count(),
    1
  );
}

#[tokio::test]
async fn videos_keep_long_uploads_and_their_channel() {
  let body = found("daft punk", "videos", Some(VIDEOS_FILTER), VIDEOS).await;
  assert_eq!(of_kind(&body, "video").len(), 20);
  let mix = &list(&body, "items")[0];
  assert_eq!(
    (&mix["artist"], &mix["duration"]),
    (&json!("DJ WOUK"), &json!(6260))
  );
  assert_eq!(body["continuation"], continuation_of(VIDEOS).as_str());
}

#[tokio::test]
async fn albums_come_with_year_author_and_a_long_token() {
  let body = found("daft punk", "albums", Some(ALBUMS_FILTER), ALBUMS).await;
  let albums = of_kind(&body, "album");
  assert_eq!(albums.len(), 20);
  assert_eq!(albums[1]["title"], "Discovery");
  assert_eq!(albums[1]["artist"], "Daft Punk");
  assert_eq!(albums[1]["year"], "2001");
  assert_eq!(body["continuation"].as_str().map(str::len), Some(1052));
}

#[tokio::test]
async fn each_filter_sends_its_own_params() {
  for (filter, params) in [("artists", ARTISTS_FILTER), ("playlists", PLAYLISTS_FILTER)] {
    let body = found("daft punk", filter, Some(params), "{}").await;
    assert_eq!(body["items"], json!([]));
  }
}

#[tokio::test]
async fn an_unknown_filter_or_a_bad_token_is_refused_without_a_request() {
  let long = "a".repeat(5000);
  for pairs in [
    [("q", "x"), ("filter", "podcasts")],
    [("q", "x"), ("continuation", long.as_str())],
    [("q", "x"), ("continuation", "not a token")],
  ] {
    let core = core_offline();
    let (status, body) = call(&core, &pairs).await;
    assert_eq!(
      (status, &body["success"]),
      (400, &json!(false)),
      "{pairs:?}"
    );
    assert!(requests().is_empty() && misses().is_empty());
  }
  let core = core_offline();
  let (status, body) = call(&core, &[("q", "  ")]).await;
  assert_eq!(
    (status, body),
    (
      200,
      json!({ "success": true, "top": null, "items": [], "continuation": null })
    )
  );
  assert!(requests().is_empty());
}

#[tokio::test]
async fn the_first_page_is_asked_once_and_an_empty_one_is_not_kept() {
  let core = core_hand_written(|dir| {
    write_search(dir, "daft punk", Some(ALBUMS_FILTER), 200, ALBUMS);
    write_search(dir, "nothing", None, 200, "{}");
  });
  let asked = || {
    requests()
      .iter()
      .filter(|r| r.contains("music.youtube.com"))
      .count()
  };
  let pairs = [("q", "daft punk"), ("filter", "albums")];
  let (_, first) = call(&core, &pairs).await;
  let (_, again) = call(&core, &pairs).await;
  assert_eq!(first, again);
  assert_eq!(asked(), 1);
  for _ in 0..2 {
    let (_, body) = call(&core, &[("q", "nothing")]).await;
    assert_eq!(
      (&body["success"], &body["items"]),
      (&json!(true), &json!([]))
    );
  }
  assert_eq!(asked(), 2);
}

#[tokio::test]
async fn a_refused_search_falls_back_to_youtube_videos_where_it_can() {
  for filter in ["all", "songs", "videos"] {
    let params = match filter {
      "songs" => Some(SONGS),
      "videos" => Some(VIDEOS_FILTER),
      _ => None,
    };
    let core = core_search_families(|main, v4, _| {
      write_search(main, "fake song", params, 403, "Sorry");
      write_search(v4, "fake song", params, 403, "Sorry");
      write_json(
        main,
        YT_URL,
        &serde_json::from_slice(&yt_payload("fake song")).expect("JSON"),
        200,
        YT_RESULT,
      );
    });
    let (status, body) = call(&core, &[("q", "fake song"), ("filter", filter)]).await;
    assert_eq!((status, &body["success"]), (200, &json!(true)), "{filter}");
    assert_eq!(body["top"], Value::Null);
    assert_eq!(body["fallback"], true);
    assert_eq!(body["continuation"], Value::Null);
    assert_eq!(list(&body, "items").len(), 1);
    let track = &list(&body, "items")[0];
    assert_eq!(
      (
        &track["kind"],
        &track["id"],
        &track["artist"],
        &track["album"]
      ),
      (
        &json!("video"),
        &json!("hw0000000aa"),
        &json!("Fake Artist"),
        &json!("")
      )
    );
  }
}

#[tokio::test]
async fn a_refusal_without_fallback_is_an_error_but_not_offline() {
  let core = core_search_families(|main, v4, _| {
    for dir in [main, v4] {
      write_search(dir, "fake song", Some(ALBUMS_FILTER), 403, "Sorry");
      write_next(dir, "token", 403, "Sorry");
    }
  });
  for pairs in [
    vec![("q", "fake song"), ("filter", "albums")],
    vec![
      ("q", "fake song"),
      ("filter", "songs"),
      ("continuation", "token"),
    ],
  ] {
    let (status, body) = call(&core, &pairs).await;
    assert_eq!(
      (status, &body["success"]),
      (200, &json!(false)),
      "{pairs:?}"
    );
    assert!(body["error"].is_string());
    assert!(body.get("offline").is_none());
  }
  assert!(
    requests().iter().all(|r| r.contains("music.youtube.com")),
    "no fallback"
  );
}

#[tokio::test]
async fn without_network_every_filter_reports_offline() {
  for filter in ["all", "songs", "videos", "albums", "artists", "playlists"] {
    let core = core_offline();
    let (status, body) = call(&core, &[("q", "zzz"), ("filter", filter)]).await;
    assert_eq!((status, &body["success"]), (200, &json!(false)), "{filter}");
    assert_eq!(body["offline"], true, "{filter}");
    let missed = misses().join("\n");
    assert!(!missed.contains("deezer") && !missed.contains("itunes"));
  }
}

/// A row of a hand-written shelf.
fn row(video_id: &str, title: &str) -> Value {
  json!({ "musicResponsiveListItemRenderer": {
    "playlistItemData": { "videoId": video_id },
    "flexColumns": [{ "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": title }] } } }]
  } })
}

fn page_row(page: &str, id: &str, title: &str) -> Value {
  json!({ "musicResponsiveListItemRenderer": {
    "navigationEndpoint": { "browseEndpoint": {
      "browseId": id,
      "browseEndpointContextSupportedConfigs": { "browseEndpointContextMusicConfig": { "pageType": page } }
    } },
    "flexColumns": [{ "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": title }] } } }]
  } })
}

fn shelf(rows: &[Value], token: &str) -> String {
  json!({ "contents": { "tabbedSearchResultsRenderer": { "tabs": [{ "tabRenderer": { "content": {
    "sectionListRenderer": { "contents": [
      3, null, "x", { "musicCardShelfRenderer": 7 }, { "itemSectionRenderer": { "contents": 4 } },
      { "musicShelfRenderer": { "contents": rows, "continuations": [{ "nextContinuationData": { "continuation": token } }] } }
    ] }
  } } }] } } })
  .to_string()
}

#[tokio::test]
async fn a_hostile_response_is_read_within_bounds() {
  let long_id = format!("MPRE{}", "a".repeat(125));
  let mut rows = vec![
    json!(5),
    json!({ "musicResponsiveListItemRenderer": [] }),
    json!({ "musicResponsiveListItemRenderer": { "flexColumns": {}, "navigationEndpoint": 2, "badges": "x" } }),
    row("short", "bad id"),
    row("abc def ghi", "bad characters"),
    page_row("MUSIC_PAGE_TYPE_ALBUM", &long_id, "id too long"),
    page_row("MUSIC_PAGE_TYPE_ALBUM", "MPRE../etc", "path"),
    page_row("MUSIC_PAGE_TYPE_PLAYLIST", "PL123", "not a VL id"),
    page_row("MUSIC_PAGE_TYPE_ARTIST", "VL123", "not a UC id"),
    row("aaaaaaaaaaa", &"é".repeat(100_000)),
  ];
  rows.extend((0..10_000).map(|n| row(&format!("v{n:010}"), "filler")));
  let response = shelf(&rows, &"a".repeat(5000));
  let body = found("evil", "all", None, &response).await;
  let items = list(&body, "items");
  assert!(items.len() <= 100 && !items.is_empty(), "{}", items.len());
  assert_eq!(items[0]["id"], "aaaaaaaaaaa");
  assert_eq!(
    items[0]["title"].as_str().map(|t| t.chars().count()),
    Some(300)
  );
  assert_eq!(items[0]["artist"], "Unknown Artist");
  assert!(items.iter().all(|i| i["kind"] == "song"));
  assert_eq!(body["continuation"], Value::Null);

  for response in [
    "[]",
    "null",
    "3",
    r#"{"contents":{"tabbedSearchResultsRenderer":{"tabs":{}}}}"#,
    r#"{"continuationContents":{"musicShelfContinuation":[1]}}"#,
  ] {
    let body = found("evil", "all", None, response).await;
    assert_eq!((&body["top"], &body["items"]), (&Value::Null, &json!([])));
  }
}

async fn tracks(core: &Core, pairs: &[(&str, &str)]) -> (u16, Value) {
  json_of(discovery::album_tracks(core, query(pairs)).await)
}

#[tokio::test]
async fn a_found_album_opens_with_its_youtube_tracks() {
  let core = core_hand_written(|dir| write_browse(dir, ALBUM_ID, 200, ALBUM));
  let pairs = [("id", ALBUM_ID), ("title", "x"), ("artist", "y")];
  let (status, body) = tracks(&core, &pairs).await;
  assert_eq!(misses(), Vec::<String>::new());
  assert_eq!((status, &body["success"]), (200, &json!(true)));
  let album = &body["album"];
  assert_eq!(
    *album,
    json!({
      "id": ALBUM_ID, "title": "Random Access Memories", "artist": "Daft Punk", "year": "2013",
      "cover": album["cover"], "trackCount": 13
    })
  );
  let cover = album["cover"].as_str().expect("cover");
  assert!(cover.ends_with("=w544-h544"));
  let list = list(&body, "tracks");
  assert_eq!(list.len(), 13);
  for (n, track) in list.iter().enumerate() {
    assert_eq!(track["no"], n + 1);
    assert_eq!(track["thumbnail"], cover);
    assert!(
      track["artist"]
        .as_str()
        .is_some_and(|a| a.starts_with("Daft Punk"))
    );
    assert_eq!(track["album"], "Random Access Memories");
    assert_eq!(track["platform"], "youtube");
    assert!(track["duration"].as_i64().is_some_and(|d| d > 0));
    let id = track["id"].as_str().expect("id");
    assert_eq!(id.len(), 11);
    assert_eq!(
      track["url"],
      format!("https://www.youtube.com/watch?v={id}")
    );
  }
  assert_eq!(
    (&list[0]["title"], &list[0]["duration"]),
    (&json!("Give Life Back to Music"), &json!(276))
  );

  requests();
  assert_eq!(tracks(&core, &pairs).await.1, body);
  assert!(requests().is_empty(), "cached");
}

#[tokio::test]
async fn a_found_playlist_opens_with_its_first_page() {
  let core = core_hand_written(|dir| write_browse(dir, PLAYLIST_ID, 200, PLAYLIST));
  let (status, body) = tracks(&core, &[("id", PLAYLIST_ID)]).await;
  assert_eq!(misses(), Vec::<String>::new());
  assert_eq!(status, 200);
  assert_eq!(body["album"]["title"], "Presenting Daft Punk");
  assert_eq!(body["album"]["artist"], "YouTube Music");
  assert_eq!(body["album"]["trackCount"], 25);
  let list = list(&body, "tracks");
  assert_eq!(list.len(), 25);
  let starboy = &list[12];
  assert_eq!(
    (&starboy["artist"], &starboy["duration"], &starboy["no"]),
    (&json!("The Weeknd"), &json!(274), &json!(13))
  );
  assert!(
    list
      .iter()
      .all(|t| t["thumbnail"] != body["album"]["cover"])
  );
}

#[tokio::test]
async fn an_album_youtube_music_refuses_is_looked_up_by_name_never_by_its_id() {
  let core = core_hand_written(|dir| {
    write_browse(dir, ALBUM_ID, 500, "error");
    write_fixture(
      dir,
      "GET",
      "https://itunes.apple.com/search?term=Daft%20Punk%20Discovery&entity=song&limit=25",
      200,
      r#"{"results":[{"wrapperType":"track","kind":"song","trackId":1,"trackName":"Aerodynamic","artistName":"Daft Punk"}]}"#,
      "application/json",
    );
  });
  let pairs = [
    ("id", ALBUM_ID),
    ("title", "Discovery"),
    ("artist", "Daft Punk"),
  ];
  let (status, body) = tracks(&core, &pairs).await;
  assert_eq!(misses(), Vec::<String>::new());
  assert_eq!(status, 200);
  assert_eq!(body["album"]["id"], ALBUM_ID);
  assert_eq!(body["tracks"][0]["title"], "Aerodynamic");
  let asked = requests();
  assert_eq!(asked.len(), 2, "{asked:?}");
  assert!(!asked[1].contains(ALBUM_ID));
}

#[tokio::test]
async fn a_failed_playlist_or_an_invalid_id_reaches_no_other_service() {
  let long = format!("VL{}", "a".repeat(200));
  for (id, sent) in [(PLAYLIST_ID, 1), (long.as_str(), 0), ("VL../x", 0)] {
    let core = core_offline();
    let (status, body) = tracks(&core, &[("id", id), ("title", "Mix"), ("artist", "x")]).await;
    assert_eq!(
      (status, &body["error"]),
      (404, &json!("Failed to load album"))
    );
    let missed = misses();
    assert_eq!(missed.len(), sent, "{missed:?}");
    assert!(missed.iter().all(|m| m.contains("music.youtube.com")));
  }
}
