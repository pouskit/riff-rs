//! Tests of the artist and album pages of YouTube Music.

use crate::app::{App, Effect, Message};
use crate::i18n::I18n;
use crate::screens::Screen;
use crate::settings::NativeSettings;
use crate::ui::{ArtistShelf, ListCommand, ListId, ListRef, ReplyTag, UiMessage};
use crate::user_data::{AlbumKind, FavoriteArtist, Playlist, SavedAlbum, Track, UserData};
use crate::window::PersistedWindowState;
use serde_json::{Value, json};

fn app_with(data: UserData) -> App {
  App::new(
    PersistedWindowState::default(),
    NativeSettings::default(),
    I18n::default(),
  )
  .with_data(data)
}

fn app() -> App {
  app_with(UserData {
    autoplay: false,
    ..UserData::default()
  })
}

fn ui(app: &mut App, message: UiMessage) -> Vec<Effect> {
  app.update(Message::Ui(message))
}

fn reply(app: &mut App, tag: ReplyTag, value: Value) -> Vec<Effect> {
  ui(app, UiMessage::Reply(tag, Ok(value)))
}

/// Path, query and tag of a request to the core.
type Request<'a> = (&'a str, Vec<(&'a str, &'a str)>, ReplyTag);

fn requests(effects: &[Effect]) -> Vec<Request<'_>> {
  effects
    .iter()
    .filter_map(|effect| match effect {
      Effect::CoreJson {
        tag, path, query, ..
      } => Some((
        *path,
        query
          .iter()
          .map(|(key, value)| (key.as_str(), value.as_str()))
          .collect(),
        tag.clone(),
      )),
      _ => None,
    })
    .collect()
}

fn param<'a>(query: &[(&str, &'a str)], key: &str) -> &'a str {
  query
    .iter()
    .find(|(name, _)| *name == key)
    .map_or("", |(_, value)| value)
}

fn asked<'a>(effects: &'a [Effect], wanted: &str) -> (Vec<(&'a str, &'a str)>, ReplyTag) {
  requests(effects)
    .into_iter()
    .find(|(path, ..)| *path == wanted)
    .map(|(_, query, tag)| (query, tag))
    .unwrap_or_else(|| panic!("{wanted} not asked"))
}

fn track(id: &str, artist: &str) -> Value {
  json!({ "id": id, "title": format!("Song {id}"), "artist": artist, "duration": 0,
    "url": format!("https://www.youtube.com/watch?v={id}"), "platform": "youtube" })
}

fn tracks(prefix: &str, count: usize) -> Vec<Value> {
  (0..count)
    .map(|n| track(&format!("{prefix}{n}"), "Muse"))
    .collect()
}

fn list(id: &str, title: &str, kind: &str) -> Value {
  json!({ "id": id, "title": title, "artist": "Muse", "year": "2001", "cover": "c.png", "type": kind })
}

fn page() -> Value {
  json!({ "success": true, "artist": {
    "id": "UCmuse", "name": "Muse", "bio": "<b>Bio</b>", "avatar": "a.png", "banner": "b.png",
    "fans": 1234, "isVerified": false, "radioId": "RDEMmuse", "songsId": "VLsongs",
    "tracks": tracks("top", 5),
    "albums": [list("MPREb_1", "Origin", "Album")],
    "singles": [list("MPREb_2", "Dig Down", "Single")],
    "videos": tracks("vid", 7),
    "playlists": [list("VLpl", "Best of", "Playlist")],
    "related": [{ "id": "UCother", "name": "Radiohead", "avatar": "r.png", "fans": 3 }],
    "albumsMore": { "id": "MPADmuse", "params": "p1" },
    "singlesMore": null
  } })
}

fn open(app: &mut App, name: &str) -> (u64, Vec<Effect>) {
  let effects = ui(app, UiMessage::OpenArtist(name.to_string()));
  (app.ui.artist.run, effects)
}

fn opened(app: &mut App) -> u64 {
  let (run, _) = open(app, "Muse");
  reply(app, ReplyTag::Artist { run }, page());
  run
}

fn ids(tracks: &[Track]) -> Vec<&str> {
  tracks.iter().filter_map(|t| t.id.as_deref()).collect()
}

