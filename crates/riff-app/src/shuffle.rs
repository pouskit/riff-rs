//! The shuffle that follows the habits: the recommendations give a note to each song of the queue, and what follows
//! is drawn by them (`PlayerState::redraw`). Without an answer, the plain chance of the shuffle stays.

use crate::app::{App, Effect};
use crate::taste::{SHUFFLE, Songs, Wanted, song_id};
use crate::ui::ListId;
use riff_taste::Usage;

/// The notes asked for.
#[derive(Debug, Clone, Default)]
pub struct Mix {
  /// They are to draw again what follows.
  draw: bool,
  /// Generation of the last track of the queue the next round was asked for.
  round: Option<u64>,
}

impl Mix {
  /// What follows was just drawn on request: the notes on their way serve the next draws only.
  pub(crate) fn settle(&mut self) {
    self.draw = false;
  }
}

impl App {
  /// After each message: asks for the notes of the queue when the shuffle has just mixed it, and once more on its last
  /// track, for the next round (the hour has moved since).
  pub(crate) fn shuffle_step(&mut self) {
    let fresh = self.player.take_fresh_mix();
    if !self.settings.home_wave {
      self.player.forget_notes();
      return;
    }
    // In a jam the queue is everybody's.
    if !self.player.shuffle || self.jam.is_some() || self.blind_active() {
      return;
    }
    if !fresh {
      let last = self
        .player
        .index
        .is_some_and(|index| index + 1 == self.player.queue.len());
      let track = Some(self.player.track_gen);
      if !last || self.player.radio || self.ui.mix.round == track {
        return;
      }
      self.ui.mix.round = track;
    }
    let platform = &self.data.platform;
    let songs = self
      .player
      .queue
      .iter()
      .map(|track| song_id(track, platform))
      .collect();
    let wanted = Wanted {
      places: 0,
      usage: Usage::Next,
      songs: Songs::Notes(songs),
      hidden: Vec::new(),
      discover: false,
      draw: 0,
    };
    self.ui.mix.draw = self.ask_taste(SHUFFLE, wanted) && fresh;
  }

  pub(crate) fn shuffle_answered(&mut self, answered: bool) -> Vec<Effect> {
    let draw = std::mem::take(&mut self.ui.mix.draw);
    if !answered {
      return Vec::new();
    }
    let notes = self
      .taste_notes(SHUFFLE)
      .iter()
      .filter_map(|(id, note)| Some((id.clone(), (*note)?)))
      .collect::<std::collections::HashMap<_, _>>();
    let known = !notes.is_empty();
    self.player.set_notes(notes, &self.data.platform);
    // An open menu or a pressed row of the queue point to places of it.
    let held = self.menu.is_some()
      || self
        .ui
        .press
        .is_some_and(|press| press.list == ListId::Queue);
    if draw && known && !held && self.player.shuffle && self.jam.is_none() && !self.blind_active() {
      self.player.redraw();
      self.jam_follow_queue();
    }
    Vec::new()
  }
}

#[cfg(test)]
#[path = "shuffle_tests.rs"]
mod tests;
