//! Operations on user data, without I/O.

use crate::i18n::I18n;
use crate::track_sort;
use crate::user_data::{
  BlockedTrack, ChosenVideo, FavoriteArtist, MAX_CHOSEN_VIDEOS, MAX_LOCAL_FOLDERS, MbidState,
  NewRelease, Playlist, RecentRating, SavedAlbum, SearchEntry, Track, UserData, YTM_RECENT_MAX,
  YTM_SUPPRESSED_MAX, YtmSyncState, is_youtube_id,
};
use regex::Regex;
use riff_core::discovery::{MULTI_ARTIST_EXCEPTIONS, artist_parts};
use riff_core::local_media::{MAX_LOCAL_FILES, path_key};
use riff_core::services::takeout::Listened;
use riff_core::util::{get_track_normalized_key, strip_youtube_topic};
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::collections::hash_map::Entry as MapEntry;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;

const HISTORY_MAX: usize = 100;
const SEARCH_HISTORY_MAX: usize = 25;
/// Tracks of the library shown in place of an artist page.
const ARTIST_KNOWN_MAX: usize = 100;
const SIDEBAR_PINS_MAX: usize = 50;
const WAVE_SKIPS_MAX: usize = 200;
/// How long a `For you` skip or a mix dislike keeps its tracks (and, after three skips, the artist) away.
const PENALTY_MS: i64 = 30 * DAY_MS;
const SEEN_RELEASES_MAX: usize = 500;
const NEW_RELEASES_MAX: usize = 50;
const RELEASE_RESOLVE_MAX: u32 = 10;
const DAY_MS: i64 = 86_400_000;
const RELEASE_CHECK_INTERVAL_MS: i64 = 6 * 3_600_000;
const RELEASE_RETRY_MS: i64 = 3_600_000;
const RELEASE_OVERLAP_MS: i64 = 7 * DAY_MS;
const RELEASE_WINDOW_MS: i64 = 60 * DAY_MS;
pub const FAVORITES_SCOPE: &str = "favorites";
/// Value of `Track::like_source` for a like sent to YouTube and not seen in its list yet: never removed by a read.
const YTM_SENT_SOURCE: &str = "youtube-sent";
/// Time during which a click wins over the state given by YouTube.
const YTM_RECENT_MS: i64 = 10 * 60_000;
/// Value of `Track::like_source` for a like imported by the YouTube Music sync.
pub const YTM_LIKE_SOURCE: &str = "youtube";
/// Platform given to the tracks the sync adds.
const YTM_PLATFORM: &str = "ytmusic";
/// Removals the sync makes on its own, at least; above `max(this, 10 % of the imported likes)` it asks first.
const YTM_REMOVAL_FLOOR: usize = 20;

static FEATURING_BRACKET: LazyLock<Regex> = LazyLock::new(|| {
  Regex::new(r"(?i)\s*[\(\[]\s*(?:feat\.?|ft\.?|featuring)\s[^\)\]]*[\)\]]").expect("regex valide")
});
static FEATURING_TAIL: LazyLock<Regex> =
  LazyLock::new(|| Regex::new(r"(?i)\s+(?:feat\.?|ft\.?|featuring)\s+.+$").expect("regex valide"));
static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("regex valide"));
static NOT_WORD: LazyLock<Regex> =
  LazyLock::new(|| Regex::new(r"[^\p{L}\p{N}\s]").expect("regex valide"));
static ARTIST_NOISE: LazyLock<Regex> =
  LazyLock::new(|| Regex::new(r"(?i)\b(official|vevo|records|topic)\b").expect("regex valide"));
static ARTIST_SYMBOLS: LazyLock<Regex> =
  LazyLock::new(|| Regex::new(r"[^\w\s&-]").expect("regex valide"));
static ARTIST_FEAT_BRACKET: LazyLock<Regex> = LazyLock::new(|| {
  Regex::new(r"(?i)\s*[\(\[]\s*(?:feat\.?|ft\.?|featuring|prod\.?\s*by)\s+([^\)\]]+)[\)\]]")
    .expect("regex valide")
});
static ARTIST_SEPARATOR: LazyLock<Regex> = LazyLock::new(|| {
  Regex::new(r"(?i)\s+(?:feat\.?|ft\.?|featuring|with|vs\.?|\x{00d7}|x)\s+|\s*(?:&|,|;|/|\+)\s*")
    .expect("regex valide")
});
static AUTOPLAY_SEPARATOR: LazyLock<Regex> =
  LazyLock::new(|| Regex::new(r"(?i),|&| feat\.? | ft\.? | x ").expect("regex valide"));
static ARTIST_NAME_NOISE: LazyLock<Regex> =
  LazyLock::new(|| Regex::new(r"(?i) - Topic|VEVO|Official|Records").expect("regex valide"));

/// Maximum size of the `normalize_artist_name` cache.
const NORMALIZED_ARTISTS_MAX: usize = 1024;

thread_local! {
  static NORMALIZED_ARTISTS: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
}

#[cfg(test)]
fn normalized_artists_len() -> usize {
  NORMALIZED_ARTISTS.with_borrow(HashMap::len)
}

/// `normalizeArtistName`. Called per track and per block entry on each view: results are cached
/// (bounded, cleared when full).
#[must_use]
pub fn normalize_artist_name(name: &str) -> String {
  if let Some(hit) = NORMALIZED_ARTISTS.with_borrow(|cache| cache.get(name).cloned()) {
    return hit;
  }
  let text = ARTIST_NOISE.replace_all(name, "");
  let text = ARTIST_SYMBOLS.replace_all(&text, " ");
  let normalized = SPACES.replace_all(&text, " ").trim().to_lowercase();
  NORMALIZED_ARTISTS.with_borrow_mut(|cache| {
    if cache.len() >= NORMALIZED_ARTISTS_MAX {
      cache.clear();
    }
    cache.insert(name.to_string(), normalized.clone());
  });
  normalized
}

/// `normalizeMatchText`.
#[must_use]
pub fn normalize_match_text(text: &str) -> String {
  let lower = text.to_lowercase();
  let kept = NOT_WORD.replace_all(&lower, "");
  SPACES.replace_all(&kept, " ").trim().to_string()
}

/// `stripFeaturing`.
#[must_use]
pub fn strip_featuring(title: &str) -> String {
  let text = FEATURING_BRACKET.replace_all(title, "");
  let text = FEATURING_TAIL.replace(&text, "");
  SPACES.replace_all(&text, " ").trim().to_string()
}

/// Artist name cleaned when its page is opened (`openArtistProfile`).
#[must_use]
pub fn clean_artist_name(name: &str) -> String {
  ARTIST_NAME_NOISE.replace_all(name, "").trim().to_string()
}

/// Artists of a text, separators removed (`splitArtistTokens`).
#[must_use]
pub fn split_artists(raw: &str) -> Vec<String> {
  let raw = strip_youtube_topic(raw);
  let text = raw.trim();
  if text.is_empty() {
    return vec!["Unknown artist".to_string()];
  }
  if MULTI_ARTIST_EXCEPTIONS.contains(&text.to_lowercase().as_str()) {
    return vec![text.to_string()];
  }
  let clean = ARTIST_FEAT_BRACKET.replace_all(text, " feat. $1");
  let parts: Vec<String> = ARTIST_SEPARATOR
    .split(&clean)
    .map(str::trim)
    .filter(|part| !part.is_empty())
    .map(str::to_string)
    .collect();
  if parts.is_empty() {
    vec![text.to_string()]
  } else {
    parts
  }
}

/// Piece of an artist text: a name or the original separator, spaces included.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArtistToken {
  Artist(String),
  Sep(String),
}

/// Names and separators of an artist text, as Riff displays them (`splitArtistTokens`).
#[must_use]
pub fn split_artist_tokens(raw: &str) -> Vec<ArtistToken> {
  let raw = strip_youtube_topic(raw);
  let text = raw.trim();
  if text.is_empty() {
    return vec![ArtistToken::Artist("Unknown artist".to_string())];
  }
  if MULTI_ARTIST_EXCEPTIONS.contains(&text.to_lowercase().as_str()) {
    return vec![ArtistToken::Artist(text.to_string())];
  }
  let clean = ARTIST_FEAT_BRACKET.replace_all(text, " feat. $1");
  let mut tokens = Vec::new();
  let mut last = 0;
  let push_name = |part: &str, tokens: &mut Vec<ArtistToken>| {
    let name = part.trim();
    if !name.is_empty() {
      tokens.push(ArtistToken::Artist(name.to_string()));
    }
  };
  for separator in ARTIST_SEPARATOR.find_iter(&clean) {
    if let Some(name) = clean.get(last..separator.start()) {
      push_name(name, &mut tokens);
    }
    tokens.push(ArtistToken::Sep(separator.as_str().to_string()));
    last = separator.end();
  }
  if let Some(name) = clean.get(last..) {
    push_name(name, &mut tokens);
  }
  // Single name: the original text (`parts.length <= 1`).
  if tokens
    .iter()
    .filter(|token| matches!(token, ArtistToken::Artist(_)))
    .count()
    <= 1
    && !tokens
      .iter()
      .any(|token| matches!(token, ArtistToken::Sep(_)))
  {
    return vec![ArtistToken::Artist(text.to_string())];
  }
  tokens
}

/// `autoplayArtistList`.
#[must_use]
pub fn autoplay_artists(artist: &str) -> Vec<String> {
  AUTOPLAY_SEPARATOR
    .split(artist)
    .map(str::trim)
    .filter(|part| !part.is_empty())
    .map(str::to_string)
    .collect()
}

/// `rankSearchTracks`: exact matches first.
#[must_use]
pub fn rank_search_tracks(query: &str, tracks: Vec<Track>) -> Vec<Track> {
  let wanted = normalize_match_text(&strip_featuring(query));
  if tracks.len() < 2 || wanted.is_empty() {
    return tracks;
  }
  let (exact, rest): (Vec<_>, Vec<_>) = tracks.into_iter().partition(|track| {
    let title = normalize_match_text(&strip_featuring(track.title.as_deref().unwrap_or("")));
    let artist = normalize_match_text(track.artist.as_deref().unwrap_or(""));
    title == wanted
      || (!artist.is_empty()
        && (wanted == format!("{artist} {title}") || wanted == format!("{title} {artist}")))
  });
  exact.into_iter().chain(rest).collect()
}

/// Width of the sidebar expanded by default.
pub const SIDEBAR_DEFAULT_WIDTH: u32 = 288;
/// Width of the collapsed sidebar.
pub const SIDEBAR_COLLAPSED_WIDTH: u32 = 84;
const SIDEBAR_EXPAND_THRESHOLD: f32 = 180.0;
pub(crate) const SIDEBAR_MIN_WIDTH: f32 = 256.0;
const SIDEBAR_MAX_WIDTH: f32 = 390.0;

/// `applySidebarWidth`.
#[must_use]
pub fn snap_sidebar_width(width: f32) -> u32 {
  if width >= SIDEBAR_EXPAND_THRESHOLD {
    width.clamp(SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH).round() as u32
  } else {
    SIDEBAR_COLLAPSED_WIDTH
  }
}

/// `formatDuration`.
#[must_use]
pub fn format_duration(seconds: f64) -> String {
  if !seconds.is_finite() || seconds <= 0.0 {
    return "0:00".to_string();
  }
  let total = seconds as u64;
  format!("{}:{:02}", total / 60, total % 60)
}

/// Total duration of a list, readable: `28 hr 7 min`, `4 min 5 sec`, `59 sec`. Trailing zero units are omitted.
/// Empty if the duration is not finite or zero.
#[must_use]
pub fn format_total_duration(i18n: &I18n, seconds: f64) -> String {
  if !seconds.is_finite() || seconds < 1.0 {
    return String::new();
  }
  let total = seconds as u64;
  let (hours, minutes, secs) = (total / 3600, total % 3600 / 60, total % 60);
  let part = |value: u64, key: &str| i18n.t(key).replace("{count}", &value.to_string());
  match (hours, minutes, secs) {
    (0, 0, s) => part(s, "{count} sec"),
    (0, m, 0) => part(m, "{count} min"),
    (0, m, s) => format!("{} {}", part(m, "{count} min"), part(s, "{count} sec")),
    (h, 0, _) => part(h, "{count} hr"),
    (h, m, _) => format!("{} {}", part(h, "{count} hr"), part(m, "{count} min")),
  }
}

/// Share link: the direct address of the track (YouTube, SoundCloud... page), never a third-party service. No known address
/// (local file, stream on 127.0.0.1): `None`, nothing is copied. The local stream URL is excluded: it contains the user's IP address.
#[must_use]
pub fn share_url(track: &Track) -> Option<String> {
  let is_http = |url: &str| {
    (url.starts_with("http://") || url.starts_with("https://")) && !url.contains("127.0.0.1")
  };
  let (id, url) = crate::stream::online_address(track);
  url.filter(|url| is_http(url)).or_else(|| {
    id.as_deref()
      .filter(|id| {
        !id.is_empty() && !matches!(track.platform.as_deref(), Some("soundcloud" | "local"))
      })
      .map(|id| format!("https://www.youtube.com/watch?v={id}"))
  })
}

/// Export of a playlist (`exportPlaylistsAsJson`, `formatTrackForExport`).
#[must_use]
pub fn playlist_export(playlist: &Playlist, exported_at: &str) -> Value {
  tracks_export(
    playlist.name.as_deref().unwrap_or("untitled"),
    playlist.description.as_deref().unwrap_or(""),
    &playlist.tracks,
    exported_at,
  )
}

fn non_blank(text: Option<&str>) -> Option<&str> {
  text.map(str::trim).filter(|text| !text.is_empty())
}

/// Same format for a list of tracks outside a playlist (`Liked Songs`).
#[must_use]
pub fn tracks_export(name: &str, description: &str, tracks: &[Track], exported_at: &str) -> Value {
  let basename = |value: &str| {
    let clean = value.trim_start_matches("file://").replace('\\', "/");
    clean
      .rsplit('/')
      .find(|part| !part.is_empty())
      .unwrap_or(value)
      .to_string()
  };
  let tracks: Vec<Value> = tracks
    .iter()
    .map(|track| {
      let local = track.is_local();
      let pick = |value: &Option<String>| {
        let value = value.as_deref().unwrap_or("");
        if local {
          basename(value)
        } else {
          value.to_string()
        }
      };
      let cover = track
        .cover
        .as_deref()
        .or(track.thumbnail.as_deref())
        .unwrap_or("");
      let cover =
        if cover.starts_with("file:") || cover.starts_with('/') || cover.get(1..2) == Some(":") {
          basename(cover)
        } else {
          cover.to_string()
        };
      json!({
        "title": track.title.as_deref().unwrap_or(""),
        "artist": track.artist.as_deref().unwrap_or(""),
        "album": track.album.as_deref().unwrap_or(""),
        "duration": track.duration.unwrap_or(0.0),
        "id": pick(&track.id),
        "url": pick(&track.url),
        "platform": track.platform.as_deref().unwrap_or(""),
        "cover": cover,
      })
    })
    .collect();
  json!({
    "app": "Riff",
    "appVersion": "44.1.1",
    "exportedAt": exported_at,
    "playlists": [{
      "name": name,
      "description": description,
      "tracks": tracks,
    }],
  })
}

/// File name suggested for the export.
#[must_use]
pub fn safe_file_name(name: &str) -> String {
  name
    .chars()
    .map(|c| if "/\\?%*:|\"<>".contains(c) { '_' } else { c })
    .collect()
}

/// Local day in Riff's format, from milliseconds and the time zone offset.
#[must_use]
pub fn local_day(now_ms: i64, offset_minutes: i64) -> String {
  let days = (now_ms + offset_minutes * 60_000).div_euclid(86_400_000);
  // Conversion jours vers date civile (algorithme de Howard Hinnant).
  let z = days + 719_468;
  let era = z.div_euclid(146_097);
  let doe = z.rem_euclid(146_097);
  let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
  let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
  let mp = (5 * doy + 2) / 153;
  let day = doy - (153 * mp + 2) / 5 + 1;
  let month = if mp < 10 { mp + 3 } else { mp - 9 };
  let year = yoe + era * 400 + i64::from(month <= 2);
  format!("{year}-{month:02}-{day:02}")
}

fn array_of<'a>(value: &'a Value, key: &str) -> &'a [Value] {
  value
    .get(key)
    .and_then(Value::as_array)
    .map_or(&[][..], Vec::as_slice)
}

/// Keeps the newest `max` items of a list that grows at the end.
fn trim_front<T>(list: &mut Vec<T>, max: usize) {
  let excess = list.len().saturating_sub(max);
  list.drain(..excess);
}

pub(crate) fn value_text<'a>(value: &'a Value, key: &str) -> &'a str {
  value.get(key).and_then(Value::as_str).unwrap_or("")
}

/// A skip or a mix dislike dated `t` still counts at `now_ms`. Without a date it no longer counts.
fn penalty_active(entry: &Value, now_ms: i64) -> bool {
  entry
    .get("t")
    .and_then(Value::as_i64)
    .is_some_and(|t| now_ms.saturating_sub(t) < PENALTY_MS)
}

fn is_recent(entry: &RecentRating, now_ms: i64) -> bool {
  (0..YTM_RECENT_MS).contains(&now_ms.saturating_sub(entry.at))
}

fn track_key(track: &Track) -> String {
  get_track_normalized_key(
    track.artist.as_deref().unwrap_or(""),
    track.title.as_deref().unwrap_or(""),
  )
}

/// Playlist taken by [`UserData::delete_playlist`], with what went with it.
#[derive(Debug, Clone)]
pub struct DeletedPlaylist {
  id: String,
  removed: Vec<(usize, Playlist)>,
  /// Folder of the sidebar and rank in it.
  folder: Option<(String, usize)>,
  pins: Option<Value>,
  shuffled: bool,
}

/// Path of a local file, as its entry keeps it.
pub fn local_file_path(track: &Track) -> Option<&str> {
  track
    .path
    .as_deref()
    .or_else(|| track.extra.get("filePath").and_then(Value::as_str))
    .filter(|path| !path.is_empty())
}

/// What [`UserData::follow_folder`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Followed {
  Added,
  /// Already under a followed folder, or not a path that can be kept.
  Nothing,
  /// [`MAX_LOCAL_FOLDERS`] are followed already.
  Full,
}

/// What [`UserData::remove_local_files`] took.
#[derive(Debug, Clone)]
pub struct RemovedLocal {
  removed: Vec<(usize, Track)>,
  /// Entries this removal added to `removed_local_paths`.
  hidden: Vec<String>,
  /// Ids for `/api/library-remove`.
  pub ids: Vec<String>,
}

impl RemovedLocal {
  #[must_use]
  pub fn is_empty(&self) -> bool {
    self.removed.is_empty()
  }
}

/// Takes the items `gone` matches out of `list`, each with its position before the first removal.
fn take_where<T>(list: &mut Vec<T>, gone: impl Fn(&T) -> bool) -> Vec<(usize, T)> {
  let mut taken = Vec::new();
  let mut kept = Vec::with_capacity(list.len());
  for (at, item) in std::mem::take(list).into_iter().enumerate() {
    if gone(&item) {
      taken.push((at, item));
    } else {
      kept.push(item);
    }
  }
  *list = kept;
  taken
}

