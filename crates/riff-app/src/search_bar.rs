//! The search bar: what its panel lists, the links it opens and the ideas asked from YouTube while typing.

use crate::app::{App, Effect};
use crate::i18n::UI_KEYS;
use crate::library_search::{LibraryHit, LibraryIndex};
use crate::link::{self, Link};
use crate::manage::ManageMessage;
use crate::screens::Screen;
use crate::theme::icons;
use crate::ui::{ReplyTag, SearchState};
use crate::update::{get_json, post_json, toast_effect, toast_effect_kind, tracks_of};
use crate::user_data::{SavedAlbum, SearchEntry, Track};
use crate::widgets::toast::ToastKind;
use serde_json::{Value, json};
use std::time::Duration;

const LIBRARY_LINES: usize = 6;
/// History lines with something typed; [`UserData::search_history_matching`] bounds those of an empty field.
///
/// [`UserData::search_history_matching`]: crate::user_data::UserData::search_history_matching
const HISTORY_LINES_TYPED: usize = 4;
const SUGGESTION_LINES: usize = 5;
const SUGGEST_MIN_CHARS: usize = 2;
const SUGGEST_DELAY: Duration = Duration::from_millis(250);
/// More characters added at once than a keystroke or an input method adds: the text was pasted.
const TYPED_AT_ONCE: usize = 3;

/// What one line of the panel shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Card {
  pub title: String,
  pub subtitle: String,
  pub thumb: Option<String>,
  /// Glyph in place of a missing picture.
  pub icon: &'static str,
  /// Artist: round picture.
  pub round: bool,
  pub verified: bool,
  pub explicit: bool,
}

/// A line of the panel that can be chosen, with its rank in its own part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelRow {
  /// "Open the whole playlist", alone in the panel.
  OpenList,
  Library(usize),
  History(usize),
  Suggestion(usize),
}

impl SearchState {
  /// The lines of the panel, from top to bottom.
  #[must_use]
  pub fn panel_rows(&self) -> Vec<PanelRow> {
    if self.open_list.is_some() {
      return vec![PanelRow::OpenList];
    }
    (0..self.library.len())
      .map(PanelRow::Library)
      .chain((0..self.history.len()).map(PanelRow::History))
      .chain((0..self.suggestions.len()).map(PanelRow::Suggestion))
      .collect()
  }

  #[must_use]
  pub fn panel_shown(&self) -> bool {
    self.history_open
      && (self.ask
        || self.open_list.is_some()
        || !(self.library.is_empty() && self.history.is_empty() && self.suggestions.is_empty()))
  }

  /// The panel closes: nothing stays chosen.
  pub(crate) fn close_panel(&mut self) {
    self.history_open = false;
    self.hover = None;
    self.selected = None;
    self.open_list = None;
  }
}

/// Characters that `new` added to `old`, in one stretch.
fn inserted(old: &str, new: &str) -> usize {
  let kept = old
    .chars()
    .zip(new.chars())
    .take_while(|(a, b)| a == b)
    .count();
  let old_left = old.chars().count() - kept;
  let new_left = new.chars().count() - kept;
  let kept_end = old
    .chars()
    .rev()
    .zip(new.chars().rev())
    .take(old_left.min(new_left))
    .take_while(|(a, b)| a == b)
    .count();
  new_left - kept_end
}

fn history_card(app: &App, entry: &SearchEntry) -> Card {
  let kind = entry.kind.as_deref();
  let label = app.i18n.t(match kind {
    Some("track") => "Track",
    Some("artist") => "Artist",
    _ => "Search",
  });
  Card {
    title: app
      .i18n
      .name(entry.title.as_deref().unwrap_or_default())
      .to_string(),
    subtitle: match entry.subtitle.as_deref().filter(|sub| !sub.is_empty()) {
      Some(sub) => format!("{label} \u{2022} {}", app.i18n.name(sub)),
      None => label,
    },
    thumb: entry.thumb_url(),
    icon: if kind == Some("artist") {
      icons::SH_ARTIST
    } else {
      icons::SEARCH
    },
    round: kind == Some("artist"),
    verified: kind == Some("artist") && entry.is_verified(),
    explicit: kind == Some("track") && entry.is_explicit(),
  }
}

