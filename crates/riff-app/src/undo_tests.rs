use super::*;
use crate::app::Message;
use crate::i18n::I18n;
use crate::jam::Role;
use crate::jam::state::JamState;
use crate::library::FAVORITES_SCOPE;
use crate::settings::NativeSettings;
use crate::ui::{ListId, TrackCommand, UiMessage};
use crate::user_data::{Track, UserData};
use crate::visuals::viz::FREQ_BINS;
use crate::window::PersistedWindowState;
use std::time::Duration;

fn track(id: &str) -> Track {
  Track {
    id: Some(id.to_string()),
    title: Some(format!("Track {id}")),
    platform: Some("ytmusic".to_string()),
    ..Track::default()
  }
}

fn tracks(ids: &[&str]) -> Vec<Track> {
  ids.iter().map(|id| track(id)).collect()
}

fn ids(tracks: &[Track]) -> Vec<&str> {
  tracks
    .iter()
    .filter_map(|track| track.id.as_deref())
    .collect()
}

fn app() -> App {
  let data = UserData {
    autoplay: false,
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

fn with_playlist(app: &mut App, of: &[&str]) -> String {
  let id = app
    .data
    .create_playlist("P", tracks(of), 1, 1)
    .expect("created");
  ui(app, UiMessage::OpenPlaylist(id.clone()));
  id
}

fn listed<'a>(app: &'a App, id: &str) -> Vec<&'a str> {
  ids(&app.data.playlist(id).expect("playlist").tracks)
}

fn select(app: &mut App, list: ListId, of: &[&str]) {
  app.ui.selection_list = Some(list);
  app.ui.selection = of
    .iter()
    .map(|id| track(id).canonical_id(&app.data.platform))
    .collect();
}

fn generation(app: &App) -> u64 {
  app.undo.as_ref().expect("offered").0
}

/// Message of the toast that offers the current undo, shown or next in line.
fn offer(app: &App) -> &str {
  let generation = generation(app);
  &app
    .toasts
    .active
    .iter()
    .chain(&app.toasts.queue)
    .find(|toast| toast.undo == Some(generation))
    .expect("a toast offers it")
    .message
}

fn undo(app: &mut App) -> Vec<Effect> {
  let generation = generation(app);
  app.update(Message::Undo(generation))
}

/// The shown toast goes, exit animation included.
fn expire(app: &mut App) -> Vec<Effect> {
  let id = app.toasts.active.as_ref().expect("shown").id;
  let mut effects = app.update(Message::ToastExpired(id));
  let after = app.now + Duration::from_millis(200);
  effects.extend(app.animation_tick(after, &[0; FREQ_BINS]));
  effects
}

fn saves(effects: &[Effect]) -> bool {
  effects
    .iter()
    .any(|effect| matches!(effect, Effect::ScheduleSave(_)))
}

#[test]
fn three_scattered_tracks_come_back_where_they_were() {
  let mut app = app();
  let id = with_playlist(&mut app, &["a", "b", "c", "d", "e", "f"]);
  select(&mut app, ListId::Playlist, &["a", "c", "f"]);
  let effects = ui(&mut app, UiMessage::SelectionRemove);
  assert_eq!(listed(&app, &id), ["b", "d", "e"]);
  assert_eq!(offer(&app), "Removed 3 tracks");
  assert!(
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::ToastTimer(_, _, time) if time.as_secs() == 8)),
    "{effects:?}"
  );
  assert!(saves(&undo(&mut app)));
  assert_eq!(listed(&app, &id), ["a", "b", "c", "d", "e", "f"]);
  assert!(app.undo.is_none());
  assert!(
    app
      .toasts
      .active
      .as_ref()
      .expect("leaving")
      .leaving_at
      .is_some()
  );
}

#[test]
fn every_copy_removed_from_the_menu_comes_back() {
  let mut app = app();
  let id = with_playlist(&mut app, &["x", "y", "x"]);
  ui(
    &mut app,
    UiMessage::RowCommand(ListId::Playlist, 0, TrackCommand::RemoveFromPlaylist),
  );
  assert_eq!(listed(&app, &id), ["y"]);
  assert_eq!(offer(&app), "Removed 2 tracks");
  undo(&mut app);
  assert_eq!(listed(&app, &id), ["x", "y", "x"]);
}

#[test]
fn undo_keeps_what_was_added_or_moved_since() {
  let mut app = app();
  let id = with_playlist(&mut app, &["a", "b", "c"]);
  select(&mut app, ListId::Playlist, &["a"]);
  ui(&mut app, UiMessage::SelectionRemove);
  app.data.add_to_playlist(&id, &tracks(&["new"]), 2);
  app
    .data
    .playlist_mut(&id)
    .expect("playlist")
    .tracks
    .swap(0, 1);
  select(&mut app, ListId::Playlist, &["b"]);
  undo(&mut app);
  assert_eq!(listed(&app, &id), ["a", "c", "b", "new"]);
  assert!(app.ui.selection.is_empty(), "its rows have moved");
}

