//! YouTube Music lyrics: anonymous InnerTube `next` then `browse`, tolerant parsing of both responses.

use super::search::ytm_post;
use super::ytm_radio::{client_context, is_token, path};
use crate::core::Core;
use serde_json::{Value, json};

const NEXT_URL: &str = "https://music.youtube.com/youtubei/v1/next?prettyPrint=false";
const BROWSE_URL: &str = "https://music.youtube.com/youtubei/v1/browse?prettyPrint=false";
/// Only the Android app is answered with timed lyrics.
const ANDROID_CLIENT_VERSION: &str = "7.21.50";
const REQUEST_TIMEOUT_MS: u64 = 4_000;
const MAX_TABS: usize = 8;
const MAX_BROWSE_ID_LEN: usize = 128;
const MAX_LINES: usize = 1000;
const MAX_LINE_CHARS: usize = 500;
const MAX_SOURCE_CHARS: usize = 40;
/// From 100 minutes on a time does not fit `[mm:ss.cc]`.
const TIME_LIMIT_MS: u64 = 100 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YtmLyrics {
  /// LRC if `synced`, plain text otherwise.
  pub text: String,
  pub synced: bool,
  /// Provider named by YouTube Music.
  pub source: Option<String>,
}

/// YouTube Music could not be asked.
pub(super) struct Unreachable;

#[must_use]
pub fn next_body(video_id: &str) -> Value {
  json!({ "context": client_context(), "videoId": video_id, "isAudioOnly": true })
}

#[must_use]
pub fn browse_body(browse_id: &str) -> Value {
  json!({
    "context": {
      "client": {
        "clientName": "ANDROID_MUSIC",
        "clientVersion": ANDROID_CLIENT_VERSION,
        "hl": "en",
        "gl": "US"
      }
    },
    "browseId": browse_id
  })
}

/// Page of the "Lyrics" tab in a `next` response. `None` if the song has no lyrics.
#[must_use]
pub fn lyrics_tab(doc: &Value) -> Option<&str> {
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
  .as_array()?
  .iter()
  .take(MAX_TABS)
  .filter_map(|tab| tab.get("tabRenderer"))
  .filter(|tab| tab.get("unselectable").and_then(Value::as_bool) != Some(true))
  .filter_map(|tab| path(tab, &["endpoint", "browseEndpoint", "browseId"])?.as_str())
  .find(|id| id.starts_with("MPLY") && is_token(id, MAX_BROWSE_ID_LEN))
}

/// No bracket or line break left: a text cannot forge a line or a word timing.
fn clean_text(text: &str, max_chars: usize) -> String {
  text
    .chars()
    .take(max_chars)
    .map(|c| match c {
      '[' | '<' => '(',
      ']' | '>' => ')',
      '\u{2028}' | '\u{2029}' => ' ',
      c if c.is_control() => ' ',
      c => c,
    })
    .collect::<String>()
    .trim()
    .to_string()
}

fn start_millis(line: &Value) -> Option<u64> {
  path(line, &["cueRange", "startTimeMilliseconds"])?
    .as_str()?
    .parse()
    .ok()
    .filter(|millis| *millis < TIME_LIMIT_MS)
}

/// Lyrics of a `browse` response of the Android client.
#[must_use]
pub fn parse_lyrics(doc: &Value) -> Option<YtmLyrics> {
  let data = path(
    doc,
    &[
      "contents",
      "elementRenderer",
      "newElement",
      "type",
      "componentType",
      "model",
      "timedLyricsModel",
      "lyricsData",
    ],
  )?;
  let lines: Vec<(String, Option<u64>)> = data
    .get("timedLyricsData")?
    .as_array()?
    .iter()
    .take(MAX_LINES)
    .map(|line| {
      let text = line.get("lyricLine").and_then(Value::as_str).unwrap_or("");
      (clean_text(text, MAX_LINE_CHARS), start_millis(line))
    })
    .collect();
  if lines
    .iter()
    .all(|(text, _)| text.is_empty() || text.contains('\u{FFFD}'))
  {
    return None;
  }
  let synced = lines.iter().all(|(_, time)| time.is_some());
  let text = lines
    .into_iter()
    .map(|(text, time)| match time {
      Some(ms) if synced => format!(
        "[{:02}:{:02}.{:02}]{text}",
        ms / 60_000,
        ms / 1000 % 60,
        ms % 1000 / 10
      ),
      _ => text,
    })
    .collect::<Vec<_>>()
    .join("\n");
  let source = data
    .get("sourceMessage")
    .and_then(Value::as_str)
    .map(|message| message.strip_prefix("Source:").unwrap_or(message).trim())
    .map(|name| clean_text(name, MAX_SOURCE_CHARS))
    .filter(|name| !name.is_empty());
  Some(YtmLyrics {
    text,
    synced,
    source,
  })
}

/// `Ok(None)`: YouTube Music answered and has no lyrics for this video.
pub(super) async fn fetch(core: &Core, video_id: &str) -> Result<Option<YtmLyrics>, Unreachable> {
  let next = ytm_post(core, NEXT_URL, &next_body(video_id), REQUEST_TIMEOUT_MS, 0)
    .await
    .map_err(|_| Unreachable)?;
  let Some(browse_id) = lyrics_tab(&next) else {
    return Ok(None);
  };
  let page = ytm_post(
    core,
    BROWSE_URL,
    &browse_body(browse_id),
    REQUEST_TIMEOUT_MS,
    0,
  )
  .await
  .map_err(|_| Unreachable)?;
  Ok(parse_lyrics(&page))
}