/// Gives back the items of [`take_where`], in increasing order of their positions; what was added since stays.
fn put_back<T>(list: &mut Vec<T>, taken: Vec<(usize, T)>) {
  for (at, item) in taken {
    list.insert(at.min(list.len()), item);
  }
}

impl UserData {
  #[must_use]
  pub fn is_favorite(&self, track: &Track) -> bool {
    self
      .favorites
      .iter()
      .any(|favorite| favorite.is_same(track, &self.platform))
  }

  /// `toggleFavoriteTrack`. Returns `true` if the track joins the favorites (and leaves the blocked tracks).
  pub fn toggle_favorite(&mut self, track: &Track, now_ms: i64) -> bool {
    if self.is_favorite(track) {
      let platform = self.platform.clone();
      let mut suppressed = Vec::new();
      self.favorites.retain(|favorite| {
        let same = favorite.is_same(track, &platform);
        if same && favorite.like_source.as_deref() == Some(YTM_LIKE_SOURCE) {
          suppressed.extend(favorite.id.clone());
        }
        !same
      });
      for id in suppressed {
        self.suppress_ytm_like(id);
      }
      false
    } else {
      self.unblock_track(track);
      self.unblock_artists_of(track.artist.as_deref().unwrap_or(""));
      self.forget_ytm_suppressed(track);
      self.favorites.insert(
        0,
        Track {
          added_at: Some(now_ms),
          like_source: None,
          ..track.clone()
        },
      );
      true
    }
  }

  /// The likes of a track, with their ranks: what [`UserData::restore_favorites`] gives back.
  pub(crate) fn favorite_entries(&self, track: &Track) -> Vec<(usize, Track)> {
    let likes = self.favorites.iter().enumerate();
    likes
      .filter(|(_, favorite)| favorite.is_same(track, &self.platform))
      .map(|(at, favorite)| (at, favorite.clone()))
      .collect()
  }

  /// Puts back likes just removed, at their ranks and dates. `false`: liked again since, or nothing to put back.
  pub(crate) fn restore_favorites(&mut self, removed: Vec<(usize, Track)>) -> bool {
    let Some((_, track)) = removed
      .first()
      .filter(|(_, track)| !self.is_favorite(track))
    else {
      return false;
    };
    let track = track.clone();
    self.forget_ytm_suppressed(&track);
    put_back(&mut self.favorites, removed);
    true
  }

  /// Remembers that a like imported from YouTube was removed in Riff, so the sync does not bring it back.
  fn suppress_ytm_like(&mut self, id: String) {
    let suppressed = &mut self.ytm_sync.suppressed;
    if suppressed.len() < YTM_SUPPRESSED_MAX && !suppressed.contains(&id) {
      suppressed.push(id);
    }
  }

  /// A like made in Riff is no longer a removal to remember.
  fn forget_ytm_suppressed(&mut self, track: &Track) {
    if let Some(id) = track.id.as_deref()
      && !self.ytm_sync.suppressed.is_empty()
    {
      self.ytm_sync.suppressed.retain(|entry| entry != id);
    }
  }

  /// Video a rating of `track` applies to on YouTube; `None` for a local file, SoundCloud or Deezer.
  #[must_use]
  pub fn rated_video(&self, track: &Track) -> Option<String> {
    let platform = track
      .platform
      .as_deref()
      .filter(|platform| !platform.is_empty())
      .unwrap_or(&self.platform);
    track
      .id
      .as_deref()
      .filter(|id| matches!(platform, "youtube" | "ytmusic") && is_youtube_id(id))
      .map(str::to_string)
  }

  /// A click about to be sent to YouTube: until [`YTM_RECENT_MS`], it wins over what YouTube says.
  pub fn ytm_rating_sent(&mut self, id: &str, liked: bool, now_ms: i64) {
    let recent = &mut self.ytm_sync.recent;
    recent.retain(|entry| entry.id != id && is_recent(entry, now_ms));
    if recent.len() >= YTM_RECENT_MAX {
      recent.remove(0);
    }
    recent.push(RecentRating {
      id: id.to_string(),
      liked,
      at: now_ms,
    });
    // A new click settles a removal that was waiting. An unlike is remembered until YouTube has it, so that it is
    // not undone if the click never gets there (failure, exit).
    self.ytm_sync.pending_removal.retain(|entry| entry != id);
    if liked {
      self.ytm_sync.suppressed.retain(|entry| entry != id);
    } else {
      self.suppress_ytm_like(id.to_string());
    }
  }

  /// YouTube got the click. A like still has to be seen in the list of the account before an unlike made there can
  /// apply here: the list leaves out some videos.
  pub fn ytm_rating_confirmed(&mut self, id: &str, liked: bool) {
    if !liked {
      self.ytm_sync.suppressed.retain(|entry| entry != id);
      return;
    }
    let platform = self.platform.clone();
    for favorite in &mut self.favorites {
      let on_youtube = matches!(
        favorite
          .platform
          .as_deref()
          .filter(|name| !name.is_empty())
          .unwrap_or(&platform),
        "youtube" | "ytmusic"
      );
      if on_youtube && favorite.id.as_deref() == Some(id) {
        favorite.like_source = Some(YTM_SENT_SOURCE.to_string());
      }
    }
  }

  /// YouTube did not get the click. A like stays a like of Riff alone; a song unliked here is not brought back.
  pub fn ytm_rating_failed(&mut self, id: &str) {
    self.ytm_sync.recent.retain(|entry| entry.id != id);
  }

  /// Adds the missing ones (selection). Returns the number added. A liked track is no longer blocked.
  pub fn add_favorites(&mut self, tracks: &[Track], now_ms: i64) -> usize {
    let mut added = 0;
    for track in tracks {
      if !self.is_favorite(track) {
        self.unblock_track(track);
        self.unblock_artists_of(track.artist.as_deref().unwrap_or(""));
        self.forget_ytm_suppressed(track);
        self.favorites.insert(
          0,
          Track {
            added_at: Some(now_ms),
            like_source: None,
            ..track.clone()
          },
        );
        added += 1;
      }
    }
    added
  }

  /// The track moves to the top of the history (`playTrack`). Returns the listen it replaces, with its place.
  pub fn record_played(&mut self, track: &Track, now_ms: i64) -> Option<(usize, Track)> {
    let platform = self.platform.clone();
    let older = self
      .history
      .iter()
      .position(|entry| entry.is_same(track, &platform))
      .map(|at| (at, self.history[at].clone()));
    self
      .history
      .retain(|entry| !entry.is_same(track, &platform));
    self.history.insert(
      0,
      Track {
        played_at: Some(now_ms),
        ..track.clone()
      },
    );
    self.history.truncate(HISTORY_MAX);
    older
  }

  /// Takes back the listen written by [`Self::record_played`]: the track never sounded.
  pub fn forget_played(&mut self, track: &Track, older: Option<(usize, Track)>) {
    let platform = self.platform.clone();
    self
      .history
      .retain(|entry| !entry.is_same(track, &platform));
    if let Some((at, entry)) = older {
      self.history.insert(at.min(self.history.len()), entry);
    }
  }

  /// Adds the songs of a Takeout history, at the date they were last heard. A song already there keeps its place.
  pub fn import_history(&mut self, tracks: &[Track], listened: &[Listened]) {
    let platform = self.platform.clone();
    let by_id: HashMap<&str, &Listened> = listened
      .iter()
      .map(|song| (song.id.as_str(), song))
      .collect();
    let mut there: HashSet<String> = self
      .history
      .iter()
      .map(|entry| entry.canonical_id(&platform))
      .collect();
    for track in tracks {
      // A Spotify title goes by its canonical id.
      let id = track.canonical_id(&platform);
      let heard = track
        .id
        .as_deref()
        .and_then(|video| by_id.get(video))
        .or_else(|| by_id.get(id.as_str()));
      if let Some(heard) = heard
        && there.insert(id)
      {
        self.history.push(Track {
          played_at: Some(heard.last),
          ..track.clone()
        });
      }
    }
    self
      .history
      .sort_by_key(|entry| std::cmp::Reverse(entry.played_at.unwrap_or(0)));
    self.history.truncate(HISTORY_MAX);
  }

  /// `applyTrackRenames`.
  pub fn apply_rename(&self, track: &mut Track) {
    let Some(rename) = self.track_renames.get(&track.canonical_id(&self.platform)) else {
      return;
    };
    if let Some(title) = rename
      .get("title")
      .and_then(Value::as_str)
      .filter(|text| !text.is_empty())
    {
      track.title = Some(title.to_string());
    }
    if let Some(artist) = rename
      .get("artist")
      .and_then(Value::as_str)
      .filter(|text| !text.is_empty())
    {
      track.artist = Some(artist.to_string());
    }
  }

  /// Renames a track everywhere (`btnConfirmRenameTrack`).
  pub fn rename_track(&mut self, track: &Track, title: &str, artist: &str, now_ms: i64) {
    let title = if title.trim().is_empty() {
      "Untitled track"
    } else {
      title.trim()
    };
    let artist = if artist.trim().is_empty() {
      "Unknown artist"
    } else {
      artist.trim()
    };
    let id = track.canonical_id(&self.platform);
    self.track_renames.insert(
      id,
      json!({ "title": title, "artist": artist, "updatedAt": now_ms }),
    );
    let platform = self.platform.clone();
    let lists = [&mut self.history, &mut self.favorites]
      .into_iter()
      .chain(self.playlists.iter_mut().map(|list| &mut list.tracks));
    for list in lists {
      for entry in list
        .iter_mut()
        .filter(|entry| entry.is_same(track, &platform))
      {
        entry.title = Some(title.to_string());
        entry.artist = Some(artist.to_string());
      }
    }
  }

  /// The video chosen for this track, as the table of choices has it.
  #[must_use]
  pub fn chosen_in_table(&self, track: &Track) -> Option<&str> {
    if self.chosen_videos.is_empty() {
      return None;
    }
    let id = track.canonical_id(&self.platform);
    self
      .chosen_videos
      .iter()
      .find(|entry| entry.id == id)
      .map(|entry| entry.video.as_str())
  }

  /// A copy made from a search result or a home card does not carry the choice: it takes the one of the table, else
  /// of a saved copy (choices made before the table).
  pub fn adopt_chosen_video(&self, track: &mut Track) {
    if track.saved_video().is_some() {
      return;
    }
    let chosen = self.chosen_in_table(track).or_else(|| {
      self
        .favorites
        .iter()
        .chain(self.playlists.iter().flat_map(|list| &list.tracks))
        .chain(&self.sidebar_pinned_tracks)
        .chain(&self.history)
        .filter(|entry| entry.saved_video().is_some())
        .find(|entry| entry.is_same(track, &self.platform))
        .and_then(Track::saved_video)
    });
    if chosen.is_some() {
      track.set_chosen_video(chosen);
    }
  }

  /// Writes the choice in the table and in every saved copy of the track, which older versions and exports read.
  /// The only writer of both.
  pub fn set_chosen_video(&mut self, track: &Track, video: Option<&str>) {
    let platform = self.platform.clone();
    let id = track.canonical_id(&platform);
    self.chosen_videos.retain(|entry| entry.id != id);
    if let Some(video) = video.filter(|video| is_youtube_id(video)) {
      let video = video.to_string();
      self.chosen_videos.insert(0, ChosenVideo { id, video });
      self.chosen_videos.truncate(MAX_CHOSEN_VIDEOS);
    }
    for entry in self
      .all_copies_mut()
      .filter(|entry| entry.is_same(track, &platform))
    {
      entry.set_chosen_video(video);
    }
  }

  /// The videos of a jam leave with it.
  pub(crate) fn forget_jam_videos(&mut self) {
    self
      .all_copies_mut()
      .for_each(|track| track.jam_video = None);
  }

  fn all_copies_mut(&mut self) -> impl Iterator<Item = &mut Track> {
    [
      &mut self.history,
      &mut self.favorites,
      &mut self.sidebar_pinned_tracks,
    ]
    .into_iter()
    .chain(self.playlists.iter_mut().map(|list| &mut list.tracks))
    .flatten()
  }

  /// `isArtistBlocked`.
  #[must_use]
  pub fn is_artist_blocked(&self, name: &str) -> bool {
    let target = normalize_artist_name(name);
    !name.trim().is_empty()
      && self
        .blocked_artists
        .iter()
        .any(|blocked| normalize_artist_name(blocked) == target)
  }

  fn blocked_entry(&self, track: &Track) -> Option<usize> {
    let key = (track.artist.is_some() && track.title.is_some()).then(|| track_key(track));
    let title = track.title.as_deref().unwrap_or("").trim().to_lowercase();
    let artist = normalize_artist_name(track.artist.as_deref().unwrap_or(""));
    let path = track.path.as_deref().filter(|path| !path.is_empty());
    // A local file without an artist is identified only by its id or path: the track title alone would name several.
    let local_anonymous = track.is_local() && artist.is_empty();
    self.blocked_tracks.iter().position(|blocked| {
      if track.id.is_some() && track.id != Some(String::new()) && blocked.id == track.id {
        return true;
      }
      if path.is_some() && blocked.path.as_deref() == path {
        return true;
      }
      let other = normalize_artist_name(blocked.artist.as_deref().unwrap_or(""));
      if local_anonymous || (blocked.path.is_some() && other.is_empty()) {
        return false;
      }
      if key.is_some() && blocked.key == key {
        return true;
      }
      let same_title = !title.is_empty()
        && blocked
          .title
          .as_deref()
          .is_some_and(|text| text.trim().to_lowercase() == title);
      same_title && (artist.is_empty() || other.is_empty() || artist == other)
    })
  }

  /// `isTrackBlocked`.
  #[must_use]
  pub fn is_track_blocked(&self, track: &Track) -> bool {
    self.blocked_entry(track).is_some()
  }

  /// Blocked directly or through its artist.
  #[must_use]
  pub fn is_blocked(&self, track: &Track) -> bool {
    self.is_track_blocked(track)
      || track
        .artist
        .as_deref()
        .is_some_and(|artist| self.is_artist_text_blocked(artist))
  }

  /// The artist text of a track, or one of the artists it names, is blocked.
  fn is_artist_text_blocked(&self, text: &str) -> bool {
    !self.blocked_artists.is_empty()
      && (self.is_artist_blocked(text)
        || artist_parts(text)
          .iter()
          .any(|part| self.is_artist_blocked(part)))
  }

  /// Unblocks the artist of a liked track, or each of its artists.
  fn unblock_artists_of(&mut self, text: &str) {
    if self.blocked_artists.is_empty() {
      return;
    }
    let mut names = vec![normalize_artist_name(text)];
    names.extend(
      artist_parts(text)
        .iter()
        .map(|part| normalize_artist_name(part)),
    );
    self
      .blocked_artists
      .retain(|blocked| !names.contains(&normalize_artist_name(blocked)));
  }

  /// `toggleBlockTrack`. Returns `true` if the track is now blocked (and removed from the favorites).
  pub fn toggle_block_track(&mut self, track: &Track) -> bool {
    if let Some(index) = self.blocked_entry(track) {
      self.blocked_tracks.remove(index);
      return false;
    }
    self.blocked_tracks.push(BlockedTrack {
      key: Some(track_key(track)),
      id: track.id.clone(),
      title: track.title.clone(),
      artist: track.artist.clone(),
      path: track.path.clone().filter(|_| track.is_local()),
      ..BlockedTrack::default()
    });
    // After the insert: also removes the favorites the entry covers (other id, same artist-title).
    let blocked = std::mem::take(&mut self.favorites);
    self.favorites = blocked
      .into_iter()
      .filter(|favorite| !self.is_track_blocked(favorite))
      .collect();
    true
  }

  /// Id of the block that covers the track. Not always its own: another video of the same song can be the blocked one.
  #[must_use]
  pub fn blocking_id(&self, track: &Track) -> Option<String> {
    self
      .blocked_entry(track)
      .and_then(|index| self.blocked_tracks.get(index)?.id.clone())
  }

  /// Removes the direct block on the track (not the one on its artist).
  pub(crate) fn unblock_track(&mut self, track: &Track) {
    while let Some(index) = self.blocked_entry(track) {
      self.blocked_tracks.remove(index);
    }
  }

  /// `toggleBlockArtist`. Returns `true` if the artist is now blocked.
  pub fn toggle_block_artist(&mut self, name: &str) -> bool {
    let clean = name.trim();
    let target = normalize_artist_name(clean);
    if let Some(index) = self
      .blocked_artists
      .iter()
      .position(|blocked| normalize_artist_name(blocked) == target)
    {
      self.blocked_artists.remove(index);
      return false;
    }
    self.blocked_artists.push(clean.to_string());
    // A blocked artist is neither followed nor in the liked tracks.
    if self.is_followed(clean) {
      self.toggle_follow(clean, None, None);
    }
    let favorites = std::mem::take(&mut self.favorites);
    self.favorites = favorites
      .into_iter()
      .filter(|favorite| !self.is_blocked(favorite))
      .collect();
    true
  }

  /// Pinned ids of a scope.
  #[must_use]
  pub fn pinned_ids(&self, scope: &str) -> Vec<&str> {
    self
      .pinned_tracks
      .get(scope)
      .and_then(Value::as_array)
      .map_or_else(Vec::new, |ids| {
        ids.iter().filter_map(Value::as_str).collect()
      })
  }

  #[must_use]
  pub fn is_pinned(&self, scope: &str, track: &Track) -> bool {
    let id = track.canonical_id(&self.platform);
    self.pinned_ids(scope).contains(&id.as_str())
  }

  /// `togglePinTrack`. Returns `true` if the track is now pinned.
  pub fn toggle_pin(&mut self, scope: &str, track: &Track) -> bool {
    let id = track.canonical_id(&self.platform);
    let mut ids: Vec<String> = self
      .pinned_ids(scope)
      .into_iter()
      .map(str::to_string)
      .collect();
    let pinned = if let Some(at) = ids.iter().position(|pinned| *pinned == id) {
      ids.remove(at);
      false
    } else {
      ids.push(id);
      true
    };
    if ids.is_empty() {
      self.pinned_tracks.remove(scope);
    } else {
      self.pinned_tracks.insert(scope.to_string(), json!(ids));
    }
    pinned
  }

  /// Display order of a list: sort, then pinned first (`sortTracksFor`).
  #[must_use]
  pub fn display_order(
    &self,
    tracks: &[Track],
    mode: crate::user_data::SortMode,
    scope: &str,
  ) -> Vec<usize> {
    let mut order = track_sort::sorted_indices(tracks, mode);
    track_sort::float_pinned(&mut order, tracks, &self.pinned_ids(scope), &self.platform);
    order
  }

  #[must_use]
  pub fn is_pinned_to_sidebar(&self, track: &Track) -> bool {
    self
      .sidebar_pinned_tracks
      .iter()
      .any(|pinned| pinned.is_same(track, &self.platform))
  }

