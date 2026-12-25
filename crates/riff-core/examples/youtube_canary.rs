//! Daily check that YouTube Music still answers in the format the app reads (`.github/workflows/youtube.yml`):
//! the code of the app on fixed public subjects, one request at a time. Prints counts, never the content of a response.
//!
//! Always with a throwaway profile:
//! `RIFF_DATA_DIR=<empty folder> cargo run -p riff-core --example youtube_canary [-- --retry-after <seconds>]`

use reqwest::header;
use riff_core::core::{Core, CoreConfig};
use riff_core::dispatch;
use riff_core::net::Http;
use riff_core::reply::{Method, Params, Reply};
use riff_core::secrets::MemoryStore;
use riff_core::services::search::{YTM_SONGS_PARAMS, ytm_search_request};
use riff_core::services::ytm_items::{self, YtmItem};
use riff_core::services::{ytm_lyrics, ytm_radio};
use serde_json::{Value, json};
use std::io::Write;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

// Subjects of the recorded responses (`tests/fixtures/ytm_*.json`): Daft Punk, "Random Access Memories" and
// "Instant Crush".
const ARTIST_ID: &str = "UCRr1xG_2WIDs18a6cIiCxeA";
const ALBUM_ID: &str = "MPREb_K8qWMWVqXGi";
const SONG_ID: &str = "khnokW3Mw24";
const SONG_QUERY: &str = "Daft Punk Instant Crush";

const SEARCH_URL: &str = "https://music.youtube.com/youtubei/v1/search?prettyPrint=false";
const BROWSE_URL: &str = "https://music.youtube.com/youtubei/v1/browse?prettyPrint=false";
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0 Safari/537.36";
const TIMEOUT_MS: u64 = 10_000;
const MAX_BYTES: u64 = 2 * 1024 * 1024;
const RETRY_AFTER_SECS: u64 = 600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Check {
  /// The probe: without its answer, nothing is concluded.
  Search,
  Artist,
  Album,
  Charts,
  Radio,
  Lyrics,
}

/// What a check read: counts, or why it is not enough.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Outcome {
  Filled(String),
  Failed(String),
  /// The probe only: YouTube Music refuses this machine, or no network.
  NoAnswer,
}

#[derive(Debug, PartialEq, Eq)]
enum Verdict {
  Refused,
  Changed(Vec<Check>),
  Fine,
}

/// By `Check as usize`; `None`: never run.
type Results = [Option<Outcome>; Check::ALL.len()];

impl Check {
  const ALL: [Self; 6] = [
    Self::Search,
    Self::Artist,
    Self::Album,
    Self::Charts,
    Self::Radio,
    Self::Lyrics,
  ];

  fn name(self) -> &'static str {
    match self {
      Self::Search => "search",
      Self::Artist => "artist",
      Self::Album => "album",
      Self::Charts => "charts",
      Self::Radio => "radio",
      Self::Lyrics => "lyrics",
    }
  }

  /// The same calls as the app.
  async fn run(self, core: &Arc<Core>) -> Outcome {
    let read = match self {
      Self::Search => return search(core).await,
      Self::Artist => ask(core, Method::Get, "/api/ytm/artist", by_id(ARTIST_ID))
        .await
        .map(|body| {
          let artist = &body["artist"];
          counted(&[
            ("names", usize::from(has_text(&artist["name"])), 1),
            ("tracks", named(&artist["tracks"], "title"), 1),
            ("albums", named(&artist["albums"], "title"), 1),
          ])
        }),
      Self::Album => ask(core, Method::Get, "/api/ytm/album", by_id(ALBUM_ID))
        .await
        .map(|body| {
          counted(&[
            ("titles", usize::from(has_text(&body["album"]["title"])), 1),
            ("tracks", named(&body["tracks"], "title"), 5),
          ])
        }),
      Self::Charts => ask(core, Method::Get, "/api/ytm/charts", Params::default())
        .await
        .map(|body| {
          counted(&[
            ("playlists", named(&body["playlists"], "title"), 1),
            ("artists", named(&body["artists"], "name"), 1),
            ("tracks", named(&body["tracks"], "title"), 1),
          ])
        }),
      Self::Radio => {
        let params = Params {
          body: json!({ "videoId": SONG_ID }).to_string().into(),
          ..Params::default()
        };
        ask(core, Method::Post, "/api/radio", params)
          .await
          .map(|body| counted(&[("tracks", named(&body["tracks"], "title"), 10)]))
      }
      // `/api/lyrics` also asks LRCLIB, which would hide a failure.
      Self::Lyrics => lyrics(&core.net.http_client).await,
    };
    read.unwrap_or_else(Outcome::Failed)
  }
}

