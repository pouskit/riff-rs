//! Off-screen render bench: writes one PNG per app screen into `target/ui-snapshots/`.
//!
//! No window, no network, no user file: the state is built by hand with
//! fake data, covers are gradients generated in memory, and the effects emitted by
//! `App::update` are never executed. Rendering goes through `iced_test::Simulator` (wgpu backend,
//! rendering to a texture, without surface or window).
//!
//! Single command, from the repository root:
//!
//! ```text
//! cargo test -p riff-app --test ui_snapshots --locked -- --ignored --nocapture
//! ```
//!
//! Variables d'environnement facultatives :
//! - `RIFF_SNAPSHOT_QHD=1`: also produces each screen at 2560x1440 logical size (`*-2560x1440.png`).
//! - `RIFF_SNAPSHOT_SIZE=<width>x<height>`: also produces each screen at this logical size (`*-<width>x<height>.png`).
//! - `RIFF_SNAPSHOT_DIR=<dir>`: output directory (default: `target/ui-snapshots`).
//! - `RIFF_SNAPSHOT_ONLY=<prefix>`: renders only the scenes whose name starts with this prefix (e.g. `04`).
//! - `RIFF_SNAPSHOT_FONT=<key>`: renders with this `Interface font` choice (`google-sans`, `system`, `segoe-ui`,
//!   `bahnschrift`, `arial`, `verdana`); one value per run, the selection is global. Unknown value: the run fails.
//!   `cargo test ... write_font_weights -- --ignored` renders one line per UI weight in that font (`font-weights.png`).
//! - `ICED_TEST_BACKEND=<name>`: backend chosen by `iced_test` (read by the crate).
//!
//! Animation scenes (`motion_scenes()`, numbers 41 and up): each instant `t` (in ms after the trigger) gives a `<scene>-tNNN.png`
//! (`t000`, `t170`, `t1380`), rendered from a new `App` whose clock `App::now` equals `t0 + t`. If the scene names a capture
//! `reference` and the folder `ui-reference/motion/<reference>` exists (searched by walking up the ancestors of `CARGO_MANIFEST_DIR`,
//! without error if it is missing), the bench also writes `<scene>-tNNN-cote.png` (closest reference image at or before `t` on the left,
//! same area of the render on the right) and, once per scene, `<scene>-reference.txt` (instant of each reference image).
//!
//! The simulator renders at scale 2 (fixed in `iced_test` 0.14.0): each image is shrunk to the
//! requested logical size before writing, hence PNGs of 1920x1080 pixels.

use iced::{Point, Settings, Size};
use iced_test::Simulator;
use image::imageops::FilterType;
use material_colors::color::Rgb;
use riff_app::app::{App, Message, Playback, theme_fade_targets};
use riff_app::audio_prefs::{AudioTab, SleepTimer};
use riff_app::i18n::I18n;
use riff_app::images::{Decoded, ImageKey, SIZE_CARD, SIZE_HERO, SIZE_ROW};
use riff_app::motion::{self, ThemeFade};
use riff_app::theme::{ActiveTheme, fonts, icons};
use riff_app::visuals::playbar::Wave;

use riff_app::prefs::{BoolKey, Category, SettingsMessage, TextKey};
use riff_app::screens::Screen;
use riff_app::settings::{NativeSettings, ThemeMode};
use riff_app::ui::{
  ArtistHit, ArtistTab, ArtistView, CardGrid, HomeRow, ListId, Modal, ReplyTag, SearchFilter,
  SearchPage, SearchTop, SidebarTab, TrackCommand, UiMessage,
};
use riff_app::user_data::{
  DailyMix, DailyMixes, Playlist, SavedAlbum, SearchEntry, Track, TrackCache, UserData,
};
use riff_app::widgets::toast::ToastKind;
use riff_app::window::PersistedWindowState;
use riff_audio::Event as AudioEvent;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[path = "support/temp.rs"]
mod temp;

const TITLES: [&str; 12] = [
  "Midnight City",
  "Blinding Lights",
  "Nuvole Bianche",
  "Take Five",
  "Clair de Lune",
  "Digital Love",
  "Resonance",
  "Bohemian Rhapsody",
  "Windowlicker",
  "Say My Name",
  "Genesis",
  "Intro",
];
const ARTISTS: [&str; 8] = [
  "M83",
  "The Weeknd",
  "Ludovico Einaudi",
  "Dave Brubeck",
  "Debussy",
  "Daft Punk",
  "HOME",
  "Queen",
];
const ALBUMS: [&str; 6] = [
  "Hurry Up, We're Dreaming",
  "After Hours",
  "Una Mattina",
  "Time Out",
  "Suite bergamasque",
  "Discovery",
];

fn track(n: usize) -> Track {
  Track {
    id: Some(format!("track-{n}")),
    title: Some(format!(
      "{} {}",
      TITLES[n % TITLES.len()],
      n / TITLES.len() + 1
    )),
    artist: Some(ARTISTS[n % ARTISTS.len()].to_string()),
    album: Some(ALBUMS[n % ALBUMS.len()].to_string()),
    duration: Some(150.0 + (n * 17 % 120) as f64),
    cover: Some(cover_url(n % 20)),
    thumbnail: Some(cover_url(n % 20)),
    url: Some(format!("https://exemple.invalid/track-{n}")),
    platform: Some("ytmusic".to_string()),
    ..Track::default()
  }
}

fn tracks(range: std::ops::Range<usize>) -> Vec<Track> {
  range.map(track).collect()
}

fn cover_url(n: usize) -> String {
  format!("https://covers.invalid/{n}.jpg")
}

fn playlist(id: &str, name: &str, range: std::ops::Range<usize>) -> Playlist {
  Playlist {
    id: Some(id.to_string()),
    name: Some(name.to_string()),
    tracks: tracks(range),
    ..Playlist::default()
  }
}

fn album(n: usize) -> SavedAlbum {
  SavedAlbum {
    id: Some(format!("album-{n}")),
    title: Some(ALBUMS[n % ALBUMS.len()].to_string()),
    artist: Some(ARTISTS[n % ARTISTS.len()].to_string()),
    cover: Some(cover_url(n)),
    year: Some((2008 + n).to_string()),
    ..SavedAlbum::default()
  }
}

/// Lyrics synced in LRC format, one line every 6 seconds.
fn lrc() -> String {
  [
    "Waiting in a car, waiting for a ride in the dark",
    "The night city grows, look at the horizon glow",
    "Drive until we feel alive, the lights are in our eyes",
    "Streets are empty, the radio is low",
    "Take me where the neon rivers flow",
    "Hold on to the moment, never let it go",
    "Every shadow sings a song we used to know",
    "We are the sound of the midnight city",
  ]
  .iter()
  .enumerate()
  .map(|(i, text)| {
    let seconds = 90 + i * 6;
    format!("[{:02}:{:02}.00]{text}", seconds / 60, seconds % 60)
  })
  .collect::<Vec<_>>()
  .join("\n")
}

/// Dark cover of capture 15: black background, a bluish blob on the left and a golden blob at the bottom right (values
/// read from the capture background, not the real image).
fn dark_cover(side: u32) -> Decoded {
  let mut rgba = Vec::with_capacity((side * side * 4) as usize);
  for y in 0..side {
    for x in 0..side {
      let (u, v) = (x as f32 / side as f32, y as f32 / side as f32);
      let blob = |cx: f32, cy: f32| (-((u - cx).powi(2) + (v - cy).powi(2)) / 0.03).exp();
      let (blue, gold) = (blob(0.3, 0.4), blob(0.72, 0.72));
      let channel = |base: f32, with_blue: f32, with_gold: f32| {
        (base + with_blue * blue + with_gold * gold).min(255.0) as u8
      };
      rgba.extend_from_slice(&[
        channel(6.0, 110.0, 190.0),
        channel(6.0, 130.0, 130.0),
        channel(8.0, 180.0, 30.0),
        255,
      ]);
    }
  }
  Decoded {
    width: side,
    height: side,
    rgba,
  }
}

/// Cover of motion capture 12 (`12-karaoke`): black bands at top and bottom, dark red flanks, white background and two flags
/// (stars and stripes at top right, Union Jack at bottom left). Approximation of the image, so the orbs get its colors.
fn flag_cover(side: u32) -> Decoded {
  let mut rgba = Vec::with_capacity((side * side * 4) as usize);
  for y in 0..side {
    for x in 0..side {
      let (u, v) = (x as f32 / side as f32, y as f32 / side as f32);
      let rgb = if !(0.13..=0.87).contains(&v) {
        [0, 0, 0]
      } else if !(0.12..=0.88).contains(&u) {
        [100, 14, 10]
      } else if (0.5..0.88).contains(&u) && (0.17..0.55).contains(&v) {
        // US flag: blue canton, red and white stripes.
        if u < 0.7 && v < 0.36 {
          [40, 50, 120]
        } else if (((v - 0.17) / 0.38 * 13.0) as u32).is_multiple_of(2) {
          [190, 30, 40]
        } else {
          [255, 255, 255]
        }
      } else if (0.12..0.62).contains(&u) && (0.5..0.88).contains(&v) {
        // Union Jack: blue background, white cross bordered in red, and diagonals.
        let (a, b) = ((u - 0.12) / 0.5, (v - 0.5) / 0.38);
        let on_cross = (a - 0.5).abs() < 0.12 || (b - 0.5).abs() < 0.12;
        let on_diagonal = (a - b).abs() < 0.1 || (a + b - 1.0).abs() < 0.1;
        if on_cross {
          [210, 25, 35]
        } else if on_diagonal {
          [245, 245, 245]
        } else {
          [30, 45, 115]
        }
      } else {
        [255, 255, 255]
      };
      rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
    }
  }
  Decoded {
    width: side,
    height: side,
    rgba,
  }
}

/// Placeholder cover: diagonal gradient whose tint depends on the URL.
fn gradient(key: &ImageKey) -> Decoded {
  if key.url.ends_with("/karaoke-sombre.jpg") {
    return dark_cover(key.size.max(8));
  }
  if key.url.ends_with("/karaoke-drapeaux.jpg") {
    return flag_cover(key.size.max(8));
  }
  let seed = key.url.bytes().fold(7_u32, |hash, byte| {
    hash.wrapping_mul(31).wrapping_add(u32::from(byte))
  });
  let (r0, g0, b0) = (seed & 0xff, (seed >> 8) & 0xff, (seed >> 16) & 0xff);
  let side = key.size.max(8);
  let mut rgba = Vec::with_capacity((side * side * 4) as usize);
  for y in 0..side {
    for x in 0..side {
      let t = (x + y) * 255 / (2 * side);
      let mix = |base: u32, other: u32| ((base * (255 - t) + other * t) / 255) as u8;
      rgba.extend_from_slice(&[mix(r0, 255 - r0), mix(g0, 255 - g0), mix(b0, 255 - b0), 255]);
    }
  }
  Decoded {
    width: side,
    height: side,
    rgba,
  }
}

/// Search history line: `kind` is `query`, `track` or `artist`.
fn entry(kind: &str, title: &str, subtitle: &str, thumb: Option<usize>) -> SearchEntry {
  SearchEntry {
    kind: Some(kind.to_string()),
    key: Some(format!("{kind}:{title}")),
    title: Some(title.to_string()),
    subtitle: (!subtitle.is_empty()).then(|| subtitle.to_string()),
    thumb: thumb.map(cover_url),
    query: (kind == "query").then(|| title.to_string()),
    ..SearchEntry::default()
  }
}

/// History comparable to that of `02-search-history` in `ui-reference`.
fn search_history() -> Vec<SearchEntry> {
  vec![
    entry("query", "rushy", "", Some(31)),
    entry("query", "wallace", "", Some(32)),
    entry("track", "Sacrifice de masse", "NoeCLL - uploads", Some(33)),
    entry("query", "sacrifice de masse", "", Some(33)),
    entry("track", "Lost Dreams", "noir heart", Some(34)),
  ]
}

/// Tracks from the search "daft punk" in `03-results-search`: track, artist, duration, explicit.
const RESULT_TRACKS: [(&str, &str, f64, bool); 12] = [
  ("DAFT PUNK (feat. Yway)", "NAY", 283.0, true),
  (
    "Instant Crush (feat. Julian Casablancas)",
    "Daft Punk & Julian Casablancas",
    338.0,
    false,
  ),
  ("Fresh", "Daft Punk", 245.0, false),
  (
    "Give Life Back to Music (Drumless Edition)",
    "Daft Punk",
    276.0,
    false,
  ),
  ("Da Funk", "Daft Punk", 329.0, false),
  (
    "The Son of Flynn (From \"TRON: Legacy\"/Score)",
    "Daft Punk",
    96.0,
    false,
  ),
  (
    "End of Line (From \"TRON: Legacy\"/Score)",
    "Daft Punk",
    157.0,
    false,
  ),
  ("Starboy (feat. Daft Punk)", "The Weeknd", 231.0, false),
  (
    "The Game Has Changed (From \"TRON: Legacy\"/Score)",
    "Daft Punk",
    206.0,
    false,
  ),
  ("Around the World", "Daft Punk", 429.0, false),
  ("One More Time", "Daft Punk", 320.0, false),
  (
    "Get Lucky (feat. Pharrell Williams)",
    "Daft Punk",
    369.0,
    false,
  ),
];

/// Albums of `03-results-search`: track, artist, year.
const RESULT_ALBUMS: [(&str, &str, &str); 8] = [
  (
    "I Gotta Try You Girl (feat. Daft Punk)",
    "Junior Kimbrough",
    "2021",
  ),
  ("Random Access Memories", "Daft Punk", "2013"),
  ("Discovery", "Daft Punk", "2001"),
  ("TRON: Legacy - The Complete Edition", "Daft Punk", "2010"),
  ("Homework (25th Anniversary Edition)", "Daft Punk", "1997"),
  ("Homework", "Daft Punk", "1997"),
  ("Random Access Memories", "Daft Punk", "2013"),
  ("Human After All", "Daft Punk", "2005"),
];

fn result_tracks() -> Vec<Track> {
  RESULT_TRACKS
    .iter()
    .enumerate()
    .map(|(n, (title, artist, duration, explicit))| {
      let mut track = Track {
        id: Some(format!("result-{n}")),
        title: Some((*title).to_string()),
        artist: Some((*artist).to_string()),
        duration: Some(*duration),
        cover: Some(cover_url(60 + n)),
        thumbnail: Some(cover_url(60 + n)),
        url: Some(format!("https://exemple.invalid/result-{n}")),
        platform: Some("ytmusic".to_string()),
        ..Track::default()
      };
      if *explicit {
        track.extra.insert("explicit".to_string(), true.into());
      }
      track
    })
    .collect()
}

fn result_albums() -> Vec<SavedAlbum> {
  RESULT_ALBUMS
    .iter()
    .enumerate()
    .map(|(n, (title, artist, year))| SavedAlbum {
      id: Some(format!("result-album-{n}")),
      title: Some((*title).to_string()),
      artist: Some((*artist).to_string()),
      cover: Some(cover_url(80 + n)),
      year: Some((*year).to_string()),
      ..SavedAlbum::default()
    })
    .collect()
}

/// French labels of the chips, as in the translation cache of the captured profile ("Tout", "Chansons",
/// "Artistes"): the captures of `ui-reference` are partly in French.
fn french_chips() -> I18n {
  let dir = temp::TempDir::new("ui-snapshots-i18n");
  fs::write(
    dir.join("fr.json"),
    r#"{"All":"Tout","Songs":"Chansons","Artists":"Artistes"}"#,
  )
  .expect("traduction");
  I18n::load("fr", &dir)
}

/// Search "daft punk" shown: nothing playing, right panel open, as in captures 03.
fn search_results(app: &mut App, filter: SearchFilter) {
  nothing_playing(app);
  app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
  app.i18n = std::sync::Arc::new(french_chips());
  app.ui.search.input = "daft punk".to_string();
  app.ui.search.query = "daft punk".to_string();
  app.ui.search.filter = filter;
  *app.ui.search.page_mut(filter) = SearchPage {
    asked: true,
    tracks: result_tracks(),
    albums: result_albums(),
    ..SearchPage::default()
  };
  app.ui.search.icon_cover = Some(cover_url(60));
  go(app, Screen::Search);
}

/// The page of the All tab.
fn all_page(app: &mut App) -> &mut SearchPage {
  app.ui.search.page_mut(SearchFilter::All)
}

/// An artist as the best result.
fn artist_on_top(app: &mut App) {
  all_page(app).top = Some(SearchTop::Artist(ArtistHit {
    id: "UC1".to_string(),
    name: "Daft Punk".to_string(),
    avatar: Some(cover_url(70)),
    fans: 4_300_000,
  }));
}

/// Search results scenes: captures 03 of `ui-reference`, then variants not captured.
fn result_scenes() -> Vec<Scene> {
  vec![
    // Capture `03-results-search`: All filter, no artist card (render observed as is).
    ("03-results-search", |app| {
      search_results(app, SearchFilter::All);
    }),
    // Capture `03b-results-artists`: Artists filter, empty page for lack of a card.
    ("03b-results-artists", |app| {
      search_results(app, SearchFilter::Artists);
    }),
    // Capture `03c-results-albums`: Albums filter.
    ("03c-results-albums", |app| {
      search_results(app, SearchFilter::Albums);
    }),
    // Setting `riff_search_artists` on, artist found: artist card verified. Not captured.
    ("03d-results-card-artist", |app| {
      search_results(app, SearchFilter::All);
      artist_on_top(app);
    }),
    // Pointer on the second track: `surface-container` background and favorite button. Not captured.
    ("03e-results-hover-track", |app| {
      search_results(app, SearchFilter::All);
      app.ui.row_hover = Some((ListId::Search, 1));
    }),
    // Pointer on the second album card: 2 px lift. Not captured.
    ("03f-results-hover-album", |app| {
      search_results(app, SearchFilter::All);
      app.ui.search.card_hover = Some((SearchFilter::Albums, 1));
    }),
    // Search in progress: albums already there, shape spinning in place of the tracks. Not captured.
    ("03g-results-loading", |app| {
      search_results(app, SearchFilter::All);
      all_page(app).tracks.clear();
      all_page(app).loading = true;
    }),
    // No track, no album: `.empty-hint`. Not captured.
    ("03h-results-none", |app| {
      search_results(app, SearchFilter::All);
      all_page(app).tracks.clear();
      all_page(app).albums.clear();
    }),
    // Search error: `stopM3SearchLoaderWithError`. Not captured.
    ("03i-results-error", |app| {
      search_results(app, SearchFilter::All);
      all_page(app).tracks.clear();
      all_page(app).albums.clear();
      all_page(app).error = Some("Offline: no internet connection".to_string());
    }),
    // A result being played: bars in place of the number, `primary` title. Not captured.
    ("03j-results-playback", |app| {
      search_results(app, SearchFilter::All);
      app.player.current = Some(result_tracks().remove(2));
    }),
  ]
}

/// Five "Daily Mix" of six tracks with distinct covers: 2 x 2 mosaics on the home page.
fn daily_mixes() -> DailyMixes {
  DailyMixes {
    day: Some("2026-11-17".to_string()),
    mixes: (0..5)
      .map(|n| DailyMix {
        id: Some(format!("daily-mix-{}", n + 1)),
        title: None,
        artists: (0..4)
          .map(|k| ARTISTS[(n + k) % ARTISTS.len()].to_string())
          .collect(),
        tracks: tracks(n * 4..n * 4 + 6),
        ..DailyMix::default()
      })
      .collect(),
  }
}

/// Base state: deterministic data, one track halfway through playback.
fn base_app() -> App {
  // The bench does not depend on the machine: the system keeps animations on (`SPI_GETCLIENTAREAANIMATION` true).
  motion::inject_system_preference(Some(false));
  let favorites = tracks(0..32);
  let data = UserData {
    favorites,
    playlists: vec![
      playlist("pl-1", "Night road", 0..14),
      playlist("pl-2", "Concentration", 8..20),
      playlist("pl-3", "Classiques", 20..30),
      playlist("pl-4", "Sport", 3..11),
    ],
    history: tracks(10..26),
    local_files: tracks(30..48),
    saved_albums: (0..6).map(album).collect(),
    wave_cache: Some(TrackCache {
      ts: Some(0),
      tracks: tracks(4..16),
    }),
    trending_cache: Some(TrackCache {
      ts: Some(0),
      tracks: tracks(16..28),
    }),
    daily_mixes: Some(daily_mixes()),
    search_history: search_history(),
    volume: 0.7,
    ..UserData::default()
  };
  let mut app = App::new(
    PersistedWindowState::default(),
    captured_settings(),
    I18n::default(),
  )
  .with_data(data);
  // Spinner shape draw fixed: without it the seed comes from the clock and 03g, 03i change on every render.
  app.spinner_seed = 1;
  app.visuals.pinned_clock = true;
  app.ui.home.wave = tracks(4..16);
  app.ui.home.trending = tracks(16..28);
  app.ui.home.started = true;
  let current = track(0);
  app.player.queue = tracks(0..12);
  app.player.index = Some(0);
  app.player.current = Some(current);
  app.playback = Playback {
    position: Duration::from_secs(105),
    duration: Some(Duration::from_secs(210)),
    sample_rate: Some(48_000),
    is_playing: true,
    ..Playback::default()
  };
  app.lyrics.token = app.player.token;
  let token = app.lyrics.token;
  app.update(Message::Ui(UiMessage::Reply(
    ReplyTag::Lyrics { token },
    Ok(serde_json::json!({ "success": true, "lyrics": lrc() })),
  )));
  app.update(Message::Audio(AudioEvent::Position(Duration::from_secs(
    105,
  ))));
  app.settings.side_panel = riff_app::ui::SidePanel::Closed;
  app
}

/// Nothing playing: state of the launch of captures 01, 12 and 13.
fn nothing_playing(app: &mut App) {
  app.player.current = None;
  app.player.index = None;
  app.player.queue.clear();
  app.playback = Playback::default();
  app.lyrics.lyrics = None;
}

fn go(app: &mut App, screen: Screen) {
  app.update(Message::Navigate(screen));
}

/// Clicks on `#btn-toggle-fav` at the instants `flips_ms` (frame axis) already past at `at_ms`; returns their count.
fn toggle_like_at(app: &mut App, at_ms: u64, flips_ms: &[f64]) -> usize {
  let done = flips_ms
    .iter()
    .filter(|&&flip| at_ms as f64 >= flip)
    .count();
  for _ in 0..done {
    app.update(Message::Ui(UiMessage::CurrentCommand(
      TrackCommand::ToggleFavorite,
    )));
  }
  done
}

fn resize(app: &mut App, size: Size) {
  app.update(Message::WindowOpened {
    position: None,
    size,
  });
}

/// Computes the `.hero-fx` halo of the open page, as the app does in the background: cover loaded, blur, fade finished.
fn settle_hero(app: &mut App) {
  let Some(wanted) = app.hero_key() else {
    return;
  };
  for job in app.take_blur_jobs() {
    if job.key == wanted {
      let done = riff_app::visuals::blur::compute(job.width, job.height, &job.pixels, &job.key);
      app.blur_ready(&job.key, done);
    }
  }
  app.sync_layers(std::time::Instant::now());
}

/// Invented lyric lines of the full-screen playback bench: one every 4 s, playback is on the fourth (no silence long enough to create an empty line).
fn karaoke_lrc() -> String {
  [
    "First line of the bench",
    "Second line of the bench",
    "Third line of the bench, long enough for two rows",
    "Fourth line of the bench, also long enough for two rows",
    "Fifth line of the bench",
    "Sixth line of the bench",
    "Seventh line of the bench",
  ]
  .iter()
  .enumerate()
  .map(|(i, text)| {
    let seconds = i * 4;
    format!("[{:02}:{:02}.00]{text}", seconds / 60, seconds % 60)
  })
  .collect::<Vec<_>>()
  .join(
    "
",
  )
}

/// Full screen of the captured profile: idle (`tv-idle`), size 120%, position at 32% (13.6 s of 42.5 s, fourth line filled at 40%), invented title and artist.
fn karaoke_capture(app: &mut App, lrc: Option<String>) {
  go(app, Screen::Home);
  let mut current = track(5);
  current.title = Some("Long track of the bench (feat. Guest of the bench)".to_string());
  current.artist = Some("Bench artist".to_string());
  current.duration = Some(42.5);
  current.cover = Some("https://covers.invalid/karaoke-sombre.jpg".to_string());
  current.thumbnail = current.cover.clone();
  app.player.current = Some(current);
  app.playback.position = Duration::from_millis(13_600);
  app.playback.duration = Some(Duration::from_millis(42_500));
  app.settings.visual.tvk.size = 120;
  app.lyrics.lyrics = None;
  if let Some(lrc) = lrc {
    app.lyrics.token = app.player.token;
    let token = app.lyrics.token;
    app.update(Message::Ui(UiMessage::Reply(
      ReplyTag::Lyrics { token },
      Ok(serde_json::json!({ "success": true, "lyrics": lrc })),
    )));
  }
  app.update(Message::Audio(AudioEvent::Position(Duration::from_millis(
    13_600,
  ))));
  app.update(Message::Lyrics(
    riff_app::lyrics::update::LyricsMessage::OpenTvk,
  ));
  app.animation_tick(
    std::time::Instant::now(),
    &[0; riff_app::visuals::viz::FREQ_BINS],
  );
  // The Riff capture is in its settled state: the transition of the active line (`transition: opacity` of
  // `.tv-karaoke[data-tvk-anim="slide"] .lyric-line`, `styles.css:9130-9141`) has ended.
  app.lyrics.transition = None;
  app.lyrics.tvk_idle = true;
}

/// Karaoke of motion capture 12: "the hood dream", flag cover, mouse moved by the click (`tv-idle` absent).
fn karaoke_motion(app: &mut App) {
  // The right lyrics panel is open under the karaoke (f001 and f021 of the capture).
  app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
  karaoke_capture(app, Some(karaoke_lrc()));
  if let Some(track) = app.player.current.as_mut() {
    track.title = Some("the hood dream".to_string());
    track.artist = Some("808mystic".to_string());
    track.cover = Some("https://covers.invalid/karaoke-drapeaux.jpg".to_string());
    track.thumbnail = track.cover.clone();
  }
  app.lyrics.tvk_idle = false;
}

/// Karaoke that has just opened: `tvk-in` and the orbs start at `opened`.
fn karaoke_opened(app: &mut App, opened: Instant) {
  karaoke_motion(app);
  app.lyrics.tvk_motion = motion::TvkMotion::launched();
  app.lyrics.tvk_motion.open(opened);
}

/// Karaoke closed at `closed`: the screen stays displayed during `tvk-out`, the orbs frozen at the instant of closing.
fn karaoke_closed(app: &mut App, opened: Instant, closed: Instant) {
  karaoke_motion(app);
  // Motion disabled: the message closes the view without dating `tvk-out` at the real instant.
  app.update(Message::Lyrics(
    riff_app::lyrics::update::LyricsMessage::CloseTvk,
  ));
  app.lyrics.tvk_idle = false;
  app.lyrics.tvk_motion = motion::TvkMotion::launched();
  app.lyrics.tvk_motion.open(opened);
  app.lyrics.tvk_motion.close(closed);
}

/// Karaoke `pop` animation ("Pop" setting, speed of 900 ms of a blank Riff): the fourth line becomes active at
/// `t0 + start_ms`. The previous state is that of a playback that has already lit the third line; the real path (`animation_tick`)
/// then starts the transition.
fn karaoke_pop(app: &mut App, t0: Instant, start_ms: u64) {
  karaoke_motion(app);
  app.settings.visual.tvk.anim = riff_app::visuals::settings::TvkAnim::Pop;
  app.settings.visual.tvk.speed = 900;
  let start = t0 + Duration::from_millis(start_ms);
  let freq = [0; riff_app::visuals::viz::FREQ_BINS];
  app.playback.is_playing = false;
  app.playback.position = Duration::from_secs_f64(8.3);
  app.now = start - Duration::from_secs(3);
  app.animation_tick(app.now, &freq);
  app.now = start - Duration::from_secs(1);
  app.animation_tick(app.now, &freq);
  app.playback.is_playing = true;
  app.playback.position = Duration::from_secs_f64(12.0);
  app.now = start;
  app.animation_tick(start, &freq);
}

/// Computes the ambient background of the full-screen view, as the app does in the background.
fn settle_tvk(app: &mut App) {
  if app.tvk_bg_key(0).is_none() {
    return;
  }
  for job in app.take_blur_jobs() {
    // The four orbs and the vignette of the full-screen background.
    if job.key.ambient.is_some() {
      let done = riff_app::visuals::blur::compute(job.width, job.height, &job.pixels, &job.key);
      app.blur_ready(&job.key, done);
    }
  }
  app.sync_layers(std::time::Instant::now());
}

/// Fills the cover cache with the images the screen requests.
fn fill_covers(app: &mut App) {
  let mut keys = app.wanted_images();
  if let Some(url) = app.player.current.as_ref().and_then(|t| t.cover.clone()) {
    for size in [SIZE_ROW, SIZE_CARD, SIZE_HERO] {
      keys.push(ImageKey {
        url: url.clone(),
        size,
      });
    }
  }
  for key in keys {
    let decoded = gradient(&key);
    app.images.insert(key, decoded);
  }
}

fn out_dir() -> PathBuf {
  let dir = std::env::var_os("RIFF_SNAPSHOT_DIR").map_or_else(
    || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/ui-snapshots"),
    PathBuf::from,
  );
  fs::create_dir_all(&dir).expect("output directory");
  dir.canonicalize().expect("path of the output directory")
}

/// Renders a scene of the stage. The bench does not run the lyrics scrolling effect: in full screen, the active line is
/// brought to the center by a wheel scroll over the lyrics area, as the app would do.
fn render_scene(app: &mut App, name: &str, size: Size) {
  // Capture of the navigation scrolled down to the account button (`#settings-nav-account`).
  if name.ends_with("-settings-account-nav") {
    let scale = size.width / 1920.0;
    return render_with(app, name, size, move |sim| {
      sim.point_at(Point::new(570.0 * scale, 500.0 * scale));
      sim.simulate([iced::Event::Mouse(iced::mouse::Event::WheelScrolled {
        delta: iced::mouse::ScrollDelta::Pixels { x: 0.0, y: -2000.0 },
      })]);
    });
  }
  // 60e: the Theme page scrolled by one screen to show the mesh panel under "Mesh gradient brightness".
  if name.starts_with("60e") {
    let scale = size.width / 1920.0;
    return render_with(app, name, size, move |sim| {
      sim.point_at(Point::new(1070.0 * scale, 540.0 * scale));
      sim.simulate([iced::Event::Mouse(iced::mouse::Event::WheelScrolled {
        delta: iced::mouse::ScrollDelta::Pixels {
          x: 0.0,
          y: -riff_app::theme::tokens::settings::PAGE_SCROLL,
        },
      })]);
    });
  }
  if let Some(pages) = settings_page(name) {
    let scale = size.width / 1920.0;
    return render_with(app, name, size, move |sim| {
      sim.point_at(Point::new(1070.0 * scale, 540.0 * scale));
      sim.simulate([iced::Event::Mouse(iced::mouse::Event::WheelScrolled {
        delta: iced::mouse::ScrollDelta::Pixels {
          x: 0.0,
          y: -(pages as f32) * riff_app::theme::tokens::settings::PAGE_SCROLL,
        },
      })]);
    });
  }
  let state = &app.lyrics;
  let target = (state.tvk_open && state.active.is_some())
    .then(|| {
      let line = state.layout.boxes[state.active.unwrap_or(0)];
      riff_app::lyrics::layout::target_scroll(line, state.viewport)
    })
    .filter(|target| *target > 0.0);
  let Some(target) = target else {
    return render(app, name, size);
  };
  app.lyrics.offset = target;
  let scale = size.width / 1920.0;
  render_with(app, name, size, move |sim| {
    sim.point_at(Point::new(1192.0 * scale, 540.0 * scale));
    sim.simulate([iced::Event::Mouse(iced::mouse::Event::WheelScrolled {
      delta: iced::mouse::ScrollDelta::Pixels { x: 0.0, y: -target },
    })]);
  });
}