  /// `togglePinTrackToSidebar`. Returns `true` if the track is now pinned.
  pub fn toggle_sidebar_pin(&mut self, track: &Track) -> bool {
    let platform = self.platform.clone();
    if self.is_pinned_to_sidebar(track) {
      self
        .sidebar_pinned_tracks
        .retain(|pinned| !pinned.is_same(track, &platform));
      return false;
    }
    let mut pinned = track.clone();
    if pinned.platform.as_deref().unwrap_or("").is_empty() {
      pinned.platform = Some(platform);
    }
    pinned.thumbnail = track.thumb_url().or(pinned.thumbnail);
    self.sidebar_pinned_tracks.insert(0, pinned);
    self.sidebar_pinned_tracks.truncate(SIDEBAR_PINS_MAX);
    true
  }

  /// `createPlaylist`. Returns the id, `None` if the name is empty.
  pub fn create_playlist(
    &mut self,
    name: &str,
    tracks: Vec<Track>,
    now_ms: i64,
    unique: u64,
  ) -> Option<String> {
    let name = name.trim();
    if name.is_empty() {
      return None;
    }
    // The separator makes the pair injective (hex has no `_`). A playlist
    // existing (imported included) with the same id advances the counter.
    let mut counter = unique;
    let id = loop {
      let candidate = format!("pl_{now_ms:x}_{counter:x}");
      if self.playlist(&candidate).is_none() {
        break candidate;
      }
      counter = counter.wrapping_add(1);
    };
    let tracks = tracks
      .into_iter()
      .map(|track| {
        if track.added_at.is_some() {
          track
        } else {
          Track {
            added_at: Some(now_ms),
            ..track
          }
        }
      })
      .collect();
    self.playlists.push(Playlist {
      id: Some(id.clone()),
      name: Some(name.to_string()),
      tracks,
      ..Playlist::default()
    });
    Some(id)
  }

  #[must_use]
  pub fn playlist(&self, id: &str) -> Option<&Playlist> {
    self
      .playlists
      .iter()
      .find(|playlist| playlist.id.as_deref() == Some(id))
  }

  pub fn playlist_mut(&mut self, id: &str) -> Option<&mut Playlist> {
    self
      .playlists
      .iter_mut()
      .find(|playlist| playlist.id.as_deref() == Some(id))
  }

  /// Name chosen for the liked tracks; empty or blank: `None`, the caller uses the translated label.
  #[must_use]
  pub fn liked_custom_name(&self) -> Option<&str> {
    non_blank(self.liked_name.as_deref())
  }

  /// Image chosen for the liked tracks; `None`: default heart.
  #[must_use]
  pub fn liked_custom_cover(&self) -> Option<&str> {
    non_blank(self.liked_cover.as_deref())
  }

  /// Deletes a playlist and its pins. Returns what [`UserData::restore_playlist`] gives back; `None`: no such playlist.
  pub fn delete_playlist(&mut self, id: &str) -> Option<DeletedPlaylist> {
    let removed = take_where(&mut self.playlists, |playlist| {
      playlist.id.as_deref() == Some(id)
    });
    let folder = self.take_from_folder(id);
    let scope = format!("pl:{id}");
    let pins = self.pinned_tracks.remove(&scope);
    let shuffled = self.shuffle_on(&scope);
    self.shuffle_lists.retain(|entry| *entry != scope);
    (!removed.is_empty()).then_some(DeletedPlaylist {
      id: id.to_string(),
      removed,
      folder,
      pins,
      shuffled,
    })
  }

  /// Puts a deleted playlist back at its rank, with its pins and its shuffle, unless its id is taken again.
  pub fn restore_playlist(&mut self, deleted: DeletedPlaylist) {
    if self.playlist(&deleted.id).is_some() {
      return;
    }
    put_back(&mut self.playlists, deleted.removed);
    if let Some(folder) = deleted.folder {
      self.put_in_folder(&deleted.id, folder);
    }
    let scope = format!("pl:{}", deleted.id);
    if let Some(pins) = deleted.pins {
      self.pinned_tracks.insert(scope.clone(), pins);
    }
    if deleted.shuffled {
      self.set_shuffle_scope(&scope, true);
    }
  }

  /// Is shuffle active for this scope?
  #[must_use]
  pub fn shuffle_on(&self, scope: &str) -> bool {
    self.shuffle_lists.iter().any(|entry| entry == scope)
  }

  /// Toggles shuffle for a scope and returns the new state.
  pub fn toggle_shuffle_scope(&mut self, scope: &str) -> bool {
    if let Some(at) = self.shuffle_lists.iter().position(|entry| entry == scope) {
      self.shuffle_lists.remove(at);
      false
    } else {
      self.shuffle_lists.push(scope.to_string());
      true
    }
  }

  /// Sets shuffle for a scope.
  pub fn set_shuffle_scope(&mut self, scope: &str, on: bool) {
    if self.shuffle_on(scope) != on {
      self.toggle_shuffle_scope(scope);
    }
  }

  /// A smart playlist is filled from its rules and read-only.
  #[must_use]
  pub fn is_smart(&self, id: &str) -> bool {
    self.playlist(id).is_some_and(|list| list.rules.is_some())
  }

  /// Sort shared by the playlists; a smart one keeps the order of its rules.
  #[must_use]
  pub fn playlist_mode(&self, playlist: &Playlist) -> crate::user_data::SortMode {
    if playlist.rules.is_some() {
      crate::user_data::SortMode::Manual
    } else {
      self.playlist_sort
    }
  }

  /// As in Riff, the same track can appear several times in a playlist.
  pub fn add_to_playlist(&mut self, id: &str, tracks: &[Track], now_ms: i64) -> bool {
    let Some(playlist) = self.playlist_mut(id).filter(|list| list.rules.is_none()) else {
      return false;
    };
    playlist.tracks.extend(tracks.iter().map(|track| Track {
      added_at: Some(now_ms),
      ..track.clone()
    }));
    true
  }

  /// `removeTrackFromCurrentPlaylist`: every entry with the id of one of `tracks`. Returns them with their positions.
  pub fn remove_from_playlist(&mut self, id: &str, tracks: &[Track]) -> Vec<(usize, Track)> {
    let gone: HashSet<&Option<String>> = tracks.iter().map(|track| &track.id).collect();
    let playlist = self.playlist_mut(id).filter(|list| list.rules.is_none());
    playlist.map_or_else(Vec::new, |playlist| {
      take_where(&mut playlist.tracks, |entry| gone.contains(&entry.id))
    })
  }

  /// Puts removed tracks back where they were; nothing if the playlist is gone.
  pub fn restore_to_playlist(&mut self, id: &str, removed: Vec<(usize, Track)>) {
    if let Some(playlist) = self.playlist_mut(id) {
      put_back(&mut playlist.tracks, removed);
    }
  }

  fn saved_album_index(&self, album: &SavedAlbum) -> Option<usize> {
    let known = |id: &Option<String>, saved: &SavedAlbum| {
      id.is_some() && (saved.id == *id || saved.ytm_id == *id)
    };
    self.saved_albums.iter().position(|saved| {
      known(&album.id, saved)
        || known(&album.ytm_id, saved)
        || (album
          .title
          .as_deref()
          .is_some_and(|title| !title.is_empty())
          && saved.title == album.title
          && saved.artist == album.artist)
    })
  }

  #[must_use]
  pub fn is_album_saved(&self, album: &SavedAlbum) -> bool {
    self.saved_album_index(album).is_some()
  }

  /// `Save album` button. Returns `true` if the album is now saved.
  pub fn toggle_saved_album(&mut self, album: &SavedAlbum) -> bool {
    if let Some(index) = self.saved_album_index(album) {
      self.saved_albums.remove(index);
      return false;
    }
    self.saved_albums.insert(
      0,
      SavedAlbum {
        extra: Map::new(),
        ..album.clone()
      },
    );
    true
  }

  /// Keeps the YouTube Music id found for a saved album, beside its own. True if something changed.
  ///
  /// Only for the entry that was opened, told by its own id: another list of the same title and artist, such as a
  /// single, is not written on it.
  pub fn set_album_ytm_id(&mut self, album: &SavedAlbum, ytm_id: &str) -> bool {
    let opened = self.saved_albums.iter_mut().find(|saved| {
      saved.id == album.id
        && (album.id.is_some() || (saved.title == album.title && saved.artist == album.artist))
    });
    let Some(saved) = opened else {
      return false;
    };
    let ytm_id = Some(ytm_id.to_string());
    if saved.id == ytm_id || saved.ytm_id == ytm_id {
      return false;
    }
    saved.ytm_id = ytm_id;
    true
  }

  /// YouTube Music id of a followed artist, once found.
  #[must_use]
  pub fn followed_ytm_id(&self, name: &str) -> Option<&str> {
    let lower = name.trim().to_lowercase();
    self
      .favorite_artists
      .iter()
      .find(|artist| artist.name.trim().to_lowercase() == lower)
      .and_then(|artist| artist.ytm_id.as_deref())
  }

  /// Tracks of an artist already in the library: liked, playlists, history and local files, without the same
  /// twice, 100 at most.
  #[must_use]
  pub fn tracks_by(&self, name: &str) -> Vec<Track> {
    let wanted = clean_artist_name(name).to_lowercase();
    let mut seen = HashSet::new();
    self
      .favorites
      .iter()
      .chain(self.playlists.iter().flat_map(|playlist| &playlist.tracks))
      .chain(&self.history)
      .chain(&self.local_files)
      .filter(|track| {
        split_artists(track.artist.as_deref().unwrap_or(""))
          .iter()
          .any(|artist| clean_artist_name(artist).to_lowercase() == wanted)
      })
      .filter(|track| seen.insert(track.canonical_id(&self.platform)))
      .take(ARTIST_KNOWN_MAX)
      .cloned()
      .collect()
  }

  /// `isArtistFollowed`.
  #[must_use]
  pub fn is_followed(&self, name: &str) -> bool {
    let lower = name.trim().to_lowercase();
    self
      .favorite_artists
      .iter()
      .any(|artist| artist.name.trim().to_lowercase() == lower)
  }

  /// `toggleFollowArtist`. Returns `true` if the artist is now followed.
  pub fn toggle_follow(&mut self, name: &str, avatar: Option<&str>, fans: Option<f64>) -> bool {
    let clean = name.trim();
    let lower = clean.to_lowercase();
    let same = |other: &str| other.trim().to_lowercase() == lower;
    if self.is_followed(clean) {
      self.favorite_artists.retain(|artist| !same(&artist.name));
      if !self.unfollowed_artists.iter().any(|other| same(other)) {
        self.unfollowed_artists.push(clean.to_string());
      }
      self.new_releases.retain(|release| !same(&release.artist));
      return false;
    }
    self.unfollowed_artists.retain(|other| !same(other));
    self.unblock_artists_of(clean);
    self.favorite_artists.push(FavoriteArtist {
      name: clean.to_string(),
      avatar: avatar.map(str::to_string),
      fans,
      ..FavoriteArtist::default()
    });
    true
  }

  /// A check is due every 6 h, or when the clock went back. After a failed attempt, wait 1 h.
  #[must_use]
  pub const fn release_check_due(&self, now: i64) -> bool {
    let last = self.last_release_check_ms;
    if last <= now && now - last < RELEASE_CHECK_INTERVAL_MS {
      return false;
    }
    let attempt = self.last_release_attempt_ms;
    !(attempt > last && attempt <= now && now - attempt < RELEASE_RETRY_MS)
  }

  /// Body of `POST /api/releases`. `None`: no artist to check.
  #[must_use]
  pub fn release_request(&self, now: i64) -> Option<Value> {
    let artists: Vec<Value> = self
      .followed_artists()
      .into_iter()
      .filter_map(|artist| match (artist.mbid_state, &artist.mbid) {
        (MbidState::Ambiguous, _) => None,
        (MbidState::Resolved, Some(mbid)) => Some(json!({ "name": artist.name, "mbid": mbid })),
        _ => Some(json!({ "name": artist.name })),
      })
      .collect();
    if artists.is_empty() {
      return None;
    }
    let since = (self.last_release_check_ms - RELEASE_OVERLAP_MS).max(now - RELEASE_WINDOW_MS);
    Some(json!({
      "artists": artists,
      "since": local_day(since, 0),
      "today": local_day(now, 0),
      "resolveMax": RELEASE_RESOLVE_MAX,
    }))
  }

  /// A check that got no usable answer: only the attempt moves.
  pub const fn release_check_failed(&mut self, now: i64) {
    self.last_release_attempt_ms = now;
  }

  /// Applies a `/api/releases` response. Returns the number of new releases.
  pub fn apply_releases(&mut self, response: &Value, now: i64) -> usize {
    self.last_release_attempt_ms = now;
    if response.get("success").and_then(Value::as_bool) != Some(true) {
      return 0;
    }
    let flag = |key: &str| response.get(key).and_then(Value::as_bool) == Some(true);
    // Only a fully answered check moves the window: a partial one is re-queried from the same `since`.
    if flag("complete") {
      self.last_release_check_ms = now;
    }
    for entry in array_of(response, "resolved") {
      self.apply_resolution(entry);
    }
    let seen_before: HashSet<String> = self.seen_release_groups.iter().cloned().collect();
    let mut handled: HashSet<(String, String)> = HashSet::new();
    let mut announced: HashSet<String> = HashSet::new();
    let mut notified = 0;
    for entry in array_of(response, "releases") {
      let text = |key: &str| value_text(entry, key).to_string();
      let rgid = text("rgid");
      let mbid = value_text(entry, "artistMbid");
      let Some(artist) = self
        .favorite_artists
        .iter()
        .find(|artist| !mbid.is_empty() && artist.mbid.as_deref() == Some(mbid))
      else {
        continue;
      };
      if rgid.is_empty()
        || seen_before.contains(&rgid)
        || !handled.insert((rgid.clone(), mbid.to_string()))
      {
        continue;
      }
      let release = NewRelease {
        artist: artist.name.clone(),
        rgid: rgid.clone(),
        title: text("title"),
        primary_type: text("primaryType"),
        date: text("date"),
      };
      let baselined = artist.releases_baseline_ms.is_some();
      if !self.seen_release_groups.contains(&rgid) {
        self.seen_release_groups.push(rgid.clone());
      }
      // A collaboration is announced once, by its first credited artist that has a baseline.
      if baselined && announced.insert(rgid) {
        self.new_releases.push(release);
        notified += 1;
      }
    }
    trim_front(&mut self.seen_release_groups, SEEN_RELEASES_MAX);
    trim_front(&mut self.new_releases, NEW_RELEASES_MAX);
    let checked: HashSet<&str> = array_of(response, "checked")
      .iter()
      .filter_map(Value::as_str)
      .collect();
    for artist in &mut self.favorite_artists {
      if artist.releases_baseline_ms.is_none()
        && artist.mbid.as_deref().is_some_and(|m| checked.contains(m))
      {
        artist.releases_baseline_ms = Some(now);
      }
    }
    notified
  }

  fn apply_resolution(&mut self, entry: &Value) {
    let name = value_text(entry, "name").trim().to_lowercase();
    let Some(artist) = self
      .favorite_artists
      .iter_mut()
      .find(|artist| artist.name.trim().to_lowercase() == name)
    else {
      return;
    };
    match value_text(entry, "state") {
      "resolved" => {
        let mbid = value_text(entry, "mbid");
        if mbid.len() != 36 {
          return;
        }
        if artist.mbid.as_deref() != Some(mbid) {
          artist.mbid = Some(mbid.to_string());
          artist.releases_baseline_ms = None;
        }
        artist.mbid_state = MbidState::Resolved;
      }
      "ambiguous" => artist.mbid_state = MbidState::Ambiguous,
      _ => {}
    }
  }

  /// Removes a release from the home list. Returns whether it was there.
  pub fn dismiss_release(&mut self, rgid: &str) -> bool {
    let before = self.new_releases.len();
    self.new_releases.retain(|release| release.rgid != rgid);
    self.new_releases.len() != before
  }

  /// `getFavoriteArtistsList`: followed artists, no duplicates or left artists.
  #[must_use]
  pub fn followed_artists(&self) -> Vec<&FavoriteArtist> {
    let unfollowed: HashSet<String> = self
      .unfollowed_artists
      .iter()
      .map(|name| name.trim().to_lowercase())
      .collect();
    let mut seen = HashSet::new();
    self
      .favorite_artists
      .iter()
      .filter(|artist| {
        let lower = artist.name.trim().to_lowercase();
        !lower.is_empty()
          && !unfollowed.contains(&lower)
          && !self.is_artist_blocked(&artist.name)
          && seen.insert(lower)
      })
      .collect()
  }

  /// Keeps the avatar, follower count and YouTube Music id of a followed artist.
  pub fn update_artist_meta(
    &mut self,
    name: &str,
    avatar: Option<String>,
    fans: Option<f64>,
    ytm_id: Option<&str>,
  ) {
    let lower = name.trim().to_lowercase();
    for artist in self
      .favorite_artists
      .iter_mut()
      .filter(|artist| artist.name.trim().to_lowercase() == lower)
    {
      artist.avatar = avatar.clone().or(artist.avatar.take());
      artist.fans = fans.or(artist.fans);
      artist.ytm_id = ytm_id.map(str::to_string).or(artist.ytm_id.take());
    }
  }

  fn record_search(&mut self, entry: SearchEntry, now_ms: i64) {
    let key = entry.key.clone();
    self.search_history.retain(|other| other.key != key);
    let mut entry = entry;
    entry.extra.insert("ts".to_string(), json!(now_ms));
    self.search_history.insert(0, entry);
    self.search_history.truncate(SEARCH_HISTORY_MAX);
  }

  /// `recordSearchQuery`.
  pub fn record_search_query(&mut self, query: &str, thumb: Option<String>, now_ms: i64) {
    let query = query.trim();
    if query.is_empty() {
      return;
    }
    self.record_search(
      SearchEntry {
        kind: Some("query".to_string()),
        key: Some(format!("q:{}", normalize_match_text(query))),
        title: Some(query.to_string()),
        query: Some(query.to_string()),
        thumb,
        ..SearchEntry::default()
      },
      now_ms,
    );
  }

  /// `recordSearchTrack`.
  pub fn record_search_track(&mut self, track: &Track, now_ms: i64) {
    let Some(title) = track.title.as_deref().filter(|title| !title.is_empty()) else {
      return;
    };
    let mut extra = Map::new();
    extra.insert("explicit".to_string(), json!(track.is_explicit()));
    self.record_search(
      SearchEntry {
        kind: Some("track".to_string()),
        key: Some(format!("t:{}", track.canonical_id(&self.platform))),
        title: Some(strip_featuring(title)),
        subtitle: track.artist.clone(),
        thumb: track.thumb_url(),
        track: Some(track.clone()),
        extra,
        ..SearchEntry::default()
      },
      now_ms,
    );
  }

  /// `recordSearchArtist`.
  pub fn record_search_artist(
    &mut self,
    name: &str,
    thumb: Option<String>,
    verified: bool,
    now_ms: i64,
  ) {
    let name = name.trim();
    if name.is_empty() {
      return;
    }
    let mut extra = Map::new();
    extra.insert("verified".to_string(), json!(verified));
    self.record_search(
      SearchEntry {
        kind: Some("artist".to_string()),
        key: Some(format!("a:{}", normalize_match_text(name))),
        title: Some(name.to_string()),
        thumb,
        extra,
        ..SearchEntry::default()
      },
      now_ms,
    );
  }

