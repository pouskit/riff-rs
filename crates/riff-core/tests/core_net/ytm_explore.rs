//! Explore pages of YouTube Music, on the responses recorded on 2026-12-24 (`tests/fixtures/ytm_browse_*.json`)
//! and on handwritten ones.

use crate::common::{
  core_hand_written, core_offline, json_of, misses, query, requests, write_fixture_with_body,
};
use flate2::Compression;
use flate2::write::GzEncoder;
use riff_core::core::Core;
use riff_core::dispatch;
use riff_core::net::replay::{self, Fixture};
use riff_core::reply::Method;
use riff_core::services::search::YTM_CLIENT_VERSION;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;

const BROWSE_URL: &str = "https://music.youtube.com/youtubei/v1/browse?prettyPrint=false";
const FR: &str = include_str!("../fixtures/ytm_browse_charts_fr.json");
const MC: &str = include_str!("../fixtures/ytm_browse_charts_mc.json");
const MOODS: &str = include_str!("../fixtures/ytm_browse_moods.json");
const MOOD: &str = include_str!("../fixtures/ytm_browse_mood_fr.json");
const ALBUMS: &str = include_str!("../fixtures/ytm_browse_new_albums.json");
const PLAYLIST: &str = include_str!("../fixtures/ytm_browse_playlist.json");

const TRENDING_FR: &str = "VLOLAK5uy_mnRyLDuByhBA_r8-L9ugjllTxfVytwAp0";
const DAILY_WORLD: &str = "VLPL4fGSI1pDJn6t3TXLGiiJdD-sZbrG3tG0";
const CALM: &str = "ggMPOg1uX1JOQWZFeDByc2Jm";

fn context(hl: &str, gl: &str) -> Value {
  json!({ "client": { "clientName": "WEB_REMIX", "clientVersion": YTM_CLIENT_VERSION, "hl": hl, "gl": gl } })
}

fn charts_body(hl: &str, gl: &str, country: &str) -> Value {
  json!({
    "context": context(hl, gl),
    "browseId": "FEmusic_charts",
    "formData": { "selectedValues": [country] }
  })
}

fn moods_body(hl: &str, gl: &str) -> Value {
  json!({ "context": context(hl, gl), "browseId": "FEmusic_moods_and_genres" })
}

fn mood_body(hl: &str, gl: &str, params: &str) -> Value {
  json!({
    "context": context(hl, gl),
    "browseId": "FEmusic_moods_and_genres_category",
    "params": params
  })
}

fn albums_body(gl: &str) -> Value {
  json!({ "context": context("en", gl), "browseId": "FEmusic_new_releases_albums" })
}

fn playlist_body(id: &str) -> Value {
  json!({ "context": context("en", "US"), "browseId": id })
}

fn write(dir: &Path, body: &Value, status: u16, response: &str) {
  write_fixture_with_body(
    dir,
    "POST",
    BROWSE_URL,
    &serde_json::to_vec(body).expect("JSON"),
    status,
    response,
    "application/json",
  );
}

/// A response sent compressed, as YouTube Music answers to `Accept-Encoding: gzip`.
fn write_gzip(dir: &Path, body: &Value, compressed: &[u8]) {
  use base64::Engine;
  let url = url::Url::parse(BROWSE_URL).expect("URL");
  let path = replay::fixture_path(dir, "POST", &url, &serde_json::to_vec(body).expect("JSON"));
  std::fs::create_dir_all(path.parent().expect("parent")).expect("folder");
  let fixture = Fixture {
    recorded_at: "handwritten".to_string(),
    method: "POST".to_string(),
    url: BROWSE_URL.to_string(),
    body_sha256: String::new(),
    status: 200,
    headers: BTreeMap::from([("content-encoding".to_string(), "gzip".to_string())]),
    final_url: None,
    body: None,
    body_base64: Some(base64::engine::general_purpose::STANDARD.encode(compressed)),
  };
  std::fs::write(path, serde_json::to_vec(&fixture).expect("JSON")).expect("fixture");
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
  let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
  encoder.write_all(bytes).expect("compress");
  encoder.finish().expect("compress")
}

