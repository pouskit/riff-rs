use crate::app::{App, Effect, Message};
use crate::i18n::I18n;
use crate::jam::protocol::Op;
use crate::jam::state::{JamState, Phase};
use crate::jam::{JamOut, Role};
use crate::library::FAVORITES_SCOPE;
use crate::playlist_link;
use crate::screens::Screen;
use crate::settings::NativeSettings;
use crate::ui::{ListCommand, ListId, ListRef, PlayerMessage, ReplyTag, UiMessage};
use crate::user_data::{DailyMix, DailyMixes, Playlist, SavedAlbum, Track, UserData};
use crate::window::PersistedWindowState;
use iced::Point;
use riff_core::services::shared_list::SharedList;
use serde_json::{Value, json};

fn track(id: &str) -> Track {
  Track {
    id: Some(id.to_string()),
    title: Some(format!("Track {id}")),
    artist: Some(format!("Artist {id}")),
    duration: Some(200.0),
    url: Some(format!("https://example.org/{id}")),
    platform: Some("ytmusic".to_string()),
    ..Track::default()
  }
}

fn tracks(ids: &[&str]) -> Vec<Track> {
  ids.iter().map(|id| track(id)).collect()
}

fn app() -> App {
  App::new(
    PersistedWindowState::default(),
    NativeSettings::default(),
    I18n::default(),
  )
  .with_data(UserData {
    favorites: tracks(&["a", "b", "c"]),
    playlists: vec![Playlist {
      id: Some("p".into()),
      name: Some("Road".into()),
      tracks: tracks(&["x", "y", "z", "u", "v", "w"]),
      ..Playlist::default()
    }],
    history: tracks(&["h1", "h2"]),
    local_files: vec![track("l1"), track("l2")],
    autoplay: false,
    ..UserData::default()
  })
}

fn ui(app: &mut App, message: UiMessage) -> Vec<Effect> {
  app.update(Message::Ui(message))
}

fn run(app: &mut App, list: ListRef, command: ListCommand) -> Vec<Effect> {
  ui(app, UiMessage::List(Box::new(list), command))
}

fn album(id: &str) -> ListRef {
  ListRef::Album(Box::new(SavedAlbum {
    id: Some(id.into()),
    title: Some(format!("Album {id}")),
    artist: Some("Band".into()),
    ..SavedAlbum::default()
  }))
}

/// Reply of the core for the `count` tracks of album `id`.
fn answer(id: &str, count: usize) -> Result<Value, String> {
  let tracks: Vec<Value> = (0..count)
    .map(|rank| {
      json!({
        "id": format!("{id}{rank}"),
        "title": format!("{id} {rank}"),
        "url": format!("https://example.org/{id}/{rank}"),
      })
    })
    .collect();
  Ok(json!({ "success": true, "tracks": tracks }))
}

fn tag(effects: &[Effect]) -> ReplyTag {
  effects
    .iter()
    .find_map(|effect| match effect {
      Effect::CoreJson {
        tag, path, query, ..
      } if *path == "/api/ytm/album" => {
        assert!(query.iter().any(|(key, _)| key == "title"));
        Some(tag.clone())
      }
      _ => None,
    })
    .expect("album tracks asked for")
}

fn asks_for_tracks(effects: &[Effect]) -> bool {
  effects
    .iter()
    .any(|effect| matches!(effect, Effect::CoreJson { path, .. } if *path == "/api/ytm/album"))
}

fn toasts(effects: &[Effect]) -> Vec<&str> {
  effects
    .iter()
    .filter_map(|effect| match effect {
      Effect::Toast(text, _) => Some(text.as_str()),
      _ => None,
    })
    .collect()
}

fn queue(app: &App) -> Vec<&str> {
  app
    .player
    .queue
    .iter()
    .map(|track| track.id.as_deref().unwrap_or(""))
    .collect()
}

fn current(app: &App) -> &str {
  app
    .player
    .current
    .as_ref()
    .and_then(|track| track.id.as_deref())
    .unwrap_or("")
}

fn numbered(id: &str, count: usize) -> Vec<String> {
  (0..count).map(|rank| format!("{id}{rank}")).collect()
}

/// `run` on an album that is not open, answered with `count` tracks.
fn fetched(app: &mut App, id: &str, count: usize, command: ListCommand) -> Vec<Effect> {
  let asked = tag(&run(app, album(id), command));
  ui(app, UiMessage::Reply(asked, answer(id, count)))
}

fn play_row(app: &mut App) {
  ui(app, UiMessage::RowActivated(ListId::Favorites, 0));
}