  /// Rows shown under the field: 12 at most, filtered by the typed text.
  #[must_use]
  pub fn search_history_matching(&self, typed: &str) -> Vec<&SearchEntry> {
    let typed = normalize_match_text(typed);
    self
      .search_history
      .iter()
      .filter(|entry| {
        typed.is_empty()
          || normalize_match_text(&format!(
            "{} {}",
            entry.title.as_deref().unwrap_or(""),
            entry.subtitle.as_deref().unwrap_or("")
          ))
          .contains(&typed)
      })
      .take(12)
      .collect()
  }

  fn local_key(track: &Track) -> Option<&str> {
    track
      .path
      .as_deref()
      .or_else(|| track.extra.get("filePath").and_then(Value::as_str))
      .or(track.url.as_deref())
      .filter(|key| !key.is_empty())
  }

  /// `mergeLocalFiles`, [`MAX_LOCAL_FILES`] in all at most. Returns the number of tracks added and whether some
  /// were left out.
  pub fn merge_local_files(&mut self, new_tracks: Vec<Track>) -> (usize, bool) {
    let added_keys: HashSet<String> = new_tracks
      .iter()
      .flat_map(|track| {
        [
          track.path.clone(),
          track
            .extra
            .get("filePath")
            .and_then(Value::as_str)
            .map(str::to_string),
          track.url.clone(),
          track.id.clone(),
        ]
      })
      .flatten()
      .collect();
    self
      .removed_local_paths
      .retain(|path| !added_keys.contains(path));
    let mut existing: HashSet<String> = self
      .local_files
      .iter()
      .filter_map(|track| Self::local_key(track).map(str::to_string))
      .collect();
    let mut added = 0;
    let mut left_out = false;
    for track in new_tracks {
      if let Some(key) = Self::local_key(&track).map(str::to_string)
        && existing.insert(key)
      {
        if self.local_files.len() >= MAX_LOCAL_FILES {
          left_out = true;
          continue;
        }
        self.local_files.push(track);
        added += 1;
      }
    }
    (added, left_out)
  }

  /// Follows a folder added by hand; a parent takes the place of its subfolders.
  pub fn follow_folder(&mut self, folder: &Path) -> Followed {
    let Some(name) = folder.to_str().filter(|_| folder.is_absolute()) else {
      return Followed::Nothing;
    };
    let added = path_key(folder);
    let keys: Vec<Vec<String>> = self
      .local_folders
      .iter()
      .map(|kept| path_key(Path::new(kept)))
      .collect();
    if keys.iter().any(|kept| added.starts_with(kept)) {
      return Followed::Nothing;
    }
    let mut under = keys.iter().map(|kept| kept.starts_with(&added));
    self
      .local_folders
      .retain(|_| !under.next().unwrap_or(false));
    if self.local_folders.len() >= MAX_LOCAL_FOLDERS {
      return Followed::Full;
    }
    self.local_folders.push(name.to_string());
    Followed::Added
  }

  /// `removeTracksFromLocalLibrary`. The files themselves are left to `/api/library-remove`.
  pub fn remove_local_files(&mut self, tracks: &[Track]) -> RemovedLocal {
    let ids: HashSet<String> = tracks
      .iter()
      .filter_map(|track| track.id.clone())
      .filter(|id| !id.is_empty())
      .collect();
    let paths: HashSet<String> = tracks
      .iter()
      .filter_map(|track| Self::local_key(track).map(str::to_string))
      .collect();
    let removed = take_where(&mut self.local_files, |track| {
      track.id.as_ref().is_some_and(|id| ids.contains(id))
        || Self::local_key(track).is_some_and(|key| paths.contains(key))
    });
    let mut hidden = Vec::new();
    for value in paths.iter().chain(ids.iter()) {
      if !self.removed_local_paths.contains(value) {
        self.removed_local_paths.push(value.clone());
        hidden.push(value.clone());
      }
    }
    RemovedLocal {
      removed,
      hidden,
      ids: ids.into_iter().collect(),
    }
  }

  /// Puts removed local files back, except those added again since, and shows them again.
  pub fn restore_local_files(&mut self, mut removal: RemovedLocal) {
    self
      .removed_local_paths
      .retain(|path| !removal.hidden.contains(path));
    let keys: HashSet<&str> = self
      .local_files
      .iter()
      .filter_map(Self::local_key)
      .collect();
    let ids: HashSet<&str> = self
      .local_files
      .iter()
      .filter_map(|track| track.id.as_deref())
      .collect();
    removal.removed.retain(|(_, track)| {
      !Self::local_key(track).is_some_and(|key| keys.contains(key))
        && !track.id.as_deref().is_some_and(|id| ids.contains(id))
    });
    put_back(&mut self.local_files, removal.removed);
  }

  /// Removes the tracks from the blocklist (`renderLocalFiles`).
  pub fn drop_removed_local_files(&mut self) {
    let removed: HashSet<&str> = self
      .removed_local_paths
      .iter()
      .map(String::as_str)
      .collect();
    self.local_files.retain(|track| {
      !Self::local_key(track).is_some_and(|key| removed.contains(key))
        && !track.id.as_deref().is_some_and(|id| removed.contains(id))
    });
  }

  /// Files to re-read: without cover or artist (`renderLocalFiles`).
  #[must_use]
  pub fn local_files_to_rescan(&self) -> Vec<String> {
    self
      .local_files
      .iter()
      .filter(|track| {
        track.thumbnail.as_deref().unwrap_or("").is_empty()
          || track.artist.as_deref() == Some("Unknown Artist")
      })
      .filter_map(|track| track.path.clone())
      .collect()
  }

  /// Applies the re-read metadata. An entry keeps its identity, and the duration learnt by playing the file when its
  /// headers give none.
  pub fn apply_rescan(&mut self, fresh: Vec<Track>) {
    let by_path: HashMap<String, Track> = fresh
      .into_iter()
      .filter_map(|track| Some((track.path.clone()?, track)))
      .collect();
    for track in &mut self.local_files {
      if let Some(new) = local_file_path(track).and_then(|path| by_path.get(path)) {
        let (added_at, played_at) = (track.added_at, track.played_at);
        // Never 0 after a reading: 0 asks for one.
        let known = |duration: Option<f64>| duration.filter(|seconds| *seconds > 0.0);
        let duration = known(new.duration).or(known(track.duration));
        let id = track.id.take().or_else(|| new.id.clone());
        let mut extra = track.extra.clone();
        extra.extend(new.extra.clone());
        *track = Track {
          id,
          added_at: added_at.or(new.added_at),
          played_at,
          duration,
          extra,
          ..new.clone()
        };
      }
    }
  }

  /// `recordWaveSkip`.
  pub fn record_wave_skip(&mut self, track: &Track, now_ms: i64) {
    let artist = track.artist.as_deref().unwrap_or("").trim().to_string();
    let key = track_key(track);
    if key.is_empty() && artist.is_empty() {
      return;
    }
    self
      .wave_skips
      .push(json!({ "key": key, "artist": artist, "t": now_ms }));
    if self.wave_skips.len() > WAVE_SKIPS_MAX {
      let excess = self.wave_skips.len() - WAVE_SKIPS_MAX;
      self.wave_skips.drain(..excess);
    }
  }

  fn feedback_list(&self, key: &str) -> Vec<Value> {
    self
      .mix_feedback
      .get(key)
      .and_then(Value::as_array)
      .cloned()
      .unwrap_or_default()
  }

  /// Note d'un mix (`ratingsByMix`).
  #[must_use]
  pub fn mix_rating(&self, mix_id: &str) -> Option<&str> {
    self.mix_feedback.get("ratingsByMix")?.get(mix_id)?.as_str()
  }

  /// `handleDailyMixRating`. A like records the tracks and artists of the mix as seeds. A dislike keeps the
  /// tracks of the mix away for [`PENALTY_MS`] (dated `t`), never their artists.
  pub fn rate_mix(
    &mut self,
    mix_id: &str,
    artist: Option<&str>,
    tracks: &[Track],
    like: bool,
    now_ms: i64,
  ) {
    let rating = if like { "like" } else { "dislike" };
    let ratings = self
      .mix_feedback
      .entry("ratingsByMix".to_string())
      .or_insert_with(|| json!({}));
    if !ratings.is_object() {
      *ratings = json!({});
    }
    ratings[mix_id] = json!(rating);
    let tracks_key = if like {
      "likedTracks"
    } else {
      "dislikedTracks"
    };
    let mut known_tracks = self.feedback_list(tracks_key);
    if !like {
      known_tracks.retain(|known| penalty_active(known, now_ms));
    }
    let mut known_artists = self.feedback_list("likedArtists");
    let mut add_artist = |name: &str| {
      let name = name.trim();
      if like
        && !name.is_empty()
        && !known_artists
          .iter()
          .any(|known| known.as_str() == Some(name))
      {
        known_artists.push(json!(name));
      }
    };
    if let Some(artist) = artist.filter(|artist| *artist != "Daily Mix") {
      artist.split(',').for_each(&mut add_artist);
    }
    for track in tracks {
      if let Some(artist) = &track.artist {
        add_artist(artist);
      }
      let id = track.id.as_deref().unwrap_or("");
      let key = if track.artist.is_some() && track.title.is_some() {
        track_key(track)
      } else {
        id.to_string()
      };
      let same = |known: &Value| {
        (!id.is_empty() && value_text(known, "id") == id)
          || (!key.is_empty() && value_text(known, "key") == key)
      };
      if !like {
        known_tracks.retain(|known| !same(known));
      } else if known_tracks.iter().any(same) {
        continue;
      }
      let mut entry = json!({
        "id": id,
        "title": track.title.as_deref().unwrap_or(""),
        "artist": track.artist.as_deref().unwrap_or(""),
        "key": key,
      });
      if !like {
        entry["t"] = json!(now_ms);
      }
      known_tracks.push(entry);
    }
    self
      .mix_feedback
      .insert(tracks_key.to_string(), Value::Array(known_tracks));
    if like {
      self
        .mix_feedback
        .insert("likedArtists".to_string(), Value::Array(known_artists));
    }
  }

  /// `getWaveAvoid`. Skips and mix dislikes count for [`PENALTY_MS`]; blocks count for good.
  #[must_use]
  pub fn wave_avoid(&self, now_ms: i64) -> Value {
    let mut keys: Vec<String> = Vec::new();
    let mut counts: HashMap<String, (u32, String)> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    for skip in self
      .wave_skips
      .iter()
      .filter(|skip| penalty_active(skip, now_ms))
    {
      let key = value_text(skip, "key");
      if !key.is_empty() {
        keys.push(key.to_string());
      }
      let artist = value_text(skip, "artist").trim();
      let normalized = normalize_artist_name(artist);
      if !normalized.is_empty() {
        let entry = counts.entry(normalized.clone()).or_insert_with(|| {
          order.push(normalized);
          (0, artist.to_string())
        });
        entry.0 += 1;
      }
    }
    let mut artists: Vec<String> = order
      .iter()
      .filter_map(|name| {
        counts
          .get(name)
          .filter(|(count, _)| *count >= 3)
          .map(|(_, display)| display.clone())
      })
      .collect();
    let mut add_artist = |name: &str| {
      let name = name.trim();
      if !name.is_empty() && !artists.iter().any(|known| known == name) {
        artists.push(name.to_string());
      }
    };
    for disliked in self
      .feedback_list("dislikedTracks")
      .into_iter()
      .filter(|disliked| penalty_active(disliked, now_ms))
    {
      for field in ["key", "id"] {
        let value = value_text(&disliked, field);
        if !value.is_empty() {
          keys.push(value.to_string());
        }
      }
      let (artist, title) = (
        value_text(&disliked, "artist"),
        value_text(&disliked, "title"),
      );
      if !artist.is_empty() && !title.is_empty() {
        keys.push(get_track_normalized_key(artist, title));
      }
    }
    self
      .blocked_artists
      .iter()
      .for_each(|name| add_artist(name));
    for blocked in &self.blocked_tracks {
      keys.extend(blocked.key.clone());
      keys.extend(blocked.id.clone());
      if let (Some(artist), Some(title)) = (&blocked.artist, &blocked.title) {
        keys.push(get_track_normalized_key(artist, title));
      }
    }
    let mut seen = HashSet::new();
    keys.retain(|key| seen.insert(key.clone()));
    json!({ "keys": keys, "artists": artists })
  }

  /// `computeTasteProfile`.
  #[must_use]
  pub fn taste_profile(&self, max_seeds: usize, now_ms: i64) -> Value {
    #[derive(Default)]
    struct Entry {
      artist: String,
      title: String,
      id: String,
      platform: String,
      weight: f64,
      seen: HashSet<String>,
      favorite: bool,
    }

    let avoid = self.wave_avoid(now_ms);
    let disliked_artists: HashSet<String> = avoid["artists"]
      .as_array()
      .into_iter()
      .flatten()
      .filter_map(Value::as_str)
      .map(normalize_artist_name)
      .collect();
    let disliked_keys: HashSet<String> = avoid["keys"]
      .as_array()
      .into_iter()
      .flatten()
      .filter_map(Value::as_str)
      .map(|key| key.trim().to_lowercase())
      .collect();
    let identity = |track: &Track, normalized: &str| -> String {
      track
        .id
        .clone()
        .or_else(|| track.url.clone())
        .or_else(|| {
          track
            .extra
            .get("key")
            .and_then(Value::as_str)
            .map(str::to_string)
        })
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| normalized.to_string())
    };

    let mut recency: HashMap<String, f64> = HashMap::new();
    let mut repeat: HashMap<String, f64> = HashMap::new();
    for (index, track) in (0_i32..).zip(&self.history) {
      let id = identity(track, &track_key(track));
      if id.is_empty() || id == "::" {
        continue;
      }
      match recency.entry(id) {
        MapEntry::Occupied(known) => {
          let bonus = repeat.entry(known.key().clone()).or_insert(0.0);
          *bonus = (*bonus + 0.5).min(2.0);
        }
        MapEntry::Vacant(slot) => {
          slot.insert(match track.played_at.filter(|at| *at > 0) {
            Some(at) => 0.5_f64.powf(((now_ms - at).max(0) as f64 / 86_400_000.0) / 21.0),
            None => 0.97_f64.powi(index),
          });
        }
      }
    }

    let mut merged: Vec<Entry> = Vec::new();
    let mut positions: HashMap<String, usize> = HashMap::new();
    let platform = self.platform.clone();
    let mut entry_for = |track: &Track, merged: &mut Vec<Entry>| -> Option<(usize, String)> {
      let artist = track.artist.as_deref()?.trim();
      let title = track.title.as_deref()?.trim();
      if artist.is_empty()
        || title.is_empty()
        || disliked_artists.contains(&normalize_artist_name(artist))
      {
        return None;
      }
      let key = get_track_normalized_key(artist, title);
      if key.is_empty() || key == "::" || disliked_keys.contains(&key.to_lowercase()) {
        return None;
      }
      if track
        .id
        .as_deref()
        .is_some_and(|id| disliked_keys.contains(&id.to_lowercase()))
      {
        return None;
      }
      let at = *positions.entry(key.clone()).or_insert_with(|| {
        merged.push(Entry {
          artist: artist.to_string(),
          title: title.to_string(),
          id: track.id.clone().unwrap_or_default(),
          platform: track.platform.clone().unwrap_or_else(|| platform.clone()),
          ..Entry::default()
        });
        merged.len() - 1
      });
      let entry = &mut merged[at];
      if entry.id.is_empty() && track.id.is_some() {
        entry.id = track.id.clone().unwrap_or_default();
        entry.platform = track.platform.clone().unwrap_or_else(|| platform.clone());
      }
      Some((at, key))
    };

    for track in &self.favorites {
      if let Some((at, _)) = entry_for(track, &mut merged)
        && !merged[at].favorite
      {
        merged[at].weight += 3.0;
        merged[at].favorite = true;
      }
    }
    for track in &self.history {
      if let Some((at, key)) = entry_for(track, &mut merged) {
        let id = identity(track, &key);
        if merged[at].seen.insert(id.clone()) {
          merged[at].weight +=
            recency.get(&id).copied().unwrap_or(0.0) + repeat.get(&id).copied().unwrap_or(0.0);
        }
      }
    }
    for liked in self.feedback_list("likedTracks") {
      let track = Track {
        id: Some(value_text(&liked, "id").to_string()).filter(|id| !id.is_empty()),
        title: Some(value_text(&liked, "title").to_string()),
        artist: Some(value_text(&liked, "artist").to_string()),
        ..Track::default()
      };
      if let Some((at, _)) = entry_for(&track, &mut merged) {
        merged[at].weight += 3.0;
      }
    }

    let mut artist_weights: Vec<(String, String, f64)> = Vec::new();
    let mut add_weight = |name: &str, weight: f64| {
      let normalized = normalize_artist_name(name);
      if normalized.is_empty() {
        return;
      }
      match artist_weights
        .iter_mut()
        .find(|(known, _, _)| *known == normalized)
      {
        Some(entry) => entry.2 += weight,
        None => artist_weights.push((normalized, name.trim().to_string(), weight)),
      }
    };
    for entry in &merged {
      add_weight(&entry.artist, entry.weight);
    }
    for liked in self.feedback_list("likedArtists") {
      if let Some(name) = liked.as_str() {
        add_weight(name, 4.0);
      }
    }
    artist_weights.sort_by(|a, b| b.2.total_cmp(&a.2));
    let top_artists: Vec<&str> = artist_weights
      .iter()
      .take(5)
      .map(|(_, display, _)| display.as_str())
      .collect();

    let track_count = merged.len().max(self.favorites.len());
    merged.sort_by(|a, b| b.weight.total_cmp(&a.weight));
    let seeds: Vec<Value> = merged
      .iter()
      .take(max_seeds)
      .map(|seed| {
        json!({
          "artist": seed.artist,
          "title": seed.title,
          "id": seed.id,
          "platform": seed.platform,
          "weight": (seed.weight * 1000.0).round() / 1000.0,
        })
      })
      .collect();

    let all = self.favorites.iter().chain(&self.history);
    let (mut cyrillic, mut total, mut duration_sum, mut duration_count) =
      (0_usize, 0_usize, 0.0, 0_u32);
    for track in all {
      total += 1;
      if track
        .title
        .as_deref()
        .is_some_and(riff_core::discovery::has_cyrillic)
      {
        cyrillic += 1;
      }
      if let Some(duration) = track.duration.filter(|duration| *duration > 0.0) {
        duration_sum += duration;
        duration_count += 1;
      }
    }
    let script = if total > 0 && cyrillic as f64 > total as f64 * 0.35 {
      "Cyrillic"
    } else {
      "Latin"
    };
    let average = if duration_count > 0 {
      (duration_sum / f64::from(duration_count)).round() as i64
    } else {
      0
    };
    json!({
      "trackCount": track_count,
      "topArtists": top_artists,
      "dominantScript": script,
      "avgDuration": average,
      "bpmLabel": null,
      "energyLabel": null,
      "seeds": seeds,
    })
  }

  /// Body of a `/api/vibe` request: the endless "For you".
  #[must_use]
  pub fn vibe_payload(&self, limit: u32, refresh: bool, now_ms: i64) -> Value {
    let profile = self.taste_profile(8, now_ms);
    let mut payload = json!({
      "history": self.history.iter().take(30).collect::<Vec<_>>(),
      "favorites": self.favorites.iter().take(25).collect::<Vec<_>>(),
      "platform": "youtube",
      "limit": limit,
      "seeds": profile["seeds"],
      "clientProfile": profile,
      "avoid": self.wave_avoid(now_ms),
    });
    if refresh {
      payload["refresh"] = json!(true);
    }
    if self.discovery {
      payload["discovery"] = json!(true);
    }
    payload
  }
}

