//! Smart playlists in the application: when they are filled again.

use crate::app::{App, Effect};
use crate::listen_stats::ListenStats;
use crate::rules::{self, ReservePrint};
use crate::ui::ListId;
use riff_core::util::now_millis;

impl App {
  /// The listening statistics of this profile, and the first fill of the smart playlists, which needs them.
  pub(crate) fn stats_loaded(&mut self, stats: ListenStats) -> Vec<Effect> {
    self.stats = stats;
    self.refresh_rule_lists()
  }

  /// Fills the smart playlists again. Returns what a list kept offline asks for if it moved.
  pub(crate) fn refresh_rule_lists(&mut self) -> Vec<Effect> {
    let any = self.data.playlists.iter().any(|list| list.rules.is_some());
    self.rules_print = any.then(|| ReservePrint::of(&self.data));
    let moved = rules::refresh(&mut self.data, &self.stats, now_millis() as i64);
    if moved.is_empty() {
      return Vec::new();
    }
    // The search index and the display orders hold positions.
    self.refresh_orders();
    let mut kept = false;
    for at in moved {
      let id = self.data.playlists[at].id.as_deref().unwrap_or("");
      let scope = format!("pl:{id}");
      kept |= self.data.offline_lists.contains(&scope);
      self.offline.forget_list(&scope);
    }
    if kept {
      vec![Effect::OfflineSettleLater(self.data_generation)]
    } else {
      Vec::new()
    }
  }

  /// At a deferred save: fills the lists again only if what they pick from changed, so that the open page stays
  /// still while its tracks play.
  pub(crate) fn refresh_stale_rule_lists(&mut self) -> Vec<Effect> {
    match &self.rules_print {
      Some(print) if *print != ReservePrint::of(&self.data) => self.refresh_rule_lists(),
      _ => Vec::new(),
    }
  }

  /// `list` is the open playlist and a smart one: its rows cannot be moved nor removed.
  pub(crate) fn open_list_is_smart(&self, list: ListId) -> bool {
    list == ListId::Playlist
      && self
        .ui
        .playlist_id
        .as_deref()
        .is_some_and(|id| self.data.is_smart(id))
  }
}

#[cfg(test)]
#[path = "rule_lists_tests.rs"]
mod tests;
