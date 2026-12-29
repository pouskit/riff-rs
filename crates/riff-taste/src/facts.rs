//! What the engine is told, and what it answers.

use crate::listen::{DeviceId, Listen, Moment, Total};
use crate::score::Signal;
use crate::song::{Page, Song, SongId};
use std::collections::HashSet;

/// A song of the library on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owned {
  pub song: SongId,
  pub folder: Option<String>,
}

/// Everything known when the engine is built.
#[derive(Debug, Clone, Copy)]
pub struct Facts<'a> {
  /// A listen starting more than a day later is ignored.
  pub now: Moment,
  /// This device.
  pub device: DeviceId,
  /// In any order; the same device, start and song count once.
  pub listens: &'a [Listen],
  pub totals: &'a [Total],
  /// Heard, liked, in the library or held in reserve.
  pub songs: &'a [Song],
  pub pages: &'a [Page],
  /// The most recent first.
  pub liked: &'a [SongId],
  pub library: &'a [Owned],
  /// Local files of the log that are no longer there.
  pub gone: &'a [SongId],
  pub refused: &'a [SongId],
  /// Compared without case with each artist of a song.
  pub refused_artists: &'a [String],
  /// Versions and covers of a liked song found by the application: never new.
  pub covers: &'a [SongId],
  /// Days off, 0 for Monday.
  pub rest_days: [u8; 2],
}

/// Which set of weights ranks the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Usage {
  /// The start of a session: rows and mixes.
  Home,
  /// After a song: autoplay and radio.
  Next,
}

/// The moment a list is asked for.
#[derive(Debug, Clone, Copy)]
pub struct Now<'a> {
  pub at: Moment,
  /// The songs of the session in order, the current one last; empty at its start.
  pub session: &'a [SongId],
  pub usage: Usage,
  /// What can be played. `None`: everything.
  pub playable: Option<&'a HashSet<SongId>>,
  /// Resting, or already shown elsewhere.
  pub hidden: &'a [SongId],
  /// Left out of the songs never heard only: a known one stays.
  pub hidden_new: &'a [SongId],
  /// With the day, the seed of the draw.
  pub refreshes: u32,
  /// Only artists never heard among the new songs.
  pub discover: bool,
}

/// A group of songs that are listened to together.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WorldId(pub u32);

/// Why a song is in a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
  /// The signal that lifts it the most above the other candidates.
  Signal(Signal),
  /// Listed beside this known song, the one that weighs the most.
  Beside(SongId),
  /// In the library and never played.
  Library,
  /// Proposed by the account, see [`crate::Engine::guests`].
  Guest,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
  pub song: SongId,
  pub world: WorldId,
  pub why: Why,
}