fn followed(name: &str, ytm_id: Option<&str>) -> UserData {
  UserData {
    favorite_artists: vec![FavoriteArtist {
      name: name.to_string(),
      ytm_id: ytm_id.map(str::to_string),
      ..FavoriteArtist::default()
    }],
    ..UserData::default()
  }
}

#[test]
fn a_data_file_without_youtube_music_ids_is_read_back_unchanged() {
  let album =
    json!({ "id": "302127", "title": "Discovery", "artist": "Daft Punk", "type": "Album" });
  let artist = json!({ "name": "Daft Punk", "avatar": "a.png" });
  let read: SavedAlbum = serde_json::from_value(album.clone()).expect("album");
  assert_eq!(read.ytm_id, None);
  assert_eq!(serde_json::to_value(&read).expect("album"), album);
  let read: FavoriteArtist = serde_json::from_value(artist.clone()).expect("artist");
  assert_eq!(read.ytm_id, None);
  assert_eq!(serde_json::to_value(&read).expect("artist"), artist);

  let with = json!({ "name": "Daft Punk", "ytmId": "UC1" });
  let read: FavoriteArtist = serde_json::from_value(with.clone()).expect("artist");
  assert_eq!(read.ytm_id.as_deref(), Some("UC1"));
  assert!(read.extra.is_empty());
  assert_eq!(serde_json::to_value(&read).expect("artist"), with);
}

#[test]
fn the_type_of_a_list_is_read_in_one_place() {
  let kind = |kind: Option<&str>| {
    SavedAlbum {
      kind: kind.map(str::to_string),
      ..SavedAlbum::default()
    }
    .list_kind()
  };
  for (text, expected) in [
    (None, AlbumKind::Album),
    (Some("Single"), AlbumKind::Album),
    (Some("Playlist"), AlbumKind::Playlist),
    (Some("Daily Mix"), AlbumKind::Mix),
    (Some("Local Album"), AlbumKind::Local),
  ] {
    assert_eq!(kind(text), expected, "{text:?}");
  }
}

#[test]
fn a_saved_album_with_a_deezer_id_opens_and_keeps_both_ids() {
  let mut app = app();
  app.data.saved_albums.push(SavedAlbum {
    id: Some("302127".to_string()),
    title: Some("Discovery".to_string()),
    artist: Some("Daft Punk".to_string()),
    ..SavedAlbum::default()
  });
  let effects = ui(&mut app, UiMessage::OpenSavedAlbum(0));
  let (query, tag) = asked(&effects, "/api/ytm/album");
  assert_eq!(param(&query, "id"), "302127");
  let found = json!({ "success": true, "album": { "id": "MPREb_d", "artist": "Daft Punk" },
    "tracks": [track("abcdefghijk", "Daft Punk")], "continuation": null });
  let effects = reply(&mut app, tag, found);
  assert!(
    effects.iter().any(|e| matches!(e, Effect::ScheduleSave(_))),
    "saved"
  );
  let saved = &app.data.saved_albums[0];
  assert_eq!(saved.id.as_deref(), Some("302127"));
  assert_eq!(saved.ytm_id.as_deref(), Some("MPREb_d"));
  assert!(app.data.is_album_saved(&app.ui.album.album));
  // Next time, the YouTube Music id is asked for.
  let effects = ui(&mut app, UiMessage::OpenSavedAlbum(0));
  assert_eq!(param(&asked(&effects, "/api/ytm/album").0, "id"), "MPREb_d");
  // The same album found by a search is still marked as saved.
  assert!(app.data.is_album_saved(&SavedAlbum {
    id: Some("MPREb_d".to_string()),
    ..SavedAlbum::default()
  }));
}

#[test]
fn an_album_not_saved_keeps_its_youtube_music_id_for_when_it_is() {
  let mut app = app();
  let album = SavedAlbum {
    id: Some("302127".to_string()),
    title: Some("Discovery".to_string()),
    ..SavedAlbum::default()
  };
  let effects = ui(&mut app, UiMessage::OpenAlbum(Box::new(album)));
  let tag = asked(&effects, "/api/ytm/album").1;
  reply(
    &mut app,
    tag,
    json!({ "success": true, "album": { "id": "MPREb_d" }, "tracks": [track("abcdefghijk", "x")] }),
  );
  assert!(app.data.saved_albums.is_empty());
  ui(&mut app, UiMessage::ToggleSaveAlbum);
  assert_eq!(app.data.saved_albums[0].ytm_id.as_deref(), Some("MPREb_d"));
  assert_eq!(app.data.saved_albums[0].id.as_deref(), Some("302127"));
}

