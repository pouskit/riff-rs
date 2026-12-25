//! Address families: YouTube refuses per family, and a stream URL only answers the one that asked for it.
//! Addresses are documentation ones (192.0.2.0/24, 2001:db8::/32).

use crate::common::{core_by_family, json_of, query, requests, stream_of, write_fixture};
use crate::others::{INNERTUBE, player_json, producer_body, visionos_body, write_home, write_post};
use crate::wrong_track::{write_sc_result, write_yt_search};
use riff_core::net::Family;
use riff_core::net::system_proxy::{Settings, SystemProxy};
use riff_core::reply::{Method, Params};
use riff_core::services::playback::audio_proxy;
use riff_core::services::stream::stream_info;
use riff_core::services::youtube::{Refusal, accept_stream_url, fetch_direct_yt_stream};
use riff_core::services::ytdlp;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

const BOT: &str = "Sign in to confirm you\u{2019}re not a bot";

fn url_v4(client: &str) -> String {
  format!("https://rr1---sn-test.googlevideo.com/videoplayback?c={client}&ip=192.0.2.7&itag=140")
}

fn url_v6(client: &str) -> String {
  format!(
    "https://rr1---sn-test.googlevideo.com/videoplayback?c={client}&ip=2001%3Adb8%3A%3A7&itag=140"
  )
}

fn status(status: &str, reason: &str) -> String {
  json!({ "playabilityStatus": { "status": status, "reason": reason } }).to_string()
}

fn write_visionos_answer(dir: &Path, vid: &str, answer: &str) {
  write_home(dir);
  write_post(dir, INNERTUBE, &visionos_body(vid), 200, answer);
}

fn write_producer_answer(dir: &Path, vid: &str, answer: &str) {
  write_post(dir, INNERTUBE, &producer_body(vid), 200, answer);
}

fn write_audio(dir: &Path, url: &str) {
  write_fixture(dir, "GET", url, 206, "xx", "audio/mp4");
}

/// Folder and target of each request, without the query.
fn trace() -> Vec<String> {
  requests()
    .iter()
    .map(|line| line.split('?').next().unwrap_or(line).to_string())
    .collect()
}

const HOME4: &str = "v4 GET https://www.youtube.com/";
const HOME6: &str = "v6 GET https://www.youtube.com/";
const PLAYER4: &str = "v4 POST https://www.youtube.com/youtubei/v1/player";
const PLAYER6: &str = "v6 POST https://www.youtube.com/youtubei/v1/player";
const AUDIO4: &str = "v4 GET https://rr1---sn-test.googlevideo.com/videoplayback";
const AUDIO6: &str = "v6 GET https://rr1---sn-test.googlevideo.com/videoplayback";

async fn resolve(core: &riff_core::core::Core, vid: &str) -> Result<String, Refusal> {
  fetch_direct_yt_stream(core, vid, "medium")
    .await
    .map(|stream| stream.url)
}

#[tokio::test]
async fn a_robot_refusal_on_ipv4_moves_to_ipv6_at_once_and_keeps_it() {
  let vid = "bot0000test";
  let url = url_v6("VISIONOS");
  let core = core_by_family(|v4, v6| {
    write_visionos_answer(v4, vid, &status("LOGIN_REQUIRED", BOT));
    write_visionos_answer(v6, vid, &player_json(&url));
    write_audio(v6, &url);
  });
  assert_eq!(core.net.yt.preferred(), Family::V4);
  assert_eq!(resolve(&core, vid).await, Ok(url.clone()));
  assert_eq!(trace(), [HOME4, PLAYER4, HOME6, PLAYER6, AUDIO6]);
  assert_eq!(core.net.yt.preferred(), Family::V6);
  assert_eq!(resolve(&core, vid).await, Ok(url));
  assert_eq!(
    trace(),
    [PLAYER6, AUDIO6],
    "ipv6 first, its identifier reused"
  );
}

