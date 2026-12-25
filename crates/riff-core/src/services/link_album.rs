//! An album or track link of Deezer or Spotify, read into the title and the artist to look for on YouTube Music.

use super::imports::{PAGE_ENTITY, RE_NEXT_DATA, embed_page};
use super::ytm_pages::MAX_FIELD_CHARS;
use crate::core::Core;
use crate::util::http_get_json_reached;
use serde_json::Value;

/// Digits of the largest id Deezer may give.
const MAX_DEEZER_DIGITS: usize = 20;
const SPOTIFY_ID_LEN: usize = 22;

/// An album of another service, by the id of its link: `deezer:album:<number>` or `spotify:album:<id>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkedAlbum {
  Deezer(String),
  Spotify(String),
}

impl LinkedAlbum {
  #[must_use]
  pub fn parse(id: &str) -> Option<Self> {
    if let Some(number) = id.strip_prefix("deezer:album:") {
      return deezer_number(number).map(Self::Deezer);
    }
    spotify_id(id.strip_prefix("spotify:album:")?).map(Self::Spotify)
  }
}

/// A track of another service, by the id of its link: `deezer:track:<number>` or `spotify:track:<id>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkedTrack {
  Deezer(String),
  Spotify(String),
}

impl LinkedTrack {
  #[must_use]
  pub fn parse(id: &str) -> Option<Self> {
    if let Some(number) = id.strip_prefix("deezer:track:") {
      return deezer_number(number).map(Self::Deezer);
    }
    spotify_id(id.strip_prefix("spotify:track:")?).map(Self::Spotify)
  }
}

fn deezer_number(number: &str) -> Option<String> {
  let fits = (1..=MAX_DEEZER_DIGITS).contains(&number.len());
  (fits && number.bytes().all(|c| c.is_ascii_digit())).then(|| number.to_string())
}

fn spotify_id(id: &str) -> Option<String> {
  (id.len() == SPOTIFY_ID_LEN && id.bytes().all(|c| c.is_ascii_alphanumeric()))
    .then(|| id.to_string())
}

/// Whether the id claims to be one of another service, well formed or not: it is never sent to YouTube Music.
pub(super) fn is_foreign(id: &str) -> bool {
  id.starts_with("deezer:") || id.starts_with("spotify:")
}

/// Error code of Deezer for an unknown id, answered with a status of 200.
const DEEZER_NO_DATA: i64 = 800;

pub(super) enum LinkFailure {
  Offline,
  /// The service has no such album.
  Unknown,
  /// The service refused, broke, or its answer cannot be read: the link may be good.
  Unread,
}

/// The title and the artist of the album.
pub(super) async fn resolve(
  core: &Core,
  album: &LinkedAlbum,
) -> Result<(String, String), LinkFailure> {
  let (title, artist, unknown) = match album {
    LinkedAlbum::Deezer(number) => {
      let (data, unknown) = deezer(core, &format!("album/{number}")).await?;
      (text(&data["title"]), text(&data["artist"]["name"]), unknown)
    }
    LinkedAlbum::Spotify(id) => {
      let (entity, unknown) = spotify(core, &format!("album/{id}")).await?;
      (text(&entity["name"]), text(&entity["subtitle"]), unknown)
    }
  };
  named(title, artist, unknown)
}

/// The title, the artist and the duration in seconds (0: not told) of the track.
pub(super) async fn resolve_track(
  core: &Core,
  track: &LinkedTrack,
) -> Result<(String, String, i64), LinkFailure> {
  let (title, artist, seconds, unknown) = match track {
    LinkedTrack::Deezer(number) => {
      let (data, unknown) = deezer(core, &format!("track/{number}")).await?;
      (
        text(&data["title"]),
        text(&data["artist"]["name"]),
        data["duration"].as_i64(),
        unknown,
      )
    }
    LinkedTrack::Spotify(id) => {
      let (entity, unknown) = spotify(core, &format!("track/{id}")).await?;
      (
        text(&entity["name"]),
        text(&entity["artists"][0]["name"]),
        entity["duration"].as_i64().map(|millis| millis / 1000),
        unknown,
      )
    }
  };
  let (title, artist) = named(title, artist, unknown)?;
  Ok((title, artist, seconds.unwrap_or(0).max(0)))
}

/// The answer of Deezer about `what`, and whether it says there is no such thing.
async fn deezer(core: &Core, what: &str) -> Result<(Value, bool), LinkFailure> {
  let url = format!("https://api.deezer.com/{what}");
  let client = &core.net.http_client;
  let (data, reached) = http_get_json_reached(client, &url, 10_000, "Mozilla/5.0").await;
  if !reached {
    return Err(LinkFailure::Offline);
  }
  let data = data.unwrap_or_default();
  let unknown = data["error"]["code"] == DEEZER_NO_DATA;
  Ok((data, unknown))
}

/// The entity of the embedded page of Spotify about `what`, and whether the page says there is none.
async fn spotify(core: &Core, what: &str) -> Result<(Value, bool), LinkFailure> {
  let (status, body) = embed_page(&core.net.http_client, what)
    .await
    .map_err(|_| LinkFailure::Offline)?;
  // The page also holds an anonymous access token: only what names the music is read.
  let data: Value = RE_NEXT_DATA
    .captures(&body)
    .filter(|_| status == 200)
    .and_then(|found| serde_json::from_str(&found[1]).ok())
    .unwrap_or_default();
  let props = &data["props"]["pageProps"];
  let entity = props.pointer(PAGE_ENTITY).cloned().unwrap_or_default();
  Ok((entity, status == 404 || props["status"] == 404))
}

/// Without an artist, any music of this title would do.
fn named(title: String, artist: String, unknown: bool) -> Result<(String, String), LinkFailure> {
  if title.is_empty() || artist.is_empty() {
    return Err(if unknown {
      LinkFailure::Unknown
    } else {
      LinkFailure::Unread
    });
  }
  Ok((title, artist))
}

fn text(value: &Value) -> String {
  value
    .as_str()
    .unwrap_or("")
    .trim()
    .chars()
    .take(MAX_FIELD_CHARS)
    .collect()
}
