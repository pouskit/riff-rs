//! Home card of a new listener: the artists they pick feed "For you" until they have listened enough.

use crate::app::{App, Effect};
use crate::prefs::FOR_YOU;
use crate::search_results::artist_of;
use crate::song_mixes::starting_out;
use crate::ui::{ArtistHit, ReplyTag, SearchFilter, UiMessage};
use crate::update::{get_json, pairs, toast_effect};
use crate::user_data::{STARTER_ARTISTS_MAX, STARTER_NAME_CHARS, StarterArtist};
use riff_core::services::ytm_items::is_artist_id;
use serde_json::Value;
use std::collections::HashSet;

/// Widget id of the search field.
pub const FIELD_ID: &str = "starter-field";
/// Longest text sent to the search.
const MAX_QUERY_CHARS: usize = 100;
const MAX_RESULTS: usize = 6;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StarterSearch {
  #[default]
  Idle,
  Searching,
  Empty,
  Failed,
}

#[derive(Debug, Clone, Default)]
pub struct StarterState {
  pub query: String,
  /// The query of the search in flight.
  asked: String,
  /// Artists picked on the card and not sent yet; `None`: the saved ones.
  picked: Option<Vec<StarterArtist>>,
  pub results: Vec<ArtistHit>,
  /// Only the reply carrying this token is taken.
  pub token: u64,
  pub search: StarterSearch,
  /// The row of the chosen artists did not come: the card is back.
  pub failed: bool,
}

impl StarterState {
  /// An empty card which no reply in flight can fill.
  pub(crate) fn reset(&mut self) {
    *self = Self {
      token: self.token + 1,
      ..Self::default()
    };
  }

  fn reset_search(&mut self) {
    self.query.clear();
    self.results.clear();
    self.search = StarterSearch::Idle;
    self.token += 1;
  }
}

impl App {
  /// Only for a listener the row knows nothing about, while there is nothing to show in its place.
  #[must_use]
  pub fn starter_card_shown(&self) -> bool {
    !self.settings.starter_dismissed
      && self.home_section_shown(FOR_YOU)
      && !self.ui.home.offline
      && self.song_tracks().is_empty()
      && self.data.favorites.is_empty()
      && starting_out(&self.stats)
      && (self.data.starter_artists.is_empty() || self.ui.home.starter.failed)
  }

  #[must_use]
  pub fn starter_picked(&self) -> &[StarterArtist] {
    let picked = self.ui.home.starter.picked.as_deref();
    picked.unwrap_or(&self.data.starter_artists)
  }

  #[must_use]
  pub fn starter_full(&self) -> bool {
    self.starter_picked().len() >= STARTER_ARTISTS_MAX
  }

  pub(crate) fn starter_update(&mut self, message: UiMessage) -> Vec<Effect> {
    match message {
      UiMessage::StarterInput(text) => {
        let state = &mut self.ui.home.starter;
        state.query = text.chars().take(MAX_QUERY_CHARS).collect();
        if state.search != StarterSearch::Searching {
          state.search = StarterSearch::Idle;
        }
        Vec::new()
      }
      UiMessage::StarterSearch => self.search_starters(),
      UiMessage::StarterPick(index) => self.pick_starter(index),
      UiMessage::StarterRemove(index) => {
        let mut picked = self.starter_picked().to_vec();
        if index < picked.len() {
          picked.remove(index);
          self.ui.home.starter.picked = Some(picked);
        }
        Vec::new()
      }
      UiMessage::StarterCreate => self.create_starter_mixes(),
      UiMessage::StarterDismiss => {
        self.settings.starter_dismissed = true;
        self.ui.home.starter.reset();
        self.save_settings()
      }
      _ => Vec::new(),
    }
  }

  fn search_starters(&mut self) -> Vec<Effect> {
    let full = self.starter_full();
    let state = &mut self.ui.home.starter;
    let query = state.query.trim().to_string();
    let waiting = state.search == StarterSearch::Searching && state.asked == query;
    if full || query.is_empty() || waiting {
      return Vec::new();
    }
    state.token += 1;
    state.results.clear();
    state.search = StarterSearch::Searching;
    state.asked.clone_from(&query);
    vec![get_json(
      ReplyTag::StarterSearch { token: state.token },
      "/api/ytm/search",
      pairs(&[("q", &query), ("filter", SearchFilter::Artists.query())]),
    )]
  }

  pub(crate) fn starter_reply(&mut self, token: u64, result: Result<Value, String>) {
    if token != self.ui.home.starter.token {
      return;
    }
    let value = result.unwrap_or_default();
    let items = value["items"]
      .as_array()
      .filter(|_| value["success"].as_bool() == Some(true));
    let Some(items) = items else {
      self.ui.home.starter.search = StarterSearch::Failed;
      return;
    };
    let mut seen: HashSet<String> = self
      .starter_picked()
      .iter()
      .map(|artist| artist.ytm_id.clone())
      .collect();
    let results: Vec<ArtistHit> = items
      .iter()
      .filter(|item| item["kind"] == "artist")
      .filter_map(artist_of)
      .filter(|hit| {
        is_artist_id(&hit.id)
          && !hit.name.trim().is_empty()
          && !self.data.is_artist_blocked(&hit.name)
          && seen.insert(hit.id.clone())
      })
      .take(MAX_RESULTS)
      .collect();
    let state = &mut self.ui.home.starter;
    state.search = if results.is_empty() {
      StarterSearch::Empty
    } else {
      StarterSearch::Idle
    };
    state.results = results;
  }

  fn pick_starter(&mut self, index: usize) -> Vec<Effect> {
    let mut picked = self.starter_picked().to_vec();
    let Some(hit) = self.ui.home.starter.results.get(index) else {
      return Vec::new();
    };
    if picked.len() >= STARTER_ARTISTS_MAX || picked.iter().any(|artist| artist.ytm_id == hit.id) {
      return Vec::new();
    }
    picked.push(StarterArtist {
      ytm_id: hit.id.clone(),
      name: hit.name.chars().take(STARTER_NAME_CHARS).collect(),
      avatar: hit.avatar.clone(),
    });
    let full = picked.len() == STARTER_ARTISTS_MAX;
    let state = &mut self.ui.home.starter;
    state.reset_search();
    state.picked = Some(picked);
    if full {
      Vec::new()
    } else {
      vec![Effect::FocusId(FIELD_ID)]
    }
  }

  fn create_starter_mixes(&mut self) -> Vec<Effect> {
    let picked = self.starter_picked().to_vec();
    if picked.is_empty() {
      return Vec::new();
    }
    self.data.starter_artists = picked;
    self.ui.home.starter.reset();
    // A row being built from other seeds would not hold these artists: its reply is dropped.
    self.ui.home.songs_busy = false;
    self.ui.home.radio_wanted = false;
    self.ui.home.songs_token += 1;
    let mut effects = vec![self.data_changed()];
    let row = self.generate_song_mixes(false);
    if row.is_empty() && self.starter_card_shown() {
      effects.push(toast_effect("Couldn't load recommendations"));
    }
    effects.extend(row);
    effects
  }
}

#[cfg(test)]
#[path = "starter_tests.rs"]
mod tests;
