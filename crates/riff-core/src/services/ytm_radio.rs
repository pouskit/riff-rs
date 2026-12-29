//! YouTube Music radio: anonymous InnerTube `next` call and tolerant parsing of its response.

use super::search::YTM_CLIENT_VERSION;
use super::ytm_lyrics::lyrics_tab;
use crate::net::Http;
use crate::net::allowlist::is_cover_host;
use crate::util::{gunzip, strip_youtube_topic};
use reqwest::header;
use serde_json::{Value, json};
use std::time::Duration;
use url::Url;

/// Cap on a `next` response body.
const MAX_RESPONSE_BYTES: u64 = 2 * 1024 * 1024;
/// Longest track kept from a radio page.
const MAX_TRACK_SECONDS: i64 = 900;
const MAX_TOKEN_LEN: usize = 512;
/// Items read per page: a hostile response cannot make the parse unbounded.
const MAX_ITEMS: usize = 100;
/// Longest text kept from an entry of a page.
const MAX_TEXT_CHARS: usize = 300;
const MAX_COVER_BYTES: usize = 512;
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
    if let Ok(val) = next_once(client, body, timeout_ms).await {
      return Some(val);
    }
  }
  None
}

/// One `next` call, asked compressed. The error holds the HTTP status, when there is an answer.
pub(crate) async fn next_once(
  client: &Http,
  body: &Value,
  timeout_ms: u64,
) -> Result<Value, Option<u16>> {
  let resp = client
    .post("https://music.youtube.com/youtubei/v1/next?prettyPrint=false")
    .header(header::CONTENT_TYPE, "application/json")
    .header(header::ACCEPT_ENCODING, "gzip")
    .header(header::ORIGIN, "https://music.youtube.com")
    .header(header::REFERER, "https://music.youtube.com/")
    .header(header::USER_AGENT, USER_AGENT)
    .timeout(Duration::from_millis(timeout_ms))
    .max_bytes(MAX_RESPONSE_BYTES)
    .json(body)
    .send()
    .await
    .map_err(|_| None)?;
  let status = resp.status();
  if !status.is_success() {
    return Err(Some(status.as_u16()));
  }
  let gzipped = resp
    .headers()
    .get(header::CONTENT_ENCODING)
    .is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"gzip"));
  let bytes = resp.bytes().await.map_err(|_| None)?;
  let parsed = if gzipped {
    gunzip(&bytes, MAX_RESPONSE_BYTES).and_then(|plain| serde_json::from_slice(&plain).ok())
  } else {
    serde_json::from_slice(&bytes).ok()
  };
  parsed.ok_or(None)
}

pub(super) fn path<'a>(root: &'a Value, keys: &[&str]) -> Option<&'a Value> {
  keys.iter().try_fold(root, |node, key| node.get(key))
}

fn tabs(doc: &Value) -> Option<&Vec<Value>> {
  path(
    doc,
    &[
      "contents",
      "singleColumnMusicWatchNextResultsRenderer",
      "tabbedRenderer",
      "watchNextTabbedResultsRenderer",
      "tabs",
    ],
  )?
  .as_array()
}

/// Panel of the initial response or of a continuation.
fn panel(doc: &Value) -> Option<&Value> {
  tabs(doc)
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

  let byline = byline_of(renderer);
  let artist = artist_of(byline);
  let album = album_of(byline);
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

/// What a video of YouTube Music is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
  Audio,
  Clip,
  /// Posted by anyone.
  Upload,
}

/// An entry of a page, whatever it is: nothing is left out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listed {
  pub id: String,
  pub title: String,
  /// Empty when not told.
  pub artist: String,
  pub album: Option<String>,
  pub seconds: Option<u32>,
  pub year: Option<u16>,
  pub kind: Option<Kind>,
  /// Small cover on an image server of YouTube, or empty.
  pub cover: String,
}

/// The first page of a radio.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Panel {
  /// The video the radio is about; `None` for the radio of a list.
  pub seed: Option<String>,
  /// Whether the song has lyrics; `None` when the page does not say.
  pub lyrics: Option<bool>,
  pub songs: Vec<Listed>,
}

