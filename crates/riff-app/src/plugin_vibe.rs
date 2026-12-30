//! `vibe` of the plugins, answered on this computer. With `search` alone a plugin gets its own titles back and
//! nothing of the listener: the reserve only has pages for titles that were heard, so even an empty answer would tell.

use crate::app::App;
use crate::plugins::confine_plugin_track;
use crate::song_mixes::{Rules, work_of};
use crate::taste::song_id;
use crate::user_data::Track;
use riff_plugins::track as plugin_track;
use riff_taste::{Page, SongId};
use serde_json::{Value, json};
use std::collections::HashSet;

/// Titles read from each list of the body.
const MAX_TRACKS: usize = 200;
/// Texts read from each `avoid` list, and the longest one that can name a title or an artist.
const MAX_TEXTS: usize = 2_000;
const MAX_TEXT_BYTES: usize = 2_500;

/// Neighbours looked at, on the UI thread: each one is compared with every like.
const MAX_LOOKED_AT: usize = 200;

/// The body a plugin gave, read and bounded.
struct Asked {
  seeds: Vec<Track>,
  favorites: Vec<Track>,
  history: Vec<Track>,
  /// `keys` (identifiers included) and `artists`.
  avoid: Value,
  limit: usize,
}

impl Asked {
  fn read(body: &Value) -> Self {
    let tracks = |key: &str| -> Vec<Track> {
      body[key]
        .as_array()
        .into_iter()
        .flatten()
        .take(MAX_TRACKS)
        .filter_map(plugin_track::incoming)
        .filter_map(|value| serde_json::from_value::<Track>(value).ok())
        .map(|mut track| {
          confine_plugin_track(&mut track);
          track
        })
        .collect()
    };
    let texts = |key: &str| {
      body["avoid"][key]
        .as_array()
        .into_iter()
        .flatten()
        .take(MAX_TEXTS)
        .filter_map(Value::as_str)
        .filter(|text| text.len() <= MAX_TEXT_BYTES)
    };
    let limit = match &body["limit"] {
      Value::Number(number) => number.as_f64(),
      Value::String(text) => text.trim().parse::<f64>().ok(),
      _ => None,
    };
    Self {
      seeds: tracks("seeds"),
      favorites: tracks("favorites"),
      history: tracks("history"),
      avoid: json!({
        "keys": texts("keys").chain(texts("ids")).collect::<Vec<_>>(),
        "artists": texts("artists").collect::<Vec<_>>(),
      }),
      limit: limit
        .filter(|limit| !limit.is_nan())
        .map_or(10, |limit| limit.clamp(4.0, 16.0) as usize),
    }
  }

  /// The titles the answer starts from.
  fn start(&self) -> &[Track] {
    [&self.seeds, &self.favorites, &self.history]
      .into_iter()
      .find(|tracks| !tracks.is_empty())
      .map_or(&[], Vec::as_slice)
  }

  fn given(&self) -> impl Iterator<Item = &Track> {
    self
      .seeds
      .iter()
      .chain(&self.favorites)
      .chain(&self.history)
  }
}

/// The answer without `library`. A free function: nothing of the application can reach it, not even the default
/// platform that [`App::plugin_track`] fills in.
fn own_titles(asked: &Asked) -> Value {
  let rules = Rules::avoiding(&asked.avoid);
  let mut songs = HashSet::new();
  asked
    .start()
    .iter()
    .filter(|track| !rules.refused(track) && songs.insert(work_of(track)))
    .take(asked.limit)
    .filter_map(|track| plugin_track::sanitize(&serde_json::to_value(track).ok()?))
    .collect()
}

impl App {
  /// `vibe(body)`. `library`: the plugin holds that permission.
  pub(crate) fn vibe(&self, body: &Value, library: bool) -> Value {
    let asked = Asked::read(body);
    if library && self.settings.home_wave {
      let found = self.vibe_neighbours(&asked);
      if !found.is_empty() {
        return Value::Array(found);
      }
    }
    own_titles(&asked)
  }

  /// Neighbours, in the reserve, of the titles given: the first of each, then the second of each.
  fn vibe_neighbours(&self, asked: &Asked) -> Vec<Value> {
    let pages: Vec<Page> = asked
      .start()
      .iter()
      .filter_map(|track| self.reserve.page(&song_id(track, &self.data.platform)))
      .collect();
    let Some(deepest) = pages.iter().map(|page| page.neighbours().len()).max() else {
      return Vec::new();
    };
    let now = self.clock.moment();
    let playable = self.taste_playable();
    let mut seen = HashSet::new();
    let ids: Vec<&SongId> = (0..deepest)
      .flat_map(|rank| {
        pages
          .iter()
          .filter_map(move |page| page.neighbours().get(rank))
      })
      .filter(|&id| {
        seen.insert(id)
          && !self.reserve.is_lost(id, now)
          && !self.taste_refuses(id)
          && playable
            .as_ref()
            .is_none_or(|playable| playable.contains(id))
      })
      .take(MAX_LOOKED_AT)
      .collect();
    if ids.is_empty() {
      return Vec::new();
    }
    let rules = Rules::new(&self.data, &self.stats, &asked.avoid);
    let given: HashSet<&str> = asked
      .given()
      .filter_map(|track| track.id.as_deref())
      .collect();
    let mut songs: HashSet<String> = asked.given().map(work_of).collect();
    self
      .tracks_of_songs(&ids)
      .into_iter()
      .flatten()
      .filter(|track| {
        track.id.as_deref().is_some_and(|id| !given.contains(id))
          && rules.fresh(track)
          && !self.data.is_blocked(track)
          && songs.insert(work_of(track))
      })
      .take(asked.limit)
      .map(|track| self.plugin_track(&track))
      .collect()
  }
}

#[cfg(test)]
#[path = "plugin_vibe_tests.rs"]
mod tests;