async fn get(core: &Arc<Core>, path: &str, pairs: &[(&str, &str)]) -> (u16, Value) {
  let result = dispatch::call(core, Method::Get, path, query(pairs))
    .await
    .expect("route");
  json_of(result)
}

async fn charts(core: &Arc<Core>, country: &str, hl: &str) -> (u16, Value) {
  get(core, "/api/ytm/charts", &[("country", country), ("hl", hl)]).await
}

async fn moods(core: &Arc<Core>) -> (u16, Value) {
  get(core, "/api/ytm/moods", &[("country", "FR"), ("hl", "fr")]).await
}

async fn mood(core: &Arc<Core>, params: &str) -> (u16, Value) {
  let pairs = [("params", params), ("country", "FR"), ("hl", "fr")];
  get(core, "/api/ytm/mood", &pairs).await
}

async fn albums(core: &Arc<Core>) -> (u16, Value) {
  get(core, "/api/ytm/new-albums", &[("country", "FR")]).await
}

fn list<'a>(body: &'a Value, pointer: &str) -> &'a [Value] {
  body
    .pointer(pointer)
    .and_then(Value::as_array)
    .map_or(&[], Vec::as_slice)
}

fn french_charts() -> Arc<Core> {
  core_hand_written(|dir| {
    write(dir, &charts_body("fr", "FR", "FR"), 200, FR);
    write(dir, &playlist_body(TRENDING_FR), 200, PLAYLIST);
  })
}

#[tokio::test]
async fn the_charts_of_a_country_are_read_with_the_tracks_of_its_trending_list() {
  let core = french_charts();
  let (status, body) = charts(&core, "FR", "fr").await;
  assert_eq!(status, 200, "{body}");
  assert_eq!(body["country"], "FR");
  assert_eq!(list(&body, "/countries").len(), 69);
  assert_eq!(body["countries"][0], "FR");
  assert_eq!(body["countries"][1], "ZZ");
  assert_eq!(list(&body, "/playlists").len(), 3);
  assert_eq!(body["playlists"][0]["id"], TRENDING_FR);
  assert_eq!(body["playlists"][0]["title"], "Trending 20 France");
  assert_eq!(body["playlists"][0]["type"], "Playlist");
  assert!(
    body["playlists"][0]["cover"]
      .as_str()
      .is_some_and(|url| url.starts_with("https://"))
  );
  assert_eq!(list(&body, "/artists").len(), 6);
  assert_eq!(body["artists"][0]["name"], "Jul");
  assert_eq!(body["artists"][0]["id"], "UCYO-8CIkoBoUG2nOWz57Q9g");
  assert!(!list(&body, "/tracks").is_empty());
  assert_eq!(body["tracks"][0]["no"], 1);
  assert_eq!(body["tracks"][0]["platform"], "youtube");
  assert_eq!(body["tracks"][0]["id"].as_str().map(str::len), Some(11));
  assert_eq!(requests().len(), 2);
  assert!(misses().is_empty());
}

#[tokio::test]
async fn a_country_without_charts_gets_those_of_the_world() {
  let core = core_hand_written(|dir| {
    write(dir, &charts_body("en", "MC", "MC"), 200, MC);
    write(dir, &playlist_body(DAILY_WORLD), 200, PLAYLIST);
  });
  let (status, body) = charts(&core, "MC", "en").await;
  assert_eq!(status, 200, "{body}");
  assert_eq!(body["country"], "ZZ");
  assert_eq!(list(&body, "/playlists").len(), 2);
  assert_eq!(body["playlists"][0]["id"], DAILY_WORLD);
  assert!(!list(&body, "/tracks").is_empty());
  assert!(misses().is_empty());
}

#[tokio::test]
async fn an_unknown_country_and_a_hostile_language_ask_for_the_world_in_english() {
  for (country, hl) in [("", ""), ("fr", "fr\"}"), ("FRA", "FR"), ("F1", "x")] {
    let core = core_hand_written(|dir| {
      write(dir, &charts_body("en", "US", "ZZ"), 200, MC);
      write(dir, &playlist_body(DAILY_WORLD), 200, PLAYLIST);
    });
    let (status, body) = charts(&core, country, hl).await;
    assert_eq!(status, 200, "{country} {hl}: {body}");
    assert!(misses().is_empty(), "{country} {hl}");
  }
}