#[test]
fn a_single_of_the_same_name_keeps_the_saved_album_as_it_is() {
  let mut app = app();
  app.data.saved_albums.push(SavedAlbum {
    id: Some("302127".to_string()),
    title: Some("Veridis Quo".to_string()),
    artist: Some("Daft Punk".to_string()),
    ..SavedAlbum::default()
  });
  // The single card of the artist page: same title and artist, another list.
  let single = SavedAlbum {
    id: Some("MPREb_single".to_string()),
    title: Some("Veridis Quo".to_string()),
    artist: Some("Daft Punk".to_string()),
    ..SavedAlbum::default()
  };
  let effects = ui(&mut app, UiMessage::OpenAlbum(Box::new(single)));
  let tag = asked(&effects, "/api/ytm/album").1;
  reply(
    &mut app,
    tag,
    json!({ "success": true, "album": { "id": "MPREb_single" }, "tracks": [track("abcdefghijk", "x")] }),
  );
  assert_eq!(app.data.saved_albums[0].ytm_id, None);
}

fn long_album(app: &mut App) -> (u64, Vec<Effect>) {
  let album = SavedAlbum {
    id: Some("VLlong".to_string()),
    title: Some("Long".to_string()),
    kind: Some("Playlist".to_string()),
    ..SavedAlbum::default()
  };
  let effects = ui(app, UiMessage::OpenAlbum(Box::new(album)));
  let (query, tag) = asked(&effects, "/api/ytm/album");
  assert_eq!(param(&query, "all"), "");
  let run = app.ui.album.run;
  let first = json!({ "success": true, "album": { "id": "VLlong" }, "tracks": tracks("a", 3), "continuation": "next" });
  (run, reply(app, tag, first))
}

#[test]
fn the_rest_of_a_long_list_is_appended_to_the_open_page() {
  let mut app = app();
  let (run, effects) = long_album(&mut app);
  assert_eq!(app.ui.album.tracks.len(), 3, "the first page shows at once");
  assert!(app.ui.album.loading_more);
  let (query, tag) = asked(&effects, "/api/ytm/playlist");
  assert_eq!(query, [("continuation", "next")]);
  assert_eq!(tag, ReplyTag::AlbumMore { run });

  // A reply to another opening is dropped.
  let rest = json!({ "success": true, "tracks": tracks("b", 2), "complete": true });
  reply(&mut app, ReplyTag::AlbumMore { run: run - 1 }, rest.clone());
  assert_eq!(app.ui.album.tracks.len(), 3);

  reply(&mut app, tag, rest);
  assert_eq!(ids(&app.ui.album.tracks), ["a0", "a1", "a2", "b0", "b1"]);
  assert!(!app.ui.album.loading_more);
  assert_eq!(app.list_len(ListId::Album), 5);
}

#[test]
fn a_list_still_loading_is_asked_whole_to_be_played() {
  let mut app = app();
  long_album(&mut app);
  let list = ListRef::Album(Box::new(app.ui.album.album.clone()));
  let effects = ui(&mut app, UiMessage::List(Box::new(list), ListCommand::Play));
  let (query, tag) = asked(&effects, "/api/ytm/album");
  assert_eq!(param(&query, "all"), "1");
  reply(
    &mut app,
    tag,
    json!({ "success": true, "album": { "id": "VLlong" }, "tracks": tracks("z", 4), "continuation": null }),
  );
  assert_eq!(app.player.queue.len(), 4);
}

#[test]
fn a_cut_list_says_so() {
  let mut app = app();
  let (run, _) = long_album(&mut app);
  let effects = reply(
    &mut app,
    ReplyTag::AlbumMore { run },
    json!({ "success": true, "tracks": [], "complete": false }),
  );
  assert!(!app.ui.album.loading_more);
  assert!(effects.iter().any(|e| matches!(e, Effect::Toast(..))));
}