/// Read when every count reaches its minimum: `(what, found, minimum)`.
fn counted(counts: &[(&str, usize, usize)]) -> Outcome {
  let detail = counts
    .iter()
    .map(|&(what, found, minimum)| {
      if found < minimum {
        format!("{what}: {found} (at least {minimum})")
      } else {
        format!("{what}: {found}")
      }
    })
    .collect::<Vec<_>>()
    .join(", ");
  if counts.iter().all(|&(_, found, minimum)| found >= minimum) {
    Outcome::Filled(detail)
  } else {
    Outcome::Failed(detail)
  }
}

fn has_text(value: &Value) -> bool {
  value.as_str().is_some_and(|text| !text.is_empty())
}

/// Rows of a list that have their id and their `name` field.
fn named(list: &Value, name: &str) -> usize {
  list.as_array().map_or(0, |rows| {
    rows
      .iter()
      .filter(|row| has_text(&row["id"]) && has_text(&row[name]))
      .count()
  })
}

fn by_id(id: &str) -> Params {
  let mut params = Params::default();
  params.query.insert("id".to_string(), id.to_string());
  params
}

async fn ask(
  core: &Arc<Core>,
  method: Method,
  path: &str,
  params: Params,
) -> Result<Value, String> {
  match dispatch::call(core, method, path, params).await {
    Some(Ok(Reply::Json { status: 200, body })) => Ok(body),
    Some(Ok(Reply::Json { status, body })) => Err(format!(
      "HTTP {status}: {}",
      body["error"].as_str().unwrap_or_default()
    )),
    _ => Err("no reply".to_string()),
  }
}

/// Not `/api/ytm/search`, which also prefetches a stream.
async fn search(core: &Core) -> Outcome {
  let Some(doc) = ytm_search_request(core, SONG_QUERY, Some(YTM_SONGS_PARAMS), TIMEOUT_MS, 0).await
  else {
    return unanswered(&core.net.http_client).await;
  };
  let songs = ytm_items::parse_search(&doc)
    .items
    .iter()
    .filter(|item| {
      matches!(item, YtmItem::Song(song)
        if !song.id.is_empty() && !song.title.is_empty() && !song.artist.is_empty())
    })
    .count();
  counted(&[("songs", songs, 5)])
}

/// Same body as [`ytm_search_request`].
fn search_body() -> Value {
  let context = &ytm_lyrics::next_body(SONG_ID)["context"];
  json!({ "context": context, "query": SONG_QUERY, "params": YTM_SONGS_PARAMS })
}

/// Why the probe has no answer, which the app does not tell: a request turned down for what it says (client version
/// too old) breaks the app everywhere, a machine turned down does not.
async fn unanswered(http: &Http) -> Outcome {
  match post(http, SEARCH_URL, &search_body()).await {
    Err(Unread::Status(status @ 400..=499)) if !matches!(status, 403 | 429) => {
      Outcome::Failed(format!("HTTP {status}"))
    }
    Err(Unread::NotJson) => Outcome::Failed("unreadable answer".to_string()),
    // An answer this time: a passing failure, for the second attempt to settle.
    Ok(_) | Err(Unread::NoAnswer | Unread::Status(_)) => Outcome::NoAnswer,
  }
}

/// The two requests of the app for the lyrics of YouTube Music.
async fn lyrics(http: &Http) -> Result<Outcome, String> {
  let next = ytm_radio::ytm_next_request(http, &ytm_lyrics::next_body(SONG_ID), TIMEOUT_MS, 0)
    .await
    .ok_or("next: no answer")?;
  let tab = ytm_lyrics::lyrics_tab(&next).ok_or("no lyrics tab")?;
  let page = post(http, BROWSE_URL, &ytm_lyrics::browse_body(tab))
    .await
    .map_err(|why| format!("browse: {why}"))?;
  let lyrics = ytm_lyrics::parse_lyrics(&page).ok_or("no lyrics in the page")?;
  if !lyrics.synced {
    return Err("lyrics without timing".to_string());
  }
  Ok(counted(&[("synced lines", lyrics.text.lines().count(), 5)]))
}

#[derive(Debug, thiserror::Error)]
enum Unread {
  #[error("no answer")]
  NoAnswer,
  #[error("HTTP {0}")]
  Status(u16),
  #[error("unreadable answer")]
  NotJson,
}