/// Liked songs read from YouTube Music, as the sync applies them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct YtmSnapshot {
  /// Tracks in the order of the YouTube list.
  pub items: Vec<Track>,
  /// The whole list was read and understood: only then can a like be removed.
  pub complete: bool,
  /// Fingerprint of the YouTube account; empty if unknown.
  pub account: String,
}

/// What [`UserData::apply_ytm_likes`] changed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct YtmApplied {
  pub added: usize,
  pub removed: usize,
  /// Likes gone from YouTube that wait for a click (over the threshold).
  pub pending: usize,
  /// Songs of the YouTube list.
  pub total: usize,
  /// The list belongs to another account than the one the markers came from.
  pub account_changed: bool,
}

impl UserData {
  /// One-way sync of the YouTube Music liked songs into the favorites. Pure: one pass over each list, no
  /// `is_favorite` (linear, allocating) in the loop.
  ///
  /// - New likes join at the top in YouTube order, unless blocked or unliked in Riff since (`suppressed`).
  /// - A like made in Riff is never touched.
  /// - Removals only for imported likes, only if the list is `complete`, at most `max(20, 10 %)` of them: above,
  ///   nothing goes and the ids wait in `pending_removal`.
  /// - Another account than last time, or an unknown one: markers are dropped (the likes become manual), no removal.
  pub fn apply_ytm_likes(&mut self, snapshot: &YtmSnapshot, now_ms: i64) -> YtmApplied {
    let same_account = !snapshot.account.is_empty() && self.ytm_sync.account == snapshot.account;
    let account_changed = !same_account && !snapshot.account.is_empty();
    if account_changed {
      for favorite in &mut self.favorites {
        favorite.like_source = None;
      }
      self.ytm_sync.pending_removal.clear();
      if !self.ytm_sync.account.is_empty() {
        self.ytm_sync.suppressed.clear();
        self.ytm_sync.recent.clear();
      }
    }
    if !snapshot.account.is_empty() {
      self.ytm_sync.account.clone_from(&snapshot.account);
    }
    self
      .ytm_sync
      .recent
      .retain(|entry| is_recent(entry, now_ms));
    let clicked = |liked: bool| {
      self
        .ytm_sync
        .recent
        .iter()
        .filter(move |entry| entry.liked == liked)
        .map(|entry| entry.id.as_str())
    };
    let live: HashSet<&str> = snapshot
      .items
      .iter()
      .filter_map(|track| track.id.as_deref())
      .collect();
    for favorite in &mut self.favorites {
      if favorite.like_source.as_deref() == Some(YTM_SENT_SOURCE)
        && favorite.id.as_deref().is_some_and(|id| live.contains(id))
      {
        favorite.like_source = Some(YTM_LIKE_SOURCE.to_string());
      }
    }
    let (fresh, stale, imported) = {
      let suppressed: HashSet<&str> = self
        .ytm_sync
        .suppressed
        .iter()
        .map(String::as_str)
        .chain(clicked(false))
        .collect();
      let just_liked: HashSet<&str> = clicked(true).collect();
      let default_platform = self.platform.as_str();
      let mut known: HashSet<&str> =
        HashSet::with_capacity(self.favorites.len() + snapshot.items.len());
      let mut stale: Vec<String> = Vec::new();
      let mut imported = 0_usize;
      for favorite in &self.favorites {
        let platform = favorite
          .platform
          .as_deref()
          .filter(|platform| !platform.is_empty())
          .unwrap_or(default_platform);
        let id = favorite.id.as_deref().filter(|id| !id.is_empty());
        if let Some(id) = id
          && matches!(platform, "youtube" | "ytmusic")
        {
          known.insert(id);
        }
        if favorite.like_source.as_deref() == Some(YTM_LIKE_SOURCE) {
          imported += 1;
          if let Some(id) = id
            && !live.contains(id)
            && !just_liked.contains(id)
          {
            stale.push(id.to_owned());
          }
        }
      }
      // The block test normalizes text: skipped when there is nothing to match.
      let any_block = !self.blocked_tracks.is_empty() || !self.blocked_artists.is_empty();
      let mut fresh: Vec<Track> = Vec::new();
      for item in &snapshot.items {
        let Some(id) = item.id.as_deref().filter(|id| !id.is_empty()) else {
          continue;
        };
        if !known.insert(id) || suppressed.contains(id) || (any_block && self.is_blocked(item)) {
          continue;
        }
        fresh.push(Track {
          platform: Some(YTM_PLATFORM.to_string()),
          like_source: Some(YTM_LIKE_SOURCE.to_string()),
          added_at: Some(now_ms),
          ..item.clone()
        });
      }
      (fresh, stale, imported)
    };
    let mut removed = 0;
    let mut pending = 0;
    if snapshot.complete {
      if same_account {
        if stale.len() <= YTM_REMOVAL_FLOOR.max(imported / 10) {
          let gone: HashSet<&str> = stale.iter().map(String::as_str).collect();
          let before = self.favorites.len();
          self.favorites.retain(|favorite| {
            !(favorite.like_source.as_deref() == Some(YTM_LIKE_SOURCE)
              && favorite.id.as_deref().is_some_and(|id| gone.contains(id)))
          });
          removed = before - self.favorites.len();
          self.ytm_sync.pending_removal.clear();
        } else {
          pending = stale.len().min(YTM_SUPPRESSED_MAX);
          self.ytm_sync.pending_removal = stale.into_iter().take(YTM_SUPPRESSED_MAX).collect();
        }
      }
      self
        .ytm_sync
        .suppressed
        .retain(|id| live.contains(id.as_str()));
    } else {
      self.ytm_sync.pending_removal.clear();
    }
    let added = fresh.len();
    self.favorites.splice(0..0, fresh);
    self.ytm_sync.last_attempt_ms = now_ms;
    self.ytm_sync.last_ok_ms = now_ms;
    self.ytm_sync.state = YtmSyncState::Ok;
    YtmApplied {
      added,
      removed,
      pending,
      total: snapshot.items.len(),
      account_changed,
    }
  }

  /// "Remove N songs": drops the imported likes that YouTube no longer has and that the sync left in place.
  /// Returns the number removed.
  pub fn remove_pending_ytm_likes(&mut self) -> usize {
    let gone: HashSet<&str> = self
      .ytm_sync
      .pending_removal
      .iter()
      .map(String::as_str)
      .collect();
    let before = self.favorites.len();
    self.favorites.retain(|favorite| {
      !(favorite.like_source.as_deref() == Some(YTM_LIKE_SOURCE)
        && favorite.id.as_deref().is_some_and(|id| gone.contains(id)))
    });
    let removed = before - self.favorites.len();
    self.ytm_sync.pending_removal.clear();
    removed
  }

  /// A sync attempt that failed. The session states are persisted: they stop the sync until the next sign-in.
  pub const fn ytm_sync_failed(&mut self, now_ms: i64, state: Option<YtmSyncState>) {
    self.ytm_sync.last_attempt_ms = now_ms;
    if let Some(state) = state {
      self.ytm_sync.state = state;
    }
  }

  /// A new sign-in: the session is valid again.
  pub const fn ytm_signed_in(&mut self) {
    self.ytm_sync.state = YtmSyncState::Ok;
  }
}

#[cfg(test)]
mod tests {
  use super::{
    ArtistToken::{Artist, Sep},
    NORMALIZED_ARTISTS_MAX, normalize_artist_name, normalized_artists_len, split_artist_tokens,
  };

  #[test]
  fn the_artist_name_cache_stays_bounded_and_exact() {
    for n in 0..NORMALIZED_ARTISTS_MAX * 2 {
      let name = format!("Artist {n} (Official)");
      assert_eq!(normalize_artist_name(&name), format!("artist {n}"));
      assert_eq!(normalize_artist_name(&name), format!("artist {n}"));
      assert!(normalized_artists_len() <= NORMALIZED_ARTISTS_MAX);
    }
  }

  fn tokens(raw: &str) -> Vec<super::ArtistToken> {
    split_artist_tokens(raw)
  }

  #[test]
  fn artist_tokens_keep_the_original_separators() {
    assert_eq!(
      tokens("Daft Punk & Julian Casablancas"),
      [
        Artist("Daft Punk".into()),
        Sep(" & ".into()),
        Artist("Julian Casablancas".into())
      ]
    );
    assert_eq!(
      tokens("A, B,C"),
      [
        Artist("A".into()),
        Sep(", ".into()),
        Artist("B".into()),
        Sep(",".into()),
        Artist("C".into())
      ]
    );
    assert_eq!(
      tokens("Song Artist (feat. Guest)"),
      [
        Artist("Song Artist".into()),
        Sep(" feat. ".into()),
        Artist("Guest".into())
      ]
    );
  }

  #[test]
  fn artist_tokens_of_a_single_or_missing_name() {
    assert_eq!(tokens("NAY"), [Artist("NAY".into())]);
    assert_eq!(tokens("  "), [Artist("Unknown artist".into())]);
  }

  #[test]
  fn the_sidebar_width_snaps_like_riff() {
    assert_eq!(super::snap_sidebar_width(0.0), 84);
    assert_eq!(super::snap_sidebar_width(179.9), 84);
    assert_eq!(super::snap_sidebar_width(180.0), 256);
    assert_eq!(super::snap_sidebar_width(300.4), 300);
    assert_eq!(super::snap_sidebar_width(1000.0), 390);
    assert_eq!(super::snap_sidebar_width(f32::NAN), 84);
  }

  use super::*;
  use crate::user_data::SortMode;

  const NOW: i64 = 1_800_000_000_000;

  fn track(id: &str, artist: &str, title: &str) -> Track {
    Track {
      id: Some(id.into()),
      artist: Some(artist.into()),
      title: Some(title.into()),
      ..Track::default()
    }
  }

  fn data() -> UserData {
    UserData::default()
  }

  #[test]
  fn toggling_a_favorite_adds_it_first_with_a_date_then_removes_it() {
    let mut data = data();
    data.favorites.push(track("old", "A", "Old"));
    let new = track("new", "B", "New");
    assert!(data.toggle_favorite(&new, NOW));
    assert_eq!(data.favorites[0].id.as_deref(), Some("new"));
    assert_eq!(data.favorites[0].added_at, Some(NOW));
    assert!(data.is_favorite(&new));
    assert!(!data.toggle_favorite(&new, NOW));
    assert_eq!(data.favorites.len(), 1);
  }

  #[test]
  fn bulk_favorites_skip_those_already_there() {
    let mut data = data();
    data.favorites.push(track("a", "A", "A"));
    assert_eq!(
      data.add_favorites(&[track("a", "A", "A"), track("b", "B", "B")], NOW),
      1
    );
    assert_eq!(data.favorites.len(), 2);
  }

  #[test]
  fn the_history_moves_a_track_first_and_stays_bounded() {
    let mut data = data();
    for index in 0..120 {
      data.record_played(&track(&format!("t{index}"), "A", "T"), NOW);
    }
    assert_eq!(data.history.len(), 100);
    data.record_played(&track("t110", "A", "T"), NOW + 1);
    assert_eq!(data.history.len(), 100);
    assert_eq!(data.history[0].id.as_deref(), Some("t110"));
    assert_eq!(data.history[0].played_at, Some(NOW + 1));
  }

  #[test]
  fn history_keeps_one_entry_for_both_platforms() {
    let mut data = data();
    let on = |platform: &str| Track {
      platform: Some(platform.into()),
      ..track("dQw4w9WgXcQ", "A", "T")
    };
    data.record_played(&on("ytmusic"), NOW);
    data.record_played(&on("youtube"), NOW + 1);
    assert_eq!(data.history.len(), 1);
    assert_eq!(data.history[0].platform.as_deref(), Some("youtube"));
    assert_eq!(data.history[0].played_at, Some(NOW + 1));
  }

  #[test]
  fn a_rename_applies_everywhere_and_to_future_tracks() {
    let mut data = data();
    let original = track("a", "Old artist", "Old title");
    data.favorites.push(original.clone());
    data.history.push(original.clone());
    data.create_playlist("P", vec![original.clone()], NOW, 1);
    data.rename_track(&original, " New ", "", NOW);
    assert_eq!(data.favorites[0].title.as_deref(), Some("New"));
    assert_eq!(data.favorites[0].artist.as_deref(), Some("Unknown artist"));
    assert_eq!(data.history[0].title.as_deref(), Some("New"));
    assert_eq!(data.playlists[0].tracks[0].title.as_deref(), Some("New"));
    let mut fresh = original;
    data.apply_rename(&mut fresh);
    assert_eq!(fresh.title.as_deref(), Some("New"));
  }

  #[test]
  fn blocking_and_liking_a_track_exclude_each_other() {
    let mut data = data();
    let song = track("a", "Artist", "Song");
    data.favorites.push(song.clone());
    assert!(data.toggle_block_track(&song));
    assert!(!data.is_favorite(&song));
    assert!(data.toggle_favorite(&song, NOW));
    assert!(data.is_favorite(&song));
    assert!(!data.is_track_blocked(&song));
    assert!(data.toggle_block_track(&song));
    assert_eq!(data.add_favorites(std::slice::from_ref(&song), NOW), 1);
    assert!(!data.is_track_blocked(&song));
  }

  #[test]
  fn blocking_a_track_matches_by_id_key_or_title() {
    let mut data = data();
    let song = track("a", "Artist", "Song");
    assert!(data.toggle_block_track(&song));
    assert!(data.is_track_blocked(&song));
    assert!(data.is_track_blocked(&track("other", "Artist", "Song")));
    assert!(!data.is_track_blocked(&track("other", "Someone Else", "Another")));
    assert!(!data.toggle_block_track(&song));
    assert!(!data.is_track_blocked(&song));
  }

  #[test]
  fn blocking_an_artist_ignores_noise_words() {
    let mut data = data();
    assert!(data.toggle_block_artist("Daft Punk"));
    assert!(data.is_artist_blocked("daft punk VEVO"));
    assert!(data.is_blocked(&track("a", "Daft Punk", "T")));
    assert!(!data.is_artist_blocked("  "));
    assert!(!data.toggle_block_artist("DAFT PUNK"));
    assert!(data.blocked_artists.is_empty());
  }

  #[test]
  fn a_blocked_artist_is_blocked_inside_a_multi_artist_title() {
    let mut data = data();
    data.toggle_block_artist("Pharrell");
    assert!(data.is_blocked(&track("a", "Daft Punk, Pharrell", "T")));
    assert!(data.is_blocked(&track("b", "Daft Punk feat. Pharrell", "T")));
    assert!(!data.is_blocked(&track("c", "Daft Punk", "T")));
  }

  #[test]
  fn a_known_duo_is_blocked_whole_or_not_at_all() {
    let mut data = data();
    data.toggle_block_artist("Garfunkel");
    assert!(!data.is_blocked(&track("a", "Simon & Garfunkel", "T")));
    data.toggle_block_artist("Simon & Garfunkel");
    assert!(data.is_blocked(&track("a", "Simon & Garfunkel", "T")));
  }

  fn local_file(id: &str, path: &str) -> Track {
    Track {
      id: Some(id.into()),
      title: Some("Intro".into()),
      platform: Some("local".into()),
      path: Some(path.into()),
      ..Track::default()
    }
  }

  #[test]
  fn blocking_a_local_file_without_artist_does_not_reach_the_other_files_of_the_same_title() {
    let mut data = data();
    let first = local_file("l1", "C:/m/a/intro.mp3");
    let second = local_file("l2", "C:/m/b/intro.mp3");
    assert!(data.toggle_block_track(&first));
    assert!(data.is_track_blocked(&first));
    assert!(!data.is_track_blocked(&second));
    assert!(data.toggle_block_track(&second));
    assert!(!data.toggle_block_track(&first));
    assert!(!data.is_track_blocked(&first));
    assert!(data.is_track_blocked(&second));
  }

  #[test]
  fn a_blocked_local_file_is_found_again_by_its_path() {
    let mut data = data();
    data.toggle_block_track(&local_file("l1", "C:/m/a/intro.mp3"));
    assert!(data.is_track_blocked(&local_file("renumbered", "C:/m/a/intro.mp3")));
  }

  #[test]
  fn blocking_an_artist_drops_its_liked_tracks_and_stops_following_it() {
    let mut data = data();
    data.favorites = vec![
      track("a", "Muse", "One"),
      track("b", "Queen", "Two"),
      track("c", "Muse, Matt", "Three"),
    ];
    data.toggle_follow("Muse", None, None);
    assert!(data.toggle_block_artist("Muse"));
    let ids: Vec<_> = data
      .favorites
      .iter()
      .map(|t| t.id.clone().unwrap())
      .collect();
    assert_eq!(ids, ["b"], "the track with several artists is included too");
    assert!(!data.is_followed("Muse"));
  }

  #[test]
  fn liking_a_track_or_following_a_blocked_artist_unblocks_it() {
    let mut data = data();
    data.toggle_block_artist("Muse");
    assert!(data.toggle_favorite(&track("a", "Muse", "One"), NOW));
    assert!(!data.is_artist_blocked("Muse"));
    data.toggle_block_artist("Queen");
    assert_eq!(data.add_favorites(&[track("b", "Queen", "Two")], NOW), 1);
    assert!(!data.is_artist_blocked("Queen"));
    data.toggle_block_artist("Blur");
    assert!(data.toggle_follow("Blur", None, None));
    assert!(!data.is_artist_blocked("Blur"));
  }

  #[test]
  fn a_blocked_artist_is_not_listed_among_the_followed_ones() {
    let mut data = data();
    data.toggle_follow("Muse", None, None);
    data.toggle_follow("Queen", None, None);
    data.blocked_artists.push("Muse".into());
    let names: Vec<_> = data
      .followed_artists()
      .iter()
      .map(|artist| artist.name.clone())
      .collect();
    assert_eq!(names, ["Queen"]);
  }

  #[test]
  fn pins_float_in_the_display_order() {
    let mut data = data();
    let list = [
      track("a", "A", "A"),
      track("b", "B", "B"),
      track("c", "C", "C"),
    ];
    assert!(data.toggle_pin(FAVORITES_SCOPE, &list[2]));
    assert_eq!(
      data.display_order(&list, SortMode::Manual, FAVORITES_SCOPE),
      [2, 0, 1]
    );
    assert_eq!(
      data.display_order(&list, SortMode::Manual, "pl:x"),
      [0, 1, 2]
    );
    assert!(data.is_pinned(FAVORITES_SCOPE, &list[2]));
    assert!(!data.toggle_pin(FAVORITES_SCOPE, &list[2]));
    assert!(data.pinned_tracks.is_empty());
  }

  #[test]
  fn sidebar_pins_go_first_and_stay_bounded() {
    let mut data = data();
    for index in 0..60 {
      assert!(data.toggle_sidebar_pin(&track(&format!("t{index}"), "A", "T")));
    }
    assert_eq!(data.sidebar_pinned_tracks.len(), 50);
    assert_eq!(data.sidebar_pinned_tracks[0].id.as_deref(), Some("t59"));
    assert!(!data.toggle_sidebar_pin(&track("t59", "A", "T")));
    assert!(!data.is_pinned_to_sidebar(&track("t59", "A", "T")));
  }

