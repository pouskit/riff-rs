//! What YouTube Music lists around a song: `parse_panel`, `radio::neighbours`, and the covers kept on disk.

use crate::common::{core_hand_written, core_offline, misses, query, requests, write_fixture};
use crate::radio::{initial_body, panel_doc, write_next};
use bytes::Bytes;
use flate2::Compression;
use flate2::write::GzEncoder;
use riff_core::covers;
use riff_core::events::CoreEvent;
use riff_core::net::replay::{self, Fixture};
use riff_core::radio::{self, NoPage};
use riff_core::reply::{CoreResult, Params, Reply};
use riff_core::services::ytm_radio::{Kind, Listed, Panel, parse_panel};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;

const NEXT_URL: &str = "https://music.youtube.com/youtubei/v1/next?prettyPrint=false";
const SONG: &str = include_str!("../fixtures/ytm_next_radio_song.json");
const VIDEO: &str = include_str!("../fixtures/ytm_next_radio_video.json");
const ARTIST_RADIO: &str = include_str!("../fixtures/ytm_next_radio_artist.json");
const LYRICS: &str = include_str!("../fixtures/ytm_next_lyrics.json");
const UNSELECTABLE: &str = include_str!("../fixtures/ytm_next_lyrics_unselectable.json");
const SEED: &str = "SXoQHp2cQQc";

fn doc(text: &str) -> Value {
  serde_json::from_str(text).expect("fixture JSON")
}

/// An entry of a page, as YouTube Music writes it: `length` empty for none.
fn entry(id: &str, byline: &[&str], length: &str, kind: &str, cover: &str) -> Value {
  let runs: Vec<Value> = byline.iter().map(|text| json!({ "text": text })).collect();
  let mut renderer = json!({
    "videoId": id,
    "title": { "runs": [{ "text": format!("Invented {id}") }] },
    "longBylineText": { "runs": runs },
    "thumbnail": { "thumbnails": [{ "url": cover, "width": 544, "height": 544 }] },
    "navigationEndpoint": { "watchEndpoint": { "videoId": id, "watchEndpointMusicSupportedConfigs": {
      "watchEndpointMusicConfig": { "musicVideoType": kind }
    } } }
  });
  if !length.is_empty() {
    renderer["lengthText"] = json!({ "runs": [{ "text": length }] });
  }
  json!({ "playlistPanelVideoRenderer": renderer })
}

fn by_id<'a>(panel: &'a Panel, id: &str) -> &'a Listed {
  panel
    .songs
    .iter()
    .find(|song| song.id == id)
    .expect("listed")
}

#[test]
fn a_song_page_keeps_every_entry_with_its_year_album_and_small_cover() {
  let panel = parse_panel(&doc(SONG));
  assert_eq!(panel.seed.as_deref(), Some(SEED));
  assert_eq!(panel.lyrics, Some(true));
  assert_eq!(panel.songs.len(), 10);
  let first = &panel.songs[0];
  assert_eq!(first.id, SEED);
  assert_eq!(first.title, "Alors on danse (Radio Edit)");
  assert_eq!(first.artist, "Stromae");
  assert_eq!(first.album.as_deref(), Some("Alors On Danse"));
  assert_eq!(first.seconds, Some(208));
  assert_eq!(first.year, Some(2010));
  assert_eq!(first.kind, Some(Kind::Audio));
  assert!(
    first.cover.ends_with("=w120-h120-l90-rj"),
    "{}",
    first.cover
  );
  assert!(
    first
      .cover
      .starts_with("https://yt3.googleusercontent.com/")
  );
  assert!(!first.cover.contains("w544"));
}

#[test]
fn a_video_page_has_no_year_from_a_view_count_and_small_video_covers() {
  let panel = parse_panel(&doc(VIDEO));
  assert_eq!(panel.songs.len(), 10);
  let first = &panel.songs[0];
  assert_eq!(first.artist, "Rick Astley");
  assert_eq!(first.year, None);
  assert_eq!(first.kind, Some(Kind::Clip));
  assert_eq!(
    first.cover,
    "https://i.ytimg.com/vi/dQw4w9WgXcQ/mqdefault.jpg"
  );
  // The upload the radio drops is kept here.
  assert_eq!(by_id(&panel, "kqrS_HQawaI").kind, Some(Kind::Upload));
}

#[test]
fn the_radio_of_a_list_describes_songs_without_a_seed() {
  let panel = parse_panel(&doc(ARTIST_RADIO));
  assert_eq!(panel.seed, None);
  assert_eq!(panel.songs.len(), 8);
}