#[test]
fn a_second_press_and_an_old_offer_do_nothing() {
  let mut app = app();
  let id = with_playlist(&mut app, &["a", "b", "c"]);
  select(&mut app, ListId::Playlist, &["a"]);
  ui(&mut app, UiMessage::SelectionRemove);
  let first = generation(&app);
  select(&mut app, ListId::Playlist, &["b"]);
  ui(&mut app, UiMessage::SelectionRemove);
  assert!(app.update(Message::Undo(first)).is_empty());
  assert_eq!(listed(&app, &id), ["c"]);
  let second = generation(&app);
  undo(&mut app);
  assert_eq!(listed(&app, &id), ["b", "c"]);
  assert!(app.update(Message::Undo(second)).is_empty());
  assert_eq!(listed(&app, &id), ["b", "c"]);
}

#[test]
fn the_offer_ends_with_its_toast() {
  let mut app = app();
  let id = with_playlist(&mut app, &["a", "b"]);
  select(&mut app, ListId::Playlist, &["a"]);
  ui(&mut app, UiMessage::SelectionRemove);
  let offered = generation(&app);
  expire(&mut app);
  assert!(app.undo.is_none());
  assert!(app.update(Message::Undo(offered)).is_empty());
  select(&mut app, ListId::Playlist, &["b"]);
  ui(&mut app, UiMessage::SelectionRemove);
  app.update(Message::Escape);
  assert!(app.undo.is_none());
  assert!(listed(&app, &id).is_empty());
}

#[test]
fn a_playlist_deleted_meanwhile_gets_nothing_back() {
  let mut app = app();
  let id = with_playlist(&mut app, &["a", "b"]);
  select(&mut app, ListId::Playlist, &["a"]);
  ui(&mut app, UiMessage::SelectionRemove);
  app.data.delete_playlist(&id);
  undo(&mut app);
  assert!(app.data.playlists.is_empty());
}

#[test]
fn a_deleted_playlist_comes_back_at_its_rank_with_its_shuffle() {
  let mut app = app();
  for name in ["first", "second", "third"] {
    app
      .data
      .create_playlist(name, tracks(&["a", "b"]), 1, name.len() as u64);
  }
  let id = app.data.playlists[1].id.clone().expect("id");
  let scope = format!("pl:{id}");
  app.data.shuffle_lists = vec![FAVORITES_SCOPE.to_string(), scope.clone()];
  let before = app.data.clone();
  ui(&mut app, UiMessage::PlaylistDeleted(id.clone()));
  assert_eq!(app.data.playlists.len(), 2);
  assert_eq!(offer(&app), "Playlist deleted");
  let screen = app.screen;
  undo(&mut app);
  assert_eq!(app.data.playlists, before.playlists);
  assert!(app.data.shuffle_on(&scope));
  assert_eq!(app.screen, screen, "undo does not move");
}

#[test]
fn a_playlist_whose_id_is_taken_again_is_not_doubled() {
  let mut app = app();
  let id = with_playlist(&mut app, &["a"]);
  let copy = app.data.playlist(&id).expect("playlist").clone();
  ui(&mut app, UiMessage::PlaylistDeleted(id));
  app.data.playlists.push(copy);
  undo(&mut app);
  assert_eq!(app.data.playlists.len(), 1);
}

#[test]
fn replacing_the_data_drops_the_offer() {
  let mut app = app();
  let id = with_playlist(&mut app, &["a", "b"]);
  select(&mut app, ListId::Playlist, &["a"]);
  ui(&mut app, UiMessage::SelectionRemove);
  let offered = generation(&app);
  app.data_replaced();
  assert!(app.undo.is_none());
  assert!(
    app
      .toasts
      .active
      .as_ref()
      .expect("leaving")
      .leaving_at
      .is_some()
  );
  assert!(app.update(Message::Undo(offered)).is_empty());
  assert_eq!(listed(&app, &id), ["b"]);
}

/// Queue `a b c d`, `b` playing, `a` heard before it.
fn playing() -> App {
  let mut app = app();
  app
    .player
    .restore(tracks(&["a", "b", "c", "d"]), Some(0), Some(track("a")));
  app.player.play_at(1);
  app
}

fn queued(app: &App) -> Vec<&str> {
  ids(&app.player.queue)
}