  #[test]
  fn a_playlist_needs_a_name_and_gets_dated_tracks() {
    let mut data = data();
    assert_eq!(data.create_playlist("  ", Vec::new(), NOW, 1), None);
    let id = data
      .create_playlist(" Ma liste ", vec![track("a", "A", "A")], NOW, 1)
      .unwrap();
    assert!(id.starts_with("pl_"));
    let list = data.playlist(&id).unwrap();
    assert_eq!(list.name.as_deref(), Some("Ma liste"));
    assert_eq!(list.tracks[0].added_at, Some(NOW));
  }

  #[test]
  fn tracks_are_added_to_and_removed_from_a_playlist() {
    let mut data = data();
    let id = data.create_playlist("P", Vec::new(), NOW, 1).unwrap();
    let song = track("a", "A", "A");
    assert!(data.add_to_playlist(&id, &[song.clone(), track("b", "B", "B")], NOW));
    assert!(!data.add_to_playlist("absente", std::slice::from_ref(&song), NOW));
    assert_eq!(data.playlist(&id).unwrap().tracks.len(), 2);
    data.remove_from_playlist(&id, std::slice::from_ref(&song));
    assert_eq!(
      data.playlist(&id).unwrap().tracks[0].id.as_deref(),
      Some("b")
    );
  }

  #[test]
  fn a_playlist_mixes_youtube_and_soundcloud_tracks_and_keeps_their_platform() {
    let mut data = data();
    let id = data.create_playlist("Mixte", Vec::new(), NOW, 1).unwrap();
    let on = |id: &str, platform: &str, url: &str| Track {
      platform: Some(platform.to_string()),
      url: Some(url.to_string()),
      ..track(id, "A", "T")
    };
    let youtube = on(
      "dQw4w9WgXcQ",
      "youtube",
      "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
    );
    let soundcloud = on("123456789", "soundcloud", "https://soundcloud.com/a/b");
    assert!(data.add_to_playlist(&id, &[youtube.clone(), soundcloud.clone()], NOW));
    let list = data.playlist(&id).unwrap().clone();
    let exported = playlist_export(&list, "2026-11-25T00:00:00Z");
    let raw = serde_json::to_string(&exported).unwrap();
    let back = crate::manage::playlists_from_json(&raw);
    let tracks = &back[0].tracks;
    assert_eq!(tracks[0].platform.as_deref(), Some("youtube"));
    assert_eq!(tracks[0].url, youtube.url);
    assert_eq!(tracks[1].platform.as_deref(), Some("soundcloud"));
    assert_eq!(tracks[1].url, soundcloud.url);
    assert_eq!(tracks[1].id.as_deref(), Some("123456789"));
  }

  #[test]
  fn deleting_a_playlist_removes_its_pins() {
    let mut data = data();
    let id = data.create_playlist("P", Vec::new(), NOW, 1).unwrap();
    data.toggle_pin(&format!("pl:{id}"), &track("a", "A", "A"));
    data.delete_playlist(&id);
    assert!(data.playlists.is_empty());
    assert!(data.pinned_tracks.is_empty());
  }

  #[test]
  fn an_album_is_saved_first_then_removed() {
    let mut data = data();
    let album = SavedAlbum {
      id: Some("x".into()),
      title: Some("T".into()),
      ..SavedAlbum::default()
    };
    assert!(data.toggle_saved_album(&album));
    assert!(data.is_album_saved(&SavedAlbum {
      title: Some("T".into()),
      ..SavedAlbum::default()
    }));
    assert!(!data.toggle_saved_album(&album));
    assert!(data.saved_albums.is_empty());
  }

  #[test]
  fn following_keeps_the_lists_of_riff_in_sync() {
    let mut data = data();
    assert!(data.toggle_follow("Artist", Some("a.png"), Some(3.0)));
    assert!(data.is_followed(" artist "));
    assert_eq!(data.followed_artists()[0].avatar.as_deref(), Some("a.png"));
    assert!(!data.toggle_follow("ARTIST", None, None));
    assert_eq!(data.unfollowed_artists, ["ARTIST"]);
    assert!(data.toggle_follow("artist", None, None));
    assert!(data.unfollowed_artists.is_empty());
  }

  #[test]
  fn unfollowed_and_duplicate_artists_are_not_listed() {
    let mut data = data();
    data.favorite_artists = vec![
      FavoriteArtist {
        name: "A".into(),
        ..FavoriteArtist::default()
      },
      FavoriteArtist {
        name: "a".into(),
        ..FavoriteArtist::default()
      },
      FavoriteArtist {
        name: "B".into(),
        ..FavoriteArtist::default()
      },
    ];
    data.unfollowed_artists = vec!["b".into()];
    let names: Vec<_> = data
      .followed_artists()
      .iter()
      .map(|artist| artist.name.clone())
      .collect();
    assert_eq!(names, ["A"]);
  }

  #[test]
  fn the_search_history_moves_entries_first_and_stays_bounded() {
    let mut data = data();
    for index in 0..30 {
      data.record_search_query(&format!("q{index}"), None, NOW);
    }
    assert_eq!(data.search_history.len(), 25);
    data.record_search_query("Q5", None, NOW);
    assert_eq!(data.search_history.len(), 25);
    data.record_search_query("Q29", None, NOW);
    assert_eq!(data.search_history[0].title.as_deref(), Some("Q29"));
    assert_eq!(
      data
        .search_history
        .iter()
        .filter(|entry| entry.key.as_deref() == Some("q:q29"))
        .count(),
      1
    );
  }

  #[test]
  fn the_search_history_records_tracks_and_artists_and_filters_by_text() {
    let mut data = data();
    data.record_search_track(&track("a", "Daft Punk", "One More Time (feat. X)"), NOW);
    data.record_search_artist("Justice", Some("j.png".into()), true, NOW);
    assert_eq!(
      data.search_history[1].title.as_deref(),
      Some("One More Time")
    );
    assert_eq!(
      data.search_history[0].extra.get("verified"),
      Some(&json!(true))
    );
    assert_eq!(data.search_history_matching("").len(), 2);
    assert_eq!(data.search_history_matching("daft").len(), 1);
    assert!(data.search_history_matching("nothing").is_empty());
  }

  #[test]
  fn a_history_row_takes_its_own_thumb_then_the_one_of_its_track() {
    let mut data = data();
    let mut tagged = track("a", "Daft Punk", "One More Time");
    tagged.thumbnail = Some("t.png".into());
    data.record_search_track(&tagged, NOW);
    data.record_search_query("daft", Some(String::new()), NOW);
    data.record_search_artist("Justice", Some("j.png".into()), true, NOW);
    assert_eq!(data.search_history[0].thumb_url().as_deref(), Some("j.png"));
    assert_eq!(data.search_history[1].thumb_url(), None, "vignette vide");
    assert_eq!(data.search_history[2].thumb_url().as_deref(), Some("t.png"));
    assert!(data.search_history[0].is_verified());
    assert!(!data.search_history[2].is_verified());
    assert!(!data.search_history[2].is_explicit());
  }

  #[test]
  fn local_files_are_merged_without_duplicates_and_leave_the_blacklist() {
    let mut data = data();
    data.removed_local_paths = vec!["D:/a.mp3".into(), "D:/z.mp3".into()];
    let file = |path: &str| Track {
      path: Some(path.into()),
      platform: Some("local".into()),
      ..Track::default()
    };
    assert_eq!(
      data.merge_local_files(vec![file("D:/a.mp3"), file("D:/b.mp3"), file("D:/a.mp3")]),
      (2, false)
    );
    assert_eq!(data.local_files.len(), 2);
    assert_eq!(data.removed_local_paths, ["D:/z.mp3"]);
    assert_eq!(data.merge_local_files(vec![file("D:/b.mp3")]), (0, false));
  }

  #[test]
  fn a_followed_folder_covers_its_subfolders() {
    let at = |path: &str| {
      let root = if cfg!(windows) { "C:" } else { "" };
      std::path::PathBuf::from(format!("{root}{path}"))
    };
    let kept = |data: &UserData| {
      data
        .local_folders
        .iter()
        .map(std::path::PathBuf::from)
        .collect::<Vec<_>>()
    };
    let mut data = data();
    assert_eq!(data.follow_folder(&at("/m/rock")), Followed::Added);
    assert_eq!(data.follow_folder(&at("/m/pop")), Followed::Added);
    assert_eq!(
      data.follow_folder(&at("/m/rock")),
      Followed::Nothing,
      "already followed"
    );
    assert_eq!(
      data.follow_folder(&at("/m/rock/live")),
      Followed::Nothing,
      "a subfolder"
    );
    assert_eq!(
      data.follow_folder(&at("/m/rocks")),
      Followed::Added,
      "not a text prefix"
    );
    assert_eq!(
      data.follow_folder(std::path::Path::new("relative")),
      Followed::Nothing
    );
    assert_eq!(kept(&data), [at("/m/rock"), at("/m/pop"), at("/m/rocks")]);
    assert_eq!(data.follow_folder(&at("/m")), Followed::Added, "a parent");
    assert_eq!(kept(&data), [at("/m")]);
    for other in 1..MAX_LOCAL_FOLDERS {
      assert_eq!(
        data.follow_folder(&at(&format!("/{other}"))),
        Followed::Added
      );
    }
    assert_eq!(data.follow_folder(&at("/one-too-many")), Followed::Full);
    assert_eq!(data.local_folders.len(), MAX_LOCAL_FOLDERS);
  }

  #[test]
  fn local_files_stop_at_the_limit_known_ones_included() {
    let file = |at: usize| Track {
      path: Some(format!("D:/{at}.mp3")),
      ..Track::default()
    };
    let mut data = data();
    data.local_files = (1..MAX_LOCAL_FILES).map(file).collect();
    assert_eq!(data.merge_local_files(vec![file(1), file(0)]), (1, false));
    assert_eq!(
      data.merge_local_files(vec![file(1), file(MAX_LOCAL_FILES)]),
      (0, true)
    );
    assert_eq!(data.local_files.len(), MAX_LOCAL_FILES);
  }

  #[test]
  fn removing_a_local_file_blacklists_it_so_it_does_not_come_back() {
    let mut data = data();
    let file = Track {
      id: Some("l1".into()),
      path: Some("D:/a.mp3".into()),
      ..Track::default()
    };
    data.local_files = vec![
      file.clone(),
      Track {
        path: Some("D:/b.mp3".into()),
        ..Track::default()
      },
    ];
    assert_eq!(
      data.remove_local_files(std::slice::from_ref(&file)).ids,
      ["l1"]
    );
    assert_eq!(data.local_files.len(), 1);
    assert!(data.removed_local_paths.contains(&"D:/a.mp3".to_string()));
    data.local_files.push(file);
    data.drop_removed_local_files();
    assert_eq!(data.local_files.len(), 1);
  }

  #[test]
  fn files_without_metadata_are_rescanned_and_updated() {
    let mut data = data();
    let mut known = Track {
      path: Some("a".into()),
      thumbnail: Some("t".into()),
      artist: Some("X".into()),
      ..Track::default()
    };
    known.added_at = Some(5);
    data.local_files = vec![
      Track {
        path: Some("b".into()),
        thumbnail: None,
        added_at: Some(9),
        ..Track::default()
      },
      known,
      Track {
        path: Some("c".into()),
        thumbnail: Some("t".into()),
        artist: Some("Unknown Artist".into()),
        ..Track::default()
      },
    ];
    assert_eq!(data.local_files_to_rescan(), ["b", "c"]);
    data.apply_rescan(vec![Track {
      path: Some("b".into()),
      title: Some("Lu".into()),
      thumbnail: Some("n".into()),
      ..Track::default()
    }]);
    assert_eq!(data.local_files[0].title.as_deref(), Some("Lu"));
    assert_eq!(data.local_files[0].added_at, Some(9));
  }

  #[test]
  fn searching_ranks_exact_matches_first() {
    let list = vec![
      track("a", "X", "Something else"),
      track("b", "Daft Punk", "One More Time (feat. Y)"),
      track("c", "Z", "daft punk one more time"),
    ];
    let ids: Vec<_> = rank_search_tracks("Daft Punk One More Time", list)
      .into_iter()
      .map(|t| t.id.unwrap())
      .collect();
    assert_eq!(ids, ["b", "c", "a"]);
  }

  #[test]
  fn artists_are_split_like_riff() {
    assert_eq!(split_artists("A, B & C"), ["A", "B", "C"]);
    assert_eq!(split_artists("A feat. B"), ["A", "B"]);
    assert_eq!(split_artists("A (feat. B)"), ["A", "B"]);
    assert_eq!(split_artists("Simon & Garfunkel"), ["Simon & Garfunkel"]);
    assert_eq!(split_artists("Name - Topic"), ["Name"]);
    assert_eq!(split_artists(""), ["Unknown artist"]);
    assert_eq!(autoplay_artists("A, B feat. C"), ["A", "B", "C"]);
  }

  #[test]
  fn the_artist_page_name_is_cleaned() {
    assert_eq!(clean_artist_name("Muse - Topic"), "Muse");
    assert_eq!(clean_artist_name("MuseVEVO"), "Muse");
  }

  #[test]
  fn durations_are_formatted_like_riff() {
    assert_eq!(format_duration(0.0), "0:00");
    assert_eq!(format_duration(f64::NAN), "0:00");
    assert_eq!(format_duration(65.9), "1:05");
    assert_eq!(format_duration(3700.0), "61:40");
  }

  #[test]
  fn total_durations_are_readable() {
    for (seconds, expected) in [
      (101_228.0, "28 hr 7 min"),
      (100_994.0, "28 hr 3 min"),
      (3600.0, "1 hr"),
      (3661.0, "1 hr 1 min"),
      (60.0, "1 min"),
      (59.0, "59 sec"),
      (245.0, "4 min 5 sec"),
      (0.0, ""),
      (f64::NAN, ""),
    ] {
      let english = I18n::load("en", std::path::Path::new(""));
      assert_eq!(
        format_total_duration(&english, seconds),
        expected,
        "{seconds}"
      );
    }
  }

  #[test]
  fn the_share_url_is_the_direct_address_of_the_track() {
    let mut song = track("dQw4w9WgXcQ", "A B", "T");
    assert_eq!(
      share_url(&song).as_deref(),
      Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ")
    );
    song.url = Some("https://soundcloud.com/a/b".into());
    assert_eq!(
      share_url(&song).as_deref(),
      Some("https://soundcloud.com/a/b")
    );
    let stream = Track {
      url: Some("http://127.0.0.1:1/x".into()),
      ..track("dQw4w9WgXcQ", "A", "T")
    };
    assert_eq!(
      share_url(&stream).as_deref(),
      Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ")
    );
  }

  #[test]
  fn the_chosen_version_is_the_one_shared() {
    let mut song = track("dQw4w9WgXcQ", "Title", "Artist");
    song.set_chosen_video(Some("ccccccccccc"));
    assert_eq!(
      share_url(&song).as_deref(),
      Some("https://www.youtube.com/watch?v=ccccccccccc")
    );
  }

  #[test]
  fn a_chosen_version_outlives_the_copies_that_held_it() {
    let mut data = data();
    let song = track("dQw4w9WgXcQ", "Title", "Artist");
    data.history = vec![song.clone()];
    data.set_chosen_video(&song, Some("ccccccccccc"));
    assert_eq!(data.history[0].chosen_video(), Some("ccccccccccc"));
    data.history.clear();
    let mut found = song.clone();
    data.adopt_chosen_video(&mut found);
    assert_eq!(found.chosen_video(), Some("ccccccccccc"));
    data.set_chosen_video(&song, None);
    let mut found = song;
    data.adopt_chosen_video(&mut found);
    assert_eq!(found.chosen_video(), None);
  }

  #[test]
  fn chosen_versions_are_bounded_and_read_without_trust() {
    let mut data = data();
    for at in 0..=MAX_CHOSEN_VIDEOS {
      data.set_chosen_video(&track(&format!("t{at}"), "A", "T"), Some("ccccccccccc"));
    }
    assert_eq!(data.chosen_videos.len(), MAX_CHOSEN_VIDEOS);
    assert_eq!(
      data.chosen_in_table(&track("t0", "A", "T")),
      None,
      "the oldest left"
    );
    assert!(data.chosen_in_table(&track("t1", "A", "T")).is_some());

    let file = serde_json::json!({ "chosenVideos": [
      { "id": "ytmusic:a", "video": "ccccccccccc" },
      { "id": "ytmusic:b", "video": "../../etc/x" },
      { "id": "", "video": "ccccccccccc" },
      { "id": "ytmusic:c" },
      5
    ] });
    let read: UserData = serde_json::from_value(file).expect("read");
    let kept: Vec<&str> = read.chosen_videos.iter().map(|entry| &*entry.id).collect();
    assert_eq!(kept, ["ytmusic:a"]);
  }

  #[test]
  fn the_share_url_is_absent_without_a_public_address() {
    let local = Track {
      platform: Some("local".into()),
      url: Some("http://127.0.0.1:1/x".into()),
      ..track("abc", "A", "T")
    };
    assert_eq!(share_url(&local), None);
    let soundcloud = Track {
      platform: Some("soundcloud".into()),
      ..track("123", "A", "T")
    };
    assert_eq!(share_url(&soundcloud), None);
  }

  #[test]
  fn the_export_hides_local_paths() {
    let playlist = Playlist {
      name: Some("P".into()),
      tracks: vec![Track {
        id: Some("D:\\m\\a.mp3".into()),
        url: Some("file:///D:/m/a.mp3".into()),
        platform: Some("local".into()),
        cover: Some("D:\\m\\c.png".into()),
        ..Track::default()
      }],
      ..Playlist::default()
    };
    let export = playlist_export(&playlist, "2026-11-03T00:00:00Z");
    assert_eq!(export["app"], "Riff");
    let first = &export["playlists"][0]["tracks"][0];
    assert_eq!(first["id"], "a.mp3");
    assert_eq!(first["url"], "a.mp3");
    assert_eq!(first["cover"], "c.png");
    assert_eq!(safe_file_name("a/b:c"), "a_b_c");
  }

  #[test]
  fn a_track_list_exports_like_a_playlist() {
    let tracks = [track("1", "A", "T")];
    let export = tracks_export("Liked Songs", "", &tracks, "2026-11-03T00:00:00Z");
    let list = &export["playlists"][0];
    assert_eq!(list["name"], "Liked Songs");
    assert_eq!(list["tracks"][0]["title"], "T");
  }

  #[test]
  fn local_days_follow_the_calendar() {
    assert_eq!(local_day(0, 0), "1970-01-01");
    assert_eq!(local_day(1_793_664_000_000, 0), "2026-11-03");
    assert_eq!(local_day(1_793_664_000_000, -60), "2026-11-02");
    assert_eq!(local_day(951_782_400_000, 0), "2000-02-29");
  }