#[test]
fn play_on_an_album_queues_its_tracks_in_order_under_its_scope() {
  let mut app = app();
  app.data.shuffle = true;
  fetched(&mut app, "m", 13, ListCommand::Play);
  assert_eq!(queue(&app), numbered("m", 13));
  assert_eq!(app.player.index, Some(0));
  assert_eq!(current(&app), "m0");
  assert_eq!(app.player.scope.as_deref(), Some("album:m"));
  assert!(!app.player.shuffle && app.data.shuffle);
  assert_eq!(app.player.queue[0].album.as_deref(), Some("Album m"));
}

#[test]
fn shuffle_on_an_album_mixes_every_track_and_remembers_nothing() {
  let mut app = app();
  fetched(&mut app, "m", 13, ListCommand::Shuffle);
  assert!(app.player.shuffle && !app.data.shuffle);
  assert!(app.data.shuffle_lists.is_empty());
  assert_eq!(current(&app), queue(&app)[app.player.index.unwrap()]);
  assert_ne!(queue(&app), numbered("m", 13), "13! orders: never the same");
  let mut all = queue(&app);
  all.sort_unstable();
  let mut wanted = numbered("m", 13);
  wanted.sort_unstable();
  assert_eq!(all, wanted);
}

#[test]
fn the_playbar_toggle_on_an_album_queue_flips_it_and_the_global_setting() {
  let mut app = app();
  fetched(&mut app, "m", 13, ListCommand::Shuffle);
  app.update(Message::Player(PlayerMessage::ToggleShuffle));
  assert!(!app.player.shuffle && !app.data.shuffle);
  assert_eq!(queue(&app), numbered("m", 13));
  app.update(Message::Player(PlayerMessage::ToggleShuffle));
  assert!(app.player.shuffle && app.data.shuffle);
  assert!(app.data.shuffle_lists.is_empty());
}

#[test]
fn an_album_without_id_takes_its_title_and_artist_as_scope() {
  let mut app = app();
  let list = ListRef::Album(Box::new(SavedAlbum {
    title: Some("T".into()),
    artist: Some("A".into()),
    ..SavedAlbum::default()
  }));
  let asked = tag(&run(&mut app, list, ListCommand::Play));
  ui(&mut app, UiMessage::Reply(asked, answer("m", 2)));
  assert_eq!(app.player.scope.as_deref(), Some("album:T:A"));
}

#[test]
fn the_open_album_plays_at_once() {
  let mut app = app();
  let ListRef::Album(saved) = album("m") else {
    unreachable!()
  };
  ui(&mut app, UiMessage::OpenAlbum(saved));
  let run_id = app.ui.album.run;
  ui(
    &mut app,
    UiMessage::Reply(ReplyTag::AlbumTracks { run: run_id }, answer("m", 3)),
  );
  let effects = run(&mut app, album("m"), ListCommand::Play);
  assert!(!asks_for_tracks(&effects));
  assert_eq!(queue(&app), numbered("m", 3));
}

#[test]
fn shuffle_then_play_on_a_playlist_keeps_its_shuffle_memory_true() {
  let mut app = app();
  let list = ListRef::Playlist("p".into());
  run(&mut app, list.clone(), ListCommand::Shuffle);
  assert!(app.player.shuffle && app.data.shuffle_on("pl:p"));
  assert_eq!(app.player.scope.as_deref(), Some("pl:p"));
  run(&mut app, list, ListCommand::Play);
  assert!(!app.player.shuffle && app.data.shuffle_lists.is_empty());
  assert_eq!(queue(&app), ["x", "y", "z", "u", "v", "w"]);
}

#[test]
fn liked_local_history_and_artist_play_as_displayed() {
  let mut app = app();
  app.data.shuffle_lists = vec![FAVORITES_SCOPE.to_string()];
  run(&mut app, ListRef::Liked, ListCommand::Play);
  assert_eq!(queue(&app), ["a", "b", "c"]);
  assert!(app.data.shuffle_lists.is_empty());
  run(&mut app, ListRef::Local, ListCommand::Play);
  assert_eq!(queue(&app), ["l1", "l2"]);
  assert_eq!(app.player.scope.as_deref(), Some("local"));
  let history: Vec<String> = app
    .data
    .history
    .iter()
    .map(|track| track.id.clone().unwrap())
    .collect();
  run(&mut app, ListRef::History, ListCommand::Play);
  assert_eq!(queue(&app), history);
  assert_eq!(app.player.scope.as_deref(), Some("history"));
  app.ui.artist.name = "Band".into();
  app.ui.artist.tracks = tracks(&["r", "s", "t", "r2", "s2", "t2"]);
  run(&mut app, ListRef::Artist("Band".into()), ListCommand::Play);
  assert_eq!(queue(&app), ["r", "s", "t", "r2", "s2", "t2"]);
  assert_eq!(app.player.scope.as_deref(), Some("artist:Band"));
}

