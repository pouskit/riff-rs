//! Lists of tracks on the keyboard: which row has the ring, and what the keys do to it.

use crate::app::{App, Effect, Message};
use crate::screens::{Screen, album, artist, listening};
use crate::ui::{ListId, RowFocus, TrackCommand, UiMessage};
use crate::widgets::list_focus::{Reveal, RowKey, RowMark, Shown, list_focus};
use iced::Element;
use std::ops::Range;

/// Container of the virtual rows of the search results, under the card and the strips.
pub(crate) const SEARCH_BLOCK_ID: &str = "list-search-block";

/// `scrollable` of the page that shows `list`.
const fn page_id(list: ListId) -> &'static str {
  match list {
    ListId::Album => album::PAGE_ID,
    ListId::Artist | ListId::ArtistVideos => artist::PAGE_ID,
    ListId::Listening => listening::PAGE_ID,
    _ => list.scroll_id(),
  }
}

/// Distance from a row of `list` to the next.
fn pitch(app: &App, list: ListId) -> f32 {
  match list {
    ListId::Artist | ListId::ArtistVideos => crate::theme::tokens::artist::ROW_PITCH,
    _ => app.ui.list(list).row_height,
  }
}

/// Whether the arrow keys are on this row and its list has the keyboard.
pub(crate) fn cursor(app: &App, list: ListId, index: usize) -> bool {
  app
    .ui
    .row_focus
    .is_some_and(|row| row.held && row.list == list && row.index == index)
}

/// The rows of `list` as one stop of Tab, driven by the arrow keys.
pub(crate) fn keyed<'a>(
  app: &'a App,
  list: ListId,
  content: impl Into<Element<'a, Message>>,
) -> crate::widgets::list_focus::ListFocus<'a, Message> {
  let held = app
    .ui
    .row_focus
    .is_some_and(|row| row.held && row.list == list);
  list_focus(
    list,
    held,
    content,
    move |key, shown| Message::Ui(UiMessage::ListKey(list, key, shown)),
    move |focused, shown| Message::Ui(UiMessage::ListFocus(list, focused, shown)),
  )
  .rows(app.rows(list).len(), pitch(app, list))
  .epoch(app.ui.list_epoch)
}

impl App {
  /// Rows the arrow keys can be on: of the queue, only the tracks to come.
  pub(crate) fn rows(&self, list: ListId) -> Range<usize> {
    let len = self.list_len(list);
    match list {
      ListId::Queue => len - self.player.up_next().len().min(len)..len,
      _ => 0..len,
    }
  }

  /// Something over the page has the keyboard.
  fn list_keys_blocked(&self) -> bool {
    self.menu.is_some()
      || self.dialog.is_some()
      || self.ui.modal.is_some()
      || self.ui.editor.is_some()
      || self.ui.theme_editor.is_some()
      || self.lyrics.editor.is_some()
      || self.lyrics.sync.is_some()
      || self.lyrics.tvk_open
      || self.screen == Screen::Settings
      || self.import_waiting()
      || self.compact_layout()
  }

  /// The list an arrow typed outside of any goes to.
  fn main_list(&self) -> Option<ListId> {
    if self.expanded_shown() {
      return Some(ListId::Queue);
    }
    Some(match self.screen {
      Screen::Liked => ListId::Favorites,
      Screen::PlaylistDetail => ListId::Playlist,
      Screen::Library => ListId::Local,
      Screen::History => ListId::History,
      Screen::Search => ListId::Search,
      Screen::Album => ListId::Album,
      Screen::Artist => ListId::Artist,
      Screen::Listening => ListId::Listening,
      _ => return None,
    })
  }

  pub(crate) fn loose_row_key(&mut self, key: RowKey) -> Vec<Effect> {
    if self.list_keys_blocked() {
      return Vec::new();
    }
    if key == RowKey::Remove {
      // Only the selection: no ring shows which row would go.
      return if !self.ui.selection.is_empty()
        && matches!(
          self.ui.selection_list,
          Some(ListId::Local | ListId::Playlist)
        ) {
        self.selection_remove()
      } else {
        Vec::new()
      };
    }
    let Some(list) = self.main_list().filter(|&list| !self.rows(list).is_empty()) else {
      return Vec::new();
    };
    if let Some(row) = &mut self.ui.row_focus {
      row.held = false;
    }
    vec![Effect::FocusList { list, key }]
  }