/// [`playing`], in shuffle: `c` and `d` are left to draw.
fn shuffled() -> App {
  let mut app = playing();
  app.player.set_shuffle(true);
  app
}

#[test]
fn a_refreshed_queue_comes_back_as_it_was() {
  let mut app = shuffled();
  app.player.radio = true;
  app.player.radio_seed = Some(track("seed"));
  app.player.radio_continuation = Some("next".to_string());
  let before = app.player.clone();
  ui(&mut app, UiMessage::RenewQueue);
  assert_ne!(app.player.queue, before.queue);
  assert_eq!(app.player.queue[..2], before.queue[..2]);
  assert_eq!(offer(&app), "Queue refreshed");
  undo(&mut app);
  assert_eq!(app.player.queue, before.queue);
  assert_eq!(app.player.index, Some(1));
  assert_eq!(app.player.queue_history, before.queue_history);
  assert!(app.player.radio && app.player.shuffle);
  assert_eq!(app.player.radio_seed, before.radio_seed);
  assert_eq!(app.player.radio_continuation, before.radio_continuation);
  assert_eq!(
    app.player.ranks(0, 4).collect::<Vec<_>>(),
    before.ranks(0, 4).collect::<Vec<_>>()
  );
  app.player.set_shuffle(false);
  assert_eq!(queued(&app), ["a", "b", "c", "d"]);
}

#[test]
fn a_shuffle_switched_off_meanwhile_applies_to_the_queue_given_back() {
  let mut app = shuffled();
  ui(&mut app, UiMessage::RenewQueue);
  app.player.set_shuffle(false);
  undo(&mut app);
  assert_eq!(queued(&app), ["a", "b", "c", "d"]);
  assert_eq!(app.player.index, Some(1));
}

#[test]
fn a_list_started_meanwhile_is_left_alone() {
  let mut app = shuffled();
  ui(&mut app, UiMessage::RenewQueue);
  app
    .player
    .play_list(track("z"), tracks(&["z", "y"]), 0, "ytmusic");
  let queue = app.player.queue.clone();
  undo(&mut app);
  assert_eq!(app.player.queue, queue);
}

#[test]
fn what_was_added_by_hand_or_played_meanwhile_stays() {
  let mut app = shuffled();
  let waiting = ids(&app.player.queue[2..]).join(" ");
  ui(&mut app, UiMessage::RenewQueue);
  app.player.enqueue(tracks(&["new"]));
  app.player.play_at(2);
  undo(&mut app);
  assert_eq!(queued(&app).join(" "), format!("a b new {waiting}"));
  assert_eq!(app.player.index, Some(2));
}

#[test]
fn a_list_in_its_order_has_nothing_to_refresh_and_keeps_the_earlier_offer() {
  let mut app = app();
  let id = with_playlist(&mut app, &["a", "b"]);
  select(&mut app, ListId::Playlist, &["a"]);
  ui(&mut app, UiMessage::SelectionRemove);
  let offered = generation(&app);
  app
    .player
    .restore(tracks(&["a", "b", "c", "d"]), Some(0), Some(track("a")));
  assert_eq!(app.renewal(), None);
  ui(&mut app, UiMessage::RenewQueue);
  assert_eq!(queued(&app), ["a", "b", "c", "d"]);
  assert_eq!(generation(&app), offered);
  undo(&mut app);
  assert_eq!(listed(&app, &id), ["a", "b"]);
}

#[test]
fn a_jam_opened_meanwhile_keeps_its_own_queue() {
  let mut app = shuffled();
  ui(&mut app, UiMessage::RenewQueue);
  let queue = app.player.queue.clone();
  app.jam = Some(Box::new(JamState::new(Role::Guest, "Ana")));
  undo(&mut app);
  assert_eq!(app.player.queue, queue);
  assert!(app.undo.is_none());
  assert_eq!(app.renewal(), None, "its queue is everybody's");
}

fn local(id: &str) -> Track {
  Track {
    path: Some(format!("/music/{id}.mp3")),
    platform: Some("local".to_string()),
    ..track(id)
  }
}

/// My files hold these, and one of another one removed long ago.
fn with_files(of: &[&str]) -> App {
  let mut app = app();
  app.data.local_files = of.iter().map(|id| local(id)).collect();
  app.data.removed_local_paths = vec!["/music/old.mp3".to_string()];
  app.refresh_orders();
  app
}

fn files(app: &App) -> Vec<&str> {
  ids(&app.data.local_files)
}

fn remove_files(app: &mut App, of: &[&str]) -> Vec<Effect> {
  app.ui.selection_list = Some(ListId::Local);
  app.ui.selection = of
    .iter()
    .map(|id| local(id).canonical_id(&app.data.platform))
    .collect();
  ui(app, UiMessage::SelectionRemove)
}