#[test]
fn play_next_from_an_album_card_menu_inserts_its_tracks_after_the_current_one() {
  let mut app = app();
  play_row(&mut app);
  ui(
    &mut app,
    UiMessage::ListMenu(Box::new(album("m")), Point::new(10.0, 10.0)),
  );
  let item = app
    .menu
    .as_ref()
    .unwrap()
    .items
    .iter()
    .find(|item| item.label == "Play next")
    .unwrap()
    .message
    .clone();
  let asked = tag(&app.update(item));
  assert_eq!(queue(&app), ["a", "b", "c"]);
  let effects = ui(&mut app, UiMessage::Reply(asked, answer("m", 3)));
  assert_eq!(queue(&app), ["a", "m0", "m1", "m2", "b", "c"]);
  assert_eq!(current(&app), "a");
  assert_eq!(toasts(&effects), ["Playing 3 tracks next"]);
}

#[test]
fn every_addition_to_the_queue_is_honored() {
  let mut app = app();
  play_row(&mut app);
  let first = tag(&run(&mut app, album("m"), ListCommand::AddToQueue));
  let second = tag(&run(&mut app, album("n"), ListCommand::AddToQueue));
  run(&mut app, ListRef::Local, ListCommand::PlayNext);
  let effects = ui(&mut app, UiMessage::Reply(first, answer("m", 2)));
  assert_eq!(toasts(&effects), ["2 tracks added to queue"]);
  ui(&mut app, UiMessage::Reply(second, answer("n", 2)));
  assert_eq!(
    queue(&app),
    ["a", "l1", "l2", "m0", "m1", "n0", "n1", "b", "c"]
  );
}

#[test]
fn adding_a_list_with_nothing_playing_starts_it() {
  let mut app = app();
  let effects = run(&mut app, ListRef::Liked, ListCommand::AddToQueue);
  assert_eq!(current(&app), "a");
  assert_eq!(queue(&app), ["a", "b", "c"]);
  assert_eq!(toasts(&effects), ["3 tracks added to queue"]);
  assert!(app.player.loading);
}

#[test]
fn of_two_plays_on_two_cards_only_the_second_one_plays() {
  let mut app = app();
  let first = tag(&run(&mut app, album("m"), ListCommand::Play));
  let second = tag(&run(&mut app, album("n"), ListCommand::Play));
  ui(&mut app, UiMessage::Reply(first, answer("m", 2)));
  assert!(app.player.queue.is_empty());
  ui(&mut app, UiMessage::Reply(second, answer("n", 2)));
  assert_eq!(queue(&app), ["n0", "n1"]);
}

#[test]
fn a_reply_that_comes_after_another_track_was_started_is_ignored() {
  let mut app = app();
  let asked = tag(&run(&mut app, album("m"), ListCommand::Shuffle));
  play_row(&mut app);
  let effects = ui(&mut app, UiMessage::Reply(asked, answer("m", 2)));
  assert!(effects.is_empty());
  assert_eq!(queue(&app), ["a", "b", "c"]);
}

#[test]
fn a_play_that_starts_at_once_cancels_the_one_still_waiting() {
  let mut app = app();
  let asked = tag(&run(&mut app, album("m"), ListCommand::Play));
  run(&mut app, ListRef::Liked, ListCommand::Play);
  ui(&mut app, UiMessage::Reply(asked, answer("m", 2)));
  assert_eq!(queue(&app), ["a", "b", "c"]);
}

#[test]
fn an_empty_or_failed_album_says_so_and_leaves_the_queue() {
  for reply in [
    Ok(json!({ "success": true, "tracks": [] })),
    Ok(json!({ "success": false, "error": "No tracks found" })),
    Err("timeout".to_string()),
  ] {
    let mut app = app();
    play_row(&mut app);
    let token = app.player.token;
    let asked = tag(&run(&mut app, album("m"), ListCommand::Play));
    let effects = ui(&mut app, UiMessage::Reply(asked, reply));
    assert_eq!(toasts(&effects), ["Failed to load album tracks"]);
    assert_eq!(queue(&app), ["a", "b", "c"]);
    assert_eq!(app.player.token, token);
  }
  let mut app = app();
  app.data.history.clear();
  let effects = run(&mut app, ListRef::History, ListCommand::Play);
  assert_eq!(toasts(&effects), ["No tracks to show"]);
  assert!(app.player.queue.is_empty());
}

#[test]
fn a_list_of_blocked_tracks_tells_it_and_moves_nothing() {
  for command in [
    ListCommand::Play,
    ListCommand::Shuffle,
    ListCommand::PlayNext,
    ListCommand::AddToQueue,
    ListCommand::Radio,
  ] {
    let mut app = app();
    play_row(&mut app);
    for id in ["x", "y", "z", "u", "v", "w"] {
      app.data.toggle_block_track(&track(id));
    }
    let effects = run(&mut app, ListRef::Playlist("p".into()), command);
    assert_eq!(
      toasts(&effects),
      ["All these tracks are blocked"],
      "{command:?}"
    );
    assert_eq!(queue(&app), ["a", "b", "c"]);
    assert!(app.data.shuffle_lists.is_empty() && !app.player.radio);
  }
}

