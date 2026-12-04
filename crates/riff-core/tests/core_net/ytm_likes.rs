//! `riff_core::services::ytm_likes`: read of the liked-songs list from handwritten synthetic pages (no real data).

use crate::common::{SESSION, core_hand_written, core_with, json_of, misses, root};
use riff_core::net::replay::{self, Fixture};
use riff_core::reply::{Method, Params};
use riff_core::services::ytdlp;
use riff_core::services::ytm_likes::{SyncError, browse_body, fetch_liked};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use tokio::sync::MutexGuard;
use url::Url;

const URL: &str = "https://www.youtube.com/youtubei/v1/browse?prettyPrint=false";
const SYNC: &str = "1234567890||0987654321";

/// Holds the session lock and a signed-in session; removes the session on drop.
struct Session {
  _guard: MutexGuard<'static, ()>,
}

impl Drop for Session {
  fn drop(&mut self) {
    let _deleted = ytdlp::delete_cookies();
  }
}

async fn signed_in() -> Session {
  let guard = SESSION.lock().await;
  let jar = root().join("ytm-jar.txt");
  std::fs::write(
    &jar,
    "# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t0\tLOGIN_INFO\tabc\n.youtube.com\tTRUE\t/\tTRUE\t0\tSAPISID\tsapval\n",
  )
  .expect("jar");
  ytdlp::import_cookies(&jar).expect("import");
  Session { _guard: guard }
}

fn video(id: &str) -> Value {
  json!({ "lockupViewModel": {
    "contentId": id,
    "contentType": "LOCKUP_CONTENT_TYPE_VIDEO",
    "metadata": { "lockupMetadataViewModel": {
      "title": { "content": format!("Title {id}") },
      "metadata": { "contentMetadataViewModel": { "metadataRows": [
        { "metadataParts": [{ "text": { "content": "Artist" } }] }
      ] } }
    } },
    "contentImage": { "thumbnailViewModel": {
      "image": { "sources": [{ "url": format!("https://i.ytimg.com/vi/{id}/a.jpg") }] },
      "overlays": [{ "thumbnailBottomOverlayViewModel": { "badges": [
        { "thumbnailBadgeViewModel": { "text": "3:05" } }
      ] } }]
    } }
  } })
}

fn token_row(token: &str) -> Value {
  json!({ "continuationItemViewModel": { "continuationCommand": { "innertubeCommand": {
    "continuationCommand": { "token": token }
  } } } })
}

fn old_token_row(token: &str) -> Value {
  json!({ "continuationItemRenderer": { "continuationEndpoint": {
    "continuationCommand": { "token": token }
  } } })
}

fn context(sync: Option<&str>) -> Value {
  let mut main = json!({ "loggedOut": false });
  if let (Some(sync), Some(map)) = (sync, main.as_object_mut()) {
    map.insert("datasyncId".into(), json!(sync));
  }
  json!({ "mainAppWebResponseContext": main })
}

fn info_alert() -> Value {
  json!([{ "alertWithButtonRenderer": {
    "type": "INFO", "text": { "simpleText": "Unavailable videos are hidden" }
  } }])
}

fn first_page(children: Vec<Value>, sync: Option<&str>) -> Value {
  json!({
    "responseContext": context(sync),
    "alerts": info_alert(),
    "header": { "playlistHeaderRenderer": { "numVideosText": {
      "runs": [{ "text": "1,234" }, { "text": " videos" }]
    } } },
    "contents": { "twoColumnBrowseResultsRenderer": { "tabs": [{ "tabRenderer": { "content": {
      "sectionListRenderer": { "contents": [{ "itemSectionRenderer": { "contents": children } }] }
    } } }] } }
  })
}

fn next_page(children: Vec<Value>, sync: Option<&str>) -> Value {
  json!({
    "responseContext": context(sync),
    "alerts": info_alert(),
    "onResponseReceivedActions": [{ "appendContinuationItemsAction": { "continuationItems": children } }]
  })
}