/// Ids, sorted, and `clearAll` of each `/api/library-remove` among `effects`.
fn core_removals(effects: &[Effect]) -> Vec<(Vec<String>, bool)> {
  effects
    .iter()
    .filter_map(|effect| match effect {
      Effect::CoreJson {
        path: "/api/library-remove",
        body: Some(body),
        ..
      } => {
        let body: serde_json::Value = serde_json::from_str(body).expect("json");
        let mut ids: Vec<String> = serde_json::from_value(body["ids"].clone()).expect("ids");
        ids.sort();
        Some((ids, body["clearAll"].as_bool().expect("clearAll")))
      }
      _ => None,
    })
    .collect()
}

fn removal(of: &[&str], clear_all: bool) -> (Vec<String>, bool) {
  (of.iter().map(ToString::to_string).collect(), clear_all)
}

#[test]
fn files_are_erased_only_once_the_offer_is_over_and_only_once() {
  let mut app = with_files(&["a", "b"]);
  let effects = remove_files(&mut app, &["a", "b"]);
  assert!(core_removals(&effects).is_empty());
  assert_eq!(offer(&app), "Removed from Local Files");
  let effects = expire(&mut app);
  assert_eq!(core_removals(&effects), [removal(&["a", "b"], true)]);
  let effects = app.update(Message::Escape);
  assert!(core_removals(&effects).is_empty());
}

#[test]
fn closing_the_toast_erases_the_files_too() {
  let mut app = with_files(&["a", "b"]);
  remove_files(&mut app, &["a"]);
  let effects = app.update(Message::Escape);
  assert_eq!(core_removals(&effects), [removal(&["a"], false)]);
}

#[test]
fn files_given_back_are_never_erased_and_the_earlier_blacklist_stays() {
  let mut app = with_files(&["a", "b", "c", "d"]);
  remove_files(&mut app, &["a", "c"]);
  assert_eq!(files(&app), ["b", "d"]);
  let mut effects = undo(&mut app);
  assert_eq!(files(&app), ["a", "b", "c", "d"]);
  assert_eq!(app.data.removed_local_paths, ["/music/old.mp3"]);
  assert_eq!(app.list_len(ListId::Local), 4);
  effects.extend(expire(&mut app));
  assert!(core_removals(&effects).is_empty());
}

#[test]
fn a_second_removal_sends_the_first_without_clearing_what_it_can_still_give_back() {
  let mut app = with_files(&["a", "b"]);
  remove_files(&mut app, &["a"]);
  let effects = remove_files(&mut app, &["b"]);
  assert_eq!(core_removals(&effects), [removal(&["a"], false)]);
  undo(&mut app);
  assert_eq!(files(&app), ["b"]);
  let effects = expire(&mut app);
  assert!(core_removals(&effects).is_empty());
}

#[test]
fn a_removal_of_something_else_sends_the_files_at_once() {
  let mut app = with_files(&["a"]);
  app
    .player
    .restore(tracks(&["q", "r", "s"]), Some(0), Some(track("q")));
  app.player.set_shuffle(true);
  remove_files(&mut app, &["a"]);
  let effects = ui(&mut app, UiMessage::RenewQueue);
  assert_eq!(core_removals(&effects), [removal(&["a"], true)]);
}

#[test]
fn a_file_added_again_is_neither_erased_nor_doubled() {
  let mut app = with_files(&["a", "b"]);
  remove_files(&mut app, &["a"]);
  app.data.merge_local_files(vec![local("a")]);
  undo(&mut app);
  assert_eq!(files(&app), ["b", "a"]);
  remove_files(&mut app, &["b"]);
  app.data.merge_local_files(vec![local("b")]);
  let effects = expire(&mut app);
  assert!(core_removals(&effects).is_empty(), "{effects:?}");
}

#[test]
fn a_file_added_again_then_removed_again_keeps_its_file_while_offered() {
  let mut app = with_files(&["a", "b"]);
  remove_files(&mut app, &["a"]);
  app.data.merge_local_files(vec![local("a")]);
  app.refresh_orders();
  let effects = remove_files(&mut app, &["a"]);
  assert!(core_removals(&effects).is_empty(), "{effects:?}");
  undo(&mut app);
  assert_eq!(files(&app), ["b", "a"]);
}

#[test]
fn replaced_data_leaves_the_files_alone() {
  let mut app = with_files(&["a"]);
  remove_files(&mut app, &["a"]);
  app.data = UserData::default();
  app.data_replaced();
  let effects = expire(&mut app);
  assert!(core_removals(&effects).is_empty());
}