#[test]
fn blocked_tracks_are_not_added_to_the_queue() {
  let mut app = app();
  play_row(&mut app);
  app.data.toggle_block_track(&track("l1"));
  let effects = run(&mut app, ListRef::Local, ListCommand::AddToQueue);
  assert_eq!(queue(&app), ["a", "l2", "b", "c"]);
  assert_eq!(toasts(&effects), ["Added to queue"]);
}

#[test]
fn radio_starts_on_the_first_playable_track_of_an_album() {
  let mut app = app();
  let asked = tag(&run(&mut app, album("m"), ListCommand::Radio));
  let mut blocked = track("m0");
  blocked.title = Some("m 0".into());
  blocked.artist = Some("Band".into());
  blocked.url = Some("https://example.org/m/0".into());
  app.data.toggle_block_track(&blocked);
  ui(&mut app, UiMessage::Reply(asked, answer("m", 3)));
  assert!(app.player.radio);
  assert_eq!(current(&app), "m1");
  assert_eq!(queue(&app), ["m1"]);
}

#[test]
fn radio_of_a_playlist_draws_a_playable_track() {
  let mut seeds = std::collections::HashSet::new();
  for _ in 0..40 {
    let mut app = app();
    app.data.toggle_block_track(&track("x"));
    run(&mut app, ListRef::Playlist("p".into()), ListCommand::Radio);
    assert!(app.player.radio);
    seeds.insert(current(&app).to_string());
  }
  assert!(!seeds.contains("x") && seeds.len() > 1, "{seeds:?}");
}

/// Commands a jam guest sends to the host.
fn sent(effects: &[Effect]) -> Vec<&Op> {
  effects
    .iter()
    .filter_map(|effect| match effect {
      Effect::JamSend(JamOut::Command { op, .. }) => Some(op),
      _ => None,
    })
    .collect()
}

#[test]
fn in_a_jam_lists_go_to_the_host_and_radio_is_refused() {
  let mut app = app();
  let mut jam = JamState::new(Role::Guest, "me");
  jam.phase = Phase::Live;
  app.jam = Some(Box::new(jam));
  let list = ListRef::Playlist("p".into());
  let ids = |tracks: &[crate::jam::protocol::WireTrack]| -> Vec<String> {
    tracks.iter().filter_map(|track| track.id.clone()).collect()
  };

  let effects = run(&mut app, list.clone(), ListCommand::Play);
  let [Op::PlayNow { tracks }] = sent(&effects)[..] else {
    panic!("{effects:?}");
  };
  assert_eq!(ids(tracks), ["x", "y", "z", "u", "v", "w"]);

  let effects = run(&mut app, list.clone(), ListCommand::Shuffle);
  let [Op::PlayNow { tracks }] = sent(&effects)[..] else {
    panic!("{effects:?}");
  };
  let mut mixed = ids(tracks);
  mixed.sort_unstable();
  assert_eq!(mixed, ["u", "v", "w", "x", "y", "z"]);

  for (command, next) in [
    (ListCommand::PlayNext, true),
    (ListCommand::AddToQueue, false),
  ] {
    let effects = run(&mut app, list.clone(), command);
    assert!(
      matches!(sent(&effects)[..], [Op::Add { next: sent, .. }] if *sent == next),
      "{effects:?}"
    );
  }

  let effects = run(&mut app, album("m"), ListCommand::Radio);
  assert!(!asks_for_tracks(&effects) && sent(&effects).is_empty());
  assert!(matches!(&effects[..], [Effect::Toast(..)]), "{effects:?}");
  assert!(app.player.queue.is_empty());
}

fn menu_labels(app: &mut App, list: ListRef) -> Vec<String> {
  ui(app, UiMessage::ListMenu(Box::new(list), Point::ORIGIN));
  app
    .menu
    .as_ref()
    .unwrap()
    .items
    .iter()
    .map(|item| item.label.clone())
    .collect()
}

fn mix_list() -> ListRef {
  ListRef::Album(Box::new(SavedAlbum {
    id: Some("daily-mix-1".into()),
    title: Some("Daily Mix 1".into()),
    kind: Some("Daily Mix".into()),
    ..SavedAlbum::default()
  }))
}

