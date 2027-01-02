use super::*;
use crate::i18n::I18n;
use crate::jam::Role;
use crate::jam::state::JamState;
use crate::settings::NativeSettings;
use crate::ui::Modal;
use crate::user_data::{Track, UserData};
use crate::window::PersistedWindowState;
use iced::keyboard::{self, Modifiers, key};

fn track(index: usize) -> Track {
  Track {
    id: Some(format!("t{index}")),
    title: Some(format!("Song {index}")),
    platform: Some("ytmusic".to_string()),
    ..Track::default()
  }
}

fn app(favorites: usize) -> App {
  let data = UserData {
    autoplay: false,
    favorites: (0..favorites).map(track).collect(),
    ..UserData::default()
  };
  App::new(
    PersistedWindowState::default(),
    NativeSettings::default(),
    I18n::default(),
  )
  .with_data(data)
}

fn ui(app: &mut App, message: UiMessage) -> Vec<Effect> {
  app.update(Message::Ui(message))
}

fn on_liked(favorites: usize) -> App {
  let mut app = app(favorites);
  app.update(Message::Navigate(Screen::Liked));
  app
}

fn on_playlist(of: usize) -> (App, String) {
  let mut app = app(0);
  let tracks = (0..of).map(track).collect();
  let id = app
    .data
    .create_playlist("P", tracks, 1, 1)
    .expect("created");
  ui(&mut app, UiMessage::OpenPlaylist(id.clone()));
  (app, id)
}

/// Rows `first..end` on screen, ten rows a page.
fn shown(first: usize, end: usize) -> Shown {
  Shown {
    first,
    end,
    page: 10,
  }
}

fn press(app: &mut App, list: ListId, key: RowKey, on: Shown) -> Vec<Effect> {
  ui(app, UiMessage::ListKey(list, key, on))
}

fn held(app: &App) -> Option<usize> {
  app.ui.row_focus.filter(|row| row.held).map(|row| row.index)
}

fn revealed(effects: &[Effect]) -> Option<usize> {
  effects.iter().find_map(|effect| match effect {
    Effect::RevealRow(target) => Some(target.row.index),
    _ => None,
  })
}

fn ids(app: &App, playlist: &str) -> Vec<String> {
  app
    .data
    .playlist(playlist)
    .expect("playlist")
    .tracks
    .iter()
    .filter_map(|track| track.id.clone())
    .collect()
}

#[test]
fn end_then_down_stays_on_the_last_of_ten_thousand_rows() {
  let mut app = on_liked(10_000);
  let list = ListId::Favorites;
  assert_eq!(
    revealed(&press(&mut app, list, RowKey::End, shown(0, 12))),
    Some(9_999)
  );
  press(&mut app, list, RowKey::Down, shown(9_988, 10_000));
  assert_eq!(held(&app), Some(9_999));
  press(&mut app, list, RowKey::PageUp, shown(9_988, 10_000));
  assert_eq!(held(&app), Some(9_989));
  press(&mut app, list, RowKey::Home, shown(9_988, 10_000));
  press(&mut app, list, RowKey::Up, shown(0, 12));
  assert_eq!(held(&app), Some(0));
}

#[test]
fn the_first_arrow_shows_the_ring_without_moving_it() {
  let mut app = on_liked(100);
  press(&mut app, ListId::Favorites, RowKey::Down, shown(40, 52));
  assert_eq!(held(&app), Some(40));
  press(&mut app, ListId::Favorites, RowKey::Down, shown(40, 52));
  assert_eq!(held(&app), Some(41));
}

#[test]
fn a_clicked_row_shows_no_ring_but_the_arrows_start_from_it_while_on_screen() {
  let list = ListId::Favorites;
  let mut app = on_liked(100);
  ui(&mut app, UiMessage::RowPressed(list, 45));
  ui(&mut app, UiMessage::RowReleased);
  assert_eq!(held(&app), None);
  assert_eq!(app.player.current, Some(track(45)), "a click plays");
  press(&mut app, list, RowKey::Down, shown(40, 52));
  assert_eq!(held(&app), Some(46));

  ui(&mut app, UiMessage::RowPressed(list, 45));
  press(&mut app, list, RowKey::Down, shown(70, 82));
  assert_eq!(held(&app), Some(70), "scrolled away since the click");
}