fn library_card(app: &App, hit: &LibraryHit) -> Card {
  let with = |kind: &str, detail: &str| {
    let kind = app.i18n.t(kind);
    if detail.is_empty() {
      kind
    } else {
      format!("{kind} \u{2022} {detail}")
    }
  };
  match hit {
    LibraryHit::Track(track) => Card {
      title: app.i18n.name(track.title_text()).to_string(),
      subtitle: with(
        "Track",
        app.i18n.name(track.artist.as_deref().unwrap_or("")),
      ),
      thumb: track.thumb_url(),
      icon: icons::MUSIC_NOTE,
      ..Card::default()
    },
    LibraryHit::Artist { name, avatar } => Card {
      title: app.i18n.name(name).to_string(),
      subtitle: app.i18n.t("Artist"),
      thumb: avatar.clone(),
      icon: icons::SH_ARTIST,
      round: true,
      ..Card::default()
    },
    LibraryHit::Playlist {
      name,
      tracks,
      cover,
      ..
    } => Card {
      title: name.clone(),
      subtitle: with(
        "Playlist",
        &app.i18n.count(*tracks, "1 track", "{count} tracks"),
      ),
      thumb: cover.clone(),
      icon: icons::QUEUE_MUSIC,
      ..Card::default()
    },
    LibraryHit::Album(album) => Card {
      title: app
        .i18n
        .name(album.title.as_deref().unwrap_or_default())
        .to_string(),
      subtitle: with(
        album.kind.as_deref().unwrap_or("Album"),
        app.i18n.name(album.artist.as_deref().unwrap_or("")),
      ),
      thumb: album.cover.clone(),
      icon: icons::ALBUM,
      ..Card::default()
    },
  }
}

impl App {
  /// The parts of the panel that depend on the field, the library, the history and the setting.
  pub(crate) fn refresh_search_panel(&mut self) {
    let typed = self.ui.search.input.trim();
    let library = if typed.is_empty() {
      Vec::new()
    } else {
      self
        .library_index
        .get_or_insert_with(|| LibraryIndex::build(&self.data))
        .find(&self.data, typed, LIBRARY_LINES)
    };
    let library = library
      .into_iter()
      .map(|hit| {
        let card = library_card(self, &hit);
        (hit, card)
      })
      .collect();
    let lines = if self.ui.search.input.is_empty() {
      usize::MAX
    } else {
      HISTORY_LINES_TYPED
    };
    let history = self
      .data
      .search_history_matching(&self.ui.search.input)
      .into_iter()
      .take(lines)
      .map(|entry| history_card(self, entry))
      .collect();
    let ask = self.settings.search_suggestions.is_none() && self.suggestions_fit();
    let search = &mut self.ui.search;
    search.library = library;
    search.history = history;
    search.ask = ask;
  }

  /// The typed text is one YouTube can complete: not an address, and YouTube is the platform searched.
  fn suggestions_fit(&self) -> bool {
    let input = self.ui.search.input.trim();
    !input.is_empty()
      && matches!(self.data.platform.as_str(), "ytmusic" | "youtube")
      && link::parse(input).is_none()
      && !link::looks_like_url(input)
  }

  /// The typed text may be sent to Google now.
  fn may_suggest(&self) -> bool {
    self.settings.search_suggestions == Some(true)
      && !self.ui.home.offline
      && self.suggestions_fit()
      && self.ui.search.input.trim().chars().count() >= SUGGEST_MIN_CHARS
  }

  /// The wait before asking ideas for the typed text; any earlier wait or answer is now stale.
  pub(crate) fn suggest_later(&mut self) -> Option<Effect> {
    self.ui.search.suggest_token += 1;
    if self.may_suggest() {
      return Some(Effect::SuggestWait(
        self.ui.search.suggest_token,
        SUGGEST_DELAY,
      ));
    }
    self.ui.search.suggestions.clear();
    None
  }

  pub(crate) fn suggest_due(&mut self, token: u64) -> Vec<Effect> {
    let search = &self.ui.search;
    if token != search.suggest_token || !search.history_open || !self.may_suggest() {
      return Vec::new();
    }
    vec![get_json(
      ReplyTag::Suggest { token },
      "/api/ytm/suggest",
      vec![("q".to_string(), self.ui.search.input.trim().to_string())],
    )]
  }

  /// A failure shows nothing.
  pub(crate) fn suggest_reply(&mut self, token: u64, result: Result<Value, String>) {
    if token != self.ui.search.suggest_token || !self.may_suggest() {
      return;
    }
    let Some(found) = result
      .ok()
      .filter(|value| value["success"].as_bool() == Some(true))
    else {
      return;
    };
    // The chosen line must stay the one the user saw.
    if let Some(selected) = self.ui.search.selected
      && matches!(
        self.ui.search.panel_rows().get(selected),
        Some(PanelRow::Suggestion(_))
      )
    {
      self.ui.search.selected = None;
    }
    self.ui.search.suggestions = found["suggestions"]
      .as_array()
      .into_iter()
      .flatten()
      .filter_map(Value::as_str)
      .take(SUGGESTION_LINES)
      .map(str::to_string)
      .collect();
  }

