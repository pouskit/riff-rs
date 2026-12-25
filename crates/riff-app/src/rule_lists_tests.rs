use crate::app::{App, Effect, Message};
use crate::i18n::I18n;
use crate::library::FAVORITES_SCOPE;
use crate::listen_stats::{ListenStats, Stat};
use crate::rules::{Condition, Kind, RuleSort, Rules};
use crate::settings::NativeSettings;

use crate::ui::{ListCommand, ListId, ListRef, PlayerMessage, TrackCommand, UiMessage};
use crate::user_data::{Playlist, SortMode, Track, UserData};
use crate::widgets::list_focus::{RowKey, Shown};
use crate::window::PersistedWindowState;

fn track(id: &str) -> Track {
  Track {
    id: Some(id.to_string()),
    title: Some(format!("Track {id}")),
    artist: Some(format!("Artist {id}")),
    platform: Some("ytmusic".to_string()),
    added_at: Some(1),
    ..Track::default()
  }
}

fn tracks(ids: &[&str]) -> Vec<Track> {
  ids.iter().map(|id| track(id)).collect()
}

fn smart(id: &str, condition: Condition) -> Playlist {
  Playlist {
    id: Some(id.to_string()),
    name: Some(format!("List {id}")),
    rules: Some(Rules {
      conditions: vec![condition],
      sort: RuleSort::Title,
      ..Rules::default()
    }),
    ..Playlist::default()
  }
}

/// `liked` holds the liked tracks, `played` those heard at least once, `plain` is an ordinary playlist.
fn data() -> UserData {
  UserData {
    favorites: tracks(&["a", "b"]),
    playlists: vec![
      smart("liked", Condition::Flag(Kind::Liked)),
      smart("played", Condition::Number(Kind::PlayedMoreThan, 0)),
      Playlist {
        id: Some("plain".into()),
        name: Some("Road".into()),
        tracks: tracks(&["x", "y"]),
        ..Playlist::default()
      },
    ],
    autoplay: false,
    ..UserData::default()
  }
}

fn heard(ids: &[&str]) -> ListenStats {
  let mut stats = ListenStats::default();
  for id in ids {
    stats.tracks.insert(
      format!("ytmusic:{id}"),
      Stat {
        id: (*id).to_string(),
        title: format!("Track {id}"),
        platform: "ytmusic".to_string(),
        plays: 1,
        last: 1,
        ..Stat::default()
      },
    );
  }
  stats
}

fn bare(data: UserData) -> App {
  App::new(
    PersistedWindowState::default(),
    NativeSettings::default(),
    I18n::default(),
  )
  .with_data(data)
}

/// An application started: statistics read, lists filled.
fn app() -> App {
  let mut app = bare(data());
  let _ = app.stats_loaded(ListenStats::default());
  app
}

fn ui(app: &mut App, message: UiMessage) -> Vec<Effect> {
  app.update(Message::Ui(message))
}

fn save_due(app: &mut App) -> Vec<Effect> {
  let generation = app.data_generation;
  ui(app, UiMessage::SaveDue(generation))
}

fn ids<'a>(app: &'a App, id: &str) -> Vec<&'a str> {
  app
    .data
    .playlist(id)
    .expect("playlist")
    .tracks
    .iter()
    .filter_map(|track| track.id.as_deref())
    .collect()
}

#[test]
fn the_first_fill_waits_for_the_listening_statistics() {
  let mut app = bare(data());
  assert!(ids(&app, "liked").is_empty());
  let _ = app.stats_loaded(heard(&["h"]));
  assert_eq!(ids(&app, "liked"), ["a", "b"]);
  assert_eq!(ids(&app, "played"), ["h"]);
}

#[test]
fn opening_the_page_of_a_smart_playlist_fills_it_again() {
  let mut app = app();
  app.stats = heard(&["h"]);
  let _ = ui(&mut app, UiMessage::OpenPlaylist("plain".into()));
  assert!(ids(&app, "played").is_empty());
  let _ = ui(&mut app, UiMessage::OpenPlaylist("played".into()));
  assert_eq!(ids(&app, "played"), ["h"]);
  assert_eq!(app.ui.playlist_order, [0]);
}