#[test]
fn an_artist_is_opened_by_its_followed_id_else_by_name_with_the_hint() {
  let mut app = app_with(followed("Muse", Some("UCmuse")));
  app.player.current = serde_json::from_value(track("abcdefghijk", "Muse")).ok();
  let (_, effects) = open(&mut app, "muse");
  let (query, _) = asked(&effects, "/api/ytm/artist");
  assert_eq!(
    (
      param(&query, "id"),
      param(&query, "name"),
      param(&query, "hintTrack")
    ),
    ("UCmuse", "muse", "")
  );
  let (_, effects) = open(&mut app, "Radiohead");
  let (query, _) = asked(&effects, "/api/ytm/artist");
  assert_eq!(
    (param(&query, "id"), param(&query, "hintTrack")),
    ("", "Song abcdefghijk")
  );
}

#[test]
fn the_page_lists_every_shelf_and_a_late_reply_is_ignored() {
  let mut app = app_with(followed("Muse", None));
  let (old, _) = open(&mut app, "Muse");
  let (run, _) = open(&mut app, "Muse");
  reply(&mut app, ReplyTag::Artist { run: old }, page());
  assert!(app.ui.artist.loading);
  reply(&mut app, ReplyTag::Artist { run }, page());
  let view = &app.ui.artist;
  assert_eq!(view.ytm_id.as_deref(), Some("UCmuse"));
  assert_eq!(view.radio_id.as_deref(), Some("RDEMmuse"));
  assert_eq!(view.songs_id.as_deref(), Some("VLsongs"));
  assert_eq!(view.bio, "Bio");
  assert_eq!(view.fans_line, "1,234 monthly listeners");
  assert_eq!(
    (
      view.albums.len(),
      view.singles.len(),
      view.playlists.len(),
      view.videos.len()
    ),
    (1, 1, 1, 7)
  );
  assert_eq!(view.related[0].id, "UCother");
  assert_eq!(view.tracks[0].duration, None, "unknown, not 0:00");
  assert_eq!(app.list_len(ListId::Artist), 5);
  assert_eq!(app.list_len(ListId::ArtistVideos), 5);
  ui(&mut app, UiMessage::ArtistToggleVideos);
  assert_eq!(app.list_len(ListId::ArtistVideos), 7);
  // The followed artist keeps the id found.
  assert_eq!(
    app.data.favorite_artists[0].ytm_id.as_deref(),
    Some("UCmuse")
  );
}

#[test]
fn following_keeps_the_id_of_the_page() {
  let mut app = app();
  opened(&mut app);
  ui(&mut app, UiMessage::ArtistFollow);
  assert_eq!(
    app.data.favorite_artists[0].ytm_id.as_deref(),
    Some("UCmuse")
  );
}

#[test]
fn a_related_artist_opens_by_its_id() {
  let mut app = app();
  opened(&mut app);
  let hit = app.ui.artist.related[0].clone();
  let effects = ui(&mut app, UiMessage::OpenRelatedArtist(Box::new(hit)));
  assert_eq!(app.ui.artist.name, "Radiohead");
  let (query, _) = asked(&effects, "/api/ytm/artist");
  assert_eq!(
    (param(&query, "id"), param(&query, "hintTrack")),
    ("UCother", "")
  );
}

#[test]
fn show_all_asks_for_the_songs_once() {
  let mut app = app();
  let run = opened(&mut app);
  let effects = ui(&mut app, UiMessage::ArtistToggleExpanded);
  let (query, tag) = asked(&effects, "/api/ytm/album");
  assert_eq!(param(&query, "id"), "VLsongs");
  assert_eq!(tag, ReplyTag::ArtistSongs { run });
  assert!(
    requests(&ui(&mut app, UiMessage::ArtistToggleExpanded)).is_empty(),
    "already asked"
  );
  reply(
    &mut app,
    tag,
    json!({ "success": true, "album": { "id": "VLsongs" }, "tracks": tracks("all", 100) }),
  );
  assert_eq!(app.list_len(ListId::Artist), 100);
  ui(&mut app, UiMessage::ArtistToggleExpanded);
  assert_eq!(app.list_len(ListId::Artist), 5);
  assert!(requests(&ui(&mut app, UiMessage::ArtistToggleExpanded)).is_empty());
  assert_eq!(app.list_len(ListId::Artist), 100);
}

