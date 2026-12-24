use super::*;
use crate::net::{Family, Yt};

pub fn extract_yt_id_from_any(url_or_id: &str) -> String {
  static RE_SKIP: OnceLock<Regex> = OnceLock::new();
  static RE_ID: OnceLock<Regex> = OnceLock::new();
  static RE_URL: OnceLock<Regex> = OnceLock::new();
  let re_skip = RE_SKIP.get_or_init(|| {
    Regex::new(r"(?i)^(cand_|dz_|it_|sp_|ym_|alb_|local_|track_|dz-|it-)").expect("regex")
  });
  let re_id = RE_ID.get_or_init(|| Regex::new(r"^[a-zA-Z0-9_-]{11}$").expect("regex"));
  let re_url = RE_URL.get_or_init(|| {
    Regex::new(r"(?:v=|youtu\.be/|/embed/|/v/)([a-zA-Z0-9_-]{11})").expect("regex")
  });
  let s = url_or_id.trim();
  if s.is_empty() || re_skip.is_match(s) {
    return String::new();
  }
  if re_id.is_match(s) {
    return s.to_string();
  }
  match re_url.captures(s) {
    Some(c) if !re_skip.is_match(&c[1]) => c[1].to_string(),
    _ => String::new(),
  }
}

struct InnertubeClient {
  name: &'static str,
  version: &'static str,
  user_agent: &'static str,
  extra: Vec<(&'static str, String)>,
  context: Value,
}

/// Why a video has no direct stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
  /// YouTube refuses this connection, whatever the video.
  Refused,
  /// Played to signed-in users only.
  SignedIn,
  /// Removed or private.
  Gone,
  /// Nothing answered.
  Network,
  Other,
}

/// Why an address family gives nothing at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FamilyMiss {
  NotABot,
  /// HTTP 403 or 429, or a home page without identifier.
  Blocked,
  Offline,
}

/// What a client answered instead of a stream.
#[derive(Debug)]
enum Answer {
  Family(FamilyMiss),
  /// About the video, the other client may play it. `error`: status `ERROR`.
  Client {
    error: bool,
  },
  /// About the video, whatever the client.
  Final(Refusal),
}

/// A stream address and what YouTube says of its level.
#[derive(Debug, Clone, PartialEq)]
pub struct YtStream {
  pub url: String,
  /// Integrated loudness of the whole track, in LKFS.
  pub loudness: Option<f64>,
}

impl From<String> for YtStream {
  fn from(url: String) -> Self {
    Self {
      url,
      loudness: None,
    }
  }
}

fn track_loudness(data: &Value) -> Option<f64> {
  data
    .get("playerConfig")?
    .get("audioConfig")?
    .get("trackAbsoluteLoudnessLkfs")?
    .as_f64()
    .filter(|lkfs| (-70.0..=10.0).contains(lkfs))
}

/// An answer with its cause for the log.
type Miss = (Answer, String);

async fn query_innertube(
  client: &Http,
  c: InnertubeClient,
  vid: &str,
  quality: &str,
) -> Result<YtStream, Miss> {
  let mut ctx_client =
    json!({ "clientName": c.name, "clientVersion": c.version, "hl": "en", "gl": "US" });
  if let (Some(dst), Some(src)) = (ctx_client.as_object_mut(), c.context.as_object()) {
    for (k, v) in src {
      dst.insert(k.clone(), v.clone());
    }
  }
  let body = json!({
    "videoId": vid,
    "context": { "client": ctx_client },
    "contentCheckOk": true,
    "racyCheckOk": true
  });
  let mut req = client
    .post("https://www.youtube.com/youtubei/v1/player?prettyPrint=false")
    .header(header::CONTENT_TYPE, "application/json")
    .header(header::USER_AGENT, c.user_agent)
    .timeout(Duration::from_millis(2200))
    .json(&body);
  if c.name != "VISIONOS" {
    req = req.header("X-Goog-Api-Format-Version", "2");
  }
  for (k, v) in c.extra {
    req = req.header(k, v);
  }
  let transport = |e: net::Error| -> Miss {
    if matches!(e, net::Error::Decode(_) | net::Error::TooLarge { .. }) {
      return (
        Answer::Client { error: false },
        "unreadable response".to_string(),
      );
    }
    let cause = if e.is_timeout() {
      "timed out"
    } else {
      "network error"
    };
    (Answer::Family(FamilyMiss::Offline), cause.to_string())
  };
  let resp = req.send().await.map_err(transport)?;
  let status = resp.status().as_u16();
  if status != 200 {
    let answer = if matches!(status, 403 | 429) {
      Answer::Family(FamilyMiss::Blocked)
    } else {
      Answer::Client { error: false }
    };
    return Err((answer, format!("HTTP {status}")));
  }
  let data: Value = resp.json().await.map_err(transport)?;
  select_player_stream(&data, quality)
}

