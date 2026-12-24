//! YouTube Music radio: anonymous InnerTube `next` call and tolerant parsing of its response.

use super::search::YTM_CLIENT_VERSION;
use crate::net::Http;
use crate::util::strip_youtube_topic;
use reqwest::header;
use serde_json::{Value, json};
use std::time::Duration;

/// Cap on a `next` response body.
const MAX_RESPONSE_BYTES: u64 = 2 * 1024 * 1024;
/// Longest track kept from a radio page.
const MAX_TRACK_SECONDS: i64 = 900;
const MAX_TOKEN_LEN: usize = 512;
/// Items read per page: a hostile response cannot make the parse unbounded.
const MAX_ITEMS: usize = 100;
pub(super) const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0 Safari/537.36";
pub(super) const SEPARATOR: &str = "\u{2022}";

pub(super) fn client_context() -> Value {
  client_context_in("en", "US")
}

/// The language asked of YouTube Music: `en` for what is not one.
pub(super) fn language_of(hl: &str) -> &str {
  if is_language(hl) { hl } else { "en" }
}

/// The context of a language and a country: `en` and `US` for what is not one.
pub(super) fn client_context_in(hl: &str, gl: &str) -> Value {
  json!({
    "client": {
      "clientName": "WEB_REMIX",
      "clientVersion": YTM_CLIENT_VERSION,
      "hl": language_of(hl),
      "gl": if is_country(gl) { gl } else { "US" }
    }
  })
}

/// `fr`, `fil`, `zh-CN`: `^[a-z]{2,3}(-[A-Za-z]{2,4})?$`.
fn is_language(hl: &str) -> bool {
  let (language, region) = hl
    .split_once('-')
    .map_or((hl, None), |(language, region)| (language, Some(region)));
  (2..=3).contains(&language.len())
    && language.bytes().all(|c| c.is_ascii_lowercase())
    && region.is_none_or(|region| {
      (2..=4).contains(&region.len()) && region.bytes().all(|c| c.is_ascii_alphabetic())
    })
}

/// A country code: two capital letters.
pub(super) fn is_country(gl: &str) -> bool {
  gl.len() == 2 && gl.bytes().all(|c| c.is_ascii_uppercase())
}

/// First call of a radio: the song and its `RDAMVM` mix playlist.
#[must_use]
pub fn next_initial_body(video_id: &str) -> Value {
  json!({
    "context": client_context(),
    "videoId": video_id,
    "playlistId": format!("RDAMVM{video_id}"),
    "isAudioOnly": true
  })
}

/// First call of the radio of a list, such as the `RDEM…` one of an artist.
#[must_use]
pub fn next_list_body(playlist_id: &str) -> Value {
  json!({
    "context": client_context(),
    "playlistId": playlist_id,
    "isAudioOnly": true
  })
}

/// Following pages of a radio.
#[must_use]
pub fn next_continuation_body(token: &str) -> Value {
  json!({ "context": client_context(), "continuation": token })
}

#[must_use]
pub fn is_video_id(id: &str) -> bool {
  id.len() == 11
    && id
      .bytes()
      .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

#[must_use]
pub fn is_continuation_token(token: &str) -> bool {
  is_token(token, MAX_TOKEN_LEN)
}

pub(super) fn is_token(token: &str, max_len: usize) -> bool {
  (1..=max_len).contains(&token.len())
    && token
      .bytes()
      .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'%' | b'=' | b'-'))
}

pub async fn ytm_next_request(
  client: &Http,
  body: &Value,
  timeout_ms: u64,
  max_retries: u32,
) -> Option<Value> {
  for _ in 0..=max_retries {
    if let Ok(resp) = client
      .post("https://music.youtube.com/youtubei/v1/next?prettyPrint=false")
      .header(header::CONTENT_TYPE, "application/json")
      .header(header::ORIGIN, "https://music.youtube.com")
      .header(header::REFERER, "https://music.youtube.com/")
      .header(header::USER_AGENT, USER_AGENT)
      .timeout(Duration::from_millis(timeout_ms))
      .max_bytes(MAX_RESPONSE_BYTES)
      .json(body)
      .send()
      .await
      && resp.status().is_success()
      && let Ok(val) = resp.json::<Value>().await
    {
      return Some(val);
    }
  }
  None
}

pub(super) fn path<'a>(root: &'a Value, keys: &[&str]) -> Option<&'a Value> {
  keys.iter().try_fold(root, |node, key| node.get(key))
}

/// Panel of the initial response or of a continuation.
fn panel(doc: &Value) -> Option<&Value> {
  path(
    doc,
    &[
      "contents",
      "singleColumnMusicWatchNextResultsRenderer",
      "tabbedRenderer",
      "watchNextTabbedResultsRenderer",
    ],
  )
  .and_then(|tabs| path(tabs, &["tabs"]))
  .and_then(Value::as_array)
  .and_then(|tabs| tabs.first())
  .and_then(|tab| {
    path(
      tab,
      &[
        "tabRenderer",
        "content",
        "musicQueueRenderer",
        "content",
        "playlistPanelRenderer",
      ],
    )
  })
  .or_else(|| path(doc, &["continuationContents", "playlistPanelContinuation"]))
}

fn continuation_of(panel: &Value) -> Option<String> {
  let entry = panel.get("continuations")?.as_array()?.first()?;
  ["nextRadioContinuationData", "nextContinuationData"]
    .iter()
    .find_map(|key| entry.get(key)?.get("continuation")?.as_str())
    .filter(|token| is_continuation_token(token))
    .map(str::to_string)
}

