use super::*;
use crate::app::{App, Effect, Message};
use crate::i18n::{I18n, UI_KEYS};
use crate::screens::Screen;
use crate::settings::NativeSettings;
use crate::ui::{ListId, ReplyTag, UiMessage};
use crate::user_data::{Track, TrackCache, UserData};
use crate::window::PersistedWindowState;
use serde_json::{Value, json};

fn app_with(data: UserData, settings: NativeSettings) -> App {
  let mut app =
    App::new(PersistedWindowState::default(), settings, I18n::default()).with_data(data);
  app.ui.explore.system_region = Some(Some("FR".to_string()));
  app
}

fn app() -> App {
  app_with(UserData::default(), NativeSettings::default())
}

fn ui(app: &mut App, message: UiMessage) -> Vec<Effect> {
  app.update(Message::Ui(message))
}

fn explore(app: &mut App, message: ExploreMessage) -> Vec<Effect> {
  ui(app, UiMessage::Explore(message))
}

fn open(app: &mut App) -> Vec<Effect> {
  app.update(Message::Navigate(Screen::Explore))
}

/// Requests of the core among the effects: path, tag and query.
fn asked(effects: &[Effect]) -> Vec<(&'static str, ReplyTag, String)> {
  effects
    .iter()
    .filter_map(|effect| match effect {
      Effect::CoreJson {
        tag, path, query, ..
      } => {
        let query = query
          .iter()
          .map(|(key, value)| format!("{key}={value}"))
          .collect::<Vec<_>>()
          .join("&");
        Some((*path, tag.clone(), query))
      }
      _ => None,
    })
    .collect()
}

fn paths(effects: &[Effect]) -> Vec<&'static str> {
  asked(effects).into_iter().map(|(path, ..)| path).collect()
}

fn tag(effects: &[Effect], wanted: &str) -> ReplyTag {
  asked(effects)
    .into_iter()
    .find(|(path, ..)| *path == wanted)
    .map(|(_, tag, _)| tag)
    .unwrap_or_else(|| panic!("{wanted} not asked: {effects:?}"))
}

fn reply(app: &mut App, tag: ReplyTag, value: Value) -> Vec<Effect> {
  ui(app, UiMessage::Reply(tag, Ok(value)))
}

fn video(n: usize) -> Value {
  let id = format!("vid{n:08}");
  json!({ "id": id, "title": format!("Song {n}"), "artist": "Someone", "duration": 200,
    "url": format!("https://www.youtube.com/watch?v={id}"), "platform": "youtube", "no": n })
}

fn list(n: usize) -> Value {
  json!({ "id": format!("VLPL{n}"), "title": format!("List {n}"), "artist": "YouTube Music",
    "year": "", "cover": format!("https://covers.example/{n}"), "type": "Playlist" })
}

fn charts(country: &str) -> Value {
  json!({ "success": true, "country": country, "countries": ["FR", "ZZ"],
    "playlists": [list(1), list(2)],
    "artists": [{ "id": "UC1", "name": "Jul", "avatar": "https://covers.example/jul", "fans": 0 }],
    "tracks": [video(1), video(2), video(3), video(4), video(5)] })
}

fn moods() -> Value {
  json!({ "success": true, "groups": [
    { "title": "Moods & moments", "items": [{ "title": "Chill", "params": "abc", "color": 4_288_988_671_u32 }] },
    { "title": "Genres", "items": [{ "title": "African", "params": "def", "color": 4_278_232_339_u32 }] }
  ] })
}

fn new_albums() -> Value {
  json!({ "success": true, "albums": [
    { "id": "MPREb_1", "title": "One", "artist": "A", "year": "", "cover": "https://covers.example/one", "type": "Single" }
  ] })
}

fn offline() -> Value {
  json!({ "success": false, "offline": true, "error": "Offline: no internet connection" })
}