  #[test]
  fn avoided_tracks_gather_skips_dislikes_and_blocks() {
    let mut data = data();
    for _ in 0..3 {
      data.record_wave_skip(&track("a", "Skipped", "Song"), NOW);
    }
    data.record_wave_skip(&track("b", "Once", "Other"), NOW);
    data.toggle_block_artist("Blocked");
    data.toggle_block_track(&track("bt", "Who", "What"));
    let avoid = data.wave_avoid(NOW);
    let artists = avoid["artists"].as_array().unwrap();
    assert!(artists.contains(&json!("Skipped")));
    assert!(artists.contains(&json!("Blocked")));
    assert!(!artists.contains(&json!("Once")));
    let keys = avoid["keys"].as_array().unwrap();
    assert!(keys.contains(&json!("bt")));
    assert_eq!(
      keys
        .iter()
        .filter(|key| **key == json!(get_track_normalized_key("Skipped", "Song")))
        .count(),
      1
    );
  }

  #[test]
  fn skips_and_mix_dislikes_expire_but_blocks_stay() {
    let mut data = data();
    for _ in 0..3 {
      data.record_wave_skip(&track("a", "Skipped", "Song"), NOW);
    }
    data.rate_mix(
      "daily-mix-1",
      None,
      &[track("d", "Disliked", "Mix")],
      false,
      NOW,
    );
    data.toggle_block_artist("Blocked");
    data.toggle_block_track(&track("bt", "Who", "What"));
    let later = NOW + PENALTY_MS - 1;
    let avoid = data.wave_avoid(later);
    assert_eq!(avoid["artists"], json!(["Skipped", "Blocked"]));
    assert!(avoid["keys"].as_array().unwrap().contains(&json!("d")));
    let expired = data.wave_avoid(NOW + PENALTY_MS);
    assert_eq!(expired["artists"], json!(["Blocked"]));
    let keys = expired["keys"].as_array().unwrap();
    assert!(keys.contains(&json!("bt")));
    assert!(!keys.contains(&json!("d")));
    assert!(!keys.contains(&json!(get_track_normalized_key("Skipped", "Song"))));
    let undated = json!({ "dislikedTracks": [ "raw", { "id": "old", "key": "old" } ] });
    data.mix_feedback = undated.as_object().unwrap().clone().into_iter().collect();
    assert!(
      !data.wave_avoid(NOW)["keys"]
        .as_array()
        .unwrap()
        .contains(&json!("old"))
    );
  }

  #[test]
  fn the_taste_profile_weighs_favorites_and_recent_plays() {
    let mut data = data();
    data.favorites.push(track("fav", "Fav", "Song"));
    data.history.push(Track {
      played_at: Some(NOW),
      ..track("h1", "Heard", "Hit")
    });
    data.history.push(Track {
      played_at: Some(NOW - 21 * 86_400_000),
      ..track("h2", "Old", "Tune")
    });
    let profile = data.taste_profile(8, NOW);
    let seeds = profile["seeds"].as_array().unwrap();
    assert_eq!(seeds[0]["artist"], "Fav");
    assert_eq!(seeds[0]["weight"], 3.0);
    assert_eq!(seeds[1]["weight"], 1.0);
    assert_eq!(seeds[2]["weight"], 0.5);
    assert_eq!(profile["trackCount"], 3);
    assert_eq!(profile["topArtists"][0], "Fav");
    assert_eq!(profile["dominantScript"], "Latin");
  }

  #[test]
  fn the_taste_profile_skips_avoided_artists_and_counts_repeats() {
    let mut data = data();
    data.toggle_block_artist("Blocked");
    data.history.push(track("b", "Blocked", "No"));
    data.history.push(Track {
      played_at: Some(NOW),
      ..track("r", "Rep", "Eat")
    });
    data.history.push(Track {
      played_at: Some(NOW),
      ..track("r", "Rep", "Eat")
    });
    let profile = data.taste_profile(8, NOW);
    let seeds = profile["seeds"].as_array().unwrap();
    assert_eq!(seeds.len(), 1);
    assert_eq!(seeds[0]["weight"], 1.5);
  }

  #[test]
  fn the_vibe_payload_has_the_shape_of_riff() {
    let mut data = data();
    data.favorites.push(track("fav", "Fav", "Song"));
    let payload = data.vibe_payload(10, true, NOW);
    assert_eq!(payload["limit"], 10);
    assert_eq!(payload["platform"], "youtube");
    assert_eq!(payload["refresh"], true);
    assert_eq!(payload["seeds"][0]["artist"], "Fav");
    assert_eq!(payload["favorites"][0]["id"], "fav");
    assert!(payload["avoid"]["keys"].is_array());
    assert!(data.vibe_payload(10, false, NOW).get("refresh").is_none());
  }

  #[test]
  fn rating_a_mix_records_its_tracks_and_artists() {
    let mut data = data();
    let tracks = [track("a", "Art", "T")];
    data.rate_mix("daily-mix-1", Some("X, Y"), &tracks, true, NOW);
    assert_eq!(data.mix_rating("daily-mix-1"), Some("like"));
    assert_eq!(data.mix_feedback["likedArtists"], json!(["X", "Y", "Art"]));
    assert_eq!(data.mix_feedback["likedTracks"][0]["id"], "a");
    data.rate_mix("daily-mix-1", Some("X, Y"), &tracks, false, NOW);
    assert_eq!(data.mix_rating("daily-mix-1"), Some("dislike"));
    assert!(!data.mix_feedback.contains_key("dislikedArtists"));
    assert_eq!(data.mix_feedback["dislikedTracks"][0]["id"], "a");
    assert_eq!(data.mix_feedback["dislikedTracks"][0]["t"], NOW);
    // A second dislike refreshes the date, and drops the entries already expired.
    data.mix_feedback["dislikedTracks"]
      .as_array_mut()
      .unwrap()
      .push(json!({ "id": "gone", "key": "gone", "t": NOW - PENALTY_MS }));
    data.rate_mix("daily-mix-1", Some("X"), &tracks, false, NOW + 5);
    assert_eq!(
      data.mix_feedback["dislikedTracks"],
      json!([ { "id": "a", "title": "T", "artist": "Art", "key": get_track_normalized_key("Art", "T"), "t": NOW + 5 } ])
    );
  }

  mod releases {
    use crate::library::{NEW_RELEASES_MAX, SEEN_RELEASES_MAX};
    use crate::user_data::{FavoriteArtist, MbidState, UserData};
    use serde_json::{Value, json};

    const NOW: i64 = 1_800_000_000_000;
    const HOUR: i64 = 3_600_000;
    const MBID_A: &str = "056e4f3e-d505-4dad-8ec1-d04f521cbb56";
    const MBID_B: &str = "f4abc0b5-3f7a-4eff-8f78-ac078dbce533";

    fn data_with(names: &[&str]) -> UserData {
      let mut data = UserData::default();
      for name in names {
        data.toggle_follow(name, None, None);
      }
      data
    }

    fn release(artist_mbid: &str, rgid: &str) -> Value {
      json!({ "artistMbid": artist_mbid, "rgid": rgid, "title": format!("T {rgid}"), "primaryType": "Album", "date": "2026-11-30" })
    }

    fn response(resolved: &[Value], releases: &[Value]) -> Value {
      json!({ "success": true, "resolved": resolved, "releases": releases, "checked": [MBID_A, MBID_B], "reached": true, "throttled": false, "complete": true })
    }

    fn resolution(name: &str, mbid: &str) -> Value {
      json!({ "name": name, "mbid": mbid, "state": "resolved" })
    }

    /// An artist already resolved and past its first check.
    fn established(name: &str, mbid: &str) -> FavoriteArtist {
      FavoriteArtist {
        name: name.to_string(),
        mbid: Some(mbid.to_string()),
        mbid_state: MbidState::Resolved,
        releases_baseline_ms: Some(NOW - 1),
        ..FavoriteArtist::default()
      }
    }

    #[test]
    fn the_check_is_due_every_six_hours_and_when_the_clock_went_back() {
      let mut data = UserData::default();
      assert!(data.release_check_due(NOW), "never checked");
      data.last_release_check_ms = NOW - 6 * HOUR + 1;
      data.last_release_attempt_ms = data.last_release_check_ms;
      assert!(!data.release_check_due(NOW));
      data.last_release_check_ms = NOW - 6 * HOUR;
      data.last_release_attempt_ms = data.last_release_check_ms;
      assert!(data.release_check_due(NOW));
      data.last_release_check_ms = NOW + 1;
      assert!(data.release_check_due(NOW), "clock set back");
    }

    #[test]
    fn a_failed_attempt_waits_one_hour() {
      let mut data = UserData {
        last_release_check_ms: NOW - 10 * HOUR,
        ..UserData::default()
      };
      data.release_check_failed(NOW - HOUR + 1);
      assert!(!data.release_check_due(NOW));
      data.release_check_failed(NOW - HOUR);
      assert!(data.release_check_due(NOW));
      data.release_check_failed(NOW + 5);
      assert!(data.release_check_due(NOW), "attempt dated in the future");
    }

    #[test]
    fn the_request_lists_unresolved_and_resolved_artists_but_not_ambiguous_ones() {
      let mut data = data_with(&["New", "Known", "Twin"]);
      data.favorite_artists[1].mbid = Some(MBID_A.to_string());
      data.favorite_artists[1].mbid_state = MbidState::Resolved;
      data.favorite_artists[2].mbid_state = MbidState::Ambiguous;
      let request = data.release_request(NOW).unwrap();
      assert_eq!(
        request["artists"],
        json!([{ "name": "New" }, { "name": "Known", "mbid": MBID_A }])
      );
      assert_eq!(request["resolveMax"], 10);
      assert_eq!(request["today"], crate::library::local_day(NOW, 0));
      assert_eq!(
        request["since"],
        crate::library::local_day(NOW - 60 * 86_400_000, 0),
        "60 days back on the first check"
      );
      data.last_release_check_ms = NOW - 2 * HOUR;
      assert_eq!(
        data.release_request(NOW).unwrap()["since"],
        crate::library::local_day(NOW - 2 * HOUR - 7 * 86_400_000, 0)
      );
      assert!(UserData::default().release_request(NOW).is_none());
    }

    #[test]
    fn the_first_check_of_an_artist_notifies_nothing() {
      let mut data = data_with(&["A"]);
      let reply = response(&[resolution("A", MBID_A)], &[release(MBID_A, "rg-1")]);
      assert_eq!(data.apply_releases(&reply, NOW), 0);
      assert!(data.new_releases.is_empty());
      assert_eq!(data.seen_release_groups, ["rg-1"]);
      assert_eq!(data.favorite_artists[0].releases_baseline_ms, Some(NOW));
      assert_eq!(data.favorite_artists[0].mbid_state, MbidState::Resolved);
      assert_eq!(
        (data.last_release_check_ms, data.last_release_attempt_ms),
        (NOW, NOW)
      );
    }

    #[test]
    fn an_artist_without_releases_gets_a_baseline_and_a_later_release_is_notified_once() {
      let mut data = data_with(&["A"]);
      let first = response(&[resolution("A", MBID_A)], &[]);
      assert_eq!(data.apply_releases(&first, NOW), 0);
      assert_eq!(data.favorite_artists[0].releases_baseline_ms, Some(NOW));
      let reply = response(&[], &[release(MBID_A, "rg-2")]);
      assert_eq!(data.apply_releases(&reply, NOW + HOUR), 1);
      assert_eq!(data.new_releases.len(), 1);
      assert_eq!(data.new_releases[0].artist, "A");
      assert_eq!(data.new_releases[0].title, "T rg-2");
      assert_eq!(
        data.apply_releases(&reply, NOW + 2 * HOUR),
        0,
        "already seen"
      );
      assert_eq!(data.new_releases.len(), 1);
    }

    #[test]
    fn a_changed_mbid_resets_the_baseline() {
      let mut data = data_with(&[]);
      data.favorite_artists.push(established("A", MBID_A));
      let reply = response(&[resolution("A", MBID_B)], &[release(MBID_B, "rg-3")]);
      assert_eq!(data.apply_releases(&reply, NOW), 0);
      assert_eq!(data.favorite_artists[0].mbid.as_deref(), Some(MBID_B));
      assert_eq!(data.favorite_artists[0].releases_baseline_ms, Some(NOW));
      assert!(data.seen_release_groups.contains(&"rg-3".to_string()));
    }

    #[test]
    fn an_ambiguous_artist_is_marked_and_never_sent_again() {
      let mut data = data_with(&["Twin"]);
      let reply = response(&[json!({ "name": "twin", "state": "ambiguous" })], &[]);
      data.apply_releases(&reply, NOW);
      assert_eq!(data.favorite_artists[0].mbid_state, MbidState::Ambiguous);
      assert!(data.release_request(NOW).is_none());
    }

    #[test]
    fn unfollowing_purges_the_releases_and_following_again_starts_a_new_baseline() {
      let mut data = data_with(&[]);
      data.favorite_artists.push(established("A", MBID_A));
      data.favorite_artists.push(established("B", MBID_B));
      let reply = response(&[], &[release(MBID_A, "rg-a"), release(MBID_B, "rg-b")]);
      data.apply_releases(&reply, NOW);
      assert_eq!(data.new_releases.len(), 2);
      assert!(!data.toggle_follow("a", None, None));
      assert_eq!(data.new_releases.len(), 1);
      assert_eq!(data.new_releases[0].artist, "B");
      assert!(data.toggle_follow("A", None, None));
      let again = data.favorite_artists.last().unwrap();
      assert_eq!(again.releases_baseline_ms, None);
      assert_eq!(again.mbid, None);
    }

    #[test]
    fn the_lists_are_capped_oldest_first() {
      let mut data = data_with(&[]);
      data.favorite_artists.push(established("A", MBID_A));
      let releases: Vec<Value> = (0..SEEN_RELEASES_MAX + 20)
        .map(|n| release(MBID_A, &format!("rg-{n}")))
        .collect();
      let notified = data.apply_releases(&response(&[], &releases), NOW);
      assert_eq!(notified, SEEN_RELEASES_MAX + 20);
      assert_eq!(data.seen_release_groups.len(), SEEN_RELEASES_MAX);
      assert_eq!(data.seen_release_groups[0], "rg-20");
      assert_eq!(data.new_releases.len(), NEW_RELEASES_MAX);
      assert_eq!(
        data.new_releases.last().unwrap().rgid,
        format!("rg-{}", SEEN_RELEASES_MAX + 19)
      );
    }

    #[test]
    fn a_release_of_an_artist_not_followed_is_ignored() {
      let mut data = data_with(&[]);
      data.favorite_artists.push(established("A", MBID_A));
      let reply = response(
        &[],
        &[
          release(MBID_B, "rg-x"),
          release(MBID_A, "rg-1"),
          release(MBID_A, "rg-1"),
        ],
      );
      assert_eq!(data.apply_releases(&reply, NOW), 1);
      assert_eq!(data.seen_release_groups, ["rg-1"]);
    }

    #[test]
    fn throttling_keeps_what_was_resolved_but_sets_no_baseline() {
      let mut data = data_with(&["A"]);
      let mut reply = response(&[resolution("A", MBID_A)], &[]);
      reply["throttled"] = json!(true);
      reply["complete"] = json!(false);
      reply["checked"] = json!([]);
      data.apply_releases(&reply, NOW);
      assert_eq!(data.favorite_artists[0].mbid.as_deref(), Some(MBID_A));
      assert_eq!(data.favorite_artists[0].releases_baseline_ms, None);
      assert_eq!(data.last_release_attempt_ms, NOW);
      assert_eq!(data.last_release_check_ms, 0, "the window is kept");
    }

    #[test]
    fn a_partial_check_baselines_only_the_checked_artists_and_keeps_the_window() {
      let mut data = data_with(&["A", "B"]);
      let mut reply = response(
        &[resolution("A", MBID_A), resolution("B", MBID_B)],
        &[release(MBID_A, "rg-1")],
      );
      reply["checked"] = json!([MBID_A]);
      reply["complete"] = json!(false);
      assert_eq!(data.apply_releases(&reply, NOW), 0);
      assert_eq!(data.favorite_artists[0].releases_baseline_ms, Some(NOW));
      assert_eq!(data.favorite_artists[1].releases_baseline_ms, None);
      assert_eq!(data.last_release_check_ms, 0);
      assert_eq!(data.last_release_attempt_ms, NOW);
    }

    #[test]
    fn a_collaboration_is_announced_once_even_if_an_unbaselined_artist_comes_first() {
      let mut data = data_with(&["B"]);
      data.favorite_artists[0].mbid = Some(MBID_B.to_string());
      data.favorite_artists[0].mbid_state = MbidState::Resolved;
      data.favorite_artists.push(established("A", MBID_A));
      let reply = response(&[], &[release(MBID_B, "rg-1"), release(MBID_A, "rg-1")]);
      assert_eq!(data.apply_releases(&reply, NOW), 1);
      assert_eq!(data.new_releases.len(), 1);
      assert_eq!(data.new_releases[0].artist, "A");
      assert_eq!(data.seen_release_groups, ["rg-1"]);
    }

    #[test]
    fn nothing_reached_moves_only_the_attempt() {
      let mut data = data_with(&["A"]);
      let mut reply = response(&[], &[]);
      reply["complete"] = json!(false);
      data.apply_releases(&reply, NOW);
      assert_eq!(
        (data.last_release_check_ms, data.last_release_attempt_ms),
        (0, NOW)
      );
      assert_eq!(data.favorite_artists[0].releases_baseline_ms, None);
      data.apply_releases(&json!({ "success": false }), NOW + 1);
      assert_eq!(
        (data.last_release_check_ms, data.last_release_attempt_ms),
        (0, NOW + 1)
      );
    }

    #[test]
    fn a_hostile_response_changes_nothing() {
      let mut data = data_with(&["A"]);
      let before = data.favorite_artists.clone();
      for reply in [
        json!(null),
        json!("x"),
        json!([1]),
        json!({ "success": true, "resolved": "x", "releases": 3, "reached": "yes" }),
        json!({
          "success": true,
          "resolved": [1, null, { "name": 5 }, { "name": "A", "state": "resolved", "mbid": "short" }],
          "releases": [null, 7, { "rgid": 1 }, { "rgid": "r" }]
        }),
      ] {
        data.apply_releases(&reply, NOW);
        assert_eq!(data.favorite_artists, before);
        assert!(data.new_releases.is_empty() && data.seen_release_groups.is_empty());
        assert_eq!(data.last_release_check_ms, 0);
      }
    }

    #[test]
    fn a_dismissed_release_leaves_the_list() {
      let mut data = data_with(&[]);
      data.favorite_artists.push(established("A", MBID_A));
      data.apply_releases(&response(&[], &[release(MBID_A, "rg-1")]), NOW);
      assert!(!data.dismiss_release("other"));
      assert!(data.dismiss_release("rg-1"));
      assert!(data.new_releases.is_empty());
    }
  }

  mod ytm {
    use crate::library::{YTM_LIKE_SOURCE, YTM_RECENT_MS, YtmSnapshot};
    use crate::user_data::{Track, UserData, YTM_RECENT_MAX, YTM_SUPPRESSED_MAX, YtmSyncState};

    const NOW: i64 = 1_800_000_000_000;

    fn song(id: &str) -> Track {
      Track {
        id: Some(id.into()),
        artist: Some(format!("Artist {id}")),
        title: Some(format!("Title {id}")),
        ..Track::default()
      }
    }