fn put_with(dir: &Path, token: Option<&str>, status: u16, headers: &[(&str, String)], body: &str) {
  let request = serde_json::to_vec(&browse_body(token)).expect("body");
  let path = replay::fixture_path(dir, "POST", &Url::parse(URL).expect("URL"), &request);
  std::fs::create_dir_all(path.parent().expect("parent")).expect("folder");
  let fixture = Fixture {
    recorded_at: "handwritten".to_string(),
    method: "POST".to_string(),
    url: URL.to_string(),
    body_sha256: String::new(),
    status,
    headers: headers
      .iter()
      .map(|(k, v)| ((*k).to_string(), v.clone()))
      .collect::<BTreeMap<_, _>>(),
    final_url: None,
    body: Some(body.to_string()),
    body_base64: None,
  };
  std::fs::write(&path, serde_json::to_vec_pretty(&fixture).expect("JSON")).expect("fixture");
}

fn put(dir: &Path, token: Option<&str>, page: &Value) {
  put_with(dir, token, 200, &[], &page.to_string());
}

/// Core whose only page (the first one) is `page`.
fn core_one(page: &Value) -> std::sync::Arc<riff_core::core::Core> {
  core_hand_written(|dir| put(dir, None, page))
}

fn ids(items: &[Value]) -> Vec<&str> {
  items.iter().filter_map(|i| i["id"].as_str()).collect()
}

#[tokio::test]
async fn pages_are_read_in_order_until_the_last_one() {
  let _s = signed_in().await;
  let core = core_hand_written(|dir| {
    put(
      dir,
      None,
      &first_page(
        vec![video("aaaaaaaaaaa"), video("bbbbbbbbbbb"), token_row("t1")],
        Some(SYNC),
      ),
    );
    put(
      dir,
      Some("t1"),
      &next_page(vec![video("ccccccccccc"), token_row("t2")], Some(SYNC)),
    );
    put(
      dir,
      Some("t2"),
      &next_page(vec![video("ddddddddddd")], Some(SYNC)),
    );
  });
  let snapshot = fetch_liked(&core).await.expect("read");
  assert!(misses().is_empty(), "missing fixtures: {:?}", misses());
  assert_eq!(
    ids(&snapshot.items),
    ["aaaaaaaaaaa", "bbbbbbbbbbb", "ccccccccccc", "ddddddddddd"]
  );
  assert!(
    snapshot.complete,
    "INFO alerts must not make the read incomplete"
  );
  assert_eq!(snapshot.header_total, Some(1234));
  assert_eq!(snapshot.account.len(), 16);
  assert!(snapshot.account.bytes().all(|b| b.is_ascii_hexdigit()));
  let first = &snapshot.items[0];
  assert_eq!(first["title"], "Title aaaaaaaaaaa");
  assert_eq!(first["duration"], 185);
  assert_eq!(first["platform"], "ytmusic");
}

#[tokio::test]
async fn the_old_continuation_row_is_followed_too() {
  let _s = signed_in().await;
  let core = core_hand_written(|dir| {
    put(
      dir,
      None,
      &first_page(vec![video("aaaaaaaaaaa"), old_token_row("old")], Some(SYNC)),
    );
    put(
      dir,
      Some("old"),
      &next_page(vec![video("bbbbbbbbbbb")], Some(SYNC)),
    );
  });
  let snapshot = fetch_liked(&core).await.expect("read");
  assert_eq!(ids(&snapshot.items), ["aaaaaaaaaaa", "bbbbbbbbbbb"]);
  assert!(snapshot.complete);
}

#[tokio::test]
async fn an_unknown_row_makes_the_read_incomplete() {
  let _s = signed_in().await;
  let core = core_one(&first_page(
    vec![
      video("aaaaaaaaaaa"),
      json!({ "someNewRenderer": {} }),
      video("bbbbbbbbbbb"),
    ],
    Some(SYNC),
  ));
  let snapshot = fetch_liked(&core).await.expect("read");
  assert_eq!(ids(&snapshot.items), ["aaaaaaaaaaa", "bbbbbbbbbbb"]);
  assert!(!snapshot.complete);
}

