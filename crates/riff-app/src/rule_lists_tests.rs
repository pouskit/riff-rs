use crate::app::{App, Effect, Message};
use crate::i18n::I18n;
use crate::library::FAVORITES_SCOPE;
use crate::listen_stats::{ListenStats, Stat};
use crate::rule_lists::{Preset, RuleRow, RulesDraft, RulesMessage};
use crate::rules::{Condition, Kind, MAX_CONDITIONS, MAX_LIMIT, RuleSort, Rules};
use crate::settings::NativeSettings;
use crate::ui::{ListCommand, ListId, ListRef, Modal, PlayerMessage, TrackCommand, UiMessage};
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
  assert_eq!(
    app.ui.selection.len(),
    1,
    "a removal refused keeps the selection"
  );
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

fn edit(app: &mut App, message: RulesMessage) -> Vec<Effect> {
  ui(app, UiMessage::Rules(message))
}

fn draft(app: &App) -> &RulesDraft {
  match &app.ui.modal {
    Some(Modal::Rules(draft)) => draft,
    other => panic!("the editor, not {other:?}"),
  }
}

fn row(kind: Kind, value: &str) -> RuleRow {
  RuleRow::Known {
    kind,
    value: value.to_string(),
  }
}

#[test]
fn a_new_smart_playlist_starts_with_the_liked_tracks_and_needs_a_name() {
  let mut app = app();
  let _ = edit(&mut app, RulesMessage::New);
  assert_eq!(draft(&app).id, None);
  assert_eq!(draft(&app).rows, [row(Kind::Liked, "")]);
  assert_eq!(draft(&app).matches, 2);
  assert!(!draft(&app).ready());
  let _ = ui(&mut app, UiMessage::ModalConfirm);
  assert_eq!(app.data.playlists.len(), 3);
  let _ = ui(&mut app, UiMessage::ModalName("  ".into()));
  assert!(!draft(&app).ready());
  let _ = ui(&mut app, UiMessage::ModalName("Fresh".into()));
  assert!(draft(&app).ready());
}

#[test]
fn the_name_typed_for_a_new_playlist_stays_in_the_rules_window() {
  let mut app = app();
  ui(&mut app, UiMessage::NewPlaylist);
  ui(&mut app, UiMessage::ModalName("Rare".to_string()));
  edit(&mut app, RulesMessage::New);
  assert_eq!(draft(&app).name, "Rare");
  assert!(draft(&app).ready());
}

#[test]
fn a_preset_is_ready_to_save_and_keeps_a_name_typed_by_hand() {
  let mut app = app();
  edit(&mut app, RulesMessage::New);
  for preset in Preset::ALL {
    edit(&mut app, RulesMessage::Preset(preset));
    assert_eq!(draft(&app).name, preset.label());
    assert!(draft(&app).ready(), "{preset:?}");
  }
  assert_eq!(draft(&app).rows, [row(Kind::PlayedMoreThan, "0")]);
  assert_eq!(draft(&app).limit, "50");
  ui(&mut app, UiMessage::ModalName("Mine".to_string()));
  edit(&mut app, RulesMessage::Preset(Preset::RarelyPlayed));
  assert_eq!(draft(&app).name, "Mine");
  assert_eq!(
    draft(&app).rows,
    [row(Kind::Liked, ""), row(Kind::PlayedFewerThan, "3")]
  );
  assert!(draft(&app).limit.is_empty());
  ui(&mut app, UiMessage::ModalConfirm);
  let id = app.ui.playlist_id.clone().expect("its page");
  assert!(app.data.is_smart(&id));
  assert_eq!(
    app.data.playlist(&id).unwrap().name.as_deref(),
    Some("Mine")
  );
}

#[test]
fn the_forgotten_preset_leaves_out_what_was_never_or_just_played() {
  const DAY: i64 = 86_400_000;
  let mut app = app();
  let now = riff_core::util::now_millis() as i64;
  app.stats = heard(&["a", "b"]);
  for (at, stat) in app.stats.tracks.values_mut().enumerate() {
    stat.last = now - if at == 0 { 200 * DAY } else { DAY };
  }
  edit(&mut app, RulesMessage::New);
  edit(&mut app, RulesMessage::Preset(Preset::Forgotten));
  assert_eq!(draft(&app).matches, 1);
}