/// The three replies of an opening.
fn fill(app: &mut App, effects: &[Effect]) {
  reply(app, tag(effects, "/api/ytm/charts"), charts("FR"));
  reply(app, tag(effects, "/api/ytm/moods"), moods());
  reply(app, tag(effects, "/api/ytm/new-albums"), new_albums());
}

#[test]
fn opening_the_page_asks_three_times_and_opening_it_again_asks_nothing() {
  let mut app = app();
  let effects = open(&mut app);
  let queries: Vec<(&str, String)> = asked(&effects)
    .into_iter()
    .map(|(path, _, query)| (path, query))
    .collect();
  assert_eq!(
    queries,
    [
      ("/api/ytm/charts", "country=FR&hl=en".to_string()),
      ("/api/ytm/moods", "country=FR&hl=en".to_string()),
      ("/api/ytm/new-albums", "country=FR".to_string()),
    ]
  );
  // Still loading: nothing is asked twice.
  app.update(Message::Navigate(Screen::Liked));
  assert!(paths(&open(&mut app)).is_empty());
  fill(&mut app, &effects);
  app.update(Message::Navigate(Screen::Liked));
  assert!(paths(&open(&mut app)).is_empty());
  let charts = app.ui.explore.charts.data.as_ref().expect("charts");
  assert_eq!((charts.playlists.len(), charts.artists.len()), (2, 1));
  assert_eq!(app.ui.home.trending.len(), 5);
  assert_eq!(app.ui.explore.moods.data.as_ref().map(Vec::len), Some(2));
  assert_eq!(app.ui.explore.albums.data.as_ref().map(Vec::len), Some(1));
}

#[test]
fn twelve_hours_later_the_page_is_asked_again() {
  let mut app = app();
  let effects = open(&mut app);
  fill(&mut app, &effects);
  app.ui.explore.moods.at -= 12 * 3600 * 1000;
  app.update(Message::Navigate(Screen::Liked));
  assert_eq!(paths(&open(&mut app)), ["/api/ytm/moods"]);
}

#[test]
fn the_requests_wait_for_the_country_of_the_system() {
  let mut app = app();
  app.ui.explore.system_region = None;
  let effects = open(&mut app);
  assert!(paths(&effects).is_empty());
  assert!(effects.contains(&Effect::SystemRegion));
  app.update(Message::Navigate(Screen::Liked));
  assert!(
    !open(&mut app).contains(&Effect::SystemRegion),
    "asked once"
  );
  let effects = explore(&mut app, ExploreMessage::SystemRegion(None));
  assert_eq!(paths(&effects).len(), 3);
  assert!(asked(&effects)[0].2.starts_with("country=ZZ"));
}

#[test]
fn a_chosen_country_is_kept_and_drops_the_replies_of_the_old_one() {
  let mut app = app();
  let first = open(&mut app);
  reply(&mut app, tag(&first, "/api/ytm/moods"), moods());
  let effects = explore(&mut app, ExploreMessage::Country("DE"));
  assert_eq!(app.settings.explore_country.as_deref(), Some("DE"));
  assert!(
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::SaveSettings(_)))
  );
  assert_eq!(paths(&effects), ["/api/ytm/charts", "/api/ytm/new-albums"]);
  reply(&mut app, tag(&first, "/api/ytm/charts"), charts("FR"));
  reply(&mut app, tag(&first, "/api/ytm/new-albums"), new_albums());
  assert!(app.ui.explore.charts.data.is_none());
  assert!(app.ui.explore.albums.data.is_none());
  assert!(app.ui.home.trending.is_empty() && app.ui.home.trending_loading);
  reply(&mut app, tag(&effects, "/api/ytm/charts"), charts("DE"));
  assert_eq!(app.ui.home.trending.len(), 5);
  let cache = app.data.trending_cache.as_ref().expect("cache");
  assert_eq!(cache.country.as_deref(), Some("DE"));
  assert_eq!(app.shown_country(), "DE");
}