/// Number of page scrolls of a settings scene `NN<letter>-settings-<category>-pK` (K >= 2).
fn settings_page(name: &str) -> Option<u32> {
  // Animation scenes: the bench adds `-tNNN` to the name.
  let name = name
    .rsplit_once("-t")
    .filter(|(_, instant)| !instant.is_empty() && instant.bytes().all(|b| b.is_ascii_digit()))
    .map_or(name, |(head, _)| head);
  let rest = name.split_once('-')?.1.strip_prefix("settings-")?;
  let page = rest.rsplit_once("-p")?.1.parse::<u32>().ok()?;
  page.checked_sub(1).filter(|pages| *pages > 0)
}

/// Renders the view of `app` and writes `<name>.png` at the logical size `size`.
fn render(app: &mut App, name: &str, size: Size) {
  render_with(app, name, size, |_| {});
}

/// Like `render`, after playing `interact` on the simulator (click, input).
fn render_with(
  app: &mut App,
  name: &str,
  size: Size,
  interact: impl FnOnce(&mut Simulator<'_, Message>),
) {
  if std::env::var("RIFF_SNAPSHOT_ONLY").is_ok_and(|only| !name.starts_with(&only)) {
    return;
  }
  // A static screen is not the first instant of a change: the playback bar state built by `update` (track that
  // has just started or stopped) would animate its transitions at t = 0. The animation scenes set this state themselves.
  if !MOTION_RENDER.with(std::cell::Cell::get) {
    app.playbar_motion = Default::default();
  }
  fill_covers(app);
  settle_hero(app);
  settle_tvk(app);
  let scratch = temp::TempDir::new("ui-snapshots");
  let settings = Settings {
    default_font: fonts::UI,
    fonts: fonts::bytes(),
    ..Settings::default()
  };
  let theme = app.theme.theme.clone();
  let snapshot = {
    let mut simulator = Simulator::with_size(settings, size, app.view());
    interact(&mut simulator);
    simulator.snapshot(&theme).expect("capture")
  };
  // `matches_image` writes the PNG when the file does not exist; the name gets the backend suffix.
  assert!(
    snapshot
      .matches_image(scratch.join("shot.png"))
      .expect("PNG")
  );
  let written = fs::read_dir(&scratch)
    .expect("reading the temporary directory")
    .filter_map(Result::ok)
    .map(|entry| entry.path())
    .find(|path| path.extension().is_some_and(|ext| ext == "png"))
    .expect("PNG produit");
  let full = image::open(&written).expect("reading the PNG").into_rgba8();
  let reduced = image::imageops::resize(
    &full,
    size.width as u32,
    size.height as u32,
    FilterType::Lanczos3,
  );
  let target = out_dir().join(format!("{name}.png"));
  reduced.save(&target).expect("writing the PNG");
  println!("{}", target.display());
  // Playback bar: crop of the last 91 pixels of 1920x1080, as `12b` of `ui-reference`.
  if name.contains("-bar-") && size.height as u32 == 1080 {
    let bar = image::imageops::crop_imm(&reduced, 0, 989, reduced.width(), 91).to_image();
    let target = out_dir().join(format!("{name}-recadree.png"));
    bar.save(&target).expect("writing the crop");
    println!("{}", target.display());
  }
}

type Scene = (&'static str, fn(&mut App));

/// Home at launch, search field selected by a click, history open.
fn search_open(app: &mut App) {
  go(app, Screen::Home);
  nothing_playing(app);
  app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
  app.ui.search.history_open = true;
}

/// Scenes rendered after a click on the search pill: the field focus shows in the render.
fn search_scenes() -> Vec<Scene> {
  vec![
    // Capture `02-search-history`: five lines under the empty field.
    ("02c-search-history", search_open),
    // Pointer on the second line: delete cross visible.
    ("02d-search-history-hover", |app| {
      search_open(app);
      app.ui.search.hover = Some(1);
    }),
    // Empty history: `render` of `initSearchHistory` hides the panel. Not captured by `ui-reference`.
    ("02e-search-history-empty", |app| {
      search_open(app);
      app.data.search_history.clear();
    }),
    // Text entered: the history is filtered. Not captured by `ui-reference`.
    ("02f-search-history-filter", |app| {
      search_open(app);
      app.ui.search.input = "sacrifice".to_string();
    }),
    // Twelve lines shown at most (scrolling), artist verified, explicit title, missing thumbnails.
    ("02g-search-history-long", |app| {
      search_open(app);
      let mut list = search_history();
      let mut artist = entry("artist", "Daft Punk", "", Some(40));
      artist.extra.insert("verified".to_string(), true.into());
      let mut explicit = entry("track", "Say My Name", "Odesza", None);
      explicit.extra.insert("explicit".to_string(), true.into());
      list.extend([artist, explicit, entry("artist", "HOME", "", None)]);
      list.extend((0..14).map(|n| entry("query", &format!("recherche {n}"), "", Some(41 + n))));
      app.data.search_history = list;
    }),
  ]
}

/// Tracks "Recently played" of `04c-library-queue` of `ui-reference`: track, artist.
const SIDEBAR_RECENT: [(&str, &str); 12] = [
  ("Fentanyl", "Freeze Corleone"),
  ("température", "Mairo"),
  ("cherry blossoms", "mxlu"),
  ("Hooligan", "Rushy"),
  ("SAD", "Glizz"),
  ("J'SAVAIS", "Ikaz Boi"),
  ("Star Shopping", "Lil Peep"),
  ("Wallace Cleaver & Kingcsix - Intro", "Kingcsix"),
  ("xénon", "Wallace Cleaver"),
  ("JOURNAL DE QUÊTE (Interlude)", "Vald"),
  ("Daddy Issues", "The Neighbourhood"),
  ("Nuit blanche", "Laylow"),
];

fn sidebar_track(n: usize, title: &str, artist: &str) -> Track {
  Track {
    id: Some(format!("sidebar-{n}")),
    title: Some(title.to_string()),
    artist: Some(artist.to_string()),
    duration: Some(200.0),
    cover: Some(cover_url(100 + n)),
    thumbnail: Some(cover_url(100 + n)),
    url: Some(format!("https://exemple.invalid/sidebar-{n}")),
    platform: Some("ytmusic".to_string()),
    ..Track::default()
  }
}

fn sidebar_history(count: usize) -> Vec<Track> {
  SIDEBAR_RECENT
    .iter()
    .take(count)
    .enumerate()
    .map(|(n, (title, artist))| sidebar_track(n, title, artist))
    .collect()
}

/// Profile of captures 04: nothing playing, home in the center, 568 liked tracks, a "like" playlist
/// of 567 tracks, no pinned item nor album, history of twelve tracks, "My files" hidden
/// (`riff_show_local` set to `false`: the row is missing on `04b-library-albums`).
fn sidebar_capture(app: &mut App, tab: SidebarTab) {
  go(app, Screen::Home);
  nothing_playing(app);
  app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
  app.data.favorites = tracks(0..568);
  app.data.playlists = vec![playlist("pl-like", "like", 0..567)];
  app.data.saved_albums.clear();
  app.data.history = sidebar_history(SIDEBAR_RECENT.len());
  app.settings.show_local = false;
  app.update(Message::Ui(UiMessage::SidebarTab(tab)));
}

/// Library scene: `x`, `y` give the pointer position at the 1920 x 1080 scale.
type SidebarScene = (&'static str, fn(&mut App), Option<(f32, f32)>);

/// Captures 04a, 04b and 04c of `ui-reference`, then variants not captured (hover, pinned, empty, long title).
fn sidebar_scenes() -> Vec<SidebarScene> {
  vec![
    (
      "04a-library-playlists",
      |app| {
        sidebar_capture(app, SidebarTab::Playlists);
      },
      None,
    ),
    (
      "04b-library-albums",
      |app| {
        sidebar_capture(app, SidebarTab::Albums);
      },
      None,
    ),
    (
      "04c-library-queue",
      |app| {
        sidebar_capture(app, SidebarTab::Queue);
      },
      None,
    ),
    // Pointer on "like": background at 8%.
    (
      "04a2-library-playlists-hover",
      |app| {
        sidebar_capture(app, SidebarTab::Playlists);
      },
      Some((130.0, 281.0)),
    ),
    // Two pinned tracks (pin before the artist, cross on hover of the first), playlist open.
    (
      "04a3-library-playlists-epingles",
      |app| {
        sidebar_capture(app, SidebarTab::Playlists);
        app.data.sidebar_pinned_tracks = vec![
          sidebar_track(1, "température", "Mairo"),
          sidebar_track(
            2,
            "A very long track that exceeds the width of the sidebar",
            "An artist with a name as long as its track",
          ),
        ];
        app
          .data
          .playlists
          .push(playlist("pl-2", "Night road", 0..14));
        app.update(Message::Ui(UiMessage::OpenPlaylist("pl-2".to_string())));
        app.ui.sidebar_hover = Some(1);
      },
      Some((130.0, 281.0)),
    ),
    // Playlist with no name nor track: "Untitled", many rows, fade at the bottom.
    (
      "04a4-library-playlists-longue",
      |app| {
        sidebar_capture(app, SidebarTab::Playlists);
        app.data.playlists = (0..14)
          .map(|n| {
            playlist(
              &format!("pl-{n}"),
              &format!("Playlist {}", n + 1),
              0..(n + 3),
            )
          })
          .collect();
      },
      None,
    ),
    // Scrolled feed over 6 px: top fade in addition to the bottom one.
    (
      "04a5-library-playlists-defilee",
      |app| {
        sidebar_capture(app, SidebarTab::Playlists);
        app.data.playlists = (0..14)
          .map(|n| {
            playlist(
              &format!("pl-{n}"),
              &format!("Playlist {}", n + 1),
              0..(n + 3),
            )
          })
          .collect();
        app.ui.sidebar_scroll = 120.0;
      },
      None,
    ),
    // Saved albums and "My files" (blank Riff: `riff_show_local` absent).
    (
      "04b2-library-albums-enregistres",
      |app| {
        sidebar_capture(app, SidebarTab::Albums);
        app.settings.show_local = true;
        app.data.local_files = tracks(30..48);
        app.data.saved_albums = (0..6).map(album).collect();
      },
      None,
    ),
    // "My files" only, empty albums.
    (
      "04b3-library-albums-files",
      |app| {
        sidebar_capture(app, SidebarTab::Albums);
        app.settings.show_local = true;
        app.data.local_files = tracks(30..48);
      },
      None,
    ),
    // Pointer on an album.
    (
      "04b4-library-albums-hover",
      |app| {
        sidebar_capture(app, SidebarTab::Albums);
        app.settings.show_local = true;
        app.data.saved_albums = (0..6).map(album).collect();
      },
      Some((130.0, 281.0)),
    ),
    // Current track: "Now playing", "Next up" (cross on hover of the first) and "Recently played".
    (
      "04c2-library-queue-playback",
      |app| {
        sidebar_capture(app, SidebarTab::Queue);
        app.player.queue = tracks(0..8);
        app.player.index = Some(0);
        app.player.current = Some(track(0));
        app.ui.sidebar_hover = Some(3);
      },
      Some((130.0, 340.0)),
    ),
    // Queue and history empty.
    (
      "04c3-library-queue-empty",
      |app| {
        sidebar_capture(app, SidebarTab::Queue);
        app.data.history.clear();
      },
      None,
    ),
    // Pointer on a recent track.
    (
      "04c4-library-queue-hover",
      |app| {
        sidebar_capture(app, SidebarTab::Queue);
      },
      Some((130.0, 237.0)),
    ),
  ]
}

/// French labels of the two header buttons of "My files" (04e: the captured profile is partly in French;
/// partly; the texts of the empty list, created after the translation, stay in English there).
fn french_local() -> I18n {
  let dir = temp::TempDir::new("ui-snapshots-i18n-local");
  fs::write(
    dir.join("fr.json"),
    r#"{"Add files":"Ajouter des fichiers","Add folder":"Ajouter un dossier"}"#,
  )
  .expect("traduction");
  I18n::load("fr", &dir)
}

/// Profile of captures 04d and 04e: that of 04a (sidebar_capture), then the requested screen.
fn view_capture(app: &mut App, screen: Screen) {
  sidebar_capture(app, SidebarTab::Playlists);
  app.data.local_files.clear();
  app.i18n = std::sync::Arc::new(french_local());
  go(app, screen);
}

/// Local tracks of "My files": half without album, for the album row and the lone rows.
fn local_files(count: usize) -> Vec<Track> {
  tracks(30..30 + count)
}

/// Captures 04d and 04e of `ui-reference` (empty), then filled variants, hovers and edges.
fn view_scenes() -> Vec<SidebarScene> {
  vec![
    (
      "04d-view-albums",
      |app| view_capture(app, Screen::Albums),
      None,
    ),
    (
      "04e-my-files",
      |app| view_capture(app, Screen::Library),
      None,
    ),
    // Six saved albums: the grid fits on a single row of six columns.
    (
      "04d2-view-albums-remplie",
      |app| {
        view_capture(app, Screen::Albums);
        app.data.saved_albums = (0..6).map(album).collect();
      },
      None,
    ),
    // Fourteen albums: three rows, covers missing for the last one.
    (
      "04d3-view-albums-plusieurs-lines",
      |app| {
        view_capture(app, Screen::Albums);
        app.data.saved_albums = (0..14).map(album).collect();
        app.data.saved_albums[13].cover = None;
        app.data.saved_albums[12].title =
          Some("A very long album track that exceeds the card".to_string());
      },
      None,
    ),
    // Hover on the second card: 2 px lift.
    (
      "04d4-view-albums-hover",
      |app| {
        view_capture(app, Screen::Albums);
        app.data.saved_albums = (0..14).map(album).collect();
        app.ui.card_hover = Some((riff_app::ui::CardGrid::Saved, 1));
      },
      None,
    ),
    // Forty albums: the page overflows, the scrollbar takes its place and the columns tighten.
    (
      "04d5-view-albums-debordement",
      |app| {
        view_capture(app, Screen::Albums);
        app.data.saved_albums = (0..40).map(album).collect();
      },
      None,
    ),
    // Eighteen local tracks: album row, then the rows.
    (
      "04e2-my-files-remplie",
      |app| {
        view_capture(app, Screen::Library);
        app.data.local_files = local_files(18);
        app.update(Message::Ui(UiMessage::LocalQuery(String::new())));
      },
      None,
    ),
    // No track has an album: no album row.
    (
      "04e3-my-files-without-album",
      |app| {
        view_capture(app, Screen::Library);
        app.data.local_files = local_files(18)
          .into_iter()
          .map(|track| Track {
            album: None,
            ..track
          })
          .collect();
        app.update(Message::Ui(UiMessage::LocalQuery(String::new())));
      },
      None,
    ),
    // Search with no result: "Your library is empty..." from renderTracks.
    (
      "04e4-my-files-search-empty",
      |app| {
        view_capture(app, Screen::Library);
        app.data.local_files = local_files(18);
        app.update(Message::Ui(UiMessage::LocalQuery("zzz".to_string())));
      },
      None,
    ),
    // Pointer on "Add folder": 18 px radius, background at 8%.
    (
      "04e5-my-files-button-hover",
      |app| view_capture(app, Screen::Library),
      Some((1480.0, 138.0)),
    ),
    // Pointer on "Add files" of the empty list.
    (
      "04e6-my-files-hover-empty",
      |app| view_capture(app, Screen::Library),
      Some((858.0, 299.0)),
    ),
    // Hover on the first album card of the row.
    (
      "04e7-my-files-hover-album",
      |app| {
        view_capture(app, Screen::Library);
        app.data.local_files = local_files(18);
        app.update(Message::Ui(UiMessage::LocalQuery(String::new())));
        app.ui.card_hover = Some((riff_app::ui::CardGrid::Local, 0));
      },
      None,
    ),
  ]
}

/// First liked tracks of `05-liked-tracks` of `ui-reference`: track, artist, duration in seconds.
const LIKED_CAPTURE: [(&str, &str, f64); 13] = [
  (
    "SCOTT x MOHA LA SQUALE ( remix @elsanta315 )",
    "Albatrose",
    122.0,
  ),
  ("S5-E36 (Return Of The Mack)", "Next Up", 191.0),
  ("the hood dream", "808mystic", 225.0),
  ("Freestyle 2021", "Favé", 122.0),
  (
    "Backyard ) - remix",
    "LETO X TRAVIS SCOTT (Mozart capitaine Jackson ep1",
    112.0,
  ),
  ("Jrk19 (prod: has to be you)", "Positif", 104.0),
  ("GARE DU NORD", "YVNNIS", 192.0),
  ("JOURNAL DE QUÊTES", "LUTHER", 172.0),
  ("Céleste", "LuvResval", 277.0),
  ("Hyrule", "LuvResval", 189.0),
  ("Un Viano à Venise", "LuvResval", 189.0),
  ("Ballade nocturne III", "LuvResval", 205.0),
  ("AZNVR (une minute de musique)", "LuvResval", 240.0),
];

/// 568 liked tracks, the first thirteen of which are those of the capture.
fn liked_tracks() -> Vec<Track> {
  let mut all = tracks(0..568);
  for (n, (title, artist, duration)) in LIKED_CAPTURE.iter().enumerate() {
    all[n] = Track {
      id: Some(format!("liked-{n}")),
      title: Some((*title).to_string()),
      artist: Some((*artist).to_string()),
      album: None,
      duration: Some(*duration),
      cover: Some(cover_url(200 + n)),
      thumbnail: Some(cover_url(200 + n)),
      url: Some(format!("https://exemple.invalid/liked-{n}")),
      ..all[n].clone()
    };
  }
  all
}

/// Profile of capture 05: that of 04a, then "Liked tracks".
fn liked_capture(app: &mut App) {
  view_capture(app, Screen::Liked);
  app.data.favorites = liked_tracks();
  app.update(Message::Ui(UiMessage::FavoritesQuery(String::new())));
}

/// Capture 05 of `ui-reference`, then variants not captured (hover, empty, playing, search, pinned).
fn liked_scenes() -> Vec<SidebarScene> {
  vec![
    ("05-liked-tracks", liked_capture, None),
    // Hover on the third line: hover background, actions visible.
    (
      "05b-liked-tracks-hover",
      |app| {
        liked_capture(app);
        app.ui.row_hover = Some((riff_app::ui::ListId::Favorites, 2));
      },
      None,
    ),
    // No favourite: "No favourites yet...".
    (
      "05c-liked-tracks-empty",
      |app| {
        liked_capture(app);
        app.data.favorites.clear();
        app.update(Message::Ui(UiMessage::FavoritesQuery(String::new())));
      },
      None,
    ),
    // The third line is playing.
    (
      "05d-liked-tracks-playing",
      |app| {
        liked_capture(app);
        app.player.current = Some(app.data.favorites[2].clone());
        app.player.queue = app.data.favorites[..13].to_vec();
        app.player.index = Some(2);
        app.playback = Playback {
          position: Duration::from_secs(60),
          duration: Some(Duration::from_secs(225)),
          is_playing: true,
          ..Playback::default()
        };
      },
      None,
    ),
    // Search "luv": the four tracks of LuvResval.
    (
      "05e-liked-tracks-search",
      |app| {
        liked_capture(app);
        app.update(Message::Ui(UiMessage::FavoritesQuery("luv".to_string())));
      },
      None,
    ),
    // Search with no result: the same empty message as the empty list.
    (
      "05f-liked-tracks-search-empty",
      |app| {
        liked_capture(app);
        app.update(Message::Ui(UiMessage::FavoritesQuery("zzz".to_string())));
      },
      None,
    ),
    // Fourth track pinned: it goes to the top of the list.
    (
      "05g-liked-tracks-pinned",
      |app| {
        liked_capture(app);
        let id = app.data.favorites[3].canonical_id(&app.data.platform);
        app
          .data
          .pinned_tracks
          .insert("favorites".to_string(), serde_json::json!([id]));
        app.update(Message::Ui(UiMessage::FavoritesQuery(String::new())));
      },
      None,
    ),
  ]
}

/// Tracks of "Random Access Memories" of `08-album`: track, artist, duration in seconds.
const RAM_TRACKS: [(&str, &str, f64); 13] = [
  ("Give Life Back to Music", "Daft Punk", 274.0),
  ("The Game of Love", "Daft Punk", 322.0),
  ("Giorgio by Moroder", "Daft Punk", 545.0),
  ("Within", "Daft Punk", 229.0),
  ("Instant Crush", "Daft Punk & Julian Casablancas", 338.0),
  (
    "Lose Yourself to Dance",
    "Daft Punk & Pharrell Williams",
    354.0,
  ),
  ("Touch", "Daft Punk & Paul Williams", 499.0),
  (
    "Get Lucky",
    "Daft Punk, Pharrell Williams & Nile Rodgers",
    370.0,
  ),
  ("Beyond", "Daft Punk", 290.0),
  ("Motherboard", "Daft Punk", 342.0),
  ("Fragments of Time", "Daft Punk & Todd Edwards", 280.0),
  ("Doin' it Right", "Daft Punk & Panda Bear", 251.0),
  ("Contact", "Daft Punk", 381.0),
];

/// Response of `/api/albums/tracks` for the album of `08-album` (`no`: track number, `app.js:9707`).
fn ram_reply() -> serde_json::Value {
  let tracks: Vec<_> = RAM_TRACKS
    .iter()
    .enumerate()
    .map(|(n, (title, artist, duration))| {
      serde_json::json!({ "title": title, "artist": artist, "duration": duration, "no": n + 1 })
    })
    .collect();
  serde_json::json!({
    "success": true,
    "album": { "artist": "Daft Punk", "year": "2013" },
    "tracks": tracks,
  })
}

/// Album opened from a card of the search "daft punk" (card "Random Access Memories" of `03c`), nothing
/// playing, right panel open: the state of captures 08. `reply` set to `false` leaves the loading in progress.
fn open_album(app: &mut App, reply: bool) {
  nothing_playing(app);
  app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
  app.ui.search.input = "daft punk".to_string();
  app.ui.search.query = "daft punk".to_string();
  let album = result_albums().remove(1);
  app.update(Message::Ui(UiMessage::OpenAlbum(Box::new(album))));
  if reply {
    let run = app.ui.album.run;
    app.update(Message::Ui(UiMessage::Reply(
      ReplyTag::AlbumTracks { run },
      Ok(ram_reply()),
    )));
  }
}

/// Album open, fifth track playing (the track whose bars replace the number).
fn open_album_playing(app: &mut App) {
  open_album(app, true);
  app.player.current = Some(app.ui.album.tracks[4].clone());
  app.player.queue = app.ui.album.tracks.clone();
  app.player.index = Some(4);
}

/// Background of the captures of the Audio window: album open, fifth track playing, right panel open.
/// Dialog "Rename track" (`button::filled` "Save" and `text_button` "Cancel"); the view is built once so that the
/// generic buttons exist (`motion::button_key`).
fn rename_dialog(app: &mut App) {
  open_album_playing(app);
  app.ui.modal = Some(Modal::Rename {
    track: Box::new(track(0)),
    title: "bipolar".to_string(),
    artist: "diedlonely".to_string(),
  });
  drop(app.view());
}

fn audio_open(app: &mut App, tab: AudioTab) {
  open_album_playing(app);
  app.playback.is_playing = true;
  app.ui.modal = Some(Modal::Audio);
  app.ui.audio.tab = tab;
}

/// First tracks of the "like" playlist of `07-playlist-detail` of `ui-reference`: track, artist, duration in seconds.
const PLAYLIST_CAPTURE: [(&str, &str, f64); 8] = [
  ("bipolar", "diedlonely", 133.0),
  ("Fentanyl", "Freeze Corleone", 225.0),
  (
    "Asleep in space (SLOWED + REVERB + RAIN) Zachariehs",
    "dexghxst",
    278.0,
  ),
  (
    "All For Nothing (Slowed to Perfection)",
    "zachariehs",
    252.0,
  ),
  ("Don't Like.1 (Guitar Remix)", "dinoa1", 282.0),
  ("Cotton Club Freestyle (Remix)", "Josman", 71.0),
  ("LV Dans Le BOLT", "Hologram Lo'", 182.0),
  ("Goth Bitch", "1nonly", 137.0),
];

/// 567 tracks, the first eight of which are those of the capture; the total duration is 1683:14 as on the capture.
fn playlist_capture_tracks() -> Vec<Track> {
  let mut all: Vec<Track> = (0..567)
    .map(|n| Track {
      id: Some(format!("like-{n}")),
      duration: Some(123.0 + (n * 17 % 110) as f64),
      cover: Some(cover_url(300 + n)),
      thumbnail: Some(cover_url(300 + n)),
      url: Some(format!("https://exemple.invalid/like-{n}")),
      ..track(n)
    })
    .collect();
  for (n, (title, artist, duration)) in PLAYLIST_CAPTURE.iter().enumerate() {
    all[n].title = Some((*title).to_string());
    all[n].artist = Some((*artist).to_string());
    all[n].album = None;
    all[n].duration = Some(*duration);
  }
  let others: f64 = all[..566].iter().filter_map(|t| t.duration).sum();
  all[566].duration = Some(1683.0 * 60.0 + 14.0 - others);
  all
}

/// French labels of the captured profile: `Play`, `Download all` and `Export as JSON` are translated on 07, not the rest of the detail.
fn french_playlist() -> I18n {
  let dir = temp::TempDir::new("ui-snapshots-i18n-playlist");
  fs::write(
    dir.join("fr.json"),
    r#"{"Play":"Jouer","Download all":"Téléchargez tout","Export as JSON":"Exporter au format JSON","Playlists":"Listes de lecture","Queue":"File d'attente"}"#,
  )
  .expect("traduction");
  I18n::load("fr", &dir)
}

/// Profile of capture 07: that of 04a, then the "like" playlist of 567 tracks opened.
fn playlist_capture(app: &mut App) {
  sidebar_capture(app, SidebarTab::Playlists);
  app.i18n = std::sync::Arc::new(french_playlist());
  app.data.playlists = vec![Playlist {
    tracks: playlist_capture_tracks(),
    ..playlist("pl-like", "like", 0..0)
  }];
  app.update(Message::Ui(UiMessage::OpenPlaylist("pl-like".to_string())));
}

/// Playlist detail scenes 07b to 07i: hover, empty, search, playback, sort menu, description, no cover.
fn playlist_scenes() -> Vec<Scene> {
  vec![
    // Pointer on the third line: hover background, favorite button visible.
    ("07b-playlist-detail-hover", |app| {
      playlist_capture(app);
      app.ui.row_hover = Some((ListId::Playlist, 2));
    }),
    // Playlist with no track: "This playlist is empty", count at 0, fallback cover.
    ("07c-playlist-detail-empty", |app| {
      playlist_capture(app);
      app.data.playlists[0].tracks.clear();
      app.update(Message::Ui(UiMessage::PlaylistQuery(String::new())));
    }),
    // Search "zach": the tracks whose title or artist contains it, and "3 of 567 tracks".
    ("07d-playlist-detail-search", |app| {
      playlist_capture(app);
      app.update(Message::Ui(UiMessage::PlaylistQuery("zach".to_string())));
    }),
    // Search with no result: the same empty message.
    ("07e-playlist-detail-search-empty", |app| {
      playlist_capture(app);
      app.update(Message::Ui(UiMessage::PlaylistQuery("zzz".to_string())));
    }),
    // The third line is playing (animated bars, title in `primary`).
    ("07f-playlist-detail-playing", |app| {
      playlist_capture(app);
      let tracks = app.data.playlists[0].tracks.clone();
      app.player.current = Some(tracks[2].clone());
      app.player.queue = tracks[..13].to_vec();
      app.player.index = Some(2);
      app.playback = Playback {
        position: Duration::from_secs(60),
        duration: Some(Duration::from_secs(278)),
        is_playing: true,
        ..Playback::default()
      };
    }),
    // Sort menu open: three options, the current one in `primary`.
    ("07g-playlist-detail-menu-sort", |app| {
      playlist_capture(app);
      app.ui.playlist_sort_open = true;
    }),
    // Description set and sort by date added: trigger label and chosen option.
    ("07h-playlist-detail-description", |app| {
      playlist_capture(app);
      app.data.playlists[0].description =
        Some("My night sounds, to listen to on repeat".to_string());
      app.data.playlist_sort = riff_app::user_data::SortMode::AddedDesc;
      app.ui.playlist_sort_open = true;
    }),
    // No cover: music note icon on `surface-container-high`, no halo.
    ("07i-playlist-detail-no-cover", |app| {
      playlist_capture(app);
      for track in &mut app.data.playlists[0].tracks {
        track.cover = None;
        track.thumbnail = None;
      }
      app.update(Message::Ui(UiMessage::PlaylistQuery(String::new())));
    }),
  ]
}

/// Popular tracks of `09-artist` of `ui-reference`: track, duration in seconds. The first four are visible
/// on the capture, the following ones complete "Show all".
const ARTIST_CAPTURE: [(&str, f64); 8] = [
  ("Instant Crush (feat. Julian Casablancas)", 337.0),
  (
    "Get Lucky (Radio Edit - feat. Pharrell Williams and Nile Rodgers)",
    248.0,
  ),
  ("Veridis Quo", 345.0),
  ("One More Time", 320.0),
  ("Around the World", 429.0),
  ("Harder, Better, Faster, Stronger", 224.0),
  ("Digital Love", 301.0),
  ("Lose Yourself to Dance", 353.0),
];

fn artist_tracks(count: usize) -> Vec<Track> {
  ARTIST_CAPTURE
    .iter()
    .take(count)
    .enumerate()
    .map(|(n, (title, duration))| Track {
      id: Some(format!("artist-{n}")),
      title: Some((*title).to_string()),
      artist: Some("Daft Punk".to_string()),
      album: None,
      duration: Some(*duration),
      cover: Some(cover_url(300 + n)),
      thumbnail: Some(cover_url(300 + n)),
      url: Some(format!("https://exemple.invalid/artist-{n}")),
      platform: Some("ytmusic".to_string()),
      ..Track::default()
    })
    .collect()
}

fn artist_albums() -> Vec<SavedAlbum> {
  [
    ("Random Access Memories", "2013"),
    ("Discovery", "2001"),
    ("Homework", "1997"),
    ("Human After All", "2005"),
    ("Alive 2007", "2007"),
    ("TRON: Legacy", "2010"),
    ("Musique Vol. 1", "2006"),
    ("Alive 1997", "2001"),
  ]
  .iter()
  .enumerate()
  .map(|(n, (title, year))| SavedAlbum {
    id: Some(format!("artist-album-{n}")),
    title: Some((*title).to_string()),
    artist: Some("Daft Punk".to_string()),
    cover: Some(cover_url(320 + n)),
    year: Some((*year).to_string()),
    ..SavedAlbum::default()
  })
  .collect()
}

/// French labels of capture 09: "Tracks" becomes "Pistes" and "Bio" "Biographie" (translation cache of the
/// captured profile); "Follow", "Block", "Popular Songs" and "Show all" stay in English.
fn french_artist() -> I18n {
  let dir = temp::TempDir::new("ui-snapshots-i18n-artist");
  fs::write(
    dir.join("fr.json"),
    r#"{"Tracks":"Pistes","Bio":"Biographie"}"#,
  )
  .expect("traduction");
  I18n::load("fr", &dir)
}

/// Capture 09 of `ui-reference`: profile of 04a, search "daft punk" in the bar, Daft Punk page open
/// from the album (nothing playing, banner, five popular tracks of eight in total, eight albums).
fn artist_capture(app: &mut App) {
  sidebar_capture(app, SidebarTab::Playlists);
  app.i18n = std::sync::Arc::new(french_artist());
  app.ui.search.input = "daft punk".to_string();
  app.ui.search.query = "daft punk".to_string();
  app.ui.search.icon_cover = Some(cover_url(60));
  app.ui.artist = ArtistView {
    name: "Daft Punk".to_string(),
    tracks: artist_tracks(8),
    albums: artist_albums(),
    bio: "Daft Punk est un duo de musique électronique français.".to_string(),
    banner: Some(cover_url(299)),
    avatar: Some(cover_url(299)),
    fans_line: "6,501,975 monthly listeners".to_string(),
    fans: 6_501_975.0,
    verified: true,
    ..ArtistView::default()
  };
  go(app, Screen::Artist);
}

/// Capture 09 with the third line playing.
fn artist_playing(app: &mut App) {
  artist_capture(app);
  app.player.current = Some(app.ui.artist.tracks[2].clone());
  app.player.queue = app.ui.artist.tracks[..5].to_vec();
  app.player.index = Some(2);
  app.playback = Playback {
    position: Duration::from_secs(60),
    duration: Some(Duration::from_secs(345)),
    is_playing: true,
    ..Playback::default()
  };
}

/// Capture 14: artist page, "Instant Crush" playing, menu open where the capture places it.
fn context_menu_artist(app: &mut App) {
  artist_capture(app);
  app.player.current = Some(app.ui.artist.tracks[0].clone());
  app.player.queue = app.ui.artist.tracks[..5].to_vec();
  app.player.index = Some(0);
  app.playback = Playback {
    position: Duration::from_secs(60),
    duration: Some(Duration::from_secs(337)),
    is_playing: true,
    ..Playback::default()
  };
  app.ui.row_hover = Some((ListId::Artist, 0));
  app.update(Message::Ui(UiMessage::RowMenu(
    ListId::Artist,
    0,
    Point::new(475.0, 386.0),
  )));
}

/// Capture 14b: Liked tracks, nothing playing, menu on the third line.
fn context_menu_liked(app: &mut App) {
  liked_capture(app);
  nothing_playing(app);
  app.update(Message::Ui(UiMessage::RowMenu(
    ListId::Favorites,
    2,
    Point::new(574.0, 330.0),
  )));
}

/// Center of the `index` entry of the menu of 14b (42 px CSS step, 9 px CSS separator and 2 px gap before the
/// blocking entries), in screen pixels.
fn context_menu_item_center(index: usize, after_divider: bool) -> (f32, f32) {
  use riff_app::theme::tokens::{context_menu as m, css};
  let divider = if after_divider {
    m::DIVIDER_HEIGHT + 2.0 * m::DIVIDER_MARGIN_Y + m::GAP
  } else {
    0.0
  };
  (
    574.0 + 100.0,
    330.0 + m::PADDING + index as f32 * (m::ITEM_HEIGHT + m::GAP) + divider + css(20.0),
  )
}

/// Variants of 14 that place the pointer: hover of an entry, window edges.
fn context_menu_scenes() -> Vec<SidebarScene> {
  vec![
    // Pointer on "Share link" (sixth entry).
    (
      "14c-context-menu-track-hover",
      context_menu_liked,
      Some(context_menu_item_center(5, false)),
    ),
    // Pointer on "Block track": red hover of the `danger` entries.
    (
      "14d-context-menu-track-hover-danger",
      context_menu_liked,
      Some(context_menu_item_center(9, true)),
    ),
    // Menu open near the right edge: it opens to the left of the pointer.
    (
      "14e-context-menu-track-right-edge",
      |app| {
        liked_capture(app);
        app.update(Message::Ui(UiMessage::RowMenu(
          ListId::Favorites,
          2,
          Point::new(1850.0, 330.0),
        )));
      },
      None,
    ),
    // Menu open near the bottom edge: it opens above the pointer.
    (
      "14f-context-menu-track-bottom-edge",
      |app| {
        liked_capture(app);
        app.update(Message::Ui(UiMessage::RowMenu(
          ListId::Favorites,
          2,
          Point::new(574.0, 900.0),
        )));
      },
      None,
    ),
    // Playlist detail: separator before "Remove from playlist", which is `danger`.
    (
      "14g-context-menu-track-playlist",
      |app| {
        playlist_capture(app);
        app.update(Message::Ui(UiMessage::RowMenu(
          ListId::Playlist,
          2,
          Point::new(574.0, 330.0),
        )));
      },
      None,
    ),
    // Right click on the track of the playback bar (`CurrentMenu`): the menu opens above the pointer.
    (
      "14h-context-menu-track-bar",
      |app| {
        app.update(Message::Ui(UiMessage::CurrentMenu(Point::new(
          110.0, 1030.0,
        ))));
      },
      None,
    ),
  ]
}

/// First tracks of the history of `10-history` of `ui-reference`: track, artist, duration in seconds,
/// explicit chip.
const HISTORY_CAPTURE: [(&str, &str, f64, bool); 13] = [
  ("Fentanyl", "Freeze Corleone", 225.0, false),
  ("température", "Mairo", 208.0, false),
  ("cherry blossoms", "mxlu", 129.0, false),
  ("Hooligan", "Rushy", 162.0, false),
  ("SAD", "Glizz", 140.0, true),
  ("J'SAVAIS", "Ikaz Boi", 137.0, false),
  ("Star Shopping", "Lil Peep", 141.0, true),
  (
    "Wallace Cleaver & 1PLIKÉ140 - Aidez-moi/Aimez-moi [kingcsix remix]",
    "Kingcsix",
    171.0,
    false,
  ),
  ("xénon", "Wallace Cleaver", 218.0, false),
  ("JOURNAL DE QUÊTES", "LUTHER", 172.0, false),
  ("8am in London", "DC3", 183.0, false),
  ("S5-E36 (Return Of The Mack)", "Next Up", 191.0, true),
  ("the hood dream", "808mystic", 225.0, false),
];

/// Forty tracks played, the first thirteen of which are those of the capture.
fn history_tracks() -> Vec<Track> {
  let mut all = tracks(0..40);
  for (n, (title, artist, duration, explicit)) in HISTORY_CAPTURE.iter().enumerate() {
    let mut track = Track {
      id: Some(format!("history-{n}")),
      title: Some((*title).to_string()),
      artist: Some((*artist).to_string()),
      album: None,
      duration: Some(*duration),
      cover: Some(cover_url(300 + n)),
      thumbnail: Some(cover_url(300 + n)),
      url: Some(format!("https://exemple.invalid/history-{n}")),
      ..all[n].clone()
    };
    if *explicit {
      track
        .extra
        .insert("isExplicit".to_string(), serde_json::json!(true));
    }
    all[n] = track;
  }
  all
}

/// Profile of capture 10: that of 04a, then "History".
fn history_capture(app: &mut App) {
  view_capture(app, Screen::History);
  app.data.history = history_tracks();
}

/// Profile of capture 11a: that of 04a (nothing playing), "Playback queue" open, empty queue.
fn queue_capture(app: &mut App) {
  view_capture(app, Screen::Queue);
  nothing_playing(app);
}

/// Queue of 13 tracks (those of the history of 10) for the states of the view not captured.
fn queue_filled(app: &mut App) {
  queue_capture(app);
  app.player.queue = history_tracks()[..13].to_vec();
}

/// Profile of capture 11b: Daft Punk page, first track playing, panel open on "Queue".
fn queue_panel_capture(app: &mut App) {
  artist_capture(app);
  app.settings.side_panel = riff_app::ui::SidePanel::Closed;
  let queue = artist_tracks(8);
  app.player.current = Some(queue[0].clone());
  app.player.queue = queue;
  app.player.index = Some(0);
  app.playback = Playback {
    position: Duration::from_secs(60),
    duration: Some(Duration::from_secs(320)),
    is_playing: true,
    ..Playback::default()
  };
  app.ui.queue_panel.open = true;
  app.ui.queue_panel.tab = riff_app::ui::QueueTab::Queue;
}

fn scenes() -> Vec<Scene> {
  vec![
    // Home at launch, nothing playing (captures 01).
    ("01-home", |app| {
      go(app, Screen::Home);
      nothing_playing(app);
      app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
    }),
    // Home while a track plays (captures 01b).
    ("01b-home-playback", |app| {
      go(app, Screen::Home);
      app.lyrics.lyrics = None;
      app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
    }),
    // First load: no wave, no mix, no trends in cache. Not captured by `ui-reference`.
    ("01c-home-loading", |app| {
      go(app, Screen::Home);
      nothing_playing(app);
      app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
      app.ui.home.wave.clear();
      app.ui.home.trending.clear();
      app.ui.home.wave_loading = true;
      app.ui.home.trending_loading = true;
      app.ui.home.mixes_busy = true;
      app.ui.home.mixes_planned = 5;
      app.data.daily_mixes = Some(DailyMixes::default());
    }),
    // Blank Riff: no data, import box visible. Not captured by `ui-reference`.
    ("01d-home-blank", |app| {
      go(app, Screen::Home);
      nothing_playing(app);
      app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
      app.data.favorites.clear();
      app.data.history.clear();
      app.data.playlists.clear();
      app.data.daily_mixes = None;
      app.ui.home.wave.clear();
      app.ui.home.trending.clear();
    }),
    // Pointer on a card of "For you" (2 px lift): `08a-card-hover` does not exist for home.
    ("01e-home-card-hover", |app| {
      go(app, Screen::Home);
      nothing_playing(app);
      app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
      app.ui.home.hover = Some((HomeRow::Made, 2));
    }),
    // Pointer on a tile of "Home".
    ("01f-home-hover-tile", |app| {
      go(app, Screen::Home);
      nothing_playing(app);
      app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
      app.ui.home.hover = Some((HomeRow::Quick, 1));
    }),
    // Overflowing rows: right fade of `fade_strip` (gradient angle).
    ("01g-home-fade-row", |app| {
      go(app, Screen::Home);
      nothing_playing(app);
      app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
    }),
    // "My files" playing, bench data (the empty captures are 04e).
    ("04e8-my-files-playing", |app| go(app, Screen::Library)),
    ("04-liked-tracks", |app| go(app, Screen::Liked)),
    ("05-playlists", |app| go(app, Screen::Playlists)),
    // Anchor 07: playlist detail scenes (07*) to insert right below this line.
    ("07-playlist-detail", playlist_capture),
    // Anchor 11: queue scenes, view and panel (11*) to insert right below this line.
    ("11a-queue", queue_capture),
    // Floating panel open on the Daft Punk page (capture 11b).
    ("11b-queue-panel", queue_panel_capture),
    // Queue of 13 tracks, nothing playing. Not captured by `ui-reference`.
    ("11c-queue-list", queue_filled),
    // Hover on the third line: hover background and remove button. Not captured.
    ("11d-queue-hover", |app| {
      queue_filled(app);
      app.ui.row_hover = Some((riff_app::ui::ListId::Queue, 2));
    }),
    // The third line is playing. Not captured.
    ("11e-queue-playing", |app| {
      queue_filled(app);
      app.player.current = Some(app.player.queue[2].clone());
      app.player.index = Some(2);
      app.playback = Playback {
        position: Duration::from_secs(60),
        duration: Some(Duration::from_secs(129)),
        is_playing: true,
        ..Playback::default()
      };
    }),
    // Panel open, nothing playing: "Nothing is playing". Not captured.
    ("11f-panel-no-playback", |app| {
      queue_capture(app);
      app.ui.queue_panel.open = true;
    }),
    // Last track of the queue playing: "Nothing queued next". Not captured.
    ("11g-panel-end-of-queue", |app| {
      queue_panel_capture(app);
      app.player.index = Some(7);
      app.player.current = Some(app.player.queue[7].clone());
    }),
    // "Recently played" tab with the history. Not captured (`ui-reference`, section "Not captured").
    ("11h-panel-recently-played", |app| {
      queue_panel_capture(app);
      app.data.history = history_tracks();
      app.ui.queue_panel.tab = riff_app::ui::QueueTab::Recent;
    }),
    // "Recently played" tab without history: "Nothing played yet". Not captured.
    ("11i-panel-recently-empty", |app| {
      queue_panel_capture(app);
      app.data.history.clear();
      app.ui.queue_panel.tab = riff_app::ui::QueueTab::Recent;
    }),
    // Anchor 08: album scenes (08*) to insert right below this line.
    // Capture `08-album`: Random Access Memories, 13 tracks, save button hidden (`riff_show_albums` at 0).
    ("08-album", |app| open_album(app, true)),
    // Pointer on the third line: `surface-container-high` background and favorite button. Not captured.
    ("08b-album-hover-line", |app| {
      open_album(app, true);
      app.ui.row_hover = Some((ListId::Album, 2));
    }),
    // `riff_show_albums` at 1, album not yet saved: empty heart after the details. Not captured.
    ("08c-album-save", |app| {
      open_album(app, true);
      app.settings.show_albums = true;
    }),
    // Album saved: filled heart. Not captured.
    ("08d-album-saved", |app| {
      open_album(app, true);
      app.settings.show_albums = true;
      let album = app.ui.album.album.clone();
      app.data.saved_albums.insert(0, album);
    }),
    // A track of the album playing: bars and `primary` title. Not captured.
    ("08e-album-playback", open_album_playing),
    // Tracks requested from the server, not there yet: `.g-spinner` under the cover. Not captured.
    ("08f-album-loading", |app| open_album(app, false)),
    // The server answers without tracks: `Failed to load album` in error color. Not captured.
    ("08g-album-error", |app| {
      open_album(app, false);
      let run = app.ui.album.run;
      app.update(Message::Ui(UiMessage::Reply(
        ReplyTag::AlbumTracks { run },
        Ok(serde_json::json!({ "success": false, "error": "Failed to load album tracks" })),
      )));
    }),
    // Local album without cover: `surface-container` flat fill in place of the image, no blurred background. Not captured.
    ("08h-album-local-no-cover", |app| {
      nothing_playing(app);
      app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
      app.data.local_files = (0..5)
        .map(|n| Track {
          album: Some("Demos 2024".to_string()),
          cover: None,
          thumbnail: None,
          ..track(30 + n)
        })
        .collect();
      app.update(Message::Ui(UiMessage::OpenLocalAlbum(
        "Demos 2024".to_string(),
      )));
    }),
    // Unrated daily mix: 2 x 2 mosaic, artists in plain text, "Do you like these tracks?" badge. Not captured.
    ("08i-album-mix-daily", |app| {
      nothing_playing(app);
      app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
      app.update(Message::Ui(UiMessage::OpenMix(0)));
    }),
    // Mix already rated: the badge disappears. Not captured.
    ("08j-album-mix-note", |app| {
      nothing_playing(app);
      app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
      app.update(Message::Ui(UiMessage::OpenMix(0)));
      app.update(Message::Ui(UiMessage::RateMix(true)));
    }),
    // Long track and artists: the track runs on three lines, the artists on new lines. Not captured.
    ("08k-album-track-long", |app| {
      open_album(app, true);
      app.ui.album.album.title = Some(
        "Random Access Memories (Drumless Edition) (Deluxe Anniversary Collector Box Set)"
          .to_string(),
      );
      app.ui.album.album.artist =
        Some("Daft Punk, Pharrell Williams, Nile Rodgers & Julian Casablancas".to_string());
    }),
    ("13a-lyrics-panel", |app| {
      go(app, Screen::Home);
      app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
    }),
    // Anchor 09: artist page scenes (09*) to insert right below this line.
    ("09-artist", artist_capture),
    // Pointer on the second line: hover background, "..." button unchanged.
    ("09b-artist-hover-track", |app| {
      artist_capture(app);
      app.ui.row_hover = Some((ListId::Artist, 1));
    }),
    // Albums tab: not captured by `ui-reference` (INDEX.md, "Not captured"), rendered from styles.css.
    ("09c-artist-tab-albums", |app| {
      artist_capture(app);
      app.ui.artist.tab = ArtistTab::Albums;
    }),
    // Albums tab, pointer on the third card: 2 px lift.
    ("09d-artist-albums-card-hover", |app| {
      artist_capture(app);
      app.ui.artist.tab = ArtistTab::Albums;
      app.ui.card_hover = Some((CardGrid::Artist, 2));
    }),
    // Third track playing: `primary` title, `surface-container-high` background.
    ("09e-artist-playing", artist_playing),
    // Expected server response: loader, tabs hidden, no listener.
    ("09f-artist-loading", |app| {
      artist_capture(app);
      let view = &mut app.ui.artist;
      *view = ArtistView {
        name: view.name.clone(),
        loading: true,
        ..ArtistView::default()
      };
    }),
    // `/api/artist` failure: "No tracks found for this artist.", without banner.
    ("09g-artist-error", |app| {
      artist_capture(app);
      let view = &mut app.ui.artist;
      *view = ArtistView {
        name: view.name.clone(),
        failed: true,
        ..ArtistView::default()
      };
    }),
    // No banner or avatar: `primary-container` to `surface` background.
    ("09h-artist-no-image", |app| {
      artist_capture(app);
      app.ui.artist.banner = None;
      app.ui.artist.avatar = None;
    }),
    // "Show all" open: the eight tracks and "Show less".
    ("09i-artist-all-show", |app| {
      artist_capture(app);
      app.ui.artist.expanded = true;
    }),
    // Followed and blocked artist: "Following" in `primary`; the block shows in the "..." menu.
    ("09j-artist-followed-blocked", |app| {
      artist_capture(app);
      let name = app.ui.artist.name.clone();
      app.data.toggle_follow(&name, None, None);
      app.data.toggle_block_artist(&name);
    }),
    // Artist without album, biography or check, four tracks: no tabs, no "Show all".
    ("09k-artist-no-albums", |app| {
      artist_capture(app);
      let view = &mut app.ui.artist;
      view.albums.clear();
      view.bio.clear();
      view.verified = false;
      view.tracks.truncate(4);
    }),
    // Follow and Block buttons without `riff_highlight_buttons`: Follow takes the style of the other pills.
    ("09l-artist-no-colored-button", |app| {
      artist_capture(app);
      app.settings.highlight_buttons = false;
    }),
    // Anchor 15: karaoke full-screen playback scenes (15*) to insert right below this line.
    ("15-lyrics-fullscreen", |app| {
      karaoke_capture(app, Some(karaoke_lrc()))
    }),
    // Mouse moved: the top-right corner buttons are visible (`tv-idle` absent), title at full opacity.
    ("15b-lyrics-fullscreen-controls", |app| {
      karaoke_capture(app, Some(karaoke_lrc()));
      app.lyrics.tvk_idle = false;
    }),
    // Playback paused: 56 px button, radius 28.
    ("15c-lyrics-fullscreen-pause", |app| {
      karaoke_capture(app, Some(karaoke_lrc()));
      app.playback.is_playing = false;
    }),
    // Lyrics without timing: no active line, all at rest opacity.
    ("15d-lyrics-fullscreen-unsynced", |app| {
      let plain = (1..=6)
        .map(|n| format!("Bench line number {n}"))
        .collect::<Vec<_>>()
        .join("\n");
      karaoke_capture(app, Some(plain));
    }),
    // Without lyrics: `tv-nolyrics`, centered column, cover of 36vh, bars.
    ("15e-fullscreen-without-lyrics", |app| {
      karaoke_capture(app, None)
    }),
    // Lyrics loading: same view as without lyrics.
    ("15f-fullscreen-loading", |app| {
      karaoke_capture(app, None);
      app.lyrics.loading = true;
    }),
    // Cover mode (`#btn-tvk-cover-mode`): cover of 48vh.
    ("15g-fullscreen-mode-cover", |app| {
      karaoke_capture(app, Some(karaoke_lrc()));
      app.settings.visual.tvk_cover_mode = true;
    }),
    // Anchor 14: track context menu scenes (14*) to insert right below this line.
    // Context menu opened from the artist page, one track playing (capture 14).
    ("14-context-menu-track", context_menu_artist),
    // Context menu opened from Liked tracks, nothing playing (capture 14b).
    ("14b-context-menu-track-liked", context_menu_liked),
    // Anchor 10: history scenes (10*) to insert right below this line.
    ("10-history", history_capture),
    // Hover on the third line: hover background, actions visible.
    ("10b-history-hover", |app| {
      history_capture(app);
      app.ui.row_hover = Some((riff_app::ui::ListId::History, 2));
    }),
    // Empty history: "No tracks to show" (`renderTracks`, `history` context).
    ("10c-history-empty", |app| {
      history_capture(app);
      app.data.history.clear();
    }),
    // The third line is playing.
    ("10d-history-playing", |app| {
      history_capture(app);
      app.player.current = Some(app.data.history[2].clone());
      app.player.queue = app.data.history[..13].to_vec();
      app.player.index = Some(2);
      app.playback = Playback {
        position: Duration::from_secs(60),
        duration: Some(Duration::from_secs(129)),
        is_playing: true,
        ..Playback::default()
      };
    }),
    // Anchor 21: settings scenes, frame and categories (21* to 31*) to insert right below this line.
    ("21-settings-interface", |app| {
      settings(app, Category::Interface)
    }),
    // Scrolls of `.settings-pane` (captures 21-p2 to 21-p6): 638 px per page.
    ("21b-settings-interface-p2", |app| {
      settings(app, Category::Interface)
    }),
    ("21c-settings-interface-p3", |app| {
      settings(app, Category::Interface)
    }),
    ("21d-settings-interface-p4", |app| {
      settings(app, Category::Interface)
    }),
    ("21e-settings-interface-p5", |app| {
      settings(app, Category::Interface)
    }),
    ("21f-settings-interface-p6", |app| {
      settings(app, Category::Interface)
    }),
    ("22-settings-theme", |app| settings(app, Category::Theme)),
    ("22b-settings-theme-p2", |app| {
      settings(app, Category::Theme)
    }),
    ("22c-settings-theme-p3", |app| {
      settings(app, Category::Theme)
    }),
    // Automatic mode: "Intensity" and "Brightness" are greyed out (target 22-p1).
    ("22d-settings-theme-auto", |app| {
      settings(app, Category::Theme);
      app.update(Message::Settings(SettingsMessage::SetText(
        TextKey::ThemeMode,
        "auto".to_string(),
      )));
    }),
    ("23-settings-banners", |app| {
      settings(app, Category::Banners)
    }),
    ("23b-settings-banners-p2", |app| {
      settings(app, Category::Banners)
    }),
    ("24-settings-tracks", |app| settings(app, Category::Tracks)),
    ("24b-settings-tracks-p2", |app| {
      settings(app, Category::Tracks)
    }),
    ("24c-settings-tracks-p3", |app| {
      settings(app, Category::Tracks)
    }),
    ("24d-settings-tracks-p4", |app| {
      settings(app, Category::Tracks)
    }),
    ("25-settings-integrations", |app| {
      settings(app, Category::Integrations)
    }),
    ("25b-settings-integrations-p2", |app| {
      settings(app, Category::Integrations)
    }),
    ("26-settings-storage", |app| {
      settings(app, Category::Storage);
      storage_state(app);
    }),
    // Capture 26-p2: the panel scrolls only 16 px, it stays stuck at the bottom.
    ("26b-settings-storage-p2", |app| {
      settings(app, Category::Storage);
      storage_state(app);
    }),
    // Advanced section expanded (`riff_adv_open`): captures 27-p1 to 27-p4.
    ("27-settings-advanced", |app| {
      settings(app, Category::Advanced);
      app.settings.adv_open = true;
    }),
    ("27b-settings-advanced-p2", |app| {
      settings(app, Category::Advanced);
      app.settings.adv_open = true;
    }),
    ("27c-settings-advanced-p3", |app| {
      settings(app, Category::Advanced);
      app.settings.adv_open = true;
    }),
    ("27d-settings-advanced-p4", |app| {
      settings(app, Category::Advanced);
      app.settings.adv_open = true;
    }),
    // Collapsed section: the state of a blank Riff.
    ("27e-settings-advanced-collapsed", |app| {
      settings(app, Category::Advanced)
    }),
    ("28-settings-about", |app| settings(app, Category::About)),
    ("29-settings-themes-custom", |app| {
      settings(app, Category::CustomThemes)
    }),
    // Capture 30: a sample plugin, disabled.
    ("30-settings-plugins", |app| {
      settings(app, Category::Plugins);
      app.plugins.entries = vec![riff_plugins::PluginEntry {
        file: "hello.rhai".to_string(),
        kind: riff_plugins::PluginKind::Native {
          manifest: riff_plugins::Manifest {
            name: "Hello plugin".to_string(),
            author: "Riff".to_string(),
            version: "1.0.0".to_string(),
            description: "Shows a message when the track changes. Edit or delete this file."
              .to_string(),
            permissions: Vec::new(),
          },
          consent: riff_plugins::ConsentState::Off,
          hash: String::new(),
        },
      }];
    }),
    ("30b-settings-plugins-empty", |app| {
      settings(app, Category::Plugins)
    }),
    ("31-settings-account", |app| {
      settings(app, Category::Account)
    }),
    ("31b-settings-account-p2", |app| {
      settings(app, Category::Account)
    }),
    ("31c-settings-account-nav", |app| {
      settings(app, Category::Account)
    }),
    // Anchor 32: Audio window scenes (32*) to insert right below this line.
    // Captures `32a` to `32e` of `ui-reference`: album playing, right panel open, Audio window on the wanted tab.
    ("32a-audio-enhancer", |app| {
      audio_open(app, AudioTab::Enhance);
    }),
    ("32b-audio-speed", |app| {
      audio_open(app, AudioTab::Tempo);
    }),
    ("32c-audio-effects", |app| {
      audio_open(app, AudioTab::Effects);
    }),
    ("32d-audio-equalizer", |app| {
      audio_open(app, AudioTab::Equalizer);
    }),
    ("32e-audio-sleep", |app| {
      audio_open(app, AudioTab::Sleep);
    }),
    // High quality on: engine and three sliders. Not captured.
    ("32f-audio-enhancer-active", |app| {
      audio_open(app, AudioTab::Enhance);
      app.settings.sound.hq_enabled = true;
      app.settings.sound.hq.vocal = 12.0;
      app.settings.sound.hq.bass = -20.0;
      app.data.normalize = true;
    }),
    // Settings touched: speed, pitch and gain. Not captured.
    ("32g-audio-speed-set", |app| {
      audio_open(app, AudioTab::Tempo);
      let live = &mut app.ui.audio.live;
      live.speed = 1.35;
      live.speed_pitch = 0.82;
      live.pitch = 3.0;
      live.volume = 1.25;
    }),
    // Effects and equalizer touched. Not captured.
    ("32h-audio-effects-set", |app| {
      audio_open(app, AudioTab::Effects);
      let live = &mut app.ui.audio.live;
      live.reverb = 65.0;
      live.distortion = 30.0;
      live.echo = 15.0;
    }),
    ("32i-audio-equalizer-set", |app| {
      audio_open(app, AudioTab::Equalizer);
      let live = &mut app.ui.audio.live;
      live.eq.low = 4.0;
      live.eq.high = -3.0;
      live.eq_bands = [4.0, 3.0, 1.0, 0.0, -2.0, -4.0, 0.0, 2.0, 5.0, 8.0];
    }),
    // 15-minute timer running: countdown in primary color, active button. Not captured.
    ("32j-audio-sleep-active", |app| {
      audio_open(app, AudioTab::Sleep);
      app.ui.audio.sleep = SleepTimer::Minutes {
        minutes: 15,
        ends_at: std::time::Instant::now() + Duration::from_secs(14 * 60 + 30),
      };
    }),
    // Output tab of riff-rs, absent from Riff: presets, output, crossfade. Not captured.
    ("32k-audio-out", |app| {
      audio_open(app, AudioTab::Output);
    }),
    ("12-bar-playback-full", |app| go(app, Screen::Home)),
    // Expanded player (click on the bar): cover on the left, queue on the right, controls of the bar at the bottom.
    ("13-volet", |app| {
      go(app, Screen::Home);
      app.update(Message::Ui(UiMessage::ExpandPlayer));
    }),
    // Expanded player, local track without cover and empty queue.
    ("13b-volet-sans-pochette", |app| {
      go(app, Screen::Home);
      app.player.queue.truncate(1);
      if let Some(track) = app.player.current.as_mut() {
        track.platform = Some("local".to_string());
        track.cover = None;
        track.thumbnail = None;
      }
      app.update(Message::Ui(UiMessage::ExpandPlayer));
    }),
    // Bar stopped, mix active, hover on the bar: times displayed.
    ("12g-bar-stop-hover", |app| {
      go(app, Screen::Home);
      app.playback.is_playing = false;
      app.player.shuffle = true;
    }),
    // Playback in progress, repeat active, square cover (`m3_cover` setting off).
    ("12h-bar-cover-square", |app| {
      go(app, Screen::Home);
      app.player.repeat = true;
      app.settings.visual.m3_cover = false;
    }),
    // Track too long: right fade of `fade_right` (last 24 pixels).
    ("12i-bar-track-long", |app| {
      go(app, Screen::Home);
      if let Some(track) = app.player.current.as_mut() {
        track.title = Some(
          "A track title that is really much too long to fit in the Riff playback bar".to_string(),
        );
      }
    }),
    // Right panel with no track playing: `#right-panel.lyrics-empty` at launch (captures 01).
    ("12-panel-no-playback", |app| {
      go(app, Screen::Home);
      nothing_playing(app);
      app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
    }),
    // Track playing without lyrics: cover centered (captures 01b).
    ("12b-panel-playback", |app| {
      go(app, Screen::Home);
      app.lyrics.lyrics = None;
      app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
    }),
    // Synced lyrics: cover at the top, lines below (captures 13a).
    ("12c-panel-lyrics", |app| {
      go(app, Screen::Home);
      app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
    }),
    // Panel hidden by `#btn-toggle-lyrics-panel`: the grid gap remains (captures 13b).
    ("12d-panel-masked", |app| {
      go(app, Screen::Home);
      app.settings.side_panel = riff_app::ui::SidePanel::Closed;
    }),
    // Pointer controls (`.rp-controls-visible`): not captured by `ui-reference`.
    ("12e-panel-controls", |app| {
      go(app, Screen::Home);
      app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
      app.ui.panel_controls.visible = true;
    }),
    // Banner enabled (`riff_adv_track_banners`, off by default): not captured by `ui-reference`.
    ("12f-panel-banner", |app| {
      go(app, Screen::Home);
      app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
      app.settings.visual.track_banners = true;
      let decoded = gradient(&ImageKey::new("https://covers.invalid/banner.jpg", 256));
      app.visuals.banner.current = Some(iced::widget::image::Handle::from_rgba(
        decoded.width,
        decoded.height,
        decoded.rgba,
      ));
    }),
  ]
}

/// Settings of the profile of the `ui-reference` captures (`storage.json`: accent `#7342d7`, brightness 66,
/// intensity 85, mode `auto`), not those of a blank Riff.
fn captured_settings() -> NativeSettings {
  NativeSettings {
    theme_accent: "#7342D7".to_string(),
    theme_brightness: 66,
    ..NativeSettings::default()
  }
}

fn settings(app: &mut App, category: Category) {
  // The window is set on the page it comes from: the album of the capture (`ui-reference/screens/21*.png`).
  open_album(app, true);
  go(app, Screen::Settings);
  app.update(Message::Settings(SettingsMessage::OpenCategory(category)));
}

/// Storage of capture 26: installed tools, default folders of the captured profile.
fn storage_state(app: &mut App) {
  let manage = &mut app.ui.manage;
  manage.tools.status.ytdlp = true;
  manage.tools.status.ffmpeg = true;
  manage.storage.data_dir = r"D:DownloadsRiff".to_string();
  manage.storage.download_dir = r"D:Downloads".to_string();
}

fn sizes() -> Vec<(Size, &'static str)> {
  let mut sizes = vec![(Size::new(1920.0, 1080.0), "")];
  if std::env::var_os("RIFF_SNAPSHOT_QHD").is_some_and(|v| v == "1") {
    sizes.push((Size::new(2560.0, 1440.0), "-2560x1440"));
  }
  if let Ok(size) = std::env::var("RIFF_SNAPSHOT_SIZE") {
    let parsed = size
      .split_once('x')
      .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
    let (width, height) = parsed.expect("RIFF_SNAPSHOT_SIZE as <width>x<height>");
    sizes.push((Size::new(width, height), format!("-{size}").leak()));
  }
  sizes
}

/// Applies `RIFF_SNAPSHOT_FONT`, before the first render loads the fonts.
fn select_font() {
  if let Ok(key) = std::env::var("RIFF_SNAPSHOT_FONT") {
    fonts::select(fonts::UiFont::parse(&key).expect("known RIFF_SNAPSHOT_FONT value"));
  }
}

/// One line per UI weight (400, 500, 600, 700) in the selected font, with accents, Cyrillic and Greek: shows whether
/// the weights are distinct and whether a glyph is missing. Written to `font-weights.png`.
#[test]
#[ignore = "render bench: see the header of the file"]
fn write_font_weights() {
  use iced::widget::{column, container, text};
  select_font();
  let sample = "Riff Hamburgefonstiv 0123 \u{e9}\u{e8}\u{e0}\u{e7} \u{41f}\u{440}\u{438}\u{432}\u{435}\u{442} \u{3a9}\u{3bc}\u{3ad}\u{3b3}\u{3b1}";
  let lines = [
    ("400", fonts::UI),
    ("500", fonts::MEDIUM),
    ("600", fonts::SEMIBOLD),
    ("700", fonts::BOLD),
  ]
  .map(|(weight, font)| {
    text(format!("{weight}  {sample}"))
      .font(font)
      .size(26.0)
      .into()
  });
  let view: iced::Element<'_, (), iced::Theme> =
    container(column(lines).spacing(8.0).padding(16.0))
      .style(|_| {
        container::Style::default()
          .background(iced::Color::BLACK)
          .color(iced::Color::WHITE)
      })
      .into();
  let size = Size::new(900.0, 220.0);
  let settings = Settings {
    default_font: fonts::UI,
    fonts: fonts::bytes(),
    ..Settings::default()
  };
  let scratch = temp::TempDir::new("font-weights");
  let snapshot = Simulator::with_size(settings, size, view)
    .snapshot(&iced::Theme::Dark)
    .expect("capture");
  assert!(
    snapshot
      .matches_image(scratch.join("shot.png"))
      .expect("PNG")
  );
  let written = fs::read_dir(&scratch)
    .expect("reading the temporary directory")
    .filter_map(Result::ok)
    .map(|entry| entry.path())
    .find(|path| path.extension().is_some_and(|ext| ext == "png"))
    .expect("PNG produit");
  let target = out_dir().join("font-weights.png");
  fs::copy(written, &target).expect("writing the PNG");
  println!("{}", target.display());
}

#[test]
#[ignore = "render bench: see the header of the file"]
fn write_screen_snapshots() {
  select_font();
  for (size, suffix) in sizes() {
    for (name, prepare) in scenes() {
      let mut app = base_app();
      resize(&mut app, size);
      prepare(&mut app);
      render_scene(&mut app, &format!("{name}{suffix}"), size);
    }
    // Search field with focus: click on the center of the pill (960 px, 68 px at scale 1).
    let (x, y) = (size.width / 2.0, size.height * 68.0 / 1080.0);
    let focus = |sim: &mut Simulator<'_, Message>| {
      sim.point_at(Point::new(x, y));
      sim.simulate(iced_test::simulator::click());
    };
    let mut app = base_app();
    resize(&mut app, size);
    go(&mut app, Screen::Home);
    render_with(&mut app, &format!("02b-search-focus{suffix}"), size, focus);
    for (name, prepare) in result_scenes() {
      let mut app = base_app();
      resize(&mut app, size);
      prepare(&mut app);
      render(&mut app, &format!("{name}{suffix}"), size);
    }
    for (name, prepare, pointer) in sidebar_scenes() {
      let mut app = base_app();
      resize(&mut app, size);
      prepare(&mut app);
      let scale = size.width / 1920.0;
      render_with(&mut app, &format!("{name}{suffix}"), size, move |sim| {
        if let Some((x, y)) = pointer {
          sim.point_at(Point::new(x * scale, y * scale));
        }
      });
    }
    for (name, prepare, pointer) in liked_scenes() {
      let mut app = base_app();
      resize(&mut app, size);
      prepare(&mut app);
      let scale = size.width / 1920.0;
      render_with(&mut app, &format!("{name}{suffix}"), size, move |sim| {
        if let Some((x, y)) = pointer {
          sim.point_at(Point::new(x * scale, y * scale));
        }
      });
    }
    for (name, prepare, pointer) in context_menu_scenes() {
      let mut app = base_app();
      resize(&mut app, size);
      prepare(&mut app);
      let scale = size.width / 1920.0;
      render_with(&mut app, &format!("{name}{suffix}"), size, move |sim| {
        if let Some((x, y)) = pointer {
          sim.point_at(Point::new(x * scale, y * scale));
        }
      });
    }
    for (name, prepare) in playlist_scenes() {
      let mut app = base_app();
      resize(&mut app, size);
      prepare(&mut app);
      render(&mut app, &format!("{name}{suffix}"), size);
    }
    for (name, prepare, pointer) in view_scenes() {
      let mut app = base_app();
      resize(&mut app, size);
      prepare(&mut app);
      let scale = size.width / 1920.0;
      render_with(&mut app, &format!("{name}{suffix}"), size, move |sim| {
        if let Some((x, y)) = pointer {
          sim.point_at(Point::new(x * scale, y * scale));
        }
      });
    }
    for (name, prepare) in search_scenes() {
      let mut app = base_app();
      resize(&mut app, size);
      prepare(&mut app);
      render_with(&mut app, &format!("{name}{suffix}"), size, focus);
    }
    // Anchor 17: compact-mode scenes (17*) to insert right below this line.
    // Compact mode: window shrunk (380x160), then enlarged to 380x360 with the mini lyrics.
    for (name, size, prepare, focus) in compact_scenes() {
      let mut app = base_app();
      app.window.enter_mini();
      resize(&mut app, riff_app::window::MINI_SIZE);
      prepare(&mut app);
      resize(&mut app, size);
      render_with(&mut app, &format!("{name}{suffix}"), size, focus);
    }
    // Expanded player in the smallest window (800x540).
    if suffix.is_empty() {
      let small = Size::new(800.0, 540.0);
      let mut app = base_app();
      resize(&mut app, small);
      go(&mut app, Screen::Home);
      app.update(Message::Ui(UiMessage::ExpandPlayer));
      render_scene(&mut app, "13c-volet-petite-fenetre", small);
    }
    if suffix.is_empty() {
      write_motion_snapshots(size);
    }
  }
}

/// Type of a compact-mode scene: name, window size, state preparation, interaction.
type CompactScene = (
  &'static str,
  Size,
  fn(&mut App),
  fn(&mut Simulator<'_, Message>),
);

/// Invented lyrics of the compact-mode bench: one line every 4 seconds, from 5 s (no pause line before the first one).
fn compact_lrc() -> String {
  [
    "First line of the bench",
    "Second line of the bench",
    "Third line of the bench",
    "Fourth line of the bench",
    "Fifth line of the bench",
    "Sixth line of the bench",
    "Seventh line of the bench",
    "Eighth line of the bench",
    "Ninth line of the bench",
    "Tenth line of the bench (echo)",
  ]
  .iter()
  .enumerate()
  .map(|(i, text)| {
    let seconds = 5 + i * 4;
    format!("[{:02}:{:02}.00]{text}", seconds / 60, seconds % 60)
  })
  .collect::<Vec<_>>()
  .join(
    "
",
  )
}

/// Compact mode with the mini lyrics open, playback at `seconds` seconds.
fn compact_lyrics(app: &mut App, seconds: u64) {
  app.update(Message::ToggleMiniLyrics);
  let token = app.lyrics.token;
  app.update(Message::Ui(UiMessage::Reply(
    ReplyTag::Lyrics { token },
    Ok(serde_json::json!({ "success": true, "lyrics": compact_lrc() })),
  )));
  app.update(Message::Audio(AudioEvent::Position(Duration::from_secs(
    seconds,
  ))));
  // The active line is chosen by the animation frame, not by the engine event.
  app.animation_tick(std::time::Instant::now(), &[0; 64]);
}

/// Playback position at `seconds` seconds, active line recomputed.
fn compact_position(app: &mut App, seconds: f64) {
  app.update(Message::Audio(AudioEvent::Position(
    Duration::from_secs_f64(seconds),
  )));
  app.animation_tick(std::time::Instant::now(), &[0; 64]);
}

fn compact_scenes() -> Vec<CompactScene> {
  let mini = riff_app::window::MINI_SIZE;
  let tall = Size::new(mini.width, 360.0);
  let none: fn(&mut Simulator<'_, Message>) = |_| {};
  vec![
    // Targets 17a and 17b: playback advanced to 91% of the track (lavender wave from x 14 to 335, grey track up to 365).
    (
      "17a-mode-compact-mini",
      mini,
      |app| compact_position(app, 191.0),
      none,
    ),
    (
      "17b-mode-compact-mini-lyrics",
      tall,
      |app| {
        compact_lyrics(app, 0);
        // Track of 5 s at 4.55 s: 91% progress, and before the first line (5 s) so no active line.
        app.playback.duration = Some(Duration::from_secs(5));
        compact_position(app, 4.55);
      },
      none,
    ),
    (
      "17c-mode-compact-mini-lyrics-line-active",
      tall,
      |app| compact_lyrics(app, 21),
      none,
    ),
    (
      "17d-mode-compact-mini-lyrics-end",
      tall,
      |app| compact_lyrics(app, 42),
      none,
    ),
    (
      "17e-mode-compact-mini-lyrics-missing",
      tall,
      |app| {
        compact_lyrics(app, 0);
        app.lyrics.lyrics = None;
      },
      none,
    ),
    (
      "17f-mode-compact-mini-nothing-playing",
      mini,
      nothing_playing,
      none,
    ),
    (
      "17g-mode-compact-mini-pause",
      mini,
      |app| app.playback.is_playing = false,
      none,
    ),
    (
      "17h-mode-compact-mini-hover-previous",
      mini,
      |_| {},
      |simulator| simulator.point_at(Point::new(238.0, 79.0)),
    ),
    (
      "17i-mode-compact-mini-hover-close",
      mini,
      |_| {},
      |simulator| simulator.point_at(Point::new(352.0, 13.0)),
    ),
  ]
}

/// Startup splash whose animation starts `offset_ms` after the trigger `t0` (injection latency of the Riff capture).
fn splash_at(app: &mut App, t0: Instant, offset_ms: i64) {
  go(app, Screen::Home);
  nothing_playing(app);
  let shift = Duration::from_millis(offset_ms.unsigned_abs());
  app.splash = Some(riff_app::splash::Splash {
    start: Some(if offset_ms < 0 {
      t0 - shift
    } else {
      t0 + shift
    }),
  });
}

/// Lyrics of the capture `15-lyrics` ("the hood dream", 808mystic): start of each line in seconds. The gaps from the fourth to the
/// seventh line are those measured between the jumps of `samples.json` (1733, 1505 and 1225 ms).
const HOOD_DREAM: [(f64, &str); 7] = [
  (10.0, "My headphones goin' into my blazer sleeve"),
  (12.0, "You think i'm resting my head on my hand"),
  (14.0, "Nah fam, I'm listening to music"),
  (16.0, "What? You didn't know what i was doing?"),
  (17.73, "I'm on the ball like Patrick Ewing"),
  (19.23, "You better not get out your chair"),
  (20.45, "Cause when you come back"),
];

/// Right panel when line `line` of `HOOD_DREAM` becomes active, at `t0 + start_ms`. The previous state is that of a playback
/// that has already centered the previous line; the real path (`animation_tick`) then starts the scrolling and the opacity transition.
fn lyrics_jump(app: &mut App, t0: Instant, line: usize, start_ms: u64) {
  go(app, Screen::Home);
  let lrc = HOOD_DREAM
    .iter()
    .map(|(seconds, text)| {
      format!(
        "[{:02}:{:05.2}]{text}",
        (seconds / 60.0) as u32,
        seconds % 60.0
      )
    })
    .collect::<Vec<_>>()
    .join(
      "
",
    );
  if let Some(track) = app.player.current.as_mut() {
    track.title = Some("the hood dream".to_string());
    track.artist = Some("808mystic".to_string());
  }
  let token = app.lyrics.token;
  app.update(Message::Ui(UiMessage::Reply(
    ReplyTag::Lyrics { token },
    Ok(serde_json::json!({ "success": true, "lyrics": lrc })),
  )));
  app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
  let start = t0 + Duration::from_millis(start_ms);
  let freq = [0; riff_app::visuals::viz::FREQ_BINS];
  app.playback.is_playing = false;
  app.playback.position = Duration::from_secs_f64(HOOD_DREAM[line - 1].0 + 0.3);
  app.now = start - Duration::from_secs(3);
  app.animation_tick(app.now, &freq);
  app.now = start - Duration::from_secs(1);
  app.animation_tick(app.now, &freq);
  app.playback.is_playing = true;
  app.playback.position = Duration::from_secs_f64(HOOD_DREAM[line].0);
  app.now = start;
  app.animation_tick(start, &freq);
}

/// Image of a lyrics scene at `app.now`: the `animation_tick` frame of the application, then the scrolling it requests
/// (`Effect::LyricsScroll`, applied in the application by `scroll_to`) replayed by the wheel on the panel, the only gesture that
/// simulator passes to the `scrollable`.
fn render_lyrics_frame(app: &mut App, name: &str, size: Size) {
  app.animation_tick(app.now, &[0; riff_app::visuals::viz::FREQ_BINS]);
  let offset = app.lyrics.offset;
  let scale = size.width / 1920.0;
  render_with(app, name, size, move |sim| {
    sim.point_at(Point::new(1650.0 * scale, 700.0 * scale));
    sim.simulate([iced::Event::Mouse(iced::mouse::Event::WheelScrolled {
      delta: iced::mouse::ScrollDelta::Pixels { x: 0.0, y: -offset },
    })]);
  });
}

/// Animation scene: `setup` prepares a new `App` at the trigger instant `t0`; the bench then sets `app.now` to
/// `t0 + t` for each `t` of `times_ms` and renders `<name>-tNNN.png`. `reference`: folder of `ui-reference/motion` to compare with.
struct MotionScene {
  name: &'static str,
  reference: Option<&'static str>,
  times_ms: &'static [u64],
  setup: fn(&mut App, Instant),
}

fn motion_scenes() -> Vec<MotionScene> {
  vec![
    // Anchor 41: startup splash (scenes 41*, motion captures 01-splash-startup, 01b-splash-replayed).
    // 41a: the animation starts at +60 ms from the trigger of `01b` (injection latency of 55 to 90 ms: at 62 ms the capture is at its first
    // percent of trace, at the fade it lags by 70 to 100 ms; `samples.json`: page start ~220 ms for a trigger at 191.5 ms).
    MotionScene {
      name: "41a-splash-replayed",
      reference: Some("01b-splash-replayed"),
      times_ms: &[
        62, 110, 160, 215, 267, 317, 421, 535, 637, 736, 840, 941, 997, 1070, 1165, 1261, 1356,
        1448, 1898,
      ],
      setup: |app, t0| splash_at(app, t0, 60),
    },
    // 41b: real reload. The trigger (first frame where the logo carries a transform) follows the real start of a frame at most,
    // but the captures after reload are slow (f000 lasts 781 ms): the fade of `f001` (1106 ms) is only just started, hence +100 ms.
    MotionScene {
      name: "41b-splash-startup",
      reference: Some("01-splash-startup"),
      times_ms: &[623, 1106, 1252, 1359, 1464],
      setup: |app, t0| splash_at(app, t0, 100),
    },
    // 41c: default accent of a blank Riff (`app.js:183`), without capture.
    MotionScene {
      name: "41c-splash-default",
      reference: None,
      times_ms: &[650],
      setup: |app, t0| {
        splash_at(app, t0, 0);
        app.settings.theme_accent = "#5247d1".to_string();
      },
    },
    // Anchor 43: droplet toast and its spinner (scenes 43*, motion captures 03-toast, 03b-toast-spinner).
    // The scene time is that of the captures (0 = trigger). Injection offset kept: the CSS animation starts toward
    // 100 ms (opacity 0.70 at 133.5 ms = curve at p = 0.15, `samples.json` of 03-toast), toward 60 ms for 03b-toast-spinner
    // (first measured rotation at 84 ms for 0.11 rad). `.leaving` of 03-toast: toward 1630 ms (opacity 0.505 at 1758.7 ms).
    MotionScene {
      name: "43a-toast-enter",
      reference: Some("03-toast"),
      times_ms: &[0, 30, 117, 201, 289, 372, 449],
      setup: |app, t0| {
        go(app, Screen::Home);
        nothing_playing(app);
        show_toast(app, ToastKind::Info, "Test message", t0 + TOAST_LAG);
      },
    },
    MotionScene {
      name: "43b-toast-out",
      reference: Some("03-toast"),
      times_ms: &[1580, 1662, 1742, 1817, 1895, 1967],
      setup: |app, t0| {
        go(app, Screen::Home);
        nothing_playing(app);
        show_toast(app, ToastKind::Info, "Test message", t0 + TOAST_LAG);
        if let Some(toast) = &mut app.toasts.active {
          toast.leaving_at = Some(t0 + TOAST_LEAVING);
        }
      },
    },
    MotionScene {
      name: "43c-toast-spinner",
      reference: Some("03b-toast-spinner"),
      times_ms: &[
        14, 129, 245, 333, 579, 751, 1079, 1435, 1514, 1831, 2032, 2860,
      ],
      setup: |app, t0| {
        go(app, Screen::Home);
        nothing_playing(app);
        show_toast(app, ToastKind::Spinner, "", t0 + TOAST_SPINNER_LAG);
      },
    },
    // Anchor 44: settings modal, opening (scenes 44*, motion capture 04-settings).
    // 04-settings: `samples.json` gives the start of the opening at 255.5 ms of the page clock (trigger at 162.7 ms: +92.8 ms)
    // and that of the closing at 1659.7 ms (+1497 ms), least squares on the three transitions (`styles.css:7377-7405`, gap
    // 1e-6). The capture images do not help realign: the image at 152 ms still shows the page alone (the opening starts at
    // 93 ms) and the one at 1666 ms the page alone too (the closing ends at 1697 ms), i.e. lags of opposite signs. The starts
    // are therefore those of `samples.json` without lag, and the sheets only safely compare the open state (748 ms) and
    // the closed state (1895 ms). The page behind is Liked tracks with a track playing and the lyrics panel, Theme category, as in the capture (without its search).
    MotionScene {
      name: "44a-settings-open",
      reference: Some("04-settings"),
      times_ms: &[93, 125, 152, 190, 240, 300, 748],
      setup: |app, t0| {
        settings_behind(app);
        go(app, Screen::Settings);
        app.update(Message::Settings(SettingsMessage::OpenCategory(
          Category::Theme,
        )));
        app.overlay_motion = motion::OverlayMotion::launched();
        app.overlay_motion.navigate(
          Screen::Liked,
          Screen::Settings,
          t0 + Duration::from_millis(SETTINGS_OPEN_MS),
        );
      },
    },
    MotionScene {
      name: "44b-settings-close",
      reference: Some("04-settings"),
      times_ms: &[1497, 1540, 1580, 1620, 1666, 1700, 1895],
      setup: |app, t0| {
        settings_behind(app);
        app.update(Message::Settings(SettingsMessage::OpenCategory(
          Category::Theme,
        )));
        app.overlay_motion = motion::OverlayMotion::launched();
        app
          .overlay_motion
          .navigate(Screen::Liked, Screen::Settings, t0 - Duration::from_secs(1));
        app.overlay_motion.navigate(
          Screen::Settings,
          Screen::Liked,
          t0 + Duration::from_millis(SETTINGS_CLOSE_MS),
        );
      },
    },
    // Anchor 45: context menu, opening (scenes 45*, motion capture 05-context-menu).
    // 05-context-menu: `opacity 180ms ease`, start at 277.7 ms of the page clock (trigger at 169.9 ms: +107.8 ms) and
    // closing at 1402.8 ms (+1232.9 ms), least squares on `samples.json` (gap 1e-4). Image lag: opacity of one pixel of the
    // menu on the image at 129.5 ms (gray 30 between 15 and 33, i.e. 0.83) and on the one at 1199.5 ms (gray 21, i.e. 0.33 at closing):
    // 74 ms then 103 ms (quantization: +/-10 ms). Starts set: 107.8 - 74 = 34 ms and 1232.9 - 103 = 1130 ms. Only one instant of
    // each direction falls in the middle of the fade; the other instants have no reference image at their date.
    MotionScene {
      name: "45a-context-menu-open",
      reference: Some("05-context-menu"),
      times_ms: &[19, 60, 80, 100, 129, 160, 229, 334],
      setup: |app, t0| {
        context_menu_capture(app);
        app.overlay_motion = motion::OverlayMotion::launched();
        app
          .overlay_motion
          .open_menu(t0 + Duration::from_millis(MENU_OPEN_MS));
      },
    },
    MotionScene {
      name: "45b-context-menu-close",
      reference: Some("05-context-menu"),
      times_ms: &[1100, 1150, 1199, 1230, 1260, 1328, 1433],
      setup: |app, t0| {
        context_menu_capture(app);
        app.menu_leaving = app.menu.take();
        app.overlay_motion = motion::OverlayMotion::launched();
        app.overlay_motion.open_menu(t0 - Duration::from_secs(1));
        app
          .overlay_motion
          .close_menu(t0 + Duration::from_millis(MENU_CLOSE_MS));
      },
    },
    // Anchor 46: queue panel, opening (scenes 46*, motion capture 06-queue).
    // 06-queue: `.open` set at +111.8 ms of the trigger clock (`samples.json`: `opacity` leaves 0 at 278 for a `mark`
    // at 166.2; fit on 220 ms `ease` and 260 ms `(0.2,0,0,1)`). The images carry a lag of 29 ms (left edge of the panel on `f002` at 180 ms: 3 px gap at rest, i.e. s = 0.74 so 90 ms of
    // transition; rendered at 82 ms start): start set at 111.8 - 29.8 = 82 ms.
    MotionScene {
      name: "46a-queue",
      reference: Some("06-queue"),
      times_ms: &[32, 180, 306, 411, 511],
      setup: |app, t0| {
        queue_panel_capture(app);
        // The Riff capture keeps the lyrics panel open behind (visible through the fade).
        app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
        app
          .ui
          .queue_panel
          .motion
          .set_open(false, true, t0 + Duration::from_millis(PANEL_START_MS));
      },
    },
    // Closing without Riff capture: same durations and curves in reverse (`styles.css:10927`, `10934`), start at t0.
    MotionScene {
      name: "46b-queue-close-default",
      reference: None,
      times_ms: &[0, 50, 100, 150, 220, 255, 270],
      setup: |app, t0| {
        queue_panel_capture(app);
        app.ui.queue_panel.open = false;
        app.ui.queue_panel.motion.set_open(true, false, t0);
      },
    },
    // Anchor 47: view transition (scenes 47*, motion capture 07-change-view).
    // 07-change-view: Home to Liked tracks. Start of `m3ContainerOpen` at +102.5 ms on the `samples.json` clock (first
    // line where `opacity` leaves 0, least squares fit on 400 ms `(0.2,0,0,1)`, gap 1e-4). The images carry a lag
    // of 35 ms (opacity of one pixel of the list, least squares on the first 6 images): start at 102.5 - 35 = 67 ms. Before the
    // start, Riff still shows Home (removed at +98 ms): the bench only has the incoming view, empty at t < 67 ms (the image at 49 ms of
    // Riff is empty too: the lag places it before the fade). The start is set here: the bench navigation stays at rest.
    MotionScene {
      name: "47a-change-view",
      reference: Some("07-change-view"),
      times_ms: &[49, 185, 321, 446, 585, 718, 1027],
      setup: |app, t0| {
        go(app, Screen::Home);
        app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
        app.view_motion.enabled = true;
        go(app, Screen::Liked);
        app.view_motion.start = Some(t0 + Duration::from_millis(VIEW_START_MS));
      },
    },
    // 17-search-loader: the loader measures 96 px at 80 ms then 92.16 px at 113 ms, which grows back to 96: it is the `scale(0.96)` of
    // `m3ContainerOpen` (the Home view replayed by the search), start at +113 ms. Same scene as 57a, with the view transition.
    MotionScene {
      name: "47b-view-search-loader",
      reference: Some("17-search-loader"),
      times_ms: &[134, 250, 350, 450, 500, 1300],
      setup: |app, t0| {
        app.view_motion.enabled = true;
        search_results(app, SearchFilter::All);
        all_page(app).tracks.clear();
        all_page(app).loading = true;
        app.shape_loop.show(t0 + Duration::from_millis(80));
        app.epoch = t0 + Duration::from_millis(80) - Duration::from_millis(2608);
        app.spinner_seed = seed_for_shapes(&[COOKIE12, HEXAGON]);
        app.view_motion.start = Some(t0 + Duration::from_millis(113));
      },
    },
    // Anchor 48: card and button hovers (scenes 48*, motion captures 08a-card-hover, 08b-button-hover).
    // 08a-card-hover: cards of "Trending now" (`.sp-card-cover`). `transform 180ms ease`: enter at +59.5 ms, exit at
    // +976.25 ms (least squares on `samples.json`, gap 1e-3 px), values -2 px then 0. Image lag assumed equal to that of
    // 08b (42 ms: the covers do not move in the Riff PNGs, 2 px at 0.945 fall below the pixel, nothing to adjust on them).
    // Starts set here: enter at 59.5 - 42 = 17 ms, exit at 976 - 42 = 934 ms.
    MotionScene {
      name: "48a-card-hover",
      reference: Some("08a-card-hover"),
      times_ms: &[58, 134, 214, 296, 962, 1036, 1110, 1185],
      setup: |app, t0| {
        go(app, Screen::Home);
        app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
        let key = (HomeRow::Trending, 0);
        app.ui.home.hover = Some(key);
        app
          .ui
          .home
          .lift
          .set(key, 1.0, t0 + Duration::from_millis(17), motion::CARD);
        app
          .ui
          .home
          .lift
          .set(key, 0.0, t0 + Duration::from_millis(934), motion::CARD);
      },
    },
    // 08b-button-hover: `.btn-icon-pill` of the queue. `--hl` and background in `.18s ease`, `border-radius` in `.22s (.2,0,0,1)`
    // (`styles.css:7509`, longer than the 70/100 ms of `styles.css:131`): enter at +63.25 ms, exit at +788.5 ms (least squares,
    // gap 0.008% on the radius). Image lag: 42 ms (gray level of one pixel of the disc: 28 -> 43 at enter, 57 -> 28 at
    // exit, least squares). Starts set here: 63 - 42 = 21 ms and 789 - 42 = 747 ms.
    MotionScene {
      name: "48b-button-hover",
      reference: Some("08b-button-hover"),
      times_ms: &[
        15, 60, 104, 144, 199, 305, 756, 794, 833, 876, 921, 1003, 1055,
      ],
      setup: |app, t0| {
        go(app, Screen::Home);
        app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
        app
          .ui
          .controls
          .set(icons::QUEUE_LIST, true, t0 + Duration::from_millis(21));
        app
          .ui
          .controls
          .set(icons::QUEUE_LIST, false, t0 + Duration::from_millis(747));
      },
    },
    // Anchor 49: like of the favorite button in the playback bar, instant toggle of the fill (scenes 49*, motion capture 09-like).
    // 09-like: liked track at the start, click on `#btn-toggle-fav` (`element.click()`, neither hover nor :active), second click 800 ms later.
    // `samples.json` (page clock, trigger at 170.9): `svg.fill` goes from `currentColor` to `none` at 224.4 (+53.5 ms, next rAF
    // image) then returns at 1053.6 (+882.7 ms); nothing else changes (background, radius 50%, `--hl` 0%, identity transform, 35.9954 px).
    // Realignment: the content of an image is dated from its middle plus the injection latency. The `-reference.txt` images give the 1st
    // toggle between f001 (-67.5, full) and f002 (13.0, empty), the 2nd between f017 (811.5, empty) and f018 (883.5, full): only a latency
    // of 40.5 to 71.2 ms satisfies both. Kept 45 ms, i.e. toggles at 53.5 - 45 = 8.5 ms and 882.7 - 45 = 837.7 ms on the frame
    // axis. At t = 0 (minimum instant of the bench) the track is still liked but f002, the closest, is already empty (f001 is at -67.5).
    // 49a: playback bar on home, the current track is in the favorites.
    MotionScene {
      name: "49a-like-bar",
      reference: Some("09-like"),
      times_ms: &[0, 13, 89, 253, 436, 811, 884, 1043, 1661],
      setup: |app, _| {
        go(app, Screen::Home);
        toggle_like_at(app, MOTION_AT.with(std::cell::Cell::get), &[8.5, 837.7]);
      },
    },
    // 49b (without capture): same click on the Liked tracks screen. `toggleFavoriteTrack` calls `renderFavoritesView` (`app.js:12274`):
    // all the rows are recreated and replay `m3FadeUp` (350 ms, 30 ms per rank) from the click. Unlike at t = 0, relike at 1000 ms
    // (the list puts the track back at the top, `unshift`). `entry_motion` is disabled in the bench: the start of the fade is set here.
    MotionScene {
      name: "49b-like-liked-tracks-default",
      reference: None,
      times_ms: &[0, 45, 175, 560, 999, 1000, 1045, 1175, 1700],
      setup: |app, t0| {
        liked_capture(app);
        app.player.current = Some(liked_tracks()[2].clone());
        let at = MOTION_AT.with(std::cell::Cell::get);
        let flips = toggle_like_at(app, at, &[0.0, 1000.0]);
        let start = [0u64, 1000][flips.saturating_sub(1)];
        if flips > 0 {
          app.entry_motion.rows = Some(t0 + Duration::from_millis(start));
        }
      },
    },
    // Anchor 50: play/pause button and icon morphing (scenes 50*, motion capture 10-playback-pause).
    // 10-playback-pause: pause click at t = 0, second click 1200 ms later. `samples.json` (page clock): the CSS transition starts
    // 55 ms after the trigger and the second at 1292.5 ms (width and `d` adjustment: cumulated gap of 0.3 px over 5 points
    // for 55 ms, 5.5 px for 50). The content of an image is dated from the middle of its send interval plus ~72 ms (f001, middle -19 ms, is
    // still at 70 px; f002, middle 60 ms, is at 46.6 px, which requires 76 ms of transition; f025, middle 1280 ms, is at 67.7 px
    // i.e. 58 ms of transition). On the frame axis, the transitions therefore start at -17 ms and 1220.5 ms. 50a: first
    // transition, playback to pause; 50b: the second, pause to playback, after 1237.5 ms of pause.
    MotionScene {
      name: "50a-playback-pause-to-pause",
      reference: Some("10-playback-pause"),
      times_ms: &[60, 128, 184, 252, 319, 376, 446, 553, 800],
      setup: |app, t0| {
        go(app, Screen::Home);
        app.playback.is_playing = false;
        let button = &mut app.playbar_motion.button;
        button.track(true, t0 - Duration::from_secs(10));
        button.track(false, t0 - PLAY_CLICK_EARLY);
        // `base_app` dates the wave from the real instant: without this frozen phase, its phase at the first instants depends on it.
        app.playbar_motion.wave =
          Wave::frozen(Wave::default().phase(t0, app.playback.position.as_secs_f32()));
      },
    },
    MotionScene {
      name: "50b-playback-pause-to-playback",
      reference: Some("10-playback-pause"),
      times_ms: &[1333, 1393, 1454, 1519, 1595, 1736, 2000],
      setup: |app, t0| {
        go(app, Screen::Home);
        let button = &mut app.playbar_motion.button;
        button.track(true, t0 - Duration::from_secs(10));
        button.track(false, t0 - PLAY_CLICK_EARLY);
        button.track(true, t0 + PLAY_SECOND_CLICK);
        app.playbar_motion.wave =
          Wave::frozen(Wave::default().phase(t0, app.playback.position.as_secs_f32()));
      },
    },
    // Anchor 51: wavy progress bar (scenes 51*, motion capture 11-bar-wavy).
    // 11-bar-wavy: playback, pause click at 1200 ms, play click 1400 ms later (the capture does show the pause, which MOTION.md
    // said was not captured). Wave phase fitted on each image (least squares of `y = c + a sin(k x) + b cos(k x)` on the
    // center of the stroke), then realigned by comparing the same measure on the riff-rs render (constant gap of 0.10 rad over 29 images, which
    // absorbs the uncertainty on the canvas origin): 2.08 + 3.5 t rad during playback (3.5 rad/s held to within 0.03 rad), frozen at
    // 0 from 1200 to ~2565 ms, then it restarts from 0. Track duration (390 s) deduced from the advance of the wave's end (4 px in 3.5 s), position
    // of each scene realigned on the measured wave end (gap of 40 px on the first try).
    // 51a: playback before the pause; 51b: pause; 51c: resume.
    MotionScene {
      name: "51a-bar-wavy",
      reference: Some("11-bar-wavy"),
      times_ms: &[105, 226, 335, 448, 568, 679, 793, 911, 1019, 1132],
      setup: |app, t0| {
        go(app, Screen::Home);
        scrubber_at(app, 203.0);
        app.playbar_motion.wave = Wave::running(WAVE_PHASE_AT_TRIGGER, t0);
      },
    },
    MotionScene {
      name: "51b-bar-wavy-pause",
      reference: Some("11-bar-wavy"),
      times_ms: &[
        1243, 1346, 1457, 1564, 1670, 1781, 1891, 1994, 2102, 2211, 2326, 2444, 2555,
      ],
      setup: |app, _| {
        go(app, Screen::Home);
        scrubber_at(app, 205.2);
        app.playback.is_playing = false;
        app.playbar_motion.wave = Wave::frozen(WAVE_PHASE_PAUSED);
      },
    },
    MotionScene {
      name: "51c-bar-wavy-resume",
      reference: Some("11-bar-wavy"),
      times_ms: &[2672, 2796, 2918, 3028, 3139, 3248, 3357],
      setup: |app, t0| {
        go(app, Screen::Home);
        scrubber_at(app, 205.4);
        app.playbar_motion.wave = Wave::running(WAVE_PHASE_PAUSED, t0 + WAVE_RESUME);
      },
    },
    // Anchor 52: full-screen karaoke, enter and exit, tvk-pop, orbs (scenes 52*, motion capture 12-karaoke).
    // 12-karaoke (`samples.json`, trigger at 161.7 ms of the page clock): `display` goes to `flex` at 253.7 ms but `tvk-in` only
    // starts at 316.2 ms (62 ms long frame, as in 13-theme-track): fit of the curve `(0.2, 0, 0, 1)` on the opacity from 316
    // to 716 ms, squared error 9e-8. That is 154 ms after the bench trigger (`TVK_ENTER_MS`). Injection offset of the reference
    // images: the Riff images are 32 to 48 ms ahead of their `-reference.txt` label. Measured by the group opacity of
    // the image (median alpha gap against f005 and f001, linked to `samples.json`): f002, labeled 255.5 ms, is the page at 466 ms
    // (opacity 0.775), i.e. 303 ms of the bench; f003, labeled 427 ms, has the opacity 0.978 of the page at 620 ms, i.e. 459 ms; f004 (opacity
    // 1) is settled, its exact instant is not measurable (at least 555 ms). The orbs start with the enter animation. Instants:
    // before the start (screen absent), beginning, f002 realigned, +74, f003 realigned, f004, settled state.
    // Reading the `-cote` sheet: it shows the Riff image chosen by the raw label of `-reference.txt` (`nearest_frame`), and the table
    // below gives the real instant of each image (offset of 32 to 48 ms). t082: f001; t190: f002 partly (opacity between f001 and f002); t303: f002;
    // t377 and t459: f003; t581: f004; t868: f006.
    MotionScene {
      name: "52a-karaoke-enter",
      reference: Some("12-karaoke"),
      times_ms: &[82, 190, 303, 377, 459, 581, 868],
      setup: |app, t0| karaoke_opened(app, t0 + Duration::from_millis(TVK_ENTER_MS)),
    },
    // `tvk-out`: same fit on `1 - opacity` from 2570 to 2870 ms, start at 2587.3 ms of the page (2426 ms after the trigger,
    // `TVK_EXIT_MS`), 300 ms `(0.4, 0, 1, 1)`; `.hidden` comes at 2874.8 ms (320 ms after the click at 2554.8 ms, `app.js:7109`), i.e.
    // 2713 ms of the bench: at 2760 ms the screen is removed on both sides. Riff removes the screen at an opacity of about 0.07 (the animation is not
    // finished); riff-rs dates the closing at the start of the animation, so the animation ends at 2726 ms (opacity 0) and the removal happens at
    // 2746 ms, 33 ms after Riff: in the capture, `tvk-out` only starts 32.5 ms after the click (long frame), riff-rs confuses them.
    // In the application (deduced, not measured), the offset is that of one frame. No visible gap: the screen is invisible from 2726 to 2746 ms.
    // Injection offset: the Riff images are 37 to 40 ms ahead of their label. f017, labeled 2442.5 ms, has the opacity 0.942
    // of the page at 2641 ms (i.e. 2481 ms of the bench, 0.945 on the curve); f018, labeled 2606 ms, has the opacity 0.394 (2645 ms of the bench);
    // f019 (opacity 0) is removed, at least 2713 ms. The orbs are frozen at closing (`.tvk-bg-paused`) and the lyrics already rendered
    // to their panel (`closeTvKaraoke` moves them right away).
    // Reading the `-cote` sheet: t2400 to t2481: f017; t2560 and t2645: f018; t2670 to t2760: f019, already removed (screen absent from
    // Riff). The sheet shows the image chosen by the raw label of `-reference.txt`; the real instant of each image is offset by 32 to 48 ms.
    MotionScene {
      name: "52b-karaoke-out",
      reference: Some("12-karaoke"),
      times_ms: &[2400, 2440, 2481, 2560, 2645, 2670, 2700, 2760],
      setup: |app, t0| {
        karaoke_closed(
          app,
          t0 + Duration::from_millis(TVK_ENTER_MS),
          t0 + Duration::from_millis(TVK_EXIT_MS),
        );
      },
    },
    // Orbs `tvkOrbit1-4` during the first 2.2 seconds of the capture: the orbs clock starts with `tvk-in`. The colors come
    // from the cover of the bench (`flag_cover`, approximation of that of the capture): we compare the positions and shapes of the blobs,
    // not the exact tint.
    MotionScene {
      name: "52c-karaoke-orbs",
      reference: Some("12-karaoke"),
      times_ms: &[330, 600, 900, 1200, 1500, 1800, 2100, 2390],
      setup: |app, t0| karaoke_opened(app, t0 + Duration::from_millis(TVK_ENTER_MS)),
    },
    // `pop` animation (`tvk-pop`, `styles.css:9110-9114`): the curve `(.2,0,0,1)` applies to each segment. It is not the default of a
    // blank Riff (`slide`, 900 ms, `app.js:7331-7332`): without a reference capture. Instants at 0, 11, 25, 50, 75, 89 and 100% of 900 ms.
    MotionScene {
      name: "52d-karaoke-pop-default",
      reference: None,
      times_ms: &[0, 100, 225, 450, 675, 800, 900],
      setup: |app, t0| karaoke_pop(app, t0, 0),
    },
    // Orbs over several cycles, without reference: the clock reads t + 0.4 s (the screen opened 400 ms before the trigger). `.b2`
    // lasts 4 s (back to start at 3.6 s), `.b3` 6 s, `.b1` 17 s, `.b4` 22 s; `alternate` brings each orb back along its steps on the next cycle.
    MotionScene {
      name: "52e-karaoke-orbs-cycles",
      reference: None,
      times_ms: &[0, 1600, 3600, 5600, 7600, 9600, 11600, 17000],
      setup: |app, t0| karaoke_opened(app, t0 - Duration::from_millis(400)),
    },
    // Anchor 53: dynamic cover color (scenes 53*, motion capture 13-theme-track).
    // 13-theme-track (`samples.json`, trigger at 156.9 ms): the `--md-sys-color-*` variables change at once at 237.7 ms (cover loaded
    // and analyzed, ~81 ms), but the transition of the play button (150 ms `ease`) and that of the `body` background (400 ms, end at 708.6 ms) only
    // start at ~305 ms because of a 62 ms long frame between 237.7 and 300.2 ms. riff-rs starts the transition on arrival of
    // `CoverColor` without simulated wait: the message is therefore dated `THEME_START` = 150 ms after the trigger (305 - 156.9 = 148 ms,
    // fit of the two curves on `samples.json`). Injection offset of the reference images: none, their instants are
    // those of `<scene>-reference.txt`. Color sources: `(0, 128, 152)` at intensity 25 gives the starting primary rgb(182, 198, 201),
    // `(224, 16, 0)` at intensity 56 the arriving one rgb(213, 172, 170) (measured: rgb(212, 172, 170)). Riff derives the intensity from the
    // saturation of the cover (`app.js:1849`), riff-rs reads the setting: hence two intensities. The `body` background does not change in
    // riff-rs (dark theme gray, `scheme.surface`) whereas Riff goes from #0f0f0f to #0d0d0d: only the button transition is visible.
    MotionScene {
      name: "53a-theme-cover",
      reference: Some("13-theme-track"),
      times_ms: &[0, 168, 195, 230, 270, 330, 421, 560, 659],
      setup: |app, t0| cover_theme_change(app, t0, THEME_START, false),
    },
    // Same transition with `intensity_bg`: the background follows the cover and fades in 400 ms (`app.js:1167`). Without reference capture.
    MotionScene {
      name: "53b-theme-cover-background",
      reference: None,
      times_ms: &[0, 60, 150, 250, 400],
      setup: |app, t0| cover_theme_change(app, t0, 0, true),
    },
    // Default theme of a blank Riff: accent `#5247d1` (`app.js:817`), `dark` mode (`app.js:814`), at rest. Without capture.
    MotionScene {
      name: "53c-theme-default",
      reference: None,
      times_ms: &[0],
      setup: |app, _| go(app, Screen::Liked),
    },
    // Anchor 54: switch to mini mode, window and compact layout in one image (scenes 54*, motion capture 14-mini).
    // Window size per instant: `motion_window`. No CSS transition (`MOTION.md:77`): `samples.json` gives body 2031.75x1142.86 at
    // 54.2 ms then 402.12x169.31 at 58.4 ms (trigger at 2.3 ms, i.e. 51.9 and 56.1 ms after it); the switch is set at 54 ms. No
    // injection latency to subtract: `samples.json` and `mark` are on the same page clock. The reference images (f000 at 63 ms)
    // are all after the switch: before 54 ms there is nothing to compare, the sheet then shows the closest image.
    // The reference instants: 63 (f000), 146 (f001), 700 (f013), 2000 (f038).
    MotionScene {
      name: "54a-mini-enter",
      reference: Some("14-mini"),
      times_ms: &[0, 30, 50, 54, 63, 146, 700, 2000],
      setup: |app, _t0| {
        app.update(Message::ToggleMiniMode);
      },
    },
    // 54b: exit, without capture (the 2nd click of 14-mini did not restore the window). `LeaveMiniWindow` gives the window back at 1920x1080;
    // as long as the new size is not received (before 50 ms), the 380 px width keeps the compact layout (`checkCompactLayout`).
    MotionScene {
      name: "54b-mini-out-default",
      reference: None,
      times_ms: &[0, 40, 50, 100],
      setup: |app, _t0| {
        app.update(Message::ToggleMiniMode);
        app.update(Message::ToggleMiniMode);
      },
    },
    // 54c: compact window enlarged, without capture. 600 px > 491.4 logical px (520 CSS px): full layout; 480 px: compact.
    MotionScene {
      name: "54c-mini-expanded-default",
      reference: None,
      times_ms: &[0, 100],
      setup: |app, _t0| {
        app.update(Message::ToggleMiniMode);
      },
    },
    // Anchor 55: lyrics scrolling and active line (scenes 55*, motion capture 15-lyrics).
    // 15-lyrics: trigger at 165.8 ms on the page clock. The start of the transitions is the one given by the fit of the
    // curves of `samples.json` (opacity: 480 ms `inout`, scrolling: 340 ms for 90 px, i.e. 345 ms expected): 1504 ms page for
    // the first jump (the first sample at 1479.2 ms already shows the new line at 0.48 before the transition starts), 3212.7 ms
    // for the second; minus 165.8 ms, 1338 and 3047 ms after the trigger. Latency offset: none (the f009 image, at 1480 ms, is at
    // +62 px of scrolling like the page at 1645 ms). Instants: start, +50, +100, reference image, +247, image, +437, image.
    MotionScene {
      name: "55a-lyrics-jump-1",
      reference: Some("15-lyrics"),
      times_ms: &[1338, 1388, 1438, 1480, 1585, 1657, 1775, 1839],
      setup: |app, t0| lyrics_jump(app, t0, 3, 1338),
    },
    MotionScene {
      name: "55b-lyrics-jump-2",
      reference: Some("15-lyrics"),
      times_ms: &[3047, 3097, 3147, 3224, 3300, 3398, 3490, 3583],
      setup: |app, t0| lyrics_jump(app, t0, 4, 3047),
    },
    // Anchor 56: playback spinner (scenes 56*, motion capture 16-spinner-playback).
    // 16-spinner-playback: `.buffering` forced at t = 0, so the spinner starts at 14 ms (first sample of `path.d`, icon at 0.99
    // opacity); the 500 ms debounce is before. Capture shapes (compared to the profiles by `samples.json`):
    // hexagon, arch, ghost, hence the seed sought. Rotation: at the first sample the 1st point is at 2.727 rad, i.e.
    // 1302 ms on the page clock (`now % 3000`).
    MotionScene {
      name: "56a-spinner-playback",
      reference: Some("16-spinner-playback"),
      times_ms: &[
        14, 100, 306, 527, 722, 952, 1148, 1410, 1735, 2018, 2373, 2856,
      ],
      setup: |app, t0| {
        go(app, Screen::Home);
        waiting_play(app);
        app.play_wait.since = Some(t0 + Duration::from_millis(14) - Duration::from_millis(500));
        app.shape_loop.show(t0 + Duration::from_millis(14));
        app.epoch = t0 + Duration::from_millis(14) - Duration::from_millis(1302);
        app.spinner_seed = seed_for_shapes(&[HEXAGON, ARCH, GHOST]);
      },
    },
    // Real debounce of `updatePlayPauseButton`: the wait starts at t = 0, the spinner at 500 ms. Without reference capture.
    MotionScene {
      name: "56b-spinner-playback-debounce",
      reference: None,
      times_ms: &[0, 250, 499, 500, 541, 640, 760, 1200],
      setup: |app, t0| {
        go(app, Screen::Home);
        waiting_play(app);
        app.play_wait.since = Some(t0);
        app.shape_loop.show(t0 + Duration::from_millis(500));
        app.epoch = t0;
        app.spinner_seed = seed_for_shapes(&[HEXAGON, ARCH, GHOST]);
      },
    },
    // Anchor 57: search loader (scenes 57*, motion capture 17-search-loader).
    // 17-search-loader: the loader exists from 80 ms (first `path.d`, shape loop started) to 500 ms, then the results
    // replace it. Shapes measured on `samples.json` (error 0.02 on the radii): twelve-sided shape with rounded edges (`Cookie12Sided`) that
    // fades toward the hexagon from 80 ms. Rotation: the 1st point is at 5.463 rad at 80 ms, i.e. 2608 ms on the page clock.
    // Beyond 500 ms, no reference: 1300 and 2500 ms show the next step and the rotation turn.
    // Size: the loader measures 92.28 px at 134 ms then 95.99 px: it is `m3ContainerOpen` (`scale(0.96)` toward `none`, 400 ms, view
    // that becomes active, `styles.css:1009`), not the loader's own animation. Not reproduced here (view transition).
    MotionScene {
      name: "57a-search-loader",
      reference: Some("17-search-loader"),
      times_ms: &[80, 150, 250, 350, 450, 500, 1300, 2500],
      setup: |app, t0| {
        search_results(app, SearchFilter::All);
        all_page(app).tracks.clear();
        all_page(app).loading = true;
        app.shape_loop.show(t0 + Duration::from_millis(80));
        app.epoch = t0 + Duration::from_millis(80) - Duration::from_millis(2608);
        app.spinner_seed = seed_for_shapes(&[COOKIE12, HEXAGON]);
      },
    },
    // Anchor 58: list entries and cards m3FadeUp (scenes 58*-default, without motion capture).
    // `m3FadeUp` (`styles.css:1016`): opacity 0 and translateY(10px) toward rest, `cubic-bezier(0.2, 0, 0, 1)`. The start of each scene is
    // set here (`entry_motion`, disabled in the bench): the instant t = 0 is the node insertion, `backwards`/`both` keep it at the start frame.
    // 58a (`.mix-card`) and 58d (`.track-loading-overlay`) have no scene: no `.mix-card` node is created by `app.js` (the class is
    // only in two hover and ripple selectors) and `#track-loading-overlay { display: none !important }` (`styles.css:9598`).
    // Search artist card: 260 ms without offset. At 260 ms the card is at rest (no pose).
    MotionScene {
      name: "58b-card-artist-default",
      reference: None,
      times_ms: &[0, 65, 130, 195, 259, 260, 600],
      setup: |app, t0| {
        search_results(app, SearchFilter::All);
        artist_on_top(app);
        app.entry_motion.artist = Some(t0);
      },
    },
    // Title rows: opacity only (`transform: none !important`, `styles.css:1588`), 350 ms, 30 ms offset per rank up to rank 8.
    // The 8th row starts at 210 ms and ends at 560 ms; at 45 ms rows 1 and 2 have started, the next ones wait at opacity 0.
    MotionScene {
      name: "58c-lines-default",
      reference: None,
      times_ms: &[0, 45, 120, 175, 350, 559, 560, 800],
      setup: |app, t0| {
        liked_capture(app);
        app.entry_motion.rows = Some(t0);
      },
    },
    // Playlist choice: 200 ms, offset `idx * 25 ms` (`app.js:13543`). Six playlists: the last choice starts at 125 ms and ends at 325 ms.
    MotionScene {
      name: "58e-choice-playlist-default",
      reference: None,
      times_ms: &[0, 60, 125, 225, 324, 325, 600],
      setup: |app, t0| {
        liked_capture(app);
        app.data.playlists = (0..6)
          .map(|n| {
            playlist(
              &format!("pl-{n}"),
              ["Nuit", "Route", "Focus", "Sport", "Cuisine", "Calme"][n],
              (n * 20)..(n * 20 + 12 + n),
            )
          })
          .collect();
        app.ui.modal = Some(Modal::AddToPlaylist {
          tracks: tracks(0..1),
        });
        app.entry_motion.picks = Some(t0);
      },
    },
    // Anchor 59: cover halo of the playback bar, ring and morphing shape (scenes 59*, without dedicated motion capture).
    // Clock: the Riff halo advances frame by frame (`m3cLoop`, `app.js:16953`). The bench cannot render the instant t by a
    // formula: `setup` therefore replays, from t0, frames at a fixed step of 1000/240 ms (240 Hz base of the scheduling) on
    // `app.visuals.shape`, with the same `CoverShape::advance` as the application. Events (pause, hover) are set on the frames
    // that follow their instant. The number of frames is `floor(t * 240 / 1000)` (`halo_frames`): the rendered state is that of the last
    // frame before t (4.2 ms of lag at most). `t` is read from `MOTION_AT`, set by the bench before each `setup`.
    // Riff values (recomputed by replaying the loop `app.js:16953-16986` at 240 Hz, see the report): rotation = 2π/14000 *
    // sum(speed * 4.17 ms), speed 0.25 then * 0.9 gap per frame toward 1; phase = 0.0075 * 4.17 ms per frame during playback.
    // 59a: playback from a new halo (speed 0.25 toward 1, phase 0, shape 0 held 2000 ms then faded in 1250 ms, `shapes.js:305-306`).
    MotionScene {
      name: "59a-bar-halo-playback-default",
      reference: None,
      times_ms: &[0, 250, 500, 1000, 2000, 3250],
      setup: |app, _t0| halo_replay(app, 0, true, |_| false),
    },
    // 59b: pause at t = 0 after an established playback (2500 ms: speed 1, phase advanced, shape at 40% of its transition). Riff:
    // `targetRate` goes to 0.25 (`app.js:16791`), the phase no longer moves (`app.js:16980`), the loop stops when `rotRate` is at
    // 0.25 to within 0.01 (`app.js:16983`, about 130 ms at 240 Hz): the shape stays frozen at the last drawing.
    MotionScene {
      name: "59b-bar-halo-pause-default",
      reference: None,
      times_ms: &[0, 17, 50, 100, 200, 400, 1000],
      setup: |app, _t0| halo_replay(app, 600, false, |_| false),
    },
    // 59c: mouse on the cover entered at t = 0 and left at 300 ms, established playback (speed 1). Riff: `hoverProgress += diff * 0.2`
    // per frame, stop below 0.002 (`app.js:16958-16964`); cover * (1 + 0.16 h), center raised by 4 h px (`app.js:16863-16866`).
    MotionScene {
      name: "59c-bar-halo-hover-default",
      reference: None,
      times_ms: &[0, 8, 17, 33, 67, 150, 300, 317, 350, 450],
      setup: |app, _t0| halo_replay(app, 120, true, |frame| (1..=72).contains(&frame)),
    },
    // 59d: a full shape change, fixed seed 49_734_321 (`CoverShape`): t = 0 is the frame where `now - start >= 2000` (draw of
    // the next shape, `app.js:16858`), the `easeInOutCubic` transition lasts 1250 ms (`shapes.js:280`, `306`), the shape is then held
    // until 2000 ms (next draw).
    MotionScene {
      name: "59d-bar-halo-shape-default",
      reference: None,
      times_ms: &[0, 300, 625, 950, 1250, 2000],
      setup: |app, _t0| halo_replay(app, 480, true, |_| false),
    },
    // 59e: compact window in playback from a new halo (`body.mini`, 120 px canvas brought to 24vmin, `styles.css:7031-7050`).
    MotionScene {
      name: "59e-halo-compact-default",
      reference: None,
      times_ms: &[0, 1000, 2500],
      setup: |app, _t0| {
        app.window.enter_mini();
        resize(app, riff_app::window::MINI_SIZE);
        halo_replay(app, 0, true, |_| false);
      },
    },
    // 59f: full hover with a tip of the shape upward (479 playback frames: rotation 0.88 rad, the tip of shape 0 at
    // -144 degrees goes to -93 degrees). `.playbar` and `.playbar-left` have `overflow: visible` (`styles.css:2862`, `5387`): the enlarged ring
    // (x 1.16) and raised by 4 px exceeds the top edge of the bar (y 989.3); only the image and its mask are cut at the bar.
    MotionScene {
      name: "59f-bar-halo-hover-tip-default",
      reference: None,
      times_ms: &[0, 150, 300],
      setup: |app, _t0| halo_replay(app, 479, true, |_| true),
    },
    // Anchor 60: background mesh meshFloat (scenes 60*, without motion capture).
    // Blank Riff (`#5247d1`, brightness 20, intensity 85, dark mode) with `mesh_gradient` enabled (`getAdv('mesh_gradient', false)`, `app.js:1673`) and
    // default `riff_mesh_cfg` (`app.js:16133`: points (20, 0) and (85, 5), speed 0, blur 0). Layer: `inset: -40px` (`styles.css:160`), i.e.
    // 1960 x 1160 CSS px for the 1920 x 1080 window; one CSS pixel is worth 0.945 screen px. Expected values, `p` = progress of `meshFloat`:
    // at 0, `scale(1) translate(0, 0)`; at 50% of the forward pass, `scale(1.06) translate(2%, 1.5%)`; at 100%, `scale(1.03) translate(-1.5%, 1%)`.
    // Alphas in dark: 0.55 and 0.45 (`app.js:1703-1704`) at brightness 100%.
    // 60a: speed 0 ("0 (static)", `app.js:16163`), `--mesh-speed: 0s`: no animation, `scale(1) translate(0, 0)`.
    MotionScene {
      name: "60a-mesh-static-default",
      reference: None,
      times_ms: &[0],
      setup: |app, t0| mesh_scene(app, t0, 0.0, 0.0),
    },
    // 60b: speed 20, `120 / (20 * 0.2 + 1)` = 24 s per pass (`app.js:16149`), `alternate`: the return also lasts 24 s. Instants and
    // expected transform (each segment has its curve `cubic-bezier(0.42, 0, 0.58, 1)`: 0.5 at mid-segment):
    //   0 ms (p 0)       scale 1,000  translate (0 %, 0 %)
    //   6000 ms (p 0,25) scale 1,030  translate (1,0 %, 0,75 %)  : mi-segment 0 -> 50 %
    //   12000 ms (p 0.5) scale 1.060  translate (2.0%, 1.5%)   : key 50%
    //   18000 ms (p 0,75) scale 1,045 translate (0,25 %, 1,25 %) : mi-segment 50 % -> 100 %
    //   24000 ms (p 1)   scale 1.030  translate (-1.5%, 1.0%)  : key 100%
    //   36000 ms (p 1.5) scale 1.060  translate (2.0%, 1.5%)   : return, `alternate` replays the forward pass in reverse
    //   48000 ms (p 2)   scale 1.000  translate (0%, 0%)       : back to rest
    MotionScene {
      name: "60b-mesh-floating-default",
      reference: None,
      times_ms: &[0, 6000, 12_000, 18_000, 24_000, 36_000, 48_000],
      setup: |app, t0| mesh_scene(app, t0, 20.0, 0.0),
    },
    // 60c: `filter: blur(30px)` (`--mesh-blur`, `styles.css:165`) at speed 0, `scale(1) translate(0, 0)`. The blur applies in the frame of the
    // layer (before `transform`), `blur(30px)` = standard deviation of 30 CSS px; the layer edge, 40 px from the window, lets through the background
    // of `body`: at the middle of the top window edge the layer keeps phi(40 / 30) = 91% of its weight. Without blur: see 60a. 60f: 60 px (maximum).
    MotionScene {
      name: "60c-mesh-blur-default",
      reference: None,
      times_ms: &[0],
      setup: |app, t0| mesh_scene(app, t0, 0.0, 30.0),
    },
    MotionScene {
      name: "60f-mesh-blur-max-default",
      reference: None,
      times_ms: &[0],
      setup: |app, t0| mesh_scene(app, t0, 0.0, 60.0),
    },
    // 60g: mesh active under the context menu of a row (capture 14b), nothing playing, one instant. The menu must show in full with
    // its background: the veil and the layer backgrounds set after the mesh do not share its bounds (`iced_graphics::layer::Stack::merge`).
    MotionScene {
      name: "60g-mesh-menu-default",
      reference: None,
      times_ms: &[0],
      setup: |app, t0| {
        mesh_scene(app, t0, 0.0, 0.0);
        context_menu_liked(app);
      },
    },
    // 60d: color change at t = 0 (accent `#5247d1` toward `#d14752`), speed 20 (period 24 s), layer started from 12 s (scale 1.06
    // just before the change). `updateMeshGradient` sets `opacity: 1` on the other layer and `opacity: 0` on the old one (`app.js:1721-1722`);
    // `.bg-mesh-layer[style*="opacity: 0"] { display: none !important }` (`styles.css:11750`) hides the old one at once, and the new one, which
    // was coming out of `display: none`, has no transition or animation running: a clean cut to the new color (0.55 and 0.45 alpha, no
    // intermediate image) and `meshFloat` restarts from 0% (`meshKey` changes, `app.js:1695`). Expected: t 0 `scale(1)`, 125 ms p 0.005 (scale
    // 1.0000), 600 ms p 0.025 (scale 1.0007), 6000 ms p 0.25 `scale(1.03) translate(1%, 0.75%)`, i.e. far from 1.06 before the change.
    // The 500 ms `ease` fade (`styles.css:9186-9193`) only plays for the very first `updateMeshGradient` enabled after loading, when
    // no layer has an inline style (`index.html:309-310`): it has no scene here. Its curve is in `visuals::mesh::layer_fade`
    // (0, 0.80 at 250 ms, 1 at 500 ms), not wired.
    MotionScene {
      name: "60d-mesh-fade-default",
      reference: None,
      times_ms: &[0, 125, 250, 375, 500, 600, 6000],
      setup: |app, t0| {
        mesh_scene(app, t0 - Duration::from_secs(12), 20.0, 0.0);
        app.update(Message::Settings(SettingsMessage::AccentInput(
          "#d14752".to_string(),
        )));
        let (body, play) = theme_fade_targets(&app.theme);
        app.theme_fade = ThemeFade::at(body, play);
        // `update` dates the change at the real instant of the bench: we bring it back to `t0`.
        assert!(
          app
            .visuals
            .mesh_started
            .is_some_and(|started| started > t0 - Duration::from_secs(12))
        );
        app.visuals.mesh_started = Some(t0);
      },
    },
    // 60e: "Configure" panel of the mesh in the theme settings, speed 20 (period 24 s), `.mesh-preview-bg`: `inset: -20px`
    // (`styles.css:6891`), same `meshFloat` as the background since the panel opened, same blur. Expected transform as in 60b:
    // 0 ms `scale(1)`, 12000 ms `scale(1.06) translate(2 %, 1,5 %)`, 24000 ms `scale(1.03) translate(-1,5 %, 1 %)`.
    MotionScene {
      name: "60e-mesh-preview-default",
      reference: None,
      times_ms: &[0, 12_000, 24_000],
      setup: |app, t0| {
        mesh_scene(app, t0, 20.0, 0.0);
        settings(app, Category::Theme);
        app.ui.prefs.mesh_open = true;
        app.ui.prefs.mesh_opened = Some(t0);
      },
    },
    // Anchor 61: artist page, cookie badge and loader on the app clock, enter of the tabs artistPaneSlideIn (scenes 61*-default, without motion capture).
    // 61a: badge `cookieBadgeRotate 14s linear infinite` (`styles.css:1899-1918`), started at t0 (`hidden` removed, `app.js:12060`). Angle = t / 14000 * 360 deg,
    // clockwise. The shape `m3-cookie-8` has eight lobes (`app.js:366`): it overlaps itself every 45 deg, only instants outside
    // multiples of 45 deg distinguish it from rest. Expected: 0 ms 0 deg (rest); 875 ms 22.5 deg (half lobe, lobes and hollows swapped);
    // 3500 ms 90 deg (same as rest); 6125 ms 157.5 deg (half lobe); 10500 ms 270 deg (same as rest); 14000 ms 360 deg (turn finished, rest).
    // The check mark does not rotate (`.m3-cookie-check-icon` outside `.m3-cookie-shape`).
    MotionScene {
      name: "61a-badge-default",
      reference: None,
      times_ms: &[0, 875, 3500, 6125, 10_500, 14_000],
      setup: |app, t0| {
        artist_capture(app);
        app.artist_motion.badge = Some(t0);
      },
    },
    // 61b: Albums tab, `artistPaneSlideIn 260ms cubic-bezier(0.2, 0, 0, 1) both` (`styles.css:2083-2086`, `2127-2129`) started at t0 (click on the tab,
    // `app.js:11911-11918`). Origin: center of the panel. Expected values (x = 0.6 s (1-s)^2 + s^3, y = 3 s^2 - 2 s^3, `translateY` = 9.45 px screen
    // x (1 - y), scale = 0.99 + 0.01 y): 0 ms y = 0 (opacity 0, 9.45 px, 0.99); 26 ms y = 0.156 (7.97 px, 0.9916); 65 ms y = 0.607 (3.71 px, 0.9961);
    // 130 ms y = 0.878 (1.15 px, 0.9988); 259 ms y = 1.000; 260 ms and 600 ms: rest (no transform).
    MotionScene {
      name: "61b-tab-albums-default",
      reference: None,
      times_ms: &[0, 26, 65, 130, 259, 260, 600],
      setup: |app, t0| {
        artist_capture(app);
        app.ui.artist.tab = ArtistTab::Albums;
        app.artist_motion.pane = Some(t0);
      },
    },
    // 61c: page loader (`renderM3Loader`, `app.js:11846-11880`) started at t0: one shape per 1200 ms (rank = t / 1200), a turn every 4 s (angle = t / 4000 * 360 deg,
    // Riff phase `now % 4000` on the page clock, not reproducible: here 0 at the start). Expected: 0 ms shape 0, 0 deg; 600 ms shape 0, 54 deg;
    // 1200 ms forme 1, 108 deg ; 2400 ms forme 2, 216 deg ; 3600 ms forme 3, 324 deg ; 4000 ms forme 3, 360 deg.
    MotionScene {
      name: "61c-loader-default",
      reference: None,
      times_ms: &[0, 600, 1200, 2400, 3600, 4000],
      setup: |app, t0| {
        artist_capture(app);
        let view = &mut app.ui.artist;
        *view = ArtistView {
          name: view.name.clone(),
          loading: true,
          ..ArtistView::default()
        };
        app.artist_motion.loader = Some(t0);
      },
    },
    // 61d: Tracks tab ("Popular Songs"), same values as 61b.
    MotionScene {
      name: "61d-tab-tracks-default",
      reference: None,
      times_ms: &[0, 26, 65, 130, 259, 260, 600],
      setup: |app, t0| {
        artist_capture(app);
        app.artist_motion.pane = Some(t0);
      },
    },
    // Anchor 62: lists, equalizer bars spBarEq, row hover, sbRowFadeIn entry of the side library (scenes 62*-default, without motion capture).
    // Liked tracks of capture 05 with the 2nd row playing: its equalizer bars and the hover of the 4th row are visible.
    // 62a: playing bars (`spBarEq`, `styles.css:1711-1721`). The animation starts at t = 0 (`.playing` set by `highlightPlayingRow`); each bar
    // stays at 100% during its delay (`fill-mode: none`), then goes from 20% to 100% in `ease-in-out`, alternating. Expected heights in % of 14 px
    // (b1 delay 100 ms/750 ms, b2 300/550, b3 0/850, b4 200/650): t=0 [100,100,20,100]; 150 [21,100,25,100]; 300 [32,20,41,24];
    // 500 [65,42,72,55]; 800 [99,99,99,99]; 1100 [81,66,86,75] (b1 and b3 go back down); 1400 [32,20,41,24]; 1700 [23,66,20,36].
    MotionScene {
      name: "62a-bars-playback-default",
      reference: None,
      times_ms: &[0, 150, 300, 500, 800, 1100, 1400, 1700],
      setup: |app, t0| {
        liked_capture(app);
        app.player.current = Some(app.data.favorites[1].clone());
        app.playback.is_playing = true;
        app.bars_motion.restart(t0, true);
      },
    },
    // 62b: pause at 600 ms (`body.is-playing` removed: `animation-play-state: paused` and `height: 35% !important`), resume at 1200 ms where the animation
    // had stopped (elapsed time 600 ms). Expected: t=300 [32,20,41,24]; 590 [80,64,84,73]; 1000 and 1190 [35,35,35,35]; 1300 (700 ms
    // elapsed) [93,88,95,91]; 1500 (900 ms) [99,99,99,99]; 1800 (1200 ms) [65,42,72,55].
    MotionScene {
      name: "62b-bars-pause-resume-default",
      reference: None,
      times_ms: &[300, 590, 700, 1000, 1190, 1300, 1500, 1800],
      setup: |app, t0| {
        liked_capture(app);
        app.player.current = Some(app.data.favorites[1].clone());
        app.playback.is_playing = true;
        app.bars_motion.restart(t0, true);
        app
          .bars_motion
          .set_running(false, t0 + Duration::from_millis(600));
        app
          .bars_motion
          .set_running(true, t0 + Duration::from_millis(1200));
      },
    },
    // 62c: hover of the 4th row. `.track-row { transition: background-color 140ms ease !important }` (`styles.css:1589`) toward `surface-container`
    // (`styles.css:1613`), in both directions. Expected background opacity (ease at p = t/140): t=0 0; 35 0.409; 70 0.802; 105 0.961; 140 1.
    // Enter: pointer arrived at t = 0. Exit (next scene): pointer left at t = 0, background at 1 before, so `1 - ease(p)`:
    // t=0 1 ; 35 0,591 ; 70 0,198 ; 105 0,040 ; 140 0.
    MotionScene {
      name: "62c-hover-line-enter-default",
      reference: None,
      times_ms: &[0, 35, 70, 105, 140, 300],
      setup: |app, t0| {
        liked_capture(app);
        app.player.current = Some(app.data.favorites[1].clone());
        app.playback.is_playing = false;
        let key = (ListId::Favorites, 3);
        app.ui.row_hover = Some(key);
        app.ui.row_fade.set(key, 1.0, t0, motion::ROW_HOVER);
      },
    },
    MotionScene {
      name: "62c-hover-line-out-default",
      reference: None,
      times_ms: &[0, 35, 70, 105, 140, 300],
      setup: |app, t0| {
        liked_capture(app);
        app.player.current = Some(app.data.favorites[1].clone());
        app.playback.is_playing = false;
        let key = (ListId::Favorites, 3);
        app
          .ui
          .row_fade
          .set(key, 1.0, t0 - Duration::from_secs(1), motion::ROW_HOVER);
        app.ui.row_fade.set(key, 0.0, t0, motion::ROW_HOVER);
      },
    },
    // 62d: click on the "Queue" tab of the side library. `sbRowFadeIn 240ms cubic-bezier(0.2, 0, 0, 1) both` (`styles.css:11595`), offset
    // `min(i, 12) * 20ms`, `i` = rank among the `.sb-lib-row` (the three section labels do not count: "Now playing" = rank 0, the tracks
    // next 1, 2, ...). Expected opacity, translateY (CSS px), scale for rank 0: t=0 (0, 8, 0.985); 20 (0.10, 7.2, 0.9865); 60 (0.607, 3.14, 0.9941);
    // 100 (0.817, 1.46, 0.9973); 160 (0.953, 0.37, 0.9993); 240 at rest. Rank 2: t=0 and 20 (0, 8, 0.985); 60 (0.10, 7.2, 0.9865); 100 (0.607,
    // 3.14, 0.9941); 160 (0.878, 0.98, 0.9982); 240 (0.99, 0.08, 0.9998); 300 at rest. Rank 12 and up: starts at 240 ms, rest at 480 ms.
    MotionScene {
      name: "62d-library-tab-default",
      reference: None,
      times_ms: &[0, 20, 60, 100, 160, 240, 300, 480],
      setup: |app, t0| {
        go(app, Screen::Home);
        app.update(Message::Ui(UiMessage::SidebarTab(SidebarTab::Queue)));
        app.entry_motion.sidebar = Some(t0);
      },
    },
    // Anchor 63: panel entries, settings sections settingsIn, karaoke panel tvk-panel-in, search error m3ErrFadeIn (scenes 63*-default, without motion capture).
    // 63a: settings category change (Interface to Theme, `app.js:17657`), start at t = 0. `settingsIn`: opacity 0 and
    // `translateY(6px)` toward rest, 200 ms `ease` on the single segment (`styles.css:7349-7351`). Expected values (opacity, offset in
    // CSS px): 0 ms 0 and 6; 50 ms 0.41 and 3.55; 100 ms 0.80 and 1.19; 150 ms 0.96 and 0.24; 199 ms and 200 ms 1 and 0; 500 ms rest.
    // The offset stays at 6 px as long as `ease` has not left 0. Only the section moves: neither the left menu nor the page title.
    // Opening the window on the last category (44*) replays nothing: the 04-settings capture keeps the section at opacity 1.
    MotionScene {
      name: "63a-settings-category-default",
      reference: None,
      times_ms: &[0, 50, 100, 150, 199, 200, 500],
      setup: |app, t0| {
        settings_behind(app);
        go(app, Screen::Settings);
        app.update(Message::Settings(SettingsMessage::OpenCategory(
          Category::Theme,
        )));
        app.entry_motion.section = Some(t0);
      },
    },
    // 63b: the karaoke panel opens on hover of `#tvk-top-hover-zone` (`app.js:7476`, `7495`), start at t = 0. The values of
    // `tvk-panel-in` are not seen: `.open` sets `transform` and `opacity` as `!important`, which override the animation. What plays
    // is the 380 ms transition `cubic-bezier(0.22, 1, 0.36, 1)` on `clip-path` and `transform`, of 180 ms `ease` on `opacity`. No
    // overshoot: y1 = y2 = 1, the curve rises without passing 1. Expected values (visible clip, offset in CSS px, scale,
    // opacity): 0 ms 0, -18, 0.98, 0; 40 ms 0.42, -10.5, 0.988, 0.35; 90 ms 0.74, -4.6, 0.995, 0.80; 180 ms 0.95, -0.9, 0.999, 1;
    // 260 ms 0.99, -0.1, 1, 1; 340 ms 1, 0, 1, 1; 380 ms and 600 ms rest. The clip is a share of `height + 20 px` from the top.
    MotionScene {
      name: "63b-karaoke-panel-open-default",
      reference: None,
      times_ms: &[0, 40, 90, 180, 260, 340, 380, 600],
      setup: |app, t0| {
        karaoke_motion(app);
        app.lyrics.panel_motion = motion::TvkPanelMotion::launched();
        app.lyrics.panel_motion.set_open(true, t0);
        app.lyrics.tvk_panel = true;
      },
    },
    // 63b, closing: `.open` is removed, same transitions in reverse, `opacity 260ms ease 80ms` (the panel stays opaque 80 ms) and
    // `visibility` holds 380 ms (`styles.css:8863-8866`). Expected values: 0 ms rest; 40 ms clip 0.58, -7.5, 0.992, opacity 1;
    // 80 ms 0,30, -12,5, 0,986, 1 ; 150 ms 0,09, -16,5, 0,982, 0,55 ; 210 ms 0,02, -17,6, 0,981, 0,20 ; 340 ms 0, -18, 0,98, 0 ; 380 ms absent.
    MotionScene {
      name: "63b-karaoke-panel-close-default",
      reference: None,
      times_ms: &[0, 40, 80, 150, 210, 340, 379, 380],
      setup: |app, t0| {
        karaoke_motion(app);
        app.lyrics.panel_motion = motion::TvkPanelMotion::launched();
        app
          .lyrics
          .panel_motion
          .set_open(true, t0 - Duration::from_secs(1));
        app.lyrics.panel_motion.set_open(false, t0);
        app.lyrics.tvk_panel = false;
      },
    },
    // 63c: search error, the box is created at t = 0 by `stopM3SearchLoaderWithError` (`app.js:9982`). `m3ErrFadeIn`: 320 ms `ease`
    // after a 220 ms delay, the box is invisible before (`opacity: 0` base, `styles.css:10441`). Expected values (opacity, offset
    // in CSS px): 0, 219 and 220 ms 0 and 8; 300 ms 0.41 and 4.73; 380 ms 0.80 and 1.58; 460 ms 0.96 and 0.32; 540 ms 1 and 0; 800 ms rest.
    // The error icon and the loader shape are not part of this scene (`m3-search-error-icon`, another transition).
    MotionScene {
      name: "63c-search-error-default",
      reference: None,
      times_ms: &[0, 219, 220, 300, 380, 460, 540, 800],
      setup: |app, t0| {
        search_results(app, SearchFilter::All);
        all_page(app).tracks.clear();
        all_page(app).albums.clear();
        all_page(app).error = Some("Offline: no internet connection".to_string());
        app.entry_motion.error = Some(t0);
      },
    },
    // Anchor 64: connected audio editor connectedExpand and connectedCollapse, tabs audioPanelIn, sleep timer dot sleepDot (scenes 64*-default, without motion capture).
    // 64a: `connectedExpand 320ms (0.2,0,0,1)` (`styles.css:7585`, `7589`): the top of the card rises from the bottom, `connectedContentIn` (`styles.css:7587`,
    // `7591`) holds the header and `.audio-modal-layout` at opacity 0 and `translateY(8px)` up to 30% (96 ms), then the curve runs from 30% to 100%.
    // `audioPanelIn 220ms` also replays (the card leaves `display: none`, `app.js:14983-14987`). Start at t0, Speed & Pitch tab (`app.js:14991`).
    // Expected values (share of the visible card, content opacity, `translateY` in CSS px):
    //   0 ms : 0 %, 0, 8 ; 48 ms : 35,1 %, 0, 8 ; 96 ms : 68,8 %, 0, 8 ; 144 ms : 84,4 %, 0,534, 3,73 ; 192 ms : 92,9 %, 0,827, 1,38 ;
    //   240 ms: 97.5%, 0.946, 0.44; 288 ms: 99.6%, 0.993, 0.06; 320 ms: whole card at rest (identical to 32b).
    MotionScene {
      name: "64a-audio-open-default",
      reference: None,
      times_ms: &[0, 48, 96, 144, 192, 240, 288, 320, 400],
      setup: |app, t0| {
        audio_open(app, AudioTab::Tempo);
        app.ui.audio.motion.open(t0);
      },
    },
    // 64b: `.connected-closing`: `connectedCollapse 200ms (0.2,0,0,1)` (`styles.css:7586`, `7590`) and `connectedContentOut 120ms (0.2,0,0,1)`
    // (`styles.css:7588`, `7592`), card removed at 200 ms (`app.js:14963-14967`). Start at t0.
    // Expected values (visible share, content opacity, `translateY` in CSS px):
    //   0 ms: 100%, 1, 0; 60 ms: 31.2%, 0.122, 3.51; 120 ms: 7.1%, 0, 4; 200 ms and after: card removed.
    MotionScene {
      name: "64b-audio-close-default",
      reference: None,
      times_ms: &[0, 60, 120, 199, 200, 260],
      setup: |app, t0| {
        audio_open(app, AudioTab::Tempo);
        app.ui.modal = None;
        app.ui.audio.motion.close(t0);
      },
    },
    // 64c: `.audio-panel.active`: `audioPanelIn 0.22s (0.2,0,0,1)` (`styles.css:7679-7680`), from `opacity: 0; translateY(6px)` to identity, start on the click
    // of the tab (`app.js:14785-14790`): Speed & Pitch to Audio FX. The card is at rest.
    // Expected values (panel opacity, `translateY` in CSS px):
    //   0 ms: 0, 6; 55 ms: 0.607, 2.36; 110 ms: 0.878, 0.73; 165 ms: 0.975, 0.15; 220 ms and after: 1, 0 (identical to 32c).
    MotionScene {
      name: "64c-audio-tab-default",
      reference: None,
      times_ms: &[0, 55, 110, 165, 220, 300],
      setup: |app, t0| {
        audio_open(app, AudioTab::Effects);
        app.ui.audio.motion.switch_panel(t0, false);
      },
    },
    // 64d: `#sleep-timer-status.active::before`: 6 px dot, `sleepDot 2s ease-in-out infinite` (`styles.css:9887-9898`), `0%, 100%` opacity 0.35 and
    // scale 0.75, `50%` opacity 1 and scale 1, `ease-in-out` per segment. Start when the timer becomes active (`app.js:15335-15341`): t0. Timer
    // "End of track" (fixed text, the countdown reads the real clock). Expected values (opacity, scale, diameter in CSS px):
    //   0 ms : 0,35, 0,75, 4,5 ; 500 ms : 0,675, 0,875, 5,25 ; 1000 ms : 1, 1, 6 ; 1500 ms : 0,675, 0,875, 5,25 ; 2000 ms : 0,35, 0,75, 4,5.
    MotionScene {
      name: "64d-audio-timer-point-default",
      reference: None,
      times_ms: &[0, 500, 1000, 1500, 2000],
      setup: |app, t0| {
        audio_open(app, AudioTab::Sleep);
        app.ui.audio.sleep = SleepTimer::EndOfTrack;
        app.ui.audio.motion.start_dot(t0);
      },
    },
    // Anchor 65: buttons, rippleOut wave on click, `.pressed` state held 180 ms, hover --hl and radius of the generic buttons (scenes 65*-default, without motion capture).
    // 65a: `rippleOut` wave on `#btn-toggle-queue-panel` (`.btn-icon-pill`, 36 px CSS = 34.02 screen px, home, panel open). Left click at
    // t0 at point (6, 9) of the button (`app.js:2622-2638`): diameter = 2 x distance to the farthest corner (bottom-right corner: dx 28.02, dy 25.02 =
    // 37.57 px radius). `rippleOut .55s cubic-bezier(.2, 0, 0, 1) forwards` (`styles.css:7503-7504`): scale 0 to 1 and opacity .16 to 0 on the
    // same curve (a single pair of keyframes), removed at `animationend` (550 ms), `filter: blur(2px)`, clipped by `overflow: hidden` at the button radius.
    // Expected values (radius in screen px, opacity at the center, progress of the curve):
    //   0 ms : 0, 0,160, 0 ; 70 ms : 9,94, 0,118, 0,2646 ; 140 ms : 23,12, 0,062, 0,6154 ; 275 ms : 32,98, 0,020, 0,8778 ;
    //   410 ms: 36.61, 0.004, 0.9745; 550 ms and after: no wave (the button only has its hover).
    MotionScene {
      name: "65a-ripple-default",
      reference: None,
      times_ms: &[0, 70, 140, 275, 410, 550, 700],
      setup: |app, t0| {
        go(app, Screen::Home);
        app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
        app.ui.controls.ripple(
          icons::QUEUE_LIST,
          Point::new(6.0, 9.0),
          Size::new(34.02, 34.02),
          t0,
        );
      },
    },
    // 65b: `.pressed` held after a brief click on the same button: `pointerdown` at t0 (`app.js:2610`), `pointerup` at 60 ms, the class starts
    // `max(0, PRESS_MIN - 60) = 120 ms` after release, i.e. at 180 ms from t0 (`app.js:2615-2616`). `on-surface` background 12% over 180 ms `ease`: the rule
    // `:is(...)` of `styles.css:7508-7509` (`background-color .18s ease !important`) beats the 150 ms of `.pressed` (`styles.css:6239-6246`). Rise from 0 to 180 ms, class start at 180 ms, fall from 180 to 360 ms. The wave of the same click is set too.
    // Expected progress of the `.pressed` background (0 = rest background, 1 = `on-surface` at 22.56%):
    //   0 ms: 0; 90 ms: 0.802; 179 ms: 1 (still held); 270 ms: 0.198; 359 ms: 0 (0.0003); 360 ms and after: 0.
    MotionScene {
      name: "65b-pressed-default",
      reference: None,
      times_ms: &[0, 90, 179, 270, 359, 360, 400],
      setup: |app, t0| {
        go(app, Screen::Home);
        app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
        app.ui.controls.press(icons::QUEUE_LIST, t0);
        app
          .ui
          .controls
          .release(icons::QUEUE_LIST, t0 + Duration::from_millis(60));
      },
    },
    // 65c: hover of a generic pill (`button::filled` "Save" of the rename dialog; `.btn-pill-primary`: `border-radius 28px` capped at
    // 20 px toward `18px`, `styles.css:7511`, `7519`). Enter at t0: background in `.18s ease`, radius in `.22s (.2, 0, 0, 1)` (`styles.css:7509`).
    // riff-rs keeps the rest radius of `tokens::radius::BUTTON` (13.23 px) and removes the 2 CSS px (1.89 px) that Riff loses.
    // Expected values (progress of `--hl`: `on-surface` 8% on the `primary` rest background, i.e. (180,159,224) toward (183,164,225) for `on-surface` #e2e2e9; radius in screen px):
    //   0 ms: 0, 13.23; 45 ms: 0.4085 (181,161,224), 12.26; 90 ms: 0.8023 (183,163,225), 11.70; 180 ms: 1 (184,164,225), 11.36; 220 ms and after: 1, 11.34.
    MotionScene {
      name: "65c-hover-pill-default",
      reference: None,
      times_ms: &[0, 45, 90, 180, 220, 400],
      setup: |app, t0| {
        rename_dialog(app);
        let key = motion::button_key("chrome.rs", "Save", 0);
        app.ui.controls.set(key, true, t0);
      },
    },
    // 65d: hover of a generic round button (`button::icon` "presets" of the collapsed sidebar, 32 px; `.rail-icon-btn`: `50%` toward `40%`,
    // `styles.css:7514`, `7520`). Same transitions as 65c; the radius loses 10% of the side (3.2 px) on the riff-rs rest radius (13.23 px).
    // Expected values (progress of `--hl`: `on-surface` 8% on the transparent rest background, i.e. a rail background going from 26 up to 42; radius in screen px):
    //   0 ms: 0, 26, 13.23; 45 ms: 0.4085, 32.5, 11.59; 90 ms: 0.8023, 38.8, 10.64; 180 ms: 1, 42, 10.07; 220 ms and after: 1, 42, 10.03.
    MotionScene {
      name: "65d-hover-round-default",
      reference: None,
      times_ms: &[0, 45, 90, 180, 220, 400],
      setup: |app, t0| {
        app.data.sidebar_width = riff_app::library::SIDEBAR_COLLAPSED_WIDTH;
        go(app, Screen::Home);
        drop(app.view());
        let key = motion::button_key("chrome.rs", icons::DISCOVER_TUNE, 0);
        app.ui.controls.set(key, true, t0);
      },
    },
    // 65e: wave on the "Save" pill (70 x 36 px measured on 65c), click 3 px from the left edge and 5 px from the top: the wave is bigger than the button and must follow
    // the rounded corners (clip `overflow: hidden` at the current radius). Same instants and curve as 65a; radius at 0 / 70 / 140 / 275 ms, `reach` = hypot(67, 31) = 73.82 px:
    //   0, 19,53 (73,82 x 0,2646), 45,43, 64,80.
    MotionScene {
      name: "65e-ripple-pill-default",
      reference: None,
      times_ms: &[0, 70, 140, 275, 550],
      setup: |app, t0| {
        rename_dialog(app);
        let key = motion::button_key("chrome.rs", "Save", 0);
        app
          .ui
          .controls
          .ripple(key, Point::new(3.0, 5.0), Size::new(70.0, 36.0), t0);
      },
    },
    // Anchor 66: centered karaoke panel, tvk-panel transition, offset of .tvk-panel-inner, search error icon (scenes 66*-default, without motion capture).
    // 66a: opening of the karaoke panel (`.open` set, `app.js:7476`, `7495`), start at t = 0. Placement `styles.css:8839-8847`: top of the
    // window, centered, width `min(380px, 100vw - 32px)`, bottom corners of 28 px, concave joins of 26 px at the top. Transitions `styles.css:8879-8882`
    // on the `clip-path` clip (share of `height + 20 px` visible from the top), the `transform` (`translate3d(-50%, -18px, 0) scale(0.98)` toward
    // `scale(1)`, origin top center) and the opacity (180 ms `ease`); shape curve `cubic-bezier(0.22, 1, 0.36, 1)` over 380 ms. Expected values
    // (clip, offset in CSS px, scale, opacity): 0 ms 0, -18, 0.980, 0; 95 ms 0.765, -4.23, 0.9953, 0.83; 180 ms 0.952, -0.86, 0.9990, 1;
    // 190 ms 0.961, -0.70, 0.9992, 1; 285 ms 0.997, -0.06, 0.9999, 1; 380 ms and 600 ms rest. The joins follow the clip and the opacity.
    MotionScene {
      name: "66a-karaoke-panel-open-default",
      reference: None,
      times_ms: &[0, 95, 180, 190, 285, 380, 600],
      setup: |app, t0| {
        karaoke_motion(app);
        app.lyrics.panel_motion = motion::TvkPanelMotion::launched();
        app.lyrics.panel_motion.set_open(true, t0);
        app.lyrics.tvk_panel = true;
      },
    },
    // 66a, closing: `.open` removed, `opacity 260ms ease 80ms` (opaque for 80 ms), `visibility` holds 380 ms (`styles.css:8863-8866`). Expected values
    // (clip, offset, scale, opacity): 0 ms 1, 0, 1, 1; 80 ms 0.305, -12.52, 0.9861, 1; 95 ms 0.235, -13.77, 0.9847, 0.96;
    // 190 ms 0.039, -17.30, 0.9808, 0.29; 285 ms 0.003, -17.94, 0.9801, 0.03; 340 ms 0, -18, 0.980, 0; 379 ms same (still drawn, invisible);
    // 380 ms absent.
    MotionScene {
      name: "66a-karaoke-panel-close-default",
      reference: None,
      times_ms: &[0, 80, 95, 190, 285, 340, 379, 380],
      setup: |app, t0| {
        karaoke_motion(app);
        app.lyrics.panel_motion = motion::TvkPanelMotion::launched();
        app
          .lyrics
          .panel_motion
          .set_open(true, t0 - Duration::from_secs(1));
        app.lyrics.panel_motion.set_open(false, t0);
        app.lyrics.tvk_panel = false;
      },
    },
    // 66b: `.tvk-panel-inner` alone (`styles.css:8904-8925`): `translateY(-6px)` toward 0 in 220 ms `cubic-bezier(0.16, 1, 0.3, 1)`, in both directions,
    // without delay. The panel is already open and at rest (clip, scale, opacity at 1); only the content slides. Expected values of the offset
    // in CSS px: 0 ms -6.00; 55 ms -1.05; 110 ms -0.17; 220 ms 0; 600 ms rest. Padding 18/22/24 px, gap of 14 px, height
    // `min(76vh, 580px)`, 36 px fade at the bottom by a gradient of the panel background (the mask is impossible in iced).
    MotionScene {
      name: "66b-karaoke-panel-inner-default",
      reference: None,
      times_ms: &[0, 55, 110, 220, 600],
      setup: |app, t0| {
        karaoke_motion(app);
        app.lyrics.panel_motion = motion::TvkPanelMotion::launched();
        app
          .lyrics
          .panel_motion
          .set_open(true, t0 - Duration::from_secs(3));
        app
          .lyrics
          .panel_motion
          .set_inner(false, t0 - Duration::from_secs(2));
        app.lyrics.panel_motion.set_inner(true, t0);
        app.lyrics.tvk_panel = true;
      },
    },
    // 66c: search error icon (`.m3-search-error-icon`, `styles.css:10417-10432`), `.is-error` set at t = 0 with the box (`app.js:9940`,
    // `9982`). Transitions of 320 ms after 180 ms: opacity 0 toward 0.85 in `ease`, scale 0.75 toward 1 in `cubic-bezier(0.2, 0.9, 0.2, 1)`, origin at the center.
    // Expected values (opacity, scale): 0 and 180 ms 0 and 0.750; 260 ms 0.347 and 0.9518; 340 ms 0.682 and 0.9906; 420 ms 0.816 and 0.9987;
    // 500 ms 0.85 and 1; 600 ms rest. The error box follows 63c (220 ms delay).
    MotionScene {
      name: "66c-search-error-icon-default",
      reference: None,
      times_ms: &[0, 180, 260, 340, 420, 500, 600],
      setup: |app, t0| {
        search_results(app, SearchFilter::All);
        all_page(app).tracks.clear();
        all_page(app).albums.clear();
        all_page(app).error = Some("Offline: no internet connection".to_string());
        app.entry_motion.error = Some(t0);
      },
    },
    // Anchor 67: home, m3FadeUp entry of the mix cards, M3 circular spinner on the app clock (scenes 67*-default, without motion capture).
    // 67: no mix card scene. `.mix-card` (`styles.css:1426-1431`, `m3FadeUp 400ms` and delays 0, 80, 160 ms) is created nowhere: `app.js` does not
    // contain the class except in two selectors (`2609`, `2622`) and `index.html` not at all; the home cards are `.sp-card` (`app.js:25101`,
    // `25437`, `25495`) without `animation`. Nothing to animate, so nothing to carry (same finding as 58a).
    // 67a: `.m3-circular-progress` (`styles.css:3353-3391`) of the "For you" cards and trends. The start is set here (`home_spinner`, disabled in the bench).
    // `m3Rotate`: 1.4 s linear, 360 deg. `m3Dash`: 1.4 s, `ease-in-out` (`cubic-bezier(.42,0,.58,1)`) on each segment 0-50% and 50-100%;
    // dasharray 1 -> 90 then 90, dashoffset 0 -> -35 then -35 -> -125. Circle r = 18 (circumference 113.1), arc start at 3 o'clock, clockwise.
    // Expected values (SVG rotation, arc start from 3 o'clock taking the rotation into account, arc length, in SVG units):
    //    0 ms: rotation 0 deg, dash 1, offset 0: point at 0 deg.
    //  175 ms: rotation 45 deg, x = 0.25, ease 0.129: dash 12.5, offset -4.5: arc from 59 deg to 99 deg.
    //  350 ms: rotation 90 deg, ease 0.5: dash 45.5, offset -17.5: arc from 146 deg to 290 deg.
    //  700 ms: rotation 180 deg, ease 1: dash 90, offset -35: the dash covers from 35 to 113.1 units (it does not pass the circle start again): arc from 291 deg to 180 deg, i.e. 249 deg, nearly the whole turn.
    // 1050 ms: rotation 270 deg, ease 0.5: dash 90, offset -80, cut at the end of the circle (113.1): arc of 33 units, from 165 deg to 270 deg.
    // 1399 ms: offset -125: arc off the circle, only the background ring remains. 1400 ms: the animation loops, image identical to 0 ms.
    MotionScene {
      name: "67a-spinner-default",
      reference: None,
      times_ms: &[0, 175, 350, 700, 1050, 1399, 1400],
      setup: |app, t0| {
        go(app, Screen::Home);
        nothing_playing(app);
        app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
        app.ui.home.wave.clear();
        app.ui.home.trending.clear();
        app.ui.home.wave_loading = true;
        app.ui.home.trending_loading = true;
        app.ui.home.mixes_busy = true;
        app.ui.home.mixes_planned = 5;
        app.data.daily_mixes = Some(DailyMixes::default());
        app.home_spinner.start = Some(t0);
        app.trending_spinner.start = Some(t0);
      },
    },
    // Anchor 68: reduced motion force-reduced-motion and performance mode body.perf (scenes 68*-default, without motion capture).
    // "Performance mode" settings (Interface, `index.html:1308-1314`, between "Visualizer sensitivity" and "Customize sidebar & home layout") and
    // "Reduce motion" (Advanced, `index.html:2616-2624`, under "Home layout"), at rest in a blank Riff: switches off
    // (`localStorage` absent: performance mode `=== '1'` false; reduction = system preference, which the bench sets to "animations on").
    // Descriptions: "Disables visualizers, animated gradient and blur effects, limits animations to 30 FPS" and
    // "Replace spring animations with simple fades". Page 4 of Interface (638 px per page), page 3 of Advanced (section expanded).
    MotionScene {
      name: "68a-settings-performance-default-p4",
      reference: None,
      times_ms: &[0],
      setup: |app, _t0| settings(app, Category::Interface),
    },
    MotionScene {
      name: "68b-settings-reduction-default-p3",
      reference: None,
      times_ms: &[0],
      setup: |app, _t0| {
        settings(app, Category::Advanced);
        app.settings.adv_open = true;
      },
    },
    // Same rows, switches on: `.effect-switch-btn.active`.
    MotionScene {
      name: "68c-settings-performance-active-default-p4",
      reference: None,
      times_ms: &[0],
      setup: |app, _t0| {
        settings(app, Category::Interface);
        app.update(Message::Settings(SettingsMessage::SetBool(
          BoolKey::PerfMode,
          true,
        )));
      },
    },
    MotionScene {
      name: "68d-settings-reduction-active-default-p3",
      reference: None,
      times_ms: &[0],
      setup: |app, _t0| {
        settings(app, Category::Advanced);
        app.settings.adv_open = true;
        app.update(Message::Settings(SettingsMessage::SetBool(
          BoolKey::ReduceMotion,
          true,
        )));
      },
    },
    // 68e: view transition (Home to Liked tracks, as 47a) with `force-reduced-motion`: `m3ContainerOpen` lasts 0.001 ms
    // (`styles.css:185`), the view is in its final state from the start. Expected at t = 0, 50 and 400 ms: opacity 1, `scale(1)`, `translateY(0)`,
    // identical to the stable state (without reduction, 47a: opacity 0 and `scale(0.96)` at t = 0).
    MotionScene {
      name: "68e-view-reduced-default",
      reference: None,
      times_ms: &[0, 50, 400],
      setup: |app, t0| {
        go(app, Screen::Home);
        app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
        app.view_motion.enabled = true;
        motion::set_reduced(true);
        go(app, Screen::Liked);
        app.view_motion.start = Some(t0);
      },
    },
    // 68f: animated mesh (speed 20, 24 s per pass, as 60b) under `body.perf`: `[class*="mesh"], .bg-mesh-layer { animation: none }`
    // (`styles.css:7542`). The layer stays displayed and still: `scale(1) translate(0, 0)` at all times (60b: 1.03 at 6 s, 1.06 at 12 s).
    MotionScene {
      name: "68f-mesh-performance-default",
      reference: None,
      times_ms: &[0, 6000, 12_000],
      setup: |app, t0| {
        mesh_scene(app, t0, 20.0, 0.0);
        motion::set_perf(true);
      },
    },
    // 68g: playing equalizer bars (as 62a) under `body.perf`: `animation-play-state: paused; height: 35% !important`
    // (`styles.css:1725-1728`): [35, 35, 35, 35]% at all times (62a: [100, 100, 20, 100] at t = 0, [65, 42, 72, 55] at 500 ms).
    MotionScene {
      name: "68g-bars-performance-default",
      reference: None,
      times_ms: &[0, 500, 1100],
      setup: |app, t0| {
        liked_capture(app);
        app.player.current = Some(app.data.favorites[1].clone());
        app.playback.is_playing = true;
        app.bars_motion.restart(t0, true);
        motion::set_perf(true);
      },
    },
    // 68h: same bars under `force-reduced-motion`: `spBarEq` (`animation-iteration-count 1`, 0.001 ms) ends without fill and the
    // height returns to `height: 100%` (`styles.css:1703`), the delays of 0 to 300 ms change nothing: [100, 100, 100, 100]% at all times.
    MotionScene {
      name: "68h-bars-reduced-default",
      reference: None,
      times_ms: &[0, 500, 1100],
      setup: |app, t0| {
        liked_capture(app);
        app.player.current = Some(app.data.favorites[1].clone());
        app.playback.is_playing = true;
        app.bars_motion.restart(t0, true);
        motion::set_reduced(true);
      },
    },
    // 68i: karaoke orbs (as 52e, instants 0 and 5.6 s) under `body.perf`: `animation-play-state: paused` (`styles.css:6359`), so on
    // the first keyframe: b1 `scale(1.05)`, b2 `scale(1.1)`, b3 `scale(1)`, b4 `scale(1.15)`, translations and rotations null, at all times.
    MotionScene {
      name: "68i-orbs-performance-default",
      reference: None,
      times_ms: &[0, 5600],
      setup: |app, t0| {
        karaoke_opened(app, t0 - Duration::from_millis(400));
        motion::set_perf(true);
      },
    },
    // 68j: progress bar under `body.perf`: `no-wavy` (`app.js:17013`) draws a straight line of the same width (`app.js:3493`) instead
    // of the wave (amplitude 5 px, wavelength 42 px). Home screen, playback in progress at mid-track.
    MotionScene {
      name: "68j-wave-performance-default",
      reference: None,
      times_ms: &[0],
      setup: |app, _t0| {
        go(app, Screen::Home);
        motion::set_perf(true);
      },
    },
    // Anchor 69: button hover and wave, hover key given by the caller, wave above the text, .setting-item hover --hl 4% (scenes 69*-default, without motion capture).
    // 69a: hover of a settings row (`.setting-item` "Hide top titlebar", Settings, Interface; background `surface-container`). Pointer entry at
    // t0: `.setting-item:hover { --hl: 4% }` (`styles.css:7520`, in `@media (hover: hover)`, `styles.css:7517`), `--hl` on the `on-surface` layer
    // (`styles.css:7507`) and `transition: --hl .18s ease` (`styles.css:7509`, `!important`, beats the 150 ms of `styles.css:3480`).
    // Progress of `--hl`: `ease` (.25, .1, .25, 1) over t / 180 ms, i.e. 0 at 0 ms, 0.4085 at 45 ms, 0.8023 at 90 ms, 1 at 180 ms and after;
    // row color = background + (on-surface - background) x 4% x progress. Expected values in RGB (row background (33, 33, 33), `on-surface` (226, 226, 226)): 0 ms (33, 33, 33); 45 ms (36, 36, 36); 90 ms (39, 39, 39); 180 ms and 400 ms (41, 41, 41).
    MotionScene {
      name: "69a-setting-hover-default",
      reference: None,
      times_ms: &[0, 45, 90, 180, 400],
      setup: |app, t0| {
        settings(app, Category::Interface);
        app.ui.controls.set(
          motion::ControlKey::new(("setting-item", "Hide top titlebar")),
          true,
          t0,
        );
      },
    },
    // 69b: same hover on a row of the audio window (`.setting-item` "Speed", Tempo tab, 1st row: `border-radius: 20px 20px 4px 4px`,
    // `styles.css:7682`), background `surface-container-high` (`styles.css:7681`). Same instants and same curve. Expected values in RGB (background (41, 41, 41)): 0 ms (41, 41, 41); 45 ms (44, 44, 44); 90 ms (47, 47, 47); 180 ms and 400 ms (48, 48, 48).
    MotionScene {
      name: "69b-audio-setting-hover-default",
      reference: None,
      times_ms: &[0, 45, 90, 180, 400],
      setup: |app, t0| {
        audio_open(app, AudioTab::Tempo);
        app.ui.controls.set(
          motion::ControlKey::new(("audio-item", "tempo", 0_usize)),
          true,
          t0,
        );
      },
    },
    // 69c: `body.perf`: `transition: none !important` (`styles.css:7541`), the row takes `--hl: 4%` on entry: progress 1 at 0 ms.
    // Expected values in RGB: (41, 41, 41) at 0 ms and at 90 ms (as 69a at 180 ms).
    MotionScene {
      name: "69c-setting-hover-performance-default",
      reference: None,
      times_ms: &[0, 90],
      setup: |app, t0| {
        settings(app, Category::Interface);
        motion::set_perf(true);
        app.ui.controls.set(
          motion::ControlKey::new(("setting-item", "Hide top titlebar")),
          true,
          t0,
        );
      },
    },
    // 69d: `.setting-item.is-disabled { pointer-events: none }` (`styles.css:3502-3506`): "Intensity" (Settings, Theme, automatic mode, opacity
    // 0.45) does not react to hover. Even when the key is set, the color stays at rest at all times: (29, 29, 29) at 0 ms and at 180 ms
    MotionScene {
      name: "69d-setting-disabled-default",
      reference: None,
      times_ms: &[0, 180],
      setup: |app, t0| {
        settings(app, Category::Theme);
        app.update(Message::Settings(SettingsMessage::SetText(
          TextKey::ThemeMode,
          "auto".to_string(),
        )));
        app.ui.controls.set(
          motion::ControlKey::new(("setting-item", "Intensity")),
          true,
          t0,
        );
      },
    },
    // 69e: `rippleOut` wave above the label of a filled button (`button::filled` "Save", 70 x 36 px measured on 65c). `.ripple-host` is
    // added as last child of the button (`app.js:2630`), `position: absolute; inset: 0; overflow: hidden; border-radius: inherit`
    // (`styles.css:7502`): it is painted over the text. Click at the center of the label (35, 18): `reach` = hypot(35, 18) = 39.36 px. Same
    // curve and duration as 65a. Expected values (radius in screen px, opacity at the center): 70 ms: 10.41, 0.118; 140 ms: 24.22, 0.062;
    // 275 ms: 34.55, 0.020; the wave (`on-primary` color, `currentColor`) spreads over the label and the background: at the center of the label the background
    // rises at 70 ms toward (164, 145, 208) 8 px above the center (`primary` (180, 159, 224), `on-primary` ~ (44, 40, 88), 0.118 opacity).
    MotionScene {
      name: "69e-ripple-on-label-default",
      reference: None,
      times_ms: &[70, 140, 275],
      setup: |app, t0| {
        rename_dialog(app);
        let key = motion::button_key("chrome.rs", "Save", 0);
        app
          .ui
          .controls
          .ripple(key, Point::new(35.0, 18.0), Size::new(70.0, 36.0), t0);
      },
    },
    // 69f: two buttons from the same call site and with the same label: the "move up" arrows (`button::icon_px` `PL_CHEVRON_UP`, `icon_px_button` of
    // `settings.rs`) of the rows of the "Customize sidebar & home layout" customizer (Settings, Interface, scroll page 6). Only that of
    // the 2nd row is hovered at t0: background `on-surface` 8% over 180 ms (as 65d); that of the 1st row stays at rest at all times.
    // Progress of the hovered one: 0 at 0 ms, 0.4085 at 45 ms, 0.8023 at 90 ms, 1 at 180 ms and after; the other: 0.
    MotionScene {
      name: "69f-settings-two-buttons-same-label-default-p6",
      reference: None,
      times_ms: &[0, 45, 90, 180, 400],
      setup: |app, t0| {
        settings(app, Category::Interface);
        let key = motion::button_key("settings.rs", icons::PL_CHEVRON_UP, 1);
        app.ui.controls.set(key, true, t0);
      },
    },
    // Anchor 70: karaoke panel, opacity veil, bottom mask and right join of tvk-panel-in (scenes 70*-default, without motion capture).
    // 70a: group opacity veil of the panel during opening (`.open` set at t = 0, same transitions as 66a). `tvk-panel-in`
    // (`styles.css:8868-8873`) never plays: `.open` sets `opacity` and `transform` as `!important` (`styles.css:8875-8877`), which
    // override an animation; the opacity comes from the 180 ms `ease` transition (`styles.css:8881`) and the shape from the 380 ms one
    // `cubic-bezier(0.22, 1, 0.36, 1)`. Group opacity `o`: 0 ms 0; 50 ms 0.4682; 95 ms 0.8286; 170 ms 0.9983; 340 ms and 600 ms 1.
    // Clip `r`: 0, 0.5016, 0.7649, 0.9418, 0.9998, rest. Riff composes the group (panel, shadow, `::before` and `::after`) at `o` over
    // what lies beneath: in one pixel of the panel box, RGB = `o * panel background + (1 - o) * background pixel without panel`.
    // Panel background `--drawer-bg` = `surface_container_high` = (41, 41, 41). Background pixel: that of `70c` at the same coordinates.
    // Points A (790, 200) and B (790, 150), in the left padding margin of the panel (no content): inside the box from 50 ms
    // (bottom of the box at 273 px). Background of `70c`: A (128, 106, 113), B (118, 84, 91). Expected values (A; B): 0 ms outside the box, the background;
    // 50 ms (87, 76, 79); (82, 64, 68); 95 ms (56, 52, 53); (54, 48, 50); 170 ms (41, 41, 41); 340 ms and 600 ms (41, 41, 41).
    // The background (flat fill, orbs, vignette) is composed into a single image (`Orbs::flatten`) drawn at `1 - o`: the gap outside the lyrics lines
    // is 0.5 on average (max 1.2) at 50 ms. Under a lyrics line (absent from the replayed background) it rises to 16.5 at 50 ms and 5.4 at 95 ms.
    MotionScene {
      name: "70a-karaoke-panel-veil-default",
      reference: None,
      times_ms: &[0, 50, 95, 170, 340, 600],
      setup: |app, t0| {
        karaoke_motion(app);
        app.lyrics.panel_motion = motion::TvkPanelMotion::launched();
        app.lyrics.panel_motion.set_open(true, t0);
        app.lyrics.tvk_panel = true;
      },
    },
    // 70b: panel open and at rest. Bottom mask (`mask-image` of `.tvk-panel-inner`, `styles.css:8916-8917`): from the ordinate
    // 548.1 - 34.02 = 514.1 to 548.1 (bottom of the panel, `max-height: min(76vh, 580px)` = 580 CSS px = 548.1 screen px), the content alpha
    // goes from 1 to 0; the opaque panel background `--drawer-bg` appears in its place. Abscissas (`left: 50%`, width 380 CSS px = 359.1 px):
    // left edge 780.45, right edge 1139.55, right edge of the content 1139.55 - 22 CSS px (20.79) = 1118.76, tip of the joins
    // 780.45 - 24.57 = 755.88 and 1139.55 + 24.57 = 1164.12 (row 0), radius of 28 CSS px (26.46) at the bottom.
    MotionScene {
      name: "70b-karaoke-panel-masked-join-default",
      reference: None,
      times_ms: &[600],
      setup: |app, t0| {
        karaoke_motion(app);
        app.lyrics.panel_motion = motion::TvkPanelMotion::launched();
        app
          .lyrics
          .panel_motion
          .set_open(true, t0 - Duration::from_secs(3));
        app.lyrics.tvk_panel = true;
      },
    },
    // 70c: same background without panel (closed for 1 s): the background pixel of each point of 70a.
    MotionScene {
      name: "70c-karaoke-background-without-panel-default",
      reference: None,
      times_ms: &[600],
      setup: |app, t0| {
        karaoke_motion(app);
        app.lyrics.panel_motion = motion::TvkPanelMotion::launched();
        app
          .lyrics
          .panel_motion
          .set_open(true, t0 - Duration::from_secs(3));
        app
          .lyrics
          .panel_motion
          .set_open(false, t0 - Duration::from_secs(1));
        app.lyrics.tvk_panel = false;
      },
    },
    // Anchor 71: toast, timer pause on hover and resume on exit (scenes 71*-default, without motion capture).
    // `info` toast of 3500 ms set at t0 (enter finished at 340 ms), hover and exit dated by the caller. `dropletToastOut` exit: 200 ms,
    // `cubic-bezier(0.4, 0, 1, 1)` (`styles.css:4668`, `4673`). Opacity expected at 0, 50, 100, 150 and 200 ms of `.leaving`:
    // 1.000, 0.901, 0.675, 0.370 and 0 (translateY -9.9%, -32.5%, -63.0% and -100% of the height; scaleX 0.980, 0.935, 0.874, 0.800).
    // 71a: hover at 1000 ms, never left. Closing without hover would start at 3500 ms (end at 3700 ms): at 3400, 3600, 4000 and
    // 9000 ms the toast stays set, opacity 1.000, no transform.
    MotionScene {
      name: "71a-toast-hover-default",
      reference: None,
      times_ms: &[1000, 3400, 3600, 4000, 9000],
      setup: |app, t0| hovered_toast(app, t0, 1000, None),
    },
    // 71b: hover at 1000 ms (`remaining` = 3500 - 1000 = 2500 ms), pointer exit at 5000 ms: `.leaving` at 5000 + 2500 = 7500 ms.
    // 5000 and 7400 ms: set, opacity 1.000. 7500: start of the exit (1.000). 7550: 0.901. 7600: 0.675. 7650: 0.370.
    // 7700 and 7800 ms: 0 (animation finished, `fill-mode: forwards`).
    MotionScene {
      name: "71b-toast-resume-default",
      reference: None,
      times_ms: &[5000, 7400, 7500, 7550, 7600, 7650, 7700, 7800],
      setup: |app, t0| hovered_toast(app, t0, 1000, Some(5000)),
    },
    // 71c: 500 ms floor. Hover at 3300 ms (3500 - 3300 = 200 ms < 500: `remaining` = 500 ms), exit at 3400 ms: `.leaving` at
    // 3400 + 500 = 3900 ms. 3800 ms: set, opacity 1.000. 3900: 1.000. 3950: 0.901. 4000: 0.675. 4050: 0.370. 4100: 0.
    MotionScene {
      name: "71c-toast-floor-default",
      reference: None,
      times_ms: &[3800, 3900, 3950, 4000, 4050, 4100],
      setup: |app, t0| hovered_toast(app, t0, 3300, Some(3400)),
    },
    // Anchor 72: home, each M3 circular spinner's own start according to its insertion (scenes 72*-default, without motion capture).
    // 72: each spinner has the start of its insertion (`styles.css:3353-3391`, same curves as 67a). The trends start when loading begins
    // (`row.innerHTML = <spinner>`, `app.js:25172`, `trending_spinner`); the reserved cards start from the last `renderMadeForYou` (`app.js:25391`, mix received `25368`,
    // plan `25330`, end `25386`, `home_spinner`): "For you" (`25440-25450`) and the "Daily Mix n" (`25500-25510`) are born from the same render and share their start.
    // Arc by elapsed time `e` of the spinner (SVG rotation = 360 deg * e / 1400, 3.183 deg per circle unit, arc start at 3 o'clock, start -> end in degrees):
    //    0 ms : 0 -> 3.   175 ms : 59 -> 99.   350 ms : 146 -> 290.   525 ms : 232 -> 122 (ease 0,871, dash 78,5, offset -30,5).
    //  700 ms: 291 -> 180.   875 ms: 13 -> 225 (dash 90, offset -46.6).   1050 ms: 165 -> 270.   1225 ms and 1399 ms: arc off the circle (ring only).   1400 ms: same as 0.
    // 72a: cards recreated 525 ms before `t0`, trends started at `t0`. Expected values (trends `e = t`, cards `e = t + 525`, modulo 1400):
    //    0 ms : tendances 0 -> 3 ; cartes 232 -> 122.     175 ms : tendances 59 -> 99 ; cartes 291 -> 180.    350 ms : tendances 146 -> 290 ; cartes 13 -> 225.
    //  525 ms : tendances 232 -> 122 ; cartes 165 -> 270.  700 ms : tendances 291 -> 180 ; cartes anneau seul (e = 1225).
    //  875 ms: trends 13 -> 225; cards 0 -> 3 (the loop restarts).  1050 ms: trends 165 -> 270; cards 59 -> 99.  1400 ms: trends 0 -> 3; cards 232 -> 122.
    MotionScene {
      name: "72a-spinners-starts-distinct-default",
      reference: None,
      times_ms: &[0, 175, 350, 525, 700, 875, 1050, 1400],
      setup: |app, t0| {
        home_spinners(app);
        app.home_spinner.start = Some(t0 - Duration::from_millis(525));
        app.trending_spinner.start = Some(t0);
      },
    },
    // 72b: cards recreated at `t0` (mix received), trends started 700 ms before. Cards `e = t`, trends `e = t + 700`, modulo 1400:
    //    0 ms : cartes 0 -> 3 ; tendances 291 -> 180.     350 ms : cartes 146 -> 290 ; tendances 165 -> 270.    700 ms : cartes 291 -> 180 ; tendances 0 -> 3.
    // 1050 ms : cartes 165 -> 270 ; tendances 146 -> 290.  1400 ms : cartes 0 -> 3 ; tendances 291 -> 180.
    MotionScene {
      name: "72b-spinners-starts-reversed-default",
      reference: None,
      times_ms: &[0, 350, 700, 1050, 1400],
      setup: |app, t0| {
        home_spinners(app);
        app.home_spinner.start = Some(t0);
        app.trending_spinner.start = Some(t0 - Duration::from_millis(700));
      },
    },
    // Anchor 73: hover on controls purged when the element disappears, stable hover rank, hovered toast as soon as it appears under a still pointer (scenes 73*-default, without motion capture).
    // 73a: a hover does not stay set when the element disappears under the pointer. `.setting-item` row "Hide top titlebar" (Settings,
    // Interface) hovered at t0 (`--hl: 4%`, `styles.css:7520`); the category changes under the pointer (Theme: the row is removed from the DOM, it
    // loses its state, no exit happens); the pointer leaves the area; back to Interface: the row is recreated, the pointer is not over it,
    // no transition (a `transition` does not start from a new element). Expected values at each instant after the return (0, 45, 90, 180,
    // 400 ms): `--hl` 0, row rest background (33, 33, 33); without the fix the row stayed at `--hl` 4%: (41, 41, 41).
    MotionScene {
      name: "73a-setting-hover-purge-default",
      reference: None,
      times_ms: &[0, 45, 90, 180, 400],
      setup: |app, t0| {
        settings(app, Category::Interface);
        let row = motion::ControlKey::new(("setting-item", "Hide top titlebar"));
        let messages = still_pointer_on(app, "Hide top titlebar", t0);
        assert_eq!(apply_hover(app, messages, t0), 1, "row entry");
        assert!(app.ui.controls.mix(row, t0).hovered);
        app.update(Message::Settings(SettingsMessage::OpenCategory(
          Category::Theme,
        )));
        app.update(Message::Settings(SettingsMessage::OpenCategory(
          Category::Interface,
        )));
        assert!(!app.ui.controls.mix(row, t0).hovered, "hover purged");
        assert!(!app.ui.controls.mix(row, t0).tracked);
      },
    },
    // 73b: button that appears under a still pointer. The rename dialog opens under the pointer, resting on "Save" (`button::filled`,
    // `.btn-pill-primary`): Chromium recomputes the hover after layout and sends the entry to the appearance frame. Start at t0: `--hl` 8%
    // in `.18s ease` (`styles.css:7509`, `!important`: beats the 70 ms of `--transition-hover`, `styles.css:82` and `146`) and radius in `.22s`. Values
    // expected as 65c: progress of `--hl` 0 at 0 ms, 0.4085 at 45 ms (181, 161, 224), 0.8023 at 90 ms (183, 163, 225), 1 at 180 ms and after (184, 164, 225).
    MotionScene {
      name: "73b-button-appears-on-hover-default",
      reference: None,
      times_ms: &[0, 45, 90, 180, 400],
      setup: |app, t0| {
        rename_dialog(app);
        let messages = still_pointer_on(app, "Save", t0);
        assert_eq!(apply_hover(app, messages, t0), 1, "button entry");
        let key = motion::button_key("chrome.rs", "Save", 0);
        assert!(app.ui.controls.mix(key, t0).hovered);
      },
    },
    // 73e: row that appears under a still pointer (Settings, Interface, "Hide top titlebar"): same start as 73b, same values as 69a
    // (`--hl` 4%): (33, 33, 33) at 0 ms, (36, 36, 36) at 45 ms, (39, 39, 39) at 90 ms, (41, 41, 41) at 180 and 400 ms.
    MotionScene {
      name: "73e-setting-appears-hover-default",
      reference: None,
      times_ms: &[0, 45, 90, 180, 400],
      setup: |app, t0| {
        settings(app, Category::Interface);
        let messages = still_pointer_on(app, "Hide top titlebar", t0);
        assert_eq!(apply_hover(app, messages, t0), 1, "row entry");
      },
    },
    // 73c: toast that appears under a still pointer (top center, `app.js:534-545`): `mouseenter` at the first frame where the box, in
    // `dropletToastIn`, covers the pointer; the timer is paused. 500 ms toast: without hover `.leaving` would start at 500 ms (end at 700 ms);
    // the pointer leaves at 2000 ms, it remains `max(500 - entry, 500)` = 500 ms (floor `app.js:537`): `.leaving` at 2500 ms. Opacity expected
    // (exit `dropletToastOut` 200 ms, `cubic-bezier(0.4, 0, 1, 1)`, `styles.css:4668`, `4673`): 700, 1500 and 2400 ms: 1.000 (set, no transform);
    // 2500 ms: 1.000; 2550: 0.901; 2600: 0.675; 2650: 0.370; 2700 and 2800: 0.
    MotionScene {
      name: "73c-toast-under-pointer-default",
      reference: None,
      times_ms: &[700, 1500, 2400, 2500, 2550, 2600, 2650, 2700, 2800],
      setup: |app, t0| {
        toast_under_still_pointer(app, t0, 500, Some(2000));
      },
    },
    // 73d: stable hover rank. Settings, Integrations: "Log out" of Spotify and of Last.fm (`manage.rs`, same file and same label), that of
    // Last.fm appears when the account logs in (conditional button). The account panels carry their salt (`motion::keyed`): the key of
    // Spotify's "Log out" no longer depends on the number of "Log out" placed around it. Hovered at t0: that of Spotify; that of Last.fm stays at
    // rest at all times. Hover of a text button (`.btn-pill-primary`-like `--hl` 8%, `styles.css:7521`) on the row background in `.18s ease`
    // (`styles.css:7509`): progress 0 at 0 ms, 0.4085 at 45 ms, 0.8023 at 90 ms, 1 at 180 ms and after.
    MotionScene {
      name: "73d-settings-rank-stable-default-p2",
      reference: None,
      times_ms: &[0, 45, 90, 180, 400],
      setup: |app, t0| {
        settings(app, Category::Integrations);
        app.ui.manage.spotify.connected = true;
        app.ui.manage.lastfm.connected = true;
        let key = motion::button_key_with("spotify", "manage.rs", "Log out", 0);
        app.ui.controls.set(key, true, t0);
      },
    },
    // Anchor 74: spinners with .m3-btn-shape-spinner shapes on a loop shared by the App clock, resumed at the last toIdx after a dead time (scenes 74*-default, without motion capture).
    // Bench seed: 1. `sequence(1, 11, n)` = [0, 7, 6, 4, 8, 3, 7, 9, ...]: arch (7), capsule (6), ghost (4), pentagon (8),
    // `Clover4Leaf` (3), arch (7). The first step of the loop (`app.js:9952`, inactive page) goes from the 2nd shape of the draw (initial `toIdx`)
    // to the 3rd: at the appearance at `s`, arch toward capsule, then one step every 1200 ms. Rotation: `epoch = t0`, i.e. `(t % 3000) / 3000 * 360` degrees.
    // 74a: search loader visible from 0 to 3000 ms, hidden from 3000 to 4500 ms (results shown, no spinner), shown again at 4500 ms.
    // Steps at 0, 1200, 2400 ms; the loop stops at 3000 ms on `fromIdx` = ghost, `toIdx` = pentagon, `stepStart` = 2400 ms. At 4500 ms,
    // 4500 - 2400 >= 1200: one step, `fromIdx` = pentagon (the last `toIdx`, not a resume from the seed), `toIdx` = `Clover4Leaf`.
    // Expected values (start shape to end shape, `easeInOutCubic` progress, rotation):
    //   0 ms: arch toward capsule, 0, 0 deg | 600: 0.5, 72 deg | 1200: capsule toward ghost, 0, 144 deg
    //   2400: ghost toward pentagon, 0, 288 deg | 2999: 0.50, 360 deg (end of turn) | 3000 and 4000: no loader
    //   4500: pentagon toward `Clover4Leaf`, 0, 180 deg | 5100: 0.5, 252 deg | 5700: `Clover4Leaf` toward arch, 0, 324 deg
    MotionScene {
      name: "74a-loader-dead-time-default",
      reference: None,
      times_ms: &[0, 600, 1200, 2400, 2999, 3000, 4000, 4500, 5100, 5700],
      setup: |app, t0| {
        let t = MOTION_AT.with(std::cell::Cell::get);
        search_results(app, SearchFilter::All);
        app.epoch = t0;
        app.spinner_seed = 1;
        // Events already arrived at t, in order: the render of t does not depend on the path.
        app.shape_loop.show(t0);
        if t >= 3000 {
          app.shape_loop.hide(t0 + Duration::from_millis(3000));
        }
        if t >= 4500 {
          app.shape_loop.show(t0 + Duration::from_millis(4500));
        }
        if !(3000..4500).contains(&t) {
          all_page(app).tracks.clear();
          all_page(app).loading = true;
        }
      },
    },
    // 74b: search loader shown from 0 ms, playback spinner of the play button after its debounce (wait until 300 ms, spinner at
    // 800 ms). A single loop: at 800 ms the playback spinner shows the same shape and rotation as the loader (no clean start).
    //   0 ms: arch toward capsule, 0, 0 deg (loader only) | 600: 0.5, 72 deg (loader only) | 800: 0.85, 96 deg (both)
    //   1200: capsule toward ghost, 0, 144 deg | 1800: 0.5, 216 deg | 2400: ghost toward pentagon, 0, 288 deg | 3000: 0.5, 0 deg
    MotionScene {
      name: "74b-loader-and-playback-default",
      reference: None,
      times_ms: &[0, 600, 800, 1200, 1800, 2400, 3000],
      setup: |app, t0| {
        search_results(app, SearchFilter::All);
        all_page(app).tracks.clear();
        all_page(app).loading = true;
        waiting_play(app);
        app.play_wait.since = Some(t0 + Duration::from_millis(300));
        app.epoch = t0;
        app.spinner_seed = 1;
        app.shape_loop.show(t0);
      },
    },
    // 74c: short dead time. Loader visible from 0 to 3000 ms, hidden from 3000 to 3500 ms, shown again at 3500 ms. `stepStart` = 2400 ms: at 3500 ms
    // 3500 - 2400 = 1100 < 1200, no step, the ghost-to-pentagon step continues without jump and ends at 3600 ms as without dead time.
    //   2700 ms: ghost toward pentagon, 0.06, 324 deg | 2999: 0.50, 360 deg | 3000 and 3250: no loader
    //   3500: 1.00 (0.998), 60 deg | 3599: 1.00, 72 deg | 3600: pentagon toward `Clover4Leaf`, 0, 72 deg | 4200: 0.5, 144 deg
    // (Riff passes 1200 ms at the first frame after 3600 ms: a gap of one frame at most.)
    MotionScene {
      name: "74c-loader-dead-time-short-default",
      reference: None,
      times_ms: &[0, 2700, 2999, 3000, 3250, 3500, 3599, 3600, 4200],
      setup: |app, t0| {
        let t = MOTION_AT.with(std::cell::Cell::get);
        search_results(app, SearchFilter::All);
        app.epoch = t0;
        app.spinner_seed = 1;
        app.shape_loop.show(t0);
        if t >= 3000 {
          app.shape_loop.hide(t0 + Duration::from_millis(3000));
        }
        if t >= 3500 {
          app.shape_loop.show(t0 + Duration::from_millis(3500));
        }
        if !(3000..3500).contains(&t) {
          all_page(app).tracks.clear();
          all_page(app).loading = true;
        }
      },
    },
  ]
}

/// Home waiting everywhere: "For you" and the reserved "Daily Mix n", trends loading; the starts are set by the scene.
fn home_spinners(app: &mut App) {
  go(app, Screen::Home);
  nothing_playing(app);
  app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
  app.ui.home.wave.clear();
  app.ui.home.trending.clear();
  app.ui.home.wave_loading = true;
  app.ui.home.trending_loading = true;
  app.ui.home.mixes_busy = true;
  app.ui.home.mixes_planned = 5;
  app.data.daily_mixes = Some(DailyMixes::default());
}

/// Blank Riff with the mesh enabled: speed and blur of `riff_mesh_cfg` set, `meshFloat` started at `t0` (layer appearance).
fn mesh_scene(app: &mut App, t0: Instant, speed: f32, blur: f32) {
  app.settings.theme_accent = "#5247D1".to_string();
  app.settings.theme_brightness = 20;
  app.settings.theme_intensity = 85;
  app.theme = ActiveTheme::from_accent(&app.settings);
  let (body, play) = theme_fade_targets(&app.theme);
  app.theme_fade = ThemeFade::at(body, play);
  nothing_playing(app);
  go(app, Screen::Home);
  let visual = &mut app.settings.visual;
  visual.mesh_gradient = true;
  visual.mesh_brightness = 100;
  visual.mesh.speed = speed;
  visual.mesh.blur = blur;
  // The layer appears at `t0`: `meshFloat` starts at 0% (key set without going through `update`, which would date the real instant of the bench).
  app.visuals.mesh_key = None;
  app.sync_mesh(t0);
}

/// 12-karaoke: start of `tvk-in` and `tvk-out` on the bench axis (ms after the trigger), see the scenes 52.
const TVK_ENTER_MS: u64 = 154;
const TVK_EXIT_MS: u64 = 2426;
/// Start of `m3ContainerOpen` in 07-change-view: see the comment of scene 47a.
const VIEW_START_MS: u64 = 67;
/// Start of the queue panel transition, ms after the bench trigger (scene 46a, realigned on `f002`).
const PANEL_START_MS: u64 = 82;

/// 10-playback-pause: start of the two button transitions on the frame axis (see the comments of the scenes 50).
const PLAY_CLICK_EARLY: Duration = Duration::from_millis(17);
const PLAY_SECOND_CLICK: Duration = Duration::from_micros(1_220_500);
/// 11-bar-wavy: wave phase at t = 0, frozen by the pause (from 1200 ms), and instant of the resume (see the scenes 51).
const WAVE_PHASE_AT_TRIGGER: f32 = 2.08;
const WAVE_PHASE_PAUSED: f32 = 0.0;
const WAVE_RESUME: Duration = Duration::from_millis(2565);

/// Track of 390 s (duration deduced from the advance of the wave in 11-bar-wavy) at position `seconds`.
fn scrubber_at(app: &mut App, seconds: f64) {
  app.playback.duration = Some(Duration::from_secs(390));
  app.playback.position = Duration::from_secs_f64(seconds);
}

/// Starts of the transitions of 04-settings and 05-context-menu: see the comments of the scenes 44 and 45.
const SETTINGS_OPEN_MS: u64 = 93;
const SETTINGS_CLOSE_MS: u64 = 1497;
const MENU_OPEN_MS: u64 = 34;
const MENU_CLOSE_MS: u64 = 1130;

/// Page behind the settings of 04-settings: Liked tracks with the track playing and the lyrics panel.
fn settings_behind(app: &mut App) {
  liked_capture(app);
  app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
  app.player.current = app.data.favorites.first().cloned();
  app.player.index = None;
  app.playback = Playback {
    position: Duration::from_secs(60),
    duration: Some(Duration::from_secs(337)),
    is_playing: true,
    ..Playback::default()
  };
}

/// Menu of capture 05-context-menu: Liked tracks, nothing playing, right click on the first row (menu at 606.99 and
/// 221.99 CSS px, i.e. 573.62 and 209.78 px).
fn context_menu_capture(app: &mut App) {
  liked_capture(app);
  nothing_playing(app);
  app.update(Message::Ui(UiMessage::RowMenu(
    ListId::Favorites,
    0,
    Point::new(573.62, 209.78),
  )));
}

/// Start of `dropletToastIn` in 03-toast, 03b: see the comments of the scenes 43.
const TOAST_LAG: Duration = Duration::from_millis(100);
const TOAST_SPINNER_LAG: Duration = Duration::from_millis(60);
/// Instant of `.leaving` in 03-toast.
const TOAST_LEAVING: Duration = Duration::from_millis(1630);

/// `info` toast of 3500 ms set at `t0`, hovered at `enter_ms` and, if `leave_ms` is given, left at that instant. The start timer
/// reaches 3500 ms, the resume timer on exit plus what remains: the messages go through `App::update`, as in production.
fn hovered_toast(app: &mut App, t0: Instant, enter_ms: u64, leave_ms: Option<u64>) {
  go(app, Screen::Home);
  nothing_playing(app);
  show_toast(app, ToastKind::Info, "Test message", t0);
  let toast = app.toasts.active.clone().expect("toast shown");
  let at = |ms: u64| t0 + Duration::from_millis(ms);
  app.update(Message::ToastHover(toast.id, true, at(enter_ms)));
  app.update(Message::ToastTimeout(
    toast.id,
    toast.timer_gen,
    t0 + toast.duration,
  ));
  if let Some(leave_ms) = leave_ms {
    app.update(Message::ToastHover(toast.id, false, at(leave_ms)));
    let resumed = app.toasts.active.clone().expect("toast shown");
    app.update(Message::ToastTimeout(
      resumed.id,
      resumed.timer_gen,
      at(leave_ms) + resumed.remaining,
    ));
  }
}

/// Logical size of the animation scenes (`sizes()` without `RIFF_SNAPSHOT_QHD`).
const MOTION_SIZE: Size = Size::new(1920.0, 1080.0);

/// Simulator of the view of `app`, with the bench fonts.
fn pointer_simulator(app: &App) -> Simulator<'_, Message> {
  let settings = Settings {
    default_font: fonts::UI,
    fonts: fonts::bytes(),
    ..Settings::default()
  };
  Simulator::with_size(settings, MOTION_SIZE, app.view())
}

/// Messages that the widgets of the view of `app` publish at frame `at` when the pointer, still (no `CursorMoved`), is set at
/// `point`: the hover is recomputed by the layout, as Chromium does. The simulator is destroyed on return: the view is
/// removed, its hovered widgets signal their disappearance (`motion::take_gone`).
fn still_pointer(app: &App, point: Point, at: Instant) -> Vec<Message> {
  let mut sim = pointer_simulator(app);
  sim.point_at(point);
  let _ = sim.simulate([iced::Event::Window(iced::window::Event::RedrawRequested(
    at,
  ))]);
  sim.into_messages().collect()
}

/// As [`still_pointer`], the pointer at the center of the text `label` of the view.
fn still_pointer_on(app: &App, label: &str, at: Instant) -> Vec<Message> {
  let mut sim = pointer_simulator(app);
  let center = sim
    .find(label)
    .expect("text in the view")
    .visible_bounds()
    .expect("texte visible")
    .center();
  sim.point_at(center);
  let _ = sim.simulate([iced::Event::Window(iced::window::Event::RedrawRequested(
    at,
  ))]);
  sim.into_messages().collect()
}

/// Replays on `app.ui.controls` the hover messages published by the view, dated `at` (`update` reads the real clock, the bench does not).
/// Returns the number of entries, exits and forgets applied.
fn apply_hover(app: &mut App, messages: Vec<Message>, at: Instant) -> usize {
  let mut applied = 0;
  for message in messages {
    match message {
      Message::Ui(UiMessage::ControlHover(key, hovered)) => {
        app.ui.controls.set(key, hovered, at);
        applied += 1;
      }
      Message::Ui(UiMessage::ControlGone(key)) => {
        app.ui.controls.forget(key);
        applied += 1;
      }
      _ => {}
    }
  }
  applied
}

/// `info` notification of `duration_ms` set at `t0` under a still pointer at the top center. The browser frames are replayed
/// every 25 ms from `t0`: the simulator gives the hover message of the first frame where the box, transformed by the entry,
/// covers the pointer. If `leave_ms` is given, the pointer leaves at that instant (`mouseleave`). Returns the entry instant, in ms after `t0`.
fn toast_under_still_pointer(
  app: &mut App,
  t0: Instant,
  duration_ms: u64,
  leave_ms: Option<u64>,
) -> u64 {
  go(app, Screen::Home);
  nothing_playing(app);
  show_toast(app, ToastKind::Info, "Test message", t0);
  // `showToast(message, type, duration)`: duration given by the caller.
  if let Some(toast) = &mut app.toasts.active {
    toast.duration = Duration::from_millis(duration_ms);
    toast.remaining = toast.duration;
  }
  let toast = app.toasts.active.clone().expect("toast shown");
  let at = |ms: u64| t0 + Duration::from_millis(ms);
  let entered = (0..=400_u64)
    .step_by(25)
    .find(|&ms| {
      app.now = at(ms);
      let messages = still_pointer(app, Point::new(960.0, 40.0), at(ms));
      let hovered = messages
        .iter()
        .any(|message| matches!(message, Message::ToastHover(id, true, _) if *id == toast.id));
      for message in messages {
        if matches!(message, Message::ToastHover(..)) {
          app.update(message);
        }
      }
      hovered
    })
    .expect("the box covers the pointer during the entry");
  app.update(Message::ToastTimeout(
    toast.id,
    toast.timer_gen,
    at(duration_ms),
  ));
  if let Some(leave_ms) = leave_ms {
    app.update(Message::ToastHover(toast.id, false, at(leave_ms)));
    let resumed = app.toasts.active.clone().expect("toast shown");
    app.update(Message::ToastTimeout(
      resumed.id,
      resumed.timer_gen,
      at(leave_ms) + resumed.remaining,
    ));
  }
  entered
}

/// Shows a notification whose entry animation starts at `start`.
fn show_toast(app: &mut App, kind: ToastKind, message: &str, start: Instant) {
  app.update(Message::ShowToast(message.to_string(), kind, None));
  if let Some(toast) = &mut app.toasts.active {
    toast.shown_at = Some(start);
  }
}

/// Indices of the shapes of `RiffSpinnerShapes` in the 11 profiles: 4 from `shapes.js`, then `ghost`, `dumbbell`, `capsule`, `arch`,
/// `pentagon`, `hexagon`, `triangle`.
const COOKIE12: usize = 2;
const GHOST: usize = 4;
const ARCH: usize = 7;
const HEXAGON: usize = 9;

/// First seed whose draw shows these shapes, in order, after the starting shape.
fn seed_for_shapes(wanted: &[usize]) -> u64 {
  (0..)
    .find(|seed| riff_app::visuals::spinner::sequence(*seed, 11, wanted.len() + 1)[1..] == *wanted)
    .expect("a seed exists")
}

/// Loading of the current track: playback has not started, the button takes the `.playing` look.
/// Delay between the trigger of `13-theme-track` and the start of the theme transitions (see anchor 53).
const THEME_START: u64 = 150;

/// Theme "Auto (album)": a first cover is already applied at rest, then a second one arrives at `t0 + lag_ms`.
fn cover_theme_change(app: &mut App, t0: Instant, lag_ms: u64, tinted_background: bool) {
  go(app, Screen::Liked);
  app.settings.theme_mode = ThemeMode::Auto;
  app.settings.intensity_bg = tinted_background;
  app.settings.theme_intensity = 25;
  app.theme = ActiveTheme::from_cover(Rgb::new(0, 128, 152), &app.settings);
  let (body, play) = theme_fade_targets(&app.theme);
  app.theme_fade = ThemeFade::at(body, play);
  app.settings.theme_intensity = 56;
  app.theme = ActiveTheme::from_cover(Rgb::new(224, 16, 0), &app.settings);
  let (body, play) = theme_fade_targets(&app.theme);
  app
    .theme_fade
    .set(body, play, t0 + Duration::from_millis(lag_ms));
}

fn waiting_play(app: &mut App) {
  app.playback.is_playing = false;
  app.player.loading = true;
}

/// Factor applied to the `clipCssPx` of `timing.json` to get screen pixels. Measured: the toast of `03-toast` is centered on
/// x = 960 and the search box measures 534 px, i.e. the 529 screen px of `layout.json` (not 529 / 0.945). These clips are therefore
/// already in screen pixels (1920x1080) despite their name. The `clipScreenPx` are 1 by definition.
const CSS_CLIP_ZOOM: f64 = 1.0;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Clip {
  x: f64,
  y: f64,
  w: f64,
  h: f64,
}

#[derive(Debug, Clone, PartialEq)]
struct RefFrame {
  file: String,
  send_ms: f64,
  recv_ms: f64,
}

/// A capture of `ui-reference/motion`: folder, area, images and trigger instant (Node clock of `sendMs`/`recvMs`).
#[derive(Debug, Clone, PartialEq)]
struct Reference {
  dir: PathBuf,
  clip: Clip,
  zoom: f64,
  /// `clipCssPx.scale`: reduction of the reference images (14-mini: 0.5); 1 without this key.
  scale: f64,
  frames: Vec<RefFrame>,
  anchor_ms: f64,
}

/// Instant of a reference image relative to the trigger: middle of `[sendMs, recvMs]` (the capture is taken between
/// the sending and the reception of `Page.captureScreenshot`) minus the trigger instant on the same Node clock.
fn frame_time_ms(frame: &RefFrame, anchor_ms: f64) -> f64 {
  f64::midpoint(frame.send_ms, frame.recv_ms) - anchor_ms
}

/// Index of the image whose instant is closest to `t_ms` (tie: the oldest one).
fn nearest_frame(frames: &[RefFrame], anchor_ms: f64, t_ms: f64) -> Option<usize> {
  let mut best: Option<(usize, f64)> = None;
  for (i, frame) in frames.iter().enumerate() {
    let gap = (frame_time_ms(frame, anchor_ms) - t_ms).abs();
    if best.is_none_or(|(_, g)| gap < g) {
      best = Some((i, gap));
    }
  }
  best.map(|(i, _)| i)
}

/// Screen-pixel area `(x, y, width, height)` of a clip multiplied by `zoom`.
fn clip_to_screen(clip: Clip, zoom: f64) -> (u32, u32, u32, u32) {
  let px = |v: f64| (v * zoom).round().max(0.0) as u32;
  (px(clip.x), px(clip.y), px(clip.w).max(1), px(clip.h).max(1))
}

/// Trigger instant: `actionNodeMs` if it exists. Otherwise (`01-splash-startup`, page reloaded, no click): first
/// line of `samples.json` where the logo carries a transform (`logoTransform` different from `none`, start of the 1.22 -> 1 zoom),
/// converted to the Node clock by `dt - T0epochMs`. It is at most one frame (~130 ms here) after the real start.
fn trigger_ms(timing: &Value, samples: Option<&Value>) -> Option<f64> {
  if let Some(action) = timing["actionNodeMs"].as_f64() {
    return Some(action);
  }
  let epoch = timing["T0epochMs"].as_f64()?;
  samples?["rows"]
    .as_array()?
    .iter()
    .find(|row| row["logoTransform"].as_str().is_some_and(|t| t != "none"))
    .and_then(|row| row["dt"].as_f64())
    .map(|dt| dt - epoch)
}

fn parse_reference(dir: &Path, timing: &Value, samples: Option<&Value>) -> Option<Reference> {
  let (key, zoom) = if timing["clipScreenPx"].is_object() {
    ("clipScreenPx", 1.0)
  } else {
    ("clipCssPx", CSS_CLIP_ZOOM)
  };
  let clip = &timing[key];
  let scale = clip["scale"].as_f64().unwrap_or(1.0);
  // `"viewport"` (07-change-view): whole window, the reference images are halved.
  let clip = if clip.as_str() == Some("viewport") {
    Clip {
      x: 0.0,
      y: 0.0,
      w: 1920.0,
      h: 1080.0,
    }
  } else {
    Clip {
      x: clip["x"].as_f64()?,
      y: clip["y"].as_f64()?,
      w: clip["w"].as_f64()?,
      h: clip["h"].as_f64()?,
    }
  };
  let frames = timing["frames"]
    .as_array()?
    .iter()
    .map(|frame| {
      Some(RefFrame {
        file: frame["file"].as_str()?.to_string(),
        send_ms: frame["sendMs"].as_f64()?,
        recv_ms: frame["recvMs"].as_f64()?,
      })
    })
    .collect::<Option<Vec<_>>>()?;
  Some(Reference {
    dir: dir.to_path_buf(),
    clip,
    zoom,
    scale,
    frames,
    anchor_ms: trigger_ms(timing, samples)?,
  })
}

/// `ui-reference/motion` folder: first ancestor of `CARGO_MANIFEST_DIR` that contains it.
fn find_motion_root() -> Option<PathBuf> {
  Path::new(env!("CARGO_MANIFEST_DIR"))
    .ancestors()
    .map(|dir| dir.join("ui-reference").join("motion"))
    .find(|dir| dir.is_dir())
}

fn read_json(path: &Path) -> Option<Value> {
  serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn load_reference(name: &str) -> Option<Reference> {
  let dir = find_motion_root()?.join(name);
  let timing = read_json(&dir.join("timing.json"))?;
  let samples = read_json(&dir.join("samples.json"));
  parse_reference(&dir, &timing, samples.as_ref())
}

fn only_matches(name: &str) -> bool {
  std::env::var("RIFF_SNAPSHOT_ONLY").map_or(true, |only| name.starts_with(&only))
}

/// `<scene>-reference.txt`: instant and file of each reference image.
fn reference_listing(reference: &Reference) -> String {
  let mut out = String::from("t (ms after the trigger) -> image\n");
  for frame in &reference.frames {
    let t = frame_time_ms(frame, reference.anchor_ms);
    out += &format!("{t:8.1} -> {}\n", frame.file);
  }
  out
}

/// `<name>-cote.png`: reference image closest to `t_ms` on the left, same area of the render `<name>.png` on the right.
fn write_side_by_side(reference: &Reference, name: &str, t_ms: u64) {
  let Some(index) = nearest_frame(&reference.frames, reference.anchor_ms, t_ms as f64) else {
    return;
  };
  let frame = &reference.frames[index];
  let left = image::open(reference.dir.join(&frame.file))
    .expect("reference image")
    .into_rgba8();
  let rendered = image::open(out_dir().join(format!("{name}.png")))
    .expect("rendu riff-rs")
    .into_rgba8();
  let (x, y, w, h) = clip_to_screen(reference.clip, reference.zoom);
  let x = x.min(rendered.width().saturating_sub(1));
  let y = y.min(rendered.height().saturating_sub(1));
  let w = w.min(rendered.width() - x);
  let h = h.min(rendered.height() - y);
  let mut right = image::imageops::crop_imm(&rendered, x, y, w, h).to_image();
  // Reduced reference (`clipCssPx.scale`, 14-mini): the whole screen is captured, the compact window only takes up the top left corner.
  // The rest of the area takes the solid background of the reference (its pixel at the bottom right), then the whole area is reduced by `scale`.
  if reference.scale != 1.0 {
    let (_, _, zone_w, zone_h) = clip_to_screen(reference.clip, reference.zoom);
    if (zone_w, zone_h) != right.dimensions() {
      let fill = *left.get_pixel(left.width() - 1, left.height() - 1);
      let mut zone = image::RgbaImage::from_pixel(zone_w, zone_h, fill);
      image::imageops::replace(&mut zone, &right, 0, 0);
      right = zone;
    }
    let (target_w, target_h) = (
      (f64::from(zone_w) * reference.scale).round() as u32,
      (f64::from(zone_h) * reference.scale).round() as u32,
    );
    if right.dimensions() != (target_w, target_h) {
      right = image::imageops::resize(&right, target_w, target_h, FilterType::Lanczos3);
    }
  }
  if right.dimensions() != left.dimensions() {
    right = image::imageops::resize(&right, left.width(), left.height(), FilterType::Lanczos3);
  }
  let mut board = image::RgbaImage::new(left.width() * 2, left.height());
  image::imageops::replace(&mut board, &left, 0, 0);
  image::imageops::replace(&mut board, &right, i64::from(left.width()), 0);
  let target = out_dir().join(format!("{name}-cote.png"));
  board.save(&target).expect("writing the sheet");
  println!("{}", target.display());
}

thread_local! {
  /// The renders in progress are those of the animation scenes (`motion_scenes`).
  static MOTION_RENDER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
  /// Instant `t` (ms after the trigger) of the animation scene being prepared, for the scenes that replay frames.
  static MOTION_AT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Frames of 1000/240 ms elapsed at `t_ms` (scenes 59 replay the halo loop at 240 Hz).
fn halo_frames(t_ms: u64) -> u64 {
  t_ms * 240 / 1000
}

/// Replays the halo: `warmup` playback frames before t0, then `halo_frames(t)` frames from t0, playing (`playing`) or paused
/// (state also set for the bar). `hovered(frame)`: mouse on the cover at frame `frame` (1 = first frame after t0).
/// Writes the values obtained to the standard output, to compare them with the Riff loop.
fn halo_replay(app: &mut App, warmup: u64, playing: bool, hovered: impl Fn(u64) -> bool) {
  const FRAME_MS: f64 = 1000.0 / 240.0;
  let t = MOTION_AT.with(std::cell::Cell::get);
  for _ in 0..warmup {
    app.visuals.shape.advance(FRAME_MS, true);
  }
  let frames = halo_frames(t);
  // The events at t0 (pause, mouse entry) precede the first frame.
  for frame in 1..=frames {
    app.visuals.shape.hovered = hovered(frame);
    app.visuals.shape.advance(FRAME_MS, playing);
  }
  app.playback.is_playing = playing;
  let shape = &app.visuals.shape;
  println!(
    "halo t={t} images={frames} hover={:.5} speed={:.5} rotation={:.5} phase={:.5} shape={}>{} fade={:.1}",
    shape.hover_progress,
    shape.rotation_rate,
    shape.rotation,
    shape.phase,
    shape.from,
    shape.to,
    shape.morph_ms
  );
}

/// Size of the window at instant `t_ms` for the scenes that change it (54*, mini mode); `None`: that of the scene (1920x1080 by default).
/// `LeaveMiniWindow` and `EnterMiniWindow` are not executed by the bench: the new size arrives here, like `Event::Resized`.
fn motion_window(name: &str, t_ms: u64) -> Option<Size> {
  let full = Size::new(1920.0, 1080.0);
  let mini = riff_app::window::MINI_SIZE;
  match name {
    // `samples.json` of 14-mini: the switch falls between 54.2 and 58.4 ms of the page.
    "54a-mini-enter" => Some(if t_ms < 54 { full } else { mini }),
    "54b-mini-out-default" => Some(if t_ms < 50 { mini } else { full }),
    "54c-mini-expanded-default" => Some(Size::new(
      if t_ms == 0 { 600.0 } else { 480.0 },
      mini.height,
    )),
    _ => None,
  }
}

fn write_motion_snapshots(size: Size) {
  MOTION_RENDER.with(|motion| motion.set(true));
  for scene in motion_scenes() {
    if !only_matches(scene.name) {
      continue;
    }
    let reference = scene.reference.and_then(load_reference);
    if let Some(reference) = &reference {
      let target = out_dir().join(format!("{}-reference.txt", scene.name));
      fs::write(&target, reference_listing(reference)).expect("writing the listing");
    }
    let t0 = Instant::now();
    // Compact window (59e): the capture is that of the 380x160 window.
    let default_size = if scene.name.starts_with("59e") {
      riff_app::window::MINI_SIZE
    } else {
      size
    };
    for &t in scene.times_ms {
      // Size of the window at instant t (scenes 54*), otherwise that of the scene.
      let size = motion_window(scene.name, t).unwrap_or(default_size);
      let mut app = base_app();
      resize(&mut app, size);
      MOTION_AT.with(|at| at.set(t));
      // Widgets hovered in the previous scene, destroyed with their simulator: their keys do not belong to this `App`.
      let _ = motion::take_gone();
      (scene.setup)(&mut app, t0);
      // Only scenes 50 and 51 set the playback bar state; for the others, it comes from `update` and would date a
      // change at the real instant of the bench (wave phase not reproducible).
      if !scene.name.starts_with("50") && !scene.name.starts_with("51") {
        app.playbar_motion = Default::default();
      }
      app.now = t0 + Duration::from_millis(t);
      let name = format!("{}-t{t:03}", scene.name);
      if scene.name.starts_with("55") {
        render_lyrics_frame(&mut app, &name, size);
      } else {
        render_scene(&mut app, &name, size);
      }
      if let Some(reference) = &reference {
        write_side_by_side(reference, &name, t);
      }
    }
  }
  MOTION_RENDER.with(|motion| motion.set(false));
  // Scenes 68* set the reduction and the performance mode: back to the settings of a blank Riff.
  motion::apply_settings(Some(false), false);
}

#[cfg(test)]
mod motion_tests {
  use super::*;

  fn frame(send_ms: f64, recv_ms: f64) -> RefFrame {
    RefFrame {
      file: "f.png".to_string(),
      send_ms,
      recv_ms,
    }
  }

  #[test]
  fn frame_time_is_the_midpoint_minus_the_trigger() {
    assert!((frame_time_ms(&frame(313.0, 401.0), 156.0) - 201.0).abs() < 1e-9);
    assert!((frame_time_ms(&frame(0.0, 63.0), 156.0) + 124.5).abs() < 1e-9);
  }

  #[test]
  fn nearest_frame_picks_the_closest_and_the_older_on_a_tie() {
    // Instants relative to a trigger at 100: -50, 50, 150.
    let frames = [frame(0.0, 100.0), frame(100.0, 200.0), frame(200.0, 300.0)];
    assert_eq!(nearest_frame(&frames, 100.0, 0.0), Some(0));
    assert_eq!(nearest_frame(&frames, 100.0, 60.0), Some(1));
    assert_eq!(nearest_frame(&frames, 100.0, 100.0), Some(1));
    assert_eq!(nearest_frame(&frames, 100.0, 5000.0), Some(2));
    assert_eq!(nearest_frame(&[], 0.0, 0.0), None);
  }

  #[test]
  fn clip_is_converted_to_screen_pixels() {
    let clip = Clip {
      x: 560.0,
      y: 0.0,
      w: 800.0,
      h: 140.0,
    };
    assert_eq!(clip_to_screen(clip, 1.0), (560, 0, 800, 140));
    assert_eq!(clip_to_screen(clip, 0.945), (529, 0, 756, 132));
    assert_eq!(clip_to_screen(clip, CSS_CLIP_ZOOM), (560, 0, 800, 140));
  }

  #[test]
  fn the_reference_scale_defaults_to_one() {
    let timing = serde_json::json!({
      "clipCssPx": { "x": 0, "y": 0, "w": 1920, "h": 1080, "scale": 0.5 },
      "actionNodeMs": 0,
      "frames": [{ "file": "f000.png", "sendMs": 6, "recvMs": 120 }],
    });
    let dir = Path::new("x");
    assert!((parse_reference(dir, &timing, None).expect("14-mini").scale - 0.5).abs() < 1e-9);
    let timing = serde_json::json!({
      "clipCssPx": { "x": 0, "y": 0, "w": 800, "h": 140 },
      "actionNodeMs": 0,
      "frames": [],
    });
    assert!(
      (parse_reference(dir, &timing, None)
        .expect("without scale")
        .scale
        - 1.0)
        .abs()
        < 1e-9
    );
  }

  #[test]
  fn the_mini_scenes_change_the_window_size_at_their_instants() {
    let size = |name, t| motion_window(name, t).map(|s| (s.width, s.height));
    assert_eq!(size("54a-mini-enter", 50), Some((1920.0, 1080.0)));
    assert_eq!(size("54a-mini-enter", 54), Some((380.0, 160.0)));
    assert_eq!(size("54b-mini-out-default", 40), Some((380.0, 160.0)));
    assert_eq!(size("54b-mini-out-default", 100), Some((1920.0, 1080.0)));
    assert_eq!(size("54c-mini-expanded-default", 0), Some((600.0, 160.0)));
    assert_eq!(size("54c-mini-expanded-default", 100), Some((480.0, 160.0)));
    assert_eq!(size("53c-theme-default", 0), None);
  }

  #[test]
  fn trigger_comes_from_the_action_or_from_the_first_animated_sample() {
    let timing = serde_json::json!({ "actionNodeMs": 156, "T0epochMs": 1000 });
    assert_eq!(trigger_ms(&timing, None), Some(156.0));
    let timing = serde_json::json!({ "T0epochMs": 1000 });
    let samples = serde_json::json!({ "rows": [
      { "dt": 1100, "logoTransform": "none" },
      { "dt": 1576, "logoTransform": "matrix(1.22, 0, 0, 1.22, 0, 0)" },
    ] });
    assert_eq!(trigger_ms(&timing, Some(&samples)), Some(576.0));
    assert_eq!(trigger_ms(&timing, None), None);
  }

  #[test]
  fn the_six_anchor_captures_load_when_the_reference_exists() {
    let Some(root) = find_motion_root() else {
      return;
    };
    for name in [
      "01-splash-startup",
      "01b-splash-replayed",
      "03-toast",
      "03b-toast-spinner",
      "16-spinner-playback",
      "17-search-loader",
    ] {
      let reference = load_reference(name).unwrap_or_else(|| panic!("{name} se charge"));
      assert!(!reference.frames.is_empty(), "{name}");
      assert!(reference.anchor_ms.is_finite(), "{name}");
      let first = image::open(root.join(name).join(&reference.frames[0].file)).expect("image");
      assert_eq!(
        (f64::from(first.width()), f64::from(first.height())),
        (reference.clip.w, reference.clip.h),
        "{name}: size of the image and of the clip"
      );
      println!(
        "{name}: {} images {}x{}, trigger {:.1} ms, first image at {:.1} ms",
        reference.frames.len(),
        first.width(),
        first.height(),
        reference.anchor_ms,
        frame_time_ms(&reference.frames[0], reference.anchor_ms)
      );
    }
  }
}
