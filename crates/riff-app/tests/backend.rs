//! Pipe to the core on an isolated data folder.

use bytes::Bytes;
use iced::futures::StreamExt;
use riff_app::app::Message;
use riff_app::backend::{Backend, BackendError, MAX_REPLY_BYTES};
use riff_app::core_sub;
use riff_app::stream::{ResolveOptions, resolve_source};
use riff_app::user_data::Track;
use riff_audio::Source;
use riff_core::core::CoreConfig;
use riff_core::events::CoreEvent;
use riff_core::reply::Reply;
use riff_core::secrets::MemoryStore;
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Once};
use std::time::Duration;

#[path = "support/temp.rs"]
mod temp;

use temp::SharedDir;

fn backend() -> Backend {
  static DIR: SharedDir = SharedDir::new("app-tests");
  static ENV: Once = Once::new();
  let dir = DIR.path();
  ENV.call_once(|| {
    // SAFETY: `call_once` blocks the other tests until the variables are set, and this binary
    // has no other thread that reads the environment before the first call.
    unsafe {
      std::env::set_var("RIFF_DATA_DIR", dir.join("data"));
      std::env::set_var("LOCALAPPDATA", dir.join("local"));
      std::env::set_var("XDG_CONFIG_HOME", dir.join("xdg"));
      // macOS resolves the config folder from the home folder: never the real one.
      #[cfg(unix)]
      std::env::set_var("HOME", dir.join("home"));
      std::env::set_var(
        "RIFF_KEYRING_SERVICE",
        format!("riff-rs-app-{}", std::process::id()),
      );
    }
  });
  DIR.lease(|dir| std::fs::create_dir_all(dir.join("data")).expect("test directory"));
  let config = CoreConfig {
    secret_store: Some(Arc::new(MemoryStore::default())),
    ..CoreConfig::default()
  };
  Backend::with_config(config).expect("moteur").0
}

#[tokio::test]
async fn local_urls_of_the_core_use_the_riff_scheme() {
  assert_eq!(backend().core.local_url("/api/x"), "riff://local/api/x");
}

#[tokio::test]
async fn resolve_url_replies_with_the_operation() {
  let reply = backend()
    .resolve_url("riff://local/api/local-thumbnail?id=absent")
    .await
    .expect("response");
  assert!(
    matches!(reply, Reply::Text { status: 404, .. }),
    "{reply:?}"
  );
}

#[tokio::test]
async fn resolve_url_decodes_the_query() {
  let backend = backend();
  let thumbnails = riff_core::paths::thumbnails_dir();
  std::fs::create_dir_all(&thumbnails).expect("thumbnails folder");
  std::fs::write(thumbnails.join("a_b.jpg"), b"jpeg bytes").expect("thumbnail");
  let reply = backend
    .resolve_url("riff://local/api/local-thumbnail?id=a%20b")
    .await
    .expect("response");
  assert_eq!(reply.status(), 200);
  assert_eq!(
    Backend::reply_bytes(reply).await.unwrap(),
    Bytes::from_static(b"jpeg bytes")
  );
}

#[tokio::test]
async fn resolve_url_refuses_routes_outside_the_resolvable_list() {
  let backend = backend();
  for url in [
    "riff://local/api/spotify-logout",
    "riff://local/api/tools-install",
    "riff://local/api/download?url=x",
    "riff://local/api/library-remove",
    "riff://local/api/inconnu",
  ] {
    assert!(
      matches!(backend.resolve_url(url).await, Err(BackendError::BadUrl(_))),
      "{url}"
    );
  }
}

#[tokio::test]
async fn fetch_bytes_never_reaches_a_write_route() {
  let backend = Arc::new(backend());
  let status = || backend.call("/api/spotify-status", HashMap::new(), None);
  let before = format!("{:?}", status().await.expect("status"));
  assert!(
    riff_app::images::fetch_bytes(&backend, "riff://local/api/spotify-logout")
      .await
      .is_err()
  );
  assert_eq!(format!("{:?}", status().await.expect("status")), before);
}

#[tokio::test]
async fn resolve_url_refuses_another_scheme_or_host() {
  let backend = backend();
  for url in [
    "http://127.0.0.1:38472/api/local-thumbnail",
    "https://local/api/local-thumbnail",
    "riff://other/api/local-thumbnail",
    "not a url",
  ] {
    assert!(
      matches!(backend.resolve_url(url).await, Err(BackendError::BadUrl(_))),
      "{url}"
    );
  }
}