#[tokio::test]
async fn a_robot_refusal_drops_the_identifier_of_that_family() {
  let vid = "drop000test";
  let core = core_by_family(|v4, v6| {
    write_visionos_answer(v4, vid, &status("LOGIN_REQUIRED", BOT));
    write_visionos_answer(v6, vid, &status("LOGIN_REQUIRED", "NOT A BOT"));
  });
  for _ in 0..2 {
    assert_eq!(resolve(&core, vid).await, Err(Refusal::Refused));
    assert_eq!(trace(), [HOME4, PLAYER4, HOME6, PLAYER6]);
  }
}

#[tokio::test]
async fn http_403_429_and_a_home_page_without_identifier_change_family() {
  let vid = "http000test";
  let url = url_v6("VISIONOS");
  for code in [403, 429] {
    let core = core_by_family(|v4, v6| {
      write_home(v4);
      write_post(v4, INNERTUBE, &visionos_body(vid), code, "no");
      write_visionos_answer(v6, vid, &player_json(&url));
      write_audio(v6, &url);
    });
    assert_eq!(resolve(&core, vid).await, Ok(url.clone()), "{code}");
    assert_eq!(trace(), [HOME4, PLAYER4, HOME6, PLAYER6, AUDIO6], "{code}");
  }
  let core = core_by_family(|v4, v6| {
    write_fixture(
      v4,
      "GET",
      "https://www.youtube.com/",
      200,
      "consent",
      "text/html",
    );
    write_visionos_answer(v6, vid, &player_json(&url));
    write_audio(v6, &url);
  });
  assert_eq!(resolve(&core, vid).await, Ok(url));
  assert_eq!(trace(), [HOME4, HOME6, PLAYER6, AUDIO6]);
}

#[tokio::test]
async fn an_unplayable_video_is_asked_to_the_producer_client_of_the_same_family() {
  let vid = "kids000test";
  let url = url_v4("IOS_PRODUCER");
  let core = core_by_family(|v4, _| {
    write_visionos_answer(
      v4,
      vid,
      &status("UNPLAYABLE", "This video is not available"),
    );
    write_producer_answer(v4, vid, &player_json(&url));
    write_audio(v4, &url);
  });
  assert_eq!(resolve(&core, vid).await, Ok(url));
  assert_eq!(trace(), [HOME4, PLAYER4, PLAYER4, AUDIO4]);
}

#[tokio::test]
async fn two_clients_failing_on_the_video_do_not_try_the_other_family() {
  let vid = "both000test";
  for (first, second, expected) in [
    ("ERROR", "ERROR", Refusal::Gone),
    ("ERROR", "UNPLAYABLE", Refusal::Other),
    ("UNPLAYABLE", "UNPLAYABLE", Refusal::Other),
  ] {
    let core = core_by_family(|v4, _| {
      write_visionos_answer(v4, vid, &status(first, "x"));
      write_producer_answer(v4, vid, &status(second, "x"));
    });
    assert_eq!(resolve(&core, vid).await, Err(expected), "{first} {second}");
    assert_eq!(trace(), [HOME4, PLAYER4, PLAYER4], "{first} {second}");
  }
}

#[tokio::test]
async fn without_ipv6_a_refused_connection_is_reported_at_once() {
  let vid = "nov6000test";
  let core = core_by_family(|v4, _| write_visionos_answer(v4, vid, &status("LOGIN_REQUIRED", BOT)));
  assert_eq!(resolve(&core, vid).await, Err(Refusal::Refused));
  assert_eq!(trace(), [HOME4, PLAYER4, HOME6]);
  assert_eq!(core.net.yt.preferred(), Family::V4);
}

#[tokio::test]
async fn sign_in_age_and_private_answers_are_final() {
  let vid = "age0000test";
  for (state, reason, expected) in [
    (
      "LOGIN_REQUIRED",
      "Sign in to confirm your age",
      Refusal::SignedIn,
    ),
    ("AGE_VERIFICATION_REQUIRED", "x", Refusal::SignedIn),
    ("AGE_CHECK_REQUIRED", "x", Refusal::SignedIn),
    ("LOGIN_REQUIRED", "This video is Private", Refusal::Gone),
  ] {
    let core = core_by_family(|v4, _| write_visionos_answer(v4, vid, &status(state, reason)));
    assert_eq!(resolve(&core, vid).await, Err(expected), "{state} {reason}");
    assert_eq!(trace(), [HOME4, PLAYER4], "{state} {reason}");
  }
}

