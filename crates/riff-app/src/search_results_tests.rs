use super::*;
use crate::i18n::I18n;
use crate::screens::Screen;
use crate::settings::NativeSettings;
use crate::ui::{ListCommand, UiMessage};
use crate::user_data::{Playlist, UserData};
use crate::window::PersistedWindowState;
use serde_json::json;
use std::time::Duration;

fn app() -> App {
  App::new(
    PersistedWindowState::default(),
    NativeSettings::default(),
    I18n::default(),
  )
  .with_data(UserData {
    autoplay: false,
    ..UserData::default()
  })
}

fn ui(app: &mut App, message: UiMessage) -> Vec<Effect> {
  app.update(Message::Ui(message))
}

fn searching(app: &mut App, query: &str) -> Vec<Effect> {
  ui(app, UiMessage::SearchInput(query.to_string()));
  ui(app, UiMessage::SearchSubmit)
}

fn track(id: &str, duration: u32, album: &str) -> Value {
  json!({
    "kind": "song", "id": id, "title": format!("Track {id}"), "artist": "Daft Punk", "album": album,
    "duration": duration, "thumbnail": "", "url": format!("https://www.youtube.com/watch?v={id}"),
    "platform": "youtube", "isExplicit": false, "isCached": false
  })
}

fn songs(range: std::ops::Range<usize>) -> Vec<Value> {
  range.map(|n| track(&format!("s{n}"), 0, "")).collect()
}

fn album(id: &str) -> Value {
  json!({ "kind": "album", "id": id, "title": format!("Album {id}"), "artist": "Daft Punk", "year": "2013", "cover": "", "type": "Album" })
}

fn artist(name: &str) -> Value {
  json!({ "kind": "artist", "id": "UC1", "name": name, "avatar": "", "fans": 12 })
}

fn found(top: Value, items: Vec<Value>, continuation: Option<&str>) -> Value {
  json!({ "success": true, "top": top, "items": items, "continuation": continuation })
}

fn reply(app: &mut App, filter: SearchFilter, value: Value) -> Vec<Effect> {
  let token = app.ui.search.token;
  ui(
    app,
    UiMessage::Reply(ReplyTag::Search { token, filter }, Ok(value)),
  )
}

fn more_reply(app: &mut App, filter: SearchFilter, value: Result<Value, String>) {
  let token = app.ui.search.token;
  ui(
    app,
    UiMessage::Reply(ReplyTag::SearchMore { token, filter }, value),
  );
}

/// The path and query of every request of the core.
fn requests(effects: &[Effect]) -> Vec<(&str, Vec<(&str, &str)>)> {
  effects
    .iter()
    .filter_map(|effect| match effect {
      Effect::CoreJson { path, query, .. } => Some((
        *path,
        query
          .iter()
          .map(|(key, value)| (key.as_str(), value.as_str()))
          .collect(),
      )),
      _ => None,
    })
    .collect()
}

fn ids(app: &App) -> Vec<&str> {
  app
    .ui
    .search
    .page()
    .tracks
    .iter()
    .filter_map(|track| track.id.as_deref())
    .collect()
}

#[test]
fn the_reply_of_a_tab_fills_it_while_another_is_shown_and_it_is_asked_once() {
  let mut app = app();
  searching(&mut app, "daft");
  reply(
    &mut app,
    SearchFilter::All,
    found(Value::Null, songs(0..2), None),
  );
  let asked = ui(&mut app, UiMessage::SetSearchFilter(SearchFilter::Albums));
  assert_eq!(asked[0], Effect::SearchTop);
  assert_eq!(
    requests(&asked),
    [("/api/ytm/search", vec![("q", "daft"), ("filter", "albums")])]
  );
  // Back to All before the albums came: nothing is asked again.
  let back = ui(&mut app, UiMessage::SetSearchFilter(SearchFilter::All));
  assert_eq!(back, [Effect::SearchTop]);
  assert_eq!(ids(&app), ["s0", "s1"]);
  reply(
    &mut app,
    SearchFilter::Albums,
    found(Value::Null, vec![album("MPREa")], None),
  );
  assert_eq!(ids(&app), ["s0", "s1"]);
  let again = ui(&mut app, UiMessage::SetSearchFilter(SearchFilter::Albums));
  assert_eq!(again, [Effect::SearchTop]);
  assert_eq!(app.ui.search.page().albums.len(), 1);
  assert_eq!(app.data.search_history.len(), 1, "one entry per query");
}