// The `reason` text of YouTube is only read here, never written anywhere.
fn playability_answer(status: &str, reason: &str) -> Answer {
  let reason = reason.to_lowercase();
  match status {
    "LOGIN_REQUIRED" if reason.contains("not a bot") => Answer::Family(FamilyMiss::NotABot),
    s if s == "LOGIN_REQUIRED" || s.starts_with("AGE_") => {
      Answer::Final(if reason.contains("private") {
        Refusal::Gone
      } else {
        Refusal::SignedIn
      })
    }
    "ERROR" => Answer::Client { error: true },
    _ => Answer::Client { error: false },
  }
}

// Failure causes go to the log: never the `reason` text from YouTube, only `playabilityStatus.status`
// (an enumeration: `LOGIN_REQUIRED`, `UNPLAYABLE`...), filtered as a precaution.
fn select_player_stream(data: &Value, quality: &str) -> Result<YtStream, Miss> {
  let unusable = || {
    (
      Answer::Client { error: false },
      "no usable audio format".to_string(),
    )
  };
  if let Some(playability) = data.get("playabilityStatus")
    && let Some(status) = playability.get("status")
    && status.as_str() != Some("OK")
  {
    let label: String = status
      .as_str()
      .unwrap_or("")
      .chars()
      .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
      .take(32)
      .collect();
    let reason = playability.get("reason").and_then(Value::as_str);
    return Err((
      playability_answer(&label, reason.unwrap_or("")),
      format!("playabilityStatus {label}"),
    ));
  }
  let streaming = data.get("streamingData");
  let list = |key: &str| -> Vec<Value> {
    streaming
      .and_then(|s| s.get(key))
      .and_then(Value::as_array)
      .cloned()
      .unwrap_or_default()
  };
  let muxed = list("formats");
  let usable = |f: &Value| {
    is_truthy(f.get("url")) && !is_truthy(f.get("signatureCipher")) && !is_truthy(f.get("cipher"))
  };
  let mime = |f: &Value| {
    f.get("mimeType")
      .and_then(Value::as_str)
      .unwrap_or("")
      .to_string()
  };
  let bitrate = |f: &Value| f.get("bitrate").and_then(Value::as_f64).unwrap_or(0.0);

  let stream_of = |f: &Value| {
    f.get("url").and_then(Value::as_str).map(|url| YtStream {
      url: url.to_string(),
      loudness: track_loudness(data),
    })
  };

  let audio: Vec<Value> = list("adaptiveFormats")
    .into_iter()
    .chain(muxed.iter().cloned())
    .filter(|f| usable(f) && mime(f).starts_with("audio/"))
    .collect();
  if !audio.is_empty() {
    let by_bitrate_desc = |a: &Value, b: &Value| {
      bitrate(b)
        .partial_cmp(&bitrate(a))
        .unwrap_or(std::cmp::Ordering::Equal)
    };
    let by_bitrate_asc = |a: &Value, b: &Value| {
      bitrate(a)
        .partial_cmp(&bitrate(b))
        .unwrap_or(std::cmp::Ordering::Equal)
    };
    let m4a: Vec<Value> = audio
      .iter()
      .filter(|f| mime(f).contains("mp4") || mime(f).contains("m4a"))
      .cloned()
      .collect();
    let webm: Vec<Value> = audio
      .iter()
      .filter(|f| mime(f).contains("webm") || mime(f).contains("opus"))
      .cloned()
      .collect();
    let mut chosen = if !m4a.is_empty() {
      m4a
    } else if !webm.is_empty() {
      webm
    } else {
      audio
    };
    if quality == "low" {
      chosen.sort_by(by_bitrate_asc);
    } else {
      chosen.sort_by(by_bitrate_desc);
    }
    return chosen.first().and_then(stream_of).ok_or_else(unusable);
  }
  muxed
    .iter()
    .find(|f| f.get("itag").and_then(Value::as_i64) == Some(18) && usable(f))
    .and_then(stream_of)
    .ok_or_else(unusable)
}

const UA_CHROME: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/146.0.0.0 Safari/537.36";
const UA_VISIONOS: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";