#[test]
fn a_command_of_a_smart_playlist_fills_it_first_and_the_queue_stays() {
  let mut app = app();
  app.stats = heard(&["h"]);
  let _ = ui(
    &mut app,
    UiMessage::List(
      Box::new(ListRef::Playlist("played".into())),
      ListCommand::Play,
    ),
  );
  let queued: Vec<&str> = app
    .player
    .queue
    .iter()
    .filter_map(|t| t.id.as_deref())
    .collect();
  assert_eq!(queued, ["h"]);
  app.stats = heard(&["h", "i"]);
  let _ = ui(&mut app, UiMessage::OpenPlaylist("played".into()));
  assert_eq!(ids(&app, "played"), ["h", "i"]);
  assert_eq!(app.player.queue.len(), 1);
}

#[test]
fn a_save_leaves_the_lists_alone_while_the_reserve_is_the_same() {
  let mut app = app();
  let _ = ui(&mut app, UiMessage::OpenPlaylist("played".into()));
  app.stats = heard(&["h"]);
  // A volume step, a track started (history) and a description typed all save.
  let _ = app.update(Message::Player(PlayerMessage::Volume(0.4)));
  let _ = save_due(&mut app);
  let _ = ui(&mut app, UiMessage::RowActivated(ListId::Playlist, 0));
  let _ = ui(&mut app, UiMessage::PlaylistDescription("typed".into()));
  let _ = app.data_changed();
  let before = app.data.history.len();
  app.data.record_played(&track("z"), 2);
  assert!(app.data.history.len() > before);
  let _ = app.data_changed();
  let _ = save_due(&mut app);
  assert!(ids(&app, "played").is_empty());
}

#[test]
fn a_save_fills_the_lists_again_once_the_reserve_changed() {
  type Change = fn(&mut UserData);
  let changes: [(&str, Change); 6] = [
    ("liked count", |data| data.favorites.push(track("c"))),
    ("first liked", |data| data.favorites[0] = track("c")),
    ("tracks of the plain lists", |data| {
      data.playlists[2].tracks.push(track("c"))
    }),
    ("local files", |data| data.local_files.push(track("c"))),
    ("blocked tracks", |data| {
      data.blocked_tracks.push(crate::user_data::BlockedTrack {
        id: Some("x".into()),
        ..crate::user_data::BlockedTrack::default()
      });
    }),
    ("blocked artists", |data| {
      data.blocked_artists.push("Nobody".into())
    }),
  ];
  for (name, change) in changes {
    let mut app = app();
    app.stats = heard(&["h"]);
    change(&mut app.data);
    let _ = app.data_changed();
    let _ = save_due(&mut app);
    assert_eq!(ids(&app, "played"), ["h"], "{name}");
  }
}

#[test]
fn an_outdated_save_fills_nothing() {
  let mut app = app();
  app.data.favorites.push(track("c"));
  let _ = app.data_changed();
  let old = app.data_generation;
  let _ = app.data_changed();
  let _ = ui(&mut app, UiMessage::SaveDue(old));
  assert_eq!(ids(&app, "liked"), ["a", "b"]);
}

#[test]
fn restored_data_is_filled_at_once() {
  let mut app = app();
  app.data = data();
  app.data_replaced();
  assert_eq!(ids(&app, "liked"), ["a", "b"]);
}

#[test]
fn the_search_of_the_library_follows_a_fill() {
  let mut app = app();
  let _ = ui(&mut app, UiMessage::SearchInput("Track".into()));
  app.data.favorites.remove(0);
  let _ = app.data_changed();
  let _ = ui(&mut app, UiMessage::SearchInput("Track".into()));
  let _ = save_due(&mut app);
  let _ = ui(&mut app, UiMessage::SearchInput("Track b".into()));
  let titles: Vec<&str> = app
    .ui
    .search
    .library
    .iter()
    .map(|(_, card)| card.title.as_str())
    .collect();
  assert_eq!(titles, ["Track b"]);
}