    fn imported(id: &str) -> Track {
      Track {
        platform: Some("ytmusic".into()),
        like_source: Some(YTM_LIKE_SOURCE.into()),
        ..song(id)
      }
    }

    /// Data already read from the account of [`list`].
    fn of_the_same_account() -> UserData {
      let mut data = UserData::default();
      data.ytm_sync.account = "acct-a".into();
      data
    }

    fn list(ids: &[&str], complete: bool) -> YtmSnapshot {
      YtmSnapshot {
        items: ids.iter().map(|id| song(id)).collect(),
        complete,
        account: "acct-a".into(),
      }
    }

    fn ids(data: &UserData) -> Vec<&str> {
      data
        .favorites
        .iter()
        .filter_map(|track| track.id.as_deref())
        .collect()
    }

    #[test]
    fn new_likes_join_first_in_youtube_order_as_imported() {
      let mut data = UserData::default();
      data.favorites.push(song("old"));
      let applied = data.apply_ytm_likes(&list(&["a", "b", "c"], true), NOW);
      assert_eq!(ids(&data), ["a", "b", "c", "old"]);
      assert_eq!(applied.added, 3);
      let first = &data.favorites[0];
      assert_eq!(first.platform.as_deref(), Some("ytmusic"));
      assert_eq!(first.like_source.as_deref(), Some("youtube"));
      assert_eq!(first.added_at, Some(NOW));
      assert_eq!(data.favorites[3].like_source, None);
      assert_eq!(data.ytm_sync.last_ok_ms, NOW);
      assert_eq!(data.ytm_sync.account, "acct-a");
    }

    #[test]
    fn a_manual_like_is_never_touched_or_removed() {
      let mut data = UserData::default();
      data.favorites.push(song("m"));
      data.apply_ytm_likes(&list(&["m"], true), NOW);
      assert_eq!(data.favorites.len(), 1);
      assert_eq!(data.favorites[0].like_source, None);
      let applied = data.apply_ytm_likes(&list(&[], true), NOW);
      assert_eq!(applied.removed, 0);
      assert_eq!(ids(&data), ["m"]);
    }

    #[test]
    fn only_imported_likes_missing_from_a_complete_list_are_removed() {
      let mut data = UserData {
        favorites: vec![imported("gone"), imported("kept"), song("manual")],
        ..of_the_same_account()
      };
      let incomplete = data.apply_ytm_likes(&list(&["kept"], false), NOW);
      assert_eq!(incomplete.removed, 0);
      assert_eq!(ids(&data), ["gone", "kept", "manual"]);
      let complete = data.apply_ytm_likes(&list(&["kept"], true), NOW);
      assert_eq!(complete.removed, 1);
      assert_eq!(ids(&data), ["kept", "manual"]);
    }

    #[test]
    fn above_the_threshold_nothing_is_removed_and_the_ids_wait() {
      let mut data = of_the_same_account();
      let all: Vec<String> = (0..100).map(|i| format!("id{i:03}")).collect();
      data.favorites = all.iter().map(|id| imported(id)).collect();
      // 100 imported likes: the limit is max(20, 10) = 20.
      let keep: Vec<&str> = all.iter().skip(21).map(String::as_str).collect();
      let applied = data.apply_ytm_likes(&list(&keep, true), NOW);
      assert_eq!(applied.removed, 0);
      assert_eq!(applied.pending, 21);
      assert_eq!(data.favorites.len(), 100);
      assert_eq!(data.ytm_sync.pending_removal.len(), 21);
      let keep: Vec<&str> = all.iter().skip(20).map(String::as_str).collect();
      let applied = data.apply_ytm_likes(&list(&keep, true), NOW);
      assert_eq!(applied.removed, 20, "at the limit the removal goes through");
      assert!(data.ytm_sync.pending_removal.is_empty());
    }

    #[test]
    fn an_incomplete_read_empties_the_waiting_removals() {
      let mut data = UserData {
        favorites: vec![imported("w1"), imported("w2")],
        ..UserData::default()
      };
      data.ytm_sync.pending_removal = vec!["w1".into(), "w2".into()];
      data.apply_ytm_likes(&list(&["w1"], false), NOW);
      assert!(data.ytm_sync.pending_removal.is_empty());
      assert_eq!(ids(&data), ["w1", "w2"]);
    }

    #[test]
    fn the_threshold_is_ten_percent_of_a_large_library() {
      let mut data = of_the_same_account();
      let all: Vec<String> = (0..1000).map(|i| format!("id{i:04}")).collect();
      data.favorites = all.iter().map(|id| imported(id)).collect();
      let keep: Vec<&str> = all.iter().skip(100).map(String::as_str).collect();
      assert_eq!(data.apply_ytm_likes(&list(&keep, true), NOW).removed, 100);
    }

    #[test]
    fn the_removal_click_drops_only_the_waiting_imported_likes() {
      let mut data = UserData {
        favorites: vec![imported("w1"), imported("w2"), song("w3"), imported("ok")],
        ..UserData::default()
      };
      data.ytm_sync.pending_removal = vec!["w1".into(), "w2".into(), "w3".into()];
      assert_eq!(data.remove_pending_ytm_likes(), 2);
      assert_eq!(ids(&data), ["w3", "ok"]);
      assert!(data.ytm_sync.pending_removal.is_empty());
    }

    #[test]
    fn another_account_turns_markers_into_manual_likes_without_removal() {
      let mut data = UserData {
        favorites: vec![imported("x")],
        ..UserData::default()
      };
      data.ytm_sync.account = "acct-old".into();
      data.ytm_sync.suppressed = vec!["s".into()];
      data.ytm_sync.pending_removal = vec!["x".into()];
      let applied = data.apply_ytm_likes(&list(&["n"], true), NOW);
      assert!(applied.account_changed);
      assert_eq!(applied.removed, 0);
      assert_eq!(ids(&data), ["n", "x"]);
      assert_eq!(data.favorites[1].like_source, None);
      assert!(data.ytm_sync.suppressed.is_empty());
      assert!(data.ytm_sync.pending_removal.is_empty());
      assert_eq!(data.ytm_sync.account, "acct-a");
      // Next time the markers belong to the new account again, and removals work.
      let again = data.apply_ytm_likes(&list(&[], true), NOW);
      assert_eq!(again.removed, 1);
      assert_eq!(ids(&data), ["x"]);
    }

    #[test]
    fn an_unknown_fingerprint_is_neither_another_account_nor_the_same() {
      let mut data = UserData {
        favorites: vec![imported("x")],
        ..UserData::default()
      };
      data.ytm_sync.account = "acct-old".into();
      let mut snapshot = list(&[], true);
      snapshot.account.clear();
      let applied = data.apply_ytm_likes(&snapshot, NOW);
      assert!(!applied.account_changed);
      assert_eq!(data.ytm_sync.account, "acct-old");
      assert_eq!(applied.removed, 0);
      assert_eq!(
        data.favorites[0].like_source.as_deref(),
        Some(YTM_LIKE_SOURCE)
      );
    }

    #[test]
    fn blocked_songs_and_artists_are_not_imported() {
      let mut data = UserData::default();
      data.toggle_block_track(&song("b1"));
      data.toggle_block_artist("Artist b2");
      let applied = data.apply_ytm_likes(&list(&["b1", "b2", "ok"], true), NOW);
      assert_eq!(applied.added, 1);
      assert_eq!(ids(&data), ["ok"]);
      assert!(data.is_track_blocked(&song("b1")), "the block stays");
    }

    #[test]
    fn a_like_removed_in_riff_is_not_imported_again_until_youtube_drops_it() {
      let mut data = UserData::default();
      data.apply_ytm_likes(&list(&["a", "b"], true), NOW);
      assert!(!data.toggle_favorite(&song("a"), NOW));
      assert_eq!(data.ytm_sync.suppressed, ["a"]);
      data.apply_ytm_likes(&list(&["a", "b"], true), NOW);
      assert_eq!(ids(&data), ["b"]);
      data.apply_ytm_likes(&list(&["a", "b"], false), NOW);
      assert_eq!(data.ytm_sync.suppressed, ["a"]);
      data.apply_ytm_likes(&list(&["b"], false), NOW);
      assert_eq!(
        data.ytm_sync.suppressed,
        ["a"],
        "no purge on an incomplete read"
      );
      data.apply_ytm_likes(&list(&["b"], true), NOW);
      assert!(data.ytm_sync.suppressed.is_empty());
      data.apply_ytm_likes(&list(&["a", "b"], true), NOW);
      assert_eq!(ids(&data), ["a", "b"], "liked again on YouTube later");
    }

    #[test]
    fn a_click_wins_over_a_late_answer_of_youtube_for_ten_minutes() {
      let mut data = UserData::default();
      data.apply_ytm_likes(&list(&["gone", "kept"], true), NOW);
      data.toggle_favorite(&song("gone"), NOW);
      data.ytm_rating_sent("gone", false, NOW);
      data.toggle_favorite(&song("new"), NOW);
      data.ytm_rating_sent("new", true, NOW);
      data.ytm_rating_confirmed("gone", false);
      data.ytm_rating_confirmed("new", true);

      let late = list(&["gone", "kept"], true);
      let applied = data.apply_ytm_likes(&late, NOW + 60_000);
      assert_eq!((applied.added, applied.removed), (0, 0));
      assert_eq!(ids(&data), ["new", "kept"]);

      // Ten minutes later YouTube is right. The sent like was never in its list: it stays.
      let applied = data.apply_ytm_likes(&late, NOW + YTM_RECENT_MS);
      assert_eq!((applied.added, applied.removed), (1, 0));
      assert_eq!(ids(&data), ["gone", "new", "kept"]);
      assert!(data.ytm_sync.recent.is_empty());

      // Seen in the list, then gone from it: unliked over there.
      data.apply_ytm_likes(&list(&["gone", "new", "kept"], true), NOW + YTM_RECENT_MS);
      assert_eq!(data.apply_ytm_likes(&late, NOW + YTM_RECENT_MS).removed, 1);
      assert_eq!(ids(&data), ["gone", "kept"]);
    }

    #[test]
    fn an_unlike_lost_at_exit_is_not_undone() {
      let mut data = UserData::default();
      data.toggle_favorite(&song("a"), NOW);
      data.toggle_favorite(&song("a"), NOW);
      data.ytm_rating_sent("a", false, NOW);
      data.apply_ytm_likes(&list(&["a", "b"], true), NOW + YTM_RECENT_MS * 2);
      assert_eq!(ids(&data), ["b"]);
    }

    #[test]
    fn an_unknown_account_never_removes() {
      let mut data = UserData {
        favorites: vec![imported("a"), imported("b")],
        ..UserData::default()
      };
      let mut nameless = list(&["b"], true);
      nameless.account.clear();
      assert_eq!(data.apply_ytm_likes(&nameless, NOW).removed, 0);
      assert_eq!(
        data.favorites[0].like_source.as_deref(),
        Some(YTM_LIKE_SOURCE)
      );
      // Markers of an unknown account, as after the import of an account file.
      assert_eq!(data.apply_ytm_likes(&list(&["b"], true), NOW).removed, 0);
      assert_eq!(data.favorites[0].like_source, None);
      assert_eq!(data.apply_ytm_likes(&list(&["b"], true), NOW).removed, 0);
    }

    #[test]
    fn a_song_liked_again_leaves_the_waiting_removals() {
      let mut data = UserData {
        favorites: vec![imported("x"), imported("y")],
        ..UserData::default()
      };
      data.ytm_sync.pending_removal = vec!["x".into(), "y".into()];
      data.toggle_favorite(&song("x"), NOW);
      data.toggle_favorite(&song("x"), NOW);
      data.ytm_rating_sent("x", true, NOW);
      assert_eq!(data.remove_pending_ytm_likes(), 1);
      assert_eq!(ids(&data), ["x"]);
    }

    #[test]
    fn a_click_that_did_not_reach_youtube_is_not_undone_by_it() {
      let mut data = UserData::default();
      data.toggle_favorite(&song("liked"), NOW);
      data.ytm_rating_sent("liked", true, NOW);
      data.ytm_rating_failed("liked");
      data.ytm_rating_sent("unliked", false, NOW);
      data.ytm_rating_failed("unliked");
      data.ytm_rating_failed("never sent");
      let later = NOW + YTM_RECENT_MS * 2;
      data.apply_ytm_likes(&list(&["unliked", "x"], true), later);
      assert_eq!(ids(&data), ["x", "liked"]);
      assert_eq!(data.ytm_sync.suppressed, ["unliked"]);
    }

    #[test]
    fn only_a_youtube_video_is_rated() {
      let data = UserData::default();
      let track = |platform: Option<&str>, id: &str| Track {
        id: Some(id.into()),
        platform: platform.map(Into::into),
        ..Track::default()
      };
      let video = "dQw4w9WgXcQ";
      for platform in [None, Some(""), Some("youtube"), Some("ytmusic")] {
        assert_eq!(
          data.rated_video(&track(platform, video)).as_deref(),
          Some(video)
        );
      }
      for (platform, id) in [
        ("local", video),
        ("soundcloud", video),
        ("deezer", video),
        ("ytmusic", "12"),
        ("youtube", ""),
      ] {
        assert_eq!(
          data.rated_video(&track(Some(platform), id)),
          None,
          "{platform} {id}"
        );
      }
    }

    #[test]
    fn the_recent_clicks_stay_bounded() {
      let mut data = UserData::default();
      for n in 0..YTM_RECENT_MAX + 5 {
        data.ytm_rating_sent(&n.to_string(), true, NOW);
      }
      data.ytm_rating_sent("7", false, NOW);
      assert_eq!(data.ytm_sync.recent.len(), YTM_RECENT_MAX);
      data.ytm_rating_sent("last", true, NOW + YTM_RECENT_MS);
      assert_eq!(data.ytm_sync.recent.len(), 1);
    }

    #[test]
    fn unliking_a_manual_like_remembers_nothing() {
      let mut data = UserData::default();
      data.favorites.push(song("m"));
      data.toggle_favorite(&song("m"), NOW);
      assert!(data.ytm_sync.suppressed.is_empty());
    }

    #[test]
    fn the_suppressed_list_is_bounded() {
      let mut data = UserData::default();
      data.ytm_sync.suppressed = (0..YTM_SUPPRESSED_MAX).map(|i| i.to_string()).collect();
      data.favorites.push(imported("more"));
      data.toggle_favorite(&song("more"), NOW);
      assert_eq!(data.ytm_sync.suppressed.len(), YTM_SUPPRESSED_MAX);
    }

    #[test]
    fn a_like_made_again_in_riff_becomes_manual_on_every_path() {
      // `toggle_favorite`.
      let mut data = UserData::default();
      data.ytm_sync.suppressed = vec!["t".into()];
      assert!(data.toggle_favorite(&imported("t"), NOW));
      assert_eq!(data.favorites[0].like_source, None);
      assert!(data.ytm_sync.suppressed.is_empty());
      // `add_favorites` (selection of a playlist or of the queue).
      let mut data = UserData::default();
      data.ytm_sync.suppressed = vec!["p".into()];
      assert_eq!(data.add_favorites(&[imported("p")], NOW), 1);
      assert_eq!(data.favorites[0].like_source, None);
      assert!(data.ytm_sync.suppressed.is_empty());
    }

    #[test]
    fn youtube_ytmusic_and_empty_platforms_are_the_same_identity() {
      let mut data = UserData::default();
      let with = |id: &str, platform: Option<&str>| Track {
        platform: platform.map(str::to_string),
        ..song(id)
      };
      data.favorites = vec![
        with("yt", Some("youtube")),
        with("ym", Some("ytmusic")),
        with("empty", None),
        with("", Some("")),
      ];
      let applied = data.apply_ytm_likes(&list(&["yt", "ym", "empty"], true), NOW);
      assert_eq!(applied.added, 0);
      assert_eq!(data.favorites.len(), 4);
      // The default platform decides for an empty one.
      let mut data = UserData {
        platform: "youtube".into(),
        favorites: vec![with("empty", None)],
        ..UserData::default()
      };
      assert_eq!(data.apply_ytm_likes(&list(&["empty"], true), NOW).added, 0);
      // Another service with the same id is another track.
      let mut data = UserData {
        favorites: vec![with("soundcloud-id", Some("soundcloud"))],
        ..UserData::default()
      };
      let applied = data.apply_ytm_likes(&list(&["soundcloud-id"], true), NOW);
      assert_eq!(applied.added, 1);
    }

    #[test]
    fn a_synced_like_is_liked_from_search() {
      const VIDEO: &str = "dQw4w9WgXcQ";
      let mut data = UserData::default();
      data.apply_ytm_likes(&list(&[VIDEO], true), NOW);
      let from_search = Track {
        platform: Some("youtube".into()),
        ..song(VIDEO)
      };
      assert!(data.is_favorite(&from_search));
      assert!(!data.toggle_favorite(&from_search, NOW));
      assert!(data.favorites.is_empty());
      assert_eq!(data.ytm_sync.suppressed, [VIDEO]);
    }

    #[test]
    fn a_repeated_id_in_the_list_is_added_once() {
      let mut data = UserData::default();
      let applied = data.apply_ytm_likes(&list(&["a", "a", "b"], true), NOW);
      assert_eq!(applied.added, 2);
    }

    #[test]
    fn ten_thousand_by_ten_thousand_is_fast() {
      let mut data = UserData {
        favorites: (0..10_000)
          .map(|i| imported(&format!("old{i:05}")))
          .collect(),
        ..of_the_same_account()
      };
      let fresh: Vec<String> = (0..10_000).map(|i| format!("new{i:05}")).collect();
      let snapshot = list(&fresh.iter().map(String::as_str).collect::<Vec<_>>(), true);
      let started = std::time::Instant::now();
      let applied = data.apply_ytm_likes(&snapshot, NOW);
      let elapsed = started.elapsed();
      assert_eq!(applied.added, 10_000);
      assert_eq!(
        applied.pending, 10_000,
        "everything old is gone: waits for a click"
      );
      assert!(elapsed.as_millis() < 100, "{elapsed:?}");
    }

    #[test]
    fn a_failure_keeps_or_changes_only_the_state() {
      let mut data = UserData::default();
      data.ytm_sync_failed(NOW, None);
      assert_eq!(data.ytm_sync.state, YtmSyncState::Ok);
      assert_eq!(data.ytm_sync.last_attempt_ms, NOW);
      assert_eq!(data.ytm_sync.last_ok_ms, 0);
      data.ytm_sync_failed(NOW + 1, Some(YtmSyncState::Expired));
      assert_eq!(data.ytm_sync.state, YtmSyncState::Expired);
      data.ytm_signed_in();
      assert_eq!(data.ytm_sync.state, YtmSyncState::Ok);
    }
  }

  #[test]
  fn artist_tokens_keep_their_separators_in_any_script() {
    let name = |text: &str| ArtistToken::Artist(text.to_string());
    let sep = |text: &str| ArtistToken::Sep(text.to_string());
    assert_eq!(
      split_artist_tokens("é, 日 & é日"),
      vec![name("é"), sep(", "), name("日"), sep(" & "), name("é日")]
    );
    assert_eq!(split_artist_tokens(""), vec![name("Unknown artist")]);
  }
}
