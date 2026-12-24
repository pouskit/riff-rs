//! `riff_core::services::takeout`: naming the songs of a Takeout file, from handwritten answers.

use crate::common::{
  body, core_hand_written, core_offline, json_of, misses, write_fixture_with_body,
};
use riff_core::dispatch;
use riff_core::reply::Method;
use riff_core::services::takeout::{name_songs, queue_body};
use serde_json::{Value, json};
use std::path::Path;

const URL: &str = "https://music.youtube.com/youtubei/v1/music/get_queue?prettyPrint=false";

fn ids(list: &[&str]) -> Vec<String> {
  list.iter().map(|id| (*id).to_string()).collect()
}

fn answer(dir: &Path, asked: &[&str], status: u16) {
  let rows: Vec<Value> = asked
    .iter()
    .map(|id| {
      json!({ "content": { "playlistPanelVideoRenderer": {
        "videoId": id,
        "title": { "runs": [{ "text": format!("Title {id}") }] },
        "longBylineText": { "runs": [{ "text": "Artist" }, { "text": " \u{2022} " }, { "text": "1.8B views" }] },
        "lengthText": { "runs": [{ "text": "3:34" }] }
      } } })
    })
    .collect();
  let text = if status == 200 {
    json!({ "queueDatas": rows })
  } else {
    json!({ "error": { "code": status } })
  };
  write_fixture_with_body(
    dir,
    "POST",
    URL,
    &serde_json::to_vec(&queue_body(&ids(asked))).expect("body"),
    status,
    &text.to_string(),
    "application/json",
  );
}

fn found(songs: &[Value]) -> Vec<&str> {
  songs
    .iter()
    .filter_map(|song| song["id"].as_str())
    .collect()
}

const A: &str = "aaaaaaaaaaa";
const B: &str = "bbbbbbbbbbb";
const C: &str = "ccccccccccc";

#[tokio::test]
async fn a_dead_id_does_not_hide_the_others() {
  let core = core_hand_written(|dir| {
    answer(dir, &[A, B, C], 404);
    answer(dir, &[A], 200);
    answer(dir, &[B, C], 404);
    answer(dir, &[B], 404);
    answer(dir, &[C], 200);
  });
  let (songs, complete) = name_songs(&core, &ids(&[A, B, C])).await;
  assert_eq!(found(&songs), [A, C], "missing fixtures: {:?}", misses());
  assert!(complete);
  assert_eq!(songs[0]["artist"], "Artist");
  assert_eq!(songs[0]["duration"], 214);
}

#[tokio::test]
async fn a_refusal_keeps_what_was_read_and_says_so() {
  let core = core_hand_written(|dir| {
    answer(dir, &[A, B], 404);
    answer(dir, &[A], 200);
    answer(dir, &[B], 429);
  });
  let (songs, complete) = name_songs(&core, &ids(&[A, B])).await;
  assert_eq!((found(&songs), complete), (vec![A], false));
  assert_eq!(
    name_songs(&core_offline(), &ids(&[A])).await,
    (Vec::new(), false)
  );
}

#[tokio::test]
async fn the_route_stops_at_the_requests_it_is_given() {
  let core = core_hand_written(|dir| {
    answer(dir, &[A, B, C], 404);
    answer(dir, &[A], 200);
    answer(dir, &[B, C], 404);
    answer(dir, &[B], 404);
    answer(dir, &[C], 200);
  });
  for (max, songs, complete) in [(2, 1, false), (0, 0, false), (5, 2, true)] {
    let asked = json!({ "ids": [A, B, C], "maxRequests": max }).to_string();
    let reply = dispatch::call(&core, Method::Post, "/api/ytm-songs", body(&asked)).await;
    let (_, reply) = json_of(reply.expect("route"));
    assert_eq!(
      reply["tracks"].as_array().map(Vec::len),
      Some(songs),
      "{max}"
    );
    assert_eq!(reply["complete"], json!(complete), "{max}");
  }
}

#[tokio::test]
async fn the_route_drops_what_is_not_a_video_id() {
  let core = core_hand_written(|dir| answer(dir, &[A], 200));
  let ask = |text: &str| {
    let (core, params) = (core.clone(), body(text));
    async move {
      let reply = dispatch::call(&core, Method::Post, "/api/ytm-songs", params).await;
      json_of(reply.expect("route"))
    }
  };
  let (status, reply) = ask(&json!({ "ids": [A, "no", 3, null] }).to_string()).await;
  assert_eq!((status, &reply["complete"]), (200, &json!(true)));
  assert_eq!(reply["tracks"][0]["id"], A);
  for bad in ["", "[]", r#"{"ids":["x"]}"#, r#"{"ids":3}"#] {
    assert_eq!(ask(bad).await.0, 400, "{bad}");
  }
}

#[tokio::test]
async fn a_pasted_link_names_a_user_remix_and_an_official_song() {
  let asked = ids(&["djTfNImhseM", "khnokW3Mw24"]);
  let core = core_hand_written(|dir| {
    write_fixture_with_body(
      dir,
      "POST",
      URL,
      &serde_json::to_vec(&queue_body(&asked)).expect("body"),
      200,
      include_str!("../fixtures/ytm_queue_link.json"),
      "application/json",
    );
  });
  let (songs, complete) = name_songs(&core, &asked).await;
  assert_eq!(misses(), Vec::<String>::new());
  assert!(complete);
  assert_eq!(songs.len(), 2);
  assert_eq!(songs[0]["id"], "djTfNImhseM");
  assert_eq!(songs[0]["title"], "Beendo z ft. HLD - bon mélange");
  assert_eq!(songs[0]["artist"], "Gremlin$");
  assert_eq!(songs[0]["duration"], 158);
  assert_eq!(songs[1]["artist"], "Daft Punk & Julian Casablancas");
  assert_eq!(songs[1]["album"], "Random Access Memories");
}
