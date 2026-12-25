//! `/api/stream-info` never serves a result that is not the requested track.

use crate::common::{
  core_hand_written, core_offline, json_of, query, write_fixture, write_fixture_with_body,
};
use crate::others::{gv, write_visionos};
use crate::search::yt_payload;
use crate::soundcloud::{CID, write_scrape};
use riff_core::reply::Params;
use riff_core::services::download::download;
use riff_core::services::stream::stream_info;
use serde_json::{Value, json};
use std::path::Path;

const YT_SEARCH: &str = "https://www.youtube.com/youtubei/v1/search?prettyPrint=false";
const VID: &str = "cand000test";
const NOT_FOUND: &str = "Not found on YouTube Music";

/// YouTube search whose only result is `title` by `artist`.
pub(crate) fn write_yt_search(dir: &Path, search_q: &str, title: &str, artist: &str) {
  let video = json!({ "videoRenderer": {
    "videoId": VID,
    "title": { "runs": [{ "text": title }] },
    "ownerText": { "runs": [{ "text": artist }] },
    "lengthText": { "simpleText": "3:20" }
  } });
  let body = json!({ "contents": { "twoColumnSearchResultsRenderer": { "primaryContents": {
    "sectionListRenderer": { "contents": [{ "itemSectionRenderer": { "contents": [video] } }] }
  } } } });
  write_fixture_with_body(
    dir,
    "POST",
    YT_SEARCH,
    &yt_payload(search_q),
    200,
    &body.to_string(),
    "application/json",
  );
}

/// SoundCloud search whose only result is `title` by `artist`, with a playable stream.
pub(crate) fn write_sc_result(dir: &Path, title: &str, artist: &str) {
  let media = "https://api-v2.soundcloud.com/media/soundcloud:tracks:333333333/fake/stream/p";
  let search = format!(
    "https://api-v2.soundcloud.com/search/tracks?q=Fake%20Artist%20-%20Fake%20Title&limit=5&client_id={CID}"
  );
  let body = json!({ "collection": [{
    "id": 333333333, "title": title, "user": { "username": artist }, "duration": 200_000,
    "media": { "transcodings": [{ "url": media, "format": { "protocol": "progressive" } }] }
  }] });
  write_scrape(dir);
  write_fixture(
    dir,
    "GET",
    &search,
    200,
    &body.to_string(),
    "application/json",
  );
  write_fixture(
    dir,
    "GET",
    &format!("{media}?client_id={CID}"),
    200,
    r#"{"url":"https://cf-media.sndcdn.com/fake/other.mp3"}"#,
    "application/json",
  );
}

fn by_name() -> Params {
  query(&[
    ("title", "Fake Title"),
    ("artist", "Fake Artist"),
    ("duration", "200"),
    ("timeout", "5"),
  ])
}

fn assert_not_found(status: u16, out: &Value) {
  assert_eq!(status, 500, "{out}");
  assert_eq!(out["success"], false);
  assert_eq!(out["kind"], "notFound", "{out}");
  assert_eq!(out["error"], NOT_FOUND);
}

fn assert_usual_error(status: u16, out: &Value) {
  assert_eq!(status, 500, "{out}");
  assert_eq!(
    out,
    &json!({ "success": false, "error": "could not extract audio stream" })
  );
}

/// The same failure, after YouTube was asked and nothing answered.
fn assert_network_error(status: u16, out: &Value) {
  assert_eq!(status, 500, "{out}");
  assert_eq!(
    out,
    &json!({ "success": false, "error": "Offline: no internet connection", "kind": "network" })
  );
}

#[tokio::test]
async fn another_track_from_the_youtube_search_is_not_played() {
  let core = core_hand_written(|dir| {
    write_yt_search(dir, "Fake Artist Fake Title", "Something Else", "Nobody");
    write_visionos(dir, VID, &gv("VISIONOS", "wrong"));
  });
  let (status, out) = json_of(stream_info(&core, by_name()).await);
  assert_not_found(status, &out);
}

