//! `riff_core::services::lyrics` and `riff_core::services::ytm_lyrics`.
//!
//! The data folder is shared by all tests of the binary and `lyrics` writes a disk cache there: each test uses its
//! own track/artist pair.

use crate::common::{
  core_hand_written, core_http_500, core_offline, core_recorded, core_slow, json_of, misses, query,
  requests, root, write_fixture, write_fixture_with_body,
};
use riff_core::core::Core;
use riff_core::services::{lyrics, ytm_lyrics};
use riff_core::util::lyrics_key;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;
use url::Url;

const VIDEO: &str = "abcDEF12345";
const BROWSE_ID: &str = "MPLYt_K8qWMWVqXGi-5";
const NEXT_URL: &str = "https://music.youtube.com/youtubei/v1/next?prettyPrint=false";
const BROWSE_URL: &str = "https://music.youtube.com/youtubei/v1/browse?prettyPrint=false";
const NEXT: &str = include_str!("../fixtures/ytm_next_lyrics.json");
const NEXT_UNSELECTABLE: &str = include_str!("../fixtures/ytm_next_lyrics_unselectable.json");
const TIMED: &str = include_str!("../fixtures/ytm_browse_lyrics_timed.json");
const UNTIMED: &str = include_str!("../fixtures/ytm_browse_lyrics_untimed.json");
const NONE: &str = include_str!("../fixtures/ytm_browse_lyrics_none.json");

fn no_misses() {
  let m = misses();
  assert!(m.is_empty(), "fixtures manquantes :\n{}", m.join("\n"));
}

fn url(base: &str, pairs: &[(&str, &str)]) -> String {
  Url::parse_with_params(base, pairs)
    .expect("URL")
    .to_string()
}

fn lrclib_by_fields(title: &str, artist: &str) -> String {
  url(
    "https://lrclib.net/api/search",
    &[("track_name", title), ("artist_name", artist)],
  )
}

fn lrclib_by_words(title: &str, artist: &str) -> String {
  url(
    "https://lrclib.net/api/search",
    &[("q", &format!("{artist} {title}"))],
  )
}

fn genius_search(title: &str, artist: &str) -> String {
  url(
    "https://genius.com/api/search/song",
    &[("q", &format!("{title} {artist}"))],
  )
}

fn fixture(dir: &Path, url: &str, body: &str) {
  write_fixture(dir, "GET", url, 200, body, "application/json");
}

fn lrclib_item(title: &str, artist: &str, duration: f64, synced: &str, plain: &str) -> Value {
  json!({
    "trackName": title, "artistName": artist, "duration": duration, "instrumental": false,
    "syncedLyrics": synced, "plainLyrics": plain
  })
}

/// Both lrclib searches answer "nothing".
fn lrclib_empty(dir: &Path, title: &str, artist: &str) {
  fixture(dir, &lrclib_by_fields(title, artist), "[]");
  fixture(dir, &lrclib_by_words(title, artist), "[]");
}

fn genius_empty(dir: &Path, title: &str, artist: &str) {
  fixture(
    dir,
    &genius_search(title, artist),
    r#"{"response":{"sections":[{"hits":[]}]}}"#,
  );
}

fn ytm_fixtures(dir: &Path, next: &str, browse: &str) {
  for (address, request, answer) in [
    (NEXT_URL, ytm_lyrics::next_body(VIDEO), next),
    (BROWSE_URL, ytm_lyrics::browse_body(BROWSE_ID), browse),
  ] {
    write_fixture_with_body(
      dir,
      "POST",
      address,
      &serde_json::to_vec(&request).expect("JSON"),
      200,
      answer,
      "application/json",
    );
  }
}

async fn ask(core: &Core, pairs: &[(&str, &str)]) -> Value {
  let (status, body) = json_of(lyrics::lyrics(core, query(pairs)).await);
  assert_eq!(status, 200);
  assert_eq!(body["success"], true);
  body
}

fn fetched_path(title: &str, artist: &str, tag: &str) -> PathBuf {
  root();
  riff_core::paths::resolve_data_dir()
    .join("lyrics")
    .join(format!("{}-{tag}.lrc", lyrics_key(title, artist)))
}