#[test]
fn the_menu_of_each_list_offers_what_applies_to_it() {
  let mut app = app();
  let common = [
    "Play",
    "Shuffle",
    "Play next",
    "Add to queue",
    "Start radio",
  ];
  let with = |extra: &[&str]| -> Vec<String> {
    common
      .iter()
      .chain(extra)
      .map(|label| (*label).to_string())
      .collect()
  };
  assert_eq!(
    menu_labels(&mut app, album("m")),
    with(&["Save album", "Download all", "Export as JSON"])
  );
  assert_eq!(
    menu_labels(&mut app, mix_list()),
    with(&["Download all", "Export as JSON"])
  );
  assert_eq!(
    menu_labels(&mut app, ListRef::Playlist("p".into())),
    with(&[
      "Blind test",
      "Download all",
      "Available offline",
      "Copy link",
      "Export as JSON",
      "Move to folder",
      "Delete playlist"
    ])
  );
  assert_eq!(
    menu_labels(&mut app, ListRef::Liked),
    with(&[
      "Blind test",
      "Download all",
      "Available offline",
      "Export as JSON"
    ])
  );
  assert_eq!(menu_labels(&mut app, ListRef::Local), with(&[]));
  assert_eq!(menu_labels(&mut app, ListRef::History), with(&[]));
  assert_eq!(
    menu_labels(&mut app, ListRef::Artist("Band".into())),
    with(&["Block artist"])
  );
  menu_labels(&mut app, album("m"));
  let items = &app.menu.as_ref().unwrap().items;
  assert_ne!(items[2].icon, items[3].icon, "play next and add to queue");
}

#[test]
fn a_daily_mix_card_plays_from_the_stored_mix() {
  let mut app = app();
  app.data.daily_mixes = Some(DailyMixes {
    mixes: vec![DailyMix {
      id: Some("daily-mix-1".into()),
      tracks: tracks(&["d", "e"]),
      ..DailyMix::default()
    }],
    ..DailyMixes::default()
  });
  let effects = run(&mut app, mix_list(), ListCommand::Play);
  assert!(!asks_for_tracks(&effects));
  assert_eq!(queue(&app), ["d", "e"]);
  assert_eq!(app.player.scope.as_deref(), Some("mix:daily-mix-1"));
}

#[test]
fn a_local_album_card_plays_the_local_files_by_track_number() {
  let mut app = app();
  app.data.local_files = [("l2", 2), ("l1", 1), ("other", 1)]
    .into_iter()
    .map(|(id, number)| {
      let mut file = track(id);
      file.album = Some(if id == "other" { "B" } else { "A" }.into());
      file.extra.insert("trackNumber".into(), json!(number));
      file
    })
    .collect();
  let effects = run(
    &mut app,
    ListRef::Album(Box::new(SavedAlbum {
      id: Some("local_alb_A".into()),
      title: Some("A".into()),
      kind: Some("Local Album".into()),
      ..SavedAlbum::default()
    })),
    ListCommand::Play,
  );
  assert!(!asks_for_tracks(&effects));
  assert_eq!(queue(&app), ["l1", "l2"]);
}

#[test]
fn saving_from_a_card_saves_at_once_and_asks_for_no_track() {
  let mut app = app();
  let effects = run(&mut app, album("m"), ListCommand::Save);
  assert!(!asks_for_tracks(&effects));
  assert_eq!(app.data.saved_albums.len(), 1);
  run(&mut app, album("m"), ListCommand::Save);
  assert!(app.data.saved_albums.is_empty());
}

#[test]
fn export_of_an_album_card_writes_its_tracks_once_they_are_known() {
  let mut app = app();
  let effects = fetched(&mut app, "m", 2, ListCommand::Export);
  let Some(Effect::ExportPlaylist { name, content }) = effects.first() else {
    panic!("{effects:?}");
  };
  assert_eq!(name, "Album m.json");
  assert!(content.contains("m 1"));
  assert!(app.player.queue.is_empty());
}

#[test]
fn download_all_takes_any_playlist_album_or_the_liked_tracks() {
  let mut app = app();
  run(
    &mut app,
    ListRef::Playlist("p".into()),
    ListCommand::DownloadAll,
  );
  let batch = app.ui.download.batch.as_ref().unwrap();
  assert_eq!((batch.name.as_str(), batch.tracks.len()), ("Road", 6));
  app.ui.download.batch = None;
  fetched(&mut app, "m", 2, ListCommand::DownloadAll);
  let batch = app.ui.download.batch.as_ref().unwrap();
  assert_eq!((batch.name.as_str(), batch.tracks.len()), ("Album m", 2));
}

fn video(n: usize) -> String {
  format!("video-{n:05}")
}

/// A track of YouTube Music, whose id is its video.
fn online(n: usize) -> Track {
  track(&video(n))
}

fn with_playlist(tracks: Vec<Track>) -> App {
  let mut app = app();
  app.data.playlists[0].tracks = tracks;
  app
}

fn copy_link(app: &mut App) -> Vec<Effect> {
  run(app, ListRef::Playlist("p".into()), ListCommand::CopyLink)
}

