use super::*;
use crate::error::CoreError;
use crate::library::library_mime_type;
use crate::reply::{Reply, serve_file_with_range};
use bytes::Bytes;
use futures_util::StreamExt;

/// Extensions the audio engine decodes: a file outside this list is never offered for playback.
pub const PLAYABLE: [&str; 12] = [
  "mp3", "m4a", "flac", "opus", "wav", "ogg", "oga", "aac", "webm", "weba", "aif", "aiff",
];

pub(super) fn is_playable(path: &Path) -> bool {
  path
    .extension()
    .and_then(|ext| ext.to_str())
    .is_some_and(|ext| PLAYABLE.contains(&ext.to_ascii_lowercase().as_str()))
}

/// Folder of the downloads. The default one is not made by a read, only by a write. Without a choice and without a
/// music folder, a folder of Riff's data, where only the temporary files of a waveform go: a download asks for a
/// folder first ([`download_dir_missing`]).
pub fn downloads_dir() -> PathBuf {
  let Some(chosen) = config::resolve_download_dir() else {
    return paths::default_download_dir()
      .unwrap_or_else(|| paths::resolve_data_dir().join("downloads"));
  };
  if !chosen.exists() {
    let _ = fs::create_dir_all(&chosen);
  }
  chosen
}

/// A download must ask for a folder first: none was chosen, and the default one is unknown or refuses a file
/// ("Controlled folder access" of Windows, read-only share). Touches the disk: call it outside the UI thread.
pub fn download_dir_missing() -> bool {
  lacks_folder(
    config::resolve_download_dir(),
    paths::default_download_dir(),
  )
}

/// Folder of what a waveform or a render reads once: the downloads one or, when it takes no file, Riff's data. Nothing
/// is kept there, so nothing is asked. Touches the disk, as [`download_dir_missing`].
pub fn work_dir() -> PathBuf {
  work_folder(download_dir_missing(), downloads_dir)
}

fn work_folder(missing: bool, downloads: impl FnOnce() -> PathBuf) -> PathBuf {
  if missing {
    paths::resolve_data_dir().join("downloads")
  } else {
    downloads()
  }
}

fn lacks_folder(chosen: Option<PathBuf>, default: Option<PathBuf>) -> bool {
  chosen.is_none() && !default.is_some_and(|dir| takes_a_file(&dir))
}

/// Writes a small file in `dir`, made if needed, and removes it.
fn takes_a_file(dir: &Path) -> bool {
  if fs::create_dir_all(dir).is_err() {
    return false;
  }
  let probe = dir.join(format!(
    ".riff-write-test-{}-{}",
    std::process::id(),
    now_millis()
  ));
  let Ok(mut file) = File::create_new(&probe) else {
    return false;
  };
  let written = std::io::Write::write_all(&mut file, b"ok").is_ok();
  drop(file);
  let _ = fs::remove_file(&probe);
  written
}

pub async fn downloaded_track(params: Params) -> CoreResult {
  let (query, headers) = (&params.query, &params.headers);
  let raw = query.get("name").map(String::as_str).unwrap_or("");
  let safe_name = raw.rsplit(['/', '\\']).next().unwrap_or("");
  let ext = Path::new(safe_name)
    .extension()
    .and_then(|e| e.to_str())
    .map(str::to_lowercase)
    .unwrap_or_default();
  if safe_name.is_empty() || !PLAYABLE.contains(&ext.as_str()) {
    return text_response(404, "File not found in downloads");
  }
  let file_path = downloads_dir().join(safe_name);
  serve_file_with_range(
    &file_path,
    headers,
    library_mime_type(&ext),
    "File not found in downloads",
    404,
    "File not found in downloads",
  )
}

const UA_IOS: &str =
  "com.google.ios.youtube/20.10.4 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)";
pub(super) const UA_IOS_PRODUCER: &str =
  "com.google.ios.youtubeproducer/0.147.945 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)";
const UA_VISIONOS: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";
const UA_WEB: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

fn query_param(url: &Url, name: &str) -> String {
  url
    .query_pairs()
    .find(|(k, _)| k == name)
    .map(|(_, v)| v.into_owned())
    .unwrap_or_default()
}