#[tokio::test]
async fn the_requested_track_from_the_youtube_search_is_played() {
  let url = gv("VISIONOS", "right");
  let core = core_hand_written(|dir| {
    write_yt_search(dir, "Fake Artist Fake Title", "Fake Title", "Fake Artist");
    write_visionos(dir, VID, &url);
  });
  let (status, out) = json_of(stream_info(&core, by_name()).await);
  assert_eq!(
    (status, out["rawStreamUrl"].as_str()),
    (200, Some(&*url)),
    "{out}"
  );
}

#[tokio::test]
async fn without_a_title_the_first_search_result_is_played() {
  let url = gv("VISIONOS", "query");
  let core = core_hand_written(|dir| {
    write_yt_search(dir, "some words", "Something Else", "Nobody");
    write_visionos(dir, VID, &url);
  });
  let params = query(&[("q", "some words"), ("timeout", "5")]);
  let (status, out) = json_of(stream_info(&core, params).await);
  assert_eq!(
    (status, out["rawStreamUrl"].as_str()),
    (200, Some(&*url)),
    "{out}"
  );
}

#[tokio::test]
async fn another_track_from_the_soundcloud_search_is_not_played() {
  let core = core_hand_written(|dir| {
    write_yt_search(dir, "Fake Artist Fake Title", "Something Else", "Nobody");
    write_sc_result(dir, "Something Else", "Nobody");
  });
  let (status, out) = json_of(stream_info(&core, by_name()).await);
  assert_not_found(status, &out);
}

/// YouTube down, or its answer no longer understood: the track may exist.
#[tokio::test]
async fn soundcloud_alone_never_reports_a_track_as_not_found() {
  let core = core_hand_written(|dir| write_sc_result(dir, "Something Else", "Nobody"));
  let (status, out) = json_of(stream_info(&core, by_name()).await);
  assert_usual_error(status, &out);
  let core = core_hand_written(|dir| {
    write_yt_search(dir, "Fake Artist Fake Title", "untitled", "Unknown Artist");
    write_sc_result(dir, "Something Else", "Nobody");
  });
  let (status, out) = json_of(stream_info(&core, by_name()).await);
  assert_usual_error(status, &out);
}

#[tokio::test]
async fn a_network_outage_is_never_reported_as_not_found() {
  let (status, out) = json_of(stream_info(&core_offline(), by_name()).await);
  assert_usual_error(status, &out);
}

#[tokio::test]
async fn a_matching_result_that_cannot_be_resolved_is_not_reported_as_not_found() {
  let core = core_hand_written(|dir| {
    write_yt_search(dir, "Fake Artist Fake Title", "Fake Title", "Fake Artist");
    write_sc_result(dir, "Something Else", "Nobody");
  });
  let (status, out) = json_of(stream_info(&core, by_name()).await);
  assert_network_error(status, &out);
}

#[tokio::test]
async fn a_failed_track_id_is_not_reported_as_not_found() {
  let core = core_hand_written(|dir| {
    write_yt_search(dir, "Fake Artist Fake Title", "Something Else", "Nobody");
  });
  let params = query(&[
    ("id", "dQw4w9WgXcQ"),
    ("platform", "youtube"),
    ("title", "Fake Title"),
    ("artist", "Fake Artist"),
    ("timeout", "5"),
  ]);
  let (status, out) = json_of(stream_info(&core, params).await);
  assert_network_error(status, &out);
}

#[tokio::test]
async fn another_track_is_not_downloaded() {
  let core = core_hand_written(|dir| {
    write_yt_search(dir, "Fake Artist Fake Title", "Something Else", "Nobody");
  });
  let params = query(&[
    ("id", "dz_42"),
    ("url", "https://www.deezer.com/track/42"),
    ("title", "Fake Title"),
    ("artist", "Fake Artist"),
  ]);
  let (status, out) = json_of(download(&core, params).await);
  assert_eq!(status, 500, "{out}");
  assert_eq!(out["notFound"], true, "{out}");
  assert_eq!(out["error"], NOT_FOUND);
}