fn old_path(title: &str, artist: &str) -> PathBuf {
  // The folder is set by the first call: a file written before it would land elsewhere.
  root();
  riff_core::paths::resolve_data_dir()
    .join("lyrics")
    .join(format!("{}.lrc", lyrics_key(title, artist)))
}

fn put(path: &Path, text: &str) {
  std::fs::create_dir_all(path.parent().expect("parent")).expect("folder");
  std::fs::write(path, text).expect("file");
}

fn asked_youtube_music(requests: &[String]) -> bool {
  requests.iter().any(|r| r.contains("music.youtube.com"))
}

#[test]
fn is_lyrics_explicit_flags_strong_words() {
  assert!(lyrics::is_lyrics_explicit("what the fuck"));
  assert!(lyrics::is_lyrics_explicit("[00:01.00] Shit happens"));
}

#[test]
fn is_lyrics_explicit_ignores_clean_text_and_empty() {
  assert!(!lyrics::is_lyrics_explicit(""));
  assert!(!lyrics::is_lyrics_explicit(
    "Ligne factice 1, ligne factice 2"
  ));
  assert!(!lyrics::is_lyrics_explicit("Scunthorpe classic"));
}

#[test]
fn ytm_lyrics_tab_is_the_selectable_one() {
  let doc = |raw: &str| serde_json::from_str::<Value>(raw).expect("JSON");
  assert_eq!(ytm_lyrics::lyrics_tab(&doc(NEXT)), Some(BROWSE_ID));
  assert_eq!(ytm_lyrics::lyrics_tab(&doc(NEXT_UNSELECTABLE)), None);
}

#[test]
fn ytm_timed_lyrics_become_lrc() {
  let doc = serde_json::from_str::<Value>(TIMED).expect("JSON");
  let found = ytm_lyrics::parse_lyrics(&doc).expect("lyrics");
  assert!(found.synced);
  assert_eq!(found.source.as_deref(), Some("Musixmatch"));
  let lines: Vec<&str> = found.text.lines().collect();
  assert_eq!(lines.len(), 12);
  assert_eq!(lines[0], "[00:00.00]♪");
  assert_eq!(lines[1], "[00:26.52]Dummy line 2");
  assert_eq!(lines[11], "[01:10.25]Dummy line 12");
}

#[test]
fn ytm_untimed_lyrics_stay_plain_and_a_message_is_nothing() {
  let untimed = serde_json::from_str::<Value>(UNTIMED).expect("JSON");
  let found = ytm_lyrics::parse_lyrics(&untimed).expect("lyrics");
  assert!(!found.synced);
  assert!(found.text.starts_with("Dummy line 1\nDummy line 2"));
  assert!(!found.text.contains('['));
  let none = serde_json::from_str::<Value>(NONE).expect("JSON");
  assert_eq!(ytm_lyrics::parse_lyrics(&none), None);
}

fn timed_doc(lines: Vec<Value>, source: &str) -> Value {
  json!({"contents": {"elementRenderer": {"newElement": {"type": {"componentType": {"model": {
    "timedLyricsModel": {"lyricsData": {"timedLyricsData": lines, "sourceMessage": source}}
  }}}}}}})
}

#[test]
fn ytm_parsing_survives_a_hostile_response() {
  for doc in [
    json!(null),
    json!({}),
    json!([1, 2]),
    json!({"contents": "text"}),
    json!({"contents": {"elementRenderer": {"newElement": {"type": {"componentType": {"model": {
      "timedLyricsModel": {"lyricsData": {"timedLyricsData": "text"}}
    }}}}}}}),
    timed_doc(vec![json!(1), json!({"lyricLine": 5}), json!(null)], ""),
  ] {
    assert_eq!(ytm_lyrics::parse_lyrics(&doc), None, "{doc}");
    assert_eq!(ytm_lyrics::lyrics_tab(&doc), None, "{doc}");
  }

  let line = |text: &str| json!({"lyricLine": text, "cueRange": {"startTimeMilliseconds": "1000"}});
  let mut lines = vec![line("a"); 100_000];
  lines[0] = line(&"a".repeat(100_000));
  let found = ytm_lyrics::parse_lyrics(&timed_doc(lines, &"x".repeat(500))).expect("lyrics");
  assert_eq!(found.text.lines().count(), 1000);
  assert!(found.text.lines().all(|l| l.chars().count() <= 510));
  assert_eq!(found.source.expect("source").chars().count(), 40);
}

