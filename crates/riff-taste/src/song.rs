//! Songs, and what YouTube Music lists around them.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;

/// Neighbours kept for a song: what one page of YouTube Music gives.
pub const MAX_NEIGHBOURS: usize = 50;

/// Identity of a song, such as `ytmusic:dQw4w9WgXcQ`: the canonical id of the application, never read here.
/// Shared text: a log of thousands of listens holds each id once.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SongId(Arc<str>);

impl SongId {
  #[must_use]
  pub fn new(id: &str) -> Self {
    Self(id.into())
  }

  #[must_use]
  pub fn as_str(&self) -> &str {
    &self.0
  }
}

impl fmt::Display for SongId {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(&self.0)
  }
}

/// What a video of YouTube Music is. Only the first two are official versions of a song.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Video {
  Audio,
  Clip,
  /// Posted by anyone: most remixes and beats.
  Upload,
}

/// What is known of a song. `None`: not told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Song {
  pub id: SongId,
  pub title: String,
  /// As shown, without the ` - Topic` of YouTube.
  pub artist: String,
  /// Each artist alone, the main one first, as the application splits the text above: "A, B & C" is not an artist.
  pub artists: Vec<String>,
  pub album: Option<String>,
  pub seconds: Option<u32>,
  pub year: Option<u16>,
  pub video: Option<Video>,
  /// Its page has lyrics: tells the songs from the beats.
  pub lyrics: Option<bool>,
}

/// The songs YouTube Music lists beside one, closest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
  song: SongId,
  at_ms: i64,
  neighbours: Vec<SongId>,
}

impl Page {
  /// `at_ms`: when the page was received. YouTube puts the song itself first: it is not its own neighbour, and a
  /// song listed twice keeps its best rank. `None` when nothing is listed beside it: a changed page of YouTube reads
  /// as an empty list without an error, and keeping it would forbid any new request for 90 days.
  #[must_use]
  pub fn new(song: SongId, at_ms: i64, listed: impl IntoIterator<Item = SongId>) -> Option<Self> {
    let mut seen = HashSet::from([song.clone()]);
    let neighbours: Vec<SongId> = listed
      .into_iter()
      .filter(|id| seen.insert(id.clone()))
      .take(MAX_NEIGHBOURS)
      .collect();
    (!neighbours.is_empty()).then_some(Self {
      song,
      at_ms,
      neighbours,
    })
  }

  #[must_use]
  pub const fn song(&self) -> &SongId {
    &self.song
  }

  #[must_use]
  pub const fn at_ms(&self) -> i64 {
    self.at_ms
  }

  /// The rank of a neighbour is its index.
  #[must_use]
  pub fn neighbours(&self) -> &[SongId] {
    &self.neighbours
  }
}