#[test]
fn the_count_follows_the_filled_lines() {
  let mut app = app();
  let _ = edit(&mut app, RulesMessage::New);
  let _ = edit(&mut app, RulesMessage::Kind(0, Kind::ArtistContains));
  assert_eq!(draft(&app).matches, 0);
  let _ = edit(&mut app, RulesMessage::Value(0, "artist".into()));
  // Liked tracks and the plain playlist.
  assert_eq!(draft(&app).matches, 4);
  let _ = edit(&mut app, RulesMessage::Add);
  assert_eq!(draft(&app).matches, 4, "a line not filled in is ignored");
  let _ = edit(&mut app, RulesMessage::Kind(1, Kind::NotLiked));
  assert_eq!(draft(&app).matches, 2);
  let _ = edit(&mut app, RulesMessage::Match(true));
  assert_eq!(draft(&app).matches, 4);
  let _ = edit(&mut app, RulesMessage::Limit("3".into()));
  assert_eq!(draft(&app).matches, 3);
  let _ = edit(&mut app, RulesMessage::Limit(String::new()));
  let _ = edit(&mut app, RulesMessage::Remove(1));
  let _ = edit(&mut app, RulesMessage::Remove(7));
  assert_eq!(draft(&app).rows.len(), 1);
}

#[test]
fn a_number_field_takes_digits_only_and_stays_in_bounds() {
  let mut app = app();
  let _ = edit(&mut app, RulesMessage::New);
  let _ = edit(&mut app, RulesMessage::Kind(0, Kind::AddedWithin));
  let _ = edit(&mut app, RulesMessage::Value(0, "3a-0 ".into()));
  assert_eq!(draft(&app).rows, [row(Kind::AddedWithin, "30")]);
  // The same unit keeps what was typed, another one does not.
  let _ = edit(&mut app, RulesMessage::Kind(0, Kind::PlayedWithin));
  assert_eq!(draft(&app).rows, [row(Kind::PlayedWithin, "30")]);
  let _ = edit(&mut app, RulesMessage::Kind(0, Kind::LongerThan));
  assert_eq!(draft(&app).rows, [row(Kind::LongerThan, "")]);
  let _ = edit(
    &mut app,
    RulesMessage::Value(0, "99999999999999999999".into()),
  );
  assert_eq!(draft(&app).rows, [row(Kind::LongerThan, "1440")]);
  let _ = edit(&mut app, RulesMessage::Limit("x123456".into()));
  assert_eq!(draft(&app).limit, MAX_LIMIT.to_string());
  for _ in 0..40 {
    let _ = edit(&mut app, RulesMessage::Add);
  }
  assert_eq!(draft(&app).rows.len(), MAX_CONDITIONS);
}

#[test]
fn saving_a_new_smart_playlist_fills_and_opens_it() {
  let mut app = app();
  let _ = edit(&mut app, RulesMessage::New);
  let _ = ui(&mut app, UiMessage::ModalName(" Loved ".into()));
  let _ = edit(&mut app, RulesMessage::Add);
  let _ = edit(&mut app, RulesMessage::Sort(RuleSort::Title));
  let _ = ui(&mut app, UiMessage::ModalConfirm);
  assert!(app.ui.modal.is_none());
  let list = app.data.playlists.last().expect("created").clone();
  assert_eq!(list.name.as_deref(), Some("Loved"));
  assert_eq!(app.ui.playlist_id, list.id);
  assert_eq!(app.screen, crate::screens::Screen::PlaylistDetail);
  let rules = list.rules.expect("smart");
  // The line left empty is gone.
  assert_eq!(rules.conditions, [Condition::Flag(Kind::Liked)]);
  assert_eq!(rules.sort, RuleSort::Title);
  assert_eq!(list.tracks.len(), 2);
  assert_eq!(app.ui.playlist_order.len(), 2);
}