pub(crate) fn google_video_user_agent(url: &Url) -> &'static str {
  let client = query_param(url, "c");
  if client.eq_ignore_ascii_case("IOS_PRODUCER") {
    UA_IOS_PRODUCER
  } else if client.eq_ignore_ascii_case("VISIONOS") {
    UA_VISIONOS
  } else {
    UA_IOS
  }
}

// YouTube client name from the URL (`c` parameter), ready for the log: uppercase, `A-Z0-9_`, 24 characters at most.
pub(crate) fn client_label(url: &Url) -> String {
  let label: String = query_param(url, "c")
    .to_ascii_uppercase()
    .chars()
    .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
    .take(24)
    .collect();
  if label.is_empty() {
    "unknown".to_string()
  } else {
    label
  }
}

// Removes from the cache the resolutions whose raw or proxied URL matches (expired, refused or cut URL).
pub fn evict_stream_cache(core: &Core, raw_url: &str) {
  if raw_url.is_empty() {
    return;
  }
  let encoded = encode_uri_component(raw_url);
  if let Ok(mut guard) = core.caches.stream_url_cache.lock() {
    guard.retain(|(_, (_, data))| {
      let raw = data.get("rawStreamUrl").and_then(Value::as_str);
      let stream = data.get("streamUrl").and_then(Value::as_str);
      !(raw == Some(raw_url)
        || stream == Some(raw_url)
        || stream.is_some_and(|s| s.contains(&encoded)))
    });
  }
}

fn proxy_error(status: u16, msg: &'static str) -> CoreResult {
  Ok(Reply::buffered(
    status,
    vec![("access-control-allow-origin".to_string(), "*".to_string())],
    Bytes::from_static(msg.as_bytes()),
  ))
}