#[test]
fn a_new_search_keeps_the_tab_and_ignores_the_replies_of_the_old_one() {
  let mut app = app();
  searching(&mut app, "daft");
  ui(&mut app, UiMessage::SetSearchFilter(SearchFilter::Videos));
  let old = app.ui.search.token;
  let asked = searching(&mut app, "justice");
  assert_eq!(
    requests(&asked),
    [(
      "/api/ytm/search",
      vec![("q", "justice"), ("filter", "videos")]
    )]
  );
  let stale = found(Value::Null, songs(0..2), None);
  ui(
    &mut app,
    UiMessage::Reply(
      ReplyTag::Search {
        token: old,
        filter: SearchFilter::Videos,
      },
      Ok(stale.clone()),
    ),
  );
  ui(
    &mut app,
    UiMessage::Reply(
      ReplyTag::SearchMore {
        token: old,
        filter: SearchFilter::Videos,
      },
      Ok(stale),
    ),
  );
  assert!(app.ui.search.page().tracks.is_empty());
  assert!(app.ui.search.page().loading);
}

#[test]
fn the_songs_follow_the_all_results_without_a_duplicate_and_complete_them() {
  let mut app = app();
  searching(&mut app, "daft");
  let top = track("top", 0, "");
  let items = vec![track("a", 0, ""), album("MPREa"), track("top", 0, "")];
  reply(&mut app, SearchFilter::All, found(top, items, None));
  let page = app.ui.search.page();
  assert_eq!(
    (page.head, page.next.clone()),
    (2, SearchNext::Songs),
    "the card track counts"
  );
  assert_eq!(ids(&app), ["top", "a"]);
  assert_eq!(app.ui.search.page().tracks[0].duration, None);

  let asked = ui(&mut app, UiMessage::SearchEnd);
  assert_eq!(
    requests(&asked),
    [("/api/ytm/search", vec![("q", "daft"), ("filter", "songs")])]
  );
  assert!(
    ui(&mut app, UiMessage::SearchEnd).is_empty(),
    "one page at a time"
  );
  let first = vec![track("a", 200, "Discovery"), track("b", 100, "Homework")];
  more_reply(
    &mut app,
    SearchFilter::All,
    Ok(found(Value::Null, first, Some("next"))),
  );
  assert_eq!(ids(&app), ["top", "a", "b"]);
  let a = &app.ui.search.page().tracks[1];
  assert_eq!(
    (a.duration, a.album.as_deref()),
    (Some(200.0), Some("Discovery"))
  );
  assert_eq!(app.ui.search.page().head, 2);

  let asked = ui(&mut app, UiMessage::SearchEnd);
  assert_eq!(
    requests(&asked),
    [(
      "/api/ytm/search",
      vec![("q", "daft"), ("filter", "songs"), ("continuation", "next")]
    )]
  );
  // A page that brings nothing ends the list, whatever its token.
  more_reply(
    &mut app,
    SearchFilter::All,
    Ok(found(Value::Null, vec![track("b", 0, "")], Some("again"))),
  );
  assert_eq!(app.ui.search.page().next, SearchNext::End);
  assert!(ui(&mut app, UiMessage::SearchEnd).is_empty());
}

#[test]
fn a_following_page_that_fails_waits_for_retry() {
  let youtube = json!({ "success": true, "fallback": true, "top": null, "items": songs(5..7), "continuation": null });
  for failure in [
    Err("cut off".to_string()),
    Ok(json!({ "success": false, "error": "Offline", "offline": true })),
    Ok(youtube),
  ] {
    let mut app = app();
    searching(&mut app, "daft");
    reply(
      &mut app,
      SearchFilter::All,
      found(Value::Null, songs(0..2), None),
    );
    ui(&mut app, UiMessage::SearchEnd);
    more_reply(&mut app, SearchFilter::All, failure);
    let page = app.ui.search.page();
    assert!(page.more_failed && !page.loading_more && page.error.is_none());
    assert_eq!(ids(&app), ["s0", "s1"], "what is shown stays");
    assert!(
      ui(&mut app, UiMessage::SearchEnd).is_empty(),
      "not by itself"
    );
    let retried = ui(&mut app, UiMessage::SearchRetry);
    assert_eq!(
      requests(&retried),
      [("/api/ytm/search", vec![("q", "daft"), ("filter", "songs")])]
    );
  }
}