/// The first page of a radio, every entry kept. An unknown structure gives an empty panel.
#[must_use]
pub fn parse_panel(doc: &Value) -> Panel {
  let panel = panel(doc);
  let songs = panel
    .and_then(|panel| panel.get("contents"))
    .and_then(Value::as_array)
    .map(|items| {
      items
        .iter()
        .take(MAX_ITEMS)
        .filter_map(|item| listed(panel_video(item)?))
        .collect()
    })
    .unwrap_or_default();
  Panel {
    seed: panel
      .and_then(|panel| panel.get("playlistId"))
      .and_then(Value::as_str)
      .and_then(|list| list.strip_prefix("RDAMVM"))
      .filter(|id| is_video_id(id))
      .map(str::to_string),
    lyrics: has_lyrics(doc),
    songs,
  }
}

/// The "Lyrics" tab is the second one: greyed out when the song has none.
fn has_lyrics(doc: &Value) -> Option<bool> {
  if lyrics_tab(doc).is_some() {
    return Some(true);
  }
  let tab = tabs(doc)?.get(1)?.get("tabRenderer")?;
  let lyrics = path(tab, &["endpoint", "browseEndpoint", "browseId"])
    .and_then(Value::as_str)
    .is_none_or(|id| id.starts_with("MPLY"));
  (lyrics && tab.get("unselectable").and_then(Value::as_bool) == Some(true)).then_some(false)
}

fn cut(text: &str) -> String {
  text.trim().chars().take(MAX_TEXT_CHARS).collect()
}

/// The cover of the video `id` at the size of a row, from the address YouTube gave: empty from another host.
#[must_use]
pub fn small_cover(id: &str, url: &str) -> String {
  let Ok(parsed) = Url::parse(url) else {
    return String::new();
  };
  let Some(host) = parsed.host_str().filter(|host| is_cover_host(host)) else {
    return String::new();
  };
  let small = if host.ends_with(".ytimg.com") && is_video_id(id) {
    // `default.jpg` has black bars.
    format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg")
  } else if host.ends_with(".googleusercontent.com") && parsed.query().is_none() {
    let base = url.split_once('=').map_or(url, |(base, _)| base);
    format!("{base}=w120-h120-l90-rj")
  } else {
    return String::new();
  };
  if small.len() > MAX_COVER_BYTES {
    String::new()
  } else {
    small
  }
}

fn listed(renderer: &Value) -> Option<Listed> {
  let id = video_id(renderer)?;
  let title = cut(&runs(renderer.get("title")).concat());
  if title.is_empty() {
    return None;
  }
  let byline = byline_of(renderer);
  let year = year_of(byline);
  Some(Listed {
    id: id.to_string(),
    title,
    artist: cut(&artist_of(byline)),
    album: album_of(byline).map(cut),
    seconds: u32::try_from(length_of(renderer))
      .ok()
      .filter(|seconds| *seconds > 0),
    year,
    kind: match video_type(renderer) {
      "MUSIC_VIDEO_TYPE_ATV" => Some(Kind::Audio),
      "MUSIC_VIDEO_TYPE_OMV" | "MUSIC_VIDEO_TYPE_OFFICIAL_SOURCE_MUSIC" => Some(Kind::Clip),
      "MUSIC_VIDEO_TYPE_UGC" => Some(Kind::Upload),
      _ => None,
    },
    cover: largest_thumbnail(renderer).map_or_else(String::new, |url| small_cover(id, &url)),
  })
}

/// The last part of the byline, only after a separator: an artist may be named like a year.
fn year_of(byline: Option<&Value>) -> Option<u16> {
  let parts = runs(byline);
  let [.., separator, year] = parts.as_slice() else {
    return None;
  };
  (separator.trim() == SEPARATOR && year.len() == 4 && year.bytes().all(|c| c.is_ascii_digit()))
    .then(|| year.parse().ok())
    .flatten()
    .filter(|year| (1900..=2100).contains(year))
}

fn byline_of(renderer: &Value) -> Option<&Value> {
  renderer
    .get("longBylineText")
    .or_else(|| renderer.get("shortBylineText"))
}

/// The artists, before the first separator.
fn artist_of(byline: Option<&Value>) -> String {
  let artist: String = runs(byline)
    .into_iter()
    .take_while(|text| text.trim() != SEPARATOR)
    .collect();
  strip_youtube_topic(artist.trim()).trim().to_string()
}

fn album_of(byline: Option<&Value>) -> Option<&str> {
  byline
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
    .filter(|album| !album.is_empty())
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