/// Puts `core` behind the proxy typed in Riff at `address`.
fn behind(
  core: &mut std::sync::Arc<riff_core::core::Core>,
  address: &str,
) -> std::sync::Arc<SystemProxy> {
  let proxy = std::sync::Arc::new(SystemProxy::typed(address));
  std::sync::Arc::get_mut(core)
    .expect("Core not shared")
    .net
    .system_proxy = Some(std::sync::Arc::clone(&proxy));
  proxy
}

fn track(vid: &str) -> Params {
  query(&[
    ("id", vid),
    ("platform", "youtube"),
    ("title", "Fake Title"),
    ("artist", "Fake Artist"),
    ("timeout", "5"),
  ])
}

fn yt_dlp_asked_for(vid: &str) -> bool {
  ytdlp::take_runs().iter().any(|args| {
    args
      .iter()
      .any(|arg| arg.ends_with(&format!("watch?v={vid}")))
  })
}

async fn failure_of(core: &std::sync::Arc<riff_core::core::Core>, params: Params) -> Value {
  let (status, out) = json_of(stream_info(core, params).await);
  assert_eq!((status, &out["success"]), (500, &json!(false)), "{out}");
  assert!(
    out.get("needAuth").is_none() && out.get("notFound").is_none(),
    "{out}"
  );
  out
}

#[tokio::test]
async fn refused_on_both_families_asks_nothing_more_to_youtube() {
  let vid = "ref0000test";
  let core = core_by_family(|v4, v6| {
    write_visionos_answer(v4, vid, &status("LOGIN_REQUIRED", BOT));
    write_visionos_answer(v6, vid, &status("LOGIN_REQUIRED", BOT));
    write_sc_result(v4, "Something Else", "Nobody");
  });
  let _ = ytdlp::take_runs();
  let out = failure_of(&core, track(vid)).await;
  assert_eq!(out["kind"], "refused", "{out}");
  assert!(
    !out["error"].as_str().unwrap_or("").contains("://"),
    "{out}"
  );
  assert!(ytdlp::take_runs().is_empty());
  let asked = trace();
  assert!(
    !asked
      .iter()
      .any(|line| line.contains("/youtubei/v1/search")),
    "{asked:?}"
  );
  let searches = asked
    .iter()
    .filter(|line| line.contains("/search/tracks"))
    .count();
  assert_eq!(searches, 1, "{asked:?}");
}

#[tokio::test]
async fn refused_candidates_of_a_search_try_soundcloud_once() {
  let vid = "cand000test";
  let core = core_by_family(|v4, v6| {
    write_yt_search(v4, "Fake Artist Fake Title", "Fake Title", "Fake Artist");
    write_visionos_answer(v4, vid, &status("LOGIN_REQUIRED", BOT));
    write_visionos_answer(v6, vid, &status("LOGIN_REQUIRED", BOT));
    write_sc_result(v4, "Something Else", "Nobody");
  });
  let _ = ytdlp::take_runs();
  let by_name = query(&[
    ("title", "Fake Title"),
    ("artist", "Fake Artist"),
    ("duration", "200"),
    ("timeout", "5"),
  ]);
  let out = failure_of(&core, by_name).await;
  assert_eq!(out["kind"], "refused", "{out}");
  assert!(ytdlp::take_runs().is_empty());
  let asked = trace();
  let searches = asked
    .iter()
    .filter(|line| line.contains("/search/tracks"))
    .count();
  assert_eq!(searches, 1, "{asked:?}");
}

