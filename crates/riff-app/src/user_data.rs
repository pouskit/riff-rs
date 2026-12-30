//! User data in `user-data.json`, one-time import from `storage.json`.

use crate::rules::Rules;
use crate::settings::LegacyStorage;
use crate::track_sort;
use crate::track_sound::{MAX_TRACK_SOUNDS, PinnedSound};
use riff_core::backup::Reason;
use riff_core::persist::{CURRENT_VERSION, Loaded, Store, lenient};
use riff_core::services::link_album::LinkedAlbum;
use riff_core::services::ytm_items::is_artist_id;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

const FILE_NAME: &str = "user-data.json";
pub const DEFAULT_PLATFORM: &str = "ytmusic";
const DEFAULT_VOLUME: f32 = 0.85;

fn de_string<'de, D: Deserializer<'de>>(de: D) -> Result<Option<String>, D::Error> {
  Ok(match Value::deserialize(de)? {
    Value::String(text) => Some(text),
    Value::Number(number) => Some(number.to_string()),
    _ => None,
  })
}

fn de_f64<'de, D: Deserializer<'de>>(de: D) -> Result<Option<f64>, D::Error> {
  Ok(match Value::deserialize(de)? {
    Value::Number(number) => number.as_f64(),
    Value::String(text) => text.trim().parse().ok(),
    _ => None,
  })
}

/// Longest track kept. Durations go through `Duration::from_secs_f64`, which panics on the absurd values that an
/// edited or shared file can hold.
pub const MAX_TRACK_SECS: f64 = 366.0 * 86_400.0;

fn de_seconds<'de, D: Deserializer<'de>>(de: D) -> Result<Option<f64>, D::Error> {
  Ok(de_f64(de)?.filter(|seconds| seconds.abs() <= MAX_TRACK_SECS))
}

fn de_i64<'de, D: Deserializer<'de>>(de: D) -> Result<Option<i64>, D::Error> {
  Ok(
    de_f64(de)?
      .filter(|value| value.is_finite())
      .map(|value| value as i64),
  )
}

fn de_ms<'de, D: Deserializer<'de>>(de: D) -> Result<i64, D::Error> {
  Ok(de_i64(de)?.unwrap_or(0))
}

fn de_bool<'de, D: Deserializer<'de>>(de: D) -> Result<bool, D::Error> {
  Ok(Value::deserialize(de)?.as_bool().unwrap_or(false))
}

/// A whole duration stays a whole number in the file.
fn ser_f64<S: Serializer>(value: &Option<f64>, ser: S) -> Result<S::Ok, S::Error> {
  match value {
    Some(number) if number.fract() == 0.0 && number.abs() < 9e15 => {
      ser.serialize_i64(*number as i64)
    }
    Some(number) => ser.serialize_f64(*number),
    None => ser.serialize_none(),
  }
}

const fn is_zero(value: &i64) -> bool {
  *value == 0
}

/// A damaged sync state falls back to the default instead of failing the whole file.
fn de_sync<'de, D: Deserializer<'de>>(de: D) -> Result<YtmSync, D::Error> {
  Ok(serde_json::from_value(Value::deserialize(de)?).unwrap_or_default())
}

fn is_default_sync(value: &YtmSync) -> bool {
  *value == YtmSync::default()
}

const fn is_false(value: &bool) -> bool {
  !*value
}

/// The text values of an object: anything else is dropped.
fn de_names<'de, D: Deserializer<'de>>(de: D) -> Result<BTreeMap<String, String>, D::Error> {
  Ok(match Value::deserialize(de)? {
    Value::Object(map) => map
      .into_iter()
      .filter_map(|(key, value)| match value {
        Value::String(text) => Some((key, text)),
        _ => None,
      })
      .collect(),
    _ => BTreeMap::new(),
  })
}

fn de_vec_lenient<'de, T: serde::de::DeserializeOwned, D: Deserializer<'de>>(
  de: D,
) -> Result<Vec<T>, D::Error> {
  Ok(items_from(Value::deserialize(de)?))
}

fn de_playlists<'de, D: Deserializer<'de>>(de: D) -> Result<Vec<Playlist>, D::Error> {
  let mut playlists = de_vec_lenient(de)?;
  end_filled_rules(&mut playlists);
  Ok(playlists)
}

/// A smart playlist is written without tracks: found with some, an older version added them. They stay, the rules go.
fn end_filled_rules(playlists: &mut [Playlist]) {
  for playlist in playlists {
    if !playlist.tracks.is_empty() && playlist.rules.take().is_some() {
      tracing::warn!("user-data.json: tracks found in a smart playlist, its rules are removed");
    }
  }
}

/// Playlists as written: the tracks of a smart one are picked again from the library, never stored.
fn written_playlists(playlists: &[Playlist]) -> Vec<Cow<'_, Playlist>> {
  playlists
    .iter()
    .map(|playlist| {
      if playlist.rules.is_none() {
        return Cow::Borrowed(playlist);
      }
      Cow::Owned(Playlist {
        id: playlist.id.clone(),
        name: playlist.name.clone(),
        description: playlist.description.clone(),
        cover: playlist.cover.clone(),
        tracks: Vec::new(),
        rules: playlist.rules.clone(),
        extra: playlist.extra.clone(),
      })
    })
    .collect()
}

fn ser_playlists<S: Serializer>(playlists: &[Playlist], ser: S) -> Result<S::Ok, S::Error> {
  written_playlists(playlists).serialize(ser)
}

/// Followed folders at most.
pub const MAX_LOCAL_FOLDERS: usize = 50;

fn de_folders<'de, D: Deserializer<'de>>(de: D) -> Result<Vec<String>, D::Error> {
  let mut folders: Vec<String> = items_from(Value::deserialize(de)?);
  folders.retain(|folder| Path::new(folder).is_absolute());
  folders.truncate(MAX_LOCAL_FOLDERS);
  Ok(folders)
}

/// Most tracks whose chosen video is kept: past it, the oldest leaves.
pub const MAX_CHOSEN_VIDEOS: usize = 5_000;

/// Entry of `chosenVideos`, `id` being the canonical ID of the track.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChosenVideo {
  pub id: String,
  pub video: String,
}

fn de_chosen<'de, D: Deserializer<'de>>(de: D) -> Result<Vec<ChosenVideo>, D::Error> {
  let mut chosen: Vec<ChosenVideo> = items_from(Value::deserialize(de)?);
  chosen.retain(|entry| !entry.id.is_empty() && is_youtube_id(&entry.video));
  chosen.truncate(MAX_CHOSEN_VIDEOS);
  Ok(chosen)
}

/// Readable elements of a JSON array: an invalid element is skipped, the rest is kept.
fn items_from<T: serde::de::DeserializeOwned>(value: Value) -> Vec<T> {
  match value {
    Value::Array(items) => items
      .into_iter()
      .filter_map(|item| serde_json::from_value(item).ok())
      .collect(),
    _ => Vec::new(),
  }
}

/// Track. Unknown Riff fields stay in `extra`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Track {
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub id: Option<String>,
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub title: Option<String>,
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub artist: Option<String>,
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub album: Option<String>,
  #[serde(
    default,
    deserialize_with = "de_seconds",
    serialize_with = "ser_f64",
    skip_serializing_if = "Option::is_none"
  )]
  pub duration: Option<f64>,
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub thumbnail: Option<String>,
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub cover: Option<String>,
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub url: Option<String>,
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub platform: Option<String>,
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub path: Option<String>,
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub search_query: Option<String>,
  #[serde(
    default,
    deserialize_with = "de_i64",
    skip_serializing_if = "Option::is_none"
  )]
  pub added_at: Option<i64>,
  #[serde(
    default,
    deserialize_with = "de_i64",
    skip_serializing_if = "Option::is_none"
  )]
  pub played_at: Option<i64>,
  #[serde(
    default,
    deserialize_with = "de_bool",
    skip_serializing_if = "is_false"
  )]
  pub is_cached: bool,
  /// Where a liked track came from: `youtube` for one imported by the YouTube Music sync, `None` for a like made in
  /// Riff. riff-rs-specific key, omitted if empty.
  #[serde(
    rename = "riff_rs_like_source",
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub like_source: Option<String>,
  /// Video chosen by who added the track to the current jam: never written, cleared when the jam ends.
  #[serde(skip)]
  pub jam_video: Option<String>,
  #[serde(flatten)]
  pub extra: Map<String, Value>,
}

fn non_empty(value: Option<&String>) -> Option<&str> {
  value.map(String::as_str).filter(|text| !text.is_empty())
}

/// Key of [`Track::extra`] holding the chosen video.
pub const CHOSEN_VIDEO: &str = "chosenVideoId";

/// 11-character YouTube ID, without Riff's internal prefix.
#[must_use]
pub fn is_youtube_id(id: &str) -> bool {
  id.len() == 11
    && id
      .bytes()
      .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    && ![
      "cand_", "dz_", "it_", "sp_", "ym_", "alb_", "local_", "track_",
    ]
    .iter()
    .any(|prefix| {
      id.as_bytes()
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
    })
}

/// Platform of the identity shared by `youtube` and `ytmusic` for a video ID. `ytmusic`: the keys written by the
/// likes sync and by the default platform stay valid. The `platform` field of a track never changes.
pub const YOUTUBE_IDENTITY: &str = DEFAULT_PLATFORM;

/// Platform used in the canonical ID: a YouTube video is the same track on `youtube` and `ytmusic`.
fn identity_platform<'a>(platform: &'a str, id: &str) -> &'a str {
  if matches!(platform, "youtube" | "ytmusic") && is_youtube_id(id) {
    YOUTUBE_IDENTITY
  } else {
    platform
  }
}

/// A stored canonical ID under the current identity rule: `youtube:<video id>` becomes `ytmusic:<video id>`.
/// Any other key is returned as is.
#[must_use]
pub fn normalize_key(key: &str) -> Cow<'_, str> {
  match key.split_once(':') {
    Some(("youtube", id)) if is_youtube_id(id) => Cow::Owned(format!("{YOUTUBE_IDENTITY}:{id}")),
    _ => Cow::Borrowed(key),
  }
}

impl Track {
  /// `getTrackCanonicalId`: identifies a track across lists.
  #[must_use]
  pub fn canonical_id(&self, default_platform: &str) -> String {
    let platform = non_empty(self.platform.as_ref()).unwrap_or(default_platform);
    if let Some(id) = non_empty(self.id.as_ref()) {
      return format!("{}:{id}", identity_platform(platform, id));
    }
    if let Some(url) = non_empty(self.url.as_ref()) {
      return format!("{platform}:{url}");
    }
    let title = self.title.as_deref().unwrap_or("").trim().to_lowercase();
    let artist = self.artist.as_deref().unwrap_or("").trim().to_lowercase();
    format!(
      "{platform}:{title}|{artist}|{}",
      self.duration.unwrap_or(0.0).round() as i64
    )
  }

  /// `isSameTrack`.
  #[must_use]
  pub fn is_same(&self, other: &Self, default_platform: &str) -> bool {
    self.canonical_id(default_platform) == other.canonical_id(default_platform)
  }

  /// Local file on the machine.
  #[must_use]
  pub fn is_local(&self) -> bool {
    self.platform.as_deref() == Some("local")
  }

  /// Video to play for this track: the one of the jam, else the saved choice.
  #[must_use]
  pub fn chosen_video(&self) -> Option<&str> {
    let jam = self.jam_video.as_deref().filter(|id| is_youtube_id(id));
    jam.or_else(|| self.saved_video())
  }

  /// Video the user chose for this track ("Choose another version").
  #[must_use]
  pub fn saved_video(&self) -> Option<&str> {
    self
      .extra
      .get(CHOSEN_VIDEO)
      .and_then(Value::as_str)
      .filter(|id| is_youtube_id(id))
  }

  /// `None`: automatic resolution.
  pub fn set_chosen_video(&mut self, video: Option<&str>) {
    match video {
      Some(id) => self.extra.insert(CHOSEN_VIDEO.to_string(), id.into()),
      None => self.extra.remove(CHOSEN_VIDEO),
    };
  }

  #[must_use]
  pub fn title_text(&self) -> &str {
    non_empty(self.title.as_ref()).unwrap_or("Untitled")
  }

  /// Displayed artist, without the `- Topic` suffix of YouTube.
  #[must_use]
  pub fn artist_text(&self) -> String {
    non_empty(self.artist.as_ref()).map_or_else(
      || "Unknown artist".to_string(),
      riff_core::util::strip_youtube_topic,
    )
  }

  /// `getTrackThumbUrl`, without the custom covers.
  #[must_use]
  pub fn thumb_url(&self) -> Option<String> {
    let text = |key: &str| {
      self
        .extra
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
    };
    text("localThumbnail")
      .or_else(|| non_empty(self.thumbnail.as_ref()))
      .or_else(|| non_empty(self.cover.as_ref()))
      .or_else(|| text("image"))
      .or_else(|| text("artworkUrl"))
      .map(str::to_string)
      .or_else(|| {
        non_empty(self.id.as_ref())
          .filter(|id| is_youtube_id(id))
          .map(|id| format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg"))
      })
  }

  /// `isTrackExplicit`, without the per-ID cache.
  #[must_use]
  pub fn is_explicit(&self) -> bool {
    let flag = |key: &str| {
      self
        .extra
        .get(key)
        .and_then(Value::as_bool)
        .unwrap_or(false)
    };
    if flag("isExplicit") || flag("explicit") || flag("explicit_lyrics") {
      return true;
    }
    let badges = self.extra.get("badges").and_then(Value::as_array);
    if badges.is_some_and(|list| {
      list.iter().any(|badge| {
        ["label", "name", "iconType"].iter().any(|key| {
          badge.get(key).and_then(Value::as_str).is_some_and(|text| {
            let lower = text.to_lowercase();
            lower.contains("explicit") || lower.contains("18+")
          })
        })
      })
    }) {
      return true;
    }
    let extra_text = |key: &str| self.extra.get(key).and_then(Value::as_str).unwrap_or("");
    let text = format!(
      "{} {} {} {}",
      self.title.as_deref().unwrap_or(""),
      self.album.as_deref().unwrap_or(""),
      self.search_query.as_deref().unwrap_or(""),
      extra_text("subtitle")
    );
    riff_core::util::is_text_explicit(&text)
  }
}

/// Playlist.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Playlist {
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub id: Option<String>,
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub name: Option<String>,
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub description: Option<String>,
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub cover: Option<String>,
  #[serde(default, deserialize_with = "de_vec_lenient")]
  pub tracks: Vec<Track>,
  /// Makes it a smart playlist: `tracks` is then filled from the library and written empty. riff-rs-specific key.
  #[serde(
    default,
    deserialize_with = "de_rules",
    skip_serializing_if = "Option::is_none"
  )]
  pub rules: Option<Rules>,
  #[serde(flatten)]
  pub extra: Map<String, Value>,
}