  pub(crate) fn suggest_consent(&mut self, allowed: bool) -> Vec<Effect> {
    self.settings.search_suggestions = Some(allowed);
    self.ui.search.ask = false;
    let mut effects = self.save_settings();
    effects.extend(self.suggest_later());
    // The click on the button took the focus of the field.
    effects.push(Effect::FocusId(crate::screens::chrome::SEARCH_ID));
    effects
  }

  /// The panel opens on the field.
  pub(crate) fn open_search_panel(&mut self) {
    let search = &mut self.ui.search;
    search.history_open = true;
    search.selected = None;
    search.open_list = None;
    self.refresh_search_panel();
  }

  /// A change of the field. A pasted link opens at once; a typed one waits for Enter.
  pub(crate) fn search_typed(&mut self, text: String) -> Vec<Effect> {
    if inserted(&self.ui.search.input, &text) > TYPED_AT_ONCE
      && let Some(link) = link::parse(&text)
    {
      return self.open_link(link);
    }
    let had_selection = self.ui.search.selected.is_some();
    let search = &mut self.ui.search;
    search.history_open = true;
    search.hover = None;
    search.selected = None;
    search.open_list = None;
    let typed = text.trim().to_lowercase();
    // Kept while the new ones are on their way.
    search
      .suggestions
      .retain(|idea| idea.to_lowercase().starts_with(&typed));
    let empty = typed.is_empty();
    search.input = text;
    let mut effects: Vec<Effect> = self.suggest_later().into_iter().collect();
    if had_selection {
      effects.push(Effect::SearchPanelScroll(0.0));
    }
    if empty && self.screen == Screen::Search {
      effects.extend(self.leave_search());
    }
    self.refresh_search_panel();
    effects
  }

  pub(crate) fn move_selection(&mut self, down: bool) -> Vec<Effect> {
    if !self.ui.search.panel_shown() {
      return Vec::new();
    }
    let count = self.ui.search.panel_rows().len();
    if count == 0 {
      return Vec::new();
    }
    let selected = match self.ui.search.selected {
      Some(at) if down => (at + 1) % count,
      Some(at) => (at + count - 1) % count,
      None if down => 0,
      None => count - 1,
    };
    self.ui.search.selected = Some(selected);
    vec![Effect::SearchPanelScroll(
      crate::screens::search_panel::reveal_offset(self, selected),
    )]
  }

  /// Enter in the field: the chosen line, otherwise the search or the link.
  pub(crate) fn search_enter(&mut self) -> Vec<Effect> {
    let search = &self.ui.search;
    let row = search
      .selected
      .filter(|_| search.history_open)
      .and_then(|at| search.panel_rows().get(at).copied());
    match row {
      Some(PanelRow::OpenList) => self.open_linked_playlist(),
      Some(PanelRow::Library(index)) => self.open_library_line(index),
      Some(PanelRow::History(index)) => self.open_history_entry(index),
      Some(PanelRow::Suggestion(index)) => self.open_suggestion(index),
      None => self.submit_search(),
    }
  }

  pub(crate) fn submit_search(&mut self) -> Vec<Effect> {
    match link::parse(&self.ui.search.input) {
      Some(link) => self.open_link(link),
      None => self.open_search(self.ui.search.input.clone()),
    }
  }

  pub(crate) fn open_suggestion(&mut self, index: usize) -> Vec<Effect> {
    let Some(query) = self.ui.search.suggestions.get(index).cloned() else {
      return Vec::new();
    };
    self.ui.search.input.clone_from(&query);
    self.open_search(query)
  }

  /// A title plays like a history row; the other lines open their page.
  pub(crate) fn open_library_line(&mut self, index: usize) -> Vec<Effect> {
    let Some((hit, _)) = self.ui.search.library.get(index) else {
      return Vec::new();
    };
    let hit = hit.clone();
    self.ui.search.close_panel();
    self.ui.search.link_run += 1;
    if let LibraryHit::Track(track) = hit {
      if !self.settings.private_listening {
        self.data.record_search_track(&track, self.clock.ms());
      }
      if self.jam.is_some() {
        return self.jam_play_now(vec![*track]);
      }
      return self.start_track_radio(*track);
    }
    self.ui.search.input.clear();
    match hit {
      LibraryHit::Track(_) => Vec::new(),
      LibraryHit::Artist { name, .. } => self.open_artist(&name),
      LibraryHit::Playlist { id, .. } => self.open_playlist(id),
      LibraryHit::Album(album) => self.open_album(*album, None, Vec::new()),
    }
  }

