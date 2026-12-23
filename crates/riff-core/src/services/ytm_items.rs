//! Tolerant reading of the YouTube Music rows and cards: search results, albums and playlists.
//!
//! The documents are untrusted: a bounded number of entries is read, at fixed paths, and every text is cut.

use super::ytm_radio::{SEPARATOR, is_token, is_video_id, parse_length, path};
use crate::util::{is_text_explicit, strip_youtube_topic};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::OnceLock;

/// Entries read per response.
const MAX_ITEMS: usize = 100;
/// Columns, runs, thumbnails or badges read per entry.
const MAX_PARTS: usize = 32;
/// Characters kept of a text.
const MAX_TEXT: usize = 300;
const MAX_ID_LEN: usize = 128;
const MAX_URL_LEN: usize = 2048;
/// Search tokens are longer than radio ones: 1052 characters seen for albums.
const MAX_TOKEN_LEN: usize = 4096;
/// A shorter search result is a jingle or a teaser.
const MIN_TRACK_SECONDS: i64 = 30;
const UNKNOWN_ARTIST: &str = "Unknown Artist";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YtmTrack {
  pub id: String,
  pub title: String,
  /// Empty when the row names none.
  pub artist: String,
  pub album: String,
  /// Seconds, 0 when unknown.
  pub duration: i64,
  /// Empty when the row has none.
  pub thumbnail: String,
  pub explicit: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YtmArtist {
  pub id: String,
  pub name: String,
  pub avatar: String,
  /// Monthly audience, 0 when unknown.
  pub fans: u64,
}

/// An album or a playlist. `id` is its browse id (`MPRE…` or `VL…`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YtmList {
  pub id: String,
  pub title: String,
  /// Author of a playlist.
  pub artist: String,
  pub year: String,
  pub cover: String,
  /// "Album", "Single", "EP" or "Playlist".
  pub release: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum YtmItem {
  Song(YtmTrack),
  Video(YtmTrack),
  Artist(YtmArtist),
  Album(YtmList),
  Playlist(YtmList),
}

/// One page of search results.
#[derive(Debug, Default)]
pub struct YtmSearchPage {
  pub top: Option<YtmItem>,
  pub items: Vec<YtmItem>,
  pub continuation: Option<String>,
}

/// An opened album or playlist: its header and its numbered tracks.
#[derive(Debug, Default)]
pub struct YtmCollection {
  pub title: String,
  pub artist: String,
  pub year: String,
  pub cover: String,
  pub tracks: Vec<(u32, YtmTrack)>,
}

impl YtmTrack {
  /// The track object of the search routes.
  #[must_use]
  pub fn to_json(&self) -> Value {
    let id = &self.id;
    json!({
      "id": id,
      "title": self.title,
      "artist": if self.artist.is_empty() { UNKNOWN_ARTIST } else { &self.artist },
      "album": self.album,
      "duration": self.duration,
      "thumbnail": if self.thumbnail.is_empty() {
        format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")
      } else {
        self.thumbnail.clone()
      },
      "url": format!("https://www.youtube.com/watch?v={id}"),
      "platform": "youtube",
      "isExplicit": self.explicit
    })
  }
}

impl YtmItem {
  #[must_use]
  pub fn id(&self) -> &str {
    match self {
      Self::Song(track) | Self::Video(track) => &track.id,
      Self::Artist(artist) => &artist.id,
      Self::Album(list) | Self::Playlist(list) => &list.id,
    }
  }

  #[must_use]
  pub fn to_json(&self) -> Value {
    let (kind, mut value) = match self {
      Self::Song(track) => ("song", track.to_json()),
      Self::Video(track) => ("video", track.to_json()),
      Self::Artist(artist) => (
        "artist",
        json!({ "id": artist.id, "name": artist.name, "avatar": artist.avatar, "fans": artist.fans }),
      ),
      Self::Album(list) => ("album", list_json(list)),
      Self::Playlist(list) => ("playlist", list_json(list)),
    };
    value["kind"] = Value::from(kind);
    value
  }

  fn is_too_short(&self) -> bool {
    matches!(self, Self::Song(t) | Self::Video(t) if t.duration > 0 && t.duration < MIN_TRACK_SECONDS)
  }
}

fn list_json(list: &YtmList) -> Value {
  json!({
    "id": list.id,
    "title": list.title,
    "artist": list.artist,
    "year": list.year,
    "cover": list.cover,
    "type": list.release
  })
}

#[must_use]
pub fn is_search_token(token: &str) -> bool {
  is_token(token, MAX_TOKEN_LEN)
}

fn is_browse_id(id: &str, prefix: &str) -> bool {
  id.len() <= MAX_ID_LEN
    && id.starts_with(prefix)
    && id
      .bytes()
      .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

/// Id of an album or a playlist that `browse` can open.
#[must_use]
pub fn is_collection_id(id: &str) -> bool {
  is_browse_id(id, "MPRE") || is_browse_id(id, "VL")
}

pub(super) fn upgrade_thumbnail(url: &str) -> String {
  static SIZE: OnceLock<Regex> = OnceLock::new();
  let size = SIZE.get_or_init(|| Regex::new(r"=w\d+-h\d+[^&]*$").expect("regex"));
  size.replace(url, "=w544-h544").into_owned()
}

pub(super) fn has_explicit_badge(badges: Option<&Value>) -> bool {
  entries(badges).any(|b| {
    let Some(badge) = b.get("musicInlineBadgeRenderer") else {
      return false;
    };
    let icon = path(badge, &["icon", "iconType"]).and_then(Value::as_str);
    let label = path(badge, &["accessibilityData", "accessibilityData", "label"])
      .and_then(Value::as_str)
      .unwrap_or("")
      .to_lowercase();
    icon == Some("MUSIC_EXPLICIT_BADGE")
      || label.contains("explicit")
      || label.contains("нецензурн")
      || label.contains("18+")
  })
}

fn entries(node: Option<&Value>) -> impl Iterator<Item = &Value> {
  node
    .and_then(Value::as_array)
    .into_iter()
    .flatten()
    .take(MAX_PARTS)
}

fn cut(text: &str, chars: usize) -> &str {
  text
    .char_indices()
    .nth(chars)
    .map_or(text, |(end, _)| &text[..end])
}

fn push_cut(out: &mut String, text: &str) {
  let room = MAX_TEXT.saturating_sub(out.chars().count());
  out.push_str(cut(text, room));
}

/// Joined `runs` of a text node.
fn text_of(node: Option<&Value>) -> String {
  let mut out = String::new();
  for run in entries(node.and_then(|n| n.get("runs"))) {
    push_cut(
      &mut out,
      run.get("text").and_then(Value::as_str).unwrap_or(""),
    );
  }
  out.trim().to_string()
}

fn page_type(endpoint: Option<&Value>) -> &str {
  endpoint
    .and_then(|e| {
      path(
        e,
        &[
          "browseEndpointContextSupportedConfigs",
          "browseEndpointContextMusicConfig",
          "pageType",
        ],
      )
    })
    .and_then(Value::as_str)
    .unwrap_or("")
}

fn video_type(watch: Option<&Value>) -> &str {
  watch
    .and_then(|w| {
      path(
        w,
        &[
          "watchEndpointMusicSupportedConfigs",
          "watchEndpointMusicConfig",
          "musicVideoType",
        ],
      )
    })
    .and_then(Value::as_str)
    .unwrap_or("")
}

/// Largest thumbnail (the last one) of a `musicThumbnailRenderer` holder; empty if unusable.
fn thumbnail_of(renderer: &Value) -> String {
  path(
    renderer,
    &[
      "thumbnail",
      "musicThumbnailRenderer",
      "thumbnail",
      "thumbnails",
    ],
  )
  .and_then(Value::as_array)
  .and_then(|all| all.last())
  .and_then(|t| t.get("url"))
  .and_then(Value::as_str)
  .filter(|url| url.len() <= MAX_URL_LEN && url.starts_with("https://"))
  .map(upgrade_thumbnail)
  .unwrap_or_default()
}

/// Part of a subtitle between two " • " runs.
#[derive(Default)]
struct Segment {
  text: String,
  is_artist: bool,
  album: Option<String>,
}

fn segments<'a>(columns: impl Iterator<Item = &'a Value>) -> Vec<Segment> {
  let mut out = Vec::new();
  let mut keep = |segment: &mut Segment| {
    let mut done = std::mem::take(segment);
    done.text = done.text.trim().to_string();
    if !done.text.is_empty() {
      out.push(done);
    }
  };
  for column in columns {
    let mut current = Segment::default();
    for run in entries(column.get("runs")) {
      let text = run.get("text").and_then(Value::as_str).unwrap_or("");
      if text.trim() == SEPARATOR {
        keep(&mut current);
        continue;
      }
      match page_type(path(run, &["navigationEndpoint", "browseEndpoint"])) {
        "MUSIC_PAGE_TYPE_ARTIST" | "MUSIC_PAGE_TYPE_USER_CHANNEL" => current.is_artist = true,
        "MUSIC_PAGE_TYPE_ALBUM" => current.album = Some(cut(text.trim(), MAX_TEXT).to_string()),
        _ => {}
      }
      push_cut(&mut current.text, text);
    }
    keep(&mut current);
  }
  out
}

fn is_type_word(text: &str) -> bool {
  [
    "Song", "Video", "Artist", "Album", "Single", "EP", "Playlist", "Profile", "Episode", "Podcast",
  ]
  .iter()
  .any(|word| text.eq_ignore_ascii_case(word))
}

/// "1.2B plays", "6 songs", "No views".
fn is_count(text: &str) -> bool {
  static COUNT: OnceLock<Regex> = OnceLock::new();
  COUNT
    .get_or_init(|| {
      Regex::new(r"(?i)^(no|[\d.,]+\s*[kmb]?)\s+(monthly\s+)?(plays?|views?|audience|songs?|tracks?|subscribers?|listeners?)$")
        .expect("regex")
    })
    .is_match(text)
}

/// "75.8M monthly audience" as a number.
fn audience(text: &str) -> Option<u64> {
  static AUDIENCE: OnceLock<Regex> = OnceLock::new();
  let found = AUDIENCE
    .get_or_init(|| {
      Regex::new(r"(?i)^([\d.,]+)\s*([kmb]?)\s+(monthly\s+)?(audience|subscribers?|listeners?)$")
        .expect("regex")
    })
    .captures(text)?;
  let number: f64 = found.get(1)?.as_str().replace(',', "").parse().ok()?;
  let unit = match found.get(2)?.as_str() {
    "k" | "K" => 1e3,
    "m" | "M" => 1e6,
    "b" | "B" => 1e9,
    _ => 1.0,
  };
  // Saturates on an absurd value.
  Some((number * unit).round() as u64)
}

fn is_year(text: &str) -> bool {
  text.len() == 4 && text.bytes().all(|c| c.is_ascii_digit())
}

/// The linked artist of a subtitle, else its first part that is nothing else.
fn credit(segments: &[Segment], has_year: bool) -> Option<String> {
  let linked = segments.iter().find(|segment| segment.is_artist);
  let found = linked.or_else(|| {
    segments
      .iter()
      .enumerate()
      .find(|(index, segment)| {
        let text = segment.text.as_str();
        segment.album.is_none()
          && !(*index == 0 && is_type_word(text))
          && parse_length(text) == 0
          && !is_count(text)
          && !(has_year && is_year(text))
      })
      .map(|(_, segment)| segment)
  })?;
  Some(strip_youtube_topic(&found.text).trim().to_string())
}

/// What a row and a card have in common.
struct Entry<'a> {
  title: String,
  subtitle: Vec<Segment>,
  /// `browseEndpoint` of the entry itself: an artist, album or playlist page.
  page: Option<&'a Value>,
  video_id: Option<&'a str>,
  video_type: &'a str,
  thumbnail: String,
  badge: bool,
}