#[tokio::test]
async fn call_posts_when_a_body_is_given() {
  let backend = backend();
  let body = Some(Bytes::from_static(b"{\"a\":1}"));
  let reply = backend
    .call("/api/state", HashMap::new(), body)
    .await
    .expect("response");
  assert!(
    matches!(reply, Reply::Json { status: 200, .. }),
    "{reply:?}"
  );
  assert_eq!(backend.core.current_app_state(), json!({ "a": 1 }));
  let reply = backend
    .call("/api/state", HashMap::new(), None)
    .await
    .expect("response");
  assert!(
    matches!(reply, Reply::Text { status: 404, .. }),
    "{reply:?}"
  );
}

#[tokio::test]
async fn reply_bytes_reads_every_kind_of_body() {
  let image = Reply::Bytes {
    status: 200,
    content_type: "image/png".into(),
    body: Bytes::from_static(b"abc"),
  };
  assert_eq!(
    Backend::reply_bytes(image).await.unwrap(),
    Bytes::from_static(b"abc")
  );

  let stream = Reply::buffered(200, Vec::new(), Bytes::from_static(b"flux"));
  assert_eq!(
    Backend::reply_bytes(stream).await.unwrap(),
    Bytes::from_static(b"flux")
  );

  let dir = temp::TempDir::new("app-bytes");
  let path = dir.join("bytes");
  std::fs::write(&path, b"0123456789").unwrap();
  let whole = Reply::File {
    path: path.clone(),
    mime: "image/png".into(),
    range: None,
  };
  assert_eq!(
    Backend::reply_bytes(whole).await.unwrap(),
    Bytes::from_static(b"0123456789")
  );
  let part = Reply::File {
    path: path.clone(),
    mime: "image/png".into(),
    range: Some((2, 4)),
  };
  assert_eq!(
    Backend::reply_bytes(part).await.unwrap(),
    Bytes::from_static(b"234")
  );
}

#[tokio::test]
async fn reply_bytes_stops_a_stream_over_the_cap() {
  let mebibyte = Bytes::from(vec![0_u8; 1024 * 1024]);
  let chunks = (0..65).map(move |_| Ok(mebibyte.clone()));
  let reply = Reply::Stream {
    status: 200,
    headers: Vec::new(),
    body: iced::futures::stream::iter(chunks).boxed(),
  };
  assert!(matches!(
    Backend::reply_bytes(reply).await,
    Err(BackendError::TooLarge)
  ));
}

#[tokio::test]
async fn reply_bytes_refuses_a_file_over_the_cap() {
  let dir = temp::TempDir::new("app-cap");
  let path = dir.join("sparse");
  let file = std::fs::File::create(&path).unwrap();
  file.set_len(MAX_REPLY_BYTES + 1).unwrap();
  drop(file);
  let whole = Reply::File {
    path: path.clone(),
    mime: "image/png".into(),
    range: None,
  };
  assert!(matches!(
    Backend::reply_bytes(whole).await,
    Err(BackendError::TooLarge)
  ));
  let part = Reply::File {
    path,
    mime: "image/png".into(),
    range: Some((0, MAX_REPLY_BYTES)),
  };
  assert!(matches!(
    Backend::reply_bytes(part).await,
    Err(BackendError::TooLarge)
  ));
}

#[tokio::test]
async fn reply_bytes_refuses_errors_and_json() {
  let not_found = Reply::Text {
    status: 404,
    text: "Not found".into(),
  };
  assert!(matches!(
    Backend::reply_bytes(not_found).await,
    Err(BackendError::Status(404))
  ));
  let json = Reply::Json {
    status: 200,
    body: json!({}),
  };
  assert!(matches!(
    Backend::reply_bytes(json).await,
    Err(BackendError::NotBytes)
  ));
}

#[tokio::test]
async fn a_published_app_state_arrives_as_a_message() {
  let backend = backend();
  let mut messages = Box::pin(core_sub::stream(&backend.core));
  let body = Some(Bytes::from_static(b"{\"a\":2}"));
  backend
    .call("/api/state", HashMap::new(), body)
    .await
    .expect("response");
  let received = tokio::time::timeout(Duration::from_secs(2), messages.next())
    .await
    .expect("message received in time");
  let Some(Message::Core(CoreEvent::AppState(state))) = received else {
    panic!("expected: AppState, received {received:?}");
  };
  assert_eq!(state, json!({ "a": 2 }));
}

#[tokio::test]
async fn the_stream_survives_a_slow_consumer() {
  let backend = backend();
  let mut messages = Box::pin(core_sub::stream(&backend.core));
  for index in 0..200 {
    let body = Some(Bytes::from(format!("{{\"n\":{index}}}")));
    backend
      .call("/api/state", HashMap::new(), body)
      .await
      .expect("response");
  }
  let received = tokio::time::timeout(Duration::from_secs(2), messages.next())
    .await
    .expect("message received in time");
  assert!(
    matches!(received, Some(Message::Core(CoreEvent::AppState(_)))),
    "{received:?}"
  );
}

