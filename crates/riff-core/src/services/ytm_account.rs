//! Tolerant parsing of the YouTube Music answers read by the account page (`riff-app`, `system/ytm_page`).
//!
//! Pure: no request leaves from here. Every document comes from a web page, so it is hostile: bounded, never
//! indexed, and any doubt about the liked list makes it incomplete (the caller then only adds, never removes).

use super::ytm_radio::{SEPARATOR, is_video_id, largest_thumbnail, parse_length, path, runs};
use crate::util::strip_youtube_topic;
use serde_json::{Value, json};
use std::collections::HashSet;

/// Songs of the "Song mixes" row kept.
const MAX_MIX_SONGS: usize = 50;
/// A song row shorter than this is not "Song mixes".
const MIN_MIX_SONGS: usize = 8;
const MAX_HISTORY: usize = 500;
/// Shelves of the history page, one per period.
const MAX_HISTORY_SHELVES: usize = 60;
const MAX_LIKED: usize = 5_000;
/// From this many songs on, YouTube itself may cut the list: never complete.
const COMPLETE_LIMIT: usize = 4_900;
const MAX_LIKED_PAGES: usize = 60;
/// Rows looked at in one shelf.
const MAX_ROWS: usize = 1_000;
const DEFAULT_SECONDS: i64 = 180;
const ROW: &str = "musicResponsiveListItemRenderer";

/// Rating of a song on YouTube.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rating {
  Liked,
  Disliked,
  Neutral,
}

/// Song row: a track object (`track_json` shape) and its rating, if the row gives one.
#[derive(Debug, Clone, PartialEq)]
pub struct RatedTrack {
  pub track: Value,
  pub rating: Option<Rating>,
}

/// The answer is not the page that was asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("unexpected YouTube Music page")]
pub struct UnexpectedPage;

fn column(row: &Value, index: usize) -> Option<&Value> {
  row
    .get("flexColumns")?
    .get(index)?
    .get("musicResponsiveListItemFlexColumnRenderer")?
    .get("text")
}

fn rating_of(row: &Value) -> Option<Rating> {
  let buttons = path(row, &["menu", "menuRenderer", "topLevelButtons"])?.as_array()?;
  let status = buttons
    .iter()
    .find_map(|button| path(button, &["likeButtonRenderer", "likeStatus"])?.as_str())?;
  match status {
    "LIKE" => Some(Rating::Liked),
    "DISLIKE" => Some(Rating::Disliked),
    "INDIFFERENT" => Some(Rating::Neutral),
    _ => None,
  }
}

fn row_id(row: &Value) -> Option<&str> {
  path(row, &["playlistItemData", "videoId"])
    .or_else(|| {
      column(row, 0)?
        .get("runs")?
        .get(0)?
        .get("navigationEndpoint")?
        .get("watchEndpoint")?
        .get("videoId")
    })
    .and_then(Value::as_str)
    .filter(|id| is_video_id(id))
}

fn album_of(row: &Value) -> Option<String> {
  let page_type = [
    "navigationEndpoint",
    "browseEndpoint",
    "browseEndpointContextSupportedConfigs",
    "browseEndpointContextMusicConfig",
    "pageType",
  ];
  (1..4)
    .filter_map(|index| column(row, index)?.get("runs")?.as_array())
    .flatten()
    .find(|run| path(run, &page_type).and_then(Value::as_str) == Some("MUSIC_PAGE_TYPE_ALBUM"))
    .and_then(|run| run.get("text")?.as_str())
    .map(|album| album.trim().to_string())
    .filter(|album| !album.is_empty())
}