#[test]
fn a_country_without_charts_shows_the_world() {
  let mut app = app_with(
    UserData::default(),
    NativeSettings {
      explore_country: Some("FR".to_string()),
      ..NativeSettings::default()
    },
  );
  let effects = open(&mut app);
  reply(&mut app, tag(&effects, "/api/ytm/charts"), charts("ZZ"));
  assert_eq!(app.shown_country(), "ZZ");
  // Still kept for the country asked: nothing is asked again.
  reply(&mut app, tag(&effects, "/api/ytm/moods"), moods());
  reply(&mut app, tag(&effects, "/api/ytm/new-albums"), new_albums());
  app.update(Message::Navigate(Screen::Liked));
  assert!(paths(&open(&mut app)).is_empty());
}

#[test]
fn a_failed_block_does_not_stop_the_others() {
  let mut app = app();
  let effects = open(&mut app);
  reply(&mut app, tag(&effects, "/api/ytm/new-albums"), offline());
  reply(&mut app, tag(&effects, "/api/ytm/charts"), charts("FR"));
  reply(&mut app, tag(&effects, "/api/ytm/moods"), moods());
  assert!(app.ui.explore.albums.error.is_some() && !app.explore_failed());
  assert!(app.ui.explore.charts.data.is_some());
  let effects = explore(&mut app, ExploreMessage::Retry);
  assert_eq!(paths(&effects), ["/api/ytm/new-albums"]);
}

#[test]
fn without_network_the_whole_page_says_so_and_try_again_asks_all() {
  let mut app = app();
  let effects = open(&mut app);
  for path in ["/api/ytm/charts", "/api/ytm/moods", "/api/ytm/new-albums"] {
    reply(&mut app, tag(&effects, path), offline());
  }
  assert!(app.explore_failed());
  assert!(!app.ui.home.trending_loading);
  assert_eq!(
    app.ui.explore.moods.error.as_deref(),
    Some("Offline: no internet connection")
  );
  assert_eq!(paths(&explore(&mut app, ExploreMessage::Retry)).len(), 3);
  assert!(!app.explore_failed());
}

#[test]
fn a_return_of_the_network_asks_the_failed_blocks_again() {
  let mut app = app();
  let effects = open(&mut app);
  for path in ["/api/ytm/charts", "/api/ytm/moods", "/api/ytm/new-albums"] {
    reply(&mut app, tag(&effects, path), offline());
  }
  app.ui.home.started = true;
  app.settings.home_wave = false;
  ui(&mut app, UiMessage::NetworkStatus(false));
  let effects = ui(&mut app, UiMessage::NetworkStatus(true));
  assert_eq!(paths(&effects).len(), 3);
}

fn home_charts(effects: &[Effect]) -> usize {
  paths(effects)
    .into_iter()
    .filter(|path| *path == "/api/ytm/charts")
    .count()
}

fn cached(ids: &[&str], country: Option<&str>) -> UserData {
  UserData {
    trending_cache: Some(TrackCache {
      ts: Some(crate::clock::Clock::System.ms()),
      tracks: ids
        .iter()
        .map(|id| Track {
          id: Some((*id).to_string()),
          title: Some("Song".to_string()),
          ..Track::default()
        })
        .collect(),
      country: country.map(str::to_string),
    }),
    ..UserData::default()
  }
}

#[test]
fn a_fresh_cache_of_the_country_asks_nothing() {
  let mut app = app_with(
    cached(&["dQw4w9WgXcQ"], Some("FR")),
    NativeSettings::default(),
  );
  assert_eq!(home_charts(&app.start_home()), 0);
  assert_eq!(app.ui.home.trending.len(), 1);
}

#[test]
fn an_itunes_cache_or_one_of_another_country_is_fetched_again() {
  for (data, shown) in [
    (cached(&["it-1440857781"], Some("FR")), 0),
    (cached(&["dQw4w9WgXcQ"], Some("DE")), 0),
    (cached(&["dQw4w9WgXcQ"], None), 0),
  ] {
    let mut app = app_with(data, NativeSettings::default());
    let effects = app.start_home();
    assert_eq!(home_charts(&effects), 1);
    assert_eq!(app.ui.home.trending.len(), shown);
    assert!(app.ui.home.trending_loading);
  }
}