#[tokio::test]
async fn a_lockup_that_is_not_a_video_makes_the_read_incomplete() {
  let _s = signed_in().await;
  let other = json!({ "lockupViewModel": {
    "contentId": "PLaaaaaaaaa", "contentType": "LOCKUP_CONTENT_TYPE_PLAYLIST"
  } });
  let core = core_one(&first_page(vec![video("aaaaaaaaaaa"), other], Some(SYNC)));
  let snapshot = fetch_liked(&core).await.expect("read");
  assert_eq!(ids(&snapshot.items), ["aaaaaaaaaaa"]);
  assert!(!snapshot.complete);
}

#[tokio::test]
async fn a_video_row_without_a_usable_id_makes_the_read_incomplete() {
  let _s = signed_in().await;
  let mut broken = video("x");
  broken["lockupViewModel"]["contentId"] = json!("not a valid id");
  let core = core_one(&first_page(vec![video("aaaaaaaaaaa"), broken], Some(SYNC)));
  let snapshot = fetch_liked(&core).await.expect("read");
  assert_eq!(snapshot.items.len(), 1);
  assert!(!snapshot.complete);
}

#[tokio::test]
async fn logged_out_is_a_session_expired() {
  let _s = signed_in().await;
  let mut page = first_page(vec![video("aaaaaaaaaaa")], Some(SYNC));
  page["responseContext"]["mainAppWebResponseContext"]["loggedOut"] = json!(true);
  let core = core_one(&page);
  assert_eq!(
    fetch_liked(&core).await.unwrap_err(),
    SyncError::SessionExpired
  );
}

fn date_header(offset_minutes: i64) -> String {
  let at = jiff::Timestamp::now()
    .checked_add(jiff::SignedDuration::from_mins(offset_minutes))
    .expect("time");
  jiff::fmt::rfc2822::to_string(&at.to_zoned_datetime(jiff::tz::TimeZone::UTC)).expect("date")
}

#[tokio::test]
async fn logged_out_with_a_shifted_server_date_is_a_clock_skew() {
  let _s = signed_in().await;
  let mut page = first_page(vec![video("aaaaaaaaaaa")], Some(SYNC));
  page["responseContext"]["mainAppWebResponseContext"]["loggedOut"] = json!(true);
  let core = core_hand_written(|dir| {
    put_with(
      dir,
      None,
      200,
      &[("date", date_header(-10))],
      &page.to_string(),
    );
  });
  match fetch_liked(&core).await {
    Err(SyncError::ClockSkew(minutes)) => assert!((9..=11).contains(&minutes), "{minutes}"),
    other => panic!("expected ClockSkew, got {other:?}"),
  }
  // A date within 5 minutes does not hide the expired session.
  let core = core_hand_written(|dir| {
    put_with(
      dir,
      None,
      200,
      &[("date", date_header(-2))],
      &page.to_string(),
    );
  });
  assert_eq!(
    fetch_liked(&core).await.unwrap_err(),
    SyncError::SessionExpired
  );
}