fn parse_row(row: &Value) -> Option<RatedTrack> {
  let id = row_id(row)?;
  let title = runs(column(row, 0)).concat().trim().to_string();
  if title.is_empty() {
    return None;
  }
  let artist: String = runs(column(row, 1))
    .into_iter()
    .take_while(|text| text.trim() != SEPARATOR)
    .collect();
  let artist = strip_youtube_topic(artist.trim()).trim().to_string();
  let seconds = row
    .get("fixedColumns")
    .and_then(|columns| columns.get(0))
    .and_then(|column| {
      path(
        column,
        &["musicResponsiveListItemFixedColumnRenderer", "text"],
      )
    })
    .map_or(0, |text| parse_length(&runs(Some(text)).concat()));
  let mut track = json!({
    "id": id,
    "title": title,
    "artist": if artist.is_empty() { "Unknown Artist" } else { artist.as_str() },
    "duration": if seconds > 0 { seconds } else { DEFAULT_SECONDS },
    "thumbnail": path(row, &["thumbnail", "musicThumbnailRenderer"])
      .and_then(largest_thumbnail)
      .filter(|url| url.starts_with("https://"))
      .unwrap_or_else(|| format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")),
    "url": format!("https://www.youtube.com/watch?v={id}"),
    "platform": "ytmusic"
  });
  if let (Some(album), Some(map)) = (album_of(row), track.as_object_mut()) {
    map.insert("album".to_string(), Value::String(album));
  }
  Some(RatedTrack {
    track,
    rating: rating_of(row),
  })
}

fn sections<'a>(doc: &'a Value, root: &[&str]) -> Option<&'a Vec<Value>> {
  path(doc, root)?
    .get("sectionListRenderer")?
    .get("contents")?
    .as_array()
}

/// Sections of a page with one column of tabs (home, history).
fn tab_sections(doc: &Value) -> Result<&Vec<Value>, UnexpectedPage> {
  path(
    doc,
    &["contents", "singleColumnBrowseResultsRenderer", "tabs"],
  )
  .and_then(|tabs| tabs.get(0))
  .and_then(|tab| sections(tab, &["tabRenderer", "content"]))
  .ok_or(UnexpectedPage)
}

/// Songs of the "Song mixes" row: the first carousel of the home page made of song rows only. Its title depends on
/// the language of the account, so it is not read. Empty if there is no such row.
///
/// # Errors
/// [`UnexpectedPage`] if `doc` is not the home page.
pub fn parse_song_mixes(doc: &Value) -> Result<Vec<RatedTrack>, UnexpectedPage> {
  let songs = tab_sections(doc)?
    .iter()
    .filter_map(|section| path(section, &["musicCarouselShelfRenderer", "contents"])?.as_array())
    .find(|items| items.len() >= MIN_MIX_SONGS && items.iter().all(|item| item.get(ROW).is_some()));
  Ok(
    songs
      .into_iter()
      .flatten()
      .take(MAX_MIX_SONGS)
      .filter_map(|item| parse_row(item.get(ROW)?))
      .collect(),
  )
}

/// The shelves of the history, one per period, most recent first. A shelf lists a video once; the same video may come
/// back in another one. Their titles depend on the language of the account, so they are not read.
///
/// # Errors
/// [`UnexpectedPage`] if `doc` is not the history page.
pub fn parse_history(doc: &Value) -> Result<Vec<Vec<RatedTrack>>, UnexpectedPage> {
  let (mut rows, mut kept) = (MAX_ROWS, MAX_HISTORY);
  Ok(
    tab_sections(doc)?
      .iter()
      .filter_map(|section| path(section, &["musicShelfRenderer", "contents"])?.as_array())
      .take(MAX_HISTORY_SHELVES)
      .map(|items| {
        let mut seen = HashSet::new();
        let songs: Vec<RatedTrack> = items
          .iter()
          .take(rows)
          .filter_map(|item| parse_row(item.get(ROW)?))
          .filter(|song| {
            song
              .track
              .get("id")
              .and_then(Value::as_str)
              .is_some_and(|id| seen.insert(id.to_string()))
          })
          .take(kept)
          .collect();
        rows = rows.saturating_sub(items.len());
        kept -= songs.len();
        songs
      })
      .filter(|songs| !songs.is_empty())
      .collect(),
  )
}

