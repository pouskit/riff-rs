use super::*;
use crate::app::Message;
use crate::i18n::I18n;
use crate::jam::Role;
use crate::jam::state::JamState;
use crate::manage::ImportKind;
use crate::screens::Screen;
use crate::settings::NativeSettings;
use crate::ui::{ListCommand, ListRef, Modal, UiMessage};
use crate::user_data::{Playlist, SavedAlbum, UserData};
use crate::window::PersistedWindowState;
use serde_json::json;

const ID: &str = "djTfNImhseM";

fn track(id: &str, title: &str, artist: &str) -> Track {
  Track {
    id: Some(id.to_string()),
    title: Some(title.to_string()),
    artist: Some(artist.to_string()),
    ..Track::default()
  }
}

fn app_with(data: UserData, consent: Option<bool>) -> App {
  let settings = NativeSettings {
    search_suggestions: consent,
    ..NativeSettings::default()
  };
  App::new(PersistedWindowState::default(), settings, I18n::default()).with_data(data)
}

fn app(consent: Option<bool>) -> App {
  app_with(
    UserData {
      autoplay: false,
      platform: "ytmusic".to_string(),
      ..UserData::default()
    },
    consent,
  )
}

fn ui(app: &mut App, message: UiMessage) -> Vec<Effect> {
  app.update(Message::Ui(message))
}

/// One keystroke per character, as typed by hand.
fn typed(app: &mut App, text: &str) -> Vec<Effect> {
  let mut effects = Vec::new();
  for (end, c) in text.char_indices() {
    let value = text[..end + c.len_utf8()].to_string();
    effects.extend(ui(app, UiMessage::SearchInput(value)));
  }
  effects
}

fn pasted(app: &mut App, text: &str) -> Vec<Effect> {
  ui(app, UiMessage::SearchInput(text.to_string()))
}

fn requests(effects: &[Effect]) -> Vec<&'static str> {
  effects
    .iter()
    .filter_map(|effect| match effect {
      Effect::CoreJson { path, .. } => Some(*path),
      _ => None,
    })
    .collect()
}