#[test]
fn a_page_of_uploads_keeps_them_all_long_or_without_a_duration() {
  let contents: Vec<Value> = (0..50)
    .map(|n| {
      let id = format!("video{n:06}");
      let kind = match n {
        0..35 => "MUSIC_VIDEO_TYPE_UGC",
        35 => "MUSIC_VIDEO_TYPE_OFFICIAL_SOURCE_MUSIC",
        36 => "MUSIC_VIDEO_TYPE_SOMETHING_NEW",
        _ => "MUSIC_VIDEO_TYPE_ATV",
      };
      let length = match n {
        1 => "",
        2 => "1:00:00",
        _ => "3:00",
      };
      entry(
        &id,
        &["1999"],
        length,
        kind,
        "https://covers.example.org/a.jpg",
      )
    })
    .collect();
  let panel = parse_panel(&panel_doc(Value::Array(contents), None));
  assert_eq!(panel.songs.len(), 50);
  assert_eq!(
    panel
      .songs
      .iter()
      .filter(|s| s.kind == Some(Kind::Upload))
      .count(),
    35
  );
  assert_eq!(panel.songs[1].seconds, None);
  assert_eq!(panel.songs[2].seconds, Some(3600));
  assert_eq!(panel.songs[35].kind, Some(Kind::Clip));
  assert_eq!(panel.songs[36].kind, None);
  // An artist named like a year is not a year, and a host outside the cover list gives no cover.
  assert_eq!(panel.songs[0].artist, "1999");
  assert_eq!(panel.songs[0].year, None);
  assert_eq!(panel.songs[0].cover, "");
  assert_eq!(panel.lyrics, None, "no tab");
}

#[test]
fn a_hostile_page_is_bounded() {
  let long = "é".repeat(5_000);
  let contents: Vec<Value> = (0..500)
    .map(|n| {
      let mut item = entry(&format!("video{n:06}"), &[&long], "3:00", "", "");
      item["playlistPanelVideoRenderer"]["title"] = json!({ "runs": [{ "text": long }] });
      item
    })
    .collect();
  let panel = parse_panel(&panel_doc(Value::Array(contents), None));
  assert_eq!(panel.songs.len(), 100);
  assert_eq!(panel.songs[0].title.chars().count(), 300);
  assert_eq!(panel.songs[0].artist.chars().count(), 300);
}

#[test]
fn the_lyrics_tab_says_yes_no_or_nothing() {
  assert_eq!(parse_panel(&doc(LYRICS)).lyrics, Some(true));
  assert_eq!(parse_panel(&doc(UNSELECTABLE)).lyrics, Some(false));
  assert_eq!(
    parse_panel(&panel_doc(json!([]), None)).lyrics,
    None,
    "no tab"
  );
}

#[test]
fn a_changed_page_reads_as_empty() {
  for changed in [
    json!(null),
    json!({}),
    json!({ "contents": { "somethingElse": [] } }),
    panel_doc(json!("not a list"), None),
  ] {
    assert!(parse_panel(&changed).songs.is_empty(), "{changed}");
  }
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
  let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
  encoder.write_all(bytes).expect("compress");
  encoder.finish().expect("compress")
}

fn write_compressed(dir: &Path, request: &[u8], compressed: &[u8]) {
  use base64::Engine;
  let url = url::Url::parse(NEXT_URL).expect("URL");
  let path = replay::fixture_path(dir, "POST", &url, request);
  std::fs::create_dir_all(path.parent().expect("parent")).expect("folder");
  let fixture = Fixture {
    recorded_at: "handwritten".to_string(),
    method: "POST".to_string(),
    url: NEXT_URL.to_string(),
    body_sha256: String::new(),
    status: 200,
    headers: BTreeMap::from([("content-encoding".to_string(), "gzip".to_string())]),
    final_url: None,
    body: None,
    body_base64: Some(base64::engine::general_purpose::STANDARD.encode(compressed)),
  };
  std::fs::write(path, serde_json::to_vec(&fixture).expect("JSON")).expect("fixture");
}

#[tokio::test]
async fn neighbours_are_read_from_a_compressed_or_a_plain_answer() {
  let packed =
    core_hand_written(|dir| write_compressed(dir, &initial_body(SEED), &gzip(SONG.as_bytes())));
  let page = radio::neighbours(&packed, SEED).await.expect("page");
  assert_eq!(page.songs.len(), 10);
  assert_eq!(requests().len(), 1);

  let plain = core_hand_written(|dir| write_next(dir, &initial_body(SEED), 200, SONG));
  let page = radio::neighbours(&plain, SEED).await.expect("page");
  assert_eq!(page.songs.len(), 10);
}