async fn post(http: &Http, url: &str, body: &Value) -> Result<Value, Unread> {
  let response = http
    .post(url)
    .header(header::ORIGIN, "https://music.youtube.com")
    .header(header::REFERER, "https://music.youtube.com/")
    .header(header::USER_AGENT, USER_AGENT)
    .timeout(Duration::from_millis(TIMEOUT_MS))
    .max_bytes(MAX_BYTES)
    .json(body)
    .send()
    .await
    .map_err(|_| Unread::NoAnswer)?;
  let status = response.status();
  if !status.is_success() {
    return Err(Unread::Status(status.as_u16()));
  }
  response.json().await.map_err(|_| Unread::NotJson)
}

fn status(outcome: Option<&Outcome>) -> (&'static str, &str) {
  match outcome {
    Some(Outcome::Filled(detail)) => ("ok", detail),
    Some(Outcome::Failed(detail)) => ("FAILED", detail),
    Some(Outcome::NoAnswer) => ("no answer", ""),
    None => ("not run", ""),
  }
}

fn verdict(results: &Results) -> Verdict {
  if results[Check::Search as usize] == Some(Outcome::NoAnswer) {
    return Verdict::Refused;
  }
  let changed: Vec<Check> = Check::ALL
    .into_iter()
    .filter(|&check| matches!(results[check as usize], Some(Outcome::Failed(_))))
    .collect();
  if changed.is_empty() {
    Verdict::Fine
  } else {
    Verdict::Changed(changed)
  }
}

/// The probe, and every check not read yet.
fn to_retry(results: &Results) -> Vec<Check> {
  Check::ALL
    .into_iter()
    .filter(|&check| {
      check == Check::Search || !matches!(results[check as usize], Some(Outcome::Filled(_)))
    })
    .collect()
}

/// Exit code and GitHub annotations. A refused machine is not a failure of the app: a red run each day would end up
/// ignored.
fn conclusion(results: &Results) -> (u8, Vec<String>) {
  match verdict(results) {
    Verdict::Fine => (0, Vec::new()),
    Verdict::Refused => (
      0,
      vec![
        "::warning::Machine refused by YouTube Music, or offline: nothing was verified".to_string(),
      ],
    ),
    Verdict::Changed(checks) => (
      1,
      checks
        .into_iter()
        .map(|check| {
          let (_, detail) = status(results[check as usize].as_ref());
          format!("::error::{}: {detail}", check.name())
        })
        .collect(),
    ),
  }
}

fn summary(results: &Results) -> String {
  let mut table =
    "### YouTube Music format\n\n| Check | Result | Read |\n|---|---|---|\n".to_string();
  for check in Check::ALL {
    let (result, detail) = status(results[check as usize].as_ref());
    table += &format!("| {} | {result} | {detail} |\n", check.name());
  }
  table
}

fn retry_after(mut args: impl Iterator<Item = String>) -> Option<Duration> {
  let seconds = match (args.next().as_deref(), args.next(), args.next()) {
    (None, ..) => RETRY_AFTER_SECS,
    (Some("--retry-after"), Some(value), None) => value.parse().ok()?,
    _ => return None,
  };
  Some(Duration::from_secs(seconds))
}

fn new_core() -> Arc<Core> {
  Core::new(CoreConfig {
    local_base_url: "http://127.0.0.1:1234".to_string(),
    secret_store: Some(Arc::new(MemoryStore::default())),
  })
}

/// Runs the checks in order; without an answer to the probe, the others are not run.
async fn attempt(core: &Arc<Core>, checks: &[Check], results: &mut Results) {
  for &check in checks {
    let outcome = check.run(core).await;
    let (result, detail) = status(Some(&outcome));
    println!("{}: {result} {detail}", check.name());
    let stop = outcome == Outcome::NoAnswer;
    results[check as usize] = Some(outcome);
    if stop {
      break;
    }
  }
}