#[test]
fn a_smart_playlist_is_read_only() {
  let mut app = app();
  let _ = ui(&mut app, UiMessage::OpenPlaylist("liked".into()));
  assert!(!app.data.add_to_playlist("liked", &tracks(&["c"]), 2));
  assert!(
    app
      .data
      .remove_from_playlist("liked", &tracks(&["a"]))
      .is_empty()
  );
  let _ = ui(
    &mut app,
    UiMessage::RowCommand(ListId::Playlist, 0, TrackCommand::RemoveFromPlaylist),
  );
  app.ui.selection_list = Some(ListId::Playlist);
  app.ui.selection.insert(track("a").canonical_id("ytmusic"));
  let _ = ui(&mut app, UiMessage::SelectionRemove);
  let shown = Shown {
    first: 0,
    end: 2,
    page: 10,
  };
  let _ = ui(
    &mut app,
    UiMessage::ListKey(ListId::Playlist, RowKey::Down, shown),
  );
  let _ = ui(
    &mut app,
    UiMessage::ListKey(ListId::Playlist, RowKey::Remove, shown),
  );
  assert!(app.undo.is_none());
  app.data.playlist_sort = SortMode::AddedDesc;
  let _ = ui(&mut app, UiMessage::RowPressed(ListId::Playlist, 0));
  let _ = ui(&mut app, UiMessage::RowEntered(ListId::Playlist, 1));
  let _ = ui(&mut app, UiMessage::RowReleased);
  assert_eq!(ids(&app, "liked"), ["a", "b"]);
  // The shared sort is not touched by a drag that moves nothing.
  assert_eq!(app.data.playlist_sort, SortMode::AddedDesc);
}

#[test]
fn the_sort_of_the_playlists_does_not_apply_to_a_smart_one() {
  let mut app = app();
  app.data.favorites[1].added_at = Some(9);
  let _ = app.stats_loaded(ListenStats::default());
  app.data.playlist_sort = SortMode::AddedDesc;
  let _ = ui(&mut app, UiMessage::OpenPlaylist("liked".into()));
  assert_eq!(app.ui.playlist_order, [0, 1]);
  let queue = app.playlist_queue("liked");
  assert_eq!(queue[0].id.as_deref(), Some("a"));
  // Pinned to the top still counts.
  app.data.toggle_pin("pl:liked", &track("b"));
  app.refresh_orders();
  assert_eq!(app.ui.playlist_order, [1, 0]);
}

#[test]
fn the_row_menu_of_a_smart_playlist_offers_no_removal() {
  let mut app = app();
  let offers = |app: &mut App, id: &str| {
    let _ = ui(app, UiMessage::OpenPlaylist(id.into()));
    let _ = ui(
      app,
      UiMessage::RowMenu(ListId::Playlist, 0, iced::Point::ORIGIN),
    );
    let menu = app.menu.as_ref().expect("menu");
    menu
      .items
      .iter()
      .any(|item| item.label == "Remove from playlist")
  };
  assert!(!offers(&mut app, "liked"));
  assert!(offers(&mut app, "plain"));
}

#[test]
fn a_deleted_smart_playlist_comes_back_with_its_rules() {
  let mut app = app();
  let rules = app.data.playlist("liked").and_then(|p| p.rules.clone());
  let _ = ui(&mut app, UiMessage::PlaylistDeleted("liked".into()));
  assert!(app.data.playlist("liked").is_none());
  let generation = app.undo.as_ref().expect("offered").0;
  let _ = app.undo_removal(generation);
  assert_eq!(
    app.data.playlist("liked").and_then(|p| p.rules.clone()),
    rules
  );
  assert_eq!(ids(&app, "liked"), ["a", "b"]);
}

#[test]
fn a_fill_restarts_the_offline_saving_only_for_a_kept_list_that_moved() {
  let armed = |effects: &[Effect]| {
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::OfflineSettleLater(_)))
  };
  for (kept, expected) in [
    ("pl:liked", true),
    ("pl:played", false),
    (FAVORITES_SCOPE, false),
  ] {
    let mut app = app();
    app.data.offline_lists = vec![kept.to_string()];
    app.data.favorites.push(track("c"));
    assert_eq!(armed(&app.refresh_rule_lists()), expected, "{kept}");
    assert!(!armed(&app.refresh_rule_lists()), "nothing moved");
  }
}