  /// Row the ring starts from in `list`: the one it was last on if still on screen (`true`), else the first one there.
  fn ring_start(&self, list: ListId, rows: &Range<usize>, shown: Shown) -> (usize, bool) {
    match self.ui.row_focus {
      Some(row)
        if row.list == list
          && rows.contains(&row.index)
          && (row.held || (shown.first..shown.end).contains(&row.index)) =>
      {
        (row.index, true)
      }
      _ => (shown.first.clamp(rows.start, rows.end - 1), false),
    }
  }

  pub(crate) fn list_focus_changed(&mut self, list: ListId, focused: bool, shown: Shown) {
    if !focused {
      if let Some(row) = &mut self.ui.row_focus
        && row.list == list
      {
        row.held = false;
      }
      return;
    }
    let rows = self.rows(list);
    // Back by Tab: the same row, on screen or not.
    let index = match self.ui.row_focus {
      Some(row) if row.list == list && rows.contains(&row.index) => row.index,
      _ => shown.first.max(rows.start),
    };
    // Held even without a row: the list sends this again until the app agrees.
    self.ui.row_focus = Some(RowFocus {
      list,
      index,
      held: true,
    });
  }

  pub(crate) fn list_key(&mut self, list: ListId, key: RowKey, shown: Shown) -> Vec<Effect> {
    let rows = self.rows(list);
    // Under the expanded player the page still has its list.
    if self.list_keys_blocked()
      || rows.is_empty()
      || (list != ListId::Queue && self.expanded_shown())
    {
      return Vec::new();
    }
    let last = rows.end - 1;
    let (at, moves) = match self.ui.row_focus {
      // The list may have shrunk under the ring.
      Some(row) if row.held && row.list == list => (row.index.clamp(rows.start, last), true),
      _ => self.ring_start(list, &rows, shown),
    };
    let step = if moves { 1 } else { 0 };
    let page = if moves { shown.page } else { 0 };
    let index = match key {
      RowKey::Up => at.saturating_sub(step),
      RowKey::Down => at + step,
      RowKey::PageUp => at.saturating_sub(page),
      RowKey::PageDown => at + page,
      RowKey::Home => rows.start,
      RowKey::End => last,
      RowKey::Remove => at,
    }
    .clamp(rows.start, last);
    self.ui.row_focus = Some(RowFocus {
      list,
      index,
      held: true,
    });
    // The wheel may have taken the ring out of view: a first Delete only brings it back.
    if key == RowKey::Remove && moves && (shown.first..shown.end).contains(&index) {
      return self.remove_ringed(list, index);
    }
    vec![self.reveal_row(list, index)]
  }

  fn reveal_row(&self, list: ListId, index: usize) -> Effect {
    let (block, lead) = match list {
      ListId::Search => (
        SEARCH_BLOCK_ID,
        self.ui.search.page().head.min(self.list_len(list)),
      ),
      _ => (list.focus_id(), self.rows(list).start),
    };
    Effect::RevealRow(Reveal {
      page: page_id(list),
      block,
      lead,
      pitch: pitch(self, list),
      row: RowMark { list, index },
      first: index == self.rows(list).start,
    })
  }

  /// Delete on the ring: the selection of the list if it has one, else the row. The ring stays at the same rank.
  fn remove_ringed(&mut self, list: ListId, index: usize) -> Vec<Effect> {
    let effects = if !self.ui.selection.is_empty() && self.ui.selection_list == Some(list) {
      if !matches!(list, ListId::Local | ListId::Playlist) {
        return Vec::new();
      }
      self.selection_remove()
    } else {
      let Some(track) = self.list_track(list, index).cloned() else {
        return Vec::new();
      };
      match list {
        ListId::Playlist => self.remove_playlist_tracks(std::slice::from_ref(&track)),
        ListId::Local => self.track_command(track, TrackCommand::RemoveLocal),
        ListId::Queue => self.track_command(track, TrackCommand::RemoveFromQueue(index)),
        ListId::Favorites => self.track_command(track, TrackCommand::ToggleFavorite),
        _ => return Vec::new(),
      }
    };
    let rows = self.rows(list);
    if let Some(row) = &mut self.ui.row_focus
      && !rows.is_empty()
    {
      row.index = row.index.clamp(rows.start, rows.end - 1);
    }
    effects
  }

  /// Ctrl+Z: gives back the removal whose toast still offers it.
  pub(crate) fn undo_last(&mut self) -> Vec<Effect> {
    let offered = self.undo.as_ref().map(|(generation, _)| *generation);
    match offered {
      Some(generation)
        if self.toasts.holds_undo(generation)
          && self.ui.editor.is_none()
          && self.ui.theme_editor.is_none() =>
      {
        self.undo_removal(generation)
      }
      _ => Vec::new(),
    }
  }
}

#[cfg(test)]
#[path = "list_keys_tests.rs"]
mod tests;