/// `None` for what is not listed: podcasts, episodes, profiles, unplayable or unknown entries.
fn classify(entry: Entry<'_>, card_artist: &str) -> Option<YtmItem> {
  let Entry {
    title,
    subtitle,
    page,
    video_id,
    video_type,
    thumbnail,
    badge,
  } = entry;
  if title.is_empty() {
    return None;
  }
  let first = subtitle.first().map_or("", |s| s.text.as_str());

  let kind = page_type(page);
  if !kind.is_empty() {
    let id = page?.get("browseId")?.as_str()?;
    if kind == "MUSIC_PAGE_TYPE_ARTIST" {
      return is_browse_id(id, "UC").then(|| {
        YtmItem::Artist(YtmArtist {
          id: id.to_string(),
          name: title,
          avatar: thumbnail,
          fans: subtitle.iter().find_map(|s| audience(&s.text)).unwrap_or(0),
        })
      });
    }
    let (prefix, release) = match kind {
      "MUSIC_PAGE_TYPE_ALBUM" => (
        "MPRE",
        match first {
          "Single" => "Single",
          "EP" => "EP",
          _ => "Album",
        },
      ),
      "MUSIC_PAGE_TYPE_PLAYLIST" => ("VL", "Playlist"),
      _ => return None,
    };
    if !is_browse_id(id, prefix) {
      return None;
    }
    let is_playlist = release == "Playlist";
    let unknown = if is_playlist { "" } else { UNKNOWN_ARTIST };
    let list = YtmList {
      id: id.to_string(),
      title,
      artist: credit(&subtitle, true).unwrap_or_else(|| unknown.to_string()),
      year: subtitle
        .iter()
        .find(|s| !is_playlist && is_year(&s.text))
        .map(|s| s.text.clone())
        .unwrap_or_default(),
      cover: thumbnail,
      release,
    };
    return Some(if is_playlist {
      YtmItem::Playlist(list)
    } else {
      YtmItem::Album(list)
    });
  }

  let id = video_id.filter(|id| is_video_id(id))?;
  let is_song = match video_type {
    "MUSIC_VIDEO_TYPE_ATV" => true,
    "MUSIC_VIDEO_TYPE_PODCAST_EPISODE" => return None,
    "" if first == "Episode" => return None,
    "" => first != "Video",
    _ => false,
  };
  let album = subtitle
    .iter()
    .find_map(|s| s.album.clone())
    .unwrap_or_default();
  let track = YtmTrack {
    id: id.to_string(),
    artist: credit(&subtitle, false).unwrap_or_else(|| card_artist.to_string()),
    duration: subtitle
      .iter()
      .rev()
      .map(|s| parse_length(&s.text))
      .find(|seconds| *seconds > 0)
      .unwrap_or(0),
    explicit: badge || is_text_explicit(&title) || is_text_explicit(&album),
    title,
    album,
    thumbnail,
  };
  Some(if is_song {
    YtmItem::Song(track)
  } else {
    YtmItem::Video(track)
  })
}