fn waits(effects: &[Effect]) -> Vec<u64> {
  effects
    .iter()
    .filter_map(|effect| match effect {
      Effect::SuggestWait(token, delay) => {
        assert_eq!(delay.as_millis(), 250);
        Some(*token)
      }
      _ => None,
    })
    .collect()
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

/// Fires every timer of the effects, and returns what the app asked then.
fn fire(app: &mut App, effects: &[Effect]) -> Vec<Effect> {
  waits(effects)
    .into_iter()
    .flat_map(|token| ui(app, UiMessage::SuggestDue(token)))
    .collect()
}

fn ideas(app: &mut App, token: u64, ideas: &[&str]) {
  ui(
    app,
    UiMessage::Reply(
      ReplyTag::Suggest { token },
      Ok(json!({ "success": true, "suggestions": ideas })),
    ),
  );
}

fn link_reply(app: &mut App, effects: &[Effect], result: Result<Value, String>) -> Vec<Effect> {
  let tag = effects
    .iter()
    .find_map(|effect| match effect {
      Effect::CoreJson {
        tag, path, body, ..
      } if *path == "/api/ytm-songs" => {
        assert_eq!(
          body.as_deref(),
          Some(format!(r#"{{"ids":["{ID}"]}}"#).as_str())
        );
        Some(tag.clone())
      }
      _ => None,
    })
    .expect("the video is asked");
  ui(app, UiMessage::Reply(tag, result))
}

fn named() -> Result<Value, String> {
  Ok(json!({ "success": true, "complete": true, "tracks": [
    { "id": ID, "title": "bon mélange", "artist": "Gremlin$", "duration": 158,
      "url": format!("https://www.youtube.com/watch?v={ID}"), "platform": "youtube" }
  ] }))
}

fn current_id(app: &App) -> Option<&str> {
  app.player.current.as_ref()?.id.as_deref()
}

fn library() -> UserData {
  UserData {
    autoplay: false,
    platform: "ytmusic".to_string(),
    favorites: vec![track("a", "Sunrise", "Air"), track("b", "Sunset", "Moby")],
    playlists: vec![Playlist {
      id: Some("p1".to_string()),
      name: Some("Sunday".to_string()),
      tracks: vec![track("c", "Other", "Muse")],
      ..Playlist::default()
    }],
    ..UserData::default()
  }
}

fn titles(app: &App) -> Vec<String> {
  app
    .ui
    .search
    .library
    .iter()
    .map(|(_, card)| format!("{}/{}", card.title, card.subtitle))
    .collect()
}

#[test]
fn the_library_answers_from_the_first_letter_and_follows_the_library() {
  let mut app = app_with(library(), Some(false));
  typed(&mut app, "su");
  assert_eq!(
    titles(&app),
    [
      "Sunday/Playlist \u{2022} 1 track",
      "Sunrise/Track \u{2022} Air",
      "Sunset/Track \u{2022} Moby",
    ]
  );
  app.data.add_favorites(&[track("d", "Sugar", "Air")], 1);
  let _ = app.data_changed();
  typed(&mut app, "sug");
  assert!(titles(&app).contains(&"Sugar/Track \u{2022} Air".to_string()));
  typed(&mut app, "");
  ui(&mut app, UiMessage::SearchInput(String::new()));
  assert!(app.ui.search.library.is_empty());
}

#[test]
fn the_history_is_shorter_once_something_is_typed() {
  let mut app = app(Some(false));
  for n in 0..15 {
    app.data.record_search_query(&format!("query {n}"), None, n);
  }
  ui(&mut app, UiMessage::SearchFocus);
  assert_eq!(app.ui.search.history.len(), 12);
  typed(&mut app, "q");
  assert_eq!(app.ui.search.history.len(), 4);
  ui(&mut app, UiMessage::HistoryRemove(0));
  assert_eq!(app.ui.search.history[0].title, "query 13");
}

#[test]
fn nothing_leaves_without_consent() {
  for consent in [None, Some(false)] {
    let mut app = app(consent);
    let effects = typed(&mut app, "daft punk");
    assert!(waits(&effects).is_empty(), "{consent:?}");
    assert!(requests(&effects).is_empty(), "{consent:?}");
    let token = app.ui.search.suggest_token;
    assert!(requests(&ui(&mut app, UiMessage::SuggestDue(token))).is_empty());
    assert_eq!(app.ui.search.ask, consent.is_none());
  }
}

#[test]
fn three_quick_keystrokes_ask_once_and_a_late_answer_is_dropped() {
  let mut app = app(Some(true));
  let effects = typed(&mut app, "daft");
  assert!(requests(&effects).is_empty());
  assert_eq!(waits(&effects).len(), 3, "from two characters");
  let asked = fire(&mut app, &effects);
  assert_eq!(requests(&asked), ["/api/ytm/suggest"]);
  let Some(Effect::CoreJson { query, .. }) = asked.first() else {
    panic!("request")
  };
  assert_eq!(query, &[("q".to_string(), "daft".to_string())]);
  let old = app.ui.search.suggest_token;
  typed_more(&mut app, "daft p");
  ideas(&mut app, old, &["daft old"]);
  assert!(app.ui.search.suggestions.is_empty(), "stale");
  let token = app.ui.search.suggest_token;
  ideas(&mut app, token, &["daft punk", "daft police"]);
  assert_eq!(app.ui.search.suggestions, ["daft punk", "daft police"]);
  typed_more(&mut app, "daft pu");
  assert_eq!(
    app.ui.search.suggestions,
    ["daft punk"],
    "kept while waiting"
  );
  typed_more(&mut app, "d");
  assert!(app.ui.search.suggestions.is_empty(), "under two characters");
}

fn typed_more(app: &mut App, value: &str) -> Vec<Effect> {
  ui(app, UiMessage::SearchInput(value.to_string()))
}

#[test]
fn a_link_another_platform_or_no_network_asks_nothing() {
  let mut app = app(Some(true));
  let effects = typed(&mut app, "example.com/private");
  assert!(
    app.ui.search.suggestions.is_empty()
      && requests(&fire(&mut app, &effects[effects.len().saturating_sub(1)..])).is_empty()
  );
  app.data.platform = "soundcloud".to_string();
  assert!(waits(&typed(&mut app, "daft")).is_empty());
  app.data.platform = "youtube".to_string();
  assert!(!waits(&typed(&mut app, "daft")).is_empty());
  app.ui.home.offline = true;
  assert!(waits(&typed(&mut app, "daft")).is_empty());
}

#[test]
fn the_question_is_answered_once_and_kept() {
  let mut refused = app(None);
  typed(&mut refused, "daft");
  assert!(refused.ui.search.ask);
  let effects = ui(&mut refused, UiMessage::SuggestConsent(false));
  assert_eq!(refused.settings.search_suggestions, Some(false));
  assert!(!refused.ui.search.ask && waits(&effects).is_empty());
  assert!(effects.iter().any(|e| matches!(e, Effect::SaveSettings(_))));

  let mut allowed = app(None);
  typed(&mut allowed, "daft");
  let effects = ui(&mut allowed, UiMessage::SuggestConsent(true));
  assert_eq!(allowed.settings.search_suggestions, Some(true));
  assert!(effects.iter().any(|e| matches!(e, Effect::SaveSettings(_))));
  assert_eq!(
    requests(&fire(&mut allowed, &effects)),
    ["/api/ytm/suggest"]
  );
}

#[test]
fn a_pasted_link_opens_and_a_typed_one_waits_for_enter() {
  let link = format!("youtu.be/{ID}");
  let mut by_paste = app(Some(true));
  let effects = pasted(&mut by_paste, &link);
  assert_eq!(requests(&effects), ["/api/ytm-songs"]);
  assert!(waits(&effects).is_empty());
  assert!(by_paste.ui.search.input.is_empty() && !by_paste.ui.search.history_open);

  let mut by_hand = app(Some(false));
  assert!(requests(&typed(&mut by_hand, &link)).is_empty());
  assert_eq!(by_hand.ui.search.input, link);
  let effects = ui(&mut by_hand, UiMessage::SearchEnter);
  assert_eq!(requests(&effects), ["/api/ytm-songs"]);
  assert!(by_hand.data.search_history.is_empty());

  // Pasted over a selection: the field gets shorter.
  let mut over = app(Some(false));
  typed(&mut over, "a very long search typed by hand");
  assert_eq!(requests(&pasted(&mut over, &link)), ["/api/ytm-songs"]);
}

#[test]
fn a_video_link_plays_its_title_alone_or_with_its_radio() {
  let mut alone = app(Some(false));
  let effects = pasted(&mut alone, &format!("youtu.be/{ID}"));
  link_reply(&mut alone, &effects, named());
  assert_eq!(current_id(&alone), Some(ID));
  assert_eq!(alone.player.queue.len(), 1);
  assert!(!alone.player.radio);

  let mut radio = app(Some(false));
  let effects = pasted(&mut radio, &format!("youtube.com/watch?v={ID}&list=RD{ID}"));
  link_reply(&mut radio, &effects, named());
  assert_eq!(current_id(&radio), Some(ID));
  assert!(radio.player.radio);
}

#[test]
fn a_track_link_of_another_service_plays_its_song_alone_or_says_why_not() {
  let link = "https://open.spotify.com/track/0DiWol3AO6WpXZgp0goxAV?si=abc";
  let asked = |app: &mut App| match pasted(app, link).as_slice() {
    [
      Effect::CoreJson {
        tag, path, query, ..
      },
    ] => {
      assert_eq!(*path, "/api/ytm/link-track");
      let id = "spotify:track:0DiWol3AO6WpXZgp0goxAV".to_string();
      assert_eq!(query, &[("id".to_string(), id)]);
      assert!(matches!(tag, ReplyTag::LinkSong { radio: false, .. }));
      tag.clone()
    }
    effects => panic!("one request: {effects:?}"),
  };
  let mut found = app(Some(false));
  let tag = asked(&mut found);
  ui(&mut found, UiMessage::Reply(tag, named()));
  assert_eq!(current_id(&found), Some(ID));
  assert_eq!(found.player.queue.len(), 1);
  assert!(!found.player.radio);

  for (answer, told) in [
    (
      json!({ "success": false, "notFound": true, "title": "One More Time",
        "error": "Not found on YouTube Music: {title}" }),
      "Not found on YouTube Music: One More Time",
    ),
    (
      json!({ "success": false, "notFound": true, "error": "This album link leads nowhere" }),
      "This album link leads nowhere",
    ),
    (
      json!({ "success": false, "error": "not a text of Riff" }),
      "This link could not be opened",
    ),
  ] {
    let mut app = app(Some(false));
    let tag = asked(&mut app);
    let effects = ui(&mut app, UiMessage::Reply(tag, Ok(answer)));
    assert_eq!(toasts(&effects), [told]);
    assert_eq!(current_id(&app), None);
  }
}

#[test]
fn a_link_that_names_nothing_says_so_and_a_late_answer_is_dropped() {
  let link = format!("youtu.be/{ID}");
  for result in [
    Ok(json!({ "success": true, "tracks": [], "complete": true })),
    Ok(json!({ "success": true, "tracks": [], "complete": false })),
    Ok(json!({ "tracks": "hostile" })),
    Err("timeout".to_string()),
  ] {
    let mut app = app(Some(false));
    let effects = pasted(&mut app, &link);
    let effects = link_reply(&mut app, &effects, result);
    assert_eq!(toasts(&effects), ["This link could not be opened"]);
    assert_eq!(current_id(&app), None);
  }

  let mut other_track = app(Some(false));
  let effects = pasted(&mut other_track, &link);
  let _ = other_track.start_track_radio(track("z", "Z", "Z"));
  link_reply(&mut other_track, &effects, named());
  assert_eq!(current_id(&other_track), Some("z"));

  let mut searched = app(Some(false));
  let effects = pasted(&mut searched, &link);
  typed(&mut searched, "air");
  ui(&mut searched, UiMessage::SearchEnter);
  link_reply(&mut searched, &effects, named());
  assert_eq!(current_id(&searched), None);

  let mut other_link = app(Some(false));
  let effects = pasted(&mut other_link, &link);
  pasted(&mut other_link, "youtube.com/playlist?list=LL");
  link_reply(&mut other_link, &effects, named());
  assert_eq!(current_id(&other_link), None);
}

#[test]
fn a_video_of_a_playlist_offers_the_whole_playlist() {
  let mut app = app(Some(false));
  let effects = pasted(&mut app, &format!("youtube.com/watch?v={ID}&list=PLabc"));
  assert!(app.ui.search.history_open);
  assert_eq!(app.ui.search.panel_rows(), [PanelRow::OpenList]);
  link_reply(&mut app, &effects, named());
  assert_eq!(current_id(&app), Some(ID));
  assert!(app.ui.search.panel_shown());
  let effects = ui(&mut app, UiMessage::LinkPlaylistOpen);
  assert_eq!(app.screen, Screen::Album);
  assert_eq!(app.ui.album.album.ytm_id.as_deref(), Some("VLPLabc"));
  assert_eq!(requests(&effects), ["/api/ytm/album"]);
  assert!(!app.ui.search.panel_shown());
}

#[test]
fn a_linked_playlist_takes_its_name_from_the_answer_and_can_be_saved() {
  let mut app = app(Some(false));
  pasted(&mut app, "music.youtube.com/playlist?list=PLabc");
  assert_eq!(app.ui.album.album.title, None);
  ui(&mut app, UiMessage::ToggleSaveAlbum);
  assert!(app.data.saved_albums.is_empty(), "nothing to save yet");
  let run = app.ui.album.run;
  ui(
    &mut app,
    UiMessage::Reply(
      ReplyTag::AlbumTracks { run },
      Ok(json!({ "success": true,
        "album": { "id": "VLPLabc", "title": "Road", "artist": "Ana", "cover": "https://c/1", "year": "" },
        "tracks": [{ "id": "a", "title": "One", "url": "https://www.youtube.com/watch?v=a" }] })),
    ),
  );
  let album = &app.ui.album.album;
  assert_eq!(album.title.as_deref(), Some("Road"));
  assert_eq!(album.artist.as_deref(), Some("Ana"));
  assert_eq!(album.cover.as_deref(), Some("https://c/1"));
  assert_eq!(
    app.ui.album.tracks[0].album, None,
    "a playlist is not an album"
  );
  ui(&mut app, UiMessage::ToggleSaveAlbum);
  let saved = &app.data.saved_albums[0];
  assert_eq!(saved.title.as_deref(), Some("Road"));
  assert_eq!(saved.ytm_id.as_deref(), Some("VLPLabc"));
  assert_eq!(saved.kind.as_deref(), Some("Playlist"));
}

#[test]
fn an_artist_link_opens_by_id_and_takes_its_name_from_the_answer() {
  let mut app = app(Some(false));
  let effects = pasted(&mut app, "music.youtube.com/channel/UCabc");
  assert_eq!(app.screen, Screen::Artist);
  assert_eq!(requests(&effects), ["/api/ytm/artist"]);
  assert_eq!(app.ui.artist.ytm_id.as_deref(), Some("UCabc"));
  let run = app.ui.artist.run;
  ui(
    &mut app,
    UiMessage::Reply(
      ReplyTag::Artist { run },
      Ok(json!({ "success": true, "artist": { "id": "UCabc", "name": "Justice" } })),
    ),
  );
  assert_eq!(app.ui.artist.name, "Justice");
}

#[test]
fn import_and_private_links_do_not_import_on_their_own() {
  let mut app = app(Some(false));
  let effects = pasted(
    &mut app,
    "open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M?si=a",
  );
  assert!(requests(&effects).is_empty());
  assert_eq!(app.ui.modal, Some(Modal::Import(ImportKind::Spotify)));
  assert_eq!(
    app.ui.manage.import.url,
    "https://open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M"
  );
  app.ui.modal = None;
  let effects = pasted(&mut app, "youtube.com/playlist?list=WL");
  assert!(requests(&effects).is_empty());
  assert_eq!(
    toasts(&effects),
    ["This list belongs to an account, Riff cannot open it"]
  );
}

#[test]
fn a_soundcloud_link_plays_the_track_of_its_address() {
  let mut app = app(Some(false));
  pasted(&mut app, "https://soundcloud.com/someone/my-song?si=x");
  let current = app.player.current.as_ref().expect("playing");
  assert_eq!(current.title.as_deref(), Some("my song"));
  assert_eq!(
    current.url.as_deref(),
    Some("https://soundcloud.com/someone/my-song")
  );
  assert_eq!(current.platform.as_deref(), Some("soundcloud"));
}

#[test]
fn in_a_jam_a_link_follows_the_rules_of_the_history_rows() {
  let mut app = app(Some(false));
  app.jam = Some(Box::new(JamState::new(Role::Guest, "me")));
  let effects = pasted(&mut app, &format!("youtube.com/watch?v={ID}&start_radio=1"));
  link_reply(&mut app, &effects, named());
  assert_eq!(current_id(&app), None, "the host plays");
}

#[test]
fn arrows_walk_every_line_and_enter_opens_the_chosen_one() {
  let mut app = app_with(library(), Some(true));
  app.data.record_search_query("sunshine", None, 1);
  typed(&mut app, "su");
  let token = app.ui.search.suggest_token;
  ideas(&mut app, token, &["sum 41"]);
  assert_eq!(
    app.ui.search.panel_rows(),
    [
      PanelRow::Library(0),
      PanelRow::Library(1),
      PanelRow::Library(2),
      PanelRow::History(0),
      PanelRow::Suggestion(0),
    ]
  );
  ui(&mut app, UiMessage::HistoryHover(Some(1)));
  assert_eq!(app.ui.search.selected, None, "the pointer selects nothing");
  ui(&mut app, UiMessage::SearchMove(false));
  assert_eq!(app.ui.search.selected, Some(4));
  ui(&mut app, UiMessage::SearchMove(true));
  assert_eq!(app.ui.search.selected, Some(0));
  typed_more(&mut app, "sun");
  assert_eq!(app.ui.search.selected, None, "each keystroke starts again");
  ui(&mut app, UiMessage::SearchMove(true));
  ui(&mut app, UiMessage::SearchMove(true));
  ui(&mut app, UiMessage::SearchEnter);
  assert_eq!(current_id(&app), Some("a"));
  assert!(app.player.radio && !app.ui.search.panel_shown());
  assert_eq!(app.data.search_history[0].kind.as_deref(), Some("track"));
}

#[test]
fn enter_without_a_chosen_line_searches_and_escape_closes() {
  let mut app = app_with(library(), Some(false));
  typed(&mut app, "sun");
  ui(&mut app, UiMessage::SearchEnter);
  assert_eq!(app.screen, Screen::Search);
  assert_eq!(app.ui.search.query, "sun");
  ui(&mut app, UiMessage::SearchFocus);
  ui(&mut app, UiMessage::SearchEscape);
  assert!(!app.ui.search.history_open);
  ui(&mut app, UiMessage::SearchMove(true));
  assert_eq!(app.ui.search.selected, None, "closed: no effect");
  assert_eq!(
    app.screen,
    Screen::Search,
    "Escape in the field closes the panel only"
  );
}

#[test]
fn a_clicked_line_opens_its_page() {
  let mut app = app_with(library(), Some(false));
  typed(&mut app, "sunday");
  ui(&mut app, UiMessage::LibraryOpen(0));
  assert_eq!(app.screen, Screen::PlaylistDetail);
  assert!(!app.ui.search.history_open);
  typed(&mut app, "air");
  ui(&mut app, UiMessage::LibraryOpen(0));
  assert_eq!(app.screen, Screen::Artist);
  assert_eq!(app.ui.artist.name, "Air");

  let mut ideas_app = app_with(library(), Some(true));
  typed(&mut ideas_app, "zz");
  let token = ideas_app.ui.search.suggest_token;
  ideas(&mut ideas_app, token, &["zz top"]);
  ui(&mut ideas_app, UiMessage::SuggestionOpen(0));
  assert_eq!(ideas_app.ui.search.query, "zz top");
  assert_eq!(ideas_app.ui.search.input, "zz top");
}

#[test]
fn the_chosen_line_is_scrolled_into_view() {
  let mut app = app(Some(false));
  for n in 0..12 {
    app.data.record_search_query(&format!("query {n}"), None, n);
  }
  ui(&mut app, UiMessage::SearchFocus);
  let first = ui(&mut app, UiMessage::SearchMove(true));
  assert_eq!(first, [Effect::SearchPanelScroll(0.0)]);
  let last = ui(&mut app, UiMessage::SearchMove(false));
  assert_eq!(app.ui.search.selected, Some(11));
  assert!(matches!(last[..], [Effect::SearchPanelScroll(y)] if y > 0.0));
  let again = ui(&mut app, UiMessage::SearchMove(true));
  assert_eq!(again, [Effect::SearchPanelScroll(0.0)]);
}

const DEEZER_ALBUM: &str = "https://www.deezer.com/fr/album/302127";
const SPOTIFY_ALBUM: &str = "https://open.spotify.com/album/2noRn2Aes5aoNVsU6iWThc";
const FOUND: &str = "MPREb_K8qWMWVqXGi";

fn album_answer(app: &mut App, run: u64, value: Value) -> Vec<Effect> {
  ui(
    app,
    UiMessage::Reply(ReplyTag::AlbumTracks { run }, Ok(value)),
  )
}

fn found_album() -> Value {
  json!({ "success": true,
    "album": { "id": FOUND, "title": "Discovery", "artist": "Daft Punk", "cover": "https://c/1",
      "year": "2001" },
    "tracks": [{ "id": "a", "title": "One More Time", "url": "https://www.youtube.com/watch?v=a" }] })
}

/// "Save", "Play" and the "..." menu of the open page: what they ask and keep.
fn try_every_action(app: &mut App) -> Vec<Effect> {
  let list = || Box::new(ListRef::Album(Box::new(app.ui.album.album.clone())));
  let messages = [
    UiMessage::ToggleSaveAlbum,
    UiMessage::List(list(), ListCommand::Save),
    UiMessage::List(list(), ListCommand::Play),
    UiMessage::List(list(), ListCommand::AddToQueue),
    UiMessage::List(list(), ListCommand::DownloadAll),
    UiMessage::ListMenu(list(), iced::Point::ORIGIN),
  ];
  messages
    .into_iter()
    .flat_map(|message| ui(app, message))
    .collect()
}

#[test]
fn an_album_link_opens_its_page_at_once() {
  for (link, id) in [
    (DEEZER_ALBUM, "deezer:album:302127"),
    (SPOTIFY_ALBUM, "spotify:album:2noRn2Aes5aoNVsU6iWThc"),
  ] {
    let mut app = app(Some(false));
    let effects = pasted(&mut app, link);
    assert_eq!(app.screen, Screen::Album);
    assert!(app.ui.album.loading);
    assert_eq!(app.ui.album.album.id.as_deref(), Some(id));
    assert_eq!(app.ui.album.album.kind.as_deref(), Some("Album"));
    assert_eq!(app.ui.album.album.title, None);
    assert_eq!(requests(&effects), ["/api/ytm/album"]);
    let asked = effects.iter().find_map(|effect| match effect {
      Effect::CoreJson { query, .. } => query.iter().find(|(key, _)| key == "id"),
      _ => None,
    });
    assert_eq!(asked.map(|(_, value)| value.as_str()), Some(id));
  }
}

#[test]
fn save_after_the_answer_keeps_the_album_of_youtube_music() {
  let mut app = app(Some(false));
  pasted(&mut app, DEEZER_ALBUM);
  let run = app.ui.album.run;
  album_answer(&mut app, run, found_album());
  let album = app.ui.album.album.clone();
  assert_eq!(album.id.as_deref(), Some(FOUND));
  assert_eq!(album.ytm_id, None);
  assert_eq!(album.title.as_deref(), Some("Discovery"));
  assert_eq!(album.artist.as_deref(), Some("Daft Punk"));
  assert_eq!(album.cover.as_deref(), Some("https://c/1"));
  ui(&mut app, UiMessage::ToggleSaveAlbum);
  assert_eq!(app.data.saved_albums.len(), 1);
  assert_eq!(app.data.saved_albums[0].id.as_deref(), Some(FOUND));
  ui(
    &mut app,
    UiMessage::List(
      Box::new(ListRef::Album(Box::new(album.clone()))),
      ListCommand::Play,
    ),
  );
  assert_eq!(app.player.scope, Some(format!("album:{FOUND}")));
  let kept = serde_json::to_string(&app.data).unwrap();
  assert!(
    !kept.contains("deezer:") && !kept.contains("302127"),
    "{kept}"
  );

  // The same album, saved from a search before: the link finds it saved.
  let mut saved = app_with(
    UserData {
      saved_albums: vec![SavedAlbum {
        id: Some(FOUND.to_string()),
        title: Some("Discovery".to_string()),
        artist: Some("Daft Punk".to_string()),
        ..SavedAlbum::default()
      }],
      ..UserData::default()
    },
    Some(false),
  );
  pasted(&mut saved, SPOTIFY_ALBUM);
  let run = saved.ui.album.run;
  album_answer(&mut saved, run, found_album());
  assert!(saved.data.is_album_saved(&saved.ui.album.album));
  assert_eq!(saved.data.saved_albums.len(), 1);
}

#[test]
fn an_answer_without_a_youtube_music_id_keeps_no_foreign_one() {
  let mut app = app(Some(false));
  pasted(&mut app, DEEZER_ALBUM);
  let run = app.ui.album.run;
  let mut answer = found_album();
  answer["album"]["id"] = json!("deezer:album:302127");
  album_answer(&mut app, run, answer);
  assert_eq!(app.ui.album.album.id, None);
  assert_eq!(app.ui.album.album.ytm_id, None);
}

#[test]
fn the_answer_of_a_link_left_meanwhile_is_dropped() {
  let mut app = app(Some(false));
  pasted(&mut app, DEEZER_ALBUM);
  let first = app.ui.album.run;
  pasted(&mut app, SPOTIFY_ALBUM);
  album_answer(&mut app, first, found_album());
  assert!(app.ui.album.loading);
  assert_eq!(app.ui.album.album.title, None);
  assert!(app.ui.album.tracks.is_empty());
}

#[test]
fn a_link_still_without_tracks_has_nothing_to_save_or_play() {
  for link in [DEEZER_ALBUM, "music.youtube.com/playlist?list=PLabc"] {
    let mut app = app(Some(false));
    pasted(&mut app, link);
    let effects = try_every_action(&mut app);
    assert!(requests(&effects).is_empty(), "{link}");
    assert!(app.menu.is_none(), "{link}");
    assert!(app.data.saved_albums.is_empty(), "{link}");
    assert_eq!(current_id(&app), None);

    // The same once the answer is a failure without any name.
    let run = app.ui.album.run;
    album_answer(&mut app, run, json!({ "success": false, "error": "no" }));
    let effects = try_every_action(&mut app);
    assert!(
      requests(&effects).is_empty() && app.menu.is_none(),
      "{link}"
    );
    assert!(app.data.saved_albums.is_empty(), "{link}");
  }
}

#[test]
fn a_nameless_album_saved_before_can_still_be_removed() {
  let nameless = SavedAlbum {
    id: Some("VLPLabc".to_string()),
    ..SavedAlbum::default()
  };
  let mut app = app_with(
    UserData {
      saved_albums: vec![nameless.clone()],
      ..UserData::default()
    },
    Some(false),
  );
  ui(
    &mut app,
    UiMessage::List(
      Box::new(ListRef::Album(Box::new(nameless))),
      ListCommand::Save,
    ),
  );
  assert!(app.data.saved_albums.is_empty());
}

#[test]
fn an_album_absent_from_youtube_music_keeps_its_name_and_nothing_else() {
  let mut app = app(Some(false));
  pasted(&mut app, SPOTIFY_ALBUM);
  let run = app.ui.album.run;
  album_answer(
    &mut app,
    run,
    json!({ "success": false, "notFound": true, "error": "This album is not on YouTube Music",
      "album": { "title": "Discovery", "artist": "Daft Punk" } }),
  );
  assert!(!app.ui.album.loading);
  assert_eq!(app.ui.album.album.title.as_deref(), Some("Discovery"));
  assert_eq!(app.ui.album.album.artist.as_deref(), Some("Daft Punk"));
  assert_eq!(
    app.ui.album.error.as_deref(),
    Some("This album is not on YouTube Music")
  );
  let effects = try_every_action(&mut app);
  assert!(requests(&effects).is_empty() && app.menu.is_none());
  assert!(app.data.saved_albums.is_empty());
}