#[test]
fn ytm_bad_times_and_brackets_cannot_forge_a_timing() {
  for time in [
    json!("-1"),
    json!("99999999999999999999999999"),
    json!("6000000"),
    json!("soon"),
    json!(12),
  ] {
    let line = json!({"lyricLine": "a", "cueRange": {"startTimeMilliseconds": time}});
    let found = ytm_lyrics::parse_lyrics(&timed_doc(vec![line], "")).expect("lyrics");
    assert_eq!((found.synced, found.text.as_str()), (false, "a"), "{time}");
  }
  let line = json!({"lyricLine": "[00:05.00] a\r\n[00:06.00] <00:07.00> b"});
  let found = ytm_lyrics::parse_lyrics(&timed_doc(vec![line], "Source: ]x\n")).expect("lyrics");
  assert_eq!(found.text.lines().count(), 1);
  assert!(!found.text.contains(['[', ']', '<', '>']), "{}", found.text);
  assert!(!found.source.expect("source").contains([']', '\n']));
}

#[tokio::test]
async fn lyrics_returns_the_recorded_synced_lyrics() {
  let core = core_recorded();
  let body = ask(
    &core,
    &[
      ("title", "One More Time"),
      ("artist", "Daft Punk"),
      ("duration", "320"),
    ],
  )
  .await;
  no_misses();
  assert_eq!(body["isCustom"], false);
  assert_eq!(body["isExplicit"], false);
  assert_eq!(body["source"], "LRCLIB");
  let text = body["lyrics"].as_str().expect("text");
  assert!(text.starts_with("[00:30.75] Ligne factice 1"), "{text}");
}

#[tokio::test]
async fn a_sure_lrclib_result_asks_nothing_from_youtube_music_and_is_kept_on_disk() {
  let (title, artist) = ("Sure Song", "Sure Artist");
  let core = core_hand_written(|dir| {
    let list = json!([
      lrclib_item(title, artist, 393.0, "[00:01.00] far", ""),
      lrclib_item(title, artist, 233.0, "[00:02.00] near", ""),
    ]);
    fixture(dir, &lrclib_by_fields(title, artist), &list.to_string());
  });
  let params = [
    ("title", title),
    ("artist", artist),
    ("duration", "232"),
    ("id", VIDEO),
  ];
  let body = ask(&core, &params).await;
  no_misses();
  let sent = requests();
  assert!(!asked_youtube_music(&sent), "{sent:?}");
  assert_eq!(sent.len(), 1, "{sent:?}");
  assert_eq!(body["lyrics"], "[00:02.00] near");
  assert_eq!(body["source"], "LRCLIB");
  let disk = std::fs::read_to_string(fetched_path(title, artist, VIDEO)).expect("disk cache");
  assert_eq!(disk, "[src:LRCLIB]\n[00:02.00] near");

  let again = ask(&core_offline(), &params).await;
  assert_eq!(
    (again["lyrics"].as_str(), again["source"].as_str()),
    (Some("[00:02.00] near"), Some("LRCLIB"))
  );
  assert!(requests().is_empty(), "served from the disk");
}

#[tokio::test]
async fn youtube_music_answers_when_lrclib_has_nothing() {
  let (title, artist) = ("Tube Song", "Tube Artist");
  let core = core_hand_written(|dir| {
    lrclib_empty(dir, title, artist);
    ytm_fixtures(dir, NEXT, TIMED);
  });
  let body = ask(
    &core,
    &[("title", title), ("artist", artist), ("id", VIDEO)],
  )
  .await;
  no_misses();
  assert_eq!(body["source"], "Musixmatch");
  assert!(
    body["lyrics"]
      .as_str()
      .expect("text")
      .starts_with("[00:00.00]♪\n[00:26.52]Dummy line 2")
  );
  let disk = std::fs::read_to_string(fetched_path(title, artist, VIDEO)).expect("disk cache");
  assert!(disk.starts_with("[src:Musixmatch]\n[00:00.00]"), "{disk}");
}