#[test]
fn editing_changes_the_rules_and_keeps_what_a_newer_version_wrote() {
  let mut app = app();
  let newer = serde_json::json!({ "kind": "mood-is", "value": "calm" });
  let rules = app.data.playlists[0].rules.as_mut().expect("smart");
  rules.conditions.push(Condition::Unknown(newer.clone()));
  rules.extra.insert("sort".into(), "by-mood".into());
  rules.extra.insert("color".into(), "blue".into());
  rules.limit = Some(9);
  let _ = app.refresh_rule_lists();
  assert!(ids(&app, "liked").is_empty());
  let _ = edit(&mut app, RulesMessage::Edit("liked".into()));
  assert_eq!(draft(&app).name, "List liked");
  assert_eq!(draft(&app).limit, "9");
  assert_eq!(
    draft(&app).rows,
    [row(Kind::Liked, ""), RuleRow::Newer(newer.clone())]
  );
  assert_eq!(draft(&app).matches, 0);
  // A newer line cannot be changed, and saving keeps it.
  let _ = edit(&mut app, RulesMessage::Kind(1, Kind::Liked));
  let _ = edit(&mut app, RulesMessage::Value(1, "1".into()));
  let _ = ui(&mut app, UiMessage::ModalConfirm);
  let kept = app.data.playlists[0].rules.clone().expect("smart");
  assert_eq!(kept.conditions[1], Condition::Unknown(newer));
  assert_eq!(kept.extra.get("sort"), Some(&"by-mood".into()));
  assert_eq!(kept.extra.get("color"), Some(&"blue".into()));

  let _ = edit(&mut app, RulesMessage::Edit("liked".into()));
  let _ = edit(&mut app, RulesMessage::Remove(1));
  let _ = edit(&mut app, RulesMessage::Sort(RuleSort::Artist));
  assert_eq!(draft(&app).matches, 2);
  let _ = ui(&mut app, UiMessage::ModalConfirm);
  let changed = app.data.playlists[0].rules.clone().expect("smart");
  assert_eq!(changed.sort, RuleSort::Artist);
  assert!(changed.extra.get("sort").is_none());
  assert_eq!(ids(&app, "liked"), ["a", "b"]);
  assert_eq!(app.data.playlists.len(), 3);
}

#[test]
fn a_playlist_gone_while_edited_is_not_created_again() {
  let mut app = app();
  let _ = edit(&mut app, RulesMessage::Edit("liked".into()));
  app.data.delete_playlist("liked");
  let _ = ui(&mut app, UiMessage::ModalConfirm);
  assert!(app.ui.modal.is_none());
  assert_eq!(app.data.playlists.len(), 2);
  let _ = edit(&mut app, RulesMessage::Edit("plain".into()));
  assert!(app.ui.modal.is_none(), "an ordinary playlist has no rules");
}

#[test]
fn converting_keeps_the_tracks_of_the_moment_and_can_be_undone() {
  let mut app = app();
  app.stats = heard(&["h"]);
  let _ = ui(&mut app, UiMessage::OpenPlaylist("played".into()));
  let rules = app.data.playlist("played").and_then(|p| p.rules.clone());
  let _ = edit(&mut app, RulesMessage::Convert("played".into()));
  assert!(!app.data.is_smart("played"));
  assert_eq!(ids(&app, "played"), ["h"]);
  assert!(
    app.data.playlist("played").expect("kept").tracks[0]
      .added_at
      .is_some()
  );
  assert!(app.data.add_to_playlist("played", &tracks(&["c"]), 2));
  let generation = app.undo.as_ref().expect("offered").0;
  let _ = app.undo_removal(generation);
  assert_eq!(
    app.data.playlist("played").and_then(|p| p.rules.clone()),
    rules
  );
  assert_eq!(ids(&app, "played"), ["h"]);
  let _ = edit(&mut app, RulesMessage::Convert("plain".into()));
  assert!(app.undo.is_none());
}

#[test]
fn the_menu_of_a_smart_playlist_edits_and_converts_it() {
  let mut app = app();
  let labels = |app: &mut App, id: &str| -> Vec<String> {
    let _ = app.list_menu(ListRef::Playlist(id.into()), iced::Point::ORIGIN);
    let menu = app.menu.as_ref().expect("menu");
    menu.items.iter().map(|item| item.label.clone()).collect()
  };
  let smart = labels(&mut app, "liked");
  assert!(smart.iter().any(|label| label == "Edit rules"));
  assert!(
    smart
      .iter()
      .any(|label| label == "Convert to a normal playlist")
  );
  let plain = labels(&mut app, "plain");
  assert!(!plain.iter().any(|label| label == "Edit rules"));
}
