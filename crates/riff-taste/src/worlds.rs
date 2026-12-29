//! The groups of songs that are listened to together. There is one world for now: every share is 1, so its three
//! signals are silent and it caps nothing.

use crate::facts::WorldId;
use crate::same::Table;
use crate::score::At;
use crate::state::State;

/// The world of each group of the table.
pub(crate) struct Worlds;

impl Worlds {
  /// Worlds from the pages and the listens, once everything is read.
  pub const fn new(_table: &Table, _view: &State) -> Self {
    Self
  }

  pub const fn of(&self, _group: u32) -> WorldId {
    WorldId(0)
  }

  /// Signals of the share of its world on this device and at this hour, and of being that of the current song.
  pub const fn signals(
    &self,
    _group: u32,
    _current: Option<u32>,
    _view: &State,
    _at: &At,
  ) -> [f64; 3] {
    [0.0; 3]
  }

  /// Places a world may take in a list.
  pub const fn cap(&self, _world: WorldId, _places: usize, _current: Option<u32>) -> usize {
    usize::MAX
  }
}