#[test]
fn the_home_row_and_the_page_share_one_request() {
  let mut app = app();
  let effects = app.start_home();
  assert_eq!(home_charts(&effects), 1);
  assert!(
    !paths(&effects).contains(&"/api/ytm/moods"),
    "not at launch"
  );
  assert!(!paths(&effects).contains(&"/api/ytm/new-albums"));
  reply(&mut app, tag(&effects, "/api/ytm/charts"), charts("FR"));
  assert_eq!(app.ui.home.trending.len(), 5);
  assert_eq!(
    paths(&open(&mut app)),
    ["/api/ytm/moods", "/api/ytm/new-albums"]
  );
  assert!(app.ui.explore.charts.data.is_some());
}

#[test]
fn a_click_on_a_chart_song_plays_the_chart_from_it() {
  let mut app = app();
  let effects = open(&mut app);
  fill(&mut app, &effects);
  ui(&mut app, UiMessage::RowActivated(ListId::Trending, 2));
  assert_eq!(app.player.queue.len(), 5);
  assert_eq!(app.player.index, Some(2));
  assert!(!app.player.radio);
  // On the home, a card still starts the radio of its song.
  app.update(Message::Navigate(Screen::Home));
  ui(&mut app, UiMessage::RowActivated(ListId::Trending, 1));
  assert!(app.player.radio);
}

#[test]
fn a_mood_opens_from_its_tile_and_escape_comes_back() {
  let mut app = app();
  let effects = open(&mut app);
  fill(&mut app, &effects);
  let effects = explore(&mut app, ExploreMessage::OpenMood(1));
  assert_eq!(app.screen, Screen::Mood);
  assert_eq!(app.ui.mood.title, "African");
  assert_eq!(asked(&effects)[0].0, "/api/ytm/mood");
  assert_eq!(asked(&effects)[0].2, "params=def&country=FR&hl=en");
  let stale = tag(&effects, "/api/ytm/mood");
  app.update(Message::Back);
  let effects = explore(&mut app, ExploreMessage::OpenMood(0));
  let body = json!({ "success": true, "title": "Calm", "sections": [
    { "title": "Cafe", "playlists": [list(1)] }] });
  reply(&mut app, stale, body.clone());
  assert!(app.ui.mood.loading && app.ui.mood.rows.is_empty());
  reply(&mut app, tag(&effects, "/api/ytm/mood"), body);
  assert_eq!(app.ui.mood.title, "Calm");
  assert_eq!(app.ui.mood.rows.len(), 1);
  app.update(Message::Escape);
  assert_eq!(app.screen, Screen::Explore);
}

#[test]
fn a_mood_that_failed_is_asked_again() {
  let mut app = app();
  let effects = open(&mut app);
  fill(&mut app, &effects);
  let effects = explore(&mut app, ExploreMessage::OpenMood(0));
  reply(&mut app, tag(&effects, "/api/ytm/mood"), offline());
  assert!(app.ui.mood.error.is_some() && !app.ui.mood.loading);
  let effects = explore(&mut app, ExploreMessage::Retry);
  assert_eq!(paths(&effects), ["/api/ytm/mood"]);
}

fn big_mood() -> App {
  let mut app = app();
  let effects = open(&mut app);
  fill(&mut app, &effects);
  let effects = explore(&mut app, ExploreMessage::OpenMood(0));
  let rows: Vec<Value> = (0..14)
    .map(|row| {
      let playlists: Vec<Value> = (0..50).map(|n| list(row * 100 + n)).collect();
      json!({ "title": format!("Row {row}"), "playlists": playlists })
    })
    .collect();
  let body = json!({ "success": true, "title": "Big", "sections": rows });
  reply(&mut app, tag(&effects, "/api/ytm/mood"), body);
  app
}

