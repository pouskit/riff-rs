//! Tolerant reading of the YouTube Music rows and cards: search results, artists, albums and playlists.
//!
//! The documents are untrusted: a bounded number of entries is read, at fixed paths, and every text is cut.

use super::ytm_radio::{SEPARATOR, is_token, is_video_id, parse_length, path};
use crate::util::{is_text_explicit, strip_youtube_topic};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::OnceLock;

/// Entries read per response.
/// Ideas kept from a suggestion answer, and characters of each.
const MAX_SUGGESTIONS: usize = 5;
const MAX_SUGGESTION: usize = 100;
const MAX_ITEMS: usize = 100;
/// Columns, runs, thumbnails or badges read per entry.
const MAX_PARTS: usize = 32;
/// Characters kept of a text.
const MAX_TEXT: usize = 300;
const MAX_ID_LEN: usize = 128;
const MAX_URL_LEN: usize = 2048;
/// Search tokens are longer than radio ones: 1052 characters seen for albums.
const MAX_TOKEN_LEN: usize = 4096;
/// Shelves read on an artist page.
const MAX_SHELVES: usize = 20;
/// Characters kept of a biography.
const MAX_BIO: usize = 5000;
/// Suffix of a square avatar of 544 pixels.
const AVATAR_SIZE: &str = "=w544-h544-p-l90-rj";
/// The page of an artist lists its banner up to 1080 x 450; the server has it larger.
const BANNER_SIZE: &str = "=w1920-h800-p-l90-rj";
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
  /// Token of the next tracks.
  pub continuation: Option<String>,
}

/// Where the rest of a shelf of an artist is listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YtmMore {
  /// Browse id, `MPAD…`.
  pub id: String,
  pub params: String,
}

/// The page of an artist: its header and what its shelves list, without the same id twice.
#[derive(Debug, Default)]
pub struct YtmArtistPage {
  pub name: String,
  pub bio: String,
  /// Largest picture of the header.
  pub banner: String,
  /// The same picture, square.
  pub avatar: String,
  /// Monthly audience, 0 when unknown.
  pub fans: u64,
  /// `RDEM…` list of the radio of the artist, empty when unknown.
  pub radio_id: String,
  /// `VL…` list of all the songs, empty when unknown.
  pub songs_id: String,
  pub tracks: Vec<YtmTrack>,
  pub albums: Vec<YtmList>,
  pub singles: Vec<YtmList>,
  /// Videos, then live performances.
  pub videos: Vec<YtmTrack>,
  pub playlists: Vec<YtmList>,
  pub related: Vec<YtmArtist>,
  pub albums_more: Option<YtmMore>,
  pub singles_more: Option<YtmMore>,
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
      Self::Artist(artist) => ("artist", artist.to_json()),
      Self::Album(list) => ("album", list.to_json()),
      Self::Playlist(list) => ("playlist", list.to_json()),
    };
    value["kind"] = Value::from(kind);
    value
  }

  fn is_too_short(&self) -> bool {
    matches!(self, Self::Song(t) | Self::Video(t) if t.duration > 0 && t.duration < MIN_TRACK_SECONDS)
  }
}

impl YtmArtist {
  #[must_use]
  pub fn to_json(&self) -> Value {
    json!({ "id": self.id, "name": self.name, "avatar": self.avatar, "fans": self.fans })
  }
}