#[tokio::test]
async fn a_cut_false_or_exploding_answer_fails_without_a_retry() {
  let whole = gzip(SONG.as_bytes());
  let bomb = gzip(&vec![b' '; 8 * 1024 * 1024]);
  for compressed in [&whole[..whole.len() / 2], b"not gzip", &bomb] {
    let core = core_hand_written(|dir| write_compressed(dir, &initial_body(SEED), compressed));
    assert_eq!(radio::neighbours(&core, SEED).await, Err(NoPage::Failed));
    assert_eq!(requests().len(), 1);
  }
}

#[tokio::test]
async fn a_refusal_is_told_apart_from_a_failure() {
  for (status, expected) in [
    (403, NoPage::Refused),
    (429, NoPage::Refused),
    (500, NoPage::Failed),
  ] {
    let core = core_hand_written(|dir| write_next(dir, &initial_body(SEED), status, "no"));
    assert_eq!(radio::neighbours(&core, SEED).await, Err(expected));
    assert_eq!(requests().len(), 1, "one try for {status}");
  }
}

#[tokio::test]
async fn what_is_not_a_video_id_is_not_asked() {
  let core = core_offline();
  assert_eq!(
    radio::neighbours(&core, "local_1234567").await,
    Err(NoPage::Failed)
  );
  assert_eq!(radio::neighbours(&core, "short").await, Err(NoPage::Failed));
  assert!(requests().is_empty() && misses().is_empty());
}

fn body_of(json: &str) -> Params {
  Params {
    body: Bytes::copy_from_slice(json.as_bytes()),
    ..Params::default()
  }
}

#[tokio::test]
async fn asking_the_neighbours_then_the_radio_of_a_song_sends_one_request() {
  let core = core_hand_written(|dir| write_next(dir, &initial_body(SEED), 200, SONG));
  let mut events = core.subscribe();
  radio::neighbours(&core, SEED).await.expect("page");
  let request = json!({ "videoId": SEED, "youtubeOnly": true }).to_string();
  let answer = radio::radio_tracks(&core, body_of(&request)).await;
  let Ok(Reply::Json { body, .. }) = answer else {
    panic!("JSON");
  };
  assert!(
    !body["tracks"].as_array().expect("tracks").is_empty(),
    "{body}"
  );
  assert_eq!(requests().len(), 1);
  assert!(
    events.try_recv().is_err(),
    "the caller has the answer: no event"
  );
}

#[tokio::test]
async fn a_first_page_from_the_network_is_told_once_and_not_from_the_cache() {
  let core = core_hand_written(|dir| write_next(dir, &initial_body(SEED), 200, SONG));
  let mut events = core.subscribe();
  let request = json!({ "videoId": SEED, "youtubeOnly": true }).to_string();
  for _ in 0..2 {
    radio::radio_tracks(&core, body_of(&request))
      .await
      .expect("radio");
  }
  let Ok(CoreEvent::Neighbours(panel)) = events.try_recv() else {
    panic!("no page told");
  };
  assert_eq!(*panel, parse_panel(&doc(SONG)));
  assert!(events.try_recv().is_err());
}

const COVER: &str = "https://i.ytimg.com/vi/kept0000001/mqdefault.jpg";
const ABSENT: &str = "https://i.ytimg.com/vi/gone0000001/mqdefault.jpg";

fn proxy(url: &str, disk: bool) -> Params {
  if disk {
    query(&[("url", url), ("disk", "1")])
  } else {
    query(&[("url", url)])
  }
}

fn status_of(result: CoreResult) -> u16 {
  result.expect("reply").status()
}

#[tokio::test]
async fn a_cover_wanted_from_the_disk_only_is_never_asked() {
  let image = "x".repeat(600);
  let core: Arc<_> =
    core_hand_written(|dir| write_fixture(dir, "GET", COVER, 200, &image, "image/jpeg"));
  let both = || vec![COVER.to_string(), ABSENT.to_string()];

  assert_eq!(
    covers::missing(both()),
    both(),
    "neither is on the disk yet"
  );
  assert_eq!(
    status_of(covers::image_proxy(&core, proxy(COVER, true)).await),
    404
  );
  assert!(requests().is_empty() && misses().is_empty());

  assert_eq!(
    status_of(covers::image_proxy(&core, proxy(COVER, false)).await),
    200
  );
  assert_eq!(requests().len(), 1);
  assert_eq!(covers::missing(both()), vec![ABSENT.to_string()]);
  assert_eq!(
    status_of(covers::image_proxy(&core, proxy(COVER, true)).await),
    200
  );
  assert_eq!(
    status_of(covers::image_proxy(&core, proxy(ABSENT, true)).await),
    404
  );
  assert!(requests().is_empty() && misses().is_empty());
}