pub async fn audio_proxy(core: &Arc<Core>, method: Method, params: Params) -> CoreResult {
  let (query, headers) = (&params.query, &params.headers);
  let target = query.get("url").map(String::as_str).unwrap_or("");
  if target.is_empty() {
    return text_response(400, "Missing url");
  }
  if method != Method::Get && method != Method::Head {
    return text_response(405, "Method not allowed");
  }
  let Ok(mut current) = Url::parse(target) else {
    return text_response(400, "Invalid url");
  };
  let initial = target.to_string();

  let mut redirects_left = 5;
  let upstream = loop {
    if current.scheme() != "http" && current.scheme() != "https" {
      return text_response(400, "Unsupported protocol");
    }
    let client = core.net.yt.for_url(&current);
    if client.check(&current).is_err() {
      return text_response(403, "Blocked target");
    }

    let host = current.host_str().unwrap_or("").to_lowercase();
    let is_gv = host.ends_with("googlevideo.com");
    let upstream_method = if method == Method::Head {
      reqwest::Method::HEAD
    } else {
      reqwest::Method::GET
    };
    let mut req = client
      .request(upstream_method, current.as_str())
      .streaming();
    for name in [header::RANGE, header::ACCEPT, header::ACCEPT_LANGUAGE] {
      if let Some(v) = headers.get(name.as_str()) {
        req = req.header(name, v);
      }
    }
    if is_gv {
      if headers.get("range").is_none() {
        req = req.header(header::RANGE, "bytes=0-");
      }
      req = req.header(header::USER_AGENT, google_video_user_agent(&current));
    } else {
      let ua = headers.get("user-agent").unwrap_or(UA_WEB);
      req = req.header(header::USER_AGENT, ua);
    }

    // A single retry if the reused connection died before any response (GET/HEAD without body).
    let retry = req.try_clone();
    let mut sent = tokio::time::timeout(Duration::from_secs(30), req.send()).await;
    if matches!(sent, Ok(Err(_)))
      && let Some(again) = retry
    {
      sent = tokio::time::timeout(Duration::from_secs(30), again.send()).await;
    }
    let range = headers.get("range").unwrap_or("-");
    let resp = match sent {
      Ok(Ok(r)) => r,
      failed => {
        let cause = match failed {
          Ok(Err(error)) => error.to_string(),
          _ => "timed out after 30 s".to_string(),
        };
        logging::log_entry(
          "WARN",
          &format!(
            "audio-proxy 502: {host} no response ({cause}), range {range}, c={}",
            client_label(&current)
          ),
        );
        evict_stream_cache(core, &initial);
        evict_stream_cache(core, current.as_str());
        return proxy_error(502, "Proxy error");
      }
    };

    let status = resp.status();
    if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308)
      && redirects_left > 0
      && let Some(next) = resp
        .headers()
        .get(header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|loc| current.join(loc).ok())
    {
      redirects_left -= 1;
      current = next;
      continue;
    }
    if status.as_u16() >= 400 {
      logging::log_entry(
        "WARN",
        &format!(
          "audio-proxy 502: {host} replied {}, range {range}, c={}",
          status.as_u16(),
          client_label(&current)
        ),
      );
      evict_stream_cache(core, &initial);
      evict_stream_cache(core, current.as_str());
      // The upstream status stays readable: 403/404/410 mean an expired URL, not a network fault.
      return Ok(Reply::buffered(
        502,
        vec![
          ("access-control-allow-origin".to_string(), "*".to_string()),
          ("x-upstream-status".to_string(), status.as_u16().to_string()),
        ],
        Bytes::from_static(b"Upstream error"),
      ));
    }
    break resp;
  };

  let status = upstream.status().as_u16();
  const DROP: [&str; 10] = [
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "access-control-allow-origin",
    "access-control-allow-credentials",
  ];
  const OVERRIDDEN: [&str; 2] = [
    "access-control-allow-headers",
    "access-control-expose-headers",
  ];
  let mut out: Vec<(String, String)> = Vec::new();
  for (name, value) in upstream.headers() {
    if DROP.contains(&name.as_str())
      || OVERRIDDEN.contains(&name.as_str())
      || name == header::X_FRAME_OPTIONS
    {
      continue;
    }
    out.push((
      name.as_str().to_string(),
      String::from_utf8_lossy(value.as_bytes()).into_owned(),
    ));
  }
  out.push(("access-control-allow-origin".to_string(), "*".to_string()));
  out.push(("access-control-allow-headers".to_string(), "*".to_string()));
  out.push((
    "access-control-expose-headers".to_string(),
    "Content-Length, Content-Range, Accept-Ranges".to_string(),
  ));

  if method == Method::Head {
    if !out.iter().any(|(name, _)| name == "content-length") {
      out.push(("content-length".to_string(), "0".to_string()));
    }
    return Ok(Reply::Stream {
      status,
      headers: out,
      body: futures_util::stream::empty().boxed(),
    });
  }
  let core = Arc::clone(core);
  let final_url = current.to_string();
  let host = current.host_str().unwrap_or("").to_string();
  let body = upstream
    .bytes_stream()
    .map(move |chunk| {
      if chunk.is_err() {
        evict_stream_cache(&core, &initial);
        evict_stream_cache(&core, &final_url);
      }
      chunk.map_err(|_| CoreError::Upstream {
        host: host.clone(),
        status: None,
      })
    })
    .boxed();
  Ok(Reply::Stream {
    status,
    headers: out,
    body,
  })
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::test_temp::TempDir;

  #[test]
  fn a_waveform_does_without_the_downloads_folder() {
    let downloads = PathBuf::from("downloads-of-the-listener");
    assert_eq!(work_folder(false, || downloads.clone()), downloads);
    let own = work_folder(true, || downloads.clone());
    assert!(own.starts_with(paths::resolve_data_dir()), "{own:?}");
  }

  #[test]
  fn a_download_asks_for_a_folder_when_the_default_one_takes_no_file() {
    let dir = TempDir::new("download-folder");
    let music = dir.join("Music").join("Riff");
    assert!(!lacks_folder(None, Some(music.clone())));
    assert_eq!(
      fs::read_dir(&music).unwrap().count(),
      0,
      "the probe is gone"
    );
    assert!(lacks_folder(None, None), "no music folder");
    let file = dir.join("file");
    fs::write(&file, b"x").unwrap();
    let refused = file.join("Riff");
    assert!(lacks_folder(None, Some(refused.clone())));
    assert!(
      !lacks_folder(Some(refused.clone()), Some(refused)),
      "a chosen folder is never asked again"
    );
  }
}