#[tokio::test]
async fn untimed_youtube_music_text_comes_before_the_one_of_lrclib() {
  let (title, artist) = ("Plain Both", "Plain Artist");
  let core = core_hand_written(|dir| {
    let list = json!([lrclib_item(title, artist, 0.0, "", "from lrclib")]);
    fixture(dir, &lrclib_by_fields(title, artist), &list.to_string());
    ytm_fixtures(dir, NEXT, UNTIMED);
  });
  let body = ask(
    &core,
    &[("title", title), ("artist", artist), ("id", VIDEO)],
  )
  .await;
  no_misses();
  assert!(
    body["lyrics"]
      .as_str()
      .expect("text")
      .starts_with("Dummy line 1\n")
  );
  assert_eq!(body["source"], "Musixmatch");
}

#[tokio::test]
async fn another_version_on_lrclib_comes_without_its_times() {
  let (title, artist) = ("Long Version", "Long Artist");
  let core = core_hand_written(|dir| {
    let list = json!([lrclib_item(
      title,
      artist,
      393.0,
      "[00:10.00] one\n[00:12.00] two",
      ""
    )]);
    fixture(dir, &lrclib_by_fields(title, artist), &list.to_string());
  });
  let body = ask(
    &core,
    &[("title", title), ("artist", artist), ("duration", "232")],
  )
  .await;
  no_misses();
  assert_eq!(body["lyrics"], "one\ntwo");
}

#[tokio::test]
async fn a_remix_posted_by_a_channel_gets_the_lyrics_of_its_song() {
  let (title, artist) = ("Split Artist - Split Song (slowed)", "Some Channel");
  let core = core_hand_written(|dir| {
    fixture(
      dir,
      &lrclib_by_fields("Split Artist - Split Song", artist),
      "[]",
    );
    let list = json!([lrclib_item(
      "Split Song",
      "Split Artist",
      200.0,
      "[00:10.00] one",
      ""
    )]);
    fixture(
      dir,
      &lrclib_by_fields("Split Song", "Split Artist"),
      &list.to_string(),
    );
  });
  let body = ask(
    &core,
    &[("title", title), ("artist", artist), ("duration", "260")],
  )
  .await;
  no_misses();
  assert_eq!(body["lyrics"], "one", "slowed: the times would be wrong");
}

#[tokio::test]
async fn a_plain_text_is_asked_again_when_a_source_did_not_answer() {
  let (title, artist) = ("Half Answered", "Half Artist");
  let core = core_hand_written(|dir| {
    let list = json!([lrclib_item(title, artist, 0.0, "", "from lrclib")]);
    fixture(dir, &lrclib_by_fields(title, artist), &list.to_string());
  });
  let pairs = [("title", title), ("artist", artist), ("id", VIDEO)];
  for _ in 0..2 {
    let _ = requests();
    let body = ask(&core, &pairs).await;
    assert_eq!(body["lyrics"], "from lrclib");
    assert!(misses().iter().any(|m| m.contains("music.youtube.com")));
  }
  assert!(!fetched_path(title, artist, VIDEO).exists());
}

#[tokio::test]
async fn an_instrumental_answer_of_lrclib_is_reported() {
  let (title, artist) = ("Quiet Piece", "Quiet Artist");
  let core = core_hand_written(|dir| {
    let mut item = lrclib_item(title, artist, 100.0, "", "");
    item["instrumental"] = json!(true);
    fixture(
      dir,
      &lrclib_by_fields(title, artist),
      &json!([item]).to_string(),
    );
  });
  let (_, body) =
    json_of(lyrics::lyrics(&core, query(&[("title", title), ("artist", artist)])).await);
  no_misses();
  assert_eq!(body["instrumental"], true);
}

