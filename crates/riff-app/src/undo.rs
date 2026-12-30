//! Undo of a removal: what was taken is kept while a toast offers to give it back.

use crate::account_worker::Verb;
use crate::app::{App, Effect, toast_timer};
use crate::folders::DeletedFolder;
use crate::library::{DeletedPlaylist, RemovedLocal};
use crate::player::SavedQueue;
use crate::rules::Rules;
use crate::ui::{ReplyTag, TrackCommand};
use crate::update::post_json;
use crate::user_data::{SortMode, Track};
use serde_json::json;
use std::collections::HashSet;
use std::time::Instant;

/// What a removal took.
#[derive(Debug, Clone)]
pub enum Undo {
  PlaylistTracks {
    id: String,
    removed: Vec<(usize, Track)>,
  },
  /// A like taken back with Delete, where one key too many would lose it.
  Favorite(Vec<(usize, Track)>),
  Playlist(Box<DeletedPlaylist>),
  Folder(Box<DeletedFolder>),
  Queue(Box<SavedQueue>),
  /// Their files are erased only once the offer is over.
  LocalFiles(RemovedLocal),
  /// Rules of a smart playlist converted to an ordinary one.
  Rules {
    id: String,
    rules: Box<Rules>,
  },
  /// A proposed song turned away.
  Refusal(Box<crate::reasons::Taken>),
  /// The manual order a drop in a sorted list replaced, and that sort. `playlist`: `None` for the liked songs.
  Order {
    playlist: Option<String>,
    ids: Vec<Option<String>>,
    sort: SortMode,
  },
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

  /// A liked track unliked from the keyboard, with the toast that offers it back.
  pub(crate) fn remove_favorite(&mut self, track: &Track) -> Vec<Effect> {
    let removed = self.data.favorite_entries(track);
    let mut effects = self.track_command(track.clone(), TrackCommand::ToggleFavorite);
    let message = self
      .i18n
      .count(1, "Removed 1 track", "Removed {count} tracks");
    effects.extend(self.offer_undo(Undo::Favorite(removed), &message));
    effects
  }

  /// Shows the toast `message` offering `undo`, which replaces the removal offered so far.
  pub(crate) fn offer_undo(&mut self, undo: Undo, message: &str) -> Vec<Effect> {
    self.undo_generation += 1;
    let previous = self.undo.replace((self.undo_generation, undo));
    let mut effects = previous.map_or_else(Vec::new, |(_, undo)| self.forget_undo(undo));
    // Outside animation, `now` dates from the last frame.
    self.now = Instant::now();
    let shown = self
      .toasts
      .push_undo(message, self.undo_generation, self.now);
    effects.extend(toast_timer(shown));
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
    let mut effects = Vec::new();
    match undo {
      Undo::PlaylistTracks { id, removed } => self.data.restore_to_playlist(&id, removed),
      Undo::Favorite(removed) => {
        let track = removed.first().map(|(_, track)| track.clone());
        if self.data.restore_favorites(removed)
          && let Some(track) = track
        {
          effects = self.ytm_rate(&track, Verb::Like);
        }
      }
      Undo::Playlist(deleted) => self.data.restore_playlist(*deleted),
      Undo::Folder(deleted) => self.data.restore_folder(*deleted),
      // A jam opened since has its own queue.
      Undo::Queue(saved) => {
        if self.jam.is_none() && self.player.restore_queue(*saved) {
          // The end of the refreshed queue may have been waiting for more.
          effects = self.radio_go_on(true);
        }
      }
      Undo::LocalFiles(removal) => self.data.restore_local_files(removal),
      Undo::Refusal(taken) => effects = self.give_back(*taken),
      Undo::Order {
        playlist,
        ids,
        sort,
      } => self.data.restore_order(playlist.as_deref(), &ids, sort),
      Undo::Rules { id, rules } => {
        if let Some(playlist) = self.data.playlist_mut(&id) {
          playlist.rules = Some(*rules);
          effects = self.refresh_rule_lists();
        }
      }
    }
    effects.push(self.data_changed());
    effects
  }

  /// Gives up the removal whose toast is gone.
  pub(crate) fn forget_expired_undo(&mut self) -> Vec<Effect> {
    let toasts = &self.toasts;
    let expired = self
      .undo
      .take_if(|(offered, _)| !toasts.holds_undo(*offered));
    expired.map_or_else(Vec::new, |(_, undo)| self.forget_undo(undo))
  }

  /// What a removal that can no longer be undone still has to do, `self.undo` being the one offered now.
  fn forget_undo(&self, undo: Undo) -> Vec<Effect> {
    let Undo::LocalFiles(removal) = undo else {
      return Vec::new();
    };
    let offered = match &self.undo {
      Some((_, Undo::LocalFiles(next))) => Some(&next.ids),
      _ => None,
    };
    // A file added again since, even if removed again, keeps its file.
    let listed: HashSet<&str> = self
      .data
      .local_files
      .iter()
      .filter_map(|track| track.id.as_deref())
      .collect();
    let ids: Vec<&String> = removal
      .ids
      .iter()
      .filter(|id| !listed.contains(id.as_str()) && !offered.is_some_and(|ids| ids.contains(id)))
      .collect();
    if ids.is_empty() {
      return Vec::new();
    }
    // Clearing all would also erase the files the offered removal can give back.
    let clear_all = self.data.local_files.is_empty() && offered.is_none();
    vec![post_json(
      ReplyTag::Ignored,
      "/api/library-remove",
      &json!({ "ids": ids, "clearAll": clear_all }),
    )]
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
