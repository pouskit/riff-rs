//! The results of the search screen: one page per tab for the query typed, and their following rows.

use crate::app::{App, Effect, Message};
use crate::library;
use crate::screens::Screen;
use crate::ui::{ArtistHit, ListId, ReplyTag, SearchFilter, SearchNext, SearchPage, SearchTop};
use crate::update::{toast_effect, tracks_of};
use crate::user_data::{SavedAlbum, Track};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Tracks of a page of `/api/search`.
const PLAIN_PAGE: usize = 12;
/// Past searches an empty page offers.
const RECENT_QUERIES: usize = 5;
/// Kept per tab, whatever the number of pages.
const MAX_TRACKS: usize = 500;
const MAX_CARDS: usize = 100;

fn non_empty(value: &Value, key: &str) -> Option<String> {
  value[key]
    .as_str()
    .filter(|text| !text.is_empty())
    .map(str::to_string)
}

fn track_of(item: &Value) -> Option<Track> {
  let mut item = item.clone();
  item.as_object_mut()?.remove("kind");
  let mut track: Track = serde_json::from_value(item).ok()?;
  // Unknown values stay empty: a later page may bring them.
  track.duration = track.duration.filter(|seconds| *seconds > 0.0);
  track.album = track.album.filter(|album| !album.is_empty());
  track
    .id
    .as_deref()
    .is_some_and(|id| !id.is_empty())
    .then_some(track)
}

/// An album or a playlist, as saved in the library: `type` stays the English word of the core.
pub(crate) fn list_of(item: &Value) -> Option<SavedAlbum> {
  Some(SavedAlbum {
    id: Some(non_empty(item, "id")?),
    title: non_empty(item, "title"),
    artist: non_empty(item, "artist"),
    cover: non_empty(item, "cover"),
    year: non_empty(item, "year"),
    kind: non_empty(item, "type"),
    ..SavedAlbum::default()
  })
}

pub(crate) fn artist_of(item: &Value) -> Option<ArtistHit> {
  Some(ArtistHit {
    id: non_empty(item, "id")?,
    name: non_empty(item, "name")?,
    avatar: non_empty(item, "avatar"),
    fans: item["fans"].as_u64().unwrap_or(0),
  })
}

/// A reply of `/api/ytm/search` for the tab `filter`.
fn ytm_page(value: &Value, filter: SearchFilter) -> SearchPage {
  let mut page = SearchPage::default();
  let mut seen = HashSet::new();
  let top = &value["top"];
  page.top = match top["kind"].as_str() {
    Some(kind @ ("song" | "video")) => track_of(top).map(|track| {
      seen.extend(track.id.clone());
      page.tracks.push(track);
      SearchTop::Track {
        video: kind == "video",
      }
    }),
    Some("artist") => artist_of(top).map(SearchTop::Artist),
    Some("album" | "playlist") => list_of(top).map(|list| SearchTop::List(Box::new(list))),
    _ => None,
  };
  for item in value["items"].as_array().into_iter().flatten() {
    let new = item["id"]
      .as_str()
      .is_some_and(|id| !seen.contains(id) && seen.insert(id.to_string()));
    if !new {
      continue;
    }
    match item["kind"].as_str() {
      Some(kind @ ("song" | "video")) => {
        let Some(track) = track_of(item) else {
          continue;
        };
        if kind == "video" && filter == SearchFilter::All {
          page.videos.extend(track.id.clone());
        }
        page.tracks.push(track);
      }
      Some("artist") => page.artists.extend(artist_of(item)),
      Some("album") => page.albums.extend(list_of(item)),
      Some("playlist") => page.playlists.extend(list_of(item)),
      _ => {}
    }
  }
  page.tracks.truncate(MAX_TRACKS);
  page.albums.truncate(MAX_CARDS);
  page.artists.truncate(MAX_CARDS);
  page.playlists.truncate(MAX_CARDS);
  if filter == SearchFilter::All {
    page.head = page.tracks.len();
  }
  page.next = match non_empty(value, "continuation") {
    Some(token) => SearchNext::Token(token),
    // The songs follow the All results of YouTube Music, not the videos given in its place.
    None
      if filter == SearchFilter::All
        && value["fallback"].as_bool() != Some(true)
        && !is_empty(&page) =>
    {
      SearchNext::Songs
    }
    None => SearchNext::End,
  };
  page
}