/// Text node of the flex column `index` of a row.
fn column(row: &Value, index: usize) -> Option<&Value> {
  row
    .get("flexColumns")?
    .get(index)?
    .get("musicResponsiveListItemFlexColumnRenderer")?
    .get("text")
}

/// A `musicResponsiveListItemRenderer`.
fn parse_row(row: &Value, card_artist: &str) -> Option<YtmItem> {
  let play = path(
    row,
    &[
      "overlay",
      "musicItemThumbnailOverlayRenderer",
      "content",
      "musicPlayButtonRenderer",
      "playNavigationEndpoint",
      "watchEndpoint",
    ],
  );
  let video_id = path(row, &["playlistItemData", "videoId"])
    .or_else(|| play?.get("videoId"))
    .and_then(Value::as_str);
  classify(
    Entry {
      title: text_of(column(row, 0)),
      subtitle: segments((1..5).filter_map(|index| column(row, index))),
      page: path(row, &["navigationEndpoint", "browseEndpoint"]),
      video_id,
      video_type: video_type(play),
      thumbnail: thumbnail_of(row),
      badge: has_explicit_badge(row.get("badges")),
    },
    card_artist,
  )
}

/// The `musicCardShelfRenderer` of the top result.
fn parse_card(card: &Value) -> Option<YtmItem> {
  let title = card.get("title");
  let target = title
    .and_then(|t| t.get("runs")?.get(0)?.get("navigationEndpoint"))
    .or_else(|| card.get("onTap"));
  let watch = target.and_then(|t| t.get("watchEndpoint"));
  classify(
    Entry {
      title: text_of(title),
      subtitle: segments(card.get("subtitle").into_iter()),
      page: target.and_then(|t| t.get("browseEndpoint")),
      video_id: watch.and_then(|w| w.get("videoId")?.as_str()),
      video_type: video_type(watch),
      thumbnail: thumbnail_of(card),
      badge: has_explicit_badge(card.get("subtitleBadges")),
    },
    "",
  )
}