fn de_rules<'de, D: Deserializer<'de>>(de: D) -> Result<Option<Rules>, D::Error> {
  Ok(Rules::from_value(Value::deserialize(de)?))
}

/// Saved album, or album to open.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedAlbum {
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub id: Option<String>,
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub title: Option<String>,
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub artist: Option<String>,
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub cover: Option<String>,
  #[serde(
    default,
    rename = "type",
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub kind: Option<String>,
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub year: Option<String>,
  #[serde(
    default,
    deserialize_with = "de_f64",
    serialize_with = "ser_f64",
    skip_serializing_if = "Option::is_none"
  )]
  pub track_count: Option<f64>,
  /// YouTube Music id of an album saved under the id of another service; `id` is never changed.
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub ytm_id: Option<String>,
  #[serde(flatten)]
  pub extra: Map<String, Value>,
}

/// What the `type` of a [`SavedAlbum`] stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlbumKind {
  Album,
  Playlist,
  /// Daily mix.
  Mix,
  /// Album of the local files.
  Local,
}

impl SavedAlbum {
  /// Still under the id of a Deezer or Spotify link, YouTube Music not having given its own: nothing may keep it.
  #[must_use]
  pub fn is_linked(&self) -> bool {
    self
      .id
      .as_deref()
      .is_some_and(|id| LinkedAlbum::parse(id).is_some())
  }

  #[must_use]
  pub fn list_kind(&self) -> AlbumKind {
    match self.kind.as_deref() {
      Some("Playlist") => AlbumKind::Playlist,
      Some("Daily Mix") => AlbumKind::Mix,
      Some("Local Album") => AlbumKind::Local,
      _ => AlbumKind::Album,
    }
  }
}

/// Outcome of the MusicBrainz artist lookup. `Ambiguous` is never retried.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MbidState {
  #[default]
  Unresolved,
  Resolved,
  Ambiguous,
}

impl MbidState {
  const fn is_unresolved(&self) -> bool {
    matches!(self, Self::Unresolved)
  }
}

fn de_mbid_state<'de, D: Deserializer<'de>>(de: D) -> Result<MbidState, D::Error> {
  Ok(match Value::deserialize(de)?.as_str() {
    Some("resolved") => MbidState::Resolved,
    Some("ambiguous") => MbidState::Ambiguous,
    _ => MbidState::Unresolved,
  })
}

/// A release of a followed artist, waiting on the home page.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NewRelease {
  pub artist: String,
  pub rgid: String,
  pub title: String,
  pub primary_type: String,
  pub date: String,
}

/// Followed artist. Riff also accepts a plain string.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "FavoriteArtistRaw")]
pub struct FavoriteArtist {
  pub name: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub avatar: Option<String>,
  #[serde(serialize_with = "ser_f64", skip_serializing_if = "Option::is_none")]
  pub fans: Option<f64>,
  /// MusicBrainz ID, once resolved.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub mbid: Option<String>,
  #[serde(rename = "mbidState", skip_serializing_if = "MbidState::is_unresolved")]
  pub mbid_state: MbidState,
  /// Set after the first release check: releases found before it are never notified.
  #[serde(rename = "releasesBaselineMs", skip_serializing_if = "Option::is_none")]
  pub releases_baseline_ms: Option<i64>,
  /// YouTube Music id of the artist, once found.
  #[serde(rename = "ytmId", skip_serializing_if = "Option::is_none")]
  pub ytm_id: Option<String>,
  #[serde(flatten)]
  pub extra: Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum FavoriteArtistRaw {
  Name(String),
  Full {
    #[serde(default, deserialize_with = "de_string")]
    name: Option<String>,
    #[serde(default, deserialize_with = "de_string")]
    avatar: Option<String>,
    #[serde(default, deserialize_with = "de_f64")]
    fans: Option<f64>,
    #[serde(default, deserialize_with = "de_string")]
    mbid: Option<String>,
    #[serde(default, rename = "mbidState", deserialize_with = "de_mbid_state")]
    mbid_state: MbidState,
    #[serde(default, rename = "releasesBaselineMs", deserialize_with = "de_i64")]
    releases_baseline_ms: Option<i64>,
    #[serde(default, rename = "ytmId", deserialize_with = "de_string")]
    ytm_id: Option<String>,
    #[serde(flatten)]
    extra: Map<String, Value>,
  },
}

impl From<FavoriteArtistRaw> for FavoriteArtist {
  fn from(raw: FavoriteArtistRaw) -> Self {
    match raw {
      FavoriteArtistRaw::Name(name) => Self {
        name,
        ..Self::default()
      },
      FavoriteArtistRaw::Full {
        name,
        avatar,
        fans,
        mbid,
        mbid_state,
        releases_baseline_ms,
        ytm_id,
        extra,
      } => Self {
        name: name.unwrap_or_default(),
        avatar,
        fans,
        mbid,
        mbid_state,
        releases_baseline_ms,
        ytm_id,
        extra,
      },
    }
  }
}

/// Sort mode of a track list (`riff_favorites_sort`, `riff_playlist_sort`). A mode written by a later version reads as
/// the manual order.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortMode {
  #[default]
  #[serde(rename = "manual")]
  Manual,
  #[serde(rename = "added-desc")]
  AddedDesc,
  #[serde(rename = "added-asc")]
  AddedAsc,
  #[serde(rename = "title-asc")]
  TitleAsc,
  #[serde(rename = "title-desc")]
  TitleDesc,
  #[serde(rename = "artist-asc")]
  ArtistAsc,
  #[serde(rename = "artist-desc")]
  ArtistDesc,
  #[serde(rename = "album-asc")]
  AlbumAsc,
  #[serde(rename = "album-desc")]
  AlbumDesc,
  #[serde(rename = "duration-asc")]
  DurationAsc,
  #[serde(rename = "duration-desc")]
  DurationDesc,
}

fn de_sort<'de, D: Deserializer<'de>>(de: D) -> Result<SortMode, D::Error> {
  Ok(serde_json::from_value(Value::deserialize(de)?).unwrap_or_default())
}

/// Mix quotidien.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DailyMix {
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub id: Option<String>,
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub title: Option<String>,
  #[serde(default)]
  pub artists: Vec<String>,
  #[serde(default, deserialize_with = "de_vec_lenient")]
  pub tracks: Vec<Track>,
  #[serde(flatten)]
  pub extra: Map<String, Value>,
}

/// Daily mixes for `day` (`riff_daily_mixes`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DailyMixes {
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub day: Option<String>,
  #[serde(default, deserialize_with = "de_vec_lenient")]
  pub mixes: Vec<DailyMix>,
}

/// Songs a mix row holds at most.
pub const SONG_MIX_MAX: usize = 24;
/// `source` of a "For you" row found by the recommendation engine, without any request.
pub const SOURCE_TASTE: &str = "taste";
/// `source` of a row made of the radios of the artists picked on the home card.
pub const SOURCE_LOCAL: &str = "local";

/// The "For you" row of `day`. riff-rs-specific key, omitted while absent.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SongMixes {
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub day: Option<String>,
  /// Who built the row: `taste`, `account`, or `local` for the radios of a few songs.
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub source: Option<String>,
  /// Refreshes of the day: the draw changes with it.
  #[serde(default, deserialize_with = "de_ms", skip_serializing_if = "is_zero")]
  pub refresh: i64,
  #[serde(default, deserialize_with = "de_vec_lenient")]
  pub tracks: Vec<Track>,
  /// Track id to the artist whose song it was found from. Empty in the row of the account.
  #[serde(
    default,
    deserialize_with = "de_names",
    skip_serializing_if = "BTreeMap::is_empty"
  )]
  pub because: BTreeMap<String, String>,
}

impl SongMixes {
  /// At most [`SONG_MIX_MAX`] songs, and no reason without its song.
  pub fn trim(&mut self) {
    self.tracks.truncate(SONG_MIX_MAX);
    let kept: HashSet<&str> = self
      .tracks
      .iter()
      .filter_map(|track| track.id.as_deref())
      .collect();
    self.because.retain(|id, _| kept.contains(id.as_str()));
  }
}

/// Artists a new listener picks on the home card at most.
pub const STARTER_ARTISTS_MAX: usize = 3;
/// Longest artist name kept.
pub const STARTER_NAME_CHARS: usize = 200;

/// Artist picked on the home card of a new listener.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StarterArtist {
  pub ytm_id: String,
  pub name: String,
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub avatar: Option<String>,
}

/// The first [`STARTER_ARTISTS_MAX`] artists with a page id and a name, each once.
fn de_starters<'de, D: Deserializer<'de>>(de: D) -> Result<Vec<StarterArtist>, D::Error> {
  let mut seen = HashSet::new();
  Ok(
    de_vec_lenient::<StarterArtist, D>(de)?
      .into_iter()
      .filter(|artist| {
        is_artist_id(&artist.ytm_id)
          && !artist.name.trim().is_empty()
          && seen.insert(artist.ytm_id.clone())
      })
      .take(STARTER_ARTISTS_MAX)
      .map(|artist| StarterArtist {
        name: artist.name.chars().take(STARTER_NAME_CHARS).collect(),
        ..artist
      })
      .collect(),
  )
}

/// Search history line.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SearchEntry {
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub kind: Option<String>,
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub key: Option<String>,
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub title: Option<String>,
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub subtitle: Option<String>,
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub thumb: Option<String>,
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub query: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub track: Option<Track>,
  #[serde(flatten)]
  pub extra: Map<String, Value>,
}

impl SearchEntry {
  /// Row thumbnail: `entry.thumb || getTrackThumbUrl(entry.track)`.
  #[must_use]
  pub fn thumb_url(&self) -> Option<String> {
    non_empty(self.thumb.as_ref())
      .map(str::to_string)
      .or_else(|| self.track.as_ref().and_then(Track::thumb_url))
  }

  /// `verified artist` badge (`entry.verified`).
  #[must_use]
  pub fn is_verified(&self) -> bool {
    self
      .extra
      .get("verified")
      .and_then(Value::as_bool)
      .unwrap_or(false)
  }

  /// `E` badge (`entry.explicit`).
  #[must_use]
  pub fn is_explicit(&self) -> bool {
    self
      .extra
      .get("explicit")
      .and_then(Value::as_bool)
      .unwrap_or(false)
  }
}

/// Blocked track (`riff_blocked_tracks`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BlockedTrack {
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub id: Option<String>,
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub key: Option<String>,
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub title: Option<String>,
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub artist: Option<String>,
  /// Path of a blocked local file: the only ID of a file without an artist. riff-rs-specific key.
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub path: Option<String>,
  #[serde(flatten)]
  pub extra: Map<String, Value>,
}

/// Tracks cached by the home (`riff_trending_cache`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TrackCache {
  #[serde(
    default,
    deserialize_with = "de_i64",
    skip_serializing_if = "Option::is_none"
  )]
  pub ts: Option<i64>,
  #[serde(default, deserialize_with = "de_vec_lenient")]
  pub tracks: Vec<Track>,
  /// Country of the charts, for those of "Trending now".
  #[serde(
    default,
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub country: Option<String>,
}

/// Outcome of the last YouTube Music sync, as far as it decides whether to keep syncing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum YtmSyncState {
  /// Session believed valid.
  #[default]
  Ok,
  /// YouTube ended the session: sync suspended until the next sign-in.
  Expired,
  /// The account cannot use YouTube Music: sync suspended.
  Restricted,
}

/// Most ids kept in [`YtmSync::suppressed`].
pub const YTM_SUPPRESSED_MAX: usize = 10_000;

/// Most entries kept in [`YtmSync::recent`].
pub const YTM_RECENT_MAX: usize = 200;

/// Rating asked by a click, kept a few minutes: YouTube can still give the old state after a write.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentRating {
  pub id: String,
  pub liked: bool,
  /// Time of the click, in ms.
  pub at: i64,
}

/// Folder of the sidebar. Its playlists stay in [`UserData::playlists`]: it only holds their ids.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidebarFolder {
  #[serde(default)]
  pub id: String,
  #[serde(default)]
  pub name: String,
  #[serde(default)]
  pub playlists: Vec<String>,
  #[serde(default = "folder_open")]
  pub open: bool,
}

const fn folder_open() -> bool {
  true
}

/// Persistent state of the YouTube Music account: likes sync and what the home reads. riff-rs-specific key, omitted
/// while default.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct YtmSync {
  /// Last sync that read the whole list, in ms. 0: never.
  #[serde(deserialize_with = "de_ms", skip_serializing_if = "is_zero")]
  pub last_ok_ms: i64,
  /// Last attempt, successful or not, in ms.
  #[serde(deserialize_with = "de_ms", skip_serializing_if = "is_zero")]
  pub last_attempt_ms: i64,
  pub state: YtmSyncState,
  /// Fingerprint of the account the markers belong to. Empty: unknown.
  pub account: String,
  /// Video ids unliked in Riff while still liked on YouTube: not imported again until YouTube drops them.
  #[serde(deserialize_with = "de_vec_lenient")]
  pub suppressed: Vec<String>,
  /// Video ids unliked on YouTube that Riff did not remove by itself (over the threshold), awaiting a click.
  #[serde(deserialize_with = "de_vec_lenient")]
  pub pending_removal: Vec<String>,
  /// Last clicks sent to YouTube.
  #[serde(
    deserialize_with = "de_vec_lenient",
    skip_serializing_if = "Vec::is_empty"
  )]
  pub recent: Vec<RecentRating>,
  /// What the reads of the home keep.
  #[serde(deserialize_with = "de_home", skip_serializing_if = "is_default_home")]
  pub home: YtmHome,
}