/// Every check, then once more after `wait` for the probe and what was not read. Each attempt has its own `Core`, so
/// that no page kept by the first one is read again.
async fn canary(wait: Duration, mut core: impl FnMut() -> Arc<Core>) -> Results {
  let mut results = Results::default();
  attempt(&core(), &Check::ALL, &mut results).await;
  if verdict(&results) != Verdict::Fine {
    println!("Trying again in {} s", wait.as_secs());
    tokio::time::sleep(wait).await;
    let again = to_retry(&results);
    attempt(&core(), &again, &mut results).await;
  }
  results
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
  let Some(wait) = retry_after(std::env::args().skip(1)) else {
    eprintln!("Usage: youtube_canary [--retry-after <seconds>]");
    return ExitCode::from(2);
  };
  let results = canary(wait, new_core).await;
  let (code, annotations) = conclusion(&results);
  for line in annotations {
    println!("{line}");
  }
  if let Some(path) = std::env::var_os("GITHUB_STEP_SUMMARY")
    && let Err(error) = std::fs::OpenOptions::new()
      .append(true)
      .create(true)
      .open(path)
      .and_then(|mut file| file.write_all(summary(&results).as_bytes()))
  {
    eprintln!("Summary not written: {error}");
  }
  ExitCode::from(code)
}

#[cfg(test)]
#[path = "../tests/support/temp.rs"]
mod temp;

#[cfg(test)]
mod tests {
  use super::*;
  use crate::temp::SharedDir;
  use riff_core::net::replay::{self, Replay};
  use riff_core::net::{Family, YtSearch};
  use riff_core::services::search::YTM_CLIENT_VERSION;
  use std::path::PathBuf;
  use std::sync::Once;

  const NEXT_URL: &str = "https://music.youtube.com/youtubei/v1/next?prettyPrint=false";
  const SEARCH: &str = include_str!("../tests/fixtures/ytm_search_songs1.json");
  const ARTIST: &str = include_str!("../tests/fixtures/ytm_browse_artist.json");
  const ALBUM: &str = include_str!("../tests/fixtures/ytm_browse_album.json");
  const CHARTS: &str = include_str!("../tests/fixtures/ytm_browse_charts_fr.json");
  const PLAYLIST: &str = include_str!("../tests/fixtures/ytm_browse_playlist.json");
  const RADIO: &str = include_str!("../tests/fixtures/ytm_next_radio_song.json");
  const NEXT: &str = include_str!("../tests/fixtures/ytm_next_lyrics.json");
  const TIMED: &str = include_str!("../tests/fixtures/ytm_browse_lyrics_timed.json");
  const UNTIMED: &str = include_str!("../tests/fixtures/ytm_browse_lyrics_untimed.json");
  const NONE: &str = include_str!("../tests/fixtures/ytm_browse_lyrics_none.json");

  /// Trending playlist of the recorded charts, and lyrics page of the recorded song.
  const TRENDING: &str = "VLOLAK5uy_mnRyLDuByhBA_r8-L9ugjllTxfVytwAp0";
  const LYRICS_PAGE: &str = "MPLYt_K8qWMWVqXGi-5";

  /// URL, request body and response of each request of a pass, in order.
  type Exchanges = [(&'static str, Value, &'static str); 8];

  fn recorded() -> Exchanges {
    let context = json!({ "client": {
      "clientName": "WEB_REMIX", "clientVersion": YTM_CLIENT_VERSION, "hl": "en", "gl": "US"
    } });
    let browse = |id: &str| json!({ "context": context, "browseId": id });
    [
      (SEARCH_URL, search_body(), SEARCH),
      (BROWSE_URL, browse(ARTIST_ID), ARTIST),
      (BROWSE_URL, browse(ALBUM_ID), ALBUM),
      (
        BROWSE_URL,
        json!({ "context": context, "browseId": "FEmusic_charts", "formData": { "selectedValues": ["ZZ"] } }),
        CHARTS,
      ),
      (BROWSE_URL, browse(TRENDING), PLAYLIST),
      (NEXT_URL, ytm_radio::next_initial_body(SONG_ID), RADIO),
      (NEXT_URL, ytm_lyrics::next_body(SONG_ID), NEXT),
      (BROWSE_URL, ytm_lyrics::browse_body(LYRICS_PAGE), TIMED),
    ]
  }

  fn root() -> PathBuf {
    static DIR: SharedDir = SharedDir::new("canary");
    static ENV: Once = Once::new();
    let dir = DIR.path();
    ENV.call_once(|| {
      // SAFETY: `call_once` blocks the other tests until the variables are set; every test calls `root`
      // before anything that reads the environment.
      unsafe {
        std::env::set_var("RIFF_DATA_DIR", dir.join("data"));
        std::env::set_var("LOCALAPPDATA", dir.join("local"));
        std::env::set_var("XDG_CONFIG_HOME", dir.join("xdg"));
        #[cfg(unix)]
        std::env::set_var("HOME", dir.join("home"));
        // A client built without an explicit replay fails instead of going onto the network.
        std::env::set_var("RIFF_HTTP_FIXTURES", dir.join("none"));
        std::env::remove_var("RIFF_HTTP_RECORD");
      }
    });
    DIR.lease(|_| ())
  }