/// Rows of a response, within its budget and without the same id twice.
struct Rows {
  budget: usize,
  seen: HashSet<String>,
  items: Vec<YtmItem>,
}

impl Rows {
  fn read(&mut self, contents: Option<&Value>, card_artist: &str) {
    for entry in contents.and_then(Value::as_array).into_iter().flatten() {
      if self.budget == 0 {
        return;
      }
      self.budget -= 1;
      if let Some(item) = entry
        .get("musicResponsiveListItemRenderer")
        .and_then(|row| parse_row(row, card_artist))
        && !item.is_too_short()
        && self.seen.insert(item.id().to_string())
      {
        self.items.push(item);
      }
    }
  }
}

fn token_of(shelf: &Value) -> Option<String> {
  shelf
    .get("continuations")?
    .get(0)?
    .get("nextContinuationData")?
    .get("continuation")?
    .as_str()
    .filter(|token| is_search_token(token))
    .map(str::to_string)
}

/// First page (any filter) or continuation of a search. An unknown structure gives an empty page.
#[must_use]
pub fn parse_search(doc: &Value) -> YtmSearchPage {
  let mut page = YtmSearchPage::default();
  let mut rows = Rows {
    budget: MAX_ITEMS,
    seen: HashSet::new(),
    items: Vec::new(),
  };
  if let Some(shelf) = path(doc, &["continuationContents", "musicShelfContinuation"]) {
    rows.read(shelf.get("contents"), "");
    page.continuation = token_of(shelf);
  }
  let sections = path(doc, &["contents", "tabbedSearchResultsRenderer", "tabs"])
    .and_then(|tabs| tabs.get(0))
    .and_then(|tab| {
      path(
        tab,
        &["tabRenderer", "content", "sectionListRenderer", "contents"],
      )
    })
    .and_then(Value::as_array);
  for section in sections.into_iter().flatten().take(MAX_ITEMS) {
    if let Some(card) = section.get("musicCardShelfRenderer") {
      page.top = parse_card(card).filter(|item| !item.is_too_short());
      let artist = match &page.top {
        Some(YtmItem::Artist(artist)) => artist.name.as_str(),
        _ => "",
      };
      rows.read(card.get("contents"), artist);
    }
    if let Some(section) = section.get("itemSectionRenderer") {
      rows.read(section.get("contents"), "");
    }
    if let Some(shelf) = section.get("musicShelfRenderer") {
      rows.read(shelf.get("contents"), "");
      page.continuation = token_of(shelf);
    }
  }
  page.items = rows.items;
  page
}