#[test]
fn playing_the_artist_asks_for_the_songs_then_plays_them() {
  let mut app = app();
  opened(&mut app);
  let list = ListRef::Artist("Muse".to_string());
  let play = |app: &mut App| {
    ui(
      app,
      UiMessage::List(Box::new(list.clone()), ListCommand::Play),
    )
  };
  let effects = play(&mut app);
  let (query, tag) = asked(&effects, "/api/ytm/album");
  assert_eq!(param(&query, "id"), "VLsongs");
  reply(
    &mut app,
    tag,
    json!({ "success": true, "album": {}, "tracks": tracks("all", 30) }),
  );
  assert_eq!(app.player.queue.len(), 30);
  // The list is now known.
  assert!(
    requests(&play(&mut app))
      .iter()
      .all(|r| r.0 != "/api/ytm/album")
  );
}

#[test]
fn playing_the_artist_without_the_songs_plays_the_five_shown() {
  let mut app = app();
  opened(&mut app);
  let effects = ui(
    &mut app,
    UiMessage::List(
      Box::new(ListRef::Artist("Muse".to_string())),
      ListCommand::Play,
    ),
  );
  let tag = asked(&effects, "/api/ytm/album").1;
  ui(&mut app, UiMessage::Reply(tag, Err("offline".to_string())));
  assert_eq!(app.player.queue.len(), 5);
}

#[test]
fn the_radio_of_an_artist_names_its_list_and_the_queue_does_not() {
  let mut app = app();
  opened(&mut app);
  let effects = ui(
    &mut app,
    UiMessage::List(
      Box::new(ListRef::Artist("Muse".to_string())),
      ListCommand::Radio,
    ),
  );
  assert!(requests(&effects).iter().all(|r| r.0 != "/api/ytm/album"));
  assert_eq!(app.player.queue.len(), 1);
  assert!(!app.player.queue[0].extra.contains_key("radioId"));
  let seed = app.player.radio_seed.clone().expect("seed");
  assert_eq!(seed.id.as_deref(), Some("top0"));
  let body = app.radio_body(&seed, None, &Value::Null);
  assert_eq!(body["playlistId"], "RDEMmuse");
  assert_eq!(body["videoId"], Value::Null, "not a video id");
  let other = app.radio_body(&app.player.queue[0], None, &Value::Null);
  assert!(other.get("playlistId").is_none());
}

#[test]
fn the_whole_discography_replaces_the_cards_or_leaves_them() {
  let mut app = app();
  let run = opened(&mut app);
  let effects = ui(&mut app, UiMessage::ArtistShelfToggle(ArtistShelf::Albums));
  let (query, tag) = asked(&effects, "/api/ytm/artist/releases");
  assert_eq!(query, [("id", "MPADmuse"), ("params", "p1")]);
  assert!(app.ui.artist.grid(ArtistShelf::Albums));
  ui(
    &mut app,
    UiMessage::Reply(tag.clone(), Err("offline".to_string())),
  );
  assert_eq!(app.ui.artist.albums.len(), 1, "kept");
  let items = json!({ "success": true, "items": [list("MPREb_1", "Origin", "Album"), list("MPREb_9", "Drones", "Album")] });
  reply(
    &mut app,
    ReplyTag::ArtistReleases {
      run: run - 1,
      shelf: ArtistShelf::Albums,
    },
    items.clone(),
  );
  assert_eq!(app.ui.artist.albums.len(), 1, "stale");
  reply(&mut app, tag, items);
  assert_eq!(app.ui.artist.albums.len(), 2);
  ui(&mut app, UiMessage::ArtistShelfToggle(ArtistShelf::Albums));
  assert!(!app.ui.artist.grid(ArtistShelf::Albums));
}

#[test]
fn a_card_of_a_shelf_opens_its_list() {
  let mut app = app();
  opened(&mut app);
  let effects = ui(
    &mut app,
    UiMessage::OpenArtistAlbum(ArtistShelf::Playlists, 0),
  );
  assert_eq!(app.screen, Screen::Album);
  assert_eq!(param(&asked(&effects, "/api/ytm/album").0, "id"), "VLpl");
}

fn library() -> UserData {
  let of =
    |id: &str, artist: &str| -> Track { serde_json::from_value(track(id, artist)).expect("track") };
  UserData {
    favorites: vec![of("fav", "Muse"), of("other", "Museum")],
    playlists: vec![Playlist {
      tracks: vec![of("pl", "Someone feat. Muse"), of("fav", "Muse")],
      ..Playlist::default()
    }],
    history: vec![of("past", "MUSE - Topic")],
    local_files: vec![of("local", "Muse")],
    autoplay: false,
    ..UserData::default()
  }
}