  /// A `Core` whose YouTube Music clients answer these exchanges only, from the folder `name`.
  fn core_of(name: &str, exchanges: &[(&str, Value, &str)]) -> Arc<Core> {
    core_answering(name, 200, exchanges)
  }

  fn core_answering(name: &str, status: u16, exchanges: &[(&str, Value, &str)]) -> Arc<Core> {
    let dir = root().join(name);
    for (url, body, response) in exchanges {
      let url = url::Url::parse(url).expect("URL");
      let body = serde_json::to_vec(body).expect("JSON");
      let path = replay::fixture_path(&dir, "POST", &url, &body);
      std::fs::create_dir_all(path.parent().expect("parent")).expect("folder");
      let fixture =
        json!({ "method": "POST", "url": url.as_str(), "status": status, "body": response });
      std::fs::write(path, fixture.to_string()).expect("fixture");
    }
    let mut core = new_core();
    let replay = || Replay::new(&dir).recording(false);
    let net = &mut Arc::get_mut(&mut core).expect("Core not shared").net;
    net.http_client = net.http_client.with_replay(replay());
    net.yt_search = YtSearch::with_clients(
      Http::service_on(Family::V4).with_replay(replay()),
      Http::service_on(Family::V6).with_replay(replay()),
    );
    core
  }

  fn emptied() -> Exchanges {
    recorded().map(|(url, body, _)| (url, body, "{}"))
  }

  fn filled() -> Results {
    Check::ALL.map(|_| Some(Outcome::Filled("songs: 20".to_string())))
  }

  fn failed(results: &mut Results, check: Check) {
    results[check as usize] = Some(Outcome::Failed("tracks: 0".to_string()));
  }

  fn refused() -> Results {
    let mut results: Results = Default::default();
    results[0] = Some(Outcome::NoAnswer);
    results
  }

  #[test]
  fn the_verdict_follows_the_probe_then_the_failures() {
    assert_eq!(verdict(&filled()), Verdict::Fine);
    let mut results = filled();
    failed(&mut results, Check::Artist);
    failed(&mut results, Check::Lyrics);
    assert_eq!(
      verdict(&results),
      Verdict::Changed(vec![Check::Artist, Check::Lyrics])
    );
    failed(&mut results, Check::Search);
    assert_eq!(
      verdict(&results),
      Verdict::Changed(vec![Check::Search, Check::Artist, Check::Lyrics])
    );
    assert_eq!(verdict(&refused()), Verdict::Refused);
    // A probe without an answer on the second attempt: the failures of the first are not confirmed.
    results[0] = Some(Outcome::NoAnswer);
    assert_eq!(verdict(&results), Verdict::Refused);
  }

  #[test]
  fn a_second_attempt_asks_the_probe_and_what_was_not_read() {
    let mut results = filled();
    failed(&mut results, Check::Radio);
    assert_eq!(to_retry(&results), [Check::Search, Check::Radio]);
    assert_eq!(to_retry(&refused()), Check::ALL);
  }

  #[test]
  fn only_a_change_fails_the_run() {
    assert_eq!(conclusion(&filled()), (0, Vec::new()));
    let (code, lines) = conclusion(&refused());
    assert_eq!(code, 0);
    assert_eq!(lines.len(), 1);
    assert!(lines[0].starts_with("::warning::"), "{lines:?}");
    let mut results = filled();
    failed(&mut results, Check::Album);
    failed(&mut results, Check::Radio);
    let (code, lines) = conclusion(&results);
    assert_eq!(code, 1);
    assert_eq!(
      lines,
      ["::error::album: tracks: 0", "::error::radio: tracks: 0"]
    );
  }

  #[test]
  fn the_summary_has_a_row_per_check() {
    let table = summary(&refused());
    for check in Check::ALL {
      assert!(table.contains(&format!("| {} |", check.name())), "{table}");
    }
    assert!(table.contains("| search | no answer |"), "{table}");
    assert!(table.contains("| lyrics | not run |"), "{table}");
  }

  #[test]
  fn the_wait_is_ten_minutes_unless_asked() {
    let parse = |args: &[&str]| retry_after(args.iter().map(ToString::to_string));
    assert_eq!(parse(&[]), Some(Duration::from_secs(600)));
    assert_eq!(parse(&["--retry-after", "0"]), Some(Duration::ZERO));
    assert_eq!(parse(&["--retry-after"]), None);
    assert_eq!(parse(&["--retry-after", "soon"]), None);
    assert_eq!(parse(&["--retry-after", "1", "more"]), None);
    assert_eq!(parse(&["--help"]), None);
  }