#[tokio::test]
async fn a_video_for_signed_in_users_or_gone_is_not_given_to_yt_dlp() {
  for (answer, kind, vid) in [
    (
      status("LOGIN_REQUIRED", "Sign in to confirm your age"),
      "signedIn",
      "sig0000test",
    ),
    (status("ERROR", "Video unavailable"), "gone", "gon0000test"),
  ] {
    let core = core_by_family(|v4, _| {
      write_visionos_answer(v4, vid, &answer);
      write_producer_answer(v4, vid, &answer);
    });
    let _ = ytdlp::take_runs();
    let out = failure_of(&core, track(vid)).await;
    assert_eq!(out["kind"], kind, "{out}");
    assert!(!yt_dlp_asked_for(vid), "{kind}");
    let asked = trace();
    assert!(
      asked
        .iter()
        .any(|line| line.contains("/youtubei/v1/search")),
      "another version is still searched: {asked:?}"
    );
  }
}

#[tokio::test]
async fn a_dead_network_is_its_own_kind() {
  let core = core_by_family(|_, _| {});
  let _ = ytdlp::take_runs();
  let out = failure_of(&core, track("off0000test")).await;
  assert_eq!(out["kind"], "network", "{out}");
  assert_eq!(out["error"], "Offline: no internet connection", "{out}");
  assert!(
    ytdlp::take_runs().is_empty(),
    "it would only retry until the deadline"
  );
}

#[tokio::test]
async fn the_proxy_reads_a_url_with_the_family_that_asked_for_it() {
  for (url, preferred) in [
    (url_v6("IOS_PRODUCER"), Family::V4),
    (url_v4("VISIONOS"), Family::V6),
  ] {
    let six = url.contains("db8");
    let core = core_by_family(|v4, v6| {
      write_fixture(
        if six { v6 } else { v4 },
        "GET",
        &url,
        200,
        "AUDIO",
        "audio/mp4",
      );
    });
    core.net.yt.prefer(preferred);
    let (status, _, body) =
      stream_of(audio_proxy(&core, Method::Get, query(&[("url", &url)])).await).await;
    assert_eq!((status, &body[..]), (200, &b"AUDIO"[..]), "{url}");
    assert!(accept_stream_url(&core, &url, "test").await, "{url}");
  }
}

#[tokio::test]
async fn a_url_without_an_address_follows_the_preferred_family() {
  let url = "https://rr1---sn-test.googlevideo.com/videoplayback?c=VISIONOS&itag=140";
  let core = core_by_family(|_, v6| write_audio(v6, url));
  core.net.yt.prefer(Family::V6);
  assert!(accept_stream_url(&core, url, "test").await);
}

#[tokio::test]
async fn yt_dlp_is_run_with_the_preferred_family_except_behind_a_proxy() {
  let mut core = core_by_family(|_, _| {});
  let run = || async {
    let _ = ytdlp::take_runs();
    let args = [
      "--".to_string(),
      "https://www.youtube.com/watch?v=x".to_string(),
    ];
    let _ = ytdlp::execute_yt_dlp(&core, &args, 2_000, true).await;
    let runs = ytdlp::take_runs();
    assert_eq!(runs.len(), 1);
    runs[0]
      .iter()
      .filter(|arg| arg.starts_with("--force-ip"))
      .cloned()
      .collect::<Vec<_>>()
  };
  assert_eq!(run().await, ["--force-ipv4"]);
  core.net.yt.prefer(Family::V6);
  assert_eq!(run().await, ["--force-ipv6"]);
  behind(&mut core, "socks5://127.0.0.1:9");
  let _ = ytdlp::take_runs();
  let args = [
    "--".to_string(),
    "https://www.youtube.com/watch?v=x".to_string(),
  ];
  let _ = ytdlp::execute_yt_dlp(&core, &args, 2_000, true).await;
  assert!(ytdlp::take_runs()[0].contains(&"--force-ipv4".to_string()));
}