fn plain_page(value: &Value, tracks: Vec<Track>) -> SearchPage {
  let has_more = !tracks.is_empty() && value["hasMore"].as_bool().unwrap_or(false);
  SearchPage {
    tracks,
    next: if has_more {
      SearchNext::Offset
    } else {
      SearchNext::End
    },
    ..SearchPage::default()
  }
}

/// Nothing to show at all.
#[must_use]
pub(crate) fn is_empty(page: &SearchPage) -> bool {
  page.top.is_none()
    && page.tracks.is_empty()
    && page.albums.is_empty()
    && page.artists.is_empty()
    && page.playlists.is_empty()
}

/// Adds the cards not there yet.
fn extend_cards<T>(cards: &mut Vec<T>, more: Vec<T>, same: impl Fn(&T, &T) -> bool) -> usize {
  let before = cards.len();
  for card in more {
    if cards.len() < MAX_CARDS && !cards.iter().any(|held| same(held, &card)) {
      cards.push(card);
    }
  }
  cards.len() - before
}

/// Appends the following page: no id twice, a track already there takes what it lacked.
fn append(page: &mut SearchPage, more: SearchPage) {
  let before = page.tracks.len();
  for track in more.tracks {
    let held = page.tracks.iter().position(|held| held.id == track.id);
    match held {
      Some(index) => {
        let held = &mut page.tracks[index];
        if held.duration.is_none() {
          held.duration = track.duration;
        }
        if held.album.is_none() {
          held.album = track.album;
        }
      }
      None if page.tracks.len() < MAX_TRACKS => page.tracks.push(track),
      None => {}
    }
  }
  let added = page.tracks.len() - before
    + extend_cards(&mut page.albums, more.albums, |a, b| a.id == b.id)
    + extend_cards(&mut page.playlists, more.playlists, |a, b| a.id == b.id)
    + extend_cards(&mut page.artists, more.artists, |a, b| a.id == b.id);
  let full = page.tracks.len() >= MAX_TRACKS
    || [page.albums.len(), page.artists.len(), page.playlists.len()].contains(&MAX_CARDS);
  // A page that brings nothing would be asked for again and again.
  page.next = if added == 0 || full {
    SearchNext::End
  } else {
    more.next
  };
}

fn search_effect(tag: ReplyTag, path: &'static str, query: Vec<(&str, String)>) -> Effect {
  Effect::CoreJson {
    tag,
    path,
    query: query
      .into_iter()
      .map(|(key, value)| (key.to_string(), value))
      .collect(),
    body: None,
    search: true,
  }
}

impl App {
  fn plain_request(&self, tag: ReplyTag, offset: usize) -> Effect {
    search_effect(
      tag,
      "/api/search",
      vec![
        ("q", self.ui.search.query.clone()),
        ("platform", self.data.platform.clone()),
        ("limit", PLAIN_PAGE.to_string()),
        ("offset", offset.to_string()),
      ],
    )
  }

  /// Asks for the first page of the tab `filter`.
  fn request_search_page(&mut self, filter: SearchFilter) -> Effect {
    let search = &mut self.ui.search;
    let token = search.token;
    let query = search.query.clone();
    let page = search.page_mut(filter);
    page.asked = true;
    page.loading = true;
    page.error = None;
    let tag = ReplyTag::Search { token, filter };
    if self.ui.search.plain {
      self.plain_request(tag, 0)
    } else {
      search_effect(
        tag,
        "/api/ytm/search",
        vec![("q", query), ("filter", filter.query().to_string())],
      )
    }
  }

  pub(crate) fn open_search(&mut self, query: String) -> Vec<Effect> {
    let query = query.trim().to_string();
    if query.is_empty() {
      return Vec::new();
    }
    let plain = self.data.platform != "ytmusic";
    let search = &mut self.ui.search;
    search.token += 1;
    search.query = query;
    search.plain = plain;
    search.recorded = false;
    search.pages = Default::default();
    search.close_panel();
    search.link_run += 1;
    let filter = search.shown();
    self.reset_search_view();
    // `renderM3SearchLoader` recreates the node, but `startButtonShapeSpinners` keeps `fromIdx`, `toIdx` and
    // `stepStart` while a `.m3-btn-shape-spinner` stays shown: `App::track_shape_spinners` dates the appearance and the disappearance.
    let request = self.request_search_page(filter);
    let mut effects = vec![Effect::AbortSearch];
    effects.extend(self.update(Message::Navigate(Screen::Search)));
    effects.push(Effect::SearchTop);
    effects.push(request);
    effects
  }