pub(super) fn runs(node: Option<&Value>) -> Vec<&str> {
  node
    .and_then(|n| n.get("runs"))
    .and_then(Value::as_array)
    .map(|runs| {
      runs
        .iter()
        .filter_map(|run| run.get("text").and_then(Value::as_str))
        .collect()
    })
    .unwrap_or_default()
}

/// `m:ss` or `h:mm:ss`; 0 for anything else.
pub(super) fn parse_length(text: &str) -> i64 {
  let parts: Option<Vec<i64>> = text
    .trim()
    .split(':')
    .map(|part| {
      (!part.is_empty() && part.len() <= 2 && part.bytes().all(|c| c.is_ascii_digit()))
        .then(|| part.parse().ok())
        .flatten()
    })
    .collect();
  match parts.as_deref() {
    Some([m, s]) => m * 60 + s,
    Some([h, m, s]) => h * 3600 + m * 60 + s,
    _ => 0,
  }
}

fn length_of(renderer: &Value) -> i64 {
  let node = renderer.get("lengthText");
  let text = runs(node).concat();
  let text = if text.is_empty() {
    node
      .and_then(|n| n.get("simpleText"))
      .and_then(Value::as_str)
      .unwrap_or("")
      .to_string()
  } else {
    text
  };
  parse_length(&text)
}

pub(super) fn largest_thumbnail(renderer: &Value) -> Option<String> {
  let thumbs = path(renderer, &["thumbnail", "thumbnails"])?.as_array()?;
  let area = |t: &Value| {
    t.get("width")
      .and_then(Value::as_u64)
      .unwrap_or(0)
      .saturating_mul(t.get("height").and_then(Value::as_u64).unwrap_or(0))
  };
  let best = thumbs
    .iter()
    .filter(|t| {
      t.get("url")
        .and_then(Value::as_str)
        .is_some_and(|u| !u.is_empty())
    })
    .reduce(|best, t| if area(t) >= area(best) { t } else { best })?;
  best.get("url").and_then(Value::as_str).map(str::to_string)
}

fn video_type(renderer: &Value) -> &str {
  path(
    renderer,
    &[
      "navigationEndpoint",
      "watchEndpoint",
      "watchEndpointMusicSupportedConfigs",
      "watchEndpointMusicConfig",
      "musicVideoType",
    ],
  )
  .and_then(Value::as_str)
  .unwrap_or("")
}

fn video_id(renderer: &Value) -> Option<&str> {
  renderer
    .get("videoId")
    .and_then(Value::as_str)
    .or_else(|| {
      path(
        renderer,
        &["navigationEndpoint", "watchEndpoint", "videoId"],
      )?
      .as_str()
    })
    .filter(|id| is_video_id(id))
}

/// Item kept in a radio: no user upload, no long mix.
fn parse_item(entry: &Value) -> Option<Value> {
  let renderer = panel_video(entry)?;
  if video_type(renderer) == "MUSIC_VIDEO_TYPE_UGC" || length_of(renderer) > MAX_TRACK_SECONDS {
    return None;
  }
  song_of(renderer)
}

pub(super) fn panel_video(entry: &Value) -> Option<&Value> {
  entry.get("playlistPanelVideoRenderer").or_else(|| {
    path(
      entry,
      &[
        "playlistPanelVideoWrapperRenderer",
        "primaryRenderer",
        "playlistPanelVideoRenderer",
      ],
    )
  })
}

pub(super) fn song_of(renderer: &Value) -> Option<Value> {
  let id = video_id(renderer)?;
  let title = runs(renderer.get("title")).concat().trim().to_string();
  if title.is_empty() {
    return None;
  }
  let duration = length_of(renderer);

  let byline = renderer
    .get("longBylineText")
    .or_else(|| renderer.get("shortBylineText"));
  let artist: String = runs(byline)
    .into_iter()
    .take_while(|text| text.trim() != SEPARATOR)
    .collect();
  let artist = strip_youtube_topic(artist.trim()).trim().to_string();
  let album = byline
    .and_then(|b| b.get("runs"))
    .and_then(Value::as_array)
    .and_then(|runs| {
      runs.iter().find(|run| {
        path(
          run,
          &[
            "navigationEndpoint",
            "browseEndpoint",
            "browseEndpointContextSupportedConfigs",
            "browseEndpointContextMusicConfig",
            "pageType",
          ],
        )
        .and_then(Value::as_str)
          == Some("MUSIC_PAGE_TYPE_ALBUM")
      })
    })
    .and_then(|run| run.get("text").and_then(Value::as_str))
    .map(str::trim)
    .filter(|album| !album.is_empty());
  let thumbnail = largest_thumbnail(renderer)
    .unwrap_or_else(|| format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg"));

  let mut track = json!({
    "id": id,
    "title": title,
    "artist": if artist.is_empty() { "Unknown Artist" } else { artist.as_str() },
    "duration": if duration > 0 { duration } else { 180 },
    "thumbnail": thumbnail,
    "url": format!("https://www.youtube.com/watch?v={id}"),
    "platform": "youtube"
  });
  if let (Some(album), Some(obj)) = (album, track.as_object_mut()) {
    obj.insert("album".to_string(), Value::String(album.to_string()));
  }
  Some(track)
}

/// Tracks and next continuation token of a radio page (initial response or continuation).
/// An unknown structure gives `(vec![], None)`.
#[must_use]
pub fn parse_ytm_radio(doc: &Value) -> (Vec<Value>, Option<String>) {
  let Some(panel) = panel(doc) else {
    return (Vec::new(), None);
  };
  let tracks = panel
    .get("contents")
    .and_then(Value::as_array)
    .map(|items| {
      items
        .iter()
        .take(MAX_ITEMS)
        .filter_map(parse_item)
        .collect()
    })
    .unwrap_or_default();
  (tracks, continuation_of(panel))
}