#[tokio::test]
async fn yt_dlp_gets_the_typed_proxy_outside_its_arguments() {
  let mut core = core_by_family(|_, _| {});
  behind(&mut core, "user:secret@proxy.test:8080");
  let _ = ytdlp::take_runs();
  let args = ["--".to_string(), "ytsearch1:a b".to_string()];
  let _ = ytdlp::execute_yt_dlp(&core, &args, 2_000, true).await;
  let runs = ytdlp::take_runs();
  assert_eq!(runs.len(), 1);
  let leaked = |arg: &String| arg.contains("proxy") || arg.contains("secret");
  assert!(!runs[0].iter().any(leaked), "{runs:?}");
}

#[tokio::test]
async fn yt_dlp_gets_the_proxy_of_the_machine_outside_its_arguments() {
  let mut core = core_by_family(|_, _| {});
  Arc::get_mut(&mut core)
    .expect("Core not shared")
    .net
    .system_proxy = Some(Arc::new(SystemProxy::new(&Settings {
    https_proxy: "http://user:secret@proxy.test:8080".to_string(),
    ..Settings::default()
  })));
  core.net.yt.prefer(Family::V6);
  let _ = ytdlp::take_runs();
  let args = ["--".to_string(), "ytsearch1:a b".to_string()];
  let _ = ytdlp::execute_yt_dlp(&core, &args, 2_000, true).await;
  let runs = ytdlp::take_runs();
  assert_eq!(runs.len(), 1);
  assert!(runs[0].contains(&"--force-ipv4".to_string()), "{runs:?}");
  let leaked = |arg: &String| arg.contains("proxy") || arg.contains("secret");
  assert!(!runs[0].iter().any(leaked), "{runs:?}");
}

#[tokio::test]
async fn a_robot_refusal_and_a_blocked_family_are_a_refused_connection() {
  let vid = "mix0000test";
  let core = core_by_family(|v4, v6| {
    write_visionos_answer(v4, vid, &status("LOGIN_REQUIRED", BOT));
    write_home(v6);
    write_post(v6, INNERTUBE, &visionos_body(vid), 403, "no");
  });
  assert_eq!(resolve(&core, vid).await, Err(Refusal::Refused));
}

#[tokio::test]
async fn behind_a_proxy_a_refusal_is_a_refusal() {
  let vid = "prx0000test";
  let mut core = core_by_family(|v4, v6| {
    write_visionos_answer(v4, vid, &status("LOGIN_REQUIRED", BOT));
    write_visionos_answer(v6, vid, &status("LOGIN_REQUIRED", BOT));
    write_sc_result(v4, "Something Else", "Nobody");
  });
  // yt-dlp has the same address as Riff: YouTube would tell it the same.
  behind(&mut core, "socks5://127.0.0.1:9");
  let _ = ytdlp::take_runs();
  let out = failure_of(&core, track(vid)).await;
  assert_eq!(out["kind"], "refused", "{out}");
  assert!(ytdlp::take_runs().is_empty());
}

#[tokio::test]
async fn a_proxy_that_is_down_is_said_and_yt_dlp_is_not_run() {
  let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("port");
  let port = listener.local_addr().expect("address").port();
  drop(listener);
  for (address, error) in [
    (format!("127.0.0.1:{port}"), "The proxy does not answer"),
    (
      "not a proxy".to_string(),
      "The proxy address cannot be read",
    ),
  ] {
    let mut core = core_by_family(|_, _| {});
    let proxy = behind(&mut core, &address);
    proxy.answers(std::time::Duration::from_secs(2)).await;
    let soundcloud = query(&[
      ("url", "https://soundcloud.com/someone/a-song"),
      ("platform", "soundcloud"),
      ("timeout", "5"),
    ]);
    for params in [track("dwn0000test"), soundcloud] {
      let _ = ytdlp::take_runs();
      let out = failure_of(&core, params).await;
      assert_eq!(out["error"], error, "{out}");
      assert_eq!(out["kind"], "network", "{out}");
      assert!(ytdlp::take_runs().is_empty(), "{address}");
    }
    let shared = query(&[
      ("title", "Fake Title"),
      ("artist", "Fake Artist"),
      ("forShare", "1"),
      ("timeout", "5"),
    ]);
    let _ = stream_info(&core, shared).await;
    assert!(ytdlp::take_runs().is_empty(), "{address}");
  }
}