  /// The rows of another page replace those on screen.
  fn reset_search_view(&mut self) {
    self.ui.search.card_hover = None;
    self.ui.search.strips = [0.0; 3];
    self.ui.lists.remove(&ListId::Search);
    self.ui.forget_row_focus();
    if self.ui.selection_list == Some(ListId::Search) {
      self.clear_selection();
    }
    if self
      .ui
      .row_hover
      .is_some_and(|(list, _)| list == ListId::Search)
    {
      self.ui.row_hover = None;
    }
  }

  pub(crate) fn set_search_filter(&mut self, filter: SearchFilter) -> Vec<Effect> {
    if self.ui.search.filter == filter {
      return Vec::new();
    }
    self.ui.search.filter = filter;
    if self.ui.search.plain || self.ui.search.query.is_empty() {
      return Vec::new();
    }
    self.reset_search_view();
    let mut effects = vec![Effect::SearchTop];
    if !self.ui.search.page().asked {
      effects.push(self.request_search_page(filter));
    }
    effects
  }

  pub(crate) fn search_reply(
    &mut self,
    token: u64,
    filter: SearchFilter,
    result: Result<Value, String>,
  ) -> Vec<Effect> {
    if token != self.ui.search.token {
      return Vec::new();
    }
    let plain = self.ui.search.plain;
    let shown = filter == self.ui.search.shown();
    let rows = if plain { "tracks" } else { "items" };
    let found = match result {
      Ok(value) if value["success"].as_bool() == Some(true) && value[rows].is_array() => Ok(value),
      Ok(value) => Err((
        value["error"]
          .as_str()
          .unwrap_or("Failed to load search results")
          .to_string(),
        value["offline"].as_bool() != Some(true),
      )),
      Err(reason) => Err((reason, false)),
    };
    let value = match found {
      Ok(value) => value,
      Err((reason, refused)) => {
        let page = self.ui.search.page_mut(filter);
        page.loading = false;
        page.error = Some(reason);
        if shown {
          self.entered_error();
        }
        return if refused && self.data.platform == "ytmusic" {
          vec![toast_effect("YouTube Music is unavailable")]
        } else {
          Vec::new()
        };
      }
    };
    let query = self.ui.search.query.clone();
    let mut page = if plain {
      let tracks = library::rank_search_tracks(&query, tracks_of(&value["tracks"]));
      plain_page(&value, tracks)
    } else {
      // The order of YouTube Music is kept.
      ytm_page(&value, filter)
    };
    for track in &mut page.tracks {
      self.data.apply_rename(track);
    }
    page.asked = true;
    let first_thumb = page
      .tracks
      .first()
      .and_then(Track::thumb_url)
      .or_else(|| page.albums.first().and_then(|album| album.cover.clone()));
    let artist_on_top = matches!(page.top, Some(SearchTop::Artist(_)));
    *self.ui.search.page_mut(filter) = page;
    self.complete_durations();
    let mut effects = Vec::new();
    if !self.ui.search.recorded {
      self.ui.search.recorded = true;
      // `setSearchIconCover(firstThumb)`: only a successful search changes the thumbnail.
      self.ui.search.icon_cover.clone_from(&first_thumb);
      self
        .data
        .record_search_query(&query, first_thumb, self.clock.ms());
      effects.push(self.data_changed());
    }
    if shown {
      self.entered_rows(Screen::Search);
      if artist_on_top {
        self.entered_artist();
      }
    }
    effects
  }

  /// The rows that follow those of the tab on screen.
  pub(crate) fn search_more(&mut self) -> Vec<Effect> {
    let search = &mut self.ui.search;
    if search.query.is_empty() {
      return Vec::new();
    }
    let (token, filter, query) = (search.token, search.shown(), search.query.clone());
    let page = search.page_mut(filter);
    if page.loading || page.loading_more || page.more_failed || page.next == SearchNext::End {
      return Vec::new();
    }
    page.loading_more = true;
    let tag = ReplyTag::SearchMore { token, filter };
    let effect = match page.next.clone() {
      SearchNext::Offset => {
        let offset = page.tracks.len();
        self.plain_request(tag, offset)
      }
      SearchNext::Songs => search_effect(
        tag,
        "/api/ytm/search",
        vec![("q", query), ("filter", "songs".to_string())],
      ),
      SearchNext::Token(continuation) => {
        // The All results have no token of their own: theirs is the one of the songs that follow them.
        let asked = if filter == SearchFilter::All {
          SearchFilter::Songs
        } else {
          filter
        };
        search_effect(
          tag,
          "/api/ytm/search",
          vec![
            ("q", query),
            ("filter", asked.query().to_string()),
            ("continuation", continuation),
          ],
        )
      }
      SearchNext::End => return Vec::new(),
    };
    vec![effect]
  }