#[test]
fn a_first_page_that_fails_is_asked_again_by_retry() {
  let mut app = app();
  searching(&mut app, "daft");
  reply(
    &mut app,
    SearchFilter::All,
    json!({ "success": false, "error": "YouTube Music search failed" }),
  );
  assert!(app.ui.search.page().error.is_some());
  assert!(ui(&mut app, UiMessage::SearchEnd).is_empty());
  let retried = ui(&mut app, UiMessage::SearchRetry);
  assert_eq!(
    requests(&retried),
    [("/api/ytm/search", vec![("q", "daft"), ("filter", "all")])]
  );
  assert!(app.ui.search.page().loading && app.ui.search.page().error.is_none());
}

#[test]
fn the_videos_given_instead_of_youtube_music_have_no_songs_after_them() {
  let mut app = app();
  searching(&mut app, "daft");
  reply(
    &mut app,
    SearchFilter::All,
    json!({ "success": true, "fallback": true, "top": null, "items": songs(0..3), "continuation": null }),
  );
  assert_eq!(app.ui.search.page().next, SearchNext::End);
  assert_eq!(app.ui.search.page().head, 3);
}

#[test]
fn cards_without_a_track_are_a_result_and_an_empty_reply_is_the_end() {
  let mut app = app();
  searching(&mut app, "daft");
  reply(
    &mut app,
    SearchFilter::All,
    found(Value::Null, vec![album("MPREa"), artist("Justice")], None),
  );
  let page = app.ui.search.page();
  assert!(!is_empty(page));
  assert_eq!(page.next, SearchNext::Songs);

  searching(&mut app, "nothing");
  reply(
    &mut app,
    SearchFilter::All,
    found(Value::Null, Vec::new(), None),
  );
  assert!(is_empty(app.ui.search.page()));
  assert_eq!(app.ui.search.page().next, SearchNext::End);
}

#[test]
fn a_tab_keeps_500_tracks_and_100_cards_at_most() {
  let mut app = app();
  searching(&mut app, "daft");
  ui(&mut app, UiMessage::SetSearchFilter(SearchFilter::Songs));
  reply(
    &mut app,
    SearchFilter::Songs,
    found(Value::Null, songs(0..490), Some("t")),
  );
  ui(&mut app, UiMessage::SearchEnd);
  more_reply(
    &mut app,
    SearchFilter::Songs,
    Ok(found(Value::Null, songs(490..510), Some("u"))),
  );
  assert_eq!(app.ui.search.page().tracks.len(), 500);
  assert_eq!(app.ui.search.page().next, SearchNext::End);

  ui(&mut app, UiMessage::SetSearchFilter(SearchFilter::Albums));
  let albums = |range: std::ops::Range<usize>| -> Vec<Value> {
    range.map(|n| album(&format!("MPRE{n}"))).collect()
  };
  reply(
    &mut app,
    SearchFilter::Albums,
    found(Value::Null, albums(0..90), Some("t")),
  );
  ui(&mut app, UiMessage::SearchEnd);
  more_reply(
    &mut app,
    SearchFilter::Albums,
    Ok(found(Value::Null, albums(90..110), Some("u"))),
  );
  assert_eq!(app.ui.search.page().albums.len(), 100);
  assert_eq!(app.ui.search.page().next, SearchNext::End);
}

#[test]
fn a_row_past_the_card_plays_its_own_track() {
  let mut app = app();
  searching(&mut app, "daft");
  reply(
    &mut app,
    SearchFilter::All,
    found(track("top", 0, ""), songs(0..9), None),
  );
  ui(&mut app, UiMessage::RowActivated(ListId::Search, 6));
  let current = app.player.current.as_ref().and_then(|t| t.id.as_deref());
  assert_eq!(current, Some("s5"), "the card track is row 0");
}