/// Liked songs, in the order of YouTube.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LikedList {
  pub items: Vec<Value>,
  /// Every row was understood and no bound was reached. An empty list is never complete.
  pub complete: bool,
}

/// Reads the liked list one page after the other.
#[derive(Debug, Default)]
pub struct LikedReader {
  items: Vec<Value>,
  seen: HashSet<String>,
  tokens: HashSet<String>,
  pages: usize,
  doubt: bool,
}

impl LikedReader {
  /// Adds a page. Returns the token of the next one, `None` at the end of the list or at a bound.
  ///
  /// # Errors
  /// [`UnexpectedPage`]: nothing of the read may be used.
  pub fn page(&mut self, doc: &Value) -> Result<Option<String>, UnexpectedPage> {
    let rows = if self.pages == 0 {
      first_rows(doc)?
    } else {
      Some(next_rows(doc)?)
    };
    self.pages += 1;
    let mut next = None;
    for item in rows.into_iter().flatten().take(MAX_ROWS) {
      if let Some(row) = item.get(ROW) {
        match parse_row(row) {
          // The row of a song just unliked can linger in the list.
          Some(song) if matches!(song.rating, Some(Rating::Disliked | Rating::Neutral)) => {
            self.doubt = true;
          }
          Some(song) => self.push(song.track),
          None => self.doubt = true,
        }
      } else if let Some(token) = path(
        item,
        &[
          "continuationItemRenderer",
          "continuationEndpoint",
          "continuationCommand",
          "token",
        ],
      ) {
        next = token
          .as_str()
          .filter(|token| is_page_token(token))
          .map(str::to_string);
        self.doubt |= next.is_none();
      } else {
        self.doubt = true;
      }
    }
    let Some(token) = next else { return Ok(None) };
    if self.items.len() >= MAX_LIKED
      || self.pages >= MAX_LIKED_PAGES
      || !self.tokens.insert(token.clone())
    {
      self.doubt = true;
      return Ok(None);
    }
    Ok(Some(token))
  }

  fn push(&mut self, track: Value) {
    if let Some(id) = track.get("id").and_then(Value::as_str)
      && self.seen.insert(id.to_string())
    {
      self.items.push(track);
    }
  }

  /// `ended`: the last page was read (not stopped early by the caller).
  #[must_use]
  pub fn finish(mut self, ended: bool) -> LikedList {
    if self.items.len() > MAX_LIKED {
      self.items.truncate(MAX_LIKED);
      self.doubt = true;
    }
    LikedList {
      complete: ended && !self.doubt && (1..COMPLETE_LIMIT).contains(&self.items.len()),
      items: self.items,
    }
  }
}

/// Continuation tokens of a list are longer than those of a radio.
fn is_page_token(token: &str) -> bool {
  token.len() <= 16 * 1024
    && !token.is_empty()
    && token
      .bytes()
      .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'%' | b'=' | b'-'))
}

/// Rows of the first page; `None` for a list YouTube shows as empty.
fn first_rows(doc: &Value) -> Result<Option<&Vec<Value>>, UnexpectedPage> {
  let shelf = sections(
    doc,
    &[
      "contents",
      "twoColumnBrowseResultsRenderer",
      "secondaryContents",
    ],
  )
  .into_iter()
  .flatten()
  .find_map(|section| section.get("musicPlaylistShelfRenderer"))
  .ok_or(UnexpectedPage)?;
  match shelf.get("contents") {
    Some(rows) => rows.as_array().map(Some).ok_or(UnexpectedPage),
    None => Ok(None),
  }
}

fn next_rows(doc: &Value) -> Result<&Vec<Value>, UnexpectedPage> {
  doc
    .get("onResponseReceivedActions")
    .and_then(Value::as_array)
    .into_iter()
    .flatten()
    .find_map(|action| {
      path(
        action,
        &["appendContinuationItemsAction", "continuationItems"],
      )?
      .as_array()
    })
    .ok_or(UnexpectedPage)
}

#[cfg(test)]
#[path = "ytm_account_tests.rs"]
mod tests;