/// The list in the link put on the clipboard.
fn copied(effects: &[Effect]) -> Option<SharedList> {
  effects.iter().find_map(|effect| match effect {
    Effect::CopyText(link) => playlist_link::from_link(link),
    _ => None,
  })
}

fn video_ids(numbers: impl IntoIterator<Item = usize>) -> Vec<String> {
  numbers.into_iter().map(video).collect()
}

#[test]
fn copying_a_playlist_puts_its_videos_in_a_link_in_its_own_order_without_any_request() {
  let mut chosen = online(9);
  chosen.set_chosen_video(Some(&video(7)));
  let mut inherited = online(3);
  inherited.platform = None;
  let mut app = with_playlist(vec![online(2), chosen, inherited, online(1)]);
  app.data.playlist_sort = crate::user_data::SortMode::AddedDesc;
  let effects = copy_link(&mut app);
  let list = copied(&effects).expect("a link");
  assert_eq!(list.name(), "Road");
  assert_eq!(list.ids(), video_ids([2, 7, 3, 1]));
  assert_eq!(toasts(&effects), ["Link copied"]);
  assert_eq!(effects.len(), 2, "{effects:?}");
}

#[test]
fn the_tracks_that_are_not_on_youtube_are_left_out_and_counted() {
  let on = |n: usize, platform: &str| {
    let mut track = online(n);
    track.platform = Some(platform.into());
    track
  };
  let mut unnamed = online(5);
  unnamed.id = None;
  let mut app = with_playlist(vec![
    on(1, "local"),
    on(2, "soundcloud"),
    on(3, "youtube"),
    track("alb_x_0"),
    unnamed.clone(),
  ]);
  let effects = copy_link(&mut app);
  assert_eq!(copied(&effects).expect("a link").ids(), video_ids([3]));
  assert_eq!(
    toasts(&effects),
    ["Link copied, without 4 tracks that are not on YouTube"]
  );

  let mut app = with_playlist(vec![online(1), on(2, "soundcloud")]);
  assert_eq!(
    toasts(&copy_link(&mut app)),
    ["Link copied, without 1 track that is not on YouTube"]
  );

  // Without a platform of its own, a track has the one of the app.
  app.data.playlists[0].tracks[0].platform = None;
  app.data.platform = "soundcloud".into();
  let effects = copy_link(&mut app);
  assert_eq!(copied(&effects), None);
  assert_eq!(
    toasts(&effects),
    ["No track of this playlist can go in a link"]
  );

  for tracks in [Vec::new(), vec![on(1, "local"), unnamed]] {
    let effects = copy_link(&mut with_playlist(tracks));
    assert_eq!(copied(&effects), None);
    assert_eq!(
      toasts(&effects),
      ["No track of this playlist can go in a link"]
    );
  }
}

#[test]
fn a_link_holds_150_tracks_and_copies_nothing_beyond() {
  let full = copy_link(&mut with_playlist((0..150).map(online).collect()));
  assert_eq!(copied(&full).expect("a link").ids().len(), 150);

  let mut app = with_playlist((0..151).map(online).collect());
  let effects = copy_link(&mut app);
  assert!(
    !effects
      .iter()
      .any(|effect| matches!(effect, Effect::CopyText(_)))
  );
  assert_eq!(
    toasts(&effects),
    ["A link holds 150 tracks at most. Use “Export as JSON” for this playlist."]
  );
}

#[test]
fn a_playlist_without_a_name_to_show_is_shared_under_a_plain_one() {
  let mut app = with_playlist(vec![online(1)]);
  app.data.playlists[0].name = Some("\u{202e} ".into());
  let list = copied(&copy_link(&mut app)).expect("a link");
  assert_eq!(list.name(), "Playlist");
}

fn shared(count: usize) -> SharedList {
  SharedList::new("Road trip", video_ids(0..count)).expect("list")
}

fn open(app: &mut App, list: SharedList) -> Vec<Effect> {
  ui(app, UiMessage::OpenSharedList(Box::new(list)))
}

/// The tag of the request for the tracks of a shared list, which names exactly its ids.
fn shared_tag(effects: &[Effect], list: &SharedList) -> ReplyTag {
  let asked: Vec<_> = effects
    .iter()
    .filter_map(|effect| match effect {
      Effect::CoreJson {
        tag, path, body, ..
      } => Some((tag, *path, body.clone())),
      _ => None,
    })
    .collect();
  let [(tag, "/api/ytm-songs", Some(body))] = asked.as_slice() else {
    panic!("one request: {asked:?}");
  };
  let body: Value = serde_json::from_str(body).expect("JSON");
  assert_eq!(body, json!({ "ids": list.ids(), "maxRequests": 40 }));
  (*tag).clone()
}

