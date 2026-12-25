//! Artist, album and playlist pages of YouTube Music, on the responses recorded on 2026-12-24
//! (`tests/fixtures/ytm_*.json`) and on handwritten ones.

use crate::common::{
  body, core_hand_written, core_offline, json_of, misses, query, requests, write_fixture,
  write_fixture_with_body,
};
use riff_core::core::Core;
use riff_core::dispatch;
use riff_core::reply::Method;
use riff_core::services::search::YTM_CLIENT_VERSION;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

const SEARCH_URL: &str = "https://music.youtube.com/youtubei/v1/search?prettyPrint=false";
const BROWSE_URL: &str = "https://music.youtube.com/youtubei/v1/browse?prettyPrint=false";
const NEXT_URL: &str = "https://music.youtube.com/youtubei/v1/next?prettyPrint=false";

const ARTIST: &str = include_str!("../fixtures/ytm_browse_artist.json");
const RELEASES: &str = include_str!("../fixtures/ytm_browse_releases.json");
const SONGS1: &str = include_str!("../fixtures/ytm_browse_songs1.json");
const SONGS2: &str = include_str!("../fixtures/ytm_browse_songs2.json");
const ALBUM_LONG: &str = include_str!("../fixtures/ytm_browse_album_long.json");
const ALBUM: &str = include_str!("../fixtures/ytm_browse_album.json");
const ALBUM_SEARCH: &str = include_str!("../fixtures/ytm_search_albums.json");
const PLAYLIST: &str = include_str!("../fixtures/ytm_browse_playlist.json");
const RADIO: &str = include_str!("../fixtures/ytm_next_radio_artist.json");

const SONGS: &str = "EgWKAQIIAWoSEAUQCRAEEAMQChAOEBAQFRAR";
const ALBUMS: &str = "EgWKAQIYAWoSEAUQCRAEEAMQChAOEBAQFRAR";
const ARTISTS: &str = "EgWKAQIgAWoSEAUQCRAEEAMQChAOEBAQFRAR";

const DAFT: &str = "UCRr1xG_2WIDs18a6cIiCxeA";
const MORE: &str = "MPADUCRr1xG_2WIDs18a6cIiCxeA";
const ALBUM_ID: &str = "MPREb_K8qWMWVqXGi";
const PLAYLIST_ID: &str = "VLRDCLAK5uy_n20FRYQXNt1p1wS55Nj2r14IouO5weaYU";
const RADIO_ID: &str = "RDEMni3jl65KF37F9JYsJM8DGg";

fn context() -> Value {
  json!({ "client": { "clientName": "WEB_REMIX", "clientVersion": YTM_CLIENT_VERSION, "hl": "en", "gl": "US" } })
}

fn write_post(dir: &Path, url: &str, body: &Value, status: u16, response: &str) {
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

fn browse(dir: &Path, id: &str, status: u16, response: &str) {
  let body = json!({ "context": context(), "browseId": id });
  write_post(dir, BROWSE_URL, &body, status, response);
}

fn browse_more(dir: &Path, token: &str, status: u16, response: &str) {
  let body = json!({ "context": context(), "continuation": token });
  write_post(dir, BROWSE_URL, &body, status, response);
}

fn search(dir: &Path, q: &str, params: &str, status: u16, response: &str) {
  let body = json!({ "context": context(), "query": q, "params": params });
  write_post(dir, SEARCH_URL, &body, status, response);
}

async fn get(core: &Arc<Core>, path: &str, pairs: &[(&str, &str)]) -> (u16, Value) {
  let result = dispatch::call(core, Method::Get, path, query(pairs))
    .await
    .expect("route");
  json_of(result)
}

async fn artist(core: &Arc<Core>, pairs: &[(&str, &str)]) -> (u16, Value) {
  get(core, "/api/ytm/artist", pairs).await
}

async fn album(core: &Arc<Core>, pairs: &[(&str, &str)]) -> (u16, Value) {
  get(core, "/api/ytm/album", pairs).await
}

fn list<'a>(body: &'a Value, pointer: &str) -> &'a [Value] {
  body
    .pointer(pointer)
    .and_then(Value::as_array)
    .map_or(&[], Vec::as_slice)
}

fn titles<'a>(body: &'a Value, pointer: &str) -> Vec<&'a str> {
  list(body, pointer)
    .iter()
    .filter_map(|entry| entry["title"].as_str())
    .collect()
}

// ------------------------------------------------------------ handwritten pages

fn runs(texts: &[&str]) -> Value {
  Value::Array(texts.iter().map(|t| json!({ "text": t })).collect())
}

fn endpoint(page_type: &str, id: &str) -> Value {
  json!({ "browseEndpoint": {
    "browseId": id,
    "browseEndpointContextSupportedConfigs": { "browseEndpointContextMusicConfig": { "pageType": page_type } }
  } })
}

fn card(title: &str, subtitle: &[&str], page_type: &str, id: &str) -> Value {
  json!({ "musicTwoRowItemRenderer": {
    "title": { "runs": runs(&[title]) },
    "subtitle": { "runs": runs(subtitle) },
    "navigationEndpoint": endpoint(page_type, id)
  } })
}

fn carousel(title: &str, cards: Vec<Value>) -> Value {
  json!({ "musicCarouselShelfRenderer": {
    "header": { "musicCarouselShelfBasicHeaderRenderer": { "title": { "runs": runs(&[title]) } } },
    "contents": cards
  } })
}

fn single_column(header: Value, sections: Vec<Value>) -> String {
  json!({
    "header": header,
    "contents": { "singleColumnBrowseResultsRenderer": { "tabs": [ { "tabRenderer": { "content": {
      "sectionListRenderer": { "contents": sections }
    } } } ] } }
  })
  .to_string()
}

fn visual_header(name: &str) -> Value {
  json!({ "musicVisualHeaderRenderer": { "title": { "runs": runs(&[name]) } } })
}