#[test]
fn an_artist_not_found_shows_the_tracks_already_known() {
  let mut app = app_with(library());
  let (run, _) = open(&mut app, "Muse");
  reply(
    &mut app,
    ReplyTag::Artist { run },
    json!({ "success": false, "notFound": true }),
  );
  let view = &app.ui.artist;
  assert!(view.failed && !view.loading && !view.retry);
  assert_eq!(ids(&view.tracks), ["fav", "pl", "past", "local"]);
  assert_eq!(app.list_len(ListId::Artist), 4);
  // Played from the library: nothing to ask.
  let effects = ui(
    &mut app,
    UiMessage::List(
      Box::new(ListRef::Artist("Muse".to_string())),
      ListCommand::Play,
    ),
  );
  assert!(requests(&effects).iter().all(|r| r.0 != "/api/ytm/album"));
  assert_eq!(app.player.queue.len(), 4);
}

#[test]
fn offline_offers_to_try_again() {
  let mut app = app();
  let (run, _) = open(&mut app, "Muse");
  reply(
    &mut app,
    ReplyTag::Artist { run },
    json!({ "success": false, "offline": true }),
  );
  assert!(app.ui.artist.retry && app.ui.artist.tracks.is_empty());
  let effects = ui(&mut app, UiMessage::ArtistRetry);
  assert_eq!(param(&asked(&effects, "/api/ytm/artist").0, "name"), "Muse");
  assert!(app.ui.artist.loading && app.ui.artist.run > run);
}

#[test]
fn a_followed_artist_without_a_picture_is_searched_once() {
  let mut app = app_with(followed("Muse", None));
  let effects = app.update(Message::WindowOpened {
    position: None,
    size: iced::Size::new(800.0, 600.0),
  });
  let (query, tag) = asked(&effects, "/api/ytm/artist");
  assert_eq!(query, [("name", "Muse"), ("brief", "1")]);
  reply(
    &mut app,
    tag,
    json!({ "success": true, "artist": { "id": "UCmuse", "name": "Muse", "avatar": "a.png", "fans": 4 } }),
  );
  let artist = &app.data.favorite_artists[0];
  assert_eq!(
    (
      artist.ytm_id.as_deref(),
      artist.avatar.as_deref(),
      artist.fans
    ),
    (Some("UCmuse"), Some("a.png"), Some(4.0))
  );
}

#[test]
fn the_id_of_one_of_several_namesakes_is_not_kept() {
  let mut app = app_with(followed("Muse", None));
  let mut unsure = page();
  unsure["artist"]["isSure"] = json!(false);
  let (run, _) = open(&mut app, "Muse");
  reply(&mut app, ReplyTag::Artist { run }, unsure);
  assert_eq!(app.ui.artist.ytm_id.as_deref(), Some("UCmuse"), "shown");
  let name = "Muse".to_string();
  reply(
    &mut app,
    ReplyTag::ArtistMeta { name },
    json!({ "success": true, "artist": { "id": "UCmuse", "avatar": "a.png", "isSure": false } }),
  );
  let artist = &app.data.favorite_artists[0];
  assert_eq!(artist.ytm_id, None);
  assert_eq!(artist.avatar.as_deref(), Some("a.png"));
}

#[test]
fn a_narrow_album_page_puts_its_card_above_the_list() {
  use crate::screens::album;
  let mut app = app();
  long_album(&mut app);
  let (wide, narrow) = (album::list_top(false), album::list_top(true));
  // The back button of a narrow page stays above what scrolls: it is not part of the offset.
  assert!(
    narrow > crate::theme::tokens::album_detail::NARROW_CARD && narrow > wide,
    "{wide} {narrow}"
  );
  // Scrolled just past the card: the first rows of the list are built from the top.
  ui(&mut app, UiMessage::AlbumScrolled(narrow, 500.0, true));
  assert_eq!(app.ui.list(ListId::Album).visible(3).start, 0);
  assert_eq!(app.ui.list(ListId::Album).offset, 0.0);
  ui(
    &mut app,
    UiMessage::AlbumScrolled(narrow + 100.0, 500.0, true),
  );
  assert!((app.ui.list(ListId::Album).offset - 100.0).abs() < 0.01);
}