#[tokio::test]
async fn charts_without_their_tracks_are_given_but_not_kept() {
  let core = core_hand_written(|dir| {
    write(dir, &charts_body("fr", "FR", "FR"), 200, FR);
    write(dir, &playlist_body(TRENDING_FR), 500, "no");
  });
  for _ in 0..2 {
    let (status, body) = charts(&core, "FR", "fr").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(list(&body, "/playlists").len(), 3);
    assert!(list(&body, "/tracks").is_empty());
    assert_eq!(requests().len(), 2);
  }
}

#[tokio::test]
async fn moods_and_genres_keep_their_titles_colors_and_params() {
  let core = core_hand_written(|dir| write(dir, &moods_body("fr", "FR"), 200, MOODS));
  let (status, body) = moods(&core).await;
  assert_eq!(status, 200, "{body}");
  assert_eq!(list(&body, "/groups").len(), 2);
  assert_eq!(body["groups"][0]["title"], "Moods & moments");
  assert_eq!(list(&body, "/groups/0/items").len(), 13);
  assert_eq!(body["groups"][1]["title"], "Genres");
  assert_eq!(list(&body, "/groups/1/items").len(), 25);
  assert_eq!(body["groups"][0]["items"][0]["title"], "Chill");
  assert_eq!(body["groups"][0]["items"][0]["color"], 4_288_988_671_u32);
  assert_eq!(
    body["groups"][0]["items"][0]["params"],
    "ggMPOg1uX1JOQWZFeDByc2Jm"
  );
  assert!(misses().is_empty());
}

#[tokio::test]
async fn a_mood_lists_its_rows_of_playlists() {
  let core = core_hand_written(|dir| write(dir, &mood_body("fr", "FR", CALM), 200, MOOD));
  let (status, body) = mood(&core, CALM).await;
  assert_eq!(status, 200, "{body}");
  assert_eq!(body["title"], "Calme");
  assert_eq!(list(&body, "/sections").len(), 4);
  assert_eq!(body["sections"][0]["title"], "Ambiance café");
  assert_eq!(list(&body, "/sections/0/playlists").len(), 5);
  assert_eq!(
    body["sections"][0]["playlists"][0]["title"],
    "Coffee Shop Blend"
  );
  assert!(
    body["sections"][0]["playlists"][0]["id"]
      .as_str()
      .is_some_and(|id| id.starts_with("VL"))
  );
  assert!(misses().is_empty());
}

#[tokio::test]
async fn new_albums_are_read_with_their_type_and_artist() {
  let core = core_hand_written(|dir| write(dir, &albums_body("FR"), 200, ALBUMS));
  let (status, body) = albums(&core).await;
  assert_eq!(status, 200, "{body}");
  let albums = list(&body, "/albums");
  assert_eq!(albums.len(), 20);
  assert_eq!(albums[0]["title"], "Love Got Me Good");
  assert_eq!(albums[0]["artist"], "LonelyNight");
  assert_eq!(albums[0]["type"], "Album");
  let of = |kind: &str| albums.iter().filter(|album| album["type"] == kind).count();
  assert_eq!((of("Album"), of("Single"), of("EP")), (12, 6, 2));
  assert!(misses().is_empty());
}

#[tokio::test]
async fn empty_or_mistyped_responses_are_failures() {
  let wrong = r#"{"contents":{"singleColumnBrowseResultsRenderer":{"tabs":"x"}},"header":7,"frameworkUpdates":[]}"#;
  for response in ["{}", "[]", "null", wrong, "not json"] {
    let core = core_hand_written(|dir| {
      write(dir, &charts_body("fr", "FR", "FR"), 200, response);
      write(dir, &moods_body("fr", "FR"), 200, response);
      write(dir, &mood_body("fr", "FR", CALM), 200, response);
      write(dir, &albums_body("FR"), 200, response);
    });
    for (status, body) in [
      charts(&core, "FR", "fr").await,
      moods(&core).await,
      mood(&core, CALM).await,
      albums(&core).await,
    ] {
      assert!(status >= 400, "{response}: {status} {body}");
      assert_eq!(body["success"], false, "{response}: {body}");
    }
    assert!(misses().is_empty());
  }
}