// Anonymous visitor identifier read from the home page (reused 6 h). Without it, innertube answers "Sign in to confirm you're not a bot".
async fn visitor_data(yt: &Yt, family: Family) -> Result<String, FamilyMiss> {
  if let Some(data) = yt.visitor_data(family) {
    return Ok(data);
  }
  let offline = |_: net::Error| FamilyMiss::Offline;
  let html = yt
    .get(family)
    .get("https://www.youtube.com/")
    .header(header::USER_AGENT, UA_CHROME)
    .header(header::ACCEPT_LANGUAGE, "en-US,en;q=0.9")
    .timeout(Duration::from_secs(4))
    .send()
    .await
    .map_err(offline)?
    .text()
    .await
    .map_err(offline)?;
  static RE: OnceLock<Regex> = OnceLock::new();
  let re = RE.get_or_init(|| Regex::new(r#""visitorData":"([^"]+)""#).expect("regex"));
  let data = re
    .captures(&html)
    .and_then(|found| found.get(1))
    .ok_or(FamilyMiss::Blocked)?
    .as_str()
    .to_string();
  yt.set_visitor_data(family, Some(data.clone()));
  Ok(data)
}

fn visionos(visitor: String) -> InnertubeClient {
  InnertubeClient {
    name: "VISIONOS",
    version: "1.02",
    user_agent: UA_VISIONOS,
    extra: vec![
      ("X-Youtube-Client-Name", "101".to_string()),
      ("X-Youtube-Client-Version", "1.02".to_string()),
      ("Origin", "https://www.youtube.com".to_string()),
      ("X-Goog-Visitor-Id", visitor),
    ],
    context: json!({
      "deviceMake": "Apple",
      "deviceModel": "RealityDevice17,1",
      "userAgent": UA_VISIONOS,
      "osName": "visionOS",
      "osVersion": "26.5.23O471",
      "timeZone": "UTC",
      "utcOffsetMinutes": 0
    }),
  }
}

// Plays the videos "made for kids", which VISIONOS answers `UNPLAYABLE`.
fn ios_producer(visitor: String) -> InnertubeClient {
  InnertubeClient {
    name: "IOS_PRODUCER",
    version: "0.147.945",
    user_agent: playback::UA_IOS_PRODUCER,
    extra: vec![
      ("X-Youtube-Client-Name", "92".to_string()),
      ("X-Youtube-Client-Version", "0.147.945".to_string()),
      ("X-Goog-Visitor-Id", visitor),
    ],
    context: json!({
      "deviceMake": "Apple",
      "deviceModel": "iPhone16,2",
      "osName": "iPhone",
      "osVersion": "18.3.2.22D82"
    }),
  }
}

enum InFamily {
  /// The other family is tried.
  Miss(FamilyMiss),
  Final(Refusal),
}

// Direct resolution via the public innertube clients, on the preferred address family then on the other one:
// YouTube refuses a connection per family.
pub async fn fetch_direct_yt_stream(
  core: &Core,
  video_id: &str,
  quality: &str,
) -> Result<YtStream, Refusal> {
  let vid = extract_yt_id_from_any(video_id);
  if vid.is_empty() {
    return Err(Refusal::Other);
  }
  let first = core.net.yt.preferred();
  let mut misses = [FamilyMiss::Offline; 2];
  for (family, miss) in [first, first.other()].into_iter().zip(&mut misses) {
    match resolve_in_family(core, family, &vid, quality).await {
      Ok(stream) => {
        core.net.yt.prefer(family);
        return Ok(stream);
      }
      Err(InFamily::Final(refusal)) => return Err(refusal),
      Err(InFamily::Miss(why)) => *miss = why,
    }
  }
  use FamilyMiss::{NotABot, Offline};
  Err(if misses.contains(&NotABot) {
    Refusal::Refused
  } else if misses == [Offline, Offline] {
    Refusal::Network
  } else {
    Refusal::Other
  })
}

// VISIONOS then IOS_PRODUCER, each URL probed: a client whose URL is refused counts as a failure.
async fn resolve_in_family(
  core: &Core,
  family: Family,
  vid: &str,
  quality: &str,
) -> Result<YtStream, InFamily> {
  let label = family.label();
  let visitor = visitor_data(&core.net.yt, family).await.map_err(|miss| {
    logging::log_entry(
      "WARN",
      &format!("youtube: visitorData unavailable ({label})"),
    );
    InFamily::Miss(miss)
  })?;
  let mut gone = true;
  for c in [visionos(visitor.clone()), ios_producer(visitor)] {
    let name = c.name;
    let (answer, cause) = match query_innertube(core.net.yt.get(family), c, vid, quality).await {
      Ok(stream) => {
        if accept_stream_url(core, &stream.url, "innertube").await {
          return Ok(stream);
        }
        gone = false;
        continue;
      }
      Err(miss) => miss,
    };
    logging::log_entry(
      "WARN",
      &format!("youtube {name}: failed ({cause}), {label}"),
    );
    match answer {
      Answer::Client { error } => gone &= error,
      Answer::Final(refusal) => return Err(InFamily::Final(refusal)),
      Answer::Family(miss) => {
        if miss == FamilyMiss::NotABot {
          core.net.yt.set_visitor_data(family, None);
        }
        return Err(InFamily::Miss(miss));
      }
    }
  }
  Err(InFamily::Final(if gone {
    Refusal::Gone
  } else {
    Refusal::Other
  }))
}

// Realistic probe of a googlevideo URL: GET `Range: <range>` with the User-Agent that `audio_proxy` will apply, redirects
// followed, body not read. `Err(Some(status))`: refusal; `Err(None)`: no response (network, timeout, redirects).
// Outside googlevideo, nothing to check.
async fn probe_range(core: &Core, url: &Url, range: &str) -> Result<(), Option<u16>> {
  if !url
    .host_str()
    .is_some_and(|h| h.ends_with("googlevideo.com"))
  {
    return Ok(());
  }
  let work = async {
    let mut current = url.clone();
    for _ in 0..=3 {
      let resp = core
        .net
        .yt
        .for_url(&current)
        .get(current.as_str())
        .header(header::RANGE, range)
        .header(
          header::USER_AGENT,
          playback::google_video_user_agent(&current),
        )
        .send()
        .await
        .map_err(|_| None)?;
      let status = resp.status().as_u16();
      if matches!(status, 301 | 302 | 303 | 307 | 308)
        && let Some(next) = resp
          .headers()
          .get(header::LOCATION)
          .and_then(|v| v.to_str().ok())
          .and_then(|loc| current.join(loc).ok())
      {
        current = next;
        continue;
      }
      return if status == 200 || status == 206 {
        Ok(())
      } else {
        Err(Some(status))
      };
    }
    Err(None)
  };
  tokio::time::timeout(Duration::from_secs(3), work)
    .await
    .unwrap_or(Err(None))
}

// Decides whether a YouTube stream URL can be returned to the player (open range `bytes=0-`, like it) and logs
// the verdict: client (`c`) and status, never the URL. `source`: "innertube" or "yt-dlp".
pub async fn accept_stream_url(core: &Core, stream_url: &str, source: &str) -> bool {
  let Ok(url) = Url::parse(stream_url) else {
    return false;
  };
  let client = playback::client_label(&url);
  let family = core.net.yt.family_of(&url).label();
  match probe_range(core, &url, "bytes=0-").await {
    Ok(()) => {
      logging::log_entry(
        "INFO",
        &format!("youtube stream kept: source {source}, client {client}, {family}"),
      );
      true
    }
    Err(status) => {
      let got = status.map_or("no response".to_string(), |s| format!("status {s}"));
      logging::log_entry(
        "WARN",
        &format!(
          "youtube stream discarded by the probe: source {source}, client {client}, {family}, {got}"
        ),
      );
      false
    }
  }
}

const UA_IOS_APP: &str =
  "com.google.ios.youtube/20.10.4 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)";

// googlevideo URLs without a PO token refuse (403) open ranges, sometimes from `bytes=0-`, sometimes beyond the
// first MB depending on the client and the moment: we probe an open range after 1 MB, as the player requests it.
async fn probe_second_megabyte(core: &Core, url: &Url) -> bool {
  let clen: u64 = url
    .query_pairs()
    .find(|(k, _)| k == "clen")
    .and_then(|(_, v)| v.parse().ok())
    .unwrap_or(0);
  clen < 2 * 1024 * 1024 || probe_range(core, url, "bytes=1048576-").await.is_ok()
}

// Checks that a stream URL really returns audio (16 KB read or end of stream), up to 3 redirects.
pub async fn verify_stream_playable(core: &Core, stream_url: &str) -> bool {
  if stream_url.contains(".m3u8") {
    return true;
  }
  let Ok(mut current) = Url::parse(stream_url) else {
    return false;
  };
  if !probe_second_megabyte(core, &current).await {
    return false;
  }
  let work = async {
    for _ in 0..=3 {
      let c_param = current
        .query_pairs()
        .find(|(k, _)| k == "c")
        .map(|(_, v)| v.to_uppercase())
        .unwrap_or_default();
      let ua = match c_param.as_str() {
        "IOS" => UA_IOS_APP,
        "IOS_PRODUCER" => playback::UA_IOS_PRODUCER,
        "ANDROID_VR" => {
          "com.google.android.apps.youtube.vr.oculus/1.61.48 (Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip"
        }
        _ => {
          "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/146.0.0.0 Safari/537.36"
        }
      };
      let mut req = core
        .net
        .yt
        .for_url(&current)
        .get(current.as_str())
        .header(header::RANGE, "bytes=0-")
        .header(header::USER_AGENT, ua)
        .header(
          header::ACCEPT,
          "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        )
        .header(header::ACCEPT_LANGUAGE, "en-us,en;q=0.5")
        .header("Sec-Fetch-Mode", "navigate");
      if current
        .host_str()
        .is_some_and(|h| h.ends_with("googlevideo.com"))
      {
        req = req
          .header(header::ORIGIN, "https://www.youtube.com")
          .header(header::REFERER, "https://www.youtube.com/");
      }
      let Ok(mut resp) = req.send().await else {
        return false;
      };
      let status = resp.status().as_u16();
      if matches!(status, 301 | 302 | 303 | 307 | 308)
        && let Some(next) = resp
          .headers()
          .get(header::LOCATION)
          .and_then(|v| v.to_str().ok())
          .and_then(|loc| current.join(loc).ok())
      {
        current = next;
        continue;
      }
      if status != 200 && status != 206 {
        return false;
      }
      let mut received = 0usize;
      while let Ok(Some(chunk)) = resp.chunk().await {
        received += chunk.len();
        if received >= 16384 {
          return true;
        }
      }
      return received > 0;
    }
    false
  };
  tokio::time::timeout(Duration::from_secs(8), work)
    .await
    .unwrap_or(false)
}

#[cfg(test)]
mod tests {
  use super::select_player_stream;
  use serde_json::{Value, json};

  #[test]
  fn parse_player_stream_prefers_m4a_across_all_qualities() {
    let data = json!({
      "playabilityStatus": { "status": "OK" },
      "streamingData": {
        "adaptiveFormats": [
          { "mimeType": "audio/webm; codecs=\"opus\"", "bitrate": 160000, "url": "https://x/opus-high" },
          { "mimeType": "audio/webm; codecs=\"opus\"", "bitrate": 48000, "url": "https://x/opus-low" },
          { "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"", "bitrate": 128000, "url": "https://x/m4a-128" },
          { "mimeType": "audio/mp4; codecs=\"mp4a.40.5\"", "bitrate": 64000, "url": "https://x/m4a-64" }
        ]
      }
    });

    let url = |quality| select_player_stream(&data, quality).unwrap().url;
    assert_eq!(url("low"), "https://x/m4a-64");
    assert_eq!(url("medium"), "https://x/m4a-128");
    assert_eq!(url("high"), "https://x/m4a-128");
    assert_eq!(url("max"), "https://x/m4a-128");
  }

  fn recorded_player() -> Value {
    serde_json::from_str(include_str!("../../tests/fixtures/yt_player_visionos.json")).unwrap()
  }

  #[test]
  fn the_player_answer_gives_the_loudness_of_the_track() {
    let stream = select_player_stream(&recorded_player(), "medium").unwrap();
    assert_eq!(stream.loudness, Some(-10.51));
  }

  #[test]
  fn an_answer_without_player_config_still_gives_the_address() {
    let mut data = recorded_player();
    data.as_object_mut().unwrap().remove("playerConfig");
    let stream = select_player_stream(&data, "medium").unwrap();
    assert_eq!(stream.loudness, None);
    assert!(stream.url.contains("googlevideo.com"));
  }

  #[test]
  fn a_hostile_loudness_is_ignored() {
    for value in [
      json!("-10"),
      json!(1e308),
      json!(500),
      json!(-70.5),
      json!(null),
      json!({}),
    ] {
      let mut data = recorded_player();
      data["playerConfig"]["audioConfig"]["trackAbsoluteLoudnessLkfs"] = value.clone();
      let stream = select_player_stream(&data, "medium").unwrap();
      assert_eq!(stream.loudness, None, "{value}");
    }
  }
}