/// An artist row of the "artists" filter.
fn artist_row(id: &str, name: &str, audience: &str) -> Value {
  json!({ "musicResponsiveListItemRenderer": {
    "flexColumns": [
      { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": runs(&[name]) } } },
      { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": runs(&["Artist", " \u{2022} ", audience]) } } }
    ],
    "navigationEndpoint": endpoint("MUSIC_PAGE_TYPE_ARTIST", id)
  } })
}

/// A song row whose artist is linked.
fn song_row(video_id: &str, title: &str, artist: &str, artist_id: &str) -> Value {
  json!({ "musicResponsiveListItemRenderer": {
    "flexColumns": [
      { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": runs(&[title]) } } },
      { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [
        { "text": artist, "navigationEndpoint": endpoint("MUSIC_PAGE_TYPE_ARTIST", artist_id) }
      ] } } }
    ],
    "playlistItemData": { "videoId": video_id }
  } })
}

fn search_page(rows: Vec<Value>) -> String {
  json!({ "contents": { "tabbedSearchResultsRenderer": { "tabs": [ { "tabRenderer": { "content": {
    "sectionListRenderer": { "contents": [ { "musicShelfRenderer": { "contents": rows } } ] }
  } } } ] } } })
  .to_string()
}

fn continuation_item(token: &str) -> Value {
  json!({ "continuationItemRenderer": { "continuationEndpoint": { "continuationCommand": { "token": token } } } })
}

fn numbered(range: std::ops::Range<usize>) -> Vec<Value> {
  range
    .map(|n| song_row(&format!("v{n:010}"), &format!("Song {n}"), "Band", "UCband"))
    .collect()
}

fn playlist_page(mut rows: Vec<Value>, token: Option<&str>) -> String {
  rows.extend(token.map(continuation_item));
  single_column(
    json!({ "musicHeaderRenderer": { "title": { "runs": runs(&["Long list"]) } } }),
    vec![json!({ "musicPlaylistShelfRenderer": { "contents": rows } })],
  )
}

fn more_page(mut rows: Vec<Value>, token: Option<&str>) -> String {
  rows.extend(token.map(continuation_item));
  json!({ "onResponseReceivedActions": [ { "appendContinuationItemsAction": { "continuationItems": rows } } ] })
    .to_string()
}

// ----------------------------------------------------------------------- artist

#[tokio::test]
async fn an_artist_page_is_read_in_one_request() {
  let core = core_hand_written(|dir| browse(dir, DAFT, 200, ARTIST));
  let (status, body) = artist(&core, &[("id", DAFT), ("name", "daft punk")]).await;
  assert_eq!(misses(), Vec::<String>::new());
  assert_eq!(requests().len(), 1);
  assert_eq!((status, &body["success"]), (200, &json!(true)));
  let page = &body["artist"];
  assert_eq!(page["id"], DAFT);
  assert_eq!(page["name"], "Daft Punk");
  assert_eq!(page["fans"], 72_400_000);
  assert_eq!(page["isVerified"], true);
  assert!(page["bio"].as_str().is_some_and(|bio| bio.len() > 300));
  assert!(
    page["banner"]
      .as_str()
      .is_some_and(|url| url.ends_with("=w1080-h450-p-l90-rj"))
  );
  assert!(
    page["avatar"]
      .as_str()
      .is_some_and(|url| url.ends_with("=w544-h544-p-l90-rj"))
  );
  assert_eq!(page["radioId"], RADIO_ID);
  assert_eq!(
    page["songsId"],
    "VLOLAK5uy_lNVBcjNtiCwq-n95uoxJ-Gd4vsfMkyZNs"
  );

  for (key, count) in [
    ("tracks", 5),
    ("albums", 5),
    ("singles", 5),
    ("videos", 10),
    ("playlists", 10),
    ("related", 5),
  ] {
    assert_eq!(list(page, &format!("/{key}")).len(), count, "{key}");
  }

  let first = &page["tracks"][0];
  assert_eq!(
    (
      &first["id"],
      &first["title"],
      &first["artist"],
      &first["album"]
    ),
    (
      &json!("khnokW3Mw24"),
      &json!("Instant Crush (feat. Julian Casablancas)"),
      &json!("Daft Punk & Julian Casablancas"),
      &json!("Random Access Memories")
    )
  );
  assert_eq!(first["isCached"], false);
  assert_eq!(first["url"], "https://www.youtube.com/watch?v=khnokW3Mw24");

  let album = &page["albums"][1];
  assert_eq!(
    (
      &album["id"],
      &album["title"],
      &album["year"],
      &album["artist"],
      &album["type"]
    ),
    (
      &json!(ALBUM_ID),
      &json!("Random Access Memories"),
      &json!("2013"),
      &json!("Daft Punk"),
      &json!("Album")
    )
  );
  assert_eq!(page["singles"][0]["type"], "Single");
  assert_eq!(page["singles"][0]["year"], "2024");
  assert_eq!(page["videos"][0]["id"], "a5uQMwRMHcs");
  assert_eq!(page["videos"][0]["artist"], "Daft Punk");
  assert_eq!(
    page["videos"][5]["id"], "x84m3YyO2oU",
    "live performances follow"
  );
  assert_eq!(page["playlists"][5]["artist"], "Daft Punk");
  assert_eq!(
    (&page["related"][0]["name"], &page["related"][0]["fans"]),
    (&json!("M83"), &json!(121_000_000))
  );
  for key in ["albumsMore", "singlesMore"] {
    assert_eq!(page[key]["id"], MORE, "{key}");
    assert!(
      page[key]["params"]
        .as_str()
        .is_some_and(|p| p.ends_with("%3D"))
    );
  }

  // Kept in memory.
  assert_eq!(artist(&core, &[("id", DAFT)]).await.1, body);
  assert!(requests().is_empty(), "cached");
}

#[tokio::test]
async fn a_page_without_albums_and_a_small_artist_are_read() {
  let small = single_column(
    visual_header("Tiny Band"),
    vec![carousel(
      "Singles",
      vec![
        card("One", &["2024"], "MUSIC_PAGE_TYPE_ALBUM", "MPREb_one"),
        card(
          "Two",
          &["EP", " \u{2022} ", "2023"],
          "MUSIC_PAGE_TYPE_ALBUM",
          "MPREb_two",
        ),
        card("Two again", &["2023"], "MUSIC_PAGE_TYPE_ALBUM", "MPREb_two"),
      ],
    )],
  );
  let core = core_hand_written(|dir| browse(dir, "UCtiny", 200, &small));
  let (status, body) = artist(&core, &[("id", "UCtiny")]).await;
  assert_eq!(status, 200);
  let page = &body["artist"];
  assert_eq!(page["name"], "Tiny Band");
  assert_eq!(page["albums"], json!([]));
  assert_eq!(page["tracks"], json!([]));
  assert_eq!(titles(page, "/singles"), ["One", "Two"]);
  assert_eq!(page["singles"][0]["type"], "Single");
  assert_eq!(page["singles"][1]["type"], "EP");
  assert_eq!(page["singles"][0]["artist"], "Tiny Band");
  assert_eq!(
    (
      &page["fans"],
      &page["isVerified"],
      &page["bio"],
      &page["radioId"],
      &page["songsId"]
    ),
    (&json!(0), &json!(false), &json!(""), &json!(""), &json!(""))
  );
  assert_eq!(page["albumsMore"], Value::Null);
}

#[tokio::test]
async fn a_name_is_found_among_the_artists() {
  let found = search_page(vec![
    artist_row("UCother", "Daft Punk Tribute", "3 subscribers"),
    artist_row(DAFT, "Daft Punk", "75M monthly audience"),
  ]);
  let core = core_hand_written(|dir| {
    search(dir, "Daft Punk", ARTISTS, 200, &found);
    browse(dir, DAFT, 200, ARTIST);
  });
  let (status, body) = artist(&core, &[("name", "Daft Punk - Topic")]).await;
  assert_eq!(misses(), Vec::<String>::new());
  assert_eq!((status, &body["artist"]["id"]), (200, &json!(DAFT)));
  assert_eq!(requests().len(), 2);
}

#[tokio::test]
async fn accents_and_punctuation_do_not_matter_and_one_word_is_not_enough_to_guess() {
  let accented = search_page(vec![artist_row(
    "UCbeyonce",
    "Beyoncé",
    "1M monthly audience",
  )]);
  let longer = search_page(vec![artist_row(
    "UCroyce",
    "Prince Royce",
    "1M monthly audience",
  )]);
  let core = core_hand_written(|dir| {
    search(dir, "beyonce", ARTISTS, 200, &accented);
    search(dir, "Prince", ARTISTS, 200, &longer);
    search(dir, "Royce Prince", ARTISTS, 200, &longer);
  });
  let brief = |name: &'static str| [("name", name), ("brief", "1")];
  let (_, body) = artist(&core, &brief("beyonce")).await;
  assert_eq!(body["artist"]["id"], "UCbeyonce");
  let (status, body) = artist(&core, &brief("Prince")).await;
  assert_eq!((status, &body["notFound"]), (404, &json!(true)));
  // Two words, both in the name.
  let (_, body) = artist(&core, &brief("Royce Prince")).await;
  assert_eq!(body["artist"]["id"], "UCroyce");
}

#[tokio::test]
async fn brief_is_the_search_alone() {
  let found = search_page(vec![artist_row(
    DAFT,
    "Daft Punk",
    "75.8M monthly audience",
  )]);
  let core = core_hand_written(|dir| search(dir, "Daft Punk", ARTISTS, 200, &found));
  let (status, body) = artist(&core, &[("name", "Daft Punk"), ("brief", "1")]).await;
  assert_eq!(misses(), Vec::<String>::new());
  assert_eq!(requests().len(), 1);
  assert_eq!(status, 200);
  assert_eq!(
    body["artist"],
    json!({ "id": DAFT, "name": "Daft Punk", "avatar": "", "fans": 75_800_000, "isSure": true })
  );
}

#[tokio::test]
async fn a_hint_track_tells_two_namesakes_apart() {
  let found = search_page(vec![
    artist_row("UCfirst", "Nova", "10 subscribers"),
    artist_row("UCsecond", "Nova", "20 subscribers"),
  ]);
  let songs = search_page(vec![
    song_row("aaaaaaaaaaa", "Deep", "Nova Twins", "UCtwins"),
    song_row("bbbbbbbbbbb", "Deep", "Nova", "UCsecond"),
  ]);
  let page = single_column(visual_header("Nova"), vec![]);
  let core = core_hand_written(|dir| {
    search(dir, "Nova", ARTISTS, 200, &found);
    search(dir, "Nova Deep", SONGS, 200, &songs);
    browse(dir, "UCsecond", 200, &page);
    browse(dir, "UCfirst", 200, &page);
  });
  let (_, body) = artist(&core, &[("name", "Nova"), ("hintTrack", "Deep")]).await;
  assert_eq!(misses(), Vec::<String>::new());
  assert_eq!(body["artist"]["id"], "UCsecond");
  assert_eq!(body["artist"]["isSure"], true);
  for query in [&[("name", "Nova")][..], &[("name", "Nova"), ("brief", "1")]] {
    let (_, body) = artist(&core, query).await;
    assert_eq!(body["artist"]["id"], "UCfirst", "without a hint, the first");
    assert_eq!(body["artist"]["isSure"], false, "its id is not kept");
  }
}

#[tokio::test]
async fn an_unknown_name_or_a_missing_one() {
  let core = core_hand_written(|dir| search(dir, "Nobody", ARTISTS, 200, &search_page(vec![])));
  let (status, body) = artist(&core, &[("name", "Nobody")]).await;
  assert_eq!(status, 404);
  assert_eq!(
    (&body["success"], &body["notFound"]),
    (&json!(false), &json!(true))
  );
  assert!(body["offline"].is_null());
  requests();
  for pairs in [&[][..], &[("name", " - Topic")], &[("id", "UC../x")]] {
    let (status, _) = artist(&core, pairs).await;
    assert_eq!(status, 400, "{pairs:?}");
  }
  assert!(requests().is_empty());
}

#[tokio::test]
async fn a_refusal_and_no_network_are_told_apart() {
  let core = core_hand_written(|dir| browse(dir, DAFT, 403, "no"));
  let (status, body) = artist(&core, &[("id", DAFT)]).await;
  assert_eq!((status, &body["success"]), (502, &json!(false)));
  assert!(body["offline"].is_null() && body["notFound"].is_null());

  let core = core_offline();
  let (status, body) = artist(&core, &[("id", DAFT)]).await;
  assert_eq!((status, &body["offline"]), (503, &json!(true)));
  let (status, body) = artist(&core, &[("name", "Daft Punk")]).await;
  assert_eq!((status, &body["offline"]), (503, &json!(true)));
}

#[tokio::test]
async fn a_hostile_artist_page_is_read_within_bounds() {
  let long_token = "a".repeat(100_000);
  let mut cards = vec![
    json!(5),
    json!({ "musicTwoRowItemRenderer": [] }),
    json!({ "musicTwoRowItemRenderer": { "title": 3, "subtitle": "x", "navigationEndpoint": 2 } }),
    card("bad", &[], "MUSIC_PAGE_TYPE_ALBUM", "MPRE../etc"),
  ];
  cards.push(card(
    &"é".repeat(1_000),
    &["2024"],
    "MUSIC_PAGE_TYPE_ALBUM",
    "MPREb_long",
  ));
  // As many as the 4 MB of a response allow.
  cards.extend((0..10_000).map(|n| {
    card(
      "filler",
      &[],
      "MUSIC_PAGE_TYPE_ALBUM",
      &format!("MPREb_{n}"),
    )
  }));
  let mut shelf = carousel("Albums", cards);
  shelf["musicCarouselShelfRenderer"]["header"]["musicCarouselShelfBasicHeaderRenderer"]["moreContentButton"] = json!({
    "buttonRenderer": { "navigationEndpoint": { "browseEndpoint": { "browseId": MORE, "params": long_token } } }
  });
  let mut sections = vec![
    json!(3),
    json!(null),
    json!({ "musicShelfRenderer": 7 }),
    shelf,
  ];
  sections.extend((0..1_000).map(|n| {
    carousel(
      "Albums",
      vec![card(
        "x",
        &[],
        "MUSIC_PAGE_TYPE_ALBUM",
        &format!("MPREb_late{n}"),
      )],
    )
  }));
  let header = json!({ "musicImmersiveHeaderRenderer": {
    "title": { "runs": runs(&["Evil"]) },
    "description": { "runs": runs(&[&"b".repeat(200_000)]) },
    "monthlyListenerCount": { "runs": runs(&["99999999999999999999B monthly audience"]) },
    "thumbnail": { "musicThumbnailRenderer": { "thumbnail": { "thumbnails": [ { "url": "http://evil/x" } ] } } },
    "startRadioButton": { "buttonRenderer": { "navigationEndpoint": { "watchEndpoint": { "playlistId": "PLnot" } } } }
  } });
  let response = single_column(header, sections);
  let core = core_hand_written(|dir| browse(dir, "UCevil", 200, &response));
  let (status, body) = artist(&core, &[("id", "UCevil")]).await;
  assert_eq!(status, 200);
  let page = &body["artist"];
  let albums = list(page, "/albums");
  assert!(
    albums.len() <= 120 && !albums.is_empty(),
    "{}",
    albums.len()
  );
  assert_eq!(
    albums[0]["title"].as_str().map(|t| t.chars().count()),
    Some(300)
  );
  assert!(page["bio"].as_str().is_some_and(|bio| bio.len() <= 5_000));
  assert_eq!(
    (
      &page["banner"],
      &page["avatar"],
      &page["radioId"],
      &page["albumsMore"]
    ),
    (&json!(""), &json!(""), &json!(""), &Value::Null)
  );

  for response in [
    "[]",
    "null",
    "3",
    "{}",
    r#"{"header":{"musicImmersiveHeaderRenderer":4}}"#,
  ] {
    let core = core_hand_written(|dir| browse(dir, "UCevil", 200, response));
    let (status, body) = artist(&core, &[("id", "UCevil")]).await;
    assert_eq!(
      (status, &body["notFound"]),
      (404, &json!(true)),
      "{response}"
    );
  }
}

#[tokio::test]
async fn the_whole_discography_is_listed() {
  let releases = json!({ "context": context(), "browseId": MORE, "params": "ggMIegYIARoCAQI%3D" });
  let core = core_hand_written(|dir| write_post(dir, BROWSE_URL, &releases, 200, RELEASES));
  let pairs = [("id", MORE), ("params", "ggMIegYIARoCAQI%3D")];
  let (status, body) = get(&core, "/api/ytm/artist/releases", &pairs).await;
  assert_eq!(misses(), Vec::<String>::new());
  assert_eq!((status, list(&body, "/items").len()), (200, 26));
  assert_eq!(
    (
      &body["items"][0]["title"],
      &body["items"][0]["year"],
      &body["items"][0]["artist"]
    ),
    (&json!("Veridis Quo"), &json!("2024"), &json!("Daft Punk"))
  );
  requests();
  for pairs in [
    &[("id", ALBUM_ID), ("params", "a")][..],
    &[("id", MORE), ("params", "a b")],
  ] {
    let (status, _) = get(&core, "/api/ytm/artist/releases", pairs).await;
    assert_eq!(status, 400, "{pairs:?}");
  }
  assert!(requests().is_empty());
  let core = core_offline();
  let (status, body) = get(&core, "/api/ytm/artist/releases", &pairs).await;
  assert_eq!((status, &body["offline"]), (503, &json!(true)));
}

#[tokio::test]
async fn a_discography_opened_again_is_not_asked_again() {
  let releases = |params: &str| json!({ "context": context(), "browseId": MORE, "params": params });
  let core = core_hand_written(|dir| {
    write_post(dir, BROWSE_URL, &releases("full"), 200, RELEASES);
    write_post(dir, BROWSE_URL, &releases("empty"), 200, "{}");
  });
  requests();
  for (params, items, asked) in [("full", 26, 1), ("empty", 0, 2)] {
    let pairs = [("id", MORE), ("params", params)];
    let first = get(&core, "/api/ytm/artist/releases", &pairs).await;
    let again = get(&core, "/api/ytm/artist/releases", &pairs).await;
    assert_eq!(first, again, "{params}");
    assert_eq!((first.0, list(&first.1, "/items").len()), (200, items));
    assert_eq!(requests().len(), asked, "{params}");
  }
  assert_eq!(misses(), Vec::<String>::new());
}

// ------------------------------------------------------------------------ album

#[tokio::test]
async fn a_found_album_opens_with_its_youtube_tracks() {
  let core = core_hand_written(|dir| browse(dir, ALBUM_ID, 200, ALBUM));
  let pairs = [("id", ALBUM_ID), ("title", "x"), ("artist", "y")];
  let (status, body) = album(&core, &pairs).await;
  assert_eq!(misses(), Vec::<String>::new());
  assert_eq!((status, &body["success"]), (200, &json!(true)));
  let header = &body["album"];
  assert_eq!(
    *header,
    json!({
      "id": ALBUM_ID, "title": "Random Access Memories", "artist": "Daft Punk", "year": "2013",
      "cover": header["cover"], "trackCount": 13
    })
  );
  let cover = header["cover"].as_str().expect("cover");
  assert!(cover.ends_with("=w544-h544"));
  let list = list(&body, "/tracks");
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
  assert_eq!(album(&core, &pairs).await.1, body);
  assert!(requests().is_empty(), "cached");
}

#[tokio::test]
async fn a_found_playlist_opens_with_its_first_page() {
  let core = core_hand_written(|dir| browse(dir, PLAYLIST_ID, 200, PLAYLIST));
  let (status, body) = album(&core, &[("id", PLAYLIST_ID)]).await;
  assert_eq!(misses(), Vec::<String>::new());
  assert_eq!(status, 200);
  assert_eq!(body["album"]["title"], "Presenting Daft Punk");
  assert_eq!(body["album"]["artist"], "YouTube Music");
  assert_eq!(body["album"]["trackCount"], 25);
  let list = list(&body, "/tracks");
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
async fn an_album_of_two_discs_keeps_its_thirty_one_tracks() {
  let core = core_hand_written(|dir| browse(dir, ALBUM_ID, 200, ALBUM_LONG));
  let (status, body) = album(&core, &[("id", ALBUM_ID), ("title", "x")]).await;
  assert_eq!(misses(), Vec::<String>::new());
  assert_eq!((status, &body["success"]), (200, &json!(true)));
  assert_eq!(body["album"]["id"], ALBUM_ID);
  assert_eq!(
    body["album"]["title"],
    "Homework (25th Anniversary Edition)"
  );
  assert_eq!(body["album"]["trackCount"], 31);
  assert_eq!(body["continuation"], Value::Null);
  let tracks = list(&body, "/tracks");
  assert_eq!(tracks.len(), 31);
  for (n, track) in tracks.iter().enumerate() {
    assert_eq!((&track["no"], &track["disc"]), (&json!(n + 1), &json!(1)));
    assert_eq!(track["album"], "Homework (25th Anniversary Edition)");
    assert_eq!(track["isCached"], false);
  }
}

#[tokio::test]
async fn a_long_list_shows_its_first_page_then_the_rest_on_demand() {
  let core = core_hand_written(|dir| {
    browse(
      dir,
      "VLlong",
      200,
      &playlist_page(numbered(0..100), Some("page2")),
    );
    browse_more(
      dir,
      "page2",
      200,
      &more_page(numbered(100..200), Some("page3")),
    );
    browse_more(dir, "page3", 200, &more_page(numbered(200..250), None));
  });
  let (status, body) = album(&core, &[("id", "VLlong")]).await;
  assert_eq!((status, list(&body, "/tracks").len()), (200, 100));
  assert_eq!(body["continuation"], "page2");
  assert_eq!(requests().len(), 1);

  let (status, rest) = get(&core, "/api/ytm/playlist", &[("continuation", "page2")]).await;
  assert_eq!(misses(), Vec::<String>::new());
  assert_eq!(
    (status, &rest["success"], &rest["complete"]),
    (200, &json!(true), &json!(true))
  );
  assert_eq!(list(&rest, "/tracks").len(), 150);
  assert_eq!(rest["tracks"][149]["title"], "Song 249");
  assert_eq!(rest["tracks"][149]["artist"], "Band");
  assert_eq!(requests().len(), 2);

  let (_, whole) = album(&core, &[("id", "VLlong"), ("all", "1")]).await;
  assert_eq!(misses(), Vec::<String>::new());
  let tracks = list(&whole, "/tracks");
  assert_eq!(tracks.len(), 250);
  assert_eq!(
    (&tracks[249]["no"], &tracks[249]["title"]),
    (&json!(250), &json!("Song 249"))
  );
  assert_eq!(whole["album"]["trackCount"], 250);
  assert_eq!(whole["continuation"], Value::Null);
}

#[tokio::test]
async fn a_cut_continuation_gives_what_was_read() {
  let core = core_hand_written(|dir| {
    browse(
      dir,
      "VLlong",
      200,
      &playlist_page(numbered(0..100), Some("page2")),
    );
    browse_more(
      dir,
      "page2",
      200,
      &more_page(numbered(100..200), Some("page3")),
    );
    browse_more(dir, "page3", 500, "error");
  });
  let (status, rest) = get(&core, "/api/ytm/playlist", &[("continuation", "page2")]).await;
  assert_eq!(
    (status, &rest["success"], &rest["complete"]),
    (200, &json!(true), &json!(false))
  );
  assert_eq!(list(&rest, "/tracks").len(), 100);

  let (status, whole) = album(&core, &[("id", "VLlong"), ("all", "1")]).await;
  assert_eq!((status, list(&whole, "/tracks").len()), (200, 200));
  assert_eq!(whole["continuation"], "page3", "still incomplete");
  requests();
  album(&core, &[("id", "VLlong"), ("all", "1")]).await;
  assert!(!requests().is_empty(), "an incomplete list is not kept");
}

#[tokio::test]
async fn the_rest_of_a_list_stops_at_four_hundred_tracks_and_on_a_loop() {
  let core = core_hand_written(|dir| {
    // The same page again and again.
    browse_more(dir, "loop", 200, &more_page(numbered(0..100), Some("loop")));
    browse_more(dir, "empty", 200, &more_page(vec![], Some("empty")));
  });
  let (_, rest) = get(&core, "/api/ytm/playlist", &[("continuation", "loop")]).await;
  assert_eq!(list(&rest, "/tracks").len(), 400);
  assert_eq!(requests().len(), 4);
  let (_, rest) = get(&core, "/api/ytm/playlist", &[("continuation", "empty")]).await;
  assert_eq!(list(&rest, "/tracks").len(), 0);
  assert_eq!(requests().len(), 1);
  let (status, _) = get(
    &core,
    "/api/ytm/playlist",
    &[("continuation", &"a".repeat(5_000))],
  )
  .await;
  assert_eq!(status, 400);
  assert!(requests().is_empty());
}

#[tokio::test]
async fn the_recorded_songs_of_an_artist_follow_their_token() {
  let token = serde_json::from_str::<Value>(SONGS1)
    .ok()
    .and_then(|doc| {
      doc
        .pointer("/contents/singleColumnBrowseResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents/0/musicPlaylistShelfRenderer/contents/5/continuationItemRenderer/continuationEndpoint/continuationCommand/token")?
        .as_str()
        .map(str::to_string)
    })
    .expect("token");
  let core = core_hand_written(|dir| {
    browse(dir, "VLsongs", 200, SONGS1);
    browse_more(dir, &token, 200, SONGS2);
  });
  let (status, body) = album(&core, &[("id", "VLsongs"), ("all", "1")]).await;
  assert_eq!(misses(), Vec::<String>::new());
  assert_eq!(status, 200);
  assert_eq!(body["album"]["title"], "Top songs");
  let tracks = list(&body, "/tracks");
  assert_eq!(tracks.len(), 10);
  assert_eq!(
    (&tracks[0]["duration"], &tracks[5]["id"]),
    (&json!(338), &json!("VHphNgkHdDQ"))
  );
}

#[tokio::test]
async fn a_following_row_without_artist_leaves_it_to_the_caller() {
  let row = json!({ "musicResponsiveListItemRenderer": {
    "flexColumns": [ { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": runs(&["Interlude"]) } } } ],
    "playlistItemData": { "videoId": "abcdefghijk" }
  } });
  let core = core_hand_written(|dir| browse_more(dir, "next", 200, &more_page(vec![row], None)));
  let (_, rest) = get(&core, "/api/ytm/playlist", &[("continuation", "next")]).await;
  assert_eq!(rest["tracks"][0]["artist"], "");
}

/// The old token of a playlist is for suggestions, not for its tracks.
#[tokio::test]
async fn suggestions_are_not_followed() {
  let core = core_hand_written(|dir| browse(dir, PLAYLIST_ID, 200, PLAYLIST));
  let (_, body) = album(&core, &[("id", PLAYLIST_ID), ("all", "1")]).await;
  assert_eq!(list(&body, "/tracks").len(), 25);
  assert_eq!(body["continuation"], Value::Null);
  assert_eq!(requests().len(), 1);
}

fn album_row(id: &str, title: &str, artist: &str) -> Value {
  json!({ "musicResponsiveListItemRenderer": {
    "flexColumns": [
      { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": runs(&[title]) } } },
      { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": runs(&["Album", " \u{2022} ", artist, " \u{2022} ", "2013"]) } } }
    ],
    "navigationEndpoint": endpoint("MUSIC_PAGE_TYPE_ALBUM", id)
  } })
}

#[tokio::test]
async fn an_old_album_id_is_never_sent_and_the_album_is_found_by_name() {
  let found = search_page(vec![
    album_row(
      "MPREb_deluxe",
      "Random Access Memories (Deluxe)",
      "Daft Punk",
    ),
    album_row("MPREb_other", "Random Access Memories", "Somebody Else"),
    album_row(ALBUM_ID, "Random Access Memories", "Daft Punk"),
  ]);
  let core = core_hand_written(|dir| {
    search(dir, "Daft Punk Random Access Memories", ALBUMS, 200, &found);
    browse(dir, ALBUM_ID, 200, ALBUM);
  });
  let pairs = [
    ("id", "186080352"),
    ("title", "Random Access Memories"),
    ("artist", "Daft Punk"),
  ];
  let (status, body) = album(&core, &pairs).await;
  assert_eq!(misses(), Vec::<String>::new());
  assert_eq!((status, &body["album"]["id"]), (200, &json!(ALBUM_ID)));
  let asked = requests();
  assert_eq!(asked.len(), 2, "{asked:?}");
  assert!(
    asked
      .iter()
      .all(|line| line.contains("music.youtube.com") && !line.contains("186080352"))
  );
}

#[tokio::test]
async fn another_edition_is_not_the_album() {
  for (wanted, offered) in [
    ("Discovery", "Discovery (Deluxe)"),
    ("Discovery", "Discovery (Remixes)"),
    (
      "Alive at the Great Pyramid of Giza",
      "Alive at the Great Pyramid of Giza (Live)",
    ),
    ("Discovery (Deluxe Edition)", "Discovery"),
  ] {
    let found = search_page(vec![album_row("MPREb_x", offered, "Daft Punk")]);
    let core = core_hand_written(|dir| {
      search(dir, &format!("Daft Punk {wanted}"), ALBUMS, 200, &found);
    });
    let (status, body) = album(&core, &[("title", wanted), ("artist", "Daft Punk")]).await;
    assert_eq!(misses(), Vec::<String>::new());
    assert_eq!(
      (status, &body["success"]),
      (404, &json!(false)),
      "{offered}"
    );
  }
}

#[tokio::test]
async fn a_remaster_note_or_a_single_suffix_is_the_same_album() {
  for wanted in [
    "Discovery (2021 Remaster)",
    "Discovery - Single",
    "Discovery [Explicit]",
  ] {
    let found = search_page(vec![album_row(ALBUM_ID, "Discovery", "Daft Punk")]);
    let core = core_hand_written(|dir| {
      search(dir, &format!("Daft Punk {wanted}"), ALBUMS, 200, &found);
      browse(dir, ALBUM_ID, 200, ALBUM);
    });
    let (status, _) = album(&core, &[("title", wanted), ("artist", "Daft Punk")]).await;
    assert_eq!(status, 200, "{wanted}");
  }
}

#[tokio::test]
async fn a_refused_album_is_looked_up_by_name_a_playlist_is_not() {
  let found = search_page(vec![album_row("MPREb_new", "Discovery", "Daft Punk")]);
  let core = core_hand_written(|dir| {
    browse(dir, ALBUM_ID, 500, "error");
    search(dir, "Daft Punk Discovery", ALBUMS, 200, &found);
    browse(dir, "MPREb_new", 200, ALBUM);
    browse(dir, PLAYLIST_ID, 500, "error");
  });
  let pairs = [
    ("id", ALBUM_ID),
    ("title", "Discovery"),
    ("artist", "Daft Punk"),
  ];
  let (status, body) = album(&core, &pairs).await;
  assert_eq!((status, &body["album"]["id"]), (200, &json!("MPREb_new")));
  requests();

  let long = format!("VL{}", "a".repeat(200));
  for (id, sent) in [(PLAYLIST_ID, 1), (long.as_str(), 0), ("VL../x", 0)] {
    let pairs = [("id", id), ("title", "Discovery"), ("artist", "Daft Punk")];
    let (status, body) = album(&core, &pairs).await;
    assert_eq!(status, if sent == 1 { 502 } else { 404 }, "{id}");
    assert_eq!(body["success"], false);
    assert_eq!(requests().len(), sent, "{id}");
  }
}

#[tokio::test]
async fn an_album_without_id_nor_title_or_without_network() {
  let core = core_offline();
  let (status, body) = album(&core, &[("artist", "x")]).await;
  assert_eq!((status, &body["success"]), (400, &json!(false)));
  assert!(misses().is_empty());
  for pairs in [
    &[("title", "Discovery"), ("artist", "Daft Punk")][..],
    &[("id", ALBUM_ID), ("title", "Discovery")],
    &[("id", PLAYLIST_ID)],
  ] {
    let (status, body) = album(&core, pairs).await;
    assert_eq!((status, &body["offline"]), (503, &json!(true)), "{pairs:?}");
  }
}

// ------------------------------------------------------- album links of Deezer and Spotify

const UNREAD: &str = "The service of this link did not answer. Try again later.";
const DEEZER_LINK: &str = "deezer:album:302127";
const SPOTIFY_LINK: &str = "spotify:album:2noRn2Aes5aoNVsU6iWThc";

fn deezer_album(dir: &Path, status: u16, response: &str) {
  let url = "https://api.deezer.com/album/302127";
  write_fixture(dir, "GET", url, status, response, "application/json");
}

fn spotify_album(dir: &Path, status: u16, response: &str) {
  let url = "https://open.spotify.com/embed/album/2noRn2Aes5aoNVsU6iWThc";
  write_fixture(dir, "GET", url, status, response, "text/html");
}

fn deezer_body(title: &Value, artist: &str) -> String {
  json!({ "id": 302_127, "title": title, "artist": { "id": 27, "name": artist }, "nb_tracks": 13 })
    .to_string()
}

fn embed(page_props: &Value) -> String {
  let data = json!({ "props": { "pageProps": page_props } });
  format!(r#"<html><script id="__NEXT_DATA__" type="application/json">{data}</script></html>"#)
}

fn spotify_body(title: &Value, artist: &str) -> String {
  embed(&json!({ "state": { "data": { "entity":
    { "type": "album", "name": title, "title": title, "subtitle": artist } } } }))
}

/// Both services answering this title and artist.
fn linked(dir: &Path, title: &str, artist: &str) {
  deezer_album(dir, 200, &deezer_body(&json!(title), artist));
  spotify_album(dir, 200, &spotify_body(&json!(title), artist));
}

#[tokio::test]
async fn an_album_link_of_each_service_opens_on_youtube_music() {
  for id in [DEEZER_LINK, SPOTIFY_LINK] {
    let core = core_hand_written(|dir| {
      linked(dir, "Random Access Memories", "Daft Punk");
      search(
        dir,
        "Daft Punk Random Access Memories",
        ALBUMS,
        200,
        ALBUM_SEARCH,
      );
      browse(dir, ALBUM_ID, 200, ALBUM);
    });
    let (status, body) = album(&core, &[("id", id), ("title", ""), ("artist", "")]).await;
    assert_eq!(misses(), Vec::<String>::new(), "{id}");
    assert_eq!(
      (status, &body["album"]["id"]),
      (200, &json!(ALBUM_ID)),
      "{id}"
    );
    assert_eq!(body["album"]["title"], "Random Access Memories");
    assert_eq!(body["album"]["artist"], "Daft Punk");
    assert_eq!(list(&body, "/tracks").len(), 13);
    let asked = requests();
    assert_eq!(asked.len(), 3, "{asked:?}");
    assert!(
      asked
        .iter()
        .filter(|line| line.contains("music.youtube.com"))
        .all(|line| !line.contains("302127") && !line.contains("2noRn2Aes5"))
    );

    assert_eq!(album(&core, &[("id", id)]).await.1, body);
    assert!(requests().is_empty(), "cached under the id of the link");
  }
}

#[tokio::test]
async fn a_link_to_no_album_leads_nowhere() {
  let gone = r#"{"error":{"type":"DataException","message":"no data","code":800}}"#;
  let cases = [
    (DEEZER_LINK, 200, gone.to_string()),
    (SPOTIFY_LINK, 200, embed(&json!({ "status": 404 }))),
    (SPOTIFY_LINK, 404, "Not Found".to_string()),
  ];
  for (id, status, response) in cases {
    let core = core_hand_written(|dir| {
      if id == DEEZER_LINK {
        deezer_album(dir, status, &response);
      } else {
        spotify_album(dir, status, &response);
      }
    });
    let (status, body) = album(&core, &[("id", id)]).await;
    assert_eq!(
      (status, &body["error"]),
      (404, &json!("This album link leads nowhere")),
      "{id} {response}"
    );
  }
}

/// The link may be good: the page does not say it is dead.
#[tokio::test]
async fn an_answer_that_cannot_be_read_does_not_blame_the_link() {
  let quota = r#"{"error":{"type":"Exception","message":"Quota limit exceeded","code":4}}"#;
  let deezer = [
    (200, quota.to_string()),
    (500, "error".to_string()),
    (200, r#"{"id":302127,"title":"Disco"#.to_string()),
    (200, deezer_body(&json!(42), "Daft Punk")),
    (200, deezer_body(&json!("  "), "Daft Punk")),
    (200, deezer_body(&json!("Discovery"), "")),
    (200, "[]".to_string()),
  ];
  let spotify = [
    (500, "error".to_string()),
    (200, "<html>no data</html>".to_string()),
    (
      200,
      r#"<script id="__NEXT_DATA__">{"props":{"pa</script>"#.to_string(),
    ),
    (
      200,
      spotify_body(&json!({ "text": "Discovery" }), "Daft Punk"),
    ),
    (200, spotify_body(&json!(""), "Daft Punk")),
    (200, spotify_body(&json!("Discovery"), "")),
  ];
  let cases = deezer
    .iter()
    .map(|answer| (DEEZER_LINK, answer))
    .chain(spotify.iter().map(|answer| (SPOTIFY_LINK, answer)));
  for (id, (status, response)) in cases {
    let core = core_hand_written(|dir| {
      if id == DEEZER_LINK {
        deezer_album(dir, *status, response);
      } else {
        spotify_album(dir, *status, response);
      }
    });
    let (status, body) = album(&core, &[("id", id)]).await;
    assert_eq!(
      (status, &body["error"]),
      (502, &json!(UNREAD)),
      "{id} {response}"
    );
    assert_eq!(body["album"], Value::Null);
    assert_eq!(requests().len(), 1, "{id} {response}");
  }
}

#[tokio::test(start_paused = true)]
async fn a_refused_spotify_page_is_asked_once_more() {
  for refusal in [403, 429] {
    let dir = std::sync::OnceLock::new();
    let core = core_hand_written(|path| {
      let _ = dir.set(path.to_path_buf());
      spotify_album(path, refusal, "refused");
      search(
        path,
        "Daft Punk Random Access Memories",
        ALBUMS,
        200,
        ALBUM_SEARCH,
      );
      browse(path, ALBUM_ID, 200, ALBUM);
    });
    let dir = dir.get().expect("folder");
    let recovers = async {
      tokio::time::sleep(Duration::from_millis(400)).await;
      let found = spotify_body(&json!("Random Access Memories"), "Daft Punk");
      spotify_album(dir, 200, &found);
    };
    let (opened, ()) = tokio::join!(album(&core, &[("id", SPOTIFY_LINK)]), recovers);
    assert_eq!(
      (opened.0, &opened.1["album"]["id"]),
      (200, &json!(ALBUM_ID)),
      "{refusal}"
    );
    assert_eq!(requests().len(), 4);
  }

  let core = core_hand_written(|dir| spotify_album(dir, 403, "refused"));
  let (status, body) = album(&core, &[("id", SPOTIFY_LINK)]).await;
  assert_eq!((status, &body["error"]), (502, &json!(UNREAD)));
  assert_eq!(requests().len(), 2);
}

#[tokio::test]
async fn an_album_absent_from_youtube_music_keeps_its_name() {
  let other = search_page(vec![album_row(
    "MPREb_x",
    "Discovery (Deluxe)",
    "Daft Punk",
  )]);
  let none = search_page(Vec::new());
  for (id, found) in [(DEEZER_LINK, &other), (SPOTIFY_LINK, &none)] {
    let core = core_hand_written(|dir| {
      linked(dir, "Discovery", "Daft Punk");
      search(dir, "Daft Punk Discovery", ALBUMS, 200, found);
    });
    let (status, body) = album(&core, &[("id", id)]).await;
    assert_eq!(misses(), Vec::<String>::new());
    assert_eq!(
      (status, &body["error"]),
      (404, &json!("This album is not on YouTube Music"))
    );
    assert_eq!(
      body["album"],
      json!({ "title": "Discovery", "artist": "Daft Punk" })
    );
  }
}

#[tokio::test]
async fn a_title_of_a_megabyte_is_cut() {
  let title = "a".repeat(1 << 20);
  let cut = "a".repeat(300);
  let none = search_page(Vec::new());
  for id in [DEEZER_LINK, SPOTIFY_LINK] {
    let core = core_hand_written(|dir| {
      linked(dir, &title, "Daft Punk");
      search(dir, &format!("Daft Punk {cut}"), ALBUMS, 200, &none);
    });
    let (status, body) = album(&core, &[("id", id)]).await;
    assert_eq!(misses(), Vec::<String>::new(), "{id}");
    assert_eq!(
      (status, &body["album"]["title"]),
      (404, &json!(cut)),
      "{id}"
    );
  }
}

#[tokio::test]
async fn a_malformed_link_id_sends_nothing() {
  let core = core_offline();
  for id in [
    "deezer:album:",
    "deezer:album:1/../x",
    "deezer:album:\u{661}\u{662}\u{663}",
    "deezer:album:123456789012345678901",
    "deezer:album:-1",
    "deezer:playlist:302127",
    "spotify:album:2noRn2Aes5aoNVsU6iWTh",
    "spotify:album:2noRn2Aes5aoNVsU6iWThcX",
    "spotify:album:2noRn2Aes5aoNVsU6iW/..",
    "spotify:track:2noRn2Aes5aoNVsU6iWThc",
    "spotify:",
  ] {
    let (status, body) = album(&core, &[("id", id), ("title", "Discovery")]).await;
    assert_eq!(
      (status, &body["error"]),
      (400, &json!("Invalid album id")),
      "{id}"
    );
  }
  assert!(requests().is_empty());
}

#[tokio::test]
async fn an_album_link_without_network() {
  for id in [DEEZER_LINK, SPOTIFY_LINK] {
    let core = core_offline();
    let (status, body) = album(&core, &[("id", id)]).await;
    assert_eq!((status, &body["offline"]), (503, &json!(true)), "{id}");
    // The service answers, the network drops before YouTube Music does.
    let core = core_hand_written(|dir| linked(dir, "Discovery", "Daft Punk"));
    let (status, body) = album(&core, &[("id", id)]).await;
    assert_eq!((status, &body["offline"]), (503, &json!(true)), "{id}");
  }
}

// ------------------------------------------------------------------------ radio

async fn radio(core: &Core, request: &Value) -> Value {
  let result = riff_core::radio::radio_tracks(core, body(&request.to_string())).await;
  json_of(result).1
}

#[tokio::test]
async fn the_radio_of_an_artist_comes_from_its_list() {
  let by_list = json!({ "context": context(), "playlistId": RADIO_ID, "isAudioOnly": true });
  let core = core_hand_written(|dir| write_post(dir, NEXT_URL, &by_list, 200, RADIO));
  let request = json!({ "videoId": "khnokW3Mw24", "playlistId": RADIO_ID, "artist": "Daft Punk", "title": "Instant Crush" });
  let found = radio(&core, &request).await;
  assert_eq!(misses(), Vec::<String>::new());
  assert_eq!(found["source"], "youtube");
  assert!(!list(&found, "/tracks").is_empty());
  assert!(
    list(&found, "/tracks")
      .iter()
      .all(|t| t["id"] != "khnokW3Mw24")
  );
  requests();
  assert_eq!(radio(&core, &request).await, found);
  assert!(requests().is_empty(), "cached");
}

#[tokio::test]
async fn a_radio_list_that_fails_or_is_invalid_falls_back_on_the_song() {
  let by_list = json!({ "context": context(), "playlistId": RADIO_ID, "isAudioOnly": true });
  let by_song = json!({ "context": context(), "videoId": "khnokW3Mw24", "playlistId": "RDAMVMkhnokW3Mw24", "isAudioOnly": true });
  let core = core_hand_written(|dir| {
    write_post(dir, NEXT_URL, &by_list, 500, "error");
    write_post(dir, NEXT_URL, &by_song, 200, RADIO);
  });
  for id in [RADIO_ID, "RDEM../x", "PL123"] {
    let request = json!({ "videoId": "khnokW3Mw24", "playlistId": id, "youtubeOnly": true });
    let found = radio(&core, &request).await;
    assert!(!list(&found, "/tracks").is_empty(), "{id}");
  }
}

// ------------------------------------------------------- track links of Deezer and Spotify

const DEEZER_SONG: &str = "deezer:track:3135556";
const SPOTIFY_SONG: &str = "spotify:track:0DiWol3AO6WpXZgp0goxAV";
const DEEZER_SONG_URL: &str = "https://api.deezer.com/track/3135556";
const SPOTIFY_SONG_URL: &str = "https://open.spotify.com/embed/track/0DiWol3AO6WpXZgp0goxAV";

fn linked_song(dir: &Path, id: &str, status: u16, response: &str) {
  let (url, kind) = if id == DEEZER_SONG {
    (DEEZER_SONG_URL, "application/json")
  } else {
    (SPOTIFY_SONG_URL, "text/html")
  };
  write_fixture(dir, "GET", url, status, response, kind);
}

/// "One More Time" by Daft Punk, 320 s, as each service gives it.
fn song_body(id: &str) -> String {
  if id == DEEZER_SONG {
    json!({ "id": 3_135_556, "title": "One More Time", "duration": 320,
      "artist": { "name": "Daft Punk" }, "type": "track" })
    .to_string()
  } else {
    embed(
      &json!({ "state": { "data": { "entity": { "type": "track", "name": "One More Time",
      "artists": [ { "name": "Daft Punk" } ], "duration": 320_357 } } } }),
    )
  }
}

fn songs_found(dir: &Path, rows: Vec<Value>) {
  search(
    dir,
    "Daft Punk One More Time",
    riff_core::services::search::YTM_SONGS_PARAMS,
    200,
    &search_page(rows),
  );
}

fn timed_row(video_id: &str, title: &str, length: &str) -> Value {
  let mut row = song_row(video_id, title, "Daft Punk", "UCdaft");
  let column =
    "/musicResponsiveListItemRenderer/flexColumns/1/musicResponsiveListItemFlexColumnRenderer/text";
  let runs = row
    .pointer_mut(column)
    .and_then(|text| text["runs"].as_array_mut())
    .expect("runs");
  runs.extend([json!({ "text": " \u{2022} " }), json!({ "text": length })]);
  row
}

async fn link_track(core: &Arc<Core>, id: &str) -> (u16, Value) {
  get(core, "/api/ytm/link-track", &[("id", id)]).await
}

#[tokio::test]
async fn a_track_link_of_each_service_finds_its_song() {
  for id in [DEEZER_SONG, SPOTIFY_SONG] {
    let core = core_hand_written(|dir| {
      linked_song(dir, id, 200, &song_body(id));
      songs_found(
        dir,
        vec![
          timed_row("aaaaaaaaaaa", "Aerodynamic", "5:20"),
          timed_row("bbbbbbbbbbb", "One More Time", "5:21"),
        ],
      );
    });
    requests();
    let (status, body) = link_track(&core, id).await;
    assert_eq!(misses(), Vec::<String>::new(), "{id}");
    assert_eq!((status, &body["success"]), (200, &json!(true)), "{id}");
    assert_eq!(list(&body, "/tracks").len(), 1);
    assert_eq!(body["tracks"][0]["id"], "bbbbbbbbbbb");
    assert_eq!(body["tracks"][0]["platform"], "youtube");
    let asked = requests();
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(
      asked
        .iter()
        .filter(|line| line.contains("music.youtube.com"))
        .all(|line| !line.contains("3135556") && !line.contains("0DiWol3AO6"))
    );
  }
}

/// Another song, or another length of this one, is not the song of the link.
#[tokio::test]
async fn a_track_youtube_music_does_not_hold_is_told_by_name() {
  for row in [
    timed_row("aaaaaaaaaaa", "Aerodynamic", "5:20"),
    timed_row("bbbbbbbbbbb", "One More Time", "8:00"),
  ] {
    let core = core_hand_written(|dir| {
      linked_song(dir, DEEZER_SONG, 200, &song_body(DEEZER_SONG));
      songs_found(dir, vec![row]);
    });
    let (status, body) = link_track(&core, DEEZER_SONG).await;
    assert_eq!(
      (status, &body["error"], &body["title"]),
      (
        404,
        &json!("Not found on YouTube Music: {title}"),
        &json!("One More Time")
      )
    );
    assert_eq!(body["tracks"], Value::Null);
  }
}

#[tokio::test]
async fn a_dead_or_unread_track_link_is_told_like_an_album_link() {
  let gone = r#"{"error":{"type":"DataException","message":"no data","code":800}}"#;
  let dead = "This track link leads nowhere";
  let no_artist = embed(&json!({ "state": { "data": { "entity":
    { "type": "track", "name": "One More Time", "artists": [], "duration": 1 } } } }));
  for (id, status, response, told) in [
    (DEEZER_SONG, 200, gone.to_string(), (404, dead)),
    (
      SPOTIFY_SONG,
      200,
      embed(&json!({ "status": 404 })),
      (404, dead),
    ),
    (DEEZER_SONG, 500, "error".to_string(), (502, UNREAD)),
    (DEEZER_SONG, 200, "[]".to_string(), (502, UNREAD)),
    (
      SPOTIFY_SONG,
      200,
      "<html></html>".to_string(),
      (502, UNREAD),
    ),
    (SPOTIFY_SONG, 200, no_artist, (502, UNREAD)),
  ] {
    let core = core_hand_written(|dir| linked_song(dir, id, status, &response));
    requests();
    let (status, body) = link_track(&core, id).await;
    assert_eq!(
      (status, body["error"].as_str()),
      (told.0, Some(told.1)),
      "{id}"
    );
    assert_eq!(requests().len(), 1, "{id} {response}");
  }
  let (status, body) = link_track(&core_offline(), DEEZER_SONG).await;
  assert_eq!((status, &body["offline"]), (503, &json!(true)));
}

#[tokio::test]
async fn a_malformed_track_id_is_sent_nowhere() {
  let core = core_offline();
  for id in [
    "",
    "3135556",
    "deezer:track:",
    "deezer:track:31a",
    "deezer:track:123456789012345678901",
    "deezer:track:1/../album/2",
    "deezer:album:302127",
    "spotify:track:0DiWol3AO6WpXZgp0goxA",
    "spotify:track:0DiWol3AO6WpXZgp0goxAV?x",
    "spotify:album:2noRn2Aes5aoNVsU6iWThc",
  ] {
    let (status, body) = link_track(&core, id).await;
    assert_eq!((status, &body["success"]), (400, &json!(false)), "{id}");
  }
  assert!(misses().is_empty() && requests().is_empty());
}