/// History, proposals and opening by itself of the YouTube Music account. Every key may be absent or damaged.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct YtmHome {
  /// First videos of the history as last read, most recent first: what is above them next time is new.
  #[serde(
    deserialize_with = "de_vec_lenient",
    skip_serializing_if = "Vec::is_empty"
  )]
  pub seen: Vec<String>,
  /// When they were read, in ms.
  #[serde(deserialize_with = "de_ms", skip_serializing_if = "is_zero")]
  pub seen_ms: i64,
  /// Last opening of the page for the home, succeeded or not, in ms: one a day by itself.
  #[serde(deserialize_with = "de_ms", skip_serializing_if = "is_zero")]
  pub visit_ms: i64,
  /// Last one that asked for the history.
  #[serde(deserialize_with = "de_ms", skip_serializing_if = "is_zero")]
  pub history_ms: i64,
  /// Signs of Google that stopped an opening by itself, and when the last one did.
  #[serde(deserialize_with = "de_ms", skip_serializing_if = "is_zero")]
  pub stops: i64,
  #[serde(deserialize_with = "de_ms", skip_serializing_if = "is_zero")]
  pub stop_ms: i64,
  /// Songs of the account row and listens of them: those YouTube proposed, then the others.
  #[serde(deserialize_with = "de_ms", skip_serializing_if = "is_zero")]
  pub guests_shown: i64,
  #[serde(deserialize_with = "de_ms", skip_serializing_if = "is_zero")]
  pub guests_heard: i64,
  #[serde(deserialize_with = "de_ms", skip_serializing_if = "is_zero")]
  pub others_shown: i64,
  #[serde(deserialize_with = "de_ms", skip_serializing_if = "is_zero")]
  pub others_heard: i64,
  /// Neighbours of liked songs asked, on the day of `likes_ms`.
  #[serde(deserialize_with = "de_ms", skip_serializing_if = "is_zero")]
  pub likes_ms: i64,
  #[serde(deserialize_with = "de_ms", skip_serializing_if = "is_zero")]
  pub likes_asked: i64,
  /// Row read by an opening by itself: it takes the place of the other at the next opening of the home.
  #[serde(deserialize_with = "de_mixes", skip_serializing_if = "Option::is_none")]
  pub next_row: Option<SongMixes>,
}

fn de_mixes<'de, D: Deserializer<'de>>(de: D) -> Result<Option<SongMixes>, D::Error> {
  let mut mixes: Option<SongMixes> = serde_json::from_value(Value::deserialize(de)?).ok();
  if let Some(mixes) = &mut mixes {
    mixes.trim();
  }
  Ok(mixes)
}

fn de_home<'de, D: Deserializer<'de>>(de: D) -> Result<YtmHome, D::Error> {
  Ok(serde_json::from_value(Value::deserialize(de)?).unwrap_or_default())
}

fn is_default_home(value: &YtmHome) -> bool {
  *value == YtmHome::default()
}

/// Keys of removed features (tracks pinned to the top of a list or to the sidebar), and their name in a Riff export.
/// Nothing reads them: they only go from file to file, so that nothing the user made is erased.
const RETIRED_KEYS: [(&str, &str); 2] = [
  ("pinnedTracks", "riff_pinned_tracks"),
  ("sidebarPinnedTracks", "riff_sidebar_pinned_tracks"),
];

/// Contenu de `user-data.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UserData {
  /// Format version of the file; always written as the current one.
  pub version: u64,
  pub trending_cache: Option<TrackCache>,
  #[serde(deserialize_with = "de_vec_lenient")]
  pub favorites: Vec<Track>,
  #[serde(deserialize_with = "de_playlists", serialize_with = "ser_playlists")]
  pub playlists: Vec<Playlist>,
  /// Folders of the sidebar, in creation order, see [`crate::folders`]. riff-rs-specific key, omitted while empty.
  #[serde(
    deserialize_with = "de_vec_lenient",
    skip_serializing_if = "Vec::is_empty"
  )]
  pub sidebar_folders: Vec<SidebarFolder>,
  #[serde(deserialize_with = "de_vec_lenient")]
  pub history: Vec<Track>,
  #[serde(deserialize_with = "de_vec_lenient")]
  pub local_files: Vec<Track>,
  pub removed_local_paths: Vec<String>,
  /// Music folders read again at each launch. Paths of this computer: not in the account export.
  #[serde(deserialize_with = "de_folders", skip_serializing_if = "Vec::is_empty")]
  pub local_folders: Vec<String>,
  #[serde(deserialize_with = "de_vec_lenient")]
  pub saved_albums: Vec<SavedAlbum>,
  #[serde(deserialize_with = "de_vec_lenient")]
  pub favorite_artists: Vec<FavoriteArtist>,
  pub unfollowed_artists: Vec<String>,
  /// Last release check that answered every request, in ms. 0: never.
  #[serde(deserialize_with = "de_ms", skip_serializing_if = "is_zero")]
  pub last_release_check_ms: i64,
  /// Last release check attempt, successful or not, in ms.
  #[serde(deserialize_with = "de_ms", skip_serializing_if = "is_zero")]
  pub last_release_attempt_ms: i64,
  /// Up to when the history of the Last.fm account was read, in ms. 0: never. riff-rs-specific key.
  #[serde(
    rename = "riff_rs_lastfm_read",
    deserialize_with = "de_ms",
    skip_serializing_if = "is_zero"
  )]
  pub lastfm_read_ms: i64,
  /// Release group IDs already handled, oldest first.
  #[serde(
    deserialize_with = "de_vec_lenient",
    skip_serializing_if = "Vec::is_empty"
  )]
  pub seen_release_groups: Vec<String>,
  #[serde(
    deserialize_with = "de_vec_lenient",
    skip_serializing_if = "Vec::is_empty"
  )]
  pub new_releases: Vec<NewRelease>,
  #[serde(deserialize_with = "de_vec_lenient")]
  pub search_history: Vec<SearchEntry>,
  pub daily_mixes: Option<DailyMixes>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub song_mixes: Option<SongMixes>,
  /// Seeds of "For you" until the listener is known. riff-rs-specific key, omitted while empty.
  #[serde(
    deserialize_with = "de_starters",
    skip_serializing_if = "Vec::is_empty"
  )]
  pub starter_artists: Vec<StarterArtist>,
  pub sidebar_order: Vec<String>,
  pub sidebar_width: u32,
  #[serde(deserialize_with = "de_sort")]
  pub favorites_sort: SortMode,
  #[serde(deserialize_with = "de_sort")]
  pub playlist_sort: SortMode,
  /// Intended difference from Riff (requested by Hugo): name, description and cover of liked tracks, like those of a
  /// playlist. riff-rs-specific keys, absent from Riff: never read or written in Riff's keys.
  #[serde(
    rename = "riff_rs_liked_name",
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub liked_name: Option<String>,
  #[serde(
    rename = "riff_rs_liked_description",
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub liked_description: Option<String>,
  /// Path of the chosen image; `None`: default core.
  #[serde(
    rename = "riff_rs_liked_cover",
    deserialize_with = "de_string",
    skip_serializing_if = "Option::is_none"
  )]
  pub liked_cover: Option<String>,
  /// Scopes (`favorites`, `pl:<id>`) where shuffle is active. riff-rs-specific key, omitted if empty.
  #[serde(
    rename = "riff_rs_shuffle_lists",
    deserialize_with = "de_vec_lenient",
    skip_serializing_if = "Vec::is_empty"
  )]
  pub shuffle_lists: Vec<String>,
  /// Scopes (`favorites`, `pl:<id>`) kept available offline. riff-rs-specific key, omitted if empty.
  #[serde(
    rename = "offlineLists",
    deserialize_with = "de_vec_lenient",
    skip_serializing_if = "Vec::is_empty"
  )]
  pub offline_lists: Vec<String>,
  /// YouTube Music liked songs sync state. riff-rs-specific key, omitted while default.
  #[serde(
    rename = "riff_rs_ytm_sync",
    deserialize_with = "de_sync",
    skip_serializing_if = "is_default_sync"
  )]
  pub ytm_sync: YtmSync,
  /// Sounds pinned to tracks, most recent first, see [`crate::track_sound`]. Omitted while empty.
  #[serde(
    deserialize_with = "de_vec_lenient",
    skip_serializing_if = "Vec::is_empty"
  )]
  pub track_sounds: Vec<PinnedSound>,
  /// Videos chosen for tracks, most recent first, so that a choice outlives the copies that carry it. Omitted while
  /// empty.
  #[serde(deserialize_with = "de_chosen", skip_serializing_if = "Vec::is_empty")]
  pub chosen_videos: Vec<ChosenVideo>,
  #[serde(deserialize_with = "de_vec_lenient")]
  pub blocked_tracks: Vec<BlockedTrack>,
  pub blocked_artists: Vec<String>,
  /// Renamed tracks, by canonical ID.
  pub track_renames: Map<String, Value>,
  /// Trims per track (`riff_track_trims`).
  pub track_trims: Map<String, Value>,
  pub wave_skips: Vec<Value>,
  pub mix_feedback: Map<String, Value>,
  pub platform: String,
  pub shuffle: bool,
  pub repeat: bool,
  pub volume: f32,
  pub muted: bool,
  pub crossfade: u32,
  /// On for a new profile; a profile without the key had it off.
  #[serde(default)]
  pub normalize: bool,
  pub autoplay: bool,
  /// Discovery mode: `For you` and its radio without liked tracks or favorite artists.
  pub discovery: bool,
  pub audio_quality: String,
  /// Keys this version does not know (written by a newer one) or no longer reads ([`RETIRED_KEYS`]), kept on save.
  #[serde(flatten)]
  pub extra: Map<String, Value>,
}

impl Default for UserData {
  fn default() -> Self {
    Self {
      version: CURRENT_VERSION,
      extra: Map::new(),
      trending_cache: None,
      favorites: Vec::new(),
      playlists: Vec::new(),
      sidebar_folders: Vec::new(),
      history: Vec::new(),
      local_files: Vec::new(),
      removed_local_paths: Vec::new(),
      local_folders: Vec::new(),
      saved_albums: Vec::new(),
      favorite_artists: Vec::new(),
      unfollowed_artists: Vec::new(),
      last_release_check_ms: 0,
      lastfm_read_ms: 0,
      last_release_attempt_ms: 0,
      seen_release_groups: Vec::new(),
      new_releases: Vec::new(),
      search_history: Vec::new(),
      daily_mixes: None,
      song_mixes: None,
      starter_artists: Vec::new(),
      sidebar_order: Vec::new(),
      sidebar_width: crate::library::SIDEBAR_DEFAULT_WIDTH,
      favorites_sort: SortMode::default(),
      playlist_sort: SortMode::default(),
      liked_name: None,
      liked_description: None,
      liked_cover: None,
      shuffle_lists: Vec::new(),
      offline_lists: Vec::new(),
      ytm_sync: YtmSync::default(),
      track_sounds: Vec::new(),
      chosen_videos: Vec::new(),
      blocked_tracks: Vec::new(),
      blocked_artists: Vec::new(),
      track_renames: Map::new(),
      track_trims: Map::new(),
      wave_skips: Vec::new(),
      mix_feedback: Map::new(),
      platform: DEFAULT_PLATFORM.to_string(),
      shuffle: false,
      repeat: false,
      volume: DEFAULT_VOLUME,
      muted: false,
      crossfade: 0,
      normalize: true,
      autoplay: true,
      discovery: false,
      audio_quality: "high".to_string(),
    }
  }
}

/// JSON value of a key: Riff stores JSON in strings. Unreadable: `None`.
fn stored_json(storage: &LegacyStorage, key: &str) -> Option<Value> {
  match storage.get(key)? {
    Value::String(raw) => serde_json::from_str(raw).ok(),
    other => Some(other.clone()),
  }
}

fn stored_items<T: serde::de::DeserializeOwned>(storage: &LegacyStorage, key: &str) -> Vec<T> {
  stored_json(storage, key).map_or_else(Vec::new, items_from)
}

fn stored_map(storage: &LegacyStorage, key: &str) -> Map<String, Value> {
  match stored_json(storage, key) {
    Some(Value::Object(map)) => map,
    _ => Map::new(),
  }
}

fn stored_text<'a>(storage: &'a LegacyStorage, key: &str) -> Option<&'a str> {
  storage.get(key).and_then(Value::as_str)
}

fn stored_sort(storage: &LegacyStorage, key: &str) -> SortMode {
  stored_text(storage, key)
    .and_then(|mode| serde_json::from_value(Value::from(mode)).ok())
    .unwrap_or_default()
}

fn stored_sidebar_width(storage: &LegacyStorage) -> u32 {
  if stored_text(storage, "riff_sidebar_default_wide_v2") != Some("1") {
    return crate::library::SIDEBAR_DEFAULT_WIDTH;
  }
  stored_text(storage, "riff_sidebar_width")
    .and_then(|value| value.trim().parse::<f32>().ok())
    .filter(|value| value.is_finite())
    .map_or(
      crate::library::SIDEBAR_DEFAULT_WIDTH,
      crate::library::snap_sidebar_width,
    )
}