#[test]
fn the_list_taking_and_losing_the_keyboard_moves_the_ring_in_and_out() {
  let list = ListId::Favorites;
  let mut app = on_liked(100);
  ui(&mut app, UiMessage::ListFocus(list, true, shown(3, 15)));
  assert_eq!(held(&app), Some(3));
  press(&mut app, list, RowKey::Down, shown(3, 15));
  ui(
    &mut app,
    UiMessage::ListFocus(list, false, Shown::default()),
  );
  assert_eq!(held(&app), None);
  // Back by Shift+Tab: the same row, even scrolled away.
  ui(&mut app, UiMessage::ListFocus(list, true, shown(60, 72)));
  assert_eq!(held(&app), Some(4));
}

#[test]
fn an_arrow_typed_outside_a_list_enters_the_one_of_the_page() {
  let mut app = on_liked(5);
  let enters = |key| {
    vec![Effect::FocusList {
      list: ListId::Favorites,
      key,
    }]
  };
  assert_eq!(
    ui(&mut app, UiMessage::SearchMove(true)),
    enters(RowKey::Down)
  );
  assert_eq!(
    ui(&mut app, UiMessage::LooseRowKey(RowKey::End)),
    enters(RowKey::End)
  );
  assert!(ui(&mut app, UiMessage::LooseRowKey(RowKey::Remove)).is_empty());
  assert_eq!(app.data.favorites.len(), 5, "no ring, nothing removed");

  app.ui.modal = Some(Modal::Shortcuts);
  assert!(ui(&mut app, UiMessage::SearchMove(true)).is_empty());
  assert!(press(&mut app, ListId::Favorites, RowKey::Remove, shown(0, 5)).is_empty());
  app.ui.modal = None;

  app.update(Message::Navigate(Screen::Home));
  assert!(ui(&mut app, UiMessage::SearchMove(true)).is_empty());
  let mut empty = on_liked(0);
  assert!(ui(&mut empty, UiMessage::SearchMove(true)).is_empty());
}

#[test]
fn delete_in_a_playlist_is_undone_by_ctrl_z_and_the_ring_stays_in_the_list() {
  let (mut app, id) = on_playlist(4);
  let list = ListId::Playlist;
  press(&mut app, list, RowKey::End, shown(0, 4));
  press(&mut app, list, RowKey::Up, shown(0, 4));
  press(&mut app, list, RowKey::Remove, shown(0, 4));
  assert_eq!(ids(&app, &id), ["t0", "t1", "t3"]);
  assert_eq!(held(&app), Some(2));
  app.update(Message::UndoLast);
  assert_eq!(ids(&app, &id), ["t0", "t1", "t2", "t3"]);
  assert!(app.update(Message::UndoLast).is_empty(), "given back once");

  press(&mut app, list, RowKey::End, shown(0, 4));
  press(&mut app, list, RowKey::Remove, shown(0, 4));
  assert_eq!(held(&app), Some(2), "the new last row");
}

#[test]
fn ctrl_z_does_nothing_under_a_window_or_once_the_offer_is_gone() {
  let (mut app, id) = on_playlist(3);
  press(&mut app, ListId::Playlist, RowKey::Home, shown(0, 3));
  press(&mut app, ListId::Playlist, RowKey::Remove, shown(0, 3));
  let ctrl_z = || Message::Shortcut(Box::new(Message::UndoLast));
  app.ui.modal = Some(Modal::Shortcuts);
  app.update(ctrl_z());
  app.ui.modal = None;
  assert_eq!(ids(&app, &id), ["t1", "t2"]);
  let toast = app.toasts.active.as_ref().expect("shown").id;
  app.toasts.dismiss(toast);
  app.toasts.queue.clear();
  app.toasts.active = None;
  app.update(ctrl_z());
  assert_eq!(ids(&app, &id), ["t1", "t2"]);
}

