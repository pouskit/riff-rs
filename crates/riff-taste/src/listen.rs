//! What was heard: one [`Listen`] per playback, from Riff or from the history of an account.

use crate::song::SongId;
use serde::{Deserialize, Serialize};

/// An instant and the time zone it was lived in: the hour of a habit is the local one, even after a trip or a
/// change to summer time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Moment {
  /// Milliseconds since 1970, UTC.
  pub ms: i64,
  /// Local time minus UTC.
  pub offset_minutes: i16,
}

/// Number drawn at random by each installed Riff, or by an import for the device it stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DeviceId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceKind {
  Computer,
  Phone,
  /// Known to be neither: television, speaker.
  Other,
  /// Not told, or several at once: counts for the taste, never for the habits of a device.
  Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Device {
  pub id: DeviceId,
  pub kind: DeviceKind,
}

/// Who told the listen. Signing out of an account removes what came from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
  Riff,
  Takeout,
  Spotify,
  Lastfm,
  Youtube,
}

/// Where the queue that held the song came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
  /// Asked for alone: a search, a link.
  Chosen,
  List,
  Shuffle,
  Radio,
  /// The "For you" row and its endless radio.
  ForYou,
  /// The row of the moment.
  Now,
  Mix,
  Autoplay,
  Jam,
  /// An import that does not say.
  Import,
}

/// Why the sound stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum End {
  /// Heard to its end.
  Ended,
  /// "Next".
  Next,
  /// Another song was chosen.
  Other,
  Stop,
  Error,
}

/// One playback of a song. `None`: the source does not tell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listen {
  pub song: SongId,
  pub device: Device,
  pub source: Source,
  /// First sound.
  pub start: Moment,
  /// The date is a guess, or has no hour: counts for the song and the device, never for the hours.
  pub estimated: bool,
  /// Seconds from the first sound to the last one, pauses included.
  pub lasted: Option<u32>,
  /// Seconds of the song heard.
  pub heard: Option<u32>,
  /// Seconds between the last gesture on the device and the first sound.
  pub idle_start: Option<u32>,
  /// Seconds between the last gesture and the last sound, read when it plays: a gesture made later, in the
  /// silence, says nothing of who was there.
  pub idle_end: Option<u32>,
  /// The sound was off when it stopped.
  pub muted: bool,
  pub end: Option<End>,
  pub origin: Origin,
  /// This very song was asked for, not reached by the queue.
  pub picked: bool,
  /// Added to a list or shared while it played.
  pub kept: bool,
}

/// What is left of the listens of a song too old to be kept one by one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Total {
  pub song: SongId,
  /// One total per source: a file imported again replaces its own, and an account takes its own away.
  pub source: Source,
  pub plays: u32,
  pub first_ms: i64,
  pub last_ms: i64,
}