fn mood_covers(app: &App) -> Vec<usize> {
  app
    .wanted_images()
    .into_iter()
    .filter_map(|key| {
      key
        .url
        .strip_prefix("https://covers.example/")?
        .parse()
        .ok()
    })
    .collect()
}

#[test]
fn a_mood_page_asks_only_for_the_covers_near_the_screen() {
  let mut app = big_mood();
  let top = mood_covers(&app);
  assert!(!top.is_empty() && top.len() < 60, "{}", top.len());
  assert!(top.contains(&0) && !top.contains(&1300), "{top:?}");
  explore(&mut app, ExploreMessage::Scrolled(100_000.0));
  let bottom = mood_covers(&app);
  assert!(!bottom.is_empty() && bottom.len() < 60, "{}", bottom.len());
  assert!(bottom.contains(&1300) && !bottom.contains(&0), "{bottom:?}");
  // A strip scrolled sideways asks for its cards on screen, not the first ones.
  explore(&mut app, ExploreMessage::Scrolled(0.0));
  explore(&mut app, ExploreMessage::MoodStripScrolled(0, 100_000.0));
  let side = mood_covers(&app);
  assert!(side.contains(&49) && !side.contains(&0), "{side:?}");
}

#[test]
fn the_page_is_remembered_and_loads_when_riff_starts_on_it() {
  assert!(Screen::Explore.is_remembered() && !Screen::Mood.is_remembered());
  let mut app = app_with(
    UserData::default(),
    NativeSettings {
      screen: Screen::Explore,
      ..NativeSettings::default()
    },
  );
  let effects = app.start_home();
  assert_eq!(
    paths(&effects)
      .into_iter()
      .filter(|path| path.starts_with("/api/ytm/"))
      .collect::<Vec<_>>(),
    ["/api/ytm/charts", "/api/ytm/moods", "/api/ytm/new-albums"]
  );
  assert!(!app.ui.explore.choices.is_empty());
}

#[test]
fn every_country_has_a_translation_key_and_the_list_follows_the_displayed_names() {
  assert_eq!(COUNTRIES.len(), 69);
  for (_, name) in COUNTRIES {
    assert!(UI_KEYS.contains(&name), "{name}");
  }
  let french = I18n::load("fr", std::path::Path::new("nowhere"));
  let choices = country_choices(&french);
  let names: Vec<&str> = choices.iter().map(|choice| choice.label.as_str()).collect();
  let at = |name: &str| {
    names
      .iter()
      .position(|known| *known == name)
      .unwrap_or_else(|| panic!("{name}: {names:?}"))
  };
  assert!(at("Égypte") < at("Espagne"), "accents do not sort last");
  assert!(at("Allemagne") < at("Argentine"));
  assert!(at("Monde entier") < at("Pérou"));
}

/// A country without a "Trending 20" gives a playlist of a hundred songs: the home row keeps its length.
#[test]
fn the_home_row_of_a_long_chart_shows_and_loads_twenty_four_songs() {
  let mut app = app();
  let effects = app.start_home();
  let mut body = charts("FR");
  body["tracks"] = (1..=100)
    .map(|n| {
      let mut track = video(n);
      track["thumbnail"] = json!(format!("https://covers.example/{n}"));
      track
    })
    .collect::<Vec<_>>()
    .into();
  reply(&mut app, tag(&effects, "/api/ytm/charts"), body);
  assert_eq!(app.ui.home.trending.len(), 100);
  assert_eq!(mood_covers(&app).len(), 24);
}

#[test]
fn a_blocked_artist_shows_neither_in_the_artists_nor_in_the_new_albums() {
  let mut app = app();
  app.data.blocked_artists = vec!["jul".to_string(), "A".to_string()];
  let effects = open(&mut app);
  fill(&mut app, &effects);
  let charts = app.ui.explore.charts.data.as_ref().expect("charts");
  assert!(charts.artists.is_empty());
  assert_eq!(app.ui.explore.albums.data.as_ref().map(Vec::len), Some(0));
}