  fn open_link(&mut self, link: Link) -> Vec<Effect> {
    let search = &mut self.ui.search;
    search.link_run += 1;
    search.suggest_token += 1;
    search.input.clear();
    search.suggestions.clear();
    search.close_panel();
    match link {
      Link::Video { id, list, radio } => {
        if let Some(list) = list {
          self.ui.search.open_list = Some(list);
          self.ui.search.history_open = true;
        }
        self.refresh_search_panel();
        let tag = ReplyTag::LinkSong {
          run: self.ui.search.link_run,
          track_gen: self.player.track_gen,
          radio,
        };
        vec![post_json(tag, "/api/ytm-songs", &json!({ "ids": [id] }))]
      }
      Link::List(id) => self.open_linked_list(id),
      Link::Artist(id) => self.show_artist("", Some(id)),
      Link::Song(id) => {
        let tag = ReplyTag::LinkSong {
          run: self.ui.search.link_run,
          track_gen: self.player.track_gen,
          radio: false,
        };
        vec![get_json(
          tag,
          "/api/ytm/link-track",
          vec![("id".to_string(), id)],
        )]
      }
      Link::Album(id) => {
        let album = SavedAlbum {
          id: Some(id),
          kind: Some("Album".to_string()),
          ..SavedAlbum::default()
        };
        self.open_album(album, None, Vec::new())
      }
      Link::Import(kind, url) => {
        let effects = self.update_manage(ManageMessage::OpenImport(kind));
        self.ui.manage.import.url = url;
        effects
      }
      Link::SoundCloud { url, title } => {
        let track = Track {
          id: Some(url.clone()),
          title: Some(title),
          url: Some(url),
          platform: Some("soundcloud".to_string()),
          ..Track::default()
        };
        self.play_linked(track, false)
      }
      Link::Private => vec![toast_effect(
        "This list belongs to an account, Riff cannot open it",
      )],
      Link::Shared(list) => self.open_shared_list(*list),
    }
  }

  /// The page of a list known by its id only: its name comes with its tracks.
  fn open_linked_list(&mut self, id: String) -> Vec<Effect> {
    let kind = if id.starts_with("MPRE") {
      "Album"
    } else {
      "Playlist"
    };
    let album = SavedAlbum {
      id: Some(id.clone()),
      ytm_id: Some(id),
      kind: Some(kind.to_string()),
      ..SavedAlbum::default()
    };
    self.open_album(album, None, Vec::new())
  }

  pub(crate) fn open_linked_playlist(&mut self) -> Vec<Effect> {
    let Some(id) = self.ui.search.open_list.take() else {
      return Vec::new();
    };
    self.ui.search.close_panel();
    self.open_linked_list(id)
  }

  /// A linked title, alone or followed by its radio.
  fn play_linked(&mut self, track: Track, radio: bool) -> Vec<Effect> {
    if self.jam.is_some() {
      return self.jam_play_now(vec![track]);
    }
    if radio {
      return self.start_track_radio(track);
    }
    self.play_alone(track)
  }

  /// Dropped when another link was opened or another track started since it was asked.
  pub(crate) fn link_reply(
    &mut self,
    run: u64,
    track_gen: u64,
    radio: bool,
    result: Result<Value, String>,
  ) -> Vec<Effect> {
    if (run, track_gen) != (self.ui.search.link_run, self.player.track_gen) {
      return Vec::new();
    }
    let value = result.unwrap_or_default();
    match tracks_of(&value["tracks"]).into_iter().next() {
      Some(track) => self.play_linked(track, radio),
      None => {
        // What the link of another service tells; a video link only fails.
        let told = value["error"]
          .as_str()
          .filter(|error| UI_KEYS.contains(error))
          .unwrap_or("This link could not be opened");
        let title = value["title"].as_str().unwrap_or_default();
        let told = self.i18n.t(told).replace("{title}", title);
        vec![toast_effect_kind(&told, ToastKind::Error)]
      }
    }
  }
}

#[cfg(test)]
#[path = "search_bar_tests.rs"]
mod tests;