#[test]
fn positions_count_the_rows_above_more_songs() {
  let mut app = app();
  app.entry_motion.enabled = true;
  searching(&mut app, "daft");
  reply(
    &mut app,
    SearchFilter::All,
    found(Value::Null, songs(0..20), None),
  );
  ui(&mut app, UiMessage::SearchEnd);
  more_reply(
    &mut app,
    SearchFilter::All,
    Ok(found(Value::Null, songs(20..400), None)),
  );
  // Only the new rows enter, from their rank in the whole list.
  let (start, first) = app.entry_motion.more.expect("start of the new rows");
  assert_eq!(first, 20);
  assert_eq!(
    app
      .entry_motion
      .row_pose(19, start + Duration::from_secs(1)),
    None
  );
  assert!(
    app
      .entry_motion
      .row_pose(20, start + Duration::from_millis(1))
      .is_some()
  );

  let top = crate::screens::search::list_top(&app);
  let row = crate::ui::ROW_HEIGHT;
  ui(
    &mut app,
    UiMessage::SearchScrolled(top + 100.0 * row, 600.0),
  );
  let built: Vec<usize> = app.visible_rows(ListId::Search).collect();
  assert!(
    (0..20).all(|index| built.contains(&index)),
    "the static rows"
  );
  assert!(built.contains(&120), "row 100 of More songs: {built:?}");
  assert!(!built.contains(&60) && built.iter().all(|index| *index < 400));

  // A range selection goes through both parts of the list.
  ui(
    &mut app,
    UiMessage::Modifiers(iced::keyboard::Modifiers::CTRL),
  );
  ui(&mut app, UiMessage::RowActivated(ListId::Search, 18));
  ui(
    &mut app,
    UiMessage::Modifiers(iced::keyboard::Modifiers::SHIFT),
  );
  ui(&mut app, UiMessage::RowActivated(ListId::Search, 22));
  assert_eq!(app.ui.selection.len(), 5);
  ui(&mut app, UiMessage::SetSearchFilter(SearchFilter::Songs));
  assert!(app.ui.selection.is_empty(), "another tab, other rows");
}

#[test]
fn a_kept_rename_reaches_the_track_on_every_tab() {
  let mut app = app();
  searching(&mut app, "daft");
  reply(
    &mut app,
    SearchFilter::All,
    found(Value::Null, songs(0..2), None),
  );
  let id = app.ui.search.page().tracks[1].canonical_id(&app.data.platform);
  app
    .data
    .track_renames
    .insert(id, json!({ "title": "Renamed" }));
  searching(&mut app, "punk");
  reply(
    &mut app,
    SearchFilter::All,
    found(Value::Null, songs(0..2), None),
  );
  ui(&mut app, UiMessage::SetSearchFilter(SearchFilter::Songs));
  reply(
    &mut app,
    SearchFilter::Songs,
    found(Value::Null, songs(0..2), None),
  );
  for filter in [SearchFilter::All, SearchFilter::Songs] {
    let page = &app.ui.search.pages[filter as usize];
    assert_eq!(
      page.tracks[1].title.as_deref(),
      Some("Renamed"),
      "{filter:?}"
    );
  }
}