  pub(crate) fn search_more_reply(
    &mut self,
    token: u64,
    filter: SearchFilter,
    result: Result<Value, String>,
  ) {
    if token != self.ui.search.token {
      return;
    }
    let plain = self.ui.search.plain;
    let usable = |value: &Value| {
      if plain {
        value["tracks"].is_array()
      } else {
        value["success"].as_bool() == Some(true)
          && value["items"].is_array()
          && value["fallback"].as_bool() != Some(true)
      }
    };
    let Some(value) = result.ok().filter(usable) else {
      let page = self.ui.search.page_mut(filter);
      page.loading_more = false;
      page.more_failed = true;
      return;
    };
    let mut more = if plain {
      plain_page(&value, tracks_of(&value["tracks"]))
    } else {
      // Never parsed as All: these rows follow it, they have no top and no other follower.
      let asked = if filter == SearchFilter::All {
        SearchFilter::Songs
      } else {
        filter
      };
      ytm_page(&value, asked)
    };
    for track in &mut more.tracks {
      self.data.apply_rename(track);
    }
    let shown = filter == self.ui.search.shown();
    let page = self.ui.search.page_mut(filter);
    page.loading_more = false;
    let first = page.tracks.len();
    append(page, more);
    self.complete_durations();
    if shown {
      self.entered_more_rows(Screen::Search, first);
    }
  }

  /// Gives the rows without a duration the one Riff already has for the same id, from another reply of this search or
  /// from the library. Nothing is asked for it.
  fn complete_durations(&mut self) {
    let pages = &self.ui.search.pages;
    let missing: HashSet<&str> = pages
      .iter()
      .flat_map(|page| &page.tracks)
      .filter(|track| track.duration.is_none())
      .filter_map(|track| track.id.as_deref())
      .collect();
    if missing.is_empty() {
      return;
    }
    let data = &self.data;
    let known: HashMap<String, f64> = pages
      .iter()
      .flat_map(|page| &page.tracks)
      .chain(&data.favorites)
      .chain(data.playlists.iter().flat_map(|list| &list.tracks))
      .chain(&data.history)
      .chain(&data.local_files)
      .filter_map(|track| {
        let id = track.id.as_deref().filter(|id| missing.contains(id))?;
        let seconds = track.duration.filter(|seconds| *seconds > 0.0)?;
        Some((id.to_string(), seconds))
      })
      .collect();
    for page in &mut self.ui.search.pages {
      for track in page.tracks.iter_mut().filter(|t| t.duration.is_none()) {
        track.duration = track.id.as_ref().and_then(|id| known.get(id)).copied();
      }
    }
  }

  /// The last searches typed, without the one on screen.
  #[must_use]
  pub(crate) fn recent_queries(&self) -> Vec<&str> {
    let shown = library::normalize_match_text(&self.ui.search.query);
    self
      .data
      .search_history
      .iter()
      .filter(|entry| entry.kind.as_deref() == Some("query"))
      .filter_map(|entry| entry.query.as_deref().or(entry.title.as_deref()))
      .filter(|query| library::normalize_match_text(query) != shown)
      .take(RECENT_QUERIES)
      .collect()
  }

  /// "Search on SoundCloud" or back: the search on screen, on `platform`.
  pub(crate) fn search_on(&mut self, platform: String) -> Vec<Effect> {
    self.data.platform = platform;
    let mut effects = vec![self.data_changed()];
    effects.extend(self.search_again(self.ui.search.query.clone()));
    effects
  }

  /// A search run from the page itself: the field shows it.
  pub(crate) fn search_again(&mut self, query: String) -> Vec<Effect> {
    self.ui.search.input.clone_from(&query);
    self.open_search(query)
  }

  /// "Retry": the first page if it failed, else the following one.
  pub(crate) fn retry_search(&mut self) -> Vec<Effect> {
    let filter = self.ui.search.shown();
    let page = self.ui.search.page_mut(filter);
    if page.error.is_some() {
      return vec![self.request_search_page(filter)];
    }
    if !page.more_failed {
      return Vec::new();
    }
    page.more_failed = false;
    self.search_more()
  }
}

#[cfg(test)]
#[path = "search_results_tests.rs"]
mod tests;