/// The wheel may have taken the ring away: Delete never removes a row that does not show.
#[test]
fn delete_on_a_ring_scrolled_out_of_view_only_brings_it_back() {
  let (mut app, id) = on_playlist(40);
  press(&mut app, ListId::Playlist, RowKey::Home, shown(0, 10));
  let effects = press(&mut app, ListId::Playlist, RowKey::Remove, shown(20, 30));
  assert_eq!(revealed(&effects), Some(0));
  assert_eq!(ids(&app, &id).len(), 40);
  press(&mut app, ListId::Playlist, RowKey::Remove, shown(0, 10));
  assert_eq!(ids(&app, &id).len(), 39);
}

#[test]
fn delete_with_a_selection_takes_the_selection() {
  let (mut app, id) = on_playlist(5);
  press(&mut app, ListId::Playlist, RowKey::Home, shown(0, 5));
  app.ui.modifiers = Modifiers::CTRL;
  ui(&mut app, UiMessage::RowActivated(ListId::Playlist, 1));
  ui(&mut app, UiMessage::RowActivated(ListId::Playlist, 3));
  app.ui.modifiers = Modifiers::empty();
  press(&mut app, ListId::Playlist, RowKey::Remove, shown(0, 5));
  assert_eq!(ids(&app, &id), ["t0", "t2", "t4"]);

  // Liked tracks have no removal of a selection: nothing goes, the selection stays.
  let mut app = on_liked(3);
  app.ui.modifiers = Modifiers::CTRL;
  ui(&mut app, UiMessage::RowActivated(ListId::Favorites, 1));
  press(&mut app, ListId::Favorites, RowKey::Home, shown(0, 3));
  press(&mut app, ListId::Favorites, RowKey::Remove, shown(0, 3));
  assert_eq!(app.data.favorites.len(), 3);
  assert_eq!(app.ui.selection.len(), 1);
}

#[test]
fn delete_unlikes_a_liked_track_and_takes_a_track_off_the_queue() {
  let mut app = on_liked(3);
  press(&mut app, ListId::Favorites, RowKey::Home, shown(0, 3));
  press(&mut app, ListId::Favorites, RowKey::Remove, shown(0, 3));
  assert_eq!(app.data.favorites, [track(1), track(2)]);

  app.player.queue = (0..4).map(track).collect();
  app.player.index = Some(1);
  app.player.current = Some(track(1));
  assert_eq!(app.rows(ListId::Queue), 0..4);
  press(&mut app, ListId::Queue, RowKey::End, shown(1, 4));
  press(&mut app, ListId::Queue, RowKey::Remove, shown(1, 4));
  assert_eq!(app.player.queue.len(), 3);
  assert_eq!(held(&app), Some(2));
  press(&mut app, ListId::Queue, RowKey::Up, shown(1, 3));
  press(&mut app, ListId::Queue, RowKey::Remove, shown(1, 3));
  assert_eq!(app.player.queue.len(), 3, "the track that plays stays");
  press(&mut app, ListId::Queue, RowKey::Up, shown(0, 3));
  press(&mut app, ListId::Queue, RowKey::Remove, shown(0, 3));
  assert_eq!(app.player.queue, [track(1), track(2)], "a track heard goes");
  assert_eq!(app.player.index, Some(0));
}

/// One Delete too many must not cost a like and its date.
#[test]
fn a_like_taken_back_by_delete_is_given_back_with_its_rank_and_date() {
  let mut app = on_liked(3);
  app.data.favorites[1].added_at = Some(77);
  let before = app.data.favorites.clone();
  let list = ListId::Favorites;
  press(&mut app, list, RowKey::Home, shown(0, 3));
  press(&mut app, list, RowKey::Down, shown(0, 3));
  press(&mut app, list, RowKey::Remove, shown(0, 3));
  assert_eq!(app.data.favorites.len(), 2);
  app.update(Message::UndoLast);
  assert_eq!(app.data.favorites, before);

  // Liked again by hand before "Undo": not twice.
  press(&mut app, list, RowKey::Remove, shown(0, 3));
  let track = before[1].clone();
  app.data.toggle_favorite(&track, 99);
  app.update(Message::UndoLast);
  assert_eq!(app.data.favorites.len(), 3);
}