impl YtmList {
  #[must_use]
  pub fn to_json(&self) -> Value {
    json!({
      "id": self.id,
      "title": self.title,
      "artist": self.artist,
      "year": self.year,
      "cover": self.cover,
      "type": self.release
    })
  }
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

/// Id of the page of an artist.
#[must_use]
pub fn is_artist_id(id: &str) -> bool {
  is_browse_id(id, "UC")
}

/// Id of the whole list of albums or singles of an artist.
#[must_use]
pub fn is_releases_id(id: &str) -> bool {
  is_browse_id(id, "MPAD")
}

/// Id of the radio list of an artist.
#[must_use]
pub fn is_radio_id(id: &str) -> bool {
  is_browse_id(id, "RDEM")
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
    .and_then(|(end, _)| text.split_at_checked(end))
    .map_or(text, |(head, _)| head)
}

fn push_cut(out: &mut String, text: &str) {
  let room = MAX_TEXT.saturating_sub(out.chars().count());
  out.push_str(cut(text, room));
}

/// Ideas of a `get_search_suggestions` answer: [`MAX_SUGGESTIONS`] at most, each cut to [`MAX_SUGGESTION`]
/// characters, without repeats nor the typed text itself.
#[must_use]
pub fn parse_suggestions(doc: &Value, typed: &str) -> Vec<String> {
  let mut seen = HashSet::from([typed.to_lowercase()]);
  entries(doc.get("contents"))
    .flat_map(|section| {
      entries(path(
        section,
        &["searchSuggestionsSectionRenderer", "contents"],
      ))
    })
    .filter_map(|entry| {
      let text = text_of(path(entry, &["searchSuggestionRenderer", "suggestion"]));
      let text = cut(&text, MAX_SUGGESTION).trim();
      (!text.is_empty() && seen.insert(text.to_lowercase())).then(|| text.to_string())
    })
    .take(MAX_SUGGESTIONS)
    .collect()
}

/// Joined `runs` of a text node.
pub(super) fn text_of(node: Option<&Value>) -> String {
  let mut out = String::new();
  for run in entries(node.and_then(|n| n.get("runs"))) {
    push_cut(
      &mut out,
      run.get("text").and_then(Value::as_str).unwrap_or(""),
    );
  }
  out.trim().to_string()
}

/// Joined `runs` of a biography.
fn long_text_of(node: Option<&Value>) -> String {
  let mut out = String::new();
  let mut room = MAX_BIO;
  for run in entries(node.and_then(|n| n.get("runs"))) {
    let text = cut(run.get("text").and_then(Value::as_str).unwrap_or(""), room);
    room -= text.chars().count();
    out.push_str(text);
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

/// Address of the largest picture (the last one) of a node holding a `musicThumbnailRenderer`; empty if unusable.
fn picture_of(node: Option<&Value>) -> &str {
  node
    .and_then(|n| path(n, &["musicThumbnailRenderer", "thumbnail", "thumbnails"]))
    .and_then(Value::as_array)
    .and_then(|all| all.last())
    .and_then(|t| t.get("url"))
    .and_then(Value::as_str)
    .filter(|url| url.len() <= MAX_URL_LEN && url.starts_with("https://"))
    .unwrap_or_default()
}

/// Square cover of a row, a card or a header.
fn thumbnail_of(renderer: &Value) -> String {
  upgrade_thumbnail(picture_of(
    renderer
      .get("thumbnail")
      .or_else(|| renderer.get("thumbnailRenderer")),
  ))
}

/// The picture of an artist at `wanted` ([`AVATAR_SIZE`], a square, or [`BANNER_SIZE`]), from the address of its banner.
fn at_size(banner: &str, wanted: &str) -> String {
  static SIZE: OnceLock<Regex> = OnceLock::new();
  let size = SIZE.get_or_init(|| Regex::new(r"=w\d+-h\d+[^&]*$").expect("regex"));
  size.replace(banner, wanted).into_owned()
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
    let unknown = match card_artist {
      _ if is_playlist => "",
      "" => UNKNOWN_ARTIST,
      name => name,
    };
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
pub(super) fn parse_row(row: &Value, card_artist: &str) -> Option<YtmItem> {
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

/// A `musicTwoRowItemRenderer` of a shelf or a grid.
pub(super) fn parse_two_row(card: &Value, card_artist: &str) -> Option<YtmItem> {
  let watch = path(card, &["navigationEndpoint", "watchEndpoint"]);
  classify(
    Entry {
      title: text_of(card.get("title")),
      subtitle: segments(card.get("subtitle").into_iter()),
      page: path(card, &["navigationEndpoint", "browseEndpoint"]),
      video_id: watch.and_then(|w| w.get("videoId")?.as_str()),
      video_type: video_type(watch),
      thumbnail: thumbnail_of(card),
      badge: has_explicit_badge(card.get("subtitleBadges")),
    },
    card_artist,
  )
}

/// A row of an opened album or playlist, with the length of its own column.
fn shelf_track(row: &Value) -> Option<YtmTrack> {
  let (YtmItem::Song(mut track) | YtmItem::Video(mut track)) = parse_row(row, "")? else {
    return None;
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
  Some(track)
}

/// Token of the tracks that follow, held by the last entry of a list.
fn next_tracks_token(entries: &[Value]) -> Option<String> {
  path(
    entries.last()?,
    &[
      "continuationItemRenderer",
      "continuationEndpoint",
      "continuationCommand",
      "token",
    ],
  )?
  .as_str()
  .filter(|token| is_search_token(token))
  .map(str::to_string)
}

/// The sections of the first tab of a one column page.
pub(super) fn single_column(doc: &Value) -> Option<&Vec<Value>> {
  path(
    doc,
    &["contents", "singleColumnBrowseResultsRenderer", "tabs"],
  )
  .and_then(|tabs| tabs.get(0))
  .and_then(|tab| {
    path(
      tab,
      &["tabRenderer", "content", "sectionListRenderer", "contents"],
    )
  })
  .and_then(Value::as_array)
}

/// The "More" button of a shelf, when it opens a list of releases.
fn more_of(header: Option<&Value>) -> Option<YtmMore> {
  let endpoint = path(
    header?,
    &[
      "moreContentButton",
      "buttonRenderer",
      "navigationEndpoint",
      "browseEndpoint",
    ],
  )?;
  let id = endpoint.get("browseId")?.as_str()?;
  let params = endpoint.get("params")?.as_str()?;
  (is_releases_id(id) && is_search_token(params)).then(|| YtmMore {
    id: id.to_string(),
    params: params.to_string(),
  })
}

/// Fills `page` with the cards of a carousel: what each one is decides where it goes.
fn read_carousel(shelf: &Value, seen: &mut HashSet<String>, page: &mut YtmArtistPage) {
  let header = path(shelf, &["header", "musicCarouselShelfBasicHeaderRenderer"]);
  let singles = text_of(header.and_then(|h| h.get("title"))).starts_with("Single");
  if let Some(more) = more_of(header) {
    if singles {
      page.singles_more = Some(more);
    } else {
      page.albums_more = Some(more);
    }
  }
  let cards = shelf.get("contents").and_then(Value::as_array);
  for card in cards.into_iter().flatten().take(MAX_ITEMS) {
    let Some(item) = card
      .get("musicTwoRowItemRenderer")
      .and_then(|card| parse_two_row(card, &page.name))
    else {
      continue;
    };
    if !seen.insert(item.id().to_string()) {
      continue;
    }
    match item {
      YtmItem::Album(mut list) if singles => {
        if list.release == "Album" {
          list.release = "Single";
        }
        page.singles.push(list);
      }
      YtmItem::Album(list) => page.albums.push(list),
      YtmItem::Playlist(list) => page.playlists.push(list),
      YtmItem::Artist(artist) => page.related.push(artist),
      YtmItem::Song(track) | YtmItem::Video(track) => page.videos.push(track),
    }
  }
}

/// `browse` of an artist. `None` when the document is not the page of one.
#[must_use]
pub fn parse_artist(doc: &Value) -> Option<YtmArtistPage> {
  let header = doc.get("header")?;
  let header = header
    .get("musicImmersiveHeaderRenderer")
    .or_else(|| header.get("musicVisualHeaderRenderer"))?;
  let banner = picture_of(header.get("thumbnail"));
  let mut page = YtmArtistPage {
    name: text_of(header.get("title")),
    bio: long_text_of(header.get("description")),
    banner: at_size(banner, BANNER_SIZE),
    avatar: at_size(banner, AVATAR_SIZE),
    fans: audience(&text_of(header.get("monthlyListenerCount"))).unwrap_or(0),
    radio_id: path(
      header,
      &[
        "startRadioButton",
        "buttonRenderer",
        "navigationEndpoint",
        "watchEndpoint",
        "playlistId",
      ],
    )
    .and_then(Value::as_str)
    .filter(|id| is_radio_id(id))
    .unwrap_or_default()
    .to_string(),
    ..Default::default()
  };
  if page.name.is_empty() {
    return None;
  }
  let mut seen = HashSet::new();
  for section in single_column(doc).into_iter().flatten().take(MAX_SHELVES) {
    if let Some(shelf) = section.get("musicShelfRenderer") {
      if page.songs_id.is_empty() {
        page.songs_id = path(shelf, &["bottomEndpoint", "browseEndpoint", "browseId"])
          .and_then(Value::as_str)
          .filter(|id| is_browse_id(id, "VL"))
          .unwrap_or_default()
          .to_string();
      }
      let rows = shelf.get("contents").and_then(Value::as_array);
      for row in rows.into_iter().flatten().take(MAX_ITEMS) {
        if let Some(YtmItem::Song(track) | YtmItem::Video(track)) = row
          .get("musicResponsiveListItemRenderer")
          .and_then(|row| parse_row(row, &page.name))
          && seen.insert(track.id.clone())
        {
          page.tracks.push(track);
        }
      }
    } else if let Some(shelf) = section.get("musicCarouselShelfRenderer") {
      read_carousel(shelf, &mut seen, &mut page);
    }
  }
  Some(page)
}

/// The grid of all the albums or singles of an artist.
#[must_use]
pub fn parse_releases(doc: &Value) -> Vec<YtmItem> {
  let artist = text_of(path(doc, &["header", "musicHeaderRenderer", "title"]));
  let cards = single_column(doc)
    .into_iter()
    .flatten()
    .take(MAX_SHELVES)
    .find_map(|section| path(section, &["gridRenderer", "items"]))
    .and_then(Value::as_array);
  let mut seen = HashSet::new();
  cards
    .into_iter()
    .flatten()
    .take(MAX_ITEMS)
    .filter_map(|card| parse_two_row(card.get("musicTwoRowItemRenderer")?, &artist))
    .filter(|item| matches!(item, YtmItem::Album(_)) && seen.insert(item.id().to_string()))
    .collect()
}

/// The next tracks of a list, and the token of those after them.
#[must_use]
pub fn parse_more_tracks(doc: &Value) -> (Vec<YtmTrack>, Option<String>) {
  let entries = entries(doc.get("onResponseReceivedActions"))
    .find_map(|action| {
      path(
        action,
        &["appendContinuationItemsAction", "continuationItems"],
      )
    })
    .and_then(Value::as_array)
    .map_or(&[][..], Vec::as_slice);
  let tracks = entries
    .iter()
    .take(MAX_ITEMS)
    .filter_map(|entry| shelf_track(entry.get("musicResponsiveListItemRenderer")?))
    .collect();
  (tracks, next_tracks_token(entries))
}

/// The linked artist named `is_wanted` among the rows of a search.
#[must_use]
pub fn linked_artist(doc: &Value, is_wanted: impl Fn(&str) -> bool) -> Option<String> {
  let sections = path(doc, &["contents", "tabbedSearchResultsRenderer", "tabs"])
    .and_then(|tabs| tabs.get(0))
    .and_then(|tab| {
      path(
        tab,
        &["tabRenderer", "content", "sectionListRenderer", "contents"],
      )
    })
    .and_then(Value::as_array);
  sections
    .into_iter()
    .flatten()
    .take(MAX_SHELVES)
    .filter_map(|section| path(section, &["musicShelfRenderer", "contents"])?.as_array())
    .flat_map(|rows| rows.iter().take(MAX_ITEMS))
    .filter_map(|row| row.get("musicResponsiveListItemRenderer"))
    .flat_map(|row| (1..5).filter_map(|index| column(row, index)))
    .flat_map(|text| entries(text.get("runs")))
    .find_map(|run| {
      let endpoint = path(run, &["navigationEndpoint", "browseEndpoint"]);
      if page_type(endpoint) != "MUSIC_PAGE_TYPE_ARTIST"
        || !is_wanted(run.get("text")?.as_str()?.trim())
      {
        return None;
      }
      let id = endpoint?.get("browseId")?.as_str()?;
      is_artist_id(id).then(|| id.to_string())
    })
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
/// Albums and playlists come in two columns, the songs of an artist in one.
#[must_use]
pub fn parse_browse(doc: &Value) -> YtmCollection {
  let mut out = YtmCollection::default();
  let columns = path(doc, &["contents", "twoColumnBrowseResultsRenderer"]);
  let header = columns
    .and_then(|columns| columns.get("tabs")?.get(0))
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
  } else {
    out.title = text_of(path(doc, &["header", "musicHeaderRenderer", "title"]));
  }

  let sections = match columns {
    Some(columns) => path(
      columns,
      &["secondaryContents", "sectionListRenderer", "contents"],
    )
    .and_then(Value::as_array),
    None => single_column(doc),
  };
  let shelf = sections
    .into_iter()
    .flatten()
    .take(MAX_SHELVES)
    .find_map(|section| {
      section
        .get("musicShelfRenderer")
        .or_else(|| section.get("musicPlaylistShelfRenderer"))
    })
    .and_then(|shelf| shelf.get("contents"))
    .and_then(Value::as_array)
    .map_or(&[][..], Vec::as_slice);
  for (position, entry) in (1..).zip(shelf.iter().take(MAX_ITEMS)) {
    let Some(row) = entry.get("musicResponsiveListItemRenderer") else {
      continue;
    };
    let Some(track) = shelf_track(row) else {
      continue;
    };
    let number = text_of(row.get("index")).parse().unwrap_or(position);
    out.tracks.push((number, track));
  }
  out.continuation = next_tracks_token(shelf);
  out
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_cut_counts_characters_not_bytes() {
    assert_eq!(cut("é日é", 2), "é日");
    assert_eq!(cut("é日", 2), "é日");
    assert_eq!(cut("é日", 0), "");
    assert_eq!(cut("", 3), "");
  }
}