#[tokio::test]
async fn offline_a_cached_track_is_played_before_its_chosen_version_is_asked() {
  let backend = Arc::new(backend());
  let tracks = riff_core::paths::tracks_dir();
  std::fs::create_dir_all(&tracks).expect("tracks directory");
  // The core ignores a cached file under 60 kB.
  std::fs::write(tracks.join("offlineSong.m4a"), vec![0; 70_000]).expect("cached file");
  let mut track = Track {
    id: Some("offlineSong".to_string()),
    title: Some("Song".to_string()),
    platform: Some("ytmusic".to_string()),
    is_cached: true,
    ..Track::default()
  };
  track.set_chosen_video(Some("ccccccccccc"));
  let options = ResolveOptions {
    platform: "ytmusic".to_string(),
    quality: "medium".to_string(),
    force_yt_dlp: false,
    fresh: false,
    offline: true,
    saved: None,
    short: false,
  };
  let playable = resolve_source(backend, track, options)
    .await
    .expect("source");
  assert!(matches!(playable.source, Source::File(path) if path.ends_with("offlineSong.m4a")));
}

/// A track kept offline is played from its file, its cover read beside it: nothing is asked.
#[tokio::test(flavor = "multi_thread")]
async fn a_saved_track_and_its_cover_need_no_network() {
  let backend = Arc::new(backend());
  let tracks = riff_core::paths::tracks_dir();
  let covers = riff_app::offline::covers_dir(&tracks);
  std::fs::create_dir_all(&covers).expect("covers directory");
  let file = tracks.join("o_saved.m4a");
  std::fs::write(&file, vec![0; 70_000]).expect("saved file");
  // Without a saved file, this one would be searched on YouTube Music.
  let track = Track {
    id: Some("123".to_string()),
    title: Some("Song".to_string()),
    platform: Some("deezer".to_string()),
    ..Track::default()
  };
  let options = ResolveOptions {
    platform: "ytmusic".to_string(),
    quality: "medium".to_string(),
    force_yt_dlp: false,
    fresh: false,
    offline: false,
    saved: Some(file.clone()),
    short: false,
  };
  let playable = resolve_source(Arc::clone(&backend), track, options)
    .await
    .expect("source");
  assert!(matches!(playable.source, Source::File(path) if path == file));

  let url = "https://i.ytimg.com/vi/offlineCover/hqdefault.jpg";
  let kept = covers.join(riff_app::offline::cover_name(url));
  std::fs::write(&kept, b"cover bytes").expect("saved cover");
  let bytes = riff_app::images::fetch_bytes(&backend, url)
    .await
    .expect("cover");
  assert_eq!(bytes, b"cover bytes");
}

fn rust_sources(dir: &Path, out: &mut Vec<PathBuf>) {
  for entry in std::fs::read_dir(dir).expect("sources") {
    let path = entry.expect("entry").path();
    if path.is_dir() {
      rust_sources(&path, out);
    } else if path.extension().is_some_and(|e| e == "rs") {
      out.push(path);
    }
  }
}

/// A route the app names and the core does not serve would only show as a failure at run time.
#[test]
fn every_route_the_app_names_is_dispatched() {
  let app = Path::new(env!("CARGO_MANIFEST_DIR"));
  let dispatch = std::fs::read_to_string(app.join("../riff-core/src/dispatch.rs")).expect("table");
  let arms = dispatch.split_once("match path {").expect("match").1;
  let served: HashSet<&str> = arms
    .lines()
    .filter_map(|line| line.split_once("=>"))
    .flat_map(|(patterns, _)| patterns.split('"').skip(1).step_by(2))
    .collect();

  let mut sources = Vec::new();
  rust_sources(&app.join("src"), &mut sources);
  let mut named = 0;
  let mut unknown = Vec::new();
  for path in sources {
    if path.to_string_lossy().ends_with("_tests.rs") {
      continue;
    }
    let text = std::fs::read_to_string(&path).expect("source");
    for (at, _) in text.match_indices("/api/") {
      // A route opens a literal or follows the `{base}` of a `format!`.
      let (before, rest) = text.split_at(at);
      if !before.ends_with(['"', '}']) {
        continue;
      }
      let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || "/-_".contains(c)))
        .unwrap_or(rest.len());
      let route = rest.split_at(end).0;
      named += 1;
      let prefixed = route.starts_with("/api/lastfm/") && served.contains("/api/lastfm/");
      if !prefixed && !served.contains(route) {
        unknown.push(format!("{}: {route}", path.display()));
      }
    }
  }
  assert!(named > 40, "only {named} routes found: the scan is broken");
  assert!(unknown.is_empty(), "no arm for:\n{}", unknown.join("\n"));
}