#[test]
fn a_found_album_opens_and_its_tracks_keep_their_youtube_id() {
  let mut app = app();
  searching(&mut app, "daft");
  reply(
    &mut app,
    SearchFilter::All,
    found(Value::Null, vec![album("MPREb_1")], None),
  );
  let saved = app.ui.search.page().albums[0].clone();
  assert_eq!(saved.kind.as_deref(), Some("Album"));
  let asked = ui(&mut app, UiMessage::OpenAlbum(Box::new(saved.clone())));
  assert!(requests(&asked).contains(&(
    "/api/ytm/album",
    vec![
      ("id", "MPREb_1"),
      ("title", "Album MPREb_1"),
      ("artist", "Daft Punk")
    ]
  )));
  let run = app.ui.album.run;
  ui(
    &mut app,
    UiMessage::Reply(
      ReplyTag::AlbumTracks { run },
      Ok(
        json!({ "success": true, "album": { "id": "MPREb_1" }, "tracks": [track("abcdefghijk", 10, "x")] }),
      ),
    ),
  );
  let opened = &app.ui.album.tracks[0];
  assert_eq!(opened.id.as_deref(), Some("abcdefghijk"));
  assert_eq!(opened.platform.as_deref(), Some("youtube"));
  assert_eq!(opened.album.as_deref(), Some("Album MPREb_1"));

  // The playlist of a list is not the album of its tracks.
  let playlist = SavedAlbum {
    id: Some("VL1".to_string()),
    title: Some("Mix".to_string()),
    kind: Some("Playlist".to_string()),
    ..SavedAlbum::default()
  };
  let played = ui(
    &mut app,
    UiMessage::List(
      Box::new(crate::ui::ListRef::Album(Box::new(playlist))),
      ListCommand::Play,
    ),
  );
  let tag = played
    .iter()
    .find_map(|effect| match effect {
      Effect::CoreJson { tag, .. } => Some(tag.clone()),
      _ => None,
    })
    .expect("tracks asked");
  ui(
    &mut app,
    UiMessage::Reply(
      tag,
      Ok(json!({ "success": true, "album": {}, "tracks": [track("abcdefghijk", 10, "")] })),
    ),
  );
  let playing = app.player.current.as_ref().expect("playing");
  assert_ne!(playing.album.as_deref(), Some("Mix"));
}

#[test]
fn an_album_saved_with_an_itunes_id_still_asks_for_it() {
  let mut app = app();
  app.data.saved_albums.push(SavedAlbum {
    id: Some("1440857781".to_string()),
    title: Some("Discovery".to_string()),
    artist: Some("Daft Punk".to_string()),
    ..SavedAlbum::default()
  });
  let asked = ui(&mut app, UiMessage::OpenSavedAlbum(0));
  assert_eq!(
    requests(&asked),
    [(
      "/api/ytm/album",
      vec![
        ("id", "1440857781"),
        ("title", "Discovery"),
        ("artist", "Daft Punk")
      ]
    )]
  );
}

#[test]
fn soundcloud_stays_a_plain_list_paged_by_offset() {
  let mut app = app();
  app.data.platform = "soundcloud".to_string();
  let asked = searching(&mut app, "daft");
  assert_eq!(
    requests(&asked),
    [(
      "/api/search",
      vec![
        ("q", "daft"),
        ("platform", "soundcloud"),
        ("limit", "12"),
        ("offset", "0")
      ]
    )]
  );
  let tracks = json!({ "success": true, "hasMore": true, "tracks": songs(0..2) });
  reply(&mut app, SearchFilter::All, tracks);
  assert!(app.ui.search.plain);
  assert_eq!(app.ui.search.page().head, 0);
  assert!(ui(&mut app, UiMessage::SetSearchFilter(SearchFilter::Albums)).is_empty());
  assert_eq!(ids(&app), ["s0", "s1"], "no tabs");
  let asked = ui(&mut app, UiMessage::SearchEnd);
  assert_eq!(requests(&asked)[0].1[3], ("offset", "2"));
  more_reply(
    &mut app,
    SearchFilter::All,
    Ok(json!({ "success": true, "hasMore": false, "tracks": songs(2..3) })),
  );
  assert_eq!(ids(&app), ["s0", "s1", "s2"]);
  assert_eq!(app.ui.search.page().next, SearchNext::End);
}

#[test]
fn leaving_the_search_leaves_no_page_waiting() {
  let mut app = app();
  searching(&mut app, "daft");
  ui(&mut app, UiMessage::SearchClear);
  assert!(app.ui.search.pages.iter().all(|page| !page.loading));
  assert!(ui(&mut app, UiMessage::SearchEnd).is_empty());
}

#[test]
fn a_song_and_its_video_are_told_apart_on_the_all_tab_only() {
  let mut app = app();
  let mut video = track("v1", 200, "");
  video["kind"] = json!("video");
  let items = vec![track("s1", 0, ""), video];
  searching(&mut app, "one more time");
  reply(
    &mut app,
    SearchFilter::All,
    found(Value::Null, items.clone(), None),
  );
  let videos: Vec<_> = app.ui.search.page().videos.iter().collect();
  assert_eq!(videos, ["v1"]);
  ui(&mut app, UiMessage::SetSearchFilter(SearchFilter::Videos));
  reply(
    &mut app,
    SearchFilter::Videos,
    found(Value::Null, items, None),
  );
  assert!(app.ui.search.page().videos.is_empty());
}