/// Reply of the core with the songs of these numbers.
fn songs(numbers: impl IntoIterator<Item = usize>) -> Result<Value, String> {
  let tracks: Vec<Value> = numbers
    .into_iter()
    .map(|n| {
      json!({
        "id": video(n),
        "title": format!("Song {n}"),
        "artist": "Band",
        "url": format!("https://www.youtube.com/watch?v={}", video(n)),
        "platform": "youtube",
      })
    })
    .collect();
  Ok(json!({ "success": true, "tracks": tracks, "complete": true }))
}

/// A shared list of three tracks, open and loaded.
fn loaded(app: &mut App) {
  let list = shared(3);
  let tag = shared_tag(&open(app, list.clone()), &list);
  ui(app, UiMessage::Reply(tag, songs(0..3)));
}

fn shared_page(app: &App) -> ListRef {
  ListRef::Album(Box::new(app.ui.album.album.clone()))
}

#[test]
fn opening_a_shared_list_shows_its_page_and_neither_saves_nor_plays() {
  let mut app = app();
  let playlists = app.data.playlists.len();
  let list = shared(3);
  let effects = open(&mut app, list.clone());
  let tag = shared_tag(&effects, &list);
  assert_eq!(app.screen, Screen::Album);
  assert_eq!(app.ui.album.album.title.as_deref(), Some("Road trip"));
  assert_eq!(app.ui.album.album.kind.as_deref(), Some("Playlist"));
  assert_eq!(app.ui.album.album.id, None);
  assert!(app.ui.album.loading && app.ui.album.tracks.is_empty());

  let mut effects_after = ui(&mut app, UiMessage::Reply(tag, songs(0..3)));
  assert!(!app.ui.album.loading && app.ui.album.error.is_none());
  assert_eq!(app.ui.album.tracks.len(), 3);
  assert!(toasts(&effects_after).is_empty());
  effects_after.extend(effects);
  assert!(
    !effects_after
      .iter()
      .any(|effect| matches!(effect, Effect::ScheduleSave(_))),
    "{effects_after:?}"
  );
  assert!(app.data.saved_albums.is_empty());
  assert_eq!(app.data.playlists.len(), playlists);
  assert!(app.player.current.is_none() && app.player.queue.is_empty());
}

#[test]
fn the_tracks_that_could_not_be_loaded_are_counted() {
  let mut app = app();
  let list = shared(5);
  let tag = shared_tag(&open(&mut app, list.clone()), &list);
  let effects = ui(&mut app, UiMessage::Reply(tag, songs([0, 2, 4])));
  assert_eq!(app.ui.album.tracks.len(), 3);
  assert_eq!(toasts(&effects), ["2 tracks could not be loaded"]);

  let list = shared(2);
  let tag = shared_tag(&open(&mut app, list.clone()), &list);
  let effects = ui(&mut app, UiMessage::Reply(tag, songs([1])));
  assert_eq!(toasts(&effects), ["1 track could not be loaded"]);

  // Never more tracks than asked for.
  let list = shared(2);
  let tag = shared_tag(&open(&mut app, list.clone()), &list);
  let effects = ui(&mut app, UiMessage::Reply(tag, songs(0..9)));
  assert_eq!(app.ui.album.tracks.len(), 2);
  assert!(toasts(&effects).is_empty());
}

#[test]
fn a_shared_list_that_fails_says_so_and_offers_nothing() {
  for reply in [
    Err("offline".to_string()),
    Ok(json!({ "success": false, "error": "no video id" })),
    Ok(json!({ "success": true, "tracks": [] })),
    Ok(json!({ "success": true, "tracks": [1, "two"] })),
  ] {
    let mut app = app();
    let list = shared(3);
    let tag = shared_tag(&open(&mut app, list.clone()), &list);
    ui(&mut app, UiMessage::Reply(tag, reply.clone()));
    assert!(!app.ui.album.loading, "{reply:?}");
    assert_eq!(
      app.ui.album.error.as_deref(),
      Some("This playlist could not be loaded")
    );
    let page = shared_page(&app);
    assert!(run(&mut app, page.clone(), ListCommand::Play).is_empty());
    assert!(run(&mut app, page.clone(), ListCommand::Save).is_empty());
    assert!(ui(&mut app, UiMessage::ToggleSaveAlbum).is_empty());
    ui(&mut app, UiMessage::ListMenu(Box::new(page), Point::ORIGIN));
    assert!(app.menu.is_none());
    assert_eq!(app.data.playlists.len(), 1);
  }
}

#[test]
fn a_shared_list_asks_for_nothing_else_while_loading() {
  let mut app = app();
  open(&mut app, shared(3));
  let page = shared_page(&app);
  for command in [
    ListCommand::Play,
    ListCommand::Save,
    ListCommand::DownloadAll,
    ListCommand::Export,
  ] {
    assert!(
      run(&mut app, page.clone(), command).is_empty(),
      "{command:?}"
    );
  }
  assert!(ui(&mut app, UiMessage::ToggleSaveAlbum).is_empty());
  assert!(app.data.saved_albums.is_empty());
  assert_eq!(app.data.playlists.len(), 1);
}