#[test]
fn a_list_that_shrinks_or_empties_under_the_ring_does_not_panic() {
  let (mut app, _) = on_playlist(30);
  let list = ListId::Playlist;
  press(&mut app, list, RowKey::End, shown(0, 10));
  app.ui.playlist_order.truncate(3);
  press(&mut app, list, RowKey::Down, shown(0, 3));
  assert_eq!(held(&app), Some(2));
  app.ui.playlist_order.clear();
  for key in [RowKey::Down, RowKey::Remove, RowKey::End, RowKey::PageUp] {
    assert!(press(&mut app, list, key, Shown::default()).is_empty());
  }
  ui(&mut app, UiMessage::ListFocus(list, true, Shown::default()));
  assert_eq!(held(&app), Some(0), "or the list would ask again and again");

  // The queue of a jam, emptied while the ring is on it.
  app.player.queue = (0..3).map(track).collect();
  app.player.index = Some(0);
  app.jam = Some(Box::new(JamState::new(Role::Guest, "Bo")));
  press(&mut app, ListId::Queue, RowKey::End, shown(1, 3));
  press(&mut app, ListId::Queue, RowKey::Remove, shown(1, 3));
  app.player.queue.clear();
  app.player.index = None;
  assert!(press(&mut app, ListId::Queue, RowKey::Down, shown(1, 3)).is_empty());
}

#[test]
fn another_page_forgets_the_row() {
  let (mut app, _) = on_playlist(5);
  press(&mut app, ListId::Playlist, RowKey::End, shown(0, 5));
  let epoch = app.ui.list_epoch;
  let other = app
    .data
    .create_playlist("Q", vec![track(9), track(10)], 2, 2)
    .expect("created");
  ui(&mut app, UiMessage::OpenPlaylist(other));
  assert_eq!(app.ui.row_focus, None);
  assert_ne!(app.ui.list_epoch, epoch);
}

#[test]
fn delete_and_the_other_keys_reach_the_app_only_when_no_widget_took_them() {
  let typed = |name: key::Named, status| {
    crate::app::window_event(
      iced::Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Named(name),
        modified_key: keyboard::Key::Named(name),
        physical_key: key::Physical::Unidentified(key::NativeCode::Unidentified),
        location: keyboard::Location::Standard,
        modifiers: Modifiers::empty(),
        text: None,
        repeat: false,
      }),
      status,
      iced::window::Id::unique(),
    )
  };
  for name in [key::Named::Delete, key::Named::Home, key::Named::End] {
    assert!(typed(name, iced::event::Status::Captured).is_none());
    assert!(matches!(
      typed(name, iced::event::Status::Ignored),
      Some(Message::Ui(UiMessage::LooseRowKey(_)))
    ));
  }
}

/// A row is no stop of Tab: a list of rows left outside `keyed` could not be reached from the keyboard.
#[test]
fn every_screen_with_track_rows_wraps_its_list() {
  let screens = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/screens");
  let mut checked = 0;
  for entry in std::fs::read_dir(screens).expect("screens").flatten() {
    let name = entry.file_name().to_string_lossy().into_owned();
    // `common.rs` defines the row; the sidebar and the search panel have their own of the same name.
    if ["common.rs", "sidebar.rs", "search_panel.rs"].contains(&name.as_str()) {
      continue;
    }
    let source = std::fs::read_to_string(entry.path()).expect("source");
    if source.contains("track_row(") || source.contains("entry_row(") {
      assert!(source.contains("list_keys::keyed("), "{name}");
      checked += 1;
    }
  }
  assert_eq!(checked, 8);
}