#[tokio::test]
async fn without_a_video_id_youtube_music_is_not_asked() {
  for (index, id) in ["", "123", "not a video id"].into_iter().enumerate() {
    let title = format!("No Id Song {index}");
    let artist = "No Id Artist";
    let core = core_hand_written(|dir| {
      lrclib_empty(dir, &title, artist);
      genius_empty(dir, &title, artist);
    });
    let body = ask(&core, &[("title", &title), ("artist", artist), ("id", id)]).await;
    no_misses();
    assert_eq!(body["lyrics"], "");
    assert!(!asked_youtube_music(&requests()));
  }
}

#[tokio::test]
async fn lyrics_of_an_instrumental_title_needs_no_request() {
  let core = core_offline();
  let params = query(&[
    ("title", "Night Drive (Instrumental)"),
    ("artist", "Nobody Instr"),
  ]);
  let (status, body) = json_of(lyrics::lyrics(&core, params).await);
  assert_eq!(status, 200);
  assert_eq!(body["instrumental"], true);
  assert!(misses().is_empty());
}

#[tokio::test]
async fn custom_lyrics_come_first_and_ask_nothing() {
  let (title, artist) = ("Own Song", "Own Artist");
  let core = core_offline();
  put(
    &riff_core::paths::custom_lyrics_dir().join(format!("{}.lrc", lyrics_key(title, artist))),
    "my own words",
  );
  let body = ask(
    &core,
    &[("title", title), ("artist", artist), ("id", VIDEO)],
  )
  .await;
  assert_eq!(body["lyrics"], "my own words");
  assert_eq!(body["isCustom"], true);
  assert!(body.get("source").is_none());
  assert!(requests().is_empty());
}

#[tokio::test]
async fn an_old_cache_file_serves_offline_only_and_is_never_removed() {
  let (title, artist) = ("Old File", "Old Artist");
  let params = [("title", title), ("artist", artist), ("duration", "100")];
  put(&old_path(title, artist), "[00:01.00] old");
  let core = core_hand_written(|dir| {
    let list = json!([lrclib_item(title, artist, 100.0, "[00:01.00] new", "")]);
    fixture(dir, &lrclib_by_fields(title, artist), &list.to_string());
  });
  let offline = ask(
    &core,
    &[("title", title), ("artist", artist), ("online", "0")],
  )
  .await;
  assert_eq!(offline["lyrics"], "[00:01.00] old");
  assert!(offline.get("source").is_none());
  assert!(requests().is_empty());
  assert_eq!(ask(&core, &params).await["lyrics"], "[00:01.00] new");
  no_misses();
  assert!(old_path(title, artist).exists());
}

#[tokio::test]
async fn an_old_cache_file_serves_when_the_network_gives_nothing() {
  let (title, artist) = ("Old Fallback", "Old Artist");
  put(&old_path(title, artist), "[00:01.00] old");
  let body = ask(&core_offline(), &[("title", title), ("artist", artist)]).await;
  assert_eq!(body["lyrics"], "[00:01.00] old");
  assert!(!requests().is_empty(), "the network was tried first");
}

#[tokio::test]
async fn a_damaged_cache_file_is_fetched_again() {
  let (title, artist) = ("Damaged File", "Damaged Artist");
  put(
    &fetched_path(title, artist, "100"),
    "no header \u{FFFD} here",
  );
  let core = core_hand_written(|dir| {
    let list = json!([lrclib_item(title, artist, 100.0, "[00:01.00] good", "")]);
    fixture(dir, &lrclib_by_fields(title, artist), &list.to_string());
  });
  let body = ask(
    &core,
    &[("title", title), ("artist", artist), ("duration", "100.2")],
  )
  .await;
  assert_eq!(body["lyrics"], "[00:01.00] good");
  assert_eq!(
    std::fs::read_to_string(fetched_path(title, artist, "100")).expect("rewritten"),
    "[src:LRCLIB]\n[00:01.00] good"
  );
}

#[tokio::test]
async fn a_network_cut_is_not_remembered_as_no_lyrics() {
  let (title, artist) = ("Cut Song", "Cut Artist");
  let params = [("title", title), ("artist", artist)];
  let mut folder = PathBuf::new();
  let core = core_hand_written(|dir| folder = dir.to_path_buf());
  assert_eq!(ask(&core, &params).await["lyrics"], "");
  let list = json!([lrclib_item(title, artist, 100.0, "[00:01.00] back", "")]);
  fixture(&folder, &lrclib_by_fields(title, artist), &list.to_string());
  assert_eq!(ask(&core, &params).await["lyrics"], "[00:01.00] back");
}