impl UserData {
  /// Takes over Riff's data. An unreadable value keeps the default.
  #[must_use]
  pub fn imported_from(storage: &LegacyStorage, now_ms: i64) -> Self {
    let defaults = Self::default();
    let flag = |key: &str| stored_text(storage, key) == Some("1");
    let local_files = [
      "devsize_local_files",
      "riff_local_files",
      "devsize_local_tracks",
    ]
    .into_iter()
    .map(|key| stored_items::<Track>(storage, key))
    // The three keys are read: the `LegacyStorage` tracking must not let one through.
    .collect::<Vec<_>>()
    .into_iter()
    .find(|files| !files.is_empty())
    .unwrap_or_default();
    let mut favorites: Vec<Track> = stored_items(storage, "devsize_favorites");
    track_sort::backfill_added_at(&mut favorites, true, now_ms);
    let mut playlists: Vec<Playlist> = stored_items(storage, "devsize_playlists");
    end_filled_rules(&mut playlists);
    for playlist in &mut playlists {
      track_sort::backfill_added_at(&mut playlist.tracks, false, now_ms);
    }
    let track_cache = |key: &str| {
      stored_json(storage, key)
        .filter(Value::is_object)
        .and_then(|value| serde_json::from_value(value).ok())
    };
    let mut data = Self {
      version: CURRENT_VERSION,
      extra: RETIRED_KEYS
        .iter()
        .filter_map(|&(key, legacy)| Some((key.to_string(), stored_json(storage, legacy)?)))
        .collect(),
      trending_cache: track_cache("riff_trending_cache"),
      favorites,
      playlists,
      sidebar_folders: Vec::new(),
      history: stored_items(storage, "devsize_history"),
      local_files,
      removed_local_paths: stored_items(storage, "riff_removed_local_paths"),
      local_folders: Vec::new(),
      saved_albums: stored_items(storage, "riff_saved_albums"),
      favorite_artists: stored_items(storage, "riff_favorite_artists"),
      unfollowed_artists: stored_items(storage, "riff_unfollowed_artists"),
      last_release_check_ms: 0,
      lastfm_read_ms: 0,
      last_release_attempt_ms: 0,
      seen_release_groups: Vec::new(),
      new_releases: Vec::new(),
      search_history: stored_items(storage, "riff_search_history_v2"),
      daily_mixes: stored_json(storage, "riff_daily_mixes")
        .filter(Value::is_object)
        .and_then(|value| serde_json::from_value(value).ok()),
      song_mixes: None,
      starter_artists: Vec::new(),
      sidebar_order: stored_items(storage, "riff_sidebar_order"),
      sidebar_width: stored_sidebar_width(storage),
      favorites_sort: stored_sort(storage, "riff_favorites_sort"),
      playlist_sort: stored_sort(storage, "riff_playlist_sort"),
      liked_name: None,
      liked_description: None,
      liked_cover: None,
      shuffle_lists: Vec::new(),
      offline_lists: Vec::new(),
      ytm_sync: YtmSync::default(),
      track_sounds: Vec::new(),
      chosen_videos: Vec::new(),
      blocked_tracks: stored_items(storage, "riff_blocked_tracks"),
      blocked_artists: stored_items(storage, "riff_blocked_artists"),
      track_renames: stored_map(storage, "riff_track_renames"),
      track_trims: stored_map(storage, "riff_track_trims"),
      wave_skips: stored_items(storage, "riff_wave_skips"),
      mix_feedback: stored_map(storage, "riff_mix_feedback"),
      platform: match stored_text(storage, "riff_platform") {
        Some(platform @ ("ytmusic" | "soundcloud")) => platform.to_string(),
        _ => defaults.platform,
      },
      shuffle: flag("riff_shuffle"),
      repeat: flag("riff_repeat"),
      volume: stored_text(storage, "riff_volume")
        .and_then(|value| value.trim().parse::<f32>().ok())
        .filter(|value| value.is_finite())
        .map_or(defaults.volume, |value| value.clamp(0.0, 1.0)),
      muted: flag("riff_muted"),
      crossfade: stored_text(storage, "riff_crossfade")
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(defaults.crossfade),
      // Nothing to take over: a new profile. Else, Riff had it off without the key.
      normalize: storage.is_empty() || flag("riff_audio_normalize"),
      autoplay: stored_text(storage, "riff_adv_autoplay")
        .map_or(defaults.autoplay, |value| value == "true"),
      discovery: defaults.discovery,
      audio_quality: stored_text(storage, "riff_audio_quality")
        .map_or(defaults.audio_quality, str::to_string),
    };
    // Riff's data predates the shared YouTube identity.
    crate::migrate::user_data_v2(&mut data);
    data.settle_quality();
    data
  }

  /// Riff keys, for the account export. No token: they stay in the vault.
  #[must_use]
  pub fn to_legacy_entries(&self) -> Map<String, Value> {
    fn encoded<T: Serialize>(value: &T) -> Value {
      Value::String(serde_json::to_string(value).unwrap_or_default())
    }
    let bit = |value: bool| Value::String(if value { "1" } else { "0" }.to_string());
    let word = |value: bool| Value::String(value.to_string());
    let text = |value: &str| Value::String(value.to_string());
    let mut out = Map::new();
    out.insert("devsize_favorites".to_string(), encoded(&self.favorites));
    out.insert(
      "devsize_playlists".to_string(),
      encoded(&written_playlists(&self.playlists)),
    );
    out.insert("devsize_history".to_string(), encoded(&self.history));
    out.insert("riff_local_files".to_string(), encoded(&self.local_files));
    out.insert(
      "riff_removed_local_paths".to_string(),
      encoded(&self.removed_local_paths),
    );
    out.insert("riff_saved_albums".to_string(), encoded(&self.saved_albums));
    out.insert(
      "riff_favorite_artists".to_string(),
      encoded(&self.favorite_artists),
    );
    out.insert(
      "riff_unfollowed_artists".to_string(),
      encoded(&self.unfollowed_artists),
    );
    out.insert(
      "riff_search_history_v2".to_string(),
      encoded(&self.search_history),
    );
    for (key, legacy) in RETIRED_KEYS {
      if let Some(kept) = self.extra.get(key) {
        out.insert(legacy.to_string(), encoded(kept));
      }
    }
    out.insert(
      "riff_sidebar_order".to_string(),
      encoded(&self.sidebar_order),
    );
    out.insert(
      "riff_sidebar_width".to_string(),
      Value::String(self.sidebar_width.to_string()),
    );
    out.insert(
      "riff_blocked_tracks".to_string(),
      encoded(&self.blocked_tracks),
    );
    out.insert(
      "riff_blocked_artists".to_string(),
      encoded(&self.blocked_artists),
    );
    out.insert(
      "riff_track_renames".to_string(),
      encoded(&self.track_renames),
    );
    out.insert("riff_track_trims".to_string(), encoded(&self.track_trims));
    out.insert(
      "riff_favorites_sort".to_string(),
      serde_json::to_value(self.favorites_sort).unwrap_or(Value::Null),
    );
    out.insert(
      "riff_playlist_sort".to_string(),
      serde_json::to_value(self.playlist_sort).unwrap_or(Value::Null),
    );
    out.insert("riff_platform".to_string(), text(&self.platform));
    out.insert("riff_shuffle".to_string(), bit(self.shuffle));
    out.insert("riff_repeat".to_string(), bit(self.repeat));
    out.insert(
      "riff_volume".to_string(),
      Value::String(self.volume.to_string()),
    );
    out.insert("riff_muted".to_string(), bit(self.muted));
    out.insert(
      "riff_crossfade".to_string(),
      Value::String(self.crossfade.to_string()),
    );
    out.insert("riff_audio_normalize".to_string(), bit(self.normalize));
    out.insert("riff_adv_autoplay".to_string(), word(self.autoplay));
    out.insert("riff_audio_quality".to_string(), text(&self.audio_quality));
    out
  }

  /// Reads the file. Missing: import from `storage`, then write. Invalid: set aside, then import.
  /// Unreadable (lock, offline sync): imported in memory only, the file is never written this session.
  /// An invalid key is dropped alone; a copy of the file is kept before it can be rewritten.
  #[must_use]
  pub fn load_or_import(path: &Path, storage: &LegacyStorage, now_ms: i64) -> Self {
    let ms = u64::try_from(now_ms).unwrap_or(0);
    match Store::for_path(path).load_object(ms) {
      Loaded::Ok(map) => return Self::from_map(map, path, ms),
      Loaded::Locked => return Self::imported_from(storage, now_ms),
      Loaded::Missing | Loaded::SetAside(_) => {}
    }
    let data = Self::imported_from(storage, now_ms);
    if let Err(err) = data.save(path) {
      tracing::warn!(error = %err, "writing user-data.json");
    }
    data
  }

  fn from_map(map: Map<String, Value>, path: &Path, ms: u64) -> Self {
    let file_version = map.get("version").and_then(Value::as_u64);
    // Copy of the library as it is, before this version rewrites it.
    if file_version != Some(CURRENT_VERSION)
      && let Some(dir) = path.parent()
      && let Err(err) = riff_core::backup::create_from_disk(dir, Reason::Upgrade)
    {
      tracing::warn!(error = %err, "writing a backup");
    }
    let shapes = list_shapes(&map);
    let (mut data, dropped): (Self, Vec<String>) = lenient(map);
    // Before the comparison with the file: a copy is kept of a folder dropped here.
    data.tidy_folders();
    if !dropped.is_empty() {
      tracing::warn!(keys = ?dropped, "user-data.json: invalid keys dropped");
    }
    let damaged = damaged_lists(&shapes, &data);
    if !damaged.is_empty() {
      tracing::warn!(keys = ?damaged, "user-data.json: invalid list elements dropped");
    }
    if !dropped.is_empty() || !damaged.is_empty() {
      keep_copy_or_lock(path, ms);
    }
    if crate::migrate::is_before_identity(file_version) && crate::migrate::user_data_v2(&mut data) {
      // Copy of the original before the migrated data can be written over it.
      keep_version_backup(path, file_version.unwrap_or(1));
    }
    if let Some(version) = file_version.filter(|v| *v > CURRENT_VERSION) {
      keep_version_backup(path, version);
    }
    data.version = CURRENT_VERSION;
    data.retire_youtube_platform();
    data.settle_quality();
    if let Some(mixes) = &mut data.song_mixes {
      mixes.trim();
    }
    data.track_sounds.truncate(MAX_TRACK_SOUNDS);
    data
  }

  /// The search on regular YouTube is gone: its tracks stay, the search goes back to YouTube Music.
  fn retire_youtube_platform(&mut self) {
    if self.platform == "youtube" {
      DEFAULT_PLATFORM.clone_into(&mut self.platform);
    }
  }

  /// Two qualities are left: `medium` played what `high` plays, so whatever is not `low` is the best.
  fn settle_quality(&mut self) {
    if self.audio_quality != "low" {
      self.audio_quality = "high".to_string();
    }
  }

  /// A file of a backup, migrated like a loaded one. Invalid keys are dropped: the copy stays.
  pub(crate) fn from_backup(map: Map<String, Value>) -> Self {
    let file_version = map.get("version").and_then(Value::as_u64);
    let (mut data, _): (Self, _) = lenient(map);
    data.tidy_folders();
    if crate::migrate::is_before_identity(file_version) {
      crate::migrate::user_data_v2(&mut data);
    }
    data.version = CURRENT_VERSION;
    data.retire_youtube_platform();
    data.settle_quality();
    if let Some(mixes) = &mut data.song_mixes {
      mixes.trim();
    }
    data.track_sounds.truncate(MAX_TRACK_SOUNDS);
    data
  }

  /// Writes the file without ever leaving a half-written file. Takes a new generation.
  ///
  /// # Errors
  /// File system error.
  pub fn save(&self, path: &Path) -> std::io::Result<()> {
    self.save_with_generation(path, Store::for_path(path).generation())
  }

  /// Like [`Self::save`] with the generation taken when the snapshot was made: a snapshot older than the
  /// one already on disk is skipped.
  ///
  /// # Errors
  /// File system error.
  pub fn save_with_generation(&self, path: &Path, generation: u64) -> std::io::Result<()> {
    Store::for_path(path)
      .write(generation, &serde_json::to_vec(self)?)
      .map(|_| ())
  }

  /// Closing write: no later write of this file is accepted.
  ///
  /// # Errors
  /// File system error.
  pub fn save_final(&self, path: &Path) -> std::io::Result<()> {
    Store::for_path(path)
      .write_final(&serde_json::to_vec(self)?)
      .map(|_| ())
  }
}

/// Top-level keys read by `de_vec_lenient`: an element or a value they drop does not make `lenient` report anything.
const LENIENT_LIST_KEYS: [&str; 17] = [
  "sidebarFolders",
  "starterArtists",
  "trackSounds",
  "chosenVideos",
  "favorites",
  "playlists",
  "history",
  "localFiles",
  "localFolders",
  "savedAlbums",
  "favoriteArtists",
  "seenReleaseGroups",
  "newReleases",
  "searchHistory",
  "riff_rs_shuffle_lists",
  "blockedTracks",
  "offlineLists",
];

/// Length of each lenient list as found in the file. `None`: the value is not an array. Absent or `null`: not listed.
fn list_shapes(map: &Map<String, Value>) -> Vec<(&'static str, Option<usize>)> {
  LENIENT_LIST_KEYS
    .iter()
    .filter_map(|key| match map.get(*key)? {
      Value::Null => None,
      Value::Array(items) => Some((*key, Some(items.len()))),
      _ => Some((*key, None)),
    })
    .collect()
}