fn one_column(sections: Value) -> Value {
  json!({ "contents": { "singleColumnBrowseResultsRenderer": { "tabs": [
    { "tabRenderer": { "content": { "sectionListRenderer": { "contents": sections } } } }
  ] } } })
}

fn card(prefix: &str, page_type: &str, n: usize) -> Value {
  json!({ "musicTwoRowItemRenderer": {
    "title": { "runs": [{ "text": "t".repeat(2000) }] },
    "navigationEndpoint": { "browseEndpoint": {
      "browseId": format!("{prefix}{n}"),
      "browseEndpointContextSupportedConfigs": { "browseEndpointContextMusicConfig": { "pageType": page_type } }
    } }
  } })
}

#[tokio::test]
async fn giant_responses_are_bounded() {
  let playlists: Vec<Value> = (0..400)
    .map(|n| card("VL", "MUSIC_PAGE_TYPE_PLAYLIST", n))
    .collect();
  let rows: Vec<Value> = (0..40)
    .map(|row| {
      let cards: Vec<Value> = (0..80)
        .map(|n| card("VL", "MUSIC_PAGE_TYPE_PLAYLIST", row * 100 + n))
        .collect();
      json!({ "musicCarouselShelfRenderer": { "contents": cards } })
    })
    .collect();
  let buttons: Vec<Value> = (0..500)
    .map(|_| {
      json!({ "musicNavigationButtonRenderer": {
        "buttonText": { "runs": [{ "text": "Mood" }] },
        "solid": { "leftStripeColor": u64::MAX },
        "clickCommand": { "browseEndpoint": {
          "browseId": "FEmusic_moods_and_genres_category", "params": CALM
        } }
      } })
    })
    .collect();
  let records: Vec<Value> = (0..600)
    .map(|n| card("MPREb_", "MUSIC_PAGE_TYPE_ALBUM", n))
    .collect();
  let mutations: Vec<Value> = (0..2000)
    .map(|n| {
      let code = format!(
        "{}{}",
        char::from(b'A' + (n / 26 % 26) as u8),
        char::from(b'A' + (n % 26) as u8)
      );
      json!({ "payload": { "musicFormBooleanChoice": { "opaqueToken": code } } })
    })
    .collect();
  let mut charted =
    one_column(json!([{ "musicCarouselShelfRenderer": { "contents": playlists } }]));
  charted["frameworkUpdates"] = json!({ "entityBatchUpdate": { "mutations": mutations } });
  let grid = one_column(json!([{ "gridRenderer": { "items": buttons } }]));
  let found = one_column(Value::Array(rows));
  let released = one_column(json!([{ "gridRenderer": { "items": records } }]));
  let core = core_hand_written(|dir| {
    write(
      dir,
      &charts_body("fr", "FR", "FR"),
      200,
      &charted.to_string(),
    );
    write(dir, &playlist_body("VL0"), 500, "no");
    write(dir, &moods_body("fr", "FR"), 200, &grid.to_string());
    write(dir, &mood_body("fr", "FR", CALM), 200, &found.to_string());
    write(dir, &albums_body("FR"), 200, &released.to_string());
  });
  let (_, body) = charts(&core, "FR", "fr").await;
  assert_eq!(list(&body, "/playlists").len(), 10);
  assert_eq!(list(&body, "/countries").len(), 100);
  assert_eq!(
    body["playlists"][0]["title"].as_str().map(str::len),
    Some(300)
  );
  let (_, body) = moods(&core).await;
  assert_eq!(list(&body, "/groups/0/items").len(), 60);
  assert_eq!(body["groups"][0]["items"][0]["color"], 0);
  let (_, body) = mood(&core, CALM).await;
  assert_eq!(list(&body, "/sections").len(), 20);
  assert_eq!(list(&body, "/sections/0/playlists").len(), 50);
  let (_, body) = albums(&core).await;
  assert_eq!(list(&body, "/albums").len(), 200);
}