/// A row of the All tab without a duration takes it from what Riff already has: no request.
#[test]
fn missing_durations_come_from_the_replies_and_the_library() {
  let mut app = app();
  let song = |id: &str, seconds: f64| Track {
    id: Some(id.to_string()),
    duration: Some(seconds),
    ..Track::default()
  };
  app.data.favorites = vec![song("liked", 100.0)];
  app.data.history = vec![song("heard", 200.0)];
  app.data.playlists = vec![Playlist {
    tracks: vec![song("listed", 300.0)],
    ..Playlist::default()
  }];
  app.data.local_files = vec![song("file", 400.0)];
  let durations = |app: &App| -> Vec<Option<f64>> {
    let tracks = &app.ui.search.page().tracks;
    tracks.iter().map(|track| track.duration).collect()
  };
  searching(&mut app, "daft");
  let items = ["liked", "heard", "listed", "file", "video"].map(|id| track(id, 0, ""));
  let effects = reply(
    &mut app,
    SearchFilter::All,
    found(Value::Null, items.to_vec(), None),
  );
  assert!(requests(&effects).is_empty());
  let known = [Some(100.0), Some(200.0), Some(300.0), Some(400.0)];
  assert_eq!(durations(&app), [&known[..], &[None]].concat());
  // The "Videos" tab, asked by the user, has the last one.
  ui(&mut app, UiMessage::SetSearchFilter(SearchFilter::Videos));
  reply(
    &mut app,
    SearchFilter::Videos,
    found(Value::Null, vec![track("video", 500, "")], None),
  );
  ui(&mut app, UiMessage::SetSearchFilter(SearchFilter::All));
  assert_eq!(durations(&app), [&known[..], &[Some(500.0)]].concat());
}

#[test]
fn the_field_holds_the_search_on_screen_only() {
  let mut app = app();
  searching(&mut app, "daft punk");
  assert_eq!(app.ui.search.input, "daft punk");
  // Typed over, not launched: gone with the page.
  ui(
    &mut app,
    UiMessage::SearchInput("daft punk tour".to_string()),
  );
  app.update(Message::Navigate(Screen::History));
  assert_eq!(app.ui.search.input, "");
  app.update(Message::Back);
  assert_eq!(app.screen, Screen::Search);
  assert_eq!(app.ui.search.input, "daft punk");
  app.update(Message::Navigate(Screen::Liked));
  app.update(Message::Navigate(Screen::Search));
  assert_eq!(app.ui.search.input, "daft punk");
  // Typed on another page: gone too at the next one.
  app.update(Message::Navigate(Screen::Home));
  ui(&mut app, UiMessage::SearchInput("half".to_string()));
  app.update(Message::Navigate(Screen::History));
  assert_eq!(app.ui.search.input, "");
}

#[test]
fn an_empty_search_is_tried_elsewhere_or_replaced_by_a_past_one() {
  let mut app = app();
  for query in ["first", "second", "Second", "third"] {
    searching(&mut app, query);
    reply(
      &mut app,
      SearchFilter::All,
      found(Value::Null, Vec::new(), None),
    );
  }
  assert_eq!(app.recent_queries(), ["Second", "first"]);
  app.update(Message::Navigate(Screen::Search));
  let effects = ui(&mut app, UiMessage::SearchOn("soundcloud".to_string()));
  assert_eq!(app.data.platform, "soundcloud");
  assert_eq!(app.ui.search.query, "third");
  assert!(app.ui.search.plain);
  assert!(
    requests(&effects)
      .iter()
      .any(|(path, query)| *path == "/api/search" && query.contains(&("q", "third")))
  );
  ui(&mut app, UiMessage::SearchAgain("first".to_string()));
  assert_eq!(app.ui.search.query, "first");
  assert_eq!(app.ui.search.input, "first");
}