/// Lists that lost an element or were not an array, compared with their shape in the file.
fn damaged_lists(shapes: &[(&'static str, Option<usize>)], data: &UserData) -> Vec<&'static str> {
  let Ok(Value::Object(kept)) = serde_json::to_value(data) else {
    return Vec::new();
  };
  shapes
    .iter()
    .filter(|(key, len)| {
      let loaded = kept.get(*key).and_then(Value::as_array).map_or(0, Vec::len);
      *len != Some(loaded)
    })
    .map(|(key, _)| *key)
    .collect()
}

/// Keeps a `.corrupt-` copy of `path` before it can be rewritten. If the copy cannot be made, the file is never
/// written this session: the original is the only trace of the dropped data.
pub(crate) fn keep_copy_or_lock(path: &Path, ms: u64) {
  if let Err(err) = riff_core::persist::keep_copy(path, ms) {
    tracing::warn!(path = %path.display(), error = %err, "keeping a copy failed, file locked for this session");
    Store::for_path(path).lock_writes();
  }
}

/// Copies a file of another version to `<name>.v<N>.bak`. When that backup already holds different bytes (a
/// downgrade then upgrade), the copy goes to the first free `<name>.v<N>.<k>.bak`. If the copy cannot be made, the
/// file is never written this session.
pub(crate) fn keep_version_backup(path: &Path, version: u64) {
  const MAX_BACKUPS: u32 = 20;
  let Some(name) = path.file_name() else {
    return;
  };
  let backup_at = |suffix: String| {
    let mut backup = name.to_os_string();
    backup.push(suffix);
    path.with_file_name(backup)
  };
  let copied = fs::read(path).and_then(|bytes| {
    let first = backup_at(format!(".v{version}.bak"));
    let candidates = std::iter::once(first)
      .chain((1..=MAX_BACKUPS).map(|k| backup_at(format!(".v{version}.{k}.bak"))));
    for backup in candidates {
      match fs::read(&backup) {
        Ok(existing) if existing == bytes => return Ok(()),
        Ok(_) => continue,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
          return riff_core::persist::write_atomic(&backup, &bytes);
        }
        Err(err) => return Err(err),
      }
    }
    // Every slot holds other bytes: refresh the last one rather than lock the file for good.
    riff_core::persist::write_atomic(&backup_at(format!(".v{version}.{MAX_BACKUPS}.bak")), &bytes)
  });
  if let Err(err) = copied {
    tracing::warn!(path = %path.display(), error = %err, "keeping a copy of a newer file failed, file locked for this session");
    Store::for_path(path).lock_writes();
  }
}

/// Chemin de `user-data.json`.
#[must_use]
pub fn user_data_path() -> PathBuf {
  riff_core::paths::resolve_data_dir().join(FILE_NAME)
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::test_temp::{TempDir, corrupt_copies, leftover_tmp};
  use serde_json::json;

  const NOW: i64 = 1_800_000_000_000;

  fn temp_dir() -> TempDir {
    TempDir::new("app-user-data é ü")
  }

  fn storage_of(value: &Value) -> (TempDir, LegacyStorage) {
    let dir = temp_dir();
    let path = dir.join("storage.json");
    fs::write(&path, value.to_string()).unwrap();
    let storage = LegacyStorage::open(&path);
    (dir, storage)
  }

  /// Hand-written fixture: JSON values in a string, like a `localStorage` dump.
  fn fixture() -> Value {
    json!({
      "devsize_favorites": json!([
        { "id": "a", "title": "Un", "artist": "X", "duration": 200, "addedAt": 111, "platform": "ytmusic", "videoFoo": { "bar": [1, 2] } },
        { "id": 42, "title": "Deux", "artist": "Y" }
      ]).to_string(),
      "devsize_playlists": json!([
        { "id": "pl_1", "name": "My list", "description": "Text", "cover": "c.png", "couleur": "blue",
          "tracks": [ { "id": "b", "title": "B" }, { "id": "c", "title": "C", "addedAt": 5 } ] }
      ]).to_string(),
      "devsize_history": json!([ { "id": "h", "title": "H", "playedAt": 99 } ]).to_string(),
      "devsize_local_files": json!([ { "id": "l", "path": "D:\\m\\a.mp3", "platform": "local", "trackNumber": 3 } ]).to_string(),
      "riff_removed_local_paths": json!(["D:\\m\\z.mp3"]).to_string(),
      "riff_saved_albums": json!([ { "id": "al", "title": "T", "type": "Album", "year": "2020", "trackCount": 9 } ]).to_string(),
      "riff_favorite_artists": json!([ "Simple name", { "name": "Full", "avatar": "a.png", "fans": 12, "plays": 3 } ]).to_string(),
      "riff_unfollowed_artists": json!(["Parti"]).to_string(),
      "riff_search_history_v2": json!([ { "kind": "query", "key": "q:un", "title": "un", "ts": 7 } ]).to_string(),
      "riff_daily_mixes": json!({ "day": "2026-11-03", "mixes": [ { "id": "daily-mix-1", "title": "Daily Mix 1", "artists": ["X"], "tracks": [ { "id": "m" } ] } ] }).to_string(),
      "riff_pinned_tracks": json!({ "favorites": ["ytmusic:a"] }).to_string(),
      "riff_sidebar_pinned_tracks": json!([ { "id": "p", "title": "P" } ]).to_string(),
      "riff_sidebar_order": json!(["queue", "favorites"]).to_string(),
      "riff_favorites_sort": "added-desc",
      "riff_playlist_sort": "added-asc",
      "riff_blocked_tracks": json!([ { "id": "bl", "title": "Bloque" } ]).to_string(),
      "riff_blocked_artists": json!(["Blocked"]).to_string(),
      "riff_track_renames": json!({ "ytmusic:a": { "title": "Nouveau" } }).to_string(),
      "riff_track_trims": json!({ "ytmusic:a": { "start": 5, "end": 50 } }).to_string(),
      "riff_wave_skips": json!([ { "key": "k", "artist": "X", "t": 1 } ]).to_string(),
      "riff_mix_feedback": json!({ "ratingsByMix": {} }).to_string(),
      "riff_platform": "soundcloud",
      "riff_shuffle": "1",
      "riff_repeat": "1",
      "riff_volume": "0.5",
      "riff_muted": "1",
      "riff_crossfade": "6",
      "riff_audio_normalize": "1",
      "riff_adv_autoplay": "false",
      "riff_audio_quality": "high",
      "riff_my_wave_cache": json!({ "ts": 5, "tracks": [ { "id": "w" } ] }).to_string(),
      "riff_trending_cache": json!({ "ts": 6, "tracks": [ { "id": "t" } ] }).to_string(),
      "riff_deepl_api_key": "token-for-test"
    })
  }

  #[test]
  fn the_sidebar_width_is_imported_when_riff_has_saved_one() {
    let width = |value: &str| {
      let (_path, storage) =
        storage_of(&json!({ "riff_sidebar_default_wide_v2": "1", "riff_sidebar_width": value }));
      UserData::imported_from(&storage, NOW).sidebar_width
    };
    assert_eq!(width("84"), 84);
    assert_eq!(width("300"), 300);
    assert_eq!(width("9999"), 390);
    assert_eq!(width("rien"), 288);
    assert_eq!(width("NaN"), 288);
    let (_path, storage) = storage_of(&json!({ "riff_sidebar_width": "84" }));
    assert_eq!(
      UserData::imported_from(&storage, NOW).sidebar_width,
      288,
      "without Riff's flag: default width"
    );
  }

  #[test]
  fn an_old_data_file_gets_the_default_sidebar_width() {
    let data: UserData = serde_json::from_value(json!({})).unwrap();
    assert_eq!(data.sidebar_width, 288);
  }

  #[test]
  fn the_canonical_id_uses_the_id_then_the_url_then_the_text() {
    let by_id = Track {
      id: Some("a".into()),
      platform: Some("soundcloud".into()),
      ..Track::default()
    };
    assert_eq!(by_id.canonical_id("ytmusic"), "soundcloud:a");
    let by_url = Track {
      url: Some("u".into()),
      ..Track::default()
    };
    assert_eq!(by_url.canonical_id("ytmusic"), "ytmusic:u");
    let by_text = Track {
      title: Some(" T ".into()),
      artist: Some("A".into()),
      duration: Some(9.6),
      ..Track::default()
    };
    assert_eq!(by_text.canonical_id("ytmusic"), "ytmusic:t|a|10");
    assert!(by_id.is_same(&by_id.clone(), "ytmusic"));
    assert!(!by_id.is_same(&by_url, "ytmusic"));
  }

  const VIDEO: &str = "dQw4w9WgXcQ";

  fn on(platform: Option<&str>, id: &str) -> Track {
    Track {
      id: Some(id.into()),
      platform: platform.map(str::to_string),
      ..Track::default()
    }
  }

  #[test]
  fn youtube_and_ytmusic_share_one_identity_for_a_video_id() {
    let youtube = on(Some("youtube"), VIDEO);
    let ytmusic = on(Some("ytmusic"), VIDEO);
    assert!(youtube.is_same(&ytmusic, DEFAULT_PLATFORM));
    assert!(youtube.is_same(&ytmusic, "soundcloud"));
    assert_eq!(
      youtube.canonical_id("soundcloud"),
      format!("ytmusic:{VIDEO}")
    );
    assert_eq!(
      ytmusic.canonical_id(DEFAULT_PLATFORM),
      format!("ytmusic:{VIDEO}")
    );
    assert_eq!(youtube.platform.as_deref(), Some("youtube"));
  }

  #[test]
  fn a_track_without_platform_follows_the_default_platform() {
    let bare = on(None, VIDEO);
    assert_eq!(bare.canonical_id("youtube"), format!("ytmusic:{VIDEO}"));
    assert_eq!(bare.canonical_id("ytmusic"), format!("ytmusic:{VIDEO}"));
    assert_eq!(
      on(Some(""), VIDEO).canonical_id("youtube"),
      format!("ytmusic:{VIDEO}")
    );
    assert_eq!(
      bare.canonical_id("soundcloud"),
      format!("soundcloud:{VIDEO}")
    );
  }

  #[test]
  fn non_video_ids_keep_their_platform() {
    for id in ["cand_abc1234", "abcdefghij", "abcdefghijkl", "dQw4w9WgXc!"] {
      assert_eq!(
        on(Some("youtube"), id).canonical_id(DEFAULT_PLATFORM),
        format!("youtube:{id}")
      );
    }
    let by_url = Track {
      url: Some("https://youtu.be/x".into()),
      platform: Some("youtube".into()),
      ..Track::default()
    };
    assert_eq!(
      by_url.canonical_id(DEFAULT_PLATFORM),
      "youtube:https://youtu.be/x"
    );
    let by_text = Track {
      title: Some("T".into()),
      artist: Some("A".into()),
      duration: Some(10.0),
      platform: Some("youtube".into()),
      ..Track::default()
    };
    assert_eq!(by_text.canonical_id(DEFAULT_PLATFORM), "youtube:t|a|10");
  }

  #[test]
  fn local_and_soundcloud_identities_are_unchanged() {
    for platform in ["local", "soundcloud"] {
      let track = on(Some(platform), VIDEO);
      assert_eq!(
        track.canonical_id(DEFAULT_PLATFORM),
        format!("{platform}:{VIDEO}")
      );
      assert!(!track.is_same(&on(Some("ytmusic"), VIDEO), DEFAULT_PLATFORM));
    }
  }

  #[test]
  fn normalization_is_on_for_a_new_profile_only() {
    assert!(UserData::default().normalize);
    assert!(UserData::imported_from(&LegacyStorage::default(), NOW).normalize);
    let (_dir, riff) = storage_of(&json!({ "riff_volume": "0.5" }));
    assert!(!UserData::imported_from(&riff, NOW).normalize);
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    for (content, want) in [
      (json!({ "version": CURRENT_VERSION }), false),
      (
        json!({ "version": CURRENT_VERSION, "normalize": false }),
        false,
      ),
      (
        json!({ "version": CURRENT_VERSION, "normalize": true }),
        true,
      ),
    ] {
      fs::write(&path, content.to_string()).unwrap();
      assert_eq!(load(&path).normalize, want, "{content}");
    }
  }

  #[test]
  fn normalize_key_rewrites_only_youtube_video_keys() {
    use std::borrow::Cow;
    assert_eq!(
      normalize_key(&format!("youtube:{VIDEO}")),
      format!("ytmusic:{VIDEO}")
    );
    let kept = [
      format!("ytmusic:{VIDEO}"),
      "youtube:https://youtu.be/x".to_string(),
      "youtube:".to_string(),
      String::new(),
      format!("soundcloud:{VIDEO}"),
      "youtube:t|a|10".to_string(),
      VIDEO.to_string(),
    ];
    for key in &kept {
      assert!(
        matches!(normalize_key(key), Cow::Borrowed(same) if same == key),
        "{key}"
      );
    }
  }

  #[test]
  fn the_thumbnail_falls_back_on_the_youtube_id() {
    let track = Track {
      id: Some("dQw4w9WgXcQ".into()),
      ..Track::default()
    };
    assert_eq!(
      track.thumb_url().as_deref(),
      Some("https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg")
    );
    let cover = Track {
      cover: Some("c".into()),
      ..track.clone()
    };
    assert_eq!(cover.thumb_url().as_deref(), Some("c"));
    assert_eq!(
      Track {
        id: Some("alb_123_456".into()),
        ..Track::default()
      }
      .thumb_url(),
      None
    );
  }

  #[test]
  fn explicit_tracks_are_recognized() {
    let mut flagged = Track::default();
    flagged.extra.insert("isExplicit".into(), json!(true));
    assert!(flagged.is_explicit());
    assert!(
      Track {
        title: Some("Song (Explicit)".into()),
        ..Track::default()
      }
      .is_explicit()
    );
    let mut badge = Track::default();
    badge
      .extra
      .insert("badges".into(), json!([{ "label": "Explicit" }]));
    assert!(badge.is_explicit());
    assert!(
      !Track {
        title: Some("Song".into()),
        ..Track::default()
      }
      .is_explicit()
    );
  }

  #[test]
  fn favorites_keep_their_fields_and_unknown_ones() {
    let (_, storage) = storage_of(&fixture());
    let data = UserData::imported_from(&storage, NOW);
    assert_eq!(data.favorites.len(), 2);
    let first = &data.favorites[0];
    assert_eq!(first.id.as_deref(), Some("a"));
    assert_eq!(first.duration, Some(200.0));
    assert_eq!(first.added_at, Some(111));
    assert_eq!(first.extra.get("videoFoo"), Some(&json!({ "bar": [1, 2] })));
    assert_eq!(data.favorites[1].id.as_deref(), Some("42"));
  }

  #[test]
  fn missing_added_at_is_backfilled_like_riff() {
    let (_, storage) = storage_of(&fixture());
    let data = UserData::imported_from(&storage, NOW);
    assert_eq!(data.favorites[1].added_at, Some(NOW - 1000));
    let tracks = &data.playlists[0].tracks;
    assert_eq!(tracks[0].added_at, Some(NOW - 2000));
    assert_eq!(tracks[1].added_at, Some(5));
  }

  #[test]
  fn every_listed_key_is_imported() {
    let (_, storage) = storage_of(&fixture());
    let data = UserData::imported_from(&storage, NOW);
    assert_eq!(data.playlists[0].name.as_deref(), Some("My list"));
    assert_eq!(data.playlists[0].extra.get("couleur"), Some(&json!("blue")));
    assert_eq!(data.history[0].played_at, Some(99));
    assert_eq!(
      data.local_files[0].extra.get("trackNumber"),
      Some(&json!(3))
    );
    assert_eq!(data.removed_local_paths, ["D:\\m\\z.mp3"]);
    assert_eq!(data.saved_albums[0].track_count, Some(9.0));
    assert_eq!(data.favorite_artists[0].name, "Simple name");
    assert_eq!(data.favorite_artists[1].fans, Some(12.0));
    assert_eq!(data.favorite_artists[1].extra.get("plays"), Some(&json!(3)));
    assert_eq!(data.unfollowed_artists, ["Parti"]);
    assert_eq!(data.search_history[0].key.as_deref(), Some("q:un"));
    assert_eq!(
      data.daily_mixes.as_ref().unwrap().mixes[0].tracks[0]
        .id
        .as_deref(),
      Some("m")
    );
    // Removed features: kept as they are, for the next export.
    assert_eq!(
      data.extra["pinnedTracks"],
      json!({ "favorites": ["ytmusic:a"] })
    );
    assert_eq!(data.extra["sidebarPinnedTracks"][0]["id"], json!("p"));
    assert_eq!(data.sidebar_order, ["queue", "favorites"]);
    assert_eq!(data.favorites_sort, SortMode::AddedDesc);
    assert_eq!(data.playlist_sort, SortMode::AddedAsc);
    assert_eq!(data.blocked_tracks[0].id.as_deref(), Some("bl"));
    assert_eq!(data.blocked_artists, ["Blocked"]);
    assert!(data.track_renames.contains_key("ytmusic:a"));
    assert!(data.track_trims.contains_key("ytmusic:a"));
    assert!(data.wave_skips.is_empty(), "inherited bans are purged");
    assert!(data.mix_feedback.contains_key("ratingsByMix"));
    assert_eq!(data.platform, "soundcloud");
    assert!(data.shuffle && data.repeat && data.muted && data.normalize);
    assert_eq!(data.volume, 0.5);
    assert_eq!(data.crossfade, 6);
    assert_eq!(
      data.sidebar_width, 288,
      "without riff_sidebar_default_wide_v2: default width"
    );
    assert!(!data.autoplay);
    assert_eq!(data.audio_quality, "high");
    assert_eq!(data.trending_cache.as_ref().unwrap().ts, Some(6));
  }

  #[test]
  fn the_manual_order_is_kept() {
    let (_, storage) = storage_of(&json!({
      "devsize_favorites": json!([ { "id": "z", "addedAt": 1 }, { "id": "a", "addedAt": 3 }, { "id": "m", "addedAt": 2 } ]).to_string()
    }));
    let ids: Vec<_> = UserData::imported_from(&storage, NOW)
      .favorites
      .iter()
      .map(|t| t.id.clone().unwrap())
      .collect();
    assert_eq!(ids, ["z", "a", "m"]);
  }

  #[test]
  fn local_files_fall_back_on_the_older_keys() {
    let (_, storage) =
      storage_of(&json!({ "riff_local_files": json!([ { "id": "r" } ]).to_string() }));
    assert_eq!(
      UserData::imported_from(&storage, NOW).local_files[0]
        .id
        .as_deref(),
      Some("r")
    );
    let (_, storage) =
      storage_of(&json!({ "devsize_local_tracks": json!([ { "id": "d" } ]).to_string() }));
    assert_eq!(
      UserData::imported_from(&storage, NOW).local_files[0]
        .id
        .as_deref(),
      Some("d")
    );
  }

  /// A sort written by a later version: this one falls back to the manual order and keeps everything else.
  #[test]
  fn an_unknown_sort_loses_neither_playlists_nor_settings() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    let original = json!({
      "version": CURRENT_VERSION,
      "playlists": [ { "id": "p", "name": "Mine", "tracks": [ { "id": "b" }, { "id": "a" } ] } ],
      "favorites": [ { "id": "c" } ],
      "volume": 0.3,
      "crossfade": 5,
      "playlistSort": "bpm-asc",
      "favoritesSort": [ 1 ]
    });
    fs::write(&path, original.to_string()).unwrap();
    let data = load(&path);
    assert_eq!(data.playlist_sort, SortMode::Manual);
    assert_eq!(data.favorites_sort, SortMode::Manual);
    assert_eq!(data.playlists.len(), 1);
    let ids: Vec<_> = data.playlists[0]
      .tracks
      .iter()
      .map(|t| t.id.as_deref())
      .collect();
    assert_eq!(ids, [Some("b"), Some("a")]);
    assert_eq!(data.favorites.len(), 1);
    assert_eq!(data.volume, 0.3);
    assert_eq!(data.crossfade, 5);
  }

  #[test]
  fn a_corrupt_value_keeps_the_default_without_panic() {
    let (_, storage) = storage_of(&json!({
      "devsize_favorites": "{ pas du json",
      "devsize_playlists": "12",
      "devsize_history": "[1, \"x\", { \"id\": \"garde\" }]",
      "riff_volume": "beaucoup",
      "riff_crossfade": "-3",
      "riff_favorites_sort": "not a sort",
      "riff_daily_mixes": "[]",
      "riff_platform": 12
    }));
    let data = UserData::imported_from(&storage, NOW);
    assert!(data.favorites.is_empty());
    assert!(data.playlists.is_empty());
    assert_eq!(data.history.len(), 1);
    assert_eq!(data.volume, DEFAULT_VOLUME);
    assert_eq!(data.crossfade, 0);
    assert_eq!(data.sidebar_width, 288);
    assert_eq!(data.favorites_sort, SortMode::Manual);
    assert_eq!(data.platform, DEFAULT_PLATFORM);
  }

  #[test]
  fn the_old_youtube_platform_becomes_youtube_music() {
    let (_, storage) = storage_of(&json!({ "riff_platform": "youtube" }));
    assert_eq!(
      UserData::imported_from(&storage, NOW).platform,
      DEFAULT_PLATFORM
    );
  }

  #[test]
  fn an_empty_store_gives_the_defaults() {
    assert_eq!(
      UserData::imported_from(&LegacyStorage::default(), NOW),
      UserData::default()
    );
  }

  #[test]
  fn a_round_trip_loses_nothing() {
    let (dir, storage) = storage_of(&fixture());
    let path = dir.join(FILE_NAME);
    let data = UserData::imported_from(&storage, NOW);
    data.save(&path).unwrap();
    let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(raw["favorites"][0]["duration"], json!(200));
    assert_eq!(raw["favorites"][0]["videoFoo"], json!({ "bar": [1, 2] }));
    assert_eq!(raw["savedAlbums"][0]["type"], json!("Album"));
    assert_eq!(
      UserData::load_or_import(&path, &LegacyStorage::default(), NOW),
      data
    );
  }

  #[test]
  fn first_launch_imports_writes_and_never_touches_the_store() {
    let (dir, storage) = storage_of(&fixture());
    let store = dir.join("storage.json");
    let before = (
      fs::read(&store).unwrap(),
      fs::metadata(&store).unwrap().modified().unwrap(),
    );
    let path = dir.join(FILE_NAME);
    let data = UserData::load_or_import(&path, &storage, NOW);
    assert_eq!(data.favorites.len(), 2);
    let written = fs::read_to_string(&path).unwrap();
    assert!(written.contains("My list"));
    assert!(!written.contains("token-for-test"));
    assert_eq!(leftover_tmp(&dir), 0);
    assert_eq!(
      before,
      (
        fs::read(&store).unwrap(),
        fs::metadata(&store).unwrap().modified().unwrap()
      )
    );
  }

  /// `medium` gave the same stream as `high`: it and any value that is not `low` become the best.
  #[test]
  fn an_old_quality_becomes_one_of_the_two() {
    for (old, read) in [
      (json!("low"), "low"),
      (json!("medium"), "high"),
      (json!("max"), "high"),
      (json!("high"), "high"),
      (json!(""), "high"),
      (json!("ultra"), "high"),
      (json!(3), "high"),
      (Value::Null, "high"),
    ] {
      let map = json!({ "version": CURRENT_VERSION, "audioQuality": old });
      let dir = temp_dir();
      let path = dir.join(FILE_NAME);
      fs::write(&path, map.to_string()).unwrap();
      let loaded = UserData::load_or_import(&path, &LegacyStorage::default(), NOW);
      let restored = UserData::from_backup(map.as_object().unwrap().clone());
      let (_dir, storage) = storage_of(&json!({ "riff_audio_quality": old }));
      let imported = UserData::imported_from(&storage, NOW);
      for data in [loaded, restored, imported] {
        assert_eq!(data.audio_quality, read, "{old}");
        assert_eq!(data.to_legacy_entries()["riff_audio_quality"], json!(read));
      }
    }
  }

  #[test]
  fn the_import_only_happens_once() {
    let (dir, storage) = storage_of(&fixture());
    let path = dir.join(FILE_NAME);
    let mut data = UserData::load_or_import(&path, &storage, NOW);
    data.favorites.clear();
    data.save(&path).unwrap();
    assert!(
      UserData::load_or_import(&path, &storage, NOW)
        .favorites
        .is_empty()
    );
  }

  #[test]
  fn a_corrupt_file_is_kept_aside_and_the_store_is_imported_again() {
    let (dir, storage) = storage_of(&fixture());
    let path = dir.join(FILE_NAME);
    fs::write(&path, "{ pas du json").unwrap();
    let data = UserData::load_or_import(&path, &storage, NOW);
    assert_eq!(data.favorites.len(), 2);
    let aside = corrupt_copies(&path);
    assert_eq!(aside.len(), 1);
    assert_eq!(fs::read_to_string(&aside[0]).unwrap(), "{ pas du json");
  }

  #[test]
  fn an_invalid_element_or_key_is_dropped_alone_and_a_copy_is_kept() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    let original = r#"{"favorites":[{"id":"a","title":"A"},42,{"id":"b","title":"B"}],"volume":"0.8","muted":true}"#;
    fs::write(&path, original).unwrap();
    let data = UserData::load_or_import(&path, &LegacyStorage::default(), NOW);
    let ids: Vec<_> = data
      .favorites
      .iter()
      .filter_map(|t| t.id.as_deref())
      .collect();
    assert_eq!(ids, ["a", "b"]);
    assert!(data.muted);
    assert_eq!(data.volume, DEFAULT_VOLUME);
    let copies = corrupt_copies(&path);
    assert_eq!(copies.len(), 1);
    assert_eq!(fs::read_to_string(&copies[0]).unwrap(), original);
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    data.save(&path).unwrap();
    assert_ne!(fs::read_to_string(&path).unwrap(), original);
  }

  #[test]
  fn a_dropped_list_element_alone_keeps_a_copy_before_any_rewrite() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    let original = r#"{"favorites":[{"id":"a","title":"A"},42]}"#;
    fs::write(&path, original).unwrap();
    let data = UserData::load_or_import(&path, &LegacyStorage::default(), NOW);
    let ids: Vec<_> = data
      .favorites
      .iter()
      .filter_map(|t| t.id.as_deref())
      .collect();
    assert_eq!(ids, ["a"]);
    let copies = corrupt_copies(&path);
    assert_eq!(copies.len(), 1);
    assert_eq!(fs::read_to_string(&copies[0]).unwrap(), original);
  }

  #[test]
  fn a_list_key_that_is_not_an_array_keeps_a_copy() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    let original = r#"{"favorites":{},"muted":true}"#;
    fs::write(&path, original).unwrap();
    let data = UserData::load_or_import(&path, &LegacyStorage::default(), NOW);
    assert!(data.favorites.is_empty());
    assert!(data.muted);
    assert_eq!(corrupt_copies(&path).len(), 1);
  }

  #[test]
  fn a_valid_list_or_a_null_list_keeps_no_copy() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    fs::write(
      &path,
      r#"{"favorites":[{"id":"a","title":"A"}],"history":null}"#,
    )
    .unwrap();
    let _ = UserData::load_or_import(&path, &LegacyStorage::default(), NOW);
    assert!(corrupt_copies(&path).is_empty());
  }

  #[test]
  fn a_failed_copy_locks_the_file_for_the_session() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    let original = r#"{"favorites":[{"id":"a","title":"A"},42]}"#;
    fs::write(&path, original).unwrap();
    // Every `.corrupt-` name is taken: the copy cannot be made.
    let base = format!("{FILE_NAME}.corrupt-{NOW}");
    fs::write(dir.join(&base), "x").unwrap();
    for n in 1..=1000 {
      fs::write(dir.join(format!("{base}-{n}")), "x").unwrap();
    }
    let data = UserData::load_or_import(&path, &LegacyStorage::default(), NOW);
    assert_eq!(data.favorites.len(), 1);
    data.save(&path).unwrap();
    data.save_final(&path).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
  }

  #[test]
  fn an_unknown_key_survives_a_load_and_a_save() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    fs::write(&path, r#"{"futureKey":{"a":[1,2]},"muted":true}"#).unwrap();
    let data = UserData::load_or_import(&path, &LegacyStorage::default(), NOW);
    assert_eq!(data.extra["futureKey"], json!({ "a": [1, 2] }));
    assert!(corrupt_copies(&path).is_empty());
    data.save(&path).unwrap();
    let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(raw["futureKey"], json!({ "a": [1, 2] }));
    assert_eq!(raw["muted"], json!(true));
    assert_eq!(raw["version"], json!(CURRENT_VERSION));
  }

  #[test]
  fn a_file_of_a_newer_version_is_backed_up_once_and_loaded() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    let original = r#"{"version":99,"muted":true,"futureKey":3}"#;
    fs::write(&path, original).unwrap();
    let data = UserData::load_or_import(&path, &LegacyStorage::default(), NOW);
    let backup = dir.join("user-data.json.v99.bak");
    assert_eq!(fs::read_to_string(&backup).unwrap(), original);
    assert!(data.muted);
    assert_eq!(data.extra["futureKey"], json!(3));
    assert_eq!(data.version, CURRENT_VERSION);
    data.save(&path).unwrap();
    let _ = UserData::load_or_import(&path, &LegacyStorage::default(), NOW);
    assert_eq!(fs::read_to_string(&backup).unwrap(), original);
  }

  /// Two likes of one video, one per platform, a rename under the old key and inherited bans.
  fn version_1_body() -> Map<String, Value> {
    let Value::Object(body) = json!({
      "favorites": [
        { "id": VIDEO, "platform": "youtube", "title": "Liked in search", "addedAt": 2 },
        { "id": VIDEO, "platform": "ytmusic", "addedAt": 1, "riff_rs_like_source": "youtube" },
      ],
      "trackRenames": { format!("youtube:{VIDEO}"): { "title": "Renamed" } },
      "waveSkips": [ { "key": "skipped", "artist": "Skipped", "t": 1 } ],
      "mixFeedback": { "dislikedArtists": ["Mix artist"], "dislikedTracks": [ { "key": "chosen" } ] },
      "muted": true,
    }) else {
      unreachable!()
    };
    body
  }

  fn load(path: &Path) -> UserData {
    UserData::load_or_import(path, &LegacyStorage::default(), NOW)
  }

  #[test]
  fn a_version_1_file_is_migrated_once_with_a_backup() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    let mut body = version_1_body();
    body.insert("version".into(), json!(1));
    let original = Value::Object(body).to_string();
    fs::write(&path, &original).unwrap();
    let data = load(&path);
    assert_eq!(data.favorites.len(), 1);
    assert_eq!(data.favorites[0].like_source, None);
    assert_eq!(data.favorites[0].added_at, Some(1));
    assert!(data.track_renames.contains_key(&format!("ytmusic:{VIDEO}")));
    assert!(data.wave_skips.is_empty());
    assert!(!data.mix_feedback.contains_key("dislikedArtists"));
    assert!(!data.mix_feedback.contains_key("dislikedTracks"));
    let backup = dir.join("user-data.json.v1.bak");
    assert_eq!(fs::read_to_string(&backup).unwrap(), original);
    data.save(&path).unwrap();
    let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(raw["version"], json!(CURRENT_VERSION));
    // Once: a duplicate written after the migration is no longer merged.
    let mut again = load(&path);
    again.favorites.push(on(Some("youtube"), VIDEO));
    let skipped = Track {
      artist: Some("A".into()),
      title: Some("T".into()),
      ..on(Some("ytmusic"), VIDEO)
    };
    again.record_wave_skip(&skipped, NOW);
    again.save(&path).unwrap();
    let reloaded = load(&path);
    assert_eq!(reloaded.favorites.len(), 2);
    assert_eq!(reloaded.wave_skips.len(), 1);
    assert_eq!(fs::read_to_string(&backup).unwrap(), original);
    assert!(corrupt_copies(&path).is_empty());
  }

  #[test]
  fn a_file_without_version_is_migrated_like_version_1() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    let original = Value::Object(version_1_body()).to_string();
    fs::write(&path, &original).unwrap();
    let data = load(&path);
    assert_eq!(data.favorites.len(), 1);
    assert_eq!(
      fs::read_to_string(dir.join("user-data.json.v1.bak")).unwrap(),
      original
    );
  }

  #[test]
  fn a_downgrade_then_upgrade_keeps_a_second_backup() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    let first = Value::Object(version_1_body()).to_string();
    fs::write(&path, &first).unwrap();
    load(&path).save(&path).unwrap();
    let mut body = version_1_body();
    body.insert("version".into(), json!(1));
    body.insert("volume".into(), json!(0.25));
    let second = Value::Object(body).to_string();
    fs::write(&path, &second).unwrap();
    assert_eq!(load(&path).favorites.len(), 1);
    assert_eq!(
      fs::read_to_string(dir.join("user-data.json.v1.bak")).unwrap(),
      first
    );
    assert_eq!(
      fs::read_to_string(dir.join("user-data.json.v1.1.bak")).unwrap(),
      second
    );
    // Same bytes again: no third copy.
    fs::write(&path, &second).unwrap();
    load(&path);
    assert!(!dir.join("user-data.json.v1.2.bak").exists());
  }

  #[test]
  fn a_version_1_file_without_youtube_keys_keeps_no_backup() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    fs::write(
      &path,
      json!({ "version": 1, "favorites": [ { "id": VIDEO, "platform": "ytmusic" } ] }).to_string(),
    )
    .unwrap();
    assert_eq!(load(&path).favorites.len(), 1);
    assert!(!dir.join("user-data.json.v1.bak").exists());
  }

  #[test]
  fn a_future_file_is_neither_migrated_nor_purged() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    let mut body = version_1_body();
    body.insert("version".into(), json!(99));
    fs::write(&path, Value::Object(body).to_string()).unwrap();
    let data = load(&path);
    assert_eq!(data.favorites.len(), 2);
    assert_eq!(data.wave_skips.len(), 1);
    assert!(data.mix_feedback.contains_key("dislikedArtists"));
    assert!(data.track_renames.contains_key(&format!("youtube:{VIDEO}")));
    assert!(dir.join("user-data.json.v99.bak").exists());
    assert!(!dir.join("user-data.json.v1.bak").exists());
  }

  #[test]
  fn a_damaged_version_1_file_migrates_without_losing_other_keys() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    let mut body = version_1_body();
    body.insert("version".into(), json!(1));
    body.insert("volume".into(), json!("loud"));
    body.insert("futureKey".into(), json!({ "a": [1] }));
    if let Some(Value::Array(favorites)) = body.get_mut("favorites") {
      favorites.insert(1, json!(42));
    }
    let original = Value::Object(body).to_string();
    fs::write(&path, &original).unwrap();
    let data = load(&path);
    assert_eq!(data.favorites.len(), 1);
    assert!(data.muted);
    assert_eq!(data.volume, DEFAULT_VOLUME);
    assert_eq!(data.extra["futureKey"], json!({ "a": [1] }));
    let copies = corrupt_copies(&path);
    assert_eq!(copies.len(), 1);
    assert_eq!(fs::read_to_string(&copies[0]).unwrap(), original);
    assert_eq!(
      fs::read_to_string(dir.join("user-data.json.v1.bak")).unwrap(),
      original
    );
  }

  /// Tracks pinned, renamed or given a cover and a banner by an older version: the file opens, and everything is still
  /// in it after a save, a second launch, and an export read back.
  #[test]
  fn pins_and_renames_of_an_older_version_are_never_lost() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    let pins = json!({ "favorites": ["ytmusic:a"], "pl:p": ["ytmusic:b"] });
    let side = json!([{ "id": "a", "title": "Pinned", "platform": "ytmusic", "odd": 1 }]);
    let renames = json!({ "ytmusic:a": { "title": "My name", "artist": "Me", "updatedAt": 5 } });
    let old = json!({
      "version": CURRENT_VERSION,
      "favorites": [{ "id": "a", "title": "My name", "artist": "Me", "platform": "ytmusic" }],
      "playlists": [{ "id": "p", "name": "P", "tracks": [{ "id": "b", "platform": "ytmusic" }] }],
      "pinnedTracks": pins,
      "sidebarPinnedTracks": side,
      "trackRenames": renames,
    });
    fs::write(&path, old.to_string()).unwrap();
    for launch in 0..2 {
      let mut data = load(&path);
      assert_eq!(data.favorites[0].title.as_deref(), Some("My name"));
      let mut found = Track {
        id: Some("a".into()),
        title: Some("Its first name".into()),
        ..Track::default()
      };
      data.apply_rename(&mut found);
      assert_eq!(found.title.as_deref(), Some("My name"));
      // Deleting a playlist erases none of it either.
      data.volume = 0.3;
      data.save(&path).unwrap();
      let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
      for (key, kept) in [
        ("pinnedTracks", &pins),
        ("sidebarPinnedTracks", &side),
        ("trackRenames", &renames),
      ] {
        assert_eq!(&saved[key], kept, "{key}, launch {launch}");
      }
      assert!(corrupt_copies(&path).is_empty(), "nothing set aside");
    }
    let exported = load(&path).to_legacy_entries();
    let (_, storage) = storage_of(&Value::Object(exported));
    let back = UserData::imported_from(&storage, NOW);
    assert_eq!(back.extra["pinnedTracks"], pins);
    assert_eq!(back.extra["sidebarPinnedTracks"], side);
    assert_eq!(Value::Object(back.track_renames), renames);
  }

  #[test]
  fn a_riff_import_merges_the_youtube_duplicates() {
    let (_, storage) = storage_of(&json!({
      "devsize_favorites": json!([
        { "id": VIDEO, "platform": "youtube", "addedAt": 5 },
        { "id": VIDEO, "platform": "ytmusic", "addedAt": 3 },
      ]).to_string(),
    }));
    let data = UserData::imported_from(&storage, NOW);
    assert_eq!(data.favorites.len(), 1);
    assert_eq!(data.favorites[0].added_at, Some(3));
  }

  #[test]
  fn an_older_snapshot_never_replaces_a_newer_one_and_the_closing_write_is_last() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    let store = Store::for_path(&path);
    let (first, second) = (store.generation(), store.generation());
    let with_volume = |volume| UserData {
      volume,
      ..UserData::default()
    };
    with_volume(0.2)
      .save_with_generation(&path, second)
      .unwrap();
    with_volume(0.9).save_with_generation(&path, first).unwrap();
    let read =
      |path: &Path| -> UserData { serde_json::from_slice(&fs::read(path).unwrap()).unwrap() };
    assert_eq!(read(&path).volume, 0.2);
    with_volume(0.5).save_final(&path).unwrap();
    with_volume(0.7).save(&path).unwrap();
    assert_eq!(read(&path).volume, 0.5);
  }

  #[test]
  fn the_liked_name_description_and_cover_survive_a_save_and_a_reload() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    let data = UserData {
      liked_name: Some("Mes coups de coeur".to_string()),
      liked_description: Some("Songs I like".to_string()),
      liked_cover: Some("C:/images/affiche.png".to_string()),
      ..UserData::default()
    };
    data.save(&path).unwrap();
    let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(raw["riff_rs_liked_name"], json!("Mes coups de coeur"));
    assert_eq!(raw["riff_rs_liked_description"], json!("Songs I like"));
    assert_eq!(raw["riff_rs_liked_cover"], json!("C:/images/affiche.png"));
    let loaded = UserData::load_or_import(&path, &LegacyStorage::default(), NOW);
    assert_eq!(loaded, data);
    assert_eq!(loaded.liked_custom_name(), Some("Mes coups de coeur"));
    assert_eq!(loaded.liked_custom_cover(), Some("C:/images/affiche.png"));
  }

  #[test]
  fn without_a_custom_liked_name_the_fallback_applies_and_nothing_is_written() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    let mut data = UserData::default();
    assert_eq!(data.liked_custom_name(), None);
    data.save(&path).unwrap();
    let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert!(raw.get("riff_rs_liked_name").is_none());
    assert!(raw.get("riff_rs_liked_cover").is_none());
    // An empty or blank name (cleared field) also gives the fallback label.
    data.liked_name = Some(String::new());
    assert_eq!(data.liked_custom_name(), None);
    data.liked_name = Some("   ".to_string());
    assert_eq!(data.liked_custom_name(), None);
    data.liked_cover = Some(" ".to_string());
    assert_eq!(data.liked_custom_cover(), None);
  }

  #[test]
  fn a_file_without_the_liked_keys_and_the_riff_import_keep_the_defaults() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    fs::write(&path, r#"{"favorites":[{"id":"a"}]}"#).unwrap();
    let loaded = UserData::load_or_import(&path, &LegacyStorage::default(), NOW);
    assert_eq!(loaded.favorites.len(), 1);
    assert_eq!(loaded.liked_name, None);
    let (_, storage) = storage_of(&fixture());
    let imported = UserData::imported_from(&storage, NOW);
    assert_eq!(imported.liked_name, None);
    assert_eq!(imported.liked_description, None);
    assert_eq!(imported.liked_cover, None);
    let exported = imported.to_legacy_entries();
    assert!(exported.keys().all(|key| !key.starts_with("riff_rs_")));
  }

  #[test]
  fn the_offline_lists_survive_a_reload_and_are_omitted_when_empty() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    let data = UserData {
      offline_lists: vec!["favorites".to_string(), "pl:abc".to_string()],
      ..UserData::default()
    };
    let raw = serde_json::to_value(&data).unwrap();
    assert_eq!(raw["offlineLists"], json!(["favorites", "pl:abc"]));
    let raw = serde_json::to_value(UserData::default()).unwrap();
    assert!(raw.get("offlineLists").is_none());
    fs::write(&path, r#"{"offlineLists":["pl:a",3,null]}"#).unwrap();
    let loaded = UserData::load_or_import(&path, &LegacyStorage::default(), NOW);
    assert_eq!(loaded.offline_lists, ["pl:a"]);
  }

  #[test]
  fn the_shuffle_lists_survive_a_save_and_a_reload_and_stay_out_of_the_riff_export() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    let data = UserData {
      shuffle_lists: vec!["favorites".to_string(), "pl:abc".to_string()],
      ..UserData::default()
    };
    data.save(&path).unwrap();
    let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(raw["riff_rs_shuffle_lists"], json!(["favorites", "pl:abc"]));
    let loaded = UserData::load_or_import(&path, &LegacyStorage::default(), NOW);
    assert_eq!(loaded, data);
    assert!(
      data
        .to_legacy_entries()
        .keys()
        .all(|key| !key.starts_with("riff_rs_"))
    );
  }

  #[test]
  fn an_empty_shuffle_set_is_not_written_and_a_bad_value_is_ignored() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    UserData::default().save(&path).unwrap();
    let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert!(raw.get("riff_rs_shuffle_lists").is_none());
    fs::write(&path, r#"{"riff_rs_shuffle_lists":["pl:a",3,null]}"#).unwrap();
    let loaded = UserData::load_or_import(&path, &LegacyStorage::default(), NOW);
    assert_eq!(loaded.shuffle_lists, ["pl:a"]);
    fs::write(&path, r#"{"riff_rs_shuffle_lists":"oops"}"#).unwrap();
    let loaded = UserData::load_or_import(&path, &LegacyStorage::default(), NOW);
    assert!(loaded.shuffle_lists.is_empty());
  }

  #[test]
  fn the_like_marker_and_the_sync_state_survive_a_save_and_a_reload() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    let mut data = UserData::default();
    data.favorites.push(Track {
      id: Some("a".into()),
      like_source: Some("youtube".into()),
      ..Track::default()
    });
    data.favorites.push(Track {
      id: Some("b".into()),
      ..Track::default()
    });
    data.ytm_sync = YtmSync {
      last_ok_ms: 5,
      last_attempt_ms: 6,
      state: YtmSyncState::Expired,
      account: "0123456789abcdef".into(),
      suppressed: vec!["s".into()],
      pending_removal: vec!["p".into()],
      recent: vec![RecentRating {
        id: "r".into(),
        liked: true,
        at: 5,
      }],
      home: YtmHome::default(),
    };
    data.save(&path).unwrap();
    let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(raw["favorites"][0]["riff_rs_like_source"], json!("youtube"));
    assert!(raw["favorites"][1].get("riff_rs_like_source").is_none());
    assert_eq!(raw["riff_rs_ytm_sync"]["state"], json!("expired"));
    assert_eq!(raw["riff_rs_ytm_sync"]["suppressed"], json!(["s"]));
    let loaded = UserData::load_or_import(&path, &LegacyStorage::default(), NOW);
    assert_eq!(loaded, data);
    assert!(
      data
        .to_legacy_entries()
        .keys()
        .all(|key| !key.starts_with("riff_rs_"))
    );
  }

  #[test]
  fn a_file_without_the_sync_fields_loads_with_defaults_and_writes_none() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    fs::write(
      &path,
      r#"{"favorites":[{"id":"a","title":"T"}],"volume":0.3}"#,
    )
    .unwrap();
    let loaded = UserData::load_or_import(&path, &LegacyStorage::default(), NOW);
    assert_eq!(loaded.favorites[0].like_source, None);
    assert_eq!(loaded.ytm_sync, YtmSync::default());
    assert_eq!(loaded.ytm_sync.state, YtmSyncState::Ok);
    loaded.save(&path).unwrap();
    let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert!(raw.get("riff_rs_ytm_sync").is_none());
    assert!(raw["favorites"][0].get("riff_rs_like_source").is_none());
  }

  #[test]
  fn a_former_wave_cache_is_ignored_and_the_rest_kept() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    fs::write(
      &path,
      r#"{"waveCache":{"ts":"bad","tracks":5},"favorites":[{"id":"a"}],"songMixes":{"day":"2027-01-01","tracks":[{"id":"s"}]}}"#,
    )
    .unwrap();
    let loaded = UserData::load_or_import(&path, &LegacyStorage::default(), NOW);
    assert_eq!(loaded.favorites.len(), 1);
    let mixes = loaded.song_mixes.as_ref().unwrap();
    assert_eq!(mixes.tracks.len(), 1);
    assert!(mixes.because.is_empty());
    loaded.save(&path).unwrap();
    let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert!(raw["songMixes"].get("because").is_none());
  }

  #[test]
  fn the_reasons_of_the_row_are_bounded_by_its_songs() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    let tracks: Vec<Value> = (0..40).map(|n| json!({ "id": format!("s{n}") })).collect();
    let mut because: Map<String, Value> = (0..40)
      .map(|n| (format!("s{n}"), json!("Justice")))
      .collect();
    because.insert("s1".to_string(), json!(7));
    because.insert("elsewhere".to_string(), json!("Nobody"));
    let file = json!({ "songMixes": { "tracks": tracks, "because": because } });
    fs::write(&path, file.to_string()).unwrap();
    let loaded = UserData::load_or_import(&path, &LegacyStorage::default(), NOW);
    let mixes = loaded.song_mixes.unwrap();
    assert_eq!(mixes.tracks.len(), SONG_MIX_MAX);
    assert_eq!(mixes.because.len(), SONG_MIX_MAX - 1);
    for bad in ["5", "[\"a\"]", "null"] {
      fs::write(
        &path,
        format!(r#"{{"songMixes":{{"tracks":[{{"id":"s"}}],"because":{bad}}}}}"#),
      )
      .unwrap();
      let loaded = UserData::load_or_import(&path, &LegacyStorage::default(), NOW);
      assert_eq!(loaded.song_mixes.unwrap().tracks.len(), 1, "{bad}");
    }
  }

  #[test]
  fn a_hostile_list_of_chosen_artists_loses_nothing_else() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    let artist = |n: u32| json!({ "ytmId": format!("UCstarter{n:015}"), "name": format!("Artist {n}"), "avatar": 4 });
    let mut list = vec![
      json!({ "ytmId": "nope", "name": "Bad id" }),
      json!({ "ytmId": "UCstarter000000000000099", "name": "   " }),
      json!({ "ytmId": 7, "name": "Number" }),
      json!("text"),
      artist(1),
      artist(1),
    ];
    list.extend((2..12).map(artist));
    let file = json!({ "favorites": [{ "id": "a" }], "starterArtists": list });
    fs::write(&path, file.to_string()).unwrap();
    let loaded = UserData::load_or_import(&path, &LegacyStorage::default(), NOW);
    assert_eq!(loaded.favorites.len(), 1);
    let names: Vec<&str> = loaded
      .starter_artists
      .iter()
      .map(|artist| artist.name.as_str())
      .collect();
    assert_eq!(names, ["Artist 1", "Artist 2", "Artist 3"]);
    assert_eq!(corrupt_copies(&path).len(), 1, "a copy of what was dropped");
    loaded.save(&path).unwrap();
    let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(
      raw["starterArtists"][0]["ytmId"],
      "UCstarter000000000000001"
    );

    for bad in ["5", "\"text\"", "null", "[]"] {
      fs::write(
        &path,
        format!(r#"{{"favorites":[{{"id":"a"}}],"starterArtists":{bad}}}"#),
      )
      .unwrap();
      let loaded = UserData::load_or_import(&path, &LegacyStorage::default(), NOW);
      assert_eq!(loaded.favorites.len(), 1, "{bad}");
      assert!(loaded.starter_artists.is_empty(), "{bad}");
      loaded.save(&path).unwrap();
      let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
      assert!(raw.get("starterArtists").is_none(), "{bad}");
    }
  }

  #[test]
  fn a_damaged_sync_state_falls_back_without_losing_the_rest() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    for bad in [
      r#""oops""#,
      r#"{"state":"gone"}"#,
      r#"{"suppressed":"x","lastOkMs":"y"}"#,
      "null",
      "7",
    ] {
      fs::write(
        &path,
        format!(r#"{{"volume":0.3,"favorites":[{{"id":"a"}}],"riff_rs_ytm_sync":{bad}}}"#),
      )
      .unwrap();
      let loaded = UserData::load_or_import(&path, &LegacyStorage::default(), NOW);
      assert_eq!(loaded.favorites.len(), 1, "{bad}");
      assert!((loaded.volume - 0.3).abs() < 1e-6, "{bad}");
      assert_eq!(loaded.ytm_sync.state, YtmSyncState::Ok, "{bad}");
    }
    fs::write(
      &path,
      r#"{"riff_rs_ytm_sync":{"suppressed":["a",3,null],"pendingRemoval":"x","account":"k"}}"#,
    )
    .unwrap();
    let loaded = UserData::load_or_import(&path, &LegacyStorage::default(), NOW);
    assert_eq!(loaded.ytm_sync.suppressed, ["a"]);
    assert!(loaded.ytm_sync.pending_removal.is_empty());
    assert_eq!(loaded.ytm_sync.account, "k");
  }

  #[test]
  fn a_track_round_trips_with_and_without_the_marker() {
    let marked: Track =
      serde_json::from_value(json!({ "id": "a", "riff_rs_like_source": "youtube", "x": 1 }))
        .unwrap();
    assert_eq!(marked.like_source.as_deref(), Some("youtube"));
    assert!(marked.extra.get("riff_rs_like_source").is_none());
    let again: Track = serde_json::from_value(serde_json::to_value(&marked).unwrap()).unwrap();
    assert_eq!(again, marked);
    let plain: Track = serde_json::from_value(json!({ "id": "a" })).unwrap();
    assert_eq!(plain.like_source, None);
    assert!(
      serde_json::to_value(&plain)
        .unwrap()
        .get("riff_rs_like_source")
        .is_none()
    );
  }

  #[test]
  fn a_damaged_like_marker_does_not_set_the_file_aside() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    fs::write(
      &path,
      r#"{"favorites":[{"id":"a","riff_rs_like_source":{}},{"id":"b","riff_rs_like_source":[1]},{"id":"c"}]}"#,
    )
    .unwrap();
    let loaded = UserData::load_or_import(&path, &LegacyStorage::default(), NOW);
    assert_eq!(loaded.favorites.len(), 3);
    assert!(loaded.favorites.iter().all(|f| f.like_source.is_none()));
    assert!(corrupt_copies(&path).is_empty());
  }

  #[test]
  fn an_old_file_loads_with_release_defaults() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    fs::write(
      &path,
      r#"{"favoriteArtists":["Old",{"name":"Full","fans":3}]}"#,
    )
    .unwrap();
    let loaded = UserData::load_or_import(&path, &LegacyStorage::default(), NOW);
    assert_eq!(loaded.favorite_artists.len(), 2);
    assert_eq!(loaded.favorite_artists[1].mbid, None);
    assert_eq!(loaded.favorite_artists[1].mbid_state, MbidState::Unresolved);
    assert_eq!(loaded.favorite_artists[1].releases_baseline_ms, None);
    assert_eq!(loaded.last_release_check_ms, 0);
    assert!(loaded.seen_release_groups.is_empty() && loaded.new_releases.is_empty());
  }

  #[test]
  fn wrong_typed_release_fields_fall_back_and_the_rest_is_kept() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    let file = json!({
      "volume": 0.3,
      "lastReleaseCheckMs": "oops",
      "lastReleaseAttemptMs": [1],
      "seenReleaseGroups": ["a", 3, null],
      "newReleases": [{ "artist": "X", "rgid": "r", "title": "T", "primaryType": "Album", "date": "2026-11" }, 7],
      "favoriteArtists": [{ "name": "A", "mbid": 5, "mbidState": 9, "releasesBaselineMs": "x" }]
    });
    fs::write(&path, file.to_string()).unwrap();
    let loaded = UserData::load_or_import(&path, &LegacyStorage::default(), NOW);
    assert!((loaded.volume - 0.3).abs() < f32::EPSILON);
    assert_eq!(
      (loaded.last_release_check_ms, loaded.last_release_attempt_ms),
      (0, 0)
    );
    assert_eq!(loaded.seen_release_groups, ["a"]);
    assert_eq!(loaded.new_releases.len(), 1);
    assert_eq!(loaded.new_releases[0].primary_type, "Album");
    let artist = &loaded.favorite_artists[0];
    assert_eq!(artist.mbid.as_deref(), Some("5"));
    assert_eq!(artist.mbid_state, MbidState::Unresolved);
    assert_eq!(artist.releases_baseline_ms, None);
  }

  #[test]
  fn release_state_round_trips_through_the_file_and_the_legacy_bridge() {
    let dir = temp_dir();
    let path = dir.join(FILE_NAME);
    let data = UserData {
      last_release_check_ms: NOW,
      last_release_attempt_ms: NOW + 1,
      seen_release_groups: vec!["rg1".to_string()],
      new_releases: vec![NewRelease {
        artist: "A".to_string(),
        rgid: "rg1".to_string(),
        title: "T".to_string(),
        primary_type: "EP".to_string(),
        date: "2026-12-01".to_string(),
      }],
      favorite_artists: vec![FavoriteArtist {
        name: "A".to_string(),
        mbid: Some("056e4f3e-d505-4dad-8ec1-d04f521cbb56".to_string()),
        mbid_state: MbidState::Resolved,
        releases_baseline_ms: Some(NOW),
        ..FavoriteArtist::default()
      }],
      ..UserData::default()
    };
    data.save(&path).unwrap();
    assert_eq!(
      UserData::load_or_import(&path, &LegacyStorage::default(), NOW),
      data
    );
    let entries = data.to_legacy_entries();
    let (_dir, storage) = storage_of(&Value::Object(entries));
    let back = UserData::imported_from(&storage, NOW);
    assert_eq!(back.favorite_artists, data.favorite_artists);
  }

  #[test]
  fn retired_data_settings_stay_in_the_file() {
    let file = serde_json::json!({ "searchArtists": false, "likeAlbumTracks": true });
    let data: UserData = serde_json::from_value(file.clone()).unwrap();
    for key in ["searchArtists", "likeAlbumTracks"] {
      assert!(data.extra.contains_key(key), "{key}");
    }
  }

  fn absolute(path: &str) -> String {
    format!("{}{path}", if cfg!(windows) { "C:" } else { "" })
  }

  #[test]
  fn followed_folders_are_read_leniently_and_omitted_when_empty() {
    let read = |value: Value| {
      let data: UserData = serde_json::from_value(json!({ "localFolders": value })).unwrap();
      data.local_folders
    };
    let music = absolute("/music");
    assert_eq!(read(json!(music)), Vec::<String>::new());
    assert_eq!(read(json!({ "a": 1 })), Vec::<String>::new());
    assert_eq!(
      read(json!([1, "relative/folder", "", null, music])),
      [music.as_str()]
    );
    let many: Vec<String> = (0..60).map(|at| absolute(&format!("/m{at}"))).collect();
    assert_eq!(read(json!(many)), many[..MAX_LOCAL_FOLDERS]);
    // A file of an earlier version.
    let old: UserData = serde_json::from_value(json!({ "localFiles": [] })).unwrap();
    assert!(old.local_folders.is_empty());
    let written = serde_json::to_value(&old).unwrap();
    assert!(written.get("localFolders").is_none());
    let followed = UserData {
      local_folders: vec![music.clone()],
      ..UserData::default()
    };
    let written = serde_json::to_value(&followed).unwrap();
    assert_eq!(written["localFolders"], json!([music]));
  }

  #[test]
  fn followed_folders_are_not_in_the_account_export() {
    let data = UserData {
      local_folders: vec![absolute("/private-music")],
      ..UserData::default()
    };
    let exported = serde_json::to_string(&data.to_legacy_entries()).unwrap();
    assert!(!exported.contains("private-music"), "{exported}");
  }

  #[test]
  fn a_saved_youtube_platform_goes_back_to_youtube_music() {
    let file =
      serde_json::json!({ "platform": "youtube", "searchPos": "left", "showYtPlatform": true });
    let Value::Object(map) = file else {
      panic!("an object");
    };
    let data = UserData::from_backup(map);
    assert_eq!(data.platform, "ytmusic");
    for key in ["searchPos", "showYtPlatform"] {
      assert!(data.extra.contains_key(key), "{key}");
    }
    let soundcloud = serde_json::json!({ "platform": "soundcloud" });
    let Value::Object(map) = soundcloud else {
      panic!("an object");
    };
    assert_eq!(UserData::from_backup(map).platform, "soundcloud");
  }

  #[test]
  fn a_youtube_id_is_never_read_out_of_other_scripts() {
    assert!(is_youtube_id("abcdefghijk"));
    for other in ["", "é日abcdef", "日日日ab", "dz_abcdefgh", "LOCAL_abcde"] {
      assert!(!is_youtube_id(other), "{other}");
    }
  }
}