#[tokio::test]
async fn hostile_params_send_nothing() {
  let core = core_offline();
  let long = "a".repeat(201);
  for params in ["", "a b", "a\"}", "é", "a/b", long.as_str()] {
    let (status, body) = mood(&core, params).await;
    assert_eq!(status, 400, "{params}: {body}");
  }
  assert!(requests().is_empty());
}

#[tokio::test]
async fn an_explore_page_is_kept_twelve_hours_by_country_and_language() {
  let core = core_hand_written(|dir| {
    write(dir, &moods_body("fr", "FR"), 200, MOODS);
    write(dir, &moods_body("de", "FR"), 200, MOODS);
  });
  for _ in 0..2 {
    assert_eq!(moods(&core).await.0, 200);
  }
  assert_eq!(requests().len(), 1);
  let german = [("country", "FR"), ("hl", "de")];
  assert_eq!(get(&core, "/api/ytm/moods", &german).await.0, 200);
  assert_eq!(requests().len(), 1);
  let age = |by: u64| {
    for (_, (at, _)) in core.caches.explore_cache.lock().expect("cache").iter_mut() {
      *at -= by;
    }
  };
  age(12 * 3600 * 1000 - 60_000);
  assert_eq!(moods(&core).await.0, 200);
  assert!(requests().is_empty(), "not twelve hours yet");
  age(60_000);
  assert_eq!(moods(&core).await.0, 200);
  assert_eq!(requests().len(), 1);
}

#[tokio::test]
async fn a_failure_is_not_kept() {
  let core = core_hand_written(|dir| write(dir, &moods_body("fr", "FR"), 500, "no"));
  for _ in 0..2 {
    let (status, body) = moods(&core).await;
    assert_eq!(status, 502, "{body}");
    assert_eq!(requests().len(), 1);
  }
}

#[tokio::test]
async fn without_network_every_explore_route_says_offline() {
  let core = core_offline();
  for (status, body) in [
    charts(&core, "FR", "fr").await,
    moods(&core).await,
    mood(&core, CALM).await,
    albums(&core).await,
  ] {
    assert_eq!(status, 503, "{body}");
    assert_eq!(body["offline"], true, "{body}");
  }
}

#[tokio::test]
async fn a_compressed_response_is_read() {
  let core = core_hand_written(|dir| {
    write_gzip(dir, &moods_body("fr", "FR"), &gzip(MOODS.as_bytes()));
  });
  let (status, body) = moods(&core).await;
  assert_eq!(status, 200, "{body}");
  assert_eq!(list(&body, "/groups").len(), 2);
}

#[tokio::test]
async fn a_cut_or_false_gzip_response_is_refused() {
  let whole = gzip(MOODS.as_bytes());
  for bytes in [
    &whole[..whole.len() / 2],
    &whole[..whole.len() - 4],
    MOODS.as_bytes(),
    &[][..],
  ] {
    let core = core_hand_written(|dir| write_gzip(dir, &moods_body("fr", "FR"), bytes));
    let (status, body) = moods(&core).await;
    assert_eq!(status, 502, "{body}");
  }
}

/// The recorded response followed by `padding` spaces, compressed.
fn padded(response: &str, padding: usize) -> Vec<u8> {
  let mut bytes = response.as_bytes().to_vec();
  bytes.resize(bytes.len() + padding, b' ');
  gzip(&bytes)
}

#[tokio::test]
async fn a_compressed_bomb_is_refused_beyond_the_limit_of_its_route() {
  const MEGA: usize = 1024 * 1024;
  let core = core_hand_written(|dir| {
    write_gzip(dir, &moods_body("fr", "FR"), &padded(MOODS, 13 * MEGA));
    write_gzip(dir, &mood_body("fr", "FR", CALM), &padded(MOOD, 5 * MEGA));
    write_gzip(
      dir,
      &playlist_body(DAILY_WORLD),
      &padded(PLAYLIST, 5 * MEGA),
    );
  });
  assert_eq!(moods(&core).await.0, 502, "beyond 12 MB");
  assert_eq!(
    mood(&core, CALM).await.0,
    200,
    "an explore route takes 12 MB"
  );
  let album = [("id", DAILY_WORLD)];
  assert_eq!(
    get(&core, "/api/ytm/album", &album).await.0,
    502,
    "another route stays at 4 MB"
  );
}