#[test]
fn a_late_reply_of_a_shared_list_is_dropped() {
  let mut app = app();
  let first = shared(3);
  let tag = shared_tag(&open(&mut app, first.clone()), &first);
  let second = shared(4);
  open(&mut app, second);
  let effects = ui(&mut app, UiMessage::Reply(tag.clone(), songs(0..3)));
  assert!(effects.is_empty() && app.ui.album.loading);
  assert!(app.ui.album.tracks.is_empty());

  ui(
    &mut app,
    UiMessage::OpenAlbum(Box::new(SavedAlbum {
      id: Some("m".into()),
      title: Some("Album m".into()),
      ..SavedAlbum::default()
    })),
  );
  assert_eq!(app.ui.album.shared, None);
  let effects = ui(&mut app, UiMessage::Reply(tag, songs(0..3)));
  assert!(effects.is_empty() && app.ui.album.tracks.is_empty());
}

#[test]
fn a_shared_list_plays_and_shuffles_its_tracks() {
  let mut app = app();
  loaded(&mut app);
  let page = shared_page(&app);
  let effects = run(&mut app, page.clone(), ListCommand::Play);
  assert!(!asks_for_tracks(&effects));
  assert_eq!(queue(&app), video_ids(0..3));
  let effects = run(&mut app, page, ListCommand::Shuffle);
  assert!(!asks_for_tracks(&effects));
  assert!(app.player.shuffle && app.player.queue.len() == 3);
}

/// The heart of the page and the entry of its menu.
#[test]
fn saving_a_shared_list_makes_one_local_playlist_and_opens_it() {
  for from_menu in [false, true] {
    let mut app = app();
    loaded(&mut app);
    let page = shared_page(&app);
    assert_eq!(
      menu_labels(&mut app, page.clone())[5..],
      ["Save playlist", "Download all", "Export as JSON"]
    );
    let effects = if from_menu {
      run(&mut app, page, ListCommand::Save)
    } else {
      ui(&mut app, UiMessage::ToggleSaveAlbum)
    };
    assert_eq!(toasts(&effects), ["Playlist saved"]);
    assert!(
      effects
        .iter()
        .any(|effect| matches!(effect, Effect::ScheduleSave(_)))
    );
    assert!(app.data.saved_albums.is_empty());
    let [_, saved] = app.data.playlists.as_slice() else {
      panic!("one more playlist");
    };
    assert_eq!(saved.name.as_deref(), Some("Road trip"));
    assert_eq!(
      saved
        .tracks
        .iter()
        .map(|track| track.id.clone().unwrap_or_default())
        .collect::<Vec<_>>(),
      video_ids(0..3)
    );
    assert_eq!(app.screen, Screen::PlaylistDetail);
    assert_eq!(app.ui.playlist_id, saved.id);
  }
}

#[test]
fn a_shared_list_kept_twice_from_its_page_is_one_playlist() {
  let mut app = app();
  loaded(&mut app);
  ui(&mut app, UiMessage::ToggleSaveAlbum);
  let kept = app.ui.playlist_id.clone().expect("kept");
  let count = app.data.playlists.len();
  app.update(Message::Navigate(Screen::Album));
  assert_eq!(toasts(&ui(&mut app, UiMessage::ToggleSaveAlbum)), [""; 0]);
  assert_eq!(app.data.playlists.len(), count);
  assert_eq!(app.screen, Screen::PlaylistDetail);
  // Deleted since: kept again.
  app
    .data
    .playlists
    .retain(|playlist| playlist.id.as_ref() != Some(&kept));
  app.update(Message::Navigate(Screen::Album));
  assert_eq!(
    toasts(&ui(&mut app, UiMessage::ToggleSaveAlbum)),
    ["Playlist saved"]
  );
  assert_eq!(app.data.playlists.len(), count);
}

#[test]
fn a_shared_list_shows_the_covers_of_its_tracks() {
  let mut app = app();
  let list = shared(5);
  let tag = shared_tag(&open(&mut app, list.clone()), &list);
  let mut reply = songs(0..5).expect("reply");
  for (n, track) in reply["tracks"]
    .as_array_mut()
    .expect("tracks")
    .iter_mut()
    .enumerate()
  {
    track["thumbnail"] = json!(format!("https://i.ytimg.com/{n}.jpg"));
  }
  ui(&mut app, UiMessage::Reply(tag, Ok(reply)));
  let url = |n: usize| format!("https://i.ytimg.com/{n}.jpg");
  assert_eq!(app.ui.album.grid_covers, [url(0), url(1), url(2), url(3)]);
  assert_eq!(app.ui.album.album.cover, Some(url(0)));
}
