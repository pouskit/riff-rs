//! Undo of a removal: what was taken is kept while a toast offers to give it back.

use crate::app::{App, Effect, toast_timer};
use crate::library::DeletedPlaylist;
use crate::player::SavedQueue;
use crate::user_data::Track;
use std::time::Instant;

/// What a removal took.
#[derive(Debug, Clone)]
pub enum Undo {
  PlaylistTracks {
    id: String,
    removed: Vec<(usize, Track)>,
  },
  Playlist(Box<DeletedPlaylist>),
  Queue(Box<SavedQueue>),
}

impl App {
  /// Tracks of the open playlist removed, with the toast that offers them back.
  pub(crate) fn remove_playlist_tracks(&mut self, tracks: &[Track]) -> Vec<Effect> {
    let Some(id) = self.ui.playlist_id.clone() else {
      return Vec::new();
    };
    let removed = self.data.remove_from_playlist(&id, tracks);
    if removed.is_empty() {
      return Vec::new();
    }
    let message = self
      .i18n
      .count(removed.len(), "Removed 1 track", "Removed {count} tracks");
    let mut effects = vec![self.data_changed()];
    effects.extend(self.offer_undo(Undo::PlaylistTracks { id, removed }, &message));
    effects
  }

  /// Shows the toast `message` offering `undo`, which replaces the removal offered so far.
  pub(crate) fn offer_undo(&mut self, undo: Undo, message: &str) -> Vec<Effect> {
    self.undo_generation += 1;
    self.undo = Some((self.undo_generation, undo));
    // Outside animation, `now` dates from the last frame.
    self.now = Instant::now();
    let shown = self
      .toasts
      .push_undo(message, self.undo_generation, self.now);
    let effects = toast_timer(shown);
    self.toasts.stamp(self.now);
    effects
  }

  /// Gives back the removal offered as `generation`, once.
  pub(crate) fn undo_removal(&mut self, generation: u64) -> Vec<Effect> {
    let Some((_, undo)) = self.undo.take_if(|(offered, _)| *offered == generation) else {
      return Vec::new();
    };
    self.now = Instant::now();
    self.toasts.close_undo(generation, self.now);
    // Rows come back: the selection and the menu name them by their place.
    self.clear_selection();
    self.close_menu();
    match undo {
      Undo::PlaylistTracks { id, removed } => self.data.restore_to_playlist(&id, removed),
      Undo::Playlist(deleted) => self.data.restore_playlist(*deleted),
      // A jam opened since has its own queue.
      Undo::Queue(saved) => {
        if self.jam.is_none() && self.player.restore_queue(*saved) {
          // A refill of the cleared radio answers too late to lower these.
          self.ui.radio_loading = false;
          self.ui.radio_waiting = false;
        }
      }
    }
    vec![self.data_changed()]
  }

  /// Gives up the removal whose toast is gone.
  pub(crate) fn forget_expired_undo(&mut self) -> Vec<Effect> {
    let toasts = &self.toasts;
    self
      .undo
      .take_if(|(offered, _)| !toasts.holds_undo(*offered));
    Vec::new()
  }

  /// The data was replaced as a whole: what was removed from the old one is not for the new one.
  pub(crate) fn drop_undo(&mut self) {
    if let Some((offered, _)) = self.undo.take() {
      self.now = Instant::now();
      self.toasts.close_undo(offered, self.now);
    }
  }
}

#[cfg(test)]
#[path = "undo_tests.rs"]
mod tests;
