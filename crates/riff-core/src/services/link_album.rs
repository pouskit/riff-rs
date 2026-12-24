//! An album link of Deezer or Spotify, read into the title and the artist to look for on YouTube Music.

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
      let fits = (1..=MAX_DEEZER_DIGITS).contains(&number.len());
      return (fits && number.bytes().all(|c| c.is_ascii_digit()))
        .then(|| Self::Deezer(number.to_string()));
    }
    let id = id.strip_prefix("spotify:album:")?;
    (id.len() == SPOTIFY_ID_LEN && id.bytes().all(|c| c.is_ascii_alphanumeric()))
      .then(|| Self::Spotify(id.to_string()))
  }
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
  let client = &core.net.http_client;
  let (title, artist, unknown) = match album {
    LinkedAlbum::Deezer(number) => {
      let url = format!("https://api.deezer.com/album/{number}");
      let (data, reached) = http_get_json_reached(client, &url, 10_000, "Mozilla/5.0").await;
      if !reached {
        return Err(LinkFailure::Offline);
      }
      let data = data.unwrap_or_default();
      (
        text(&data["title"]),
        text(&data["artist"]["name"]),
        data["error"]["code"] == DEEZER_NO_DATA,
      )
    }
    LinkedAlbum::Spotify(id) => {
      let (status, body) = embed_page(client, &format!("album/{id}"))
        .await
        .map_err(|_| LinkFailure::Offline)?;
      // The page also holds an anonymous access token: only the two names are read.
      let data: Value = RE_NEXT_DATA
        .captures(&body)
        .filter(|_| status == 200)
        .and_then(|found| serde_json::from_str(&found[1]).ok())
        .unwrap_or_default();
      let props = &data["props"]["pageProps"];
      let entity = props.pointer(PAGE_ENTITY);
      let name = |key: &str| entity.map_or_else(String::new, |entity| text(&entity[key]));
      (
        name("name"),
        name("subtitle"),
        status == 404 || props["status"] == 404,
      )
    }
  };
  // Without an artist, any album of this title would do.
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