#[tokio::test]
async fn an_answer_without_lyrics_is_remembered() {
  let (title, artist) = ("Nothing Song", "Nothing Artist");
  let params = [("title", title), ("artist", artist), ("id", VIDEO)];
  let core = core_hand_written(|dir| {
    lrclib_empty(dir, title, artist);
    ytm_fixtures(dir, NEXT, NONE);
    genius_empty(dir, title, artist);
  });
  assert_eq!(ask(&core, &params).await["lyrics"], "");
  no_misses();
  assert!(!requests().is_empty());
  assert_eq!(ask(&core, &params).await["lyrics"], "");
  assert!(requests().is_empty());
}

fn genius_hit(title: &str, artist: &str, url: &str) -> Value {
  json!({"result": {"title": title, "artist_names": artist, "url": url}})
}

const GENIUS_PAGE: &str =
  r#"<html><div data-lyrics-container="true">Line one<br/>Line two</div></html>"#;

#[tokio::test]
async fn genius_is_asked_last_and_only_takes_the_same_title_and_artist() {
  let (title, artist) = ("Genius Song", "Genius Artist");
  let core = core_hand_written(|dir| {
    lrclib_empty(dir, title, artist);
    let hits = json!({"response": {"sections": [{"hits": [
      genius_hit(title, "Somebody Else", "https://genius.com/wrong-artist"),
      genius_hit("Another Title", artist, "https://genius.com/wrong-title"),
      genius_hit(title, artist, "https://genius.com/right"),
    ]}]}});
    fixture(dir, &genius_search(title, artist), &hits.to_string());
    write_fixture(
      dir,
      "GET",
      "https://genius.com/right",
      200,
      GENIUS_PAGE,
      "text/html",
    );
  });
  let body = ask(&core, &[("title", title), ("artist", artist)]).await;
  no_misses();
  assert_eq!(body["lyrics"], "Line one\nLine two");
  assert_eq!(body["source"], "Genius");
  let disk = std::fs::read_to_string(fetched_path(title, artist, "0")).expect("disk cache");
  assert_eq!(disk, "[src:Genius]\nLine one\nLine two");
}

#[tokio::test]
async fn genius_refuses_a_song_of_another_artist() {
  let (title, artist) = ("Lonely Title", "Real Artist");
  let core = core_hand_written(|dir| {
    lrclib_empty(dir, title, artist);
    let hits = json!({"response": {"sections": [{"hits": [
      genius_hit(title, "Somebody Else", "https://genius.com/wrong"),
    ]}]}});
    fixture(dir, &genius_search(title, artist), &hits.to_string());
  });
  let body = ask(&core, &[("title", title), ("artist", artist)]).await;
  no_misses();
  assert_eq!(body["lyrics"], "");
  assert!(!requests().iter().any(|r| r.contains("genius.com/wrong")));
}

#[tokio::test]
async fn lyrics_without_network_succeeds_with_empty_text() {
  let core = core_offline();
  let params = query(&[("title", "Offline Song"), ("artist", "Offline Artist")]);
  let (status, body) = json_of(lyrics::lyrics(&core, params).await);
  assert_eq!(status, 200);
  assert_eq!(body["lyrics"], "");
  assert!(
    misses().iter().any(|m| m.contains("lrclib.net")),
    "lrclib was queried"
  );
}

#[tokio::test]
async fn lyrics_http_500_from_lrclib_is_not_retried_and_genius_follows() {
  let failing = lrclib_by_fields("Err500 Song", "Err500 Artist");
  let core = core_http_500(&[("GET", &failing)]);
  let body = ask(
    &core,
    &[("title", "Err500 Song"), ("artist", "Err500 Artist")],
  )
  .await;
  assert_eq!(body["lyrics"], "");
  let sent = requests();
  assert_eq!(
    sent.iter().filter(|r| r.contains("lrclib.net")).count(),
    1,
    "{sent:?}"
  );
  assert!(sent.iter().any(|r| r.contains("genius.com")), "{sent:?}");
}