  #[tokio::test]
  async fn the_recorded_responses_are_read_in_one_pass() {
    let core = core_of("recorded", &recorded());
    let _ = (replay::take_requests(), replay::take_misses());
    let results = canary(Duration::ZERO, || core.clone()).await;
    assert_eq!(replay::take_misses(), Vec::<String>::new());
    assert_eq!(replay::take_requests().len(), 8);
    assert_eq!(verdict(&results), Verdict::Fine, "{results:?}");
    assert_eq!(
      results[Check::Lyrics as usize],
      Some(Outcome::Filled("synced lines: 12".to_string()))
    );
  }

  #[tokio::test]
  async fn an_emptied_response_is_not_read() {
    let core = core_of("emptied", &emptied());
    for check in Check::ALL {
      let outcome = check.run(&core).await;
      assert!(
        matches!(outcome, Outcome::Failed(_)),
        "{check:?}: {outcome:?}"
      );
    }
    assert_eq!(replay::take_misses(), Vec::<String>::new());
  }

  #[tokio::test]
  async fn lyrics_without_timing_or_text_are_not_read() {
    let pages = [
      ("untimed", UNTIMED, "lyrics without timing"),
      ("none", NONE, "no lyrics in the page"),
      ("empty-page", "{}", "no lyrics in the page"),
    ];
    for (name, page, why) in pages {
      let mut exchanges = recorded();
      exchanges[7].2 = page;
      let outcome = Check::Lyrics.run(&core_of(name, &exchanges)).await;
      assert_eq!(outcome, Outcome::Failed(why.to_string()), "{name}");
    }
    assert_eq!(replay::take_misses(), Vec::<String>::new());
  }

  #[tokio::test]
  async fn charts_without_their_tracks_are_not_read() {
    let mut exchanges = recorded();
    exchanges[4].2 = "{}";
    let outcome = Check::Charts.run(&core_of("no-titles", &exchanges)).await;
    let Outcome::Failed(why) = outcome else {
      panic!("{outcome:?}");
    };
    assert!(why.contains("tracks: 0"), "{why}");
    assert_eq!(replay::take_misses(), Vec::<String>::new());
  }

  #[tokio::test]
  async fn a_second_attempt_asks_again_with_a_new_core() {
    let mut without_radio = recorded();
    without_radio[5].2 = "{}";
    let mut cores = [
      core_of("first", &without_radio),
      core_of("second", &recorded()),
    ]
    .into_iter();
    let _ = replay::take_requests();
    let results = canary(Duration::ZERO, || cores.next().expect("two attempts only")).await;
    assert_eq!(verdict(&results), Verdict::Fine, "{results:?}");
    let requests = replay::take_requests();
    let second: Vec<&String> = requests
      .iter()
      .filter(|request| request.starts_with("second "))
      .collect();
    assert_eq!(requests.len(), 10, "{requests:?}");
    assert_eq!(second.len(), 2, "{requests:?}");
  }

  #[tokio::test]
  async fn a_probe_without_an_answer_runs_nothing_else() {
    let core = core_of("offline", &[]);
    let _ = replay::take_requests();
    let results = canary(Duration::ZERO, || core.clone()).await;
    assert_eq!(results, refused());
    let requests = replay::take_requests();
    // Per attempt, the probe then why it has no answer.
    assert_eq!(requests.len(), 4, "{requests:?}");
    assert!(
      requests.iter().all(|request| request.contains("/search?")),
      "{requests:?}"
    );
  }

  #[tokio::test]
  async fn a_request_turned_down_is_a_change_and_a_machine_turned_down_is_not() {
    for (status, body, expected) in [
      (400, "{}", Outcome::Failed("HTTP 400".to_string())),
      (404, "{}", Outcome::Failed("HTTP 404".to_string())),
      (
        200,
        "<html>",
        Outcome::Failed("unreadable answer".to_string()),
      ),
      (403, "{}", Outcome::NoAnswer),
      (429, "{}", Outcome::NoAnswer),
      (503, "{}", Outcome::NoAnswer),
    ] {
      let name = format!("status-{status}");
      let core = core_answering(&name, status, &[(SEARCH_URL, search_body(), body)]);
      assert_eq!(Check::Search.run(&core).await, expected, "{status}");
    }
  }
}