/// Status, response headers, expected error.
type StatusCase = (u16, Vec<(&'static str, String)>, SyncError);

#[tokio::test]
async fn refused_statuses_are_typed() {
  let _s = signed_in().await;
  let cases: [StatusCase; 5] = [
    (401, vec![], SyncError::SessionExpired),
    (403, vec![], SyncError::SessionExpired),
    (429, vec![], SyncError::RateLimited),
    (503, vec![], SyncError::Http(503)),
    (
      403,
      vec![("date", date_header(-30))],
      SyncError::ClockSkew(30),
    ),
  ];
  for (status, headers, expected) in cases {
    let core = core_hand_written(|dir| put_with(dir, None, status, &headers, "{}"));
    match (fetch_liked(&core).await, expected) {
      (Err(SyncError::ClockSkew(m)), SyncError::ClockSkew(e)) => assert!((m - e).abs() <= 1),
      (got, expected) => assert_eq!(got.unwrap_err(), expected, "status {status}"),
    }
  }
}

#[tokio::test]
async fn an_account_error_alert_is_a_restriction() {
  let _s = signed_in().await;
  let page = json!({
    "responseContext": context(Some(SYNC)),
    "alerts": [{ "alertWithButtonRenderer": {
      "type": "ERROR", "text": { "runs": [{ "text": "YouTube Music is not available for this account." }] }
    } }]
  });
  assert_eq!(
    fetch_liked(&core_one(&page)).await.unwrap_err(),
    SyncError::AccountRestricted
  );
}

#[tokio::test]
async fn an_unexplained_error_alert_is_a_format_error() {
  let _s = signed_in().await;
  let page = json!({
    "responseContext": context(Some(SYNC)),
    "alerts": [{ "alertRenderer": { "type": "ERROR", "text": { "simpleText": "Something odd" } } }]
  });
  assert_eq!(
    fetch_liked(&core_one(&page)).await.unwrap_err(),
    SyncError::Format
  );
}

#[tokio::test]
async fn a_list_that_does_not_exist_is_an_empty_incomplete_read() {
  let _s = signed_in().await;
  let page = json!({
    "responseContext": context(Some(SYNC)),
    "alerts": [{ "alertRenderer": {
      "type": "ERROR", "text": { "runs": [{ "text": "The playlist does not exist." }] }
    } }]
  });
  let snapshot = fetch_liked(&core_one(&page)).await.expect("empty read");
  assert!(snapshot.items.is_empty());
  assert!(!snapshot.complete);
}

#[tokio::test]
async fn an_empty_list_is_never_complete() {
  let _s = signed_in().await;
  let snapshot = fetch_liked(&core_one(&first_page(vec![], Some(SYNC))))
    .await
    .expect("read");
  assert!(snapshot.items.is_empty());
  assert!(!snapshot.complete);
}

#[tokio::test]
async fn a_repeated_token_stops_the_read_as_incomplete() {
  let _s = signed_in().await;
  let core = core_hand_written(|dir| {
    put(
      dir,
      None,
      &first_page(vec![video("aaaaaaaaaaa"), token_row("loop")], Some(SYNC)),
    );
    put(
      dir,
      Some("loop"),
      &next_page(vec![video("bbbbbbbbbbb"), token_row("loop")], Some(SYNC)),
    );
  });
  let snapshot = fetch_liked(&core).await.expect("read");
  assert_eq!(ids(&snapshot.items), ["aaaaaaaaaaa", "bbbbbbbbbbb"]);
  assert!(!snapshot.complete);
}

fn many(count: usize) -> Vec<Value> {
  (0..count).map(|i| video(&format!("v{i:010}"))).collect()
}

#[tokio::test]
async fn four_thousand_nine_hundred_items_are_never_complete() {
  let _s = signed_in().await;
  let below = fetch_liked(&core_one(&first_page(many(4_899), Some(SYNC))))
    .await
    .expect("read");
  assert_eq!(below.items.len(), 4_899);
  assert!(below.complete);
  let at = fetch_liked(&core_one(&first_page(many(4_900), Some(SYNC))))
    .await
    .expect("read");
  assert_eq!(at.items.len(), 4_900);
  assert!(!at.complete);
}

#[tokio::test(start_paused = true)]
async fn the_page_bound_stops_the_read_as_incomplete() {
  let _s = signed_in().await;
  let core = core_hand_written(|dir| {
    for page in 0..120 {
      let token = (page > 0).then(|| format!("t{page}"));
      let row = vec![
        video(&format!("v{page:010}")),
        token_row(&format!("t{}", page + 1)),
      ];
      let body = if page == 0 {
        first_page(row, Some(SYNC))
      } else {
        next_page(row, Some(SYNC))
      };
      put(dir, token.as_deref(), &body);
    }
  });
  let snapshot = fetch_liked(&core).await.expect("read");
  assert!(misses().is_empty(), "the 121st page must not be requested");
  assert_eq!(snapshot.items.len(), 120);
  assert!(!snapshot.complete);
}

#[tokio::test]
async fn a_missing_account_id_makes_the_read_incomplete() {
  let _s = signed_in().await;
  let snapshot = fetch_liked(&core_one(&first_page(vec![video("aaaaaaaaaaa")], None)))
    .await
    .expect("read");
  assert_eq!(snapshot.items.len(), 1);
  assert!(!snapshot.complete);
  assert!(snapshot.account.is_empty());
}

#[tokio::test]
async fn an_account_id_that_changes_between_pages_stops_the_read() {
  let _s = signed_in().await;
  let core = core_hand_written(|dir| {
    put(
      dir,
      None,
      &first_page(vec![video("aaaaaaaaaaa"), token_row("t1")], Some(SYNC)),
    );
    put(
      dir,
      Some("t1"),
      &next_page(vec![video("bbbbbbbbbbb")], Some("5555||6666")),
    );
  });
  let snapshot = fetch_liked(&core).await.expect("read");
  assert_eq!(ids(&snapshot.items), ["aaaaaaaaaaa"]);
  assert!(!snapshot.complete);
  // Absent on a later page counts as a change too.
  let core = core_hand_written(|dir| {
    put(
      dir,
      None,
      &first_page(vec![video("aaaaaaaaaaa"), token_row("t1")], Some(SYNC)),
    );
    put(
      dir,
      Some("t1"),
      &next_page(vec![video("bbbbbbbbbbb")], None),
    );
  });
  let snapshot = fetch_liked(&core).await.expect("read");
  assert!(!snapshot.complete);
}

#[tokio::test]
async fn a_response_over_eight_mebibytes_is_a_format_error() {
  let _s = signed_in().await;
  let big = format!("{}{{}}", " ".repeat(9 * 1024 * 1024));
  let core = core_hand_written(|dir| put_with(dir, None, 200, &[], &big));
  assert_eq!(fetch_liked(&core).await.unwrap_err(), SyncError::Format);
}

#[tokio::test]
async fn hostile_json_never_panics() {
  let _s = signed_in().await;
  let deep = format!("{}{}", "[".repeat(5_000), "]".repeat(5_000));
  let huge_array = format!(
    r#"{{"responseContext":{{}},"contents":{{"twoColumnBrowseResultsRenderer":{{"tabs":[{{"tabRenderer":{{"content":{{"sectionListRenderer":{{"contents":[{{"itemSectionRenderer":{{"contents":[{}]}}}}]}}}}}}}}]}}}}}}"#,
    vec!["null"; 200_000].join(",")
  );
  let bodies = [
    "[]".to_string(),
    "\"text\"".to_string(),
    "null".to_string(),
    "not json".to_string(),
    "{\"contents\":5}".to_string(),
    "{\"contents\":{\"twoColumnBrowseResultsRenderer\":{\"tabs\":\"x\"}}}".to_string(),
    "{\"responseContext\":[],\"alerts\":5}".to_string(),
    "{\"alerts\":[{\"alertRenderer\":{\"type\":7}}]}".to_string(),
    "{\"alerts\":[null,1,\"x\"]}".to_string(),
    "{\"responseContext\":{\"mainAppWebResponseContext\":{\"loggedOut\":\"yes\",\"datasyncId\":42}}}"
      .to_string(),
    deep,
    huge_array,
  ];
  for body in bodies {
    let core = core_hand_written(|dir| put_with(dir, None, 200, &[], &body));
    match fetch_liked(&core).await {
      Err(SyncError::Format) => {}
      Ok(snapshot) => assert!(!snapshot.complete, "hostile page read as complete"),
      other => panic!("unexpected result {other:?} for {:.60}", body),
    }
  }
  // Wrong types inside the rows and the continuation token.
  let rows = vec![
    json!({ "lockupViewModel": 5 }),
    json!({ "lockupViewModel": { "contentType": "LOCKUP_CONTENT_TYPE_VIDEO", "contentId": 7, "metadata": [] } }),
    json!({ "continuationItemViewModel": { "continuationCommand": { "innertubeCommand": {
      "continuationCommand": { "token": ["x"] } } } } }),
    json!([1, 2]),
    json!("row"),
  ];
  let snapshot = fetch_liked(&core_one(&first_page(rows, Some(SYNC))))
    .await
    .expect("read");
  assert!(!snapshot.complete);
  // A giant token is not followed.
  let core = core_one(&first_page(
    vec![video("aaaaaaaaaaa"), token_row(&"t".repeat(40_000))],
    Some(SYNC),
  ));
  let snapshot = fetch_liked(&core).await.expect("read");
  assert!(!snapshot.complete);
  assert!(misses().is_empty());
}

#[tokio::test]
async fn without_a_session_nothing_is_sent() {
  let _guard = SESSION.lock().await;
  let _deleted = ytdlp::delete_cookies();
  let core = core_hand_written(|_| {});
  assert_eq!(fetch_liked(&core).await.unwrap_err(), SyncError::NoSession);
  assert!(misses().is_empty(), "no request must have been attempted");
}

#[tokio::test]
async fn a_network_failure_is_typed() {
  let _s = signed_in().await;
  let core = core_hand_written(|_| {});
  assert_eq!(fetch_liked(&core).await.unwrap_err(), SyncError::Network);
  assert_eq!(misses().len(), 1);
}

#[tokio::test]
async fn a_failure_on_a_later_page_fails_the_whole_read() {
  let _s = signed_in().await;
  let core = core_hand_written(|dir| {
    put(
      dir,
      None,
      &first_page(vec![video("aaaaaaaaaaa"), token_row("t1")], Some(SYNC)),
    );
  });
  assert_eq!(fetch_liked(&core).await.unwrap_err(), SyncError::Network);
}

#[tokio::test]
async fn the_route_wraps_a_snapshot_and_the_errors() {
  let _s = signed_in().await;
  let core = core_one(&first_page(vec![video("aaaaaaaaaaa")], Some(SYNC)));
  let (status, out) = json_of(call(&core, Method::Post).await.expect("route"));
  assert_eq!(status, 200);
  assert_eq!(out["success"], true);
  assert_eq!(out["complete"], true);
  assert_eq!(out["headerTotal"], 1234);
  assert_eq!(out["account"].as_str().map(str::len), Some(16));
  assert_eq!(out["items"][0]["id"], "aaaaaaaaaaa");
  // Wrong method.
  assert_eq!(
    call(&core, Method::Get).await.map(json_of_status),
    Some(404)
  );
  // Clock skew carries its minutes.
  let mut page = first_page(vec![], Some(SYNC));
  page["responseContext"]["mainAppWebResponseContext"]["loggedOut"] = json!(true);
  let core = core_hand_written(|dir| {
    put_with(
      dir,
      None,
      200,
      &[("date", date_header(-20))],
      &page.to_string(),
    );
  });
  let (status, out) = json_of(call(&core, Method::Post).await.expect("route"));
  assert_eq!(status, 401);
  assert_eq!(out["success"], false);
  assert_eq!(out["error"], "ClockSkew");
  assert!(
    out["clockSkewMinutes"]
      .as_i64()
      .is_some_and(|m| (19..=21).contains(&m))
  );
}

async fn call(
  core: &std::sync::Arc<riff_core::core::Core>,
  method: Method,
) -> Option<riff_core::reply::CoreResult> {
  riff_core::dispatch::call(core, method, "/api/ytm-likes", Params::default()).await
}

fn json_of_status(result: riff_core::reply::CoreResult) -> u16 {
  match result {
    Ok(
      riff_core::reply::Reply::Text { status, .. } | riff_core::reply::Reply::Json { status, .. },
    ) => status,
    Ok(_) => 0,
    Err(e) => e.status(),
  }
}

#[tokio::test]
async fn the_route_reports_a_missing_session() {
  let _guard = SESSION.lock().await;
  let _deleted = ytdlp::delete_cookies();
  let core = core_with(&root().join("no-fixtures"));
  let result = riff_core::dispatch::call(&core, Method::Post, "/api/ytm-likes", Params::default())
    .await
    .expect("route");
  let (status, out) = json_of(result);
  assert_eq!(status, 401);
  assert_eq!(out, json!({ "success": false, "error": "NoSession" }));
}