/// `browse` of an album or a playlist, first page. Every track is kept, short interludes included.
#[must_use]
pub fn parse_browse(doc: &Value) -> YtmCollection {
  let mut out = YtmCollection::default();
  let Some(columns) = path(doc, &["contents", "twoColumnBrowseResultsRenderer"]) else {
    return out;
  };
  let header = columns
    .get("tabs")
    .and_then(|tabs| tabs.get(0))
    .and_then(|tab| {
      path(
        tab,
        &["tabRenderer", "content", "sectionListRenderer", "contents"],
      )
    })
    .and_then(|sections| sections.get(0))
    .and_then(|section| section.get("musicResponsiveHeaderRenderer"));
  if let Some(header) = header {
    out.title = text_of(header.get("title"));
    // Artist of an album, author of a playlist.
    out.artist = text_of(header.get("straplineTextOne"));
    if out.artist.is_empty() {
      let author = path(
        header,
        &["facepile", "avatarStackViewModel", "text", "content"],
      )
      .and_then(Value::as_str)
      .unwrap_or("");
      out.artist = cut(author.trim(), MAX_TEXT).to_string();
    }
    out.year = segments(header.get("subtitle").into_iter())
      .into_iter()
      .map(|s| s.text)
      .find(|text| is_year(text))
      .unwrap_or_default();
    out.cover = thumbnail_of(header);
  }

  let shelf = path(
    columns,
    &["secondaryContents", "sectionListRenderer", "contents"],
  )
  .and_then(|sections| {
    entries(Some(sections)).find_map(|section| {
      section
        .get("musicShelfRenderer")
        .or_else(|| section.get("musicPlaylistShelfRenderer"))
    })
  })
  .and_then(|shelf| shelf.get("contents"))
  .and_then(Value::as_array);
  for (position, entry) in (1..).zip(shelf.into_iter().flatten().take(MAX_ITEMS)) {
    let Some(row) = entry.get("musicResponsiveListItemRenderer") else {
      continue;
    };
    let Some(YtmItem::Song(mut track) | YtmItem::Video(mut track)) = parse_row(row, "") else {
      continue;
    };
    let length = text_of(row.get("fixedColumns").and_then(|columns| {
      columns
        .get(0)?
        .get("musicResponsiveListItemFixedColumnRenderer")?
        .get("text")
    }));
    if parse_length(&length) > 0 {
      track.duration = parse_length(&length);
    }
    let number = text_of(row.get("index")).parse().unwrap_or(position);
    out.tracks.push((number, track));
  }
  out
}