#[tokio::test(start_paused = true)]
async fn a_quick_lrclib_answer_never_starts_youtube_music() {
  let (title, artist) = ("Quick Song", "Quick Artist");
  let core = core_slow(Duration::from_millis(300), |dir| {
    let list = json!([lrclib_item(title, artist, 100.0, "[00:01.00] quick", "")]);
    fixture(dir, &lrclib_by_fields(title, artist), &list.to_string());
    ytm_fixtures(dir, NEXT, TIMED);
  });
  let body = ask(
    &core,
    &[("title", title), ("artist", artist), ("id", VIDEO)],
  )
  .await;
  assert_eq!(body["lyrics"], "[00:01.00] quick");
  assert!(!asked_youtube_music(&requests()));
}

#[tokio::test(start_paused = true)]
async fn a_silent_network_gives_up_and_is_asked_again() {
  let core = core_slow(Duration::from_secs(60), |_| {});
  let params = [
    ("title", "Silent Song"),
    ("artist", "Silent Artist"),
    ("id", VIDEO),
  ];
  let start = tokio::time::Instant::now();
  assert_eq!(ask(&core, &params).await["lyrics"], "");
  // 4 s of race, then 6 s of Genius.
  assert_eq!(start.elapsed().as_secs(), 10);
  assert!(asked_youtube_music(&requests()));
  assert_eq!(ask(&core, &params).await["lyrics"], "");
  assert!(!requests().is_empty(), "nothing was remembered");
}

#[tokio::test]
async fn lyrics_offline_mode_does_not_touch_the_network() {
  let core = core_offline();
  let params = query(&[
    ("title", "Local Only"),
    ("artist", "Nobody Local"),
    ("online", "0"),
  ]);
  let (_, body) = json_of(lyrics::lyrics(&core, params).await);
  assert_eq!(
    body,
    json!({"success": true, "lyrics": "", "isCustom": false, "isExplicit": false})
  );
  assert!(misses().is_empty());
}

#[tokio::test]
async fn lyrics_words_returns_the_recorded_word_timing() {
  let core = core_recorded();
  let params = query(&[("title", "One More Time"), ("artist", "Daft Punk")]);
  let (status, body) = json_of(lyrics::lyrics_words(&core, params).await);
  no_misses();
  assert_eq!(status, 200);
  assert_eq!(body["success"], true);
  let lines = body["lines"].as_array().expect("lignes");
  assert!(!lines.is_empty());
  assert!(lines[0]["words"].is_array() && lines[0]["text"].is_string());
  let sent = requests();
  assert!(
    sent.iter().all(|r| r.contains(" https://music.163.com/")),
    "{sent:?}"
  );
  assert_eq!(sent.len(), 2, "one search, one lyrics: {sent:?}");
}

#[tokio::test]
async fn lyrics_words_without_network_is_not_a_success() {
  let core = core_offline();
  let params = query(&[("title", "Offline Song"), ("artist", "Offline Artist")]);
  let (status, body) = json_of(lyrics::lyrics_words(&core, params).await);
  assert_eq!(
    (status, body),
    (200, json!({"success": false, "lines": []}))
  );
  assert!(!misses().is_empty());
}

#[tokio::test]
async fn saved_custom_lyrics_replace_the_file_whole() {
  let (title, artist) = ("Kept Song", "Kept Artist");
  let core = core_offline();
  let key = lyrics_key(title, artist);
  let path = riff_core::paths::custom_lyrics_dir().join(format!("{key}.lrc"));
  let kept = path.with_extension("kept");
  put(&path, "old words");
  let _ = std::fs::remove_file(&kept);
  std::fs::hard_link(&path, &kept).expect("second name");
  let mut params = query(&[("title", title), ("artist", artist)]);
  params.body = r#"{"lyrics":"new words"}"#.into();
  let (status, _) = json_of(riff_core::library::save_custom_lyrics(&core, params).await);
  assert_eq!(status, 200);
  assert_eq!(std::fs::read_to_string(&path).expect("saved"), "new words");
  assert_eq!(std::fs::read_to_string(&kept).expect("kept"), "old words");
}
